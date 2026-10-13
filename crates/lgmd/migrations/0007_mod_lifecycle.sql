ALTER TABLE mods ADD COLUMN deleted_at INTEGER;
CREATE INDEX mods_visible_game_idx ON mods(game_app_id, deleted_at, created_at);
