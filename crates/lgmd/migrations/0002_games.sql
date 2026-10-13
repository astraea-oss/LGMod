CREATE TABLE games (
    app_id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    platform TEXT NOT NULL,
    install_path TEXT NOT NULL,
    build_id TEXT NOT NULL,
    runtime TEXT,
    state TEXT NOT NULL CHECK (state IN ('found', 'incomplete', 'missing')),
    discovered_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX games_state_idx ON games(state);
