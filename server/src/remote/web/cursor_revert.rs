//! Restores Cursor by switching to a verified native history branch before allowing file restoration.
use super::*;
use checkpoint::CursorHistory;
use std::path::Path;

impl Workspace {
    pub(super) async fn revert_cursor(
        &self,
        source: &str,
        workspace: &str,
        id: &str,
        target: RevertTarget,
        prompts: &[String],
        stop: &CancellationToken,
    ) -> Result<(String, String), Refusal> {
        let guard = queue::RevertGuard::acquire(self.queues.get(source)?)?;
        let ensure_idle = || {
            if stop.is_cancelled() {
                return Err(Refusal::Gone);
            }
            if !self.overview.borrow().idle(source) {
                return Err(Refusal::CheckpointBusy);
            }
            Ok(())
        };
        ensure_idle()?;
        let path = Path::new(workspace);
        let items = checkpoint::list(path, source).await;
        let index = items
            .iter()
            .position(|cp| cp.id == id)
            .ok_or(Refusal::Gone)?;
        let cp = &items[index];
        let keep = index + usize::from(target == RevertTarget::After);
        let history = guard.history().ok_or(Refusal::CheckpointUnsupported)?;
        // Only a complete, ordered transcript can prove that a workspace's first
        // checkpoint also starts the conversation. Prompt text alone is ambiguous.
        let complete = history.turns == items.len()
            && prompts.len() == items.len()
            && prompts
                .iter()
                .zip(&items)
                .all(|(text, cp)| checkpoint::truncate_prompt(text) == cp.prompt);
        let prompt = if complete {
            prompts[index].clone()
        } else {
            cp.prompt.clone()
        };
        if items.iter().any(|cp| cp.after_ref.is_none()) {
            return Err(Refusal::CheckpointUnsupported);
        }
        let branch = if keep == 0 {
            let empty = CursorHistory::of(&pb::ConversationStateStructure::default());
            let before = cp.cursor.as_ref().and_then(|c| c.before);
            if before != Some(empty) && !(before.is_none() && complete) {
                return Err(Refusal::CheckpointUnsupported);
            }
            self.sessions.create(workspace).await?
        } else {
            let last = items[keep - 1]
                .cursor
                .as_ref()
                .ok_or(Refusal::CheckpointUnsupported)?;
            let expected = last.after.ok_or(Refusal::CheckpointUnsupported)?;
            if last.turn_id.is_empty()
                || expected.turns == 0
                || last
                    .before
                    .is_some_and(|prev| prev.turns + 1 != expected.turns)
                || (target == RevertTarget::Before
                    && cp.cursor.as_ref().and_then(|c| c.before) != Some(expected))
            {
                return Err(Refusal::CheckpointUnsupported);
            }
            let branch = self.sessions.fork(source, &last.turn_id).await?;
            let mut stream = Box::pin(self.sessions.attach(&branch)?);
            // A fork that only truncates visible turns still sends abandoned
            // root_prompt_messages_json to the model. Fail before modifying Git.
            tokio::time::timeout(Duration::from_secs(10), async {
                while let Some(event) = stream.next().await {
                    match event?.event {
                        Some(Event::ConversationState(state))
                            if CursorHistory::of(&state) == expected =>
                        {
                            return Ok(())
                        }
                        None => continue,
                        _ => break,
                    }
                }
                Err(Refusal::CheckpointUnsupported)
            })
            .await
            .map_err(|_| Refusal::CheckpointUnsupported)??;
            branch
        };
        ensure_idle()?;
        if guard.history() != Some(history) {
            return Err(Refusal::CheckpointBusy);
        }
        checkpoint::copy_prefix(path, &branch, &items[..keep]).await?;
        checkpoint::restore(path, source, id, target).await?;
        Ok((branch, prompt))
    }
}
