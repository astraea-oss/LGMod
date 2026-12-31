//! Direct launches with a fake `java` under disposable roots: how it gets its
//! arguments, what is saved of its output, and how every kind of end is handled.
use lgm_core::{
    baseline::{ObservedBaseline, hash_file},
    integration::LaunchMode,
    minecraft_cache::Resource,
    minecraft_launch::{ACCESS_TOKEN, DirectLaunch},
    minecraft_log::read_log,
    minecraft_native::{self, NewInstance},
    minecraft_session::{self as runtime, FileProjection, Plan, RootProjection, Session},
    paths::secure_directory,
};
use lgmfs::{
    mountinfo::{identity_for, verify_lgm_mount},
    reservation::ReservationStore,
};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

const TOKEN: &str = "eyFixture-access-token-0123456789";
/// Named java, so that it is recognised as a game. What it does is a script.
const JAVA: &str = r#"
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
int main(int count, char **arguments) {
    signal(SIGPIPE, SIG_IGN); /* As the Java VM does. */
    static char line[65536];
    for (int i = 1; i < count; i++) { strcat(line, arguments[i]); strcat(line, "\n"); }
    setenv("ARGUMENTS", line, 1);
    if (count > 1 && arguments[1][0] == '@') setenv("ARGUMENT_FILE", arguments[1] + 1, 1);
    int status = system("exec /bin/sh ./config/game.sh");
    return WIFEXITED(status) ? WEXITSTATUS(status) : 99;
}
"#;

const METADATA: &str = r#"{"gameTypeID":432,"name":"Pack","gameVersion":"1.21.1"}"#;

