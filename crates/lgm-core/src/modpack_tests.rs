use super::*;
use crate::extract::Limits;
use serde_json::{Value, json};
use std::{fs, io::Write};
use zip::write::SimpleFileOptions;

const LIMITS: Limits = Limits {
    entries: 100,
    file_bytes: 1000,
    total_bytes: 2000,
};

fn file(path: &str) -> Value {
    json!({"path": path, "hashes": {"sha1": "a".repeat(40), "sha512": "b".repeat(128)},
        "downloads": ["https://cdn.modrinth.com/x.jar"], "fileSize": 12})
}
fn index(files: Vec<Value>) -> Value {
    json!({"formatVersion": 1, "game": "minecraft", "versionId": "1.0", "name": "Pack",
        "files": files, "dependencies": {"minecraft": "1.21.1", "fabric-loader": "0.16.0"}})
}
fn manifest() -> Value {
    json!({"minecraft": {"version": "1.20.1", "modLoaders": [
            {"id": "forge-47.4.0", "primary": false}, {"id": "neoforge-1.20.1-47.1.84", "primary": true}],
            "recommendedRam": 6144},
        "manifestType": "minecraftModpack", "manifestVersion": 1, "name": "Pack", "version": "2",
        "files": [{"projectID": 1, "fileID": 10, "required": true}, {"projectID": 2, "fileID": 20, "required": false},
            {"projectID": 1, "fileID": 10}],
        "overrides": "extra"})
}
fn pack(entries: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("pack");
    let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
    for (name, content) in entries {
        if let Some(target) = content.strip_prefix("-> ") {
            zip.add_symlink(*name, target, SimpleFileOptions::default())
                .unwrap();
        } else if name.ends_with('/') {
            zip.add_directory(*name, SimpleFileOptions::default())
                .unwrap();
        } else {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(content.as_bytes()).unwrap();
        }
    }
    zip.finish().unwrap();
    (temp, path)
}
fn open(entries: &[(&str, &str)]) -> Result<Archive> {
    Archive::open(&pack(entries).1)
}
fn modrinth_error(index: Value) -> String {
    let error = open(&[(MODRINTH_INDEX, &index.to_string())]).err();
    format!("{:#}", error.expect("must be refused"))
}
fn unpacked(archive: &mut Archive, limits: Limits) -> Result<(tempfile::TempDir, PathBuf)> {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("game");
    let mut tree = Tree::create(&root, limits)?;
    archive.unpack(&mut tree, &mut || Ok(()))?;
    tree.finish()?;
    Ok((temp, root))
}

#[test]
fn a_modrinth_pack_lists_client_files_and_layers_its_overrides() {
    let mut optional = file("resourcepacks/Pretty Pack.zip");
    optional["env"] = json!({"client": "optional", "server": "unsupported"});
    let mut server = file("mods/server.jar");
    server["env"] = json!({"client": "unsupported", "server": "required"});
    let index = index(vec![file("mods/a+b.jar"), optional, server]);
    let mut archive = open(&[
        (MODRINTH_INDEX, &index.to_string()),
        ("client-overrides/options.txt", "client"),
        ("overrides/", ""),
        ("overrides/options.txt", "both"),
        ("overrides/config/deep/a.toml", "a"),
        ("overrides/empty/", ""),
        ("server-overrides/server.properties", "server"),
        ("overrides-elsewhere/x", "x"),
    ])
    .unwrap();
    let pack = &archive.pack;
    assert_eq!(pack.format, Format::Modrinth);
    assert_eq!((pack.name.as_str(), pack.version.as_str()), ("Pack", "1.0"));
    assert_eq!(pack.minecraft_version, "1.21.1");
    assert_eq!(
        pack.loader,
        Some(ModLoader {
            kind: Loader::Fabric,
            version: "0.16.0".into()
        })
    );
    assert_eq!(pack.server_only, 1);
    assert_eq!(
        pack.files
            .iter()
            .map(|file| (file.path.to_str().unwrap(), file.optional))
            .collect::<Vec<_>>(),
        [
            ("mods/a+b.jar", false),
            ("resourcepacks/Pretty Pack.zip", true)
        ]
    );
    assert_eq!(
        archive.unpacked_files().unwrap(),
        [PathBuf::from("config/deep/a.toml"), "options.txt".into()]
    );
    let (_temp, root) = unpacked(&mut archive, LIMITS).unwrap();
    assert_eq!(fs::read(root.join("options.txt")).unwrap(), b"client");
    assert_eq!(fs::read(root.join("config/deep/a.toml")).unwrap(), b"a");
    assert!(root.join("empty").is_dir());
    assert_eq!(fs::read_dir(&root).unwrap().count(), 3);
}

