use super::*;
use serde_json::{Value, json};
use std::io::Write;

fn profile(processors: Value) -> Result<InstallProfile> {
    InstallProfile::parse(
        json!({
            "spec": 1, "minecraft": "1.20.1", "json": "/version.json",
            "data": {
                "BINPATCH": {"client": "/data/client.lzma", "server": "/data/server.lzma"},
                "SLIM": {"client": "[net.minecraft:client:1.20.1:slim]", "server": "[x:y:1]"},
                "MAPPINGS": {"client": "[net.minecraft:client:1.20.1:mappings@txt]", "server": "[x:y:1]"},
                "SLIM_SHA": {"client": "'a9993e364706816aba3e25717850c26c9cd0d89d'", "server": "''"}
            },
            "libraries": [],
            "processors": processors
        })
        .to_string()
        .as_bytes(),
    )
}
fn commands(profile: &InstallProfile) -> Result<Vec<Command>> {
    let artifact = |path: &str| PathBuf::from("/cache").join(path);
    let places = Places {
        root: Path::new("/staging"),
        libraries: Path::new("/staging/libraries"),
        data: Path::new("/staging/unpacked"),
        installer: Path::new("/cache/installer.jar"),
        minecraft_jar: Path::new("/cache/1.20.1.jar"),
        artifact: &artifact,
    };
    profile
        .client_processors()
        .map(|processor| processor.command(&places))
        .collect()
}

#[test]
fn client_steps_get_exact_arguments_without_a_shell() {
    let profile = profile(json!([
        {"sides": ["server"], "jar": "a:server:1", "classpath": [], "args": ["{UNKNOWN}"]},
        {"jar": "net.example:split:1.1", "classpath": ["org.asm:asm:9"],
         "args": ["--input", "{MINECRAFT_JAR}", "--slim", "{SLIM}", "--patch", "{BINPATCH}",
                  "[a.b:c:1@zip]", "{ROOT}/libraries/", "{LIBRARY_DIR}", "{SIDE}",
                  "{MINECRAFT_VERSION}", "{INSTALLER}", "'{SIDE}' \\{x\\}", "$HOME; ls"],
         "outputs": {"{SLIM}": "{SLIM_SHA}"}}
    ]))
    .unwrap();
    assert_eq!(profile.minecraft(), "1.20.1");
    assert_eq!(profile.version_entry(), "version.json");
    let [command] = &commands(&profile).unwrap()[..] else {
        panic!("the server step is not ours to run")
    };
    assert_eq!(command.name, "split");
    let slim = "net/minecraft/client/1.20.1/client-1.20.1-slim.jar";
    assert_eq!(
        command.class_path,
        [
            "/cache/net/example/split/1.1/split-1.1.jar",
            "/cache/org/asm/asm/9/asm-9.jar"
        ]
        .map(PathBuf::from)
    );
    assert_eq!(
        command.arguments,
        [
            "--input",
            "/cache/1.20.1.jar",
            "--slim",
            &format!("/cache/{slim}"),
            "--patch",
            "/staging/unpacked/data/client.lzma",
            "/cache/a/b/c/1/c-1.zip",
            "/staging/libraries/",
            "/staging/libraries",
            "client",
            "1.20.1",
            "/cache/installer.jar",
            "{SIDE} {x}",
            "$HOME; ls"
        ]
    );
    assert_eq!(command.artifacts, [slim, "a/b/c/1/c-1.zip"]);
    assert_eq!(
        command.outputs,
        [(
            slim.to_owned(),
            "a9993e364706816aba3e25717850c26c9cd0d89d".to_owned()
        )]
    );
    assert_eq!(
        profile.embedded_data().unwrap(),
        BTreeSet::from(["data/client.lzma".to_owned()])
    );
}

#[test]
fn only_an_unmodified_copy_of_mojangs_mappings_replaces_the_download_step() {
    let step = |arguments: Value| json!([{"jar": "a:tools:1", "args": arguments}]);
    let plain = json!([
        "--task",
        "DOWNLOAD_MOJMAPS",
        "--version",
        "1.20.1",
        "--side",
        "{SIDE}",
        "--output",
        "{MAPPINGS}"
    ]);
    let mut sanitized = plain.clone();
    sanitized.as_array_mut().unwrap().push(json!("--sanitize"));
    let mappings = |arguments| {
        commands(&profile(step(arguments)).unwrap()).unwrap()[0]
            .mojang_mappings()
            .map(str::to_owned)
    };
    assert_eq!(
        mappings(plain).as_deref(),
        Some("net/minecraft/client/1.20.1/client-1.20.1-mappings.txt")
    );
    assert_eq!(mappings(sanitized), None);
    assert_eq!(mappings(json!(["--task", "MCP_DATA"])), None);
}

