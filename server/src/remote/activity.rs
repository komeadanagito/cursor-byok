//! Maps live Cursor and local agent state into T3 activity phases and their original timestamps.
use serde::{Deserialize, Serialize};

use super::agents::{AgentSessionState, TurnOutcome};
use crate::cursor::protocol::proto::agent::v1::AgentHostSessionStatus;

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

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(super) struct Row {
    pub phase: Phase,
    pub updated_at_ms: i64,
}

impl Row {
    pub(super) fn cursor(status: AgentHostSessionStatus, updated_at_ms: i64) -> Option<Self> {
        let phase = match status {
            AgentHostSessionStatus::Running => Phase::Running,
            AgentHostSessionStatus::AwaitingInput => Phase::WaitingForInput,
            // Cursor's overview carries no turn outcome. Idle is not proof of completion.
            _ => return None,
        };
        Some(Self {
            phase,
            updated_at_ms,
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
        })
    }

    pub(super) fn recent(self, now: i64) -> bool {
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

    pub(super) fn priority(self) -> u8 {
        match self.phase {
            Phase::WaitingForApproval | Phase::WaitingForInput => 0,
            Phase::Starting | Phase::Running => 1,
            Phase::Stale => 2,
            Phase::Completed | Phase::Failed => 3,
        }
    }
}
