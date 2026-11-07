use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::Parser;
use fuser::MountOption;
use lgm_core::projection::ProjectionGeneration;
use lgmfs::{
    manifest::{EntrySource, MANIFEST_VERSION, ProjectionEntry, ProjectionManifest},
    mountinfo::identity_for,
    projection::ProjectionFs,
    reservation::ReservationStore,
};

#[derive(Parser)]
#[command(about = "LGMod supervised projection worker")]
struct Arguments {
    #[arg(long)]
    supervise: bool,
    #[arg(long)]
    worker_attempt_dir: Option<PathBuf>,
    #[arg(long)]
    generation: PathBuf,
    #[arg(long)]
    generation_sha256: String,
    #[arg(long)]
    mountpoint: PathBuf,
    #[arg(long)]
    store_root: PathBuf,
    #[arg(long)]
    output_root: PathBuf,
    #[arg(long)]
    reservation_dir: PathBuf,
    #[arg(long)]
    session_id: String,
    #[arg(long)]
    mount_token: String,
    #[arg(long)]
    gameplay: bool,
    #[arg(long)]
    redmod_build: bool,
    #[arg(long)]
    retain_reservation: bool,
    #[arg(long)]
    policy: Option<PathBuf>,
    #[arg(long)]
    diagnostics: Option<PathBuf>,
    #[arg(long)]
    startup_progress: Option<PathBuf>,
    #[arg(long)]
    source_verification_receipt: Option<PathBuf>,
    #[arg(long)]
    prepared_verification_receipt: Option<PathBuf>,
}

