//! Builds one conversation, as the phone shows it, from Cursor's session events.
use std::collections::{HashMap, VecDeque};

use serde::Serialize;
use serde_json::{json, Value};

use crate::cursor::protocol::proto::agent::v1::{
    self as pb, agent_host_session_event::Event, agent_host_turn_awaiting_input::Question,
    interaction_query::Query, interaction_update::Message as Update, tool_call::Tool,
};

use super::markdown::{self, Block};

const MAX_OUTPUT_CHARS: usize = 4_000;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(super) struct Row {
    #[serde(skip_serializing_if = "Option::is_none")]
    images: Option<usize>,
    #[serde(rename = "imageIds", skip_serializing_if = "Vec::is_empty")]
    image_ids: Vec<String>,
    key: String,
    kind: &'static str,
    #[serde(skip_serializing_if = "String::is_empty")]
    text: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) blocks: Vec<Block>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool: Option<ToolView>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    todos: Vec<Todo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    seconds: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<&'static str>,
}

impl Row {
    pub(super) fn kind(&self) -> &'static str {
        self.kind
    }

    pub(super) fn text(&self) -> &str {
        &self.text
    }

    pub(super) fn tool(&self) -> Option<&ToolView> {
        self.tool.as_ref()
    }

    pub(super) fn todos(&self) -> &[Todo] {
        &self.todos
    }

    pub(super) fn status(&self) -> Option<&'static str> {
        self.status
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub(super) struct ToolView {
    /// What the step does: run, edit, read, search or tool.
    pub kind: &'static str,
    pub title: String,
    /// The file the step is about, for the preview; empty for the rest.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub path: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub detail: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub command: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub output: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub added: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removed: Option<i32>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(super) struct Todo {
    pub text: String,
    pub state: &'static str,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(super) struct AskedOption {
    pub id: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(super) struct AskedQuestion {
    pub id: String,
    pub text: String,
    pub multiple: bool,
    pub options: Vec<AskedOption>,
}

/// Protocol-agnostic pending approval or user-input prompt for non-Cursor agents.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(super) struct AskedItem {
    pub id: String,
    pub kind: &'static str,
    pub subject: String,
    pub why: String,
    #[serde(rename = "list", skip_serializing_if = "Vec::is_empty")]
    pub questions: Vec<AskedQuestion>,
}

#[derive(Default)]
pub(super) struct Transcript {
    rows: Vec<Row>,
    previews: VecDeque<(String, std::sync::Arc<[u8]>)>,
    tools: HashMap<String, usize>,
    pending: Vec<pb::AgentHostTurnAwaitingInput>,
    asked_items: Vec<AskedItem>,
    running: Option<String>,
    settled_turns: VecDeque<String>,
    mode: Option<pb::AgentMode>,
    error: Option<String>,
    streaming_reply: bool,
    dirty_markdown: bool,
    next_key: usize,
    #[cfg(test)]
    pub(super) markdown_parses: usize,
}

impl Transcript {
    /// Rows an attached session replays only as saved turns.
    pub fn restore(&mut self, turns: Vec<pb::AgentConversationTurn>) {
        for turn in turns {
            if let Some(user) = turn.user_message {
                self.human(&user);
            }
            for step in turn.steps {
                self.step(step);
            }
        }
        self.close();
    }

    pub fn apply(&mut self, event: Event) {
        match event {
            Event::InteractionUpdate(update) => {
                if let Some(update) = update.message {
                    self.update(update);
                }
            }
            Event::ConversationState(state) => self.state(&state),
            Event::TurnStarted(turn) => {
                self.error = None;
                self.running = Some(turn.turn_id);
            }
            Event::TurnAwaitingInput(asked) => {
                self.pending
                    .retain(|item| item.interaction_id != asked.interaction_id);
                self.pending.push(asked);
            }
            Event::InteractionResolved(resolved) => self
                .pending
                .retain(|item| item.interaction_id != resolved.interaction_id),
            Event::TurnSettled(settled) => {
                if settled.turn_id.is_empty() {
                    self.pending.clear();
                    self.running = None;
                } else {
                    self.pending.retain(|item| item.turn_id != settled.turn_id);
                    let duplicate = self.settled_turns.iter().any(|id| id == &settled.turn_id);
                    if !duplicate {
                        self.settled_turns.push_back(settled.turn_id.clone());
                        if self.settled_turns.len() > 32 {
                            self.settled_turns.pop_front();
                        }
                    }
                    if !duplicate || self.running.as_deref() == Some(settled.turn_id.as_str()) {
                        self.running = None;
                    }
                }
                if settled.outcome() == pb::AgentHostTurnOutcome::Failed {
                    self.error = settled.detail;
                }
                self.close();
            }
            Event::SubagentStarted(_) => {}
        }
    }

    pub fn state(&mut self, state: &pb::ConversationStateStructure) {
        self.mode = Some(state.mode()).filter(|mode| *mode != pb::AgentMode::Unspecified);
    }

    /// A whole message from the person.
    pub fn said_with_images(&mut self, text: &str, images: usize) {
        self.said(text);
        self.last().images = (images > 0).then_some(images);
    }

    pub fn said_with_uploads(
        &mut self,
        text: &str,
        images: &[std::sync::Arc<super::images::Image>],
    ) {
        self.said_with_images(text, images.len());
        for image in images {
            self.attach_image(image.bytes());
        }
    }

    pub fn attach_encoded_image(&mut self, data: &str) {
        if let Some(bytes) = super::images::decoded_preview_source(data) {
            self.attach_image(&bytes);
        }
    }

