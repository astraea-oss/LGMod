use super::*;
use crate::{
    DaemonService,
    minecraft_workspace::tests::{setup, setup_in, write_curseforge, write_jar},
};
use lgm_proto::daemon::{self as proto, lgmd_server::Lgmd};
use serde_json::json;
use std::{
    os::unix::process::ExitStatusExt,
    sync::{Arc, Mutex},
};
use tonic::Request as Rpc;

struct Fixture {
    temp: tempfile::TempDir,
    paths: Arc<AppPaths>,
    database: Arc<Database>,
    instances: PathBuf,
}

/// A loadout, a Modrinth match, settings and a prepared plan, as after use.
fn used_workspace(paths: &AppPaths, database: &Database, instances: &Path) {
    let game = instances.join("other/minecraft");
    write_jar(&game.join("mods/old.jar"), "old", json!({}));
    let imported = instances.join("new.jar");
    write_jar(&imported, "added", json!({}));
    let request = |action: &str| MinecraftWorkspaceRequest {
        game_id: "prism:other".into(),
        instances_directory: instances.display().to_string(),
        action: action.into(),
        ..Default::default()
    };
    let run = |request| execute(paths, database, request).unwrap();
    run(MinecraftWorkspaceRequest {
        path: imported.display().to_string(),
        payload_kind: "mods".into(),
        ..request("import")
    });
    run(MinecraftWorkspaceRequest {
        name: "Evening".into(),
        ..request("save_configuration")
    });
    run(MinecraftWorkspaceRequest {
        mod_id: "external:old.jar".into(),
        ..request("enable")
    });
    let instance = instance(paths, &request("inspect")).unwrap();
    let mut workspace = load(database, &instance).unwrap();
    workspace.modrinth.insert(
        "external:old.jar".into(),
        modrinth::Record {
            identity: Some(modrinth::identity(&game.join("mods/old.jar")).unwrap()),
            source: modrinth::Source {
                attempted_at: 7,
                ..Default::default()
            },
        },
    );
    workspace.runtime.max_memory_mb = Some(3072);
    save(database, &instance, &workspace).unwrap();
    run(MinecraftWorkspaceRequest {
        override_warnings: true,
        ..request("prepare")
    });
}

