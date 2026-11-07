//! Small production-worker failure injection; never touches the real game.
use lgm_core::{
    policy::WritePolicy,
    projection::{ModCandidate, ProjectionGeneration},
};
use lgmfs::{
    mountinfo::{identity_for, verify_lgm_mount},
    reservation::ReservationStore,
};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[test]
#[ignore = "requires /dev/fuse and fusermount3"]
fn killed_production_worker_recovers_by_identity_without_changing_base() {
    let temp = tempfile::TempDir::new().unwrap();
    let base = temp.path().join("base");
    let store = temp.path().join("store");
    let output = temp.path().join("output");
    let reservations = temp.path().join("reservations");
    for directory in [&base, &store, &output, &reservations] {
        fs::create_dir(directory).unwrap();
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700)).unwrap();
    }
    fs::write(base.join("original.bin"), b"unchanged base").unwrap();
    let payload = store.join("owner/version/RED4ext.dll");
    fs::create_dir_all(payload.parent().unwrap()).unwrap();
    fs::write(&payload, b"fixture dll").unwrap();
    let generation = ProjectionGeneration::resolve(
        "generation".into(),
        "1091500".into(),
        "42".into(),
        base.clone(),
        "baseline".into(),
        "a".repeat(64),
        [
            "red4ext/RED4ext.dll",
            "bin/x64/plugins/cyber_engine_tweaks.asi",
            "red4ext/plugins/Codeware/Codeware.dll",
            "red4ext/plugins/ArchiveXL/ArchiveXL.dll",
            "red4ext/plugins/TweakXL/TweakXL.dll",
            "red4ext/plugins/mod_settings/mod_settings.dll",
            "red4ext/plugins/input_loader/input_loader.dll",
            "bin/x64/plugins/cyber_engine_tweaks/mods/nativeSettings/init.lua",
            "bin/x64/plugins/cyber_engine_tweaks/mods/NeureSpec/init.lua",
        ]
        .iter()
        .map(|destination| ModCandidate {
            destination: (*destination).into(),
            source: payload.clone(),
            mod_id: "owner".into(),
            mod_name: "RED4ext fixture".into(),
            content_hash: lgm_core::baseline::hash_file(&payload).unwrap(),
            size: payload.metadata().unwrap().len(),
        })
        .collect(),
        &Default::default(),
    )
    .unwrap();
    let manifest = temp.path().join("generation.json");
    let hash = generation.write_atomic(&manifest).unwrap();
    let policy = WritePolicy::cp77(&generation, std::path::Path::new(""));
    let policy_path = temp.path().join("policy.json");
    lgm_core::session_report::write_atomic(&policy_path, &policy).unwrap();
    fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_lgmfs"))
        .arg("--startup-progress")
        .arg(temp.path().join("startup.json"))
        .arg("--generation")
        .arg(&manifest)
        .arg("--generation-sha256")
        .arg(hash)
        .arg("--mountpoint")
        .arg(&base)
        .arg("--store-root")
        .arg(&store)
        .arg("--output-root")
        .arg(&output)
        .arg("--reservation-dir")
        .arg(&reservations)
        .args([
            "--session-id",
            "worker-fixture",
            "--mount-token",
            "fixture-token",
            "--gameplay",
        ])
        .arg("--policy")
        .arg(policy_path)
        .arg("--diagnostics")
        .arg(temp.path().join("failures.json"))
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while verify_lgm_mount(&base, "worker-fixture", "fixture-token").is_err() {
        assert!(Instant::now() < deadline, "worker mount timed out");
        assert!(child.try_wait().unwrap().is_none());
        thread::sleep(Duration::from_millis(25));
    }
    let progress = lgm_core::startup::read(
        &temp.path().join("startup.json"),
        "worker-fixture",
        child.id(),
    )
    .unwrap();
    assert_eq!(progress.phase, lgm_core::startup::Phase::Mounting);
    fs::write(base.join("red4ext/config.ini"), b"captured settings").unwrap();
    let layout = "bin/x64/plugins/cyber_engine_tweaks/layout.ini";
    fs::write(base.join(layout), b"[Window][CET]\nPos=20,30\n").unwrap();
    assert!(base.join("r6/tweaks").is_dir());
    assert!(base.join("r6/input").is_dir());
    fs::remove_dir(base.join("r6/input")).unwrap();
    fs::create_dir(base.join("r6/input")).unwrap();
    fs::write(
        base.join("red4ext/plugins/mod_settings/user.ini"),
        b"[settings]\nvalue=42\n",
    )
    .unwrap();
    fs::write(
        base.join("red4ext/plugins/Codeware/custom.yaml.tmp"),
        b"value: saved\n",
    )
    .unwrap();
    fs::rename(
        base.join("red4ext/plugins/Codeware/custom.yaml.tmp"),
        base.join("red4ext/plugins/Codeware/custom.yaml"),
    )
    .unwrap();
    let plugin_db =
        rusqlite::Connection::open(base.join("red4ext/plugins/mod_settings/settings.db")).unwrap();
    plugin_db.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE settings (value TEXT); INSERT INTO settings VALUES ('retained');").unwrap();
    plugin_db.close().unwrap();
    fs::remove_dir(base.join("r6/tweaks")).unwrap();
    fs::create_dir(base.join("r6/tweaks")).unwrap();
    assert!(fs::write(base.join("r6/tweaks/payload.yaml"), b"denied").is_err());
    assert!(fs::create_dir(base.join("r6/tweaks/sub")).is_err());
    // A newly imported CET sandbox receives the SQLite contract by default,
    // without hard-coding its folder name or adding a per-mod exception.
    let db_relative = "bin/x64/plugins/cyber_engine_tweaks/mods/NeureSpec/db.sqlite3";
    let db_path = base.join(db_relative);
    rusqlite::Connection::open(&db_path)
        .unwrap()
        .close()
        .unwrap();
    assert!(output.join(db_relative).is_file());
    let db = rusqlite::Connection::open(&db_path).unwrap();
    db.execute_batch("CREATE TABLE fixture (value TEXT); INSERT INTO fixture VALUES ('saved');")
        .unwrap();
    db.execute_batch("BEGIN IMMEDIATE; UPDATE fixture SET value='rolled-back'; ROLLBACK;")
        .unwrap();
    let mode: String = db
        .query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    db.execute_batch("UPDATE fixture SET value='wal-saved';")
        .unwrap();
    assert!(output.join(format!("{db_relative}-wal")).is_file());
    assert!(output.join(format!("{db_relative}-shm")).is_file());
    let other = rusqlite::Connection::open(&db_path).unwrap();
    let value: String = other
        .query_row("SELECT value FROM fixture", [], |row| row.get(0))
        .unwrap();
    assert_eq!(value, "wal-saved");
    other.close().unwrap();
    // Snapshot an idle but uncheckpointed family to exercise replay with real
    // WAL contents, not just a checkpointed database or dummy sidecar bytes.
    let wal_capture = temp.path().join("wal-capture");
    fs::create_dir_all(wal_capture.join(db_relative).parent().unwrap()).unwrap();
    for suffix in ["", "-wal", "-shm"] {
        let path = format!("{db_relative}{suffix}");
        fs::copy(output.join(&path), wal_capture.join(&path)).unwrap();
    }
    db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
    db.close().unwrap();
    assert!(fs::write(base.join(format!("{db_relative}.bak")), b"denied").is_err());
    assert_eq!(
        fs::read(output.join("red4ext/config.ini")).unwrap(),
        b"captured settings"
    );
    fs::write(
        base.join("bin/x64/plugins/address_library/version-844424935242863.bin"),
        b"address cache",
    )
    .unwrap();
    assert!(
        fs::write(
            base.join("bin/x64/plugins/address_library/unreviewed.bin"),
            b"denied"
        )
        .is_err()
    );
    fs::write(
        base.join("red4ext/plugins/Codeware/Persistent/ScriptableServiceContainer.dat"),
        b"captured services",
    )
    .unwrap();
    fs::write(
        base.join("bin/x64/vkd3d-proton.cache.write"),
        b"shader cache",
    )
    .unwrap();
    fs::write(base.join("vkd3d-proton.cache.write"), b"root shader cache").unwrap();
    fs::rename(
        base.join("vkd3d-proton.cache.write"),
        base.join("vkd3d-proton.cache"),
    )
    .unwrap();
    let root_report = "Cyberpunk2077.exe-20261014-121001-320-324.txt";
    fs::write(base.join(root_report), b"runtime diagnostics").unwrap();
    assert!(fs::write(base.join("arbitrary.txt"), b"denied").is_err());
    fs::rename(
        base.join("bin/x64/vkd3d-proton.cache.write"),
        base.join("bin/x64/vkd3d-proton.cache"),
    )
    .unwrap();
    fs::write(
        base.join("bin/x64/Cyberpunk2077.exe-20261010-010000-1-2.txt"),
        b"crash report",
    )
    .unwrap();
    assert!(fs::write(base.join("bin/x64/arbitrary.txt"), b"denied").is_err());
    assert!(
        fs::write(
            base.join("red4ext/plugins/Codeware/Codeware.dll"),
            b"denied"
        )
        .is_err()
    );
    for plugin in ["ArchiveXL", "TweakXL", "Codeware", "mod_settings"] {
        let folder = base.join(format!("red4ext/plugins/{plugin}"));
        let log = folder.join(format!("{plugin}-2026-10-10-00-34-37.log"));
        fs::write(&log, b"plugin initialized").unwrap();
        fs::rename(&log, log.with_extension("log.1")).unwrap();
        fs::rename(log.with_extension("log.1"), log.with_extension("1.log")).unwrap();
        fs::write(&log, b"new log").unwrap();
        assert_eq!(fs::read(&log).unwrap(), b"new log");
        fs::remove_file(log.with_extension("1.log")).unwrap();
        fs::write(folder.join("random.log"), b"captured mod-local log").unwrap();
        assert!(fs::write(folder.join(format!("{plugin}.dll")), b"denied").is_err());
        assert!(fs::write(folder.join("script.reds"), b"denied").is_err());
    }
    child.kill().unwrap();
    child.wait().unwrap();
    verify_lgm_mount(&base, "worker-fixture", "fixture-token").unwrap();
    assert!(verify_lgm_mount(&base, "worker-fixture", "wrong-token").is_err());
    assert!(
        Command::new("fusermount3")
            .arg("-u")
            .arg(&base)
            .status()
            .unwrap()
            .success()
    );
    assert!(identity_for(&base).unwrap().is_none());
    ReservationStore::open(&reservations)
        .unwrap()
        .release("worker-fixture", "fixture-token")
        .unwrap();
    assert_eq!(
        fs::read(base.join("original.bin")).unwrap(),
        b"unchanged base"
    );
    assert!(!base.join("red4ext").exists());
    assert!(!base.join("r6").exists());
    assert!(!base.join("bin").exists());
    assert!(!base.join("vkd3d-proton.cache").exists());
    assert!(!base.join(root_report).exists());
    assert_eq!(
        fs::read(output.join("vkd3d-proton.cache")).unwrap(),
        b"root shader cache"
    );
    let snapshot_path = temp.path().join("state.json");
    lgm_core::state::seal(
        &output,
        &snapshot_path,
        &policy,
        &std::collections::BTreeSet::from(["owner".into()]),
        true,
    )
    .unwrap();
    let snapshot: lgm_core::state::StateSnapshot =
        serde_json::from_reader(fs::File::open(&snapshot_path).unwrap()).unwrap();
    assert_eq!(
        snapshot
            .files
            .iter()
            .find(|file| file.path == std::path::Path::new(db_relative))
            .unwrap()
            .category,
        "settings"
    );
    let replay = temp.path().join("replay");
    fs::create_dir(&replay).unwrap();
    lgm_core::state::replay(
        &output,
        &snapshot_path,
        &replay,
        &policy,
        &mut Default::default(),
    )
    .unwrap();
    assert_eq!(
        fs::read(replay.join(layout)).unwrap(),
        b"[Window][CET]\nPos=20,30\n"
    );
    let restored = rusqlite::Connection::open(replay.join(db_relative)).unwrap();
    assert_eq!(
        fs::read(replay.join("red4ext/plugins/mod_settings/user.ini")).unwrap(),
        b"[settings]\nvalue=42\n"
    );
    assert_eq!(
        fs::read(replay.join("red4ext/plugins/Codeware/custom.yaml")).unwrap(),
        b"value: saved\n"
    );
    let settings_db =
        rusqlite::Connection::open(replay.join("red4ext/plugins/mod_settings/settings.db"))
            .unwrap();
    assert_eq!(
        settings_db
            .query_row("SELECT value FROM settings", [], |row| row
                .get::<_, String>(0))
            .unwrap(),
        "retained"
    );
    settings_db.close().unwrap();
    let value: String = restored
        .query_row("SELECT value FROM fixture", [], |row| row.get(0))
        .unwrap();
    assert_eq!(value, "wal-saved");
    restored
        .execute_batch("UPDATE fixture SET value='next-session';")
        .unwrap();
    restored.close().unwrap();
    let wal_snapshot = temp.path().join("wal-state.json");
    lgm_core::state::seal(
        &wal_capture,
        &wal_snapshot,
        &policy,
        &std::collections::BTreeSet::from(["owner".into()]),
        true,
    )
    .unwrap();
    let wal_replay = temp.path().join("wal-replay");
    assert_eq!(
        lgm_core::state::replay(
            &wal_capture,
            &wal_snapshot,
            &wal_replay,
            &policy,
            &mut Default::default()
        )
        .unwrap(),
        3
    );
    let restored = rusqlite::Connection::open(wal_replay.join(db_relative)).unwrap();
    let value: String = restored
        .query_row("SELECT value FROM fixture", [], |row| row.get(0))
        .unwrap();
    assert_eq!(value, "wal-saved");
    let integrity: String = restored
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .unwrap();
    assert_eq!(integrity, "ok");
    restored.close().unwrap();
}
