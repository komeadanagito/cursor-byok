//! Tracks running Tool executions and coordinates cancellation and cleanup.
use std::{
    collections::{HashMap, HashSet},
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc,
    },
};

use tokio::sync::{Mutex, OwnedMutexGuard};

use crate::{cursor::protocol::proto::agent::v1 as pb, model::ToolCall, Error, Result};

use super::{
    edit::EditWrite,
    semantic_search::{IndexWarmups, SearchStage},
};

type LocalCommandGrant = String;

#[derive(Clone, Default)]
pub struct CursorToolRuntime {
    next_id: Arc<AtomicU32>,
    execs: Arc<Mutex<HashMap<u32, PendingExec>>>,
    interactions: Arc<Mutex<HashMap<u32, PendingInteraction>>>,
    completed: Arc<Mutex<HashMap<u32, String>>>,
    interrupted: Arc<Mutex<HashSet<u32>>>,
    search_install: Arc<Mutex<()>>,
    pub(super) index_warmups: IndexWarmups,
    pub(crate) local_command_grants: Arc<Mutex<HashSet<LocalCommandGrant>>>,
}

pub(crate) struct PendingExec {
    pub call: ToolCall,
    pub context: ExecContext,
    pub started_at_ms: u64,
    pub stdout: String,
    pub stderr: String,
    pub stage: ExecStage,
}

pub(crate) enum ExecStage {
    Direct,
    DynamicMcp(pb::McpToolDefinition),
    EditRead,
    EditWrite(EditWrite),
    Search(SearchStage),
}

impl ExecStage {
    pub(crate) fn is_index_warmup(&self) -> bool {
        matches!(self, Self::Search(stage) if stage.is_warmup())
    }

    pub(crate) fn into_search(self) -> Option<SearchStage> {
        match self {
            Self::Search(stage) => Some(stage),
            _ => None,
        }
    }
}

/// Machine named by the current composer's workspace URI in Cursor's desktop state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum WorkspaceLocation {
    #[default]
    Unknown,
    Local,
    Ssh(String),
}

#[derive(Clone, Debug, Default)]
pub struct ExecContext {
    pub conversation_id: String,
    pub root_conversation_id: String,
    pub default_subagent_model: String,
    pub subagent_model: Option<SubagentModel>,
    pub allow_subagents: bool,
    pub subagents_disabled: bool,
    /// The user's configured models; the model never sees their ids, so a
    /// subagent model it names must be resolved back to one of these.
    pub subagent_choices: Vec<SubagentChoice>,
    pub semantic_search_disabled: bool,
    pub terminals_folder: String,
    pub os_version: String,
    pub project_folder: String,
    pub workspace_paths: Vec<String>,
    pub workspace_location: WorkspaceLocation,
    pub admin_command_denylist: Vec<String>,
    pub mcp_routes: McpRoutes,
    pub minimal_mode: bool,
}

pub type McpRoutes = HashMap<(String, String), McpRoute>;

#[derive(Clone, Debug)]
pub struct McpRoute {
    pub name: String,
    pub provider_identifier: String,
    pub tool_name: String,
    pub description: String,
}

#[derive(Clone, Debug)]
pub enum SubagentModel {
    Model(String),
    Disabled,
}

/// One of the user's models as a subagent can request it. `id` is the BYOK id
/// the subagent Run must carry; `model_id` and `display_name` are what the
/// model can learn from the picker and therefore what it may pass to Task.
#[derive(Clone, Debug, PartialEq)]
pub struct SubagentChoice {
    pub id: String,
    pub model_id: String,
    pub display_name: String,
}

