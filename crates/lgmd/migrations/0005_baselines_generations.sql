CREATE TABLE observed_baselines (
    id TEXT PRIMARY KEY NOT NULL,
    game_app_id TEXT NOT NULL REFERENCES games(app_id) ON DELETE CASCADE,
    build_id TEXT NOT NULL,
    install_path TEXT NOT NULL,
    identity_hash TEXT NOT NULL,
    manifest_path TEXT NOT NULL UNIQUE,
    file_count INTEGER NOT NULL,
    total_size INTEGER NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE TABLE projection_generations (
    id TEXT PRIMARY KEY NOT NULL,
    game_app_id TEXT NOT NULL REFERENCES games(app_id) ON DELETE CASCADE,
    baseline_id TEXT NOT NULL REFERENCES observed_baselines(id),
    manifest_hash TEXT NOT NULL,
    manifest_path TEXT NOT NULL UNIQUE,
    entry_count INTEGER NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('prepared', 'active', 'retired')),
    created_at INTEGER NOT NULL
);

CREATE TABLE projection_entries (
    generation_id TEXT NOT NULL REFERENCES projection_generations(id) ON DELETE CASCADE,
    destination_path TEXT NOT NULL,
    source_path TEXT NOT NULL,
    mod_id TEXT NOT NULL REFERENCES mods(id),
    content_hash TEXT NOT NULL,
    size INTEGER NOT NULL,
    PRIMARY KEY(generation_id, destination_path)
);

CREATE INDEX baselines_game_idx ON observed_baselines(game_app_id, created_at);
CREATE INDEX generations_game_idx ON projection_generations(game_app_id, created_at);
