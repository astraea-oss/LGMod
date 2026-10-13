CREATE TABLE conflict_choices (
    game_app_id TEXT NOT NULL REFERENCES games(app_id) ON DELETE CASCADE,
    destination_key TEXT NOT NULL,
    winner_mod_id TEXT NOT NULL REFERENCES mods(id) ON DELETE CASCADE,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY(game_app_id, destination_key)
);
