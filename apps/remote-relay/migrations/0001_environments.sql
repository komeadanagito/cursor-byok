-- An account may rebind its own machine without changing the saved browser route.
CREATE TABLE environments (
    id TEXT PRIMARY KEY NOT NULL CHECK(length(id) = 32),
    account_hash BLOB NOT NULL CHECK(length(account_hash) = 32),
    host_hash BLOB NOT NULL CHECK(length(host_hash) = 32),
    name TEXT,
    token_hash BLOB UNIQUE CHECK(token_hash IS NULL OR length(token_hash) = 32),
    revoked_at INTEGER,
    UNIQUE(account_hash, host_hash),
    CHECK((revoked_at IS NULL AND token_hash IS NOT NULL AND name IS NOT NULL)
       OR (revoked_at IS NOT NULL AND token_hash IS NULL AND name IS NULL))
) STRICT;

-- A host can publish to one account at a time.
CREATE UNIQUE INDEX active_host ON environments(host_hash) WHERE revoked_at IS NULL;