impl Fixture {
    fn new() -> Self {
        // Saving to disk costs nothing in memory; these tests do it very often.
        let (temp, paths, database, instances) =
            setup_in(tempfile::tempdir_in("/dev/shm").unwrap());
        used_workspace(&paths, &database, &instances);
        Self {
            temp,
            paths: Arc::new(paths),
            database: Arc::new(database),
            instances,
        }
    }
    /// The same instance on another filesystem than LGMod's data.
    fn crossing() -> (Self, tempfile::TempDir) {
        let mut fixture = Self::new();
        let other = tempfile::tempdir().unwrap();
        let (temp, paths, database, _) = setup_in(tempfile::tempdir_in("/dev/shm").unwrap());
        let instances = other.path().canonicalize().unwrap().join("instances");
        let status = Command::new("cp")
            .arg("-a")
            .arg(&fixture.instances)
            .arg(&instances)
            .status()
            .unwrap();
        assert!(status.success());
        fs::remove_dir_all(instances.join("other/minecraft/mods")).unwrap();
        fs::create_dir(instances.join("other/minecraft/mods")).unwrap();
        fs::remove_file(instances.join("new.jar")).unwrap();
        used_workspace(&paths, &database, &instances);
        fixture = Self {
            temp,
            paths: Arc::new(paths),
            database: Arc::new(database),
            instances,
        };
        (fixture, other)
    }
    fn request(&self, move_files: bool) -> StartMinecraftAdoptionRequest {
        StartMinecraftAdoptionRequest {
            game_id: "prism:other".into(),
            instances_directory: self.instances.display().to_string(),
            instance_directory: self.source().display().to_string(),
            move_files,
        }
    }
    fn source(&self) -> PathBuf {
        self.instances.join("other")
    }
    fn trash(&self) -> PathBuf {
        self.instances.join(".fixture-trash")
    }
    fn run(&self, move_files: bool, observer: Option<Observer>) -> Result<Finished> {
        adopt(
            &self.paths,
            &self.database,
            &self.trash(),
            self.request(move_files),
            observer,
        )
    }
    fn native(&self) -> Vec<MinecraftInstance> {
        minecraft_native::discover(&minecraft_native::instances_directory(&self.paths.data_dir))
            .unwrap()
            .instances
    }
    fn world(root: &Path) -> Vec<u8> {
        fs::read(root.join("minecraft/saves/world.dat")).unwrap()
    }
    fn old_row(&self) -> bool {
        self.database
            .minecraft_workspace("prism:other")
            .unwrap()
            .is_some()
    }
    /// The original with everything LGMod knew about it.
    fn assert_original(&self, what: &str) {
        assert_eq!(Self::world(&self.source()), b"unchanged world", "{what}");
        assert!(self.source().join("instance.cfg").exists(), "{what}");
        let snapshot = self.inspect("prism:other");
        assert_eq!(snapshot["prepared"], true, "{what}");
        assert_eq!(
            snapshot["managedMods"].as_array().unwrap().len(),
            1,
            "{what}"
        );
        assert!(!self.trash().exists(), "{what}");
    }
    fn inspect(&self, game_id: &str) -> serde_json::Value {
        serde_json::from_str(
            &execute(
                &self.paths,
                &self.database,
                MinecraftWorkspaceRequest {
                    game_id: game_id.into(),
                    instances_directory: self.instances.display().to_string(),
                    action: "inspect".into(),
                    ..Default::default()
                },
            )
            .unwrap(),
        )
        .unwrap()
    }
    /// A complete native instance with the whole loadout.
    fn assert_adopted(&self, instance: &MinecraftInstance, what: &str) {
        let directory = &instance.instance_directory;
        assert_eq!(Self::world(directory), b"unchanged world", "{what}");
        assert!(directory.join("prism/instance.cfg").exists(), "{what}");
        let snapshot = self.inspect(instance.game_id.as_str());
        assert_eq!(snapshot["managedMods"][0]["filename"], "new.jar", "{what}");
        assert_eq!(snapshot["configurations"][0]["name"], "Evening", "{what}");
        assert_eq!(snapshot["runtimeSettings"]["maxMemoryMb"], 3072, "{what}");
        assert_eq!(snapshot["prepared"], false, "{what}");
        assert_eq!(snapshot["session"], serde_json::Value::Null, "{what}");
        assert_eq!(
            snapshot["modrinthSources"]["external:old.jar"]["attemptedAt"], 7,
            "{what}"
        );
        let jars = snapshot["inventory"]["jars"].as_array().unwrap();
        let old = jars.iter().find(|j| j["filename"] == "old.jar").unwrap();
        assert_eq!(old["enabled"], false, "{what}");
    }
    fn assert_clean(&self, what: &str) {
        let minecraft = self.paths.data_dir.join("minecraft");
        for folder in ["instances", "adoptions"] {
            let left: Vec<_> = fs::read_dir(minecraft.join(folder))
                .into_iter()
                .flatten()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .filter(|name| name.starts_with('.'))
                .collect();
            assert!(left.is_empty(), "{what}: {left:?}");
        }
        let reservations = ReservationStore::open(&self.paths.reservations_dir).unwrap();
        assert!(reservations.list().unwrap().is_empty(), "{what}");
    }
}

fn into_folder(trash: &Path) -> impl Fn(&Path) -> Result<()> {
    let trash = trash.to_owned();
    move |directory| {
        fs::create_dir_all(&trash)?;
        fs::rename(directory, trash.join("other"))?;
        Ok(())
    }
}
fn adopt(
    paths: &AppPaths,
    database: &Arc<Database>,
    trash: &Path,
    request: StartMinecraftAdoptionRequest,
    observer: Option<Observer>,
) -> Result<Finished> {
    // Its own kind of operation, so that a failure does not leave it active.
    Work {
        paths,
        database,
        move_to_trash: &into_folder(trash),
    }
    .run(
        Handle::fixture(
            database.clone(),
            &format!("lgmod:adopt-{}", Uuid::new_v4().simple()),
        ),
        &request,
        observer,
    )
}

