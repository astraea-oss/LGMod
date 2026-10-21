//! Bounded regular unmounts. Never force/lazy-unmount or kill mount holders.
use anyhow::{Context, Result, bail};
use lgmfs::mountinfo::{identity_for, verify_lgm_mount};
use serde::Serialize;
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

/// Reap short-lived helper commands off the RPC thread. Production projection
/// workers instead use lgmfs::supervisor, which preserves their exit status.
pub struct ReapedChild(Option<Child>);
impl ReapedChild {
    pub fn new(child: Child) -> Self {
        Self(Some(child))
    }
}
impl std::ops::Deref for ReapedChild {
    type Target = Child;
    fn deref(&self) -> &Child {
        self.0.as_ref().unwrap()
    }
}
impl std::ops::DerefMut for ReapedChild {
    fn deref_mut(&mut self) -> &mut Child {
        self.0.as_mut().unwrap()
    }
}
impl Drop for ReapedChild {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            if child.try_wait().is_ok_and(|status| status.is_some()) {
                return;
            }
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }
}

#[derive(Debug, Serialize)]
struct Holder {
    pid: u32,
    name: String,
    references: Vec<String>,
}
#[derive(Debug, Serialize)]
struct Attempt {
    elapsed_ms: u64,
    code: Option<i32>,
    timed_out: bool,
    output: String,
}
#[derive(Default, Debug, Serialize)]
struct CleanupReport {
    version: u32,
    completed: bool,
    attempts: Vec<Attempt>,
    initial_holders: Vec<Holder>,
    remaining_holders: Vec<Holder>,
    error: Option<String>,
}

fn references_mount(target: &Path, mount: &Path) -> bool {
    let target = target.to_string_lossy();
    Path::new(target.strip_suffix(" (deleted)").unwrap_or(&target)).starts_with(mount)
}

fn holders(mount: &Path, mount_id: u64) -> Vec<Holder> {
    let mut result = Vec::new();
    let Ok(processes) = fs::read_dir("/proc") else {
        return result;
    };
    for process in processes.flatten() {
        let Ok(pid) = process.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if !process
            .metadata()
            .is_ok_and(|m| m.uid() == unsafe { libc::geteuid() })
        {
            continue;
        }
        let root = process.path();
        let mut references = Vec::new();
        for kind in ["cwd", "root", "exe"] {
            if fs::read_link(root.join(kind)).is_ok_and(|path| references_mount(&path, mount)) {
                references.push(format!("{kind} path is inside mount"));
            }
        }
        if let Ok(fds) = fs::read_dir(root.join("fdinfo")) {
            for fd in fds.flatten().take(4096) {
                let Ok(text) = fs::read_to_string(fd.path()) else {
                    continue;
                };
                if text.lines().any(|line| {
                    line.strip_prefix("mnt_id:")
                        .and_then(|id| id.trim().parse::<u64>().ok())
                        == Some(mount_id)
                }) {
                    references.push(format!(
                        "open fd {} on mount",
                        fd.file_name().to_string_lossy()
                    ));
                }
                if references.len() >= 8 {
                    break;
                }
            }
        }
        // Mapped DLLs can keep an otherwise fd-less mount busy. Do not retain
        // raw maps, command lines, environments, or unrelated filesystem paths.
        let mut maps = String::new();
        if let Ok(file) = File::open(root.join("maps")) {
            let _ = file.take(128 * 1024).read_to_string(&mut maps);
            if maps.lines().any(|line| {
                references_mount(
                    Path::new(
                        &line
                            .split_whitespace()
                            .skip(5)
                            .collect::<Vec<_>>()
                            .join(" "),
                    ),
                    mount,
                )
            }) {
                references.push("mapped file path is inside mount".into());
            }
        }
        if !references.is_empty() {
            result.push(Holder {
                pid,
                name: fs::read_to_string(root.join("comm"))
                    .unwrap_or_default()
                    .trim()
                    .chars()
                    .take(64)
                    .collect(),
                references,
            });
        }
        if result.len() >= 32 {
            break;
        }
    }
    result
}