impl ExecContext {
    /// Keep the direct function name in model history, but dispatch descriptor-only
    /// tools via the existing MCP RPC and browser cards.
    pub(super) fn route_minimal_mcp(
        &self,
        call: &ToolCall,
        definition: &pb::McpToolDefinition,
    ) -> Option<ToolCall> {
        if !self.minimal_mode {
            return None;
        }
        let ((server, tool), _) = self.mcp_routes.iter().find(|(_, route)| {
            route.name == definition.name
                && route.provider_identifier == definition.provider_identifier
                && route.tool_name == definition.tool_name
        })?;
        let arguments = serde_json::json!({
            "server": server,
            "toolName": tool,
            "arguments": call.arguments,
        });
        Some(ToolCall {
            name: "CallMcpTool".into(),
            arguments_text: arguments.to_string(),
            arguments,
            ..call.clone()
        })
    }

    pub fn task_disabled(&self, call: &ToolCall) -> bool {
        if !call.name.eq_ignore_ascii_case("Task") {
            return false;
        }
        self.subagents_disabled || matches!(self.subagent_model, Some(SubagentModel::Disabled))
    }

    pub fn prepare_call(&self, call: &ToolCall) -> Result<ToolCall> {
        if !call.name.eq_ignore_ascii_case("Task") {
            return Ok(call.clone());
        }
        let arguments = call
            .arguments
            .as_object()
            .ok_or_else(|| Error::Protocol("Task arguments must be a JSON object".into()))?;
        let subagent_type = arguments
            .get("subagent_type")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("generalPurpose");
        if self.task_disabled(call) {
            return Ok(call.clone());
        }
        let model = match &self.subagent_model {
            Some(SubagentModel::Model(model)) => model.clone(),
            Some(SubagentModel::Disabled) => unreachable!("disabled Task returned above"),
            None => match arguments
                .get("model")
                .and_then(serde_json::Value::as_str)
                .filter(|model| *model != "inherit")
            {
                Some(requested) => self.resolve_subagent_model(subagent_type, requested)?,
                None => self.default_subagent_model.clone(),
            },
        };
        if model.is_empty() {
            return Err(Error::Protocol(format!(
                "Task subagent type {subagent_type} has no model"
            )));
        }
        let mut prepared = call.clone();
        prepared
            .arguments
            .as_object_mut()
            .expect("Task arguments were validated")
            .insert("model".into(), serde_json::Value::String(model));
        Ok(prepared)
    }

    /// Resolves the name the model passed for a subagent back to a BYOK model
    /// id; the model sees names, while a subagent Run routes locally only when
    /// it carries the BYOK id. Unknown names pass through so a Cursor model
    /// slug can still reach its official upstream.
    fn resolve_subagent_model(&self, subagent_type: &str, requested: &str) -> Result<String> {
        if let Some(exact) = self
            .subagent_choices
            .iter()
            .find(|choice| choice.id == requested)
        {
            return Ok(exact.id.clone());
        }
        let named = |choice: &&SubagentChoice| {
            choice.display_name.eq_ignore_ascii_case(requested)
                || choice.model_id.eq_ignore_ascii_case(requested)
                || choice
                    .model_id
                    .rsplit('/')
                    .next()
                    .is_some_and(|tail| tail.eq_ignore_ascii_case(requested))
        };
        let mut matches = self
            .subagent_choices
            .iter()
            .filter(named)
            .collect::<Vec<_>>();
        // A shorthand like "swe" names no model exactly; fall back to a
        // case-insensitive substring so it resolves (or lists candidates)
        // instead of reaching the upstream as an unknown id.
        if matches.is_empty() {
            let needle = requested.to_lowercase();
            matches = self
                .subagent_choices
                .iter()
                .filter(|choice| {
                    choice.display_name.to_lowercase().contains(&needle)
                        || choice.model_id.to_lowercase().contains(&needle)
                })
                .collect();
        }
        match matches.as_slice() {
            [] => Ok(requested.to_string()),
            [choice] => Ok(choice.id.clone()),
            choices => {
                let candidates = choices
                    .iter()
                    .map(|choice| format!("{} ({})", choice.display_name, choice.model_id))
                    .collect::<Vec<_>>()
                    .join(", ");
                Err(Error::Protocol(format!(
                    "Task subagent model {requested} for {subagent_type} matches several configured models: {candidates}. Retry with an exact model id."
                )))
            }
        }
    }
}