#[test]
fn copy_and_move_carry_the_loadout_over_to_the_native_identity() {
    for move_files in [false, true] {
        let fixture = Fixture::new();
        let prepared =
            |fixture: &Fixture| fs::read_dir(&fixture.paths.sessions_dir).unwrap().count();
        assert_eq!(prepared(&fixture), 1);
        let finished = fixture.run(move_files, None).unwrap();
        let native = fixture.native();
        assert_eq!(native.len(), 1);
        assert_eq!(finished.result_id, native[0].game_id.as_str());
        fixture.assert_adopted(&native[0], &finished.message);
        fixture.assert_clean(&finished.message);
        if move_files {
            assert!(!fixture.source().exists());
            assert!(!fixture.old_row());
            assert_eq!(prepared(&fixture), 0);
        } else {
            fixture.assert_original(&finished.message);
        }
        // The rest of the library is not involved.
        assert_eq!(
            Fixture::world(&fixture.instances.join("1091500")),
            b"unchanged world"
        );
    }
}

#[test]
fn a_move_across_filesystems_sends_the_verified_original_to_the_trash() {
    let (fixture, _other) = Fixture::crossing();
    let finished = fixture.run(true, None).unwrap();
    fixture.assert_adopted(&fixture.native()[0], &finished.message);
    fixture.assert_clean(&finished.message);
    assert!(!fixture.source().exists());
    assert_eq!(
        Fixture::world(&fixture.trash().join("other")),
        b"unchanged world"
    );
    assert!(!fixture.old_row());
}

#[test]
fn an_original_that_changed_after_the_commit_or_cannot_be_trashed_is_kept() {
    let (fixture, _other) = Fixture::crossing();
    let world = fixture.source().join("minecraft/saves/world.dat");
    let changed = world.clone();
    let finished = fixture
        .run(
            true,
            Some(Box::new(move |step| {
                if step == "registered" {
                    fs::write(&changed, "played on")?;
                }
                Ok(())
            })),
        )
        .unwrap();
    assert!(
        finished.message.contains("still at"),
        "{}",
        finished.message
    );
    assert_eq!(fs::read(&world).unwrap(), b"played on");
    fixture.assert_adopted(&fixture.native()[0], "changed original");

    let (fixture, _other) = Fixture::crossing();
    fs::write(fixture.trash(), "not a folder").unwrap();
    let finished = fixture.run(true, None).unwrap();
    assert!(
        finished.message.contains("still at"),
        "{}",
        finished.message
    );
    assert_eq!(Fixture::world(&fixture.source()), b"unchanged world");
    fixture.assert_clean("trash failed");
}

#[test]
fn an_original_that_was_started_after_the_commit_is_not_trashed() {
    let (fixture, _other) = Fixture::crossing();
    let java = fixture.temp.path().join("java");
    fs::copy("/bin/sleep", &java).unwrap();
    let game = fixture.source().join("minecraft");
    let running = Arc::new(Mutex::new(None));
    let started = running.clone();
    let finished = fixture.run(
        true,
        Some(Box::new(move |step| {
            if step == "registered" {
                let child = Command::new(&java).arg("60").current_dir(&game).spawn()?;
                *started.lock().unwrap() = Some(child);
                std::thread::sleep(Duration::from_millis(100));
            }
            Ok(())
        })),
    );
    let mut child = running.lock().unwrap().take().unwrap();
    child.kill().unwrap();
    child.wait().unwrap();
    let message = finished.unwrap().message;
    assert!(
        message.contains("still at") && message.contains("running"),
        "{message}"
    );
    assert_eq!(Fixture::world(&fixture.source()), b"unchanged world");
}

#[test]
fn the_reservation_is_released_while_the_journal_can_still_be_found() {
    for move_files in [false, true] {
        let fixture = Fixture::new();
        let (data, reservations) = (
            fixture.paths.data_dir.clone(),
            fixture.paths.reservations_dir.clone(),
        );
        let seen = Arc::new(Mutex::new(false));
        let observed = seen.clone();
        fixture
            .run(
                move_files,
                Some(Box::new(move |step| {
                    if step == "released" {
                        assert_eq!(unfinished(&data)?.len(), 1);
                        assert!(ReservationStore::open(&reservations)?.list()?.is_empty());
                        *observed.lock().unwrap() = true;
                    }
                    Ok(())
                })),
            )
            .unwrap();
        assert!(*seen.lock().unwrap());
        fixture.assert_clean("finished");
    }
}