struct Fixture {
    root: tempfile::TempDir,
    plan: Plan,
    worker: Option<Child>,
}
impl Fixture {
    fn new(script: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let directory = |name: &str| {
            let path = root.path().join(name);
            secure_directory(&path).unwrap();
            path
        };
        let (store, session, reservations) = (
            directory("store"),
            directory("session"),
            directory("reservations"),
        );
        let instance = minecraft_native::create(
            &directory("data").join("instances"),
            &NewInstance {
                name: "Fixture".into(),
                minecraft_version: "1.21.1".into(),
                loader: None,
            },
            |_| Ok(true),
        )
        .unwrap();
        let game = instance.game_directory.clone().unwrap();
        for folder in ["config", "logs", "crash-reports"] {
            fs::create_dir(game.join(folder)).unwrap();
        }
        fs::write(game.join("mods/original.jar"), b"original").unwrap();
        fs::write(game.join("config/game.sh"), script).unwrap();
        let payload = store.join("payload");
        fs::write(&payload, b"imported").unwrap();
        let source = root.path().join("java.c");
        fs::write(&source, JAVA).unwrap();
        let java = root.path().join("java");
        let compiled = Command::new("cc")
            .arg(&source)
            .arg("-o")
            .arg(&java)
            .status();
        assert!(compiled.unwrap().success());
        let roots = minecraft_native::PAYLOAD_FOLDERS
            .into_iter()
            .map(|kind| {
                let root = game.join(kind);
                RootProjection {
                    create: false,
                    baseline: ObservedBaseline::capture(&root).unwrap(),
                    root,
                    files: (kind == "mods")
                        .then(|| FileProjection {
                            destination: "imported.jar".into(),
                            source: Some(payload.clone()),
                            sha256: hash_file(&payload).unwrap(),
                        })
                        .into_iter()
                        .collect(),
                }
            })
            .collect();
        let direct = DirectLaunch {
            java,
            java_major: 21,
            jvm_arguments: vec!["-Dname=a \"quoted\" value".into()],
            main_class: "example.Main".into(),
            game_arguments: vec!["--accessToken".into(), ACCESS_TOKEN.into()],
            natives: vec![],
            natives_directory: session.join("natives"),
            resources: vec![],
        };
        Self {
            plan: Plan {
                session_id: "fixture-session".into(),
                token: "fixture-token".into(),
                metadata_sha256: runtime::metadata_hash(&instance).unwrap(),
                instance,
                roots,
                store_root: store,
                reservation_dir: reservations,
                session_dir: session,
                launch_mode: LaunchMode::MinecraftDirect,
                prism_executable: None,
                direct: Some(direct),
            },
            root,
            worker: None,
        }
    }
    /// A CurseForge instance without any of the folders that LGMod mounts over.
    fn external(script: &str) -> Self {
        let mut fixture = Self::new(script);
        let instances = fixture.root.path().join("Instances");
        fs::create_dir(&instances).unwrap();
        let directory = instances.join("pack");
        fs::rename(fixture.game(), &directory).unwrap();
        for folder in minecraft_native::PAYLOAD_FOLDERS {
            fs::remove_dir_all(directory.join(folder)).unwrap();
        }
        fs::write(directory.join("minecraftinstance.json"), METADATA).unwrap();
        let instance = lgm_core::minecraft_instance::discover_external(&instances)
            .unwrap()
            .instances
            .remove(0);
        fixture.plan.metadata_sha256 = runtime::metadata_hash(&instance).unwrap();
        for (root, kind) in fixture
            .plan
            .roots
            .iter_mut()
            .zip(minecraft_native::PAYLOAD_FOLDERS)
        {
            root.root = instance.instance_directory.join(kind);
            root.baseline = ObservedBaseline::absent(&root.root).unwrap();
            root.create = true;
        }
        fixture.plan.instance = instance;
        fixture
    }
    fn assert_no_folder_left(&self) {
        for root in &self.plan.roots {
            assert!(root.root.symlink_metadata().is_err(), "{root:?}");
        }
        assert_eq!(self.read("minecraftinstance.json"), METADATA);
        let reservations = ReservationStore::open(&self.plan.reservation_dir).unwrap();
        assert!(reservations.list().unwrap().is_empty());
    }
    fn direct(&mut self) -> &mut DirectLaunch {
        self.plan.direct.as_mut().unwrap()
    }
    fn start(&mut self) {
        self.start_with(TOKEN);
    }
    fn start_with(&mut self, token: &str) {
        let path = self.plan.session_dir.join("minecraft-plan.json");
        lgm_core::session_report::write_atomic(&path, &self.plan).unwrap();
        let mut worker = Command::new(env!("CARGO_BIN_EXE_lgmfs"))
            .arg("--minecraft-session")
            .arg(&path)
            .arg(hash_file(&path).unwrap())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(fs::File::create(self.plan.session_dir.join("worker.log")).unwrap())
            .env("JAVA_TOOL_OPTIONS", "-Dinherited=true")
            .env("LGMOD_CURSEFORGE_API_KEY", "fixture-key")
            .spawn()
            .unwrap();
        let mut input = worker.stdin.take().unwrap();
        input.write_all(token.as_bytes()).unwrap();
        self.worker = Some(worker);
    }
    fn state(&self) -> Option<Session> {
        serde_json::from_slice(&fs::read(self.plan.session_dir.join("minecraft-state.json")).ok()?)
            .ok()
    }
    fn wait(&self, expected: &str) -> Session {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let state = self.state();
            if let Some(state) = &state
                && state.state == expected
            {
                return state.clone();
            }
            assert!(
                Instant::now() < deadline
                    && !state
                        .as_ref()
                        .is_some_and(|s| ["failed", "finished", "recovery_required"]
                            .contains(&s.state.as_str())),
                "waiting for {expected}: {state:?}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    fn game(&self) -> PathBuf {
        self.plan.instance.game_directory.clone().unwrap()
    }
    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.game().join(name)).unwrap()
    }
    fn log(&self) -> String {
        read_log(&self.plan.session_dir, Some(0), 1 << 20)
            .unwrap()
            .text
    }
    /// Mounts, reservation and unpacked libraries are gone; originals are back.
    fn assert_released(&self) {
        for root in &self.plan.roots {
            assert!(identity_for(&root.root).unwrap().is_none());
        }
        assert_eq!(self.read("mods/original.jar"), "original");
        assert!(!self.game().join("mods/imported.jar").exists());
        assert!(!self.plan.session_dir.join("natives").exists());
        let reservations = ReservationStore::open(&self.plan.reservation_dir).unwrap();
        assert!(reservations.list().unwrap().is_empty());
    }
    fn assert_token_saved_nowhere(&self, except: &[&str]) {
        fn visit(path: &Path, except: &[PathBuf]) {
            for entry in fs::read_dir(path).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    visit(&path, except);
                } else if !except.contains(&path) {
                    let bytes = fs::read(&path).unwrap();
                    assert!(
                        !String::from_utf8_lossy(&bytes).contains(TOKEN),
                        "{}",
                        path.display()
                    );
                }
            }
        }
        let except = except
            .iter()
            .map(|name| self.game().join(name))
            .collect::<Vec<_>>();
        visit(self.root.path(), &except);
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(worker) = &mut self.worker {
            let _ = worker.kill();
            let _ = worker.wait();
        }
        for game in runtime::java_processes(&self.game()).unwrap_or_default() {
            unsafe {
                libc::kill(game.pid as i32, libc::SIGKILL);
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
    }
}

