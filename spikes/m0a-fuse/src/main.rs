use std::{ffi::OsString, path::PathBuf, process::Command as ProcessCommand, time::Duration};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use fuser::MountOption;
use lgm_m0a_fuse::{
    baseline::ObservedBaseline,
    cp77::{Cp77Discovery, prepare_archive_probe},
    launch::{LaunchRegistration, LaunchState, adopt_and_monitor, launch_and_monitor},
    manifest::ProjectionManifest,
    mountinfo::{identity_for, verify_lgm_mount},
    projection::ProjectionFs,
    reservation::ReservationStore,
};

#[derive(Debug, Parser)]
#[command(about = "LGMod disposable M0a FUSE feasibility worker")]
struct Arguments {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Validate a frozen projection descriptor without mounting it.
    Validate { manifest: PathBuf },
    /// Print the resolved virtual paths without mounting.
    Inspect { manifest: PathBuf },
    /// Mount directly over the manifest's base root and serve in the foreground.
    Mount {
        manifest: PathBuf,
        mountpoint: PathBuf,
        /// Owner-only directory used for crash-durable root reservations.
        #[arg(long)]
        reservation_dir: PathBuf,
        /// Observed baseline to revalidate before mounting.
        #[arg(long)]
        baseline: Option<PathBuf>,
    },
    /// Check that a mount still has this manifest's exact LGMod identity.
    VerifyMount {
        manifest: PathBuf,
        mountpoint: PathBuf,
    },
    /// Inject a session token, launch a command, and track the tagged game process.
    MonitorLaunch {
        registration: PathBuf,
        #[arg(long)]
        session: String,
        #[arg(long)]
        token: String,
        #[arg(long)]
        expected_executable: String,
        /// Absolute projected path that must be visible from the game process namespace.
        #[arg(long)]
        visibility_probe: Option<PathBuf>,
        #[arg(long, default_value_t = 60)]
        timeout_seconds: u64,
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<OsString>,
    },
    /// Re-adopt a tagged process using a durable launch registration.
    AdoptLaunch {
        registration: PathBuf,
        #[arg(long, default_value_t = 60)]
        timeout_seconds: u64,
    },
    /// Capture a content-hashed observed inventory (not proof of pristine files).
    CaptureBaseline { root: PathBuf, output: PathBuf },
    /// Compare a game tree with a previously captured observed inventory.
    VerifyBaseline { baseline: PathBuf },
    /// Show crash-durable root reservations.
    ListReservations { reservation_dir: PathBuf },
    /// Identity-check and unmount a stranded worker, then release its reservation.
    RecoverUnmount {
        manifest: PathBuf,
        mountpoint: PathBuf,
        #[arg(long)]
        reservation_dir: PathBuf,
    },
    /// Inspect a Steam Cyberpunk installation without changing it.
    Cp77Preflight { steam_root: PathBuf },
    /// Generate an inert archive projection probe and exact manual commands.
    PrepareCp77ArchiveProbe {
        steam_root: PathBuf,
        state_root: PathBuf,
    },
    /// Require a completed launch and confirmed process-namespace visibility.
    VerifyLaunch { registration: PathBuf },
}

