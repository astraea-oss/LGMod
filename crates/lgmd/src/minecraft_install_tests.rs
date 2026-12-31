use super::*;
use crate::{
    DaemonService,
    download::tests::{Reply, Server},
    minecraft_workspace::tests::setup,
    operations::{self, Finished},
};
use serde_json::{Value, json};
use sha2::Sha256;
use std::{io::Write, process::Command};

pub(crate) const VERSION: &str = "1.21.1";
/// A Java no computer has, so that it always has to be downloaded.
const JAVA_MAJOR: u32 = 99;
const ASSET: &str = "pretend sound";

/// Runs a script in place of the game, under the name `java`.
const JAVA: &str = r#"
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <sys/wait.h>
int main(int count, char **arguments) {
    /* A step of an installer: java -D.. -cp <jars> <main class> <arguments>.
       The arguments start with a script. */
    if (count > 5 && !strcmp(arguments[2], "-cp")) {
        setenv("CLASS_PATH", arguments[3], 1);
        setenv("MAIN_CLASS", arguments[4], 1);
        arguments[4] = "sh";
        return execv("/bin/sh", arguments + 4);
    }
    signal(SIGPIPE, SIG_IGN);
    if (count < 2 || arguments[1][0] != '@') { /* Asked for its version. */
        fputs("    java.version = 99.0.1\n", stderr);
        return 0;
    }
    setenv("ARGUMENT_FILE", arguments[1] + 1, 1);
    int status = system("exec /bin/sh ./config/game.sh");
    return WIFEXITED(status) ? WEXITSTATUS(status) : 99;
}
"#;

pub(crate) fn sha1(bytes: &[u8]) -> String {
    format!("{:x}", Sha1::digest(bytes))
}
pub(crate) fn jar(content: &str) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file("content", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(content.as_bytes()).unwrap();
    zip.finish().unwrap().into_inner()
}