#[test]
#[ignore = "requires /dev/fuse, fusermount3 and cc; isolated fixture only"]
fn java_gets_the_token_privately_and_nothing_saves_it() {
    let mut fixture = Fixture::new(
        r#"
cat "$ARGUMENT_FILE" > config/received
printf '%s' "$ARGUMENTS" > config/command-line
printf '%s' "$JAVA_TOOL_OPTIONS$LGMOD_CURSEFORGE_API_KEY" > config/environment
cp mods/imported.jar config/seen.jar
token=$(sed -n '/accessToken/{n;s/"//g;p}' "$ARGUMENT_FILE")
echo "Session ID is token:$token:uuid"
echo "to stderr $token" >&2
echo "<log4j:Event logger=\"x\" timestamp=\"0\" level=\"INFO\" thread=\"main\">"
echo "  <log4j:Message><![CDATA[Setting user: Steve $token]]></log4j:Message>"
echo "</log4j:Event>"
echo "(Session ID is $token)" > logs/latest.log
printf 'no line break %s' "$token"
sleep 1
"#,
    );
    fixture.start();
    let running = fixture.wait("running");
    assert!(running.visibility_confirmed);
    assert!(running.game.is_some());
    let finished = fixture.wait("finished");
    assert_eq!((finished.exit_code, finished.exit_signal), (Some(0), None));
    assert!(finished.direct);
    assert!(finished.crash_reports.is_empty());
    assert_eq!(
        fixture.read("config/received"),
        format!(
            "\"-Dname=a \\\"quoted\\\" value\"\n\"example.Main\"\n\"--accessToken\"\n\"{TOKEN}\"\n"
        )
    );
    assert!(
        fixture
            .read("config/command-line")
            .starts_with("@/proc/self/fd/")
    );
    assert_eq!(fixture.read("config/environment"), "");
    assert_eq!(fixture.read("config/seen.jar"), "imported");
    let log = fixture.log();
    assert!(log.contains("to stderr [redacted]\n"), "{log}");
    assert!(
        log.contains("[main/INFO]: Setting user: Steve [redacted]\n"),
        "{log}"
    );
    assert!(log.ends_with("no line break [redacted]\n"), "{log}");
    assert_eq!(
        fixture.read("logs/latest.log"),
        "(Session ID is [redacted])\n"
    );
    fixture.assert_token_saved_nowhere(&["config/received"]);
    fixture.assert_released();
    let instance = &fixture.plan.instance;
    let manifest =
        minecraft_native::read_manifest(&instance.instance_directory, &instance.instance_id);
    assert!(manifest.unwrap().last_played > 0);
}

