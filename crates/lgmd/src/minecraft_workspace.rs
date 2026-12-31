//! Minecraft Workspace operations. This module never invokes Steam hooks.
use crate::database::Database;
use crate::{
    accounts::LaunchCredentials,
    minecraft::{self as instances, LaunchBackend, Launcher, Launchers},
    minecraft_install::Installed,
    minecraft_launch, modrinth,
};
use anyhow::{Context, Result, bail};
use lgm_core::{
    baseline::{ObservedBaseline, hash_file},
    child_environment::without_secrets,
    credentials::{Redactor, Secret},
    game_id::GameId,
    java_runtime::Requirement,
    minecraft::{self, Inventory, Jar, ModMetadata},
    minecraft_instance::{self, MinecraftInstance, Origin},
    minecraft_launch::DirectLaunch,
    minecraft_launcher_settings, minecraft_native,
    minecraft_runtime::{self, RuntimeSettings},
    minecraft_session::{self as runtime, FileProjection, Plan, RootProjection, Session},
    paths::AppPaths,
    prism,
};
use lgm_proto::daemon::{MinecraftWorkspaceRequest, StartMinecraftLaunchRequest};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    os::unix::{
        fs::{OpenOptionsExt, PermissionsExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use uuid::Uuid;

#[path = "minecraft_abandoned.rs"]
pub(crate) mod abandoned;
#[path = "minecraft_adoption.rs"]
pub(crate) mod adoption;
#[path = "minecraft_downloads.rs"]
mod downloads;
#[path = "minecraft_modpack.rs"]
pub(crate) mod modpack;

static WORKSPACE_LOCK: Mutex<()> = Mutex::new(());
/// Serializes every change to workspaces and native instances. Never hold it
/// during network work.
pub(crate) fn lock() -> Result<MutexGuard<'static, ()>> {
    WORKSPACE_LOCK
        .lock()
        .map_err(|_| anyhow::anyhow!("Workspace lock poisoned"))
}

pub fn delete_instance(
    paths: &AppPaths,
    database: &Database,
    request: lgm_proto::daemon::DeleteMinecraftInstanceRequest,
) -> Result<()> {
    delete_instance_with(paths, database, request, |directory| {
        trash::delete(directory).context("Could not move this instance to the system Trash")
    })
}

fn delete_instance_with(
    paths: &AppPaths,
    database: &Database,
    request: lgm_proto::daemon::DeleteMinecraftInstanceRequest,
    move_to_trash: impl FnOnce(&Path) -> Result<()>,
) -> Result<()> {
    let _lock = lock()?;
    // Every origin shares the same folder-name rules.
    GameId::prism(&request.instance_id)?;
    let game_id = (!request.game_id.is_empty())
        .then(|| request.game_id.parse::<GameId>())
        .transpose()?;
    let native = game_id.as_ref().and_then(Origin::of) == Some(Origin::Native);
    if request.instance_id == ".tmp" {
        bail!("Launcher staging directories cannot be deleted as instances");
    }
    let root = if native {
        minecraft_native::instances_directory(&paths.data_dir)
    } else if request.instances_directory.is_empty() {
        prism::default_instances_directory()?
    } else {
        PathBuf::from(&request.instances_directory)
    };
    if !root.is_absolute() {
        bail!("Instances folder must be absolute");
    }
    let root = root.canonicalize()?;
    let directory = root.join(&request.instance_id);
    let metadata = directory.symlink_metadata()?;
    if !metadata.is_dir()
        || metadata.file_type().is_symlink()
        || directory.canonicalize()? != directory
        || Path::new(&request.instance_directory) != directory
    {
        bail!(
            "Instance directory changed or is not a direct folder in this library; refresh the list"
        );
    }
    let discovery = if native {
        minecraft_native::discover(&root)?
    } else {
        minecraft_instance::discover_external(&root)?
    };
    let instance = discovery
        .instances
        .into_iter()
        .find(|i| {
            i.instance_directory == directory && game_id.as_ref().is_none_or(|id| *id == i.game_id)
        })
        .context("Instance is no longer recognized; refresh the list")?;
    let game_directory = instance.game_directory.unwrap_or_else(|| directory.clone());
    adoption::ensure_none(database, instance.game_id.as_str())?;
    minecraft_launch::ensure_none(database, instance.game_id.as_str())?;
    // Retain LGMod's stored archives/loadout for restoration from Trash, but
    // never move a folder while a current or interrupted session still owns it.
    let mut sessions = vec![];
    if let Some((registered_directory, document)) =
        database.minecraft_workspace(instance.game_id.as_str())?
        && Path::new(&registered_directory) == directory
    {
        sessions = serde_json::from_str::<Workspace>(&document)?.sessions;
    }
    ensure_unused(
        paths,
        &sessions,
        [&directory, &game_directory],
        "deleting it",
    )?;
    let reservations = lgmfs::reservation::ReservationStore::open(&paths.reservations_dir)?;
    let operation = format!("delete-instance-{}", Uuid::new_v4());
    let token = Uuid::new_v4().to_string();
    reservations.acquire(&operation, &token, std::slice::from_ref(&directory))?;
    let result = move_to_trash(&directory);
    let released = reservations.release(&operation, &token);
    result?;
    released
        .context("Instance moved to Trash, but its deletion reservation could not be released")?;
    Ok(())
}
/// Every session of the instance ended properly, and no Java uses its folders.
fn ensure_unused(
    paths: &AppPaths,
    sessions: &[String],
    directories: [&Path; 2],
    before: &str,
) -> Result<()> {
    for session in sessions {
        let state = read_session(paths, session)?;
        if !matches!(state.state.as_str(), "finished" | "failed") {
            bail!(
                "Session {} is {}; finish or recover it before {before}",
                state.id,
                state.state
            );
        }
    }
    for directory in directories {
        if !runtime::java_processes(directory)?.is_empty() {
            bail!("This Minecraft instance is running; close it before {before}");
        }
    }
    Ok(())
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ManagedMod {
    id: String,
    filename: String,
    kind: String,
    source: PathBuf,
    sha256: String,
    enabled: bool,
    mods: Vec<ModMetadata>,
    /// The user chose this file for an entry of a modpack that names no hash.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    unverified: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Configuration {
    id: String,
    name: String,
    states: BTreeMap<String, bool>,
    external: BTreeMap<String, bool>,
    #[serde(default)]
    external_hashes: BTreeMap<String, String>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Workspace {
    mods: Vec<ManagedMod>,
    external: BTreeMap<String, bool>,
    configurations: Vec<Configuration>,
    prepared: Option<Prepared>,
    sessions: Vec<String>,
    #[serde(default)]
    frozen_inventory: Option<Inventory>,
    #[serde(default)]
    modrinth: BTreeMap<String, modrinth::Record>,
    /// External instances only; native ones keep theirs in instance.json. Read
    /// with [`runtime_settings`].
    #[serde(default)]
    pub(crate) runtime: RuntimeSettings,
    /// `None` lets LGMod decide.
    #[serde(default)]
    launcher: Option<Launcher>,
    /// What could start it when this was read.
    #[serde(skip)]
    launchers: Launchers,
    /// External instances only, like `runtime`.
    #[serde(default)]
    last_played: u64,
    /// Files of an imported modpack that only the user can download.
    #[serde(default)]
    manual_downloads: Vec<downloads::ManualDownload>,
    /// The modpack's own list of its projects, while files are missing.
    #[serde(default)]
    manual_links: Vec<lgm_core::modpack::Link>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Prepared {
    session_id: String,
    sha256: String,
    warning_override: bool,
    #[serde(default)]
    reviewed_warnings: Option<Vec<String>>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    inventory: Inventory,
    managed_mods: Vec<ManagedMod>,
    configurations: Vec<Configuration>,
    prepared: bool,
    projection_roots: Vec<String>,
    session: Option<Session>,
    can_launch: bool,
    /// The launch being prepared, so that a reopened window can follow it.
    launch_operation: Option<String>,
    modrinth_sources: BTreeMap<String, modrinth::Source>,
    runtime_settings: RuntimeSettings,
    /// What applies where `runtime_settings` leaves something open.
    launcher_settings: RuntimeSettings,
    system_memory_mb: Option<u64>,
    /// The user's choice, and who would start the game now.
    launcher_choice: Option<Launcher>,
    launcher: Option<Launcher>,
    launcher_reason: String,
    launch_problem: Option<String>,
    /// What LGMod does differently from the instance's own launcher.
    launch_notes: Vec<String>,
    adoption_operation: Option<String>,
    manual_downloads: Vec<downloads::ManualDownload>,
    manual_links: Vec<lgm_core::modpack::Link>,
}

pub(crate) fn save(
    database: &Database,
    instance: &MinecraftInstance,
    workspace: &Workspace,
) -> Result<()> {
    database.save_minecraft_workspace(
        instance.game_id.as_str(),
        instance
            .instance_directory
            .to_str()
            .context("Non-UTF8 instance directory")?,
        &serde_json::to_string(workspace)?,
    )
}
pub(crate) fn load(database: &Database, instance: &MinecraftInstance) -> Result<Workspace> {
    let mut workspace = Workspace::default();
    if let Some((directory, json)) = database.minecraft_workspace(instance.game_id.as_str())? {
        if Path::new(&directory) != instance.instance_directory {
            bail!(
                "This instance ID is registered at another data root; select its original folder to avoid mixing instance data"
            );
        }
        workspace = serde_json::from_str(&json)?;
    }
    workspace.launchers = Launchers::now(database)?;
    Ok(workspace)
}

/// LGMod's own overrides, wherever this origin stores them. Read again for every
/// launch: changing them never invalidates a prepared loadout.
pub(crate) fn runtime_settings(
    database: &Database,
    instance: &MinecraftInstance,
) -> Result<RuntimeSettings> {
    if instance.origin() == Origin::Native {
        return Ok(minecraft_native::read_manifest(
            &instance.instance_directory,
            &instance.instance_id,
        )?
        .runtime);
    }
    Ok(load(database, instance)?.runtime)
}

/// The settings of a direct launch: the instance's own launcher decides where
/// the user chose nothing in LGMod.
pub(crate) fn launch_settings(
    database: &Database,
    instance: &MinecraftInstance,
) -> Result<RuntimeSettings> {
    Ok(runtime_settings(database, instance)?
        .or(minecraft_launcher_settings::read(instance)?.runtime))
}

/// How LGMod last started an instance, and what the user chose for it.
#[derive(Default)]
pub(crate) struct LaunchRecord {
    pub launcher: Option<Launcher>,
    pub last_played: u64,
}
pub(crate) fn launch_record(
    database: &Database,
    instance: &MinecraftInstance,
) -> Result<LaunchRecord> {
    let workspace = load(database, instance)?;
    Ok(LaunchRecord {
        launcher: workspace.launcher,
        last_played: workspace.last_played,
    })
}

fn jar_targets(inventory: &Inventory, workspace: &Workspace) -> Vec<(String, PathBuf)> {
    inventory
        .jars
        .iter()
        .map(|jar| {
            let id = workspace
                .mods
                .iter()
                .find(|m| m.source == jar.path)
                .map(|m| m.id.clone())
                .unwrap_or_else(|| format!("external:{}", jar.filename));
            (id, jar.path.clone())
        })
        .collect()
}
struct Identification {
    instance: MinecraftInstance,
    targets: Vec<(String, PathBuf, modrinth::Record)>,
}
fn collect_identification(
    paths: &AppPaths,
    database: &Database,
    request: &MinecraftWorkspaceRequest,
) -> Result<Identification> {
    let _lock = lock()?;
    let instance = instance(paths, request)?;
    let workspace = load(database, &instance)?;
    ensure_idle(paths, &instance, &workspace)?;
    let inventory = inventory(paths, &instance, &workspace)?;
    let targets: Vec<_> = jar_targets(&inventory, &workspace)
        .into_iter()
        .filter(|(id, _)| request.mod_id.is_empty() || *id == request.mod_id)
        .collect();
    if !request.mod_id.is_empty() && targets.is_empty() {
        bail!("Mod does not belong to this instance");
    }
    if targets.len() > 2000 {
        bail!("Identify at most 2000 mod files at a time");
    }
    let now = runtime::now();
    let mut bytes = 0u64;
    let mut pending = Vec::new();
    for (id, path) in targets {
        let prior = workspace.modrinth.get(&id).filter(|r| r.current(&path));
        let cache_age = if request.action == "refresh_sources" {
            60
        } else {
            24 * 60 * 60
        };
        if prior.is_some_and(|r| {
            now.saturating_sub(r.source.checked_at) < cache_age
                || now.saturating_sub(r.source.attempted_at) < 60
        }) {
            continue;
        }
        let identity = (|| -> Result<modrinth::Identity> {
            bytes = bytes.saturating_add(path.symlink_metadata()?.len());
            if bytes > 16 * 1024 * 1024 * 1024 {
                bail!(
                    "Identification exceeds the 16 GiB read limit; identify individual mods instead"
                );
            }
            let identity = modrinth::identity(&path)?;
            if let Some(m) = workspace.mods.iter().find(|m| m.id == id)
                && identity.sha256 != m.sha256
            {
                bail!("Stored mod failed its SHA-256 check; no lookup was sent");
            }
            Ok(identity)
        })();
        let record = match identity {
            Ok(identity) => modrinth::Record {
                source: modrinth::Source {
                    sha256: identity.sha256.clone(),
                    sha512: identity.sha512.clone(),
                    attempted_at: now,
                    ..prior
                        .filter(|r| r.source.sha512 == identity.sha512)
                        .map(|r| r.source.clone())
                        .unwrap_or_default()
                },
                identity: Some(identity),
            },
            Err(error) => modrinth::Record {
                identity: None,
                source: modrinth::Source {
                    attempted_at: now,
                    error: Some(format!("{error:#}")),
                    ..Default::default()
                },
            },
        };
        pending.push((id, path, record));
    }
    Ok(Identification {
        instance,
        targets: pending,
    })
}
fn publish_identification(
    paths: &AppPaths,
    database: &Database,
    identification: Identification,
) -> Result<()> {
    let _lock = lock()?;
    let mut workspace = load(database, &identification.instance)?;
    // A concurrent launch/edit may have happened while HTTP was in flight.
    // Never overwrite that workspace or inspect its live projection.
    ensure_idle(paths, &identification.instance, &workspace)?;
    let inventory = inventory(paths, &identification.instance, &workspace)?;
    let targets: BTreeMap<_, _> = jar_targets(&inventory, &workspace).into_iter().collect();
    workspace.modrinth.retain(|id, _| targets.contains_key(id));
    for (id, path, record) in identification.targets {
        if targets.get(&id) == Some(&path) && (record.identity.is_none() || record.current(&path)) {
            workspace.modrinth.insert(id, record);
        }
    }
    save(database, &identification.instance, &workspace)
}
pub async fn identify(
    paths: Arc<AppPaths>,
    database: Arc<Database>,
    request: MinecraftWorkspaceRequest,
) -> Result<String> {
    let _permit = modrinth::LOOKUP_LOCK
        .try_acquire()
        .context("Modrinth identification is already running")?;
    identify_with_api(paths, database, request, modrinth::Api::new()?).await
}
async fn identify_with_api(
    paths: Arc<AppPaths>,
    database: Arc<Database>,
    request: MinecraftWorkspaceRequest,
    mut api: modrinth::Api,
) -> Result<String> {
    let (p, db, r) = (paths.clone(), database.clone(), request.clone());
    let mut identification =
        tokio::task::spawn_blocking(move || collect_identification(&p, &db, &r)).await??;
    let hashes: Vec<_> = identification
        .targets
        .iter()
        .filter_map(|(_, _, r)| r.identity.as_ref().map(|i| i.sha512.clone()))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
    for batch in hashes.chunks(modrinth::BATCH_SIZE) {
        let result = tokio::time::timeout_at(deadline, api.lookup(batch))
            .await
            .unwrap_or_else(|_| {
                Err(anyhow::anyhow!(
                    "Modrinth identification timed out; try again later"
                ))
            });
        let now = runtime::now();
        for (_, _, record) in &mut identification.targets {
            if !batch.contains(&record.source.sha512) {
                continue;
            }
            record.source.attempted_at = now;
            match &result {
                Ok(results) => {
                    record.source.version = results.get(&record.source.sha512).cloned().flatten();
                    record.source.checked_at = now;
                    record.source.error = None;
                }
                Err(error) => record.source.error = Some(format!("{error:#}")),
            }
        }
    }
    let (p, db) = (paths.clone(), database.clone());
    tokio::task::spawn_blocking(move || publish_identification(&p, &db, identification)).await??;
    let mut inspect = request;
    inspect.action = "inspect".into();
    tokio::task::spawn_blocking(move || execute(&paths, &database, inspect)).await?
}
fn instance(paths: &AppPaths, request: &MinecraftWorkspaceRequest) -> Result<MinecraftInstance> {
    crate::minecraft::resolve(paths, &request.game_id, &request.instances_directory)
}
fn inventory(
    paths: &AppPaths,
    instance: &MinecraftInstance,
    workspace: &Workspace,
) -> Result<Inventory> {
    let mut inventory = minecraft::inventory(instance)?;
    for jar in &mut inventory.jars {
        if let Some(enabled) = workspace.external.get(&jar.filename) {
            jar.enabled = *enabled;
        }
    }
    for m in workspace.mods.iter().filter(|m| m.kind == "mods") {
        // Reinspect immutable bytes, including disabled entries, to detect store corruption.
        let parsed = hash_file(&m.source).and_then(|hash| {
            if hash == m.sha256 {
                minecraft::inspect_jar_for_loader(
                    &m.source,
                    instance.loader.as_ref().map(|l| l.kind),
                )
            } else {
                Err(anyhow::anyhow!("Stored mod hash changed"))
            }
        });
        let (mods, issues) = match parsed {
            Ok(mods) => (mods, vec![]),
            Err(error) => (vec![], vec![format!("{error:#}")]),
        };
        inventory.jars.push(Jar {
            path: m.source.clone(),
            filename: m.filename.clone(),
            enabled: m.enabled,
            mods,
            issues,
        });
    }
    let versions = fs::read(crate::minecraft_versions::catalog_file(paths))
        .ok()
        .filter(|b| b.len() <= 4 * 1024 * 1024)
        .and_then(|bytes| minecraft::version_catalog(&bytes).ok())
        .unwrap_or_default();
    let java = automatic_java(instance, workspace)?;
    inventory.issues =
        minecraft::check_dependencies_with_versions(instance, &inventory.jars, &versions, java);
    Ok(inventory)
}
/// The Java a direct launch chooses by itself. `None` when another launcher or
/// the player decides, or for versions such as snapshots.
fn automatic_java(instance: &MinecraftInstance, workspace: &Workspace) -> Result<Option<u32>> {
    let own = if instance.origin() == Origin::Native {
        minecraft_native::read_manifest(&instance.instance_directory, &instance.instance_id)?
            .runtime
    } else {
        workspace.runtime.clone()
    };
    if !matches!(
        instances::launch_backend(instance, workspace.launcher, &workspace.launchers),
        Ok(LaunchBackend::Direct)
    ) || own.java_path.is_some()
        || instance.java_override.is_some()
    {
        return Ok(None);
    }
    Ok(Requirement::for_minecraft(&instance.minecraft_version).map(Requirement::major))
}
fn read_session(paths: &AppPaths, id: &str) -> Result<Session> {
    let path = paths.sessions_dir.join(id).join("minecraft-state.json");
    if !path.exists() {
        return Ok(Session {
            id: id.into(),
            state: "starting".into(),
            detail: "Starting independent Minecraft session worker".into(),
            ..Default::default()
        });
    }
    let mut state: Session =
        serde_json::from_reader(minecraft::plain_file(&path, 2 * 1024 * 1024)?)?;
    if !matches!(state.state.as_str(), "finished" | "failed")
        && (state.worker.as_ref().is_some_and(|p| !runtime::alive(p))
            || runtime::now().saturating_sub(state.updated_at) > 20)
    {
        state.state = "recovery_required".into();
        state.detail="Session monitor stopped reporting. Close this Minecraft instance, cancel any pending launch, then recover. Captured data and reservations are retained.".into();
    }
    Ok(state)
}
/// The plan this session was started with, unchanged.
fn session_plan(paths: &AppPaths, session: &Session) -> Result<Plan> {
    let path = paths
        .sessions_dir
        .join(&session.id)
        .join("minecraft-plan.json");
    if hash_file(&path)? != session.plan_sha256 {
        bail!("Recovery plan identity changed");
    }
    Ok(serde_json::from_reader(minecraft::plain_file(
        &path,
        32 * 1024 * 1024,
    )?)?)
}
fn current_session(paths: &AppPaths, workspace: &Workspace) -> Result<Option<Session>> {
    workspace
        .sessions
        .last()
        .map(|id| read_session(paths, id))
        .transpose()
}
pub(crate) fn ensure_idle(
    paths: &AppPaths,
    instance: &MinecraftInstance,
    workspace: &Workspace,
) -> Result<()> {
    if let Some(session) = current_session(paths, workspace)?
        && !matches!(session.state.as_str(), "finished" | "failed")
    {
        bail!(
            "Session {} is {}; finish or recover it first",
            session.id,
            session.state
        );
    }
    if !runtime::java_processes(
        instance
            .game_directory
            .as_ref()
            .context("Game directory is missing")?,
    )?
    .is_empty()
    {
        bail!("This Minecraft instance is running; close it before changing its loadout");
    }
    Ok(())
}
fn import(
    paths: &AppPaths,
    instance: &MinecraftInstance,
    workspace: &mut Workspace,
    request: &MinecraftWorkspaceRequest,
) -> Result<()> {
    let path = Path::new(&request.path);
    if !path.is_absolute() {
        bail!("Import path must be absolute");
    }
    let filename = path
        .file_name()
        .and_then(|v| v.to_str())
        .context("Invalid import filename")?
        .to_owned();
    lgm_core::projection::validate_destination(&filename)?;
    let kind = request.payload_kind.as_str();
    if !["mods", "resourcepacks", "shaderpacks"].contains(&kind) {
        bail!("Choose Mods, Resource packs or Shader packs");
    }
    if (kind == "mods" && !filename.ends_with(".jar"))
        || (kind != "mods" && !filename.ends_with(".zip"))
    {
        bail!("Mods require a .jar; resource/shader packs require a .zip");
    }
    staged_copy(paths, path, |temporary| {
        store_payload(
            paths,
            instance.loader.as_ref().map(|loader| loader.kind),
            workspace,
            temporary,
            Payload {
                filename,
                kind,
                enabled: true,
                unverified: false,
            },
        )
    })
}

/// Works on a private copy, so that what was checked is also what is used.
fn staged_copy<T>(
    paths: &AppPaths,
    path: &Path,
    work: impl FnOnce(&Path) -> Result<T>,
) -> Result<T> {
    let mut source = minecraft::plain_file(path, minecraft::JAR_LIMIT)?;
    let temporary = paths
        .staging_dir
        .join(format!("minecraft-{}", Uuid::new_v4()));
    let result = (|| -> Result<T> {
        let mut destination = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        let count = std::io::copy(
            &mut (&mut source).take(minecraft::JAR_LIMIT + 1),
            &mut destination,
        )?;
        if count > minecraft::JAR_LIMIT {
            bail!("Payload exceeds import limit");
        }
        destination.flush()?;
        destination.sync_all()?;
        work(&temporary)
    })();
    if temporary.exists() {
        let _ = fs::remove_file(temporary);
    }
    result
}

/// Whether a readable archive is a resource pack or a shader pack.
fn is_pack(path: &Path, kind: &str) -> Result<bool> {
    let mut zip = zip::ZipArchive::new(fs::File::open(path)?)?;
    if zip.len() > 100_000 {
        bail!("Too many pack entries");
    }
    if kind == "resourcepacks" {
        return Ok(zip.by_name("pack.mcmeta").is_ok());
    }
    let mut has_shaders = false;
    for name in zip.file_names() {
        has_shaders |= name
            .context("decode shader archive entry name")?
            .starts_with("shaders/");
    }
    Ok(has_shaders)
}

struct Payload<'a> {
    filename: String,
    kind: &'a str,
    enabled: bool,
    unverified: bool,
}

/// Checks a complete private file and takes it over into the shared store. When
/// that fails, the file stays where it is.
fn store_payload(
    paths: &AppPaths,
    loader: Option<lgm_core::minecraft_instance::Loader>,
    workspace: &mut Workspace,
    file: &Path,
    payload: Payload<'_>,
) -> Result<()> {
    let Payload {
        filename,
        kind,
        enabled,
        unverified,
    } = payload;
    let mods = if kind == "mods" {
        minecraft::inspect_jar_for_loader(file, loader)?
    } else {
        if !is_pack(file, kind)? {
            bail!("Archive is not a recognized {kind} pack");
        }
        vec![]
    };
    let sha256 = hash_file(file)?;
    if workspace
        .mods
        .iter()
        .any(|m| m.sha256 == sha256 && m.kind == kind)
    {
        bail!("This payload is already imported in the instance");
    }
    let directory = paths.store_dir.join("minecraft").join(&sha256);
    fs::create_dir_all(&directory)?;
    let stored = directory.join("payload");
    if stored.exists() {
        if hash_file(&stored)? != sha256 {
            bail!("Shared immutable payload is corrupt");
        }
    } else {
        fs::rename(file, &stored)?;
        fs::set_permissions(&stored, fs::Permissions::from_mode(0o400))?;
        fs::File::open(&directory)?.sync_all()?;
    }
    workspace.mods.push(ManagedMod {
        id: Uuid::new_v4().to_string(),
        filename,
        kind: kind.into(),
        source: stored,
        sha256,
        enabled,
        mods,
        unverified,
    });
    workspace.prepared = None;
    Ok(())
}
fn prepare(
    paths: &AppPaths,
    instance: &MinecraftInstance,
    workspace: &mut Workspace,
    override_warnings: bool,
) -> Result<()> {
    let owner = instance.origin().owner();
    downloads::ensure_complete(workspace)?;
    let inventory = inventory(paths, instance, workspace)?;
    if inventory.issues.iter().any(|i| i.severity == "blocker") {
        bail!("Resolve missing dependencies, duplicate IDs and invalid metadata before preparing");
    }
    if !override_warnings && inventory.issues.iter().any(|i| i.severity == "warning") {
        bail!("Review compatibility warnings and explicitly allow them before preparing");
    }
    if !instance.warnings.is_empty() {
        bail!("Resolve instance discovery warnings before preparing this instance");
    }
    let backend = instances::launch_backend(instance, workspace.launcher, &workspace.launchers)?;
    let direct = matches!(backend, LaunchBackend::Direct);
    if !direct && !instances::prism_can_find(instance) {
        bail!(
            "Launch requires a native Prism data root with an instances/ directory; this custom folder can still be inspected and imported"
        );
    }
    let game = instance
        .game_directory
        .as_ref()
        .context("Game directory is missing")?
        .canonicalize()?;
    if instance.origin() == Origin::Native {
        minecraft_native::ensure_payload_folders(&game)?;
    }
    let mut roots = Vec::new();
    for kind in ["mods", "resourcepacks", "shaderpacks"] {
        let root = game.join(kind);
        let imports = workspace
            .mods
            .iter()
            .filter(|m| m.kind == kind)
            .collect::<Vec<_>>();
        let create = !root.try_exists()?;
        if create && !direct {
            if imports.iter().any(|m| m.enabled) {
                bail!(
                    "{} is absent. Open the instance in {owner} and create its {kind} folder before preparing; LGMod will not create it or mount over worlds.",
                    root.display()
                );
            }
            continue;
        }
        if !create && (!root.is_dir() || root.symlink_metadata()?.file_type().is_symlink()) {
            bail!("Projection root must be a plain directory");
        }
        let baseline = if create {
            ObservedBaseline::absent(&root)?
        } else {
            ObservedBaseline::capture(&root)?
        };
        let mut files = Vec::new();
        let mut destinations = std::collections::BTreeSet::new();
        if kind == "mods" {
            let original = minecraft::inventory(instance)?;
            for jar in original.jars {
                let enabled = workspace
                    .external
                    .get(&jar.filename)
                    .copied()
                    .unwrap_or(jar.enabled);
                let active = jar
                    .filename
                    .strip_suffix(".disabled")
                    .unwrap_or(&jar.filename);
                if enabled {
                    if !destinations.insert(active.to_owned()) {
                        bail!("Duplicate active jar filename {active}");
                    }
                    if !jar.enabled {
                        let hash = hash_file(&jar.path)?;
                        let directory = paths.store_dir.join("minecraft").join(&hash);
                        fs::create_dir_all(&directory)?;
                        let source = directory.join("payload");
                        if !source.exists() {
                            fs::copy(&jar.path, &source)?;
                            fs::set_permissions(&source, fs::Permissions::from_mode(0o400))?;
                        }
                        if hash_file(&source)? != hash {
                            bail!("Stored external jar changed");
                        }
                        files.push(FileProjection {
                            destination: active.into(),
                            source: Some(source),
                            sha256: hash,
                        });
                    }
                } else if jar.enabled {
                    files.push(FileProjection {
                        destination: jar.filename.into(),
                        source: None,
                        sha256: String::new(),
                    });
                }
            }
        }
        for m in imports.into_iter().filter(|m| m.enabled) {
            if !destinations.insert(m.filename.clone()) || root.join(&m.filename).exists() {
                bail!(
                    "Destination {} already has a provider; remove or rename the duplicate import",
                    m.filename
                );
            }
            files.push(FileProjection {
                destination: m.filename.clone().into(),
                source: Some(m.source.clone()),
                sha256: m.sha256.clone(),
            });
        }
        roots.push(RootProjection {
            root,
            baseline,
            files,
            create,
        });
    }
    if roots.is_empty() {
        bail!("No existing mod/pack roots are available. Initialize the instance in {owner} first");
    }
    let launch_mode = backend.mode();
    let prism_executable = match backend {
        LaunchBackend::Prism { executable } => Some(executable),
        LaunchBackend::Direct => None,
    };
    let session_id = Uuid::new_v4().to_string();
    let session_dir = paths.sessions_dir.join(&session_id);
    fs::create_dir(&session_dir)?;
    fs::set_permissions(&session_dir, fs::Permissions::from_mode(0o700))?;
    let plan = Plan {
        session_id: session_id.clone(),
        token: Uuid::new_v4().to_string(),
        instance: instance.clone(),
        metadata_sha256: runtime::metadata_hash(instance)?,
        roots,
        store_root: paths.store_dir.canonicalize()?,
        reservation_dir: paths.reservations_dir.clone(),
        session_dir: session_dir.clone(),
        launch_mode,
        prism_executable,
        direct: None,
    };
    plan.validate()?;
    let path = session_dir.join("minecraft-plan.json");
    lgm_core::session_report::write_atomic(&path, &plan)?;
    workspace.prepared = Some(Prepared {
        session_id,
        sha256: hash_file(&path)?,
        warning_override: override_warnings,
        reviewed_warnings: Some(dependency_warnings(&inventory)?),
    });
    Ok(())
}
fn frozen_plan(paths: &AppPaths, prepared: &Prepared) -> Result<Plan> {
    let path = paths
        .sessions_dir
        .join(&prepared.session_id)
        .join("minecraft-plan.json");
    if hash_file(&path)? != prepared.sha256 {
        bail!("Frozen projection plan changed");
    }
    Ok(serde_json::from_reader(minecraft::plain_file(
        &path,
        32 * 1024 * 1024,
    )?)?)
}

fn dependency_warnings(inventory: &Inventory) -> Result<Vec<String>> {
    let mut warnings = inventory
        .issues
        .iter()
        .filter(|issue| issue.severity == "warning")
        .map(serde_json::to_string)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    warnings.sort();
    Ok(warnings)
}

fn prepared_plan(
    paths: &AppPaths,
    instance: &MinecraftInstance,
    workspace: &Workspace,
    inventory: &Inventory,
) -> Result<Plan> {
    let prepared = workspace
        .prepared
        .as_ref()
        .context("Prepare this instance before launching")?;
    let plan = frozen_plan(paths, prepared)?;
    if plan.instance.instance_directory != instance.instance_directory
        || plan.instance.game_id != instance.game_id
    {
        bail!("Frozen plan belongs to another instance");
    }
    plan.validate()?;
    if instances::launch_backend(instance, workspace.launcher, &workspace.launchers)
        .is_ok_and(|backend| backend.mode() != plan.launch_mode)
    {
        bail!("The launcher of this instance changed; prepare again");
    }
    let game = instance
        .game_directory
        .as_ref()
        .context("Missing game directory")?;
    for kind in ["mods", "resourcepacks", "shaderpacks"] {
        let root = game.join(kind);
        if root.try_exists()? != plan.roots.iter().any(|r| r.root == root && !r.create) {
            bail!("Instance mod/pack folders changed; prepare again");
        }
    }
    let warnings = dependency_warnings(inventory)?;
    if inventory
        .issues
        .iter()
        .any(|issue| issue.severity == "blocker")
        || (!warnings.is_empty()
            && (!prepared.warning_override
                || prepared.reviewed_warnings.as_ref() != Some(&warnings)))
    {
        bail!("Dependency state changed; review warnings and prepare again");
    }
    Ok(plan)
}

fn begin_session(
    paths: &AppPaths,
    instance: &MinecraftInstance,
    workspace: &mut Workspace,
    direct: impl FnOnce(&Path) -> Result<Option<DirectLaunch>>,
) -> Result<(Plan, Session)> {
    let inventory = inventory(paths, instance, workspace)?;
    let mut plan = prepared_plan(paths, instance, workspace, &inventory)?;
    let targets: BTreeMap<_, _> = jar_targets(&inventory, workspace).into_iter().collect();
    workspace.modrinth.retain(|id, record| {
        targets
            .get(id)
            .is_some_and(|path| record.identity.is_none() || record.current(path))
    });
    // Preparation is a reusable loadout. Mount identities, logs and recovery
    // records belong to a fresh session on every launch, never to its template.
    plan.session_id = Uuid::new_v4().to_string();
    plan.token = Uuid::new_v4().to_string();
    plan.session_dir = paths.sessions_dir.join(&plan.session_id);
    plan.direct = direct(&plan.session_dir)?;
    fs::create_dir(&plan.session_dir)?;
    fs::set_permissions(&plan.session_dir, fs::Permissions::from_mode(0o700))?;
    let path = plan.session_dir.join("minecraft-plan.json");
    lgm_core::session_report::write_atomic(&path, &plan)?;
    let state = Session {
        id: plan.session_id.clone(),
        state: "starting".into(),
        updated_at: runtime::now(),
        plan_sha256: hash_file(&path)?,
        direct: plan.direct.is_some(),
        ..Default::default()
    };
    lgm_core::session_report::write_atomic(&plan.session_dir.join("minecraft-state.json"), &state)?;
    workspace.sessions.push(plan.session_id.clone());
    workspace.frozen_inventory = Some(inventory);
    Ok((plan, state))
}
/// Starts the process that owns this session from now on. It gets the account's
/// token through its input, and nowhere else.
fn start_worker(plan: &Plan, state: Session, token: Option<&Secret>) -> Result<()> {
    let result = (|| -> Result<()> {
        let worker = crate::worker_executable()?;
        let log = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(plan.session_dir.join("minecraft-worker.log"))?;
        let mut command = Command::new(worker);
        without_secrets(&mut command)
            .arg("--minecraft-session")
            .arg(plan.session_dir.join("minecraft-plan.json"))
            .arg(&state.plan_sha256)
            .stdin(if token.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::from(log.try_clone()?))
            .stderr(Stdio::from(log));
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command.spawn()?;
        // Dropping the pipe ends the input. A worker that got no token cleans
        // up and reports that by itself.
        if let (Some(token), Some(mut input)) = (token, child.stdin.take())
            && let Err(error) = input.write_all(token.expose().as_bytes())
        {
            tracing::warn!(%error, "the session worker did not accept the sign-in");
        }
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    })();
    if let Err(error) = &result {
        let state = Session {
            state: "failed".into(),
            detail: format!("Start Minecraft session worker: {error:#}"),
            ..state
        };
        lgm_core::session_report::write_atomic(
            &plan.session_dir.join("minecraft-state.json"),
            &state,
        )?;
    }
    result
}

/// Finds problems that would stop a launch before any time is spent on it.
pub(crate) fn ready_to_launch(
    paths: &AppPaths,
    database: &Database,
    request: &StartMinecraftLaunchRequest,
) -> Result<MinecraftInstance> {
    let _lock = lock()?;
    let instance = instances::resolve(paths, &request.game_id, &request.instances_directory)?;
    adoption::ensure_none(database, instance.game_id.as_str())?;
    let workspace = load(database, &instance)?;
    if !matches!(
        instances::launch_backend(&instance, workspace.launcher, &workspace.launchers)?,
        LaunchBackend::Direct
    ) {
        bail!(
            "This instance is launched through {}",
            instance.origin().owner()
        );
    }
    ensure_idle(paths, &instance, &workspace)?;
    let inventory = inventory(paths, &instance, &workspace)?;
    prepared_plan(paths, &instance, &workspace, &inventory)?;
    Ok(instance)
}

/// Records the launch Operation, which keeps every change away from the
/// instance until the session does. `start` gets the instance's identity.
pub(crate) fn reserve_launch<T>(
    paths: &AppPaths,
    database: &Database,
    request: &StartMinecraftLaunchRequest,
    start: impl FnOnce(&str) -> Result<T>,
) -> Result<T> {
    let _lock = lock()?;
    let instance = instances::resolve(paths, &request.game_id, &request.instances_directory)?;
    adoption::ensure_none(database, instance.game_id.as_str())?;
    ensure_idle(paths, &instance, &load(database, &instance)?)?;
    start(instance.game_id.as_str())
}

/// Begins a session once everything is installed. Returns its identity.
pub(crate) fn launch_direct(
    paths: &AppPaths,
    database: &Database,
    request: &StartMinecraftLaunchRequest,
    installed: &Installed,
    credentials: &LaunchCredentials,
) -> Result<String> {
    let _lock = lock()?;
    let instance = instances::resolve(paths, &request.game_id, &request.instances_directory)?;
    adoption::ensure_none(database, instance.game_id.as_str())?;
    let mut workspace = load(database, &instance)?;
    ensure_idle(paths, &instance, &workspace)?;
    let settings = launch_settings(database, &instance)?;
    let (plan, state) = begin_session(paths, &instance, &mut workspace, |directory| {
        minecraft_launch::command(
            paths,
            &instance,
            &settings,
            installed,
            credentials,
            directory,
        )
        .map(Some)
    })?;
    if instance.origin() != Origin::Native {
        workspace.last_played = runtime::now();
    }
    // Persist intent before spawning, so daemon death cannot lose a launch.
    save(database, &instance, &workspace)?;
    start_worker(&plan, state, Some(&credentials.access_token))?;
    Ok(plan.session_id)
}

pub(crate) fn has_session(database: &Database, game_id: &str, session_id: &str) -> Result<bool> {
    let Some((_, json)) = database.minecraft_workspace(game_id)? else {
        return Ok(false);
    };
    let workspace: Workspace = serde_json::from_str(&json)?;
    Ok(workspace.sessions.iter().any(|id| id == session_id))
}

pub fn execute(
    paths: &AppPaths,
    database: &Database,
    request: MinecraftWorkspaceRequest,
) -> Result<String> {
    let _lock = lock()?;
    let instance = instance(paths, &request)?;
    let mut workspace = load(database, &instance)?;
    if request.action != "inspect" && request.action != "recover" {
        adoption::ensure_none(database, instance.game_id.as_str())?;
        minecraft_launch::ensure_none(database, instance.game_id.as_str())?;
        ensure_idle(paths, &instance, &workspace)?;
    }
    match request.action.as_str() {
        "inspect" => {}
        "import" => import(paths, &instance, &mut workspace, &request)?,
        "add_download" => downloads::add(paths, &instance, &mut workspace, &request)?,
        "skip_download" => downloads::skip(&mut workspace, &request.mod_id)?,
        "enable" => {
            if let Some(m) = workspace.mods.iter_mut().find(|m| m.id == request.mod_id) {
                m.enabled = request.enabled;
            } else {
                let original = minecraft::inventory(&instance)?;
                let file = request
                    .mod_id
                    .strip_prefix("external:")
                    .context("Mod does not belong to this instance")?;
                if !original.jars.iter().any(|j| j.filename == file) {
                    bail!("External mod is no longer present");
                }
                workspace.external.insert(file.into(), request.enabled);
            }
            workspace.prepared = None;
        }
        "enable_all" => {
            // Resolve the complete instance before changing any state. Persist
            // all toggles together; UI search/filtering never scopes this action.
            let original = minecraft::inventory(&instance)?;
            workspace.external = original
                .jars
                .into_iter()
                .map(|jar| (jar.filename, request.enabled))
                .collect();
            for m in &mut workspace.mods {
                m.enabled = request.enabled;
            }
            workspace.prepared = None;
        }
        "remove" => {
            let index = workspace
                .mods
                .iter()
                .position(|m| m.id == request.mod_id)
                .context("Only LGMod imports can be removed; disable existing instance mods")?;
            workspace.mods.remove(index);
            workspace.prepared = None;
        }
        "save_configuration" => {
            let name = request.name.trim();
            if name.is_empty() || name.len() > 120 || name.chars().any(char::is_control) {
                bail!("Configuration name must be 1–120 characters");
            }
            if workspace.configurations.len() >= 128 {
                bail!("Too many saved configurations");
            }
            let external = minecraft::inventory(&instance)?
                .jars
                .into_iter()
                .map(|j| {
                    let enabled = workspace
                        .external
                        .get(&j.filename)
                        .copied()
                        .unwrap_or(j.enabled);
                    (j.filename, enabled)
                })
                .collect();
            let external_hashes = minecraft::inventory(&instance)?
                .jars
                .into_iter()
                .map(|jar| Ok((jar.filename, hash_file(&jar.path)?)))
                .collect::<Result<BTreeMap<_, _>>>()?;
            workspace.configurations.push(Configuration {
                id: Uuid::new_v4().to_string(),
                name: name.into(),
                states: workspace
                    .mods
                    .iter()
                    .map(|m| (m.id.clone(), m.enabled))
                    .collect(),
                external,
                external_hashes,
            });
        }
        "apply_configuration" => {
            let config = workspace
                .configurations
                .iter()
                .find(|c| c.id == request.mod_id)
                .context("Configuration does not belong to this instance")?
                .clone();
            if config
                .states
                .keys()
                .any(|id| !workspace.mods.iter().any(|m| &m.id == id))
            {
                bail!("Configuration references a removed import; no changes applied");
            }
            for m in workspace
                .mods
                .iter()
                .filter(|m| config.states.contains_key(&m.id))
            {
                if hash_file(&m.source)? != m.sha256 {
                    bail!("Configuration references changed payload bytes; no changes applied");
                }
            }
            let original = minecraft::inventory(&instance)?;
            if config
                .external
                .keys()
                .any(|file| !original.jars.iter().any(|j| &j.filename == file))
            {
                bail!("Configuration references missing external jars; no changes applied");
            }
            for jar in original
                .jars
                .iter()
                .filter(|jar| config.external.contains_key(&jar.filename))
            {
                if config.external_hashes.get(&jar.filename) != Some(&hash_file(&jar.path)?) {
                    bail!(
                        "Configuration references changed or unverified external jar bytes; no changes applied. Save a new loadout for the current files"
                    );
                }
            }
            for m in &mut workspace.mods {
                m.enabled = config.states.get(&m.id).copied().unwrap_or(false);
            }
            workspace.external = original
                .jars
                .into_iter()
                .map(|j| {
                    let enabled = config.external.get(&j.filename).copied().unwrap_or(false);
                    (j.filename, enabled)
                })
                .collect();
            workspace.prepared = None;
        }
        "delete_configuration" => {
            let index = workspace
                .configurations
                .iter()
                .position(|c| c.id == request.mod_id)
                .context("Configuration does not belong to this instance")?;
            workspace.configurations.remove(index);
        }
        "prepare" => prepare(paths, &instance, &mut workspace, request.override_warnings)?,
        "launch" => {
            if matches!(
                instances::launch_backend(&instance, workspace.launcher, &workspace.launchers)?,
                LaunchBackend::Direct
            ) {
                bail!("LGMod starts this instance itself, which needs an account; use Play");
            }
            let (plan, state) = begin_session(paths, &instance, &mut workspace, |_| Ok(None))?;
            // Persist intent before spawning, so daemon death cannot lose a launch.
            save(database, &instance, &workspace)?;
            start_worker(&plan, state, None)?;
        }
        "set_launcher" => {
            let choice = match request.name.as_str() {
                "" => None,
                "direct" => Some(Launcher::Direct),
                "prism" => Some(Launcher::Prism),
                other => bail!("Unknown launcher {other}"),
            };
            if choice == Some(Launcher::Prism) && !instance.capabilities().can_launch_prism {
                bail!("Only Prism's own instances can be started through Prism");
            }
            workspace.launcher = choice;
        }
        "recover" => {
            let session = current_session(paths, &workspace)?.context("No session to recover")?;
            if !matches!(
                session.state.as_str(),
                "recovery_required" | "failed" | "launching"
            ) {
                bail!("Only a pending launch or interrupted session can be recovered");
            }
            if !request.override_warnings {
                bail!(
                    "Confirm the instance is closed and any pending launch is cancelled before recovery"
                );
            }
            let plan = session_plan(paths, &session)?;
            if runtime::game_running(&plan)? {
                bail!("The instance is still running; close it before recovery");
            }
            if session.worker.as_ref().is_some_and(runtime::alive) {
                lgm_core::session_report::write_atomic(
                    &plan.session_dir.join("minecraft-recover.json"),
                    &true,
                )?;
            } else {
                let mut unchecked = lgmfs::minecraft::recover(&plan, &Redactor::default())?;
                abandoned::add_missed(&plan, &mut unchecked);
                let recovered = Session {
                    state: "finished".into(),
                    detail: format!(
                        "Interrupted session recovered; original instance files are visible. No captured state was published{}.",
                        unchecked.warning()
                    ),
                    updated_at: runtime::now(),
                    ..session
                };
                lgm_core::session_report::write_atomic(
                    &plan.session_dir.join("minecraft-state.json"),
                    &recovered,
                )?;
            }
        }
        _ => bail!("Unknown Minecraft workspace action"),
    }
    if request.action != "inspect" {
        save(database, &instance, &workspace)?;
    }
    let session = current_session(paths, &workspace)?;
    // Avoid reading a disconnected FUSE mount when the monitor has failed.
    let active = session
        .as_ref()
        .is_some_and(|s| !matches!(s.state.as_str(), "finished" | "failed"));
    let inventory = if active {
        workspace.frozen_inventory.clone().unwrap_or_default()
    } else {
        inventory(paths, &instance, &workspace)?
    };
    // Never validate the underlying baseline through a live or disconnected
    // projection. The persisted template is checked again after cleanup.
    let plan = if active {
        None
    } else {
        prepared_plan(paths, &instance, &workspace, &inventory).ok()
    };
    let (prepared, projection_roots) = if let Some(plan) = plan {
        (
            true,
            plan.roots
                .iter()
                .map(|r| r.root.display().to_string())
                .collect(),
        )
    } else {
        (false, vec![])
    };
    let modrinth_sources = jar_targets(&inventory, &workspace)
        .into_iter()
        .filter_map(|(id, path)| {
            let record = workspace.modrinth.get(&id)?;
            // Live sessions use the last known metadata, alongside frozen inventory;
            // idle views hide any match whose file identity has changed.
            (active || record.identity.is_none() || record.current(&path))
                .then(|| (id, record.source.clone()))
        })
        .collect();
    let backend = instances::launch_backend(&instance, workspace.launcher, &workspace.launchers);
    let launcher_settings = minecraft_launcher_settings::read(&instance)?;
    Ok(serde_json::to_string(&Snapshot {
        inventory,
        managed_mods: workspace.mods,
        manual_downloads: workspace.manual_downloads,
        manual_links: workspace.manual_links,
        configurations: workspace.configurations,
        prepared,
        projection_roots,
        session,
        can_launch: backend.is_ok(),
        launcher_choice: workspace.launcher,
        launcher: match &backend {
            Ok(LaunchBackend::Direct) => Some(Launcher::Direct),
            Ok(LaunchBackend::Prism { .. }) => Some(Launcher::Prism),
            Err(_) => None,
        },
        launcher_reason: backend
            .as_ref()
            .map(|backend| {
                instances::launcher_reason(
                    &instance,
                    workspace.launcher,
                    &workspace.launchers,
                    backend,
                )
            })
            .unwrap_or_default(),
        launch_problem: backend.as_ref().err().map(|error| format!("{error:#}")),
        launch_notes: match &backend {
            Ok(LaunchBackend::Direct) => launcher_settings.notes,
            _ => vec![],
        },
        launcher_settings: launcher_settings.runtime,
        adoption_operation: database
            .active_operation_of(adoption::KIND, instance.game_id.as_str())?
            .map(|operation| operation.id),
        launch_operation: database
            .active_operation_of(minecraft_launch::KIND, instance.game_id.as_str())?
            .map(|operation| operation.id),
        modrinth_sources,
        runtime_settings: runtime_settings(database, &instance)?,
        system_memory_mb: minecraft_runtime::system_memory_mb(),
    })?)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::{Value, json};
    pub(crate) fn paths(root: &Path) -> AppPaths {
        AppPaths {
            runtime_dir: root.join("runtime"),
            socket: root.join("runtime/lgmd.sock"),
            data_dir: root.join("data"),
            database: root.join("data/lgmd.db"),
            store_dir: root.join("data/store"),
            archives_dir: root.join("data/archives"),
            staging_dir: root.join("data/staging"),
            generations_dir: root.join("data/generations"),
            baseline_dir: root.join("data/baseline"),
            sessions_dir: root.join("data/sessions"),
            outputs_dir: root.join("data/outputs"),
            reservations_dir: root.join("runtime/reservations"),
        }
    }
    pub(crate) fn setup() -> (tempfile::TempDir, AppPaths, Database, PathBuf) {
        setup_in(tempfile::tempdir().unwrap())
    }
    pub(crate) fn setup_in(
        temp: tempfile::TempDir,
    ) -> (tempfile::TempDir, AppPaths, Database, PathBuf) {
        let root = temp.path();
        let paths = paths(root);
        for path in [
            &paths.runtime_dir,
            &paths.store_dir,
            &paths.archives_dir,
            &paths.staging_dir,
            &paths.generations_dir,
            &paths.baseline_dir,
            &paths.sessions_dir,
            &paths.outputs_dir,
            &paths.reservations_dir,
        ] {
            fs::create_dir_all(path).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let instances = root.join("PrismLauncher/instances");
        for id in ["1091500", "other"] {
            let instance = instances.join(id);
            fs::create_dir_all(instance.join("minecraft/mods")).unwrap();
            fs::create_dir_all(instance.join("minecraft/saves")).unwrap();
            fs::write(
                instance.join("minecraft/saves/world.dat"),
                b"unchanged world",
            )
            .unwrap();
            fs::write(
                instance.join("instance.cfg"),
                b"[General]\nname=Identical name\n",
            )
            .unwrap();
            fs::write(instance.join("mmc-pack.json"),br#"{"formatVersion":1,"components":[{"uid":"net.minecraft","version":"1.21.1"},{"uid":"net.fabricmc.fabric-loader","version":"0.16.0"}]}"#).unwrap();
        }
        let database = Database::open(&paths.database).unwrap();
        (temp, paths, database, instances)
    }
    fn deletion_request(
        root: &Path,
        id: &str,
    ) -> lgm_proto::daemon::DeleteMinecraftInstanceRequest {
        lgm_proto::daemon::DeleteMinecraftInstanceRequest {
            instances_directory: root.display().to_string(),
            instance_id: id.into(),
            instance_directory: root.join(id).display().to_string(),
            game_id: String::new(),
        }
    }

    #[test]
    fn native_deletion_uses_its_own_root_and_every_existing_guard() {
        let (temp, paths, db, external) = setup();
        let create = |name: &str| {
            minecraft_native::create(
                &minecraft_native::instances_directory(&paths.data_dir),
                &minecraft_native::NewInstance {
                    name: name.into(),
                    minecraft_version: "1.21.1".into(),
                    loader: None,
                },
                |_| Ok(true),
            )
            .unwrap()
        };
        let (doomed, kept) = (create("Doomed"), create("Kept"));
        let request =
            |instance: &MinecraftInstance| lgm_proto::daemon::DeleteMinecraftInstanceRequest {
                instances_directory: external.display().to_string(),
                instance_id: instance.instance_id.clone(),
                instance_directory: instance.instance_directory.display().to_string(),
                game_id: instance.game_id.to_string(),
            };
        let mut mismatched = request(&doomed);
        mismatched.game_id = kept.game_id.to_string();
        let mut stale = request(&doomed);
        stale.instance_directory = kept.instance_directory.display().to_string();
        let mut external_identity = deletion_request(&external, "other");
        external_identity.game_id = "curseforge:other".into();
        for invalid in [mismatched, stale, external_identity] {
            assert!(
                delete_instance_with(&paths, &db, invalid, |_| panic!(
                    "invalid target reached Trash"
                ))
                .is_err()
            );
        }
        let reservations =
            lgmfs::reservation::ReservationStore::open(&paths.reservations_dir).unwrap();
        let mods = doomed.game_directory.as_ref().unwrap().join("mods");
        reservations.acquire("held", "token", &[mods]).unwrap();
        assert!(
            delete_instance_with(&paths, &db, request(&doomed), |_| panic!(
                "reserved folder reached Trash"
            ))
            .is_err()
        );
        reservations.release("held", "token").unwrap();
        let trashed = temp.path().join("trashed");
        delete_instance_with(&paths, &db, request(&doomed), |directory| {
            assert_eq!(directory, doomed.instance_directory);
            fs::rename(directory, &trashed)?;
            Ok(())
        })
        .unwrap();
        assert!(trashed.join("instance.json").is_file());
        assert!(kept.instance_directory.is_dir());
        assert!(external.join("other").is_dir());
    }

    #[test]
    fn instance_deletion_moves_only_the_selected_native_or_external_folder() {
        let (temp, paths, db, root) = setup();
        let external = root.join("external");
        fs::create_dir_all(external.join("saves")).unwrap();
        fs::write(
            external.join("minecraftinstance.json"),
            br#"{"gameTypeID":432,"name":"Identical name","gameVersion":"1.21.1"}"#,
        )
        .unwrap();
        fs::write(external.join("saves/world.dat"), b"external world").unwrap();
        for id in ["1091500", "external"] {
            let retained = temp.path().join(format!("trashed-{id}"));
            delete_instance_with(&paths, &db, deletion_request(&root, id), |directory| {
                fs::rename(directory, &retained)?;
                Ok(())
            })
            .unwrap();
            assert!(!root.join(id).exists());
            let world = if id == "external" {
                "saves/world.dat"
            } else {
                "minecraft/saves/world.dat"
            };
            assert!(retained.join(world).is_file());
            assert!(root.join("other/minecraft/saves/world.dat").is_file());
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
    fn instance_deletion_rejects_traversal_stale_paths_links_and_unknown_folders() {
        let (_temp, paths, db, root) = setup();
        fs::create_dir(root.join("unknown")).unwrap();
        fs::create_dir(root.join(".tmp")).unwrap();
        std::os::unix::fs::symlink(root.join("other"), root.join("alias")).unwrap();
        let mut stale = deletion_request(&root, "1091500");
        stale.instance_directory = root.join("other").display().to_string();
        for request in [
            stale,
            deletion_request(&root, "../other"),
            deletion_request(&root, "/"),
            deletion_request(&root, "alias"),
            deletion_request(&root, "unknown"),
            deletion_request(&root, ".tmp"),
        ] {
            assert!(
                delete_instance_with(&paths, &db, request, |_| panic!(
                    "invalid target reached Trash"
                ))
                .is_err()
            );
        }
        assert!(root.join("1091500/minecraft/saves/world.dat").is_file());
        assert!(root.join("other/minecraft/saves/world.dat").is_file());
    }

    #[test]
    fn instance_deletion_blocks_unresolved_sessions_and_reserved_descendants() {
        let (_temp, paths, db, root) = setup();
        let workspace = Workspace {
            sessions: vec!["interrupted".into()],
            ..Default::default()
        };
        db.save_minecraft_workspace(
            "prism:1091500",
            root.join("1091500").to_str().unwrap(),
            &serde_json::to_string(&workspace).unwrap(),
        )
        .unwrap();
        assert!(
            delete_instance_with(&paths, &db, deletion_request(&root, "1091500"), |_| panic!(
                "unresolved session reached Trash"
            ))
            .is_err()
        );
        let reservations =
            lgmfs::reservation::ReservationStore::open(&paths.reservations_dir).unwrap();
        reservations
            .acquire("held", "token", &[root.join("other/minecraft/mods")])
            .unwrap();
        assert!(
            delete_instance_with(&paths, &db, deletion_request(&root, "other"), |_| panic!(
                "reserved folder reached Trash"
            ))
            .is_err()
        );
        reservations.release("held", "token").unwrap();
        assert!(root.join("other/minecraft/saves/world.dat").is_file());
    }

    #[test]
    fn instance_deletion_failure_preserves_files_and_releases_its_reservation() {
        let (_temp, paths, db, root) = setup();
        let error = delete_instance_with(&paths, &db, deletion_request(&root, "1091500"), |_| {
            bail!("Trash is unavailable")
        })
        .unwrap_err();
        assert!(error.to_string().contains("Trash is unavailable"));
        assert_eq!(
            fs::read(root.join("1091500/minecraft/saves/world.dat")).unwrap(),
            b"unchanged world"
        );
        assert!(
            lgmfs::reservation::ReservationStore::open(&paths.reservations_dir)
                .unwrap()
                .list()
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn instance_deletion_blocks_a_running_java_process() {
        let (temp, paths, db, root) = setup();
        let java = temp.path().join("java");
        fs::copy("/bin/sleep", &java).unwrap();
        struct Stop(std::process::Child);
        impl Drop for Stop {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let _child = Stop(
            Command::new(&java)
                .arg("60")
                .current_dir(root.join("1091500/minecraft"))
                .spawn()
                .unwrap(),
        );
        let error = delete_instance_with(&paths, &db, deletion_request(&root, "1091500"), |_| {
            panic!("running game reached Trash")
        })
        .unwrap_err();
        assert!(error.to_string().contains("running"));
    }

    #[test]
    fn instance_deletion_moves_fixture_to_system_trash() {
        if let Some(data) = std::env::var_os("LGM_TEST_INSTANCE_TRASH_ROOT") {
            let (_temp, paths, db, root) = setup();
            delete_instance(&paths, &db, deletion_request(&root, "1091500")).unwrap();
            let trash = PathBuf::from(data).join("Trash");
            assert!(!root.join("1091500").exists());
            assert_eq!(
                fs::read(trash.join("files/1091500/minecraft/saves/world.dat")).unwrap(),
                b"unchanged world"
            );
            assert!(trash.join("info/1091500.trashinfo").is_file());
            assert!(root.join("other/minecraft/saves/world.dat").is_file());
            return;
        }
        // Isolate Trash environment changes in a child; never mutate the test
        // runner's environment or use the user's real Trash/instance folders.
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        fs::create_dir_all(&data).unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "minecraft_workspace::tests::instance_deletion_moves_fixture_to_system_trash",
                "--nocapture",
            ])
            .env("LGM_TEST_INSTANCE_TRASH_ROOT", &data)
            .env("XDG_DATA_HOME", &data)
            .env("HOME", temp.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn request(root: &Path, action: &str) -> MinecraftWorkspaceRequest {
        MinecraftWorkspaceRequest {
            game_id: "prism:1091500".into(),
            instances_directory: root.display().to_string(),
            action: action.into(),
            ..Default::default()
        }
    }
    fn run(paths: &AppPaths, db: &Database, r: MinecraftWorkspaceRequest) -> Value {
        serde_json::from_str(&execute(paths, db, r).unwrap()).unwrap()
    }
    pub(crate) fn write_jar(path: &Path, id: &str, dependencies: Value) {
        let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
        zip.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(
            &serde_json::to_vec(
                &json!({"id":id,"version":"1.0.0","name":id,"depends":dependencies}),
            )
            .unwrap(),
        )
        .unwrap();
        zip.finish().unwrap();
    }

    pub(crate) fn write_curseforge(root: &Path, id: &str) -> PathBuf {
        let directory = root.join(id);
        fs::create_dir_all(directory.join("mods")).unwrap();
        fs::write(directory.join("minecraftinstance.json"), br#"{"gameTypeID":432,"name":"Pack","gameVersion":"1.21.1","baseModLoader":{"name":"fabric-0.16.0-1.21.1","forgeVersion":"0.16.0"}}"#).unwrap();
        directory
    }

    #[test]
    fn curseforge_instances_have_their_own_workspace_and_untouched_metadata() {
        let (temp, paths, db, root) = setup();
        let directory = write_curseforge(&root, "pack");
        let metadata = fs::read(directory.join("minecraftinstance.json")).unwrap();
        write_jar(&directory.join("mods/original.jar"), "original", json!({}));
        let imported = temp.path().join("imported.jar");
        write_jar(&imported, "imported", json!({"minecraft":"1.21.1"}));
        let on_pack = |action: &str| MinecraftWorkspaceRequest {
            game_id: "curseforge:pack".into(),
            ..request(&root, action)
        };
        let mut import = on_pack("import");
        import.path = imported.display().to_string();
        import.payload_kind = "mods".into();
        run(&paths, &db, import);
        let mut disable = on_pack("enable");
        disable.mod_id = "external:original.jar".into();
        let snapshot = run(&paths, &db, disable);
        assert_eq!(snapshot["managedMods"][0]["filename"], "imported.jar");
        assert_eq!(snapshot["inventory"]["jars"][0]["enabled"], false);
        assert_eq!(snapshot["inventory"]["issues"], json!([]));
        // Launched in place: the two missing folders are only planned.
        assert_eq!(snapshot["launcher"], "direct");
        let snapshot = run(&paths, &db, on_pack("prepare"));
        assert_eq!(snapshot["prepared"], true);
        assert_eq!(snapshot["projectionRoots"].as_array().unwrap().len(), 3);
        assert!(!directory.join("resourcepacks").exists());
        let mut through_prism = on_pack("set_launcher");
        through_prism.name = "prism".into();
        assert!(execute(&paths, &db, through_prism).is_err());
        assert_eq!(
            fs::read(directory.join("minecraftinstance.json")).unwrap(),
            metadata
        );
        assert!(!directory.join("mods/imported.jar").exists());
        assert!(db.minecraft_workspace("prism:pack").unwrap().is_none());
        for (id, reason) in [
            ("prism:pack", "missing"),
            ("minecraft:pack", "missing"),
            ("steam:1091500", "Minecraft instance identity"),
        ] {
            let mut foreign = on_pack("inspect");
            foreign.game_id = id.into();
            let error = execute(&paths, &db, foreign).unwrap_err().to_string();
            assert!(error.contains(reason), "{id}: {error}");
        }
    }

    #[test]
    fn curseforge_deletion_waits_for_its_own_unresolved_session() {
        let (_temp, paths, db, root) = setup();
        let directory = write_curseforge(&root, "pack");
        let workspace = Workspace {
            sessions: vec!["interrupted".into()],
            ..Default::default()
        };
        db.save_minecraft_workspace(
            "curseforge:pack",
            directory.to_str().unwrap(),
            &serde_json::to_string(&workspace).unwrap(),
        )
        .unwrap();
        let error = delete_instance_with(&paths, &db, deletion_request(&root, "pack"), |_| {
            panic!("unresolved session reached Trash")
        })
        .unwrap_err();
        assert!(error.to_string().contains("finish or recover it"));
    }

    // A frozen loadout fixture uses no installed launcher and never spawns a
    // worker, mounts a directory or starts a game.
    fn prepared_fixture(paths: &AppPaths, instances: &Path) -> (MinecraftInstance, Workspace) {
        let instance = instance(paths, &request(instances, "inspect")).unwrap();
        let session_id = Uuid::new_v4().to_string();
        let session_dir = paths.sessions_dir.join(&session_id);
        fs::create_dir(&session_dir).unwrap();
        let root = instance.game_directory.as_ref().unwrap().join("mods");
        let plan = Plan {
            session_id: session_id.clone(),
            token: Uuid::new_v4().to_string(),
            instance: instance.clone(),
            metadata_sha256: runtime::metadata_hash(&instance).unwrap(),
            roots: vec![RootProjection {
                baseline: ObservedBaseline::capture(&root).unwrap(),
                root,
                files: vec![],
                create: false,
            }],
            store_root: paths.store_dir.canonicalize().unwrap(),
            reservation_dir: paths.reservations_dir.clone(),
            session_dir: session_dir.clone(),
            launch_mode: lgm_core::integration::LaunchMode::MinecraftDirect,
            prism_executable: None,
            direct: None,
        };
        let path = session_dir.join("minecraft-plan.json");
        lgm_core::session_report::write_atomic(&path, &plan).unwrap();
        let mut workspace = Workspace::default();
        workspace.prepared = Some(Prepared {
            session_id,
            sha256: hash_file(&path).unwrap(),
            warning_override: true,
            reviewed_warnings: Some(
                dependency_warnings(&inventory(paths, &instance, &workspace).unwrap()).unwrap(),
            ),
        });
        (instance, workspace)
    }

    /// A direct launch whose worker died. Returns the game folder and the
    /// session's state file.
    pub fn interrupted_session(
        paths: &AppPaths,
        database: &Database,
        instances: &Path,
    ) -> (PathBuf, PathBuf) {
        let (instance, mut workspace) = prepared_fixture(paths, instances);
        let id = workspace.prepared.as_ref().unwrap().session_id.clone();
        let path = paths.sessions_dir.join(&id).join("minecraft-plan.json");
        let mut plan: Plan = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        plan.direct = Some(DirectLaunch {
            java: "/fixture/java".into(),
            java_major: 21,
            jvm_arguments: vec![],
            main_class: "Main".into(),
            game_arguments: vec![],
            natives: vec![],
            natives_directory: plan.session_dir.join("natives"),
            resources: vec![],
        });
        lgm_core::session_report::write_atomic(&path, &plan).unwrap();
        let mut worker = Command::new("true").spawn().unwrap();
        let process = runtime::process(worker.id()).unwrap();
        worker.wait().unwrap();
        let state = Session {
            id: id.clone(),
            state: "running".into(),
            worker: Some(process),
            game_folder: runtime::folder_identity(plan.instance.game_directory.as_ref().unwrap())
                .ok(),
            plan_sha256: hash_file(&path).unwrap(),
            updated_at: runtime::now(),
            ..Default::default()
        };
        let file = plan.session_dir.join("minecraft-state.json");
        lgm_core::session_report::write_atomic(&file, &state).unwrap();
        workspace.sessions = vec![id];
        save(database, &instance, &workspace).unwrap();
        (instance.game_directory.unwrap(), file)
    }

    /// Freezes and starts a session below `root`; returns its directory.
    pub fn started_session(paths: &AppPaths, root: &Path) -> PathBuf {
        let instances = root.join("instances");
        let folder = instances.join("1091500");
        fs::create_dir_all(folder.join("minecraft/mods")).unwrap();
        fs::write(folder.join("instance.cfg"), b"[General]\nname=Fixture\n").unwrap();
        fs::write(
            folder.join("mmc-pack.json"),
            br#"{"formatVersion":1,"components":[{"uid":"net.minecraft","version":"1.21.1"}]}"#,
        )
        .unwrap();
        let (instance, mut workspace) = prepared_fixture(paths, &instances);
        let (plan, _) = begin_session(paths, &instance, &mut workspace, |_| Ok(None)).unwrap();
        plan.session_dir
    }

    #[test]
    fn legacy_forge_metadata_warnings_use_review_gates_and_do_not_hide_server_plugins() {
        let (_temp, paths, _database, instances) = setup();
        let folder = instances.join("1091500");
        fs::write(folder.join("mmc-pack.json"), br#"{"formatVersion":1,"components":[{"uid":"net.minecraft","version":"1.12.2"},{"uid":"net.minecraftforge","version":"14.23.0.2491"}]}"#).unwrap();
        let make_jar = |name: &str, descriptor: &str, data: &[u8]| {
            let mut zip = zip::ZipWriter::new(
                fs::File::create(folder.join("minecraft/mods").join(name)).unwrap(),
            );
            zip.start_file(descriptor, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(data).unwrap();
            zip.finish().unwrap();
        };
        make_jar(
            "legacy.jar",
            "mcmod.info",
            br#"[{"modid":"legacy","name":"Legacy","version":"1.0"}]"#,
        );
        let (instance, mut workspace) = prepared_fixture(&paths, &instances);
        let report = inventory(&paths, &instance, &workspace).unwrap();
        assert_eq!(report.jars[0].mods[0].name, "Legacy");
        assert!(
            report
                .issues
                .iter()
                .all(|issue| issue.severity == "warning")
        );
        assert!(
            prepare(&paths, &instance, &mut workspace, false)
                .unwrap_err()
                .to_string()
                .contains("Review compatibility warnings")
        );
        assert!(prepared_plan(&paths, &instance, &workspace, &report).is_ok());
        make_jar(
            "server.jar",
            "plugin.yml",
            b"name: ServerPlugin\nmain: example.Server",
        );
        assert!(
            prepare(&paths, &instance, &mut workspace, true)
                .unwrap_err()
                .to_string()
                .contains("Resolve missing dependencies")
        );
        workspace.external.insert("server.jar".into(), false);
        let filtered = inventory(&paths, &instance, &workspace).unwrap();
        assert!(
            !filtered
                .issues
                .iter()
                .any(|issue| issue.severity == "blocker")
        );
        assert!(folder.join("minecraft/mods/server.jar").is_file());
        assert_eq!(
            fs::read(folder.join("minecraft/saves/world.dat")).unwrap(),
            b"unchanged world"
        );
    }

    #[tokio::test]
    async fn modrinth_identification_is_exact_cached_persistent_and_keeps_preparation_and_originals()
     {
        let (_temp, paths, database, instances) = setup();
        let root = instances.join("1091500/minecraft/mods");
        write_jar(&root.join("renamed.jar"), "original", json!({}));
        fs::copy(
            root.join("renamed.jar"),
            root.join("duplicate.jar.disabled"),
        )
        .unwrap();
        write_jar(&root.join("unknown.jar"), "unknown", json!({}));
        let (instance, workspace) = prepared_fixture(&paths, &instances);
        save(&database, &instance, &workspace).unwrap();
        let before = serde_json::to_value(&workspace).unwrap();
        let file_hashes: BTreeMap<_, _> = fs::read_dir(&root)
            .unwrap()
            .map(|p| {
                let path = p.unwrap().path();
                let hash = hash_file(&path).unwrap();
                (path, hash)
            })
            .collect();
        let hash = modrinth::identity(&root.join("renamed.jar"))
            .unwrap()
            .sha512;
        let (endpoint, server) = modrinth::tests::server(vec![
            (
                200,
                String::new(),
                json!({hash.clone():modrinth::tests::version(&hash)}).to_string(),
            ),
            (
                200,
                String::new(),
                json!([{"id":"Project1","title":"Confirmed project"}]).to_string(),
            ),
        ]);
        let (paths, database) = (Arc::new(paths), Arc::new(database));
        let request = request(&instances, "identify_sources");
        let result: Value = serde_json::from_str(
            &identify_with_api(
                paths.clone(),
                database.clone(),
                request.clone(),
                modrinth::Api::at(&endpoint).unwrap(),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(result["prepared"], true);
        assert_eq!(
            result["modrinthSources"]["external:renamed.jar"]["version"]["projectId"],
            "Project1"
        );
        assert_eq!(
            result["modrinthSources"]["external:duplicate.jar.disabled"]["version"]["projectId"],
            "Project1"
        );
        assert!(result["modrinthSources"]["external:unknown.jar"]["version"].is_null());
        assert!(
            result["modrinthSources"]["external:unknown.jar"]["checkedAt"]
                .as_u64()
                .unwrap()
                > 0
        );
        let requests = server.join().unwrap();
        let body: Value =
            serde_json::from_str(requests[0].split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(body["hashes"].as_array().unwrap().len(), 2);
        assert!(!requests[0].contains("renamed.jar"));
        assert!(!requests[0].contains(root.to_str().unwrap()));
        let mut after: Value = serde_json::from_str(
            &database
                .minecraft_workspace(instance.game_id.as_str())
                .unwrap()
                .unwrap()
                .1,
        )
        .unwrap();
        after["modrinth"] = json!({});
        assert_eq!(after, before);
        for (file, hash) in &file_hashes {
            assert_eq!(hash_file(file).unwrap(), *hash);
        }
        assert!(
            database
                .minecraft_workspace("prism:other")
                .unwrap()
                .is_none()
        );
        // Cached matches and negatives perform no HTTP, including after reopen.
        drop(database);
        let database = Arc::new(Database::open(&paths.database).unwrap());
        let cached: Value = serde_json::from_str(
            &identify_with_api(
                paths.clone(),
                database.clone(),
                request,
                modrinth::Api::at("http://127.0.0.1:1").unwrap(),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(cached["modrinthSources"], result["modrinthSources"]);
        assert_eq!(cached["prepared"], true);
        // A failed refresh preserves the exact old match, its timestamp and plan.
        let mut workspace = load(&database, &instance).unwrap();
        let old = workspace.modrinth.get_mut("external:renamed.jar").unwrap();
        old.source.checked_at = 1;
        old.source.attempted_at = 1;
        save(&database, &instance, &workspace).unwrap();
        let (endpoint, server) = modrinth::tests::server(vec![(503, String::new(), "{}".into())]);
        let mut refresh = super::tests::request(&instances, "refresh_sources");
        refresh.mod_id = "external:renamed.jar".into();
        let refreshed: Value = serde_json::from_str(
            &identify_with_api(
                paths.clone(),
                database.clone(),
                refresh,
                modrinth::Api::at(&endpoint).unwrap(),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        server.join().unwrap();
        assert_eq!(refreshed["prepared"], true);
        let source = &refreshed["modrinthSources"]["external:renamed.jar"];
        assert_eq!(
            source["version"],
            result["modrinthSources"]["external:renamed.jar"]["version"]
        );
        assert_eq!(source["checkedAt"], 1);
        assert!(source["error"].as_str().unwrap().contains("503"));
        write_jar(&root.join("renamed.jar"), "changed", json!({}));
        let changed = run(
            &paths,
            &database,
            super::tests::request(&instances, "inspect"),
        );
        assert!(
            changed["modrinthSources"]
                .get("external:renamed.jar")
                .is_none()
        );
        assert_eq!(changed["prepared"], false);
    }

    #[test]
    fn identification_merge_preserves_concurrent_edits_and_skips_changed_or_removed_files() {
        let (_temp, paths, database, instances) = setup();
        let jar = instances.join("1091500/minecraft/mods/original.jar");
        write_jar(&jar, "original", json!({}));
        let (instance, workspace) = prepared_fixture(&paths, &instances);
        save(&database, &instance, &workspace).unwrap();
        let identification =
            collect_identification(&paths, &database, &request(&instances, "identify_sources"))
                .unwrap();
        let mut toggle = request(&instances, "enable");
        toggle.mod_id = "external:original.jar".into();
        toggle.enabled = false;
        run(&paths, &database, toggle);
        publish_identification(&paths, &database, identification).unwrap();
        let workspace = load(&database, &instance).unwrap();
        assert!(workspace.prepared.is_none());
        assert!(!workspace.external["original.jar"]);
        let identification =
            collect_identification(&paths, &database, &request(&instances, "refresh_sources"))
                .unwrap();
        write_jar(&jar, "replacement", json!({}));
        publish_identification(&paths, &database, identification).unwrap();
        let result = run(&paths, &database, request(&instances, "inspect"));
        assert!(
            result["modrinthSources"]
                .get("external:original.jar")
                .is_none()
        );
        let identification =
            collect_identification(&paths, &database, &request(&instances, "refresh_sources"))
                .unwrap();
        fs::remove_file(jar).unwrap();
        publish_identification(&paths, &database, identification).unwrap();
        assert!(load(&database, &instance).unwrap().modrinth.is_empty());
    }

    #[test]
    fn identification_refuses_corrupt_imports_foreign_mods_and_unresolved_sessions() {
        let (temp, paths, database, instances) = setup();
        let jar = temp.path().join("import.jar");
        write_jar(&jar, "original", json!({}));
        let mut import = request(&instances, "import");
        import.path = jar.display().to_string();
        import.payload_kind = "mods".into();
        let imported = run(&paths, &database, import);
        let id = imported["managedMods"][0]["id"].as_str().unwrap();
        let source = Path::new(imported["managedMods"][0]["source"].as_str().unwrap());
        fs::set_permissions(source, fs::Permissions::from_mode(0o600)).unwrap();
        write_jar(source, "corrupted", json!({}));
        let identification =
            collect_identification(&paths, &database, &request(&instances, "identify_sources"))
                .unwrap();
        assert_eq!(identification.targets.len(), 1);
        assert!(identification.targets[0].2.identity.is_none());
        assert!(
            identification.targets[0]
                .2
                .source
                .error
                .as_ref()
                .unwrap()
                .contains("SHA-256")
        );
        let mut foreign = request(&instances, "identify_sources");
        foreign.game_id = "prism:other".into();
        foreign.mod_id = id.into();
        assert!(collect_identification(&paths, &database, &foreign).is_err());
        let instance = instance(&paths, &request(&instances, "inspect")).unwrap();
        let mut workspace = load(&database, &instance).unwrap();
        let session_id = Uuid::new_v4().to_string();
        let directory = paths.sessions_dir.join(&session_id);
        fs::create_dir(&directory).unwrap();
        lgm_core::session_report::write_atomic(
            &directory.join("minecraft-state.json"),
            &Session {
                id: session_id.clone(),
                state: "recovery_required".into(),
                updated_at: runtime::now(),
                ..Default::default()
            },
        )
        .unwrap();
        workspace.sessions.push(session_id);
        save(&database, &instance, &workspace).unwrap();
        assert!(
            collect_identification(&paths, &database, &request(&instances, "identify_sources"))
                .is_err()
        );
    }

    #[test]
    fn prepared_loadout_survives_sessions_and_database_reopen_with_fresh_session_identities() {
        let (_temp, paths, database, instances) = setup();
        let jar = instances.join("1091500/minecraft/mods/original.jar");
        write_jar(&jar, "original", json!({}));
        let original = fs::read(&jar).unwrap();
        let (instance, mut workspace) = prepared_fixture(&paths, &instances);
        let template = frozen_plan(&paths, workspace.prepared.as_ref().unwrap()).unwrap();
        let template_json = serde_json::to_value(&workspace.prepared).unwrap();
        save(&database, &instance, &workspace).unwrap();
        let mut previous = template.clone();
        let mut database = database;
        for _ in 0..2 {
            assert_eq!(
                run(&paths, &database, request(&instances, "inspect"))["prepared"],
                true
            );
            ensure_idle(&paths, &instance, &workspace).unwrap();
            let (plan, state) =
                begin_session(&paths, &instance, &mut workspace, |_| Ok(None)).unwrap();
            assert_ne!(plan.session_id, previous.session_id);
            assert_ne!(plan.token, previous.token);
            assert_ne!(plan.session_dir, previous.session_dir);
            assert_eq!(
                hash_file(&plan.session_dir.join("minecraft-plan.json")).unwrap(),
                state.plan_sha256
            );
            assert_ne!(
                state.plan_sha256,
                workspace.prepared.as_ref().unwrap().sha256
            );
            save(&database, &instance, &workspace).unwrap();
            assert!(ensure_idle(&paths, &instance, &workspace).is_err());
            // Simulate a mounted view differing from the original. Inspect must
            // use frozen inventory and avoid revalidating the reusable baseline.
            fs::write(&jar, b"active projection fixture").unwrap();
            let active = run(&paths, &database, request(&instances, "inspect"));
            assert_eq!(active["prepared"], false);
            assert_eq!(active["inventory"]["jars"][0]["mods"][0]["id"], "original");
            assert!(execute(&paths, &database, request(&instances, "prepare")).is_err());
            fs::write(&jar, &original).unwrap();
            lgm_core::session_report::write_atomic(
                &plan.session_dir.join("minecraft-state.json"),
                &Session {
                    state: "finished".into(),
                    ..state
                },
            )
            .unwrap();
            // Reopen the durable workspace just as a restarted daemon does.
            drop(database);
            database = Database::open(&paths.database).unwrap();
            workspace = serde_json::from_str(
                &database
                    .minecraft_workspace(instance.game_id.as_str())
                    .unwrap()
                    .unwrap()
                    .1,
            )
            .unwrap();
            assert_eq!(
                serde_json::to_value(&workspace.prepared).unwrap(),
                template_json
            );
            assert_eq!(
                run(&paths, &database, request(&instances, "inspect"))["prepared"],
                true
            );
            previous = plan;
        }
        assert_eq!(workspace.sessions.len(), 2);
        assert_eq!(fs::read(&jar).unwrap(), original);
        assert!(!template.session_dir.join("minecraft-state.json").exists());
        assert!(template.session_dir.join("minecraft-plan.json").exists());
    }

    #[test]
    fn reusable_preparation_rejects_changed_files_metadata_roots_and_loadout_edits() {
        let (_temp, paths, database, instances) = setup();
        let jar = instances.join("1091500/minecraft/mods/original.jar");
        write_jar(&jar, "original", json!({}));
        let original = fs::read(&jar).unwrap();
        let (instance, workspace) = prepared_fixture(&paths, &instances);
        save(&database, &instance, &workspace).unwrap();
        let inspect = || run(&paths, &database, request(&instances, "inspect"))["prepared"].clone();
        let sessions = || fs::read_dir(&paths.sessions_dir).unwrap().count();
        assert_eq!(inspect(), true);
        fs::write(&jar, b"changed jar").unwrap();
        assert_eq!(inspect(), false);
        assert!(execute(&paths, &database, request(&instances, "launch")).is_err());
        assert_eq!(sessions(), 1);
        fs::write(&jar, original).unwrap();
        assert_eq!(inspect(), true);
        let metadata = instances.join("1091500/mmc-pack.json");
        let before = fs::read(&metadata).unwrap();
        fs::write(
            &metadata,
            String::from_utf8(before.clone())
                .unwrap()
                .replace("1.21.1", "1.21.2"),
        )
        .unwrap();
        assert_eq!(inspect(), false);
        assert!(execute(&paths, &database, request(&instances, "launch")).is_err());
        fs::write(&metadata, before).unwrap();
        let packs = instances.join("1091500/minecraft/resourcepacks");
        fs::create_dir(&packs).unwrap();
        assert_eq!(inspect(), false);
        assert!(execute(&paths, &database, request(&instances, "launch")).is_err());
        fs::remove_dir(packs).unwrap();
        assert_eq!(inspect(), true);
        let mut toggle = request(&instances, "enable");
        toggle.mod_id = "external:original.jar".into();
        toggle.enabled = false;
        assert_eq!(run(&paths, &database, toggle)["prepared"], false);
        assert!(execute(&paths, &database, request(&instances, "launch")).is_err());
        assert_eq!(sessions(), 1);
    }

    #[test]
    fn reusable_warning_review_accepts_only_the_reviewed_dependency_issues() {
        let (_temp, paths, database, instances) = setup();
        let jar = instances.join("1091500/minecraft/mods/original.jar");
        write_jar(&jar, "original", json!({"minecraft":">=1.22"}));
        let (instance, mut workspace) = prepared_fixture(&paths, &instances);
        let mut inventory = inventory(&paths, &instance, &workspace).unwrap();
        assert!(!inventory.issues.is_empty());
        assert!(inventory.issues.iter().all(|i| i.severity == "warning"));
        assert!(prepared_plan(&paths, &instance, &workspace, &inventory).is_ok());
        let reviewed_requirement = inventory.issues[0].requirement.clone();
        inventory.issues[0].requirement = ">=1.23".into();
        assert!(prepared_plan(&paths, &instance, &workspace, &inventory).is_err());
        inventory.issues[0].requirement = reviewed_requirement;
        assert!(prepared_plan(&paths, &instance, &workspace, &inventory).is_ok());
        workspace.prepared.as_mut().unwrap().reviewed_warnings = None;
        // Legacy records cannot extend an unscoped warning override forever.
        save(&database, &instance, &workspace).unwrap();
        assert_eq!(
            run(&paths, &database, request(&instances, "inspect"))["prepared"],
            false
        );
        assert!(execute(&paths, &database, request(&instances, "launch")).is_err());
        assert_eq!(fs::read_dir(&paths.sessions_dir).unwrap().count(), 1);
    }
    #[test]
    fn import_is_scoped_shared_bytes_are_immutable_and_external_files_stay_untouched() {
        let (temp, paths, database, instances) = setup();
        let jar = temp.path().join("fixture.jar");
        write_jar(
            &jar,
            "test",
            json!({"fabricloader":">=0.15","minecraft":">=1.21"}),
        );
        let before = fs::read(&jar).unwrap();
        let mut import = request(&instances, "import");
        import.path = jar.display().to_string();
        import.payload_kind = "mods".into();
        let first = run(&paths, &database, import.clone());
        assert_eq!(first["managedMods"].as_array().unwrap().len(), 1);
        assert!(
            instances
                .join("1091500/minecraft/mods")
                .read_dir()
                .unwrap()
                .next()
                .is_none()
        );
        assert_eq!(fs::read(&jar).unwrap(), before);
        assert!(execute(&paths, &database, import.clone()).is_err());
        import.game_id = "prism:other".into();
        let second = run(&paths, &database, import);
        assert_eq!(
            first["managedMods"][0]["source"],
            second["managedMods"][0]["source"]
        );
        assert_ne!(
            first["managedMods"][0]["id"],
            second["managedMods"][0]["id"]
        );
        let mut disable = request(&instances, "enable");
        disable.mod_id = first["managedMods"][0]["id"].as_str().unwrap().into();
        disable.enabled = false;
        let state = run(&paths, &database, disable.clone());
        assert_eq!(state["managedMods"][0]["enabled"], false);
        disable.game_id = "prism:other".into();
        assert!(execute(&paths, &database, disable).is_err());
        assert_eq!(
            fs::read(instances.join("1091500/minecraft/saves/world.dat")).unwrap(),
            b"unchanged world"
        );
    }
    #[test]
    fn saved_loadouts_restore_atomically_and_cannot_reference_removed_imports() {
        let (temp, paths, database, instances) = setup();
        let jar = temp.path().join("fixture.jar");
        write_jar(&jar, "test", json!({}));
        let mut r = request(&instances, "import");
        r.path = jar.display().to_string();
        r.payload_kind = "mods".into();
        let imported = run(&paths, &database, r);
        let id = imported["managedMods"][0]["id"].as_str().unwrap();
        let mut r = request(&instances, "save_configuration");
        r.name = "Enabled".into();
        let saved = run(&paths, &database, r);
        let configuration = saved["configurations"][0]["id"].as_str().unwrap();
        let mut r = request(&instances, "enable");
        r.mod_id = id.into();
        r.enabled = false;
        run(&paths, &database, r);
        let mut apply = request(&instances, "apply_configuration");
        apply.mod_id = configuration.into();
        assert_eq!(
            run(&paths, &database, apply.clone())["managedMods"][0]["enabled"],
            true
        );
        let mut r = request(&instances, "remove");
        r.mod_id = id.into();
        run(&paths, &database, r);
        let before = database.minecraft_workspace("prism:1091500").unwrap();
        assert!(execute(&paths, &database, apply).is_err());
        assert_eq!(
            database.minecraft_workspace("prism:1091500").unwrap(),
            before
        );
    }
    #[test]
    fn bulk_toggles_cover_imports_and_prism_files_without_changing_originals() {
        let (temp, paths, database, instances) = setup();
        let original = instances.join("1091500/minecraft/mods/original.jar");
        let disabled = instances.join("1091500/minecraft/mods/optional.jar.disabled");
        write_jar(&original, "original", json!({}));
        write_jar(&disabled, "optional", json!({}));
        let imported = temp.path().join("import.jar");
        write_jar(&imported, "imported", json!({}));
        let before = [fs::read(&original).unwrap(), fs::read(&disabled).unwrap()];
        let mut import = request(&instances, "import");
        import.path = imported.display().to_string();
        import.payload_kind = "mods".into();
        run(&paths, &database, import);
        for enabled in [false, true] {
            let mut toggle = request(&instances, "enable_all");
            toggle.enabled = enabled;
            let snapshot = run(&paths, &database, toggle);
            assert_eq!(snapshot["inventory"]["jars"].as_array().unwrap().len(), 3);
            assert!(
                snapshot["inventory"]["jars"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|jar| jar["enabled"] == enabled)
            );
            assert_eq!(snapshot["managedMods"][0]["enabled"], enabled);
            assert_eq!(snapshot["prepared"], false);
            // The persisted state survives another request, including the file
            // disabled in Prism. The sibling instance keeps its own selection.
            let inspected = run(&paths, &database, request(&instances, "inspect"));
            assert!(
                inspected["inventory"]["jars"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|jar| jar["enabled"] == enabled)
            );
            assert!(
                database
                    .minecraft_workspace("prism:other")
                    .unwrap()
                    .is_none()
            );
        }
        assert_eq!(fs::read(&original).unwrap(), before[0]);
        assert_eq!(fs::read(&disabled).unwrap(), before[1]);
        assert!(!disabled.with_file_name("optional.jar").exists());
    }

    #[test]
    fn bulk_toggle_rejects_unresolved_sessions_without_partial_changes() {
        let (_temp, paths, database, instances) = setup();
        write_jar(
            &instances.join("1091500/minecraft/mods/original.jar"),
            "original",
            json!({}),
        );
        let instance = instance(&paths, &request(&instances, "inspect")).unwrap();
        let session_id = Uuid::new_v4().to_string();
        let directory = paths.sessions_dir.join(&session_id);
        fs::create_dir(&directory).unwrap();
        lgm_core::session_report::write_atomic(
            &directory.join("minecraft-state.json"),
            &Session {
                id: session_id.clone(),
                state: "recovery_required".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let workspace = Workspace {
            sessions: vec![session_id],
            ..Default::default()
        };
        save(&database, &instance, &workspace).unwrap();
        let before = database.minecraft_workspace("prism:1091500").unwrap();
        let mut toggle = request(&instances, "enable_all");
        toggle.enabled = false;
        assert!(
            execute(&paths, &database, toggle)
                .unwrap_err()
                .to_string()
                .contains("recover")
        );
        assert_eq!(
            database.minecraft_workspace("prism:1091500").unwrap(),
            before
        );
    }

    #[test]
    fn prism_settings_apply_to_direct_launches_and_customized_ones_need_prism() {
        let (_temp, paths, database, instances) = setup();
        let directory = instances.join("1091500");
        fs::write(
            directory.join("instance.cfg"),
            "[General]\nname=Pack\nOverrideMemory=true\nMaxMemAlloc=5000\n\
             OverrideCommands=true\nPreLaunchCommand=touch /tmp/never\n",
        )
        .unwrap();
        let snapshot = run(&paths, &database, request(&instances, "inspect"));
        assert_eq!(snapshot["launcherSettings"]["maxMemoryMb"], 5000);
        assert!(
            snapshot["launchNotes"][0]
                .as_str()
                .unwrap()
                .contains("never runs")
        );
        let used = |database: &Database| {
            let instance = instance(&paths, &request(&instances, "inspect")).unwrap();
            launch_settings(database, &instance).unwrap().max_memory_mb
        };
        assert_eq!(used(&database), Some(5000));
        let selected = instance(&paths, &request(&instances, "inspect")).unwrap();
        let mut workspace = load(&database, &selected).unwrap();
        workspace.runtime.max_memory_mb = Some(2000);
        save(&database, &selected, &workspace).unwrap();
        assert_eq!(used(&database), Some(2000));

        fs::create_dir(directory.join("patches")).unwrap();
        fs::write(directory.join("patches/net.minecraft.json"), "{}").unwrap();
        let mut r = request(&instances, "set_launcher");
        r.name = "direct".into();
        let snapshot = run(&paths, &database, r);
        assert_eq!(snapshot["canLaunch"], false);
        let problem = snapshot["launchProblem"].as_str().unwrap();
        assert!(problem.contains("customized in Prism"), "{problem}");
    }

    #[test]
    fn existing_prism_jars_are_disabled_only_in_the_frozen_view() {
        let (_temp, paths, database, instances) = setup();
        let jar = instances.join("1091500/minecraft/mods/existing.jar");
        write_jar(&jar, "owner", json!({"missing":"*"}));
        let before = fs::read(&jar).unwrap();
        let snapshot = run(&paths, &database, request(&instances, "inspect"));
        assert_eq!(snapshot["inventory"]["issues"][0]["severity"], "blocker");
        assert!(execute(&paths, &database, request(&instances, "prepare")).is_err());
        let mut r = request(&instances, "enable");
        r.mod_id = "external:existing.jar".into();
        r.enabled = false;
        let snapshot = run(&paths, &database, r);
        assert!(
            snapshot["inventory"]["issues"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert_eq!(fs::read(&jar).unwrap(), before);
        let snapshot = run(&paths, &database, request(&instances, "prepare"));
        assert_eq!(snapshot["prepared"], true);
        let (_, json) = database
            .minecraft_workspace("prism:1091500")
            .unwrap()
            .unwrap();
        let workspace: Workspace = serde_json::from_str(&json).unwrap();
        let plan = frozen_plan(&paths, workspace.prepared.as_ref().unwrap()).unwrap();
        assert!(
            plan.roots[0]
                .files
                .iter()
                .any(|f| f.destination == Path::new("existing.jar") && f.source.is_none())
        );
        fs::write(&jar, b"changed").unwrap();
        assert_eq!(
            run(&paths, &database, request(&instances, "inspect"))["prepared"],
            false
        );
    }
    #[test]
    fn changed_external_jar_rejects_saved_loadout_without_partial_changes() {
        let (_temp, paths, database, instances) = setup();
        let jar = instances.join("1091500/minecraft/mods/existing.jar");
        write_jar(&jar, "owner", json!({}));
        let mut r = request(&instances, "save_configuration");
        r.name = "Original bytes".into();
        let saved = run(&paths, &database, r);
        let mut r = request(&instances, "enable");
        r.mod_id = "external:existing.jar".into();
        r.enabled = false;
        run(&paths, &database, r);
        write_jar(&jar, "replacement", json!({}));
        let before = database.minecraft_workspace("prism:1091500").unwrap();
        let mut r = request(&instances, "apply_configuration");
        r.mod_id = saved["configurations"][0]["id"].as_str().unwrap().into();
        assert!(
            execute(&paths, &database, r)
                .unwrap_err()
                .to_string()
                .contains("changed")
        );
        assert_eq!(
            database.minecraft_workspace("prism:1091500").unwrap(),
            before
        );
    }
    #[test]
    fn rejects_wrong_platform_colliding_roots_symlinks_and_missing_pack_roots() {
        let (temp, paths, database, instances) = setup();
        let mut r = request(&instances, "inspect");
        r.game_id = "steam:1091500".into();
        assert!(execute(&paths, &database, r).is_err());
        let mut r = request(&instances, "save_configuration");
        r.name = "Saved".into();
        run(&paths, &database, r);
        let other = temp.path().join("other/instances");
        fs::create_dir_all(&other).unwrap();
        let dest = other.join("1091500");
        fs::create_dir_all(dest.join("minecraft")).unwrap();
        for name in ["instance.cfg", "mmc-pack.json"] {
            fs::copy(instances.join("1091500").join(name), dest.join(name)).unwrap();
        }
        assert!(execute(&paths, &database, request(&other, "inspect")).is_err());
        let bad = temp.path().join("bad.jar");
        std::os::unix::fs::symlink("/dev/zero", &bad).unwrap();
        let mut r = request(&instances, "import");
        r.path = bad.display().to_string();
        r.payload_kind = "mods".into();
        assert!(execute(&paths, &database, r).is_err());
        let pack = temp.path().join("resources.zip");
        let mut zip = zip::ZipWriter::new(fs::File::create(&pack).unwrap());
        zip.start_file("pack.mcmeta", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"{}").unwrap();
        zip.finish().unwrap();
        let mut r = request(&instances, "import");
        r.path = pack.display().to_string();
        r.payload_kind = "resourcepacks".into();
        run(&paths, &database, r);
        // Prism would show the pack only where the instance has the folder.
        let mut r = request(&instances, "set_launcher");
        r.name = "prism".into();
        let snapshot = run(&paths, &database, r);
        assert_eq!(snapshot["launcherChoice"], "prism");
        if snapshot["canLaunch"] == true {
            let error = execute(&paths, &database, request(&instances, "prepare")).unwrap_err();
            assert!(error.to_string().contains("absent"));
        }
        run(&paths, &database, request(&instances, "set_launcher"));
        let resourcepacks = instances.join("1091500/minecraft/resourcepacks");
        let snapshot = run(&paths, &database, request(&instances, "prepare"));
        assert_eq!(snapshot["prepared"], true);
        assert!(!resourcepacks.exists());
        // It is not LGMod's to remove once the player has made it.
        fs::create_dir(&resourcepacks).unwrap();
        let snapshot = run(&paths, &database, request(&instances, "inspect"));
        assert_eq!(snapshot["prepared"], false);
    }
}
