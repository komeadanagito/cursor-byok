//! Projects active agent rows into T3-aligned aggregate states, priorities, and expiry windows.
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

pub(crate) const MAX_ROWS: usize = 256;
pub(crate) const MAX_ACTIVITY_ROWS: usize = 5;
pub(crate) const MAX_SUMMARY_TEXT_LENGTH: usize = 120;
pub(crate) const RUNNING_TTL_MS: i64 = 2 * 60 * 60 * 1_000;
pub(crate) const WAITING_TTL_MS: i64 = 24 * 60 * 60 * 1_000;
pub(crate) const TERMINAL_TTL_MS: i64 = 15 * 60 * 1_000;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Phase {
    Starting,
    Running,
    WaitingForApproval,
    WaitingForInput,
    Stale,
    Completed,
    Failed,
}

impl Phase {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Running => "running",
            Self::WaitingForApproval => "waiting_for_approval",
            Self::WaitingForInput => "waiting_for_input",
            Self::Stale => "stale",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }

    pub(crate) fn parse(raw: &str) -> Option<Self> {
        match raw {
            "starting" => Some(Self::Starting),
            "running" => Some(Self::Running),
            "waiting_for_approval" => Some(Self::WaitingForApproval),
            "waiting_for_input" => Some(Self::WaitingForInput),
            "stale" => Some(Self::Stale),
            "completed" => Some(Self::Completed),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }

    pub(crate) fn status_label(self) -> &'static str {
        match self {
            Self::WaitingForApproval => "Approval",
            Self::WaitingForInput => "Input",
            Self::Completed => "Done",
            Self::Failed => "Failed",
            Self::Starting => "Connecting",
            Self::Running => "Working",
            Self::Stale => "Waiting",
        }
    }

    pub(crate) fn priority(self) -> u8 {
        match self {
            Self::WaitingForApproval | Self::WaitingForInput => 0,
            Self::Failed => 1,
            Self::Starting | Self::Running => 2,
            Self::Stale | Self::Completed => 3,
        }
    }

    pub(crate) fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed)
    }

    pub(crate) fn is_attention(self) -> bool {
        matches!(self, Self::WaitingForApproval | Self::WaitingForInput)
    }

    pub(crate) fn ttl_ms(self) -> i64 {
        match self {
            Self::Starting | Self::Running => RUNNING_TTL_MS,
            Self::WaitingForApproval | Self::WaitingForInput | Self::Stale => WAITING_TTL_MS,
            Self::Completed | Self::Failed => TERMINAL_TTL_MS,
        }
    }
}

/// Wire row sent by QueryOne hosts over the outbound reverse tunnel.
/// Unknown fields are rejected so hosts cannot smuggle unvetted metadata.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WireRow {
    pub phase: Phase,
    pub updated_at_ms: i64,
    #[serde(default)]
    pub thread_id: Option<String>,
    #[serde(default)]
    pub project_title: Option<String>,
    #[serde(default)]
    pub thread_title: Option<String>,
    #[serde(default)]
    pub agent: Option<String>,
}

impl WireRow {
    pub(crate) fn valid(&self, latest_ms: i64) -> bool {
        if !(1..=latest_ms).contains(&self.updated_at_ms) {
            return false;
        }
        if let Some(agent) = &self.agent {
            if !matches!(
                agent.as_str(),
                "cursor" | "claude" | "codex" | "antigravity"
            ) {
                return false;
            }
        }
        if let Some(id) = &self.thread_id {
            if id.trim().is_empty() || id.len() > 256 || id.contains(['\n', '\r', '\t']) {
                return false;
            }
        }
        true
    }
}

