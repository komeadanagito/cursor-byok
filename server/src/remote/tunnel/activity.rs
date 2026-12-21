//! Projects live-agent activity rows (Cursor, Claude Code, Codex, Antigravity) to the relay.
use std::{cmp::Reverse, time::Duration};

use tokio::time::Instant;

use crate::remote::{activity::Row, web::Phones};

const MAX_ROWS: usize = 256;
const REFRESH: Duration = Duration::from_secs(30);

pub(super) fn aggregate(rows: impl IntoIterator<Item = Row>, now: i64) -> Vec<Row> {
    let mut rows: Vec<_> = rows.into_iter().filter(|row| row.recent(now)).collect();
    rows.sort_unstable_by_key(|row| (row.priority(), Reverse(row.updated_at_ms), row.phase));
    rows.truncate(MAX_ROWS);
    rows
}

#[derive(Default)]
pub(super) struct Publisher {
    sent: Option<(Instant, Vec<Row>)>,
}

impl Publisher {
    pub(super) fn sample(&mut self, phones: &Phones) -> Option<Vec<Row>> {
        let cursor: Vec<_> = phones
            .overview()
            .activity_entries()
            .filter_map(|(id, workspace, title, status, time)| {
                Row::cursor_detailed(id, workspace, title, status, time)
            })
            .collect();
        let agents = phones
            .agents()
            .local_sessions()
            .into_iter()
            .filter_map(|session| Row::local(&session.lock()));
        let rows = aggregate(
            cursor.into_iter().chain(agents),
            chrono::Utc::now().timestamp_millis(),
        );
        self.update(Instant::now(), rows)
    }

    pub(super) fn update(&mut self, now: Instant, rows: Vec<Row>) -> Option<Vec<Row>> {
        if self
            .sent
            .as_ref()
            .is_some_and(|(at, previous)| previous == &rows && now.duration_since(*at) < REFRESH)
        {
            return None;
        }
        self.sent = Some((now, rows.clone()));
        Some(rows)
    }
}
