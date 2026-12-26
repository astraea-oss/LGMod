-- Microsoft accounts whose Minecraft Java ownership was verified online.
-- Tokens never belong here: they live in the desktop keyring, or in an
-- owner-only file the user explicitly allowed.
CREATE TABLE minecraft_accounts (
    id TEXT PRIMARY KEY,
    profile_id TEXT NOT NULL UNIQUE,
    username TEXT NOT NULL,
    -- Refresh tokens only work with the client ID that obtained them.
    client_id TEXT NOT NULL,
    storage TEXT NOT NULL CHECK(storage IN ('keyring', 'file')),
    active INTEGER NOT NULL DEFAULT 0 CHECK(active IN (0, 1)),
    -- NULL once an online check finds that the account no longer owns the game.
    ownership_verified_at INTEGER,
    added_at INTEGER NOT NULL
);
CREATE UNIQUE INDEX minecraft_accounts_one_active ON minecraft_accounts(active) WHERE active = 1;

CREATE TABLE minecraft_auth_settings (
    id INTEGER PRIMARY KEY CHECK(id = 1),
    client_id TEXT NOT NULL
);