    pub(super) fn attach_image(&mut self, bytes: &[u8]) {
        // Retain only recent attachments; neither raw bytes nor local paths belong in chat deltas.
        if bytes.len() > 4 * 1024 * 1024 || image::guess_format(bytes).is_err() {
            return;
        }
        while self.previews.len() >= 16
            || self
                .previews
                .iter()
                .map(|(_, data)| data.len())
                .sum::<usize>()
                + bytes.len()
                > 8 * 1024 * 1024
        {
            if let Some((old, _)) = self.previews.pop_front() {
                for row in self.rows.iter_mut().rev() {
                    if row.image_ids.contains(&old) {
                        row.image_ids.retain(|id| id != &old);
                        break;
                    }
                }
            }
        }
        let id = uuid::Uuid::new_v4().to_string();
        self.last().image_ids.push(id.clone());
        self.previews.push_back((id, bytes.into()));
    }

    pub fn preview(&self, id: &str) -> Option<std::sync::Arc<[u8]>> {
        self.previews
            .iter()
            .find(|(key, _)| key == id)
            .map(|(_, data)| data.clone())
    }

    /// Appends a replayed human message chunk to the current human row when adjacent.
    pub fn push_human_chunk(&mut self, text: &str, images: usize) {
        if text.is_empty() && images == 0 {
            return;
        }
        if self.rows.last().is_some_and(|row| row.kind == "human") {
            let row = self.last();
            row.text.push_str(text);
            if images > 0 {
                row.images = Some(row.images.unwrap_or(0) + images);
            }
        } else {
            self.close_segment();
            let row = self.push("human");
            row.text = text.into();
            row.images = (images > 0).then_some(images);
        }
    }

    pub fn said(&mut self, text: &str) {
        self.close_segment();
        self.push("human").text = text.into();
    }

    pub fn thought(&mut self, text: &str) {
        if !text.trim().is_empty() {
            self.push("thinking").text = text.into();
        }
    }

    pub fn wrote(&mut self, text: &str) {
        let blocks = markdown::blocks(text);
        if !blocks.is_empty() {
            self.close_segment();
            let row = self.push("assistant");
            row.text = text.to_owned();
            row.blocks = blocks;
        }
    }

    /// Finalizes a streamed assistant row in place, or appends a new assistant row if not streaming.
    pub fn complete_text(&mut self, text: &str) {
        let blocks = markdown::blocks(text);
        if blocks.is_empty() {
            return;
        }
        if self.streaming_reply && self.rows.last().is_some_and(|row| row.kind == "assistant") {
            self.streaming_reply = false;
            self.dirty_markdown = false;
            let row = self.last();
            row.text = text.to_owned();
            row.blocks = blocks;
            return;
        }
        self.close_segment();
        let row = self.push("assistant");
        row.text = text.to_owned();
        row.blocks = blocks;
    }

    pub fn is_streaming_reply(&self) -> bool {
        self.streaming_reply
    }

    pub fn last_key(&self) -> Option<&str> {
        self.rows.last().map(|row| row.key.as_str())
    }

    pub fn finish_streaming_reply(&mut self) {
        if self.streaming_reply {
            self.flush_markdown();
            self.streaming_reply = false;
        }
    }

    pub fn update_assistant_by_key(&mut self, key: &str, text: &str) -> bool {
        let Some(index) = self
            .rows
            .iter()
            .rposition(|row| row.kind == "assistant" && row.key == key)
        else {
            return false;
        };
        let blocks = markdown::blocks(text);
        if index + 1 == self.rows.len() {
            self.streaming_reply = false;
            self.dirty_markdown = false;
        }
        if !blocks.is_empty() {
            let row = &mut self.rows[index];
            row.text = text.to_owned();
            row.blocks = blocks;
        }
        true
    }

    pub fn finish_replay(&mut self) {
        self.close();
    }

    pub fn used(&mut self, tool: ToolView, todos: Vec<Todo>, status: Option<&'static str>) {
        let row = self.push("tool");
        (row.tool, row.todos, row.status) = (Some(tool), todos, status);
    }

