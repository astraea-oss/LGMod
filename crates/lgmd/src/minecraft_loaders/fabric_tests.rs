use crate::{
    download::tests::Reply,
    minecraft_install::{
        Installed, requirements,
        tests::{VERSION, World, jar, sha1},
    },
    minecraft_instances::list_loader_versions,
};
use anyhow::Result;
use lgm_core::minecraft_instance::{Loader, ModLoader};
use lgm_proto::daemon::ListMinecraftLoaderVersionsRequest;
use serde_json::{Value, json};
use std::{fs, path::Path, time::SystemTime};

const FABRIC_LIST: &str = "/fabric/1.21.1";
const QUILT_LIST: &str = "/quilt/1.21.1";

fn status(status: u16, body: &str) -> Reply {
    let mut reply = Reply::ok(body);
    reply.status = status;
    reply
}
/// What the picker shows, or `None` when the version has to be typed.
async fn picker(world: &World, loader: &str, minecraft: &str) -> Result<Option<Vec<String>>> {
    let reply = list_loader_versions(
        &world.service.paths,
        &world.upstream(),
        ListMinecraftLoaderVersionsRequest {
            loader: loader.into(),
            minecraft_version: minecraft.into(),
        },
    )
    .await?;
    let shown = |v: lgm_proto::daemon::MinecraftLoaderVersion| {
        v.version + if v.stable { "" } else { " (beta)" }
    };
    Ok(reply
        .available
        .then(|| reply.versions.into_iter().map(shown).collect()))
}
fn listing(versions: &[&str]) -> Reply {
    let entries = versions
        .iter()
        .map(|version| json!({"loader": {"version": version, "stable": false}, "launcherMeta": {}}))
        .collect::<Vec<_>>();
    Reply::ok(serde_json::to_vec(&entries).unwrap())
}
/// Makes every saved document look long out of date.
fn age(world: &World, folder: &str) {
    fn walk(folder: &Path) {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path);
            } else {
                let file = fs::File::options().write(true).open(path).unwrap();
                file.set_modified(SystemTime::UNIX_EPOCH).unwrap();
            }
        }
    }
    walk(&world.cache().meta().join(folder));
}

#[tokio::test]
async fn pickers_list_the_newest_version_first_and_mark_betas() {
    let world = World::new();
    // Quilt's list is in no order; Fabric calls only its newest one stable.
    world.server.reply(
        QUILT_LIST,
        listing(&[
            "0.20.0-beta.9",
            "0.30.2",
            "0.31.0-beta.10",
            "0.9.0",
            "0.31.0-beta.9",
            "0.30.2-beta.1",
        ]),
    );
    world.server.reply(
        FABRIC_LIST,
        listing(&["0.20.1", "0.19.5", "0.4.0+build.121"]),
    );
    assert_eq!(
        picker(&world, "quilt", VERSION).await.unwrap().unwrap(),
        [
            "0.31.0-beta.10 (beta)",
            "0.31.0-beta.9 (beta)",
            "0.30.2",
            "0.30.2-beta.1 (beta)",
            "0.20.0-beta.9 (beta)",
            "0.9.0",
        ]
    );
    assert_eq!(
        picker(&world, "fabric", VERSION).await.unwrap().unwrap(),
        ["0.20.1", "0.19.5", "0.4.0+build.121"]
    );
}

#[tokio::test]
async fn a_version_list_is_reused_and_outlives_an_unreachable_server() {
    let world = World::new();
    world.server.reply(FABRIC_LIST, listing(&["0.20.0"]));
    let list = || async { picker(&world, "fabric", VERSION).await.map(Option::unwrap) };
    assert_eq!(list().await.unwrap(), ["0.20.0"]);
    assert_eq!(list().await.unwrap(), ["0.20.0"]);
    assert_eq!(world.server.requests().len(), 1);

    age(&world, "fabric");
    for broken in [status(503, ""), Reply::ok("<html>")] {
        world.server.reply(FABRIC_LIST, broken);
        assert_eq!(list().await.unwrap(), ["0.20.0"]);
    }
    world
        .server
        .reply(FABRIC_LIST, listing(&["0.20.1", "0.20.0"]));
    assert_eq!(list().await.unwrap(), ["0.20.1", "0.20.0"]);
    // Without a saved list the reason is shown.
    let error = picker(&world, "quilt", "../1.21.1").await.unwrap_err();
    assert!(error.to_string().contains("not a valid"), "{error:#}");
    world.server.reply(QUILT_LIST, status(503, ""));
    let error = picker(&world, "quilt", VERSION).await.unwrap_err();
    assert!(error.to_string().contains("HTTP 503"), "{error:#}");
}

#[tokio::test]
async fn an_unsupported_minecraft_version_has_an_empty_list() {
    let world = World::new();
    // As the two servers answer for 1.7.10 and unknown versions.
    world
        .server
        .reply("/fabric/1.14%20Pre-Release%201", status(400, "[]"));
    let missing =
        r#"{"code":"not_found","message":"File with such name does not exist.","status":404}"#;
    world.server.reply("/quilt/1.7.10", status(404, missing));
    for (loader, minecraft) in [("fabric", "1.14 Pre-Release 1"), ("quilt", "1.7.10")] {
        let versions = picker(&world, loader, minecraft).await.unwrap();
        assert_eq!(versions, Some(vec![]), "{loader}");
    }
}

