-- Persists authenticated browser and mobile account sessions without a fixed 15-minute expiry.
CREATE TABLE account_sessions (
    id TEXT PRIMARY KEY NOT NULL CHECK(length(id) = 32),
    account_hash BLOB NOT NULL CHECK(length(account_hash) = 32),
    email BLOB NOT NULL CHECK(length(email) > 28),
    token_hash BLOB UNIQUE NOT NULL CHECK(length(token_hash) = 32),
    csrf_token TEXT,
    kind TEXT NOT NULL CHECK(kind IN ('browser', 'mobile')),
    platform TEXT NOT NULL CHECK(platform IN ('web', 'android', 'ios')),
    device_name TEXT NOT NULL CHECK(length(device_name) > 0),
    issued_at_ms INTEGER NOT NULL,
    last_seen_at_ms INTEGER NOT NULL
) STRICT;

CREATE INDEX idx_account_sessions_account ON account_sessions(account_hash, issued_at_ms DESC);

-- Stores per-session mobile push tokens and alert preferences; cascades on session revocation.
CREATE TABLE mobile_push_devices (
    session_id TEXT PRIMARY KEY NOT NULL REFERENCES account_sessions(id) ON DELETE CASCADE,
    account_hash BLOB NOT NULL CHECK(length(account_hash) = 32),
    device_id TEXT NOT NULL CHECK(length(device_id) BETWEEN 8 AND 128),
    platform TEXT NOT NULL CHECK(platform IN ('android', 'ios')),
    os_version INTEGER NOT NULL,
    app_version TEXT,
    bundle_id TEXT NOT NULL CHECK(length(bundle_id) > 0),
    aps_environment TEXT CHECK(aps_environment IS NULL OR aps_environment IN ('sandbox', 'production')),
    push_token TEXT,
    push_to_start_token TEXT,
    preferences_json TEXT NOT NULL CHECK(json_valid(preferences_json)),
    updated_at_ms INTEGER NOT NULL,
    UNIQUE(account_hash, device_id)
) STRICT;

CREATE UNIQUE INDEX idx_mobile_push_token
    ON mobile_push_devices(push_token) WHERE push_token IS NOT NULL;

-- Tracks Live Activity / Android Live Update delivery baselines for deduplication and idle cleanup.
CREATE TABLE mobile_live_activities (
    session_id TEXT PRIMARY KEY NOT NULL REFERENCES mobile_push_devices(session_id) ON DELETE CASCADE,
    account_hash BLOB NOT NULL CHECK(length(account_hash) = 32),
    activity_push_token TEXT,
    armed_at_ms INTEGER,
    ended_at_ms INTEGER,
    last_aggregate_json TEXT CHECK(last_aggregate_json IS NULL OR json_valid(last_aggregate_json)),
    last_delivery_at_ms INTEGER,
    updated_at_ms INTEGER NOT NULL
) STRICT;

CREATE UNIQUE INDEX idx_mobile_live_activity_token
    ON mobile_live_activities(activity_push_token) WHERE activity_push_token IS NOT NULL;

-- Stores active per-thread agent rows (Cursor, Claude Code, Codex, Antigravity) for live cards.
CREATE TABLE agent_activity_rows (
    environment_id TEXT NOT NULL REFERENCES environments(id) ON DELETE CASCADE,
    account_hash BLOB NOT NULL CHECK(length(account_hash) = 32),
    thread_id TEXT NOT NULL CHECK(length(thread_id) BETWEEN 1 AND 256),
    project_title TEXT NOT NULL,
    thread_title TEXT NOT NULL,
    agent TEXT NOT NULL CHECK(agent IN ('cursor', 'claude', 'codex', 'antigravity')),
    phase TEXT NOT NULL CHECK(phase IN (
        'starting', 'running', 'waiting_for_approval', 'waiting_for_input',
        'stale', 'completed', 'failed'
    )),
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (environment_id, thread_id)
) STRICT;

CREATE INDEX idx_agent_activity_rows_account ON agent_activity_rows(account_hash, updated_at_ms DESC);
