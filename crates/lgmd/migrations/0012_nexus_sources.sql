-- Supplemental provenance: never overwrite the original manual-import record.
CREATE TABLE nexus_sources (
    version_id TEXT PRIMARY KEY NOT NULL REFERENCES mod_versions(id) ON DELETE CASCADE,
    archive_sha256 TEXT NOT NULL,
    source_json TEXT NOT NULL
);
