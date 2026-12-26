//! Independent multi-root Minecraft session. The monitor survives daemon restart.
use crate::{
    manifest::{EntrySource, MANIFEST_VERSION, ProjectionEntry, ProjectionManifest},
    mountinfo::{identity_for, verify_lgm_mount},
    projection::ProjectionFs,
    reservation::ReservationStore,
};
use anyhow::{Context, Result, bail};
use fs2::FileExt;
use lgm_core::{
    baseline::hash_file,
    minecraft_session::{self as runtime, Plan, Session},
};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

fn publish(plan: &Plan, state: &mut Session) -> Result<()> {
    state.updated_at = runtime::now();
    lgm_core::session_report::write_atomic(&plan.session_dir.join("minecraft-state.json"), state)
}
pub fn recover(plan: &Plan) -> Result<()> {
    if !runtime::java_processes(
        plan.instance
            .game_directory
            .as_ref()
            .context("Missing game directory")?,
    )?
    .is_empty()
    {
        bail!("Minecraft is still running");
    }
    for root in plan.roots.iter().rev() {
        if identity_for(&root.root)?.is_some() {
            verify_lgm_mount(&root.root, &plan.session_id, &plan.token)?;
            let status = Command::new("fusermount3")
                .arg("-u")
                .arg("--")
                .arg(&root.root)
                .stdin(Stdio::null())
                .output()?;
            if !status.status.success() {
                bail!(
                    "Cannot unmount {}: {}. Close processes holding the view and retry recovery.",
                    root.root.display(),
                    String::from_utf8_lossy(&status.stderr)
                );
            }
            if identity_for(&root.root)?.is_some() {
                bail!("Mount remained after regular unmount; reservation retained");
            }
        }
    }
    ReservationStore::open(&plan.reservation_dir)?.release(&plan.session_id, &plan.token)?;
    Ok(())
}
type Attributes = (u64, u64, u64, i64, i64, u32);
fn attributes(root: &Path) -> Result<BTreeMap<PathBuf, Attributes>> {
    fn visit(root: &Path, path: &Path, out: &mut BTreeMap<PathBuf, Attributes>) -> Result<()> {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            let meta = entry.path().symlink_metadata()?;
            if !meta.is_dir() && !meta.is_file() {
                bail!("Unsupported path appeared beneath a projected root");
            }
            out.insert(
                entry.path().strip_prefix(root)?.into(),
                (
                    meta.dev(),
                    meta.ino(),
                    meta.len(),
                    meta.mtime(),
                    meta.mtime_nsec(),
                    meta.mode(),
                ),
            );
            if out.len() > 100_000 {
                bail!("Too many paths beneath projection root");
            }
            if meta.is_dir() {
                visit(root, &entry.path(), out)?;
            }
        }
        Ok(())
    }
    let mut out = BTreeMap::new();
    visit(root, root, &mut out)?;
    Ok(out)
}
pub fn visibility(pid: u32, plan: &Plan) -> Result<bool> {
    let contents = fs::read_to_string(format!("/proc/{pid}/mountinfo"))?;
    let expected = format!("lgmod:{}:{}", plan.session_id, plan.token);
    Ok(plan.roots.iter().all(|root| {
        contents.lines().any(|line| {
            let Some((before, after)) = line.split_once(" - ") else {
                return false;
            };
            let escape = |path: &Path| {
                path.to_string_lossy()
                    .replace('\\', "\\134")
                    .replace(' ', "\\040")
                    .replace('\t', "\\011")
                    .replace('\n', "\\012")
            };
            before.split_whitespace().nth(4) == Some(escape(&root.root).as_str())
                && after.split_whitespace().nth(1) == Some(expected.as_str())
        })
    }))
}
pub fn run(path: &Path, expected_hash: &str) -> Result<()> {
    if hash_file(path)? != expected_hash {
        bail!("Frozen Minecraft plan hash mismatch");
    }
    let plan: Plan =
        serde_json::from_reader(lgm_core::minecraft::plain_file(path, 32 * 1024 * 1024)?)?;
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(plan.session_dir.join("minecraft-worker.lock"))?;
    lock.try_lock_exclusive()
        .context("A monitor already owns this session")?;
    let mut state = Session {
        id: plan.session_id.clone(),
        state: "preparing".into(),
        worker: Some(runtime::process(std::process::id())?),
        plan_sha256: expected_hash.into(),
        ..Default::default()
    };
    publish(&plan, &mut state)?;
    let mut mounts = Vec::new();
    let result = (|| -> Result<()> {
        plan.validate()?;
        if !runtime::java_processes(
            plan.instance
                .game_directory
                .as_ref()
                .context("Game directory missing")?,
        )?
        .is_empty()
        {
            bail!("Instance is already running");
        }
        let reservations = ReservationStore::open(&plan.reservation_dir)?;
        // Reserve the full instance atomically before opening any backing roots.
        reservations.acquire(
            &plan.session_id,
            &plan.token,
            std::slice::from_ref(&plan.instance.instance_directory),
        )?;
        plan.validate()?;
        let mut backing = Vec::new();
        for (index, root) in plan.roots.iter().enumerate() {
            if identity_for(&root.root)?.is_some() {
                bail!("Refusing to stack an existing mount");
            }
            let file = File::open(&root.root)?;
            let hidden = PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()));
            backing.push((file, attributes(&hidden)?));
            let output = plan.session_dir.join(format!("output-{index}"));
            fs::create_dir_all(&output)?;
            let manifest = ProjectionManifest {
                version: MANIFEST_VERSION,
                session_id: plan.session_id.clone(),
                mount_token: plan.token.clone(),
                base_root: root.root.clone(),
                mod_root: plan.store_root.clone(),
                output_root: output,
                entries: root
                    .files
                    .iter()
                    .map(|f| {
                        Ok(ProjectionEntry {
                            destination: f.destination.clone(),
                            source: if let Some(source) = &f.source {
                                EntrySource::Mod {
                                    source: source.strip_prefix(&plan.store_root)?.into(),
                                }
                            } else {
                                EntrySource::Whiteout
                            },
                        })
                    })
                    .collect::<Result<_>>()?,
                writable_roots: vec![],
                policy: None,
                diagnostics: None,
            };
            let projection = ProjectionFs::new(manifest)?;
            let session = fuser::spawn_mount2(
                projection,
                &root.root,
                &[
                    fuser::MountOption::FSName(format!("lgmod:{}:{}", plan.session_id, plan.token)),
                    fuser::MountOption::Subtype("lgmod".into()),
                    fuser::MountOption::RO,
                    fuser::MountOption::DefaultPermissions,
                    fuser::MountOption::NoAtime,
                ],
            )?;
            // fuser's Mount destructor uses lazy unmount. Keep its handle alive
            // until process exit: cleanup exclusively uses identity-checked,
            // regular fusermount3 -u. Leaked handles are bounded by three roots
            // in this one-session worker and reclaimed by process exit.
            mounts.push(std::mem::ManuallyDrop::new(session));
            verify_lgm_mount(&root.root, &plan.session_id, &plan.token)?;
        }
        // Launch only after every root is serving and instance metadata is stable.
        plan.verify_metadata()
            .context("Instance changed during setup")?;
        state.state = "launching".into();
        state.launch_requested = true;
        state.detail = "Waiting for Java to report the selected game directory".into();
        publish(&plan, &mut state)?;
        let log = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(plan.session_dir.join("prism-launch.log"))?;
        let mut launcher = Command::new(
            plan.prism_executable
                .as_ref()
                .context("Prism executable is missing from the plan")?,
        )
        .arg("--dir")
        .arg(
            plan.instance
                .instance_directory
                .parent()
                .and_then(Path::parent)
                .context("Invalid native Prism data root")?,
        )
        .arg("--launch")
        .arg(&plan.instance.instance_id)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log))
        .spawn()?;
        state.launcher = runtime::process(launcher.id()).ok();
        publish(&plan, &mut state)?;
        let started = Instant::now();
        let mut observed_game = false;
        let mut clear_since = None;
        let mut metadata_mismatch_since = None;
        loop {
            let _ = launcher.try_wait();
            if plan.session_dir.join("minecraft-recover.json").is_file() {
                bail!("Pending Prism launch cancelled by an explicit recovery request");
            }
            if mounts.iter().any(|mount| mount.guard.is_finished()) {
                bail!(
                    "A Minecraft projection worker stopped serving; retain the session for recovery"
                );
            }
            for (file, original) in &backing {
                let hidden = PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()));
                if &attributes(&hidden)? != original {
                    bail!(
                        "Underlying mod/pack files changed during the session; output is retained and reconciliation is required"
                    );
                }
            }
            match plan.verify_metadata() {
                Ok(()) => metadata_mismatch_since = None,
                Err(error) => {
                    // Prism saves OverrideJavaLocation, JavaPath and
                    // AutomaticJava separately. Confirm a mismatch after its
                    // short write sequence settles, before adopting Java.
                    let since = metadata_mismatch_since.get_or_insert_with(Instant::now);
                    if since.elapsed() >= Duration::from_secs(1) {
                        return Err(error).context("Instance changed during the session");
                    }
                    std::thread::sleep(Duration::from_millis(100));
                    continue;
                }
            }
            for root in &plan.roots {
                verify_lgm_mount(&root.root, &plan.session_id, &plan.token)?;
            }
            let games = runtime::java_processes(
                plan.instance
                    .game_directory
                    .as_ref()
                    .context("Game directory missing")?,
            )?;
            if games.len() > 1 {
                bail!("Multiple Java processes claim this instance; lifetime is ambiguous");
            }
            if let Some(game) = games.first() {
                clear_since = None;
                if let Some(previous) = &state.game
                    && previous != game
                {
                    bail!("Java game process changed unexpectedly; retain the view for recovery");
                }
                if !visibility(game.pid, &plan)? {
                    bail!("Java cannot see every expected projection mount");
                }
                observed_game = true;
                state.game = Some(game.clone());
                state.visibility_confirmed = true;
                state.state = "running".into();
                state.detail = "Minecraft is running through Prism".into();
            } else if observed_game {
                // Allow process enumeration to settle; launcher exit is never the lifetime authority.
                let clear = clear_since.get_or_insert_with(Instant::now);
                if clear.elapsed() > Duration::from_secs(2) {
                    break;
                }
            } else if started.elapsed() > Duration::from_secs(120) {
                bail!(
                    "No matching Java process was verified. Cancel the pending launch in Prism before recovery"
                );
            }
            publish(&plan, &mut state)?;
            std::thread::sleep(Duration::from_secs(1));
        }
        state.state = "draining".into();
        publish(&plan, &mut state)?;
        recover(&plan)?;
        // Complete hash validation after unmount detects changes through retained external handles.
        for root in &plan.roots {
            if !root.baseline.verify()?.is_clean() {
                bail!(
                    "Underlying files changed during play. Original content requires review; do not reuse this plan"
                );
            }
        }
        state.state = "finished".into();
        state.detail="Minecraft exited; original mod/pack files are visible. Worlds and settings remain in the instance.".into();
        publish(&plan, &mut state)?;
        Ok(())
    })();
    if let Err(error) = result {
        let launched = state.launch_requested;
        if !launched && recover(&plan).is_ok() {
            state.state = "failed".into();
        } else {
            state.state = "recovery_required".into();
        }
        state.detail = format!("{error:#}");
        publish(&plan, &mut state)?;
        if state.state == "recovery_required" {
            // Keep healthy views serving until an explicit recovery request. No
            // lazy/forced unmount is permitted even when launch evidence is lost.
            loop {
                if plan.session_dir.join("minecraft-recover.json").is_file() {
                    match recover(&plan) {
                        Ok(()) => {
                            state.state = "finished".into();
                            state.detail =
                                "Interrupted session recovered; original files are visible".into();
                            publish(&plan, &mut state)?;
                            break;
                        }
                        Err(error) => state.detail = format!("{error:#}"),
                    }
                }
                publish(&plan, &mut state)?;
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    }
    drop(mounts);
    Ok(())
}