/// A daemon with a server standing in for Mojang and Adoptium.
pub(crate) struct World {
    pub service: DaemonService,
    pub server: Server,
    pub temp: tempfile::TempDir,
}
impl World {
    pub fn new() -> Self {
        let (temp, paths, database, _) = setup();
        let world = Self {
            service: DaemonService::fixture(paths, database),
            server: Server::start(),
            temp,
        };
        world.publish(|_| {});
        world
    }
    /// Serves `body` and describes it as Mojang's metadata does.
    pub fn file(&self, path: &str, body: impl Into<Vec<u8>>) -> Value {
        let body = body.into();
        let (sha1, size) = (sha1(&body), body.len());
        let url = self.server.reply(path, Reply::ok(body));
        json!({"url": url, "sha1": sha1, "size": size})
    }
    pub fn publish(&self, change: impl FnOnce(&mut Value)) {
        self.publish_version(VERSION, change);
    }
    pub fn publish_version(&self, id: &str, change: impl FnOnce(&mut Value)) {
        let asset = sha1(ASSET.as_bytes());
        self.file(&format!("/assets/{}/{asset}", &asset[..2]), ASSET);
        let entry = json!({"hash": asset, "size": ASSET.len()});
        let mut index = self.file(
            "/index.json",
            json!({"objects": {"a/one.ogg": entry, "b/two.ogg": entry}}).to_string(),
        );
        index["id"] = json!("17");
        let mut library = self.file("/library.jar", jar("library"));
        library["path"] = json!("example/library/1/library-1.jar");
        let mut logging = self.file("/log.xml", "<Configuration/>");
        logging["id"] = json!("client.xml");
        let mut version = json!({
            "id": id, "type": "release", "mainClass": "example.Main",
            "javaVersion": {"majorVersion": JAVA_MAJOR},
            "assetIndex": index,
            "downloads": {"client": self.file("/client.jar", jar("client"))},
            "logging": {"client": {"argument": "-Dlog=${path}", "file": logging}},
            "libraries": [{"name": "example:library:1", "downloads": {"artifact": library}}],
            "arguments": {
                "jvm": ["-cp", "${classpath}"],
                "game": ["--gameDir", "${game_directory}", "--accessToken", "${auth_access_token}"]
            }
        });
        change(&mut version);
        let version = self.file("/version.json", version.to_string());
        let catalog = json!({"versions": [{"id": id, "type": "release",
            "url": version["url"], "sha1": version["sha1"]}]});
        fs::write(
            minecraft_versions::catalog_file(&self.service.paths),
            catalog.to_string(),
        )
        .unwrap();
        self.publish_java();
    }
    fn publish_java(&self) {
        let work = tempfile::tempdir().unwrap();
        let home = work.path().join("jdk-99-jre");
        fs::create_dir_all(home.join("bin")).unwrap();
        fs::create_dir_all(home.join("lib")).unwrap();
        fs::write(home.join("lib/libawt_xawt.so"), "").unwrap();
        fs::write(home.join("release"), "JAVA_VERSION=\"99.0.1\"\n").unwrap();
        fs::write(work.path().join("java.c"), JAVA).unwrap();
        let run = |command: &mut Command| {
            assert!(command.current_dir(work.path()).status().unwrap().success());
        };
        run(Command::new("cc").args(["java.c", "-o", "jdk-99-jre/bin/java"]));
        run(Command::new("tar").args(["-czf", "java.tar.gz", "jdk-99-jre"]));
        let archive = fs::read(work.path().join("java.tar.gz")).unwrap();
        let checksum = format!("{:x}", Sha256::digest(&archive));
        let size = archive.len();
        let link = self.server.reply("/java.tar.gz", Reply::ok(archive));
        let answer = json!([{"binary": {"architecture": "x64", "image_type": "jre", "os": "linux",
            "package": {"checksum": checksum, "link": link, "size": size}},
            "release_name": "jdk-99.0.1+1", "version": {"major": JAVA_MAJOR}}]);
        self.server.reply(
            &format!("/v3/assets/latest/{JAVA_MAJOR}/hotspot?architecture=x64&os=linux&image_type=jre&vendor=eclipse"),
            Reply::ok(answer.to_string()),
        );
    }
    pub fn upstream(&self) -> Upstream {
        Upstream {
            client: Client::loopback(),
            // Reading the saved list must be enough.
            versions: Api::at("http://127.0.0.1:1/").unwrap(),
            assets: format!("{}/assets", self.server.endpoint),
            java: Adoptium::loopback(&self.server.endpoint),
            loaders: minecraft_loaders::Servers::loopback(&self.server.endpoint),
        }
    }
    pub fn installer(&self) -> Installer {
        let owner = format!("lgmod:fixture-{}", Uuid::new_v4());
        Installer::new(
            self.service.paths.clone(),
            self.service.database.clone(),
            self.upstream(),
            Handle::fixture(self.service.database.clone(), &owner),
        )
        .unwrap()
    }
    async fn install(&self) -> Result<Installed> {
        self.installer()
            .install(VERSION, None, None, &self.temp.path().join("game"))
            .await
    }
    pub fn cache(&self) -> Cache {
        Cache::open(&self.service.paths.data_dir).unwrap()
    }
    pub fn unfinished(&self) -> usize {
        fs::read_dir(self.cache().downloads()).unwrap().count()
    }
}

#[tokio::test]
async fn everything_is_installed_once_verified_and_shared() {
    let world = World::new();
    let installed = world.install().await.unwrap();
    assert_eq!(installed.java.major, JAVA_MAJOR);
    let cache = world.cache();
    let library = cache.libraries().join("example/library/1/library-1.jar");
    assert_eq!(fs::read(&library).unwrap(), jar("library"));
    let asset = cache.asset(&sha1(ASSET.as_bytes()));
    assert_eq!(fs::read(&asset).unwrap(), ASSET.as_bytes());
    let requests = world.server.requests();
    assert_eq!(
        requests.iter().filter(|p| p.contains("/assets/")).count(),
        // Two names, one file, besides the Java lookup.
        2
    );

    // Another instance, or the next launch.
    world.install().await.unwrap();
    assert_eq!(world.server.requests().len(), requests.len());

    // Damage that keeps the size, and a lost asset.
    let mut damaged = fs::read(&library).unwrap();
    damaged[40] ^= 1;
    fs::write(&library, damaged).unwrap();
    fs::remove_file(&asset).unwrap();
    world.install().await.unwrap();
    assert_eq!(world.server.requests().len(), requests.len() + 2);
    assert_eq!(fs::read(&library).unwrap(), jar("library"));
    assert_eq!(world.unfinished(), 0);
}

