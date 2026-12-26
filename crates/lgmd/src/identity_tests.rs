use super::*;
use lgm_core::{game_id::GameId, projection::ProjectionGeneration};
use std::os::unix::fs::PermissionsExt;

/// This test never opens the user's registry for writing. Only a disposable
/// SQLite backup is migrated; startup recovery and manifest repairs do not run.
#[test]
#[ignore = "opt-in read-only copy of a real pre-v16 registry"]
fn actual_registry_copy_changes_only_owner_columns() {
    let source_path = std::env::var("LGM_TEST_REGISTRY_SOURCE").expect("registry path required");
    let source =
        Connection::open_with_flags(&source_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let copy_path = temp.path().join("copy.db");
    let mut copy = Connection::open(&copy_path).unwrap();
    rusqlite::backup::Backup::new(&source, &mut copy)
        .unwrap()
        .run_to_completion(128, std::time::Duration::from_millis(10), None)
        .unwrap();
    drop(source);
    let version: i64 = copy
        .query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(
        version, 15,
        "this verification requires a pre-v16 registry copy"
    );
    let tables = copy.prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' AND name != 'schema_migrations' ORDER BY name").unwrap()
        .query_map([], |r| r.get::<_,String>(0)).unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap();
    fn rows(
        connection: &Connection,
        table: &str,
        normalize: bool,
    ) -> Vec<Vec<rusqlite::types::Value>> {
        // Table names come only from SQLite's own schema, and are still quoted.
        let quoted = table.replace('"', "\"\"");
        let mut statement = connection
            .prepare(&format!("SELECT rowid,* FROM \"{quoted}\" ORDER BY rowid"))
            .unwrap();
        let names = statement
            .column_names()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        statement
            .query_map([], |row| {
                let mut values = Vec::new();
                for (index, name) in names.iter().enumerate() {
                    let mut value = row.get::<_, rusqlite::types::Value>(index)?;
                    if normalize
                        && (name == "game_app_id" || (table == "games" && name == "app_id"))
                        && let rusqlite::types::Value::Text(id) = &mut value
                    {
                        *id = GameId::from_frozen_manifest(id).unwrap().to_string();
                    }
                    values.push(value);
                }
                Ok(values)
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
    }
    let before = tables
        .iter()
        .map(|table| rows(&copy, table, true))
        .collect::<Vec<_>>();
    copy.pragma_update(None, "foreign_keys", "ON").unwrap();
    crate::identity::register_validator(&copy).unwrap();
    crate::identity::backup_before_migration(&copy, &copy_path).unwrap();
    apply_migrations(&mut copy).unwrap();
    for (table, expected) in tables.iter().zip(before) {
        assert!(
            rows(&copy, table, false) == expected,
            "unexpected non-owner change in {table}"
        );
    }
    let integrity: String = copy
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .unwrap();
    assert_eq!(integrity, "ok");
    let broken: bool = copy
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_foreign_key_check)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!broken);
    assert_eq!(backup_files(temp.path()).len(), 1);
    println!(
        "Verified migration on a disposable registry copy: {} tables, all rowids and non-owner values unchanged",
        tables.len()
    );
}

fn legacy(path: &Path) -> Connection {
    let connection = Connection::open(path).unwrap();
    connection
        .pragma_update(None, "journal_mode", "WAL")
        .unwrap();
    connection
        .pragma_update(None, "foreign_keys", "ON")
        .unwrap();
    connection.execute_batch("CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY,applied_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP); INSERT INTO schema_migrations(version) VALUES(1);").unwrap();
    for (version, sql) in MIGRATIONS.iter().filter(|(version, _)| *version < 16) {
        connection.execute_batch(sql).unwrap();
        connection
            .execute(
                "INSERT INTO schema_migrations(version) VALUES(?1)",
                [version],
            )
            .unwrap();
    }
    connection.execute_batch("
      INSERT INTO games VALUES('1091500','Cyberpunk','steam','/fixture/game','77','Proton','found',100,101);
      INSERT INTO games VALUES('1086940','Other Steam','steam','/other','1',NULL,'found',100,101);
      INSERT INTO games VALUES('prism:1091500','Numeric folder','prism','/prism/minecraft','26.3',NULL,'found',100,101);
      INSERT INTO mods(id,game_app_id,name,enabled,created_at,updated_at,deleted_at,display_name_override) VALUES
        ('m','1091500','Original archive',0,11,12,NULL,'My custom name'),
        ('deleted','1091500','Removed',1,13,14,15,NULL),
        ('foreign','prism:1091500','Not Steam',1,13,14,NULL,NULL);
      INSERT INTO mod_versions VALUES('v','m','content','archive','zip','/store/m/v',22);
      INSERT INTO files VALUES('v','source.ini','r6/config/a.ini','config','content',4);
      INSERT INTO import_sources VALUES('v','manual','/downloads/original.zip','original.zip',123,22);
      INSERT INTO nexus_sources VALUES('v','archive','{\"md5\":\"a\",\"checkedAt\":1,\"selectedFileId\":0,\"candidates\":[]}');
      INSERT INTO conflict_choices VALUES('1091500','r6/config/a.ini','m',23);
      INSERT INTO observed_baselines VALUES('base','1091500','77','/fixture/game','baseline-hash','/fixture/base.json',1,4,24);
      INSERT INTO projection_generations VALUES('generation','1091500','base','placeholder','/placeholder',1,'active',25);
      INSERT INTO projection_entries VALUES('generation','r6/config/a.ini','/store/m/v/source.ini','m','content',4);
      INSERT INTO sessions VALUES('session','1091500','generation','mounted','mount-token','/fixture/game','/capture/session',1234,NULL,26,27);
      INSERT INTO session_launches VALUES('session','launch-token','claimed',28);
      INSERT INTO operations(id,kind,game_app_id,state,result_id,created_at,updated_at) VALUES('operation','prepare','1091500','succeeded','generation',29,30);
      INSERT INTO settings_resets VALUES('1091500','owner',1);
      INSERT INTO mod_configurations VALUES('config','1091500','Before testing',31,'{\"version\":1,\"mods\":[{\"id\":\"m\",\"name\":\"Original archive\",\"version_id\":\"v\",\"enabled\":false}],\"choices\":[[\"r6/config/a.ini\",\"m\"]]}');
    ").unwrap();
    connection
}

fn backup_files(root: &Path) -> Vec<PathBuf> {
    fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .contains("before-identity-v16")
                && path.extension().is_some_and(|ext| ext == "db")
        })
        .collect()
}

