//! Creates and edits Minecraft Instances for RPCs. Launcher-owned metadata is
//! never written: external instances keep LGMod's settings in their workspace.
use crate::{
    database::Database,
    java_runtimes, minecraft,
    minecraft_install::Upstream,
    minecraft_launch, minecraft_loaders,
    minecraft_versions::{self, Api},
    minecraft_workspace,
};
use anyhow::{Result, bail};
use lgm_core::{
    game_id::GameId,
    minecraft_instance::{Loader, ModLoader, Origin},
    minecraft_native::{self, NewInstance},
    minecraft_runtime::{RuntimeSettings, WindowSize},
    paths::AppPaths,
};
use lgm_proto::daemon as proto;
use std::sync::Arc;

const VANILLA: &str = "vanilla";

/// Missing fields fall back to `current`.
fn requested_loader(
    kind: &str,
    version: &str,
    current: Option<&ModLoader>,
) -> Result<Option<ModLoader>> {
    let kind = match kind {
        "" => match current {
            Some(loader) => loader.kind,
            None if version.is_empty() => return Ok(None),
            None => bail!("Choose a mod loader for version {version}"),
        },
        kind if kind.eq_ignore_ascii_case(VANILLA) => {
            if !version.is_empty() {
                bail!("Vanilla Minecraft has no loader version");
            }
            return Ok(None);
        }
        kind => kind.parse::<Loader>()?,
    };
    let version = match current {
        Some(loader) if version.is_empty() && loader.kind == kind => loader.version.clone(),
        _ if version.is_empty() => bail!("Choose a {} version", kind.label()),
        _ => version.to_owned(),
    };
    Ok(Some(ModLoader { kind, version }))
}

pub async fn create(
    paths: Arc<AppPaths>,
    database: Arc<Database>,
    request: proto::CreateMinecraftInstanceRequest,
    api: &Api,
) -> Result<proto::MinecraftInstance> {
    let new = NewInstance {
        loader: requested_loader(&request.loader, &request.loader_version, None)?,
        name: request.name,
        minecraft_version: request.minecraft_version,
    };
    minecraft_versions::ensure_exists(&paths, api, &new.minecraft_version).await?;
    tokio::task::spawn_blocking(move || {
        let _lock = minecraft_workspace::lock()?;
        let root = minecraft_native::instances_directory(&paths.data_dir);
        let instance = minecraft_native::create(&root, &new, |id| {
            Ok(database
                .minecraft_workspace(&format!("minecraft:{id}"))?
                .is_none())
        })?;
        Ok(minecraft::describe(&database, instance))
    })
    .await?
}

pub async fn update(
    paths: Arc<AppPaths>,
    database: Arc<Database>,
    request: proto::UpdateMinecraftInstanceRequest,
    api: &Api,
) -> Result<proto::MinecraftInstance> {
    let id: GameId = request.game_id.parse()?;
    match Origin::of(&id) {
        Some(Origin::Native) => {}
        Some(origin) => bail!(
            "{} owns this instance's metadata; LGMod does not change it",
            origin.owner()
        ),
        None => bail!("{id} is not a Minecraft instance"),
    }
    if !request.minecraft_version.is_empty() {
        minecraft_versions::ensure_exists(&paths, api, &request.minecraft_version).await?;
    }
    tokio::task::spawn_blocking(move || {
        let _lock = minecraft_workspace::lock()?;
        let instance = minecraft::resolve(&paths, &request.game_id, "")?;
        let workspace = minecraft_workspace::load(&database, &instance)?;
        minecraft_launch::ensure_none(&database, instance.game_id.as_str())?;
        minecraft_workspace::ensure_idle(&paths, &instance, &workspace)?;
        let instance = minecraft_native::edit(&instance, |manifest| {
            manifest.loader = requested_loader(
                &request.loader,
                &request.loader_version,
                manifest.loader.as_ref(),
            )?;
            if !request.name.is_empty() {
                manifest.name = request.name.trim().to_owned();
            }
            if !request.minecraft_version.is_empty() {
                manifest.minecraft_version = request.minecraft_version;
            }
            Ok(())
        })?;
        Ok(minecraft::describe(&database, instance))
    })
    .await?
}