#[test]
fn failures_up_to_the_commit_leave_the_original_and_its_workspace() {
    for crossing in [false, true] {
        for move_files in [false, true] {
            for failing in 0.. {
                let (fixture, _other) = if crossing {
                    let (fixture, other) = Fixture::crossing();
                    (fixture, Some(other))
                } else {
                    (Fixture::new(), None)
                };
                let mut count = 0;
                let result = fixture.run(
                    move_files,
                    Some(Box::new(move |_| {
                        count += 1;
                        if count == failing + 1 {
                            bail!("injected");
                        }
                        Ok(())
                    })),
                );
                let what = format!("move {move_files}, crossing {crossing}, step {failing}");
                fixture.assert_clean(&what);
                if result.is_ok() {
                    assert!(failing >= 5);
                    break;
                }
                fixture.assert_original(&what);
                assert!(fixture.native().is_empty(), "{what}");
            }
        }
    }
}

#[test]
fn a_workspace_that_cannot_be_saved_undoes_the_move() {
    let fixture = Fixture::new();
    let database = fixture.database.clone();
    let result = fixture.run(
        true,
        Some(Box::new(move |step| {
            if step == "published" {
                // The commit reaches the database next, and is refused there.
                database.refuse_minecraft_workspaces();
            }
            Ok(())
        })),
    );
    assert!(result.is_err());
    fixture.assert_clean("refused commit");
    fixture.assert_original("refused commit");
    assert!(fixture.native().is_empty());
}

#[test]
fn an_instance_in_use_is_not_adopted() {
    let fixture = Fixture::new();
    let refused = |request: StartMinecraftAdoptionRequest| {
        let error = adopt(
            &fixture.paths,
            &fixture.database,
            &fixture.trash(),
            request,
            None,
        )
        .err()
        .expect("must be refused");
        fixture.assert_original(&format!("{error:#}"));
        format!("{error:#}")
    };
    let reservations = ReservationStore::open(&fixture.paths.reservations_dir).unwrap();
    let mods = fixture.source().join("minecraft/mods");
    reservations.acquire("held", "token", &[mods]).unwrap();
    assert!(refused(fixture.request(true)).contains("held"));
    reservations.release("held", "token").unwrap();

    let mut stale = fixture.request(true);
    stale.instance_directory = fixture.instances.join("1091500").display().to_string();
    assert!(refused(stale).contains("refresh"));

    // A process named java whose working directory is the game folder.
    let java = fixture.temp.path().join("java");
    fs::copy("/bin/sleep", &java).unwrap();
    let mut running = Command::new(&java)
        .arg("60")
        .current_dir(fixture.source().join("minecraft"))
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(100));
    let error = refused(fixture.request(true));
    running.kill().unwrap();
    running.wait().unwrap();
    assert!(error.contains("running"), "{error}");

    let state = fixture.paths.sessions_dir.join("open");
    fs::create_dir(&state).unwrap();
    let instance = instance(
        &fixture.paths,
        &MinecraftWorkspaceRequest {
            game_id: "prism:other".into(),
            instances_directory: fixture.instances.display().to_string(),
            ..Default::default()
        },
    )
    .unwrap();
    let mut workspace = load(&fixture.database, &instance).unwrap();
    workspace.sessions.push("open".into());
    save(&fixture.database, &instance, &workspace).unwrap();
    let error = fixture.run(false, None).err().unwrap().to_string();
    assert!(error.contains("finish or recover"), "{error}");
}

#[test]
fn instances_that_lgmod_cannot_reproduce_are_refused() {
    let fixture = Fixture::new();
    let patches = fixture.source().join("patches");
    fs::create_dir(&patches).unwrap();
    fs::write(patches.join("net.minecraft.json"), "{}").unwrap();
    let error = fixture.run(true, None).err().unwrap().to_string();
    assert!(error.contains("customized"), "{error}");
    fs::remove_dir_all(&patches).unwrap();
    let pack = fixture.source().join("mmc-pack.json");
    let text = fs::read_to_string(&pack).unwrap();
    fs::write(
        &pack,
        text.replace(
            "\"components\":[",
            "\"components\":[{\"uid\":\"com.mumfrey.liteloader\",\"version\":\"1\"},",
        ),
    )
    .unwrap();
    let error = fixture.run(true, None).err().unwrap().to_string();
    assert!(error.contains("liteloader"), "{error}");
    assert!(fixture.source().join("minecraft/saves/world.dat").exists());
}

