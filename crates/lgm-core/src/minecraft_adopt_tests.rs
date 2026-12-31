use super::*;
use crate::minecraft_instance::discover_external;
use std::{
    collections::BTreeMap,
    os::unix::process::ExitStatusExt,
    sync::{Arc, Mutex},
};

/// Paths, kinds, permissions, modification times and contents.
type Snapshot = BTreeMap<PathBuf, (String, u32, SystemTime, Vec<u8>)>;

fn snapshot(root: &Path) -> Snapshot {
    WalkDir::new(root)
        .min_depth(1)
        .into_iter()
        .map(|entry| {
            let entry = entry.unwrap();
            let metadata = entry.path().symlink_metadata().unwrap();
            let (kind, contents) = if metadata.is_symlink() {
                let target = fs::read_link(entry.path()).unwrap();
                ("link", target.as_os_str().as_bytes().to_vec())
            } else if metadata.is_dir() {
                ("directory", vec![])
            } else {
                ("file", fs::read(entry.path()).unwrap())
            };
            // Neither can be set on a link.
            let (mode, modified) = if kind == "link" {
                (0, SystemTime::UNIX_EPOCH)
            } else {
                (metadata.mode() & 0o777, metadata.modified().unwrap())
            };
            (
                entry.path().strip_prefix(root).unwrap().to_owned(),
                (kind.to_owned(), mode, modified, contents),
            )
        })
        .collect()
}
fn write(path: &Path, contents: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

/// Another filesystem than the temporary folder. LGMod's data is kept here:
/// saving to disk costs nothing in memory, and these tests do it very often.
fn in_memory() -> tempfile::TempDir {
    let directory = tempfile::tempdir_in("/dev/shm").unwrap();
    assert_ne!(
        directory.path().metadata().unwrap().dev(),
        std::env::temp_dir().metadata().unwrap().dev(),
        "this test needs two filesystems"
    );
    directory
}

struct World {
    _data: tempfile::TempDir,
    _instances: tempfile::TempDir,
    data: PathBuf,
    instances: PathBuf,
}
impl World {
    fn new(crossing: bool) -> Self {
        Self::on(
            in_memory(),
            if crossing {
                tempfile::tempdir().unwrap()
            } else {
                in_memory()
            },
        )
    }
    fn on(data: tempfile::TempDir, instances: tempfile::TempDir) -> Self {
        Self {
            data: data.path().canonicalize().unwrap(),
            instances: instances.path().canonicalize().unwrap(),
            _data: data,
            _instances: instances,
        }
    }
    fn fill(game: &Path) {
        write(&game.join("saves/World/level.dat"), &vec![7u8; 3 << 20]);
        write(&game.join("saves/World/region/r.0.0.mca"), b"chunks");
        write(&game.join("options.txt"), b"fov:1.0\n");
        write(&game.join("mods/a.jar"), b"jar");
        write(&game.join("logs/latest.log"), b"");
        fs::create_dir_all(game.join("screenshots")).unwrap();
        fs::write(game.join("name \u{e9}\n.txt"), "odd name").unwrap();
        let private = game.join("config/private.toml");
        write(&private, b"secret");
        fs::set_permissions(&private, fs::Permissions::from_mode(0o400)).unwrap();
        symlink("World", game.join("saves/Alias")).unwrap();
        symlink("/nowhere/outside", game.join("shared")).unwrap();
        let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        for path in ["saves/World/level.dat", "saves"] {
            File::open(game.join(path))
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
    }
    fn prism(&self, game: &str) -> MinecraftInstance {
        let directory = self.instances.join("Pack");
        Self::fill(&directory.join(game));
        write(
            &directory.join("instance.cfg"),
            b"[General]\nname=Pack\nlastLaunchTime=5000\n",
        );
        write(
            &directory.join("mmc-pack.json"),
            br#"{"formatVersion":1,"components":[{"uid":"net.minecraft","version":"1.21.1"},{"uid":"net.fabricmc.fabric-loader","version":"0.16.0"}]}"#,
        );
        self.source()
    }
    fn curseforge(&self) -> MinecraftInstance {
        let directory = self.instances.join("Pack");
        Self::fill(&directory);
        write(&directory.join("minecraftinstance.json"), br#"{"gameTypeID":432,"name":"Pack","gameVersion":"1.20.1","baseModLoader":{"name":"forge-47.4.0","forgeVersion":"47.4.0","minecraftVersion":"1.20.1"}}"#);
        self.source()
    }
    fn source(&self) -> MinecraftInstance {
        let mut found = discover_external(&self.instances).unwrap();
        assert!(found.issues.is_empty(), "{:?}", found.issues);
        found.instances.remove(0)
    }
    fn begin(&self, mode: Mode, observer: Option<Observer>) -> Result<Adoption> {
        Adoption::begin(
            Request {
                data_dir: &self.data,
                source: &self.source(),
                mode,
                runtime: RuntimeSettings {
                    max_memory_mb: Some(4096),
                    ..Default::default()
                },
                operation: "adopt",
                token: "token",
            },
            |_| Ok(true),
            observer,
        )
    }
    fn native(&self) -> Vec<MinecraftInstance> {
        crate::minecraft_native::discover(&instances_directory(&self.data))
            .unwrap()
            .instances
    }
    /// What LGMod has stored apart from complete instances.
    fn leftovers(&self) -> Vec<PathBuf> {
        let minecraft = self.data.join("minecraft");
        ["instances", "adoptions"]
            .iter()
            .filter_map(|folder| fs::read_dir(minecraft.join(folder)).ok())
            .flatten()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.file_name().unwrap().to_string_lossy().starts_with('.'))
            .collect()
    }
}

/// Everything a caller does, without a database. The original of a move to
/// another filesystem is left, as the Trash is not this module's concern.
fn run(world: &World, mode: Mode, observer: Option<Observer>) -> Result<MinecraftInstance> {
    let mut adoption = world.begin(mode, observer)?;
    let result = (|| {
        if mode == Mode::Copy || !adoption.take_over()? {
            adoption.copy(&mut |_, _| Ok(()))?;
            adoption.ensure_unchanged()?;
        }
        adoption.publish("{}".into())
    })();
    match result {
        Ok(instance) => {
            adoption.finish()?;
            Ok(instance)
        }
        Err(error) => {
            adoption.roll_back(|| Ok(()))?;
            Err(error)
        }
    }
}
fn recover(world: &World) {
    for adoption in unfinished(&world.data).unwrap() {
        let adoption = adoption.unwrap();
        if adoption.published().is_some() {
            adoption.finish().unwrap();
        } else {
            adoption.roll_back(|| Ok(())).unwrap();
        }
    }
}
/// The adopted instance holds every original file, each in its place.
fn assert_adopted(native: &Path, original: &Snapshot, game_folder: Option<&str>) {
    let adopted = snapshot(native);
    let mut expected = BTreeMap::new();
    for (path, entry) in original {
        let place = match game_folder {
            None => Path::new("minecraft").join(path),
            Some(game) => match path.strip_prefix(game) {
                Ok(inside) => Path::new("minecraft").join(inside),
                Err(_) => Path::new("prism").join(path),
            },
        };
        let place: PathBuf = place.components().collect();
        expected.insert(place, entry.clone());
    }
    for (path, entry) in &expected {
        let mut found = adopted
            .get(path)
            .unwrap_or_else(|| panic!("{} is missing", path.display()))
            .clone();
        if entry.0 == "directory" && path == Path::new("minecraft") {
            // Its own time changes when it is renamed on some filesystems.
            found.2 = entry.2;
        }
        assert_eq!(found, *entry, "{}", path.display());
    }
    let added: Vec<_> = adopted
        .keys()
        .filter(|path| !expected.contains_key(*path))
        .collect();
    let own: &[&str] = match game_folder {
        None => &["instance.json", "minecraft"],
        Some(_) => &["instance.json", "prism"],
    };
    assert_eq!(added, own.iter().map(Path::new).collect::<Vec<_>>());
}

const KINDS: [Option<&str>; 3] = [None, Some("minecraft"), Some(".minecraft")];
fn build(world: &World, kind: Option<&str>) -> Snapshot {
    match kind {
        None => world.curseforge(),
        Some(game) => world.prism(game),
    };
    snapshot(&world.instances.join("Pack"))
}

#[test]
fn adopting_keeps_every_file_and_makes_a_native_instance() {
    for crossing in [false, true] {
        for kind in KINDS {
            for mode in [Mode::Copy, Mode::Move] {
                let world = World::new(crossing);
                let original = build(&world, kind);
                let instance = run(&world, mode, None).unwrap();
                assert_eq!(instance.origin(), Origin::Native);
                assert_eq!(instance.name, "Pack");
                assert_eq!(instance.loader, {
                    let expected = if kind.is_some() {
                        ("Fabric", "0.16.0")
                    } else {
                        ("Forge", "47.4.0")
                    };
                    assert_eq!(instance.loader_label(), expected.0);
                    assert_eq!(instance.loader.as_ref().unwrap().version, expected.1);
                    instance.loader.clone()
                });
                assert_eq!(instance.last_played, if kind.is_some() { 5 } else { 0 });
                let manifest = crate::minecraft_native::read_manifest(
                    &instance.instance_directory,
                    &instance.instance_id,
                )
                .unwrap();
                assert_eq!(manifest.runtime.max_memory_mb, Some(4096));
                assert_adopted(&instance.instance_directory, &original, kind);
                assert_eq!(world.native().len(), 1);
                assert!(world.leftovers().is_empty(), "{:?}", world.leftovers());
                // A move only leaves the original where it had to be copied.
                let source = world.instances.join("Pack");
                if mode == Mode::Copy || crossing {
                    assert_eq!(snapshot(&source), original);
                } else {
                    assert!(!source.exists());
                }
            }
        }
    }
}

#[test]
fn an_instance_on_a_real_disk_is_moved_and_returned() {
    let disk = || tempfile::tempdir().unwrap();
    for (data, instances) in [(disk(), disk()), (disk(), in_memory())] {
        let world = World::on(data, instances);
        let original = build(&world, Some(".minecraft"));
        let mut adoption = world.begin(Mode::Move, None).unwrap();
        if !adoption.take_over().unwrap() {
            adoption.copy(&mut |_, _| Ok(())).unwrap();
        }
        adoption.publish("{}".into()).unwrap();
        adoption.roll_back(|| Ok(())).unwrap();
        assert_eq!(snapshot(&world.instances.join("Pack")), original);
        assert!(world.leftovers().is_empty() && world.native().is_empty());
        let instance = run(&world, Mode::Move, None).unwrap();
        assert_adopted(&instance.instance_directory, &original, Some(".minecraft"));
    }
}

#[test]
fn a_failure_at_any_step_returns_the_original_unchanged() {
    for crossing in [false, true] {
        for kind in KINDS {
            for mode in [Mode::Copy, Mode::Move] {
                for failing in 0.. {
                    let world = World::new(crossing);
                    let original = build(&world, kind);
                    let mut count = 0;
                    let mut armed = true;
                    let result = run(
                        &world,
                        mode,
                        Some(Box::new(move |_| {
                            count += 1;
                            if armed && count > failing {
                                armed = false;
                                bail!("injected");
                            }
                            Ok(())
                        })),
                    );
                    if let Ok(instance) = result {
                        assert_adopted(&instance.instance_directory, &original, kind);
                        assert!(failing >= 4, "steps were not observed");
                        break;
                    }
                    assert_eq!(
                        snapshot(&world.instances.join("Pack")),
                        original,
                        "{mode:?} {kind:?} {crossing} step {failing}"
                    );
                    assert!(world.native().is_empty());
                    assert!(world.leftovers().is_empty(), "{:?}", world.leftovers());
                }
            }
        }
    }
}

/// Runs only as the process that the crash test starts and kills.
#[test]
fn crash_child() {
    let Ok(plan) = std::env::var("LGMOD_TEST_ADOPT_CRASH") else {
        return;
    };
    let plan: Vec<&str> = plan.split('|').collect();
    let [data, instances, mode, fail, crash] = plan[..] else {
        panic!("unexpected plan");
    };
    let (fail, crash): (usize, usize) = (fail.parse().unwrap(), crash.parse().unwrap());
    let empty = || tempfile::tempdir().unwrap();
    let world = World {
        _data: empty(),
        _instances: empty(),
        data: data.into(),
        instances: instances.into(),
    };
    let mut count = 0;
    let _ = run(
        &world,
        if mode == "copy" {
            Mode::Copy
        } else {
            Mode::Move
        },
        Some(Box::new(move |_| {
            count += 1;
            if count == crash {
                unsafe { libc::raise(libc::SIGKILL) };
            }
            ensure!(count != fail, "injected");
            Ok(())
        })),
    );
}

/// Returns whether the process was killed before it finished.
fn crash(world: &World, mode: Mode, fail: usize, crash: usize) -> bool {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "minecraft_adopt::tests::crash_child"])
        .env(
            "LGMOD_TEST_ADOPT_CRASH",
            format!(
                "{}|{}|{}|{fail}|{crash}",
                world.data.display(),
                world.instances.display(),
                if mode == Mode::Copy { "copy" } else { "move" },
            ),
        )
        .output()
        .unwrap();
    let killed = output.status.signal() == Some(libc::SIGKILL);
    assert!(killed || output.status.success(), "{output:?}");
    killed
}

