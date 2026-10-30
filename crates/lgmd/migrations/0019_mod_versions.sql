-- A mod keeps every imported archive as a version; exactly one is active.
-- Inactive versions stay in the immutable store so switching back is instant.
ALTER TABLE mods ADD COLUMN active_version_id TEXT;
UPDATE mods SET active_version_id = (
    SELECT v.id FROM mod_versions v WHERE v.mod_id = mods.id
    ORDER BY v.imported_at DESC, v.rowid DESC LIMIT 1
);
CREATE INDEX mod_versions_mod_idx ON mod_versions(mod_id, imported_at);
-- A mod's first version is always active; later versions are activated explicitly.
CREATE TRIGGER mod_versions_first_active AFTER INSERT ON mod_versions
BEGIN
    UPDATE mods SET active_version_id = NEW.id
    WHERE id = NEW.mod_id AND active_version_id IS NULL;
END;
