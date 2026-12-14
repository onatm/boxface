-- The catalog: the host's images and their aliases, and each owner's templates.
-- Times are microseconds since the Unix epoch.

CREATE TABLE images (
    -- Its digest.
    id TEXT PRIMARY KEY,
    created_at INTEGER NOT NULL,
    -- Kept after removal, as environments made from the image record its id; cleared if the
    -- same files are imported again.
    removed_at INTEGER
) STRICT;

CREATE TABLE image_aliases (
    name TEXT PRIMARY KEY,
    image TEXT NOT NULL REFERENCES images (id),
    updated_at INTEGER NOT NULL
) STRICT;

CREATE INDEX image_aliases_image ON image_aliases (image);
CREATE INDEX environments_image ON environments (image);

CREATE TABLE templates (
    owner TEXT NOT NULL,
    name TEXT NOT NULL,
    -- An image id or an alias; each field may be left out.
    image TEXT,
    vcpus INTEGER,
    memory_mib INTEGER,
    disk_gib INTEGER,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (owner, name)
) STRICT;
