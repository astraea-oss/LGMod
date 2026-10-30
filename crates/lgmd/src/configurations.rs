//! Named, transactional registry loadouts. Never copy settings or game files.
use super::{Database, unix_seconds};
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

#[derive(Debug)]
pub struct StoredConfiguration {
    pub id: String,
    pub name: String,
    pub created_at: u64,
    pub mod_count: u32,
    pub enabled_count: u32,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    version: u32,
    mods: Vec<Member>,
    choices: Vec<(String, String)>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Member {
    id: String,
    name: String,
    version_id: String,
    enabled: bool,
}

pub(super) fn editable(connection: &Connection, game: &str) -> Result<()> {
    let registered: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM games WHERE app_id=?1)",
        [game],
        |row| row.get(0),
    )?;
    if !registered {
        bail!("game is not registered");
    }
    let busy: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sessions WHERE game_app_id=?1
            AND state IN ('preparing','mounted','draining','recovery_required'))
         OR EXISTS(SELECT 1 FROM operations WHERE game_app_id=?1 AND state IN ('queued','running'))",
        [game], |row| row.get(0))?;
    if busy {
        bail!(
            "Close the game and deactivate its session, and wait for running operations before changing configurations."
        );
    }
    Ok(())
}

fn summary(id: String, name: String, created_at: u64, snapshot: &Snapshot) -> StoredConfiguration {
    StoredConfiguration {
        id,
        name,
        created_at,
        mod_count: snapshot.mods.len() as u32,
        enabled_count: snapshot.mods.iter().filter(|item| item.enabled).count() as u32,
    }
}

/// After `source` was merged into `target` as a version, saved configurations
/// refer to `target` instead. When both were saved, the enabled one is kept so a
/// restore still selects the archive the user had in use.
pub(super) fn remap_merged(
    connection: &Connection,
    game: &str,
    source: &str,
    target: &str,
    target_name: &str,
) -> Result<()> {
    let saved = connection
        .prepare("SELECT id,snapshot_json FROM mod_configurations WHERE game_app_id=?1")?
        .query_map([game], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, json) in saved {
        let mut snapshot: Snapshot = serde_json::from_str(&json)?;
        let Some(index) = snapshot.mods.iter().position(|member| member.id == source) else {
            continue;
        };
        let mut moved = snapshot.mods.remove(index);
        moved.id = target.to_owned();
        moved.name = target_name.to_owned();
        match snapshot.mods.iter_mut().find(|member| member.id == target) {
            Some(existing) if !existing.enabled && moved.enabled => *existing = moved,
            Some(_) => {}
            None => snapshot.mods.push(moved),
        }
        for (_, owner) in &mut snapshot.choices {
            if owner == source {
                *owner = target.to_owned();
            }
        }
        connection.execute(
            "UPDATE mod_configurations SET snapshot_json=?2 WHERE id=?1",
            params![id, serde_json::to_string(&snapshot)?],
        )?;
    }
    Ok(())
}

fn invalidate(connection: &Connection, game: &str) -> Result<()> {
    connection.execute("UPDATE projection_generations SET state='retired' WHERE game_app_id=?1 AND state='prepared'", [game])?;
    Ok(())
}

