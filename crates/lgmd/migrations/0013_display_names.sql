ALTER TABLE mods ADD COLUMN display_name_override TEXT;

-- Preserve names that were explicitly edited or supplied at import. Default
-- archive-derived names can instead use identified Nexus metadata at read time.
UPDATE mods SET display_name_override = name
WHERE NOT EXISTS (
    SELECT 1 FROM mod_versions v JOIN import_sources s ON s.version_id = v.id
    WHERE v.mod_id = mods.id AND mods.name = CASE
        WHEN lower(s.original_filename) LIKE '%.zip' OR lower(s.original_filename) LIKE '%.rar'
            THEN substr(s.original_filename, 1, length(s.original_filename) - 4)
        WHEN lower(s.original_filename) LIKE '%.7z'
            THEN substr(s.original_filename, 1, length(s.original_filename) - 3)
        ELSE s.original_filename END
);