pub fn runtime_settings(
    paths: &AppPaths,
    database: &Database,
    request: &proto::GetMinecraftRuntimeSettingsRequest,
) -> Result<proto::MinecraftRuntimeSettings> {
    let instance = minecraft::resolve(paths, &request.game_id, &request.instances_directory)?;
    Ok(message(minecraft_workspace::runtime_settings(
        database, &instance,
    )?))
}

pub fn set_runtime_settings(
    paths: &AppPaths,
    database: &Database,
    request: proto::SetMinecraftRuntimeSettingsRequest,
) -> Result<proto::MinecraftRuntimeSettings> {
    let settings = settings(request.settings.unwrap_or_default())?;
    settings.validate()?;
    settings.ensure_checked_output()?;
    let instance = minecraft::resolve(paths, &request.game_id, &request.instances_directory)?;
    // An unchanged path may have vanished since; that must not block other
    // edits. Inspecting Java is slow, so it happens before taking the lock.
    if let Some(java) = &settings.java_path
        && minecraft_workspace::runtime_settings(database, &instance)?
            .java_path
            .as_ref()
            != Some(java)
    {
        java_runtimes::check_override(paths, java)?;
    }
    let _lock = minecraft_workspace::lock()?;
    minecraft_workspace::adoption::ensure_none(database, instance.game_id.as_str())?;
    minecraft_launch::ensure_none(database, instance.game_id.as_str())?;
    let mut workspace = minecraft_workspace::load(database, &instance)?;
    minecraft_workspace::ensure_idle(paths, &instance, &workspace)?;
    if instance.origin() == Origin::Native {
        minecraft_native::edit(&instance, |manifest| {
            manifest.runtime = settings.clone();
            Ok(())
        })?;
    } else {
        workspace.runtime = settings.clone();
        minecraft_workspace::save(database, &instance, &workspace)?;
    }
    Ok(message(settings))
}

fn message(settings: RuntimeSettings) -> proto::MinecraftRuntimeSettings {
    let window = settings.window.unwrap_or(WindowSize {
        width: 0,
        height: 0,
    });
    proto::MinecraftRuntimeSettings {
        java_path: settings
            .java_path
            .map(|path| path.display().to_string())
            .unwrap_or_default(),
        min_memory_mb: settings.min_memory_mb.unwrap_or_default(),
        max_memory_mb: settings.max_memory_mb.unwrap_or_default(),
        jvm_arguments: settings.jvm_arguments,
        window_width: window.width,
        window_height: window.height,
    }
}
fn settings(message: proto::MinecraftRuntimeSettings) -> Result<RuntimeSettings> {
    let given = |value: u32| (value != 0).then_some(value);
    Ok(RuntimeSettings {
        java_path: (!message.java_path.is_empty()).then(|| message.java_path.into()),
        min_memory_mb: given(message.min_memory_mb),
        max_memory_mb: given(message.max_memory_mb),
        jvm_arguments: message.jvm_arguments,
        window: match (given(message.window_width), given(message.window_height)) {
            (Some(width), Some(height)) => Some(WindowSize { width, height }),
            (None, None) => None,
            _ => bail!("Set both the window width and height, or neither"),
        },
    })
}

pub async fn list_versions(
    paths: &AppPaths,
    api: &Api,
    refresh: bool,
) -> Result<proto::ListMinecraftVersionsReply> {
    let catalog = minecraft_versions::catalog(paths, api, refresh).await?;
    Ok(proto::ListMinecraftVersionsReply {
        versions: catalog
            .versions
            .into_iter()
            .map(|version| proto::MinecraftVersion {
                id: version.id,
                kind: version.kind,
                release_time: version.release_time,
            })
            .collect(),
        checked_at: catalog.checked_at,
        refresh_error: catalog.refresh_error.unwrap_or_default(),
    })
}

