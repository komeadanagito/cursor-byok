-- Prior removals never recorded the route, so their machine cannot be inferred safely.
ALTER TABLE removed_host_credentials
    ADD COLUMN machine_hash BLOB CHECK(machine_hash IS NULL OR length(machine_hash) = 32);

CREATE UNIQUE INDEX removed_machine_route ON removed_host_credentials(machine_hash)
    WHERE machine_hash IS NOT NULL;
