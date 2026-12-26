//! Production supervisor/FUSE failure injection; no installed game or Steam.
use lgm_core::{
    projection::ProjectionGeneration,
    session_report::write_atomic,
    worker::{self, Identity, Intent, Record, Role},
};
use lgmfs::{
    mountinfo::{identity_for, verify_lgm_mount},
    supervisor::{self, Handle},
};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

struct Fixture {
    temp: tempfile::TempDir,
    session: PathBuf,
    base: PathBuf,
    manifest: PathBuf,
    hash: String,
}
impl Fixture {
    fn new() -> Self {
        let temp = tempfile::TempDir::new().unwrap();
        let dir = |name: &str| {
            let path = temp.path().join(name);
            fs::create_dir(&path).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            path
        };
        let session = dir("session");
        let base = dir("base");
        dir("store");
        dir("output");
        dir("reservations");
        fs::write(base.join("original.bin"), b"untouched").unwrap();
        let generation = ProjectionGeneration::resolve(
            "generation".into(),
            "1091500".into(),
            "42".into(),
            base.clone(),
            "baseline".into(),
            "a".repeat(64),
            vec![],
            &Default::default(),
        )
        .unwrap();
        let manifest = temp.path().join("generation.json");
        let hash = generation.write_atomic(&manifest).unwrap();
        Self {
            temp,
            session,
            base,
            manifest,
            hash,
        }
    }
    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_lgmfs"));
        command
            .arg("--generation")
            .arg(&self.manifest)
            .arg("--generation-sha256")
            .arg(&self.hash)
            .arg("--mountpoint")
            .arg(&self.base)
            .arg("--store-root")
            .arg(self.temp.path().join("store"))
            .arg("--output-root")
            .arg(self.temp.path().join("output"))
            .arg("--reservation-dir")
            .arg(self.temp.path().join("reservations"))
            .args(["--session-id", "session", "--mount-token", "fixture-nonce"]);
        command
    }
    fn spawn(&self) -> Handle {
        let handle = supervisor::spawn(
            self.command(),
            &self.session,
            "session",
            "generation",
            Role::Inspection,
        )
        .unwrap();
        self.ready();
        handle
    }
    fn ready(&self) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while verify_lgm_mount(&self.base, "session", "fixture-nonce").is_err() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(25));
        }
    }
    fn unmount(&self) {
        verify_lgm_mount(&self.base, "session", "fixture-nonce").unwrap();
        assert!(
            Command::new("fusermount3")
                .arg("-u")
                .arg(&self.base)
                .status()
                .unwrap()
                .success()
        );
        assert!(identity_for(&self.base).unwrap().is_none());
        assert_eq!(
            fs::read(self.base.join("original.bin")).unwrap(),
            b"untouched"
        );
    }
}
fn record(path: &Path) -> Record {
    worker::read_json(&path.join("status.json")).unwrap()
}
/// The mount can become visible before the supervisor publishes the worker it
/// just spawned.
fn wait_registered(path: &Path) -> Record {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let record = record(path);
        if record.worker.is_some() {
            return record;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(25));
    }
}
/// The exit is published first as `exited_pending_logs`, then as `exited` once
/// both logs are synced, which is slow on a disk-backed TMPDIR. Only the latter
/// is the final evidence.
fn wait_exit(path: &Path) -> Record {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let record = record(path);
        if record.state == "exited" {
            assert!(record.exit.is_some());
            return record;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(25));
    }
}

#[test]
#[ignore = "requires usable /dev/fuse; production worker fixture only"]
fn normal_unmount_and_unexpected_kill_are_separate_attempts_with_separate_evidence() {
    let fixture = Fixture::new();
    let first = fixture.spawn();
    worker::request_shutdown(&fixture.session, "session", "regular deactivation fixture").unwrap();
    fixture.unmount();
    let first_record = wait_exit(&first.directory);
    assert_eq!(
        worker::Observation::from_record(first_record).state,
        "expected_exit"
    );
    let first_bytes = fs::read(first.directory.join("status.json")).unwrap();
    let second = fixture.spawn();
    assert_ne!(first.directory, second.directory);
    assert_eq!(
        unsafe { libc::kill(second.identity.pid as i32, libc::SIGKILL) },
        0
    );
    let stopped = wait_exit(&second.directory);
    assert_eq!(stopped.exit.as_ref().unwrap().signal, Some(9));
    assert_eq!(
        worker::Observation::from_record(stopped).state,
        "unexpected_exit"
    );
    assert_eq!(
        fs::metadata(&fixture.base).unwrap_err().raw_os_error(),
        Some(libc::ENOTCONN)
    );
    fixture.unmount();
    assert_eq!(
        fs::read(first.directory.join("status.json")).unwrap(),
        first_bytes
    );
    assert_eq!(
        worker::observations(&fixture.session, "session")
            .unwrap()
            .len(),
        2
    );
}

