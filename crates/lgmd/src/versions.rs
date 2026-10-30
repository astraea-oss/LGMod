//! Versions of one mod. A mod keeps its name, enabled state, creation order and
//! conflict choices while its active archive changes. Inactive versions stay in
//! the immutable store, so switching back never re-imports or downloads.
use super::{Database, StoredMod, configurations, unix_seconds};
use crate::mod_matching::{Installed, filename_version};
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, params};

#[derive(Clone, Debug)]
pub struct StoredVersion {
    pub id: String,
    pub archive_hash: String,
    pub archive_format: String,
    pub imported_at: u64,
    pub file_count: u32,
    pub original_filename: String,
    pub archive_size: u64,
    pub version: String,
    /// The label came from the download name, not a confirmed Nexus source.
    pub version_from_filename: bool,
    pub nexus_file_id: u64,
    pub active: bool,
}

fn retire_prepared(connection: &Connection, game: &str) -> Result<()> {
    connection.execute(
        "UPDATE projection_generations SET state='retired' WHERE game_app_id=?1 AND state='prepared'",
        [game],
    )?;
    Ok(())
}

fn visible_mod(connection: &Connection, mod_id: &str) -> Result<(String, String, String, bool)> {
    connection
        .query_row(
            "SELECT game_app_id, COALESCE(active_version_id, ''), name, enabled FROM mods
             WHERE id=?1 AND deleted_at IS NULL",
            [mod_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?
        .context("mod does not exist")
}

fn selected_candidate(json: Option<String>) -> Result<Option<crate::nexus::Candidate>> {
    let Some(json) = json else { return Ok(None) };
    let source: crate::nexus::Source = serde_json::from_str(&json)?;
    Ok(source
        .candidates
        .into_iter()
        .find(|candidate| candidate.file_id == source.selected_file_id && candidate.file_id != 0))
}

impl Database {
    pub fn list_versions(&self, mod_id: &str) -> Result<Vec<StoredVersion>> {
        let connection = self.lock()?;
        let (_, active, _, _) = visible_mod(&connection, mod_id)?;
        let rows = connection
            .prepare(
                "SELECT v.id, v.archive_hash, v.archive_format, v.imported_at,
                        (SELECT COUNT(*) FROM files f WHERE f.version_id = v.id),
                        COALESCE(s.original_filename, ''), COALESCE(s.archive_size, 0),
                        n.source_json
                 FROM mod_versions v
                 LEFT JOIN import_sources s ON s.version_id = v.id
                 LEFT JOIN nexus_sources n ON n.version_id = v.id AND n.archive_sha256 = v.archive_hash
                 WHERE v.mod_id = ?1
                 ORDER BY v.imported_at DESC, v.rowid DESC",
            )?
            .query_map([mod_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, u64>(3)?,
                    row.get::<_, u32>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, u64>(6)?,
                    row.get::<_, Option<String>>(7)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut versions = Vec::with_capacity(rows.len());
        for (id, archive_hash, archive_format, imported_at, file_count, file_name, size, json) in
            rows
        {
            let candidate = selected_candidate(json)?;
            versions.push(StoredVersion {
                active: id == active,
                id,
                archive_hash,
                archive_format,
                imported_at,
                file_count,
                archive_size: size,
                nexus_file_id: candidate.as_ref().map_or(0, |c| c.file_id),
                version_from_filename: candidate.is_none(),
                version: candidate.map_or_else(String::new, |c| c.version),
                original_filename: file_name,
            });
        }
        // Read a label from the download name only when Nexus has not confirmed one.
        let nexus_mod_id = self_nexus_mod_id(&connection, mod_id)?;
        for version in versions.iter_mut().filter(|v| v.version_from_filename) {
            version.version = filename_version(&version.original_filename, nexus_mod_id);
        }
        Ok(versions)
    }

    pub fn set_active_version(&self, mod_id: &str, version_id: &str) -> Result<StoredMod> {
        {
            let mut connection = self.lock()?;
            let transaction = connection.transaction()?;
            let (game, active, _, _) = visible_mod(&transaction, mod_id)?;
            configurations::editable(&transaction, &game)?;
            if active != version_id {
                let changed = transaction.execute(
                    "UPDATE mods SET active_version_id=?2, updated_at=?3 WHERE id=?1
                     AND EXISTS(SELECT 1 FROM mod_versions WHERE id=?2 AND mod_id=?1)",
                    params![mod_id, version_id, unix_seconds()?],
                )?;
                if changed != 1 {
                    bail!("That version does not belong to this mod; refresh the mod details");
                }
                retire_prepared(&transaction, &game)?;
            }
            transaction.commit()?;
        }
        Ok(self.get_mod(mod_id)?.context("mod is missing")?.r#mod)
    }

    /// Reuses an earlier version when its exact archive is imported again as an
    /// update. Runs inside the import operation, so it skips the idle check.
    pub fn activate_archive(&self, mod_id: &str, sha256: &str) -> Result<()> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        let (game, _, _, _) = visible_mod(&transaction, mod_id)?;
        let changed = transaction.execute(
            "UPDATE mods SET active_version_id=(SELECT id FROM mod_versions
                 WHERE mod_id=?1 AND archive_hash=?2), updated_at=?3
             WHERE id=?1 AND EXISTS(SELECT 1 FROM mod_versions WHERE mod_id=?1 AND archive_hash=?2)",
            params![mod_id, sha256, unix_seconds()?],
        )?;
        if changed != 1 {
            bail!("archive is not a version of this mod");
        }
        retire_prepared(&transaction, &game)?;
        transaction.commit()?;
        Ok(())
    }

    /// Forgets an inactive version. Its store files are kept, like removed mods,
    /// because a pinned session may still be reading them.
    pub fn delete_version(&self, mod_id: &str, version_id: &str) -> Result<StoredMod> {
        {
            let mut connection = self.lock()?;
            let transaction = connection.transaction()?;
            let (game, active, _, _) = visible_mod(&transaction, mod_id)?;
            configurations::editable(&transaction, &game)?;
            if active == version_id {
                bail!("Switch to another version before deleting the version in use");
            }
            let changed = transaction.execute(
                "DELETE FROM mod_versions WHERE id=?1 AND mod_id=?2",
                params![version_id, mod_id],
            )?;
            if changed != 1 {
                bail!("That version does not belong to this mod; refresh the mod details");
            }
            transaction.commit()?;
        }
        Ok(self.get_mod(mod_id)?.context("mod is missing")?.r#mod)
    }

    /// Moves every version of `source` into `target` and removes `source` from
    /// the list. `target` keeps its name, position and conflict choices; the
    /// most recently imported of the two active versions becomes active.
    pub fn merge_mods(&self, target: &str, source: &str) -> Result<StoredMod> {
        if target == source {
            bail!("Choose a different mod to merge into");
        }
        {
            let mut connection = self.lock()?;
            let transaction = connection.transaction()?;
            let (game, target_active, target_name, target_enabled) =
                visible_mod(&transaction, target)?;
            let (source_game, source_active, _, source_enabled) =
                visible_mod(&transaction, source)?;
            if game != source_game {
                bail!("Both mods must belong to the same game");
            }
            configurations::editable(&transaction, &game)?;
            let identical: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM mod_versions a JOIN mod_versions b
                 ON a.content_hash = b.content_hash WHERE a.mod_id=?1 AND b.mod_id=?2)",
                params![target, source],
                |row| row.get(0),
            )?;
            if identical {
                bail!("Both mods contain an identical archive; delete one of them instead");
            }
            let newest: String = transaction.query_row(
                "SELECT id FROM mod_versions WHERE id IN (?1, ?2)
                 ORDER BY imported_at DESC, rowid DESC LIMIT 1",
                params![target_active, source_active],
                |row| row.get(0),
            )?;
            let now = unix_seconds()?;
            transaction.execute(
                "UPDATE mod_versions SET mod_id=?1 WHERE mod_id=?2",
                params![target, source],
            )?;
            transaction.execute(
                "UPDATE mods SET active_version_id=?2, enabled=?3, updated_at=?4 WHERE id=?1",
                params![target, newest, target_enabled || source_enabled, now],
            )?;
            // The emptied mod row remains for generation provenance, like removals.
            transaction.execute(
                "UPDATE mods SET enabled=0, deleted_at=?2, updated_at=?2, active_version_id=NULL
                 WHERE id=?1",
                params![source, now],
            )?;
            transaction.execute(
                "UPDATE conflict_choices SET winner_mod_id=?1 WHERE winner_mod_id=?2",
                params![target, source],
            )?;
            configurations::remap_merged(&transaction, &game, source, target, &target_name)?;
            retire_prepared(&transaction, &game)?;
            transaction.commit()?;
        }
        Ok(self.get_mod(target)?.context("mod is missing")?.r#mod)
    }

    /// The registry facts used to suggest which installed mod an archive updates.
    pub fn match_inputs(&self, game: &str) -> Result<Vec<Installed>> {
        let mods = self.list_mods(game)?;
        let connection = self.lock()?;
        let mut files =
            connection.prepare("SELECT lower(destination_path) FROM files WHERE version_id=?1")?;
        let mut installed = Vec::with_capacity(mods.len());
        for item in mods {
            let (created_at, original_filename): (i64, String) = connection.query_row(
                "SELECT m.created_at, COALESCE(s.original_filename, '') FROM mods m
                 LEFT JOIN import_sources s ON s.version_id = ?2 WHERE m.id = ?1",
                params![item.id, item.version_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            let update = item
                .metadata
                .nexus_update
                .as_ref()
                .filter(|update| update.state == "update_available")
                .and_then(|update| update.latest.as_ref());
            installed.push(Installed {
                destinations: files
                    .query_map([&item.version_id], |row| row.get(0))?
                    .collect::<rusqlite::Result<_>>()?,
                update_uploaded_at: update.map(|file| file.uploaded_at),
                update_version: update.map_or_else(String::new, |file| file.version.clone()),
                mod_id: item.id,
                name: item.name,
                version: item.metadata.version_label,
                nexus_mod_id: item.metadata.nexus_mod_id,
                original_filename,
                created_at,
            });
        }
        Ok(installed)
    }
}

/// The Nexus mod ID confirmed for any version of this mod.
fn self_nexus_mod_id(connection: &Connection, mod_id: &str) -> Result<u64> {
    let sources = connection
        .prepare(
            "SELECT n.source_json FROM nexus_sources n JOIN mod_versions v
             ON v.id = n.version_id AND v.archive_hash = n.archive_sha256 WHERE v.mod_id=?1",
        )?
        .query_map([mod_id], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for json in sources {
        if let Some(candidate) = selected_candidate(Some(json))? {
            return Ok(candidate.mod_id);
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, Database) {
        let temp = tempfile::TempDir::new().unwrap();
        let database = Database::open(&temp.path().join("db.sqlite")).unwrap();
        database.lock().unwrap().execute_batch("
            INSERT INTO games VALUES ('steam:1','Game','steam','/fixture','42',NULL,'found',1,1);
            INSERT INTO mods(id,game_app_id,name,enabled,created_at,updated_at) VALUES ('old','steam:1','Suit',1,1,1),('new','steam:1','Suit (2.0)',0,5,5),('other','steam:1','Other',1,3,3);
            INSERT INTO mod_versions VALUES ('v1','old','h1','h1','zip','/store/old/v1',1),('v2','new','h2','h2','zip','/store/new/v2',5),('vo','other','ho','ho','zip','/store/other/vo',3);
            INSERT INTO import_sources VALUES ('v1','manual','/d/Suit-500-1-0-1600000000.zip','Suit-500-1-0-1600000000.zip',10,1),('v2','manual','/d/Suit-500-2-0-1700000000.zip','Suit-500-2-0-1700000000.zip',10,5);
            INSERT INTO files VALUES ('v1','suit.archive','archive/pc/mod/suit.archive','archive','a',1),('v2','suit.archive','archive/pc/mod/suit.archive','archive','b',1),('vo','suit.archive','archive/pc/mod/suit.archive','archive','c',1);
            INSERT INTO conflict_choices VALUES ('steam:1','archive/pc/mod/suit.archive','new',1);
            INSERT INTO observed_baselines VALUES ('baseline','steam:1','42','/fixture','hash','/baseline',1,1,1);
            INSERT INTO projection_generations VALUES ('generation','steam:1','baseline','hash','/generation',1,'prepared',1);
        ").unwrap();
        (temp, database)
    }

    fn generation_state(database: &Database) -> String {
        database
            .lock()
            .unwrap()
            .query_row("SELECT state FROM projection_generations", [], |row| {
                row.get(0)
            })
            .unwrap()
    }

    #[test]
    fn first_version_is_active_and_labels_come_from_download_names() {
        let (_temp, database) = fixture();
        let listed = database.list_mods("steam:1").unwrap();
        assert_eq!(listed.len(), 3);
        let old = listed.iter().find(|item| item.id == "old").unwrap();
        assert_eq!(
            (old.version_id.as_str(), old.metadata.version_count),
            ("v1", 1)
        );
        assert_eq!(old.metadata.version_label, "1.0");
        let versions = database.list_versions("old").unwrap();
        assert!(versions[0].active && versions[0].version_from_filename);
    }

    #[test]
    fn merge_keeps_target_identity_and_activates_newest_version() {
        let (temp, database) = fixture();
        database
            .save_configuration("steam:1", "Before merge")
            .unwrap();
        let merged = database.merge_mods("old", "new").unwrap();
        assert_eq!(merged.id, "old");
        assert_eq!(merged.name, "Suit");
        assert_eq!(merged.version_id, "v2");
        assert!(merged.enabled);
        assert_eq!(merged.metadata.version_count, 2);
        assert_eq!(generation_state(&database), "retired");
        let ids: Vec<_> = database
            .list_mods("steam:1")
            .unwrap()
            .into_iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(ids, ["old", "other"]);
        // The conflict choice followed the archive into its new owner.
        let conflict = database.list_conflicts("steam:1").unwrap().remove(0);
        assert_eq!(conflict.winner_mod_id, "old");
        // Two separately enabled copies no longer conflict with each other.
        assert_eq!(conflict.providers.len(), 2);

        // Switching back is instant and survives restart.
        database.set_active_version("old", "v1").unwrap();
        drop(database);
        let database = Database::open(&temp.path().join("db.sqlite")).unwrap();
        let old = database.get_mod("old").unwrap().unwrap().r#mod;
        assert_eq!(old.version_id, "v1");
        let versions = database.list_versions("old").unwrap();
        assert_eq!(
            versions
                .iter()
                .map(|v| (v.id.as_str(), v.active))
                .collect::<Vec<_>>(),
            [("v2", false), ("v1", true)]
        );

        // The saved configuration, taken before the merge, restores onto the
        // merged mod with its archive in use at the time.
        let saved = database.list_configurations("steam:1").unwrap().remove(0);
        database.apply_configuration("steam:1", &saved.id).unwrap();
        let old = database.get_mod("old").unwrap().unwrap().r#mod;
        assert_eq!((old.version_id.as_str(), old.enabled), ("v1", true));
    }

    #[test]
    fn active_version_cannot_be_deleted_and_foreign_versions_are_rejected() {
        let (_temp, database) = fixture();
        database.merge_mods("old", "new").unwrap();
        assert!(database.delete_version("old", "v2").is_err());
        assert!(database.set_active_version("old", "vo").is_err());
        assert!(database.delete_version("old", "vo").is_err());
        assert!(database.merge_mods("old", "old").is_err());
        assert!(database.merge_mods("old", "new").is_err());
        let remaining = database.delete_version("old", "v1").unwrap();
        assert_eq!(remaining.metadata.version_count, 1);
        assert_eq!(database.list_versions("old").unwrap().len(), 1);
    }

    #[test]
    fn version_changes_wait_for_sessions_and_operations() {
        let (_temp, database) = fixture();
        database.lock().unwrap().execute_batch("INSERT INTO operations(id,kind,game_app_id,state,created_at,updated_at) VALUES ('op','prepare','steam:1','running',1,1)").unwrap();
        assert!(database.merge_mods("old", "new").is_err());
        assert_eq!(database.list_mods("steam:1").unwrap().len(), 3);
    }

    #[test]
    fn match_inputs_expose_active_files_and_found_updates() {
        let (_temp, database) = fixture();
        let inputs = database.match_inputs("steam:1").unwrap();
        let old = inputs.iter().find(|item| item.mod_id == "old").unwrap();
        assert_eq!(old.original_filename, "Suit-500-1-0-1600000000.zip");
        assert!(old.destinations.contains("archive/pc/mod/suit.archive"));
        let pairs = crate::mod_matching::duplicate_pairs(&inputs);
        assert!(
            pairs
                .iter()
                .any(|pair| pair.source_mod_id == "new" && pair.target.mod_id == "old")
        );
    }
}
