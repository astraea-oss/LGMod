-- Older imports predate import_sources. A matching Nexus archive basename is
-- evidence that the inferred override was just a download filename, not a
-- custom name. Preserve real edits made after the override migration.
UPDATE mods SET display_name_override = NULL
WHERE display_name_override = name
  AND updated_at <= CAST(strftime('%s', (SELECT applied_at FROM schema_migrations WHERE version = 13)) AS INTEGER)
  AND NOT EXISTS (
      SELECT 1 FROM mod_versions v JOIN import_sources s ON s.version_id = v.id
      WHERE v.mod_id = mods.id
  )
  AND EXISTS (
      SELECT 1 FROM mod_versions v
      JOIN nexus_sources n ON n.version_id = v.id AND n.archive_sha256 = v.archive_hash
      JOIN json_each(n.source_json, '$.candidates') c
      WHERE v.mod_id = mods.id AND mods.name = CASE
          WHEN lower(json_extract(c.value, '$.fileName')) LIKE '%.zip'
            OR lower(json_extract(c.value, '$.fileName')) LIKE '%.rar'
              THEN substr(json_extract(c.value, '$.fileName'), 1, length(json_extract(c.value, '$.fileName')) - 4)
          WHEN lower(json_extract(c.value, '$.fileName')) LIKE '%.7z'
              THEN substr(json_extract(c.value, '$.fileName'), 1, length(json_extract(c.value, '$.fileName')) - 3)
          ELSE json_extract(c.value, '$.fileName') END
  );
