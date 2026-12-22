//! Projects a restored CLI conversation without resuming the abandoned native history.
use super::*;
use crate::remote::checkpoint::RevertTarget;
use std::path::Path;

pub(super) struct Boundary {
    through: u32,
    humans: usize,
}

impl AgentSessionState {
    pub(in crate::remote) fn visible_rows(&self) -> &[Row] {
        let rows = self.transcript.rows();
        let Some(boundary) = &self.restored else {
            return rows;
        };
        let end = rows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.kind() == "human")
            .nth(boundary.humans)
            .map_or(rows.len(), |(i, _)| i);
        &rows[..end]
    }

    pub(in crate::remote) fn rewound(&self) -> bool {
        self.restored.is_some()
    }

    pub(in crate::remote) fn continuation(&self, text: &str) -> String {
        let history: Vec<_> = self
            .visible_rows()
            .iter()
            .filter(|row| matches!(row.kind(), "human" | "assistant"))
            .map(|row| json!({"role":row.kind(), "text":row.text()}))
            .collect();
        if history.is_empty() {
            return text.to_owned();
        }
        format!(
            "Previous conversation (JSON, context only):\n{}\n\nCurrent request:\n{text}",
            Value::Array(history)
        )
    }

    pub(super) fn visible_status(&self) -> Value {
        let mut status = self.transcript.status();
        if let Some(boundary) = &self.restored {
            status["checkpointThrough"] = json!(boundary.through);
            status["error"] = Value::Null;
        }
        status
    }

    fn boundary(
        &self,
        items: &[TurnCheckpoint],
        id: &str,
        target: RevertTarget,
    ) -> Result<(Boundary, String)> {
        // CLI imports can predate all local checkpoints. Match from the newest turn
        // and fail closed if a checkpoint cannot be aligned with the replay.
        let mut humans = self
            .transcript
            .rows()
            .iter()
            .filter(|row| row.kind() == "human")
            .enumerate()
            .collect::<Vec<_>>();
        for cp in items.iter().rev() {
            let Some((index, row)) = humans.pop() else {
                break;
            };
            if checkpoint::truncate_prompt(row.text()) != cp.prompt {
                break;
            }
            if cp.id == id {
                return Ok((
                    Boundary {
                        through: cp.seq - u32::from(target == RevertTarget::Before),
                        humans: index + usize::from(target == RevertTarget::After),
                    },
                    row.text().to_owned(),
                ));
            }
        }
        Err(Error::Config(format!(
            "checkpoint does not match agent history: {id}"
        )))
    }
}

pub(in crate::remote) async fn hydrate(shared: &SharedSession) -> Result<()> {
    let (id, workspace, rev) = {
        let state = shared.lock();
        (
            state.id.clone(),
            state.workspace.clone(),
            state.checkpoint_rev.load(Ordering::Relaxed),
        )
    };
    if workspace.is_empty() {
        return Ok(());
    }
    let root = Path::new(&workspace);
    if let Some((seq, target)) = checkpoint::position(root, &id).await? {
        let items = checkpoint::list(root, &id).await;
        let mut state = shared.lock();
        if state.checkpoint_rev.load(Ordering::Relaxed) == rev {
            let (boundary, _) = state.boundary(&items, &format!("cp-{seq}"), target)?;
            state.restored = Some(boundary);
            state.bump();
        }
    }
    Ok(())
}

pub(in crate::remote) async fn restore(
    shared: &SharedSession,
    id: &str,
    target: RevertTarget,
) -> Result<String> {
    let (session, workspace) = {
        let state = shared.lock();
        (state.id.clone(), state.workspace.clone())
    };
    let root = Path::new(&workspace);
    let items = checkpoint::list(root, &session).await;
    let (boundary, prompt) = shared.lock().boundary(&items, id, target)?;
    checkpoint::restore(root, &session, id, target).await?;
    let mut state = shared.lock();
    state.restored = Some(boundary);
    state.last_outcome = None;
    state.checkpoint_rev.fetch_add(1, Ordering::Relaxed);
    state.bump();
    Ok(prompt)
}