    /// Whether a turn runs that only this server can name.
    pub fn run(&mut self, running: bool) {
        self.running = running.then(String::new);
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// Parses markdown once for the currently streaming assistant row when publishing.
    pub fn flush_markdown(&mut self) {
        if !self.dirty_markdown {
            return;
        }
        self.dirty_markdown = false;
        if let Some(row) = self.rows.last_mut() {
            if row.kind == "assistant" {
                #[cfg(test)]
                {
                    self.markdown_parses += 1;
                }
                row.blocks = markdown::blocks(&row.text);
            }
        }
    }

    pub fn running(&self) -> Option<&str> {
        self.running.as_deref()
    }

    pub fn mode(&self) -> Option<pb::AgentMode> {
        self.mode
    }

    pub fn pending(&self, id: &str) -> Option<&pb::AgentHostTurnAwaitingInput> {
        self.pending.iter().find(|item| item.interaction_id == id)
    }

    /// Everything but the rows.
    pub fn status(&self) -> Value {
        let mut asked_list: Vec<Value> = self.pending.iter().map(asked).collect();
        asked_list.extend(
            self.asked_items
                .iter()
                .map(|item| serde_json::to_value(item).unwrap_or(Value::Null)),
        );
        json!({
            "running": self.running.is_some(),
            "error": self.error,
            "asked": asked_list,
        })
    }

    pub fn start_turn(&mut self, turn_id: String) {
        self.error = None;
        self.running = Some(turn_id);
    }

    pub fn finish_turn(&mut self, error: Option<String>) {
        self.running = None;
        self.asked_items.clear();
        if error.is_some() {
            self.error = error;
        }
        self.close();
    }

    pub fn push_text_delta(&mut self, delta: &str) {
        if delta.is_empty() {
            return;
        }
        if self.last_kind() != Some("assistant") {
            self.close_segment();
            self.push("assistant");
        }
        self.streaming_reply = true;
        self.dirty_markdown = true;
        self.last().text.push_str(delta);
    }

    pub fn push_thinking_delta(&mut self, delta: &str) {
        if delta.is_empty() {
            return;
        }
        if self.last_kind() != Some("thinking") {
            self.close_segment();
            self.push("thinking").status = Some("loading");
        }
        self.last().text.push_str(delta);
    }

    pub fn finish_thinking(&mut self, seconds: Option<u32>) {
        if self.last_kind() == Some("thinking") {
            let row = self.last();
            row.status = None;
            if let Some(secs) = seconds {
                row.seconds = Some(secs);
            }
        }
    }

    pub fn upsert_tool(
        &mut self,
        id: String,
        tool: ToolView,
        todos: Vec<Todo>,
        status: Option<&'static str>,
    ) {
        let index = match self.tools.get(&id).filter(|_| !id.is_empty()) {
            Some(index) => *index,
            None => {
                self.close_segment();
                self.push("tool");
                let index = self.rows.len() - 1;
                if !id.is_empty() {
                    self.tools.insert(id, index);
                }
                index
            }
        };
        let row = &mut self.rows[index];
        row.status = status;
        if !todos.is_empty() {
            row.todos = todos;
        }
        row.tool = Some(tool);
    }

    pub fn existing_tool_row(&self, id: &str) -> Option<(&ToolView, Option<&'static str>)> {
        let &index = self.tools.get(id).filter(|_| !id.is_empty())?;
        let row = self.rows.get(index)?;
        Some((row.tool.as_ref()?, row.status))
    }

    /// Attaches tool output & final status while preserving the existing tool's kind/title/path/command.
    pub fn complete_tool(&mut self, id: &str, output: String, status: Option<&'static str>) {
        if let Some(&index) = self.tools.get(id).filter(|_| !id.is_empty()) {
            let row = &mut self.rows[index];
            row.status = status;
            if let Some(tool) = &mut row.tool {
                if !output.is_empty() {
                    tool.output = output;
                }
            }
            return;
        }
        self.upsert_tool(
            id.to_owned(),
            ToolView {
                kind: "tool",
                title: "Tool".into(),
                output,
                ..ToolView::default()
            },
            Vec::new(),
            status,
        );
    }

    pub fn append_tool_output(&mut self, id: &str, delta: &str) {
        if delta.is_empty() {
            return;
        }
        if let Some(&index) = self.tools.get(id) {
            self.append_tool_output_at(index, delta);
        }
    }

    fn append_tool_output_at(&mut self, index: usize, delta: &str) {
        if delta.is_empty() {
            return;
        }
        if let Some(tool) = self.rows.get_mut(index).and_then(|row| row.tool.as_mut()) {
            tool.output.push_str(delta);
            tool.output = tail(&tool.output);
        }
    }

    fn append_active_shell_output(&mut self, delta: &str) {
        if delta.is_empty() {
            return;
        }
        if let Some(row) = self.rows.iter_mut().rev().find(|row| {
            row.kind == "tool"
                && row.status == Some("loading")
                && row.tool.as_ref().is_some_and(|tool| tool.kind == "run")
        }) {
            if let Some(tool) = &mut row.tool {
                tool.output.push_str(delta);
                tool.output = tail(&tool.output);
            }
        }
    }

    fn find_tool_index(&self, call_id: &str, model_call_id: &str) -> Option<usize> {
        if !call_id.is_empty() {
            if let Some(&index) = self.tools.get(call_id) {
                return Some(index);
            }
        }
        if !model_call_id.is_empty() {
            if let Some(&index) = self.tools.get(model_call_id) {
                return Some(index);
            }
        }
        None
    }

    fn register_tool_ids(&mut self, call_id: &str, model_call_id: &str, index: usize) {
        if !call_id.is_empty() {
            self.tools.insert(call_id.to_owned(), index);
        }
        if !model_call_id.is_empty() {
            self.tools.insert(model_call_id.to_owned(), index);
        }
    }

    pub fn has_approval(&self) -> bool {
        self.asked_items.iter().any(|item| item.kind != "questions")
    }

    pub fn push_asked(&mut self, item: AskedItem) {
        self.asked_items.retain(|existing| existing.id != item.id);
        self.asked_items.push(item);
    }

    pub fn resolve_asked(&mut self, id: &str) {
        self.asked_items.retain(|existing| existing.id != id);
    }

    fn update(&mut self, update: Update) {
        match update {
            Update::UserMessageAppended(appended) => {
                if let Some(user) = appended.user_message {
                    self.human(&user);
                }
            }
            Update::TextDelta(delta) => self.push_text_delta(&delta.text),
            Update::ThinkingDelta(delta) => {
                if self.last_kind() != Some("thinking") {
                    self.close_segment();
                    self.push("thinking").status = Some("loading");
                }
                self.last().text.push_str(&delta.text);
            }
            Update::ThinkingCompleted(done) => {
                if self.last_kind() == Some("thinking") {
                    let row = self.last();
                    row.status = None;
                    row.seconds = Some(seconds(done.thinking_duration_ms.max(0) as u32));
                }
            }
            Update::PartialToolCall(partial) => {
                if let Some(call) = partial.tool_call {
                    self.tool_with_aliases(
                        partial.call_id,
                        partial.model_call_id,
                        call,
                        false,
                        true,
                    );
                } else if (!partial.call_id.is_empty() || !partial.model_call_id.is_empty())
                    && self
                        .find_tool_index(&partial.call_id, &partial.model_call_id)
                        .is_none()
                {
                    self.close_segment();
                    let row = self.push("tool");
                    row.status = Some("loading");
                    row.tool = Some(ToolView {
                        kind: "tool",
                        title: "Tool".into(),
                        ..ToolView::default()
                    });
                    let index = self.rows.len() - 1;
                    self.register_tool_ids(&partial.call_id, &partial.model_call_id, index);
                }
            }
            Update::ToolCallDelta(delta_update) => {
                let index =
                    self.find_tool_index(&delta_update.call_id, &delta_update.model_call_id);
                if let Some(delta) = delta_update.tool_call_delta.and_then(|d| d.delta) {
                    self.apply_tool_call_delta(index, delta);
                }
            }
            Update::ShellOutputDelta(shell_delta) => {
                let chunk = shell_output_delta_chunk(&shell_delta);
                if !chunk.is_empty() {
                    self.append_active_shell_output(chunk);
                }
            }
            Update::SummaryStarted(_) => {
                self.close_segment();
                let row = self.push("thinking");
                row.status = Some("loading");
                row.text = "Summarizing conversation…".into();
            }
            Update::Summary(summary) => {
                if !summary.summary.is_empty() {
                    if self.last_kind() == Some("thinking") {
                        self.last().text = summary.summary;
                    } else {
                        self.close_segment();
                        let row = self.push("thinking");
                        row.status = Some("loading");
                        row.text = summary.summary;
                    }
                }
            }
            Update::SummaryCompleted(done) => {
                if self.last_kind() == Some("thinking") {
                    let row = self.last();
                    row.status = None;
                    if let Some(msg) = done.hook_message.filter(|m| !m.trim().is_empty()) {
                        if row.text.is_empty() || row.text == "Summarizing conversation…" {
                            row.text = msg;
                        }
                    }
                }
            }
            Update::ToolCallStarted(started) => {
                if let Some(call) = started.tool_call {
                    self.tool_with_aliases(
                        started.call_id,
                        started.model_call_id,
                        call,
                        false,
                        false,
                    );
                }
            }
            Update::ToolCallCompleted(completed) => {
                if let Some(call) = completed.tool_call {
                    self.tool_with_aliases(
                        completed.call_id,
                        completed.model_call_id,
                        call,
                        true,
                        false,
                    );
                }
            }
            _ => {}
        }
    }

    fn apply_tool_call_delta(&mut self, index: Option<usize>, delta: pb::tool_call_delta::Delta) {
        use pb::tool_call_delta::Delta;
        match delta {
            Delta::ShellToolCallDelta(shell) => {
                let chunk = match shell.delta {
                    Some(pb::shell_tool_call_delta::Delta::Stdout(out)) => out.content,
                    Some(pb::shell_tool_call_delta::Delta::Stderr(err)) => err.content,
                    None => String::new(),
                };
                if !chunk.is_empty() {
                    if let Some(index) = index {
                        self.append_tool_output_at(index, &chunk);
                    } else {
                        self.append_active_shell_output(&chunk);
                    }
                }
            }
            Delta::EditToolCallDelta(edit) => {
                if let Some(index) = index {
                    self.append_tool_output_at(index, &edit.stream_content_delta);
                }
            }
            Delta::TaskToolCallDelta(task) => {
                let Some(index) = index else { return };
                let Some(inner) = task.interaction_update.and_then(|u| u.message) else {
                    return;
                };
                self.apply_task_nested_update(index, inner);
            }
            Delta::ReplaceEnvToolCallDelta(_) => {}
        }
    }

    fn apply_task_nested_update(&mut self, index: usize, inner: Update) {
        match inner {
            Update::TextDelta(delta) => self.append_tool_output_at(index, &delta.text),
            Update::ShellOutputDelta(shell_delta) => {
                let chunk = shell_output_delta_chunk(&shell_delta);
                self.append_tool_output_at(index, chunk);
            }
            Update::ToolCallDelta(nested) => {
                if let Some(delta) = nested.tool_call_delta.and_then(|d| d.delta) {
                    self.apply_tool_call_delta(Some(index), delta);
                }
            }
            Update::ToolCallStarted(started) => {
                if let Some(tool) = started.tool_call.and_then(|c| c.tool) {
                    let sub = view(&tool);
                    if !sub.title.is_empty() {
                        if let Some(task_tool) =
                            self.rows.get_mut(index).and_then(|row| row.tool.as_mut())
                        {
                            if task_tool.detail.is_empty() {
                                task_tool.detail = sub.title;
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn step(&mut self, step: pb::ConversationStep) {
        use pb::conversation_step::Message;
        match step.message {
            Some(Message::AssistantMessage(message)) => {
                self.wrote(&message.text);
            }
            Some(Message::ThinkingMessage(thinking)) => {
                let row = self.push("thinking");
                row.text = thinking.text;
                row.seconds = Some(seconds(thinking.duration_ms));
            }
            Some(Message::ToolCall(call)) => {
                let id = call.tool_call_id.clone().unwrap_or_default();
                self.tool(id, call, true);
            }
            None => {}
        }
    }

    fn human(&mut self, user: &pb::UserMessage) {
        use pb::selected_image::DataOrBlobId;
        let images = user
            .selected_context
            .as_ref()
            .map_or(&[][..], |context| context.selected_images.as_slice());
        if user.text.trim().is_empty() && images.is_empty() {
            self.close_segment();
            return;
        }
        self.said_with_images(&user.text, images.len());
        for image in images {
            match &image.data_or_blob_id {
                Some(DataOrBlobId::Data(data)) => self.attach_image(data),
                Some(DataOrBlobId::BlobIdWithData(blob)) => self.attach_image(&blob.data),
                _ => {}
            }
        }
    }

    fn tool(&mut self, id: String, call: pb::ToolCall, done: bool) {
        self.tool_with_aliases(id, String::new(), call, done, false);
    }

    fn tool_with_aliases(
        &mut self,
        call_id: String,
        model_call_id: String,
        call: pb::ToolCall,
        done: bool,
        partial: bool,
    ) {
        let Some(tool) = call.tool else { return };
        let index = match self.find_tool_index(&call_id, &model_call_id) {
            Some(index) => {
                self.register_tool_ids(&call_id, &model_call_id, index);
                index
            }
            None => {
                self.close_segment();
                self.push("tool");
                let index = self.rows.len() - 1;
                self.register_tool_ids(&call_id, &model_call_id, index);
                index
            }
        };
        let row = &mut self.rows[index];
        row.status = if !done {
            Some("loading")
        } else if failed(&tool) {
            Some("error")
        } else {
            None
        };
        if let Tool::UpdateTodosToolCall(call) = &tool {
            row.todos = todos(call);
        }
        let mut next = view(&tool);
        if let Some(prev) = row.tool.as_ref() {
            if next.output.is_empty() && !prev.output.is_empty() {
                next.output = prev.output.clone();
            }
            if partial {
                if next.title.is_empty() || next.title == "Tool" {
                    next.title = prev.title.clone();
                }
                if next.path.is_empty() {
                    next.path = prev.path.clone();
                }
                if next.detail.is_empty() {
                    next.detail = prev.detail.clone();
                }
                if next.command.is_empty() {
                    next.command = prev.command.clone();
                }
            }
        }
        row.tool = Some(next);
    }

    /// Ends the current streaming prose/thinking segment while keeping parallel tools running.
    fn close_segment(&mut self) {
        self.flush_markdown();
        self.streaming_reply = false;
        if let Some(row) = self.rows.last_mut() {
            if row.kind == "thinking" {
                row.status = None;
            }
        }
    }

    /// Closes the turn: flushes markdown and clears loading state on all open thinking and tool rows.
    fn close(&mut self) {
        self.flush_markdown();
        self.streaming_reply = false;
        for row in &mut self.rows {
            if row.status == Some("loading") && matches!(row.kind, "thinking" | "tool") {
                row.status = None;
            }
        }
    }

    fn push(&mut self, kind: &'static str) -> &mut Row {
        self.next_key += 1;
        self.rows.push(Row {
            images: None,
            image_ids: Vec::new(),
            key: self.next_key.to_string(),
            kind,
            text: String::new(),
            blocks: Vec::new(),
            tool: None,
            todos: Vec::new(),
            seconds: None,
            status: None,
        });
        self.last()
    }

    fn last(&mut self) -> &mut Row {
        self.rows.last_mut().expect("a row was just pushed")
    }

    /// The kind of the row still being written, if one is.
    fn last_kind(&self) -> Option<&'static str> {
        let row = self.rows.last()?;
        match row.kind {
            "assistant" if !self.streaming_reply => None,
            "thinking" if row.status.is_none() => None,
            kind => Some(kind),
        }
    }
}

fn shell_output_delta_chunk(delta: &pb::ShellOutputDeltaUpdate) -> &str {
    use pb::shell_output_delta_update::Event as ShellEvent;
    match delta.event.as_ref() {
        Some(ShellEvent::Stdout(out)) => &out.data,
        Some(ShellEvent::Stderr(err)) => &err.data,
        _ => "",
    }
}

fn seconds(milliseconds: u32) -> u32 {
    milliseconds.div_ceil(1_000)
}

pub(super) fn file_name(path: &str) -> String {
    path.rsplit(['/', '\\']).next().unwrap_or(path).into()
}

pub(super) fn tail(text: &str) -> String {
    let skip = text.chars().count().saturating_sub(MAX_OUTPUT_CHARS);
    text.chars().skip(skip).collect()
}

fn failed(tool: &Tool) -> bool {
    use pb::shell_result::Result as Shell;
    match tool {
        Tool::ShellToolCall(call) => call
            .result
            .as_ref()
            .and_then(|result| result.result.as_ref())
            .is_some_and(|result| !matches!(result, Shell::Success(_))),
        Tool::EditToolCall(call) => call
            .result
            .as_ref()
            .and_then(|result| result.result.as_ref())
            .is_some_and(|result| !matches!(result, pb::edit_result::Result::Success(_))),
        _ => false,
    }
}

fn todos(call: &pb::UpdateTodosToolCall) -> Vec<Todo> {
    let items = call.args.as_ref().map(|args| args.todos.as_slice());
    items
        .unwrap_or_default()
        .iter()
        .map(|todo| Todo {
            text: todo.content.clone(),
            state: match todo.status() {
                pb::TodoStatus::Completed => "completed",
                pb::TodoStatus::Cancelled => "cancelled",
                pb::TodoStatus::InProgress => "running",
                _ => "pending",
            },
        })
        .collect()
}

fn view(tool: &Tool) -> ToolView {
    let step = |kind, title: &str, detail: String| ToolView {
        kind,
        title: title.into(),
        detail,
        ..ToolView::default()
    };
    match tool {
        Tool::ShellToolCall(call) => {
            let args = call.args.clone().unwrap_or_default();
            ToolView {
                kind: "run",
                title: call
                    .description
                    .clone()
                    .filter(|text| !text.is_empty())
                    .unwrap_or_else(|| args.command.clone()),
                output: shell_output(call),
                command: args.command,
                ..ToolView::default()
            }
        }
        Tool::EditToolCall(call) => {
            let path = call.args.as_ref().map(|args| args.path.as_str());
            let mut view = step("edit", &file_name(path.unwrap_or_default()), String::new());
            view.path = path.unwrap_or_default().into();
            if let Some(pb::edit_result::Result::Success(done)) = call
                .result
                .as_ref()
                .and_then(|result| result.result.as_ref())
            {
                view.added = done.lines_added;
                view.removed = done.lines_removed;
            }
            view
        }
        Tool::DeleteToolCall(call) => {
            let path = call.args.as_ref().map(|args| args.path.as_str());
            step("edit", "Delete", file_name(path.unwrap_or_default()))
        }
        Tool::ReadToolCall(call) => {
            let path = call.args.as_ref().map(|args| args.path.as_str());
            let mut view = step("read", "Read", file_name(path.unwrap_or_default()));
            view.path = path.unwrap_or_default().into();
            view
        }
        Tool::LsToolCall(call) => {
            let path = call.args.as_ref().map(|args| args.path.as_str());
            step("search", "List", file_name(path.unwrap_or_default()))
        }
        Tool::GrepToolCall(call) => step(
            "search",
            "Grep",
            call.args
                .as_ref()
                .map(|args| args.pattern.clone())
                .unwrap_or_default(),
        ),
        Tool::GlobToolCall(call) => step(
            "search",
            "Find",
            call.args
                .as_ref()
                .map(|args| args.glob_pattern.clone())
                .unwrap_or_default(),
        ),
        Tool::SemSearchToolCall(call) => step(
            "search",
            "Search",
            call.args
                .as_ref()
                .map(|args| args.query.clone())
                .unwrap_or_default(),
        ),
        Tool::WebSearchToolCall(call) => step(
            "search",
            "Search the web",
            call.args
                .as_ref()
                .map(|args| args.search_term.clone())
                .unwrap_or_default(),
        ),
        Tool::WebFetchToolCall(call) => step(
            "tool",
            "Fetch",
            call.args
                .as_ref()
                .map(|args| args.url.clone())
                .unwrap_or_default(),
        ),
        Tool::McpToolCall(call) => {
            let args = call.args.clone().unwrap_or_default();
            step("tool", &args.tool_name, args.provider_identifier)
        }
        Tool::TaskToolCall(call) => step(
            "tool",
            "Subagent",
            call.args
                .as_ref()
                .map(|args| args.description.clone())
                .unwrap_or_default(),
        ),
        Tool::CreatePlanToolCall(call) => {
            let args = call.args.clone().unwrap_or_default();
            ToolView {
                kind: "tool",
                title: "Plan".into(),
                detail: args.name,
                output: args.plan,
                ..ToolView::default()
            }
        }
        Tool::UpdateTodosToolCall(_) => step("tool", "Todos", String::new()),
        Tool::AskQuestionToolCall(_) => step("tool", "Question", String::new()),
        Tool::SwitchModeToolCall(_) => step("tool", "Switch mode", String::new()),
        _ => step("tool", "Tool", String::new()),
    }
}

fn shell_output(call: &pb::ShellToolCall) -> String {
    use pb::shell_result::Result as Shell;
    let result = call
        .result
        .as_ref()
        .and_then(|result| result.result.as_ref());
    let (stdout, stderr) = match result {
        Some(Shell::Success(done)) => (&done.stdout, &done.stderr),
        Some(Shell::Failure(done)) => (&done.stdout, &done.stderr),
        _ => return String::new(),
    };
    tail([stdout.trim_end(), stderr.trim_end()].join("\n").trim())
}

/// What the agent stands still for. An unknown kind can be answered only on the computer.
fn asked(asked: &pb::AgentHostTurnAwaitingInput) -> Value {
    use pb::agent_host_approval_operation::Details;
    let view = |kind: &str, subject: &str, why: &str| json!({"id": asked.interaction_id, "kind": kind, "subject": subject, "why": why});
    match &asked.question {
        Some(Question::ExecApproval(request)) => {
            match request
                .operation
                .as_ref()
                .and_then(|it| it.details.as_ref())
            {
                Some(Details::Shell(it)) => view(
                    "command",
                    &it.command,
                    it.reason.as_deref().unwrap_or_default(),
                ),
                Some(Details::Write(it)) => view("write", &it.path, &it.reason),
                Some(Details::Read(it)) => {
                    view("read", &it.path, it.reason.as_deref().unwrap_or_default())
                }
                Some(Details::Delete(it)) => view("delete", &it.path, ""),
                Some(Details::Mcp(it)) => view(
                    "mcp",
                    &format!("{} {}", it.provider_identifier, it.tool_name),
                    it.reason.as_deref().unwrap_or_default(),
                ),
                None => view("unknown", "", ""),
            }
        }
        Some(Question::InteractionQuery(query)) => match &query.query {
            Some(Query::AskQuestionInteractionQuery(query)) => {
                let args = query.args.clone().unwrap_or_default();
                let mut view = view("questions", &args.title, "");
                view["list"] = args
                    .questions
                    .iter()
                    .map(|question| {
                        json!({
                            "id": question.id,
                            "text": question.prompt,
                            "multiple": question.allow_multiple,
                            "options": question.options.iter().map(|option| json!({"id": option.id, "label": option.label})).collect::<Vec<_>>(),
                        })
                    })
                    .collect();
                view
            }
            Some(Query::WebSearchRequestQuery(query)) => view(
                "web_search",
                query
                    .args
                    .as_ref()
                    .map(|args| args.search_term.as_str())
                    .unwrap_or_default(),
                "",
            ),
            Some(Query::WebFetchRequestQuery(query)) => view(
                "web_fetch",
                query
                    .args
                    .as_ref()
                    .map(|args| args.url.as_str())
                    .unwrap_or_default(),
                "",
            ),
            Some(Query::SwitchModeRequestQuery(query)) => {
                let args = query.args.clone().unwrap_or_default();
                view(
                    "switch_mode",
                    &args.target_mode_id,
                    args.explanation.as_deref().unwrap_or_default(),
                )
            }
            Some(Query::CreatePlanRequestQuery(query)) => {
                let args = query.args.clone().unwrap_or_default();
                view("plan", &args.name, &args.overview)
            }
            _ => view("unknown", "", ""),
        },
        _ => view("unknown", "", ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn update(message: Update) -> Event {
        Event::InteractionUpdate(pb::InteractionUpdate {
            message: Some(message),
        })
    }

    fn says(text: &str) -> Event {
        update(Update::TextDelta(pb::TextDeltaUpdate {
            text: text.into(),
            ..Default::default()
        }))
    }

    fn shell(command: &str, result: Option<pb::shell_result::Result>) -> pb::ToolCall {
        pb::ToolCall {
            tool: Some(Tool::ShellToolCall(pb::ShellToolCall {
                args: Some(pb::ShellArgs {
                    command: command.into(),
                    ..Default::default()
                }),
                result: result.map(|result| pb::ShellResult {
                    result: Some(result),
                    ..Default::default()
                }),
                ..Default::default()
            })),
            ..Default::default()
        }
    }

    fn runs(id: &str, call: pb::ToolCall) -> Event {
        update(Update::ToolCallStarted(pb::ToolCallStartedUpdate {
            call_id: id.into(),
            tool_call: Some(call),
            ..Default::default()
        }))
    }

    fn ran(id: &str, call: pb::ToolCall) -> Event {
        update(Update::ToolCallCompleted(pb::ToolCallCompletedUpdate {
            call_id: id.into(),
            tool_call: Some(call),
            ..Default::default()
        }))
    }

    fn shown(transcript: &mut Transcript) -> Value {
        transcript.flush_markdown();
        serde_json::to_value(transcript.rows()).unwrap()
    }

    #[test]
    fn copying_a_reply_preserves_markdown_during_streaming_and_replay() {
        let mut transcript = Transcript::default();
        transcript.apply(says("**one"));
        assert_eq!(shown(&mut transcript)[0]["text"], "**one");
        transcript.apply(says("**"));
        transcript.close();
        transcript.wrote("`two`");
        let rows = shown(&mut transcript);
        assert_eq!(rows[0]["text"], "**one**");
        assert_eq!(rows[1]["text"], "`two`");
    }

    #[test]
    fn streamed_text_grows_one_row_until_something_else_happens() {
        let mut transcript = Transcript::default();
        for event in [
            says("Hel"),
            says("lo"),
            runs("t", shell("ls", None)),
            says("Done"),
        ] {
            transcript.apply(event);
        }
        let rows = shown(&mut transcript);
        assert_eq!(rows.as_array().unwrap().len(), 3);
        assert_eq!(rows[0]["blocks"][0]["runs"][0]["text"], "Hello");
        assert_eq!(rows[1]["status"], "loading");
        assert_eq!(rows[2]["blocks"][0]["runs"][0]["text"], "Done");
    }

    #[test]
    fn a_finished_command_keeps_its_row_and_shows_its_output_or_failure() {
        let mut transcript = Transcript::default();
        transcript.apply(runs("a", shell("ls", None)));
        transcript.apply(runs("b", shell("false", None)));
        transcript.apply(ran(
            "a",
            shell(
                "ls",
                Some(pb::shell_result::Result::Success(pb::ShellSuccess {
                    stdout: "a.txt\n".into(),
                    ..Default::default()
                })),
            ),
        ));
        transcript.apply(ran(
            "b",
            shell(
                "false",
                Some(pb::shell_result::Result::Failure(pb::ShellFailure {
                    stderr: "no".into(),
                    ..Default::default()
                })),
            ),
        ));
        let rows = shown(&mut transcript);
        assert_eq!(rows.as_array().unwrap().len(), 2);
        assert_eq!(rows[0]["tool"]["output"], "a.txt");
        assert_eq!(rows[0].get("status"), None);
        assert_eq!(
            (&rows[1]["status"], &rows[1]["tool"]["output"]),
            (&json!("error"), &json!("no"))
        );
    }

    #[test]
    fn cursor_image_only_turn_survives_even_without_embedded_bytes() {
        let mut transcript = Transcript::default();
        transcript.restore(vec![pb::AgentConversationTurn {
            user_message: Some(pb::UserMessage {
                selected_context: Some(pb::SelectedContext {
                    selected_images: vec![pb::SelectedImage::default()],
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        }]);
        let rows = shown(&mut transcript);
        assert_eq!(rows[0]["kind"], "human");
        assert_eq!(rows[0]["images"], 1);
    }

    #[test]
    fn saved_turns_read_like_live_ones() {
        let mut transcript = Transcript::default();
        transcript.restore(vec![pb::AgentConversationTurn {
            user_message: Some(pb::UserMessage {
                text: "hi".into(),
                ..Default::default()
            }),
            steps: vec![pb::ConversationStep {
                message: Some(pb::conversation_step::Message::AssistantMessage(
                    pb::AssistantMessage {
                        text: "hello".into(),
                    },
                )),
            }],
            ..Default::default()
        }]);
        transcript.apply(says("again"));
        let rows = shown(&mut transcript);
        assert_eq!(rows[0]["text"], "hi");
        assert_eq!(rows[1]["blocks"][0]["runs"][0]["text"], "hello");
        assert_eq!(rows[2]["blocks"][0]["runs"][0]["text"], "again");
    }

    #[test]
    fn a_question_stays_until_it_is_resolved_or_its_turn_ends() {
        let ask = |id: &str| {
            Event::TurnAwaitingInput(pb::AgentHostTurnAwaitingInput {
                turn_id: "turn".into(),
                interaction_id: id.into(),
                question: Some(Question::ExecApproval(pb::AgentHostApprovalRequest {
                    operation: Some(pb::AgentHostApprovalOperation {
                        details: Some(pb::agent_host_approval_operation::Details::Shell(
                            pb::AgentHostApprovalShellDetails {
                                command: "rm x".into(),
                                reason: Some("why".into()),
                                ..Default::default()
                            },
                        )),
                    }),
                    ..Default::default()
                })),
                ..Default::default()
            })
        };
        let mut transcript = Transcript::default();
        transcript.apply(Event::TurnStarted(pb::AgentHostTurnStarted {
            turn_id: "turn".into(),
        }));
        transcript.apply(ask("a"));
        transcript.apply(ask("b"));
        assert_eq!(
            transcript.status()["asked"][0],
            json!({"id": "a", "kind": "command", "subject": "rm x", "why": "why"})
        );
        transcript.apply(Event::InteractionResolved(
            pb::AgentHostInteractionResolved {
                interaction_id: "a".into(),
                ..Default::default()
            },
        ));
        assert!(transcript.pending("a").is_none());
        transcript.apply(Event::TurnSettled(pb::AgentHostTurnSettled {
            turn_id: "turn".into(),
            outcome: pb::AgentHostTurnOutcome::Failed as i32,
            detail: Some("broke".into()),
        }));
        assert_eq!(
            transcript.status(),
            json!({"running": false, "error": "broke", "asked": []})
        );
    }

    #[test]
    fn cursor_live_deltas_stream_shell_edit_task_partial_and_summary_steps() {
        let mut transcript = Transcript::default();

        // 1. PartialToolCall creates a loading edit row immediately before ToolCallStarted.
        transcript.apply(update(Update::PartialToolCall(pb::PartialToolCallUpdate {
            call_id: "e1".into(),
            model_call_id: "m1".into(),
            tool_call: Some(pb::ToolCall {
                tool: Some(Tool::EditToolCall(pb::EditToolCall {
                    args: Some(pb::EditArgs {
                        path: "src/lib.rs".into(),
                        ..Default::default()
                    }),
                    ..Default::default()
                })),
                ..Default::default()
            }),
            args_text_delta: String::new(),
        })));
        // 2. EditToolCallDelta streams content live into that same row.
        transcript.apply(update(Update::ToolCallDelta(Box::new(
            pb::ToolCallDeltaUpdate {
                call_id: "e1".into(),
                model_call_id: "m1".into(),
                tool_call_delta: Some(Box::new(pb::ToolCallDelta {
                    delta: Some(pb::tool_call_delta::Delta::EditToolCallDelta(
                        pb::EditToolCallDelta {
                            stream_content_delta: "pub fn live() {}\n".into(),
                        },
                    )),
                })),
            },
        ))));

        // 3. Running shell tool receives ShellOutputDelta (stdout + stderr) AND ShellToolCallDelta.
        transcript.apply(runs("s1", shell("cargo test", None)));
        transcript.apply(update(Update::ShellOutputDelta(
            pb::ShellOutputDeltaUpdate {
                event: Some(pb::shell_output_delta_update::Event::Stdout(
                    pb::ShellStreamStdout {
                        data: "running 2 tests\n".into(),
                    },
                )),
            },
        )));
        transcript.apply(update(Update::ShellOutputDelta(
            pb::ShellOutputDeltaUpdate {
                event: Some(pb::shell_output_delta_update::Event::Stderr(
                    pb::ShellStreamStderr {
                        data: "warn: slow\n".into(),
                    },
                )),
            },
        )));
        transcript.apply(update(Update::ToolCallDelta(Box::new(
            pb::ToolCallDeltaUpdate {
                call_id: "s1".into(),
                model_call_id: String::new(),
                tool_call_delta: Some(Box::new(pb::ToolCallDelta {
                    delta: Some(pb::tool_call_delta::Delta::ShellToolCallDelta(
                        pb::ShellToolCallDelta {
                            delta: Some(pb::shell_tool_call_delta::Delta::Stdout(
                                pb::ShellToolCallStdoutDelta {
                                    content: "test result: ok\n".into(),
                                },
                            )),
                        },
                    )),
                })),
            },
        ))));

        // 4. TaskToolCallDelta streams nested subagent progress into the task tool row.
        transcript.apply(runs(
            "t1",
            pb::ToolCall {
                tool: Some(Tool::TaskToolCall(pb::TaskToolCall {
                    args: Some(pb::TaskArgs {
                        description: "Explore repo".into(),
                        ..Default::default()
                    }),
                    ..Default::default()
                })),
                ..Default::default()
            },
        ));
        transcript.apply(update(Update::ToolCallDelta(Box::new(
            pb::ToolCallDeltaUpdate {
                call_id: "t1".into(),
                model_call_id: String::new(),
                tool_call_delta: Some(Box::new(pb::ToolCallDelta {
                    delta: Some(pb::tool_call_delta::Delta::TaskToolCallDelta(Box::new(
                        pb::TaskToolCallDelta {
                            interaction_update: Some(Box::new(pb::InteractionUpdate {
                                message: Some(Update::TextDelta(pb::TextDeltaUpdate {
                                    text: "checked 3 files".into(),
                                    ..Default::default()
                                })),
                            })),
                        },
                    ))),
                })),
            },
        ))));

        // 5. SummaryStarted shows a live thinking step; SummaryCompleted finishes it.
        transcript.apply(update(Update::SummaryStarted(pb::SummaryStartedUpdate {})));
        let live_rows = shown(&mut transcript);
        assert_eq!(live_rows.as_array().unwrap().len(), 4);
        assert_eq!(live_rows[0]["status"], "loading");
        assert_eq!(live_rows[0]["tool"]["kind"], "edit");
        assert_eq!(live_rows[0]["tool"]["path"], "src/lib.rs");
        assert_eq!(live_rows[0]["tool"]["output"], "pub fn live() {}\n");
        assert_eq!(
            live_rows[1]["tool"]["output"],
            "running 2 tests\nwarn: slow\ntest result: ok\n"
        );
        assert_eq!(live_rows[2]["tool"]["output"], "checked 3 files");
        assert_eq!(live_rows[3]["kind"], "thinking");
        assert_eq!(live_rows[3]["status"], "loading");

        transcript.apply(update(Update::SummaryCompleted(
            pb::SummaryCompletedUpdate { hook_message: None },
        )));
        let done_rows = shown(&mut transcript);
        assert_eq!(done_rows[3].get("status"), None);
    }

    #[test]
    fn turn_settled_clears_loading_on_all_open_tools_and_thinking_rows() {
        let mut transcript = Transcript::default();
        transcript.apply(Event::TurnStarted(pb::AgentHostTurnStarted {
            turn_id: "t1".into(),
        }));
        transcript.apply(update(Update::ThinkingDelta(pb::ThinkingDeltaUpdate {
            text: "analyzing".into(),
            ..Default::default()
        })));
        transcript.apply(runs("a", shell("sleep 10", None)));
        transcript.apply(runs("b", shell("sleep 20", None)));
        transcript.apply(Event::TurnSettled(pb::AgentHostTurnSettled {
            turn_id: String::new(),
            outcome: pb::AgentHostTurnOutcome::Failed as i32,
            detail: Some("interrupted".into()),
        }));
        assert_eq!(transcript.status()["running"], false);
        assert_eq!(transcript.status()["error"], "interrupted");
        for row in transcript.rows() {
            assert_ne!(
                row.status(),
                Some("loading"),
                "open row {} ({}) must not remain loading after TurnSettled",
                row.key,
                row.kind()
            );
        }
    }

    #[test]
    fn text_deltas_defer_markdown_parsing_until_flush_or_close() {
        let mut transcript = Transcript::default();
        for _ in 0..100 {
            transcript.push_text_delta("hello **world** ");
        }
        assert_eq!(
            transcript.markdown_parses, 0,
            "streaming tokens must not reparse markdown O(N^2) on every delta"
        );
        transcript.close();
        assert_eq!(transcript.markdown_parses, 1);
        assert_eq!(
            transcript.rows()[0].blocks,
            markdown::blocks(&"hello **world** ".repeat(100))
        );
    }
}
