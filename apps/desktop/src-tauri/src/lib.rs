mod minecraft_instances;

use std::{path::Path, process::Stdio, time::Duration};

use lgm_core::{
    game_id::GameId,
    integration::{Capabilities, GameIntegration, Integration},
    paths::AppPaths,
    steam::{self, LibraryArt},
};
use lgm_proto::daemon::{
    FindModMatchesRequest, MergeModsRequest, ModConfigurationRequest, ModVersionRequest,
    SaveModConfigurationRequest, SetAllModsEnabledRequest,
};
use lgm_proto::{
    API_VERSION,
    daemon::{
        ActivateRequest, CancelOperationRequest, DeactivateRequest, GetModRequest,
        GetOperationRequest, ImportArchiveRequest, ListConflictsRequest, ListGamesRequest,
        ListModsRequest, PingRequest, PreparationStatusRequest, RemoveModRequest, RenameModRequest,
        SessionRequest, SetConflictWinnerRequest, SetModEnabledRequest, StartPrepareRequest,
        StatusRequest, VerifyGenerationRequest, lgmd_client::LgmdClient,
    },
};
use serde::Serialize;

mod accounts;
mod java;
mod launch;
mod modpacks;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ConfigurationSummary {
    id: String,
    name: String,
    created_at: u64,
    mod_count: u32,
    enabled_count: u32,
}
fn configuration_summary(value: lgm_proto::daemon::ModConfiguration) -> ConfigurationSummary {
    ConfigurationSummary {
        id: value.id,
        name: value.name,
        created_at: value.created_at,
        mod_count: value.mod_count,
        enabled_count: value.enabled_count,
    }
}

#[tauri::command]
async fn mod_configurations(game_id: GameId) -> Result<Vec<ConfigurationSummary>, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let result = client
        .list_mod_configurations(ListModsRequest {
            game_app_id: game_id.to_string(),
        })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    Ok(result
        .configurations
        .into_iter()
        .map(configuration_summary)
        .collect())
}

#[tauri::command]
async fn save_mod_configuration(
    game_id: GameId,
    name: String,
) -> Result<ConfigurationSummary, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let result = client
        .save_mod_configuration(SaveModConfigurationRequest {
            game_app_id: game_id.to_string(),
            name,
        })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    Ok(configuration_summary(result))
}

#[tauri::command]
async fn apply_mod_configuration(game_id: GameId, configuration_id: String) -> Result<(), String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    client
        .apply_mod_configuration(ModConfigurationRequest {
            game_app_id: game_id.to_string(),
            configuration_id,
        })
        .await
        .map_err(|error| error.message().to_owned())?;
    Ok(())
}

#[tauri::command]
async fn delete_mod_configuration(
    game_id: GameId,
    configuration_id: String,
) -> Result<Vec<ConfigurationSummary>, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let result = client
        .delete_mod_configuration(ModConfigurationRequest {
            game_app_id: game_id.to_string(),
            configuration_id,
        })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    Ok(result
        .configurations
        .into_iter()
        .map(configuration_summary)
        .collect())
}

