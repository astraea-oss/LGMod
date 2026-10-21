-- Rust validates and converts parent/child identities in this same transaction.
-- Historical column names remain for storage/wire compatibility; values are
-- canonical steam:<appid> / prism:<instance> identities from now on.
CREATE TRIGGER IF NOT EXISTS games_identity_insert BEFORE INSERT ON games
WHEN NOT lgm_valid_game_id(NEW.app_id, NEW.platform)
BEGIN SELECT RAISE(ABORT, 'invalid canonical game identity/platform'); END;
CREATE TRIGGER IF NOT EXISTS games_identity_update BEFORE UPDATE OF app_id, platform ON games
WHEN NOT lgm_valid_game_id(NEW.app_id, NEW.platform)
BEGIN SELECT RAISE(ABORT, 'invalid canonical game identity/platform'); END;