#[test]
fn a_crash_at_any_step_leaves_exactly_one_complete_instance() {
    for crossing in [false, true] {
        for (kind, mode) in [
            (None, Mode::Move),
            (Some(".minecraft"), Mode::Move),
            (Some("minecraft"), Mode::Copy),
        ] {
            // `fail` 0 lets the work go on; otherwise the crash hits the rollback.
            for fail in 0.. {
                let mut finished = false;
                for step in fail.. {
                    let world = World::new(crossing);
                    let original = build(&world, kind);
                    if !crash(&world, mode, fail, step + 1) {
                        finished = step == fail;
                        break;
                    }
                    recover(&world);
                    // Repeating it is harmless.
                    recover(&world);
                    let what = format!("{mode:?} {kind:?} {crossing} fail {fail} step {step}");
                    assert!(world.leftovers().is_empty(), "{what}");
                    let source = world.instances.join("Pack");
                    match world.native().as_slice() {
                        [] => assert_eq!(snapshot(&source), original, "{what}"),
                        [instance] => {
                            assert_adopted(&instance.instance_directory, &original, kind);
                            if mode == Mode::Move && !crossing {
                                assert!(!source.exists(), "{what}");
                            } else {
                                assert_eq!(snapshot(&source), original, "{what}");
                            }
                        }
                        _ => panic!("{what}: more than one instance"),
                    }
                }
                if finished {
                    break;
                }
            }
        }
    }
}

