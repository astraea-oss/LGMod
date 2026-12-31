//! Desktop commands that create and configure Minecraft Instances.
use crate::{MinecraftInstance, connect_or_start};
use lgm_core::{game_id::GameId, paths::AppPaths};
use lgm_proto::{
    API_VERSION,
    daemon::{self as proto, PingRequest, lgmd_client::LgmdClient},
};
use serde::{Deserialize, Serialize};
use tonic::{Response, Status, transport::Channel};

async fn client() -> Result<LgmdClient<Channel>, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let ping = reply(
        client
            .ping(PingRequest {
                client_api_version: API_VERSION,
                client_name: "lgmod-desktop-minecraft".into(),
            })
            .await,
    )?;
    if !ping.compatible {
        return Err(format!(
            "Minecraft instances need API {API_VERSION}; restart the updated idle service and app together."
        ));
    }
    Ok(client)
}
fn reply<T>(result: Result<Response<T>, Status>) -> Result<T, String> {
    result
        .map(Response::into_inner)
        .map_err(|error| error.message().to_owned())
}

#[tauri::command]
pub async fn create_minecraft_instance(
    name: String,
    minecraft_version: String,
    loader: String,
    loader_version: String,
) -> Result<MinecraftInstance, String> {
    let request = proto::CreateMinecraftInstanceRequest {
        name,
        minecraft_version,
        loader,
        loader_version,
    };
    reply(client().await?.create_minecraft_instance(request).await).map(Into::into)
}

#[tauri::command]
pub async fn update_minecraft_instance(
    game_id: GameId,
    name: String,
    minecraft_version: String,
    loader: String,
    loader_version: String,
) -> Result<MinecraftInstance, String> {
    let request = proto::UpdateMinecraftInstanceRequest {
        game_id: game_id.to_string(),
        name,
        minecraft_version,
        loader,
        loader_version,
    };
    reply(client().await?.update_minecraft_instance(request).await).map(Into::into)
}

/// Same shape as `runtimeSettings` in the workspace snapshot.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeSettings {
    java_path: Option<String>,
    min_memory_mb: Option<u32>,
    max_memory_mb: Option<u32>,
    jvm_arguments: Vec<String>,
    window: Option<WindowSize>,
}
#[derive(Deserialize, Serialize)]
pub struct WindowSize {
    width: u32,
    height: u32,
}

#[tauri::command]
pub async fn set_minecraft_runtime_settings(
    game_id: GameId,
    instances_directory: String,
    settings: RuntimeSettings,
) -> Result<(), String> {
    let (window_width, window_height) = settings
        .window
        .map(|window| (window.width, window.height))
        .unwrap_or_default();
    let request = proto::SetMinecraftRuntimeSettingsRequest {
        game_id: game_id.to_string(),
        instances_directory,
        settings: Some(proto::MinecraftRuntimeSettings {
            java_path: settings.java_path.unwrap_or_default(),
            min_memory_mb: settings.min_memory_mb.unwrap_or_default(),
            max_memory_mb: settings.max_memory_mb.unwrap_or_default(),
            jvm_arguments: settings.jvm_arguments,
            window_width,
            window_height,
        }),
    };
    reply(
        client()
            .await?
            .set_minecraft_runtime_settings(request)
            .await,
    )
    .map(|_| ())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Versions {
    versions: Vec<Version>,
    refresh_error: String,
}
#[derive(Serialize)]
pub struct Version {
    id: String,
    kind: String,
}

#[tauri::command]
pub async fn minecraft_versions(refresh: bool) -> Result<Versions, String> {
    let request = proto::ListMinecraftVersionsRequest { refresh };
    let list = reply(client().await?.list_minecraft_versions(request).await)?;
    Ok(Versions {
        versions: list
            .versions
            .into_iter()
            .map(|version| Version {
                id: version.id,
                kind: version.kind,
            })
            .collect(),
        refresh_error: list.refresh_error,
    })
}

#[derive(Serialize)]
pub struct LoaderVersions {
    available: bool,
    versions: Vec<LoaderVersion>,
}
#[derive(Serialize)]
pub struct LoaderVersion {
    version: String,
    stable: bool,
}

#[tauri::command]
pub async fn minecraft_loader_versions(
    loader: String,
    minecraft_version: String,
) -> Result<LoaderVersions, String> {
    let request = proto::ListMinecraftLoaderVersionsRequest {
        loader,
        minecraft_version,
    };
    let list = reply(
        client()
            .await?
            .list_minecraft_loader_versions(request)
            .await,
    )?;
    Ok(LoaderVersions {
        available: list.available,
        versions: list
            .versions
            .into_iter()
            .map(|version| LoaderVersion {
                version: version.version,
                stable: version.stable,
            })
            .collect(),
    })
}
