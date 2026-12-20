//! Publishes the workspace and only the changed tail of a conversation to one connection.
use super::*;
use std::borrow::Cow;

impl Session<'_> {
    pub(super) async fn list(&mut self) -> Result<()> {
        let (mut message, cursor_reachable) = {
            let overview = self.overview.borrow_and_update();
            let mut message = overview.view();
            let reachable = message["reachable"].as_bool().unwrap_or(false);
            message["alerts"] = self
                .alerts
                .sample(&overview, &self.runtime.agents, reachable);
            (message, reachable)
        };
        message["discovering"] = json!(self.runtime.agents.discovering());
        let summaries = self.runtime.agents.summaries();
        let availability = self.runtime.agents.availability().await;
        let any_agent = availability.iter().any(|agent| agent.available) || !summaries.is_empty();

        let mut workspaces = message
            .get("workspaces")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        // Tag existing Cursor chats with `agent: "cursor"`.
        for ws in &mut workspaces {
            if let Some(chats) = ws.get_mut("chats").and_then(Value::as_array_mut) {
                for chat in chats {
                    if let Some(obj) = chat.as_object_mut() {
                        obj.entry("agent").or_insert_with(|| json!("cursor"));
                    }
                }
            }
        }

        // Merge local agent sessions (Claude Code, Codex, Antigravity) into workspaces.
        for summary in &summaries {
            let ws_id = if summary.workspace.is_empty() {
                "default".to_owned()
            } else {
                summary.workspace.clone()
            };
            let chat_val = json!({
                "id": summary.id,
                "label": summary.title,
                "state": summary.state,
                "updatedAt": summary.updated_ms,
                "agent": summary.agent.as_str(),
            });
            if let Some(existing) = workspaces
                .iter_mut()
                .find(|w| w.get("id").and_then(Value::as_str) == Some(ws_id.as_str()))
            {
                if let Some(chats) = existing.get_mut("chats").and_then(Value::as_array_mut) {
                    chats.push(chat_val);
                    chats.sort_by_key(|c| {
                        std::cmp::Reverse(c.get("updatedAt").and_then(Value::as_i64).unwrap_or(0))
                    });
                }
            } else {
                workspaces.push(json!({
                    "id": ws_id,
                    "title": file_name(&ws_id),
                    "host": Value::Null,
                    "chats": [chat_val],
                }));
            }
        }

        for path in self.projects.borrow_and_update().iter() {
            if !workspaces.iter().any(|ws| ws["id"] == *path) {
                workspaces.push(json!({
                    "id": path, "title": file_name(path), "host": Value::Null,
                    "chats": [], "added": true,
                }));
            }
        }

        message["type"] = "overview".into();
        message["reachable"] = json!(cursor_reachable || any_agent);
        message["cursor"] = json!(cursor_reachable);
        message["agents"] = json!(availability);
        message["workspaces"] = Value::Array(workspaces);
        self.relabel().await?;
        self.wire.send(message).await
    }

    /// Sends only the rows that changed, and nothing when nothing did.
    pub(super) async fn publish(&mut self) -> Result<()> {
        if self.chat.as_ref().is_some_and(|c| c.agent.is_some()) {
            return self.publish_agent().await;
        }
        let read_only = self.is_read_only();
        let Some(chat) = &mut self.chat else {
            return Ok(());
        };
        let mode = chat.mode();
        let mut status = chat.transcript.status();
        status["type"] = "chat".into();
        status["session"] = json!(chat.session());
        status["draft"] = match &chat.place {
            Place::Draft(workspace) => json!(workspace),
            Place::Session(_) => Value::Null,
        };
        status["open"] = json!(!chat.fresh || chat.session().is_none());
        status["mode"] = json!(MODES.iter().find(|(_, it)| *it == mode).map(|(id, _)| id));
        status["model"] = json!(chat.shown.as_ref().map(|(model, _)| &model.label));
        status["modelId"] = json!(chat.shown.as_ref().map(|(model, _)| &model.id));
        status["modelName"] = json!(chat.shown.as_ref().map(|(model, _)| &model.name));
        status["tuning"] = json!(chat.shown.as_ref().map(|(_, tuning)| tuning));
        status["readOnly"] = json!(read_only);
        status["checkpointRev"] = json!(chat.checkpoint_rev.load(Ordering::Relaxed));
        status["retry"] = json!(chat
            .session()
            .and_then(|session| self.runtime.sessions.retry(session)));
        {
            let overview = self.runtime.overview.borrow();
            self.runtime
                .queues
                .project(chat.session(), &mut status, &overview);
        }
        chat.transcript.flush_markdown();
        let rows = chat.transcript.rows();
        if let Some(message) = delta(&mut chat.sent, Cow::Borrowed(rows), status) {
            self.wire.send(message).await?;
        }
        Ok(())
    }

    async fn publish_agent(&mut self) -> Result<()> {
        let Some(chat) = &mut self.chat else {
            return Ok(());
        };
        if let Some(changes) = &mut chat.agent_notify {
            if !changes.has_changed().unwrap_or(true) {
                if let (Place::Session(id), Some((rows, last))) = (&chat.place, &mut chat.sent) {
                    // Queue ownership can change in another browser without a CLI event.
                    let changed = {
                        let overview = self.runtime.overview.borrow();
                        self.runtime.queues.project(Some(id), last, &overview)
                    };
                    if changed {
                        self.wire.send(frame(last, rows.len(), &[])).await?;
                    }
                    return Ok(());
                }
            }
            // Mark the version before the snapshot. An event racing the read
            // will remain visible on the next tick.
            changes.borrow_and_update();
        }
        let agent = chat.agent.expect("publish_agent called for agent chat");
        let (rows, mut status, open, mode, model, selected, effort, checkpoint_rev) =
            if let Some(shared) = &chat.agent_session {
                let snap = shared.lock().snapshot();
                (
                    snap.rows,
                    snap.status,
                    snap.open,
                    snap.mode,
                    snap.model,
                    snap.selected_model,
                    snap.effort,
                    snap.checkpoint_rev,
                )
            } else {
                (
                    Vec::new(),
                    chat.transcript.status(),
                    true,
                    chat.agent_mode.clone(),
                    None,
                    chat.agent_model.clone(),
                    chat.agent_effort.clone(),
                    0,
                )
            };

        status["type"] = "chat".into();
        status["session"] = json!(chat.session());
        status["draft"] = match &chat.place {
            Place::Draft(workspace) => json!(workspace),
            Place::Session(_) => Value::Null,
        };
        status["open"] = json!(open);
        status["agent"] = json!(agent.as_str());
        status["mode"] = json!(mode.as_deref().unwrap_or(match agent {
            AgentKind::ClaudeCode => "default",
            AgentKind::Codex => "on-request",
            AgentKind::Antigravity => "default",
        }));
        if let Some(selected) = &selected {
            status["modelId"] = json!(selected.id);
            status["model"] = json!(selected.label);
            status["modelName"] = json!(selected.name);
        } else {
            status["modelId"] = json!(model);
            status["model"] = json!(model);
            status["modelName"] = json!(model);
        }
        let choices =
            self.runtime
                .agents
                .effort_choices_now(agent, chat.session(), selected.as_ref());
        status["tuning"] = if choices.is_empty() {
            Value::Null
        } else {
            let usual = match &selected {
                Some(model) if model.native_effort => model.effort.usual.as_deref(),
                _ if agent == AgentKind::Codex => Some("medium"),
                _ => None,
            };
            let current = effort.as_deref().or(usual);
            let selected = choices
                .iter()
                .find(|choice| choice["id"].as_str() == current);
            json!({"effort":{
                "items": choices,
                "now": selected.map(|choice| &choice["id"]),
                "label": selected.map(|choice| &choice["label"]),
            }})
        };
        status["readOnly"] = json!(false);
        status["checkpointRev"] = json!(checkpoint_rev);
        status["retry"] = Value::Null;

        {
            let overview = self.runtime.overview.borrow();
            self.runtime
                .queues
                .project(chat.session(), &mut status, &overview);
        }
        if let Some(message) = delta(&mut chat.sent, Cow::Owned(rows), status) {
            self.wire.send(message).await?;
        }
        Ok(())
    }
}

fn delta(
    sent: &mut Option<(Vec<Row>, Value)>,
    rows: Cow<'_, [Row]>,
    status: Value,
) -> Option<Value> {
    let mut from = 0;
    if let Some((previous, last)) = sent {
        from = rows
            .iter()
            .zip(previous.iter())
            .take_while(|(a, b)| a == b)
            .count();
        if from == rows.len() && from == previous.len() && *last == status {
            return None;
        }
    }
    let message = frame(&status, from, &rows[from..]);
    *sent = Some((rows.into_owned(), status));
    Some(message)
}

fn frame(status: &Value, from: usize, tail: &[Row]) -> Value {
    let mut message = status.clone();
    message["from"] = json!(from);
    message["rows"] = json!(tail);
    message
}