#[test]
fn cancelling_a_copy_leaves_nothing_behind() {
    for mode in [Mode::Copy, Mode::Move] {
        let world = World::new(true);
        let original = build(&world, Some("minecraft"));
        let mut adoption = world.begin(mode, None).unwrap();
        if mode == Mode::Move {
            assert!(!adoption.take_over().unwrap());
        }
        let error = adoption
            .copy(&mut |done, total| {
                assert!(done <= total);
                ensure!(done < 2 << 20, "Cancelled");
                Ok(())
            })
            .unwrap_err();
        assert_eq!(error.to_string(), "Cancelled");
        adoption.roll_back(|| Ok(())).unwrap();
        assert_eq!(snapshot(&world.instances.join("Pack")), original);
        assert!(world.leftovers().is_empty());
        assert!(world.native().is_empty());
    }
}

#[test]
fn an_original_that_changes_during_the_copy_is_not_adopted() {
    let world = World::new(true);
    build(&world, None);
    let level = world.instances.join("Pack/saves/World/level.dat");
    let mut adoption = world.begin(Mode::Move, None).unwrap();
    assert!(!adoption.take_over().unwrap());
    let changing = level.clone();
    let mut changed = false;
    let result = adoption.copy(&mut |done, total| {
        if !changed && done > total / 2 {
            changed = true;
            fs::write(&changing, "newer world")?;
        }
        Ok(())
    });
    assert!(result.is_err());
    adoption.roll_back(|| Ok(())).unwrap();
    assert_eq!(fs::read(&level).unwrap(), b"newer world");

    let mut adoption = world.begin(Mode::Copy, None).unwrap();
    adoption.copy(&mut |_, _| Ok(())).unwrap();
    adoption.ensure_unchanged().unwrap();
    fs::write(world.instances.join("Pack/options.txt"), "later").unwrap();
    assert!(adoption.ensure_unchanged().is_err());
    adoption.roll_back(|| Ok(())).unwrap();
}

