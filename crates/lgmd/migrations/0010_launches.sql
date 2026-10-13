CREATE TABLE session_launches (
    session_id TEXT PRIMARY KEY NOT NULL REFERENCES sessions(id),
    token TEXT NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('requested', 'claimed', 'running', 'finished', 'ambiguous')),
    requested_at INTEGER NOT NULL
);