#[tauri::command]
async fn set_all_mods_enabled(game_id: GameId, enabled: bool) -> Result<(), String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    client
        .set_all_mods_enabled(SetAllModsEnabledRequest {
            game_app_id: game_id.to_string(),
            enabled,
        })
        .await
        .map_err(|error| error.message().to_owned())?;
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DaemonStatus {
    connected: bool,
    compatible: bool,
    daemon_version: String,
    api_version: u32,
    state: String,
    socket_path: String,
    database_path: String,
    error: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GameSummary {
    game_id: GameId,
    capabilities: Capabilities,
    name: String,
    platform: String,
    install_path: String,
    build_id: String,
    runtime: String,
    state: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LibrarySnapshot {
    daemon: DaemonStatus,
    /// The game whose mods, conflicts, plan and session this snapshot describes.
    integration_game_id: GameId,
    games: Vec<GameSummary>,
    mods: Vec<ModSummary>,
    conflicts: Vec<ConflictSummary>,
    preparation: PreparationSummary,
    session: SessionSummary,
    settings: Vec<SettingsSummary>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MinecraftLibrary {
    instances_directory: String,
    instances: Vec<MinecraftInstance>,
    issues: Vec<MinecraftDiscoveryIssue>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MinecraftInstance {
    game_id: String,
    origin: String,
    capabilities: MinecraftCapabilities,
    instance_id: String,
    name: String,
    instance_directory: String,
    game_directory: String,
    minecraft_version: String,
    loader: String,
    loader_id: String,
    loader_version: String,
    java_override: String,
    warnings: Vec<String>,
    can_import: bool,
    can_launch: bool,
    last_played: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MinecraftCapabilities {
    can_edit_metadata: bool,
    can_launch_direct: bool,
    can_launch_prism: bool,
    can_adopt: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MinecraftDiscoveryIssue {
    instance_id: String,
    detail: String,
}

#[tauri::command]
async fn minecraft_library(
    instances_directory: Option<String>,
) -> Result<MinecraftLibrary, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let ping = client
        .ping(PingRequest {
            client_api_version: API_VERSION,
            client_name: "lgmod-desktop-minecraft".into(),
        })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    if !ping.compatible {
        return Err(format!(
            "Minecraft discovery needs lgmd API {API_VERSION}; the running service is API {}. Rebuild, then close any game and restart LGMod's service.",
            ping.api_version
        ));
    }
    let result = client
        .list_minecraft_instances(lgm_proto::daemon::ListMinecraftInstancesRequest {
            instances_directory: instances_directory.unwrap_or_default(),
        })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    Ok(MinecraftLibrary {
        instances_directory: result.instances_directory,
        instances: result
            .instances
            .into_iter()
            .map(MinecraftInstance::from)
            .collect(),
        issues: result
            .issues
            .into_iter()
            .map(|issue| MinecraftDiscoveryIssue {
                instance_id: issue.instance_id,
                detail: issue.detail,
            })
            .collect(),
    })
}

impl From<lgm_proto::daemon::MinecraftInstance> for MinecraftInstance {
    fn from(instance: lgm_proto::daemon::MinecraftInstance) -> Self {
        Self {
            game_id: instance.game_id,
            origin: instance.origin,
            capabilities: capabilities(instance.capabilities.unwrap_or_default()),
            instance_id: instance.instance_id,
            name: instance.name,
            instance_directory: instance.instance_directory,
            game_directory: instance.game_directory,
            minecraft_version: instance.minecraft_version,
            loader: instance.loader,
            loader_id: instance.loader_id,
            loader_version: instance.loader_version,
            java_override: instance.java_override,
            warnings: instance.warnings,
            can_import: instance.can_import,
            can_launch: instance.can_launch,
            last_played: instance.last_played,
        }
    }
}

fn capabilities(value: lgm_proto::daemon::MinecraftCapabilities) -> MinecraftCapabilities {
    MinecraftCapabilities {
        can_edit_metadata: value.can_edit_metadata,
        can_launch_direct: value.can_launch_direct,
        can_launch_prism: value.can_launch_prism,
        can_adopt: value.can_adopt,
    }
}

#[tauri::command]
async fn delete_minecraft_instance(
    instances_directory: String,
    instance_id: String,
    instance_directory: String,
    game_id: GameId,
) -> Result<(), String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let ping = client
        .ping(PingRequest {
            client_api_version: API_VERSION,
            client_name: "lgmod-desktop-minecraft".into(),
        })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    if !ping.compatible {
        return Err(format!(
            "Instance deletion needs API {API_VERSION}; restart the updated idle service and app together."
        ));
    }
    client
        .delete_minecraft_instance(lgm_proto::daemon::DeleteMinecraftInstanceRequest {
            instances_directory,
            instance_id,
            instance_directory,
            game_id: game_id.to_string(),
        })
        .await
        .map_err(|error| error.message().to_owned())?;
    Ok(())
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn minecraft_workspace(
    game_id: GameId,
    instances_directory: Option<String>,
    action: String,
    path: Option<String>,
    mod_id: Option<String>,
    enabled: Option<bool>,
    name: Option<String>,
    payload_kind: Option<String>,
    override_warnings: Option<bool>,
) -> Result<serde_json::Value, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let ping = client
        .ping(PingRequest {
            client_api_version: API_VERSION,
            client_name: "lgmod-desktop-minecraft".into(),
        })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    if !ping.compatible {
        return Err(format!(
            "Minecraft management needs API {API_VERSION}; restart the updated idle service and app together."
        ));
    }
    let reply = client
        .minecraft_workspace(lgm_proto::daemon::MinecraftWorkspaceRequest {
            game_id: game_id.to_string(),
            instances_directory: instances_directory.unwrap_or_default(),
            action,
            path: path.unwrap_or_default(),
            mod_id: mod_id.unwrap_or_default(),
            enabled: enabled.unwrap_or_default(),
            name: name.unwrap_or_default(),
            payload_kind: payload_kind.unwrap_or_default(),
            override_warnings: override_warnings.unwrap_or_default(),
        })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    serde_json::from_str(&reply.workspace_json).map_err(|error| error.to_string())
}

#[tauri::command]
async fn open_minecraft_modrinth_page(
    game_id: GameId,
    instances_directory: Option<String>,
    mod_id: String,
    version: bool,
) -> Result<(), String> {
    let snapshot = minecraft_workspace(
        game_id,
        instances_directory,
        "inspect".into(),
        None,
        None,
        None,
        None,
        None,
        None,
    )
    .await?;
    let matched = &snapshot["modrinthSources"][&mod_id]["version"];
    let valid = |value: &serde_json::Value| {
        value
            .as_str()
            .filter(|id| {
                !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric())
            })
            .map(str::to_owned)
    };
    let project_id = valid(&matched["projectId"]).ok_or("Identify this mod's source first")?;
    let mut url = format!("https://modrinth.com/project/{project_id}");
    if version {
        let version_id = valid(&matched["versionId"]).ok_or("No confirmed Modrinth version")?;
        url.push_str(&format!("/version/{version_id}"));
    }
    std::process::Command::new("xdg-open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("Open Modrinth in browser: {error}"))?;
    Ok(())
}

#[derive(Serialize)]
struct SettingsSummary {
    owner: String,
    name: String,
    state: String,
    reason: String,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct SessionSummary {
    game_id: String,
    id: String,
    generation_id: String,
    state: String,
    mount_root: String,
    worker_pid: u32,
    error: String,
    present: bool,
    launch_state: String,
    launch_options: String,
    output_root: String,
    report_json: String,
    report_path: String,
    report_saved_at: u64,
    current_policy_version: u32,
    startup_progress: Option<lgm_core::startup::Progress>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ModSummary {
    id: String,
    name: String,
    enabled: bool,
    version_id: String,
    archive_hash: String,
    file_count: u32,
    installed_at: u64,
    source_version: String,
    nexus_mod_id: u64,
    archive_format: String,
    nexus_category: String,
    nexus_update: Option<NexusUpdateSummary>,
    version_count: u32,
    version_label: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ModVersionSummary {
    id: String,
    archive_hash: String,
    archive_format: String,
    imported_at: u64,
    file_count: u32,
    original_filename: String,
    archive_size: u64,
    version: String,
    version_from_filename: bool,
    nexus_file_id: u64,
    active: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ModMatchSummary {
    mod_id: String,
    mod_name: String,
    version: String,
    confidence: String,
    reasons: Vec<String>,
    shared_files: u32,
    added_files: u32,
    removed_files: u32,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DuplicateModSummary {
    source_mod_id: String,
    target: ModMatchSummary,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct NexusUpdateSummary {
    checked_at: u64,
    nexus_mod_id: u64,
    installed_file_id: u64,
    installed_version: String,
    state: String,
    reason: String,
    latest: Option<NexusUpdateFileSummary>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct NexusUpdateFileSummary {
    file_id: u64,
    name: String,
    version: String,
    category: String,
    uploaded_at: u64,
    changelog: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ModFileSummary {
    source_path: String,
    destination: String,
    kind: String,
    content_sha256: String,
    size: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ModDetails {
    r#mod: ModSummary,
    files: Vec<ModFileSummary>,
    source: Option<ImportSourceSummary>,
    nexus: Option<NexusSourceSummary>,
    versions: Vec<ModVersionSummary>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct NexusSourceSummary {
    md5: String,
    checked_at: u64,
    selected_file_id: u64,
    candidates: Vec<NexusCandidateSummary>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct NexusCandidateSummary {
    game_domain: String,
    mod_id: u64,
    file_id: u64,
    mod_name: String,
    file_name: String,
    version: String,
}

fn nexus_summary(source: lgm_proto::daemon::NexusSource) -> NexusSourceSummary {
    NexusSourceSummary {
        md5: source.md5,
        checked_at: source.checked_at,
        selected_file_id: source.selected_file_id,
        candidates: source
            .candidates
            .into_iter()
            .map(|c| NexusCandidateSummary {
                game_domain: c.game_domain,
                mod_id: c.mod_id,
                file_id: c.file_id,
                mod_name: c.mod_name,
                file_name: c.file_name,
                version: c.version,
            })
            .collect(),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ImportSourceSummary {
    kind: String,
    original_path: String,
    original_filename: String,
    archive_size: u64,
    imported_at: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ConflictProviderSummary {
    mod_id: String,
    mod_name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ConflictSummary {
    destination: String,
    winner_mod_id: String,
    providers: Vec<ConflictProviderSummary>,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct PreparationSummary {
    prepared: bool,
    generation_id: String,
    baseline_id: String,
    baseline_identity_sha256: String,
    game_build_id: String,
    baseline_file_count: u64,
    baseline_total_size: u64,
    entry_count: u32,
    state: String,
    baseline_created: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OperationSummary {
    id: String,
    kind: String,
    state: String,
    completed_units: u64,
    total_units: u64,
    message: String,
    error: String,
    result_id: String,
    cancel_requested: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct VerificationSummary {
    valid: bool,
    generation_id: String,
    entry_count: u32,
    checks: Vec<String>,
    error: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ArchiveFilePreview {
    source_path: String,
    destination: String,
    kind: String,
    size: u64,
    recognized: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ArchivePreview {
    archive_path: String,
    suggested_name: String,
    format: String,
    sha256: String,
    archive_size: u64,
    unpacked_size: u64,
    entry_count: u32,
    recognized_count: u32,
    files: Vec<ArchiveFilePreview>,
    warnings: Vec<String>,
    can_import: bool,
}

#[tauri::command]
async fn library_snapshot() -> LibrarySnapshot {
    match library_snapshot_inner().await {
        Ok(snapshot) => snapshot,
        Err(error) => LibrarySnapshot {
            daemon: DaemonStatus {
                connected: false,
                compatible: false,
                daemon_version: "—".into(),
                api_version: API_VERSION,
                state: "offline".into(),
                socket_path: String::new(),
                database_path: String::new(),
                error: Some(error),
            },
            integration_game_id: Integration::cyberpunk().game_id().clone(),
            games: Vec::new(),
            mods: Vec::new(),
            conflicts: Vec::new(),
            preparation: PreparationSummary::default(),
            session: SessionSummary::default(),
            settings: Vec::new(),
        },
    }
}

async fn library_snapshot_inner() -> Result<LibrarySnapshot, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let ping = client
        .ping(PingRequest {
            client_api_version: API_VERSION,
            client_name: "lgmod-desktop".into(),
        })
        .await
        .map_err(|error| error.to_string())?
        .into_inner();
    if !ping.compatible {
        return Err(format!(
            "lgmd API {} is incompatible with desktop API {API_VERSION}. Close the game and restart the service with the matching build.",
            ping.api_version
        ));
    }
    let status = client
        .get_status(StatusRequest {})
        .await
        .map_err(|error| error.to_string())?
        .into_inner();
    let mut games: Vec<GameSummary> = client
        .list_games(ListGamesRequest { refresh: true })
        .await
        .map_err(|error| error.to_string())?
        .into_inner()
        .games
        .into_iter()
        .map(|game| -> Result<GameSummary, String> {
            Ok(GameSummary {
                game_id: game
                    .app_id
                    .parse::<GameId>()
                    .map_err(|error| error.to_string())?,
                capabilities: game
                    .capabilities
                    .map(|caps| Capabilities {
                        import: caps.can_import,
                        manage_mods: caps.can_manage_mods,
                        prepare: caps.can_prepare,
                        activate: caps.can_activate,
                        launch: caps.can_launch,
                        settings: caps.can_settings,
                        conflicts: caps.can_conflicts,
                        nexus: caps.can_nexus,
                        load_order: caps.can_load_order,
                    })
                    .unwrap_or_default(),
                name: game.name,
                platform: game.platform,
                install_path: game.install_path,
                build_id: game.build_id,
                runtime: game.runtime,
                state: game.state,
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let registered = lgm_core::game_library::load(
        &lgm_core::game_library::config_path().map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    for registration in registered {
        if games
            .iter()
            .any(|game| game.game_id.as_str() == format!("steam:{}", registration.app_id))
        {
            continue;
        }
        // Cyberpunk is supplied exclusively by the daemon's verified discovery.
        if registration.app_id == steam::CYBERPUNK_APP_ID {
            continue;
        }
        if let Ok(game) = lgm_core::game_library::installation(&registration) {
            games.push(game_summary(game)?);
        }
    }
    let mods = client
        .list_mods(ListModsRequest {
            game_app_id: lgm_core::game_id::CYBERPUNK_GAME_ID.into(),
        })
        .await
        .map_err(|error| error.to_string())?
        .into_inner()
        .mods
        .into_iter()
        .map(mod_summary)
        .collect();
    let conflicts = client
        .list_conflicts(ListConflictsRequest {
            game_app_id: lgm_core::game_id::CYBERPUNK_GAME_ID.into(),
        })
        .await
        .map_err(|error| error.to_string())?
        .into_inner()
        .conflicts
        .into_iter()
        .map(conflict_summary)
        .collect();
    let preparation = preparation_status_summary(
        client
            .get_preparation_status(PreparationStatusRequest {
                game_app_id: lgm_core::game_id::CYBERPUNK_GAME_ID.into(),
            })
            .await
            .map_err(|error| error.to_string())?
            .into_inner(),
    );
    let session = match client
        .get_active_session(SessionRequest {
            game_app_id: lgm_core::game_id::CYBERPUNK_GAME_ID.into(),
        })
        .await
    {
        Ok(reply) => session_summary(reply.into_inner()),
        Err(error) if error.code() == tonic::Code::Unimplemented => SessionSummary::default(),
        Err(error) => return Err(error.message().to_owned()),
    };
    let compatibility_error = (!ping.compatible).then(|| {
        format!(
            "The running LGMod service uses API {}, but this desktop requires API {}. Restart LGMod to load the newly built service.",
            ping.api_version, API_VERSION
        )
    });
    let settings = if ping.compatible {
        match client
            .get_settings_status(SessionRequest {
                game_app_id: lgm_core::game_id::CYBERPUNK_GAME_ID.into(),
            })
            .await
        {
            Ok(reply) => reply
                .into_inner()
                .decisions
                .into_iter()
                .map(|decision| SettingsSummary {
                    owner: decision.owner,
                    name: decision.name,
                    state: decision.state,
                    reason: decision.reason,
                })
                .collect(),
            Err(error) => vec![SettingsSummary {
                owner: String::new(),
                name: "Settings revision store".into(),
                state: "error".into(),
                reason: error.message().to_owned(),
            }],
        }
    } else {
        Vec::new()
    };
    Ok(LibrarySnapshot {
        daemon: DaemonStatus {
            connected: true,
            compatible: ping.compatible,
            daemon_version: ping.daemon_version,
            api_version: ping.api_version,
            state: status.state,
            socket_path: status.socket_path,
            database_path: status.database_path,
            error: compatibility_error,
        },
        integration_game_id: Integration::cyberpunk().game_id().clone(),
        games,
        mods,
        conflicts,
        preparation,
        session,
        settings,
    })
}

/// Returns Steam's cached library art (capsule, header, hero or logo) as raw image bytes.
#[tauri::command]
async fn game_art(game_id: GameId, kind: String) -> Result<tauri::ipc::Response, String> {
    if game_id.platform() != "steam" {
        return Err("No Steam library art for this game identity".into());
    }
    let art = LibraryArt::parse(&kind).ok_or_else(|| format!("unknown art kind {kind}"))?;
    tokio::task::spawn_blocking(move || {
        let path = steam::library_art(&steam::steam_roots(), game_id.local_id(), art)
            .ok_or_else(|| format!("Steam has no cached {kind} art for {game_id}"))?;
        std::fs::read(&path)
            .map(tauri::ipc::Response::new)
            .map_err(|error| format!("read {}: {error}", path.display()))
    })
    .await
    .map_err(|error| error.to_string())?
}

fn rpc_mappings(
    values: Vec<lgm_core::archive::ArchiveMapping>,
) -> Vec<lgm_proto::daemon::ArchiveMapping> {
    values
        .into_iter()
        .map(|value| lgm_proto::daemon::ArchiveMapping {
            source_path: value.source_path,
            destination: value.destination,
        })
        .collect()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DesktopPreferences {
    preferences: lgm_core::desktop_settings::DesktopSettings,
    config_path: String,
    data_path: String,
    store_path: String,
    archives_path: String,
    outputs_path: String,
    steam_roots: Vec<String>,
    effective_backend: String,
}

fn game_summary(game: steam::GameInstallation) -> Result<GameSummary, String> {
    let game_id = GameId::from_legacy_steam(&game.app_id).map_err(|error| error.to_string())?;
    let capabilities = Integration::for_id(game_id.clone()).capabilities();
    Ok(GameSummary {
        game_id,
        capabilities,
        name: game.name,
        platform: game.platform,
        install_path: game.install_path.display().to_string(),
        build_id: game.build_id,
        runtime: game.runtime.unwrap_or_default(),
        state: game.state.as_str().into(),
    })
}

#[tauri::command]
async fn discover_games() -> Result<Vec<GameSummary>, String> {
    tokio::task::spawn_blocking(|| {
        lgm_core::game_library::discover(&steam::steam_roots())
            .map_err(|error| error.to_string())?
            .into_iter()
            .map(game_summary)
            .collect()
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn add_game(path: String) -> Result<GameSummary, String> {
    let (registration, game) =
        tokio::task::spawn_blocking(move || lgm_core::game_library::identify(Path::new(&path)))
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())?;
    if game.app_id == steam::CYBERPUNK_APP_ID && game.state != steam::GameState::Found {
        return Err("Cyberpunk's executable or archive directory is missing. Finish installing it in Steam first.".into());
    }
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let ping = client
        .ping(PingRequest {
            client_api_version: API_VERSION,
            client_name: "lgmod-desktop".into(),
        })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    if !ping.compatible {
        return Err("Restart the idle daemon with the matching build before adding games.".into());
    }
    if let Some(existing) = client
        .list_games(ListGamesRequest { refresh: false })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner()
        .games
        .into_iter()
        .find(|item| item.app_id == format!("steam:{}", game.app_id))
    {
        if existing.install_path != game.install_path.display().to_string() {
            return Err("This game is already registered from a different installation. Add game does not replace an existing installation.".into());
        }
        return game_summary(game);
    }
    if game.app_id == steam::CYBERPUNK_APP_ID {
        let session = client
            .get_active_session(SessionRequest {
                game_app_id: lgm_core::game_id::CYBERPUNK_GAME_ID.into(),
            })
            .await
            .map_err(|error| error.message().to_owned())?
            .into_inner();
        if session.present {
            return Err(
                "Finish the current Cyberpunk session before registering an installation.".into(),
            );
        }
        if let Some(existing) = steam::discover_cyberpunk().map_err(|error| error.to_string())?
            && existing.install_path != game.install_path
        {
            return Err("Cyberpunk was detected elsewhere. Selecting a different installation requires a separate path-change workflow.".into());
        }
    }
    tokio::task::spawn_blocking(move || {
        lgm_core::game_library::register(&lgm_core::game_library::config_path()?, registration)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())?;
    game_summary(game)
}

#[tauri::command]
fn desktop_preferences() -> Result<DesktopPreferences, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let config = lgm_core::desktop_settings::settings_path().map_err(|error| error.to_string())?;
    Ok(DesktopPreferences {
        preferences: lgm_core::desktop_settings::load(&config)
            .map_err(|error| error.to_string())?,
        config_path: config.display().to_string(),
        data_path: paths.data_dir.display().to_string(),
        store_path: paths.store_dir.display().to_string(),
        archives_path: paths.archives_dir.display().to_string(),
        outputs_path: paths.outputs_dir.display().to_string(),
        steam_roots: steam::steam_roots()
            .iter()
            .map(|path| path.display().to_string())
            .collect(),
        effective_backend: std::env::var("GDK_BACKEND").unwrap_or_else(|_| "automatic".into()),
    })
}

#[tauri::command]
fn save_desktop_preferences(
    preferences: lgm_core::desktop_settings::DesktopSettings,
) -> Result<(), String> {
    let config = lgm_core::desktop_settings::settings_path().map_err(|error| error.to_string())?;
    lgm_core::desktop_settings::save(&config, &preferences).map_err(|error| error.to_string())
}

#[tauri::command]
async fn retained_outputs(
    game_id: GameId,
) -> Result<Vec<lgm_core::retained::RetainedSession>, String> {
    let ids = game_session_ids(&game_id).await?;
    tokio::task::spawn_blocking(move || {
        let paths = AppPaths::discover()?;
        lgm_core::retained::inventory_for_sessions(&paths, &ids)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

#[tauri::command]
async fn preview_retained_file(
    game_id: GameId,
    session_id: String,
    path: String,
) -> Result<lgm_core::retained::TextPreview, String> {
    let ids = game_session_ids(&game_id).await?;
    if !ids.contains(&session_id) {
        return Err("This session belongs to another game or no longer exists".into());
    }
    tokio::task::spawn_blocking(move || {
        let paths = AppPaths::discover()?;
        lgm_core::retained::preview(&paths, &session_id, &path)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

async fn game_session_ids(game_id: &GameId) -> Result<Vec<String>, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    Ok(client
        .list_game_sessions(SessionRequest {
            game_app_id: game_id.to_string(),
        })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner()
        .session_ids)
}

#[tauri::command]
fn open_managed_folder(kind: String) -> Result<(), String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let target = match kind.as_str() {
        "data" => paths.data_dir,
        "store" => paths.store_dir,
        "archives" => paths.archives_dir,
        "outputs" => paths.outputs_dir,
        _ => return Err("unknown managed folder".into()),
    };
    std::process::Command::new("xdg-open")
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| error.to_string())?;
    Ok(())
}

#[tauri::command]
async fn preview_archive(
    game_id: GameId,
    path: String,
    mappings: Option<Vec<lgm_core::archive::ArchiveMapping>>,
) -> Result<ArchivePreview, String> {
    let integration = Integration::for_id(game_id);
    integration
        .require(lgm_core::integration::Capability::Import)
        .map_err(|error| error.to_string())?;
    let preview = tokio::task::spawn_blocking(move || -> Result<_, String> {
        let mut preview = integration
            .preview_archive(Path::new(&path))
            .map_err(|error| error.to_string())?;
        if let Some(mappings) = mappings {
            lgm_core::archive::apply_mappings(&mut preview, &mappings)
                .map_err(|error| error.to_string())?;
        } else if let Err(error) = lgm_core::archive::apply_mappings(&mut preview, &[]) {
            // Keep ambiguous alternatives visible so the user can exclude/remap them.
            preview.can_import = false;
            preview
                .warnings
                .push(format!("Edit destinations before importing: {error}"));
        }
        Ok(preview)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())?;
    Ok(ArchivePreview {
        archive_path: preview.archive_path.display().to_string(),
        suggested_name: preview.suggested_name,
        format: preview.format,
        sha256: preview.sha256,
        archive_size: preview.archive_size,
        unpacked_size: preview.unpacked_size,
        entry_count: preview.entry_count as u32,
        recognized_count: preview.recognized_count as u32,
        files: preview
            .files
            .into_iter()
            .map(|file| ArchiveFilePreview {
                source_path: file.source_path,
                recognized: file.destination.is_some(),
                destination: file.destination.unwrap_or_default(),
                kind: file.kind,
                size: file.size,
            })
            .collect(),
        warnings: preview.warnings,
        can_import: preview.can_import,
    })
}

#[tauri::command]
async fn import_archive(
    game_id: GameId,
    path: String,
    expected_sha256: String,
    name: String,
    mappings: Option<Vec<lgm_core::archive::ArchiveMapping>>,
    update_mod_id: Option<String>,
) -> Result<ModSummary, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let imported = client
        .import_archive(ImportArchiveRequest {
            mappings: rpc_mappings(mappings.unwrap_or_default()),
            path,
            expected_sha256,
            name,
            game_app_id: game_id.to_string(),
            update_mod_id: update_mod_id.unwrap_or_default(),
        })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner()
        .r#mod
        .ok_or_else(|| "daemon returned no imported mod".to_owned())?;
    Ok(mod_summary(imported))
}

#[tauri::command]
async fn start_import(
    game_id: GameId,
    path: String,
    expected_sha256: String,
    name: String,
    mappings: Option<Vec<lgm_core::archive::ArchiveMapping>>,
    update_mod_id: Option<String>,
) -> Result<OperationSummary, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let operation = client
        .start_import(ImportArchiveRequest {
            mappings: rpc_mappings(mappings.unwrap_or_default()),
            path,
            expected_sha256,
            name,
            game_app_id: game_id.to_string(),
            update_mod_id: update_mod_id.unwrap_or_default(),
        })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    Ok(operation_summary(operation))
}

#[tauri::command]
async fn get_mod(mod_id: String) -> Result<ModDetails, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let details = client
        .get_mod(GetModRequest { mod_id })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    Ok(ModDetails {
        versions: details
            .versions
            .into_iter()
            .map(|version| ModVersionSummary {
                id: version.id,
                archive_hash: version.archive_hash,
                archive_format: version.archive_format,
                imported_at: version.imported_at,
                file_count: version.file_count,
                original_filename: version.original_filename,
                archive_size: version.archive_size,
                version: version.version,
                version_from_filename: version.version_from_filename,
                nexus_file_id: version.nexus_file_id,
                active: version.active,
            })
            .collect(),
        nexus: details.nexus.map(nexus_summary),
        r#mod: mod_summary(
            details
                .r#mod
                .ok_or_else(|| "daemon returned no mod".to_owned())?,
        ),
        files: details
            .files
            .into_iter()
            .map(|file| ModFileSummary {
                source_path: file.source_path,
                destination: file.destination,
                kind: file.kind,
                content_sha256: file.content_sha256,
                size: file.size,
            })
            .collect(),
        source: details.source.map(|source| ImportSourceSummary {
            kind: source.kind,
            original_path: source.original_path,
            original_filename: source.original_filename,
            archive_size: source.archive_size,
            imported_at: source.imported_at,
        }),
    })
}

#[tauri::command]
async fn identify_nexus_source(
    mod_id: String,
    refresh: bool,
) -> Result<NexusSourceSummary, String> {
    let paths = AppPaths::discover().map_err(|e| e.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let source = client
        .identify_mod_source(lgm_proto::daemon::IdentifyModSourceRequest { mod_id, refresh })
        .await
        .map_err(|e| e.message().to_owned())?
        .into_inner();
    Ok(nexus_summary(source))
}

#[tauri::command]
async fn identify_nexus_sources(
    game_id: GameId,
    refresh: bool,
) -> Result<OperationSummary, String> {
    let paths = AppPaths::discover().map_err(|e| e.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let operation = client
        .start_identify_sources(lgm_proto::daemon::IdentifySourcesRequest {
            game_app_id: game_id.to_string(),
            refresh,
        })
        .await
        .map_err(|e| e.message().to_owned())?
        .into_inner();
    Ok(operation_summary(operation))
}

#[tauri::command]
async fn check_nexus_updates(game_id: GameId, refresh: bool) -> Result<OperationSummary, String> {
    let paths = AppPaths::discover().map_err(|e| e.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let operation = client
        .start_check_nexus_updates(lgm_proto::daemon::CheckNexusUpdatesRequest {
            game_app_id: game_id.to_string(),
            refresh,
        })
        .await
        .map_err(|e| e.message().to_owned())?
        .into_inner();
    Ok(operation_summary(operation))
}

#[tauri::command]
async fn open_nexus_update(mod_id: String) -> Result<(), String> {
    let paths = AppPaths::discover().map_err(|e| e.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let update = client
        .get_mod(GetModRequest { mod_id })
        .await
        .map_err(|e| e.message().to_owned())?
        .into_inner()
        .r#mod
        .and_then(|m| m.nexus_update)
        .filter(|u| u.state == "update_available" && u.nexus_mod_id > 0)
        .ok_or("Check this mod for updates first")?;
    let file = update
        .latest
        .filter(|f| f.file_id > 0)
        .ok_or("No matching update download is available")?;
    std::process::Command::new("xdg-open")
        .arg(format!(
            "https://www.nexusmods.com/cyberpunk2077/mods/{}?tab=files&file_id={}",
            update.nexus_mod_id, file.file_id
        ))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("open Nexus update: {e}"))?;
    Ok(())
}

#[tauri::command]
async fn select_nexus_source(mod_id: String, file_id: u64) -> Result<NexusSourceSummary, String> {
    let paths = AppPaths::discover().map_err(|e| e.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let source = client
        .select_mod_source(lgm_proto::daemon::SelectModSourceRequest { mod_id, file_id })
        .await
        .map_err(|e| e.message().to_owned())?
        .into_inner();
    Ok(nexus_summary(source))
}

#[tauri::command]
async fn open_nexus_mod(mod_id: String, file_id: u64) -> Result<(), String> {
    let paths = AppPaths::discover().map_err(|e| e.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let source = client
        .get_mod(GetModRequest { mod_id })
        .await
        .map_err(|e| e.message().to_owned())?
        .into_inner()
        .nexus
        .ok_or("identify this archive first")?;
    let candidate = source
        .candidates
        .iter()
        .find(|c| c.file_id == file_id && c.game_domain == "cyberpunk2077" && c.mod_id > 0)
        .ok_or("file is not a recognised Nexus match")?;
    let url = format!(
        "https://www.nexusmods.com/cyberpunk2077/mods/{}?tab=files&file_id={}",
        candidate.mod_id, candidate.file_id
    );
    std::process::Command::new("xdg-open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("open Nexus in browser: {e}"))?;
    Ok(())
}

#[tauri::command]
async fn open_mod_nexus_page(mod_id: String) -> Result<(), String> {
    let paths = AppPaths::discover().map_err(|e| e.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let item = client
        .get_mod(GetModRequest { mod_id })
        .await
        .map_err(|e| e.message().to_owned())?
        .into_inner()
        .r#mod
        .ok_or("mod not found")?;
    if item.nexus_mod_id == 0 {
        return Err("This mod has no confirmed Nexus mod identity".into());
    }
    std::process::Command::new("xdg-open")
        .arg(format!(
            "https://www.nexusmods.com/cyberpunk2077/mods/{}",
            item.nexus_mod_id
        ))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("open Nexus page: {e}"))?;
    Ok(())
}

#[tauri::command]
async fn rename_mod(mod_id: String, name: String) -> Result<ModSummary, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let item = client
        .rename_mod(RenameModRequest { mod_id, name })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    Ok(mod_summary(item))
}

#[tauri::command]
async fn remove_mod(mod_id: String) -> Result<ModSummary, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let item = client
        .remove_mod(RemoveModRequest { mod_id })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    Ok(mod_summary(item))
}

#[tauri::command]
async fn set_mod_enabled(mod_id: String, enabled: bool) -> Result<ModSummary, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let updated = client
        .set_mod_enabled(SetModEnabledRequest { mod_id, enabled })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner()
        .r#mod
        .ok_or_else(|| "daemon returned no updated mod".to_owned())?;
    Ok(mod_summary(updated))
}

#[tauri::command]
async fn set_mod_version(mod_id: String, version_id: String) -> Result<ModSummary, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let updated = client
        .set_mod_version(ModVersionRequest { mod_id, version_id })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    Ok(mod_summary(updated))
}

#[tauri::command]
async fn delete_mod_version(mod_id: String, version_id: String) -> Result<ModSummary, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let updated = client
        .delete_mod_version(ModVersionRequest { mod_id, version_id })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    Ok(mod_summary(updated))
}

#[tauri::command]
async fn merge_mods(target_mod_id: String, source_mod_id: String) -> Result<ModSummary, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let merged = client
        .merge_mods(MergeModsRequest {
            target_mod_id,
            source_mod_id,
        })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    Ok(mod_summary(merged))
}

fn mod_match_summary(value: lgm_proto::daemon::ModMatch) -> ModMatchSummary {
    ModMatchSummary {
        mod_id: value.mod_id,
        mod_name: value.mod_name,
        version: value.version,
        confidence: value.confidence,
        reasons: value.reasons,
        shared_files: value.shared_files,
        added_files: value.added_files,
        removed_files: value.removed_files,
    }
}

/// Offline suggestions for which installed mod an archive (or mod) updates.
#[tauri::command]
async fn find_mod_matches(
    game_id: GameId,
    archive_name: Option<String>,
    destinations: Option<Vec<String>>,
    mod_id: Option<String>,
) -> Result<Vec<ModMatchSummary>, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let matches = client
        .find_mod_matches(FindModMatchesRequest {
            game_app_id: game_id.to_string(),
            archive_name: archive_name.unwrap_or_default(),
            destinations: destinations.unwrap_or_default(),
            mod_id: mod_id.unwrap_or_default(),
        })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    Ok(matches.matches.into_iter().map(mod_match_summary).collect())
}

#[tauri::command]
async fn find_duplicate_mods(game_id: GameId) -> Result<Vec<DuplicateModSummary>, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let pairs = client
        .find_duplicate_mods(ListModsRequest {
            game_app_id: game_id.to_string(),
        })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    Ok(pairs
        .pairs
        .into_iter()
        .filter_map(|pair| {
            Some(DuplicateModSummary {
                source_mod_id: pair.source_mod_id,
                target: mod_match_summary(pair.target?),
            })
        })
        .collect())
}

#[tauri::command]
async fn set_conflict_winner(
    game_id: GameId,
    destination: String,
    winner_mod_id: String,
) -> Result<ConflictSummary, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let conflict = client
        .set_conflict_winner(SetConflictWinnerRequest {
            game_app_id: game_id.to_string(),
            destination,
            winner_mod_id,
        })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner()
        .conflict
        .ok_or_else(|| "daemon returned no updated conflict".to_owned())?;
    Ok(conflict_summary(conflict))
}

#[tauri::command]
async fn prepare_mods(game_id: GameId) -> Result<OperationSummary, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let operation = client
        .start_prepare(StartPrepareRequest {
            game_app_id: game_id.to_string(),
            redmod_order: Vec::new(),
        })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    Ok(operation_summary(operation))
}

#[tauri::command]
async fn operation_status(operation_id: String) -> Result<OperationSummary, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let operation = client
        .get_operation(GetOperationRequest { operation_id })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    Ok(operation_summary(operation))
}

#[tauri::command]
async fn cancel_operation(operation_id: String) -> Result<OperationSummary, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let operation = client
        .cancel_operation(CancelOperationRequest { operation_id })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    Ok(operation_summary(operation))
}

#[tauri::command]
async fn verify_generation(
    game_id: GameId,
    generation_id: String,
) -> Result<VerificationSummary, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let report = client
        .verify_generation(VerifyGenerationRequest {
            game_app_id: game_id.to_string(),
            generation_id,
        })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    Ok(VerificationSummary {
        valid: report.valid,
        generation_id: report.generation_id,
        entry_count: report.entry_count,
        checks: report.checks,
        error: report.error,
    })
}

#[tauri::command]
async fn activate_mods(game_id: GameId) -> Result<SessionSummary, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let session = client
        .activate(ActivateRequest {
            deployment_only: false,
            game_app_id: game_id.to_string(),
            diagnostic_logging: false,
        })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    Ok(session_summary(session))
}

#[tauri::command]
async fn launch_modded(
    game_id: GameId,
    diagnostic_logging: bool,
) -> Result<SessionSummary, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let session = client
        .launch(ActivateRequest {
            deployment_only: false,
            game_app_id: game_id.to_string(),
            diagnostic_logging,
        })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    Ok(session_summary(session))
}

#[tauri::command]
async fn session_status(game_id: GameId) -> Result<SessionSummary, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let session = client
        .get_active_session(SessionRequest {
            game_app_id: game_id.to_string(),
        })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    Ok(session_summary(session))
}

#[tauri::command]
async fn reset_owner_settings(game_id: GameId, owner: String) -> Result<(), String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    client
        .reset_settings(lgm_proto::daemon::ResetSettingsRequest {
            game_app_id: game_id.to_string(),
            owner,
        })
        .await
        .map_err(|error| error.message().to_owned())?;
    Ok(())
}

#[tauri::command]
async fn export_session_report(game_id: GameId, path: String) -> Result<(), String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let session = client
        .get_active_session(SessionRequest {
            game_app_id: game_id.to_string(),
        })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    if session.report_json.is_empty() {
        return Err("No session report is available yet".into());
    }
    let report: lgm_core::session_report::SessionReport =
        serde_json::from_str(&session.report_json).map_err(|error| error.to_string())?;
    lgm_core::session_report::write_atomic(std::path::Path::new(&path), &report)
        .map_err(|error| error.to_string())
}

#[tauri::command]
async fn deactivate_mods(session_id: String) -> Result<SessionSummary, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let session = client
        .deactivate(DeactivateRequest { session_id })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    Ok(session_summary(session))
}

fn mod_summary(value: lgm_proto::daemon::Mod) -> ModSummary {
    ModSummary {
        id: value.id,
        name: value.name,
        enabled: value.enabled,
        version_id: value.version_id,
        archive_hash: value.archive_hash,
        file_count: value.file_count,
        installed_at: value.installed_at,
        source_version: value.source_version,
        nexus_mod_id: value.nexus_mod_id,
        archive_format: value.archive_format,
        nexus_category: value.nexus_category,
        version_count: value.version_count,
        version_label: value.version_label,
        nexus_update: value.nexus_update.map(|u| NexusUpdateSummary {
            checked_at: u.checked_at,
            nexus_mod_id: u.nexus_mod_id,
            installed_file_id: u.installed_file_id,
            installed_version: u.installed_version,
            state: u.state,
            reason: u.reason,
            latest: u.latest.map(|f| NexusUpdateFileSummary {
                file_id: f.file_id,
                name: f.name,
                version: f.version,
                category: f.category,
                uploaded_at: f.uploaded_at,
                changelog: f.changelog,
            }),
        }),
    }
}

fn conflict_summary(value: lgm_proto::daemon::Conflict) -> ConflictSummary {
    ConflictSummary {
        destination: value.destination,
        winner_mod_id: value.winner_mod_id,
        providers: value
            .providers
            .into_iter()
            .map(|provider| ConflictProviderSummary {
                mod_id: provider.mod_id,
                mod_name: provider.mod_name,
            })
            .collect(),
    }
}

fn preparation_status_summary(
    value: lgm_proto::daemon::PreparationStatusReply,
) -> PreparationSummary {
    PreparationSummary {
        prepared: value.prepared,
        generation_id: value.generation_id,
        baseline_id: value.baseline_id,
        baseline_identity_sha256: value.baseline_identity_sha256,
        game_build_id: value.game_build_id,
        baseline_file_count: value.baseline_file_count,
        baseline_total_size: value.baseline_total_size,
        entry_count: value.entry_count,
        state: value.state,
        baseline_created: false,
    }
}

fn operation_summary(value: lgm_proto::daemon::Operation) -> OperationSummary {
    OperationSummary {
        id: value.id,
        kind: value.kind,
        state: value.state,
        completed_units: value.completed_units,
        total_units: value.total_units,
        message: value.message,
        error: value.error,
        result_id: value.result_id,
        cancel_requested: value.cancel_requested,
    }
}

fn session_summary(value: lgm_proto::daemon::Session) -> SessionSummary {
    let startup_progress = (value.present && value.state == "preparing")
        .then(|| {
            AppPaths::discover().ok().and_then(|paths| {
                lgm_core::worker::progress(
                    &paths.sessions_dir.join(&value.id),
                    &value.id,
                    value.worker_pid,
                )
            })
        })
        .flatten();
    let report_saved_at = std::fs::metadata(&value.report_path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs())
        .unwrap_or_default();
    SessionSummary {
        game_id: value.game_app_id,
        id: value.id,
        generation_id: value.generation_id,
        state: value.state,
        mount_root: value.mount_root,
        worker_pid: value.worker_pid,
        error: value.error,
        present: value.present,
        launch_state: value.launch_state,
        launch_options: value.launch_options,
        output_root: value.output_root,
        report_json: value.report_json,
        report_path: value.report_path,
        report_saved_at,
        current_policy_version: lgm_core::policy::GAMEPLAY_POLICY_VERSION,
        startup_progress,
    }
}

async fn connect_or_start(
    paths: &AppPaths,
) -> Result<LgmdClient<tonic::transport::Channel>, String> {
    if let Ok(channel) = lgm_proto::connect_uds(&paths.socket).await {
        return Ok(LgmdClient::new(channel));
    }
    spawn_daemon(&paths.socket)?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(channel) = lgm_proto::connect_uds(&paths.socket).await {
            return Ok(LgmdClient::new(channel));
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(format!(
                "lgmd did not become ready at {}",
                paths.socket.display()
            ));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn spawn_daemon(socket: &Path) -> Result<(), String> {
    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    let sibling = executable.with_file_name("lgmd");
    if !sibling.is_file() {
        return Err(format!(
            "lgmd binary is missing beside desktop: {}",
            sibling.display()
        ));
    }
    std::process::Command::new(sibling)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("start daemon for {}: {error}", socket.display()))?;
    Ok(())
}

/// Web pages never load inside the app window: any outside http(s) page goes
/// to the system browser, and the app stays put.
fn external_navigation_guard<R: tauri::Runtime>() -> tauri::plugin::TauriPlugin<R> {
    tauri::plugin::Builder::new("external-navigation-guard")
        .on_navigation(|_, url| {
            let external = matches!(url.scheme(), "http" | "https")
                && !matches!(
                    url.host_str(),
                    Some("localhost" | "tauri.localhost" | "127.0.0.1")
                );
            if external {
                let _ = std::process::Command::new("xdg-open")
                    .arg(url.as_str())
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
            }
            !external
        })
        .build()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(external_navigation_guard())
        .invoke_handler(tauri::generate_handler![
            library_snapshot,
            minecraft_library,
            delete_minecraft_instance,
            minecraft_instances::create_minecraft_instance,
            minecraft_instances::update_minecraft_instance,
            minecraft_instances::set_minecraft_runtime_settings,
            minecraft_instances::minecraft_versions,
            minecraft_instances::minecraft_loader_versions,
            minecraft_workspace,
            open_minecraft_modrinth_page,
            accounts::minecraft_accounts,
            accounts::set_minecraft_client_id,
            accounts::set_active_minecraft_account,
            accounts::remove_minecraft_account,
            accounts::check_minecraft_account,
            accounts::start_minecraft_sign_in,
            accounts::minecraft_sign_in,
            accounts::cancel_minecraft_sign_in,
            accounts::open_minecraft_sign_in_page,
            java::java_runtimes,
            java::resolve_java_runtime,
            java::download_java_runtime,
            modpacks::start_minecraft_adoption,
            modpacks::preview_minecraft_modpack,
            modpacks::start_minecraft_modpack_import,
            modpacks::curse_forge_key,
            modpacks::set_curse_forge_key,
            modpacks::open_minecraft_download_page,
            launch::open_forge_support_page,
            launch::start_minecraft_launch,
            launch::minecraft_log,
            launch::minecraft_crash_report,
            game_art,
            add_game,
            discover_games,
            desktop_preferences,
            save_desktop_preferences,
            open_managed_folder,
            retained_outputs,
            preview_retained_file,
            preview_archive,
            import_archive,
            start_import,
            get_mod,
            identify_nexus_source,
            identify_nexus_sources,
            check_nexus_updates,
            open_nexus_update,
            select_nexus_source,
            open_nexus_mod,
            open_mod_nexus_page,
            rename_mod,
            remove_mod,
            set_mod_enabled,
            set_mod_version,
            delete_mod_version,
            merge_mods,
            find_mod_matches,
            find_duplicate_mods,
            set_all_mods_enabled,
            mod_configurations,
            save_mod_configuration,
            apply_mod_configuration,
            delete_mod_configuration,
            set_conflict_winner,
            prepare_mods,
            operation_status,
            cancel_operation,
            verify_generation,
            activate_mods,
            launch_modded,
            session_status,
            reset_owner_settings,
            export_session_report,
            deactivate_mods
        ])
        .run(tauri::generate_context!())
        .expect("failed to run LGMod desktop");
}
