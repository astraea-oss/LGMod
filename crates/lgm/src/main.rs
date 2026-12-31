use std::{
    ffi::OsString,
    io::{self, Write},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use lgm_core::{game_id::GameId, paths::AppPaths};
use lgm_proto::{
    API_VERSION,
    daemon::{
        ActivateRequest, CancelOperationRequest, ClaimLaunchRequest, CompleteRedmodBuildRequest,
        DeactivateRequest, GetModRequest, GetOperationRequest, ImportArchiveRequest,
        ListConflictsRequest, ListGamesRequest, ListModsRequest, PingRequest,
        PreparationStatusRequest, PreviewArchiveRequest, RemoveModRequest, RenameModRequest,
        SessionRequest, SetConflictWinnerRequest, SetModEnabledRequest, StartPrepareRequest,
        StatusRequest, VerifyGenerationRequest, lgmd_client::LgmdClient,
    },
};

mod account;
mod curseforge;
mod instances;
mod java;
mod launch;
mod operations;

#[derive(Parser)]
#[command(name = "lgm", about = "LGMod command-line client")]
struct Arguments {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Start lgmd on demand and verify API compatibility.
    Ping,
    /// Show daemon runtime status.
    Status,
    /// Refresh Steam discovery and list registered games.
    Games,
    /// Read Prism and CurseForge instance metadata without changes or launches.
    PrismInstances {
        #[arg(long)]
        instances_dir: Option<PathBuf>,
    },
    /// Create, configure or delete Minecraft instances.
    Instances {
        #[command(subcommand)]
        command: instances::InstanceCommand,
    },
    /// Inspect/manage one Minecraft instance; prints the shared workspace JSON.
    Minecraft {
        /// Instance ID such as minecraft:<id>, prism:<folder> or curseforge:<folder>. A bare folder name means Prism.
        instance: String,
        #[arg(default_value="inspect",value_parser=["inspect","identify_sources","refresh_sources","refresh_versions","import","enable","enable_all","remove","save_configuration","apply_configuration","delete_configuration","prepare","launch","recover","set_launcher","add_download","skip_download"])]
        action: String,
        #[arg(long)]
        instances_dir: Option<PathBuf>,
        #[arg(long)]
        path: Option<PathBuf>,
        #[arg(long)]
        mod_id: Option<String>,
        #[arg(long,default_value="true",action=clap::ArgAction::Set)]
        enabled: bool,
        /// With set_launcher: direct, prism, or empty to let LGMod decide.
        #[arg(long)]
        name: Option<String>,
        #[arg(long,default_value="mods",value_parser=["mods","resourcepacks","shaderpacks"])]
        kind: String,
        /// Explicitly allow reviewed version warnings (or acknowledge a closed game for recovery).
        #[arg(long)]
        override_warnings: bool,
        /// With launch: the account to play with, instead of the default one.
        #[arg(long)]
        account: Option<String>,
        /// With launch: play without contacting Microsoft, with an account that was checked before.
        #[arg(long)]
        offline: bool,
    },
    /// Manage the Microsoft accounts Minecraft starts with.
    Account {
        #[command(subcommand)]
        command: account::AccountCommand,
    },
    /// Manage the API key that lets LGMod look up the files of CurseForge modpacks.
    CurseforgeKey {
        #[command(subcommand)]
        command: curseforge::KeyCommand,
    },
    /// List, download and check Java runtimes for Minecraft.
    Java {
        #[command(subcommand)]
        command: java::JavaCommand,
    },
    /// Check whether the REDmod DLC tool is installed; never run deployment.
    RedmodStatus,
    /// Inspect an archive and show its mapped Cyberpunk destinations.
    Preview { archive: PathBuf },
    /// Import a ZIP, 7z or RAR archive into LGMod's private store.
    Import {
        archive: PathBuf,
        #[arg(long)]
        name: Option<String>,
        /// Add the archive as the new active version of this installed mod ID.
        #[arg(long, value_name = "MOD_ID", conflicts_with = "name")]
        update: Option<String>,
    },
    /// List registered Cyberpunk mods.
    Mods,
    /// Show an imported mod and every mapped destination.
    Info { mod_id: String },
    /// Identify a cached archive on Nexus by MD5 (sends its hash, not its contents).
    Identify {
        mod_id: String,
        #[arg(long)]
        refresh: bool,
        /// Confirm one of the returned matching Nexus file IDs, without a lookup.
        #[arg(long)]
        file_id: Option<u64>,
    },
    /// Identify all installed mod archives in one durable, cancellable operation.
    IdentifyAll {
        #[arg(long)]
        refresh: bool,
    },
    /// Check identified Nexus mods for newer files in their update groups.
    CheckUpdates {
        /// Bypass the one-hour cache (results less than one minute old are reused).
        #[arg(long)]
        refresh: bool,
    },
    /// Rename an imported mod.
    Rename { mod_id: String, name: String },
    /// Remove a mod from the active registry while retaining cached content.
    Remove { mod_id: String },
    /// Enable an imported mod by ID.
    Enable { mod_id: String },
    /// Disable an imported mod by ID.
    Disable { mod_id: String },
    /// Show destinations supplied by more than one enabled mod.
    Conflicts,
    /// Select which mod supplies an overlapping destination.
    Winner { destination: String, mod_id: String },
    /// Verify the observed game baseline and freeze the enabled mod set.
    Prepare {
        /// REDmod folder names, in deployment order; omitted preserves/defaults.
        #[arg(long, value_delimiter = ',')]
        redmod_order: Vec<String>,
    },
    /// Inspect a detached long-running operation.
    Operation { operation_id: String },
    /// Request cancellation of a long-running operation.
    Cancel { operation_id: String },
    /// Verify a prepared generation before activation.
    Verify { generation_id: Option<String> },
    /// Mount the prepared mod projection without launching the game.
    Activate,
    /// Identity-check and unmount the active mod projection.
    Deactivate,
    /// Show the active projection session, if any.
    Session,
    /// Print the current/last retained diagnostic report, optionally export JSON.
    Report {
        #[arg(long)]
        export: Option<PathBuf>,
    },
    /// Show persistent-state compatibility decisions.
    Settings,
    /// Explicitly use defaults for an owner while retaining prior revisions.
    ResetSettings { owner: String },
    /// Activate the gameplay projection and ask Steam to start Cyberpunk.
    Launch {
        /// Validate REDmod deployment and cleanup without starting the game.
        #[arg(long)]
        deployment_only: bool,
        #[arg(long)]
        diagnostics: bool,
    },
    /// Steam launch-options wrapper; use: lgm steam-hook -- %command%.
    SteamHook {
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<OsString>,
    },
}

/// Folder names cannot contain a colon, so a namespace is never ambiguous.
fn minecraft_id(value: &str) -> Result<GameId> {
    if value.contains(':') {
        value.parse()
    } else {
        GameId::prism(value)
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let arguments = Arguments::parse();
    // Discovery is deliberately pre-daemon during the identity migration:
    // this read-only probe must not create state or mutate the Steam registry.
    if let Command::PrismInstances { instances_dir } = &arguments.command {
        let directory = instances_dir
            .clone()
            .map(Ok)
            .unwrap_or_else(lgm_core::prism::default_instances_directory)?;
        let discovery = lgm_core::minecraft_instance::discover_external(&directory)?;
        println!(
            "Minecraft instances: {}",
            discovery.instances_directory.display()
        );
        for instance in &discovery.instances {
            let owner = instance.origin().owner();
            let version = instance
                .loader
                .as_ref()
                .map(|loader| format!(" {}", loader.version))
                .unwrap_or_default();
            println!(
                "{} — {} ({owner})\n  Minecraft {} · {}{version}\n  game: {}",
                instance.game_id,
                instance.name,
                instance.minecraft_version,
                instance.loader_label(),
                instance
                    .game_directory
                    .as_ref()
                    .map(|path| path.display().to_string())
                    .unwrap_or_else(|| format!("not created by {owner} yet"))
            );
            for warning in &instance.warnings {
                println!("  review: {warning}");
            }
        }
        for issue in &discovery.issues {
            println!("Needs review: {} — {}", issue.instance_id, issue.detail);
        }
        println!(
            "{} instance(s), {} issue(s). Use lgm minecraft <instance-id> to inspect an instance loadout.",
            discovery.instances.len(),
            discovery.issues.len()
        );
        return Ok(());
    }
    let paths = AppPaths::discover()?;
    let mut client = connect_or_start(&paths).await?;
    let handshake = client
        .ping(PingRequest {
            client_api_version: API_VERSION,
            client_name: "lgm".into(),
        })
        .await?
        .into_inner();
    if !handshake.compatible {
        bail!(
            "LGMod service API {} is incompatible with client API {}; restart the idle testing service",
            handshake.api_version,
            API_VERSION
        );
    }
    match arguments.command {
        Command::Instances { command } => instances::run(&mut client, command).await?,
        Command::Minecraft {
            instance,
            action,
            instances_dir,
            path,
            mod_id,
            enabled,
            name,
            kind,
            override_warnings,
            account,
            offline,
        } => {
            let id = minecraft_id(&instance)?;
            let instances_directory = instances_dir
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            if action == "launch"
                && launch::is_direct(&mut client, &id, &instances_directory).await?
            {
                return launch::run(&mut client, id, instances_directory, account, offline).await;
            }
            let result = client
                .minecraft_workspace(lgm_proto::daemon::MinecraftWorkspaceRequest {
                    game_id: id.to_string(),
                    instances_directory,
                    action,
                    path: path.map(|p| p.display().to_string()).unwrap_or_default(),
                    mod_id: mod_id.unwrap_or_default(),
                    enabled,
                    name: name.unwrap_or_default(),
                    payload_kind: kind,
                    override_warnings,
                })
                .await?
                .into_inner();
            println!("{}", result.workspace_json);
        }
        Command::Account { command } => account::run(&mut client, command).await?,
        Command::CurseforgeKey { command } => curseforge::run(&mut client, command).await?,
        Command::Java { command } => java::run(&mut client, command).await?,
        Command::PrismInstances { .. } => unreachable!("handled before daemon connection"),
        Command::Ping => {
            let reply = client
                .ping(PingRequest {
                    client_api_version: API_VERSION,
                    client_name: "lgm".into(),
                })
                .await?
                .into_inner();
            if !reply.compatible {
                bail!(
                    "daemon API {} is incompatible with client API {}",
                    reply.api_version,
                    API_VERSION
                );
            }
            println!("lgmd {} (API {})", reply.daemon_version, reply.api_version);
        }
        Command::Status => {
            let reply = client.get_status(StatusRequest {}).await?.into_inner();
            println!(
                "{}\nsocket: {}\ndatabase: {}",
                reply.state, reply.socket_path, reply.database_path
            );
        }
        Command::Games => {
            let reply = client
                .list_games(ListGamesRequest { refresh: true })
                .await?
                .into_inner();
            if reply.games.is_empty() {
                println!("No supported games found.");
            }
            for game in reply.games {
                println!(
                    "{}\n  state: {}\n  build: {}\n  runtime: {}\n  path: {}",
                    game.name,
                    game.state,
                    game.build_id,
                    if game.runtime.is_empty() {
                        "unknown"
                    } else {
                        &game.runtime
                    },
                    game.install_path
                );
            }
        }
        Command::RedmodStatus => {
            let game = lgm_core::steam::discover_cyberpunk()?
                .context("Cyberpunk installation not found")?;
            match lgm_core::redmod::tool_path(&game.install_path)? {
                Some(path) => println!("REDmod tool installed: {}", path.display()),
                None => println!("REDmod tool missing: install the free REDmod DLC through Steam."),
            }
            println!(
                "REDmod inputs deploy through Steam's selected runtime before gameplay. Real REDmod acceptance is still pending; ordinary framework/archive mods do not need deployment."
            );
        }
        Command::Preview { archive } => {
            let preview = client
                .preview_archive(PreviewArchiveRequest {
                    game_id: lgm_core::game_id::CYBERPUNK_GAME_ID.into(),
                    path: archive.display().to_string(),
                })
                .await?
                .into_inner();
            print_preview(&preview);
        }
        Command::Import {
            archive,
            name,
            update,
        } => {
            let preview = client
                .preview_archive(PreviewArchiveRequest {
                    game_id: lgm_core::game_id::CYBERPUNK_GAME_ID.into(),
                    path: archive.display().to_string(),
                })
                .await?
                .into_inner();
            print_preview(&preview);
            if !preview.can_import {
                bail!("archive has no supported Cyberpunk mod files");
            }
            let operation = client
                .start_import(ImportArchiveRequest {
                    mappings: Vec::new(),
                    path: preview.archive_path,
                    expected_sha256: preview.sha256,
                    name: name.unwrap_or(preview.suggested_name),
                    game_app_id: lgm_core::game_id::CYBERPUNK_GAME_ID.into(),
                    update_mod_id: update.unwrap_or_default(),
                })
                .await?
                .into_inner();
            let operation_id = operation.id;
            println!("Import operation: {operation_id}");
            let mut updates = client
                .watch_operation(GetOperationRequest {
                    operation_id: operation_id.clone(),
                })
                .await?
                .into_inner();
            let operation = loop {
                let current = tokio::select! {
                    update = updates.message() => update?.context("operation stream ended early")?,
                    _ = tokio::signal::ctrl_c() => {
                        client.cancel_operation(CancelOperationRequest {
                            operation_id: operation_id.clone(),
                        }).await?;
                        println!("\nCancellation requested; operation {operation_id} remains queryable.");
                        return Ok(());
                    }
                };
                let percent = current
                    .completed_units
                    .saturating_mul(100)
                    .checked_div(current.total_units)
                    .unwrap_or(0);
                print!("\r{percent:3}%  {:<70}", current.message);
                io::stdout().flush()?;
                if current.state != "queued" && current.state != "running" {
                    break current;
                }
            };
            println!();
            if operation.state != "succeeded" {
                bail!("import {}: {}", operation.state, operation.error);
            }
            let imported = client
                .get_mod(GetModRequest {
                    mod_id: operation.result_id,
                })
                .await?
                .into_inner()
                .r#mod
                .context("daemon returned no imported mod")?;
            println!("Imported {} ({} files)", imported.name, imported.file_count);
        }
        Command::Mods => {
            let mods = client
                .list_mods(ListModsRequest {
                    game_app_id: lgm_core::game_id::CYBERPUNK_GAME_ID.into(),
                })
                .await?
                .into_inner()
                .mods;
            if mods.is_empty() {
                println!("No mods imported.");
            }
            for item in mods {
                println!(
                    "{}\n  id: {}\n  enabled: {}\n  files: {}\n  archive: {}",
                    item.name, item.id, item.enabled, item.file_count, item.archive_hash
                );
            }
        }
        Command::Info { mod_id } => {
            let details = client.get_mod(GetModRequest { mod_id }).await?.into_inner();
            let item = details.r#mod.context("daemon returned no mod")?;
            if let Some(update) = &item.nexus_update {
                println!(
                    "  Nexus update: {} (checked {})\n  {}",
                    update.state, update.checked_at, update.reason
                );
                if let Some(latest) = &update.latest {
                    println!(
                        "  {} → {}\n  https://www.nexusmods.com/cyberpunk2077/mods/{}?tab=files&file_id={}",
                        update.installed_version,
                        latest.version,
                        update.nexus_mod_id,
                        latest.file_id
                    );
                }
            }
            println!(
                "{}\n  id: {}\n  enabled: {}\n  version: {}\n  archive: {}\n  files:",
                item.name, item.id, item.enabled, item.version_id, item.archive_hash
            );
            if let Some(source) = details.source {
                println!(
                    "  source: {} ({} bytes)\n  imported at: {}",
                    source.original_path, source.archive_size, source.imported_at
                );
            } else {
                println!("  source: unavailable (legacy import)");
            }
            if let Some(source) = details.nexus {
                print_nexus_source(&source);
            }
            for file in details.files {
                println!(
                    "    {} -> {} [{}; {} bytes; {}]",
                    file.source_path, file.destination, file.kind, file.size, file.content_sha256
                );
            }
        }
        Command::Identify {
            mod_id,
            refresh,
            file_id,
        } => {
            let source = if let Some(file_id) = file_id {
                client
                    .select_mod_source(lgm_proto::daemon::SelectModSourceRequest {
                        mod_id,
                        file_id,
                    })
                    .await?
                    .into_inner()
            } else {
                client
                    .identify_mod_source(lgm_proto::daemon::IdentifyModSourceRequest {
                        mod_id,
                        refresh,
                    })
                    .await?
                    .into_inner()
            };
            print_nexus_source(&source);
        }
        Command::IdentifyAll { refresh } => {
            let operation = client
                .start_identify_sources(lgm_proto::daemon::IdentifySourcesRequest {
                    game_app_id: lgm_core::game_id::CYBERPUNK_GAME_ID.into(),
                    refresh,
                })
                .await?
                .into_inner();
            println!("Nexus identification operation: {}", operation.id);
            let mut stream = client
                .watch_operation(GetOperationRequest {
                    operation_id: operation.id,
                })
                .await?
                .into_inner();
            while let Some(operation) = stream.message().await? {
                println!(
                    "{} / {}: {}",
                    operation.completed_units, operation.total_units, operation.message
                );
                if operation.state == "failed" {
                    bail!("{}", operation.error);
                }
            }
        }
        Command::CheckUpdates { refresh } => {
            let operation = client
                .start_check_nexus_updates(lgm_proto::daemon::CheckNexusUpdatesRequest {
                    game_app_id: lgm_core::game_id::CYBERPUNK_GAME_ID.into(),
                    refresh,
                })
                .await?
                .into_inner();
            println!("Nexus update operation: {}", operation.id);
            let mut stream = client
                .watch_operation(GetOperationRequest {
                    operation_id: operation.id,
                })
                .await?
                .into_inner();
            while let Some(operation) = stream.message().await? {
                println!(
                    "{} / {}: {}",
                    operation.completed_units, operation.total_units, operation.message
                );
                if operation.state == "failed" {
                    bail!("{}", operation.error);
                }
            }
        }
        Command::Rename { mod_id, name } => {
            let item = client
                .rename_mod(RenameModRequest { mod_id, name })
                .await?
                .into_inner();
            println!("Renamed mod to {}", item.name);
        }
        Command::Remove { mod_id } => {
            let item = client
                .remove_mod(RemoveModRequest { mod_id })
                .await?
                .into_inner();
            println!(
                "Removed {} from the registry; cached content remains available for recovery/GC.",
                item.name
            );
        }
        Command::Enable { mod_id } => {
            let updated = client
                .set_mod_enabled(SetModEnabledRequest {
                    mod_id,
                    enabled: true,
                })
                .await?
                .into_inner()
                .r#mod
                .context("daemon returned no updated mod")?;
            println!("{} is now enabled", updated.name);
        }
        Command::Disable { mod_id } => {
            let updated = client
                .set_mod_enabled(SetModEnabledRequest {
                    mod_id,
                    enabled: false,
                })
                .await?
                .into_inner()
                .r#mod
                .context("daemon returned no updated mod")?;
            println!("{} is now disabled", updated.name);
        }
        Command::Conflicts => {
            let conflicts = client
                .list_conflicts(ListConflictsRequest {
                    game_app_id: lgm_core::game_id::CYBERPUNK_GAME_ID.into(),
                })
                .await?
                .into_inner()
                .conflicts;
            if conflicts.is_empty() {
                println!("No enabled mods overlap.");
            }
            for conflict in conflicts {
                println!("{}", conflict.destination);
                for provider in conflict.providers {
                    let marker = if provider.mod_id == conflict.winner_mod_id {
                        "winner"
                    } else {
                        "overridden"
                    };
                    println!("  {marker}: {} ({})", provider.mod_name, provider.mod_id);
                }
            }
        }
        Command::Winner {
            destination,
            mod_id,
        } => {
            let conflict = client
                .set_conflict_winner(SetConflictWinnerRequest {
                    game_app_id: lgm_core::game_id::CYBERPUNK_GAME_ID.into(),
                    destination,
                    winner_mod_id: mod_id,
                })
                .await?
                .into_inner()
                .conflict
                .context("daemon returned no updated conflict")?;
            let winner = conflict
                .providers
                .iter()
                .find(|provider| provider.mod_id == conflict.winner_mod_id)
                .map(|provider| provider.mod_name.as_str())
                .unwrap_or("unknown mod");
            println!("{} now comes from {winner}", conflict.destination);
        }
        Command::Prepare { redmod_order } => {
            let operation = client
                .start_prepare(StartPrepareRequest {
                    game_app_id: lgm_core::game_id::CYBERPUNK_GAME_ID.into(),
                    redmod_order,
                })
                .await?
                .into_inner();
            println!("Preparation operation: {}", operation.id);
            let mut updates = client
                .watch_operation(GetOperationRequest {
                    operation_id: operation.id.clone(),
                })
                .await?
                .into_inner();
            let operation = loop {
                let current = tokio::select! {
                    update = updates.message() => update?.context("operation stream ended early")?,
                    _ = tokio::signal::ctrl_c() => {
                        client.cancel_operation(CancelOperationRequest {
                            operation_id: operation.id.clone(),
                        }).await?;
                        println!("\nCancellation requested; operation {} remains queryable.", operation.id);
                        return Ok(());
                    }
                };
                let percent = current
                    .completed_units
                    .saturating_mul(100)
                    .checked_div(current.total_units)
                    .unwrap_or(0);
                print!("\r{percent:3}%  {:<70}", current.message);
                io::stdout().flush()?;
                if current.state != "queued" && current.state != "running" {
                    break current;
                }
            };
            println!();
            if operation.state != "succeeded" {
                bail!("preparation {}: {}", operation.state, operation.error);
            }
            let prepared = client
                .get_preparation_status(PreparationStatusRequest {
                    game_app_id: lgm_core::game_id::CYBERPUNK_GAME_ID.into(),
                })
                .await?
                .into_inner();
            println!(
                "Prepared generation {}\n  game build: {}\n  baseline: {}\n  baseline files: {}\n  baseline size: {} bytes\n  projected files: {}",
                prepared.generation_id,
                prepared.game_build_id,
                prepared.baseline_id,
                prepared.baseline_file_count,
                prepared.baseline_total_size,
                prepared.entry_count,
            );
        }
        Command::Operation { operation_id } => {
            let operation = client
                .get_operation(GetOperationRequest { operation_id })
                .await?
                .into_inner();
            print_operation(&operation);
        }
        Command::Cancel { operation_id } => {
            let operation = client
                .cancel_operation(CancelOperationRequest { operation_id })
                .await?
                .into_inner();
            print_operation(&operation);
        }
        Command::Verify { generation_id } => {
            let report = client
                .verify_generation(VerifyGenerationRequest {
                    game_app_id: lgm_core::game_id::CYBERPUNK_GAME_ID.into(),
                    generation_id: generation_id.unwrap_or_default(),
                })
                .await?
                .into_inner();
            if !report.valid {
                bail!(
                    "generation {} is invalid: {}",
                    report.generation_id,
                    report.error
                );
            }
            println!(
                "Generation {} is valid ({} projected files)",
                report.generation_id, report.entry_count
            );
            for check in report.checks {
                println!("  ok: {check}");
            }
        }
        Command::Report { export } => {
            let reply = client
                .get_active_session(SessionRequest {
                    game_app_id: lgm_core::game_id::CYBERPUNK_GAME_ID.into(),
                })
                .await?
                .into_inner();
            if reply.report_json.is_empty() {
                bail!(
                    "no diagnostic report is available yet; run a session with the updated worker"
                );
            }
            if let Some(path) = export {
                lgm_core::session_report::write_text_atomic(&path, &reply.report_json)?;
                println!("Saved report to {}", path.display());
            } else {
                println!("{}", reply.report_json);
            }
        }
        Command::Settings => {
            let reply = client
                .get_settings_status(SessionRequest {
                    game_app_id: lgm_core::game_id::CYBERPUNK_GAME_ID.into(),
                })
                .await?
                .into_inner();
            if reply.decisions.is_empty() {
                println!("No published settings revisions require a decision.");
            }
            for decision in reply.decisions {
                println!(
                    "{} [{}]\n  owner: {}\n  {}",
                    decision.name, decision.state, decision.owner, decision.reason
                );
            }
        }
        Command::ResetSettings { owner } => {
            client
                .reset_settings(lgm_proto::daemon::ResetSettingsRequest {
                    game_app_id: lgm_core::game_id::CYBERPUNK_GAME_ID.into(),
                    owner,
                })
                .await?;
            println!("Defaults selected. Prior settings revisions remain retained.");
        }
        Command::Activate => {
            let session = client
                .activate(ActivateRequest {
                    game_app_id: lgm_core::game_id::CYBERPUNK_GAME_ID.into(),
                    diagnostic_logging: false,
                    deployment_only: false,
                })
                .await?
                .into_inner();
            print_session(&session);
        }
        Command::Launch {
            diagnostics,
            deployment_only,
        } => {
            let session = client
                .launch(ActivateRequest {
                    game_app_id: lgm_core::game_id::CYBERPUNK_GAME_ID.into(),
                    diagnostic_logging: diagnostics,
                    deployment_only,
                })
                .await?
                .into_inner();
            print_session(&session);
        }
        Command::SteamHook { command } => {
            let active = client
                .get_active_session(SessionRequest {
                    game_app_id: lgm_core::game_id::CYBERPUNK_GAME_ID.into(),
                })
                .await?
                .into_inner();
            if !active.present {
                use std::os::unix::process::CommandExt;
                let error = std::process::Command::new(&command[0])
                    .args(&command[1..])
                    .exec();
                return Err(error).context("start Steam command");
            }
            let mut ticket = client
                .claim_launch(ClaimLaunchRequest {
                    game_app_id: lgm_core::game_id::CYBERPUNK_GAME_ID.into(),
                    runtime_identity: lgm_core::redmod::runtime_identity(&command)
                        .unwrap_or_default(),
                })
                .await?
                .into_inner();
            if ticket.redmod_build {
                // The Steam hook must not pin the build mount while lgmd
                // replaces it. Only submitted children get the game cwd.
                std::env::set_current_dir(
                    Path::new(&ticket.registration_path)
                        .parent()
                        .context("registration directory missing")?,
                )?;
                use std::os::unix::fs::OpenOptionsExt;
                let lock = std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .mode(0o600)
                    .open(
                        Path::new(&ticket.registration_path)
                            .parent()
                            .context("registration directory missing")?
                            .join("redmod.lock"),
                    )?;
                fs2::FileExt::try_lock_exclusive(&lock)
                    .context("another REDmod wrapper owns this build")?;
                ticket = client
                    .complete_redmod_build(CompleteRedmodBuildRequest {
                        session_id: ticket.session_id.clone(),
                        token: ticket.token.clone(),
                        exit_code: -2,
                    })
                    .await?
                    .into_inner();
                if ticket.redmod_build {
                    let deploy = lgm_core::redmod::deploy_command(
                        &command,
                        Path::new(&ticket.redmod_tool),
                        Path::new(&ticket.game_root),
                        &ticket.redmod_order,
                    )?;
                    let log_path = Path::new(&ticket.registration_path)
                        .parent()
                        .context("registration directory missing")?
                        .join("redmod-tool.log");
                    let token = ticket.token.clone();
                    let session_id = ticket.session_id.clone();
                    let registration = Path::new(&ticket.registration_path)
                        .parent()
                        .unwrap()
                        .join("redmod-process.json");
                    let probe = PathBuf::from(&ticket.visibility_probe);
                    let log = log_path.clone();
                    let tool_cwd = PathBuf::from(&ticket.game_root);
                    let code = tokio::task::spawn_blocking(move || -> Result<i32> {
                        use std::os::unix::fs::OpenOptionsExt;
                        let file = std::fs::OpenOptions::new()
                            .write(true)
                            .create_new(true)
                            .mode(0o600)
                            .open(&log)?;
                        let outcome = lgmfs::launch::launch_tool_and_monitor(
                            &registration,
                            session_id,
                            token.clone(),
                            probe,
                            &deploy,
                            file,
                            &tool_cwd,
                        );
                        let code = match outcome {
                            Ok(code) => code,
                            Err(error) => {
                                let message = lgm_core::session_report::redact_text(
                                    &format!("\nLGMod tool monitor: {error}\n"),
                                    &token,
                                );
                                std::fs::OpenOptions::new()
                                    .append(true)
                                    .open(&log)?
                                    .write_all(message.as_bytes())?;
                                -1
                            }
                        };
                        lgm_core::redmod::retain_tool_log(&log, &token)?;
                        Ok(code)
                    })
                    .await??;
                    ticket = client
                        .complete_redmod_build(CompleteRedmodBuildRequest {
                            session_id: ticket.session_id.clone(),
                            token: ticket.token.clone(),
                            exit_code: code,
                        })
                        .await?
                        .into_inner();
                }
                drop(lock);
            }
            if ticket.deployment_only {
                client
                    .deactivate(DeactivateRequest {
                        session_id: ticket.session_id.clone(),
                    })
                    .await?;
                println!(
                    "REDmod deployment verified and projection unmounted; game was not launched."
                );
                return Ok(());
            }
            let command = if ticket.modded {
                lgm_core::redmod::gameplay_command(&command, Path::new(&ticket.game_root))?
            } else {
                command
            };
            let result = tokio::task::spawn_blocking(move || {
                let existing = std::env::var("WINEDLLOVERRIDES").unwrap_or_default();
                let overrides = if existing.is_empty() {
                    "version,winmm=n,b".to_owned()
                } else {
                    format!("{existing};version,winmm=n,b")
                };
                let mut wrapped = vec![
                    OsString::from("env"),
                    OsString::from(format!("WINEDLLOVERRIDES={overrides}")),
                ];
                wrapped.extend(command);
                if !ticket.proton_log_dir.is_empty() {
                    // Insert env assignments before the Steam command arguments.
                    wrapped.splice(
                        2..2,
                        [
                            OsString::from("PROTON_LOG=1"),
                            OsString::from(format!("PROTON_LOG_DIR={}", ticket.proton_log_dir)),
                            OsString::from(
                                "WINEDEBUG=-all,+timestamp,+pid,+tid,+loaddll,+seh,+process",
                            ),
                        ],
                    );
                }
                lgmfs::launch::launch_and_monitor_in(
                    Path::new(&ticket.registration_path),
                    ticket.session_id,
                    ticket.token,
                    "Cyberpunk2077.exe".into(),
                    Some(PathBuf::from(ticket.visibility_probe)),
                    Duration::from_secs(120),
                    &wrapped,
                    ticket.modded.then(|| Path::new(&ticket.game_root)),
                )
            })
            .await?;
            // Reconnect after play so cleanup also resumes if lgmd stopped during the game.
            let _ = connect_or_start(&paths).await;
            result?;
        }
        Command::Deactivate => {
            let active = client
                .get_active_session(SessionRequest {
                    game_app_id: lgm_core::game_id::CYBERPUNK_GAME_ID.into(),
                })
                .await?
                .into_inner();
            if !active.present {
                bail!("no active Cyberpunk session");
            }
            let session = client
                .deactivate(DeactivateRequest {
                    session_id: active.id,
                })
                .await?
                .into_inner();
            print_session(&session);
        }
        Command::Session => {
            let session = client
                .get_active_session(SessionRequest {
                    game_app_id: lgm_core::game_id::CYBERPUNK_GAME_ID.into(),
                })
                .await?
                .into_inner();
            if session.present {
                print_session(&session);
            } else {
                println!("No active Cyberpunk session.");
            }
        }
    }
    Ok(())
}

fn print_preview(preview: &lgm_proto::daemon::ArchivePreviewReply) {
    println!(
        "{} ({}, {} entries, {} recognized)\nSHA-256: {}",
        preview.suggested_name,
        preview.format,
        preview.entry_count,
        preview.recognized_count,
        preview.sha256
    );
    for file in preview.files.iter().filter(|file| file.recognized) {
        println!(
            "  {} -> {} [{}]",
            file.source_path, file.destination, file.kind
        );
    }
    for warning in &preview.warnings {
        println!("warning: {warning}");
    }
}

fn print_operation(operation: &lgm_proto::daemon::Operation) {
    println!(
        "{}\n  kind: {}\n  state: {}\n  progress: {} / {}\n  message: {}{}{}",
        operation.id,
        operation.kind,
        operation.state,
        operation.completed_units,
        operation.total_units,
        operation.message,
        if operation.result_id.is_empty() {
            ""
        } else {
            "\n  result: "
        },
        operation.result_id,
    );
    if !operation.error.is_empty() {
        println!("  error: {}", operation.error);
    }
}

fn print_session(session: &lgm_proto::daemon::Session) {
    println!(
        "{}\n  state: {}\n  generation: {}\n  mount: {}\n  worker: {}",
        session.id, session.state, session.generation_id, session.mount_root, session.worker_pid
    );
    if !session.error.is_empty() {
        println!("  error: {}", session.error);
    }
    if !session.launch_state.is_empty() {
        println!("  game: {}", session.launch_state);
    }
}

async fn connect_or_start(paths: &AppPaths) -> Result<LgmdClient<tonic::transport::Channel>> {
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
            bail!("lgmd did not become ready at {}", paths.socket.display());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn print_nexus_source(source: &lgm_proto::daemon::NexusSource) {
    println!(
        "  Nexus MD5: {} (checked {})",
        source.md5, source.checked_at
    );
    if source.candidates.is_empty() {
        println!("  No matching Cyberpunk file; remains a manual import.");
    } else if source.selected_file_id == 0 {
        println!("  Ambiguous: confirm a source with identify <mod-id> --file-id <file-id>.");
    }
    for candidate in &source.candidates {
        println!(
            "  {} {} — mod {}, file {}{}\n    https://www.nexusmods.com/{}/mods/{}",
            candidate.mod_name,
            candidate.version,
            candidate.mod_id,
            candidate.file_id,
            if candidate.file_id == source.selected_file_id {
                " (recognised)"
            } else {
                ""
            },
            candidate.game_domain,
            candidate.mod_id
        );
    }
}

fn spawn_daemon(socket: &Path) -> Result<()> {
    let executable = std::env::current_exe()?;
    let sibling = executable.with_file_name("lgmd");
    if !sibling.is_file() {
        bail!(
            "lgmd binary is missing beside client: {}",
            sibling.display()
        );
    }
    std::process::Command::new(sibling)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("start lgmd for {}", socket.display()))?;
    Ok(())
}