fn main() -> Result<()> {
    let arguments = Arguments::parse();
    match arguments.command {
        Command::Validate { manifest } => {
            ProjectionManifest::from_path(&manifest)?;
            println!("valid: {}", manifest.display());
        }
        Command::Inspect { manifest } => {
            let projection = ProjectionFs::new(ProjectionManifest::from_path(&manifest)?)?;
            for path in projection.visible_paths() {
                if !path.as_os_str().is_empty() {
                    println!("{}", path.display());
                }
            }
        }
        Command::Mount {
            manifest,
            mountpoint,
            reservation_dir,
            baseline,
        } => {
            let manifest = ProjectionManifest::from_path(&manifest)?;
            let base = manifest.base_root.canonicalize()?;
            let mountpoint = mountpoint
                .canonicalize()
                .with_context(|| format!("resolve mountpoint {}", mountpoint.display()))?;
            if base != mountpoint {
                bail!(
                    "M0a only supports direct overmount: mountpoint {} is not base_root {}",
                    mountpoint.display(),
                    base.display()
                );
            }
            if identity_for(&mountpoint)?.is_some() {
                bail!("refusing to stack a mount on {}", mountpoint.display());
            }
            if let Some(baseline) = baseline {
                let difference = ObservedBaseline::read(&baseline)?.verify()?;
                if !difference.is_clean() {
                    println!("{}", serde_json::to_string_pretty(&difference)?);
                    bail!("baseline drift detected before mount");
                }
            }
            let reservations = ReservationStore::open(&reservation_dir)?;
            reservations.acquire(
                &manifest.session_id,
                &manifest.mount_token,
                std::slice::from_ref(&base),
            )?;
            let source = format!("lgmod:{}:{}", manifest.session_id, manifest.mount_token);
            let projection = match ProjectionFs::new(manifest.clone()) {
                Ok(projection) => projection,
                Err(error) => {
                    reservations.release(&manifest.session_id, &manifest.mount_token)?;
                    return Err(error).context("prepare projection after reservation");
                }
            };
            let options = [
                MountOption::FSName(source),
                MountOption::Subtype("lgmod-m0a".to_owned()),
                MountOption::DefaultPermissions,
                MountOption::NoAtime,
            ];
            let mount_result = fuser::mount2(projection, &mountpoint, &options);
            if identity_for(&mountpoint)?.is_none() {
                reservations.release(&manifest.session_id, &manifest.mount_token)?;
            }
            mount_result.context("serve FUSE projection")?;
        }
        Command::VerifyMount {
            manifest,
            mountpoint,
        } => {
            let manifest = ProjectionManifest::from_path(&manifest)?;
            let identity = verify_lgm_mount(
                &mountpoint.canonicalize()?,
                &manifest.session_id,
                &manifest.mount_token,
            )?;
            println!(
                "verified: {} {} {}",
                identity.filesystem_type, identity.source, identity.mount_point
            );
        }
        Command::MonitorLaunch {
            registration,
            session,
            token,
            expected_executable,
            visibility_probe,
            timeout_seconds,
            command,
        } => launch_and_monitor(
            &registration,
            session,
            token,
            expected_executable,
            visibility_probe,
            Duration::from_secs(timeout_seconds),
            &command,
        )?,
        Command::AdoptLaunch {
            registration,
            timeout_seconds,
        } => adopt_and_monitor(&registration, Duration::from_secs(timeout_seconds))?,
        Command::CaptureBaseline { root, output } => {
            let baseline = ObservedBaseline::capture(&root)?;
            baseline.write_atomic(&output)?;
            println!(
                "captured {} entries: {}",
                baseline.entries.len(),
                baseline.identity_sha256
            );
        }
        Command::VerifyBaseline { baseline } => {
            let difference = ObservedBaseline::read(&baseline)?.verify()?;
            if difference.is_clean() {
                println!("clean: no underlying-tree drift");
            } else {
                println!("{}", serde_json::to_string_pretty(&difference)?);
                bail!("underlying-tree drift detected");
            }
        }
        Command::ListReservations { reservation_dir } => {
            let reservations = ReservationStore::open(&reservation_dir)?.list()?;
            println!("{}", serde_json::to_string_pretty(&reservations)?);
        }
        Command::RecoverUnmount {
            manifest,
            mountpoint,
            reservation_dir,
        } => {
            let manifest = ProjectionManifest::from_path_for_recovery(&manifest)?;
            if !mountpoint.is_absolute() || mountpoint != manifest.base_root {
                bail!("recovery mountpoint must exactly match manifest base_root");
            }
            let reservations = ReservationStore::open(&reservation_dir)?;
            let reservation = reservations
                .list()?
                .into_iter()
                .find(|record| record.session_id == manifest.session_id)
                .context("no reservation exists for this session")?;
            if reservation.mount_token != manifest.mount_token {
                bail!("reservation token does not match manifest");
            }
            if !reservation
                .roots
                .iter()
                .any(|root| root.canonical_path == mountpoint)
            {
                bail!("mountpoint is not present in the session reservation");
            }
            if identity_for(&mountpoint)?.is_some() {
                verify_lgm_mount(&mountpoint, &manifest.session_id, &manifest.mount_token)?;
                let status = ProcessCommand::new("fusermount3")
                    .arg("-u")
                    .arg(&mountpoint)
                    .status()
                    .context("run fusermount3")?;
                if !status.success() {
                    bail!("regular unmount failed; reservation retained");
                }
                if identity_for(&mountpoint)?.is_some() {
                    bail!("mount remains present after unmount; reservation retained");
                }
            }
            reservations.release(&manifest.session_id, &manifest.mount_token)?;
            println!("recovered and released session {}", manifest.session_id);
        }
        Command::Cp77Preflight { steam_root } => {
            let discovery = Cp77Discovery::discover(&steam_root)?;
            discovery.require_idle_and_complete()?;
            println!("{}", serde_json::to_string_pretty(&discovery)?);
        }
        Command::PrepareCp77ArchiveProbe {
            steam_root,
            state_root,
        } => {
            let prepared =
                prepare_archive_probe(&steam_root, &state_root, &std::env::current_exe()?)?;
            println!("{}", serde_json::to_string_pretty(&prepared)?);
        }
        Command::VerifyLaunch { registration } => {
            let registration = LaunchRegistration::read(&registration)?;
            if registration.state != LaunchState::Finished {
                bail!("launch state is {:?}, not finished", registration.state);
            }
            if registration.visibility_probe.is_some() && !registration.visibility_confirmed {
                bail!("projection visibility was not confirmed");
            }
            println!("launch lifetime and projection visibility confirmed");
        }
    }
    Ok(())
}
