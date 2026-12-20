//! Aggregates anonymous activity rows for the lifetime of one authenticated tunnel.
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

const MAX_ROWS: usize = 256;
const MAX_PER_SECOND: u8 = 4;
const RUNNING: i64 = 2 * 60 * 60 * 1000;
const WAITING: i64 = 24 * 60 * 60 * 1000;
const TERMINAL: i64 = 15 * 60 * 1000;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Starting,
    Running,
    WaitingForApproval,
    WaitingForInput,
    Stale,
    Completed,
    Failed,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    phase: Phase,
    updated_at_ms: i64,
}

#[derive(Default, Serialize)]
pub(crate) struct Counts {
    running: u16,
    waiting_for_approval: u16,
    waiting_for_input: u16,
    completed: u16,
    failed: u16,
}

#[derive(Default)]
pub(crate) struct Activity {
    rows: Vec<Row>,
    reset: Option<Instant>,
    received: u8,
}

fn now_ms() -> i64 {
    UNIX_EPOCH.elapsed().unwrap_or_default().as_millis() as i64
}

impl Activity {
    pub(crate) fn update(&mut self, snapshot: Value) {
        let now = Instant::now();
        if self.reset.is_none_or(|reset| now >= reset) {
            self.reset = Some(now + Duration::from_secs(1));
            self.received = 0;
        }
        if self.received >= MAX_PER_SECOND {
            return;
        }
        self.received += 1;
        if !snapshot
            .as_array()
            .is_some_and(|rows| rows.len() <= MAX_ROWS)
        {
            return;
        }
        // Reject a malformed update as a whole. It cannot erase the last valid snapshot.
        let Ok(rows) = serde_json::from_value::<Vec<Row>>(snapshot) else {
            return;
        };
        let latest = now_ms() + 60_000;
        if rows
            .iter()
            .all(|row| (1..=latest).contains(&row.updated_at_ms))
        {
            self.rows = rows;
        }
    }

    pub(crate) fn counts(&self) -> Counts {
        let mut counts = Counts::default();
        let now = now_ms();
        // T3 agentActivityPayloads + agentActivityAggregate: a replay never extends a turn's age.
        for row in &self.rows {
            let age = now.saturating_sub(row.updated_at_ms);
            match row.phase {
                Phase::Starting | Phase::Running if age <= RUNNING => counts.running += 1,
                Phase::WaitingForApproval if age <= WAITING => counts.waiting_for_approval += 1,
                Phase::WaitingForInput if age <= WAITING => counts.waiting_for_input += 1,
                Phase::Completed if age <= TERMINAL => counts.completed += 1,
                Phase::Failed if age <= TERMINAL => counts.failed += 1,
                _ => {}
            }
        }
        counts
    }
}