#[test]
fn unsafe_paths_and_links_are_refused_before_anything_is_downloaded() {
    for path in [
        "../evil.jar",
        "mods/../../evil.jar",
        "/etc/passwd",
        "mods\\evil.jar",
        "C:/evil.jar",
        "mods/\u{7}.jar",
        "",
        ".",
    ] {
        let error = modrinth_error(index(vec![file(path)]));
        assert!(error.contains("unsafe path"), "{path}: {error}");
        if path.is_empty() || path == "." {
            continue;
        }
        let entry = format!("overrides/{path}");
        // An absolute path has an empty component here.
        if path.starts_with('/') {
            continue;
        }
        let error = open(&[
            (MODRINTH_INDEX, &index(vec![]).to_string()),
            (&entry, "evil"),
        ])
        .err();
        assert!(error.is_some(), "{entry}");
    }
    let index = index(vec![]).to_string();
    for (name, content) in [
        ("overrides/link", "-> /etc"),
        ("client-overrides/config", "-> ../../elsewhere"),
    ] {
        let error = open(&[(MODRINTH_INDEX, &index), (name, content)])
            .err()
            .unwrap();
        assert!(error.to_string().contains("link"), "{error}");
    }
    for twice in [
        ["overrides/A.txt", "overrides/a.txt"],
        ["overrides/a.txt", "client-overrides/A.txt"],
        ["overrides/a", "client-overrides/a/"],
    ] {
        let entries = [
            (MODRINTH_INDEX, index.as_str()),
            (twice[0], ""),
            (twice[1], ""),
        ];
        assert!(open(&entries).is_err(), "{twice:?}");
    }
    // A file cannot also be a folder.
    let mut archive = open(&[
        (MODRINTH_INDEX, &index),
        ("overrides/a", "file"),
        ("overrides/a/b", "inside"),
    ])
    .unwrap();
    assert!(unpacked(&mut archive, LIMITS).is_err());
}

#[test]
fn unusable_modrinth_indexes_are_refused_with_a_reason() {
    let changed = |change: &dyn Fn(&mut Value)| {
        let mut value = index(vec![file("mods/a.jar")]);
        change(&mut value);
        modrinth_error(value)
    };
    for (reason, change) in [
        (
            "newer",
            &(|v: &mut Value| v["formatVersion"] = json!(2)) as &dyn Fn(&mut Value),
        ),
        ("another game", &|v| v["game"] = json!("other")),
        ("no Minecraft version", &|v| {
            v["dependencies"] = json!({"forge": "47.4.0"})
        }),
        ("\"liteloader\"", &|v| {
            v["dependencies"]["liteloader"] = json!("1")
        }),
        ("more than one", &|v| {
            v["dependencies"]["forge"] = json!("1")
        }),
        ("checksum", &|v| {
            v["files"][0]["hashes"]["sha512"] = json!("abc")
        }),
        ("cannot be read", &|v| {
            v["files"][0]["hashes"] = json!({"sha1": "a".repeat(40)})
        }),
        ("download address", &|v| {
            v["files"][0]["downloads"] = json!([])
        }),
        ("twice", &|v| {
            v["files"] = json!([file("mods/a.jar"), file("mods/A.jar")])
        }),
    ] {
        let error = changed(change);
        assert!(error.contains(reason), "{reason}: {error}");
    }
    assert!(open(&[("readme.txt", "hello")]).is_err());
}

#[test]
fn unpacking_is_bounded() {
    let index = index(vec![]).to_string();
    let large = "x".repeat(1001);
    let mut archive = open(&[(MODRINTH_INDEX, &index), ("overrides/large", &large)]).unwrap();
    assert!(unpacked(&mut archive, LIMITS).is_err());
    let part = "x".repeat(900);
    let mut archive = open(&[
        (MODRINTH_INDEX, &index),
        ("overrides/a", &part),
        ("overrides/b", &part),
        ("overrides/c", &part),
    ])
    .unwrap();
    assert!(unpacked(&mut archive, LIMITS).is_err());
}

#[test]
fn a_curseforge_pack_names_its_files_by_number_only() {
    let names = "\u{feff}<ul>\n<li><a href=\"https://www.curseforge.com/minecraft/mc-mods/a\">A &amp; B (by c)</a></li>\n\
        <li><a href=\"javascript:alert(1)\">Bad</a></li>\n\
        <li><a href=\"https://www.curseforge.com.evil.example/x\">Bad</a></li></ul>";
    let mut archive = open(&[
        (CURSEFORGE_MANIFEST, &manifest().to_string()),
        (CURSEFORGE_NAMES, names),
        ("extra/config/a.cfg", "a"),
        ("overrides/ignored", "b"),
    ])
    .unwrap();
    let pack = &archive.pack;
    assert_eq!(pack.format, Format::CurseForge);
    assert_eq!(
        pack.loader,
        Some(ModLoader {
            kind: Loader::NeoForge,
            version: "47.1.84".into()
        })
    );
    assert_eq!(pack.recommended_memory_mb, Some(6144));
    assert_eq!(
        pack.references
            .iter()
            .map(|r| (r.project_id, r.file_id, r.required))
            .collect::<Vec<_>>(),
        [(1, 10, true), (2, 20, false)]
    );
    assert_eq!(
        pack.links,
        [Link {
            name: "A & B (by c)".into(),
            url: "https://www.curseforge.com/minecraft/mc-mods/a".into()
        }]
    );
    let (_temp, root) = unpacked(&mut archive, LIMITS).unwrap();
    assert_eq!(fs::read(root.join("config/a.cfg")).unwrap(), b"a");
    assert!(!root.join("ignored").exists());
}

