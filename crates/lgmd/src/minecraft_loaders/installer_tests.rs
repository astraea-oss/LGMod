use crate::{
    minecraft_install::{
        Installed, Installer,
        tests::{VERSION, World, sha1},
    },
    operations::{self, Finished},
};
use anyhow::Result;
use lgm_core::minecraft_instance::{Loader, ModLoader};
use serde_json::{Value, json};
use std::{fs, io::Write, path::PathBuf, time::Duration};

const JAR: &str = "/neoforge/releases/net/neoforged/neoforge/21.1.1/neoforge-21.1.1-installer.jar";
const SPLIT: &str = "example/split/1/split-1.zip";
const PATCHED: &str = "example/client/1/client-1.jar";
/// Every step adds a line, so tests can count them.
const SPLIT_STEP: &str = "echo split >> \"$2\"; printf split > \"$1\"";
const PATCH_STEP: &str = "echo patch >> \"$3\"; grep -q split \"$1\" && cat \"$4\" > \"$2\"";

pub(crate) fn jar(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, body) in entries {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(body).unwrap();
    }
    zip.finish().unwrap().into_inner()
}
pub(crate) fn neoforge() -> ModLoader {
    ModLoader {
        kind: Loader::NeoForge,
        version: "21.1.1".into(),
    }
}

/// An installer with two client steps: the first publishes the hash of its
/// result, the second does not.
pub(crate) struct Fixture {
    pub world: World,
    steps: PathBuf,
}
impl Fixture {
    pub fn new() -> Self {
        let world = World::new();
        world.publish(|version| {
            version["downloads"]["client_mappings"] = world.file("/mappings", "names");
        });
        let steps = world.temp.path().join("steps");
        let fixture = Self { world, steps };
        fixture.publish(SPLIT_STEP, PATCH_STEP, |_, _| {});
        fixture
    }
    fn publish(&self, split: &str, patch: &str, change: impl FnOnce(&mut Value, &mut Value)) {
        let mut tool = self.world.file(
            "/tool.jar",
            jar(&[("META-INF/MANIFEST.MF", b"Main-Class: example.Tool\n")]),
        );
        tool["path"] = json!("example/tool/1/tool-1.jar");
        let steps = self.steps.to_str().unwrap();
        let mut profile = json!({
            "spec": 1, "minecraft": VERSION, "json": "/version.json",
            "data": {
                "SPLIT": {"client": "[example:split:1@zip]", "server": ""},
                "SPLIT_SHA": {"client": format!("'{}'", sha1(b"split")), "server": ""},
                "NAMES": {"client": "[example:names:1@txt]", "server": ""},
                "PATCHED": {"client": "[example:client:1]", "server": ""},
                "PATCH": {"client": "/data/client.lzma", "server": ""},
                "STEPS": {"client": format!("'{steps}'"), "server": ""},
                "SPLIT_STEP": {"client": "/data/split.sh", "server": ""},
                "PATCH_STEP": {"client": "/data/patch.sh", "server": ""}
            },
            "libraries": [{"name": "example:tool:1", "downloads": {"artifact": tool}}],
            "processors": [
                {"sides": ["server"], "jar": "example:none:1", "args": ["{NOTHING}"]},
                {"jar": "example:tool:1", "args": ["{SPLIT_STEP}", "{SPLIT}", "{STEPS}"],
                 "outputs": {"{SPLIT}": "{SPLIT_SHA}"}},
                {"jar": "example:tool:1", "args": ["--task", "DOWNLOAD_MOJMAPS",
                    "--version", VERSION, "--side", "{SIDE}", "--output", "{NAMES}"]},
                {"sides": ["client"], "jar": "example:tool:1", "classpath": ["example:tool:1"],
                 "args": ["{PATCH_STEP}", "{SPLIT}", "{PATCHED}", "{STEPS}", "{PATCH}"]}
            ]
        });
        let mut version = json!({
            "id": "neoforge-21.1.1", "inheritsFrom": VERSION, "mainClass": "example.Loader",
            "libraries": [{"name": "example:universal:1", "downloads": {"artifact": {
                "path": "example/universal/1/universal-1.jar", "url": "",
                "sha1": sha1(&jar(&[("universal", b"")]))}}}],
            "arguments": {"jvm": ["-DlibraryDirectory=${library_directory}"]}
        });
        change(&mut profile, &mut version);
        self.world.file(
            JAR,
            jar(&[
                ("install_profile.json", profile.to_string().as_bytes()),
                ("version.json", version.to_string().as_bytes()),
                ("data/client.lzma", &jar(&[("patched", b"")])),
                ("data/split.sh", split.as_bytes()),
                ("data/patch.sh", patch.as_bytes()),
                (
                    "maven/example/universal/1/universal-1.jar",
                    &jar(&[("universal", b"")]),
                ),
            ]),
        );
    }
    async fn install(&self) -> Result<Installed> {
        self.world
            .installer()
            .install(VERSION, Some(&neoforge()), None, self.world.temp.path())
            .await
    }
    async fn failure(&self) -> String {
        let error = format!("{:#}", self.install().await.err().unwrap());
        assert!(!self.library(PATCHED).exists());
        assert_eq!(self.world.unfinished(), 0);
        error
    }
    fn library(&self, path: &str) -> PathBuf {
        self.world.cache().libraries().join(path)
    }
    fn steps(&self) -> String {
        fs::read_to_string(&self.steps).unwrap_or_default()
    }
    /// As if the installer had never run, but its results were still there.
    fn forget(&self) {
        let path = self.library(JAR.strip_prefix("/neoforge/releases/").unwrap());
        fs::remove_file(format!("{}.files.json", path.display())).unwrap();
    }
}

