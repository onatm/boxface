-- Each owner's secrets: values only as their keeper sealed them, and their bindings.
-- Times are microseconds since the Unix epoch.

CREATE TABLE secrets (
    owner TEXT NOT NULL,
    name TEXT NOT NULL,
    -- The value, sealed by the keeper bound to its owner and name; never the value itself.
    sealed BLOB NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (owner, name)
) STRICT;

CREATE TABLE secret_bindings (
    owner TEXT NOT NULL,
    secret TEXT NOT NULL,
    -- A command name, or `session`.
    consumer TEXT NOT NULL,
    variable TEXT NOT NULL,
    -- Each owner's consumer and variable is bound by one secret at most.
    PRIMARY KEY (owner, consumer, variable),
    FOREIGN KEY (owner, secret) REFERENCES secrets (owner, name) ON DELETE CASCADE
) STRICT;

CREATE INDEX secret_bindings_secret ON secret_bindings (owner, secret);