#[test]
#[ignore = "requires usable /dev/fuse; kills only temporary fixture processes"]
fn supervisor_survives_launching_parent_death_and_records_later_worker_exit() {
    let fixture = Fixture::new();
    let root = fixture.session.join("workers");
    fs::create_dir(&root).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    let intent = Intent {
        version: 1,
        attempt_id: uuid::Uuid::new_v4().to_string(),
        session_id: "session".into(),
        generation_id: "generation".into(),
        role: Role::Inspection,
        created_ms: worker::now_ms(),
    };
    let directory = root.join(&intent.attempt_id);
    fs::create_dir(&directory).unwrap();
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o700)).unwrap();
    write_atomic(&directory.join("intent.json"), &intent).unwrap();
    write_atomic(&fixture.session.join("worker-current.json"), &intent).unwrap();
    let command = fixture.command();
    let mut parent = Command::new("/bin/sh")
        .args(["-c", "\"$@\" & wait", "temporary-daemon-parent"])
        .arg(command.get_program())
        .args(command.get_args())
        .arg("--supervise")
        .arg("--worker-attempt-dir")
        .arg(&directory)
        .arg("--startup-progress")
        .arg(directory.join("startup.json"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    fixture.ready();
    let registered = wait_registered(&directory);
    let supervisor = registered.supervisor.as_ref().unwrap();
    let worker = registered.worker.as_ref().unwrap();
    assert_ne!(supervisor.pid, parent.id());
    assert!(worker.alive());
    parent.kill().unwrap();
    parent.wait().unwrap();
    assert!(supervisor.alive() && worker.alive());
    // A fresh observer, like a restarted daemon, can adopt durable identities.
    let adopted = worker::current_record(&fixture.session, "session")
        .unwrap()
        .unwrap();
    assert_eq!(adopted.worker, Some(Identity::capture(worker.pid).unwrap()));
    assert_eq!(
        fs::read(fixture.base.join("original.bin")).unwrap(),
        b"untouched"
    );
    worker::request_shutdown(
        &fixture.session,
        "session",
        "deactivation after parent restart",
    )
    .unwrap();
    fixture.unmount();
    assert_eq!(
        worker::Observation::from_record(wait_exit(&directory)).state,
        "expected_exit"
    );
}

#[test]
#[ignore = "requires usable /dev/fuse; fixture-only loss of worker and supervisor"]
fn lost_supervisor_does_not_kill_worker_or_invent_an_exit_reason() {
    let fixture = Fixture::new();
    let handle = fixture.spawn();
    let registered = handle.status().unwrap();
    let supervisor = registered.supervisor.unwrap();
    assert_eq!(
        unsafe { libc::kill(supervisor.pid as i32, libc::SIGKILL) },
        0
    );
    let deadline = Instant::now() + Duration::from_secs(3);
    while supervisor.alive() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(25));
    }
    assert!(handle.identity.alive());
    assert!(handle.status().unwrap().exit.is_none());
    let observation = worker::observations(&fixture.session, "session")
        .unwrap()
        .remove(0);
    assert_eq!(observation.state, "supervisor_unavailable");
    assert_eq!(
        unsafe { libc::kill(handle.identity.pid as i32, libc::SIGTERM) },
        0
    );
    while handle.identity.alive() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(25));
    }
    let observation = worker::observations(&fixture.session, "session")
        .unwrap()
        .remove(0);
    assert_eq!(observation.state, "unknown_exit");
    assert!(observation.record.exit.is_none());
    fixture.unmount();
}