impl Database {
    pub fn list_configurations(&self, game: &str) -> Result<Vec<StoredConfiguration>> {
        let connection = self.lock()?;
        let mut statement = connection.prepare(
            "SELECT id,name,created_at,snapshot_json FROM mod_configurations WHERE game_app_id=?1 ORDER BY created_at DESC,rowid DESC")?;
        let rows = statement.query_map([game], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, u64>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        rows.map(|row| {
            let (id, name, created, json) = row?;
            let snapshot: Snapshot = serde_json::from_str(&json)?;
            Ok(summary(id, name, created, &snapshot))
        })
        .collect()
    }

    pub fn save_configuration(&self, game: &str, name: &str) -> Result<StoredConfiguration> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 80 || name.chars().any(char::is_control) {
            bail!(
                "Use a configuration name between 1 and 80 characters, without control characters."
            );
        }
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        editable(&transaction, game)?;
        let count: u32 = transaction.query_row(
            "SELECT COUNT(*) FROM mod_configurations WHERE game_app_id=?1",
            [game],
            |row| row.get(0),
        )?;
        if count >= 100 {
            bail!("There are already 100 saved configurations. Delete an old configuration first.");
        }
        let exists: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM mod_configurations WHERE game_app_id=?1 AND name=?2 COLLATE NOCASE)", params![game,name], |row| row.get(0))?;
        if exists {
            bail!(
                "A configuration with that name already exists. Use a different name; existing configurations are never overwritten."
            );
        }
        let mods = transaction
            .prepare(
                "SELECT m.id,m.name,v.id,m.enabled FROM mods m JOIN mod_versions v ON v.id=m.active_version_id
             WHERE m.game_app_id=?1 AND m.deleted_at IS NULL ORDER BY m.id,v.id",
            )?
            .query_map([game], |row| {
                Ok(Member {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    version_id: row.get(2)?,
                    enabled: row.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if mods.is_empty() {
            bail!("There are no installed mods to save.");
        }
        let choices = transaction.prepare(
            "SELECT c.destination_key,c.winner_mod_id FROM conflict_choices c JOIN mods m ON m.id=c.winner_mod_id
             WHERE c.game_app_id=?1 AND m.game_app_id=?1 AND m.deleted_at IS NULL ORDER BY c.destination_key")?
            .query_map([game], |row| Ok((row.get(0)?,row.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if mods.len() > 10_000 || choices.len() > 20_000 {
            bail!("Configuration exceeds the supported size.");
        }
        let snapshot = Snapshot {
            version: 1,
            mods,
            choices,
        };
        let id = uuid::Uuid::new_v4().to_string();
        let created_at = unix_seconds()?;
        transaction.execute("INSERT INTO mod_configurations(id,game_app_id,name,created_at,snapshot_json) VALUES (?1,?2,?3,?4,?5)",
            params![id,game,name,created_at,serde_json::to_string(&snapshot)?])?;
        transaction.commit()?;
        Ok(summary(id, name.into(), created_at as u64, &snapshot))
    }

    pub fn apply_configuration(&self, game: &str, id: &str) -> Result<()> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        editable(&transaction, game)?;
        let json: String = transaction
            .query_row(
                "SELECT snapshot_json FROM mod_configurations WHERE game_app_id=?1 AND id=?2",
                params![game, id],
                |row| row.get(0),
            )
            .optional()?
            .context("saved configuration was not found for this game")?;
        let snapshot: Snapshot = serde_json::from_str(&json)?;
        if snapshot.version != 1 {
            bail!("Unsupported configuration version.");
        }
        // Validate everything before changing anything. Never partially restore,
        // revive deleted mods, substitute versions or download replacements.
        // A saved version that is now inactive is restored by reactivating it.
        for member in &snapshot.mods {
            let valid: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM mods m JOIN mod_versions v ON v.mod_id=m.id
                 WHERE m.id=?1 AND m.game_app_id=?2 AND m.deleted_at IS NULL AND v.id=?3)",
                params![member.id, game, member.version_id],
                |row| row.get(0),
            )?;
            if !valid {
                bail!(
                    "Cannot restore: '{}' or its saved version was removed. No mods were changed.",
                    member.name
                );
            }
        }
        for (path, owner) in &snapshot.choices {
            let member = snapshot.mods.iter().find(|member| &member.id == owner);
            let provides: bool = match member {
                Some(member) => transaction.query_row(
                    "SELECT EXISTS(SELECT 1 FROM files WHERE version_id=?1 AND lower(destination_path)=?2)",
                    params![member.version_id, path], |row| row.get(0))?,
                None => false,
            };
            if !provides {
                bail!("Saved file-conflict choice is no longer available. No mods were changed.");
            }
        }
        let now = unix_seconds()?;
        // Mods installed after this snapshot default off, giving an exact saved
        // enabled set rather than unexpectedly retaining new dependencies/mods.
        transaction.execute(
            "UPDATE mods SET enabled=0,updated_at=?2 WHERE game_app_id=?1 AND deleted_at IS NULL",
            params![game, now],
        )?;
        for member in &snapshot.mods {
            transaction.execute(
                "UPDATE mods SET enabled=?2,active_version_id=?4,updated_at=?3 WHERE id=?1",
                params![member.id, member.enabled, now, member.version_id],
            )?;
        }
        transaction.execute("DELETE FROM conflict_choices WHERE game_app_id=?1", [game])?;
        for (path, owner) in &snapshot.choices {
            transaction.execute("INSERT INTO conflict_choices(game_app_id,destination_key,winner_mod_id,updated_at) VALUES (?1,?2,?3,?4)", params![game,path,owner,now])?;
        }
        invalidate(&transaction, game)?;
        transaction.commit()?;
        Ok(())
    }

    pub fn delete_configuration(&self, game: &str, id: &str) -> Result<()> {
        let changed = self.lock()?.execute(
            "DELETE FROM mod_configurations WHERE game_app_id=?1 AND id=?2",
            params![game, id],
        )?;
        if changed == 0 {
            bail!("Saved configuration was not found for this game.");
        }
        Ok(())
    }

    pub fn set_all_mods_enabled(&self, game: &str, enabled: bool) -> Result<()> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        editable(&transaction, game)?;
        let changed = transaction.execute("UPDATE mods SET enabled=?2,updated_at=?3 WHERE game_app_id=?1 AND deleted_at IS NULL AND enabled<>?2", params![game,enabled,unix_seconds()?])?;
        if changed > 0 {
            invalidate(&transaction, game)?;
        }
        transaction.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, Database) {
        let temp = tempfile::TempDir::new().unwrap();
        let database = Database::open(&temp.path().join("db.sqlite")).unwrap();
        database.lock().unwrap().execute_batch("
            INSERT INTO games VALUES ('steam:1','Game','steam','/fixture','42',NULL,'found',1,1);
            INSERT INTO games VALUES ('steam:2','Other','steam','/other','42',NULL,'found',1,1);
            INSERT INTO mods(id,game_app_id,name,enabled,created_at,updated_at) VALUES ('a','steam:1','First',1,1,1),('b','steam:1','Second',0,2,2),('foreign','steam:2','Foreign',1,1,1);
            INSERT INTO mod_versions VALUES ('va','a','a','a','zip','/fixture/a',1),('vb','b','b','b','zip','/fixture/b',2),('vf','foreign','f','f','zip','/fixture/f',1);
            INSERT INTO files VALUES ('va','shared.ini','shared.ini','config','a',1),('vb','shared.ini','shared.ini','config','b',1);
            INSERT INTO conflict_choices VALUES ('steam:1','shared.ini','b',1);
            INSERT INTO observed_baselines VALUES ('baseline','steam:1','42','/fixture','hash','/baseline',1,1,1);
            INSERT INTO projection_generations VALUES ('generation','steam:1','baseline','hash','/generation',1,'prepared',1);
        ").unwrap();
        (temp, database)
    }
    fn enabled(database: &Database, id: &str) -> bool {
        database
            .lock()
            .unwrap()
            .query_row("SELECT enabled FROM mods WHERE id=?1", [id], |row| {
                row.get(0)
            })
            .unwrap()
    }
    fn winner(database: &Database) -> String {
        database
            .lock()
            .unwrap()
            .query_row(
                "SELECT winner_mod_id FROM conflict_choices WHERE game_app_id='steam:1'",
                [],
                |row| row.get(0),
            )
            .unwrap()
    }

    #[test]
    fn configuration_survives_restart_and_restores_exact_selection_and_conflicts() {
        let (temp, database) = fixture();
        let saved = database
            .save_configuration("steam:1", "Main playthrough")
            .unwrap();
        assert_eq!((saved.mod_count, saved.enabled_count), (2, 1));
        // Saving does not invalidate the existing prepared view.
        assert_eq!(
            database
                .lock()
                .unwrap()
                .query_row("SELECT state FROM projection_generations", [], |row| row
                    .get::<_, String>(
                    0
                ))
                .unwrap(),
            "prepared"
        );
        database.set_all_mods_enabled("steam:1", false).unwrap();
        assert!(!enabled(&database, "a") && !enabled(&database, "b"));
        assert!(enabled(&database, "foreign"));
        assert_eq!(winner(&database), "b");
        assert_eq!(
            database
                .lock()
                .unwrap()
                .query_row("SELECT state FROM projection_generations", [], |row| row
                    .get::<_, String>(
                    0
                ))
                .unwrap(),
            "retired"
        );
        database.lock().unwrap().execute_batch("
            INSERT INTO mods(id,game_app_id,name,enabled,created_at,updated_at) VALUES ('new','steam:1','Added later',1,3,3);
            INSERT INTO mod_versions VALUES ('vn','new','n','n','zip','/fixture/new',3);
            UPDATE conflict_choices SET winner_mod_id='a' WHERE game_app_id='steam:1';
        ").unwrap();
        drop(database);
        let database = Database::open(&temp.path().join("db.sqlite")).unwrap();
        assert_eq!(
            database.list_configurations("steam:1").unwrap()[0].id,
            saved.id
        );
        database.apply_configuration("steam:1", &saved.id).unwrap();
        assert!(enabled(&database, "a"));
        assert!(!enabled(&database, "b") && !enabled(&database, "new"));
        assert!(enabled(&database, "foreign"));
        assert_eq!(winner(&database), "b");
        database.set_all_mods_enabled("steam:1", true).unwrap();
        assert!(enabled(&database, "a") && enabled(&database, "b") && enabled(&database, "new"));
        database.delete_configuration("steam:1", &saved.id).unwrap();
        assert!(database.list_configurations("steam:1").unwrap().is_empty());
        assert!(enabled(&database, "a"));
    }

    #[test]
    fn missing_or_changed_mods_and_conflict_choices_never_partially_restore() {
        for change in [
            "UPDATE mods SET deleted_at=10 WHERE id='b'",
            "DELETE FROM files WHERE version_id='vb'; UPDATE mod_versions SET id='changed' WHERE id='vb'",
            "DELETE FROM files WHERE version_id='vb'",
        ] {
            let (_temp, database) = fixture();
            let saved = database.save_configuration("steam:1", "Main").unwrap();
            database.set_all_mods_enabled("steam:1", false).unwrap();
            database.lock().unwrap().execute_batch(change).unwrap();
            let error = database
                .apply_configuration("steam:1", &saved.id)
                .unwrap_err();
            assert!(error.to_string().contains("No mods were changed"));
            assert!(!enabled(&database, "a"));
            assert_eq!(winner(&database), "b");
        }
    }

    #[test]
    fn configuration_names_scope_and_busy_guards_are_enforced_in_database() {
        let (_temp, database) = fixture();
        for name in ["", "   ", "bad\nname", &"x".repeat(81)] {
            assert!(database.save_configuration("steam:1", name).is_err());
        }
        let saved = database.save_configuration("steam:1", "  Main  ").unwrap();
        assert_eq!(saved.name, "Main");
        assert!(database.save_configuration("steam:1", "MAIN").is_err());
        assert!(database.apply_configuration("steam:2", &saved.id).is_err());
        assert!(database.delete_configuration("steam:2", &saved.id).is_err());
        assert!(database.set_all_mods_enabled("unknown", false).is_err());
        database.lock().unwrap().execute_batch("INSERT INTO sessions(id,game_app_id,generation_id,state,mount_token,mount_root,output_root,created_at,updated_at) VALUES ('live','steam:1','generation','mounted','token','/fixture','/capture',1,1)").unwrap();
        for state in ["preparing", "mounted", "draining", "recovery_required"] {
            database
                .lock()
                .unwrap()
                .execute("UPDATE sessions SET state=?1", [state])
                .unwrap();
            assert!(database.set_all_mods_enabled("steam:1", false).is_err());
            assert!(database.apply_configuration("steam:1", &saved.id).is_err());
            assert!(
                database
                    .save_configuration("steam:1", "During play")
                    .is_err()
            );
            assert!(enabled(&database, "a"));
        }
        database
            .lock()
            .unwrap()
            .execute("UPDATE sessions SET state='unmounted'", [])
            .unwrap();
        database.lock().unwrap().execute_batch("INSERT INTO operations(id,kind,game_app_id,state,created_at,updated_at) VALUES ('op','prepare','steam:1','queued',1,1)").unwrap();
        assert!(database.set_all_mods_enabled("steam:1", false).is_err());
        assert!(database.apply_configuration("steam:1", &saved.id).is_err());
        database
            .lock()
            .unwrap()
            .execute("UPDATE operations SET state='succeeded'", [])
            .unwrap();
        database.set_all_mods_enabled("steam:1", false).unwrap();
        assert!(!enabled(&database, "a"));
    }
}
