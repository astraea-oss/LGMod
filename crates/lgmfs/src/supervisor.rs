//! One independent parent per projection worker. The GUI/daemon is not its
//! lifetime owner, and only this process waits for the actual worker.
use anyhow::{Context, Result, bail};
use fs2::FileExt;
use lgm_core::{
    session_report::write_atomic,
    worker::{self, Exit, Identity, Intent, Record, Role, Shutdown},
};
use std::{
    fs::{self, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    os::{
        fd::AsRawFd,
        unix::{
            fs::OpenOptionsExt,
            process::{CommandExt, ExitStatusExt},
        },
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

pub const LOG_LIMIT: usize = 256 * 1024;

pub struct Handle {
    pub directory: PathBuf,
    pub identity: Identity,
    supervisor: Option<Child>,
}
impl Handle {
    pub fn status(&self) -> Result<Record> {
        let record: Record = worker::read_json(&self.directory.join("status.json"))?;
        if record.worker.as_ref() != Some(&self.identity) {
            bail!("worker identity changed");
        }
        Ok(record)
    }
    pub fn exited(&self) -> Result<Option<Exit>> {
        let record = self.status()?;
        if record.exit.is_none() && !record.supervisor.as_ref().is_some_and(Identity::alive) {
            bail!("Worker supervisor disappeared; exit reason unavailable");
        }
        Ok(record.exit)
    }
    pub fn terminate_startup(&self, reason: &str) -> Result<()> {
        write_atomic(
            &self.directory.join("shutdown.json"),
            &Shutdown {
                attempt_id: self.status()?.intent.attempt_id,
                reason: reason.chars().take(160).collect(),
                requested_ms: worker::now_ms(),
            },
        )?;
        use std::os::fd::FromRawFd;
        let descriptor = unsafe { libc::syscall(libc::SYS_pidfd_open, self.identity.pid, 0) };
        if descriptor < 0 {
            if !self.identity.alive() {
                return Ok(());
            }
            return Err(std::io::Error::last_os_error().into());
        }
        let descriptor = unsafe { std::os::fd::OwnedFd::from_raw_fd(descriptor as i32) };
        if self.identity.alive()
            && unsafe {
                libc::syscall(
                    libc::SYS_pidfd_send_signal,
                    descriptor.as_raw_fd(),
                    libc::SIGKILL,
                    std::ptr::null::<libc::siginfo_t>(),
                    0,
                )
            } < 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(())
    }
    pub fn wait_exit(&self) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(3);
        while self.exited()?.is_none() {
            if Instant::now() > deadline {
                bail!("Worker exit was not recorded before the deadline");
            }
            thread::sleep(Duration::from_millis(25));
        }
        Ok(())
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        if let Some(mut child) = self.supervisor.take() {
            // Reap the supervisor, but never kill it when its daemon handle
            // goes away. The supervisor continues owning/observing the worker.
            thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }
}

/// command is a production lgmfs invocation, not an arbitrary user command.
pub fn spawn(
    mut command: Command,
    session: &Path,
    session_id: &str,
    generation_id: &str,
    role: Role,
) -> Result<Handle> {
    worker::check_directory(session)?;
    let root = session.join("workers");
    if !root.exists() {
        std::os::unix::fs::DirBuilderExt::mode(&mut fs::DirBuilder::new(), 0o700).create(&root)?;
    }
    worker::check_directory(&root)?;
    if fs::read_dir(&root)?.count() >= 32 {
        bail!("Worker attempt limit reached; inspect this session before retrying");
    }
    let intent = Intent {
        version: 1,
        attempt_id: uuid::Uuid::new_v4().to_string(),
        session_id: session_id.into(),
        generation_id: generation_id.into(),
        role,
        created_ms: worker::now_ms(),
    };
    intent.validate()?;
    let directory = root.join(&intent.attempt_id);
    std::os::unix::fs::DirBuilderExt::mode(&mut fs::DirBuilder::new(), 0o700).create(&directory)?;
    write_atomic(&directory.join("intent.json"), &intent)?;
    write_atomic(&session.join("worker-current.json"), &intent)?;
    let stderr = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(directory.join("supervisor.log"))?;
    command
        .arg("--supervise")
        .arg("--worker-attempt-dir")
        .arg(&directory)
        .arg("--startup-progress")
        .arg(directory.join("startup.json"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(stderr)
        .current_dir(session)
        .env_remove("LGM_SESSION_TOKEN")
        .env_remove("LD_PRELOAD")
        .env("RUST_BACKTRACE", "1");
    // A terminal/window/daemon process-group shutdown must not take the worker
    // observer with it. No systemd dependency or global signal changes.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut supervisor = command.spawn().context("start worker supervisor")?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(record) = worker::read_json::<Record>(&directory.join("status.json")) {
            if record.intent != intent {
                bail!("Supervisor attempt identity mismatch");
            }
            if let Some(identity) = record.worker {
                return Ok(Handle {
                    directory,
                    identity,
                    supervisor: Some(supervisor),
                });
            }
            if record.state == "spawn_failed"
                && let Some(error) = record.error
            {
                let _ = supervisor.wait();
                bail!("Worker could not start: {error}");
            }
        }
        if let Some(status) = supervisor.try_wait()? {
            bail!(
                "Worker supervisor stopped before registration ({status}); inspect its attempt log"
            );
        }
        if Instant::now() > deadline {
            // Do not kill an observer which might already own a worker. Its
            // intent/current pointer survives for recovery after this error.
            thread::spawn(move || {
                let _ = supervisor.wait();
            });
            bail!("Worker supervisor registration timed out; inspect the retained attempt");
        }
        thread::sleep(Duration::from_millis(25));
    }
}

fn capture<R: Read + AsRawFd + Send + 'static>(
    mut input: R,
    mut file: fs::File,
    done: Arc<AtomicBool>,
) -> thread::JoinHandle<Result<()>> {
    thread::spawn(move || {
        let mut retained = Vec::new();
        let mut buffer = [0u8; 8192];
        let mut drained = 0;
        loop {
            let mut poll = libc::pollfd {
                fd: input.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let result = unsafe { libc::poll(&mut poll, 1, 100) };
            if result < 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(std::io::Error::last_os_error().into());
            }
            if result == 0 {
                if done.load(Ordering::Acquire) {
                    break;
                }
                continue;
            }
            let count = input.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            retained.extend_from_slice(&buffer[..count]);
            if retained.len() > LOG_LIMIT {
                let remove = retained.len() - LOG_LIMIT;
                retained.drain(32 * 1024..32 * 1024 + remove);
                file.seek(SeekFrom::Start(0))?;
                file.set_len(0)?;
                file.write_all(&retained)?;
            } else {
                file.write_all(&buffer[..count])?;
            }
            // Bounded drain after exit; inherited descriptors must not pin the
            // supervisor forever. The terminal status is already durable.
            if done.load(Ordering::Acquire) {
                drained += count;
                if drained >= LOG_LIMIT {
                    break;
                }
            }
        }
        file.sync_all()?;
        Ok(())
    })
}

pub fn run(directory: &Path, mut command: Command, mount: &Path, mount_token: &str) -> Result<()> {
    worker::check_directory(directory)?;
    let intent: Intent = worker::read_json(&directory.join("intent.json"))?;
    intent.validate()?;
    let session = directory
        .parent()
        .and_then(Path::parent)
        .context("attempt has no session directory")?;
    if worker::attempt_path(session, &intent)? != directory {
        bail!("Unexpected worker attempt path");
    }
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(directory.join("supervisor.lock"))?;
    lock.try_lock_exclusive()
        .context("Worker attempt already has a supervisor")?;
    let mut record = Record {
        intent,
        supervisor: Some(Identity::capture(std::process::id())?),
        worker: None,
        state: "starting".into(),
        updated_ms: worker::now_ms(),
        ready_ms: None,
        ended_ms: None,
        exit: None,
        error: None,
        shutdown_reason: None,
        progress: None,
    };
    let status_path = directory.join("status.json");
    write_atomic(&status_path, &record)?;
    // Establish both sinks before starting a worker. A log-path error must not
    // leave an unobserved child behind.
    let log_file = |name: &str| {
        OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(directory.join(name))
    };
    let stdout_file = log_file("stdout.log")?;
    let stderr_file = log_file("stderr.log")?;
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            record.state = "spawn_failed".into();
            record.error = Some(error.to_string());
            record.ended_ms = Some(worker::now_ms());
            record.updated_ms = worker::now_ms();
            write_atomic(&status_path, &record)?;
            return Ok(());
        }
    };
    match Identity::capture(child.id()) {
        Ok(identity) => record.worker = Some(identity),
        Err(error) => record.error = Some(format!("Worker identity capture failed: {error}")),
    }
    let done = Arc::new(AtomicBool::new(false));
    let stdout = capture(child.stdout.take().unwrap(), stdout_file, done.clone());
    let stderr = capture(child.stderr.take().unwrap(), stderr_file, done.clone());
    record.state = "running".into();
    record.updated_ms = worker::now_ms();
    // Never abandon wait/pipe ownership because a later disk write fails.
    // Keep trying to publish evidence, reporting each distinct failure once.
    let mut persistence_error = None;
    let mut publish = |record: &Record| match write_atomic(&status_path, record) {
        Ok(()) => persistence_error = None,
        Err(error) => {
            let detail = error.to_string();
            if persistence_error.as_ref() != Some(&detail) {
                eprintln!("Worker evidence persistence failed: {detail}");
            }
            persistence_error = Some(detail);
        }
    };
    publish(&record);
    loop {
        let mut changed = false;
        let progress = lgm_core::startup::read(
            &directory.join("startup.json"),
            &record.intent.session_id,
            child.id(),
        );
        if record.progress != progress && progress.is_some() {
            record.progress = progress;
            changed = true;
        }
        if record.ready_ms.is_none()
            && crate::mountinfo::verify_lgm_mount(mount, &record.intent.session_id, mount_token)
                .is_ok()
        {
            record.ready_ms = Some(worker::now_ms());
            record.state = "ready".into();
            changed = true;
        }
        if let Ok(request) = worker::read_json::<Shutdown>(&directory.join("shutdown.json"))
            && request.attempt_id == record.intent.attempt_id
            && record.shutdown_reason.as_ref() != Some(&request.reason)
        {
            record.shutdown_reason = Some(request.reason);
            changed = true;
        }
        if let Some(status) = child.try_wait()? {
            record.exit = Some(Exit {
                code: status.code(),
                signal: status.signal(),
                core_dumped: status.core_dumped(),
            });
            record.state = "exited_pending_logs".into();
            record.ended_ms = Some(worker::now_ms());
            record.updated_ms = worker::now_ms();
            publish(&record);
            done.store(true, Ordering::Release);
            for log in [stdout, stderr] {
                if let Err(error) = log
                    .join()
                    .map_err(|_| anyhow::anyhow!("Worker log capture panicked"))
                    .and_then(|result| result)
                {
                    record.error = Some(format!("Log capture failed: {error}"));
                }
            }
            record.state = "exited".into();
            record.updated_ms = worker::now_ms();
            publish(&record);
            return Ok(());
        }
        if changed {
            record.updated_ms = worker::now_ms();
            publish(&record);
        }
        thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    fn attempt() -> (tempfile::TempDir, PathBuf, Intent) {
        let temp = tempfile::TempDir::new().unwrap();
        let session = temp.path().join("session");
        let intent = Intent {
            version: 1,
            attempt_id: uuid::Uuid::new_v4().to_string(),
            session_id: "session".into(),
            generation_id: "generation".into(),
            role: Role::Inspection,
            created_ms: worker::now_ms(),
        };
        let directory = session.join("workers").join(&intent.attempt_id);
        fs::create_dir_all(&directory).unwrap();
        for path in [&session, &session.join("workers"), &directory] {
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        write_atomic(&directory.join("intent.json"), &intent).unwrap();
        write_atomic(&session.join("worker-current.json"), &intent).unwrap();
        (temp, directory, intent)
    }
    #[test]
    fn exact_nonzero_status_and_bounded_separate_logs_are_durable() {
        let (_temp, directory, _) = attempt();
        let mut command = Command::new("/bin/sh");
        command.args([
            "-c",
            "head -c 600000 /dev/zero; printf 'last stdout'; printf 'last stderr' >&2; exit 7",
        ]);
        run(
            &directory,
            command,
            Path::new("/nonexistent-fixture-mount"),
            "not-logged",
        )
        .unwrap();
        let record: Record = worker::read_json(&directory.join("status.json")).unwrap();
        let exit = record.exit.as_ref().unwrap();
        assert_eq!(exit.code, Some(7));
        assert_eq!(exit.signal, None);
        assert_eq!(
            worker::Observation::from_record(record).state,
            "unexpected_exit"
        );
        let stdout = fs::read(directory.join("stdout.log")).unwrap();
        assert!(stdout.len() <= LOG_LIMIT);
        assert!(stdout.ends_with(b"last stdout"));
        assert_eq!(
            fs::read(directory.join("stderr.log")).unwrap(),
            b"last stderr"
        );
        assert!(
            !fs::read_to_string(directory.join("status.json"))
                .unwrap()
                .contains("not-logged")
        );
        assert_eq!(
            directory
                .join("stdout.log")
                .metadata()
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    #[test]
    fn spawn_failure_is_recorded_without_an_invented_exit_code() {
        let (_temp, directory, _) = attempt();
        run(
            &directory,
            Command::new("/definitely-missing-lgm-test-executable"),
            Path::new("/fixture"),
            "secret",
        )
        .unwrap();
        let record: Record = worker::read_json(&directory.join("status.json")).unwrap();
        assert_eq!(record.state, "spawn_failed");
        assert!(record.exit.is_none());
        assert!(record.worker.is_none());
        assert_eq!(
            worker::Observation::from_record(record).state,
            "spawn_failed"
        );
    }
    #[test]
    fn unusable_log_path_prevents_starting_an_unobserved_worker() {
        let (_temp, directory, _) = attempt();
        fs::create_dir(directory.join("stdout.log")).unwrap();
        let marker = directory.join("must-not-start");
        let mut command = Command::new("/usr/bin/touch");
        command.arg(&marker);
        assert!(run(&directory, command, Path::new("/fixture"), "secret").is_err());
        assert!(!marker.exists());
        let record: Record = worker::read_json(&directory.join("status.json")).unwrap();
        assert!(record.worker.is_none());
        assert!(record.exit.is_none());
    }
    #[test]
    fn normal_requested_exit_and_sigterm_sigkill_are_distinguished() {
        for signal in [None, Some(libc::SIGTERM), Some(libc::SIGKILL)] {
            let (_temp, directory, intent) = attempt();
            write_atomic(
                &directory.join("shutdown.json"),
                &Shutdown {
                    attempt_id: intent.attempt_id,
                    reason: "fixture deactivation".into(),
                    requested_ms: worker::now_ms(),
                },
            )
            .unwrap();
            let mut command = Command::new("/bin/sleep");
            command.arg(if signal.is_none() { "0.1" } else { "30" });
            let observer_directory = directory.clone();
            let observer = thread::spawn(move || {
                run(
                    &observer_directory,
                    command,
                    Path::new("/fixture"),
                    "not-logged",
                )
            });
            if let Some(signal) = signal {
                let deadline = Instant::now() + Duration::from_secs(3);
                let identity = loop {
                    if let Ok(record) = worker::read_json::<Record>(&directory.join("status.json"))
                        && let Some(identity) = record.worker
                    {
                        break identity;
                    }
                    assert!(Instant::now() < deadline);
                    thread::sleep(Duration::from_millis(10));
                };
                assert!(identity.alive());
                assert_eq!(unsafe { libc::kill(identity.pid as i32, signal) }, 0);
            }
            observer.join().unwrap().unwrap();
            let record: Record = worker::read_json(&directory.join("status.json")).unwrap();
            assert_eq!(record.exit.as_ref().unwrap().signal, signal);
            assert_eq!(
                worker::Observation::from_record(record).state,
                if signal.is_some() {
                    "unexpected_exit"
                } else {
                    "expected_exit"
                }
            );
        }
    }
}