#[test]
fn migration_preserves_every_owner_link_and_frozen_bytes_and_backs_up_wal() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("db.sqlite");
    // Keep this connection open so committed fixture data is still in the WAL.
    let source = legacy(&path);
    let manifest = temp.path().join("frozen.json");
    let frozen = ProjectionGeneration {
        version: 1,
        id: "generation".into(),
        game_app_id: "1091500".into(),
        game_build_id: "77".into(),
        base_root: "/fixture/game".into(),
        baseline_id: "base".into(),
        baseline_identity_sha256: "a".repeat(64),
        entries: vec![],
        redmod_order: vec![],
    };
    let hash = frozen.write_atomic(&manifest).unwrap();
    let bytes = fs::read(&manifest).unwrap();
    source.execute("UPDATE projection_generations SET manifest_hash=?1,manifest_path=?2 WHERE id='generation'",params![hash,manifest.to_str()]).unwrap();
    let snapshot: String = source
        .query_row(
            "SELECT snapshot_json FROM mod_configurations WHERE id='config'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let db = Database::open(&path).unwrap();
    let connection = db.lock().unwrap();
    for table in [
        "mods",
        "conflict_choices",
        "observed_baselines",
        "projection_generations",
        "operations",
        "sessions",
        "settings_resets",
        "mod_configurations",
    ] {
        let old: u64 = connection
            .query_row(
                &format!("SELECT COUNT(*) FROM {table} WHERE game_app_id='1091500'"),
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(old, 0, "legacy owner remained in {table}");
        let owned: u64 = connection
            .query_row(
                &format!("SELECT COUNT(*) FROM {table} WHERE game_app_id='steam:1091500'"),
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(owned > 0, "owner disappeared in {table}");
    }
    let game_ids = connection
        .prepare("SELECT app_id FROM games ORDER BY app_id")
        .unwrap()
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(
        game_ids,
        ["prism:1091500", "steam:1086940", "steam:1091500"]
    );
    let mod_state: (String, bool, i64, i64) = connection
        .query_row(
            "SELECT display_name_override,enabled,created_at,updated_at FROM mods WHERE id='m'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(mod_state, ("My custom name".into(), false, 11, 12));
    let deleted: i64 = connection
        .query_row(
            "SELECT deleted_at FROM mods WHERE id='deleted'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(deleted, 15);
    let foreign: String = connection
        .query_row(
            "SELECT game_app_id FROM mods WHERE id='foreign'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(foreign, "prism:1091500");
    let after: String = connection
        .query_row(
            "SELECT snapshot_json FROM mod_configurations WHERE id='config'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(after, snapshot);
    let tokens:(String,String)=connection.query_row("SELECT mount_token,token FROM sessions JOIN session_launches ON sessions.id=session_launches.session_id WHERE sessions.id='session'",[],|row|Ok((row.get(0)?,row.get(1)?))).unwrap();
    assert_eq!(tokens, ("mount-token".into(), "launch-token".into()));
    let reset_floor: i64 = connection
        .query_row("SELECT session_floor FROM settings_resets", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(reset_floor, 1);
    let session_rowid: i64 = connection
        .query_row("SELECT rowid FROM sessions WHERE id='session'", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(session_rowid, 1);
    let broken: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_foreign_key_check)",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!broken);
    drop(connection);
    let stored = db.generation("generation").unwrap().unwrap();
    assert_eq!(stored.game_app_id, "steam:1091500");
    assert_eq!(stored.manifest_hash, hash);
    let restored = ProjectionGeneration::read_verified(&manifest, &hash).unwrap();
    assert_eq!(restored.game_app_id, "1091500");
    assert_eq!(
        GameId::from_frozen_manifest(&restored.game_app_id)
            .unwrap()
            .as_str(),
        stored.game_app_id
    );
    assert_eq!(fs::read(&manifest).unwrap(), bytes);
    let backups = backup_files(temp.path());
    assert_eq!(backups.len(), 1);
    assert_eq!(
        backups[0].metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
    let backup = Connection::open(&backups[0]).unwrap();
    let old_owner: String = backup
        .query_row(
            "SELECT game_app_id FROM sessions WHERE id='session'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(old_owner, "1091500");
    let backup_snapshot: String = backup
        .query_row("SELECT snapshot_json FROM mod_configurations", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(backup_snapshot, snapshot);
    drop(db);
    let db = Database::open(&path).unwrap();
    assert_eq!(backup_files(temp.path()).len(), 1);
    assert_eq!(db.list_games().unwrap().len(), 3);
}

#[test]
fn collision_and_late_failure_roll_back_without_merging_or_partial_owners() {
    for collision in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("db.sqlite");
        let source = legacy(&path);
        if collision {
            source.execute("INSERT INTO games SELECT 'steam:1091500',name,platform,'/different',build_id,runtime,state,discovered_at,updated_at FROM games WHERE app_id='1091500'",[]).unwrap();
        } else {
            source.execute_batch("CREATE TRIGGER forced_failure BEFORE UPDATE ON settings_resets BEGIN SELECT RAISE(ABORT,'test late failure'); END;").unwrap();
        }
        assert!(Database::open(&path).is_err());
        let owner: String = source
            .query_row("SELECT game_app_id FROM mods WHERE id='m'", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(owner, "1091500");
        let owner: String = source
            .query_row(
                "SELECT game_app_id FROM sessions WHERE id='session'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(owner, "1091500");
        let version: i64 = source
            .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(version, 15);
        assert_eq!(backup_files(temp.path()).len(), 1);
    }
}

#[test]
fn new_registry_writes_cannot_reintroduce_ambiguous_or_mismatched_identities() {
    let temp = tempfile::tempdir().unwrap();
    let db = Database::open(&temp.path().join("db.sqlite")).unwrap();
    let connection = db.lock().unwrap();
    for (id, platform) in [
        ("1091500", "steam"),
        ("steam:0", "steam"),
        ("steam:01", "steam"),
        ("prism:../escape", "prism"),
        ("steam:1091500", "prism"),
    ] {
        assert!(
            connection
                .execute(
                    "INSERT INTO games VALUES(?1,'Bad',?2,'/fixture','1',NULL,'found',1,1)",
                    params![id, platform]
                )
                .is_err(),
            "{id} {platform}"
        );
    }
    for (id, platform) in [("steam:1091500", "steam"), ("prism:1091500", "prism")] {
        connection
            .execute(
                "INSERT INTO games VALUES(?1,'Good',?2,'/fixture','1',NULL,'found',1,1)",
                params![id, platform],
            )
            .unwrap();
    }
}

#[test]
fn generation_session_and_duplicate_ownership_cannot_cross_games() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("db.sqlite");
    drop(legacy(&path));
    let db = Database::open(&path).unwrap();
    let mut generation = ProjectionGeneration {
        version: 1,
        id: "rejected".into(),
        game_app_id: "prism:1091500".into(),
        game_build_id: "77".into(),
        base_root: "/fixture/game".into(),
        baseline_id: "base".into(),
        baseline_identity_sha256: "a".repeat(64),
        entries: vec![],
        redmod_order: vec![],
    };
    assert!(
        db.register_generation(&generation, "hash", Path::new("/unused"))
            .is_err()
    );
    generation.game_app_id = "steam:1091500".into();
    generation.entries.push(ProjectionGenerationEntry {
        destination: "r6/foreign.ini".into(),
        source: "/foreign".into(),
        mod_id: "foreign".into(),
        mod_name: "Not Steam".into(),
        content_sha256: "a".repeat(64),
        size: 1,
    });
    assert!(
        db.register_generation(&generation, "hash", Path::new("/unused"))
            .is_err()
    );
    assert!(
        db.create_session(
            "bad",
            "prism:1091500",
            "generation",
            "token",
            Path::new("/fixture"),
            Path::new("/capture")
        )
        .is_err()
    );
    assert_eq!(
        db.session_ids_for_game("steam:1091500").unwrap(),
        ["session"]
    );
    assert!(db.session_ids_for_game("prism:1091500").unwrap().is_empty());
    assert_eq!(
        db.generation("generation").unwrap().unwrap().state,
        "active"
    );

    // The registry is generic even though Prism import is not enabled by RPC.
    // Equal bytes in different games must not share mutable selection state.
    let archive = ExtractedArchive {
        sha256: "same-bytes".into(),
        format: "zip".into(),
        files: vec![],
    };
    for (id, mod_id) in [
        ("steam:1091500", "steam-copy"),
        ("prism:1091500", "prism-copy"),
    ] {
        db.register_import(
            &id.parse().unwrap(),
            mod_id,
            mod_id,
            "Same archive",
            Path::new("/store"),
            ManualImportSource {
                path: Path::new("/fixture.zip"),
                archive_size: 12,
            },
            &archive,
            false,
        )
        .unwrap();
    }
    db.set_mod_enabled("steam-copy", false).unwrap();
    let cp = db
        .imported_archive(&"steam:1091500".parse().unwrap(), "same-bytes")
        .unwrap()
        .unwrap();
    let prism = db
        .imported_archive(&"prism:1091500".parse().unwrap(), "same-bytes")
        .unwrap()
        .unwrap();
    assert_eq!(cp.id, "steam-copy");
    assert!(!cp.enabled);
    assert_eq!(prism.id, "prism-copy");
    assert!(prism.enabled);
}

#[test]
fn minecraft_workspaces_accept_every_origin_and_keep_existing_prism_records() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("db.sqlite");
    drop(Database::open(&path).unwrap());
    // Recreate the version-19 table, with a record saved by that version.
    let old = Connection::open(&path).unwrap();
    crate::identity::register_validator(&old).unwrap();
    old.execute_batch(&format!(
        "DROP TABLE minecraft_workspaces; DELETE FROM schema_migrations WHERE version>=20; {}
         INSERT INTO minecraft_workspaces VALUES('prism:pack','/instances/pack','{{\"mods\":[]}}');",
        include_str!("../migrations/0017_minecraft_workspaces.sql")
    ))
    .unwrap();
    assert!(
        old.execute(
            "INSERT INTO minecraft_workspaces VALUES('curseforge:pack','/other','{}')",
            []
        )
        .is_err()
    );
    drop(old);
    let db = Database::open(&path).unwrap();
    assert_eq!(
        db.minecraft_workspace("prism:pack").unwrap(),
        Some(("/instances/pack".into(), "{\"mods\":[]}".into()))
    );
    for id in ["minecraft:pack", "curseforge:pack"] {
        db.save_minecraft_workspace(id, &format!("/{id}"), "{}")
            .unwrap();
        assert!(db.minecraft_workspace(id).unwrap().is_some());
    }
    for id in ["steam:1091500", "pack", "minecraft:../escape"] {
        assert!(
            db.save_minecraft_workspace(id, &format!("/{id}"), "{}")
                .is_err(),
            "{id}"
        );
    }
}
