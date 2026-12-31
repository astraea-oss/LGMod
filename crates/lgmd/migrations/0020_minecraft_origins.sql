-- Workspaces belong to native, Prism or CurseForge instances. SQLite cannot
-- alter a CHECK constraint, so the table is rebuilt with every record intact.
CREATE TABLE minecraft_workspaces_v20 (
    game_id TEXT PRIMARY KEY CHECK(
        lgm_valid_game_id(game_id, 'minecraft')
        OR lgm_valid_game_id(game_id, 'prism')
        OR lgm_valid_game_id(game_id, 'curseforge')
    ),
    instance_directory TEXT NOT NULL UNIQUE,
    document TEXT NOT NULL CHECK(json_valid(document))
);
INSERT INTO minecraft_workspaces_v20 (game_id, instance_directory, document)
    SELECT game_id, instance_directory, document FROM minecraft_workspaces ORDER BY rowid;
DROP TABLE minecraft_workspaces;
ALTER TABLE minecraft_workspaces_v20 RENAME TO minecraft_workspaces;
