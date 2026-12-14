-- A secret is its owner's environment variable, with who gets it: its scope, as JSON,
-- `"everywhere"` or `{"only": ["gh", "git"]}`. Replaces 0004's named secrets and their
-- bindings, which nothing outside the stack introducing both has stored.
-- Times are microseconds since the Unix epoch.

DROP TABLE secret_bindings;
DROP TABLE secrets;

CREATE TABLE secrets (
    owner TEXT NOT NULL,
    variable TEXT NOT NULL,
    -- The value, sealed by the keeper bound to its owner and variable; never the value itself.
    sealed BLOB NOT NULL,
    scope TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (owner, variable)
) STRICT;
