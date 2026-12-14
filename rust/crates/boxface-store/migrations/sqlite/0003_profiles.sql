-- Profiles: each owner's, by name, with numbered revisions, and the drives the revisions build.
-- Times are microseconds since the Unix epoch.

CREATE TABLE profile_drives (
    -- The hash of what it is built from.
    id TEXT PRIMARY KEY,
    -- What it is built from.
    owner TEXT NOT NULL,
    flake_nix TEXT NOT NULL,
    flake_lock TEXT NOT NULL,
    user_nix TEXT,
    dotfiles_repository TEXT,
    dotfiles_reference TEXT,
    -- pending, building, ready, failed or pruned.
    state TEXT NOT NULL,
    -- The build's report, as JSON, when it is ready or failed.
    report TEXT,
    updated_at INTEGER NOT NULL
) STRICT;

CREATE INDEX profile_drives_state ON profile_drives (state);

CREATE TABLE profiles (
    owner TEXT NOT NULL,
    name TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (owner, name)
) STRICT;

CREATE TABLE profile_revisions (
    owner TEXT NOT NULL,
    profile TEXT NOT NULL,
    number INTEGER NOT NULL,
    -- The spec, as JSON.
    spec TEXT NOT NULL,
    drive TEXT NOT NULL REFERENCES profile_drives (id),
    created_at INTEGER NOT NULL,
    PRIMARY KEY (owner, profile, number),
    FOREIGN KEY (owner, profile) REFERENCES profiles (owner, name) ON DELETE CASCADE
) STRICT;

CREATE INDEX profile_revisions_drive ON profile_revisions (drive);
CREATE INDEX environments_profile ON environments (profile);

-- The profile a template names: left out if NULL, none if empty, else a profile's name.
ALTER TABLE templates ADD COLUMN profile TEXT;
