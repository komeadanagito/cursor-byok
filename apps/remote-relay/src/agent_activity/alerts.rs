//! Computes T3-aligned transition alerts and notification filtering across agent snapshots.
use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use super::aggregate::{AggregateRow, AggregateState, Phase};

pub(crate) const TERMINAL_NOTIFICATION_FRESHNESS_MS: i64 = 2 * 60 * 1_000;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Preferences {
    #[serde(default = "default_true")]
    pub live_activities_enabled: bool,
    #[serde(default = "default_true")]
    pub notifications_enabled: bool,
    #[serde(default = "default_true")]
    pub notify_on_approval: bool,
    #[serde(default = "default_true")]
    pub notify_on_input: bool,
    #[serde(default = "default_true")]
    pub notify_on_completion: bool,
    #[serde(default = "default_true")]
    pub notify_on_failure: bool,
    #[serde(default)]
    pub hide_titles: bool,
}

fn default_true() -> bool {
    true
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            live_activities_enabled: true,
            notifications_enabled: true,
            notify_on_approval: true,
            notify_on_input: true,
            notify_on_completion: true,
            notify_on_failure: true,
            hide_titles: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AlertMessage {
    pub title: String,
    pub body: String,
    pub alert_id_seed: String,
    pub alert_group: Option<String>,
    pub deep_link: String,
}

fn row_key(row: &AggregateRow) -> (&str, &str) {
    (&row.environment_id, &row.thread_id)
}

pub(crate) fn row_phases_changed(prev: &AggregateState, next: &AggregateState) -> bool {
    if prev.activities.len() != next.activities.len() {
        return true;
    }
    let previous: HashMap<(&str, &str), Phase> = prev
        .activities
        .iter()
        .map(|row| (row_key(row), row.phase))
        .collect();
    next.activities
        .iter()
        .any(|row| previous.get(&row_key(row)).copied() != Some(row.phase))
}

pub(crate) fn alert_allowed(preferences: &Preferences, phase: Phase) -> bool {
    if !preferences.notifications_enabled {
        return false;
    }
    match phase {
        Phase::WaitingForApproval => preferences.notify_on_approval,
        Phase::WaitingForInput => preferences.notify_on_input,
        Phase::Completed => preferences.notify_on_completion,
        Phase::Failed => preferences.notify_on_failure,
        _ => false,
    }
}

fn is_fresh_terminal(updated_at_ms: i64, now_ms: i64) -> bool {
    updated_at_ms > 0 && now_ms.saturating_sub(updated_at_ms) <= TERMINAL_NOTIFICATION_FRESHNESS_MS
}

/// Computes newly actionable or newly completed rows compared to the previous delivered baseline.
/// A missing baseline (`previous == None`) is a replay and never rings the phone.
pub(crate) fn transition_alert(
    previous: Option<&AggregateState>,
    next: &AggregateState,
    preferences: &Preferences,
    now_ms: i64,
) -> Option<AlertMessage> {
    if !preferences.notifications_enabled {
        return None;
    }
    let prev = previous?;

    let previously_attention: HashSet<(&str, &str)> = prev
        .activities
        .iter()
        .filter(|row| row.phase.is_attention())
        .map(row_key)
        .collect();

    let attention: Vec<&AggregateRow> = next
        .activities
        .iter()
        .filter(|row| {
            row.phase.is_attention()
                && !previously_attention.contains(&row_key(row))
                && alert_allowed(preferences, row.phase)
        })
        .collect();

    let chosen: Vec<&AggregateRow> = if !attention.is_empty() {
        attention
    } else {
        let prev_phases: HashMap<(&str, &str), Phase> = prev
            .activities
            .iter()
            .map(|row| (row_key(row), row.phase))
            .collect();
        next.activities
            .iter()
            .filter(|row| {
                row.phase.is_terminal()
                    && !prev_phases
                        .get(&row_key(row))
                        .is_some_and(|phase| phase.is_terminal())
                    && alert_allowed(preferences, row.phase)
                    && is_fresh_terminal(row.updated_at_ms, now_ms)
            })
            .collect()
    };

    alert_for_rows(&chosen)
}

pub(crate) fn alert_for_rows(rows: &[&AggregateRow]) -> Option<AlertMessage> {
    let first = *rows.first()?;
    if rows.len() == 1 {
        let id_seed = serde_json::json!([
            first.environment_id,
            first.thread_id,
            first.phase,
            first.updated_at_ms
        ])
        .to_string();
        let group = serde_json::json!([first.environment_id, first.thread_id]).to_string();
        return Some(AlertMessage {
            title: first.thread_title.clone(),
            body: format!("{}: {}", first.status, first.project_title),
            alert_id_seed: id_seed,
            alert_group: Some(group),
            deep_link: first.deep_link.clone(),
        });
    }
    let mut keys: Vec<String> = rows
        .iter()
        .map(|row| {
            serde_json::json!([
                row.environment_id,
                row.thread_id,
                row.phase,
                row.updated_at_ms
            ])
            .to_string()
        })
        .collect();
    keys.sort();
    let title = format!(
        "{} agents {}",
        rows.len(),
        if first.phase.is_attention() {
            "need attention"
        } else {
            "finished"
        }
    );
    let body = rows
        .iter()
        .map(|row| row.thread_title.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    Some(AlertMessage {
        title,
        body,
        alert_id_seed: serde_json::to_string(&keys).unwrap_or_default(),
        alert_group: None,
        deep_link: "/".to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agg(rows: Vec<(&str, Phase, i64)>) -> AggregateState {
        AggregateState {
            title: "QueryOne".into(),
            subtitle: "Agent work in progress".into(),
            active_count: rows.iter().filter(|(_, p, _)| !p.is_terminal()).count() as u16,
            updated_at_ms: rows.iter().map(|(_, _, ts)| *ts).max().unwrap_or(0),
            activities: rows
                .into_iter()
                .map(|(id, phase, ts)| AggregateRow {
                    environment_id: "env1".into(),
                    thread_id: id.into(),
                    project_title: "cursor-byok".into(),
                    thread_title: format!("Task {id}"),
                    model_title: "Codex".into(),
                    phase,
                    status: phase.status_label().into(),
                    updated_at_ms: ts,
                    deep_link: format!("/m/env1/s/{id}"),
                })
                .collect(),
        }
    }

    #[test]
    fn replay_without_baseline_is_silent_and_new_approval_triggers_once() {
        let now = 1_800_000_000_000;
        let prefs = Preferences::default();
        let running = agg(vec![("a", Phase::Running, now)]);
        let approval = agg(vec![("a", Phase::WaitingForApproval, now)]);
        assert!(transition_alert(None, &approval, &prefs, now).is_none());
        let alert = transition_alert(Some(&running), &approval, &prefs, now).unwrap();
        assert_eq!(alert.title, "Task a");
        assert_eq!(alert.body, "Approval: cursor-byok");
        assert!(transition_alert(Some(&approval), &approval, &prefs, now).is_none());
    }

    #[test]
    fn stale_completed_threads_outside_two_minute_window_do_not_alert() {
        let now = 1_800_000_000_000;
        let prefs = Preferences::default();
        let running = agg(vec![("a", Phase::Running, now - 150_000)]);
        let stale_done = agg(vec![("a", Phase::Completed, now - 120_001)]);
        let fresh_done = agg(vec![("a", Phase::Completed, now - 30_000)]);
        assert!(transition_alert(Some(&running), &stale_done, &prefs, now).is_none());
        assert!(transition_alert(Some(&running), &fresh_done, &prefs, now).is_some());
    }
}
