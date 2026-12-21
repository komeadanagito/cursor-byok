//! Delivers only new activity transitions to this authenticated browser connection.
use crate::remote::{
    activity::{Phase, Row},
    agents::AgentHub,
    sessions::Overview,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;

const FRESH_MS: i64 = 2 * 60_000;

#[derive(Default)]
pub(super) struct Alerts {
    previous: Option<BTreeMap<String, Phase>>,
    cursor_connected: bool,
}

fn attention(phase: Phase) -> bool {
    matches!(phase, Phase::WaitingForInput | Phase::WaitingForApproval)
}

fn terminal(phase: Phase) -> bool {
    matches!(phase, Phase::Completed | Phase::Failed)
}

impl Alerts {
    pub(super) fn sample(
        &mut self,
        overview: &Overview,
        agents: &AgentHub,
        cursor_connected: bool,
    ) -> Value {
        let mut current = BTreeMap::new();
        for (id, status, updated_at) in overview.activity() {
            if let Some(row) = Row::cursor(status, updated_at) {
                // Cursor can reconnect independently of the browser connection.
                if !self.cursor_connected {
                    if let Some(previous) = &mut self.previous {
                        previous.insert(id.to_owned(), row.phase);
                    }
                }
                current.insert(id.to_owned(), row);
            }
        }
        self.cursor_connected = cursor_connected;
        for session in agents.local_sessions() {
            let agent = session.lock();
            if let Some(row) = Row::local(&agent) {
                current.insert(agent.id.clone(), row);
            }
        }
        // Only the paired socket receives thread IDs. The relay publisher still sees anonymous rows.
        Value::Array(
            self.update(current, chrono::Utc::now().timestamp_millis())
                .into_iter()
                .map(|(id, phase)| json!({"session":id,"phase":phase}))
                .collect(),
        )
    }

    fn update(&mut self, current: BTreeMap<String, Row>, now: i64) -> Vec<(String, Phase)> {
        let mut next = BTreeMap::new();
        let mut events = Vec::new();
        for (id, row) in current {
            if !row.recent(now) {
                continue;
            }
            // T3 agentActivityAlerts.ts compares identities rather than aggregate counts.
            if let Some(previous) = &self.previous {
                let before = previous.get(&id).copied();
                let asks = attention(row.phase) && !before.is_some_and(attention);
                let finished = terminal(row.phase)
                    && before.is_some_and(|phase| !terminal(phase))
                    && now.saturating_sub(row.updated_at_ms) <= FRESH_MS;
                if asks || finished {
                    events.push((id.clone(), row.phase));
                }
            }
            next.insert(id, row.phase);
        }
        self.previous = Some(next);
        events
    }
}

#[cfg(test)]
mod tests {
    use super::{Phase::*, *};

    const NOW: i64 = 1_800_000_000_000;
    fn snapshot(input: &[(&str, Phase, i64)]) -> BTreeMap<String, Row> {
        input
            .iter()
            .map(|&(id, phase, age)| {
                (
                    id.into(),
                    Row {
                        phase,
                        updated_at_ms: NOW - age,
                        thread_id: None,
                        project_title: None,
                        thread_title: None,
                        agent: None,
                    },
                )
            })
            .collect()
    }

    #[test]
    fn first_snapshot_and_reconnection_are_silent_but_a_new_question_is_visible_once() {
        let mut alerts = Alerts::default();
        let active = snapshot(&[("a", WaitingForApproval, 1000), ("b", Running, 0)]);
        assert!(alerts.update(active, NOW).is_empty());
        let waiting = snapshot(&[("a", WaitingForInput, 0), ("b", WaitingForInput, 0)]);
        assert_eq!(
            alerts.update(waiting.clone(), NOW),
            vec![("b".into(), WaitingForInput)]
        );
        assert!(alerts.update(waiting.clone(), NOW).is_empty());
        assert!(Alerts::default().update(waiting, NOW).is_empty());
    }

    #[test]
    fn only_a_known_unfinished_turn_can_trigger_a_fresh_outcome_alert() {
        let mut alerts = Alerts::default();
        alerts.update(
            snapshot(&[
                ("a", Running, 0),
                ("b", WaitingForInput, 0),
                ("c", Completed, 0),
                ("d", Running, 0),
            ]),
            NOW,
        );
        let ended = snapshot(&[
            ("a", Completed, 120000),
            ("b", Failed, 0),
            ("c", Failed, 0),
            ("d", Completed, 120001),
            ("new", Completed, 0),
        ]);
        assert_eq!(
            alerts.update(ended.clone(), NOW),
            vec![("a".into(), Completed), ("b".into(), Failed)]
        );
        assert!(alerts.update(ended, NOW).is_empty());
    }

    #[test]
    fn independent_threads_do_not_cancel_notifications_when_aggregate_counts_stay_level() {
        let mut alerts = Alerts::default();
        alerts.update(
            snapshot(&[("a", WaitingForInput, 0), ("b", Running, 0)]),
            NOW,
        );
        let next = snapshot(&[("a", Running, 0), ("b", WaitingForApproval, 0)]);
        assert_eq!(
            alerts.update(next, NOW),
            vec![("b".into(), WaitingForApproval)]
        );
    }
}
