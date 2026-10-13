use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
    thread,
    time::{Duration, Instant},
};

use lgm_m0a_fuse::{
    baseline::ObservedBaseline,
    manifest::{EntrySource, MANIFEST_VERSION, ProjectionEntry, ProjectionManifest},
    mountinfo::identity_for,
    reservation::ReservationStore,
};
use tempfile::TempDir;

#[test]
#[ignore = "kills a real FUSE worker; requires /dev/fuse and fusermount3"]
fn killed_worker_is_identity_checked_and_recovered_without_base_drift() {
    let temp = TempDir::new().unwrap();
    let base = temp.path().join("game");
    let mods = temp.path().join("mods");
    let output = temp.path().join("output");
    let reservations = temp.path().join("reservations");
    fs::create_dir(&base).unwrap();
    fs::create_dir(&mods).unwrap();
    fs::create_dir(&output).unwrap();
    fs::create_dir(&reservations).unwrap();
    fs::set_permissions(&reservations, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(base.join("original.bin"), b"original").unwrap();
    fs::write(mods.join("replacement.bin"), b"replacement").unwrap();
    let baseline = ObservedBaseline::capture(&base).unwrap();
    let manifest = ProjectionManifest {
        version: MANIFEST_VERSION,
        session_id: "killed-worker".into(),
        mount_token: "recovery-token".into(),
        base_root: base.clone(),
        mod_root: mods,
        output_root: output,
        entries: vec![ProjectionEntry {
            destination: "original.bin".into(),
            source: EntrySource::Mod {
                source: "replacement.bin".into(),
            },
        }],
        writable_roots: vec![],
    };
    let manifest_path = temp.path().join("manifest.json");
    fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();

    let binary = env!("CARGO_BIN_EXE_lgm-m0a-fuse");
    let mut worker = Command::new(binary)
        .arg("mount")
        .arg(&manifest_path)
        .arg(&base)
        .arg("--reservation-dir")
        .arg(&reservations)
        .spawn()
        .unwrap();
    wait_for_mount(&base, &mut worker);
    assert_eq!(fs::read(base.join("original.bin")).unwrap(), b"replacement");
    assert_eq!(
        ReservationStore::open(&reservations)
            .unwrap()
            .list()
            .unwrap()
            .len(),
        1
    );

    worker.kill().unwrap();
    worker.wait().unwrap();
    let recovery = Command::new(binary)
        .arg("recover-unmount")
        .arg(&manifest_path)
        .arg(&base)
        .arg("--reservation-dir")
        .arg(&reservations)
        .status()
        .unwrap();
    assert!(recovery.success());
    assert!(identity_for(&base).unwrap().is_none());
    assert!(baseline.verify().unwrap().is_clean());
    assert!(
        ReservationStore::open(&reservations)
            .unwrap()
            .list()
            .unwrap()
            .is_empty()
    );
}

fn wait_for_mount(base: &Path, worker: &mut std::process::Child) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if identity_for(base).unwrap().is_some() {
            return;
        }
        if let Some(status) = worker.try_wait().unwrap() {
            panic!("worker exited before mounting: {status}");
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for FUSE mount"
        );
        thread::sleep(Duration::from_millis(25));
    }
}
