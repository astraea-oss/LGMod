-- Where the user's CurseForge API key is stored. The key itself never belongs
-- here: it lives in the desktop keyring, or in an owner-only file the user
-- explicitly allowed.
CREATE TABLE curseforge_settings (
    id INTEGER PRIMARY KEY CHECK(id = 1),
    key_storage TEXT NOT NULL CHECK(key_storage IN ('keyring', 'file'))
);
