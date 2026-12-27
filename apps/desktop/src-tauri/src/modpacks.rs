//! Taking over instances, importing modpacks, and the CurseForge API key.
use super::*;
use lgm_proto::daemon::{
    CurseForgeKey, GetCurseForgeKeyRequest, PreviewMinecraftModpackRequest,
    SetCurseForgeKeyRequest, StartMinecraftAdoptionRequest, StartMinecraftModpackImportRequest,
};

#[tauri::command]
pub(super) async fn start_minecraft_adoption(
    game_id: GameId,
    instances_directory: String,
    instance_directory: String,
    move_files: bool,
) -> Result<OperationSummary, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    client
        .start_minecraft_adoption(StartMinecraftAdoptionRequest {
            game_id: game_id.to_string(),
            instances_directory,
            instance_directory,
            move_files,
        })
        .await
        .map(|operation| operation_summary(operation.into_inner()))
        .map_err(|error| error.message().to_owned())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Modpack {
    format: String,
    name: String,
    version: String,
    minecraft_version: String,
    loader: String,
    loader_version: String,
    file_count: u32,
    optional_files: Vec<String>,
    notes: Vec<String>,
}

#[tauri::command]
pub(super) async fn preview_minecraft_modpack(path: String) -> Result<Modpack, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let pack = client
        .preview_minecraft_modpack(PreviewMinecraftModpackRequest { path })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    Ok(Modpack {
        format: pack.format,
        name: pack.name,
        version: pack.version,
        minecraft_version: pack.minecraft_version,
        loader: pack.loader,
        loader_version: pack.loader_version,
        file_count: pack.file_count,
        optional_files: pack.optional_files,
        notes: pack.notes,
    })
}

#[tauri::command]
pub(super) async fn start_minecraft_modpack_import(
    path: String,
    name: String,
    skip_files: Vec<String>,
) -> Result<OperationSummary, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    client
        .start_minecraft_modpack_import(StartMinecraftModpackImportRequest {
            path,
            name,
            skip_files,
        })
        .await
        .map(|operation| operation_summary(operation.into_inner()))
        .map_err(|error| error.message().to_owned())
}

/// The key itself never comes back from the daemon.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct KeyStatus {
    storage: String,
    storage_confirmation_required: bool,
    detail: String,
}
impl From<CurseForgeKey> for KeyStatus {
    fn from(key: CurseForgeKey) -> Self {
        Self {
            storage: key.storage,
            storage_confirmation_required: key.storage_confirmation_required,
            detail: key.detail,
        }
    }
}

#[tauri::command]
pub(super) async fn curse_forge_key() -> Result<KeyStatus, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    client
        .get_curse_forge_key(GetCurseForgeKeyRequest {})
        .await
        .map(|key| key.into_inner().into())
        .map_err(|error| error.message().to_owned())
}

#[tauri::command]
pub(super) async fn set_curse_forge_key(
    key: String,
    allow_file_storage: bool,
) -> Result<KeyStatus, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    client
        .set_curse_forge_key(SetCurseForgeKeyRequest {
            key,
            allow_file_storage,
        })
        .await
        .map(|key| key.into_inner().into())
        .map_err(|error| error.message().to_owned())
}

/// Opens the page of a missing file, or one the modpack itself lists. The
/// address comes from the daemon, not from the window.
#[tauri::command]
pub(super) async fn open_minecraft_download_page(
    game_id: GameId,
    instances_directory: String,
    download_id: Option<String>,
    link: Option<usize>,
) -> Result<(), String> {
    let snapshot = minecraft_workspace(
        game_id,
        Some(instances_directory),
        "inspect".into(),
        None,
        None,
        None,
        None,
        None,
        None,
    )
    .await?;
    let entry = match (&download_id, link) {
        (Some(id), _) => snapshot["manualDownloads"]
            .as_array()
            .and_then(|downloads| downloads.iter().find(|item| item["id"] == *id)),
        (None, Some(index)) => snapshot["manualLinks"].get(index),
        (None, None) => None,
    };
    let url = entry
        .and_then(|entry| entry["url"].as_str())
        .filter(|url| url.starts_with("https://www.curseforge.com/"))
        .ok_or("This download is no longer missing")?;
    std::process::Command::new("xdg-open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("Open CurseForge in browser: {error}"))?;
    Ok(())
}
