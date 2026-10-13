CREATE TABLE import_sources (
    version_id TEXT PRIMARY KEY NOT NULL REFERENCES mod_versions(id) ON DELETE CASCADE,
    source_kind TEXT NOT NULL CHECK(source_kind IN ('manual')),
    original_path TEXT NOT NULL,
    original_filename TEXT NOT NULL,
    archive_size INTEGER NOT NULL,
    imported_at INTEGER NOT NULL
);
