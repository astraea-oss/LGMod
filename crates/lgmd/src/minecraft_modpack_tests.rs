use super::*;
use crate::{
    download::tests::{Reply, Server},
    minecraft_workspace::{
        execute,
        tests::{setup, write_jar},
    },
};
use serde_json::{Value, json};
use sha1::Digest;
use std::io::Write;

const KEY: &str = "$2a$10$abcdefghijklmnopqrstuv";

struct Fixture {
    temp: tempfile::TempDir,
    paths: Arc<AppPaths>,
    database: Arc<Database>,
    server: Server,
}
impl Fixture {
    fn new() -> Self {
        let (temp, paths, database, _) = setup();
        minecraft_versions::tests::seed(&paths);
        Self {
            temp,
            paths: Arc::new(paths),
            database: Arc::new(database),
            server: Server::start(),
        }
    }
    fn jar(&self, id: &str) -> Vec<u8> {
        let path = self.temp.path().join(format!("{id}.jar"));
        write_jar(&path, id, json!({}));
        fs::read(path).unwrap()
    }
    fn zip(&self, name: &str, entries: &[(&str, &[u8])]) -> PathBuf {
        let path = self.temp.path().join(name);
        let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
        for (name, content) in entries {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(content).unwrap();
        }
        zip.finish().unwrap();
        path
    }
    fn start(&self, pack: &Path, key: Option<&str>, skip: &[&str]) -> Result<StoredOperation> {
        let sources = Sources {
            files: Client::loopback(),
            curseforge_files: Client::loopback(),
            versions: minecraft_versions::Api::at("http://127.0.0.1:1/").unwrap(),
            modrinth: modrinth::Api::at(&self.server.endpoint).unwrap(),
            curseforge: curseforge::Api::loopback(&self.server.endpoint),
        };
        let keys = curseforge::Keys::fixture(self.database.clone(), &self.paths.data_dir, key);
        start(
            self.paths.clone(),
            self.database.clone(),
            Arc::new(keys),
            sources,
            proto::StartMinecraftModpackImportRequest {
                path: pack.display().to_string(),
                name: String::new(),
                skip_files: skip.iter().map(|&path| path.into()).collect(),
            },
        )
    }
    async fn finished(&self, id: &str) -> StoredOperation {
        loop {
            let operation = self.database.get_operation(id).unwrap().unwrap();
            if !matches!(operation.state.as_str(), "queued" | "running") {
                return operation;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }
    async fn import(&self, pack: &Path, key: Option<&str>, skip: &[&str]) -> StoredOperation {
        self.finished(&self.start(pack, key, skip).unwrap().id)
            .await
    }
    /// The new instance's folder and what its page shows.
    fn act(&self, game_id: &str, action: &str, path: &str, mod_id: &str) -> Result<Value> {
        let json = execute(
            &self.paths,
            &self.database,
            proto::MinecraftWorkspaceRequest {
                game_id: game_id.into(),
                action: action.into(),
                path: path.into(),
                mod_id: mod_id.into(),
                ..Default::default()
            },
        )?;
        Ok(serde_json::from_str(&json)?)
    }
    fn game(&self, operation: &StoredOperation) -> PathBuf {
        let id = operation
            .result_id
            .as_deref()
            .unwrap()
            .strip_prefix("minecraft:")
            .unwrap();
        self.instances().join(id).join("minecraft")
    }
    fn instances(&self) -> PathBuf {
        minecraft_native::instances_directory(&self.paths.data_dir)
    }
    fn assert_nothing_left(&self) {
        let instances = fs::read_dir(self.instances()).map_or(0, Iterator::count);
        let downloads = Cache::open(&self.paths.data_dir).unwrap().downloads();
        assert_eq!(
            (instances, fs::read_dir(downloads).unwrap().count()),
            (0, 0)
        );
    }

    /// One file of an .mrpack, offered by the fixture server.
    fn listed(&self, path: &str, content: &[u8]) -> Value {
        let url = self
            .server
            .reply(&format!("/{}", path.replace(' ', "_")), Reply::ok(content));
        json!({"path": path, "hashes": {"sha1": sha1(content), "sha512": sha512(content)},
            "downloads": [url], "fileSize": content.len()})
    }
    fn mrpack(&self, files: &[Value], overrides: &[(&str, &[u8])]) -> PathBuf {
        let index =
            json!({"formatVersion": 1, "game": "minecraft", "versionId": "1.0", "name": "Pack",
            "files": files, "dependencies": {"minecraft": "1.21.1", "fabric-loader": "0.16.0"}})
            .to_string();
        let mut entries = vec![("modrinth.index.json", index.as_bytes())];
        entries.extend_from_slice(overrides);
        self.zip("pack.mrpack", &entries)
    }
    fn curseforge(&self, files: &[Value]) -> PathBuf {
        let manifest = json!({"minecraft": {"version": "1.21.1", "modLoaders": [{"id": "fabric-0.16.0", "primary": true}]},
            "manifestType": "minecraftModpack", "manifestVersion": 1, "name": "Pack", "version": "2",
            "files": files, "overrides": "overrides"})
        .to_string();
        self.zip(
            "pack.zip",
            &[
                ("manifest.json", manifest.as_bytes()),
                (
                    "modlist.html",
                    br#"<ul><li><a href="https://www.curseforge.com/minecraft/mc-mods/a">Mod A (by x)</a></li></ul>"#,
                ),
                ("overrides/config/a.toml", b"a"),
            ],
        )
    }
}
fn sha1(content: &[u8]) -> String {
    format!("{:x}", sha1::Sha1::digest(content))
}
fn sha512(content: &[u8]) -> String {
    format!("{:x}", sha2::Sha512::digest(content))
}
fn managed(snapshot: &Value) -> Vec<(String, String, bool)> {
    let text = |value: &Value| value.as_str().unwrap().to_owned();
    let mut all: Vec<_> = snapshot["managedMods"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| (text(&m["kind"]), text(&m["filename"]), m["enabled"] == true))
        .collect();
    all.sort();
    all
}

#[tokio::test]
async fn a_modrinth_pack_becomes_an_instance_that_is_ready_to_play() {
    let fixture = Fixture::new();
    let mut optional = fixture.listed("mods/optional.jar", &fixture.jar("optional"));
    optional["env"] = json!({"client": "optional", "server": "unsupported"});
    let mut kept = fixture.listed("mods/kept.jar", &fixture.jar("kept"));
    kept["env"] = json!({"client": "optional"});
    let resources = fs::read(fixture.zip("resources", &[("pack.mcmeta", b"{}")])).unwrap();
    let pack = fixture.mrpack(
        &[
            fixture.listed("mods/plain.jar", &fixture.jar("plain")),
            optional,
            kept,
            fixture.listed("resourcepacks/Pretty Pack.zip", &resources),
            fixture.listed("config/from-list.json", b"{}"),
            fixture.listed("mods/own.jar", &fixture.jar("replaced")),
            fixture.listed("shaderpacks/unusual.zip", &fixture.jar("no-shader")),
        ],
        &[
            ("overrides/mods/own.jar", &fixture.jar("own")),
            ("overrides/config/deep/a.toml", b"a"),
        ],
    );
    let done = fixture.import(&pack, None, &["mods/optional.jar"]).await;
    assert_eq!(done.state, "succeeded", "{}", done.message);
    let game = fixture.game(&done);
    assert_eq!(fs::read(game.join("config/deep/a.toml")).unwrap(), b"a");
    assert_eq!(fs::read(game.join("config/from-list.json")).unwrap(), b"{}");
    assert!(game.join("shaderpacks/unusual.zip").is_file());
    let snapshot = fixture
        .act(done.result_id.as_deref().unwrap(), "inspect", "", "")
        .unwrap();
    let entry = |kind: &str, name: &str| (kind.to_owned(), name.to_owned(), true);
    assert_eq!(
        managed(&snapshot),
        [
            entry("mods", "kept.jar"),
            entry("mods", "plain.jar"),
            entry("resourcepacks", "Pretty Pack.zip")
        ]
    );
    let own = &snapshot["inventory"]["jars"][0];
    assert_eq!(
        (&own["filename"], &own["mods"][0]["id"]),
        (&json!("own.jar"), &json!("own"))
    );
    let ready = fixture
        .act(done.result_id.as_deref().unwrap(), "prepare", "", "")
        .unwrap();
    assert_eq!(
        (&ready["prepared"], &ready["launcher"]),
        (&json!(true), &json!("direct"))
    );
    let downloads = Cache::open(&fixture.paths.data_dir).unwrap().downloads();
    assert_eq!(fs::read_dir(downloads).unwrap().count(), 0);
}

#[tokio::test]
async fn a_pack_that_cannot_be_completed_leaves_nothing() {
    let fixture = Fixture::new();
    let mut changed = fixture.listed("mods/changed.jar", &fixture.jar("changed"));
    changed["hashes"]["sha512"] = json!("0".repeat(128));
    let mut elsewhere = fixture.listed("mods/elsewhere.jar", &fixture.jar("elsewhere"));
    elsewhere["downloads"] = json!(["https://example.org/elsewhere.jar"]);
    let good = fixture.listed("mods/good.jar", &fixture.jar("good"));
    for (file, reason) in [
        (changed, "mods/changed.jar"),
        (elsewhere, "server that modpacks may not use"),
    ] {
        let pack = fixture.mrpack(&[good.clone(), file], &[]);
        let failed = fixture.import(&pack, None, &[]).await;
        assert_eq!(failed.state, "failed");
        assert!(failed.message.contains(reason), "{}", failed.message);
        fixture.assert_nothing_left();
    }
    let pack = fixture.mrpack(&[good], &[]);
    let failed = fixture.import(&pack, None, &["mods/good.jar"]).await;
    assert!(failed.message.contains("not an optional file"));
}

#[tokio::test]
async fn an_import_can_be_cancelled_during_a_stalled_download() {
    let fixture = Fixture::new();
    let mut slow = fixture.listed("mods/slow.jar", b"abc");
    slow["fileSize"] = json!(4);
    fixture.server.reply(
        "/mods/slow.jar",
        Reply {
            stall: true,
            ..Reply::ok("abc")
        },
    );
    let operation = fixture
        .start(&fixture.mrpack(&[slow], &[]), None, &[])
        .unwrap();
    while !fixture.server.requests().iter().any(|r| r.contains("slow")) {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    fixture
        .database
        .request_operation_cancel(&operation.id)
        .unwrap();
    let cancelled = fixture.finished(&operation.id).await;
    assert_eq!(cancelled.state, "cancelled");
    fixture.assert_nothing_left();
}

#[tokio::test]
async fn a_curseforge_pack_uses_modrinth_then_curseforge_and_asks_for_the_rest() {
    let fixture = Fixture::new();
    let jars: Vec<_> = ["a", "b", "c", "d", "e", "f"]
        .map(|id| fixture.jar(id))
        .into();
    let file = |id: u32, jar: &[u8], url: Value| {
        json!({"id": id, "modId": id / 10, "isAvailable": true, "fileName": format!("{id}.jar"),
            "fileLength": jar.len(), "downloadUrl": url,
            "hashes": [{"algo": 2, "value": "0".repeat(32)}, {"algo": 1, "value": sha1(jar).to_uppercase()}]})
    };
    let served = |path: &str, jar: &[u8]| json!(fixture.server.reply(path, Reply::ok(jar)));
    let broken = served("/cf/60", b"something else");
    // Shuffled, and without file 40, which CurseForge no longer knows.
    fixture.server.reply(
        "/v1/mods/files",
        Reply::ok(
            json!({"data": [
                file(50, &jars[4], served("/cf/50", &jars[4])),
                file(60, &jars[5], broken),
                file(30, &jars[2], Value::Null),
                file(20, &jars[1], served("/cf/20", &jars[1])),
                file(10, &jars[0], Value::Null)]})
            .to_string(),
        ),
    );
    fixture.server.reply(
        "/v1/mods",
        Reply::ok(
            json!({"data": [{"id": 3, "name": "Mod C",
                "links": {"websiteUrl": "https://www.curseforge.com/minecraft/mc-mods/mod-c"}}]})
            .to_string(),
        ),
    );
    let mut version = crate::modrinth::tests::version(&sha512(&jars[0]));
    version["files"][0]["hashes"]["sha1"] = json!(sha1(&jars[0]));
    version["files"][0]["url"] = served("/modrinth/a", &jars[0]);
    version["files"][0]["size"] = json!(jars[0].len());
    fixture.server.reply(
        "/version_files",
        Reply::ok(json!({sha1(&jars[0]): version}).to_string()),
    );
    let reference =
        |id: u32, required: bool| json!({"projectID": id / 10, "fileID": id, "required": required});
    let pack = fixture.curseforge(&[
        reference(10, true),
        reference(20, true),
        reference(30, true),
        reference(40, false),
        reference(50, false),
        reference(60, true),
    ]);
    let done = fixture.import(&pack, Some(KEY), &[]).await;
    assert_eq!(done.state, "succeeded", "{}", done.message);
    assert!(done.message.contains("3 files must be downloaded by hand"));
    let snapshot = fixture
        .act(done.result_id.as_deref().unwrap(), "inspect", "", "")
        .unwrap();
    let entry = |name: &str, enabled| ("mods".to_owned(), name.to_owned(), enabled);
    assert_eq!(
        managed(&snapshot),
        [
            entry("10.jar", true),
            entry("20.jar", true),
            entry("50.jar", false)
        ]
    );
    let missing = snapshot["manualDownloads"].as_array().unwrap();
    let find = |id: &str| missing.iter().find(|m| m["id"] == id).unwrap();
    assert_eq!(find("3-30")["name"], "Mod C");
    assert_eq!(
        find("3-30")["url"],
        "https://www.curseforge.com/minecraft/mc-mods/mod-c/files/30"
    );
    assert!(find("3-30")["reason"].as_str().unwrap().contains("author"));
    assert_eq!(find("4-40")["url"], "https://www.curseforge.com/projects/4");
    assert!(find("6-60")["reason"].as_str().unwrap().contains("failed"));
    assert_eq!(snapshot["manualLinks"][0]["name"], "Mod A (by x)");

    // Not playable while something required is missing.
    let game_id = done.result_id.as_deref().unwrap();
    let error = fixture.act(game_id, "prepare", "", "").unwrap_err();
    assert!(error.to_string().contains("downloaded by hand"));
    // Renamed by the browser, and recognised by its contents.
    let renamed = fixture.temp.path().join("30 (1).jar");
    fs::write(&renamed, &jars[2]).unwrap();
    let path = renamed.to_str().unwrap();
    assert!(fixture.act(game_id, "add_download", path, "6-60").is_err());
    let snapshot = fixture.act(game_id, "add_download", path, "").unwrap();
    assert!(managed(&snapshot).contains(&entry("30.jar", true)));
    assert!(snapshot["managedMods"][3].get("unverified").is_none());
    fixture.act(game_id, "skip_download", "", "6-60").unwrap();
    // The rest is optional.
    let ready = fixture.act(game_id, "prepare", "", "").unwrap();
    assert_eq!(ready["prepared"], true);
    let snapshot = fixture.act(game_id, "skip_download", "", "4-40").unwrap();
    assert_eq!(snapshot["manualLinks"], json!([]));
    assert!(fixture.act(game_id, "add_download", path, "").is_err());
}

#[tokio::test]
async fn without_a_key_the_user_assigns_each_file_and_it_stays_marked() {
    let fixture = Fixture::new();
    let pack = fixture.curseforge(&[
        json!({"projectID": 1, "fileID": 10, "required": true}),
        json!({"projectID": 2, "fileID": 20, "required": true}),
    ]);
    let done = fixture.import(&pack, None, &[]).await;
    assert_eq!(done.state, "succeeded", "{}", done.message);
    assert!(fixture.server.requests().is_empty());
    let id = done.result_id.as_deref().unwrap();
    let snapshot = fixture.act(id, "inspect", "", "").unwrap();
    assert_eq!(snapshot["manualDownloads"].as_array().unwrap().len(), 2);
    let reason = snapshot["manualDownloads"][0]["reason"].as_str().unwrap();
    assert!(reason.contains("API key"), "{reason}");
    let jar = fixture.temp.path().join("mod.jar");
    write_jar(&jar, "mod", json!({}));
    let path = jar.to_str().unwrap();
    let error = format!(
        "{:#}",
        fixture.act(id, "add_download", path, "").unwrap_err()
    );
    assert!(error.contains("choose its entry"), "{error}");
    let snapshot = fixture.act(id, "add_download", path, "1-10").unwrap();
    assert_eq!(snapshot["managedMods"][0]["filename"], "mod.jar");
    assert_eq!(snapshot["managedMods"][0]["unverified"], true);
    let text = fixture.temp.path().join("readme.txt");
    fs::write(&text, "x").unwrap();
    assert!(
        fixture
            .act(id, "add_download", text.to_str().unwrap(), "2-20")
            .is_err()
    );
    assert!(fixture.game(&done).join("config/a.toml").is_file());
}

#[tokio::test]
async fn a_refused_key_stops_the_import_and_is_never_shown() {
    let fixture = Fixture::new();
    fixture.server.reply(
        "/v1/mods/files",
        Reply {
            status: 403,
            ..Reply::ok("")
        },
    );
    let pack = fixture.curseforge(&[json!({"projectID": 1, "fileID": 10, "required": true})]);
    let failed = fixture.import(&pack, Some(KEY), &[]).await;
    assert_eq!(failed.state, "failed");
    assert!(
        failed.message.contains("refused the API key"),
        "{}",
        failed.message
    );
    assert!(!failed.message.contains(KEY));
    fixture.assert_nothing_left();
    let keys = curseforge::Keys::fixture(fixture.database.clone(), &fixture.paths.data_dir, None);
    let preview = preview(
        &keys,
        proto::PreviewMinecraftModpackRequest {
            path: pack.display().to_string(),
        },
    )
    .await
    .unwrap();
    assert_eq!((preview.loader.as_str(), preview.file_count), ("fabric", 1));
    assert!(preview.notes[0].contains("API key"));
}

/// `LGMOD_TEST_MODPACK` is a real .mrpack. Its files are downloaded.
#[tokio::test]
#[ignore = "downloads the files of a real modpack"]
async fn live_modpack_import_can_be_prepared() {
    let pack = std::env::var("LGMOD_TEST_MODPACK").expect("set LGMOD_TEST_MODPACK");
    let fixture = Fixture::new();
    fs::remove_file(minecraft_versions::catalog_file(&fixture.paths)).unwrap();
    let keys = curseforge::Keys::fixture(fixture.database.clone(), &fixture.paths.data_dir, None);
    let operation = start(
        fixture.paths.clone(),
        fixture.database.clone(),
        Arc::new(keys),
        Sources::official().unwrap(),
        proto::StartMinecraftModpackImportRequest {
            path: pack,
            ..Default::default()
        },
    )
    .unwrap();
    let done = fixture.finished(&operation.id).await;
    assert_eq!(done.state, "succeeded", "{}", done.message);
    let id = done.result_id.as_deref().unwrap();
    let snapshot = fixture.act(id, "inspect", "", "").unwrap();
    println!("{}: {} managed", done.message, managed(&snapshot).len());
    for issue in snapshot["inventory"]["issues"].as_array().unwrap() {
        println!("{issue}");
    }
    let ready = fixture.act(id, "prepare", "", "");
    println!("{:?}", ready.map(|ready| ready["prepared"].clone()));
}

#[tokio::test]
async fn a_pack_that_unpacks_to_too_much_is_refused_before_any_download() {
    let fixture = Fixture::new();
    let index = json!({"formatVersion": 1, "game": "minecraft", "versionId": "1.0", "name": "Pack",
        "files": [fixture.listed("mods/a.jar", b"never fetched")],
        "dependencies": {"minecraft": "1.21.1"}})
    .to_string();
    let path = fixture.temp.path().join("bomb.mrpack");
    let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("modrinth.index.json", options).unwrap();
    zip.write_all(index.as_bytes()).unwrap();
    zip.start_file(
        "overrides/zeros",
        options.compression_method(zip::CompressionMethod::Bzip2),
    )
    .unwrap();
    zip.write_all(&vec![0; 8 << 20]).unwrap();
    zip.finish().unwrap();
    let operation = fixture.import(&path, None, &[]).await;
    assert_eq!(operation.state, "failed");
    assert!(operation.error.unwrap().contains("ratio"));
    assert!(fixture.server.requests().is_empty());
    fixture.assert_nothing_left();
}

#[test]
fn an_import_needs_room_for_its_downloads_and_its_own_files() {
    let download = |size| Download {
        name: String::new(),
        target: Target::Path("mods/a.jar".into()),
        sources: vec![],
        size,
        enabled: true,
    };
    let downloads = [download(30), download(12)];
    let needed = SPARE_SPACE + 100 + 42;
    ensure_fits(needed, 100, &downloads).unwrap();
    assert!(ensure_fits(needed - 1, 100, &downloads).is_err());
    assert!(ensure_fits(u64::MAX - 1, 100, &[download(u64::MAX)]).is_err());
}
