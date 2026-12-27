//! Starting Minecraft without another launcher, and reading what it printed.
use super::*;
use lgm_proto::daemon::{
    GetMinecraftCrashReportRequest, GetMinecraftLogRequest, StartMinecraftLaunchRequest,
};
use tonic::Code;

/// Without an operation, `offline_reason` says why Microsoft could not be
/// asked, and the user may choose to play offline.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LaunchStart {
    operation: Option<OperationSummary>,
    offline_reason: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LogExcerpt {
    start: u64,
    end: u64,
    text: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CrashReport {
    text: String,
    path: String,
    shortened: bool,
}

#[tauri::command]
pub(super) fn open_forge_support_page() -> Result<(), String> {
    std::process::Command::new("xdg-open")
        .arg("https://www.patreon.com/LexManos/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("Open Forge's support page: {error}"))?;
    Ok(())
}

#[tauri::command]
pub(super) async fn start_minecraft_launch(
    game_id: GameId,
    instances_directory: String,
    offline: bool,
) -> Result<LaunchStart, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    match client
        .start_minecraft_launch(StartMinecraftLaunchRequest {
            game_id: game_id.to_string(),
            instances_directory,
            account_id: String::new(),
            offline,
        })
        .await
    {
        Ok(operation) => Ok(LaunchStart {
            operation: Some(operation_summary(operation.into_inner())),
            offline_reason: String::new(),
        }),
        Err(status) if status.code() == Code::Unavailable && !offline => Ok(LaunchStart {
            operation: None,
            offline_reason: status.message().to_owned(),
        }),
        Err(status) => Err(status.message().to_owned()),
    }
}

/// Without a position, starts near the newest output.
#[tauri::command]
pub(super) async fn minecraft_log(
    game_id: GameId,
    session_id: String,
    position: Option<u64>,
) -> Result<LogExcerpt, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let reply = client
        .get_minecraft_log(GetMinecraftLogRequest {
            game_id: game_id.to_string(),
            session_id,
            position: position.unwrap_or_default(),
            from_end: position.is_none(),
        })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    Ok(LogExcerpt {
        start: reply.start,
        end: reply.end,
        text: reply.text,
    })
}

#[tauri::command]
pub(super) async fn minecraft_crash_report(
    game_id: GameId,
    session_id: String,
    name: String,
) -> Result<CrashReport, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let reply = client
        .get_minecraft_crash_report(GetMinecraftCrashReportRequest {
            game_id: game_id.to_string(),
            session_id,
            name,
        })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    Ok(CrashReport {
        text: reply.text,
        path: reply.path,
        shortened: reply.shortened,
    })
}
