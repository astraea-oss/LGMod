use super::*;
use crate::{
    DaemonService,
    database::{AccountRecord, Storage},
    minecraft_install::tests::{VERSION, World},
    minecraft_loaders::{fabric, installer},
    minecraft_workspace::{execute, tests::write_jar},
};
use lgm_core::{
    minecraft_instance::{Loader, ModLoader},
    minecraft_native::{self, NewInstance},
    minecraft_runtime::WindowSize,
    minecraft_session as runtime,
};
use lgm_proto::daemon::{
    MinecraftWorkspaceRequest, StartMinecraftLaunchRequest, lgmd_server::Lgmd,
};
use serde_json::{Value, json};
use std::{fs, time::Duration};
use tonic::{Code, Request};

fn instance(world: &World) -> MinecraftInstance {
    instance_with(world, None)
}
fn instance_with(world: &World, loader: Option<ModLoader>) -> MinecraftInstance {
    let paths = &world.service.paths;
    minecraft_native::create(
        &minecraft_native::instances_directory(&paths.data_dir),
        &NewInstance {
            name: "Fixture".into(),
            minecraft_version: VERSION.into(),
            loader,
        },
        |_| Ok(true),
    )
    .unwrap()
}
fn import(world: &World, instance: &MinecraftInstance, id: &str, depends: Value) -> Value {
    let jar = world.temp.path().join(format!("{id}.jar"));
    write_jar(&jar, id, depends);
    import_jar(&world.service, instance, &jar)
}
fn import_jar(service: &DaemonService, instance: &MinecraftInstance, jar: &Path) -> Value {
    let reply = execute(
        &service.paths,
        &service.database,
        MinecraftWorkspaceRequest {
            path: jar.display().to_string(),
            payload_kind: "mods".into(),
            ..request(instance, "import")
        },
    )
    .unwrap();
    serde_json::from_str(&reply).unwrap()
}
/// As a player who read the warnings and accepts them.
fn prepare_reviewed(service: &DaemonService, instance: &MinecraftInstance) {
    execute(
        &service.paths,
        &service.database,
        MinecraftWorkspaceRequest {
            override_warnings: true,
            ..request(instance, "prepare")
        },
    )
    .unwrap();
}
fn sign_in(world: &World, verified: bool) {
    world
        .service
        .database
        .save_minecraft_account(&AccountRecord {
            id: "account".into(),
            profile_id: "986dec87b7ec47ff89ff033fdb95c4b5".into(),
            username: "Steve".into(),
            client_id: "00000000-0000-0000-0000-000000000000".into(),
            storage: Storage::File,
            active: true,
            ownership_verified_at: verified.then_some(1),
        })
        .unwrap();
}
fn act(service: &DaemonService, instance: &MinecraftInstance, action: &str) -> Result<Value> {
    let reply = execute(
        &service.paths,
        &service.database,
        MinecraftWorkspaceRequest {
            override_warnings: action == "recover",
            ..request(instance, action)
        },
    )?;
    Ok(serde_json::from_str(&reply)?)
}
/// Only looked at for external instances.
fn instances_directory(instance: &MinecraftInstance) -> String {
    let parent = instance.instance_directory.parent().unwrap();
    parent.display().to_string()
}
fn request(instance: &MinecraftInstance, action: &str) -> MinecraftWorkspaceRequest {
    MinecraftWorkspaceRequest {
        game_id: instance.game_id.to_string(),
        instances_directory: instances_directory(instance),
        action: action.into(),
        ..Default::default()
    }
}
#[allow(clippy::result_large_err)]
async fn play(
    world: &World,
    instance: &MinecraftInstance,
    offline: bool,
) -> Result<StoredOperation, Status> {
    let service = &world.service;
    start(
        service.paths.clone(),
        service.database.clone(),
        service.accounts.clone(),
        world.upstream(),
        StartMinecraftLaunchRequest {
            game_id: instance.game_id.to_string(),
            instances_directory: instances_directory(instance),
            offline,
            ..Default::default()
        },
    )
    .await
}
async fn finished(service: &DaemonService, id: &str) -> StoredOperation {
    for _ in 0..1500 {
        let operation = service.database.get_operation(id).unwrap().unwrap();
        if !matches!(operation.state.as_str(), "queued" | "running") {
            return operation;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("operation did not end");
}
async fn session(service: &DaemonService, instance: &MinecraftInstance, state: &str) -> Value {
    for _ in 0..400 {
        let session = act(service, instance, "inspect").unwrap()["session"].clone();
        if session["state"] == state {
            return session;
        }
        assert_ne!(session["state"], "failed", "{session}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("session never became {state}");
}

#[tokio::test]
async fn a_launch_needs_a_prepared_instance_and_a_verified_account() {
    let world = World::new();
    let instance = instance(&world);
    let refusal = |error: Status| (error.code(), error.message().to_owned());
    let (code, message) = refusal(play(&world, &instance, true).await.unwrap_err());
    assert_eq!(code, Code::FailedPrecondition);
    assert!(message.contains("Prepare this instance"), "{message}");

    let snapshot = act(&world.service, &instance, "prepare").unwrap();
    assert_eq!(
        (&snapshot["canLaunch"], &snapshot["prepared"]),
        (&true.into(), &true.into())
    );
    // The two backends cannot be confused.
    assert!(act(&world.service, &instance, "launch").is_err());

    let (code, _) = refusal(play(&world, &instance, true).await.unwrap_err());
    assert_eq!(code, Code::Unauthenticated);
    sign_in(&world, false);
    let (_, message) = refusal(play(&world, &instance, true).await.unwrap_err());
    assert!(message.contains("not verified"), "{message}");
    // Online needs the stored sign-in; it never becomes offline play by itself.
    sign_in(&world, true);
    let (code, _) = refusal(play(&world, &instance, false).await.unwrap_err());
    assert_eq!(code, Code::Unauthenticated);
    assert!(world.server.requests().is_empty());
}

#[tokio::test]
async fn an_instance_changed_during_the_download_is_not_started() {
    let world = World::new();
    let instance = instance(&world);
    sign_in(&world, true);
    act(&world.service, &instance, "prepare").unwrap();
    let operation = play(&world, &instance, true).await.unwrap();
    let snapshot = act(&world.service, &instance, "inspect").unwrap();
    assert_eq!(snapshot["launchOperation"], operation.id);
    // Only one start at a time.
    assert!(play(&world, &instance, true).await.is_err());
    minecraft_native::edit(&instance, |manifest| {
        manifest.runtime.java_path = Some("/somewhere/else/java".into());
        Ok(())
    })
    .unwrap();
    let operation = finished(&world.service, &operation.id).await;
    assert_eq!(operation.state, "failed");
    assert!(
        operation.message.contains("changed while") || operation.message.contains("cannot be used"),
        "{operation:?}"
    );
    let snapshot = act(&world.service, &instance, "inspect").unwrap();
    assert!(snapshot["session"].is_null() && snapshot["launchOperation"].is_null());
}

#[tokio::test]
async fn an_instance_being_started_cannot_be_changed_adopted_or_deleted() {
    let world = World::new();
    let service = &world.service;
    let instance = instance(&world);
    sign_in(&world, true);
    act(service, &instance, "prepare").unwrap();
    let id = instance.game_id.to_string();
    let launch = service
        .database
        .create_operation("busy", KIND, &id)
        .unwrap();
    let expected = "being started";
    let error = act(service, &instance, "enable_all").unwrap_err();
    assert!(error.to_string().contains(expected), "{error:#}");
    act(service, &instance, "inspect").unwrap();
    for error in [
        service
            .update_minecraft_instance(Request::new(proto::UpdateMinecraftInstanceRequest {
                game_id: id.clone(),
                name: "Other".into(),
                ..Default::default()
            }))
            .await
            .unwrap_err(),
        service
            .set_minecraft_runtime_settings(Request::new(
                proto::SetMinecraftRuntimeSettingsRequest {
                    game_id: id.clone(),
                    ..Default::default()
                },
            ))
            .await
            .unwrap_err(),
        service
            .delete_minecraft_instance(Request::new(proto::DeleteMinecraftInstanceRequest {
                game_id: id.clone(),
                instance_id: instance.instance_id.clone(),
                instance_directory: instance.instance_directory.display().to_string(),
                ..Default::default()
            }))
            .await
            .unwrap_err(),
    ] {
        assert!(error.message().contains(expected), "{error}");
    }
    assert!(instance.instance_directory.is_dir());
    service
        .database
        .fail_operation(&launch.id, "over", true)
        .unwrap();

    // The other way round, also when it began after the launch was checked.
    let adoption = minecraft_workspace::adoption::KIND;
    service
        .database
        .create_operation("adoption", adoption, &id)
        .unwrap();
    let error = play(&world, &instance, true).await.unwrap_err();
    assert!(error.message().contains("being adopted"), "{error}");
    let request = StartMinecraftLaunchRequest {
        game_id: id,
        ..Default::default()
    };
    let reserved = minecraft_workspace::reserve_launch(
        &service.paths,
        &service.database,
        &request,
        |_| -> Result<()> { panic!("started during an adoption") },
    );
    assert!(reserved.is_err());
}

#[tokio::test]
async fn prism_starts_its_own_instances_until_someone_signs_in_to_lgmod() {
    let world = World::new();
    let service = &world.service;
    let instances = world.temp.path().join("PrismLauncher/instances");
    let instance = lgm_core::minecraft_instance::discover_external(&instances)
        .unwrap()
        .instances
        .remove(0);
    let look = || {
        let snapshot = act(service, &instance, "inspect").unwrap();
        let text = |key: &str| snapshot[key].as_str().unwrap_or_default().to_owned();
        (
            text("launcher"),
            text("launcherReason"),
            snapshot["prepared"] == true,
        )
    };
    let choose = |name: &str| {
        let choice = MinecraftWorkspaceRequest {
            name: name.into(),
            ..request(&instance, "set_launcher")
        };
        execute(&service.paths, &service.database, choice).unwrap();
    };
    // Without Prism, only LGMod can start it, and says what is missing.
    let (launcher, reason, _) = look();
    assert_eq!(launcher, "direct");
    assert!(reason.contains("Sign in"), "{reason}");

    let bin = service.database.directory().unwrap().join("bin");
    fs::create_dir_all(&bin).unwrap();
    fs::write(bin.join("prismlauncher"), "").unwrap();
    let (launcher, reason, _) = look();
    assert_eq!(launcher, "prism");
    assert!(reason.contains("No Minecraft account"), "{reason}");
    let listed = crate::minecraft::describe(&service.database, instance.clone());
    assert_eq!(listed.launcher, "prism");

    // Prepared for Prism by an explicit choice, as before the upgrade.
    choose("prism");
    act(service, &instance, "prepare").unwrap();
    choose("");
    assert!(look().2);

    choose("direct");
    let (launcher, reason, prepared) = look();
    assert_eq!((launcher.as_str(), prepared), ("direct", false));
    assert!(reason.contains("You chose LGMod"), "{reason}");
    choose("");

    // An account that may not play is no reason to leave Prism.
    sign_in(&world, false);
    assert_eq!(look().0, "prism");
    sign_in(&world, true);
    let (launcher, reason, _) = look();
    assert_eq!(launcher, "direct");
    assert!(reason.contains("your Minecraft account"), "{reason}");
    choose("prism");
    assert_eq!(look().0, "prism");
}

#[tokio::test]
async fn output_is_only_readable_through_the_instance_it_belongs_to() {
    let world = World::new();
    let instance = instance(&world);
    let error = world
        .service
        .get_minecraft_log(Request::new(proto::GetMinecraftLogRequest {
            game_id: instance.game_id.to_string(),
            session_id: "../../elsewhere".into(),
            ..Default::default()
        }))
        .await
        .unwrap_err();
    assert!(error.message().contains("does not belong"), "{error}");
}

#[tokio::test]
async fn ordinary_mods_need_no_review_on_fabric_and_only_a_warning_on_quilt() {
    let world = World::new();
    let depends = json!({"minecraft": "~1.21", "java": ">=21", "fabricloader": ">=0.16"});
    let issues = |instance: &MinecraftInstance| {
        let snapshot = import(&world, instance, "example", depends.clone());
        snapshot["inventory"]["issues"]
            .as_array()
            .unwrap()
            .iter()
            .map(|issue| {
                let text = |key: &str| issue[key].as_str().unwrap().to_owned();
                (text("dependency"), text("severity"), text("detail"))
            })
            .collect::<Vec<_>>()
    };
    let loader = |kind, version: &str| {
        Some(ModLoader {
            kind,
            version: version.into(),
        })
    };
    let fabric = instance_with(&world, loader(Loader::Fabric, "0.20.1"));
    // LGMod itself starts 1.21.1 with Java 21.
    assert_eq!(issues(&fabric), []);
    assert_eq!(
        act(&world.service, &fabric, "prepare").unwrap()["prepared"],
        true
    );
    // Another Java is the player's choice, and is not inspected here.
    minecraft_native::edit(&fabric, |manifest| {
        manifest.runtime.java_path = Some("/some/java".into());
        Ok(())
    })
    .unwrap();
    let snapshot = act(&world.service, &fabric, "inspect").unwrap();
    assert_eq!(snapshot["inventory"]["issues"][0]["dependency"], "java");

    // Quilt stands in for Fabric Loader, in a version it does not publish.
    let quilt = instance_with(&world, loader(Loader::Quilt, "0.30.2"));
    let found = issues(&quilt);
    assert_eq!(found.len(), 1, "{found:?}");
    let (dependency, severity, detail) = &found[0];
    assert_eq!(
        (dependency.as_str(), severity.as_str()),
        ("fabricloader", "warning")
    );
    assert!(detail.contains("Quilt"), "{detail}");
}

#[tokio::test]
#[ignore = "requires /dev/fuse, fusermount3, cc and a built lgmfs; isolated fixture only"]
async fn an_external_instance_plays_without_prism_in_place_and_again_once_adopted() {
    let world = World::new();
    let instances = world.temp.path().join("external/instances");
    let script = "cat \"$ARGUMENT_FILE\" > config/arguments\nls resourcepacks > config/packs\n\
        echo played >> saves/world.dat\n";
    let fill = |game: &Path| {
        for folder in ["config", "saves"] {
            fs::create_dir_all(game.join(folder)).unwrap();
        }
        fs::write(game.join("config/game.sh"), script).unwrap();
        fs::write(game.join("saves/world.dat"), "world\n").unwrap();
    };
    let prism = instances.join("a-prism");
    fill(&prism.join(".minecraft"));
    fs::write(
        prism.join("instance.cfg"),
        "[General]\nname=Fixture\nOverrideMemory=true\nMaxMemAlloc=1500\n\
         OverrideCommands=true\nPreLaunchCommand=touch prism-command-ran\n",
    )
    .unwrap();
    fs::write(
        prism.join("mmc-pack.json"),
        format!(r#"{{"formatVersion":1,"components":[{{"uid":"net.minecraft","version":"{VERSION}"}}]}}"#),
    )
    .unwrap();
    let curseforge = instances.join("b-curseforge");
    fill(&curseforge);
    fs::write(
        curseforge.join("minecraftinstance.json"),
        format!(r#"{{"gameTypeID":432,"name":"Pack","gameVersion":"{VERSION}"}}"#),
    )
    .unwrap();
    let pack = world.temp.path().join("pack.zip");
    let mut zip = zip::ZipWriter::new(fs::File::create(&pack).unwrap());
    zip.start_file("pack.mcmeta", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.finish().unwrap();
    sign_in(&world, true);
    let service = &world.service;
    let found = lgm_core::minecraft_instance::discover_external(&instances)
        .unwrap()
        .instances;
    assert_eq!(found.len(), 2);
    for instance in &found {
        let game = instance.game_directory.clone().unwrap();
        let metadata = ["instance.cfg", "mmc-pack.json", "minecraftinstance.json"]
            .map(|name| fs::read(instance.instance_directory.join(name)).ok());
        execute(
            &service.paths,
            &service.database,
            MinecraftWorkspaceRequest {
                path: pack.display().to_string(),
                payload_kind: "resourcepacks".into(),
                ..request(instance, "import")
            },
        )
        .unwrap();
        prepare_reviewed(service, instance);
        let started = play(&world, instance, true).await.unwrap();
        let started = finished(service, &started.id).await;
        assert_eq!(started.state, "succeeded", "{started:?}");
        let ended = session(service, instance, "finished").await;
        assert_eq!(ended["exitCode"], 0, "{ended}");
        assert_eq!(
            fs::read_to_string(game.join("config/packs")).unwrap(),
            "pack.zip\n"
        );
        assert!(!game.join("resourcepacks").exists() && !game.join("mods").exists());
        assert_eq!(
            fs::read(game.join("saves/world.dat")).unwrap(),
            b"world\nplayed\n"
        );
        let arguments = fs::read_to_string(game.join("config/arguments")).unwrap();
        assert_eq!(
            arguments.contains("\"-Xmx1500M\""),
            instance.instance_id == "a-prism"
        );
        assert_eq!(
            ["instance.cfg", "mmc-pack.json", "minecraftinstance.json"]
                .map(|name| fs::read(instance.instance_directory.join(name)).ok()),
            metadata
        );
        // The same preparation serves the next launch.
        let snapshot = act(service, instance, "inspect").unwrap();
        assert_eq!(snapshot["prepared"], true);
        let listed = crate::minecraft::describe(&service.database, instance.clone());
        assert!(listed.last_played > 0);

        let adopted = service
            .start_minecraft_adoption(Request::new(proto::StartMinecraftAdoptionRequest {
                game_id: instance.game_id.to_string(),
                instances_directory: instances_directory(instance),
                instance_directory: instance.instance_directory.display().to_string(),
                move_files: true,
            }))
            .await
            .unwrap()
            .into_inner();
        let adopted = finished(service, &adopted.id).await;
        assert_eq!(adopted.state, "succeeded", "{adopted:?}");
        assert!(!instance.instance_directory.exists());
        let native =
            crate::minecraft::resolve(&service.paths, adopted.result_id.as_deref().unwrap(), "")
                .unwrap();
        prepare_reviewed(service, &native);
        let started = play(&world, &native, true).await.unwrap();
        assert_eq!(finished(service, &started.id).await.state, "succeeded");
        session(service, &native, "finished").await;
        let game = native.game_directory.unwrap();
        assert_eq!(
            fs::read(game.join("saves/world.dat")).unwrap(),
            b"world\nplayed\nplayed\n"
        );
        assert!(!game.join("prism-command-ran").exists());
    }
}

/// Everything but the real servers and the real game: downloads Java and the
/// version, projects a mod, survives a daemon restart, reports the crash.
#[tokio::test]
#[ignore = "requires /dev/fuse, fusermount3, cc and a built lgmfs; isolated fixture only"]
async fn a_native_instance_plays_without_prism_and_survives_a_daemon_restart() {
    let mut world = World::new();
    let instance = instance(&world);
    let game = instance.game_directory.clone().unwrap();
    fs::create_dir_all(game.join("config")).unwrap();
    fs::create_dir_all(game.join("crash-reports")).unwrap();
    fs::write(
        game.join("config/game.sh"),
        r#"
cat "$ARGUMENT_FILE" > config/arguments
echo "the game started"
while [ ! -e config/stop ]; do sleep 0.05; done
echo "Main --accessToken a-token-nobody-registered" > crash-reports/crash-1-client.txt
echo "the game crashed"
exit 3
"#,
    )
    .unwrap();
    minecraft_native::edit(&instance, |manifest| {
        manifest.runtime = RuntimeSettings {
            max_memory_mb: Some(2048),
            jvm_arguments: vec!["-Dplayer=yes".into()],
            window: Some(WindowSize {
                width: 800,
                height: 600,
            }),
            ..Default::default()
        };
        Ok(())
    })
    .unwrap();
    sign_in(&world, true);
    act(&world.service, &instance, "prepare").unwrap();
    let operation = play(&world, &instance, true).await.unwrap();
    let operation = finished(&world.service, &operation.id).await;
    assert_eq!(operation.state, "succeeded", "{operation:?}");
    let running = session(&world.service, &instance, "running").await;
    assert_eq!(running["id"], *operation.result_id.as_ref().unwrap());
    assert_eq!(running["visibilityConfirmed"], true);

    // A new daemon on the same data. The worker is independent of both.
    let paths = (*world.service.paths).clone();
    let database = Database::open(&paths.database).unwrap();
    world.service = DaemonService::fixture(paths, database);
    let adopted = session(&world.service, &instance, "running").await;
    assert_eq!(adopted["game"], running["game"]);
    assert!(play(&world, &instance, true).await.is_err());
    fs::write(game.join("config/stop"), "").unwrap();
    let ended = session(&world.service, &instance, "finished").await;
    assert_eq!(ended["exitCode"], 3);

    let arguments = fs::read_to_string(game.join("config/arguments")).unwrap();
    for expected in [
        "\"-Xmx2048M\"",
        "\"-Dplayer=yes\"",
        "\"--accessToken\"\n\"0\"",
    ] {
        assert!(arguments.contains(expected), "{expected}: {arguments}");
    }
    let (game_id, session_id) = (instance.game_id.to_string(), operation.result_id.unwrap());
    let log = world
        .service
        .get_minecraft_log(Request::new(proto::GetMinecraftLogRequest {
            game_id: game_id.clone(),
            session_id: session_id.clone(),
            from_end: true,
            ..Default::default()
        }))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(log.text, "the game started\nthe game crashed\n");
    let report = |name: &str| {
        world.service.get_minecraft_crash_report(Request::new(
            proto::GetMinecraftCrashReportRequest {
                game_id: game_id.clone(),
                session_id: session_id.clone(),
                name: name.into(),
            },
        ))
    };
    let name = ended["crashReports"][0].as_str().unwrap();
    let text = report(name).await.unwrap().into_inner().text;
    assert_eq!(text, "Main --accessToken [redacted]\n");
    assert!(report("config/game.sh").await.is_err());
    assert!(runtime::java_processes(&game).unwrap().is_empty());
    // The same loadout can be played again at once.
    let snapshot = act(&world.service, &instance, "inspect").unwrap();
    assert_eq!(snapshot["prepared"], true);
}

/// The same with old Forge, whose mods LGMod inspects and projects.
#[tokio::test]
#[ignore = "requires /dev/fuse, fusermount3, cc and a built lgmfs; isolated fixture only"]
async fn a_native_instance_plays_without_prism_on_old_forge_with_an_imported_mod() {
    use crate::minecraft_loaders::legacy_forge::tests as forge;
    let world = World::new();
    let full = format!("{}-{}", forge::MINECRAFT, forge::VERSION);
    forge::publish(&world, &full, &forge::description());
    let instance = minecraft_native::create(
        &minecraft_native::instances_directory(&world.service.paths.data_dir),
        &NewInstance {
            name: "Old Forge".into(),
            minecraft_version: forge::MINECRAFT.into(),
            loader: Some(forge::loader(forge::VERSION)),
        },
        |_| Ok(true),
    )
    .unwrap();
    let game = instance.game_directory.clone().unwrap();
    fs::create_dir_all(game.join("config")).unwrap();
    fs::write(
        game.join("config/game.sh"),
        "cat \"$ARGUMENT_FILE\" > config/arguments\nls mods > config/mods\nsleep 1\n",
    )
    .unwrap();
    let mod_jar = world.temp.path().join("legacy.jar");
    let description = br#"[{"modid":"legacy","name":"Legacy","version":"1.0"}]"#;
    fs::write(&mod_jar, forge::archive(&[("mcmod.info", description)])).unwrap();
    let snapshot = import_jar(&world.service, &instance, &mod_jar);
    assert_eq!(
        snapshot["inventory"]["jars"][0]["mods"][0]["name"],
        "Legacy"
    );
    sign_in(&world, true);
    prepare_reviewed(&world.service, &instance);
    let operation = play(&world, &instance, true).await.unwrap();
    let operation = finished(&world.service, &operation.id).await;
    assert_eq!(operation.state, "succeeded", "{operation:?}");
    session(&world.service, &instance, "finished").await;
    let mods = fs::read_to_string(game.join("config/mods")).unwrap();
    assert_eq!(mods, "legacy.jar\n");
    assert_eq!(fs::read_dir(game.join("mods")).unwrap().count(), 0);
    let arguments = fs::read_to_string(game.join("config/arguments")).unwrap();
    for expected in [
        "\"net.minecraft.launchwrapper.Launch\"\n\"--username\"\n\"Steve\"\n",
        "\"--tweakClass\"\n\"example.FMLTweaker\"\n",
        "/forge-1.12.2-14.23.5.2847.jar:",
        "/1.12.2.jar\"\n",
    ] {
        assert!(arguments.contains(expected), "{expected}: {arguments}");
    }
    assert_eq!(arguments.matches("--username").count(), 1);
}

/// What the player's mods meet: the loader's main class, and the projected mod.
#[tokio::test]
#[ignore = "requires /dev/fuse, fusermount3, cc and a built lgmfs; isolated fixture only"]
async fn a_native_instance_plays_without_prism_with_a_loader_and_a_mod() {
    let mut cases = Vec::new();
    for (kind, name) in [(Loader::Fabric, "fabric"), (Loader::Quilt, "quilt")] {
        let world = World::new();
        fabric::tests::publish_profile(&world, name, |_| {});
        let loader = ModLoader {
            kind,
            version: "1.0".into(),
        };
        let expected = vec![
            format!("\n\"example.{name}.KnotClient\"\n\"--gameDir\""),
            format!("/{name}-loader-1.0.jar:"),
            "\"-DFabricMcEmu= net.minecraft.client.main.Main \"".into(),
        ];
        cases.push((world, loader, expected));
    }
    // Its installer runs first, and the class path has what only that supplies.
    let expected = vec![
        "\n\"example.Loader\"\n\"--gameDir\"".into(),
        "/universal-1.jar:".into(),
        format!("/{VERSION}.jar\""),
        "/minecraft/libraries\"".into(),
    ];
    cases.push((
        installer::tests::Fixture::new().world,
        installer::tests::neoforge(),
        expected,
    ));
    for (world, loader, expected) in cases {
        let instance = instance_with(&world, Some(loader));
        let game = instance.game_directory.clone().unwrap();
        fs::create_dir_all(game.join("config")).unwrap();
        fs::write(
            game.join("config/game.sh"),
            "cat \"$ARGUMENT_FILE\" > config/arguments\nls mods > config/mods\n\
             while [ ! -e config/stop ]; do sleep 0.05; done\n",
        )
        .unwrap();
        if instance.loader.as_ref().unwrap().kind == Loader::NeoForge {
            let mod_jar = world.temp.path().join("example.jar");
            let metadata = "modLoader=\"javafml\"\nloaderVersion=\"[1,)\"\nlicense=\"MIT\"\n\
                [[mods]]\nmodId=\"example\"\nversion=\"1\"\n\
                [[dependencies.example]]\nmodId=\"neoforge\"\ntype=\"required\"\n\
                versionRange=\"[21.1,)\"\n";
            let jar = [("META-INF/neoforge.mods.toml", metadata.as_bytes())];
            fs::write(&mod_jar, installer::tests::jar(&jar)).unwrap();
            import_jar(&world.service, &instance, &mod_jar);
        } else {
            import(&world, &instance, "example", json!({"minecraft": "1.21.1"}));
        }
        sign_in(&world, true);
        act(&world.service, &instance, "prepare").unwrap();
        let operation = play(&world, &instance, true).await.unwrap();
        let operation = finished(&world.service, &operation.id).await;
        assert_eq!(operation.state, "succeeded", "{operation:?}");
        session(&world.service, &instance, "running").await;
        fs::write(game.join("config/stop"), "").unwrap();
        let ended = session(&world.service, &instance, "finished").await;
        assert_eq!(ended["exitCode"], 0);

        assert_eq!(
            fs::read_to_string(game.join("config/mods")).unwrap(),
            "example.jar\n"
        );
        let arguments = fs::read_to_string(game.join("config/arguments")).unwrap();
        for expected in expected {
            assert!(arguments.contains(&expected), "{expected}: {arguments}");
        }
        assert!(!arguments.contains("example.Main"));
    }
}

async fn imported(service: &DaemonService, path: String) -> MinecraftInstance {
    let operation = minecraft_workspace::modpack::start(
        service.paths.clone(),
        service.database.clone(),
        service.curseforge.clone(),
        minecraft_workspace::modpack::Sources::official().unwrap(),
        lgm_proto::daemon::StartMinecraftModpackImportRequest {
            path,
            ..Default::default()
        },
    )
    .unwrap();
    let done = loop {
        let now = service
            .database
            .get_operation(&operation.id)
            .unwrap()
            .unwrap();
        if !matches!(now.state.as_str(), "queued" | "running") {
            break now;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    println!("{}: {}", done.state, done.message);
    crate::minecraft::resolve(&service.paths, &done.result_id.unwrap(), "").unwrap()
}

/// An instance as the other launcher keeps it: one mod folder with the player's
/// own jars, and no folders for packs.
fn external(
    root: &Path,
    launcher: &str,
    version: &str,
    loader: Option<&ModLoader>,
) -> MinecraftInstance {
    let instances = root.join("Other/instances");
    let directory = instances.join("demo");
    let game = match launcher {
        "prism" => {
            let mut components = vec![json!({"uid": "net.minecraft", "version": version})];
            if let Some(loader) = loader {
                assert_eq!(loader.kind, Loader::Fabric);
                components
                    .push(json!({"uid": "net.fabricmc.fabric-loader", "version": loader.version}));
            }
            fs::create_dir_all(&directory).unwrap();
            fs::write(directory.join("instance.cfg"), "[General]\nname=Demo\n").unwrap();
            fs::write(
                directory.join("mmc-pack.json"),
                json!({"formatVersion": 1, "components": components}).to_string(),
            )
            .unwrap();
            directory.join(".minecraft")
        }
        "curseforge" => {
            let mut metadata = json!({"gameTypeID": 432, "name": "Demo", "gameVersion": version});
            if let Some(loader) = loader {
                assert_eq!(loader.kind, Loader::Fabric);
                metadata["baseModLoader"] = json!({
                    "name": format!("fabric-{}-{version}", loader.version),
                    "minecraftVersion": version,
                });
            }
            fs::create_dir_all(&directory).unwrap();
            fs::write(
                directory.join("minecraftinstance.json"),
                metadata.to_string(),
            )
            .unwrap();
            directory
        }
        other => panic!("unknown launcher {other}"),
    };
    fs::create_dir_all(game.join("mods")).unwrap();
    let own = std::env::var_os("LGMOD_LIVE_OWN_MODS").unwrap_or_default();
    for jar in std::env::split_paths(&own).filter(|jar| !jar.as_os_str().is_empty()) {
        fs::copy(&jar, game.join("mods").join(jar.file_name().unwrap())).unwrap();
    }
    let instance = lgm_core::minecraft_instance::discover_external(&instances)
        .unwrap()
        .instances
        .remove(0);
    assert_eq!(instance.loader.as_ref(), loader);
    instance
}
/// Every file with its contents, to see that a launch left it alone.
fn contents(directory: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_file())
        .map(|path| (path.clone(), fs::read(path).unwrap()))
        .collect()
}

/// The real game, for a person to watch on a private display: Mojang's demo
/// mode, which needs no account. Only this test can start it. It uses the
/// official servers and the ordinary install, projection and launch.
/// Check that the title screen offers "Play Demo World"; if it does not, stop.
///
/// ```sh
/// env -u WAYLAND_DISPLAY DISPLAY=:97 LGMOD_LIVE_DEMO=1.21.1 \
///   LGMOD_LIVE_DATA=/some/folder cargo test -p lgmd live_demo -- --ignored --nocapture
/// ```
///
/// `LGMOD_LIVE_LOADER=fabric:0.20.1` adds a loader, and `LGMOD_LIVE_MODS` the
/// jars of that many mods, separated by colons.
/// `LGMOD_LIVE_MODPACK=/some/pack.mrpack` imports that modpack instead of
/// creating an instance of `LGMOD_LIVE_DEMO`.
/// `LGMOD_LIVE_EXTERNAL=prism` or `=curseforge` plays an instance of that
/// launcher in place: a fixture in a temporary folder, never a real one.
/// Old Forge (until 1.12.2) refuses demo mode and ends with "DEMO MODE DETECTED",
/// which is as far as it can be checked here.
///
/// `LGMOD_LIVE_CRASH=1` ends with a crash of Java after its worker died.
#[tokio::test]
#[ignore = "downloads and starts the real game; needs LGMOD_LIVE_DEMO or LGMOD_LIVE_MODPACK and a private display"]
async fn live_demo() {
    use lgm_core::{credentials::Secret, minecraft_profile::Profile};
    let root = PathBuf::from(std::env::var("LGMOD_LIVE_DATA").unwrap());
    assert!(std::env::var_os("WAYLAND_DISPLAY").is_none());
    let (temp, mut paths, database, _) = crate::minecraft_workspace::tests::setup();
    // Kept between runs, so that a second one shows what a later launch costs.
    lgm_core::paths::secure_directory(&root).unwrap();
    paths.data_dir = root;
    let service = DaemonService::fixture(paths, database);
    let instance = match std::env::var("LGMOD_LIVE_MODPACK") {
        Ok(pack) => imported(&service, pack).await,
        Err(_) => {
            let loader = std::env::var("LGMOD_LIVE_LOADER").ok().map(|chosen| {
                let (kind, version) = chosen.split_once(':').unwrap();
                ModLoader {
                    kind: kind.parse().unwrap(),
                    version: version.into(),
                }
            });
            let minecraft_version = std::env::var("LGMOD_LIVE_DEMO").unwrap();
            match std::env::var("LGMOD_LIVE_EXTERNAL") {
                Ok(launcher) => {
                    external(temp.path(), &launcher, &minecraft_version, loader.as_ref())
                }
                Err(_) => minecraft_native::create(
                    &minecraft_native::instances_directory(&service.paths.data_dir),
                    &NewInstance {
                        name: "Demo".into(),
                        minecraft_version,
                        loader,
                    },
                    |_| Ok(true),
                )
                .unwrap(),
            }
        }
    };
    let (version, loader) = (instance.minecraft_version.clone(), instance.loader.clone());
    let mods = std::env::var_os("LGMOD_LIVE_MODS").unwrap_or_default();
    for jar in std::env::split_paths(&mods).filter(|jar| !jar.as_os_str().is_empty()) {
        let snapshot = import_jar(&service, &instance, &jar);
        println!("{}: {:#}", jar.display(), snapshot["inventory"]["issues"]);
    }
    let in_place = instance.origin() != lgm_core::minecraft_instance::Origin::Native;
    let folders = [
        instance.instance_directory.clone(),
        instance.game_directory.as_ref().unwrap().join("mods"),
    ];
    let before = folders.each_ref().map(|folder| contents(folder));
    prepare_reviewed(&service, &instance);
    let handle = operations::Handle::fixture(service.database.clone(), instance.game_id.as_str());
    let mut installer = Installer::new(
        service.paths.clone(),
        service.database.clone(),
        Upstream::official().unwrap(),
        handle,
    )
    .unwrap();
    let began = std::time::Instant::now();
    let game = instance.game_directory.clone().unwrap();
    let mut installed = installer
        .install(&version, loader.as_ref(), None, &game)
        .await
        .unwrap();
    println!("installed after {:?}", began.elapsed());
    // Old Forge silently drops an argument without a value when it is the last
    // one, and the ordinary game starts. So something has to follow.
    let demo = br#"{"id":"demo","arguments":{"game":["--demo","--width","854"]}}"#;
    installed.profile = installed
        .profile
        .merge(Profile::parse(demo).unwrap())
        .unwrap();
    // Without an account nothing but the demo may start.
    let arguments = requirements(&installed.profile, false)
        .unwrap()
        .game_arguments;
    let demo = arguments.iter().position(|a| a == "--demo").unwrap();
    assert!(arguments[demo + 1].starts_with("--"));
    // Formed like a real one, to see whether the log configuration knows it.
    let token = "eyJub3QiOiJyZWFsIn0.eyJvbmx5IjoiZm9yIHRoZSBkZW1vIn0.bm90LWEtcmVhbC10b2tlbg";
    let id = minecraft_workspace::launch_direct(
        &service.paths,
        &service.database,
        &StartMinecraftLaunchRequest {
            game_id: instance.game_id.to_string(),
            instances_directory: instances_directory(&instance),
            ..Default::default()
        },
        &installed,
        &LaunchCredentials {
            account_id: String::new(),
            username: "DemoPlayer".into(),
            profile_id: "986dec87b7ec47ff89ff033fdb95c4b5".into(),
            access_token: Secret::new(token),
            client_id: String::new(),
            play: Play::Offline,
        },
    )
    .unwrap();
    let directory = service.paths.sessions_dir.join(&id);
    let running = session(&service, &instance, "running").await;
    let pid = running["game"]["pid"].as_i64().unwrap() as i32;
    let command = fs::read(format!("/proc/{pid}/cmdline")).unwrap();
    // Java 8 cannot read arguments from a file, so there it shows the token.
    let shown = String::from_utf8_lossy(&command).contains(token);
    println!("command shows the token: {shown}");
    assert_eq!(shown, installed.java.major < 9);
    println!("session {} pid {pid}", directory.display());
    let seconds = std::env::var("LGMOD_LIVE_SECONDS").map_or(45, |s| s.parse().unwrap());
    for _ in 0..seconds {
        if runtime::java_processes(&game).unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    // Before the session cleans it: what the game itself wrote.
    let latest = || {
        let bytes = fs::read(game.join("logs/latest.log")).unwrap_or_default();
        String::from_utf8_lossy(&bytes).into_owned()
    };
    println!(
        "while playing: token in latest.log {}, filtered {}",
        latest().contains(token),
        latest().matches("[redacted]").count()
    );
    if std::env::var_os("LGMOD_LIVE_CRASH").is_some() {
        let worker = running["worker"]["pid"].as_i64().unwrap() as i32;
        unsafe { libc::kill(worker, libc::SIGKILL) };
        tokio::time::sleep(Duration::from_secs(1)).await;
        unsafe { libc::kill(pid, libc::SIGSEGV) };
        while !runtime::java_processes(&game).unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let report = fs::read_dir(&game)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.display().to_string().contains("hs_err_pid"))
            .unwrap();
        let read = || String::from_utf8_lossy(&fs::read(&report).unwrap()).into_owned();
        assert!(read().contains(token));
        let recovered = act(&service, &instance, "recover").unwrap();
        println!("{:#}", recovered["session"]);
        let text = read();
        assert!(!text.contains(token));
        let command = text.lines().find(|line| line.starts_with("java_command:"));
        println!("{}", command.unwrap());
        return;
    }
    unsafe { libc::kill(pid, libc::SIGTERM) };
    let ended = session(&service, &instance, "finished").await;
    println!("{ended:#}");
    let text = read_log(&directory, Some(0), 1 << 20).unwrap().text;
    println!("{text}");
    assert!(!text.contains(token));
    assert!(!latest().contains(token));
    if in_place {
        let after = folders.each_ref().map(|folder| contents(folder));
        for (path, bytes) in before.iter().flatten() {
            assert!(
                after.iter().any(|folder| folder.get(path) == Some(bytes)),
                "{path:?}"
            );
        }
        assert_eq!(before[1].len(), after[1].len());
        for folder in ["resourcepacks", "shaderpacks"] {
            println!("{folder} left: {}", game.join(folder).exists());
        }
        println!("played in place in {}", game.display());
    }
}