#[test]
fn unusable_curseforge_manifests_are_refused() {
    for (reason, change) in [
        (
            "unsafe path",
            &(|v: &mut Value| v["overrides"] = json!("../x")) as &dyn Fn(&mut Value),
        ),
        ("not a CurseForge modpack", &|v| {
            v["manifestType"] = json!("other")
        }),
        ("\"rift\"", &|v| {
            v["minecraft"]["modLoaders"] = json!([{"id": "rift-1.0"}])
        }),
        ("exact Forge version", &|v| {
            v["minecraft"]["modLoaders"] = json!([{"id": "forge-recommended"}])
        }),
    ] {
        let mut value = manifest();
        change(&mut value);
        let error = open(&[(CURSEFORGE_MANIFEST, &value.to_string())])
            .err()
            .unwrap();
        assert!(format!("{error:#}").contains(reason), "{reason}: {error:#}");
    }
    let mut vanilla = manifest();
    vanilla["minecraft"] = json!({"version": "1.21."});
    let archive = open(&[(CURSEFORGE_MANIFEST, &vanilla.to_string())]).unwrap();
    assert_eq!(archive.pack.minecraft_version, "1.21");
    assert_eq!(archive.pack.loader, None);
}

/// `LGMOD_TEST_MODPACKS=/a.mrpack:/b.zip`: reads real modpacks, offline.
#[test]
#[ignore = "needs downloaded modpacks in LGMOD_TEST_MODPACKS"]
fn real_modpacks_are_read_and_unpacked() {
    let packs = std::env::var_os("LGMOD_TEST_MODPACKS").expect("LGMOD_TEST_MODPACKS");
    for path in std::env::split_paths(&packs) {
        let mut archive = Archive::open(&path).unwrap();
        let limits = Limits {
            entries: 100_000,
            file_bytes: 1 << 30,
            total_bytes: 4 << 30,
        };
        let count = archive.unpacked_files().unwrap().len();
        let (_temp, _root) = unpacked(&mut archive, limits).unwrap();
        println!(
            "{} {} on {} {:?}: {} files, {} references, {} links, {count} unpacked",
            archive.pack.name,
            archive.pack.version,
            archive.pack.minecraft_version,
            archive.pack.loader,
            archive.pack.files.len(),
            archive.pack.references.len(),
            archive.pack.links.len()
        );
    }
}

#[test]
fn a_pack_that_unpacks_to_too_much_is_refused_by_what_it_declares() {
    let index = index(vec![]).to_string();
    let size = |content: &str, limits| {
        let (_temp, path) = pack(&[
            (MODRINTH_INDEX, &index),
            ("overrides/a", content),
            ("overrides/b", content),
        ]);
        Archive::open(&path).unwrap().unpacked_size(limits)
    };
    assert_eq!(size(&"x".repeat(1000), LIMITS).unwrap(), 2000);
    assert!(size(&"x".repeat(1001), LIMITS).is_err());
    let total = Limits {
        total_bytes: 1999,
        ..LIMITS
    };
    assert!(size(&"x".repeat(1000), total).is_err());

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("bomb");
    let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
    let options = SimpleFileOptions::default();
    zip.start_file(MODRINTH_INDEX, options).unwrap();
    zip.write_all(index.as_bytes()).unwrap();
    let dense = options.compression_method(zip::CompressionMethod::Bzip2);
    zip.start_file("overrides/zeros", dense).unwrap();
    zip.write_all(&vec![0; 8 << 20]).unwrap();
    zip.finish().unwrap();
    let generous = Limits {
        entries: 100,
        file_bytes: 1 << 30,
        total_bytes: 1 << 30,
    };
    let error = Archive::open(&path)
        .unwrap()
        .unpacked_size(generous)
        .unwrap_err();
    assert!(error.to_string().contains("ratio"), "{error}");
}

#[test]
fn an_entry_cannot_hold_more_than_the_archive_says() {
    let read = |left| {
        let entry = &b"twelve bytes"[..];
        io::read_to_string(Declared { entry, left })
    };
    assert_eq!(read(12).unwrap(), "twelve bytes");
    assert!(read(11).unwrap_err().to_string().contains("larger"));
}
