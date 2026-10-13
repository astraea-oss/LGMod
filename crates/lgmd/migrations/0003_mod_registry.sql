CREATE TABLE mods (
    id TEXT PRIMARY KEY NOT NULL,
    game_app_id TEXT NOT NULL REFERENCES games(app_id),
    name TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE mod_versions (
    id TEXT PRIMARY KEY NOT NULL,
    mod_id TEXT NOT NULL REFERENCES mods(id) ON DELETE CASCADE,
    content_hash TEXT NOT NULL,
    archive_hash TEXT NOT NULL,
    archive_format TEXT NOT NULL,
    store_path TEXT NOT NULL,
    imported_at INTEGER NOT NULL,
    UNIQUE(mod_id, content_hash)
);

CREATE TABLE files (
    version_id TEXT NOT NULL REFERENCES mod_versions(id) ON DELETE CASCADE,
    source_path TEXT NOT NULL,
    destination_path TEXT NOT NULL,
    kind TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    size INTEGER NOT NULL,
    PRIMARY KEY(version_id, destination_path)
);

CREATE INDEX mods_game_idx ON mods(game_app_id);
CREATE INDEX files_destination_idx ON files(destination_path);
