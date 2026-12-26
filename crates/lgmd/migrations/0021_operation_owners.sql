-- Operations also belong to Minecraft instances, which have no games row, and to
-- shared work owned by lgmod:<name>. SQLite cannot drop a foreign key, so the
-- table is rebuilt with every record intact. Database::create_operation checks
-- the owner. The historical column name is retained.
CREATE TABLE operations_v21 (
    id TEXT PRIMARY KEY NOT NULL,
    kind TEXT NOT NULL,
    game_app_id TEXT NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('queued', 'running', 'succeeded', 'failed', 'cancelled')),
    completed_units INTEGER NOT NULL DEFAULT 0,
    total_units INTEGER NOT NULL DEFAULT 0,
    message TEXT NOT NULL DEFAULT '',
    error TEXT,
    result_id TEXT,
    cancel_requested INTEGER NOT NULL DEFAULT 0 CHECK(cancel_requested IN (0, 1)),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
INSERT INTO operations_v21
    SELECT id, kind, game_app_id, state, completed_units, total_units, message,
           error, result_id, cancel_requested, created_at, updated_at
    FROM operations ORDER BY rowid;
DROP TABLE operations;
ALTER TABLE operations_v21 RENAME TO operations;
CREATE UNIQUE INDEX operations_one_active_kind
ON operations(game_app_id, kind)
WHERE state IN ('queued', 'running');
