//! Real FUSE/Java-lifetime fixtures under disposable roots, never user instances.
use lgm_core::{
    baseline::{ObservedBaseline, hash_file},
    integration::LaunchMode,
    minecraft_instance::MinecraftInstance,
    minecraft_session::{self as runtime, FileProjection, Plan, RootProjection, Session},
};
use lgmfs::{
    mountinfo::{identity_for, verify_lgm_mount},
    reservation::ReservationStore,
};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
struct Fixture {
    temp: tempfile::TempDir,
    plan: Plan,
    worker: Option<Child>,
}
impl Fixture {
    fn new(seconds: u32) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let instance = root.join("PrismLauncher/instances/fixture");
        let game = instance.join("minecraft");
        let store = root.join("store");
        let session = root.join("session");
        let reservations = root.join("reservations");
        for directory in [&game, &store, &session, &reservations] {
            fs::create_dir_all(directory).unwrap();
            fs::set_permissions(directory, fs::Permissions::from_mode(0o700)).unwrap();
        }
        for kind in [
            "mods",
            "resourcepacks",
            "shaderpacks",
            "saves",
            "config",
            "logs",
            "crash-reports",
        ] {
            fs::create_dir(game.join(kind)).unwrap();
        }
        fs::write(game.join("mods/original.jar"), b"original payload").unwrap();
        fs::write(game.join("mods/disabled.jar"), b"disabled payload").unwrap();
        fs::write(game.join("saves/world.dat"), b"original world").unwrap();
        fs::write(game.join("config/settings.json"), b"settings").unwrap();
        fs::write(instance.join("instance.cfg"), b"[General]\nname=Fixture\n").unwrap();
        fs::write(
            instance.join("mmc-pack.json"),
            br#"{"formatVersion":1,"components":[{"uid":"net.minecraft","version":"1.21.1"}]}"#,
        )
        .unwrap();
        let payload = store.join("payload");
        fs::write(&payload, b"imported payload").unwrap();
        // A tiny native executable named java lets /proc identity checks run
        // without starting Java or executing any mod jar.
        let source = root.join("fixture.c");
        fs::write(
            &source,
            format!("#include <unistd.h>\nint main(void){{sleep({seconds});return 0;}}\n"),
        )
        .unwrap();
        let java = root.join("java");
        assert!(
            Command::new("cc")
                .arg(&source)
                .arg("-o")
                .arg(&java)
                .status()
                .unwrap()
                .success()
        );
        let launcher = root.join("prismlauncher");
        let script = format!(
            "#!/bin/sh\nexec '{}' --gameDir '{}' org.prismlauncher.EntryPoint\n",
            java.display(),
            game.display()
        );
        fs::write(&launcher, script).unwrap();
        fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
        let instance = MinecraftInstance {
            game_id: "prism:fixture".parse().unwrap(),
            instance_id: "fixture".into(),
            name: "Fixture".into(),
            uuid: None,
            instance_directory: instance,
            game_directory: Some(game.clone()),
            minecraft_version: "1.21.1".into(),
            loader: None,
            java_override: None,
            last_played: 0,
            unclassified: false,
            warnings: vec![],
        };
        let roots = ["mods", "resourcepacks", "shaderpacks"]
            .into_iter()
            .map(|kind| {
                let root = game.join(kind);
                RootProjection {
                    create: false,
                    baseline: ObservedBaseline::capture(&root).unwrap(),
                    root,
                    files: if kind == "mods" {
                        vec![
                            FileProjection {
                                destination: "imported.jar".into(),
                                source: Some(payload.clone()),
                                sha256: hash_file(&payload).unwrap(),
                            },
                            FileProjection {
                                destination: "disabled.jar".into(),
                                source: None,
                                sha256: String::new(),
                            },
                        ]
                    } else {
                        vec![]
                    },
                }
            })
            .collect();
        let plan = Plan {
            session_id: "fixture-session".into(),
            token: "fixture-token".into(),
            metadata_sha256: runtime::metadata_hash(&instance).unwrap(),
            instance,
            roots,
            store_root: store,
            reservation_dir: reservations,
            session_dir: session,
            launch_mode: LaunchMode::Prism,
            prism_executable: Some(launcher),
            direct: None,
        };
        Self {
            temp,
            plan,
            worker: None,
        }
    }
    fn start(&mut self) {
        let path = self.plan.session_dir.join("minecraft-plan.json");
        lgm_core::session_report::write_atomic(&path, &self.plan).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_lgmfs"))
            .arg("--minecraft-session")
            .arg(&path)
            .arg(hash_file(&path).unwrap())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        self.worker = Some(child);
    }
    fn state(&self) -> Option<Session> {
        fs::read(self.plan.session_dir.join("minecraft-state.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
    }
    fn wait(&mut self, expected: &str) -> Session {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(state) = self.state() {
                if state.state == expected {
                    return state;
                }
                if expected != "recovery_required"
                    && expected != "finished"
                    && matches!(state.state.as_str(), "failed" | "recovery_required")
                {
                    panic!("unexpected session state: {} {}", state.state, state.detail);
                }
            }
            assert!(
                Instant::now() < deadline,
                "waiting for {expected}: {:?}",
                self.state()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    fn game(&self) -> &Path {
        self.plan.instance.game_directory.as_deref().unwrap()
    }
    fn original(&self) {
        assert!(identity_for(&self.game().join("mods")).unwrap().is_none());
        assert_eq!(
            fs::read(self.game().join("mods/original.jar")).unwrap(),
            b"original payload"
        );
        assert_eq!(
            fs::read(self.game().join("mods/disabled.jar")).unwrap(),
            b"disabled payload"
        );
        assert!(!self.game().join("mods/imported.jar").exists());
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(worker) = &mut self.worker {
            let _ = worker.kill();
            let _ = worker.wait();
        }
        if let Ok(games) = runtime::java_processes(self.game()) {
            for game in games {
                unsafe {
                    libc::kill(game.pid as i32, libc::SIGKILL);
                }
            }
        }
        for root in &self.plan.roots {
            if verify_lgm_mount(&root.root, &self.plan.session_id, &self.plan.token).is_ok() {
                let _ = Command::new("fusermount3")
                    .arg("-u")
                    .arg(&root.root)
                    .status();
            }
        }
        let _ = &self.temp;
    }
}
#[test]
#[ignore = "requires /dev/fuse, fusermount3 and cc; isolated fixture only"]
fn projects_three_roots_tracks_java_and_keeps_worlds_and_settings_writable() {
    let mut fixture = Fixture::new(5);
    fixture.start();
    let state = fixture.wait("running");
    assert!(state.visibility_confirmed);
    assert!(state.game.is_some());
    assert_eq!(
        fs::read(fixture.game().join("mods/imported.jar")).unwrap(),
        b"imported payload"
    );
    assert!(!fixture.game().join("mods/disabled.jar").exists());
    assert!(fs::write(fixture.game().join("mods/forbidden.jar"), b"no").is_err());
    fs::write(
        fixture.game().join("saves/world.dat"),
        b"game changed world",
    )
    .unwrap();
    fs::write(fixture.game().join("config/settings.json"), b"new settings").unwrap();
    fixture.wait("finished");
    fixture.original();
    assert_eq!(
        fs::read(fixture.game().join("saves/world.dat")).unwrap(),
        b"game changed world"
    );
    assert_eq!(
        fs::read(fixture.game().join("config/settings.json")).unwrap(),
        b"new settings"
    );
    assert!(
        ReservationStore::open(&fixture.plan.reservation_dir)
            .unwrap()
            .list()
            .unwrap()
            .is_empty()
    );
}
#[test]
#[ignore = "requires /dev/fuse, fusermount3 and cc; isolated fixture only"]
fn automatic_java_selection_during_launch_finishes_without_recovery() {
    let mut fixture = Fixture::new(4);
    let config = fixture
        .plan
        .instance
        .instance_directory
        .join("instance.cfg");
    let launcher = fs::read_to_string(fixture.plan.prism_executable.as_ref().unwrap()).unwrap();
    // Match Prism's separate writes: the automatic marker is saved last.
    let setup = format!(
        "printf '[General]\\nname=Fixture\\nOverrideJavaLocation=true\\nJavaPath=/prism/managed/java\\n' > '{}'\nsleep 0.2\nprintf 'AutomaticJava=true\\n' >> '{}'\n",
        config.display(),
        config.display()
    );
    fs::write(
        fixture.plan.prism_executable.as_ref().unwrap(),
        launcher.replacen("#!/bin/sh\n", &format!("#!/bin/sh\n{setup}"), 1),
    )
    .unwrap();
    fixture.start();
    let running = fixture.wait("running");
    assert!(running.visibility_confirmed && running.game.is_some());
    fixture.wait("finished");
    fixture.original();
    assert!(
        ReservationStore::open(&fixture.plan.reservation_dir)
            .unwrap()
            .list()
            .unwrap()
            .is_empty()
    );
}

#[test]
#[ignore = "requires /dev/fuse, fusermount3 and cc; isolated fixture only"]
fn killed_worker_retains_reservation_and_identity_checked_recovery_waits_for_java() {
    let mut fixture = Fixture::new(60);
    fixture.start();
    let state = fixture.wait("running");
    fixture.worker.as_mut().unwrap().kill().unwrap();
    fixture.worker.as_mut().unwrap().wait().unwrap();
    assert!(
        !ReservationStore::open(&fixture.plan.reservation_dir)
            .unwrap()
            .list()
            .unwrap()
            .is_empty()
    );
    assert!(lgmfs::minecraft::recover(&fixture.plan, &Default::default()).is_err());
    let game = state.game.unwrap();
    unsafe {
        libc::kill(game.pid as i32, libc::SIGKILL);
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while runtime::alive(&game) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    lgmfs::minecraft::recover(&fixture.plan, &Default::default()).unwrap();
    fixture.original();
}
#[test]
#[ignore = "requires /dev/fuse, fusermount3 and cc; isolated fixture only"]
fn launch_failure_keeps_mounts_until_explicit_recovery() {
    let mut fixture = Fixture::new(5);
    fs::write(
        fixture.plan.prism_executable.as_ref().unwrap(),
        "#!/bin/sh\nexit 1\n",
    )
    .unwrap();
    fixture.start();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if fixture.state().is_some_and(|s| s.state == "launching") {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(50));
    }
    // Changing launcher-owned metadata during pending launch is ambiguous.
    fs::write(
        fixture
            .plan
            .instance
            .instance_directory
            .join("instance.cfg"),
        b"[General]\nname=Changed\nOverrideJavaLocation=true\nJavaPath=/different/java\n",
    )
    .unwrap();
    let state = fixture.wait("recovery_required");
    assert!(state.detail.contains("manual Java override"));
    assert!(!state.detail.contains("loader/version"));
    assert!(
        identity_for(&fixture.game().join("mods"))
            .unwrap()
            .is_some()
    );
    lgm_core::session_report::write_atomic(
        &fixture.plan.session_dir.join("minecraft-recover.json"),
        &true,
    )
    .unwrap();
    fixture.wait("finished");
    fixture.original();
}
#[test]
fn rejects_world_projection_and_changed_baselines_before_mount() {
    let mut fixture = Fixture::new(0);
    fixture.plan.roots[0].root = fixture.game().join("saves");
    assert!(fixture.plan.validate().is_err());
    let fixture = Fixture::new(0);
    fs::write(fixture.game().join("mods/original.jar"), b"external change").unwrap();
    assert!(fixture.plan.validate().is_err());
}
