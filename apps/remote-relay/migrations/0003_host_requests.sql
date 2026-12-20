-- A re-approval requires a new request. Only an active approval may keep its challenge.
CREATE TABLE host_requests (
    request_id TEXT PRIMARY KEY NOT NULL,
    authority_hash BLOB NOT NULL CHECK(length(authority_hash) = 32),
    environment_id TEXT NOT NULL CHECK(length(environment_id) = 64),
    public_key TEXT NOT NULL,
    address_hash BLOB NOT NULL CHECK(length(address_hash) = 32),
    address_hint TEXT NOT NULL,
    reported_json TEXT NOT NULL CHECK(json_valid(reported_json)),
    status TEXT NOT NULL CHECK(status IN ('pending','approved','cancelled','rejected','linked','expired')),
    account_hash BLOB CHECK(account_hash IS NULL OR length(account_hash) = 32),
    challenge_hash BLOB CHECK(challenge_hash IS NULL OR length(challenge_hash) = 32),
    challenge_until INTEGER,
    created_at INTEGER NOT NULL,
    last_seen_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    decided_at INTEGER,
    CHECK((status = 'approved') = (account_hash IS NOT NULL)),
    CHECK((challenge_hash IS NULL) = (challenge_until IS NULL)),
    CHECK(challenge_hash IS NULL OR status = 'approved')
) STRICT;

CREATE UNIQUE INDEX host_request_active_key ON host_requests(authority_hash,environment_id)
    WHERE status IN ('pending','approved');
CREATE INDEX host_request_inbox ON host_requests(authority_hash,address_hash,status,expires_at);
CREATE INDEX host_request_expiry ON host_requests(expires_at);

-- A proof remains spent across process restarts for its complete acceptance window.
CREATE TABLE host_request_proofs (
    proof_hash BLOB PRIMARY KEY NOT NULL CHECK(length(proof_hash) = 32),
    expires_at INTEGER NOT NULL
) STRICT, WITHOUT ROWID;
CREATE INDEX host_request_proof_expiry ON host_request_proofs(expires_at);
