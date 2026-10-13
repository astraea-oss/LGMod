CREATE TABLE sessions (
    id TEXT PRIMARY KEY NOT NULL,
    game_app_id TEXT NOT NULL REFERENCES games(app_id) ON DELETE CASCADE,
    generation_id TEXT NOT NULL REFERENCES projection_generations(id),
    state TEXT NOT NULL CHECK(state IN ('preparing', 'mounted', 'draining', 'unmounted', 'recovery_required')),
    mount_token TEXT NOT NULL,
    mount_root TEXT NOT NULL,
    output_root TEXT NOT NULL,
    worker_pid INTEGER,
    error TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE UNIQUE INDEX sessions_one_live_game
ON sessions(game_app_id)
WHERE state IN ('preparing', 'mounted', 'draining', 'recovery_required');