pub async fn list_loader_versions(
    paths: &AppPaths,
    upstream: &Upstream,
    request: proto::ListMinecraftLoaderVersionsRequest,
) -> Result<proto::ListMinecraftLoaderVersionsReply> {
    let versions = minecraft_loaders::versions(
        paths,
        upstream,
        request.loader.parse()?,
        &request.minecraft_version,
    )
    .await?;
    Ok(proto::ListMinecraftLoaderVersionsReply {
        available: versions.is_some(),
        versions: versions
            .unwrap_or_default()
            .into_iter()
            .map(|version| proto::MinecraftLoaderVersion {
                version: version.version,
                stable: version.stable,
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        DaemonService,
        minecraft_workspace::tests::{setup, write_curseforge, write_jar},
    };
    use lgm_proto::daemon::lgmd_server::Lgmd;
    use serde_json::{Value, json};
    use std::{
        fs,
        os::unix::fs::PermissionsExt,
        path::{Path, PathBuf},
    };
    use tonic::Request;

    struct Fixture {
        _temp: tempfile::TempDir,
        service: DaemonService,
        external: PathBuf,
    }
    impl Fixture {
        fn new() -> Self {
            let (temp, paths, database, external) = setup();
            minecraft_versions::tests::seed(&paths);
            Self {
                _temp: temp,
                service: DaemonService::fixture(paths, database),
                external,
            }
        }
        fn external(&self) -> String {
            self.external.display().to_string()
        }
        async fn create(&self, name: &str) -> proto::MinecraftInstance {
            self.service
                .create_minecraft_instance(Request::new(proto::CreateMinecraftInstanceRequest {
                    name: name.into(),
                    minecraft_version: "1.21.1".into(),
                    loader: "Fabric".into(),
                    loader_version: "0.16.0".into(),
                }))
                .await
                .unwrap()
                .into_inner()
        }
        async fn update(
            &self,
            request: proto::UpdateMinecraftInstanceRequest,
        ) -> Result<proto::MinecraftInstance, String> {
            self.service
                .update_minecraft_instance(Request::new(request))
                .await
                .map(tonic::Response::into_inner)
                .map_err(|status| status.message().to_owned())
        }
        async fn list(&self) -> Vec<proto::MinecraftInstance> {
            self.service
                .list_minecraft_instances(Request::new(proto::ListMinecraftInstancesRequest {
                    instances_directory: self.external(),
                }))
                .await
                .unwrap()
                .into_inner()
                .instances
        }
        async fn set(
            &self,
            game_id: &str,
            settings: proto::MinecraftRuntimeSettings,
        ) -> Result<proto::MinecraftRuntimeSettings, String> {
            self.service
                .set_minecraft_runtime_settings(Request::new(
                    proto::SetMinecraftRuntimeSettingsRequest {
                        game_id: game_id.into(),
                        instances_directory: self.external(),
                        settings: Some(settings),
                    },
                ))
                .await
                .map(tonic::Response::into_inner)
                .map_err(|status| status.message().to_owned())
        }
        async fn get(&self, game_id: &str) -> proto::MinecraftRuntimeSettings {
            self.service
                .get_minecraft_runtime_settings(Request::new(
                    proto::GetMinecraftRuntimeSettingsRequest {
                        game_id: game_id.into(),
                        instances_directory: self.external(),
                    },
                ))
                .await
                .unwrap()
                .into_inner()
        }
        async fn workspace(
            &self,
            request: proto::MinecraftWorkspaceRequest,
        ) -> Result<Value, String> {
            self.service
                .minecraft_workspace(Request::new(request))
                .await
                .map(|reply| serde_json::from_str(&reply.into_inner().workspace_json).unwrap())
                .map_err(|status| status.message().to_owned())
        }
    }
    /// Settings naming an installed-looking Java that is inspected, never run.
    fn example(fixture: &Fixture) -> proto::MinecraftRuntimeSettings {
        let home = fixture.external.with_file_name("java-21");
        fs::create_dir_all(home.join("bin")).unwrap();
        fs::create_dir_all(home.join("lib")).unwrap();
        fs::write(home.join("lib/libawt_xawt.so"), "").unwrap();
        fs::write(
            home.join("release"),
            format!(
                "JAVA_VERSION=\"21.0.5\"\nOS_ARCH=\"{}\"\n",
                std::env::consts::ARCH
            ),
        )
        .unwrap();
        let java = home.join("bin/java");
        fs::copy("/bin/true", &java).unwrap();
        fs::set_permissions(&java, fs::Permissions::from_mode(0o755)).unwrap();
        proto::MinecraftRuntimeSettings {
            java_path: java.display().to_string(),
            min_memory_mb: 1024,
            max_memory_mb: 4096,
            jvm_arguments: vec!["-XX:+UseG1GC".into(), "-Dname=a value".into()],
            window_width: 1280,
            window_height: 720,
        }
    }

    #[tokio::test]
    async fn a_new_instance_is_listed_beside_external_ones_and_accepts_mods_at_once() {
        let fixture = Fixture::new();
        let created = fixture.create("My pack").await;
        assert!(created.game_id.starts_with("minecraft:my-pack-"));
        assert_eq!(created.origin, "native");
        assert_eq!(
            (created.loader_id.as_str(), created.loader_version.as_str()),
            ("fabric", "0.16.0")
        );
        assert!(created.can_import);
        let listed = fixture.list().await;
        assert_eq!(
            listed.iter().map(|i| i.origin.as_str()).collect::<Vec<_>>(),
            ["native", "prism", "prism"]
        );
        let jar = fixture.external.join("new.jar");
        write_jar(&jar, "example", json!({"minecraft":"1.21.1"}));
        let request = |action: &str| proto::MinecraftWorkspaceRequest {
            game_id: created.game_id.clone(),
            action: action.into(),
            ..Default::default()
        };
        let snapshot = fixture
            .workspace(proto::MinecraftWorkspaceRequest {
                path: jar.display().to_string(),
                payload_kind: "mods".into(),
                ..request("import")
            })
            .await
            .unwrap();
        assert_eq!(snapshot["managedMods"][0]["filename"], "new.jar");
        assert_eq!(snapshot["inventory"]["issues"], json!([]));
        // Preparing restores a folder the user removed, whether or not this
        // loader can be launched yet.
        let shaders = Path::new(&created.game_directory).join("shaderpacks");
        fs::remove_dir(&shaders).unwrap();
        let _ = fixture.workspace(request("prepare")).await;
        assert!(shaders.is_dir());
    }

    #[tokio::test]
    async fn creation_needs_a_listed_version_and_a_complete_loader() {
        let fixture = Fixture::new();
        for (minecraft_version, loader, loader_version, reason) in [
            ("1.21.1", "fabric", "", "Choose a Fabric version"),
            ("1.21.1", "vanilla", "1", "no loader version"),
            ("1.21.1", "", "1", "Choose a mod loader"),
            ("1.21.1", "rift", "1", "Unknown mod loader"),
            ("1.21.1", "forge", "../1", "valid Forge version"),
        ] {
            let status = fixture
                .service
                .create_minecraft_instance(Request::new(proto::CreateMinecraftInstanceRequest {
                    name: "Pack".into(),
                    minecraft_version: minecraft_version.into(),
                    loader: loader.into(),
                    loader_version: loader_version.into(),
                }))
                .await
                .unwrap_err();
            assert!(status.message().contains(reason), "{}", status.message());
        }
        let offline = Api::at("http://127.0.0.1:1/").unwrap();
        let unknown = create(
            fixture.service.paths.clone(),
            fixture.service.database.clone(),
            proto::CreateMinecraftInstanceRequest {
                name: "Pack".into(),
                minecraft_version: "9.9".into(),
                ..Default::default()
            },
            &offline,
        )
        .await
        .unwrap_err();
        assert!(unknown.to_string().contains("Minecraft 9.9"));
        assert_eq!(fixture.list().await.len(), 2);
    }

    #[tokio::test]
    async fn native_metadata_can_be_edited_and_external_metadata_cannot() {
        let fixture = Fixture::new();
        let created = fixture.create("Pack").await;
        let change = || proto::UpdateMinecraftInstanceRequest {
            game_id: created.game_id.clone(),
            ..Default::default()
        };
        let renamed = fixture
            .update(proto::UpdateMinecraftInstanceRequest {
                name: " Renamed ".into(),
                ..change()
            })
            .await
            .unwrap();
        assert_eq!(renamed.name, "Renamed");
        assert_eq!(renamed.loader_version, "0.16.0");
        let moved = fixture
            .update(proto::UpdateMinecraftInstanceRequest {
                minecraft_version: "1.20.1".into(),
                loader_version: "0.17.0".into(),
                ..change()
            })
            .await
            .unwrap();
        assert_eq!(
            (
                moved.minecraft_version.as_str(),
                moved.loader.as_str(),
                moved.loader_version.as_str()
            ),
            ("1.20.1", "Fabric", "0.17.0")
        );
        let error = fixture
            .update(proto::UpdateMinecraftInstanceRequest {
                loader: "quilt".into(),
                ..change()
            })
            .await
            .unwrap_err();
        assert!(error.contains("Choose a Quilt version"));
        let vanilla = fixture
            .update(proto::UpdateMinecraftInstanceRequest {
                loader: "vanilla".into(),
                ..change()
            })
            .await
            .unwrap();
        assert_eq!(
            (vanilla.loader.as_str(), vanilla.loader_version.as_str()),
            ("Vanilla", "")
        );
        assert_eq!(vanilla.name, "Renamed");
        assert_eq!(vanilla.instance_directory, created.instance_directory);
        assert!(
            fixture
                .update(proto::UpdateMinecraftInstanceRequest {
                    game_id: "prism:1091500".into(),
                    name: "Taken over".into(),
                    ..Default::default()
                })
                .await
                .unwrap_err()
                .contains("does not change it")
        );
    }

    #[tokio::test]
    async fn runtime_settings_persist_for_every_origin_without_touching_launcher_files() {
        let fixture = Fixture::new();
        let native = fixture.create("Pack").await.game_id;
        let curseforge = write_curseforge(&fixture.external, "cursed");
        let prism = fixture.external.join("1091500");
        let owned = [
            prism.join("instance.cfg"),
            prism.join("mmc-pack.json"),
            curseforge.join("minecraftinstance.json"),
        ];
        let state = || {
            owned
                .iter()
                .map(|path| {
                    use std::os::unix::fs::MetadataExt;
                    let metadata = path.metadata().unwrap();
                    (
                        fs::read(path).unwrap(),
                        metadata.ino(),
                        metadata.mtime_nsec(),
                    )
                })
                .collect::<Vec<_>>()
        };
        let before = state();
        for id in [native.as_str(), "prism:1091500", "curseforge:cursed"] {
            assert_eq!(fixture.get(id).await, Default::default(), "{id}");
            assert_eq!(
                fixture.set(id, example(&fixture)).await.unwrap(),
                example(&fixture)
            );
        }
        // Another instance is unaffected, and other actions keep the settings.
        assert_eq!(fixture.get("prism:other").await, Default::default());
        let snapshot = fixture
            .workspace(proto::MinecraftWorkspaceRequest {
                game_id: "prism:1091500".into(),
                instances_directory: fixture.external(),
                action: "enable_all".into(),
                enabled: true,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(
            snapshot["runtimeSettings"],
            json!({"javaPath":example(&fixture).java_path,"minMemoryMb":1024,"maxMemoryMb":4096,"jvmArguments":["-XX:+UseG1GC","-Dname=a value"],"window":{"width":1280,"height":720}})
        );
        assert!(snapshot["systemMemoryMb"].as_u64().unwrap() > 0);
        let reopened = Database::open(&fixture.service.paths.database).unwrap();
        for id in [native.as_str(), "prism:1091500", "curseforge:cursed"] {
            let request = proto::GetMinecraftRuntimeSettingsRequest {
                game_id: id.into(),
                instances_directory: fixture.external(),
            };
            assert_eq!(
                runtime_settings(&fixture.service.paths, &reopened, &request).unwrap(),
                example(&fixture)
            );
        }
        for instance in fixture.list().await {
            assert_eq!(
                instance.java_override,
                if instance.game_id == "prism:other" {
                    String::new()
                } else {
                    example(&fixture).java_path
                }
            );
        }
        assert_eq!(state(), before);
        // An empty message clears every override again.
        fixture
            .set("prism:1091500", Default::default())
            .await
            .unwrap();
        assert_eq!(fixture.get("prism:1091500").await, Default::default());
    }

    #[tokio::test]
    async fn unusable_runtime_settings_change_nothing() {
        let fixture = Fixture::new();
        let id = fixture.create("Pack").await.game_id;
        fixture.set(&id, example(&fixture)).await.unwrap();
        for (settings, reason) in [
            (
                proto::MinecraftRuntimeSettings {
                    java_path: "/no/such/java".into(),
                    ..example(&fixture)
                },
                "no Java at this path",
            ),
            (
                proto::MinecraftRuntimeSettings {
                    java_path: "/etc/passwd".into(),
                    ..example(&fixture)
                },
                "cannot be used",
            ),
            (
                proto::MinecraftRuntimeSettings {
                    max_memory_mb: 512,
                    ..example(&fixture)
                },
                "larger than the maximum",
            ),
            (
                proto::MinecraftRuntimeSettings {
                    window_height: 0,
                    ..example(&fixture)
                },
                "width and height",
            ),
            (
                proto::MinecraftRuntimeSettings {
                    jvm_arguments: vec!["-Xmx1G".into()],
                    ..example(&fixture)
                },
                "memory settings",
            ),
            (
                proto::MinecraftRuntimeSettings {
                    jvm_arguments: vec!["-XX:ErrorFile=/tmp/hs.log".into()],
                    ..example(&fixture)
                },
                "ErrorFile",
            ),
        ] {
            let error = fixture.set(&id, settings).await.unwrap_err();
            assert!(error.contains(reason), "{error}");
        }
        assert_eq!(fixture.get(&id).await, example(&fixture));
        // A saved Java that was removed later does not block other changes.
        let saved = example(&fixture);
        fs::remove_file(&saved.java_path).unwrap();
        let smaller = proto::MinecraftRuntimeSettings {
            max_memory_mb: 2048,
            ..saved
        };
        assert_eq!(fixture.set(&id, smaller.clone()).await.unwrap(), smaller);
    }

    #[tokio::test]
    async fn an_unfinished_session_blocks_edits() {
        let fixture = Fixture::new();
        let created = fixture.create("Pack").await;
        fixture
            .service
            .database
            .save_minecraft_workspace(
                &created.game_id,
                &created.instance_directory,
                &json!({"mods":[],"external":{},"configurations":[],"prepared":null,"sessions":["interrupted"]}).to_string(),
            )
            .unwrap();
        assert!(
            fixture
                .set(&created.game_id, example(&fixture))
                .await
                .unwrap_err()
                .contains("finish or recover")
        );
        assert!(
            fixture
                .update(proto::UpdateMinecraftInstanceRequest {
                    game_id: created.game_id.clone(),
                    name: "Other".into(),
                    ..Default::default()
                })
                .await
                .unwrap_err()
                .contains("finish or recover")
        );
    }

    #[tokio::test]
    async fn pickers_get_cached_versions_and_vanilla_has_no_loader_versions() {
        let fixture = Fixture::new();
        let versions = fixture
            .service
            .list_minecraft_versions(Request::new(proto::ListMinecraftVersionsRequest {
                refresh: false,
            }))
            .await
            .unwrap()
            .into_inner();
        assert_eq!(
            versions
                .versions
                .iter()
                .map(|v| (v.id.as_str(), v.kind.as_str()))
                .collect::<Vec<_>>(),
            [
                ("24w33a", "snapshot"),
                ("1.21.1", "release"),
                ("1.20.1", "release")
            ]
        );
        let loaders = |loader: &str| {
            Request::new(proto::ListMinecraftLoaderVersionsRequest {
                loader: loader.into(),
                minecraft_version: "1.21.1".into(),
            })
        };
        assert!(
            fixture
                .service
                .list_minecraft_loader_versions(loaders("vanilla"))
                .await
                .is_err()
        );
    }
}
