-- Supplemental remote metadata only; never changes the desired loadout.
CREATE TABLE nexus_updates (
    version_id TEXT PRIMARY KEY NOT NULL REFERENCES mod_versions(id) ON DELETE CASCADE,
    archive_sha256 TEXT NOT NULL,
    source_file_id INTEGER NOT NULL,
    update_json TEXT NOT NULL
);
