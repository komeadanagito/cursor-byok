//! Incrementally syncs local official-agent transcripts (Antigravity, Claude Code, Codex, Zed) into llm_calls.
pub mod antigravity;
pub mod claude;
pub mod codex;
pub mod zed;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::DateTime;
use tokio_util::sync::CancellationToken;

use crate::store::Store;

pub(super) const POLL_INTERVAL: Duration = Duration::from_secs(2);
pub(super) const MAX_CONTEXT_MESSAGES: usize = 12;
pub(super) const MAX_MESSAGE_CHARS: usize = 4_000;
pub(super) const MAX_RESPONSE_CHARS: usize = 16_000;
pub(super) const BATCH_SIZE: usize = 100;

pub(super) fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (idx, ch) in text.chars().enumerate() {
        if idx >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

pub(super) fn extract_effort(model_id: &str) -> Option<String> {
    let lower = model_id.to_ascii_lowercase();
    for level in ["xhigh", "high", "medium", "low", "minimal"] {
        if lower.ends_with(&format!("-{level}")) {
            return Some(level.into());
        }
    }
    None
}

pub(super) fn parse_rfc3339_ms(raw: Option<&str>) -> Option<i64> {
    raw.and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.timestamp_millis())
}

pub(super) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub(super) fn file_mtime_ms(modified: Option<SystemTime>) -> i64 {
    modified
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or_else(now_ms)
}

/// Runs all local official-agent transcript syncers on a 2-second loop until `shutdown`.
pub fn spawn(store: Store, shutdown: CancellationToken) {
    tokio::spawn(async move {
        let mut antigravity = antigravity::AntigravitySync::default_brain_dir()
            .map(antigravity::AntigravitySync::new);
        let mut claude = claude::ClaudeSync::default_projects_dir().map(claude::ClaudeSync::new);
        let mut codex = codex::CodexSync::default_sessions_dir().map(codex::CodexSync::new);
        let mut zed = zed::ZedSync::new(zed::ZedSync::default_db_paths());

        run_tick(
            &store,
            antigravity.as_mut(),
            claude.as_mut(),
            codex.as_mut(),
            &mut zed,
        )
        .await;

        let mut ticker = tokio::time::interval(POLL_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        ticker.tick().await;
        loop {
            tokio::select! {
                () = shutdown.cancelled() => return,
                _ = ticker.tick() => {
                    run_tick(
                        &store,
                        antigravity.as_mut(),
                        claude.as_mut(),
                        codex.as_mut(),
                        &mut zed,
                    )
                    .await;
                }
            }
        }
    });
}

async fn run_tick(
    store: &Store,
    antigravity: Option<&mut antigravity::AntigravitySync>,
    claude: Option<&mut claude::ClaudeSync>,
    codex: Option<&mut codex::CodexSync>,
    zed: &mut zed::ZedSync,
) {
    if let Some(sync) = antigravity {
        if let Err(error) = sync.sync_once(store).await {
            tracing::debug!(%error, "Antigravity transcript sync failed");
        }
    }
    if let Some(sync) = claude {
        if let Err(error) = sync.sync_once(store).await {
            tracing::debug!(%error, "Claude Code transcript sync failed");
        }
    }
    if let Some(sync) = codex {
        if let Err(error) = sync.sync_once(store).await {
            tracing::debug!(%error, "Codex transcript sync failed");
        }
    }
    if let Err(error) = zed.sync_once(store).await {
        tracing::debug!(%error, "Zed threads sync failed");
    }
}