#[tokio::test]
async fn the_game_gets_a_log_configuration_that_leaves_out_credentials() {
    const MOJANGS: &str = include_str!("../../lgm-core/tests/fixtures/minecraft/client-1.21.2.xml");
    let world = World::new();
    world.publish(|version| {
        let mut logging = world.file("/log.xml", MOJANGS);
        logging["id"] = json!("client.xml");
        version["logging"]["client"]["file"] = logging;
    });
    for _ in 0..2 {
        let installed = world.install().await.unwrap();
        let path = installed.log_configuration.unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("%replace{"), "{text}");
        // Mojang's own stays as it was published.
        let original = world.cache().log_configuration("client.xml");
        assert_eq!(fs::read_to_string(original).unwrap(), MOJANGS);
        fs::write(path, "changed").unwrap();
    }
}

#[tokio::test]
async fn an_installed_version_starts_without_a_connection() {
    let world = World::new();
    world.install().await.unwrap();
    let mut installer = world.installer();
    // Nothing answers any more, not even the saved version list.
    fs::remove_file(minecraft_versions::catalog_file(&world.service.paths)).unwrap();
    installer.upstream.client = Client::new(&[]).unwrap();
    installer
        .install(VERSION, None, None, world.temp.path())
        .await
        .unwrap();
    let error = installer
        .install("1.0", None, None, world.temp.path())
        .await
        .err()
        .unwrap();
    assert!(format!("{error:#}").contains("version list"), "{error:#}");
}

#[tokio::test]
async fn saved_metadata_is_only_used_when_it_was_verified() {
    let world = World::new();
    world.install().await.unwrap();
    let saved = world.cache().version(VERSION);
    let original = fs::read_to_string(&saved).unwrap();
    let altered = original.replace("example.Main", "example.Evil");
    world
        .server
        .reply("/version.json", Reply::ok("not the same"));

    // Mojang's hash is known, but the file cannot be downloaded again.
    fs::write(&saved, &altered).unwrap();
    let error = world.install().await.err().unwrap();
    assert!(
        format!("{error:#}").contains("published checksum"),
        "{error:#}"
    );

    // Nothing answers, and the version list is gone.
    let offline = async || {
        let mut installer = world.installer();
        installer.upstream.client = Client::new(&[]).unwrap();
        let game = world.temp.path().join("game");
        installer.install(VERSION, None, None, &game).await
    };
    fs::remove_file(minecraft_versions::catalog_file(&world.service.paths)).unwrap();
    assert!(offline().await.is_err());
    fs::write(&saved, &original).unwrap();
    offline().await.unwrap();
    // Saved by something that did not record what it verified.
    fs::remove_file(remembered(&saved)).unwrap();
    assert!(offline().await.is_err());
}

#[tokio::test]
async fn a_file_that_does_not_match_never_reaches_the_cache() {
    let world = World::new();
    world
        .server
        .reply("/library.jar", Reply::ok(jar("LIBRARY")));
    let error = format!("{:#}", world.install().await.err().unwrap());
    assert!(
        error.contains("library-1.jar") && error.contains("published checksum"),
        "{error}"
    );
    let library = world
        .cache()
        .libraries()
        .join("example/library/1/library-1.jar");
    assert!(!library.exists());
    assert_eq!(world.unfinished(), 0);
}