fn main() -> Result<()> {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--minecraft-session")
    {
        let path = std::env::args_os()
            .nth(2)
            .context("Minecraft session plan is required")?;
        let hash = std::env::args()
            .nth(3)
            .context("Minecraft session plan hash is required")?;
        return lgmfs::minecraft::run(Path::new(&path), &hash);
    }
    let arguments = Arguments::parse();
    if arguments.supervise {
        let directory = arguments
            .worker_attempt_dir
            .as_ref()
            .context("supervisor requires an attempt directory")?;
        let intent: lgm_core::worker::Intent =
            lgm_core::worker::read_json(&directory.join("intent.json"))?;
        let generation = ProjectionGeneration::read_verified(
            &arguments.generation,
            &arguments.generation_sha256,
        )?;
        let role = if arguments.redmod_build {
            lgm_core::worker::Role::RedmodBuild
        } else if arguments.gameplay {
            lgm_core::worker::Role::Gameplay
        } else {
            lgm_core::worker::Role::Inspection
        };
        if intent.session_id != arguments.session_id
            || intent.generation_id != generation.id
            || intent.role != role
        {
            bail!("Supervisor arguments do not match the frozen worker intent");
        }
        // Also support direct supervisor invocations (e.g. crash-injection
        // fixtures) without inheriting a launching shell's process session.
        if unsafe { libc::getsid(0) } != std::process::id() as i32 && unsafe { libc::setsid() } < 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        let mut command = std::process::Command::new(std::env::current_exe()?);
        let mut args = std::env::args_os().skip(1);
        while let Some(arg) = args.next() {
            if arg == "--supervise" {
                continue;
            }
            if arg == "--worker-attempt-dir" {
                args.next();
                continue;
            }
            command.arg(arg);
        }
        return lgmfs::supervisor::run(
            directory,
            command,
            &arguments.mountpoint,
            &arguments.mount_token,
        );
    }
    use lgm_core::startup::{Phase, Publisher};
    let mut startup = Publisher::new(
        arguments.startup_progress.clone(),
        arguments.session_id.clone(),
    )?;
    if arguments.retain_reservation && !arguments.redmod_build {
        bail!("reservation retention is only valid for the REDmod build phase");
    }
    let generation =
        ProjectionGeneration::read_verified(&arguments.generation, &arguments.generation_sha256)?;
    let game_root = generation.base_root.canonicalize()?;
    let mountpoint = arguments.mountpoint.canonicalize()?;
    let private_build = arguments.redmod_build && mountpoint != game_root;
    if private_build {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let policy_dir = arguments
            .policy
            .as_ref()
            .context("private build requires policy")?
            .parent()
            .context("policy parent missing")?
            .canonicalize()?;
        let metadata = mountpoint.symlink_metadata()?;
        if mountpoint.parent() != Some(policy_dir.as_path())
            || mountpoint
                .file_name()
                .is_none_or(|name| name != "redmod-view")
            || !metadata.is_dir()
            || metadata.uid() != unsafe { libc::geteuid() }
            || metadata.permissions().mode() & 0o077 != 0
            || identity_for(&game_root)?.is_some()
        {
            bail!(
                "private REDmod mount must be an owned session-local view of an unmounted game root"
            );
        }
    } else if !mountpoint.starts_with(&game_root) {
        bail!("mountpoint is outside the generation game root");
    }
    if identity_for(&mountpoint)?.is_some() {
        bail!("refusing to stack a mount on {}", mountpoint.display());
    }
    let mount_prefix = if private_build {
        std::path::Path::new("")
    } else {
        mountpoint
            .strip_prefix(&game_root)
            .context("mountpoint is outside game root")?
    };
    let store_root = arguments.store_root.canonicalize()?;
    let verified = lgm_core::source_verification::verify_for_launch(
        &generation,
        &store_root,
        arguments.source_verification_receipt.as_ref().map(|path| {
            lgm_core::source_verification::SessionReceipt {
                path,
                session_id: &arguments.session_id,
                mount_token: &arguments.mount_token,
            }
        }),
        arguments.prepared_verification_receipt.as_deref(),
        |completed, total, path| startup.update(Phase::Verifying, completed, total, path),
    )?;
    eprintln!(
        "Source verification: {} bytes hashed, {} unchanged files reused",
        verified.hashed_bytes, verified.reused_files
    );
    let policy = arguments
        .policy
        .as_ref()
        .map(|path| -> Result<lgm_core::policy::WritePolicy> {
            Ok(serde_json::from_reader(std::fs::File::open(path)?)?)
        })
        .transpose()?;
    if arguments.gameplay && policy.is_none() {
        bail!("gameplay requires a frozen write policy");
    }
    if let Some(policy) = &policy {
        let expected = if arguments.redmod_build {
            if !mount_prefix.as_os_str().is_empty() {
                bail!("REDmod build must cover the game root");
            }
            lgm_core::policy::WritePolicy::redmod_build(&generation)
        } else {
            lgm_core::policy::WritePolicy::cp77(&generation, mount_prefix)
        };
        if serde_json::to_vec(policy)? != serde_json::to_vec(&expected)? {
            bail!("write policy does not match the frozen generation");
        }
    }
    let has_redmods = generation.entries.iter().any(|entry| {
        entry.destination.starts_with("mods/") && entry.destination != "mods/mods.json"
    });
    let mut entries = generation
        .entries
        .into_iter()
        .filter(|entry| {
            !arguments.redmod_build
                || !entry
                    .source
                    .components()
                    .any(|part| part.as_os_str() == "_redmod")
        })
        .map(|entry| {
            let destination = PathBuf::from(&entry.destination)
                .strip_prefix(mount_prefix)
                .with_context(|| format!("entry is outside mount root: {}", entry.destination))?
                .to_path_buf();
            let source = entry
                .source
                .strip_prefix(&store_root)
                .with_context(|| format!("source is outside store: {}", entry.source.display()))?
                .to_path_buf();
            Ok(ProjectionEntry {
                destination,
                source: EntrySource::Mod { source },
            })
        })
        .collect::<Result<Vec<_>>>()?;
    if has_redmods && mount_prefix.as_os_str().is_empty() {
        // Do not inherit stale REDmod cache/metadata from the underlying tree.
        for path in ["mods/mods.json", "r6/cache/modded"].into_iter().rev() {
            if path == "mods/mods.json"
                && entries
                    .iter()
                    .any(|entry| entry.destination == Path::new(path))
            {
                continue;
            }
            entries.insert(
                0,
                ProjectionEntry {
                    destination: path.into(),
                    source: EntrySource::Whiteout,
                },
            );
        }
    }
    let writable_roots = Vec::new();
    let manifest = ProjectionManifest {
        version: MANIFEST_VERSION,
        session_id: arguments.session_id.clone(),
        mount_token: arguments.mount_token.clone(),
        base_root: if private_build {
            game_root.clone()
        } else {
            mountpoint.clone()
        },
        mod_root: store_root,
        output_root: arguments.output_root,
        entries,
        writable_roots,
        policy,
        diagnostics: arguments.diagnostics,
    };
    let reservations = ReservationStore::open(&arguments.reservation_dir)?;
    reservations.acquire(
        &arguments.session_id,
        &arguments.mount_token,
        std::slice::from_ref(if arguments.redmod_build {
            &game_root
        } else {
            &mountpoint
        }),
    )?;
    let projection = match (|| {
        startup.update(Phase::Indexing, 0, 0, "")?;
        let mut indexed = 0_u64;
        ProjectionFs::new_with_progress(manifest, |path| {
            indexed += 1;
            startup.update(Phase::Indexing, indexed, 0, path)
        })
    })() {
        Ok(projection) => projection,
        Err(error) => {
            if !arguments.retain_reservation {
                reservations.release(&arguments.session_id, &arguments.mount_token)?;
            }
            return Err(error).context("construct projection");
        }
    };
    let mut options = vec![
        MountOption::FSName(format!(
            "lgmod:{}:{}",
            arguments.session_id, arguments.mount_token
        )),
        MountOption::Subtype("lgmod".into()),
        MountOption::DefaultPermissions,
        MountOption::NoAtime,
    ];
    if !arguments.gameplay {
        options.push(MountOption::RO);
    }
    let result = startup
        .update(Phase::Mounting, 0, 0, "")
        .and_then(|()| fuser::mount2(projection, &mountpoint, &options).map_err(Into::into))
        .with_context(|| format!("serve projection at {}", mountpoint.display()));
    if identity_for(&mountpoint)?.is_none() && !arguments.retain_reservation {
        reservations.release(&arguments.session_id, &arguments.mount_token)?;
    }
    result
}