pub(crate) struct PendingInteraction {
    pub call: ToolCall,
    pub started_at_ms: u64,
    /// Where files the interaction writes go; empty where no context was there.
    pub project_folder: String,
    pub local_command_scope: Option<String>,
}

impl CursorToolRuntime {
    pub(crate) fn next_run(&self) -> Self {
        Self {
            next_id: self.next_id.clone(),
            execs: Arc::new(Mutex::new(HashMap::new())),
            interactions: Arc::new(Mutex::new(HashMap::new())),
            completed: Arc::new(Mutex::new(HashMap::new())),
            interrupted: self.interrupted.clone(),
            search_install: self.search_install.clone(),
            index_warmups: IndexWarmups::default(),
            local_command_grants: self.local_command_grants.clone(),
        }
    }

    pub async fn reserve_exec(&self, call: &ToolCall, context: &ExecContext) -> Result<u32> {
        self.reserve_exec_stage(call, context, ExecStage::Direct, None)
            .await
    }

    pub(crate) async fn reserve_dynamic_mcp(
        &self,
        call: &ToolCall,
        context: &ExecContext,
        definition: &pb::McpToolDefinition,
    ) -> Result<u32> {
        self.reserve_exec_stage(
            call,
            context,
            ExecStage::DynamicMcp(definition.clone()),
            None,
        )
        .await
    }

    pub(crate) async fn reserve_edit_read(
        &self,
        call: &ToolCall,
        context: &ExecContext,
    ) -> Result<u32> {
        self.reserve_exec_stage(call, context, ExecStage::EditRead, None)
            .await
    }

    pub(crate) async fn reserve_edit_write(
        &self,
        call: &ToolCall,
        context: &ExecContext,
        write: EditWrite,
        started_at_ms: u64,
    ) -> Result<u32> {
        self.reserve_exec_stage(
            call,
            context,
            ExecStage::EditWrite(write),
            Some(started_at_ms),
        )
        .await
    }

    pub(crate) async fn reserve_search(
        &self,
        call: &ToolCall,
        context: &ExecContext,
        stage: SearchStage,
        started_at_ms: u64,
    ) -> Result<u32> {
        self.reserve_exec_stage(call, context, ExecStage::Search(stage), Some(started_at_ms))
            .await
    }

    pub(crate) async fn is_search(&self, id: u32) -> bool {
        self.execs
            .lock()
            .await
            .get(&id)
            .is_some_and(|entry| matches!(entry.stage, ExecStage::Search(_)))
    }

    pub(crate) fn try_install_turn(&self) -> Option<OwnedMutexGuard<()>> {
        self.search_install.clone().try_lock_owned().ok()
    }

    pub(crate) async fn install_turn(&self) -> OwnedMutexGuard<()> {
        self.search_install.clone().lock_owned().await
    }

    async fn reserve_exec_stage(
        &self,
        call: &ToolCall,
        context: &ExecContext,
        stage: ExecStage,
        started_at_ms: Option<u64>,
    ) -> Result<u32> {
        let id = self.next_id()?;
        self.execs.lock().await.insert(
            id,
            PendingExec {
                call: call.clone(),
                context: context.clone(),
                started_at_ms: started_at_ms.unwrap_or_else(now_ms),
                stdout: String::new(),
                stderr: String::new(),
                stage,
            },
        );
        Ok(id)
    }

    pub async fn reserve_interaction(&self, call: &ToolCall, project_folder: &str) -> Result<u32> {
        self.reserve_scoped_interaction(call, project_folder, None)
            .await
    }