#[tokio::test]
async fn cancelling_stops_a_stalled_download_and_leaves_nothing_unfinished() {
    let world = World::new();
    let mut stalled = Reply::ok(jar("client")[..20].to_vec());
    stalled.stall = true;
    world.server.reply("/client.jar", stalled);
    let database = world.service.database.clone();
    let (paths, upstream) = (world.service.paths.clone(), world.upstream());
    let operation = operations::start(database.clone(), "fixture", "lgmod:x", {
        let database = database.clone();
        move |handle| async move {
            Installer::new(paths, database, upstream, handle)?
                .install(VERSION, None, None, Path::new("/nonexistent"))
                .await?;
            Ok(Finished {
                result_id: String::new(),
                message: String::new(),
            })
        }
    })
    .unwrap();
    let state = || database.get_operation(&operation.id).unwrap().unwrap();
    let wait = |wanted: &'static str| {
        let state = &state;
        async move {
            for _ in 0..500 {
                if state().state == wanted || state().message.contains(wanted) {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            panic!("{wanted}: {:?}", state());
        }
    };
    wait("Downloading Minecraft 1.21.1").await;
    while world.unfinished() == 0 {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    database.request_operation_cancel(&operation.id).unwrap();
    wait("cancelled").await;
    assert_eq!(world.unfinished(), 0);
}

fn unlisted(world: &World, urls: &[&str]) -> File {
    File {
        target: world.cache().libraries().join("loader/loader-1.jar"),
        urls: urls
            .iter()
            .map(|path| format!("{}{path}", world.server.endpoint))
            .collect(),
        sha1: None,
        size: None,
        check: Check::Contents,
    }
}

#[tokio::test]
async fn a_library_without_a_listed_hash_uses_the_repositorys_or_remembers_its_own() {
    let world = World::new();
    let mut installer = world.installer();
    let file = unlisted(&world, &["/loader.jar"]);
    world.server.reply("/loader.jar", Reply::ok(jar("loader")));
    world.server.reply(
        "/loader.jar.sha1",
        Reply::ok(format!("{}  loader.jar", sha1(b"something else"))),
    );
    let error = installer.files(vec![file.clone()], "").await.unwrap_err();
    assert!(format!("{error:#}").contains("published checksum"));

    // An unavailable checksum is not the same as an absent one.
    let mut unavailable = Reply::ok("");
    unavailable.status = 503;
    world.server.reply("/loader.jar.sha1", unavailable);
    assert!(installer.files(vec![file.clone()], "").await.is_err());
    assert!(!file.target.exists());

    let mut absent = Reply::ok("");
    absent.status = 404;
    world.server.reply("/loader.jar.sha1", absent);
    installer.files(vec![file.clone()], "").await.unwrap();
    let requests = world.server.requests().len();
    installer.files(vec![file.clone()], "").await.unwrap();
    assert_eq!(world.server.requests().len(), requests);
    fs::write(&file.target, jar("tamper")).unwrap();
    installer.files(vec![file.clone()], "").await.unwrap();
    assert_eq!(fs::read(&file.target).unwrap(), jar("loader"));

    // With nothing to compare to, it has to be a jar at least.
    world.server.reply("/loader.jar", Reply::ok("<html>"));
    fs::remove_file(&file.target).unwrap();
    let error = installer.files(vec![file], "").await.unwrap_err();
    assert!(format!("{error:#}").contains("readable jar"));
    assert_eq!(world.unfinished(), 0);
}

#[tokio::test]
async fn a_second_address_is_used_and_a_file_without_any_is_explained() {
    let world = World::new();
    let mut installer = world.installer();
    world.server.reply("/mirror.jar", Reply::ok(jar("loader")));
    let mut file = unlisted(&world, &["/missing.jar", "/mirror.jar"]);
    file.sha1 = Some(sha1(&jar("loader")));
    installer.files(vec![file.clone()], "").await.unwrap();
    assert!(file.target.exists());

    let mut produced = unlisted(&world, &[]);
    produced.target.set_file_name("produced.jar");
    let error = installer
        .files(vec![produced.clone()], "")
        .await
        .unwrap_err();
    assert!(error.to_string().contains("installer"), "{error:#}");
    // Once an installer has produced it, and its hash is remembered, it counts.
    fs::write(&produced.target, "made here").unwrap();
    remember(&produced.target, &sha1(b"made here")).unwrap();
    installer.files(vec![produced], "").await.unwrap();
}

#[tokio::test]
async fn very_old_versions_find_their_assets_in_the_game_folder() {
    let world = World::new();
    world.publish(|version| {
        let entry = json!({"hash": sha1(ASSET.as_bytes()), "size": ASSET.len()});
        let mut index = world.file(
            "/old.json",
            json!({"objects": {"sound/one.ogg": entry}, "map_to_resources": true}).to_string(),
        );
        index["id"] = json!("pre-1.6");
        version["assetIndex"] = index;
    });
    let installed = world.install().await.unwrap();
    let game = world.temp.path().join("game");
    assert_eq!(installed.named_assets, game.join("resources"));
    // Only the session adds them, once nobody else can change the instance.
    assert!(!game.exists());
    let [resource] = &installed.resources[..] else {
        panic!("{:?}", installed.resources)
    };
    assert_eq!(resource.name, "sound/one.ogg");
    assert_eq!(fs::read(&resource.source).unwrap(), ASSET.as_bytes());
}