#[test]
fn the_journal_of_an_undone_adoption_stays_until_the_caller_let_go() {
    let world = World::new(false);
    let original = build(&world, None);
    let mut adoption = world.begin(Mode::Copy, None).unwrap();
    adoption.copy(&mut |_, _| Ok(())).unwrap();
    let error = adoption
        .roll_back(|| anyhow::bail!("still reserved"))
        .unwrap_err();
    assert_eq!(error.to_string(), "still reserved");
    assert_eq!(unfinished(&world.data).unwrap().len(), 1);
    recover(&world);
    assert_eq!(snapshot(&world.instances.join("Pack")), original);
    assert!(world.leftovers().is_empty());
}

#[test]
fn an_original_that_cannot_return_stays_safe_and_is_reported() {
    let world = World::new(false);
    let original = build(&world, Some("minecraft"));
    let source = world.instances.join("Pack");
    let mut adoption = world.begin(Mode::Move, None).unwrap();
    assert!(adoption.take_over().unwrap());
    // Someone creates the folder again before the rollback.
    write(&source.join("other.txt"), b"theirs");
    let error = format!("{:#}", adoption.roll_back(|| Ok(())).unwrap_err());
    assert!(error.contains("files are safe at"), "{error}");
    assert_eq!(fs::read(source.join("other.txt")).unwrap(), b"theirs");
    assert_eq!(unfinished(&world.data).unwrap().len(), 1);
    fs::remove_dir_all(&source).unwrap();
    recover(&world);
    assert_eq!(snapshot(&source), original);
    assert!(world.leftovers().is_empty());

    // A copy is only removed while its original is there.
    let mut adoption = world.begin(Mode::Copy, None).unwrap();
    adoption.copy(&mut |_, _| Ok(())).unwrap();
    let staging = adoption.staging();
    let hidden = world.instances.with_extension("hidden");
    fs::rename(&source, &hidden).unwrap();
    assert!(adoption.roll_back(|| Ok(())).is_err());
    assert!(staging.join("minecraft/saves/World/level.dat").exists());
    fs::rename(&hidden, &source).unwrap();
    recover(&world);
    assert!(!staging.exists());
}

