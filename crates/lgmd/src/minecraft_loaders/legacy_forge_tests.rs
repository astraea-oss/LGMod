use super::*;
use crate::{
    download::tests::Reply,
    minecraft_install::{
        Installed,
        tests::{World, jar, sha1},
    },
};
use lgm_core::minecraft_instance::{Loader, ModLoader};
use serde_json::{Value, json};
use std::io::Write;

pub(crate) const MINECRAFT: &str = "1.12.2";
pub(crate) const VERSION: &str = "14.23.5.2847";
const WRAPPER: &str = "net/minecraft/launchwrapper/1.12/launchwrapper-1.12.jar";
const CONFIG: &str = "com/typesafe/config/1.2.1/config-1.2.1.jar";

pub(crate) fn description() -> Value {
    json!({
        "install": {
            "path": format!("net.minecraftforge:forge:{MINECRAFT}-{VERSION}"),
            "filePath": "forge-universal.jar", "minecraft": MINECRAFT,
        },
        "versionInfo": {
            "id": "1.12.2-forge", "inheritsFrom": MINECRAFT,
            "mainClass": "net.minecraft.launchwrapper.Launch",
            "minecraftArguments": "--username ${auth_player_name} --gameDir ${game_directory} --accessToken ${auth_access_token} --tweakClass example.FMLTweaker",
            "libraries": [
                {"name": format!("net.minecraftforge:forge:{MINECRAFT}-{VERSION}"), "url": "http://files.minecraftforge.net/maven/"},
                {"name": "net.minecraft:launchwrapper:1.12", "serverreq": true},
                {"name": "com.typesafe:config:1.2.1", "url": "http://files.minecraftforge.net/maven/",
                 "checksums": [sha1(&jar("config")), "packed"], "clientreq": true},
                {"name": "org.jline:jline:3.5.1", "clientreq": false},
            ],
        },
    })
}
pub(crate) fn archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, bytes) in entries {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}
fn missing() -> Reply {
    let mut reply = Reply::ok("");
    reply.status = 404;
    reply
}
fn serve(world: &World, path: &str, body: Vec<u8>) {
    let hash = sha1(&body);
    world.server.reply(path, Reply::ok(body));
    world.server.reply(&format!("{path}.sha1"), Reply::ok(hash));
}
fn installer_path(full_version: &str) -> String {
    format!("/forge/net/minecraftforge/forge/{full_version}/forge-{full_version}-installer.jar")
}
/// Minecraft 1.12.2 and one Forge installer. `full_version` is its Maven name.
pub(crate) fn publish(world: &World, full_version: &str, description: &Value) {
    world.publish_version(MINECRAFT, |version| {
        version.as_object_mut().unwrap().remove("arguments");
        version["minecraftArguments"] = json!("--username ${auth_player_name}");
    });
    let installer = archive(&[
        ("install_profile.json", description.to_string().as_bytes()),
        ("forge-universal.jar", &jar("forge")),
    ]);
    serve(world, &installer_path(full_version), installer);
    serve(world, &format!("/mojang/{WRAPPER}"), jar("wrapper"));
    serve(world, &format!("/forge/{CONFIG}"), jar("config"));
}
pub(crate) fn loader(version: &str) -> ModLoader {
    ModLoader {
        kind: Loader::Forge,
        version: version.into(),
    }
}
async fn install(world: &World, version: &str) -> Result<Installed> {
    world
        .installer()
        .install(
            MINECRAFT,
            Some(&loader(version)),
            None,
            &world.temp.path().join("game"),
        )
        .await
}
fn world() -> World {
    let world = World::new();
    publish(&world, &format!("{MINECRAFT}-{VERSION}"), &description());
    world
}

#[tokio::test]
async fn forge_is_taken_from_its_installer_and_kept_for_later_launches() {
    let world = world();
    install(&world, VERSION).await.unwrap();
    let libraries = world.cache().libraries();
    let forge = libraries.join(format!(
        "net/minecraftforge/forge/{MINECRAFT}-{VERSION}/forge-{MINECRAFT}-{VERSION}.jar"
    ));
    assert_eq!(fs::read(&forge).unwrap(), jar("forge"));
    assert_eq!(fs::read(libraries.join(WRAPPER)).unwrap(), jar("wrapper"));
    assert!(!libraries.join("org/jline").exists());

    let requests = world.server.requests().len();
    install(&world, VERSION).await.unwrap();
    assert_eq!(world.server.requests().len(), requests);
    // Damage is repaired from the installer, without a download.
    fs::write(&forge, "damaged").unwrap();
    install(&world, VERSION).await.unwrap();
    assert_eq!(fs::read(&forge).unwrap(), jar("forge"));
    assert_eq!(world.server.requests().len(), requests);
    assert_eq!(world.unfinished(), 0);
}

#[tokio::test]
async fn a_library_one_repository_lacks_or_damaged_comes_from_the_next() {
    let world = world();
    world.server.reply(&format!("/mojang/{WRAPPER}"), missing());
    world
        .server
        .reply(&format!("/mojang/{WRAPPER}.sha1"), missing());
    serve(&world, &format!("/forge/{WRAPPER}"), jar("wrapper"));
    serve(&world, &format!("/forge/{CONFIG}"), jar("CONFIG"));
    for repository in ["mojang", "central"] {
        serve(&world, &format!("/{repository}/{CONFIG}"), jar("config"));
    }
    install(&world, VERSION).await.unwrap();
    let libraries = world.cache().libraries();
    assert_eq!(fs::read(libraries.join(WRAPPER)).unwrap(), jar("wrapper"));
    assert_eq!(fs::read(libraries.join(CONFIG)).unwrap(), jar("config"));
    let asked = world.server.requests();
    assert!(!asked.iter().any(|path| path.starts_with("/central/")));
}

