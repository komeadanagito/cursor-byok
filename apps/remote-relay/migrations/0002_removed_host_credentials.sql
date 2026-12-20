-- An offline host may only clear its local phone grants after positive owner revocation.
CREATE TABLE removed_host_credentials (
    token_hash BLOB PRIMARY KEY NOT NULL CHECK(length(token_hash) = 32),
    removed_at INTEGER NOT NULL
) STRICT, WITHOUT ROWID;