fn run_attempt(mut command: Command, log_path: &Path, started: Instant) -> Result<Attempt> {
    let mut child = ReapedChild::new(command.spawn().context("run fusermount3")?);
    let deadline = Instant::now() + Duration::from_secs(2);
    let (status, timed_out) = loop {
        if let Some(status) = child.try_wait()? {
            break (status, false);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            break (child.wait()?, true);
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    let mut file = File::open(log_path)?;
    let size = file.metadata()?.len();
    file.seek(SeekFrom::Start(size.saturating_sub(4096)))?;
    let mut bytes = Vec::new();
    file.take(4096).read_to_end(&mut bytes)?;
    Ok(Attempt {
        elapsed_ms: started.elapsed().as_millis() as u64,
        code: status.code(),
        timed_out,
        output: String::from_utf8_lossy(&bytes).into_owned(),
    })
}

pub fn regular_unmount(mount: &Path, session: &str, token: &str, directory: &Path) -> Result<()> {
    unmount_with_limits(
        mount,
        session,
        token,
        directory,
        Duration::from_secs(2),
        Duration::from_secs(15),
    )
}

fn unmount_with_limits(
    mount: &Path,
    session: &str,
    token: &str,
    directory: &Path,
    grace: Duration,
    budget: Duration,
) -> Result<()> {
    let started = Instant::now();
    let mut report = CleanupReport {
        version: 1,
        ..Default::default()
    };
    let result = (|| -> Result<()> {
        let Some(identity) = identity_for(mount)? else {
            report.completed = true;
            return Ok(());
        };
        verify_lgm_mount(mount, session, token)?;
        report.initial_holders = holders(mount, identity.mount_id);
        // Let Wine helpers finish releasing descriptors after the game exits.
        std::thread::sleep(grace);
        loop {
            if identity_for(mount)?.is_none() {
                report.completed = true;
                return Ok(());
            }
            verify_lgm_mount(mount, session, token)?;
            let log_path = directory.join("unmount-command.log");
            let log = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&log_path)?;
            let mut command = Command::new("fusermount3");
            command
                .arg("-u")
                .arg(mount)
                .stdin(Stdio::null())
                .stdout(log.try_clone()?)
                .stderr(log);
            let attempt = run_attempt(command, &log_path, started)?;
            let last_error = attempt.output.trim().to_owned();
            report.attempts.push(attempt);
            lgm_core::session_report::write_atomic(&directory.join("cleanup.json"), &report)?;
            if identity_for(mount)?.is_none() {
                report.completed = true;
                return Ok(());
            }
            if started.elapsed() >= budget {
                report.remaining_holders = holders(mount, identity.mount_id);
                let names = report
                    .remaining_holders
                    .iter()
                    .take(4)
                    .map(|holder| format!("{} (PID {})", holder.name, holder.pid))
                    .collect::<Vec<_>>()
                    .join(", ");
                bail!(
                    "regular unmount did not complete within the shutdown grace/retry window; {} holder(s) observed: {}. {} Inspect cleanup.json",
                    report.remaining_holders.len(),
                    names,
                    last_error
                );
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    })();
    if let Err(error) = &result {
        report.error = Some(error.to_string());
        // A later successful recovery must not erase the original blocker/error.
        let first_failure = directory.join("cleanup-first-failure.json");
        if !first_failure.exists() {
            lgm_core::session_report::write_atomic(&first_failure, &report)?;
        }
    }
    lgm_core::session_report::write_atomic(&directory.join("cleanup.json"), &report)?;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mount_paths_match_components_not_string_prefixes() {
        assert!(references_mount(
            Path::new("/games/game/bin/foo (deleted)"),
            Path::new("/games/game")
        ));
        assert!(!references_mount(
            Path::new("/games/game-other/foo"),
            Path::new("/games/game")
        ));
    }
    #[test]
    fn dropped_workers_are_reaped() {
        let child = Command::new("/bin/true").spawn().unwrap();
        let pid = child.id();
        drop(ReapedChild::new(child));
        let until = Instant::now() + Duration::from_secs(2);
        while std::path::PathBuf::from(format!("/proc/{pid}")).exists() {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    #[ignore = "requires /dev/fuse, fusermount3 and a built lgmfs; isolated temporary mount only"]
    fn live_busy_mount_retries_records_holders_and_never_forces() {
        use lgm_core::projection::{ModCandidate, ProjectionGeneration};
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().join("base");
        let store = temp.path().join("store");
        let output = temp.path().join("output");
        let reservations = temp.path().join("reservations");
        for directory in [&base, &store, &output, &reservations] {
            fs::create_dir(directory).unwrap();
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(directory, fs::Permissions::from_mode(0o700)).unwrap();
        }
        fs::write(base.join("base.bin"), b"untouched").unwrap();
        let source = store.join("fixture.archive");
        fs::write(&source, b"mod").unwrap();
        let generation = ProjectionGeneration::resolve(
            "generation".into(),
            "1091500".into(),
            "42".into(),
            base.clone(),
            "baseline".into(),
            "a".repeat(64),
            vec![ModCandidate {
                destination: "archive/pc/mod/fixture.archive".into(),
                source: source.clone(),
                mod_id: "mod".into(),
                mod_name: "Mod".into(),
                content_hash: lgm_core::baseline::hash_file(&source).unwrap(),
                size: 3,
            }],
            &Default::default(),
        )
        .unwrap();
        let manifest = temp.path().join("generation.json");
        let hash = generation.write_atomic(&manifest).unwrap();
        let worker = Command::new(crate::worker_executable().unwrap())
            .arg("--generation")
            .arg(manifest)
            .arg("--generation-sha256")
            .arg(hash)
            .arg("--mountpoint")
            .arg(&base)
            .arg("--store-root")
            .arg(&store)
            .arg("--output-root")
            .arg(&output)
            .arg("--reservation-dir")
            .arg(&reservations)
            .args([
                "--session-id",
                "cleanup-fixture",
                "--mount-token",
                "fixture-token",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        // Fixture guard always tears down only its own worker and temporary mount.
        struct Guard {
            worker: Child,
            base: std::path::PathBuf,
        }
        impl Drop for Guard {
            fn drop(&mut self) {
                let _ = self.worker.kill();
                let _ = self.worker.wait();
                if verify_lgm_mount(&self.base, "cleanup-fixture", "fixture-token").is_ok() {
                    let _ = Command::new("fusermount3")
                        .arg("-u")
                        .arg(&self.base)
                        .status();
                }
            }
        }
        let _guard = Guard {
            worker,
            base: base.clone(),
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while verify_lgm_mount(&base, "cleanup-fixture", "fixture-token").is_err() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(25));
        }
        let mut holder = Command::new("/bin/sleep")
            .arg("30")
            .current_dir(&base)
            .spawn()
            .unwrap();
        let holder_pid = holder.id();
        // Wrong identity must never unmount, even if the view is busy.
        assert!(
            unmount_with_limits(
                &base,
                "foreign",
                "wrong",
                temp.path(),
                Duration::ZERO,
                Duration::ZERO
            )
            .is_err()
        );
        verify_lgm_mount(&base, "cleanup-fixture", "fixture-token").unwrap();
        assert!(
            unmount_with_limits(
                &base,
                "cleanup-fixture",
                "fixture-token",
                temp.path(),
                Duration::ZERO,
                Duration::ZERO
            )
            .is_err()
        );
        let report: serde_json::Value =
            serde_json::from_reader(File::open(temp.path().join("cleanup.json")).unwrap()).unwrap();
        assert_eq!(report["completed"], false);
        assert!(
            report["attempts"][0]["output"]
                .as_str()
                .is_some_and(|text| !text.is_empty())
        );
        assert!(
            report["remaining_holders"]
                .as_array()
                .unwrap()
                .iter()
                .any(|h| h["pid"] == holder_pid)
        );
        verify_lgm_mount(&base, "cleanup-fixture", "fixture-token").unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(700));
            let _ = holder.kill();
            holder.wait().unwrap();
        });
        unmount_with_limits(
            &base,
            "cleanup-fixture",
            "fixture-token",
            temp.path(),
            Duration::ZERO,
            Duration::from_secs(5),
        )
        .unwrap();
        release.join().unwrap();
        let report: serde_json::Value =
            serde_json::from_reader(File::open(temp.path().join("cleanup.json")).unwrap()).unwrap();
        assert_eq!(report["completed"], true);
        assert!(report["attempts"].as_array().unwrap().len() > 1);
        assert!(identity_for(&base).unwrap().is_none());
        assert_eq!(fs::read(base.join("base.bin")).unwrap(), b"untouched");
        assert!(!base.join("archive/pc/mod/fixture.archive").exists());
    }
}
