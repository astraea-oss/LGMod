//! Starts a Minecraft Instance without another launcher: checks the account,
//! installs what is missing as an Operation, then hands over to the session
//! worker. Also reads what a session printed.
use crate::{
    accounts::{Accounts, LaunchCredentials, Play},
    database::{Database, StoredOperation},
    minecraft_install::{Installed, Installer, Upstream, requirements},
    minecraft_workspace, operations,
};
use anyhow::{Context, Result, bail, ensure};
use lgm_core::{
    credentials::redact_credentials,
    minecraft::plain_file,
    minecraft_cache::Cache,
    minecraft_instance::MinecraftInstance,
    minecraft_launch::{DirectLaunch, Launch, Player},
    minecraft_log::read_log,
    minecraft_runtime::RuntimeSettings,
    minecraft_session::{Plan, Session},
    paths::AppPaths,
};
use lgm_proto::daemon as proto;
use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};
use tonic::Status;

pub const KIND: &str = "minecraft_launch";
const EXCERPT_LIMIT: u64 = 256 << 10;
const REPORT_LIMIT: usize = 512 << 10;

/// Nothing may change, adopt or delete an instance while it is being started.
pub fn ensure_none(database: &Database, game_id: &str) -> Result<()> {
    if database.active_operation_of(KIND, game_id)?.is_some() {
        bail!("This instance is being started; wait for it or cancel it first");
    }
    Ok(())
}

/// Signing in happens before anything is downloaded, and its errors keep their
/// status: `Unavailable` means the user may choose to play offline. LGMod never
/// makes that choice itself.
#[allow(clippy::result_large_err)]
pub async fn start(
    paths: Arc<AppPaths>,
    database: Arc<Database>,
    accounts: Arc<Accounts>,
    upstream: Upstream,
    request: proto::StartMinecraftLaunchRequest,
) -> Result<StoredOperation, Status> {
    let refused = |error: anyhow::Error| Status::failed_precondition(format!("{error:#}"));
    let (check_paths, check_database, target) = (paths.clone(), database.clone(), request.clone());
    let instance = tokio::task::spawn_blocking(move || {
        minecraft_workspace::ready_to_launch(&check_paths, &check_database, &target)
    })
    .await
    .map_err(|error| Status::internal(error.to_string()))?
    .map_err(refused)?;
    let play = if request.offline {
        Play::Offline
    } else {
        Play::Online
    };
    let account = accounts
        .launch_credentials(&request.account_id, play)
        .await?
        .account_id;
    let (check_paths, check_database, target) = (paths.clone(), database.clone(), request.clone());
    let work = move |handle| async move {
        let mut installer = Installer::new(paths.clone(), database.clone(), upstream, handle)?;
        let settings = minecraft_workspace::launch_settings(&database, &instance)?;
        let installed = installer
            .install(
                &instance.minecraft_version,
                instance.loader.as_ref(),
                settings.java_path,
                instance
                    .game_directory
                    .as_deref()
                    .context("Game directory is missing")?,
            )
            .await?;
        installer.handle.report(0, 0, "Starting Minecraft")?;
        // The same account again: a long download may have outlived its token.
        let credentials = installer
            .handle
            .cancellable(async { Ok(accounts.launch_credentials(&account, play).await?) })
            .await?;
        let session = tokio::task::spawn_blocking(move || {
            installer.handle.check()?;
            minecraft_workspace::launch_direct(
                &paths,
                &database,
                &request,
                &installed,
                &credentials,
            )
        })
        .await??;
        Ok(operations::Finished {
            result_id: session,
            message: "Minecraft is starting".into(),
        })
    };
    // Signing in took a while, so the instance is looked at again.
    tokio::task::spawn_blocking(move || {
        minecraft_workspace::reserve_launch(&check_paths, &check_database, &target, |owner| {
            operations::start(check_database.clone(), KIND, owner, work)
                .context("This instance is already being started")
        })
    })
    .await
    .map_err(|error| Status::internal(error.to_string()))?
    .map_err(refused)
}

/// The exact command for one session. `installed` must still describe the
/// instance, which can have changed during a download.
pub fn command(
    paths: &AppPaths,
    instance: &MinecraftInstance,
    settings: &RuntimeSettings,
    installed: &Installed,
    credentials: &LaunchCredentials,
    session_directory: &Path,
) -> Result<DirectLaunch> {
    ensure!(
        instance.minecraft_version == installed.minecraft_version
            && instance.loader == installed.loader
            && settings.java_path == installed.java_override,
        "The instance's version, loader or Java changed while it was being started. Start it again"
    );
    let needs = requirements(&installed.profile, settings.window.is_some())?;
    Launch {
        requirements: &needs,
        cache: &Cache::open(&paths.data_dir)?,
        settings,
        player: &Player {
            username: credentials.username.clone(),
            profile_id: credentials.profile_id.clone(),
            client_id: credentials.client_id.clone(),
        },
        java: &installed.java.executable,
        java_major: installed.java.major,
        game_directory: instance
            .game_directory
            .as_deref()
            .context("Game directory is missing")?,
        named_assets: &installed.named_assets,
        natives_directory: &session_directory.join("natives"),
        log_configuration: installed.log_configuration.as_deref(),
        resources: &installed.resources,
    }
    .command()
}

fn session_directory(
    paths: &AppPaths,
    database: &Database,
    game_id: &str,
    session_id: &str,
) -> Result<PathBuf> {
    ensure!(
        minecraft_workspace::has_session(database, game_id, session_id)?,
        "This session does not belong to the instance"
    );
    Ok(paths.sessions_dir.join(session_id))
}

pub fn log(
    paths: &AppPaths,
    database: &Database,
    request: proto::GetMinecraftLogRequest,
) -> Result<proto::MinecraftLogExcerpt> {
    let directory = session_directory(paths, database, &request.game_id, &request.session_id)?;
    let position = (!request.from_end).then_some(request.position);
    let excerpt = read_log(&directory, position, EXCERPT_LIMIT)?;
    Ok(proto::MinecraftLogExcerpt {
        start: excerpt.start,
        end: excerpt.end,
        text: excerpt.text,
    })
}

/// Only reports the session itself found can be read.
pub fn crash_report(
    paths: &AppPaths,
    database: &Database,
    request: proto::GetMinecraftCrashReportRequest,
) -> Result<proto::MinecraftCrashReport> {
    let directory = session_directory(paths, database, &request.game_id, &request.session_id)?;
    let session: Session = serde_json::from_reader(plain_file(
        &directory.join("minecraft-state.json"),
        2 << 20,
    )?)?;
    if !session.crash_reports.contains(&request.name) {
        bail!("This session has no such crash report");
    }
    let plan: Plan = serde_json::from_reader(plain_file(
        &directory.join("minecraft-plan.json"),
        32 << 20,
    )?)?;
    lgm_core::projection::validate_destination(&request.name)?;
    let path = plan
        .instance
        .game_directory
        .context("Game directory is missing")?
        .join(&request.name);
    let mut bytes = Vec::new();
    plain_file(&path, 64 << 20)
        .context("The crash report was moved or deleted")?
        .take(REPORT_LIMIT as u64)
        .read_to_end(&mut bytes)?;
    Ok(proto::MinecraftCrashReport {
        // The worker already removed the token it knew; this covers reports
        // written after a worker died.
        text: redact_credentials(&String::from_utf8_lossy(&bytes)),
        path: path.display().to_string(),
        shortened: bytes.len() == REPORT_LIMIT,
    })
}

#[cfg(test)]
#[path = "minecraft_launch_tests.rs"]
mod tests;
