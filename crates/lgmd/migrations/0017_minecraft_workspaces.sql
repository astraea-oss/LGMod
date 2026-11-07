-- Minecraft owns separate per-instance documents. Steam registry records and
-- immutable historical manifests are unchanged by this additive migration.
CREATE TABLE minecraft_workspaces (
    game_id TEXT PRIMARY KEY CHECK(game_id LIKE 'prism:%' AND lgm_valid_game_id(game_id, 'prism')),
    instance_directory TEXT NOT NULL UNIQUE,
    document TEXT NOT NULL CHECK(json_valid(document))
);
