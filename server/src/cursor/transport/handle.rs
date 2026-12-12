//! Provides the request-scoped input, subscription, and terminal interface.

use std::sync::{Arc, OnceLock};

use bytes::Bytes;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::{
    cursor::{
        conversation::TransportCommand,
        protocol::{connect, proto::agent::v1 as pb},
        services::observability::CursorTraceRecorder,
    },
    Error, Result,
};

use super::{OutputHub, TransportAdmission, TransportLifecycle};

/// A partial parent link is still a subagent identity: Cursor emits the two
/// parent headers independently, so either one may be missing on a resume.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TransportParent {
    pub request_id: Option<String>,
    pub tool_call_id: Option<String>,
}

#[derive(Clone)]
pub struct TransportHandle {
    request_id: String,
    commands: mpsc::Sender<TransportCommand>,
    output: Arc<OutputHub>,
    conversation_id: Arc<OnceLock<String>>,
    parent: Arc<parking_lot::Mutex<Option<TransportParent>>>,
    pub(crate) image_reader:
        Arc<OnceLock<crate::cursor::services::describe_image::CursorImageReader>>,
    trace: CursorTraceRecorder,
    lifecycle: TransportLifecycle,
    disconnect: CancellationToken,
}

fn conflicting(current: &Option<String>, incoming: &Option<String>) -> Option<String> {
    match (current, incoming) {
        (Some(current), Some(incoming)) if current != incoming => {
            Some(format!("{current} != {incoming}"))
        }
        _ => None,
    }
}

impl TransportHandle {
    pub(crate) fn new(
        request_id: String,
        commands: mpsc::Sender<TransportCommand>,
        output: Arc<OutputHub>,
        trace: CursorTraceRecorder,
    ) -> Self {
        Self {
            request_id,
            commands,
            output,
            conversation_id: Arc::new(OnceLock::new()),
            parent: Arc::new(parking_lot::Mutex::new(None)),
            image_reader: Default::default(),
            trace,
            lifecycle: TransportLifecycle::new(),
            disconnect: CancellationToken::new(),
        }
    }

    pub fn request_id(&self) -> &str {
        &self.request_id
    }

    pub fn set_conversation_id(&self, conversation_id: &str) -> Result<()> {
        if conversation_id.is_empty() {
            return Err(Error::Protocol("Cursor conversation id is required".into()));
        }
        if self
            .conversation_id
            .get()
            .is_some_and(|current| current != conversation_id)
        {
            return Err(Error::Protocol(format!(
                "conflicting conversation ids for request {}",
                self.request_id
            )));
        }
        let _ = self.conversation_id.set(conversation_id.into());
        Ok(())
    }

    pub fn conversation_id(&self) -> Option<&str> {
        self.conversation_id.get().map(String::as_str)
    }

    pub fn set_parent(&self, parent: TransportParent) -> Result<()> {
        if parent.request_id.is_none() && parent.tool_call_id.is_none() {
            return Err(Error::Protocol(
                "a Cursor parent link needs a request or tool call id".into(),
            ));
        }
        let mut current = self.parent.lock();
        let existing = current.get_or_insert_with(TransportParent::default);
        if let Some(conflict) = conflicting(&existing.request_id, &parent.request_id)
            .or_else(|| conflicting(&existing.tool_call_id, &parent.tool_call_id))
        {
            return Err(Error::Protocol(format!(
                "conflicting parent ids for request {}: {conflict}",
                self.request_id
            )));
        }
        if existing.request_id.is_none() {
            existing.request_id = parent.request_id;
        }
        if existing.tool_call_id.is_none() {
            existing.tool_call_id = parent.tool_call_id;
        }
        Ok(())
    }

    pub fn parent(&self) -> Option<TransportParent> {
        self.parent.lock().clone()
    }

    /// The parent link is what makes this request a subagent; with partial
    /// headers it can be the only signal left.
    pub fn is_subagent(&self) -> bool {
        self.parent.lock().is_some()
    }

    pub async fn command(&self, command: TransportCommand) -> Result<()> {
        self.commands
            .send(command)
            .await
            .map_err(|_| Error::RunNotFound(self.request_id.clone()))
    }

    pub async fn disconnect(&self) {
        let _ = self.commands.send(TransportCommand::Disconnect).await;
    }

    pub fn subscribe(&self) -> super::OutputSubscription {
        self.output.subscribe()
    }

    pub fn emit_frame(&self, frame: Bytes) -> bool {
        self.output.emit(frame)
    }

    pub fn emit(&self, message: &pb::AgentServerMessage) -> Result<()> {
        if self.emit_frame(connect::encode_message(message)?) {
            Ok(())
        } else {
            Err(Error::RunNotFound(self.request_id.clone()))
        }
    }

    pub(crate) fn close_output(&self) -> bool {
        self.output.close()
    }

    pub(crate) fn trace(&self) -> Option<&CursorTraceRecorder> {
        Some(&self.trace)
    }

    pub(crate) fn accepting_appends(&self) -> bool {
        self.lifecycle.is_open()
    }

    pub(crate) fn admit(&self) -> Result<TransportAdmission> {
        self.lifecycle
            .admit()
            .ok_or_else(|| Error::RunNotFound(self.request_id.clone()))
    }

    pub(crate) fn begin_close(&self) {
        self.lifecycle.begin_close();
    }

    pub(crate) fn admissions_drained(&self) -> bool {
        self.lifecycle.admissions_drained()
    }

    pub(crate) async fn wait_admissions_drained(&self) {
        self.lifecycle.wait_admissions_drained().await;
    }

    pub(crate) fn mark_draining(&self) {
        self.lifecycle.mark_draining();
    }

    pub(crate) fn reopen(&self) {
        self.lifecycle.reopen();
    }

    pub(crate) fn close_transport(&self) {
        self.lifecycle.close();
    }

    pub(crate) async fn wait_transport_closed(&self) {
        self.lifecycle.wait_closed().await;
    }

    pub(crate) fn disconnect_token(&self) -> CancellationToken {
        self.disconnect.clone()
    }

    pub(crate) fn mark_disconnected(&self) {
        self.disconnect.cancel();
    }
}