/// Runs only as the process that the crash test starts and kills.
#[test]
fn crash_child() {
    let Ok(plan) = std::env::var("LGMOD_TEST_ADOPTION_CRASH") else {
        return;
    };
    let plan: Vec<&str> = plan.split('|').collect();
    let [root, instances, move_files, step] = plan[..] else {
        panic!("unexpected plan");
    };
    let paths = crate::minecraft_workspace::tests::paths(Path::new(root));
    let database = Arc::new(Database::open(&paths.database).unwrap());
    let step: usize = step.parse().unwrap();
    let instances = PathBuf::from(instances);
    let mut count = 0;
    let request = StartMinecraftAdoptionRequest {
        game_id: "prism:other".into(),
        instances_directory: instances.display().to_string(),
        instance_directory: instances.join("other").display().to_string(),
        move_files: move_files == "true",
    };
    adopt(
        &paths,
        &database,
        &instances.join(".fixture-trash"),
        request,
        Some(Box::new(move |_| {
            count += 1;
            if count == step {
                unsafe { libc::raise(libc::SIGKILL) };
            }
            Ok(())
        })),
    )
    .unwrap();
}

#[test]
fn a_daemon_killed_at_any_step_recovers_when_it_starts_again() {
    for (crossing, move_files) in [(false, true), (true, true), (false, false)] {
        let mut committed = 0;
        for step in 1.. {
            let (fixture, _other) = if crossing {
                let (fixture, other) = Fixture::crossing();
                (fixture, Some(other))
            } else {
                (Fixture::new(), None)
            };
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "minecraft_workspace::adoption::tests::crash_child",
                ])
                .env(
                    "LGMOD_TEST_ADOPTION_CRASH",
                    format!(
                        "{}|{}|{move_files}|{step}",
                        fixture.temp.path().display(),
                        fixture.instances.display()
                    ),
                )
                .output()
                .unwrap();
            if output.status.success() {
                assert!(step > 6 && committed >= 3, "{step} {committed}");
                break;
            }
            assert_eq!(output.status.signal(), Some(libc::SIGKILL), "{output:?}");
            let what = format!("move {move_files}, crossing {crossing}, step {step}");
            for _ in 0..2 {
                recover_with(
                    &fixture.paths,
                    &fixture.database,
                    &into_folder(&fixture.trash()),
                )
                .unwrap();
            }
            fixture.assert_clean(&what);
            match fixture.native().as_slice() {
                [] => {
                    assert_eq!(committed, 0, "{what}: undone after a commit");
                    fixture.assert_original(&what);
                }
                [instance] => {
                    committed += 1;
                    fixture.assert_adopted(instance, &what);
                    if move_files {
                        assert!(!fixture.source().exists(), "{what}");
                        assert!(!fixture.old_row(), "{what}");
                        // Where the files had to be copied, the original is kept too.
                        assert_eq!(fixture.trash().exists(), crossing, "{what}");
                    } else {
                        fixture.assert_original(&what);
                    }
                }
                _ => panic!("{what}: more than one instance"),
            }
        }
    }
}

