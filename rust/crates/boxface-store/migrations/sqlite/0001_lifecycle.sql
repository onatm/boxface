-- Environments, their data disks, operations and their steps, and the audit log.
-- Times are microseconds since the Unix epoch. JSON columns hold core's serde forms.

CREATE TABLE environments (
    id TEXT PRIMARY KEY,
    owner TEXT NOT NULL,
    name TEXT NOT NULL,
    image TEXT NOT NULL,
    profile TEXT,
    vcpus INTEGER NOT NULL,
    memory_mib INTEGER NOT NULL,
    desired TEXT NOT NULL CHECK (desired IN ('running', 'stopped', 'deleted')),
    -- The observed state's name, for queries, and the whole state, with what it carries.
    observed_state TEXT NOT NULL CHECK (observed_state IN
        ('pending', 'starting', 'running', 'stopping', 'stopped', 'deleting', 'deleted', 'error')),
    observed TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;

CREATE UNIQUE INDEX environments_owner_name ON environments (owner, name)
    WHERE observed_state <> 'deleted';
CREATE INDEX environments_owner ON environments (owner, created_at);

CREATE TABLE disks (
    id TEXT PRIMARY KEY,
    environment TEXT NOT NULL UNIQUE REFERENCES environments (id),
    size_gib INTEGER NOT NULL,
    retention TEXT NOT NULL CHECK (retention IN ('attached', 'retained', 'purged'))
) STRICT;

CREATE TABLE operations (
    -- The order operations came in.
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    owner TEXT NOT NULL,
    target TEXT NOT NULL REFERENCES environments (id),
    kind TEXT NOT NULL,
    params TEXT NOT NULL,
    idempotency_key TEXT,
    request_hash TEXT NOT NULL,
    state_name TEXT NOT NULL CHECK (state_name IN ('queued', 'running', 'succeeded', 'failed')),
    state TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;

CREATE UNIQUE INDEX operations_key ON operations (owner, kind, idempotency_key)
    WHERE idempotency_key IS NOT NULL;
CREATE INDEX operations_unfinished ON operations (state_name, seq);
CREATE INDEX operations_target ON operations (target, seq);

CREATE TABLE operation_steps (
    operation TEXT NOT NULL REFERENCES operations (id),
    step TEXT NOT NULL,
    completed_at INTEGER NOT NULL,
    PRIMARY KEY (operation, step)
) STRICT;

CREATE TABLE audit_events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    actor TEXT NOT NULL,
    owner TEXT NOT NULL,
    action TEXT NOT NULL,
    target TEXT NOT NULL,
    operation TEXT NOT NULL REFERENCES operations (id),
    at INTEGER NOT NULL
) STRICT;

CREATE INDEX audit_events_owner ON audit_events (owner, seq);