#[tokio::test]
async fn short_and_full_version_names_find_the_same_installer() {
    for published in [
        format!("{MINECRAFT}-{VERSION}"),
        format!("{MINECRAFT}-{VERSION}-{MINECRAFT}"),
        format!("{MINECRAFT}-{VERSION}-{MINECRAFT}.0"),
    ] {
        for typed in [VERSION.to_owned(), format!("{MINECRAFT}-{VERSION}")] {
            let world = World::new();
            publish(&world, &published, &description());
            for candidate in full_versions(VERSION, MINECRAFT) {
                if candidate != published {
                    let path = installer_path(&candidate);
                    world.server.reply(&path, missing());
                    world.server.reply(&format!("{path}.sha1"), missing());
                }
            }
            install(&world, &typed).await.unwrap();
        }
    }
}

#[tokio::test]
async fn a_version_that_does_not_exist_or_fit_is_explained() {
    let world = world();
    for candidate in full_versions("1.2.3", MINECRAFT) {
        let path = installer_path(&candidate);
        world.server.reply(&path, missing());
        world.server.reply(&format!("{path}.sha1"), missing());
    }
    let error = install(&world, "1.2.3").await.err().unwrap();
    assert!(
        error
            .to_string()
            .contains("no version 1.2.3 for Minecraft 1.12.2"),
        "{error:#}"
    );
    assert!(install(&world, "../../1").await.is_err());

    let mut other = description();
    other["versionInfo"]["inheritsFrom"] = json!("1.10.2");
    let world = World::new();
    publish(&world, &format!("{MINECRAFT}-{VERSION}"), &other);
    let error = install(&world, VERSION).await.err().unwrap();
    assert!(error.to_string().contains("made for Minecraft 1.10.2"));

    let mut first = description();
    first["versionInfo"]["libraries"][1]["name"] = json!("net.minecraft:launchwrapper:1.9");
    publish(&world, &format!("{MINECRAFT}-1.0"), &first);
    let error = install(&world, "1.0").await.err().unwrap();
    assert!(error.to_string().contains("does not work with Java 8"));
}

#[tokio::test]
async fn a_name_that_leaves_the_installer_is_not_followed() {
    let mut escaping = description();
    escaping["install"]["filePath"] = json!("../../outside.jar");
    let world = World::new();
    publish(&world, &format!("{MINECRAFT}-{VERSION}"), &escaping);
    let error = install(&world, VERSION).await.err().unwrap();
    assert!(
        error.to_string().contains("has no ../../outside.jar"),
        "{error:#}"
    );
    let forge = world.cache().libraries().join("net/minecraftforge/forge");
    let saved = fs::read_dir(forge.join(format!("{MINECRAFT}-{VERSION}")))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| !name.contains("installer"))
        .collect::<Vec<_>>();
    assert!(saved.is_empty(), "{saved:?}");
}

#[tokio::test]
async fn the_last_builds_use_the_newer_format_without_any_steps() {
    const LATEST: &str = "14.23.5.2859";
    let world = World::new();
    let full = format!("{MINECRAFT}-{LATEST}");
    publish(&world, &full, &description());
    let name = format!("net.minecraftforge:forge:{full}");
    let path = format!("net/minecraftforge/forge/{full}/forge-{full}.jar");
    let mut wrapper = world.file("/wrapper.jar", jar("wrapper"));
    wrapper["path"] = json!(WRAPPER);
    let libraries = json!([
        {"name": name, "downloads": {"artifact": {"path": path, "url": "", "sha1": sha1(&jar("forge"))}}},
        {"name": "net.minecraft:launchwrapper:1.12", "downloads": {"artifact": wrapper}},
    ]);
    let version = json!({
        "id": "1.12.2-forge", "inheritsFrom": MINECRAFT, "logging": {},
        "mainClass": "net.minecraft.launchwrapper.Launch",
        "minecraftArguments": "--username ${auth_player_name} --tweakClass example.FMLTweaker",
        "libraries": libraries,
    });
    let profile = json!({
        "spec": 0, "minecraft": MINECRAFT, "json": "/version.json", "path": name,
        "data": {}, "processors": [], "libraries": [libraries[0]],
    });
    let installer = archive(&[
        ("install_profile.json", profile.to_string().as_bytes()),
        ("version.json", version.to_string().as_bytes()),
        (&format!("maven/{path}"), &jar("forge")),
    ]);
    serve(&world, &installer_path(&full), installer);
    let installed = install(&world, LATEST).await.unwrap();
    let saved = world.cache().libraries().join(&path);
    assert_eq!(fs::read(&saved).unwrap(), jar("forge"));
    let needs = crate::minecraft_install::requirements(&installed.profile, false).unwrap();
    assert_eq!(needs.main_class, "net.minecraft.launchwrapper.Launch");
    assert_eq!(needs.game_arguments.len(), 4);

    let requests = world.server.requests().len();
    fs::write(&saved, "damaged").unwrap();
    install(&world, LATEST).await.unwrap();
    assert_eq!(fs::read(&saved).unwrap(), jar("forge"));
    assert_eq!(world.server.requests().len(), requests);
}

#[test]
fn only_versions_with_this_kind_of_forge_are_covered() {
    for version in ["1.7.10", "1.8", "1.8.9", "1.10.2", "1.12", "1.12.2"] {
        assert!(covers(version), "{version}");
    }
    for version in [
        "1.7.2",
        "1.7",
        "1.6.4",
        "1.13",
        "1.13.2",
        "1.12.2-pre1",
        "17w31a",
        "26.3",
        "",
    ] {
        assert!(!covers(version), "{version}");
    }
}