#[tokio::test]
async fn steps_run_once_and_their_results_are_shared() {
    let fixture = Fixture::new();
    let installed = fixture.install().await.unwrap();
    let needs = crate::minecraft_install::requirements(&installed.profile, false).unwrap();
    assert_eq!(needs.main_class, "example.Loader");
    // Minecraft's identity stays, because Forge's bootstrap looks for its jar.
    assert_eq!(needs.id, VERSION);
    assert_eq!(fixture.steps(), "split\npatch\n");
    let patched = jar(&[("patched", b"")]);
    assert_eq!(fs::read(fixture.library(PATCHED)).unwrap(), patched);
    assert_eq!(
        fs::read_to_string(fixture.library("example/names/1/names-1.txt")).unwrap(),
        "names"
    );
    assert_eq!(fixture.world.unfinished(), 0);
    let requests = fixture.world.server.requests().len();
    fixture.install().await.unwrap();
    assert_eq!(fixture.steps(), "split\npatch\n");
    assert_eq!(fixture.world.server.requests().len(), requests);

    // A damaged result is built again. The good one with a published hash is not.
    fs::write(fixture.library(PATCHED), "damaged").unwrap();
    fixture.install().await.unwrap();
    assert_eq!(fixture.steps(), "split\npatch\npatch\n");
    assert_eq!(fs::read(fixture.library(PATCHED)).unwrap(), patched);
    fs::write(fixture.library(SPLIT), "damaged").unwrap();
    fixture.install().await.unwrap();
    assert_eq!(fixture.steps(), "split\npatch\npatch\nsplit\npatch\n");
    assert_eq!(fs::read(fixture.library(SPLIT)).unwrap(), b"split");
}

#[tokio::test]
async fn a_good_result_another_version_may_be_using_is_not_replaced() {
    let fixture = Fixture::new();
    fixture.install().await.unwrap();
    let first = fs::read(fixture.library(PATCHED)).unwrap();
    fixture.forget();
    let other = jar(&[("other", b"")]);
    let other_file = fixture.world.temp.path().join("other.jar");
    fs::write(&other_file, &other).unwrap();
    // The installer is only downloaded again when its file is gone.
    fs::remove_file(fixture.library(JAR.strip_prefix("/neoforge/releases/").unwrap())).unwrap();
    let step = format!("cat '{}' > \"$2\"", other_file.display());
    fixture.publish(SPLIT_STEP, &step, |_, _| {});
    fixture.install().await.unwrap();
    assert_eq!(fs::read(fixture.library(PATCHED)).unwrap(), first);
}