#[test]
fn unusable_installers_are_refused() {
    let old = InstallProfile::parse(br#"{"install":{},"versionInfo":{}}"#).unwrap_err();
    assert!(old.to_string().contains("older format"), "{old}");
    let newer = InstallProfile::parse(
        br#"{"spec":2,"minecraft":"1","json":"/version.json","libraries":[]}"#,
    )
    .unwrap_err();
    assert!(newer.to_string().contains("newer"), "{newer}");
    for step in [
        json!({"jar": "a:b:1", "args": ["{MISSING}"]}),
        json!({"jar": "a:../b:1", "args": []}),
        json!({"jar": "a:b:1", "args": [], "outputs": {"{ROOT}/run.sh": "{SLIM_SHA}"}}),
        json!({"jar": "a:b:1", "args": [], "outputs": {"{SLIM}": "'short'"}}),
    ] {
        assert!(
            commands(&profile(json!([step])).unwrap()).is_err(),
            "{step}"
        );
    }
}

#[test]
fn a_1_12_2_installer_needs_no_steps_and_ships_its_own_jar() {
    let profile = InstallProfile::parse(
        json!({
            "spec": 0, "minecraft": "1.12.2", "json": "/version.json",
            "path": "net.minecraftforge:forge:1.12.2-14.23.5.2859", "data": {}, "processors": [],
            "libraries": [{"name": "net.minecraftforge:forge:1.12.2-14.23.5.2859", "downloads": {
                "artifact": {"path": "net/minecraftforge/forge/1.12.2-14.23.5.2859/forge-1.12.2-14.23.5.2859.jar",
                    "url": "", "sha1": "bfc07a510e23e5181b6a32fdcea9c9d9a1445a46", "size": 4466108}}},
                {"name": "a:b:1", "downloads": {"artifact": {"path": "a/b/1/b-1.jar", "url": "https://x/1",
                    "sha1": "bfc07a510e23e5181b6a32fdcea9c9d9a1445a46", "size": 1}}},
                {"name": "a:b:2", "downloads": {"artifact": {"path": "a/b/2/b-2.jar", "url": "https://x/2",
                    "sha1": "bfc07a510e23e5181b6a32fdcea9c9d9a1445a46", "size": 1}}}]
        })
        .to_string()
        .as_bytes(),
    )
    .unwrap();
    assert_eq!(profile.client_processors().count(), 0);
    // Steps may need two versions of one library, unlike the game.
    assert_eq!(profile.libraries().len(), 3);
    assert!(profile.libraries()[0].urls.is_empty());
}

fn jar(entries: &[(&str, &str)]) -> tempfile::NamedTempFile {
    let mut zip = zip::ZipWriter::new(tempfile::NamedTempFile::new().unwrap());
    for (name, body) in entries {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(body.as_bytes()).unwrap();
    }
    zip.finish().unwrap()
}

#[test]
fn files_are_unpacked_below_the_chosen_folder_only() {
    let temp = tempfile::tempdir().unwrap();
    let installer = jar(&[
        ("maven/a/b/1/b-1.jar", "embedded"),
        ("data/client.lzma", "patch"),
        ("data/server.lzma", "patch"),
    ]);
    let mut archive = Archive::open(installer.path()).unwrap();
    let root = temp.path().join("libraries");
    archive
        .unpack(&root, &mut || Ok(()), |name| name.strip_prefix("maven/"))
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(root.join("a/b/1/b-1.jar")).unwrap(),
        "embedded"
    );
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
    assert_eq!(archive.read("data/client.lzma", 5).unwrap(), b"patch");
    assert!(archive.read("data/client.lzma", 4).is_err());
    assert!(archive.read("missing", 4).is_err());

    let hostile = jar(&[("maven/../../outside", "x")]);
    let root = temp.path().join("other");
    assert!(
        Archive::open(hostile.path())
            .unwrap()
            .unpack(&root, &mut || Ok(()), |name| name.strip_prefix("maven/"))
            .is_err()
    );
    assert!(!root.exists() && !temp.path().join("outside").exists());
}

#[test]
fn the_main_class_is_read_from_wrapped_manifest_lines() {
    let long = "Manifest-Version: 1.0\r\nMain-Class: net.example.with.a.very.long.package.nam\r\n e.Main\r\n\r\nName: x\r\nMain-Class: wrong\r\n";
    let file = jar(&[("META-INF/MANIFEST.MF", long)]);
    assert_eq!(
        main_class(file.path()).unwrap(),
        "net.example.with.a.very.long.package.name.Main"
    );
    let none = jar(&[(
        "META-INF/MANIFEST.MF",
        "Manifest-Version: 1.0\n\nMain-Class: x\n",
    )]);
    assert!(main_class(none.path()).is_err());
}