#[test]
fn copied_links_never_lead_back_into_the_original() {
    let world = World::new(false);
    let source = world.instances.join("Pack");
    build(&world, Some(".minecraft"));
    let game = source.join(".minecraft");
    let link = |target: &Path, name: &str| symlink(target, game.join(name)).unwrap();
    link(&game.join("saves/World"), "absolute");
    link(Path::new("../../Pack/.minecraft/saves"), "around");
    link(Path::new("../instance.cfg"), "launcher");
    link(Path::new("../../Shared/packs"), "relative-outside");
    symlink(".minecraft/saves", source.join("from-prism")).unwrap();
    let error = world.begin(Mode::Move, None).err().unwrap().to_string();
    assert!(error.contains("Copy this instance instead"), "{error}");
    assert!(world.leftovers().is_empty());

    let instance = run(&world, Mode::Copy, None).unwrap();
    let native = &instance.instance_directory;
    for (name, target) in [
        ("minecraft/saves/Alias", PathBuf::from("World")),
        ("minecraft/shared", "/nowhere/outside".into()),
        ("minecraft/absolute", native.join("minecraft/saves/World")),
        ("minecraft/around", native.join("minecraft/saves")),
        ("minecraft/launcher", native.join("prism/instance.cfg")),
        (
            "minecraft/relative-outside",
            world.instances.join("Shared/packs"),
        ),
        ("prism/from-prism", native.join("minecraft/saves")),
    ] {
        assert_eq!(fs::read_link(native.join(name)).unwrap(), target, "{name}");
    }
}