/// What Log4j does at midnight, and a user with their logs elsewhere.
#[test]
#[ignore = "requires /dev/fuse, fusermount3 and cc; isolated fixture only"]
fn a_packed_log_loses_the_token_and_an_unchecked_one_is_in_the_result() {
    let mut fixture = Fixture::new(
        r#"
token=$(sed -n '/accessToken/{n;s/"//g;p}' "$ARGUMENT_FILE")
echo "(Session ID is $token)" | gzip > logs/2026-12-27-1.log.gz
sleep 1
"#,
    );
    let elsewhere = fixture.root.path().join("crashes");
    fs::rename(fixture.game().join("crash-reports"), &elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, fixture.game().join("crash-reports")).unwrap();
    fixture.start();
    let finished = fixture.wait("finished");
    let text = Command::new("gzip")
        .arg("-dc")
        .arg(fixture.game().join("logs/2026-12-27-1.log.gz"))
        .output()
        .unwrap();
    assert_eq!(text.stdout, b"(Session ID is [redacted])\n");
    assert!(
        finished.detail.contains("could not check these")
            && finished.detail.contains("crash-reports (it is a link"),
        "{finished:?}"
    );
    fixture.assert_released();
}

#[test]
#[ignore = "requires /dev/fuse, fusermount3 and cc; isolated fixture only"]
fn an_external_instance_plays_in_place_and_keeps_none_of_the_mount_folders() {
    let mut fixture = Fixture::external(
        "cp mods/imported.jar config/seen.jar\nls -d resourcepacks shaderpacks > config/seen\n\
         echo changed > options.txt\nsleep 1\n",
    );
    let sound = fixture.root.path().join("sound");
    fs::write(&sound, "mojang").unwrap();
    fs::create_dir(fixture.game().join("resources")).unwrap();
    fs::write(fixture.game().join("resources/own.ogg"), "own").unwrap();
    fixture.direct().resources = ["own.ogg", "sound/new.ogg"]
        .map(|name| Resource {
            source: sound.clone(),
            name: name.into(),
        })
        .into();
    fixture.start();
    fixture.wait("finished");
    assert_eq!(fixture.read("resources/own.ogg"), "own");
    assert_eq!(fixture.read("resources/sound/new.ogg"), "mojang");
    assert_eq!(fixture.read("config/seen.jar"), "imported");
    assert_eq!(fixture.read("config/seen"), "resourcepacks\nshaderpacks\n");
    assert_eq!(fixture.read("options.txt"), "changed\n");
    fixture.assert_no_folder_left();
}

