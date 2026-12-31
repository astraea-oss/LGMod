use std::{
    fs::{self, File, OpenOptions},
    io::{BufReader, BufWriter, Write},
    os::unix::fs::{FileTypeExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    pin::Pin,
    process::{Command as ProcessCommand, Stdio},
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail};
use fs2::FileExt;
use lgm_core::paths::AppPaths;
use lgm_core::{
    child_environment::without_secrets,
    credentials::Redactor,
    game_id::GameId,
    integration::{Capability, GameIntegration, Integration, LaunchMode},
};
use lgm_proto::daemon::{
    DuplicateMod, DuplicateMods, FindModMatchesRequest, MergeModsRequest, ModConfiguration,
    ModConfigurationRequest, ModConfigurations, ModMatch, ModMatches, ModVersion,
    ModVersionRequest, SaveModConfigurationRequest, SetAllModsEnabledRequest,
};
use lgm_proto::{
    API_VERSION,
    daemon::{
        ActivateRequest, ArchiveFile, ArchivePreviewReply, CancelOperationRequest,
        ClaimLaunchRequest, CompleteRedmodBuildRequest, Conflict, ConflictProvider,
        DeactivateRequest, Game, GetModReply, GetModRequest, GetOperationRequest,
        ImportArchiveReply, ImportArchiveRequest, ImportSource, LaunchTicket, ListConflictsReply,
        ListConflictsRequest, ListGamesReply, ListGamesRequest, ListModsReply, ListModsRequest,
        Mod, ModFile, Operation, PingReply, PingRequest, PreparationStatusReply,
        PreparationStatusRequest, PrepareReply, PrepareRequest, PreviewArchiveRequest,
        RemoveModRequest, RenameModRequest, ResetSettingsRequest, Session, SessionRequest,
        SetConflictWinnerReply, SetConflictWinnerRequest, SetModEnabledReply, SetModEnabledRequest,
        SettingsDecision, SettingsStatus, StartPrepareRequest, StatusReply, StatusRequest,
        VerifyGenerationReply, VerifyGenerationRequest,
        lgmd_server::{Lgmd, LgmdServer},
    },
};
use tokio::net::{UnixListener, UnixStream};
use tokio_stream::Stream;
use tokio_stream::wrappers::UnixListenerStream;
use tonic::{Request, Response, Status, transport::Server};

mod accounts;
mod cleanup;
mod curseforge;
mod database;
mod download;
mod download_batch;
mod identity;
mod java_runtimes;
mod keyring;
mod logging;
mod minecraft;
mod minecraft_install;
mod minecraft_instances;
mod minecraft_launch;
mod minecraft_loaders;
mod minecraft_versions;
mod minecraft_workspace;
mod mod_matching;
mod modrinth;
mod nexus;
mod nexus_updates;
mod operations;
mod secret_store;
mod source_operation;

use accounts::Accounts;
use database::Database;
use lgm_proto::daemon as proto;
use uuid::Uuid;

#[derive(Clone)]
struct DaemonService {
    paths: Arc<AppPaths>,
    database: Arc<Database>,
    accounts: Arc<Accounts>,
    curseforge: Arc<curseforge::Keys>,
    started_unix_seconds: u64,
}

fn precondition(error: anyhow::Error) -> Status {
    Status::failed_precondition(format!("{error:#}"))
}

impl DaemonService {
    fn new(
        paths: Arc<AppPaths>,
        database: Arc<Database>,
        accounts: Accounts,
        curseforge: curseforge::Keys,
    ) -> Self {
        Self {
            paths,
            database,
            accounts: Arc::new(accounts),
            curseforge: Arc::new(curseforge),
            started_unix_seconds: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
        }
    }

    #[cfg(test)]
    fn fixture(paths: AppPaths, database: Database) -> Self {
        let database = Arc::new(database);
        let accounts =
            Accounts::new(database.clone(), &paths.data_dir, Redactor::default()).unwrap();
        let curseforge =
            curseforge::Keys::new(database.clone(), &paths.data_dir, Redactor::default());
        Self::new(Arc::new(paths), database, accounts, curseforge)
    }
}

// tonic owns this by-value error contract at the RPC boundary.
#[allow(clippy::result_large_err)]
fn require_integration(value: &str, capability: Capability) -> Result<Integration, Status> {
    let integration =
        Integration::parse(value).map_err(|error| Status::invalid_argument(error.to_string()))?;
    integration
        .require(capability)
        .map_err(|error| Status::failed_precondition(error.to_string()))?;
    Ok(integration)
}

#[allow(clippy::result_large_err)]
fn require_mod_integration(
    database: &Database,
    mod_id: &str,
    capability: Capability,
) -> Result<Integration, Status> {
    let id = database
        .mod_game_id(mod_id)
        .map_err(|error| Status::not_found(error.to_string()))?;
    require_integration(id.as_str(), capability)
}

fn capabilities_message(integration: &impl GameIntegration) -> lgm_proto::daemon::GameCapabilities {
    let caps = integration.capabilities();
    lgm_proto::daemon::GameCapabilities {
        family: integration.family().into(),
        launch_mode: match integration.launch_mode() {
            LaunchMode::Steam => "steam",
            LaunchMode::Prism => "prism",
            LaunchMode::MinecraftDirect => "minecraft_direct",
            LaunchMode::Unavailable => "unavailable",
        }
        .into(),
        can_import: caps.import,
        can_manage_mods: caps.manage_mods,
        can_prepare: caps.prepare,
        can_activate: caps.activate,
        can_launch: caps.launch,
        can_settings: caps.settings,
        can_conflicts: caps.conflicts,
        can_nexus: caps.nexus,
        can_load_order: caps.load_order,
    }
}

#[tonic::async_trait]
impl Lgmd for DaemonService {
    async fn minecraft_workspace(
        &self,
        request: Request<lgm_proto::daemon::MinecraftWorkspaceRequest>,
    ) -> Result<Response<lgm_proto::daemon::MinecraftWorkspaceReply>, Status> {
        let paths = self.paths.clone();
        let database = self.database.clone();
        let mut request = request.into_inner();
        if request.action == "refresh_versions" {
            // Network work stays outside the workspace lock.
            let api = minecraft_versions::Api::new().map_err(precondition)?;
            let catalog = minecraft_versions::catalog(&paths, &api, true)
                .await
                .map_err(precondition)?;
            if let Some(error) = catalog.refresh_error {
                return Err(Status::unavailable(error));
            }
            request.action = "inspect".into();
        }
        let workspace_json = if matches!(
            request.action.as_str(),
            "identify_sources" | "refresh_sources"
        ) {
            minecraft_workspace::identify(paths, database, request)
                .await
                .map_err(|error| Status::failed_precondition(format!("{error:#}")))?
        } else {
            tokio::task::spawn_blocking(move || {
                minecraft_workspace::execute(&paths, &database, request)
            })
            .await
            .map_err(|error| Status::internal(error.to_string()))?
            .map_err(|error| Status::failed_precondition(format!("{error:#}")))?
        };
        Ok(Response::new(lgm_proto::daemon::MinecraftWorkspaceReply {
            workspace_json,
        }))
    }
    type WatchOperationStream =
        Pin<Box<dyn Stream<Item = Result<Operation, Status>> + Send + 'static>>;

    async fn ping(&self, request: Request<PingRequest>) -> Result<Response<PingReply>, Status> {
        let request = request.into_inner();
        Ok(Response::new(PingReply {
            api_version: API_VERSION,
            daemon_version: env!("CARGO_PKG_VERSION").to_owned(),
            compatible: request.client_api_version == API_VERSION,
        }))
    }

    async fn get_status(
        &self,
        _request: Request<StatusRequest>,
    ) -> Result<Response<StatusReply>, Status> {
        Ok(Response::new(StatusReply {
            state: "ready".to_owned(),
            socket_path: self.paths.socket.display().to_string(),
            database_path: self.paths.database.display().to_string(),
            started_unix_seconds: self.started_unix_seconds,
        }))
    }

    async fn list_games(
        &self,
        request: Request<ListGamesRequest>,
    ) -> Result<Response<ListGamesReply>, Status> {
        if request.into_inner().refresh {
            let discovered =
                tokio::task::spawn_blocking(|| Integration::cyberpunk().discover_steam())
                    .await
                    .map_err(|error| {
                        Status::internal(format!("game discovery task failed: {error}"))
                    })?
                    .map_err(|error| Status::internal(format!("game discovery failed: {error}")))?;
            self.database
                .store_discovery(discovered.as_ref())
                .map_err(|error| Status::internal(format!("store game discovery: {error}")))?;
        }
        let games = self
            .database
            .list_games()
            .map_err(|error| Status::internal(format!("list games: {error}")))?
            .into_iter()
            .map(|game| -> Result<Game> {
                Ok(Game {
                    capabilities: Some(capabilities_message(&Integration::parse(&game.app_id)?)),
                    app_id: game.app_id,
                    name: game.name,
                    platform: game.platform,
                    install_path: game.install_path,
                    build_id: game.build_id,
                    runtime: game.runtime,
                    state: game.state,
                })
            })
            .collect::<Result<Vec<_>>>()
            .map_err(|error| Status::internal(error.to_string()))?;
        Ok(Response::new(ListGamesReply { games }))
    }

    async fn list_prism_instances(
        &self,
        request: Request<lgm_proto::daemon::ListPrismInstancesRequest>,
    ) -> Result<Response<lgm_proto::daemon::ListPrismInstancesReply>, Status> {
        let directory = request.into_inner().instances_directory;
        let discovered = tokio::task::spawn_blocking(move || minecraft::list_prism(&directory))
            .await
            .map_err(|error| Status::internal(format!("Prism discovery task failed: {error}")))?
            .map_err(|error| {
                Status::invalid_argument(format!("Prism discovery failed: {error:#}"))
            })?;
        Ok(Response::new(discovered))
    }

    async fn list_minecraft_instances(
        &self,
        request: Request<lgm_proto::daemon::ListMinecraftInstancesRequest>,
    ) -> Result<Response<lgm_proto::daemon::ListMinecraftInstancesReply>, Status> {
        let directory = request.into_inner().instances_directory;
        let (paths, database) = (self.paths.clone(), self.database.clone());
        let discovered =
            tokio::task::spawn_blocking(move || minecraft::list(&paths, &database, &directory))
                .await
                .map_err(|error| {
                    Status::internal(format!("Minecraft discovery task failed: {error}"))
                })?
                .map_err(|error| {
                    Status::invalid_argument(format!("Minecraft discovery failed: {error:#}"))
                })?;
        Ok(Response::new(discovered))
    }

    async fn delete_minecraft_instance(
        &self,
        request: Request<lgm_proto::daemon::DeleteMinecraftInstanceRequest>,
    ) -> Result<Response<lgm_proto::daemon::DeleteMinecraftInstanceReply>, Status> {
        let paths = self.paths.clone();
        let database = self.database.clone();
        tokio::task::spawn_blocking(move || {
            minecraft_workspace::delete_instance(&paths, &database, request.into_inner())
        })
        .await
        .map_err(|error| Status::internal(format!("Instance deletion task failed: {error}")))?
        .map_err(|error| Status::failed_precondition(format!("{error:#}")))?;
        Ok(Response::new(
            lgm_proto::daemon::DeleteMinecraftInstanceReply {},
        ))
    }

    async fn create_minecraft_instance(
        &self,
        request: Request<proto::CreateMinecraftInstanceRequest>,
    ) -> Result<Response<proto::MinecraftInstance>, Status> {
        let api = minecraft_versions::Api::new().map_err(precondition)?;
        minecraft_instances::create(
            self.paths.clone(),
            self.database.clone(),
            request.into_inner(),
            &api,
        )
        .await
        .map(Response::new)
        .map_err(precondition)
    }

    async fn update_minecraft_instance(
        &self,
        request: Request<proto::UpdateMinecraftInstanceRequest>,
    ) -> Result<Response<proto::MinecraftInstance>, Status> {
        let api = minecraft_versions::Api::new().map_err(precondition)?;
        minecraft_instances::update(
            self.paths.clone(),
            self.database.clone(),
            request.into_inner(),
            &api,
        )
        .await
        .map(Response::new)
        .map_err(precondition)
    }

    async fn get_minecraft_runtime_settings(
        &self,
        request: Request<proto::GetMinecraftRuntimeSettingsRequest>,
    ) -> Result<Response<proto::MinecraftRuntimeSettings>, Status> {
        let (paths, database) = (self.paths.clone(), self.database.clone());
        tokio::task::spawn_blocking(move || {
            minecraft_instances::runtime_settings(&paths, &database, request.get_ref())
        })
        .await
        .map_err(|error| Status::internal(error.to_string()))?
        .map(Response::new)
        .map_err(precondition)
    }

    async fn set_minecraft_runtime_settings(
        &self,
        request: Request<proto::SetMinecraftRuntimeSettingsRequest>,
    ) -> Result<Response<proto::MinecraftRuntimeSettings>, Status> {
        let (paths, database) = (self.paths.clone(), self.database.clone());
        tokio::task::spawn_blocking(move || {
            minecraft_instances::set_runtime_settings(&paths, &database, request.into_inner())
        })
        .await
        .map_err(|error| Status::internal(error.to_string()))?
        .map(Response::new)
        .map_err(precondition)
    }

    async fn list_minecraft_versions(
        &self,
        request: Request<proto::ListMinecraftVersionsRequest>,
    ) -> Result<Response<proto::ListMinecraftVersionsReply>, Status> {
        let api = minecraft_versions::Api::new().map_err(precondition)?;
        minecraft_instances::list_versions(&self.paths, &api, request.into_inner().refresh)
            .await
            .map(Response::new)
            .map_err(precondition)
    }

    async fn list_minecraft_loader_versions(
        &self,
        request: Request<proto::ListMinecraftLoaderVersionsRequest>,
    ) -> Result<Response<proto::ListMinecraftLoaderVersionsReply>, Status> {
        let upstream = minecraft_install::Upstream::official().map_err(precondition)?;
        minecraft_instances::list_loader_versions(&self.paths, &upstream, request.into_inner())
            .await
            .map(Response::new)
            .map_err(precondition)
    }

    async fn list_minecraft_accounts(
        &self,
        _request: Request<lgm_proto::daemon::ListMinecraftAccountsRequest>,
    ) -> Result<Response<lgm_proto::daemon::MinecraftAccounts>, Status> {
        Ok(Response::new(self.accounts.list()?))
    }

    async fn set_minecraft_client_id(
        &self,
        request: Request<lgm_proto::daemon::SetMinecraftClientIdRequest>,
    ) -> Result<Response<lgm_proto::daemon::MinecraftAccounts>, Status> {
        Ok(Response::new(
            self.accounts
                .set_client_id(&request.into_inner().client_id)?,
        ))
    }

    async fn start_minecraft_sign_in(
        &self,
        request: Request<lgm_proto::daemon::StartMinecraftSignInRequest>,
    ) -> Result<Response<lgm_proto::daemon::MinecraftSignIn>, Status> {
        Ok(Response::new(
            self.accounts
                .start_sign_in(request.into_inner().allow_file_storage)
                .await?,
        ))
    }

    async fn get_minecraft_sign_in(
        &self,
        request: Request<lgm_proto::daemon::MinecraftSignInRequest>,
    ) -> Result<Response<lgm_proto::daemon::MinecraftSignIn>, Status> {
        Ok(Response::new(
            self.accounts.sign_in(&request.into_inner().sign_in_id)?,
        ))
    }

    async fn cancel_minecraft_sign_in(
        &self,
        request: Request<lgm_proto::daemon::MinecraftSignInRequest>,
    ) -> Result<Response<lgm_proto::daemon::MinecraftSignIn>, Status> {
        Ok(Response::new(
            self.accounts
                .cancel_sign_in(&request.into_inner().sign_in_id)?,
        ))
    }

    async fn set_active_minecraft_account(
        &self,
        request: Request<lgm_proto::daemon::MinecraftAccountRequest>,
    ) -> Result<Response<lgm_proto::daemon::MinecraftAccounts>, Status> {
        Ok(Response::new(
            self.accounts.set_active(&request.into_inner().account_id)?,
        ))
    }

    async fn remove_minecraft_account(
        &self,
        request: Request<lgm_proto::daemon::MinecraftAccountRequest>,
    ) -> Result<Response<lgm_proto::daemon::MinecraftAccounts>, Status> {
        Ok(Response::new(
            self.accounts
                .remove(&request.into_inner().account_id)
                .await?,
        ))
    }

    async fn check_minecraft_account(
        &self,
        request: Request<lgm_proto::daemon::CheckMinecraftAccountRequest>,
    ) -> Result<Response<lgm_proto::daemon::MinecraftAccountCheck>, Status> {
        Ok(Response::new(
            self.accounts.check(request.into_inner()).await?,
        ))
    }

    async fn start_minecraft_launch(
        &self,
        request: Request<proto::StartMinecraftLaunchRequest>,
    ) -> Result<Response<Operation>, Status> {
        let upstream = minecraft_install::Upstream::official().map_err(precondition)?;
        minecraft_launch::start(
            self.paths.clone(),
            self.database.clone(),
            self.accounts.clone(),
            upstream,
            request.into_inner(),
        )
        .await
        .map(|operation| Response::new(stored_operation_message(operation)))
    }

    async fn start_minecraft_adoption(
        &self,
        request: Request<proto::StartMinecraftAdoptionRequest>,
    ) -> Result<Response<Operation>, Status> {
        minecraft_workspace::adoption::start(
            self.paths.clone(),
            self.database.clone(),
            request.into_inner(),
        )
        .map(|operation| Response::new(stored_operation_message(operation)))
        .map_err(precondition)
    }

    async fn preview_minecraft_modpack(
        &self,
        request: Request<proto::PreviewMinecraftModpackRequest>,
    ) -> Result<Response<proto::MinecraftModpack>, Status> {
        minecraft_workspace::modpack::preview(&self.curseforge, request.into_inner())
            .await
            .map(Response::new)
            .map_err(precondition)
    }

    async fn start_minecraft_modpack_import(
        &self,
        request: Request<proto::StartMinecraftModpackImportRequest>,
    ) -> Result<Response<Operation>, Status> {
        minecraft_workspace::modpack::Sources::official()
            .and_then(|sources| {
                minecraft_workspace::modpack::start(
                    self.paths.clone(),
                    self.database.clone(),
                    self.curseforge.clone(),
                    sources,
                    request.into_inner(),
                )
            })
            .map(|operation| Response::new(stored_operation_message(operation)))
            .map_err(precondition)
    }

    async fn get_curse_forge_key(
        &self,
        _request: Request<proto::GetCurseForgeKeyRequest>,
    ) -> Result<Response<proto::CurseForgeKey>, Status> {
        self.curseforge
            .status()
            .map(Response::new)
            .map_err(precondition)
    }

    async fn set_curse_forge_key(
        &self,
        request: Request<proto::SetCurseForgeKeyRequest>,
    ) -> Result<Response<proto::CurseForgeKey>, Status> {
        self.curseforge
            .set(request.into_inner())
            .await
            .map(Response::new)
            .map_err(precondition)
    }

    async fn get_minecraft_log(
        &self,
        request: Request<proto::GetMinecraftLogRequest>,
    ) -> Result<Response<proto::MinecraftLogExcerpt>, Status> {
        let (paths, database) = (self.paths.clone(), self.database.clone());
        tokio::task::spawn_blocking(move || {
            minecraft_launch::log(&paths, &database, request.into_inner())
        })
        .await
        .map_err(|error| Status::internal(error.to_string()))?
        .map(Response::new)
        .map_err(precondition)
    }

    async fn get_minecraft_crash_report(
        &self,
        request: Request<proto::GetMinecraftCrashReportRequest>,
    ) -> Result<Response<proto::MinecraftCrashReport>, Status> {
        let (paths, database) = (self.paths.clone(), self.database.clone());
        tokio::task::spawn_blocking(move || {
            minecraft_launch::crash_report(&paths, &database, request.into_inner())
        })
        .await
        .map_err(|error| Status::internal(error.to_string()))?
        .map(Response::new)
        .map_err(precondition)
    }

    async fn list_java_runtimes(
        &self,
        _request: Request<lgm_proto::daemon::ListJavaRuntimesRequest>,
    ) -> Result<Response<lgm_proto::daemon::ListJavaRuntimesReply>, Status> {
        java_runtimes::list(self.paths.clone(), self.database.clone())
            .await
            .map(Response::new)
            .map_err(|error| Status::internal(format!("{error:#}")))
    }

    async fn resolve_java_runtime(
        &self,
        request: Request<lgm_proto::daemon::ResolveJavaRuntimeRequest>,
    ) -> Result<Response<lgm_proto::daemon::ResolveJavaRuntimeReply>, Status> {
        java_runtimes::resolve(self.paths.clone(), request.into_inner())
            .await
            .map(Response::new)
            .map_err(|error| Status::failed_precondition(format!("{error:#}")))
    }

    async fn start_java_download(
        &self,
        request: Request<lgm_proto::daemon::StartJavaDownloadRequest>,
    ) -> Result<Response<Operation>, Status> {
        java_runtimes::Adoptium::new()
            .and_then(|source| {
                java_runtimes::start_download(
                    self.paths.clone(),
                    self.database.clone(),
                    source,
                    request.into_inner().major,
                )
            })
            .map(|operation| Response::new(stored_operation_message(operation)))
            .map_err(|error| Status::failed_precondition(format!("{error:#}")))
    }

    async fn list_game_sessions(
        &self,
        request: Request<SessionRequest>,
    ) -> Result<Response<lgm_proto::daemon::GameSessionsReply>, Status> {
        let id = request.into_inner().game_app_id;
        require_integration(&id, Capability::ReadRegistry)?;
        let session_ids = self
            .database
            .session_ids_for_game(&id)
            .map_err(|error| Status::internal(error.to_string()))?;
        Ok(Response::new(lgm_proto::daemon::GameSessionsReply {
            session_ids,
        }))
    }

    async fn preview_archive(
        &self,
        request: Request<PreviewArchiveRequest>,
    ) -> Result<Response<ArchivePreviewReply>, Status> {
        let request = request.into_inner();
        let integration = require_integration(&request.game_id, Capability::Import)?;
        let path = PathBuf::from(request.path);
        let preview = tokio::task::spawn_blocking(move || integration.preview_archive(&path))
            .await
            .map_err(|error| Status::internal(format!("archive preview task failed: {error}")))?
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        let files = preview
            .files
            .into_iter()
            .map(|file| ArchiveFile {
                source_path: file.source_path,
                recognized: file.destination.is_some(),
                destination: file.destination.unwrap_or_default(),
                kind: file.kind,
                size: file.size,
            })
            .collect();
        Ok(Response::new(ArchivePreviewReply {
            archive_path: preview.archive_path.display().to_string(),
            suggested_name: preview.suggested_name,
            format: preview.format,
            sha256: preview.sha256,
            archive_size: preview.archive_size,
            unpacked_size: preview.unpacked_size,
            entry_count: preview.entry_count as u32,
            recognized_count: preview.recognized_count as u32,
            files,
            warnings: preview.warnings,
            can_import: preview.can_import,
        }))
    }

    async fn import_archive(
        &self,
        request: Request<ImportArchiveRequest>,
    ) -> Result<Response<ImportArchiveReply>, Status> {
        let request = request.into_inner();
        let integration = require_integration(&request.game_app_id, Capability::Import)?;
        let name = validate_mod_name(&request.name).map_err(Status::invalid_argument)?;
        let paths = self.paths.clone();
        let database = self.database.clone();
        let stored = tokio::task::spawn_blocking(move || {
            import_archive_inner_with_progress(
                &paths,
                &database,
                integration.game_id(),
                &PathBuf::from(request.path),
                &request.expected_sha256,
                &name,
                &archive_mappings(request.mappings),
                &request.update_mod_id,
                |_, _, _| Ok(()),
            )
        })
        .await
        .map_err(|error| Status::internal(format!("archive import task failed: {error}")))?
        .map_err(|error| Status::invalid_argument(error.to_string()))?;
        Ok(Response::new(ImportArchiveReply {
            r#mod: Some(stored_mod_message(stored)),
        }))
    }

    async fn start_import(
        &self,
        request: Request<ImportArchiveRequest>,
    ) -> Result<Response<Operation>, Status> {
        let request = request.into_inner();
        let integration = require_integration(&request.game_app_id, Capability::Import)?;
        let name = validate_mod_name(&request.name).map_err(Status::invalid_argument)?;
        let operation_id = Uuid::new_v4().to_string();
        let operation = self
            .database
            .create_operation(&operation_id, "import", &request.game_app_id)
            .map_err(|error| Status::failed_precondition(error.to_string()))?;
        let paths = self.paths.clone();
        let database = self.database.clone();
        tokio::spawn(async move {
            let import_paths = paths.clone();
            let import_database = database.clone();
            let import_id = operation_id.clone();
            let result = tokio::task::spawn_blocking(move || {
                import_archive_inner_with_progress(
                    &import_paths,
                    &import_database,
                    integration.game_id(),
                    &PathBuf::from(request.path),
                    &request.expected_sha256,
                    &name,
                    &archive_mappings(request.mappings),
                    &request.update_mod_id,
                    |completed, total, message| {
                        if import_database.operation_cancel_requested(&import_id)? {
                            bail!("operation cancelled");
                        }
                        import_database
                            .update_operation_progress(&import_id, completed, total, message)
                    },
                )
            })
            .await;
            match result {
                Ok(Ok(imported)) => {
                    if let Err(error) = source_operation::complete_import(
                        paths,
                        database.clone(),
                        &operation_id,
                        imported,
                    )
                    .await
                    {
                        let _ = database.fail_operation(&operation_id, &error.to_string(), false);
                    }
                }
                failure => {
                    let error = match failure {
                        Ok(Err(error)) => error.to_string(),
                        Err(error) => format!("archive import task failed: {error}"),
                        Ok(Ok(_)) => unreachable!(),
                    };
                    let cancelled = database
                        .operation_cancel_requested(&operation_id)
                        .unwrap_or(false);
                    let _ = database.fail_operation(&operation_id, &error, cancelled);
                }
            }
        });
        Ok(Response::new(stored_operation_message(operation)))
    }

    async fn list_mods(
        &self,
        request: Request<ListModsRequest>,
    ) -> Result<Response<ListModsReply>, Status> {
        let request = request.into_inner();
        require_integration(&request.game_app_id, Capability::ReadRegistry)?;
        let mods = self
            .database
            .list_mods(&request.game_app_id)
            .map_err(|error| Status::internal(format!("list mods: {error}")))?
            .into_iter()
            .map(stored_mod_message)
            .collect();
        Ok(Response::new(ListModsReply { mods }))
    }

    async fn get_mod(
        &self,
        request: Request<GetModRequest>,
    ) -> Result<Response<GetModReply>, Status> {
        let request = request.into_inner();
        require_mod_integration(&self.database, &request.mod_id, Capability::ReadRegistry)?;
        let details = self
            .database
            .get_mod(&request.mod_id)
            .map_err(|error| Status::internal(format!("read mod: {error}")))?
            .ok_or_else(|| Status::not_found("mod does not exist"))?;
        let versions = self
            .database
            .list_versions(&request.mod_id)
            .map_err(|error| Status::internal(format!("read mod versions: {error}")))?;
        Ok(Response::new(GetModReply {
            versions: versions.into_iter().map(mod_version_message).collect(),
            nexus: details.nexus.map(nexus_source_message),
            r#mod: Some(stored_mod_message(details.r#mod)),
            files: details
                .files
                .into_iter()
                .map(|file| ModFile {
                    source_path: file.source_path,
                    destination: file.destination,
                    kind: file.kind,
                    content_sha256: file.content_hash,
                    size: file.size,
                })
                .collect(),
            source: details.source.map(|source| ImportSource {
                kind: source.kind,
                original_path: source.original_path,
                original_filename: source.original_filename,
                archive_size: source.archive_size,
                imported_at: source.imported_at,
            }),
        }))
    }

    async fn identify_mod_source(
        &self,
        request: Request<lgm_proto::daemon::IdentifyModSourceRequest>,
    ) -> Result<Response<lgm_proto::daemon::NexusSource>, Status> {
        let request = request.into_inner();
        let integration =
            require_mod_integration(&self.database, &request.mod_id, Capability::Nexus)?;
        let _permit = nexus::LOOKUP_LOCK
            .try_acquire()
            .map_err(|_| Status::resource_exhausted("another Nexus lookup is in progress"))?;
        let (version_id, sha256, format) = self
            .database
            .archive_identity(integration.game_id(), &request.mod_id)
            .map_err(|e| Status::not_found(e.to_string()))?;
        let previous = self
            .database
            .get_mod(&request.mod_id)
            .map_err(|e| Status::internal(e.to_string()))?
            .and_then(|details| details.nexus);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        if let Some(source) = previous.as_ref() {
            let age = now.saturating_sub(source.checked_at);
            if age < 60 || (!request.refresh && age < 24 * 60 * 60) {
                return Ok(Response::new(nexus_source_message(source.clone())));
            }
        }
        let root = self.paths.archives_dir.clone();
        nexus::reserve_lookup(now).map_err(|e| Status::resource_exhausted(e.to_string()))?;
        let hash = sha256.clone();
        let md5 = tokio::task::spawn_blocking(move || nexus::archive_md5(&root, &hash, &format))
            .await
            .map_err(|e| Status::internal(e.to_string()))?
            .map_err(|e| Status::failed_precondition(e.to_string()))?;
        let candidates = nexus::lookup(&md5)
            .await
            .map_err(|e| Status::unavailable(e.to_string()))?;
        let selected_file_id = nexus::selected_match(previous.as_ref(), &candidates);
        let source = nexus::Source {
            md5,
            checked_at: now,
            selected_file_id,
            candidates,
        };
        self.database
            .save_nexus_source(&request.mod_id, &version_id, &sha256, &source)
            .map_err(|e| Status::failed_precondition(e.to_string()))?;
        Ok(Response::new(nexus_source_message(source)))
    }

    async fn start_identify_sources(
        &self,
        request: Request<lgm_proto::daemon::IdentifySourcesRequest>,
    ) -> Result<Response<Operation>, Status> {
        let request = request.into_inner();
        require_integration(&request.game_app_id, Capability::Nexus)?;
        let permit = nexus::LOOKUP_LOCK
            .try_acquire()
            .map_err(|_| Status::resource_exhausted("another Nexus lookup is in progress"))?;
        let id = Uuid::new_v4().to_string();
        let operation = self
            .database
            .create_operation(&id, "identify_sources", &request.game_app_id)
            .map_err(|e| Status::failed_precondition(e.to_string()))?;
        let paths = self.paths.clone();
        let database = self.database.clone();
        tokio::spawn(async move {
            let _permit = permit;
            if let Err(error) =
                source_operation::run(paths, database.clone(), &id, request.refresh).await
            {
                let cancelled = database.operation_cancel_requested(&id).unwrap_or(false);
                let _ = database.fail_operation(&id, &error.to_string(), cancelled);
            }
        });
        Ok(Response::new(stored_operation_message(operation)))
    }

    async fn start_check_nexus_updates(
        &self,
        request: Request<lgm_proto::daemon::CheckNexusUpdatesRequest>,
    ) -> Result<Response<Operation>, Status> {
        let request = request.into_inner();
        require_integration(&request.game_app_id, Capability::Nexus)?;
        let permit = nexus::LOOKUP_LOCK
            .try_acquire()
            .map_err(|_| Status::resource_exhausted("another Nexus lookup is in progress"))?;
        let id = Uuid::new_v4().to_string();
        let operation = self
            .database
            .create_operation(&id, "check_nexus_updates", &request.game_app_id)
            .map_err(|e| Status::failed_precondition(e.to_string()))?;
        let database = self.database.clone();
        tokio::spawn(async move {
            let _permit = permit;
            if let Err(error) = nexus_updates::run(database.clone(), &id, request.refresh).await {
                let cancelled = database.operation_cancel_requested(&id).unwrap_or(false);
                let _ = database.fail_operation(&id, &error.to_string(), cancelled);
            }
        });
        Ok(Response::new(stored_operation_message(operation)))
    }

    async fn select_mod_source(
        &self,
        request: Request<lgm_proto::daemon::SelectModSourceRequest>,
    ) -> Result<Response<lgm_proto::daemon::NexusSource>, Status> {
        let _permit = nexus::LOOKUP_LOCK
            .try_acquire()
            .map_err(|_| Status::resource_exhausted("another Nexus lookup is in progress"))?;
        let request = request.into_inner();
        require_mod_integration(&self.database, &request.mod_id, Capability::Nexus)?;
        let source = self
            .database
            .select_nexus_source(&request.mod_id, request.file_id)
            .map_err(|e| Status::failed_precondition(e.to_string()))?;
        Ok(Response::new(nexus_source_message(source)))
    }

    async fn rename_mod(
        &self,
        request: Request<RenameModRequest>,
    ) -> Result<Response<Mod>, Status> {
        let request = request.into_inner();
        require_mod_integration(&self.database, &request.mod_id, Capability::ManageMods)?;
        let name = validate_mod_name(&request.name).map_err(Status::invalid_argument)?;
        let updated = self
            .database
            .rename_mod(&request.mod_id, &name)
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        Ok(Response::new(stored_mod_message(updated)))
    }

    async fn remove_mod(
        &self,
        request: Request<RemoveModRequest>,
    ) -> Result<Response<Mod>, Status> {
        let request = request.into_inner();
        require_mod_integration(&self.database, &request.mod_id, Capability::ManageMods)?;
        let removed = self
            .database
            .remove_mod(&request.mod_id)
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        Ok(Response::new(stored_mod_message(removed)))
    }

    async fn set_mod_enabled(
        &self,
        request: Request<SetModEnabledRequest>,
    ) -> Result<Response<SetModEnabledReply>, Status> {
        let request = request.into_inner();
        require_mod_integration(&self.database, &request.mod_id, Capability::ManageMods)?;
        let updated = self
            .database
            .set_mod_enabled(&request.mod_id, request.enabled)
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        Ok(Response::new(SetModEnabledReply {
            r#mod: Some(stored_mod_message(updated)),
        }))
    }

    async fn set_all_mods_enabled(
        &self,
        request: Request<SetAllModsEnabledRequest>,
    ) -> Result<Response<ListModsReply>, Status> {
        let request = request.into_inner();
        require_integration(&request.game_app_id, Capability::ManageMods)?;
        self.database
            .set_all_mods_enabled(&request.game_app_id, request.enabled)
            .map_err(|error| Status::failed_precondition(error.to_string()))?;
        let mods = self
            .database
            .list_mods(&request.game_app_id)
            .map_err(|error| Status::internal(error.to_string()))?;
        Ok(Response::new(ListModsReply {
            mods: mods.into_iter().map(stored_mod_message).collect(),
        }))
    }

    async fn list_mod_configurations(
        &self,
        request: Request<ListModsRequest>,
    ) -> Result<Response<ModConfigurations>, Status> {
        let request = request.into_inner();
        require_integration(&request.game_app_id, Capability::ReadRegistry)?;
        let configurations = self
            .database
            .list_configurations(&request.game_app_id)
            .map_err(|error| Status::internal(error.to_string()))?;
        Ok(Response::new(ModConfigurations {
            configurations: configurations
                .into_iter()
                .map(configuration_message)
                .collect(),
        }))
    }

    async fn save_mod_configuration(
        &self,
        request: Request<SaveModConfigurationRequest>,
    ) -> Result<Response<ModConfiguration>, Status> {
        let request = request.into_inner();
        require_integration(&request.game_app_id, Capability::ManageMods)?;
        let saved = self
            .database
            .save_configuration(&request.game_app_id, &request.name)
            .map_err(|error| Status::failed_precondition(error.to_string()))?;
        Ok(Response::new(configuration_message(saved)))
    }

    async fn apply_mod_configuration(
        &self,
        request: Request<ModConfigurationRequest>,
    ) -> Result<Response<ListModsReply>, Status> {
        let request = request.into_inner();
        require_integration(&request.game_app_id, Capability::ManageMods)?;
        self.database
            .apply_configuration(&request.game_app_id, &request.configuration_id)
            .map_err(|error| Status::failed_precondition(error.to_string()))?;
        let mods = self
            .database
            .list_mods(&request.game_app_id)
            .map_err(|error| Status::internal(error.to_string()))?;
        Ok(Response::new(ListModsReply {
            mods: mods.into_iter().map(stored_mod_message).collect(),
        }))
    }

    async fn delete_mod_configuration(
        &self,
        request: Request<ModConfigurationRequest>,
    ) -> Result<Response<ModConfigurations>, Status> {
        let request = request.into_inner();
        require_integration(&request.game_app_id, Capability::ManageMods)?;
        self.database
            .delete_configuration(&request.game_app_id, &request.configuration_id)
            .map_err(|error| Status::failed_precondition(error.to_string()))?;
        let configurations = self
            .database
            .list_configurations(&request.game_app_id)
            .map_err(|error| Status::internal(error.to_string()))?;
        Ok(Response::new(ModConfigurations {
            configurations: configurations
                .into_iter()
                .map(configuration_message)
                .collect(),
        }))
    }

    async fn list_conflicts(
        &self,
        request: Request<ListConflictsRequest>,
    ) -> Result<Response<ListConflictsReply>, Status> {
        let request = request.into_inner();
        require_integration(&request.game_app_id, Capability::ReadRegistry)?;
        let conflicts = self
            .database
            .list_conflicts(&request.game_app_id)
            .map_err(|error| Status::internal(format!("list conflicts: {error}")))?
            .into_iter()
            .map(stored_conflict_message)
            .collect();
        Ok(Response::new(ListConflictsReply { conflicts }))
    }

    async fn set_conflict_winner(
        &self,
        request: Request<SetConflictWinnerRequest>,
    ) -> Result<Response<SetConflictWinnerReply>, Status> {
        let request = request.into_inner();
        require_integration(&request.game_app_id, Capability::Conflicts)?;
        let conflict = self
            .database
            .set_conflict_winner(
                &request.game_app_id,
                &request.destination,
                &request.winner_mod_id,
            )
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        Ok(Response::new(SetConflictWinnerReply {
            conflict: Some(stored_conflict_message(conflict)),
        }))
    }

    async fn prepare(
        &self,
        request: Request<PrepareRequest>,
    ) -> Result<Response<PrepareReply>, Status> {
        let app_id = request.into_inner().game_app_id;
        require_integration(&app_id, Capability::Prepare)?;
        let paths = self.paths.clone();
        let database = self.database.clone();
        let reply = tokio::task::spawn_blocking(move || prepare_inner(&paths, &database, &app_id))
            .await
            .map_err(|error| Status::internal(format!("prepare task failed: {error}")))?
            .map_err(|error| Status::failed_precondition(error.to_string()))?;
        Ok(Response::new(reply))
    }

    async fn get_preparation_status(
        &self,
        request: Request<PreparationStatusRequest>,
    ) -> Result<Response<PreparationStatusReply>, Status> {
        let request = request.into_inner();
        require_integration(&request.game_app_id, Capability::ReadRegistry)?;
        let status = self
            .database
            .latest_preparation(&request.game_app_id)
            .map_err(|error| Status::internal(format!("read preparation status: {error}")))?;
        Ok(Response::new(match status {
            Some(value) => PreparationStatusReply {
                prepared: matches!(value.state.as_str(), "prepared" | "active"),
                generation_id: value.generation_id,
                baseline_id: value.baseline_id,
                baseline_identity_sha256: value.baseline_identity_hash,
                game_build_id: value.game_build_id,
                baseline_file_count: value.baseline_file_count,
                baseline_total_size: value.baseline_total_size,
                entry_count: value.entry_count,
                state: value.state,
            },
            None => PreparationStatusReply {
                prepared: false,
                ..Default::default()
            },
        }))
    }

    async fn verify_generation(
        &self,
        request: Request<VerifyGenerationRequest>,
    ) -> Result<Response<VerifyGenerationReply>, Status> {
        let request = request.into_inner();
        require_integration(&request.game_app_id, Capability::Prepare)?;
        let generation_id = if request.generation_id.is_empty() {
            self.database
                .latest_preparation(&request.game_app_id)
                .map_err(|error| Status::internal(error.to_string()))?
                .map(|value| value.generation_id)
                .ok_or_else(|| Status::failed_precondition("no generation has been prepared"))?
        } else {
            request.generation_id
        };
        let paths = self.paths.clone();
        let database = self.database.clone();
        let checked_id = generation_id.clone();
        let result = tokio::task::spawn_blocking(move || {
            verify_generation_inner(&paths, &database, &checked_id, &request.game_app_id)
        })
        .await
        .map_err(|error| Status::internal(format!("verification task failed: {error}")))?;
        Ok(Response::new(match result {
            Ok((entry_count, checks)) => VerifyGenerationReply {
                valid: true,
                generation_id,
                entry_count,
                checks,
                error: String::new(),
            },
            Err(error) => VerifyGenerationReply {
                valid: false,
                generation_id,
                entry_count: 0,
                checks: Vec::new(),
                error: error.to_string(),
            },
        }))
    }

    async fn start_prepare(
        &self,
        request: Request<StartPrepareRequest>,
    ) -> Result<Response<Operation>, Status> {
        let request = request.into_inner();
        require_integration(&request.game_app_id, Capability::Prepare)?;
        let app_id = request.game_app_id;
        let redmod_order = request.redmod_order;
        let operation_id = Uuid::new_v4().to_string();
        let operation = self
            .database
            .create_operation(&operation_id, "prepare", &app_id)
            .map_err(|error| Status::failed_precondition(error.to_string()))?;
        let paths = self.paths.clone();
        let database = self.database.clone();
        tokio::task::spawn_blocking(move || {
            let _ = database.update_operation_progress(&operation_id, 0, 0, "Preparing projection");
            let mut last_update = Instant::now() - Duration::from_secs(1);
            let result = prepare_inner_with_progress(
                &paths,
                &database,
                &app_id,
                &redmod_order,
                |completed, total, path| {
                    if last_update.elapsed() >= Duration::from_millis(200) || completed == total {
                        if database.operation_cancel_requested(&operation_id)? {
                            bail!("operation cancelled");
                        }
                        database.update_operation_progress(
                            &operation_id,
                            completed,
                            total,
                            &format!("Checking {}", path.display()),
                        )?;
                        last_update = Instant::now();
                    }
                    Ok(())
                },
            );
            match result {
                Ok(prepared) => {
                    let _ = database.finish_operation(&operation_id, &prepared.generation_id);
                }
                Err(error) => {
                    let cancelled = database
                        .operation_cancel_requested(&operation_id)
                        .unwrap_or(false);
                    let _ = database.fail_operation(&operation_id, &error.to_string(), cancelled);
                }
            }
        });
        Ok(Response::new(stored_operation_message(operation)))
    }

    async fn get_operation(
        &self,
        request: Request<GetOperationRequest>,
    ) -> Result<Response<Operation>, Status> {
        let operation = self
            .database
            .get_operation(&request.into_inner().operation_id)
            .map_err(|error| Status::internal(error.to_string()))?
            .ok_or_else(|| Status::not_found("operation does not exist"))?;
        Ok(Response::new(stored_operation_message(operation)))
    }

    async fn watch_operation(
        &self,
        request: Request<GetOperationRequest>,
    ) -> Result<Response<Self::WatchOperationStream>, Status> {
        let operation_id = request.into_inner().operation_id;
        let database = self.database.clone();
        let stream = async_stream::try_stream! {
            loop {
                let operation = database
                    .get_operation(&operation_id)
                    .map_err(|error| Status::internal(error.to_string()))?
                    .ok_or_else(|| Status::not_found("operation does not exist"))?;
                let terminal = matches!(operation.state.as_str(), "succeeded" | "failed" | "cancelled");
                yield stored_operation_message(operation);
                if terminal {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        };
        Ok(Response::new(Box::pin(stream)))
    }

    async fn cancel_operation(
        &self,
        request: Request<CancelOperationRequest>,
    ) -> Result<Response<Operation>, Status> {
        let operation = self
            .database
            .request_operation_cancel(&request.into_inner().operation_id)
            .map_err(|error| Status::failed_precondition(error.to_string()))?;
        Ok(Response::new(stored_operation_message(operation)))
    }

    async fn get_active_session(
        &self,
        request: Request<SessionRequest>,
    ) -> Result<Response<Session>, Status> {
        let app_id = request.into_inner().game_app_id;
        require_integration(&app_id, Capability::ReadRegistry)?;
        let session = self
            .database
            .active_session(&app_id)
            .map_err(|error| Status::internal(error.to_string()))?;
        Ok(Response::new(match session {
            Some(session) => {
                let launch = self
                    .database
                    .launch_record(&session.id)
                    .map_err(|error| Status::internal(error.to_string()))?;
                let mut reply = stored_session_message(session, true);
                reply.launch_state = launch.map(|(_, state, _)| state).unwrap_or_default();
                if read_redmod_build(&self.paths.sessions_dir.join(&reply.id).join("redmod.json"))
                    .map_err(|error| Status::internal(error.to_string()))?
                    .is_some_and(|record| record.phase != "gameplay")
                    && reply.state != "recovery_required"
                {
                    reply.launch_state = "redmod-build".into();
                }
                attach_session_report(&self.paths, &self.database, &mut reply);
                reply
            }
            None => {
                let latest = self
                    .database
                    .latest_session(&app_id)
                    .map_err(|error| Status::internal(error.to_string()))?;
                let mut reply = latest
                    .map(|session| stored_session_message(session, false))
                    .unwrap_or_default();
                reply.game_app_id = app_id;
                if Integration::parse(&reply.game_app_id)
                    .is_ok_and(|integration| integration.launch_mode() == LaunchMode::Steam)
                {
                    reply.launch_options = steam_launch_options()
                        .map_err(|error| Status::internal(error.to_string()))?;
                }
                attach_session_report(&self.paths, &self.database, &mut reply);
                reply
            }
        }))
    }

    async fn activate(
        &self,
        request: Request<ActivateRequest>,
    ) -> Result<Response<Session>, Status> {
        let app_id = request.into_inner().game_app_id;
        require_integration(&app_id, Capability::Activate)?;
        let paths = self.paths.clone();
        let database = self.database.clone();
        let session =
            tokio::task::spawn_blocking(move || activate_inner(&paths, &database, &app_id, false))
                .await
                .map_err(|error| Status::internal(format!("activation task failed: {error}")))?
                .map_err(|error| Status::failed_precondition(error.to_string()))?;
        Ok(Response::new(stored_session_message(session, true)))
    }

    async fn deactivate(
        &self,
        request: Request<DeactivateRequest>,
    ) -> Result<Response<Session>, Status> {
        let session_id = request.into_inner().session_id;
        let paths = self.paths.clone();
        let database = self.database.clone();
        let session =
            tokio::task::spawn_blocking(move || deactivate_inner(&paths, &database, &session_id))
                .await
                .map_err(|error| Status::internal(format!("deactivation task failed: {error}")))?
                .map_err(|error| Status::failed_precondition(error.to_string()))?;
        Ok(Response::new(stored_session_message(session, false)))
    }

    async fn launch(&self, request: Request<ActivateRequest>) -> Result<Response<Session>, Status> {
        let request = request.into_inner();
        require_integration(&request.game_app_id, Capability::Launch)?;
        let app_id = request.game_app_id;
        let diagnostic_logging = request.diagnostic_logging;
        let deployment_only = request.deployment_only;
        let paths = self.paths.clone();
        let database = self.database.clone();
        let session = tokio::task::spawn_blocking(move || -> Result<_> {
            let session = activate_inner(&paths, &database, &app_id, true)?;
            if deployment_only {
                let path = paths.sessions_dir.join(&session.id).join("redmod.json");
                let Some(mut record) = read_redmod_build(&path)? else {
                    deactivate_inner(&paths, &database, &session.id)?;
                    bail!("deployment-only mode requires an enabled REDmod package");
                };
                record.deployment_only = true;
                lgm_core::session_report::write_atomic(&path, &record)?;
            }
            if diagnostic_logging {
                let directory = paths.sessions_dir.join(&session.id).join("proton");
                fs::create_dir(&directory)?;
                fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?;
            }
            let token = Uuid::new_v4().to_string();
            if let Err(error) = database.request_launch(&session.id, &token) {
                let _ = deactivate_inner(&paths, &database, &session.id);
                return Err(error);
            }
            match without_secrets(&mut ProcessCommand::new("steam"))
                .args(Integration::parse(&app_id)?.launch_arguments()?)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                Ok(mut child) => {
                    std::thread::spawn(move || {
                        let _ = child.wait();
                    });
                }
                Err(error) => {
                    database.set_launch_state(&session.id, "ambiguous")?;
                    database.mark_session_recovery_required(
                        &session.id,
                        &format!("Steam submission failed: {error}"),
                    )?;
                    return Err(error).context("start Steam");
                }
            }
            Ok(session)
        })
        .await
        .map_err(|error| Status::internal(error.to_string()))?
        .map_err(|error| Status::failed_precondition(error.to_string()))?;
        let mut reply = stored_session_message(session, true);
        reply.launch_state = "requested".into();
        Ok(Response::new(reply))
    }

    async fn claim_launch(
        &self,
        request: Request<ClaimLaunchRequest>,
    ) -> Result<Response<LaunchTicket>, Status> {
        let request = request.into_inner();
        require_integration(&request.game_app_id, Capability::Launch)?;
        let app_id = request.game_app_id;
        let session = self
            .database
            .active_session(&app_id)
            .map_err(|error| Status::internal(error.to_string()))?
            .ok_or_else(|| Status::failed_precondition("no LGMod session is active"))?;
        lgmfs::mountinfo::verify_lgm_mount(
            Path::new(&session.mount_root),
            &session.id,
            &session.mount_token,
        )
        .map_err(|error| Status::failed_precondition(error.to_string()))?;
        let generation = self
            .database
            .generation(&session.generation_id)
            .map_err(|error| Status::internal(error.to_string()))?
            .ok_or_else(|| Status::failed_precondition("generation is missing"))?;
        let visibility_probe = launch_visibility_probe(&session, &generation).map_err(|error| {
            let _ = self.database.set_launch_state(&session.id, "ambiguous");
            let _ = self.database.mark_session_recovery_required(
                &session.id,
                &format!("Steam launch handoff failed: {error}. Deactivate before retrying."),
            );
            Status::failed_precondition(error.to_string())
        })?;
        let build_path = self
            .paths
            .sessions_dir
            .join(&session.id)
            .join("redmod.json");
        let mut build = read_redmod_build(&build_path)
            .map_err(|error| Status::failed_precondition(error.to_string()))?;
        if let Some(record) = &mut build {
            let resolved = lgm_core::projection::ProjectionGeneration::read_verified(
                Path::new(&generation.manifest_path),
                &generation.manifest_hash,
            )
            .map_err(|error| Status::failed_precondition(error.to_string()))?;
            record.identity = Some(
                lgm_core::redmod::BuildIdentity::capture(&resolved, &request.runtime_identity)
                    .map_err(|error| Status::failed_precondition(error.to_string()))?,
            );
            record.phase = "building".into();
        }
        let token = self
            .database
            .claim_launch(&session.id)
            .map_err(|error| Status::failed_precondition(error.to_string()))?;
        if let Some(record) = &build {
            lgm_core::session_report::write_atomic(&build_path, record)
                .map_err(|error| Status::internal(error.to_string()))?;
        }
        Ok(Response::new(LaunchTicket {
            redmod_build: build.is_some(),
            redmod_tool: if build.is_some() {
                lgm_core::redmod::tool_path(Path::new(&generation.baseline.install_path))
                    .map_err(|error| Status::failed_precondition(error.to_string()))?
                    .map(|path| path.display().to_string())
                    .unwrap_or_default()
            } else {
                String::new()
            },
            game_root: if build.is_some() {
                session.mount_root.clone()
            } else {
                generation.baseline.install_path.clone()
            },
            redmod_order: build
                .as_ref()
                .and_then(|b| b.identity.as_ref())
                .map(|id| id.order.clone())
                .unwrap_or_default(),
            modded: build.is_some(),
            deployment_only: build.as_ref().is_some_and(|record| record.deployment_only),
            proton_log_dir: {
                let directory = self.paths.sessions_dir.join(&session.id).join("proton");
                if directory.is_dir() {
                    directory.display().to_string()
                } else {
                    String::new()
                }
            },
            registration_path: self
                .paths
                .sessions_dir
                .join(&session.id)
                .join("launch.json")
                .display()
                .to_string(),
            session_id: session.id,
            token,
            visibility_probe: visibility_probe.display().to_string(),
        }))
    }

    async fn complete_redmod_build(
        &self,
        request: Request<CompleteRedmodBuildRequest>,
    ) -> Result<Response<LaunchTicket>, Status> {
        let request = request.into_inner();
        let paths = self.paths.clone();
        let database = self.database.clone();
        let result =
            tokio::task::spawn_blocking(move || complete_redmod_inner(&paths, &database, &request))
                .await
                .map_err(|error| Status::internal(error.to_string()))?;
        result
            .map(Response::new)
            .map_err(|error| Status::failed_precondition(error.to_string()))
    }

    async fn get_settings_status(
        &self,
        request: Request<SessionRequest>,
    ) -> Result<Response<SettingsStatus>, Status> {
        let request = request.into_inner();
        require_integration(&request.game_app_id, Capability::Settings)?;
        settings_status_inner(&self.paths, &self.database, &request.game_app_id)
            .map(Response::new)
            .map_err(|error| Status::failed_precondition(error.to_string()))
    }
    async fn reset_settings(
        &self,
        request: Request<ResetSettingsRequest>,
    ) -> Result<Response<SettingsStatus>, Status> {
        let request = request.into_inner();
        require_integration(&request.game_app_id, Capability::Settings)?;
        let status = settings_status_inner(&self.paths, &self.database, &request.game_app_id)
            .map_err(|error| Status::failed_precondition(error.to_string()))?;
        if !status
            .decisions
            .iter()
            .any(|decision| decision.owner == request.owner && decision.state != "disabled")
        {
            return Err(Status::invalid_argument(
                "no retained active-owner settings to reset",
            ));
        }
        self.database
            .reset_settings(&request.game_app_id, &request.owner)
            .map_err(|error| Status::failed_precondition(error.to_string()))?;
        self.get_settings_status(Request::new(SessionRequest {
            game_app_id: request.game_app_id,
        }))
        .await
    }

    async fn set_mod_version(
        &self,
        request: Request<ModVersionRequest>,
    ) -> Result<Response<Mod>, Status> {
        let request = request.into_inner();
        require_mod_integration(&self.database, &request.mod_id, Capability::ManageMods)?;
        let updated = self
            .database
            .set_active_version(&request.mod_id, &request.version_id)
            .map_err(|error| Status::failed_precondition(error.to_string()))?;
        Ok(Response::new(stored_mod_message(updated)))
    }

    async fn delete_mod_version(
        &self,
        request: Request<ModVersionRequest>,
    ) -> Result<Response<Mod>, Status> {
        let request = request.into_inner();
        require_mod_integration(&self.database, &request.mod_id, Capability::ManageMods)?;
        let updated = self
            .database
            .delete_version(&request.mod_id, &request.version_id)
            .map_err(|error| Status::failed_precondition(error.to_string()))?;
        Ok(Response::new(stored_mod_message(updated)))
    }

    async fn merge_mods(
        &self,
        request: Request<MergeModsRequest>,
    ) -> Result<Response<Mod>, Status> {
        let request = request.into_inner();
        let target = require_mod_integration(
            &self.database,
            &request.target_mod_id,
            Capability::ManageMods,
        )?;
        let source = require_mod_integration(
            &self.database,
            &request.source_mod_id,
            Capability::ManageMods,
        )?;
        if target.game_id() != source.game_id() {
            return Err(Status::invalid_argument(
                "both mods must belong to the same game",
            ));
        }
        let merged = self
            .database
            .merge_mods(&request.target_mod_id, &request.source_mod_id)
            .map_err(|error| Status::failed_precondition(error.to_string()))?;
        Ok(Response::new(stored_mod_message(merged)))
    }

    async fn find_mod_matches(
        &self,
        request: Request<FindModMatchesRequest>,
    ) -> Result<Response<ModMatches>, Status> {
        let request = request.into_inner();
        require_integration(&request.game_app_id, Capability::ReadRegistry)?;
        if request.destinations.len() > 100_000 || request.archive_name.len() > 4096 {
            return Err(Status::invalid_argument("archive is too large to match"));
        }
        let installed = self
            .database
            .match_inputs(&request.game_app_id)
            .map_err(|error| Status::internal(format!("read mods: {error}")))?;
        let matches = if request.mod_id.is_empty() {
            let destinations = request
                .destinations
                .iter()
                .filter(|path| !path.is_empty())
                .map(|path| path.to_lowercase())
                .collect();
            mod_matching::find_matches(
                &mod_matching::Subject {
                    name: &request.archive_name,
                    file_name: &request.archive_name,
                    nexus_mod_id: 0,
                    destinations: &destinations,
                    exclude_mod_id: None,
                },
                &installed,
            )
        } else {
            let subject = installed
                .iter()
                .find(|item| item.mod_id == request.mod_id)
                .ok_or_else(|| Status::not_found("mod does not exist"))?;
            mod_matching::find_matches(
                &mod_matching::Subject {
                    name: &subject.name,
                    file_name: &subject.original_filename,
                    nexus_mod_id: subject.nexus_mod_id,
                    destinations: &subject.destinations,
                    exclude_mod_id: Some(&subject.mod_id),
                },
                &installed,
            )
        };
        Ok(Response::new(ModMatches {
            matches: matches.into_iter().map(mod_match_message).collect(),
        }))
    }

    async fn find_duplicate_mods(
        &self,
        request: Request<ListModsRequest>,
    ) -> Result<Response<DuplicateMods>, Status> {
        let request = request.into_inner();
        require_integration(&request.game_app_id, Capability::ReadRegistry)?;
        let installed = self
            .database
            .match_inputs(&request.game_app_id)
            .map_err(|error| Status::internal(format!("read mods: {error}")))?;
        let pairs = tokio::task::spawn_blocking(move || mod_matching::duplicate_pairs(&installed))
            .await
            .map_err(|error| Status::internal(error.to_string()))?;
        Ok(Response::new(DuplicateMods {
            pairs: pairs
                .into_iter()
                .map(|pair| DuplicateMod {
                    source_mod_id: pair.source_mod_id,
                    target: Some(mod_match_message(pair.target)),
                })
                .collect(),
        }))
    }
}

fn mod_match_message(value: mod_matching::Match) -> ModMatch {
    ModMatch {
        mod_id: value.mod_id,
        mod_name: value.mod_name,
        version: value.version,
        confidence: value.confidence.as_str().to_owned(),
        reasons: value.reasons,
        shared_files: value.shared_files,
        added_files: value.added_files,
        removed_files: value.removed_files,
    }
}

fn mod_version_message(value: database::StoredVersion) -> ModVersion {
    ModVersion {
        id: value.id,
        archive_hash: value.archive_hash,
        archive_format: value.archive_format,
        imported_at: value.imported_at,
        file_count: value.file_count,
        original_filename: value.original_filename,
        archive_size: value.archive_size,
        version: value.version,
        version_from_filename: value.version_from_filename,
        nexus_file_id: value.nexus_file_id,
        active: value.active,
    }
}

fn settings_status_inner(
    paths: &AppPaths,
    database: &Database,
    app_id: &str,
) -> Result<SettingsStatus> {
    Integration::parse(app_id)?.require(Capability::Settings)?;
    let Some(prepared) = database.latest_preparation(app_id)? else {
        return Ok(SettingsStatus::default());
    };
    let generation = database
        .generation(&prepared.generation_id)?
        .context("prepared generation missing")?;
    let resolved = lgm_core::projection::ProjectionGeneration::read_verified(
        Path::new(&generation.manifest_path),
        &generation.manifest_hash,
    )?;
    let policy = Integration::parse(app_id)?.write_policy(&resolved, Path::new(""))?;
    let resets = database.settings_resets(app_id)?;
    let mut seen = std::collections::BTreeSet::new();
    let mut decisions = Vec::new();
    for (id, _, rowid) in database.retained_outputs(app_id)? {
        let path = paths.sessions_dir.join(id).join("state.json");
        if !path.is_file() {
            continue;
        }
        let snapshot: lgm_core::state::StateSnapshot = serde_json::from_reader(File::open(path)?)?;
        for owner in &snapshot.published_owners {
            if resets.get(owner).is_some_and(|floor| rowid <= *floor) || !seen.insert(owner.clone())
            {
                continue;
            }
            let rules = policy
                .rules
                .iter()
                .filter(|rule| &rule.owner == owner && rule.category == "settings")
                .collect::<Vec<_>>();
            let compatible = lgm_core::state::settings_compatible(&snapshot, &policy, owner);
            let (state, reason) = if rules.is_empty() {
                (
                    "disabled",
                    "Owner is disabled or absent; retained settings are excluded, not deleted",
                )
            } else if compatible {
                (
                    "compatible",
                    "Compatible settings will be restored independently of generation ID",
                )
            } else {
                (
                    "incompatible",
                    "Game/framework compatibility changed. Retained settings are not migrated automatically. Choose Use defaults to keep the old revision and start fresh.",
                )
            };
            let name = policy
                .inputs
                .iter()
                .chain(snapshot.policy.inputs.iter())
                .find(|input| &input.owner == owner)
                .map(|input| input.name.clone())
                .unwrap_or_else(|| owner.clone());
            decisions.push(SettingsDecision {
                owner: owner.clone(),
                name,
                state: state.into(),
                reason: reason.into(),
            });
        }
    }
    Ok(SettingsStatus { decisions })
}

fn steam_launch_options() -> Result<String> {
    let executable = std::env::current_exe()?.with_file_name("lgm");
    let quoted = executable.to_string_lossy().replace('\'', "'\\''");
    Ok(format!("'{quoted}' steam-hook -- %command%"))
}

fn activate_inner(
    paths: &AppPaths,
    database: &Database,
    app_id: &str,
    gameplay: bool,
) -> Result<database::StoredSession> {
    use lgmfs::mountinfo::{identity_for, verify_lgm_mount};

    let integration = Integration::parse(app_id)?;
    integration.require(Capability::Activate)?;

    if let Some(session) = database.active_session(app_id)? {
        bail!("session {} is already {}", session.id, session.state);
    }
    if game_is_running(app_id)? {
        bail!("Cyberpunk 2077 is already running; close it before activating mods");
    }
    let prepared = database
        .latest_preparation(app_id)?
        .context("prepare the current mod loadout before activation")?;
    if prepared.state != "prepared" {
        bail!("the current mod loadout is not prepared");
    }
    let discovered = integration
        .discover_steam()?
        .context("Cyberpunk 2077 is no longer discoverable through Steam")?;
    // The worker verifies payload bytes before mounting and reports progress.
    // Keep the registry/build/baseline gates here without a duplicate hash pass.
    let resolved = verify_generation_binding(
        paths,
        database,
        &prepared.generation_id,
        app_id,
        &discovered,
    )?;
    let generation = database
        .generation(&prepared.generation_id)?
        .context("prepared generation is missing")?;
    let mut mount_root = select_mount_root(&generation)?;
    let redmod_order = integration.load_order(&resolved)?;
    let redmod_build = gameplay && !redmod_order.is_empty();
    if redmod_build {
        mount_root = PathBuf::from(&generation.baseline.install_path).canonicalize()?;
    }
    let prefix = mount_root.strip_prefix(Path::new(&generation.baseline.install_path))?;
    let gameplay_policy = if gameplay {
        Some(if redmod_build {
            lgm_core::policy::WritePolicy::redmod_build(&resolved)
        } else {
            integration.write_policy(&resolved, prefix)?
        })
    } else {
        None
    };
    if gameplay
        && settings_status_inner(paths, database, app_id)?
            .decisions
            .iter()
            .any(|decision| decision.state == "incompatible")
    {
        bail!(
            "retained settings are incompatible; review settings decisions and choose Use defaults before launching"
        );
    }
    if identity_for(&mount_root)?.is_some() {
        bail!("refusing to stack a projection on {}", mount_root.display());
    }
    let session_id = Uuid::new_v4().to_string();
    let mount_token = Uuid::new_v4().to_string();
    let output_root = paths.outputs_dir.join(&session_id);
    fs::create_dir(&output_root)?;
    fs::set_permissions(&output_root, fs::Permissions::from_mode(0o700))?;
    let session_root = paths.sessions_dir.join(&session_id);
    fs::create_dir(&session_root)?;
    fs::set_permissions(&session_root, fs::Permissions::from_mode(0o700))?;
    if redmod_build {
        // Steam's launch parents may retain cwd handles inside the real game
        // root. Compile in a private view that can be regularly unmounted.
        mount_root = session_root.join("redmod-view");
        fs::create_dir(&mount_root)?;
        fs::set_permissions(&mount_root, fs::Permissions::from_mode(0o700))?;
        lgm_core::session_report::write_atomic(
            &session_root.join("redmod.json"),
            &lgm_core::redmod::BuildSession {
                phase: "awaiting".into(),
                input_generation: generation.id.clone(),
                identity: None,
                cache_reused: false,
                deployment_only: false,
            },
        )?;
    }
    if let Some(policy) = &gameplay_policy {
        let mut owners = std::collections::BTreeSet::new();
        let resets = database.settings_resets(app_id)?;
        for (previous_id, previous_output, rowid) in database.retained_outputs(app_id)? {
            let report = paths.sessions_dir.join(previous_id).join("state.json");
            if report.is_file() {
                let blocked = resets
                    .iter()
                    .filter(|(_, floor)| rowid <= **floor)
                    .map(|(owner, _)| owner.clone())
                    .collect::<std::collections::BTreeSet<_>>();
                let mut selected = owners.union(&blocked).cloned().collect();
                lgm_core::state::replay(
                    Path::new(&previous_output),
                    &report,
                    &output_root,
                    policy,
                    &mut selected,
                )?;
                owners.extend(selected.difference(&blocked).cloned());
            }
        }
        lgm_core::session_report::write_atomic(&session_root.join("policy.json"), policy)?;
    }
    database.create_session(
        &session_id,
        app_id,
        &generation.id,
        &mount_token,
        &mount_root,
        &output_root,
    )?;

    let worker = worker_executable()?;
    if !worker.is_file() {
        let error = format!("lgmfs worker is missing beside lgmd: {}", worker.display());
        database.mark_session_failed(&session_id, &error)?;
        bail!(error);
    }
    let mut worker_command = ProcessCommand::new(&worker);
    without_secrets(&mut worker_command);
    worker_command.arg("--prepared-verification-receipt").arg(
        paths
            .generations_dir
            .join(&generation.id)
            .join("verified-sources.json"),
    );
    if gameplay {
        let policy_path = session_root.join("policy.json");
        worker_command
            .arg("--gameplay")
            .arg("--policy")
            .arg(policy_path);
        if redmod_build {
            worker_command.args(["--redmod-build", "--retain-reservation"]);
            worker_command
                .arg("--source-verification-receipt")
                .arg(session_root.join("verified-sources.json"));
        }
    }
    worker_command
        .arg("--diagnostics")
        .arg(session_root.join("failures.json"));
    worker_command
        .arg("--generation")
        .arg(&generation.manifest_path)
        .arg("--generation-sha256")
        .arg(&generation.manifest_hash)
        .arg("--mountpoint")
        .arg(&mount_root)
        .arg("--store-root")
        .arg(&paths.store_dir)
        .arg("--output-root")
        .arg(&output_root)
        .arg("--reservation-dir")
        .arg(&paths.reservations_dir)
        .arg("--session-id")
        .arg(&session_id)
        .arg("--mount-token")
        .arg(&mount_token);
    let child = match lgmfs::supervisor::spawn(
        worker_command,
        &session_root,
        &session_id,
        &generation.id,
        if redmod_build {
            lgm_core::worker::Role::RedmodBuild
        } else if gameplay {
            lgm_core::worker::Role::Gameplay
        } else {
            lgm_core::worker::Role::Inspection
        },
    ) {
        Ok(child) => child,
        Err(error) => {
            database.mark_session_failed(&session_id, &error.to_string())?;
            return Err(error).context("start lgmfs worker");
        }
    };
    database.set_session_worker(&session_id, child.identity.pid)?;
    let mut startup_watch = lgm_core::startup::Watch::new(Instant::now());
    loop {
        if identity_for(&mount_root)?.is_some() {
            if let Err(error) = verify_lgm_mount(&mount_root, &session_id, &mount_token) {
                database.mark_session_recovery_required(&session_id, &error.to_string())?;
                return Err(error);
            }
            return database.mark_session_mounted(&session_id);
        }
        if let Some(status) = child.exited()? {
            let error = format!("lgmfs exited before mounting ({})", status.describe());
            database.mark_session_failed(&session_id, &error)?;
            bail!(error);
        }
        let progress = lgm_core::worker::progress(&session_root, &session_id, child.identity.pid);
        if let Some(error) = startup_watch.timeout(Instant::now(), progress) {
            let _ = child.terminate_startup(&error);
            let _ = child.wait_exit();
            if identity_for(&mount_root)?.is_some() {
                database.mark_session_recovery_required(&session_id, &error)?;
            } else {
                lgmfs::reservation::ReservationStore::open(&paths.reservations_dir)?
                    .release(&session_id, &mount_token)?;
                database.mark_session_failed(&session_id, &error)?;
            }
            bail!(error);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn wait_for_worker_exit(directory: &Path, session_id: &str) {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match lgm_core::worker::current_record(directory, session_id) {
            Ok(Some(record))
                if (record.exit.is_none() || record.state == "exited_pending_logs")
                    && record
                        .supervisor
                        .as_ref()
                        .is_some_and(lgm_core::worker::Identity::alive) => {}
            _ => return,
        }
        if Instant::now() >= deadline {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn worker_executable_from(executable: &Path) -> PathBuf {
    if cfg!(test) {
        if executable
            .parent()
            .and_then(|path| path.file_name())
            .is_some_and(|name| name == "deps")
        {
            return executable.parent().unwrap().parent().unwrap().join("lgmfs");
        }
        if let Some(profile_dir) = executable.ancestors().find(|path| {
            path.file_name()
                .is_some_and(|name| name == "debug" || name == "release")
        }) {
            return profile_dir.join("lgmfs");
        }
    }
    executable.with_file_name("lgmfs")
}

fn worker_executable() -> Result<PathBuf> {
    Ok(worker_executable_from(&std::env::current_exe()?))
}

fn read_redmod_build(path: &Path) -> Result<Option<lgm_core::redmod::BuildSession>> {
    match File::open(path) {
        Ok(file) => Ok(Some(serde_json::from_reader(file)?)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn redmod_producer_running(paths: &AppPaths, session_id: &str, token: &str) -> Result<bool> {
    let registration = paths
        .sessions_dir
        .join(session_id)
        .join("redmod-process.json");
    if registration.is_file() {
        let record = lgmfs::launch::LaunchRegistration::read(&registration)?;
        if record.session_id != session_id
            || record.token != token
            || record.expected_executable != "redMod.exe"
        {
            bail!("REDmod producer registration identity mismatch");
        }
        if record
            .launcher
            .iter()
            .chain(record.game.iter())
            .any(lgmfs::launch::process_is_alive)
        {
            return Ok(true);
        }
    }
    Ok(!lgmfs::launch::tagged_processes(token, "redMod.exe").is_empty())
}

fn redmod_ticket(
    paths: &AppPaths,
    session: &database::StoredSession,
    generation: &lgm_core::projection::ProjectionGeneration,
    token: &str,
    building: bool,
) -> Result<LaunchTicket> {
    let directory = paths.sessions_dir.join(&session.id);
    let probe = generation
        .entries
        .iter()
        .find(|e| !e.source.components().any(|c| c.as_os_str() == "_redmod"))
        .context("REDmod generation has no input probe")?;
    Ok(LaunchTicket {
        session_id: session.id.clone(),
        token: token.into(),
        registration_path: directory.join("launch.json").display().to_string(),
        visibility_probe: if building {
            PathBuf::from(&session.mount_root)
        } else {
            generation.base_root.clone()
        }
        .join(&probe.destination)
        .display()
        .to_string(),
        proton_log_dir: if directory.join("proton").is_dir() {
            directory.join("proton").display().to_string()
        } else {
            String::new()
        },
        redmod_build: building,
        redmod_tool: lgm_core::redmod::tool_path(&generation.base_root)?
            .context("REDmod tool missing")?
            .display()
            .to_string(),
        game_root: if building {
            session.mount_root.clone()
        } else {
            generation.base_root.display().to_string()
        },
        redmod_order: lgm_core::redmod::order(generation)?,
        modded: true,
        deployment_only: read_redmod_build(&directory.join("redmod.json"))?
            .is_some_and(|record| record.deployment_only),
    })
}

fn complete_redmod_inner(
    paths: &AppPaths,
    database: &Database,
    request: &CompleteRedmodBuildRequest,
) -> Result<LaunchTicket> {
    use lgm_core::{
        projection::{ProjectionGeneration, ProjectionGenerationEntry},
        redmod,
    };
    let session = database
        .session(&request.session_id)?
        .context("REDmod session missing")?;
    Integration::parse(&session.game_app_id)?.require(Capability::LoadOrder)?;
    let (token, state, _) = database
        .launch_record(&session.id)?
        .context("REDmod launch missing")?;
    if token != request.token || state != "claimed" || session.state != "mounted" {
        bail!("REDmod completion identity/state mismatch");
    }
    let directory = paths.sessions_dir.join(&session.id);
    let mut record = read_redmod_build(&directory.join("redmod.json"))?
        .context("session is not a REDmod build")?;
    if record.phase != "building" {
        bail!("REDmod build is not running");
    }
    let stored = database
        .generation(&record.input_generation)?
        .context("build generation missing")?;
    if stored.game_app_id != session.game_app_id {
        bail!("REDmod generation belongs to another game");
    }
    let input = ProjectionGeneration::read_verified(
        Path::new(&stored.manifest_path),
        &stored.manifest_hash,
    )?;
    if GameId::from_frozen_manifest(&input.game_app_id)?.as_str() != session.game_app_id {
        bail!("REDmod manifest belongs to another game");
    }
    lgm_core::source_verification::verify(
        &input,
        &paths.store_dir,
        Some(lgm_core::source_verification::SessionReceipt {
            path: &directory.join("verified-sources.json"),
            session_id: &session.id,
            mount_token: &session.mount_token,
        }),
        |_, _, _| Ok(()),
    )?;
    let identity = record
        .identity
        .clone()
        .context("runtime identity missing")?;
    let cache = paths.store_dir.join("_redmod").join(identity.key()?);
    if request.exit_code == -2 && !cache.exists() {
        return redmod_ticket(paths, &session, &input, &token, true);
    }
    let result = (|| -> Result<LaunchTicket> {
        if request.exit_code != 0 && request.exit_code != -2 {
            bail!(
                "REDmod runtime exited with code {}; game was not launched",
                request.exit_code
            );
        }
        if request.exit_code == 0 {
            let tool =
                lgmfs::launch::LaunchRegistration::read(&directory.join("redmod-process.json"))?;
            if tool.session_id != session.id
                || tool.token != token
                || tool.expected_executable != "redMod.exe"
                || tool.state != lgmfs::launch::LaunchState::Finished
                || !tool.visibility_confirmed
            {
                bail!("REDmod tool lifetime/projection visibility was not verified");
            }
            redmod::check_deployment_log(&directory.join("redmod-tool.log"), true)?;
            redmod::check_deployment_log(
                &Path::new(&session.output_root).join("REDmodLog.txt"),
                false,
            )?;
        }
        if redmod_producer_running(paths, &session.id, &token)? {
            bail!("REDmod still has live tool processes; refusing transition");
        }
        if game_is_running(&session.game_app_id)? {
            bail!("Cyberpunk started before REDmod transition");
        }
        if redmod::BuildIdentity::capture(&input, &identity.runtime_identity)? != identity {
            bail!("REDmod tool/input identity changed during deployment");
        }
        let failures = directory.join("failures.json");
        if failures.is_file() {
            let report: lgm_core::diagnostics::FailureReport =
                serde_json::from_reader(File::open(&failures)?)?;
            if !report.failures.is_empty() || report.dropped != 0 {
                bail!(
                    "REDmod build had failed filesystem operations; inspect captured diagnostics"
                );
            }
        }
        if request.exit_code == -2 {
            redmod::validate_artifacts(&cache, &identity)?;
        }
        database.begin_redmod_transition(&session.id)?;
        record.phase = "transition".into();
        lgm_core::session_report::write_atomic(&directory.join("redmod.json"), &record)?;
        lgmfs::mountinfo::verify_lgm_mount(
            Path::new(&session.mount_root),
            &session.id,
            &session.mount_token,
        )?;
        lgm_core::worker::request_shutdown(
            &directory,
            &session.id,
            "REDmod build view replaced by gameplay view",
        )?;
        if !ProcessCommand::new("fusermount3")
            .args(["-u", &session.mount_root])
            .status()?
            .success()
        {
            bail!("REDmod build view could not be regularly unmounted");
        }
        let deadline = Instant::now() + Duration::from_secs(8);
        while lgmfs::mountinfo::identity_for(Path::new(&session.mount_root))?.is_some() {
            if Instant::now() >= deadline {
                bail!("REDmod mount did not disappear");
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let reservations = lgmfs::reservation::ReservationStore::open(&paths.reservations_dir)?;
        if !reservations
            .list()?
            .iter()
            .any(|held| held.session_id == session.id && held.mount_token == session.mount_token)
        {
            bail!("REDmod transition lost its exclusive reservation");
        }
        let cache = if request.exit_code == -2 {
            cache
        } else {
            redmod::publish_artifacts(
                Path::new(&session.output_root),
                &paths.store_dir,
                &identity,
                &input,
            )?
        };
        let artifacts = redmod::validate_artifacts(&cache, &identity)?;
        let owner = input
            .entries
            .iter()
            .find(|e| e.destination.starts_with("mods/") && e.destination != "mods/mods.json")
            .context("REDmod owner missing")?
            .clone();
        let mut final_generation = input.clone();
        final_generation.id = Uuid::new_v4().to_string();
        final_generation
            .entries
            .retain(|e| !e.source.components().any(|c| c.as_os_str() == "_redmod"));
        for artifact in artifacts.files {
            let destination = artifact.path.to_string_lossy().into_owned();
            final_generation
                .entries
                .retain(|e| e.destination != destination);
            final_generation.entries.push(ProjectionGenerationEntry {
                destination,
                source: cache.join(&artifact.path),
                mod_id: owner.mod_id.clone(),
                // Display name must match the registry owner. Provenance is
                // the _redmod source plus the retained build identity, not a
                // synthetic name that breaks the next verification gate.
                mod_name: owner.mod_name.clone(),
                content_sha256: artifact.sha256,
                size: artifact.size,
            });
        }
        final_generation
            .entries
            .sort_by_key(|e| e.destination.to_lowercase());
        let final_dir = paths.generations_dir.join(&final_generation.id);
        fs::create_dir(&final_dir)?;
        fs::set_permissions(&final_dir, fs::Permissions::from_mode(0o700))?;
        let manifest = final_dir.join("manifest.json");
        let hash = final_generation.write_atomic(&manifest)?;
        database.register_generation(&final_generation, &hash, &manifest)?;
        let output = paths.outputs_dir.join(format!("{}-game", session.id));
        fs::create_dir(&output)?;
        fs::set_permissions(&output, fs::Permissions::from_mode(0o700))?;
        let policy = Integration::parse(&session.game_app_id)?
            .write_policy(&final_generation, Path::new(""))?;
        let mut selected = std::collections::BTreeSet::new();
        let resets = database.settings_resets(&session.game_app_id)?;
        for (id, previous, rowid) in database.retained_outputs(&session.game_app_id)? {
            let state = paths.sessions_dir.join(id).join("state.json");
            if state.is_file() {
                let blocked = resets
                    .iter()
                    .filter(|(_, floor)| rowid <= **floor)
                    .map(|(owner, _)| owner.clone())
                    .collect::<std::collections::BTreeSet<_>>();
                let mut owners = selected.union(&blocked).cloned().collect();
                lgm_core::state::replay(
                    Path::new(&previous),
                    &state,
                    &output,
                    &policy,
                    &mut owners,
                )?;
                selected.extend(owners.difference(&blocked).cloned());
            }
        }
        lgm_core::session_report::write_atomic(&directory.join("policy.json"), &policy)?;
        let gameplay_root = final_generation.base_root.canonicalize()?;
        if lgmfs::mountinfo::identity_for(&gameplay_root)?.is_some() {
            bail!("game root became mounted during REDmod compilation; refusing to stack mounts");
        }
        database.set_redmod_generation(
            &session.id,
            &final_generation.id,
            &output,
            &gameplay_root,
        )?;
        record.phase = "gameplay".into();
        record.cache_reused = request.exit_code == -2;
        lgm_core::session_report::write_atomic(&directory.join("redmod.json"), &record)?;
        wait_for_worker_exit(&directory, &session.id);
        let mut worker_command = ProcessCommand::new(worker_executable()?);
        without_secrets(&mut worker_command);
        worker_command
            .args(["--gameplay", "--generation"])
            .arg(&manifest)
            .arg("--generation-sha256")
            .arg(&hash)
            .arg("--mountpoint")
            .arg(&gameplay_root)
            .arg("--store-root")
            .arg(&paths.store_dir)
            .arg("--output-root")
            .arg(&output)
            .arg("--reservation-dir")
            .arg(&paths.reservations_dir)
            .arg("--session-id")
            .arg(&session.id)
            .arg("--mount-token")
            .arg(&session.mount_token)
            .arg("--policy")
            .arg(directory.join("policy.json"))
            .arg("--diagnostics")
            .arg(directory.join("failures.json"))
            .arg("--source-verification-receipt")
            .arg(directory.join("verified-sources.json"));
        let worker = lgmfs::supervisor::spawn(
            worker_command,
            &directory,
            &session.id,
            &final_generation.id,
            lgm_core::worker::Role::Gameplay,
        )?;
        database.set_session_worker(&session.id, worker.identity.pid)?;
        let mut startup_watch = lgm_core::startup::Watch::new(Instant::now());
        loop {
            if lgmfs::mountinfo::verify_lgm_mount(&gameplay_root, &session.id, &session.mount_token)
                .is_ok()
            {
                break;
            }
            if let Some(exit) = worker.exited()? {
                bail!(
                    "gameplay worker exited during REDmod transition: {}",
                    exit.describe()
                );
            }
            let progress = lgm_core::worker::progress(&directory, &session.id, worker.identity.pid);
            if let Some(error) = startup_watch.timeout(Instant::now(), progress) {
                let _ = worker.terminate_startup(&error);
                let _ = worker.wait_exit();
                bail!("gameplay view startup failed after REDmod deployment: {error}");
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let session = database.mark_session_mounted(&session.id)?;
        if record.deployment_only {
            database.set_launch_state(&session.id, "finished")?;
        }
        redmod_ticket(paths, &session, &final_generation, &token, false)
    })();
    if let Err(error) = &result {
        record.phase = "failed".into();
        let _ = lgm_core::session_report::write_atomic(&directory.join("redmod.json"), &record);
        database.set_launch_state(&session.id, "ambiguous")?;
        let scripts = redmod::redscript_errors(Path::new(&session.output_root))
            .map(|errors| format!(". {errors}"))
            .unwrap_or_default();
        database.mark_session_recovery_required(
            &session.id,
            &format!("REDmod deployment failed; game not launched: {error}{scripts}"),
        )?;
    }
    result
}

fn game_is_running(game_id: &str) -> Result<bool> {
    let integration = Integration::parse(game_id)?;
    let executable = integration.executable()?;
    for entry in fs::read_dir("/proc")? {
        let entry = entry?;
        if !entry
            .file_name()
            .to_string_lossy()
            .bytes()
            .all(|byte| byte.is_ascii_digit())
        {
            continue;
        }
        let Ok(command_line) = fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        let command_name = fs::read_to_string(entry.path().join("comm")).unwrap_or_default();
        if lgmfs::launch::matches_executable(
            command_line.split(|byte| *byte == 0).next(),
            &command_name,
            executable,
        ) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn deactivate_inner(
    paths: &AppPaths,
    database: &Database,
    session_id: &str,
) -> Result<database::StoredSession> {
    use lgmfs::{
        mountinfo::{identity_for, verify_lgm_mount},
        reservation::ReservationStore,
    };

    let session = database
        .session(session_id)?
        .context("session does not exist")?;
    Integration::parse(&session.game_app_id)?.require(Capability::Activate)?;
    let directory = paths.sessions_dir.join(session_id);
    if !directory.exists() {
        fs::create_dir(&directory)?;
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?;
    }
    let cleanup_lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(directory.join("cleanup.lock"))?;
    cleanup_lock
        .try_lock_exclusive()
        .context("session cleanup is already in progress")?;
    if !matches!(session.state.as_str(), "mounted" | "recovery_required") {
        bail!("session is not mounted");
    }
    let mount_root = PathBuf::from(&session.mount_root);
    if game_is_running(&session.game_app_id)? {
        bail!("close Cyberpunk before deactivating the projection");
    }
    let build_lock = paths.sessions_dir.join(session_id).join("redmod.lock");
    if build_lock.is_file() {
        let lock = OpenOptions::new().read(true).write(true).open(build_lock)?;
        lock.try_lock_exclusive()
            .context("REDmod wrapper is still building; wait for it to finish")?;
    }
    if let Some((token, _, _)) = database.launch_record(session_id)?
        && redmod_producer_running(paths, session_id, &token)?
    {
        bail!("REDmod tool is still running; refusing to unmount its view");
    }
    if let Some((_, state, _)) = database.launch_record(session_id)?
        && matches!(state.as_str(), "requested" | "claimed" | "running")
    {
        bail!("launch is still pending or running; waiting for the game monitor");
    }
    database.mark_session_draining(session_id)?;
    let cleanup = (|| -> Result<database::StoredSession> {
        if identity_for(&mount_root)?.is_some() {
            if let Err(error) = verify_lgm_mount(&mount_root, &session.id, &session.mount_token) {
                database.mark_session_recovery_required(session_id, &error.to_string())?;
                return Err(error);
            }
            lgm_core::worker::request_shutdown(
                &directory,
                &session.id,
                "regular session deactivation",
            )?;
            cleanup::regular_unmount(&mount_root, &session.id, &session.mount_token, &directory)?;
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while identity_for(&mount_root)?.is_some() {
            if Instant::now() >= deadline {
                let error = "mount remained present after regular unmount";
                database.mark_session_recovery_required(session_id, error)?;
                bail!(error);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        wait_for_worker_exit(&directory, &session.id);
        ReservationStore::open(&paths.reservations_dir)?
            .release(&session.id, &session.mount_token)?;
        if let Some((token, state, _)) = database.launch_record(session_id)? {
            lgm_core::session_report::finalize_proton(
                &paths.sessions_dir.join(&session.id),
                &token,
            )?;
            let generation = database
                .generation(&session.generation_id)?
                .context("session generation is missing")?;
            let build =
                read_redmod_build(&paths.sessions_dir.join(&session.id).join("redmod.json"))?;
            let prefix = if build.is_some_and(|record| record.phase != "gameplay") {
                Path::new("")
            } else {
                mount_root.strip_prefix(Path::new(&generation.baseline.install_path))?
            };
            let report = paths.sessions_dir.join(&session.id).join("output.json");
            if !report.exists() {
                let directory = paths.sessions_dir.join(&session.id);
                if let Some(mut health) = collect_session_report(paths, database, &session)? {
                    let exit_safe =
                        lgmfs::launch::LaunchRegistration::read(&directory.join("launch.json"))
                            .is_ok_and(|registration| {
                                registration.session_id == session.id
                                    && registration.token == token
                                    && registration.state == lgmfs::launch::LaunchState::Finished
                                    && (registration.settings_publishable()
                                        || health.shutdown_confirmed()
                                            && registration.exit_status() == "unknown"
                                            && registration.launcher_exit.as_ref().is_some_and(
                                                |exit| {
                                                    exit.code == Some(0)
                                                        && exit.signal.is_none()
                                                        && !exit.core_dumped
                                                },
                                            ))
                                    && health.crash.is_none()
                            });
                    health.cleanup = "unmounted".into();
                    if !exit_safe {
                        health.summary = "Game exit was abnormal or unconfirmed; captured settings retained without publication".into();
                    }
                    if let Some(error) = &session.error {
                        health.summary =
                            format!("Session recovered; settings were not published: {error}");
                    }
                    if health
                        .redmod
                        .as_ref()
                        .is_some_and(|record| record.deployment_only && record.phase == "gameplay")
                    {
                        health.summary = "REDmod deployment verified; game was not launched".into();
                    }
                    let policy: lgm_core::policy::WritePolicy =
                        serde_json::from_reader(File::open(directory.join("policy.json"))?)?;
                    lgm_core::state::seal(
                        Path::new(&session.output_root),
                        &directory.join("state.json"),
                        &policy,
                        &health.confirmed_owners(&policy),
                        state == "finished"
                            && exit_safe
                            && health.failures.dropped == 0
                            && session.error.is_none()
                            && health
                                .worker_attempts
                                .iter()
                                .all(|attempt| attempt.state == "expected_exit"),
                    )?;
                    lgm_core::session_report::write_atomic(
                        &directory.join("report.json"),
                        &health,
                    )?;
                    lgm_core::session_report::write_atomic(
                        &report,
                        &serde_json::json!({"state_report": "state.json", "health_report": "report.json"}),
                    )?;
                } else {
                    lgm_core::output::seal(
                        Path::new(&session.output_root),
                        &report,
                        &session.generation_id,
                        prefix,
                        false,
                    )?;
                }
            }
        }
        database.mark_session_unmounted(session_id)
    })();
    if let Err(error) = &cleanup {
        database.mark_session_recovery_required(session_id, &error.to_string())?;
    }
    cleanup
}

/// Empty loadouts still have an identity-checked FUSE view. Probe an original
/// game file in that view instead of requiring an enabled mod's first file.
/// The monitor compares the probe's device/inode through the game's /proc root;
/// this does not bypass projection visibility checks for an unmodded launch.
fn launch_visibility_probe(
    session: &database::StoredSession,
    generation: &database::StoredGeneration,
) -> Result<PathBuf> {
    let integration = Integration::parse(&session.game_app_id)?;
    integration.require(Capability::Launch)?;
    if session.game_app_id != generation.game_app_id {
        bail!("session generation belongs to another game");
    }
    let destination = generation
        .entries
        .first()
        .map(|entry| entry.destination.as_str())
        .unwrap_or(integration.executable_path()?);
    let mount = Path::new(&session.mount_root);
    let base = Path::new(&generation.baseline.install_path);
    // Subtree gameplay mounts use game-relative destinations. REDmod's private
    // build view instead projects the entire game into an external mount root.
    let path = if mount.starts_with(base) { base } else { mount }.join(destination);
    if !path.starts_with(mount)
        || !path.canonicalize()?.starts_with(mount.canonicalize()?)
        || !path.symlink_metadata()?.file_type().is_file()
    {
        bail!("launch visibility probe is not a regular file inside this session's projection");
    }
    Ok(path)
}

fn select_mount_root(generation: &database::StoredGeneration) -> Result<PathBuf> {
    Integration::parse(&generation.game_app_id)?.mount_root(
        Path::new(&generation.baseline.install_path),
        &generation
            .entries
            .iter()
            .map(|entry| entry.destination.as_str())
            .collect::<Vec<_>>(),
    )
}

fn prepare_inner(paths: &AppPaths, database: &Database, app_id: &str) -> Result<PrepareReply> {
    prepare_inner_with_progress(paths, database, app_id, &[], |_, _, _| Ok(()))
}

fn verify_generation_inner(
    paths: &AppPaths,
    database: &Database,
    generation_id: &str,
    app_id: &str,
) -> Result<(u32, Vec<String>)> {
    let discovered = Integration::parse(app_id)?
        .discover_steam()?
        .context("Cyberpunk 2077 is no longer discoverable through Steam")?;
    verify_generation_against(paths, database, generation_id, app_id, &discovered)
}

fn verify_generation_against(
    paths: &AppPaths,
    database: &Database,
    generation_id: &str,
    app_id: &str,
    discovered: &lgm_core::steam::GameInstallation,
) -> Result<(u32, Vec<String>)> {
    let generation = verify_generation_binding(paths, database, generation_id, app_id, discovered)?;
    lgm_core::source_verification::verify_prepared(
        &generation,
        &paths.store_dir,
        &paths
            .generations_dir
            .join(&generation.id)
            .join("verified-sources.json"),
    )?;
    Ok((
        generation.entries.len() as u32,
        vec![
            "Manifest bytes and schema".into(),
            "Database generation entries".into(),
            "Observed baseline binding and root identity".into(),
            "Current Steam build and installation path".into(),
            "Selected mod payload sizes and SHA-256 hashes".into(),
        ],
    ))
}

fn verify_generation_binding(
    paths: &AppPaths,
    database: &Database,
    generation_id: &str,
    app_id: &str,
    discovered: &lgm_core::steam::GameInstallation,
) -> Result<lgm_core::projection::ProjectionGeneration> {
    use lgm_core::{baseline::ObservedBaseline, projection::ProjectionGeneration};

    let stored = database
        .generation(generation_id)?
        .context("generation does not exist")?;
    if stored.game_app_id != app_id || stored.state != "prepared" {
        bail!("generation is not the current prepared plan for this game");
    }
    let generation_path = Path::new(&stored.manifest_path).canonicalize()?;
    if !generation_path.starts_with(paths.generations_dir.canonicalize()?) {
        bail!("generation manifest is outside LGMod's generation store");
    }
    let generation = ProjectionGeneration::read_verified(&generation_path, &stored.manifest_hash)?;
    lgm_core::redmod::require_deployment_support(
        &generation.base_root,
        generation
            .entries
            .iter()
            .map(|entry| entry.destination.as_str()),
    )?;
    if generation.id != stored.id
        || GameId::from_frozen_manifest(&generation.game_app_id)?.as_str() != stored.game_app_id
        || generation.baseline_id != stored.baseline.id
        || generation.baseline_identity_sha256 != stored.baseline.identity_hash
        || generation.game_build_id != stored.baseline.build_id
        || generation.base_root != Path::new(&stored.baseline.install_path)
    {
        bail!("generation identity does not match its database record");
    }
    let baseline_path = Path::new(&stored.baseline.manifest_path).canonicalize()?;
    if !baseline_path.starts_with(paths.baseline_dir.canonicalize()?) {
        bail!("baseline manifest is outside LGMod's baseline store");
    }
    let baseline = ObservedBaseline::read(&baseline_path)?;
    if baseline.identity_sha256 != stored.baseline.identity_hash
        || baseline.root != generation.base_root
        || baseline.file_count() as u64 != stored.baseline.file_count
        || baseline.total_size() != stored.baseline.total_size
    {
        bail!("baseline manifest does not match its database binding");
    }
    baseline.verify_root_identity()?;
    if GameId::from_legacy_steam(&discovered.app_id)?.as_str() != stored.game_app_id {
        bail!("The prepared plan belongs to another Steam game");
    }
    if discovered.build_id != generation.game_build_id {
        bail!(
            "Steam build changed (prepared {}, installed {}). Refresh LGMod and prepare again.",
            generation.game_build_id,
            discovered.build_id
        );
    }
    if discovered.install_path.canonicalize()? != generation.base_root.canonicalize()? {
        bail!("The Steam installation folder changed. Refresh LGMod and prepare again.");
    }
    let mut manifest_entries = generation.entries.clone();
    manifest_entries.sort_by_key(|entry| entry.destination.to_lowercase());
    if manifest_entries != stored.entries {
        bail!("generation entries do not match the database registry");
    }
    Ok(generation)
}

fn prepare_inner_with_progress(
    paths: &AppPaths,
    database: &Database,
    app_id: &str,
    requested_order: &[String],
    mut progress: impl FnMut(u64, u64, &Path) -> Result<()>,
) -> Result<PrepareReply> {
    use lgm_core::{baseline::ObservedBaseline, projection::ProjectionGeneration};

    let integration = Integration::parse(app_id)?;
    integration.require(Capability::Prepare)?;

    if database.active_session(app_id)?.is_some() {
        bail!("deactivate the active projection before preparing another loadout");
    }
    let input = database.preparation_input(app_id)?;
    let install_path = PathBuf::from(&input.game.install_path);
    lgm_core::redmod::require_deployment_support(
        &install_path,
        input
            .candidates
            .iter()
            .map(|entry| entry.destination.as_str()),
    )?;
    if lgmfs::mountinfo::identity_for(&install_path)?.is_some() {
        bail!("cannot prepare a baseline while the game directory is overmounted");
    }
    let existing = match database.latest_baseline(app_id)? {
        Some(stored)
            if stored.build_id == input.game.build_id
                && Path::new(&stored.install_path) == install_path =>
        {
            let mut baseline = ObservedBaseline::read(Path::new(&stored.manifest_path))?;
            if baseline.identity_sha256 != stored.identity_hash {
                bail!("registered baseline identity does not match its manifest");
            }
            if baseline.verify_root_identity().is_ok() {
                if baseline.root_filesystem.is_none() {
                    baseline.upgrade_root_identity()?;
                    baseline.write_atomic(Path::new(&stored.manifest_path))?;
                }
                Some(stored)
            } else {
                None
            }
        }
        _ => None,
    };
    let (stored_baseline, baseline_created) = match existing {
        Some(stored)
            if stored.build_id == input.game.build_id
                && Path::new(&stored.install_path) == install_path =>
        {
            let baseline = ObservedBaseline::read(Path::new(&stored.manifest_path))?;
            if baseline.identity_sha256 != stored.identity_hash {
                bail!("registered baseline identity does not match its manifest");
            }
            baseline.verify_root_identity()?;
            (stored, false)
        }
        _ => {
            let baseline = ObservedBaseline::capture_with_progress(&install_path, &mut progress)?;
            let id = Uuid::new_v4().to_string();
            let directory = paths.baseline_dir.join(app_id);
            fs::create_dir_all(&directory)?;
            fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?;
            let manifest_path = directory.join(format!("{id}.json"));
            baseline.write_atomic(&manifest_path)?;
            let stored = database::StoredBaseline {
                id,
                build_id: input.game.build_id.clone(),
                install_path: input.game.install_path.clone(),
                identity_hash: baseline.identity_sha256.clone(),
                manifest_path: manifest_path.display().to_string(),
                file_count: baseline.file_count() as u64,
                total_size: baseline.total_size(),
            };
            database.register_baseline(app_id, &stored)?;
            (stored, true)
        }
    };

    let generation_id = Uuid::new_v4().to_string();
    let directory = paths.generations_dir.join(&generation_id);
    fs::create_dir(&directory)?;
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?;
    let mut generation = ProjectionGeneration::resolve_prepared(
        generation_id.clone(),
        app_id.to_owned(),
        input.game.build_id.clone(),
        install_path,
        stored_baseline.id.clone(),
        stored_baseline.identity_hash.clone(),
        input.candidates,
        &input.choices,
        &paths.store_dir,
        &directory.join("verified-sources.json"),
    )?;
    if !requested_order.is_empty() {
        generation.redmod_order = requested_order.to_vec();
    } else if let Some(previous) = database.latest_preparation(app_id)? {
        let stored = database
            .generation(&previous.generation_id)?
            .context("previous generation missing")?;
        let previous = ProjectionGeneration::read_verified(
            Path::new(&stored.manifest_path),
            &stored.manifest_hash,
        )?;
        if !previous.redmod_order.is_empty() {
            let selected = integration.load_order(&generation)?;
            generation.redmod_order = previous
                .redmod_order
                .into_iter()
                .filter(|name| selected.contains(name))
                .collect();
            for name in selected {
                if !generation.redmod_order.contains(&name) {
                    generation.redmod_order.push(name);
                }
            }
        }
    }
    integration.load_order(&generation)?;
    let manifest_path = directory.join("manifest.json");
    let manifest_hash = generation.write_atomic(&manifest_path)?;
    database.register_generation(&generation, &manifest_hash, &manifest_path)?;
    Ok(PrepareReply {
        generation_id,
        baseline_id: stored_baseline.id,
        baseline_identity_sha256: stored_baseline.identity_hash,
        game_build_id: input.game.build_id,
        baseline_file_count: stored_baseline.file_count,
        baseline_total_size: stored_baseline.total_size,
        entry_count: generation.entries.len() as u32,
        manifest_path: manifest_path.display().to_string(),
        baseline_created,
    })
}

fn validate_mod_name(value: &str) -> Result<String, String> {
    let name = value.trim();
    if name.is_empty() {
        return Err("mod name cannot be empty".into());
    }
    if name.chars().count() > 120 || name.chars().any(char::is_control) {
        return Err("mod name must be at most 120 printable characters".into());
    }
    Ok(name.to_owned())
}

fn archive_mappings(
    values: Vec<lgm_proto::daemon::ArchiveMapping>,
) -> Vec<lgm_core::archive::ArchiveMapping> {
    values
        .into_iter()
        .map(|value| lgm_core::archive::ArchiveMapping {
            source_path: value.source_path,
            destination: value.destination,
        })
        .collect()
}

#[cfg(test)]
fn import_archive_inner(
    paths: &AppPaths,
    database: &Database,
    archive: &Path,
    expected_sha256: &str,
    name: &str,
) -> Result<database::StoredMod> {
    import_archive_inner_with_progress(
        paths,
        database,
        Integration::cyberpunk().game_id(),
        archive,
        expected_sha256,
        name,
        &[],
        "",
        |_, _, _| Ok(()),
    )
}

#[allow(clippy::too_many_arguments)]
fn import_archive_inner_with_progress(
    paths: &AppPaths,
    database: &Database,
    game_id: &GameId,
    archive: &Path,
    expected_sha256: &str,
    name: &str,
    mappings: &[lgm_core::archive::ArchiveMapping],
    update_mod_id: &str,
    mut progress: impl FnMut(u64, u64, &str) -> Result<()>,
) -> Result<database::StoredMod> {
    Integration::for_id(game_id.clone()).require(Capability::Import)?;
    let new_version = !update_mod_id.is_empty();
    if let Some(existing) = database.imported_archive(game_id, expected_sha256)? {
        // Never trust the caller's hash to identify arbitrary input. Validate
        // the archive, but avoid extracting or changing the installed entry.
        progress(0, 0, "Checking already-installed archive")?;
        let preview = lgm_core::archive::preview_archive_mapped(archive, mappings)?;
        if preview.sha256 != expected_sha256 {
            bail!("archive changed since preview");
        }
        if new_version && existing.id == update_mod_id {
            // An older version of this mod: use it again rather than skipping.
            database.activate_archive(update_mod_id, expected_sha256)?;
            progress(
                1,
                1,
                "Already installed as a version of this mod; switched to it",
            )?;
            return database
                .get_mod(update_mod_id)?
                .map(|details| details.r#mod)
                .context("updated mod missing");
        }
        progress(1, 1, "Skipped exact duplicate: already installed")?;
        return Ok(existing);
    }
    let mod_id = if new_version {
        if database.mod_game_id(update_mod_id)? != *game_id {
            bail!("The mod to update belongs to another game");
        }
        update_mod_id.to_owned()
    } else {
        Uuid::new_v4().to_string()
    };
    let version_id = Uuid::new_v4().to_string();
    let staging = paths.staging_dir.join(format!("import-{version_id}"));
    let mod_root = paths.store_dir.join(&mod_id);
    let mut registered = false;
    let result = (|| -> Result<database::StoredMod> {
        progress(0, 0, "Validating archive")?;
        let mut extraction_total = 0_u64;
        let extracted = lgm_core::archive::extract_archive_mapped_with_progress(
            archive,
            &staging,
            expected_sha256,
            mappings,
            |completed, total, message| {
                extraction_total = total;
                progress(completed, total, message)
            },
        )?;
        let operation_total = extraction_total.max(1);
        progress(
            operation_total,
            operation_total,
            "Publishing extracted payload",
        )?;
        // Merged mods keep earlier versions under their original folder, so a
        // new version's mod folder may not exist yet.
        if !new_version || !mod_root.is_dir() {
            fs::create_dir(&mod_root)?;
            fs::set_permissions(&mod_root, fs::Permissions::from_mode(0o700))?;
        }
        let store_path = mod_root.join(&version_id);
        fs::rename(&staging, &store_path).context("publish imported mod into immutable store")?;
        progress(operation_total, operation_total, "Caching original archive")?;
        cache_archive(paths, archive, &extracted.sha256, &extracted.format)?;
        progress(
            operation_total,
            operation_total,
            "Recording provenance and file registry",
        )?;
        database.register_import(
            game_id,
            &mod_id,
            &version_id,
            name,
            &store_path,
            database::ManualImportSource {
                path: archive,
                archive_size: archive.metadata()?.len(),
            },
            &extracted,
            new_version,
        )?;
        registered = true;
        Ok(database
            .get_mod(&mod_id)?
            .context("imported mod missing")?
            .r#mod)
    })();
    if result.is_err() && !registered {
        if staging.exists() {
            let _ = fs::remove_dir_all(&staging);
        }
        // Never remove an existing mod's folder, which holds its other versions.
        let created = if new_version {
            mod_root.join(&version_id)
        } else {
            mod_root
        };
        if created.exists() {
            let _ = fs::remove_dir_all(&created);
        }
    }
    result
}

fn cache_archive(paths: &AppPaths, source: &Path, sha256: &str, format: &str) -> Result<()> {
    let destination = paths.archives_dir.join(format!("{sha256}.{format}"));
    if destination.is_file() {
        return Ok(());
    }
    let input = File::open(source)?;
    let output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&destination)?;
    let mut input = BufReader::new(input);
    let mut output = BufWriter::new(output);
    std::io::copy(&mut input, &mut output)?;
    output.flush()?;
    output.get_ref().sync_all()?;
    Ok(())
}

fn nexus_source_message(source: nexus::Source) -> lgm_proto::daemon::NexusSource {
    lgm_proto::daemon::NexusSource {
        md5: source.md5,
        checked_at: source.checked_at,
        selected_file_id: source.selected_file_id,
        candidates: source
            .candidates
            .into_iter()
            .map(|c| lgm_proto::daemon::NexusCandidate {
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

fn configuration_message(value: database::StoredConfiguration) -> ModConfiguration {
    ModConfiguration {
        id: value.id,
        name: value.name,
        created_at: value.created_at,
        mod_count: value.mod_count,
        enabled_count: value.enabled_count,
    }
}

fn nexus_update_message(value: nexus_updates::Update) -> lgm_proto::daemon::NexusUpdate {
    lgm_proto::daemon::NexusUpdate {
        checked_at: value.checked_at,
        nexus_mod_id: value.nexus_mod_id,
        installed_file_id: value.installed_file_id,
        installed_version: value.installed_version,
        state: value.state,
        reason: value.reason,
        latest: value.latest.map(|file| lgm_proto::daemon::NexusUpdateFile {
            file_id: file.file_id,
            name: file.name,
            version: file.version,
            category: file.category,
            uploaded_at: file.uploaded_at,
            changelog: file.changelog,
        }),
    }
}

fn stored_mod_message(value: database::StoredMod) -> Mod {
    Mod {
        id: value.id,
        name: value.name,
        enabled: value.enabled,
        version_id: value.version_id,
        archive_hash: value.archive_hash,
        file_count: value.file_count,
        installed_at: value.metadata.installed_at,
        source_version: value.metadata.source_version,
        nexus_mod_id: value.metadata.nexus_mod_id,
        archive_format: value.metadata.archive_format,
        nexus_category: value.metadata.nexus_category,
        nexus_update: value.metadata.nexus_update.map(nexus_update_message),
        version_count: value.metadata.version_count,
        version_label: value.metadata.version_label,
    }
}

fn stored_conflict_message(value: database::StoredConflict) -> Conflict {
    Conflict {
        destination: value.destination,
        winner_mod_id: value.winner_mod_id,
        providers: value
            .providers
            .into_iter()
            .map(|provider| ConflictProvider {
                mod_id: provider.mod_id,
                mod_name: provider.mod_name,
            })
            .collect(),
    }
}

fn stored_operation_message(value: database::StoredOperation) -> Operation {
    Operation {
        id: value.id,
        kind: value.kind,
        state: value.state,
        completed_units: value.completed_units,
        total_units: value.total_units,
        message: value.message,
        error: value.error.unwrap_or_default(),
        result_id: value.result_id.unwrap_or_default(),
        cancel_requested: value.cancel_requested,
    }
}

fn stored_session_message(value: database::StoredSession, present: bool) -> Session {
    let launch_options = if Integration::parse(&value.game_app_id)
        .is_ok_and(|integration| integration.launch_mode() == LaunchMode::Steam)
    {
        steam_launch_options().unwrap_or_default()
    } else {
        String::new()
    };
    Session {
        id: value.id,
        game_app_id: value.game_app_id,
        generation_id: value.generation_id,
        state: value.state,
        mount_root: value.mount_root,
        worker_pid: value.worker_pid.unwrap_or_default(),
        error: value.error.unwrap_or_default(),
        present,
        output_root: value.output_root,
        launch_state: String::new(),
        launch_options,
        report_json: String::new(),
        report_path: String::new(),
    }
}

fn collect_session_report(
    paths: &AppPaths,
    database: &Database,
    session: &database::StoredSession,
) -> Result<Option<lgm_core::session_report::SessionReport>> {
    Integration::parse(&session.game_app_id)?.require(Capability::Launch)?;
    let directory = paths.sessions_dir.join(&session.id);
    let policy_path = directory.join("policy.json");
    if !policy_path.is_file() {
        return Ok(None);
    }
    let policy = serde_json::from_reader(File::open(policy_path)?)?;
    let registration = lgmfs::launch::LaunchRegistration::read(&directory.join("launch.json")).ok();
    let mut report = lgm_core::session_report::SessionReport::collect(
        &session.id,
        &session.generation_id,
        Path::new(&session.output_root),
        &directory,
        &policy,
        registration
            .as_ref()
            .is_some_and(|record| record.game.is_some()),
        registration
            .as_ref()
            .is_some_and(|record| record.visibility_confirmed),
        &session.state,
    )?;
    report.worker_attempts = lgm_core::worker::observations(&directory, &session.id)?;
    report.graceful_shutdown = report.shutdown_confirmed();
    if let Some(failure) = report
        .worker_attempts
        .iter()
        .find(|attempt| !matches!(attempt.state.as_str(), "running" | "expected_exit"))
    {
        report.summary = failure.detail.clone();
    } else if let Some(error) = &session.error {
        report.summary = error.clone();
    }
    for attempt in &report.worker_attempts {
        let attempt_dir = lgm_core::worker::attempt_path(&directory, &attempt.record.intent)?;
        for name in ["stdout.log", "stderr.log", "supervisor.log"] {
            if let Ok(text) = lgm_core::worker::log_tail(&attempt_dir, name)
                && !text.is_empty()
            {
                report.logs.push(lgm_core::session_report::LogExcerpt {
                    path: PathBuf::from(format!(
                        "[worker {:?} {}]/{name}",
                        attempt.record.intent.role, attempt.record.intent.attempt_id
                    )),
                    text,
                });
            }
        }
    }
    let launch = database.launch_record(&session.id)?;
    if let Some((_, _, requested_at)) = &launch {
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let ended = if session.state == "unmounted" {
            lgm_core::crash::report_end(&directory.join("report.json")).unwrap_or(now)
        } else {
            now
        };
        report.crash =
            lgm_core::crash::latest(&lgm_core::steam::steam_roots(), *requested_at, ended)?;
        if let Some(crash) = &report.crash {
            report.logs.push(lgm_core::session_report::LogExcerpt {
                path: "[Cyberpunk crash report]".into(),
                text: crash.reason.clone(),
            });
            report.summary =
                "Cyberpunk crashed; settings from this session were quarantined".into();
        }
    }
    if let Some(record) = &registration
        && record.session_id == session.id
        && launch
            .as_ref()
            .is_some_and(|(token, _, _)| token == &record.token)
        && record.state == lgmfs::launch::LaunchState::Finished
    {
        report.exit_status = Some(record.exit_status().into());
    }
    if report.crash.is_some() {
        report.exit_status = Some("abnormal".into());
    }
    let token = launch
        .as_ref()
        .map(|(token, _, _)| token.as_str())
        .or_else(|| registration.as_ref().map(|record| record.token.as_str()))
        .unwrap_or_default();
    if let Some(record) = &registration {
        report.logs.push(lgm_core::session_report::LogExcerpt {
            path: "[game and Proton exit observations]".into(),
            text: serde_json::to_string_pretty(&serde_json::json!({
                "game_exit": record.game_exit,
                "launcher_exit": record.launcher_exit,
                "observations": record.exit_observations,
                "note": "A leader-only exit is not process completion. Missing evidence is unknown, not success."
            }))?,
        });
    }
    for log in &mut report.logs {
        log.text = lgm_core::session_report::redact_text(&log.text, token)
            .replace(&session.mount_token, "[mount identity redacted]");
    }
    for framework in &mut report.frameworks {
        framework.evidence = lgm_core::session_report::redact_text(&framework.evidence, token);
    }
    let proton = directory.join("proton/steam-1091500.log");
    report.redmod = read_redmod_build(&directory.join("redmod.json"))?;
    for (tool_log, label) in [
        (directory.join("redmod-tool.log"), "[REDmod runtime log]"),
        (
            paths.outputs_dir.join(&session.id).join("REDmodLog.txt"),
            "[REDmod native deployment log]",
        ),
    ] {
        if !tool_log.is_file() || tool_log.symlink_metadata()?.file_type().is_symlink() {
            continue;
        }
        use std::io::Read;
        let mut bytes = Vec::new();
        File::open(tool_log)?
            .take(1024 * 1024 + 128)
            .read_to_end(&mut bytes)?;
        report.logs.push(lgm_core::session_report::LogExcerpt {
            path: label.into(),
            text: lgm_core::session_report::redact_text(&String::from_utf8_lossy(&bytes), token),
        });
    }
    if !session.state.eq("mounted") && proton.is_file() {
        use std::io::{Read, Seek, SeekFrom};
        let mut file = File::open(proton)?;
        let start = file.metadata()?.len().saturating_sub(32 * 1024);
        file.seek(SeekFrom::Start(start))?;
        let mut bytes = Vec::new();
        file.take(32 * 1024).read_to_end(&mut bytes)?;
        report.logs.push(lgm_core::session_report::LogExcerpt {
            path: "[optional Proton diagnostic tail]".into(),
            text: lgm_core::session_report::redact_text(&String::from_utf8_lossy(&bytes), token),
        });
    }
    Ok(Some(report))
}

fn attach_session_report(paths: &AppPaths, database: &Database, reply: &mut Session) {
    if reply.id.is_empty() {
        return;
    }
    let report_path = paths.sessions_dir.join(&reply.id).join("report.json");
    reply.report_path = report_path.display().to_string();
    let result = if !reply.present && report_path.exists() {
        (|| -> Result<String> {
            let mut report: lgm_core::session_report::SessionReport =
                serde_json::from_reader(File::open(&report_path)?)?;
            report.refresh_diagnostics();
            Ok(serde_json::to_string(&report)?)
        })()
    } else {
        (|| -> Result<String> {
            let session = database
                .session(&reply.id)?
                .context("session disappeared")?;
            collect_session_report(paths, database, &session)?
                .map(|report| serde_json::to_string(&report))
                .transpose()
                .map(|value| value.unwrap_or_default())
                .map_err(Into::into)
        })()
    };
    match result {
        Ok(json) => reply.report_json = json,
        Err(error) => reply.error = format!("Session diagnostics unavailable: {error}"),
    }
}

fn worker_health_issue(
    paths: &AppPaths,
    session: &database::StoredSession,
) -> Result<Option<String>> {
    let record = match lgm_core::worker::current_record(
        &paths.sessions_dir.join(&session.id),
        &session.id,
    ) {
        Ok(record) => record,
        Err(error) => {
            return Ok(Some(format!(
                "Worker evidence is unavailable or invalid: {error}"
            )));
        }
    };
    if let Some(record) = record {
        if record.worker.as_ref().map(|identity| identity.pid) != session.worker_pid
            || record.intent.generation_id != session.generation_id
        {
            return Ok(Some(
                "Worker evidence does not match this session's worker/generation".into(),
            ));
        }
        let alive = record
            .worker
            .as_ref()
            .is_some_and(lgm_core::worker::Identity::alive);
        let observation = lgm_core::worker::Observation::from_record(record);
        if observation.state != "running" {
            return Ok(Some(observation.detail));
        }
        if !alive {
            return Ok(Some(
                "Filesystem worker stopped; its supervisor's exit record is pending".into(),
            ));
        }
    } else if session
        .worker_pid
        .is_some_and(|pid| !Path::new(&format!("/proc/{pid}")).exists())
    {
        return Ok(Some("Legacy filesystem worker disappeared; its exit reason was not recorded and its mount may be disconnected".into()));
    }
    Ok(None)
}

fn reconcile_gameplay(paths: &AppPaths, database: &Database) -> Result<()> {
    use lgmfs::launch::{LaunchRegistration, LaunchState};
    let Some(session) = database.active_session(lgm_core::game_id::CYBERPUNK_GAME_ID)? else {
        return Ok(());
    };
    if session.state == "preparing" {
        return Ok(());
    }
    if recover_absent_projection(
        paths,
        database,
        &session,
        game_is_running(&session.game_app_id)?,
    )? {
        return Ok(());
    }
    if session.state == "draining" {
        // An in-progress unmount must not be mistaken for a finished launch.
        return Ok(());
    }
    if lgmfs::mountinfo::verify_lgm_mount(
        Path::new(&session.mount_root),
        &session.id,
        &session.mount_token,
    )
    .is_err()
    {
        if database.launch_record(&session.id)?.is_some() {
            database.set_launch_state(&session.id, "ambiguous")?;
        }
        database.mark_session_recovery_required(
            &session.id,
            "Projection mount disappeared or changed identity. Close the game and deactivate.",
        )?;
        return Ok(());
    }
    // A dead FUSE worker is not evidence that Steam moved the installation.
    if let Some(issue) = worker_health_issue(paths, &session)? {
        if database.launch_record(&session.id)?.is_some() {
            database.set_launch_state(&session.id, "ambiguous")?;
        }
        database.mark_session_recovery_required(
            &session.id,
            &format!(
                "{issue}. Close the game, then recover this session; captured output is retained."
            ),
        )?;
        return Ok(());
    }
    let Some((token, state, requested_at)) = database.launch_record(&session.id)? else {
        return Ok(());
    };
    if read_redmod_build(&paths.sessions_dir.join(&session.id).join("redmod.json"))?
        .is_some_and(|record| record.phase != "gameplay")
    {
        let lock_path = paths.sessions_dir.join(&session.id).join("redmod.lock");
        if lock_path.is_file()
            && OpenOptions::new()
                .read(true)
                .write(true)
                .open(lock_path)?
                .try_lock_exclusive()
                .is_err()
        {
            return Ok(());
        }
        if redmod_producer_running(paths, &session.id, &token)? {
            return Ok(());
        }
    }
    if state == "ambiguous" {
        return Ok(());
    }
    let generation = database
        .generation(&session.generation_id)?
        .context("active generation is missing")?;
    let current = Integration::parse(&session.game_app_id)?.discover_steam()?;
    if current.as_ref().is_none_or(|game| {
        game.build_id != generation.baseline.build_id
            || game.install_path != Path::new(&generation.baseline.install_path)
    }) {
        database.set_launch_state(&session.id, "ambiguous")?;
        database.mark_session_recovery_required(&session.id,
            "Steam game build or location changed during play. Close the game; captured output will be quarantined. Verify the game in Steam after deactivation.")?;
        return Ok(());
    }
    let registration_path = paths.sessions_dir.join(&session.id).join("launch.json");
    match LaunchRegistration::read(&registration_path) {
        Ok(registration) => {
            if registration.session_id != session.id || registration.token != token {
                database.set_launch_state(&session.id, "ambiguous")?;
                database.mark_session_recovery_required(
                    &session.id,
                    "Launch registration identity mismatch. Close the game and deactivate.",
                )?;
                return Ok(());
            }
            let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
            if matches!(
                registration.state,
                LaunchState::Launching | LaunchState::Running
            ) && now.saturating_sub(registration.updated_unix_seconds) > 15
            {
                database.set_launch_state(&session.id, "ambiguous")?;
                database.mark_session_recovery_required(&session.id, "Game monitor stopped reporting. Close the game and deactivate; captured output will be quarantined.")?;
                return Ok(());
            }
            match registration.state {
                LaunchState::Launching => {}
                LaunchState::Running => {
                    database.set_launch_state(&session.id, "running")?;
                }
                LaunchState::Finished if registration.visibility_confirmed => {
                    database.set_launch_state(&session.id, "finished")?;
                    deactivate_inner(paths, database, &session.id)?;
                }
                LaunchState::Finished | LaunchState::Ambiguous => {
                    database.set_launch_state(&session.id, "ambiguous")?;
                    database.mark_session_recovery_required(&session.id,
                        "Game launch could not be verified. Close Cyberpunk and deactivate to inspect captured output.")?;
                }
            }
        }
        Err(_) => {
            let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
            if now.saturating_sub(requested_at) > 120 {
                database.set_launch_state(&session.id, "ambiguous")?;
                database.mark_session_recovery_required(&session.id,
                    "Steam launch wrapper did not report a game. Check Cyberpunk launch options, close the game, then deactivate.")?;
            }
        }
    }
    Ok(())
}

/// Absence is distinct from a foreign/disconnected mount. Ambiguous outputs
/// remain quarantined, and recovery never releases a view beneath a game.
fn recover_absent_projection(
    paths: &AppPaths,
    database: &Database,
    session: &database::StoredSession,
    game_running: bool,
) -> Result<bool> {
    if game_running
        || session.state == "preparing"
        || lgmfs::mountinfo::identity_for(Path::new(&session.mount_root))?.is_some()
    {
        return Ok(false);
    }
    if database.launch_record(&session.id)?.is_some() {
        database.set_launch_state(&session.id, "ambiguous")?;
    }
    let reason = format!(
        "Interrupted session recovered: projection absent and game stopped. Captured output retained without publishing settings.{}",
        session
            .error
            .as_ref()
            .map(|error| format!(" Previous issue: {error}"))
            .unwrap_or_default(),
    );
    database.mark_session_recovery_required(&session.id, &reason)?;
    deactivate_inner(paths, database, &session.id)?;
    Ok(true)
}

#[tokio::main]
async fn main() -> Result<()> {
    let redactor = Redactor::default();
    tracing_subscriber::fmt()
        .with_writer(logging::RedactingWriter::new(
            redactor.clone(),
            std::io::stdout,
        ))
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "lgmd=info".into()),
        )
        .init();
    let paths = Arc::new(AppPaths::discover()?);
    let _lock = acquire_process_lock(&paths)?;
    prepare_socket(&paths).await?;
    let database = Arc::new(Database::open(&paths.database)?);
    if std::env::args().any(|arg| arg == "--repair-retained-settings") {
        let repaired = repair_retained_settings(
            &paths,
            &database,
            std::env::args().any(|arg| arg == "--dry-run"),
        )?;
        println!("{}", serde_json::to_string_pretty(&repaired)?);
        return Ok(());
    }
    // Reconcile durable state before accepting activation/launch requests.
    if let Err(error) = reconcile_gameplay(&paths, &database) {
        tracing::warn!(%error, "startup recovery needs attention");
    }
    if let Err(error) = java_runtimes::sweep(&paths) {
        tracing::warn!(%error, "interrupted Java downloads were not removed");
    }
    if let Err(error) =
        lgm_core::minecraft_cache::Cache::open(&paths.data_dir).and_then(|cache| cache.sweep())
    {
        tracing::warn!(%error, "interrupted Minecraft downloads were not removed");
    }
    if let Err(error) = minecraft_workspace::adoption::recover(&paths, &database) {
        tracing::warn!(%error, "interrupted adoptions were not checked");
    }
    if let Err(error) = lgm_core::minecraft_native::clear_drafts(
        &lgm_core::minecraft_native::instances_directory(&paths.data_dir),
    ) {
        tracing::warn!(%error, "interrupted modpack imports were not removed");
    }
    let listener = UnixListener::bind(&paths.socket)
        .with_context(|| format!("bind {}", paths.socket.display()))?;
    fs::set_permissions(&paths.socket, fs::Permissions::from_mode(0o600))?;
    let accounts = Accounts::new(database.clone(), &paths.data_dir, redactor.clone())?;
    let curseforge = curseforge::Keys::new(database.clone(), &paths.data_dir, redactor);
    let service = DaemonService::new(paths.clone(), database.clone(), accounts, curseforge);
    tokio::spawn(minecraft_workspace::abandoned::watch(
        paths.clone(),
        database.clone(),
    ));
    let monitoring_paths = paths.clone();
    tokio::spawn(async move {
        loop {
            let paths = monitoring_paths.clone();
            let database = database.clone();
            let result =
                tokio::task::spawn_blocking(move || reconcile_gameplay(&paths, &database)).await;
            if let Ok(Err(error)) = result {
                tracing::warn!(%error, "session monitor needs attention");
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
    tracing::info!(socket = %paths.socket.display(), "daemon ready");
    let result = Server::builder()
        .add_service(LgmdServer::new(service))
        .serve_with_incoming_shutdown(UnixListenerStream::new(listener), shutdown_signal())
        .await;
    if paths.socket.exists() {
        fs::remove_file(&paths.socket).context("remove daemon socket")?;
    }
    result.context("serve daemon")
}

fn acquire_process_lock(paths: &AppPaths) -> Result<File> {
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(paths.runtime_dir.join("lgmd.lock"))?;
    lock.try_lock_exclusive()
        .map_err(|_| anyhow::anyhow!("another lgmd instance owns the runtime directory"))?;
    Ok(lock)
}

/// Re-evaluate old quarantined revisions without inventing health or changing
/// any captured bytes. The original reports remain in a private backup.
fn repair_retained_settings(
    paths: &AppPaths,
    database: &Database,
    dry_run: bool,
) -> Result<Vec<serde_json::Value>> {
    let game = lgm_core::game_id::CYBERPUNK_GAME_ID;
    if database.active_session(game)?.is_some() || game_is_running(game)? {
        bail!("Close Cyberpunk and finish its session before reviewing retained settings");
    }
    let mut results = Vec::new();
    for (id, output, _) in database.retained_outputs(game)?.into_iter().take(32) {
        let directory = paths.sessions_dir.join(&id);
        let marker = directory.join("settings-review-v7.json");
        if marker.exists() {
            continue;
        }
        let state_path = directory.join("state.json");
        if !state_path.is_file() {
            continue;
        }
        let previous: lgm_core::state::StateSnapshot =
            serde_json::from_reader(File::open(&state_path)?)?;
        if !previous.published_owners.is_empty() {
            continue;
        }
        let Some(session) = database.session(&id)? else {
            continue;
        };
        let Some((token, _, _)) = database.launch_record(&id)? else {
            continue;
        };
        let registration =
            match lgmfs::launch::LaunchRegistration::read(&directory.join("launch.json")) {
                Ok(record) => record,
                Err(_) => continue,
            };
        if registration.session_id != id
            || registration.token != token
            || registration.state != lgmfs::launch::LaunchState::Finished
        {
            continue;
        }
        let Some(mut report) = collect_session_report(paths, database, &session)? else {
            continue;
        };
        let shutdown_safe = (registration.settings_publishable()
            || report.shutdown_confirmed()
                && registration.exit_status() == "unknown"
                && registration.launcher_exit.as_ref().is_some_and(|exit| {
                    exit.code == Some(0) && exit.signal.is_none() && !exit.core_dumped
                }))
            && report.crash.is_none()
            && session.error.is_none()
            && report.failures.dropped == 0
            && report
                .worker_attempts
                .iter()
                .all(|attempt| attempt.state == "expected_exit");
        let owners = if shutdown_safe {
            report.confirmed_owners(&previous.policy)
        } else {
            Default::default()
        };
        if owners.is_empty() && report.crash.is_none() {
            continue;
        }
        // Verify sealed settings against the old hashes before reclassifying
        // them. Neither a changed file nor a link can become a saved revision.
        for file in &previous.files {
            if previous
                .policy
                .rule(&file.path, if file.deleted { "unlink" } else { "write" })
                .is_none_or(|rule| rule.category != "settings" || !owners.contains(&rule.owner))
            {
                continue;
            }
            let mut backing = PathBuf::from(&output);
            for component in file.backing.components() {
                if !matches!(component, std::path::Component::Normal(_)) {
                    bail!("Unsafe retained path");
                }
                backing.push(component);
                if backing.symlink_metadata()?.file_type().is_symlink() {
                    bail!("Retained settings traverse a symlink");
                }
            }
            if !backing.is_file()
                || backing.metadata()?.len() != file.size
                || lgm_core::baseline::hash_file(&backing)? != file.sha256
            {
                bail!("Retained settings changed: {}", file.path.display());
            }
        }
        let result = serde_json::json!({"session": id, "settingsOwners": owners.len(), "crash": report.crash.is_some(), "dryRun": dry_run});
        if !dry_run {
            let report_path = directory.join("report.json");
            let modified = report_path.metadata()?.modified()?;
            let backup = directory.join("settings-review-v7-backup");
            fs::create_dir_all(&backup)?;
            fs::set_permissions(&backup, fs::Permissions::from_mode(0o700))?;
            for name in ["state.json", "report.json"] {
                let original = fs::read(directory.join(name))?;
                let destination = backup.join(name);
                if !destination.exists() {
                    let mut file = OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .mode(0o600)
                        .open(destination)?;
                    std::io::Write::write_all(&mut file, &original)?;
                    file.sync_all()?;
                }
            }
            if !owners.is_empty() {
                lgm_core::state::seal(
                    Path::new(&output),
                    &state_path,
                    &previous.policy,
                    &owners,
                    true,
                )?;
                report.summary.push_str("; compatible settings recovered for healthy mods after verified framework shutdown");
            }
            lgm_core::session_report::write_atomic(&report_path, &report)?;
            File::open(&report_path)?.set_times(fs::FileTimes::new().set_modified(modified))?;
            lgm_core::session_report::write_atomic(&marker, &result)?;
        }
        results.push(result);
    }
    Ok(results)
}

async fn prepare_socket(paths: &AppPaths) -> Result<()> {
    if !paths.socket.exists() {
        return Ok(());
    }
    if UnixStream::connect(&paths.socket).await.is_ok() {
        bail!("lgmd is already accepting connections");
    }
    let metadata = paths.socket.symlink_metadata()?;
    if !metadata.file_type().is_socket() {
        bail!(
            "refusing to replace non-socket path {}",
            paths.socket.display()
        );
    }
    fs::remove_file(&paths.socket).context("remove stale daemon socket")?;
    Ok(())
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
    tracing::info!("shutdown requested");
}

#[cfg(test)]
mod tests {
    use super::*;
    use lgm_core::steam::{GameInstallation, GameState};
    use lgm_proto::daemon::IdentifySourcesRequest;
    use tempfile::TempDir;
    use zip::{ZipWriter, write::SimpleFileOptions};

    #[test]
    fn testing_worker_is_found_from_cargo_test_layouts() {
        for (executable, profile) in [
            ("/workspace/target/debug/deps/lgmd-test", "debug"),
            (
                "/workspace/target/debug/build/lgmd/hash/out/lgmd-test",
                "debug",
            ),
            (
                "/workspace/target/x86_64-unknown-linux-gnu/debug/build/lgmd/hash/out/lgmd-test",
                "debug",
            ),
            ("/workspace/target/release/deps/lgmd-test", "release"),
            (
                "/workspace/target/release/build/lgmd/hash/out/lgmd-test",
                "release",
            ),
            (
                "/workspace/target/x86_64-unknown-linux-gnu/release/build/lgmd/hash/out/lgmd-test",
                "release",
            ),
        ] {
            let worker = worker_executable_from(Path::new(executable));
            assert!(
                worker.ends_with(format!("{profile}/lgmfs")),
                "{}",
                worker.display()
            );
        }
    }

    #[tokio::test]
    async fn prism_discovery_rpc_does_not_register_or_activate_a_steam_game() {
        let (temp, paths, database, game, _) = recovery_fixture();
        let root = temp.path().join("prism-instances");
        let instance = root.join("1091500");
        fs::create_dir_all(instance.join("minecraft")).unwrap();
        fs::write(
            instance.join("instance.cfg"),
            "[General]\nname=Same numeric folder as Steam\n",
        )
        .unwrap();
        fs::write(
            instance.join("mmc-pack.json"),
            r#"{"formatVersion":1,"components":[{"uid":"net.minecraft","version":"26.3"}]}"#,
        )
        .unwrap();
        let games_before = database.list_games().unwrap().len();
        let mods_before = database.list_mods("steam:1091500").unwrap().len();
        let original = fs::read(game.join("original.bin")).unwrap();
        let service = DaemonService::fixture(paths, database);
        let reply = service
            .list_prism_instances(Request::new(lgm_proto::daemon::ListPrismInstancesRequest {
                instances_directory: root.display().to_string(),
            }))
            .await
            .unwrap()
            .into_inner();
        assert_eq!(reply.instances.len(), 1);
        assert_eq!(reply.instances[0].game_id, "prism:1091500");
        let listed = service
            .list_minecraft_instances(Request::new(
                lgm_proto::daemon::ListMinecraftInstancesRequest {
                    instances_directory: root.display().to_string(),
                },
            ))
            .await
            .unwrap()
            .into_inner();
        assert_eq!(listed.instances.len(), 1);
        assert_eq!(listed.instances[0].game_id, "prism:1091500");
        assert_eq!(listed.instances[0].origin, "prism");
        assert!(reply.instances[0].can_import); // Dedicated workspace RPC; generic Steam actions remain denied below.
        for id in [
            "prism:1091500",
            "prism:other",
            "minecraft:1091500",
            "curseforge:1091500",
            "steam:1086940",
            "1091500",
        ] {
            let expected = if id == "1091500" {
                tonic::Code::InvalidArgument
            } else {
                tonic::Code::FailedPrecondition
            };
            macro_rules! denied {
                ($method:ident, $request:expr) => {
                    assert_eq!(
                        service
                            .$method(Request::new($request))
                            .await
                            .unwrap_err()
                            .code(),
                        expected,
                        "{} for {id}",
                        stringify!($method)
                    );
                };
            }
            denied!(
                preview_archive,
                PreviewArchiveRequest {
                    game_id: id.into(),
                    path: "/must-not-open.zip".into()
                }
            );
            denied!(
                prepare,
                PrepareRequest {
                    game_app_id: id.into()
                }
            );
            denied!(
                verify_generation,
                VerifyGenerationRequest {
                    game_app_id: id.into(),
                    ..Default::default()
                }
            );
            denied!(
                set_all_mods_enabled,
                SetAllModsEnabledRequest {
                    game_app_id: id.into(),
                    enabled: false
                }
            );
            denied!(
                save_mod_configuration,
                SaveModConfigurationRequest {
                    game_app_id: id.into(),
                    name: "Do not save".into()
                }
            );
            denied!(
                apply_mod_configuration,
                ModConfigurationRequest {
                    game_app_id: id.into(),
                    configuration_id: "foreign".into()
                }
            );
            denied!(
                delete_mod_configuration,
                ModConfigurationRequest {
                    game_app_id: id.into(),
                    configuration_id: "foreign".into()
                }
            );
            denied!(
                get_settings_status,
                SessionRequest {
                    game_app_id: id.into()
                }
            );
            denied!(
                reset_settings,
                ResetSettingsRequest {
                    game_app_id: id.into(),
                    owner: "foreign".into()
                }
            );
            denied!(
                start_identify_sources,
                IdentifySourcesRequest {
                    game_app_id: id.into(),
                    refresh: false
                }
            );
            denied!(
                start_check_nexus_updates,
                lgm_proto::daemon::CheckNexusUpdatesRequest {
                    game_app_id: id.into(),
                    refresh: false
                }
            );
            denied!(
                set_conflict_winner,
                SetConflictWinnerRequest {
                    game_app_id: id.into(),
                    ..Default::default()
                }
            );
            denied!(
                claim_launch,
                ClaimLaunchRequest {
                    game_app_id: id.into(),
                    runtime_identity: String::new()
                }
            );
            assert!(
                service
                    .activate(Request::new(ActivateRequest {
                        game_app_id: id.into(),
                        ..Default::default()
                    }))
                    .await
                    .is_err()
            );
            assert!(
                service
                    .launch(Request::new(ActivateRequest {
                        game_app_id: id.into(),
                        ..Default::default()
                    }))
                    .await
                    .is_err()
            );
            assert!(
                service
                    .start_import(Request::new(ImportArchiveRequest {
                        game_app_id: id.into(),
                        ..Default::default()
                    }))
                    .await
                    .is_err()
            );
            assert!(
                service
                    .start_prepare(Request::new(StartPrepareRequest {
                        game_app_id: id.into(),
                        ..Default::default()
                    }))
                    .await
                    .is_err()
            );
            assert!(service.database.active_session(id).unwrap().is_none());
        }
        assert_eq!(service.database.list_games().unwrap().len(), games_before);
        assert_eq!(
            service.database.list_mods("steam:1091500").unwrap().len(),
            mods_before
        );
        assert_eq!(fs::read(game.join("original.bin")).unwrap(), original);
        let reply = service
            .get_active_session(Request::new(SessionRequest {
                game_app_id: "prism:1091500".into(),
            }))
            .await
            .unwrap()
            .into_inner();
        assert!(reply.launch_options.is_empty());
        assert_eq!(reply.game_app_id, "prism:1091500");
        assert!(
            service
                .list_game_sessions(Request::new(SessionRequest {
                    game_app_id: "prism:1091500".into()
                }))
                .await
                .unwrap()
                .into_inner()
                .session_ids
                .is_empty()
        );
    }

    #[test]
    fn migrated_registry_verifies_legacy_frozen_plan_without_rehashing_baseline() {
        let (_temp, paths, database, game, generation_id) = recovery_fixture();
        let stored = database.generation(&generation_id).unwrap().unwrap();
        let manifest = Path::new(&stored.manifest_path);
        let mut frozen = lgm_core::projection::ProjectionGeneration::read_verified(
            manifest,
            &stored.manifest_hash,
        )
        .unwrap();
        frozen.game_app_id = "1091500".into();
        let hash = frozen.write_atomic(manifest).unwrap();
        // Simulate the original pre-migration immutable bytes and the migrated
        // ownership row. Do not rewrite the manifest during verification.
        let conn = rusqlite::Connection::open(&paths.database).unwrap();
        conn.execute(
            "UPDATE projection_generations SET manifest_hash=?1 WHERE id=?2",
            rusqlite::params![hash, generation_id],
        )
        .unwrap();
        let before = fs::read(manifest).unwrap();
        let baseline_before = fs::read(&stored.baseline.manifest_path).unwrap();
        let discovered = GameInstallation {
            app_id: "1091500".into(),
            name: "fixture".into(),
            platform: "steam".into(),
            install_path: game,
            build_id: "42".into(),
            runtime: None,
            state: GameState::Found,
        };
        verify_generation_against(
            &paths,
            &database,
            &generation_id,
            "steam:1091500",
            &discovered,
        )
        .unwrap();
        assert_eq!(fs::read(manifest).unwrap(), before);
        assert_eq!(
            fs::read(&stored.baseline.manifest_path).unwrap(),
            baseline_before
        );
        assert!(
            verify_generation_against(
                &paths,
                &database,
                &generation_id,
                "prism:1091500",
                &discovered
            )
            .is_err()
        );
        frozen.game_app_id = "prism:1091500".into();
        let hash = frozen.write_atomic(manifest).unwrap();
        conn.execute(
            "UPDATE projection_generations SET manifest_hash=?1 WHERE id=?2",
            rusqlite::params![hash, generation_id],
        )
        .unwrap();
        assert!(
            verify_generation_against(
                &paths,
                &database,
                &generation_id,
                "steam:1091500",
                &discovered
            )
            .is_err()
        );
        OpenOptions::new()
            .append(true)
            .open(manifest)
            .unwrap()
            .write_all(b" ")
            .unwrap();
        assert!(
            verify_generation_against(
                &paths,
                &database,
                &generation_id,
                "steam:1091500",
                &discovered
            )
            .is_err()
        );
    }

    #[test]
    fn worker_health_uses_bound_identities_and_keeps_missing_exit_evidence_unknown() {
        use lgm_core::worker::{self, Identity, Intent, Record, Role};
        let (_temp, paths, database, game, generation) = recovery_fixture();
        let directory = paths.sessions_dir.join("health");
        fs::create_dir(&directory).unwrap();
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o700)).unwrap();
        let workers = directory.join("workers");
        fs::create_dir(&workers).unwrap();
        fs::set_permissions(&workers, fs::Permissions::from_mode(0o700)).unwrap();
        let intent = Intent {
            version: 1,
            attempt_id: Uuid::new_v4().to_string(),
            session_id: "health".into(),
            generation_id: generation.clone(),
            role: Role::Gameplay,
            created_ms: worker::now_ms(),
        };
        let attempt = workers.join(&intent.attempt_id);
        fs::create_dir(&attempt).unwrap();
        fs::set_permissions(&attempt, fs::Permissions::from_mode(0o700)).unwrap();
        lgm_core::session_report::write_atomic(&directory.join("worker-current.json"), &intent)
            .unwrap();
        lgm_core::session_report::write_atomic(&attempt.join("intent.json"), &intent).unwrap();
        database
            .create_session(
                "health",
                "steam:1091500",
                &generation,
                "nonce",
                &game,
                &paths.outputs_dir.join("health"),
            )
            .unwrap();
        database.set_session_worker("health", u32::MAX).unwrap();
        let session = database.session("health").unwrap().unwrap();
        assert!(
            worker_health_issue(&paths, &session)
                .unwrap()
                .unwrap()
                .contains("evidence")
        );
        let mut record = Record {
            intent,
            supervisor: None,
            worker: Some(Identity {
                pid: u32::MAX,
                start_ticks: 0,
                boot_id: "unavailable".into(),
            }),
            state: "ready".into(),
            updated_ms: 0,
            ready_ms: None,
            ended_ms: None,
            exit: None,
            error: None,
            shutdown_reason: None,
            progress: None,
        };
        lgm_core::session_report::write_atomic(&attempt.join("status.json"), &record).unwrap();
        assert!(
            worker_health_issue(&paths, &session)
                .unwrap()
                .unwrap()
                .contains("exit reason unavailable")
        );
        record.exit = Some(worker::Exit {
            code: None,
            signal: Some(9),
            core_dumped: false,
        });
        lgm_core::session_report::write_atomic(&attempt.join("status.json"), &record).unwrap();
        assert!(
            worker_health_issue(&paths, &session)
                .unwrap()
                .unwrap()
                .contains("SIGKILL")
        );
        record.intent.generation_id = "foreign-generation".into();
        lgm_core::session_report::write_atomic(&attempt.join("status.json"), &record).unwrap();
        assert!(
            worker_health_issue(&paths, &session)
                .unwrap()
                .unwrap()
                .contains("identity mismatch")
        );
    }

    #[test]
    #[ignore = "requires usable /dev/fuse and built lgmfs; no Steam/game launch"]
    fn disconnected_supervised_worker_is_reported_before_discovery_without_automatic_unmount() {
        let (_temp, paths, database, game, generation) = recovery_fixture();
        let directory = paths.sessions_dir.join("worker-loss");
        let output = paths.outputs_dir.join("worker-loss");
        for path in [&directory, &output] {
            fs::create_dir(path).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let stored = database.generation(&generation).unwrap().unwrap();
        let resolved = lgm_core::projection::ProjectionGeneration::read_verified(
            Path::new(&stored.manifest_path),
            &stored.manifest_hash,
        )
        .unwrap();
        lgm_core::session_report::write_atomic(
            &directory.join("policy.json"),
            &lgm_core::policy::WritePolicy::cp77(&resolved, Path::new("")),
        )
        .unwrap();
        database
            .create_session(
                "worker-loss",
                "steam:1091500",
                &generation,
                "fixture-nonce",
                &game,
                &output,
            )
            .unwrap();
        let mut command = ProcessCommand::new(worker_executable().unwrap());
        command
            .arg("--generation")
            .arg(&stored.manifest_path)
            .arg("--generation-sha256")
            .arg(&stored.manifest_hash)
            .arg("--mountpoint")
            .arg(&game)
            .arg("--store-root")
            .arg(&paths.store_dir)
            .arg("--output-root")
            .arg(&output)
            .arg("--reservation-dir")
            .arg(&paths.reservations_dir)
            .args([
                "--session-id",
                "worker-loss",
                "--mount-token",
                "fixture-nonce",
            ]);
        let handle = lgmfs::supervisor::spawn(
            command,
            &directory,
            "worker-loss",
            &generation,
            lgm_core::worker::Role::Inspection,
        )
        .unwrap();
        database
            .set_session_worker("worker-loss", handle.identity.pid)
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while lgmfs::mountinfo::verify_lgm_mount(&game, "worker-loss", "fixture-nonce").is_err() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(25));
        }
        database.mark_session_mounted("worker-loss").unwrap();
        database
            .request_launch("worker-loss", "fixture-launch-token")
            .unwrap();
        assert_eq!(
            unsafe { libc::kill(handle.identity.pid as i32, libc::SIGKILL) },
            0
        );
        handle.wait_exit().unwrap();
        assert_eq!(
            fs::metadata(&game).unwrap_err().raw_os_error(),
            Some(libc::ENOTCONN)
        );
        reconcile_gameplay(&paths, &database).unwrap();
        let session = database.session("worker-loss").unwrap().unwrap();
        assert_eq!(session.state, "recovery_required");
        assert!(session.error.as_ref().unwrap().contains("SIGKILL"));
        assert!(!session.error.as_ref().unwrap().contains("Steam game build"));
        lgmfs::mountinfo::verify_lgm_mount(&game, "worker-loss", "fixture-nonce").unwrap();
        let health = collect_session_report(&paths, &database, &session)
            .unwrap()
            .unwrap();
        assert_eq!(health.worker_attempts[0].state, "unexpected_exit");
        assert!(
            health
                .logs
                .iter()
                .all(|log| !log.text.contains("fixture-nonce"))
        );
        // Explicit cleanup only, after the failure was surfaced to the caller.
        deactivate_inner(&paths, &database, "worker-loss").unwrap();
        assert!(lgmfs::mountinfo::identity_for(&game).unwrap().is_none());
        assert_eq!(fs::read(game.join("original.bin")).unwrap(), b"original");
    }

    #[test]
    fn launch_probe_handles_empty_subtree_and_private_build_views_without_escaping_mount() {
        let (temp, _paths, database, game, id) = recovery_fixture();
        let mut generation = database.generation(&id).unwrap().unwrap();
        assert!(generation.entries.is_empty());
        let executable = game.join("bin/x64/Cyberpunk2077.exe");
        fs::create_dir_all(executable.parent().unwrap()).unwrap();
        let mut session = database::StoredSession {
            id: "fixture".into(),
            game_app_id: "steam:1091500".into(),
            generation_id: id,
            state: "mounted".into(),
            mount_token: "fixture".into(),
            mount_root: game.display().to_string(),
            output_root: String::new(),
            worker_pid: None,
            error: None,
        };
        assert!(launch_visibility_probe(&session, &generation).is_err());
        fs::write(&executable, b"fixture executable, never run").unwrap();
        assert_eq!(select_mount_root(&generation).unwrap(), game);
        assert_eq!(
            launch_visibility_probe(&session, &generation).unwrap(),
            executable
        );
        generation
            .entries
            .push(lgm_core::projection::ProjectionGenerationEntry {
                destination: "bin/x64/payload.ini".into(),
                source: temp.path().join("source"),
                mod_id: "fixture".into(),
                mod_name: "Fixture".into(),
                content_sha256: "a".repeat(64),
                size: 1,
            });
        let payload = game.join("bin/x64/payload.ini");
        fs::write(&payload, b"x").unwrap();
        session.mount_root = game.join("bin/x64").display().to_string();
        assert_eq!(
            launch_visibility_probe(&session, &generation).unwrap(),
            payload
        );
        session.mount_root = game.join("archive").display().to_string();
        fs::create_dir(&session.mount_root).unwrap();
        assert!(launch_visibility_probe(&session, &generation).is_err());
        let private = temp.path().join("private-view");
        fs::create_dir_all(private.join("bin/x64")).unwrap();
        fs::write(private.join("bin/x64/payload.ini"), b"x").unwrap();
        session.mount_root = private.display().to_string();
        assert_eq!(
            launch_visibility_probe(&session, &generation).unwrap(),
            private.join("bin/x64/payload.ini")
        );
        fs::remove_file(private.join("bin/x64/payload.ini")).unwrap();
        std::os::unix::fs::symlink(payload, private.join("bin/x64/payload.ini")).unwrap();
        assert!(launch_visibility_probe(&session, &generation).is_err());
    }

    #[tokio::test]
    #[ignore = "requires /dev/fuse and built lgmfs; fixture only, never launches Steam or Cyberpunk"]
    async fn empty_loadout_claims_a_steam_ticket_with_a_visible_original_file() {
        let (_temp, paths, database, game, id) = recovery_fixture();
        fs::create_dir_all(game.join("bin/x64")).unwrap();
        fs::write(
            game.join("bin/x64/Cyberpunk2077.exe"),
            b"fixture, never run",
        )
        .unwrap();
        let stored = database.generation(&id).unwrap().unwrap();
        let output = paths.outputs_dir.join("empty-loadout");
        let directory = paths.sessions_dir.join("empty-loadout");
        fs::create_dir(&output).unwrap();
        fs::create_dir(&directory).unwrap();
        let resolved = lgm_core::projection::ProjectionGeneration::read_verified(
            Path::new(&stored.manifest_path),
            &stored.manifest_hash,
        )
        .unwrap();
        assert!(resolved.entries.is_empty());
        lgm_core::session_report::write_atomic(
            &directory.join("policy.json"),
            &lgm_core::policy::WritePolicy::cp77(&resolved, Path::new("")),
        )
        .unwrap();
        database
            .create_session(
                "empty-loadout",
                "steam:1091500",
                &id,
                "fixture-mount-token",
                &game,
                &output,
            )
            .unwrap();
        let mut worker = ProcessCommand::new(worker_executable().unwrap())
            .arg("--generation")
            .arg(&stored.manifest_path)
            .arg("--generation-sha256")
            .arg(&stored.manifest_hash)
            .arg("--mountpoint")
            .arg(&game)
            .arg("--store-root")
            .arg(&paths.store_dir)
            .arg("--output-root")
            .arg(&output)
            .arg("--reservation-dir")
            .arg(&paths.reservations_dir)
            .args([
                "--session-id",
                "empty-loadout",
                "--mount-token",
                "fixture-mount-token",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while lgmfs::mountinfo::verify_lgm_mount(&game, "empty-loadout", "fixture-mount-token")
            .is_err()
        {
            assert!(Instant::now() < deadline);
            assert!(worker.try_wait().unwrap().is_none());
            std::thread::sleep(Duration::from_millis(25));
        }
        database.mark_session_mounted("empty-loadout").unwrap();
        database
            .request_launch("empty-loadout", "fixture-launch-token")
            .unwrap();
        let service = DaemonService::fixture(paths, database);
        let ticket = service
            .claim_launch(Request::new(ClaimLaunchRequest {
                game_app_id: "steam:1091500".into(),
                runtime_identity: String::new(),
            }))
            .await
            .unwrap()
            .into_inner();
        assert!(!ticket.redmod_build && !ticket.modded);
        assert_eq!(
            Path::new(&ticket.visibility_probe),
            game.join("bin/x64/Cyberpunk2077.exe")
        );
        assert_eq!(
            fs::read(&ticket.visibility_probe).unwrap(),
            b"fixture, never run"
        );
        assert_eq!(
            service
                .database
                .launch_record("empty-loadout")
                .unwrap()
                .unwrap()
                .1,
            "claimed"
        );
        service
            .database
            .set_launch_state("empty-loadout", "ambiguous")
            .unwrap();
        deactivate_inner(&service.paths, &service.database, "empty-loadout").unwrap();
        worker.wait().unwrap();
        assert!(lgmfs::mountinfo::identity_for(&game).unwrap().is_none());
        assert_eq!(fs::read(game.join("original.bin")).unwrap(), b"original");
        assert_eq!(
            fs::read(game.join("bin/x64/Cyberpunk2077.exe")).unwrap(),
            b"fixture, never run"
        );
    }

    #[tokio::test]
    async fn mapped_import_rpc_records_the_reviewed_destination() {
        let (temp, paths, database, game, _) = recovery_fixture();
        let archive = temp.path().join("flat.zip");
        let mut zip = ZipWriter::new(File::create(&archive).unwrap());
        zip.start_file("flat.archive", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"mapped payload").unwrap();
        zip.finish().unwrap();
        let preview = lgm_core::archive::preview_archive(&archive).unwrap();
        let service = DaemonService::fixture(paths, database);
        let imported = service
            .import_archive(Request::new(ImportArchiveRequest {
                path: archive.display().to_string(),
                expected_sha256: preview.sha256,
                name: "Mapped fixture".into(),
                game_app_id: "steam:1091500".into(),
                mappings: vec![lgm_proto::daemon::ArchiveMapping {
                    source_path: "flat.archive".into(),
                    destination: "archive/pc/mod/mapped.archive".into(),
                }],
                update_mod_id: String::new(),
            }))
            .await
            .unwrap()
            .into_inner()
            .r#mod
            .unwrap();
        let details = service.database.get_mod(&imported.id).unwrap().unwrap();
        assert_eq!(
            details.files[0].destination,
            "archive/pc/mod/mapped.archive"
        );
        assert_eq!(fs::read(game.join("original.bin")).unwrap(), b"original");
        assert!(!game.join("archive").exists());
    }

    #[test]
    fn prepare_saves_evidence_launch_reuses_it_and_explicit_verification_rehashes() {
        let (temp, paths, database, game, _) = recovery_fixture();
        let archive = temp.path().join("fixture.zip");
        let mut zip = ZipWriter::new(File::create(&archive).unwrap());
        zip.start_file(
            "archive/pc/mod/fixture.archive",
            SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(b"payload").unwrap();
        zip.finish().unwrap();
        let preview = lgm_core::archive::preview_archive(&archive).unwrap();
        import_archive_inner(&paths, &database, &archive, &preview.sha256, "Fixture").unwrap();
        let prepared = prepare_inner(&paths, &database, "steam:1091500").unwrap();
        let stored = database
            .generation(&prepared.generation_id)
            .unwrap()
            .unwrap();
        let generation = lgm_core::projection::ProjectionGeneration::read_verified(
            Path::new(&stored.manifest_path),
            &stored.manifest_hash,
        )
        .unwrap();
        let evidence = paths
            .generations_dir
            .join(&prepared.generation_id)
            .join("verified-sources.json");
        assert!(evidence.is_file());
        let stats = lgm_core::source_verification::verify_for_launch(
            &generation,
            &paths.store_dir,
            None,
            Some(&evidence),
            |_, _, _| panic!("Prepare → Play must not rehash unchanged payload"),
        )
        .unwrap();
        assert_eq!(stats.hashed_bytes, 0);
        assert_eq!(stats.reused_files, 1);
        // Explicit verification must still detect content edits even with a
        // prepared receipt, and must not publish updated evidence on failure.
        let before = fs::read(&evidence).unwrap();
        fs::write(&generation.entries[0].source, b"changed").unwrap();
        assert!(
            lgm_core::source_verification::verify_prepared(
                &generation,
                &paths.store_dir,
                &evidence
            )
            .is_err()
        );
        assert_eq!(fs::read(&evidence).unwrap(), before);
        assert_eq!(fs::read(game.join("original.bin")).unwrap(), b"original");
    }

    #[tokio::test]
    async fn start_import_finishes_with_the_saved_nexus_identity_and_result_id() {
        let (temp, paths, database, _, _) = recovery_fixture();
        let archive = temp.path().join("fixture.zip");
        let mut zip = ZipWriter::new(File::create(&archive).unwrap());
        zip.start_file(
            "archive/pc/mod/fixture.archive",
            SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(b"payload").unwrap();
        zip.finish().unwrap();
        let preview = lgm_core::archive::preview_archive(&archive).unwrap();
        let imported =
            import_archive_inner(&paths, &database, &archive, &preview.sha256, "Fixture").unwrap();
        database
            .save_nexus_source(
                &imported.id,
                &imported.version_id,
                &imported.archive_hash,
                &nexus::Source {
                    md5: "a".repeat(32),
                    checked_at: 1,
                    selected_file_id: 42,
                    candidates: vec![nexus::Candidate {
                        game_domain: "cyberpunk2077".into(),
                        mod_id: 7780,
                        file_id: 42,
                        mod_name: "Fixture".into(),
                        file_name: "fixture.zip".into(),
                        version: "2".into(),
                        category: None,
                    }],
                },
            )
            .unwrap();
        // No retained archive means the full RPC must reuse the saved identity
        // rather than hashing it or accessing the network.
        fs::remove_file(
            paths
                .archives_dir
                .join(format!("{}.zip", imported.archive_hash)),
        )
        .unwrap();
        let service = DaemonService::fixture(paths, database);
        let operation = service
            .start_import(Request::new(ImportArchiveRequest {
                path: archive.display().to_string(),
                expected_sha256: preview.sha256,
                name: "Fixture".into(),
                game_app_id: "steam:1091500".into(),
                update_mod_id: imported.id.clone(),
                mappings: vec![],
            }))
            .await
            .unwrap()
            .into_inner();
        let result = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let result = service
                    .database
                    .get_operation(&operation.id)
                    .unwrap()
                    .unwrap();
                if !["queued", "running"].contains(&result.state.as_str()) {
                    break result;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(result.state, "succeeded");
        assert_eq!(result.result_id.as_deref(), Some(imported.id.as_str()));
        assert!(result.message.contains("Import complete"));
        assert!(result.message.contains("1 recognised"));
        assert_eq!(
            service
                .database
                .get_mod(&imported.id)
                .unwrap()
                .unwrap()
                .nexus
                .unwrap()
                .selected_file_id,
            42
        );
    }

    #[tokio::test]
    async fn update_import_adds_an_active_version_and_reimport_switches_back() {
        let (temp, paths, database, game, _) = recovery_fixture();
        let write_archive = |name: &str, payload: &[u8]| {
            let archive = temp.path().join(name);
            let mut zip = ZipWriter::new(File::create(&archive).unwrap());
            zip.start_file("archive/pc/mod/suit.archive", SimpleFileOptions::default())
                .unwrap();
            zip.write_all(payload).unwrap();
            zip.finish().unwrap();
            archive
        };
        let first = write_archive("Suit-500-1-0-1600000000.zip", b"version one");
        let second = write_archive("Suit-500-2-0-1700000000.zip", b"version two");
        let service = DaemonService::fixture(paths, database);
        let import = |archive: &Path, update: &str| {
            let preview = lgm_core::archive::preview_archive(archive).unwrap();
            service.import_archive(Request::new(ImportArchiveRequest {
                path: archive.display().to_string(),
                expected_sha256: preview.sha256,
                name: "Suit".into(),
                game_app_id: "steam:1091500".into(),
                mappings: Vec::new(),
                update_mod_id: update.into(),
            }))
        };
        let original = import(&first, "")
            .await
            .unwrap()
            .into_inner()
            .r#mod
            .unwrap();
        // The update matches the installed mod by its Nexus download name and files.
        let matches = service
            .find_mod_matches(Request::new(FindModMatchesRequest {
                game_app_id: "steam:1091500".into(),
                archive_name: "Suit-500-2-0-1700000000.zip".into(),
                destinations: vec!["archive/pc/mod/suit.archive".into()],
                mod_id: String::new(),
            }))
            .await
            .unwrap()
            .into_inner()
            .matches;
        assert_eq!(matches[0].mod_id, original.id);
        assert_eq!(matches[0].confidence, "likely");

        let updated = import(&second, &original.id)
            .await
            .unwrap()
            .into_inner()
            .r#mod
            .unwrap();
        assert_eq!(updated.id, original.id);
        assert_ne!(updated.version_id, original.version_id);
        assert_eq!(
            (updated.version_count, updated.version_label.as_str()),
            (2, "2.0")
        );
        assert_eq!(
            service.database.list_mods("steam:1091500").unwrap().len(),
            1
        );
        assert!(
            service
                .database
                .list_conflicts("steam:1091500")
                .unwrap()
                .is_empty()
        );
        let details = service
            .get_mod(Request::new(GetModRequest {
                mod_id: original.id.clone(),
            }))
            .await
            .unwrap()
            .into_inner();
        assert_eq!(details.versions.len(), 2);
        assert!(details.versions[0].active && details.versions[0].version == "2.0");
        assert!(
            Path::new(&service.paths.store_dir)
                .join(&original.id)
                .join(&updated.version_id)
                .is_dir()
        );

        // Importing the older archive again for this mod reuses its version.
        let switched = import(&first, &original.id)
            .await
            .unwrap()
            .into_inner()
            .r#mod
            .unwrap();
        assert_eq!(switched.version_id, original.version_id);
        assert_eq!(switched.version_count, 2);
        // An update for a mod that no longer exists never creates a stray copy.
        assert!(
            import(&write_archive("other.zip", b"three"), "missing")
                .await
                .is_err()
        );
        assert_eq!(fs::read(game.join("original.bin")).unwrap(), b"original");
    }

    #[test]
    #[ignore = "requires /dev/fuse, fusermount3 and a built target/debug/lgmfs; isolated fixture only"]
    fn redmod_build_to_gameplay_keeps_reservation_and_reuses_validated_artifacts() {
        use lgm_core::{
            projection::ProjectionGeneration,
            redmod::{BuildIdentity, BuildSession},
        };
        use std::io::Write;
        let (temp, paths, database, game, _) = recovery_fixture();
        let tool = game.join("tools/redmod/bin/redMod.exe");
        fs::create_dir_all(tool.parent().unwrap()).unwrap();
        fs::write(&tool, b"fixture tool: never executed").unwrap();
        let archive = temp.path().join("redmod.zip");
        let mut zip = ZipWriter::new(File::create(&archive).unwrap());
        zip.start_file("mods/fixture/info.json", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(br#"{"name":"fixture","version":"1"}"#)
            .unwrap();
        zip.finish().unwrap();
        let preview = lgm_core::archive::preview_archive(&archive).unwrap();
        import_archive_inner(
            &paths,
            &database,
            &archive,
            &preview.sha256,
            "REDmod fixture",
        )
        .unwrap();
        let prepared = prepare_inner(&paths, &database, "steam:1091500").unwrap();
        let mut generation_id = prepared.generation_id;
        for (id, cache_attempt) in [
            ("build-one", false),
            ("build-two", true),
            ("build-failed", false),
            ("build-denied", false),
            ("build-log-error", false),
            ("build-interrupted", false),
            ("transition-interrupted", false),
            ("gameplay-interrupted", true),
        ] {
            let stored = database.generation(&generation_id).unwrap().unwrap();
            let input = ProjectionGeneration::read_verified(
                Path::new(&stored.manifest_path),
                &stored.manifest_hash,
            )
            .unwrap();
            let identity = BuildIdentity::capture(
                &input,
                &if id == "build-interrupted" || id == "transition-interrupted" {
                    "5".repeat(64)
                } else if id == "build-log-error" {
                    "4".repeat(64)
                } else if id == "build-denied" {
                    "3".repeat(64)
                } else if id == "build-failed" {
                    "2".repeat(64)
                } else {
                    "1".repeat(64)
                },
            )
            .unwrap();
            let cache_key = identity.key().unwrap();
            let directory = paths.sessions_dir.join(id);
            fs::create_dir(&directory).unwrap();
            fs::set_permissions(&directory, fs::Permissions::from_mode(0o700)).unwrap();
            let view = directory.join("redmod-view");
            fs::create_dir(&view).unwrap();
            fs::set_permissions(&view, fs::Permissions::from_mode(0o700)).unwrap();
            let mut steam_parent = ProcessCommand::new("/bin/sleep")
                .arg("30")
                .current_dir(&game)
                .spawn()
                .unwrap();
            let output = paths.outputs_dir.join(id);
            fs::create_dir(&output).unwrap();
            File::create(directory.join("worker.log")).unwrap();
            lgm_core::session_report::write_atomic(
                &directory.join("redmod.json"),
                &BuildSession {
                    phase: "building".into(),
                    input_generation: input.id.clone(),
                    identity: Some(identity),
                    cache_reused: false,
                    deployment_only: cache_attempt,
                },
            )
            .unwrap();
            lgm_core::session_report::write_atomic(
                &directory.join("policy.json"),
                &lgm_core::policy::WritePolicy::redmod_build(&input),
            )
            .unwrap();
            database
                .create_session(
                    id,
                    "steam:1091500",
                    &input.id,
                    "fixture-token",
                    &view,
                    &output,
                )
                .unwrap();
            let mut worker = ProcessCommand::new(worker_executable().unwrap())
                .args([
                    "--gameplay",
                    "--redmod-build",
                    "--retain-reservation",
                    "--generation",
                ])
                .arg(&stored.manifest_path)
                .arg("--generation-sha256")
                .arg(&stored.manifest_hash)
                .arg("--mountpoint")
                .arg(&view)
                .arg("--store-root")
                .arg(&paths.store_dir)
                .arg("--output-root")
                .arg(&output)
                .arg("--reservation-dir")
                .arg(&paths.reservations_dir)
                .args(["--session-id", id, "--mount-token", "fixture-token"])
                .arg("--policy")
                .arg(directory.join("policy.json"))
                .arg("--diagnostics")
                .arg(directory.join("failures.json"))
                .arg("--source-verification-receipt")
                .arg(directory.join("verified-sources.json"))
                .stdout(Stdio::null())
                .stderr(Stdio::inherit())
                .spawn()
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(8);
            while lgmfs::mountinfo::verify_lgm_mount(&view, id, "fixture-token").is_err() {
                assert!(worker.try_wait().unwrap().is_none());
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(25));
            }
            database.set_session_worker(id, worker.id()).unwrap();
            database.mark_session_mounted(id).unwrap();
            database.request_launch(id, "fixture-launch-token").unwrap();
            database.claim_launch(id).unwrap();
            if id == "build-interrupted" || id == "transition-interrupted" {
                let partial = Path::new("r6/cache/modded/final.redscripts");
                fs::write(view.join(partial), b"incomplete compiler output").unwrap();
                let valid_identity = BuildIdentity::capture(&input, &"1".repeat(64)).unwrap();
                let valid_cache = paths
                    .store_dir
                    .join("_redmod")
                    .join(valid_identity.key().unwrap());
                lgm_core::redmod::validate_artifacts(&valid_cache, &valid_identity).unwrap();
                if id == "transition-interrupted" {
                    database.begin_redmod_transition(id).unwrap();
                    let mut record = read_redmod_build(&directory.join("redmod.json"))
                        .unwrap()
                        .unwrap();
                    record.phase = "transition".into();
                    lgm_core::session_report::write_atomic(&directory.join("redmod.json"), &record)
                        .unwrap();
                } else {
                    worker.kill().unwrap();
                    worker.wait().unwrap();
                }
                // A reboot removes the projection. Model that with an exact,
                // identity-checked regular unmount of this fixture only.
                lgmfs::mountinfo::verify_lgm_mount(&view, id, "fixture-token").unwrap();
                assert!(
                    ProcessCommand::new("fusermount3")
                        .args(["-u"])
                        .arg(&view)
                        .status()
                        .unwrap()
                        .success()
                );
                if id == "transition-interrupted" {
                    worker.wait().unwrap();
                }
                let restarted = Database::open(&paths.database).unwrap();
                let abandoned = restarted.session(id).unwrap().unwrap();
                assert!(!recover_absent_projection(&paths, &restarted, &abandoned, true).unwrap());
                assert!(recover_absent_projection(&paths, &restarted, &abandoned, false).unwrap());
                assert!(restarted.active_session("steam:1091500").unwrap().is_none());
                assert_eq!(
                    restarted
                        .latest_preparation("steam:1091500")
                        .unwrap()
                        .unwrap()
                        .state,
                    "prepared"
                );
                assert!(!paths.store_dir.join("_redmod").join(&cache_key).exists());
                lgm_core::redmod::validate_artifacts(&valid_cache, &valid_identity).unwrap();
                let state: lgm_core::state::StateSnapshot =
                    serde_json::from_reader(File::open(directory.join("state.json")).unwrap())
                        .unwrap();
                assert!(state.published_owners.is_empty());
                assert!(
                    state
                        .files
                        .iter()
                        .all(|file| file.category == "quarantined")
                );
                assert_eq!(
                    fs::read(output.join(partial)).unwrap(),
                    b"incomplete compiler output"
                );
                assert!(
                    lgmfs::reservation::ReservationStore::open(&paths.reservations_dir)
                        .unwrap()
                        .list()
                        .unwrap()
                        .is_empty()
                );
                assert_eq!(fs::read(game.join("original.bin")).unwrap(), b"original");
                assert!(!game.join("r6").exists());
                steam_parent.kill().unwrap();
                steam_parent.wait().unwrap();
                continue;
            }
            if !cache_attempt {
                assert!(
                    complete_redmod_inner(
                        &paths,
                        &database,
                        &CompleteRedmodBuildRequest {
                            session_id: id.into(),
                            token: "fixture-launch-token".into(),
                            exit_code: -2,
                        }
                    )
                    .unwrap()
                    .redmod_build
                );
                fs::write(view.join("REDmodLog.txt"), b"Deployment successful\n").unwrap();
                fs::write(
                    view.join("r6/cache/modded/mods.json"),
                    br#"{"mods":["fixture"]}"#,
                )
                .unwrap();
                if id != "build-failed" {
                    // The tool ends once the monitor has recorded it as running.
                    // A fixed lifetime would race the monitor's first scan. The
                    // loop is bounded so a failure leaves no process.
                    let command = [
                        "/bin/bash",
                        "-c",
                        "exec -a redMod.exe /bin/bash -c 'for ((i = 0; i < 1000; i++)); do \
                         [[ $(<\"$0\") == *\\\"running\\\"* ]] && exit 0; \
                         /usr/bin/sleep 0.01; done; exit 9' \"$0\"",
                        directory.join("redmod-process.json").to_str().unwrap(),
                    ]
                    .map(std::ffi::OsString::from);
                    assert_eq!(
                        lgmfs::launch::launch_tool_and_monitor(
                            &directory.join("redmod-process.json"),
                            id.into(),
                            "fixture-launch-token".into(),
                            view.join("mods/fixture/info.json"),
                            &command,
                            File::create(directory.join("redmod-tool.log")).unwrap(),
                            &view,
                        )
                        .unwrap(),
                        0
                    );
                    fs::write(directory.join("redmod-tool.log"), b"ERROR: ld.so: object '/steam/ubuntu12_32/gameoverlayrenderer.so' from LD_PRELOAD cannot be preloaded (wrong ELF class: ELFCLASS32): ignored.\n").unwrap();
                }
            }
            if id == "build-failed" || id == "build-denied" || id == "build-log-error" {
                if id == "build-log-error" {
                    fs::write(
                        view.join("REDmodLog.txt"),
                        b"ERROR: script compilation failed\n",
                    )
                    .unwrap();
                }
                if id == "build-denied" {
                    assert!(
                        fs::write(view.join("original.bin"), b"must not replace base").is_err()
                    );
                    assert!(
                        fs::write(
                            view.join("mods/fixture/info.json"),
                            b"must not replace input"
                        )
                        .is_err()
                    );
                }
                assert!(
                    complete_redmod_inner(
                        &paths,
                        &database,
                        &CompleteRedmodBuildRequest {
                            session_id: id.into(),
                            token: "fixture-launch-token".into(),
                            exit_code: if id == "build-failed" { 1 } else { 0 },
                        }
                    )
                    .is_err()
                );
                assert!(!paths.store_dir.join("_redmod").join(cache_key).exists());
                assert_eq!(
                    database.session(id).unwrap().unwrap().state,
                    "recovery_required"
                );
                deactivate_inner(&paths, &database, id).unwrap();
                worker.wait().unwrap();
                let state: lgm_core::state::StateSnapshot =
                    serde_json::from_reader(File::open(directory.join("state.json")).unwrap())
                        .unwrap();
                assert!(state.published_owners.is_empty());
                assert!(
                    state
                        .files
                        .iter()
                        .all(|file| file.category == "quarantined")
                );
                assert!(!game.join("r6").exists());
                steam_parent.kill().unwrap();
                steam_parent.wait().unwrap();
                continue;
            }
            let ticket = complete_redmod_inner(
                &paths,
                &database,
                &CompleteRedmodBuildRequest {
                    session_id: id.into(),
                    token: "fixture-launch-token".into(),
                    exit_code: if cache_attempt { -2 } else { 0 },
                },
            )
            .unwrap();
            worker.wait().unwrap();
            assert!(!ticket.redmod_build);
            assert!(ticket.modded);
            assert_eq!(ticket.deployment_only, cache_attempt);
            assert!(!game.join("REDmodLog.txt").exists());
            assert_eq!(
                fs::read(game.join("r6/cache/modded/mods.json")).unwrap(),
                br#"{"mods":["fixture"]}"#
            );
            assert_eq!(
                lgmfs::reservation::ReservationStore::open(&paths.reservations_dir)
                    .unwrap()
                    .list()
                    .unwrap()
                    .len(),
                1
            );
            let session = database.session(id).unwrap().unwrap();
            generation_id = session.generation_id.clone();
            let stored_final = database.generation(&generation_id).unwrap().unwrap();
            let manifest_final = ProjectionGeneration::read_verified(
                Path::new(&stored_final.manifest_path),
                &stored_final.manifest_hash,
            )
            .unwrap();
            assert_eq!(
                manifest_final.entries, stored_final.entries,
                "final generation must pass registry verification on the next launch"
            );
            let reused: Vec<_> = manifest_final
                .entries
                .iter()
                .filter(|entry| {
                    input.entries.iter().any(|prior| {
                        prior.source == entry.source
                            && prior.content_sha256 == entry.content_sha256
                            && prior.size == entry.size
                    })
                })
                .collect();
            let new_bytes: u64 = manifest_final.entries.iter().map(|e| e.size).sum::<u64>()
                - reused.iter().map(|e| e.size).sum::<u64>();
            let expected = format!(
                "Source verification: {new_bytes} bytes hashed, {} unchanged files reused",
                reused.len()
            );
            let (attempt, _) = lgm_core::worker::current(&directory, id).unwrap().unwrap();
            let deadline = Instant::now() + Duration::from_secs(2);
            while !fs::read_to_string(attempt.join("stderr.log"))
                .unwrap_or_default()
                .contains(&expected)
            {
                assert!(
                    Instant::now() < deadline,
                    "gameplay worker must reuse verified build inputs: {expected}"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            if id == "gameplay-interrupted" {
                let log = Path::new("r6/cache/fixture.log");
                fs::write(game.join(log), b"unconfirmed gameplay diagnostic").unwrap();
                lgmfs::mountinfo::verify_lgm_mount(&game, id, "fixture-token").unwrap();
                // Kill only the worker created by this fixture's transition.
                let pid = session.worker_pid.unwrap();
                assert!(
                    ProcessCommand::new("kill")
                        .args(["-KILL", &pid.to_string()])
                        .status()
                        .unwrap()
                        .success()
                );
                assert!(
                    ProcessCommand::new("fusermount3")
                        .arg("-u")
                        .arg(&game)
                        .status()
                        .unwrap()
                        .success()
                );
                let restarted = Database::open(&paths.database).unwrap();
                let abandoned = restarted.session(id).unwrap().unwrap();
                assert!(recover_absent_projection(&paths, &restarted, &abandoned, false).unwrap());
                assert!(restarted.active_session("steam:1091500").unwrap().is_none());
                let state: lgm_core::state::StateSnapshot =
                    serde_json::from_reader(File::open(directory.join("state.json")).unwrap())
                        .unwrap();
                assert!(state.published_owners.is_empty());
                assert!(
                    state
                        .files
                        .iter()
                        .all(|file| file.category == "quarantined")
                );
                assert_eq!(
                    fs::read(Path::new(&session.output_root).join(log)).unwrap(),
                    b"unconfirmed gameplay diagnostic"
                );
                let identity = BuildIdentity::capture(&input, &"1".repeat(64)).unwrap();
                lgm_core::redmod::validate_artifacts(
                    &paths
                        .store_dir
                        .join("_redmod")
                        .join(identity.key().unwrap()),
                    &identity,
                )
                .unwrap();
                assert!(
                    lgmfs::reservation::ReservationStore::open(&paths.reservations_dir)
                        .unwrap()
                        .list()
                        .unwrap()
                        .is_empty()
                );
                assert_eq!(fs::read(game.join("original.bin")).unwrap(), b"original");
                assert!(!game.join("r6").exists());
                steam_parent.kill().unwrap();
                steam_parent.wait().unwrap();
                continue;
            }
            assert!(
                read_redmod_build(&directory.join("redmod.json"))
                    .unwrap()
                    .unwrap()
                    .cache_reused
                    == cache_attempt
            );
            database.set_launch_state(id, "finished").unwrap();
            deactivate_inner(&paths, &database, id).unwrap();
            steam_parent.kill().unwrap();
            steam_parent.wait().unwrap();
            assert!(!game.join("r6").exists());
            assert!(!game.join("mods").exists());
            assert_eq!(fs::read(game.join("original.bin")).unwrap(), b"original");
            assert_eq!(fs::read(&tool).unwrap(), b"fixture tool: never executed");
            assert!(
                lgmfs::reservation::ReservationStore::open(&paths.reservations_dir)
                    .unwrap()
                    .list()
                    .unwrap()
                    .is_empty()
            );
        }
    }

    #[test]
    fn redmod_loadout_changes_invalidate_cache_without_rescanning_baseline() {
        use lgm_core::{
            projection::ProjectionGeneration,
            redmod::{BuildIdentity, publish_artifacts, validate_artifacts},
        };
        let (temp, paths, database, game, _) = recovery_fixture();
        let tool = game.join("tools/redmod/bin/redMod.exe");
        fs::create_dir_all(tool.parent().unwrap()).unwrap();
        fs::write(&tool, b"fixture tool: never executed").unwrap();
        let import = |name: &str, files: &[(&str, &[u8])]| {
            let archive = temp.path().join(format!("{name}.zip"));
            let mut zip = ZipWriter::new(File::create(&archive).unwrap());
            for (path, bytes) in files {
                zip.start_file(*path, SimpleFileOptions::default()).unwrap();
                zip.write_all(bytes).unwrap();
            }
            zip.finish().unwrap();
            let preview = lgm_core::archive::preview_archive(&archive).unwrap();
            import_archive_inner(&paths, &database, &archive, &preview.sha256, name).unwrap()
        };
        let prepare = |order: &[String]| {
            let prepared = prepare_inner_with_progress(
                &paths,
                &database,
                "steam:1091500",
                order,
                |_, _, _| panic!("loadout change must not hash the game baseline"),
            )
            .unwrap();
            assert!(!prepared.baseline_created);
            let stored = database
                .generation(&prepared.generation_id)
                .unwrap()
                .unwrap();
            ProjectionGeneration::read_verified(
                Path::new(&stored.manifest_path),
                &stored.manifest_hash,
            )
            .unwrap()
        };
        let first = import(
            "first",
            &[
                ("mods/first/info.json", br#"{"name":"first","version":"1"}"#),
                ("mods/first/archives/payload.archive", b"version one"),
            ],
        );
        let original = prepare(&[]);
        let runtime = "1".repeat(64);
        let original_identity = BuildIdentity::capture(&original, &runtime).unwrap();
        let output = temp.path().join("compiled");
        fs::create_dir_all(output.join("r6/cache/modded")).unwrap();
        fs::write(
            output.join("r6/cache/modded/mods.json"),
            br#"{"mods":["first"]}"#,
        )
        .unwrap();
        let cache =
            publish_artifacts(&output, &paths.store_dir, &original_identity, &original).unwrap();
        let assert_changed = |generation: &ProjectionGeneration| {
            let identity = BuildIdentity::capture(generation, &runtime).unwrap();
            assert_ne!(identity.key().unwrap(), original_identity.key().unwrap());
            assert!(validate_artifacts(&cache, &identity).is_err());
            validate_artifacts(&cache, &original_identity).unwrap();
            assert_eq!(generation.baseline_id, original.baseline_id);
            assert_eq!(
                generation.baseline_identity_sha256,
                original.baseline_identity_sha256
            );
        };
        // An unrelated selected archive is part of the frozen build inputs.
        let unrelated = import(
            "unrelated",
            &[("archive/pc/mod/unrelated.archive", b"additional payload")],
        );
        assert_changed(&prepare(&[]));
        database.set_mod_enabled(&unrelated.id, false).unwrap();
        let restored = prepare(&[]);
        assert_eq!(
            BuildIdentity::capture(&restored, &runtime).unwrap(),
            original_identity
        );
        validate_artifacts(&cache, &original_identity).unwrap();

        database.set_mod_enabled(&first.id, false).unwrap();
        let disabled = prepare(&[]);
        assert!(lgm_core::redmod::order(&disabled).unwrap().is_empty());
        assert_changed(&disabled);
        database.set_mod_enabled(&first.id, true).unwrap();
        assert_eq!(
            BuildIdentity::capture(&prepare(&[]), &runtime).unwrap(),
            original_identity
        );

        let second = import(
            "second",
            &[(
                "mods/second/info.json",
                br#"{"name":"second","version":"1"}"#,
            )],
        );
        let two_mods = prepare(&[]);
        assert_changed(&two_mods);
        assert_eq!(
            lgm_core::redmod::order(&two_mods).unwrap(),
            ["first", "second"]
        );
        let reordered = prepare(&["second".into(), "first".into()]);
        assert_ne!(
            BuildIdentity::capture(&two_mods, &runtime).unwrap(),
            BuildIdentity::capture(&reordered, &runtime).unwrap()
        );
        database.set_mod_enabled(&second.id, false).unwrap();
        assert_eq!(
            BuildIdentity::capture(&prepare(&[]), &runtime).unwrap(),
            original_identity
        );

        import(
            "updated",
            &[
                ("mods/first/info.json", br#"{"name":"first","version":"2"}"#),
                ("mods/first/archives/payload.archive", b"version two"),
            ],
        );
        let updated = prepare(&[]);
        assert_changed(&updated);
        assert!(updated.entries.iter().any(|entry| entry.destination
            == "mods/first/archives/payload.archive"
            && fs::read(&entry.source).unwrap() == b"version two"));
        assert_eq!(fs::read(game.join("original.bin")).unwrap(), b"original");
    }

    fn recovery_fixture() -> (TempDir, AppPaths, Database, PathBuf, String) {
        let temp = TempDir::new().unwrap();
        let directory = |name: &str| {
            let path = temp.path().join(name);
            fs::create_dir(&path).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            path
        };
        let paths = AppPaths {
            runtime_dir: directory("runtime"),
            socket: temp.path().join("runtime/lgmd.sock"),
            data_dir: directory("data"),
            database: temp.path().join("data/lgmd.db"),
            store_dir: directory("store"),
            archives_dir: directory("archives"),
            staging_dir: directory("staging"),
            generations_dir: directory("generations"),
            baseline_dir: directory("baseline"),
            sessions_dir: directory("sessions"),
            outputs_dir: directory("outputs"),
            reservations_dir: directory("reservations"),
        };
        let game = directory("game");
        fs::write(game.join("original.bin"), b"original").unwrap();
        let database = Database::open(&paths.database).unwrap();
        database
            .store_discovery(Some(&GameInstallation {
                app_id: "1091500".into(),
                name: "fixture".into(),
                platform: "steam".into(),
                install_path: game.clone(),
                build_id: "42".into(),
                runtime: None,
                state: GameState::Found,
            }))
            .unwrap();
        let generation = prepare_inner(&paths, &database, "steam:1091500")
            .unwrap()
            .generation_id;
        (temp, paths, database, game, generation)
    }

    #[test]
    fn absent_projection_recovers_after_restart_and_quarantines_outputs() {
        let (_temp, paths, database, game, generation) = recovery_fixture();
        let output = paths.outputs_dir.join("interrupted");
        fs::create_dir(&output).unwrap();
        fs::write(output.join("settings.json"), b"unconfirmed state").unwrap();
        let directory = paths.sessions_dir.join("interrupted");
        fs::create_dir(&directory).unwrap();
        let policy = lgm_core::policy::WritePolicy {
            version: 4,
            game_build: "42".into(),
            baseline: "fixture".into(),
            mount_prefix: "".into(),
            inputs: vec![],
            rules: vec![lgm_core::policy::WriteRule {
                id: "fixture".into(),
                path: "settings.json".into(),
                subtree: false,
                extensions: vec![],
                category: "settings".into(),
                owner: "fixture".into(),
                compatibility: "1".into(),
                operations: vec!["write".into()],
            }],
        };
        lgm_core::session_report::write_atomic(&directory.join("policy.json"), &policy).unwrap();
        database
            .create_session(
                "interrupted",
                "steam:1091500",
                &generation,
                "token",
                &game,
                &output,
            )
            .unwrap();
        database.mark_session_mounted("interrupted").unwrap();
        database
            .request_launch("interrupted", "launch-token")
            .unwrap();
        let reservations =
            lgmfs::reservation::ReservationStore::open(&paths.reservations_dir).unwrap();
        reservations
            .acquire("interrupted", "token", std::slice::from_ref(&game))
            .unwrap();
        drop(database);
        let database = Database::open(&paths.database).unwrap();
        let session = database.session("interrupted").unwrap().unwrap();
        assert!(!recover_absent_projection(&paths, &database, &session, true).unwrap());
        assert_eq!(reservations.list().unwrap().len(), 1);
        assert!(recover_absent_projection(&paths, &database, &session, false).unwrap());
        assert!(database.active_session("steam:1091500").unwrap().is_none());
        assert_eq!(
            database
                .latest_preparation("steam:1091500")
                .unwrap()
                .unwrap()
                .state,
            "prepared"
        );
        assert!(reservations.list().unwrap().is_empty());
        let state: lgm_core::state::StateSnapshot =
            serde_json::from_reader(File::open(directory.join("state.json")).unwrap()).unwrap();
        assert!(state.published_owners.is_empty());
        assert_eq!(state.files[0].category, "quarantined");
        assert_eq!(
            fs::read(output.join("settings.json")).unwrap(),
            b"unconfirmed state"
        );
        assert_eq!(fs::read(game.join("original.bin")).unwrap(), b"original");
        drop(database);
        let database = Database::open(&paths.database).unwrap();
        reconcile_gameplay(&paths, &database).unwrap();
        assert!(database.active_session("steam:1091500").unwrap().is_none());
    }

    #[test]
    fn interrupted_setup_is_recoverable_but_live_setup_is_not_retired() {
        let (_temp, paths, database, game, generation) = recovery_fixture();
        let output = paths.outputs_dir.join("setup");
        fs::create_dir(&output).unwrap();
        let session = database
            .create_session(
                "setup",
                "steam:1091500",
                &generation,
                "token",
                &game,
                &output,
            )
            .unwrap();
        assert!(!recover_absent_projection(&paths, &database, &session, false).unwrap());
        drop(database);
        let database = Database::open(&paths.database).unwrap();
        let session = database.session("setup").unwrap().unwrap();
        assert_eq!(session.state, "recovery_required");
        assert!(recover_absent_projection(&paths, &database, &session, false).unwrap());
        assert!(database.active_session("steam:1091500").unwrap().is_none());
    }

    #[test]
    fn existing_foreign_mount_is_never_retired_as_absent() {
        let (_temp, paths, database, _game, generation) = recovery_fixture();
        let output = paths.outputs_dir.join("foreign");
        fs::create_dir(&output).unwrap();
        // /proc is observed only; this test never attempts to unmount it.
        assert!(
            lgmfs::mountinfo::identity_for(Path::new("/proc"))
                .unwrap()
                .is_some()
        );
        let _session = database
            .create_session(
                "foreign",
                "steam:1091500",
                &generation,
                "not-proc",
                Path::new("/proc"),
                &output,
            )
            .unwrap();
        database.mark_session_mounted("foreign").unwrap();
        let session = database.session("foreign").unwrap().unwrap();
        assert!(!recover_absent_projection(&paths, &database, &session, false).unwrap());
        assert!(database.active_session("steam:1091500").unwrap().is_some());
        assert!(
            lgmfs::mountinfo::identity_for(Path::new("/proc"))
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn interrupted_draining_retires_pending_launch_without_promoting_output() {
        let (_temp, paths, database, game, generation) = recovery_fixture();
        let output = paths.outputs_dir.join("draining");
        fs::create_dir(&output).unwrap();
        let directory = paths.sessions_dir.join("draining");
        fs::create_dir(&directory).unwrap();
        database
            .create_session(
                "draining",
                "steam:1091500",
                &generation,
                "token",
                &game,
                &output,
            )
            .unwrap();
        database.mark_session_mounted("draining").unwrap();
        database.request_launch("draining", "launch-token").unwrap();
        database.mark_session_draining("draining").unwrap();
        let session = database.session("draining").unwrap().unwrap();
        assert!(recover_absent_projection(&paths, &database, &session, false).unwrap());
        assert_eq!(
            database.launch_record("draining").unwrap().unwrap().1,
            "ambiguous"
        );
        assert!(database.active_session("steam:1091500").unwrap().is_none());
        assert!(directory.join("output.json").is_file());
    }

    #[test]
    fn settings_survive_database_restart_and_unrelated_loadout_changes() {
        let (temp, paths, database, game, _) = recovery_fixture();
        let import = |database: &Database, name: &str, destination: &str| {
            use std::io::Write;
            let archive = temp.path().join(format!("{name}.zip"));
            let mut zip = ZipWriter::new(File::create(&archive).unwrap());
            zip.start_file(destination, SimpleFileOptions::default())
                .unwrap();
            zip.write_all(b"immutable fixture payload").unwrap();
            zip.finish().unwrap();
            let preview = lgm_core::archive::preview_archive(&archive).unwrap();
            import_archive_inner(&paths, database, &archive, &preview.sha256, name).unwrap()
        };
        let cet = import(
            &database,
            "CET fixture",
            "bin/x64/plugins/cyber_engine_tweaks.asi",
        );
        let prepared = prepare_inner(&paths, &database, "steam:1091500").unwrap();
        assert!(!prepared.baseline_created);
        let stored = database
            .generation(&prepared.generation_id)
            .unwrap()
            .unwrap();
        let generation = lgm_core::projection::ProjectionGeneration::read_verified(
            Path::new(&stored.manifest_path),
            &stored.manifest_hash,
        )
        .unwrap();
        let policy = lgm_core::policy::WritePolicy::cp77(&generation, Path::new(""));
        let output = paths.outputs_dir.join("healthy");
        let layout = Path::new("bin/x64/plugins/cyber_engine_tweaks/layout.ini");
        fs::create_dir_all(output.join(layout).parent().unwrap()).unwrap();
        fs::write(output.join(layout), b"[Window][CET]\nPos=123,456\n").unwrap();
        let session_dir = paths.sessions_dir.join("healthy");
        fs::create_dir(&session_dir).unwrap();
        // Existing users have policy-4 snapshots. A disposable-only policy-5
        // update must preserve both status compatibility and real replay.
        let mut retained_policy = policy.clone();
        retained_policy.version = 4;
        lgm_core::state::seal(
            &output,
            &session_dir.join("state.json"),
            &retained_policy,
            &std::collections::BTreeSet::from([cet.id.clone()]),
            true,
        )
        .unwrap();
        database
            .create_session(
                "healthy",
                "steam:1091500",
                &prepared.generation_id,
                "token",
                &generation.base_root,
                &output,
            )
            .unwrap();
        database.mark_session_mounted("healthy").unwrap();
        database.mark_session_unmounted("healthy").unwrap();
        drop(database);
        let database = Database::open(&paths.database).unwrap();
        assert_eq!(
            settings_status_inner(&paths, &database, "steam:1091500")
                .unwrap()
                .decisions[0]
                .state,
            "compatible"
        );
        import(&database, "unrelated", "archive/pc/mod/unrelated.archive");
        let changed = prepare_inner(&paths, &database, "steam:1091500").unwrap();
        assert!(!changed.baseline_created);
        assert_ne!(changed.generation_id, prepared.generation_id);
        let stored = database
            .generation(&changed.generation_id)
            .unwrap()
            .unwrap();
        let changed_generation = lgm_core::projection::ProjectionGeneration::read_verified(
            Path::new(&stored.manifest_path),
            &stored.manifest_hash,
        )
        .unwrap();
        let changed_policy =
            lgm_core::policy::WritePolicy::cp77(&changed_generation, Path::new(""));
        assert_eq!(
            settings_status_inner(&paths, &database, "steam:1091500")
                .unwrap()
                .decisions[0]
                .state,
            "compatible"
        );
        let replay = temp.path().join("replay");
        assert_eq!(
            lgm_core::state::replay(
                &output,
                &session_dir.join("state.json"),
                &replay,
                &changed_policy,
                &mut Default::default()
            )
            .unwrap(),
            1
        );
        assert_eq!(
            fs::read(replay.join(layout)).unwrap(),
            b"[Window][CET]\nPos=123,456\n"
        );
        database.set_mod_enabled(&cet.id, false).unwrap();
        prepare_inner(&paths, &database, "steam:1091500").unwrap();
        assert_eq!(
            settings_status_inner(&paths, &database, "steam:1091500")
                .unwrap()
                .decisions[0]
                .state,
            "disabled"
        );
        database.set_mod_enabled(&cet.id, true).unwrap();
        prepare_inner(&paths, &database, "steam:1091500").unwrap();
        assert_eq!(
            settings_status_inner(&paths, &database, "steam:1091500")
                .unwrap()
                .decisions[0]
                .state,
            "compatible"
        );
        assert!(output.join(layout).is_file());
        // A Steam build change invalidates the old launch plan and settings;
        // only this tiny disposable game is rescanned, never the real install.
        let updated_game = GameInstallation {
            app_id: "1091500".into(),
            name: "fixture".into(),
            platform: "steam".into(),
            install_path: game.clone(),
            build_id: "43".into(),
            runtime: None,
            state: GameState::Found,
        };
        assert!(
            verify_generation_against(
                &paths,
                &database,
                &changed.generation_id,
                "steam:1091500",
                &updated_game
            )
            .is_err()
        );
        database.store_discovery(Some(&updated_game)).unwrap();
        fs::write(game.join("original.bin"), b"updated game").unwrap();
        let updated = prepare_inner(&paths, &database, "steam:1091500").unwrap();
        assert!(updated.baseline_created);
        assert!(
            !prepare_inner(&paths, &database, "steam:1091500")
                .unwrap()
                .baseline_created
        );
        assert_eq!(
            settings_status_inner(&paths, &database, "steam:1091500")
                .unwrap()
                .decisions[0]
                .state,
            "incompatible"
        );
        database.reset_settings("steam:1091500", &cet.id).unwrap();
        assert!(
            settings_status_inner(&paths, &database, "steam:1091500")
                .unwrap()
                .decisions
                .is_empty()
        );
        // Reset is a selection decision; captured evidence is not deleted.
        assert!(output.join(layout).is_file());
        assert_eq!(
            fs::read(game.join("original.bin")).unwrap(),
            b"updated game"
        );
    }

    #[test]
    fn imports_into_store_and_registry_without_touching_game() {
        let temp = TempDir::new().unwrap();
        let data_dir = temp.path().join("data");
        let runtime_dir = temp.path().join("runtime");
        let store_dir = data_dir.join("store");
        let archives_dir = data_dir.join("archives");
        let staging_dir = data_dir.join("staging");
        let generations_dir = data_dir.join("generations");
        let baseline_dir = data_dir.join("baseline");
        let sessions_dir = data_dir.join("sessions");
        let outputs_dir = data_dir.join("outputs");
        let reservations_dir = runtime_dir.join("reservations");
        for directory in [
            &data_dir,
            &runtime_dir,
            &store_dir,
            &archives_dir,
            &staging_dir,
            &generations_dir,
            &baseline_dir,
            &sessions_dir,
            &outputs_dir,
            &reservations_dir,
        ] {
            fs::create_dir(directory).unwrap();
        }
        let paths = AppPaths {
            socket: runtime_dir.join("lgmd.sock"),
            database: data_dir.join("lgmd.db"),
            runtime_dir,
            data_dir,
            store_dir,
            archives_dir,
            staging_dir,
            generations_dir,
            baseline_dir,
            sessions_dir,
            outputs_dir,
            reservations_dir,
        };
        let database = Database::open(&paths.database).unwrap();
        let game_path = temp.path().join("game");
        fs::create_dir(&game_path).unwrap();
        fs::write(game_path.join("base.bin"), b"original game content").unwrap();
        database
            .store_discovery(Some(&GameInstallation {
                app_id: "1091500".into(),
                name: "Cyberpunk 2077".into(),
                platform: "steam".into(),
                install_path: game_path.clone(),
                build_id: "42".into(),
                runtime: Some("Proton Test".into()),
                state: GameState::Found,
            }))
            .unwrap();
        let archive_path = temp.path().join("fixture.zip");
        let mut writer = ZipWriter::new(File::create(&archive_path).unwrap());
        writer
            .start_file(
                "wrapper/archive/pc/mod/fixture.archive",
                SimpleFileOptions::default(),
            )
            .unwrap();
        writer.write_all(b"fixture mod").unwrap();
        writer.finish().unwrap();
        let preview = lgm_core::archive::preview_archive(&archive_path).unwrap();

        let imported = import_archive_inner(
            &paths,
            &database,
            &archive_path,
            &preview.sha256,
            "Fixture Mod",
        )
        .unwrap();
        assert_eq!(imported.file_count, 1);
        let stored = database.list_mods("steam:1091500").unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].name, "Fixture Mod");
        let details = database.get_mod(&imported.id).unwrap().unwrap();
        let source = details.source.unwrap();
        assert_eq!(source.kind, "manual");
        assert_eq!(source.original_filename, "fixture.zip");
        assert_eq!(source.original_path, archive_path.to_string_lossy());
        assert_eq!(source.archive_size, archive_path.metadata().unwrap().len());
        // Exact bytes are idempotent, independent of archive filename, display
        // name, or enabled state. No extracted copy or settings reset is made.
        let renamed_archive = temp.path().join("renamed-copy.zip");
        fs::copy(&archive_path, &renamed_archive).unwrap();
        database.rename_mod(&imported.id, "My custom name").unwrap();
        database.set_mod_enabled(&imported.id, false).unwrap();
        let duplicate = import_archive_inner(
            &paths,
            &database,
            &renamed_archive,
            &preview.sha256,
            "Do not rename me",
        )
        .unwrap();
        assert_eq!(duplicate.id, imported.id);
        assert_eq!(duplicate.name, "My custom name");
        assert!(!duplicate.enabled);
        assert_eq!(database.list_mods("steam:1091500").unwrap().len(), 1);
        assert_eq!(fs::read_dir(&paths.store_dir).unwrap().count(), 1);
        assert_eq!(fs::read_dir(&paths.staging_dir).unwrap().count(), 0);
        // A caller-provided hash alone cannot make changed input count as a duplicate.
        OpenOptions::new()
            .append(true)
            .open(&renamed_archive)
            .unwrap()
            .write_all(b"changed")
            .unwrap();
        assert!(
            import_archive_inner(
                &paths,
                &database,
                &renamed_archive,
                &preview.sha256,
                "Changed"
            )
            .is_err()
        );
        database.rename_mod(&imported.id, "Fixture Mod").unwrap();
        database.set_mod_enabled(&imported.id, true).unwrap();
        assert!(
            paths
                .store_dir
                .join(&imported.id)
                .join(&imported.version_id)
                .join("archive/pc/mod/fixture.archive")
                .is_file()
        );

        let prepared = prepare_inner(&paths, &database, "steam:1091500").unwrap();
        assert!(prepared.baseline_created);
        assert_eq!(prepared.baseline_file_count, 1);
        assert_eq!(prepared.entry_count, 1);
        assert!(Path::new(&prepared.manifest_path).is_file());
        import_archive_inner(
            &paths,
            &database,
            &archive_path,
            &preview.sha256,
            "Duplicate",
        )
        .unwrap();
        assert_eq!(
            database
                .latest_preparation("steam:1091500")
                .unwrap()
                .unwrap()
                .generation_id,
            prepared.generation_id
        );
        let session_output = paths.outputs_dir.join("fixture-session");
        fs::create_dir(&session_output).unwrap();
        database
            .create_session(
                "fixture-session",
                "steam:1091500",
                &prepared.generation_id,
                "fixture-token",
                &game_path,
                &session_output,
            )
            .unwrap();
        database
            .set_session_worker("fixture-session", 1234)
            .unwrap();
        let mounted = database.mark_session_mounted("fixture-session").unwrap();
        assert_eq!(mounted.state, "mounted");
        assert_eq!(mounted.worker_pid, Some(1234));
        assert!(prepare_inner(&paths, &database, "steam:1091500").is_err());
        database
            .request_launch("fixture-session", "launch-token")
            .unwrap();
        assert_eq!(
            database.claim_launch("fixture-session").unwrap(),
            "launch-token"
        );
        assert!(database.claim_launch("fixture-session").is_err());
        let reopened = Database::open(&paths.database).unwrap();
        assert_eq!(
            reopened
                .launch_record("fixture-session")
                .unwrap()
                .unwrap()
                .1,
            "claimed"
        );
        assert_eq!(
            database
                .active_session("steam:1091500")
                .unwrap()
                .unwrap()
                .id,
            "fixture-session"
        );
        database.mark_session_draining("fixture-session").unwrap();
        assert_eq!(
            database
                .mark_session_unmounted("fixture-session")
                .unwrap()
                .state,
            "unmounted"
        );
        assert_eq!(
            fs::read(game_path.join("base.bin")).unwrap(),
            b"original game content"
        );
        let fixture_discovery = GameInstallation {
            app_id: "1091500".into(),
            name: "Cyberpunk 2077".into(),
            platform: "steam".into(),
            install_path: game_path.clone(),
            build_id: "42".into(),
            runtime: Some("Proton Test".into()),
            state: GameState::Found,
        };
        let (verified_entries, checks) = verify_generation_against(
            &paths,
            &database,
            &prepared.generation_id,
            "steam:1091500",
            &fixture_discovery,
        )
        .unwrap();
        assert_eq!(verified_entries, 1);
        assert_eq!(checks.len(), 5);

        database.set_mod_enabled(&imported.id, false).unwrap();
        let prepared_again = prepare_inner(&paths, &database, "steam:1091500").unwrap();
        assert!(!prepared_again.baseline_created);
        assert_eq!(prepared_again.baseline_id, prepared.baseline_id);
        assert_eq!(prepared_again.entry_count, 0);
        let stored = database.latest_baseline("steam:1091500").unwrap().unwrap();
        let mut stale =
            lgm_core::baseline::ObservedBaseline::read(Path::new(&stored.manifest_path)).unwrap();
        stale.root_inode = stale.root_inode.wrapping_add(1);
        stale
            .write_atomic(Path::new(&stored.manifest_path))
            .unwrap();
        let refreshed = prepare_inner(&paths, &database, "steam:1091500").unwrap();
        assert!(refreshed.baseline_created);
        assert_ne!(refreshed.baseline_id, prepared.baseline_id);
        assert!(
            paths
                .archives_dir
                .join(format!("{}.zip", preview.sha256))
                .is_file()
        );
        assert!(
            !temp
                .path()
                .join("game/archive/pc/mod/fixture.archive")
                .exists()
        );
    }
}
