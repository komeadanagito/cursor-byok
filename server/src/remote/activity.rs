//! Maps live Cursor and local agent state into T3 activity rows and their original timestamps.
use serde::{Deserialize, Serialize};

use super::{
    agents::{AgentSessionState, TurnOutcome},
    transcript::file_name,
};
use crate::cursor::protocol::proto::agent::v1::AgentHostSessionStatus;

const MAX_TITLE_CHARS: usize = 120;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub(super) enum Phase {
    WaitingForApproval,
    WaitingForInput,
    Starting,
    Running,
    Stale,
    Completed,
    Failed,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(super) struct Row {
    pub phase: Phase,
    pub updated_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

fn clean_title(raw: &str) -> Option<String> {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    if collapsed.chars().count() <= MAX_TITLE_CHARS {
        return Some(collapsed);
    }
    let prefix: String = collapsed.chars().take(MAX_TITLE_CHARS - 1).collect();
    Some(format!("{}…", prefix.trim_end()))
}

fn project_basename(workspace: &str) -> Option<String> {
    let trimmed = workspace.trim();
    if trimmed.is_empty() {
        return None;
    }
    clean_title(&file_name(trimmed))
}

impl Row {
    pub(super) fn cursor(status: AgentHostSessionStatus, updated_at_ms: i64) -> Option<Self> {
        Self::cursor_detailed("", None, None, status, updated_at_ms)
    }

    pub(super) fn cursor_detailed(
        session_id: &str,
        workspace: Option<&str>,
        title: Option<&str>,
        status: AgentHostSessionStatus,
        updated_at_ms: i64,
    ) -> Option<Self> {
        let phase = match status {
            AgentHostSessionStatus::Running => Phase::Running,
            AgentHostSessionStatus::AwaitingInput => Phase::WaitingForInput,
            // Cursor's overview carries no turn outcome. Idle is not proof of completion.
            _ => return None,
        };
        let thread_id = (!session_id.trim().is_empty()).then(|| session_id.to_owned());
        Some(Self {
            phase,
            updated_at_ms,
            thread_id,
            project_title: workspace.and_then(project_basename),
            thread_title: title.and_then(clean_title),
            agent: Some("cursor".to_owned()),
        })
    }

    pub(super) fn local(agent: &AgentSessionState) -> Option<Self> {
        let phase = if !agent.pending_responders.is_empty() {
            if agent.transcript.has_approval() {
                Phase::WaitingForApproval
            } else {
                Phase::WaitingForInput
            }
        } else if let Some(turn) = agent.transcript.running() {
            if turn.is_empty() {
                Phase::Starting
            } else {
                Phase::Running
            }
        } else {
            match agent.last_outcome? {
                TurnOutcome::Completed => Phase::Completed,
                TurnOutcome::Failed => Phase::Failed,
            }
        };
        Some(Self {
            phase,
            updated_at_ms: agent.updated_ms,
            thread_id: (!agent.id.trim().is_empty()).then(|| agent.id.clone()),
            project_title: project_basename(&agent.workspace),
            thread_title: clean_title(&agent.title),
            agent: Some(agent.agent.as_str().to_owned()),
        })
    }

    pub(super) fn recent(&self, now: i64) -> bool {
        // T3 agentActivityPayloads and agentActivityAggregate use separate working,
        // waiting and terminal lifetimes. A retransmission never resets that clock.
        let ttl = match self.phase {
            Phase::Starting | Phase::Running => 2 * 60 * 60 * 1_000,
            Phase::WaitingForApproval | Phase::WaitingForInput | Phase::Stale => {
                24 * 60 * 60 * 1_000
            }
            Phase::Completed | Phase::Failed => 15 * 60 * 1_000,
        };
        self.updated_at_ms > 0
            && self.updated_at_ms <= now.saturating_add(60_000)
            && now.saturating_sub(self.updated_at_ms) <= ttl
    }

    pub(super) fn priority(&self) -> u8 {
        match self.phase {
            Phase::WaitingForApproval | Phase::WaitingForInput => 0,
            Phase::Starting | Phase::Running => 1,
            Phase::Stale => 2,
            Phase::Completed | Phase::Failed => 3,
        }
    }
}