    pub(crate) async fn reserve_scoped_interaction(
        &self,
        call: &ToolCall,
        project_folder: &str,
        local_command_scope: Option<String>,
    ) -> Result<u32> {
        let id = self.next_id()?;
        self.interactions.lock().await.insert(
            id,
            PendingInteraction {
                call: call.clone(),
                started_at_ms: now_ms(),
                project_folder: project_folder.to_owned(),
                local_command_scope,
            },
        );
        Ok(id)
    }

    pub async fn exec_call(&self, id: u32) -> Option<ToolCall> {
        self.execs
            .lock()
            .await
            .get(&id)
            .map(|entry| entry.call.clone())
    }

    pub async fn append_stdout(&self, id: u32, data: &str) -> bool {
        let mut entries = self.execs.lock().await;
        let Some(entry) = entries.get_mut(&id) else {
            return false;
        };
        entry.stdout.push_str(data);
        true
    }

    pub async fn append_stderr(&self, id: u32, data: &str) -> bool {
        let mut entries = self.execs.lock().await;
        let Some(entry) = entries.get_mut(&id) else {
            return false;
        };
        entry.stderr.push_str(data);
        true
    }

    pub(crate) async fn take_exec(&self, id: u32) -> Option<PendingExec> {
        let pending = self.execs.lock().await.remove(&id);
        if let Some(pending) = &pending {
            self.completed
                .lock()
                .await
                .insert(id, pending.call.call_id.clone());
        }
        pending
    }

    pub(crate) async fn take_interaction(&self, id: u32) -> Option<PendingInteraction> {
        let pending = self.interactions.lock().await.remove(&id);
        if let Some(pending) = &pending {
            self.completed
                .lock()
                .await
                .insert(id, pending.call.call_id.clone());
        }
        pending
    }

    pub async fn completed_call(&self, id: u32) -> Option<String> {
        self.completed.lock().await.get(&id).cloned()
    }

    pub async fn is_interrupted(&self, id: u32) -> bool {
        self.interrupted.lock().await.contains(&id)
    }

    pub async fn clear_completed(&self) {
        self.completed.lock().await.clear();
    }

    pub async fn discard_exec(&self, id: u32) {
        self.execs.lock().await.remove(&id);
    }

    pub async fn discard_interaction(&self, id: u32) {
        self.interactions.lock().await.remove(&id);
    }

    pub async fn drain_running(&self) -> Vec<u32> {
        let mut entries = self.execs.lock().await;
        let mut ids = entries.drain().map(|(id, _)| id).collect::<Vec<_>>();
        ids.sort_unstable();
        self.interactions.lock().await.clear();
        self.completed.lock().await.clear();
        self.interrupted.lock().await.clear();
        ids
    }

    pub async fn interrupt_for_run_replacement(&self) -> Vec<u32> {
        let mut execs = self.execs.lock().await;
        let mut abort_ids = execs.keys().copied().collect::<Vec<_>>();
        let mut interrupted_ids = abort_ids.clone();
        execs.clear();
        drop(execs);

        let mut interactions = self.interactions.lock().await;
        interrupted_ids.extend(interactions.keys().copied());
        interactions.clear();
        drop(interactions);

        self.completed.lock().await.clear();
        self.interrupted.lock().await.extend(interrupted_ids);
        abort_ids.sort_unstable();
        abort_ids
    }

    pub async fn interrupt_for_message(&self) -> Vec<u32> {
        let (abort_ids, interrupted_ids) = {
            let mut entries = self.execs.lock().await;
            let mut abort_ids = Vec::new();
            let mut interrupted_ids = Vec::new();
            entries.retain(|id, entry| {
                interrupted_ids.push(*id);
                let keep_running = entry.call.name.eq_ignore_ascii_case("Task");
                if !keep_running {
                    abort_ids.push(*id);
                }
                keep_running
            });
            (abort_ids, interrupted_ids)
        };
        let interaction_ids = {
            let mut interactions = self.interactions.lock().await;
            let ids = interactions.keys().copied().collect::<Vec<_>>();
            interactions.clear();
            ids
        };
        let mut interrupted = self.interrupted.lock().await;
        interrupted.extend(interrupted_ids);
        interrupted.extend(interaction_ids);
        let mut abort_ids = abort_ids;
        abort_ids.sort_unstable();
        abort_ids
    }

