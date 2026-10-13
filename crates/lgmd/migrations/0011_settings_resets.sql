CREATE TABLE settings_resets (
    game_app_id TEXT NOT NULL REFERENCES games(app_id),
    owner TEXT NOT NULL,
    session_floor INTEGER NOT NULL,
    PRIMARY KEY(game_app_id, owner)
);
