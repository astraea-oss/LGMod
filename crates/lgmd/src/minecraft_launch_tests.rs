use super::*;
use crate::{
    DaemonService,
    database::{AccountRecord, Storage},
    minecraft_install::tests::{VERSION, World},
    minecraft_workspace::execute,
};
use lgm_core::{
    minecraft_native::{self, NewInstance},
    minecraft_runtime::WindowSize,
    minecraft_session as runtime,
};
use lgm_proto::daemon::{
    MinecraftWorkspaceRequest, StartMinecraftLaunchRequest, lgmd_server::Lgmd,
};
use serde_json::Value;
use std::{fs, time::Duration};
use tonic::{Code, Request};

fn instance(world: &World) -> MinecraftInstance {
    let paths = &world.service.paths;
    minecraft_native::create(
        &minecraft_native::instances_directory(&paths.data_dir),
        &NewInstance {
            name: "Fixture".into(),
            minecraft_version: VERSION.into(),
            loader: None,
        },
        |_| Ok(true),
    )
    .unwrap()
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
            game_id: instance.game_id.to_string(),
            action: action.into(),
            override_warnings: action == "recover",
            ..Default::default()
        },
    )?;
    Ok(serde_json::from_str(&reply)?)
}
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