#[test]
#[ignore = "requires /dev/fuse, fusermount3 and cc; isolated fixture only"]
fn folders_made_for_a_session_are_removed_by_recovery_but_foreign_ones_stay() {
    let mut fixture = Fixture::external("sleep 60\n");
    fixture.start();
    fixture.wait("running");
    let worker = fixture.worker.as_mut().unwrap();
    worker.kill().unwrap();
    worker.wait().unwrap();
    for game in runtime::java_processes(&fixture.game()).unwrap() {
        unsafe { libc::kill(game.pid as i32, libc::SIGKILL) };
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while !runtime::java_processes(&fixture.game()).unwrap().is_empty() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    lgmfs::minecraft::recover(&fixture.plan, &Default::default()).unwrap();
    fixture.assert_no_folder_left();

    // Created by someone else between preparing and starting.
    let mut fixture = Fixture::external("true\n");
    let shaders = fixture.game().join("shaderpacks");
    fs::create_dir(&shaders).unwrap();
    fixture.start();
    let failed = fixture.wait("failed");
    assert!(failed.detail.contains("prepare again"), "{failed:?}");
    assert!(shaders.is_dir());
    assert!(!fixture.game().join("mods").exists());
}

#[test]
#[ignore = "requires /dev/fuse, fusermount3 and cc; isolated fixture only"]
fn java_8_gets_plain_arguments_because_it_has_no_argument_files() {
    let mut fixture = Fixture::new("printf '%s' \"$ARGUMENTS\" > config/received\n");
    fixture.direct().java_major = 8;
    fixture.start();
    fixture.wait("finished");
    assert_eq!(
        fixture.read("config/received"),
        format!("-Dname=a \"quoted\" value\nexample.Main\n--accessToken\n{TOKEN}\n")
    );
    fixture.assert_token_saved_nowhere(&["config/received"]);
}

#[test]
#[ignore = "requires /dev/fuse, fusermount3 and cc; isolated fixture only"]
fn a_crash_keeps_its_exact_exit_code_and_its_reports_without_the_token() {
    let mut fixture = Fixture::new(&format!(
        "echo 'java_command: Main --accessToken {TOKEN} end' > hs_err_pid42.log\n\
         echo 'java_command: Main --accessToken {}' > hs_err_pid43.log\n\
         echo 'crashed with {TOKEN}' > crash-reports/crash-now-client.txt\n\
         echo unrelated > crash-reports/notes.md\nexit 255\n",
        // Java 8 cuts long lines, and with them the token.
        &TOKEN[..20]
    ));
    let old = fixture.game().join("crash-reports/crash-old-client.txt");
    fs::write(&old, "from an earlier session").unwrap();
    fs::File::options()
        .write(true)
        .open(&old)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - Duration::from_secs(60))
        .unwrap();
    fixture.start();
    let finished = fixture.wait("finished");
    assert_eq!(finished.exit_code, Some(255));
    assert_eq!(
        finished.crash_reports,
        [
            "crash-reports/crash-now-client.txt",
            "hs_err_pid42.log",
            "hs_err_pid43.log"
        ]
    );
    assert!(finished.detail.contains("exit code 255"));
    assert_eq!(
        fixture.read("crash-reports/crash-now-client.txt"),
        "crashed with [redacted]\n"
    );
    assert!(fixture.read("hs_err_pid42.log").contains("[redacted] end"));
    assert!(
        fixture
            .read("hs_err_pid43.log")
            .ends_with("--accessToken [redacted]\n")
    );
    fixture.assert_token_saved_nowhere(&["config/game.sh"]);
    fixture.assert_released();
}

#[test]
#[ignore = "requires /dev/fuse, fusermount3 and cc; isolated fixture only"]
fn a_killed_game_reports_the_signal_and_a_helper_cannot_hold_the_session_open() {
    // The helper keeps the game's output open, as a web browser would.
    let mut fixture = Fixture::new("sleep 30 &\nkill -KILL $PPID\n");
    fixture.start();
    let started = Instant::now();
    let finished = fixture.wait("finished");
    assert!(started.elapsed() < Duration::from_secs(15));
    assert_eq!(
        (finished.exit_code, finished.exit_signal),
        (None, Some(libc::SIGKILL))
    );
    fixture.assert_released();
}

#[test]
#[ignore = "requires /dev/fuse, fusermount3 and cc; isolated fixture only"]
fn a_java_that_cannot_start_releases_everything_by_itself() {
    let mut fixture = Fixture::new("");
    fixture.direct().java = "/nonexistent/java".into();
    fixture.start();
    let failed = fixture.wait("failed");
    assert!(failed.detail.contains("Cannot start Java"), "{failed:?}");
    fixture.assert_released();

    // A daemon that died before sending the token.
    let mut fixture = Fixture::new("");
    fixture.start_with("");
    let failed = fixture.wait("failed");
    assert!(failed.detail.contains("not received"), "{failed:?}");
    fixture.assert_released();
}