#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
pub(crate) struct Counts {
    pub running: u16,
    pub waiting_for_approval: u16,
    pub waiting_for_input: u16,
    pub completed: u16,
    pub failed: u16,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AggregateRow {
    pub environment_id: String,
    pub thread_id: String,
    pub project_title: String,
    pub thread_title: String,
    pub model_title: String,
    pub phase: Phase,
    pub status: String,
    pub updated_at_ms: i64,
    pub deep_link: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AggregateState {
    pub title: String,
    pub subtitle: String,
    pub active_count: u16,
    pub updated_at_ms: i64,
    pub activities: Vec<AggregateRow>,
}

#[derive(Clone, Debug)]
pub(crate) struct StoredActivityRow {
    pub environment_id: String,
    pub thread_id: String,
    pub project_title: String,
    pub thread_title: String,
    pub agent: String,
    pub phase: Phase,
    pub updated_at_ms: i64,
}

pub(crate) fn now_ms() -> i64 {
    UNIX_EPOCH.elapsed().unwrap_or_default().as_millis() as i64
}

pub(crate) fn truncate_text(value: &str, max_chars: usize) -> String {
    let cleaned = value.split_whitespace().collect::<Vec<_>>().join(" ");
    let count = cleaned.chars().count();
    if count <= max_chars {
        return cleaned;
    }
    let keep = max_chars.saturating_sub(1);
    let prefix: String = cleaned.chars().take(keep).collect();
    format!("{}…", prefix.trim_end())
}

pub(crate) fn agent_display_name(agent: &str) -> &'static str {
    match agent {
        "claude" => "Claude Code",
        "codex" => "Codex",
        "antigravity" => "Antigravity",
        _ => "Cursor",
    }
}

pub(crate) fn counts_from_wire(rows: &[WireRow], now: i64) -> Counts {
    let mut counts = Counts::default();
    for row in rows {
        let age = now.saturating_sub(row.updated_at_ms);
        match row.phase {
            Phase::Starting | Phase::Running if age <= RUNNING_TTL_MS => counts.running += 1,
            Phase::WaitingForApproval if age <= WAITING_TTL_MS => counts.waiting_for_approval += 1,
            Phase::WaitingForInput if age <= WAITING_TTL_MS => counts.waiting_for_input += 1,
            Phase::Completed if age <= TERMINAL_TTL_MS => counts.completed += 1,
            Phase::Failed if age <= TERMINAL_TTL_MS => counts.failed += 1,
            _ => {}
        }
    }
    counts
}

pub(crate) fn is_recent(phase: Phase, updated_at_ms: i64, now: i64) -> bool {
    updated_at_ms > 0
        && updated_at_ms <= now.saturating_add(60_000)
        && now.saturating_sub(updated_at_ms) <= phase.ttl_ms()
}

pub(crate) fn row_expires_at(phase: Phase, updated_at_ms: i64) -> i64 {
    updated_at_ms.saturating_add(phase.ttl_ms())
}

pub(crate) fn aggregate_expires_at(aggregate: &AggregateState) -> i64 {
    aggregate
        .activities
        .iter()
        .map(|row| row_expires_at(row.phase, row.updated_at_ms))
        .max()
        .unwrap_or(0)
}

pub(crate) fn sanitize_deep_link(environment_id: &str, thread_id: &str) -> String {
    if thread_id.is_empty() || thread_id.starts_with("anon:") {
        format!("/m/{environment_id}")
    } else {
        let encoded: String = url::form_urlencoded::byte_serialize(thread_id.as_bytes()).collect();
        format!("/m/{environment_id}/s/{encoded}")
    }
}

/// Builds a T3-aligned aggregate card (max 5 rows) from active and recent terminal rows.
pub(crate) fn make_aggregate(
    rows: &[StoredActivityRow],
    now: i64,
    hide_titles: bool,
) -> Option<AggregateState> {
    let mut active: Vec<&StoredActivityRow> = rows
        .iter()
        .filter(|row| !row.phase.is_terminal() && is_recent(row.phase, row.updated_at_ms, now))
        .collect();
    let mut recent_terminal: Vec<&StoredActivityRow> = rows
        .iter()
        .filter(|row| row.phase.is_terminal() && is_recent(row.phase, row.updated_at_ms, now))
        .collect();
    recent_terminal.sort_unstable_by_key(|a| std::cmp::Reverse(a.updated_at_ms));

    let to_row = |row: &StoredActivityRow| {
        let (thread_title, project_title) = if hide_titles {
            (
                row.phase.status_label().to_owned(),
                agent_display_name(&row.agent).to_owned(),
            )
        } else {
            (
                truncate_text(&row.thread_title, MAX_SUMMARY_TEXT_LENGTH),
                truncate_text(&row.project_title, MAX_SUMMARY_TEXT_LENGTH),
            )
        };
        AggregateRow {
            environment_id: row.environment_id.clone(),
            thread_id: row.thread_id.clone(),
            project_title,
            thread_title,
            model_title: agent_display_name(&row.agent).to_owned(),
            phase: row.phase,
            status: row.phase.status_label().to_owned(),
            updated_at_ms: row.updated_at_ms,
            deep_link: sanitize_deep_link(&row.environment_id, &row.thread_id),
        }
    };

    if active.is_empty() {
        let newest = *recent_terminal.first()?;
        let newest_phase = newest.phase;
        let newest_updated = newest.updated_at_ms;
        let activities: Vec<AggregateRow> = recent_terminal
            .into_iter()
            .take(MAX_ACTIVITY_ROWS)
            .map(to_row)
            .collect();
        return Some(AggregateState {
            title: "QueryOne".to_owned(),
            subtitle: if newest_phase == Phase::Failed {
                "Agent work failed".to_owned()
            } else {
                "Agent work completed".to_owned()
            },
            active_count: 0,
            updated_at_ms: newest_updated,
            activities,
        });
    }

    active.sort_unstable_by(|a, b| {
        a.phase
            .priority()
            .cmp(&b.phase.priority())
            .then_with(|| b.updated_at_ms.cmp(&a.updated_at_ms))
    });
    let active_count = active.len().min(u16::MAX as usize) as u16;
    let combined: Vec<&StoredActivityRow> = active
        .into_iter()
        .take(MAX_ACTIVITY_ROWS)
        .chain(recent_terminal)
        .take(MAX_ACTIVITY_ROWS)
        .collect();
    let updated_at_ms = combined
        .iter()
        .map(|row| row.updated_at_ms)
        .max()
        .unwrap_or(now);
    let activities = combined.into_iter().map(to_row).collect();
    Some(AggregateState {
        title: "QueryOne".to_owned(),
        subtitle: "Agent work in progress".to_owned(),
        active_count,
        updated_at_ms,
        activities,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stored(id: &str, phase: Phase, age_ms: i64, now: i64) -> StoredActivityRow {
        StoredActivityRow {
            environment_id: "env1".into(),
            thread_id: id.into(),
            project_title: "cursor-byok".into(),
            thread_title: format!("Thread {id}"),
            agent: "codex".into(),
            phase,
            updated_at_ms: now - age_ms,
        }
    }

    #[test]
    fn aggregate_prioritizes_attention_then_failed_then_running_and_caps_at_five_rows() {
        let now = 1_800_000_000_000;
        let rows = vec![
            stored("run1", Phase::Running, 1000, now),
            stored("run2", Phase::Running, 2000, now),
            stored("run3", Phase::Starting, 500, now),
            stored("wait1", Phase::WaitingForApproval, 3000, now),
            stored("input1", Phase::WaitingForInput, 1000, now),
            stored("done1", Phase::Completed, 1000, now),
            stored("expired", Phase::Running, RUNNING_TTL_MS + 1, now),
        ];
        let agg = make_aggregate(&rows, now, false).unwrap();
        assert_eq!(agg.active_count, 5);
        assert_eq!(agg.activities.len(), 5);
        assert_eq!(agg.activities[0].thread_id, "input1");
        assert_eq!(agg.activities[1].thread_id, "wait1");
        assert_eq!(agg.activities[2].thread_id, "run3");
    }

    #[test]
    fn privacy_mode_replaces_thread_and_project_titles_while_preserving_deep_link() {
        let now = 1_800_000_000_000;
        let rows = vec![stored("t1", Phase::WaitingForApproval, 100, now)];
        let agg = make_aggregate(&rows, now, true).unwrap();
        assert_eq!(agg.activities[0].thread_title, "Approval");
        assert_eq!(agg.activities[0].project_title, "Codex");
        assert_eq!(agg.activities[0].deep_link, "/m/env1/s/t1");
    }
}
