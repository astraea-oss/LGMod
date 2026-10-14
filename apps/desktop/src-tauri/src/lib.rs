use std::{path::Path, process::Stdio, time::Duration};

use lgm_core::{
    paths::AppPaths,
    steam::{self, LibraryArt},
};
use lgm_proto::{
    API_VERSION,
    daemon::{
        ActivateRequest, CancelOperationRequest, DeactivateRequest, GetModRequest,
        GetOperationRequest, ImportArchiveRequest, ListConflictsRequest, ListGamesRequest,
        ListModsRequest, PingRequest, PreparationStatusRequest, PreviewArchiveRequest,
        RemoveModRequest, RenameModRequest, SessionRequest, SetConflictWinnerRequest,
        SetModEnabledRequest, StartPrepareRequest, StatusRequest, VerifyGenerationRequest,
        lgmd_client::LgmdClient,
    },
};
use serde::Serialize;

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
    app_id: String,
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
    integration_app_id: String,
    games: Vec<GameSummary>,
    mods: Vec<ModSummary>,
    conflicts: Vec<ConflictSummary>,
    preparation: PreparationSummary,
    session: SessionSummary,
    settings: Vec<SettingsSummary>,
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
            integration_app_id: steam::CYBERPUNK_APP_ID.into(),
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
    let status = client
        .get_status(StatusRequest {})
        .await
        .map_err(|error| error.to_string())?
        .into_inner();
    let games = client
        .list_games(ListGamesRequest { refresh: true })
        .await
        .map_err(|error| error.to_string())?
        .into_inner()
        .games
        .into_iter()
        .map(|game| GameSummary {
            app_id: game.app_id,
            name: game.name,
            platform: game.platform,
            install_path: game.install_path,
            build_id: game.build_id,
            runtime: game.runtime,
            state: game.state,
        })
        .collect();
    let mods = client
        .list_mods(ListModsRequest {
            game_app_id: lgm_core::steam::CYBERPUNK_APP_ID.into(),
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
            game_app_id: lgm_core::steam::CYBERPUNK_APP_ID.into(),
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
                game_app_id: lgm_core::steam::CYBERPUNK_APP_ID.into(),
            })
            .await
            .map_err(|error| error.to_string())?
            .into_inner(),
    );
    let session = match client
        .get_active_session(SessionRequest {
            game_app_id: lgm_core::steam::CYBERPUNK_APP_ID.into(),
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
                game_app_id: lgm_core::steam::CYBERPUNK_APP_ID.into(),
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
        integration_app_id: steam::CYBERPUNK_APP_ID.into(),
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
async fn game_art(app_id: String, kind: String) -> Result<tauri::ipc::Response, String> {
    let art = LibraryArt::parse(&kind).ok_or_else(|| format!("unknown art kind {kind}"))?;
    tokio::task::spawn_blocking(move || {
        let path = steam::library_art(&steam::steam_roots(), &app_id, art)
            .ok_or_else(|| format!("Steam has no cached {kind} art for {app_id}"))?;
        std::fs::read(&path)
            .map(tauri::ipc::Response::new)
            .map_err(|error| format!("read {}: {error}", path.display()))
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn preview_archive(path: String) -> Result<ArchivePreview, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let preview = client
        .preview_archive(PreviewArchiveRequest { path })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    Ok(ArchivePreview {
        archive_path: preview.archive_path,
        suggested_name: preview.suggested_name,
        format: preview.format,
        sha256: preview.sha256,
        archive_size: preview.archive_size,
        unpacked_size: preview.unpacked_size,
        entry_count: preview.entry_count,
        recognized_count: preview.recognized_count,
        files: preview
            .files
            .into_iter()
            .map(|file| ArchiveFilePreview {
                source_path: file.source_path,
                destination: file.destination,
                kind: file.kind,
                size: file.size,
                recognized: file.recognized,
            })
            .collect(),
        warnings: preview.warnings,
        can_import: preview.can_import,
    })
}

#[tauri::command]
async fn import_archive(
    path: String,
    expected_sha256: String,
    name: String,
) -> Result<ModSummary, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let imported = client
        .import_archive(ImportArchiveRequest {
            path,
            expected_sha256,
            name,
            game_app_id: lgm_core::steam::CYBERPUNK_APP_ID.into(),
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
    path: String,
    expected_sha256: String,
    name: String,
) -> Result<OperationSummary, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let operation = client
        .start_import(ImportArchiveRequest {
            path,
            expected_sha256,
            name,
            game_app_id: lgm_core::steam::CYBERPUNK_APP_ID.into(),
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
async fn set_conflict_winner(
    destination: String,
    winner_mod_id: String,
) -> Result<ConflictSummary, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let conflict = client
        .set_conflict_winner(SetConflictWinnerRequest {
            game_app_id: lgm_core::steam::CYBERPUNK_APP_ID.into(),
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
async fn prepare_mods() -> Result<OperationSummary, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let operation = client
        .start_prepare(StartPrepareRequest {
            game_app_id: lgm_core::steam::CYBERPUNK_APP_ID.into(),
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
async fn verify_generation(generation_id: String) -> Result<VerificationSummary, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let report = client
        .verify_generation(VerifyGenerationRequest {
            game_app_id: lgm_core::steam::CYBERPUNK_APP_ID.into(),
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
async fn activate_mods() -> Result<SessionSummary, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let session = client
        .activate(ActivateRequest {
            deployment_only: false,
            game_app_id: lgm_core::steam::CYBERPUNK_APP_ID.into(),
            diagnostic_logging: false,
        })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    Ok(session_summary(session))
}

#[tauri::command]
async fn launch_modded(diagnostic_logging: bool) -> Result<SessionSummary, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let session = client
        .launch(ActivateRequest {
            deployment_only: false,
            game_app_id: lgm_core::steam::CYBERPUNK_APP_ID.into(),
            diagnostic_logging,
        })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    Ok(session_summary(session))
}

#[tauri::command]
async fn session_status() -> Result<SessionSummary, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let session = client
        .get_active_session(SessionRequest {
            game_app_id: lgm_core::steam::CYBERPUNK_APP_ID.into(),
        })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    Ok(session_summary(session))
}

#[tauri::command]
async fn reset_owner_settings(owner: String) -> Result<(), String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    client
        .reset_settings(lgm_proto::daemon::ResetSettingsRequest {
            game_app_id: lgm_core::steam::CYBERPUNK_APP_ID.into(),
            owner,
        })
        .await
        .map_err(|error| error.message().to_owned())?;
    Ok(())
}

#[tauri::command]
async fn export_session_report(path: String) -> Result<(), String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let session = client
        .get_active_session(SessionRequest {
            game_app_id: lgm_core::steam::CYBERPUNK_APP_ID.into(),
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
    SessionSummary {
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

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            library_snapshot,
            game_art,
            preview_archive,
            import_archive,
            start_import,
            get_mod,
            rename_mod,
            remove_mod,
            set_mod_enabled,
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