#[test]
#[ignore = "requires /dev/fuse, fusermount3 and cc; isolated fixture only"]
fn a_dead_worker_leaves_the_game_running_and_recovery_waits_for_it() {
    let mut fixture = Fixture::new("while :; do echo still here || :; sleep 0.1; done\n");
    fixture.start();
    let game = fixture.wait("running").game.unwrap();
    let mut worker = fixture.worker.take().unwrap();
    worker.kill().unwrap();
    worker.wait().unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert!(runtime::alive(&game));
    let error = lgmfs::minecraft::recover(&fixture.plan, &Default::default()).unwrap_err();
    assert!(error.to_string().contains("still running"), "{error:#}");
    let reservations = ReservationStore::open(&fixture.plan.reservation_dir).unwrap();
    assert!(!reservations.list().unwrap().is_empty());
    unsafe {
        libc::kill(game.pid as i32, libc::SIGKILL);
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while runtime::alive(&game) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    lgmfs::minecraft::recover(&fixture.plan, &Default::default()).unwrap();
    fixture.assert_released();
}

/// Nobody knows the token any more then, so it is recognised by where it stands.
#[test]
#[ignore = "requires /dev/fuse, fusermount3 and cc; isolated fixture only"]
fn recovery_removes_the_token_from_reports_written_after_the_worker_died() {
    let mut fixture = Fixture::new(
        r#"
while [ ! -e config/crash ]; do sleep 0.05; done
token=$(printf '%s' "$ARGUMENTS" | sed -n '/accessToken/{n;p}')
echo "java_command: Main --username Steve --accessToken $token --userType msa" > hs_err_pid42.log
echo "Session ID is token:$token:uuid" > logs/latest.log
echo "[--accessToken, $token]" > crash-reports/crash-now-client.txt
printf 'caf\351\naccessToken=%s\n' "$token" > logs/latin1.log
"#,
    );
    fixture.direct().java_major = 8;
    let earlier = fixture.game().join("hs_err_pid1.log");
    fs::write(&earlier, "--accessToken belongs-to-an-earlier-session").unwrap();
    fs::File::options()
        .write(true)
        .open(&earlier)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - Duration::from_secs(60))
        .unwrap();
    fixture.start();
    let game = fixture.wait("running").game.unwrap();
    let mut worker = fixture.worker.take().unwrap();
    worker.kill().unwrap();
    worker.wait().unwrap();
    fs::write(fixture.game().join("config/crash"), "").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while runtime::alive(&game) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(fixture.read("hs_err_pid42.log").contains(TOKEN));

    lgmfs::minecraft::recover(&fixture.plan, &Default::default()).unwrap();
    fixture.assert_token_saved_nowhere(&[]);
    assert_eq!(
        fixture.read("hs_err_pid42.log"),
        "java_command: Main --username Steve --accessToken [redacted] --userType msa\n"
    );
    // The rest of a file in another encoding stays as it was.
    assert_eq!(
        fs::read(fixture.game().join("logs/latin1.log")).unwrap(),
        b"caf\xe9\naccessToken=[redacted]\n"
    );
    assert!(fixture.read("hs_err_pid1.log").contains("earlier-session"));
    fixture.assert_released();
}

#[test]
#[ignore = "requires /dev/fuse, fusermount3 and cc; isolated fixture only"]
fn changed_originals_keep_the_session_for_review_and_the_result_is_still_recorded() {
    let mut fixture = Fixture::new("sleep 3\nexit 7\n");
    // Opened before mounting, so it reaches the files below the projection.
    let below = fs::File::open(fixture.game().join("mods")).unwrap();
    fixture.start();
    fixture.wait("running");
    let hidden = format!(
        "/proc/self/fd/{}/original.jar",
        std::os::fd::AsRawFd::as_raw_fd(&below)
    );
    fs::write(&hidden, "changed behind the session").unwrap();
    let state = fixture.wait("recovery_required");
    assert!(state.detail.contains("files changed"), "{state:?}");
    let deadline = Instant::now() + Duration::from_secs(10);
    while fixture.state().unwrap().exit_code != Some(7) {
        assert!(Instant::now() < deadline, "{:?}", fixture.state());
        std::thread::sleep(Duration::from_millis(50));
    }
    drop(below);
}

#[test]
fn a_direct_plan_needs_an_instance_that_supports_it_and_private_natives() {
    let mut fixture = Fixture::new("");
    fixture.plan.validate().unwrap();
    fixture.direct().natives_directory = "/tmp/shared".into();
    assert!(fixture.plan.validate().is_err());
    let natives = fixture.plan.session_dir.join("natives");
    fixture.direct().natives_directory = natives;
    fixture.plan.launch_mode = LaunchMode::Prism;
    assert!(fixture.plan.validate().is_err());
}