#[test]
fn unsuitable_sources_are_refused_before_anything_is_written() {
    let world = World::new(false);
    let source = world.prism("minecraft");
    let socket = std::os::unix::net::UnixListener::bind(
        source.game_directory.as_ref().unwrap().join("socket"),
    )
    .unwrap();
    let error = world.begin(Mode::Copy, None).err().unwrap().to_string();
    assert!(error.contains("socket"), "{error}");
    drop(socket);
    assert!(world.leftovers().is_empty());

    let request = |source: &MinecraftInstance, data: &Path| {
        Adoption::begin(
            Request {
                data_dir: data,
                source,
                mode: Mode::Move,
                runtime: RuntimeSettings::default(),
                operation: "adopt",
                token: "token",
            },
            |_| Ok(true),
            None,
        )
        .map(|_| ())
    };
    // LGMod's data inside the instance it would move.
    let inside = source.instance_directory.join("data");
    fs::create_dir(&inside).unwrap();
    assert!(request(&source, &inside).is_err());
    let mut missing = source.clone();
    missing.game_directory = None;
    assert!(request(&missing, &world.data).is_err());
}

#[test]
fn damaged_journals_are_reported_and_kept() {
    let world = World::new(false);
    build(&world, None);
    let adoption = world.begin(Mode::Copy, None).unwrap();
    let path = adoption.journal_path();
    drop(adoption);
    let text = fs::read_to_string(&path).unwrap();
    for damaged in [
        text.replace("\"format\": 1", "\"format\": 9"),
        text.replace(STAGING_PREFIX, "../../"),
        text[..text.len() / 2].to_owned(),
    ] {
        assert_ne!(damaged, text);
        fs::write(&path, damaged).unwrap();
        assert!(unfinished(&world.data).unwrap()[0].is_err());
        assert!(path.exists());
    }
}

#[test]
fn every_step_is_covered_by_the_failure_and_crash_tests() {
    let steps = Arc::new(Mutex::new(Vec::new()));
    for crossing in [false, true] {
        let world = World::new(crossing);
        build(&world, Some("minecraft"));
        let seen = steps.clone();
        run(
            &world,
            Mode::Move,
            Some(Box::new(move |name| {
                seen.lock().unwrap().push(name);
                Ok(())
            })),
        )
        .unwrap();
    }
    assert_eq!(
        *steps.lock().unwrap(),
        [
            "journal",
            "staging",
            "taken",
            "game folder",
            "placed",
            "published",
            "journal",
            "staging",
            "cross-filesystem",
            "copied",
            "verified",
            "copy recorded",
            "placed",
            "published"
        ]
    );
}
