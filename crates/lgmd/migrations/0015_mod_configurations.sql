CREATE TABLE mod_configurations (
    id TEXT PRIMARY KEY NOT NULL,
    game_app_id TEXT NOT NULL REFERENCES games(app_id) ON DELETE CASCADE,
    name TEXT NOT NULL COLLATE NOCASE,
    created_at INTEGER NOT NULL,
    snapshot_json TEXT NOT NULL,
    UNIQUE(game_app_id, name)
);