    pub async fn running_exec_ids(&self) -> Vec<u32> {
        let mut ids = self.execs.lock().await.keys().copied().collect::<Vec<_>>();
        ids.sort_unstable();
        ids
    }

    pub async fn running_task_exec_id(&self, call_id: &str) -> Option<u32> {
        self.execs
            .lock()
            .await
            .iter()
            .filter_map(|(id, entry)| {
                (entry.call.call_id == call_id && entry.call.name.eq_ignore_ascii_case("Task"))
                    .then_some(*id)
            })
            .min()
    }

    fn next_id(&self) -> Result<u32> {
        self.next_id
            .fetch_add(1, Ordering::Relaxed)
            .checked_add(1)
            .ok_or_else(|| Error::Protocol("Cursor message id space exhausted".into()))
    }
}

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn choice(id: &str, model_id: &str, display_name: &str) -> SubagentChoice {
        SubagentChoice {
            id: id.into(),
            model_id: model_id.into(),
            display_name: display_name.into(),
        }
    }

    fn context() -> ExecContext {
        ExecContext {
            default_subagent_model: "magpie-aW5oZXJpdGVk".into(),
            subagent_choices: vec![
                choice(
                    "magpie-Y29kZXgvZ3B0LTYuMi1zb2w",
                    "codex/gpt-6.2-sol",
                    "GPT 6.2 Sol",
                ),
                choice(
                    "magpie-bW95dXUtdWx0cmFmYXN0L2dwdC02LjItc29s",
                    "moyuu-ultrafast/gpt-6.2-sol",
                    "GPT 6.2 Sol Ultrafast",
                ),
                choice("byok-0123456789abcdef", "opus-5-5", "My Opus"),
                choice("byok-swe2", "devin/swe-2", "SWE-2"),
                choice("byok-swe21", "devin/swe-2-1", "SWE-2.1"),
                choice("byok-sweflash", "devin/swe-flash", "SWE Flash"),
            ],
            ..Default::default()
        }
    }

    fn task_call(model: &str) -> ToolCall {
        ToolCall {
            index: 0,
            call_id: "call-task".into(),
            model_call_id: "model:0".into(),
            name: "Task".into(),
            arguments_text: "{}".into(),
            arguments: json!({
                "description": "Explore",
                "prompt": "Look around",
                "subagent_type": "generalPurpose",
                "model": model,
            }),
            argument_error: None,
        }
    }

    fn prepared_model(prepared: &ToolCall) -> &str {
        prepared.arguments["model"]
            .as_str()
            .expect("prepared Task keeps a model argument")
    }

    #[test]
    fn a_subagent_model_named_by_its_display_name_runs_on_the_byok_model() {
        let prepared = context().prepare_call(&task_call("My Opus")).unwrap();
        assert_eq!(prepared_model(&prepared), "byok-0123456789abcdef");
    }

    #[test]
    fn a_subagent_model_named_by_its_full_model_id_runs_on_the_byok_model() {
        let prepared = context()
            .prepare_call(&task_call("moyuu-ultrafast/gpt-6.2-sol"))
            .unwrap();
        assert_eq!(
            prepared_model(&prepared),
            "magpie-bW95dXUtdWx0cmFmYXN0L2dwdC02LjItc29s"
        );
    }

    #[test]
    fn a_subagent_model_named_by_its_tail_runs_on_the_byok_model() {
        let prepared = context().prepare_call(&task_call("opus-5-5")).unwrap();
        assert_eq!(prepared_model(&prepared), "byok-0123456789abcdef");
    }

    #[test]
    fn a_subagent_model_name_matches_case_insensitively() {
        let prepared = context().prepare_call(&task_call("my opus")).unwrap();
        assert_eq!(prepared_model(&prepared), "byok-0123456789abcdef");
        let prepared = context()
            .prepare_call(&task_call("MOYUU-ULTRAFAST/GPT-6.2-SOL"))
            .unwrap();
        assert_eq!(
            prepared_model(&prepared),
            "magpie-bW95dXUtdWx0cmFmYXN0L2dwdC02LjItc29s"
        );
    }

    #[test]
    fn an_ambiguous_subagent_model_name_lists_the_candidates() {
        let error = context()
            .prepare_call(&task_call("gpt-6.2-sol"))
            .expect_err("a tail shared by two models cannot pick one silently");
        let Error::Protocol(message) = error else {
            panic!("an ambiguous name must fail as a tool validation error")
        };
        for candidate in [
            "GPT 6.2 Sol (codex/gpt-6.2-sol)",
            "GPT 6.2 Sol Ultrafast (moyuu-ultrafast/gpt-6.2-sol)",
        ] {
            assert!(
                message.contains(candidate),
                "missing {candidate} in: {message}"
            );
        }
        assert!(
            message.contains("gpt-6.2-sol"),
            "names the request: {message}"
        );
    }

    #[test]
    fn a_shorthand_subagent_model_matches_by_substring() {
        // "swe" is contained in three models, so the error must list them all
        // for the model to retry with an exact one (never an upstream "unknown
        // model id").
        let error = context()
            .prepare_call(&task_call("swe"))
            .expect_err("a shorthand shared by several models cannot pick one silently");
        let Error::Protocol(message) = error else {
            panic!("an ambiguous shorthand must fail as a tool validation error")
        };
        for candidate in [
            "SWE-2 (devin/swe-2)",
            "SWE-2.1 (devin/swe-2-1)",
            "SWE Flash (devin/swe-flash)",
        ] {
            assert!(
                message.contains(candidate),
                "missing {candidate} in: {message}"
            );
        }
    }

    #[test]
    fn a_unique_substring_subagent_model_resolves() {
        let prepared = context().prepare_call(&task_call("flash")).unwrap();
        assert_eq!(
            prepared_model(&prepared),
            "byok-sweflash",
            "only SWE Flash contains 'flash'"
        );
    }

    #[test]
    fn an_exact_byok_id_stays_unchanged() {
        let prepared = context()
            .prepare_call(&task_call("magpie-Y29kZXgvZ3B0LTYuMi1zb2w"))
            .unwrap();
        assert_eq!(prepared_model(&prepared), "magpie-Y29kZXgvZ3B0LTYuMi1zb2w");
    }

    #[test]
    fn an_unknown_subagent_model_passes_through_unchanged() {
        let prepared = context()
            .prepare_call(&task_call("claude-opus-5-thinking-high"))
            .unwrap();
        assert_eq!(prepared_model(&prepared), "claude-opus-5-thinking-high");
    }

    #[test]
    fn an_inherited_subagent_model_keeps_the_run_default() {
        let prepared = context().prepare_call(&task_call("inherit")).unwrap();
        assert_eq!(prepared_model(&prepared), "magpie-aW5oZXJpdGVk");
        let mut omitted = task_call("inherit");
        omitted.arguments.as_object_mut().unwrap().remove("model");
        let prepared = context().prepare_call(&omitted).unwrap();
        assert_eq!(prepared_model(&prepared), "magpie-aW5oZXJpdGVk");
    }

    #[test]
    fn a_subagent_model_override_skips_name_resolution() {
        let mut context = context();
        context.subagent_model = Some(SubagentModel::Model("magpie-b3ZlcnJpZGU".into()));
        let prepared = context.prepare_call(&task_call("My Opus")).unwrap();
        assert_eq!(prepared_model(&prepared), "magpie-b3ZlcnJpZGU");
    }
}