#[tokio::test]
async fn a_failed_step_is_explained_and_leaves_nothing_behind() {
    let fixture = Fixture::new();
    let clear = || {
        let _ = fs::remove_file(fixture.library(JAR.strip_prefix("/neoforge/releases/").unwrap()));
    };
    let patch = "echo partial > \"$2\"; echo 'java.io.IOException: No space left' >&2; echo '    at a.B.c(B.java:1)' >&2; exit 1";
    fixture.publish(SPLIT_STEP, patch, |_, _| {});
    let error = fixture.failure().await;
    for expected in [
        "NeoForge's installer failed in step 3 of 3 (tool): exit code 1",
        "No space left",
        "neoforge-21.1.1-installer.jar.log",
    ] {
        assert!(error.contains(expected), "{expected}: {error}");
    }
    assert!(!error.contains("a.B.c"), "{error}");
    // The installer promises a hash for this one.
    clear();
    fixture.publish("printf other > \"$1\"", PATCH_STEP, |_, _| {});
    let error = fixture.failure().await;
    assert!(
        error.contains("step 1 of 3") && error.contains("published checksum"),
        "{error}"
    );
    // For the others, success alone is not enough.
    for (step, reason) in [
        ("exit 0", "without creating"),
        ("echo partial > \"$2\"", "unreadable"),
    ] {
        clear();
        fixture.publish(SPLIT_STEP, step, |_, _| {});
        let error = fixture.failure().await;
        assert!(error.contains(reason), "{reason}: {error}");
    }
    clear();
    fixture.publish(SPLIT_STEP, PATCH_STEP, |_, version| {
        version["libraries"][0]["downloads"]["artifact"]["sha1"] = json!(sha1(b"else"));
    });
    let error = fixture.failure().await;
    assert!(error.contains("universal-1.jar"), "{error}");
    clear();
    fixture.publish(SPLIT_STEP, PATCH_STEP, |profile, _| {
        profile["minecraft"] = json!("1.21.4");
    });
    let error = fixture.failure().await;
    assert!(error.contains("made for Minecraft 1.21.4"), "{error}");
}

#[tokio::test]
async fn an_installer_without_steps_never_starts_java() {
    let fixture = Fixture::new();
    fixture.publish("exit 1", "exit 1", |profile, _| {
        profile["processors"] = json!([]);
    });
    fixture.install().await.unwrap();
    assert!(
        fixture
            .library("example/universal/1/universal-1.jar")
            .exists()
    );
}

#[tokio::test]
async fn cancelling_ends_a_running_step() {
    let fixture = Fixture::new();
    fixture.publish(
        SPLIT_STEP,
        "echo patch >> \"$3\"; echo $$ > \"$3.pid\"; sleep 60",
        |_, _| {},
    );
    let database = fixture.world.service.database.clone();
    let (paths, upstream) = (
        fixture.world.service.paths.clone(),
        fixture.world.upstream(),
    );
    let operation = operations::start(database.clone(), "fixture", "lgmod:x", {
        let database = database.clone();
        move |handle| async move {
            Installer::new(paths, database, upstream, handle)?
                .install(VERSION, Some(&neoforge()), None, "/nonexistent".as_ref())
                .await?;
            Ok(Finished {
                result_id: String::new(),
                message: String::new(),
            })
        }
    })
    .unwrap();
    let state = || database.get_operation(&operation.id).unwrap().unwrap();
    let pid = fixture.steps.with_file_name("steps.pid");
    for _ in 0..1500 {
        if fs::read_to_string(&pid).is_ok_and(|text| text.ends_with('\n')) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(state().message.contains("step 3 of 3"), "{:?}", state());
    database.request_operation_cancel(&operation.id).unwrap();
    for _ in 0..250 {
        if state().state == "cancelled" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(state().state, "cancelled");
    let pid = fs::read_to_string(&pid).unwrap();
    assert!(!PathBuf::from("/proc").join(pid.trim()).exists());
    assert_eq!(fixture.world.unfinished(), 0);
    assert!(!fixture.library(PATCHED).exists());
}