#[test]
fn an_adoption_that_cannot_be_undone_is_listed_until_it_is() {
    let fixture = Fixture::new();
    let blocked = fixture.source();
    let result = fixture.run(
        true,
        Some(Box::new(move |step| {
            if step == "taken" {
                fs::create_dir(&blocked)?;
                bail!("injected");
            }
            Ok(())
        })),
    );
    let error = format!("{:#}", result.err().unwrap());
    assert!(error.contains("tries again"), "{error}");
    let listed = instances::list(
        &fixture.paths,
        &fixture.database,
        fixture.instances.to_str().unwrap(),
    )
    .unwrap();
    assert!(
        listed
            .issues
            .iter()
            .any(|issue| issue.instance_id == "other" && issue.detail.contains("files are safe")),
        "{:?}",
        listed.issues
    );
    fs::remove_dir(fixture.source()).unwrap();
    recover_with(
        &fixture.paths,
        &fixture.database,
        &into_folder(&fixture.trash()),
    )
    .unwrap();
    fixture.assert_original("recovered");
    assert!(
        issues(&fixture.paths, &fixture.database)
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn adoption_is_an_operation_that_blocks_other_changes_meanwhile() {
    let (_temp, paths, database, instances) = setup();
    write_curseforge(&instances, "forge");
    let service = DaemonService::fixture(paths, database);
    let directory = instances.join("forge").canonicalize().unwrap();
    fs::write(directory.join("options.txt"), "fov:1").unwrap();
    let request = |game_id: &str| proto::StartMinecraftAdoptionRequest {
        game_id: game_id.into(),
        instances_directory: instances.display().to_string(),
        instance_directory: directory.display().to_string(),
        move_files: true,
    };
    for foreign in ["minecraft:x", "steam:1091500", "nonsense"] {
        assert!(
            service
                .start_minecraft_adoption(Rpc::new(request(foreign)))
                .await
                .is_err()
        );
    }
    // While one runs, nothing else may change that instance.
    let busy = service
        .database
        .create_operation("busy", KIND, "curseforge:forge")
        .unwrap();
    let change = |action: &str| MinecraftWorkspaceRequest {
        game_id: "curseforge:forge".into(),
        instances_directory: instances.display().to_string(),
        action: action.into(),
        ..Default::default()
    };
    let error = service
        .minecraft_workspace(Rpc::new(change("enable_all")))
        .await
        .unwrap_err();
    assert!(error.message().contains("being adopted"));
    let snapshot = service
        .minecraft_workspace(Rpc::new(change("inspect")))
        .await
        .unwrap()
        .into_inner()
        .workspace_json;
    assert!(snapshot.contains(r#""adoptionOperation":"busy""#));
    assert!(
        service
            .start_minecraft_adoption(Rpc::new(request("curseforge:forge")))
            .await
            .is_err()
    );
    service
        .database
        .fail_operation(&busy.id, "over", false)
        .unwrap();

    let operation = service
        .start_minecraft_adoption(Rpc::new(request("curseforge:forge")))
        .await
        .unwrap()
        .into_inner();
    let done = loop {
        let current = service
            .get_operation(Rpc::new(proto::GetOperationRequest {
                operation_id: operation.id.clone(),
            }))
            .await
            .unwrap()
            .into_inner();
        if !["queued", "running"].contains(&current.state.as_str()) {
            break current;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(done.state, "succeeded", "{}", done.error);
    assert!(done.result_id.starts_with("minecraft:"));
    assert!(!directory.exists());
    let native = instances::resolve(&service.paths, &done.result_id, "").unwrap();
    assert_eq!(native.loader_label(), "Fabric");
    let game = native.game_directory.unwrap();
    assert_eq!(fs::read(game.join("options.txt")).unwrap(), b"fov:1");
    assert!(game.join("minecraftinstance.json").exists());
}

#[test]
fn cancelling_stops_before_the_commit_and_never_after_it() {
    for (step, stopped) in [("copied", true), ("registered", false)] {
        let fixture = Fixture::new();
        let database = fixture.database.clone();
        let handle = Handle::fixture(database.clone(), "prism:other");
        let id = handle.id().to_owned();
        let seen = Arc::new(Mutex::new(false));
        let noticed = seen.clone();
        let result = Work {
            paths: &fixture.paths,
            database: &fixture.database,
            move_to_trash: &|_| panic!("nothing was moved"),
        }
        .run(
            handle,
            &fixture.request(false),
            Some(Box::new(move |name| {
                if name == step {
                    *noticed.lock().unwrap() = true;
                    database.request_operation_cancel(&id)?;
                }
                Ok(())
            })),
        );
        assert!(*seen.lock().unwrap());
        assert_eq!(result.is_err(), stopped, "{step}");
        assert_eq!(fixture.native().len(), usize::from(!stopped));
        fixture.assert_original(step);
        fixture.assert_clean(step);
    }
}