fn chosen(kind: Loader, version: &str) -> ModLoader {
    ModLoader {
        kind,
        version: version.into(),
    }
}
/// The recorded form of a profile: Fabric gives some libraries a hash, and
/// Quilt gives none.
pub(crate) fn publish_profile(world: &World, loader: &str, change: impl FnOnce(&mut Value)) {
    let loader_jar = format!("/maven/example/{loader}-loader/1.0/{loader}-loader-1.0.jar");
    world.file(&loader_jar, jar(loader));
    world
        .server
        .reply(&format!("{loader_jar}.sha1"), Reply::ok(sha1(&jar(loader))));
    let repository = format!("{}/maven/", world.server.endpoint);
    let mixin = world.file("/maven/example/mixin/2+a.1/mixin-2+a.1.jar", jar("mixin"));
    let mut profile = json!({
        "id": format!("{loader}-loader-1.0-{VERSION}"), "inheritsFrom": VERSION,
        "type": "release", "mainClass": format!("example.{loader}.KnotClient"),
        "arguments": {"game": [], "jvm": ["-DFabricMcEmu= net.minecraft.client.main.Main "]},
        "libraries": [
            {"name": "example:mixin:2+a.1", "url": repository,
             "sha1": mixin["sha1"], "size": mixin["size"]},
            {"name": format!("example:{loader}-loader:1.0"), "url": repository},
        ]
    });
    change(&mut profile);
    world.server.reply(
        &format!("/{loader}/{VERSION}/1.0/profile/json"),
        Reply::ok(profile.to_string()),
    );
}
async fn install(world: &World, loader: &ModLoader) -> Result<Installed> {
    world
        .installer()
        .install(VERSION, Some(loader), None, &world.temp.path().join("game"))
        .await
}

#[tokio::test]
async fn a_loader_is_installed_once_with_its_libraries_verified() {
    for (kind, name) in [(Loader::Fabric, "fabric"), (Loader::Quilt, "quilt")] {
        let world = World::new();
        publish_profile(&world, name, |_| {});
        let loader = chosen(kind, "1.0");
        let installed = install(&world, &loader).await.unwrap();
        let needs = requirements(&installed.profile, false).unwrap();
        assert_eq!(needs.main_class, format!("example.{name}.KnotClient"));
        assert_eq!(needs.libraries.len(), 3);
        let library = world
            .cache()
            .libraries()
            .join(format!("example/{name}-loader/1.0/{name}-loader-1.0.jar"));
        assert_eq!(fs::read(&library).unwrap(), jar(name));

        let requests = world.server.requests().len();
        install(&world, &loader).await.unwrap();
        assert_eq!(world.server.requests().len(), requests);

        // An old profile still starts when the server is gone.
        age(&world, name);
        let profile = format!("/{name}/{VERSION}/1.0/profile/json");
        world.server.reply(&profile, status(503, ""));
        install(&world, &loader).await.unwrap();
        assert_eq!(world.server.requests().len(), requests + 1);
        // A damaged library is noticed through the repository's hash.
        fs::write(&library, "damaged").unwrap();
        install(&world, &loader).await.unwrap();
        assert_eq!(fs::read(&library).unwrap(), jar(name));
        assert_eq!(world.unfinished(), 0);
    }
}

#[tokio::test]
async fn a_loader_version_that_does_not_exist_is_explained() {
    let world = World::new();
    let answer = status(400, "no loader version found for 9.9");
    world
        .server
        .reply(&format!("/fabric/{VERSION}/9.9/profile/json"), answer);
    for loader in [chosen(Loader::Fabric, "9.9"), chosen(Loader::Quilt, "9.9")] {
        let error = format!("{:#}", install(&world, &loader).await.err().unwrap());
        let expected = format!("{} 9.9 is not published for", loader.kind.label());
        assert!(error.contains(&expected), "{error}");
    }
}

#[tokio::test]
async fn a_profile_that_would_start_something_else_is_refused_and_not_saved() {
    let world = World::new();
    let loader = chosen(Loader::Fabric, "1.0");
    type Change = fn(&mut Value);
    let changes: [(&str, Change); 4] = [
        ("Minecraft 1.20.1", |p| p["inheritsFrom"] = json!("1.20.1")),
        ("does not say", |p| {
            p.as_object_mut().unwrap().remove("inheritsFrom");
        }),
        // Otherwise Minecraft would start without any mods.
        ("main class", |p| {
            p.as_object_mut().unwrap().remove("mainClass");
        }),
        ("not a valid library", |p| {
            p["libraries"][0]["name"] = json!("a:b:../../c")
        }),
    ];
    for (reason, change) in changes {
        publish_profile(&world, "fabric", change);
        let error = format!("{:#}", install(&world, &loader).await.err().unwrap());
        assert!(error.contains(reason), "{reason}: {error}");
    }
    publish_profile(&world, "fabric", |_| {});
    install(&world, &loader).await.unwrap();
}
