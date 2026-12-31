use std::{
    ffi::OsString,
    fs::{self, OpenOptions},
    io::Write,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    os::unix::process::ExitStatusExt,
    path::{Path, PathBuf},
    process::{Child, Command},
    thread,
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const SESSION_TOKEN_ENV: &str = "LGM_SESSION_TOKEN";
const REGISTRATION_VERSION: u32 = 1;
const POLL_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LaunchState {
    Launching,
    Running,
    Finished,
    Ambiguous,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessIdentity {
    pub pid: u32,
    pub start_ticks: u64,
    pub command: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchRegistration {
    pub version: u32,
    pub session_id: String,
    pub token: String,
    pub expected_executable: String,
    pub state: LaunchState,
    pub launcher: Option<ProcessIdentity>,
    pub game: Option<ProcessIdentity>,
    #[serde(default)]
    pub visibility_probe: Option<PathBuf>,
    #[serde(default)]
    pub visibility_confirmed: bool,
    #[serde(default)]
    pub game_exit: Option<ExitOutcome>,
    #[serde(default)]
    pub launcher_exit: Option<ExitOutcome>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exit_observations: Vec<ExitObservation>,
    pub updated_unix_seconds: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ExitOutcome {
    pub code: Option<i32>,
    pub signal: Option<i32>,
    pub core_dumped: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ExitObservation {
    pub role: String,
    pub event: String,
    pub source: String,
    pub pid: u32,
    pub start_ticks: u64,
    pub observed_ms: u64,
    pub threads: Option<u32>,
    pub raw_wait_status: Option<i32>,
    pub outcome: Option<ExitOutcome>,
}

fn retain_exit_observation(
    registration: &mut LaunchRegistration,
    role: &str,
    event: &str,
    source: &str,
    identity: &ProcessIdentity,
    outcome: Option<ExitOutcome>,
) {
    if registration.exit_observations.iter().any(|item| {
        item.role == role
            && item.event == event
            && item.pid == identity.pid
            && item.start_ticks == identity.start_ticks
    }) {
        return;
    }
    let threads = fs::read_to_string(format!("/proc/{}/stat", identity.pid))
        .ok()
        .and_then(|stat| {
            stat.rsplit_once(") ")
                .and_then(|(_, tail)| tail.split_ascii_whitespace().nth(17)?.parse::<u32>().ok())
        });
    let raw_wait_status = outcome.as_ref().and_then(|exit| {
        exit.code.map(|code| code << 8).or_else(|| {
            exit.signal
                .map(|signal| signal | if exit.core_dumped { 128 } else { 0 })
        })
    });
    if registration.exit_observations.len() >= 24 {
        registration.exit_observations.remove(1);
    }
    registration.exit_observations.push(ExitObservation {
        role: role.into(),
        event: event.into(),
        source: source.into(),
        pid: identity.pid,
        start_ticks: identity.start_ticks,
        observed_ms: lgm_core::worker::now_ms(),
        threads,
        raw_wait_status,
        outcome,
    });
}

impl ExitOutcome {
    fn from_status(status: std::process::ExitStatus) -> Self {
        Self {
            code: status.code(),
            signal: status.signal(),
            core_dumped: status.core_dumped(),
        }
    }
    fn clean(&self) -> bool {
        self.code == Some(0) && self.signal.is_none() && !self.core_dumped
    }
}

impl LaunchRegistration {
    /// A failed game exit always outweighs a successful intermediary wrapper.
    /// Adopted/legacy sessions without any exit evidence remain unconfirmed.
    pub fn settings_publishable(&self) -> bool {
        let outcomes = [self.game_exit.as_ref(), self.launcher_exit.as_ref()];
        self.game_exit.as_ref().is_some_and(ExitOutcome::clean)
            && outcomes.iter().flatten().all(|exit| exit.clean())
    }
    pub fn exit_status(&self) -> &'static str {
        if [self.game_exit.as_ref(), self.launcher_exit.as_ref()]
            .iter()
            .flatten()
            .any(|exit| !exit.clean())
        {
            "abnormal"
        } else if self.settings_publishable() {
            "clean"
        } else {
            "unknown"
        }
    }
    pub fn read(path: &Path) -> Result<Self> {
        let metadata = path
            .symlink_metadata()
            .context("inspect launch registration")?;
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            bail!("launch registration must be a regular file");
        }
        if metadata.uid() != unsafe { libc::geteuid() } {
            bail!("launch registration is not owned by the current user");
        }
        let registration: Self =
            serde_json::from_reader(fs::File::open(path).context("open launch registration")?)
                .context("parse launch registration")?;
        if registration.version != REGISTRATION_VERSION
            || registration.session_id.is_empty()
            || registration.token.is_empty()
            || registration.expected_executable.is_empty()
        {
            bail!("invalid launch registration");
        }
        Ok(registration)
    }

    fn write_atomic(&mut self, path: &Path) -> Result<()> {
        self.updated_unix_seconds = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let parent = path.parent().context("registration path has no parent")?;
        let parent_metadata = parent
            .symlink_metadata()
            .context("inspect registration directory")?;
        if !parent_metadata.is_dir()
            || parent_metadata.file_type().is_symlink()
            || parent_metadata.uid() != unsafe { libc::geteuid() }
            || parent_metadata.permissions().mode() & 0o077 != 0
        {
            bail!("registration directory must be owned by this user and mode 0700");
        }
        let temporary = parent.join(format!(".launch-{}.tmp", Uuid::new_v4()));
        let result = (|| -> Result<()> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&temporary)
                .context("create temporary launch registration")?;
            serde_json::to_writer_pretty(&mut file, self)?;
            file.write_all(b"\n")?;
            file.sync_all()?;
            fs::rename(&temporary, path).context("publish launch registration")?;
            fs::File::open(parent)?.sync_all()?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result
    }
}

pub fn launch_and_monitor(
    registration_path: &Path,
    session_id: String,
    token: String,
    expected_executable: String,
    visibility_probe: Option<PathBuf>,
    timeout: Duration,
    command: &[OsString],
) -> Result<()> {
    launch_and_monitor_in(
        registration_path,
        session_id,
        token,
        expected_executable,
        visibility_probe,
        timeout,
        command,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn launch_and_monitor_in(
    registration_path: &Path,
    session_id: String,
    token: String,
    expected_executable: String,
    visibility_probe: Option<PathBuf>,
    timeout: Duration,
    command: &[OsString],
    working_directory: Option<&Path>,
) -> Result<()> {
    if visibility_probe
        .as_ref()
        .is_some_and(|path| !path.is_absolute())
    {
        bail!("visibility probe must be an absolute path");
    }
    if command.is_empty()
        || session_id.is_empty()
        || token.is_empty()
        || expected_executable.is_empty()
    {
        bail!("session, token, expected executable, and command are required");
    }
    let mut registration = LaunchRegistration {
        version: REGISTRATION_VERSION,
        session_id,
        token,
        expected_executable,
        state: LaunchState::Launching,
        launcher: None,
        game: None,
        visibility_probe,
        visibility_confirmed: false,
        game_exit: None,
        launcher_exit: None,
        exit_observations: vec![],
        updated_unix_seconds: 0,
    };
    registration.write_atomic(registration_path)?;

    let mut submission = Command::new(&command[0]);
    submission
        .args(&command[1..])
        .env(SESSION_TOKEN_ENV, &registration.token);
    if let Some(directory) = working_directory {
        submission.current_dir(directory);
    }
    let child = submission.spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(error) => {
            registration.state = LaunchState::Ambiguous;
            registration.write_atomic(registration_path)?;
            return Err(error).context("launch submission command");
        }
    };
    registration.launcher = process_identity(child.id()).ok();
    registration.write_atomic(registration_path)?;
    monitor_loop(
        registration_path,
        &mut registration,
        Some(&mut child),
        timeout,
    )
}

pub fn adopt_and_monitor(registration_path: &Path, timeout: Duration) -> Result<()> {
    let mut registration = LaunchRegistration::read(registration_path)?;
    if registration.state == LaunchState::Finished {
        return Ok(());
    }
    monitor_loop(registration_path, &mut registration, None, timeout)
}

/// REDmod completion requires the tagged tool to have seen the projected
/// inputs, then both tool and submission wrapper to exit. A wrapper exit alone
/// cannot authorize unmount/publication.
pub fn launch_tool_and_monitor(
    registration_path: &Path,
    session_id: String,
    token: String,
    visibility_probe: PathBuf,
    command: &[OsString],
    log: std::fs::File,
    working_directory: &Path,
) -> Result<i32> {
    if command.is_empty() || !visibility_probe.is_absolute() {
        bail!("invalid REDmod launch command/probe");
    }
    let mut registration = LaunchRegistration {
        version: REGISTRATION_VERSION,
        session_id,
        token,
        expected_executable: "redMod.exe".into(),
        state: LaunchState::Launching,
        launcher: None,
        game: None,
        visibility_probe: Some(visibility_probe),
        visibility_confirmed: false,
        game_exit: None,
        launcher_exit: None,
        exit_observations: vec![],
        updated_unix_seconds: 0,
    };
    registration.write_atomic(registration_path)?;
    let mut child = Command::new(&command[0])
        .args(&command[1..])
        .current_dir(working_directory)
        .env(SESSION_TOKEN_ENV, &registration.token)
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()?;
    registration.launcher = process_identity(child.id()).ok();
    registration.write_atomic(registration_path)?;
    monitor_loop(
        registration_path,
        &mut registration,
        Some(&mut child),
        Duration::from_secs(120),
    )?;
    Ok(child.wait()?.code().unwrap_or(-1))
}

fn monitor_loop(
    registration_path: &Path,
    registration: &mut LaunchRegistration,
    mut launcher: Option<&mut Child>,
    timeout: Duration,
) -> Result<()> {
    let deadline = Instant::now() + timeout;
    let mut observed_game = registration.game.is_some();
    let mut heartbeat = Instant::now();
    let mut shutdown_since = None;
    loop {
        if let Some(child) = launcher.as_deref_mut()
            && let Some(status) = child.try_wait()?
        {
            let exit = ExitOutcome::from_status(status);
            registration.launcher_exit = Some(exit.clone());
            if let Some(identity) = registration.launcher.clone() {
                if registration.game.as_ref().is_some_and(|game| {
                    game.pid == identity.pid && game.start_ticks == identity.start_ticks
                }) {
                    registration.game_exit = Some(exit.clone());
                    retain_exit_observation(
                        registration,
                        "game",
                        "final_exit",
                        "waitpid",
                        &identity,
                        Some(exit.clone()),
                    );
                }
                retain_exit_observation(
                    registration,
                    "launcher",
                    "final_exit",
                    "waitpid",
                    &identity,
                    Some(exit),
                );
            }
        }
        if let Some(game) = registration.game.clone()
            && leader_exited_with_live_threads(&game)
        {
            retain_exit_observation(
                registration,
                "game",
                "leader_exited_threads_running",
                "process_pidfd_not_ready",
                &game,
                None,
            );
        }
        retain_game_exit(registration);
        // On adoption this monitor is not the launcher's parent, but it can
        // still retain a final pidfd/proc observation without reaping it.
        if launcher.is_none() {
            retain_adopted_launcher_exit(registration);
        }
        let matches = tagged_processes(&registration.token, &registration.expected_executable);
        if heartbeat.elapsed() >= Duration::from_secs(1) {
            registration.write_atomic(registration_path)?;
            heartbeat = Instant::now();
        }
        if let Some(identity) = matches
            .into_iter()
            .min_by_key(|process| process.start_ticks)
        {
            if let Some(probe) = &registration.visibility_probe
                && process_sees_path(identity.pid, probe)
            {
                registration.visibility_confirmed = true;
            }
            if registration.state != LaunchState::Running
                || registration.game.as_ref() != Some(&identity)
            {
                registration.state = LaunchState::Running;
                registration.game = Some(identity);
                registration.write_atomic(registration_path)?;
            }
            observed_game = true;
            shutdown_since = None;
        } else if observed_game {
            // A crashing Wine process can stop matching cmdline before core
            // dumping finishes. Keep the view until that exact PID has exited.
            if registration.game.as_ref().is_some_and(process_is_alive) {
                thread::sleep(POLL_INTERVAL);
                continue;
            }
            // The group may have exited between the first observation and
            // this liveness check. Take its final status before finishing.
            retain_game_exit(registration);
            let since = shutdown_since.get_or_insert_with(Instant::now);
            let launcher_finished = if launcher.is_some() {
                registration.launcher_exit.is_some()
            } else {
                adopted_launcher_finished(registration)
            };
            if !launcher_finished {
                if since.elapsed() >= Duration::from_secs(15) {
                    if let Some(identity) = registration.launcher.clone() {
                        retain_exit_observation(
                            registration,
                            "launcher",
                            "shutdown_timeout",
                            "monitor_deadline",
                            &identity,
                            None,
                        );
                    }
                    registration.state = LaunchState::Ambiguous;
                    registration.write_atomic(registration_path)?;
                    bail!(
                        "Game process ended but its launcher did not finish within 15 seconds; retain the projection for recovery"
                    );
                }
                thread::sleep(POLL_INTERVAL);
                continue;
            }
            if registration.visibility_probe.is_some() && !registration.visibility_confirmed {
                registration.state = LaunchState::Ambiguous;
                registration.write_atomic(registration_path)?;
                bail!("game process exited without seeing the projection visibility probe");
            }
            registration.state = LaunchState::Finished;
            registration.write_atomic(registration_path)?;
            return Ok(());
        } else if Instant::now() >= deadline {
            registration.state = LaunchState::Ambiguous;
            registration.write_atomic(registration_path)?;
            bail!("launch timed out without observing the expected tagged process");
        }
        thread::sleep(POLL_INTERVAL);
    }
}

fn retain_adopted_launcher_exit(registration: &mut LaunchRegistration) {
    if registration.launcher_exit.is_none()
        && let Some(identity) = registration.launcher.clone()
        && let Some(exit) = observed_exit(&identity)
    {
        retain_exit_observation(
            registration,
            "launcher",
            "final_exit",
            "proc_stat_after_process_pidfd",
            &identity,
            Some(exit.clone()),
        );
        registration.launcher_exit = Some(exit);
    }
}

/// The launcher may have exited since this pass sampled it. Never report it
/// gone without first taking the final status, or that evidence is lost.
fn adopted_launcher_finished(registration: &mut LaunchRegistration) -> bool {
    if registration.launcher_exit.is_none()
        && registration.launcher.as_ref().is_some_and(process_is_alive)
    {
        return false;
    }
    retain_adopted_launcher_exit(registration);
    true
}

fn retain_game_exit(registration: &mut LaunchRegistration) {
    if let Some(game) = registration.game.clone()
        && let Some(exit) = observed_exit(&game)
    {
        let source = if exit.code.is_none() && exit.signal.is_none() {
            "proc_core_dumping"
        } else {
            "proc_stat_after_process_pidfd"
        };
        retain_exit_observation(
            registration,
            "game",
            if source == "proc_core_dumping" {
                "core_dump_in_progress"
            } else {
                "final_exit"
            },
            source,
            &game,
            Some(exit.clone()),
        );
        // Preserve positively observed faults, while still retaining a later
        // exact terminal signal in the diagnostic timeline.
        if registration
            .game_exit
            .as_ref()
            .is_none_or(ExitOutcome::clean)
        {
            registration.game_exit = Some(exit);
        }
    }
}

fn leader_exited_with_live_threads(identity: &ProcessIdentity) -> bool {
    fs::read_to_string(format!("/proc/{}/stat", identity.pid))
        .ok()
        .is_some_and(|stat| {
            stat.rsplit_once(") ").is_some_and(|(_, tail)| {
                tail.starts_with("Z ") && thread_group_finished(identity) == Some(false)
            })
        })
}

fn observed_exit(identity: &ProcessIdentity) -> Option<ExitOutcome> {
    let root = PathBuf::from(format!("/proc/{}", identity.pid));
    let stat = fs::read_to_string(root.join("stat")).ok()?;
    let fields: Vec<_> = stat.rsplit_once(") ")?.1.split_ascii_whitespace().collect();
    if fields.get(19)?.parse::<u64>().ok()? != identity.start_ticks {
        return None;
    }
    if fields.first() == Some(&"Z") {
        // A zombie leader may still have live shutdown threads. Its temporary
        // thread exit code is NOT the final process exit code. A process pidfd
        // (flags=0, never PIDFD_THREAD) becomes readable only at group exit.
        if thread_group_finished(identity) != Some(true) {
            return None;
        }
        // Re-read after the group-exit observation: the first snapshot may
        // still contain the leader's old exit code rather than group_exit_code.
        let final_stat = fs::read_to_string(root.join("stat")).ok()?;
        let fields: Vec<_> = final_stat
            .rsplit_once(") ")?
            .1
            .split_ascii_whitespace()
            .collect();
        if fields.get(19)?.parse::<u64>().ok()? != identity.start_ticks {
            return None;
        }
        let raw = fields.get(49)?.parse::<i32>().ok()?;
        return Some(ExitOutcome::from_status(
            std::process::ExitStatus::from_raw(raw),
        ));
    }
    let status = fs::read_to_string(root.join("status")).ok()?;
    status
        .lines()
        .any(|line| {
            line.strip_prefix("CoreDumping:")
                .is_some_and(|value| value.trim() == "1")
        })
        .then_some(ExitOutcome {
            code: None,
            signal: None,
            core_dumped: true,
        })
}

/// None means unavailable/ambiguous, never permission to tear down a view.
fn thread_group_finished(identity: &ProcessIdentity) -> Option<bool> {
    let descriptor = unsafe { libc::syscall(libc::SYS_pidfd_open, identity.pid, 0) };
    if descriptor < 0 {
        return None;
    }
    let descriptor = unsafe { OwnedFd::from_raw_fd(descriptor as i32) };
    // Bind the newly opened handle to the same start time before trusting it.
    let stat = fs::read_to_string(format!("/proc/{}/stat", identity.pid)).ok()?;
    if stat
        .rsplit_once(") ")?
        .1
        .split_ascii_whitespace()
        .nth(19)?
        .parse::<u64>()
        .ok()?
        != identity.start_ticks
    {
        return None;
    }
    let mut poll = libc::pollfd {
        fd: descriptor.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    if unsafe { libc::poll(&mut poll, 1, 0) } < 0
        || poll.revents & (libc::POLLERR | libc::POLLNVAL) != 0
    {
        return None;
    }
    Some(poll.revents & (libc::POLLIN | libc::POLLHUP) != 0)
}

fn process_sees_path(pid: u32, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix("/") else {
        return false;
    };
    let projected = PathBuf::from(format!("/proc/{pid}/root")).join(relative);
    match (projected.metadata(), path.metadata()) {
        (Ok(seen), Ok(host)) => {
            seen.is_file()
                && seen.dev() == host.dev()
                && seen.ino() == host.ino()
                && seen.len() == host.len()
        }
        _ => false,
    }
}

pub fn tagged_processes(token: &str, expected_executable: &str) -> Vec<ProcessIdentity> {
    let Ok(processes) = fs::read_dir("/proc") else {
        return Vec::new();
    };
    processes
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().to_string_lossy().parse::<u32>().ok())
        .filter(|pid| *pid != std::process::id())
        .filter_map(|pid| tagged_process(pid, token, expected_executable).ok())
        .collect()
}

fn tagged_process(pid: u32, token: &str, expected_executable: &str) -> Result<ProcessIdentity> {
    let root = PathBuf::from(format!("/proc/{pid}"));
    if root.metadata()?.uid() != unsafe { libc::geteuid() } {
        bail!("process belongs to another user");
    }
    let environment = fs::read(root.join("environ"))?;
    let expected_token = format!("{SESSION_TOKEN_ENV}={token}");
    if !environment
        .split(|byte| *byte == 0)
        .any(|entry| entry == expected_token.as_bytes())
    {
        bail!("process does not carry the session token");
    }
    let command_line = fs::read(root.join("cmdline"))?;
    let arguments: Vec<_> = command_line
        .split(|byte| *byte == 0)
        .filter(|argument| !argument.is_empty())
        .collect();
    let command_name = fs::read_to_string(root.join("comm")).unwrap_or_default();
    if !matches_executable(
        arguments.first().copied(),
        &command_name,
        expected_executable,
    ) {
        bail!("process command does not match expected executable");
    }
    let stat = fs::read_to_string(root.join("stat"))?;
    let after_command = stat.rsplit_once(") ").context("malformed proc stat")?.1;
    let start_ticks = after_command
        .split_ascii_whitespace()
        .nth(19)
        .context("proc stat has no start time")?
        .parse()?;
    Ok(ProcessIdentity {
        pid,
        start_ticks,
        command: arguments
            .iter()
            .map(|argument| String::from_utf8_lossy(argument))
            .collect::<Vec<_>>()
            .join(" "),
    })
}

pub fn matches_executable(
    argument_zero: Option<&[u8]>,
    command_name: &str,
    expected: &str,
) -> bool {
    let expected = expected.to_ascii_lowercase();
    let argument_matches = argument_zero.is_some_and(|argument| {
        let argument = String::from_utf8_lossy(argument).to_ascii_lowercase();
        argument
            .rsplit(['/', '\\'])
            .next()
            .is_some_and(|name| name == expected)
    });
    let command_name = command_name.trim().to_ascii_lowercase();
    argument_matches
        || (!command_name.is_empty()
            && command_name.len() <= 15
            && expected.starts_with(&command_name))
}

pub fn process_is_alive(identity: &ProcessIdentity) -> bool {
    let Ok(stat) = fs::read_to_string(format!("/proc/{}/stat", identity.pid)) else {
        return false;
    };
    let Some((_, tail)) = stat.rsplit_once(") ") else {
        return false;
    };
    if tail
        .split_ascii_whitespace()
        .nth(19)
        .and_then(|value| value.parse::<u64>().ok())
        != Some(identity.start_ticks)
    {
        return false;
    }
    if stat
        .rsplit_once(") ")
        .is_some_and(|(_, tail)| tail.starts_with("Z "))
    {
        return thread_group_finished(identity) != Some(true);
    }
    process_identity(identity.pid).is_ok_and(|current| current.start_ticks == identity.start_ticks)
}

fn process_identity(pid: u32) -> Result<ProcessIdentity> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat"))?;
    let after_command = stat.rsplit_once(") ").context("malformed proc stat")?.1;
    let start_ticks = after_command
        .split_ascii_whitespace()
        .nth(19)
        .context("proc stat has no start time")?
        .parse()?;
    let command = fs::read(format!("/proc/{pid}/cmdline"))?
        .split(|byte| *byte == 0)
        .filter(|part| !part.is_empty())
        .map(|part| String::from_utf8_lossy(part))
        .collect::<Vec<_>>()
        .join(" ");
    Ok(ProcessIdentity {
        pid,
        start_ticks,
        command,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn runtime_directory() -> TempDir {
        let directory = TempDir::new().unwrap();
        fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o700)).unwrap();
        directory
    }

    /// Keeps a `cat` of the returned FIFO alive until the monitor has recorded
    /// it as running. A fixed lifetime would race the monitor's first scan,
    /// which follows a synced write that can take over 100 ms. The game is
    /// released after 8 seconds regardless, so a failure leaves no process.
    fn game_until_running(registration: &Path) -> (PathBuf, thread::JoinHandle<()>) {
        let gate = registration.with_extension("gate");
        let name = std::ffi::CString::new(gate.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let (registration, fifo) = (registration.to_owned(), gate.clone());
        let release = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(8);
            loop {
                let late = Instant::now() >= deadline;
                let running = LaunchRegistration::read(&registration)
                    .is_ok_and(|record| record.state == LaunchState::Running);
                // Opening fails until the game has the FIFO open; closing the
                // only writer then ends `cat` with status 0.
                let released = (running || late)
                    && OpenOptions::new()
                        .write(true)
                        .custom_flags(libc::O_NONBLOCK)
                        .open(&fifo)
                        .is_ok();
                if released || late {
                    return;
                }
                thread::sleep(Duration::from_millis(10));
            }
        });
        (gate, release)
    }

    #[test]
    fn clean_abnormal_and_unknown_exit_evidence_are_distinct() {
        let runtime = runtime_directory();
        let path = runtime.path().join("launch.json");
        let (gate, release) = game_until_running(&path);
        launch_and_monitor(
            &path,
            "exit-fixture".into(),
            format!("token-{}", Uuid::new_v4()),
            "cat".into(),
            None,
            Duration::from_secs(10),
            &["/bin/cat".into(), gate.into()],
        )
        .unwrap();
        release.join().unwrap();
        let mut result = LaunchRegistration::read(&path).unwrap();
        assert_eq!(result.exit_status(), "clean");
        assert!(result.settings_publishable());
        let confirmed = result.game_exit.take();
        assert_eq!(result.exit_status(), "unknown");
        assert!(
            !result.settings_publishable(),
            "wrapper success cannot confirm the game"
        );
        result.game_exit = confirmed;
        result.game_exit = Some(ExitOutcome {
            code: None,
            signal: Some(libc::SIGSEGV),
            core_dumped: true,
        });
        assert_eq!(result.exit_status(), "abnormal");
        assert!(!result.settings_publishable());
        result.game_exit = None;
        result.launcher_exit = None;
        assert_eq!(result.exit_status(), "unknown");
        assert!(!result.settings_publishable());
        // Existing durable registrations are readable, but no invented clean exit.
        let mut legacy = serde_json::to_value(&result).unwrap();
        legacy.as_object_mut().unwrap().remove("game_exit");
        legacy.as_object_mut().unwrap().remove("launcher_exit");
        legacy.as_object_mut().unwrap().remove("exit_observations");
        let legacy: LaunchRegistration = serde_json::from_value(legacy).unwrap();
        assert!(!legacy.settings_publishable());
        assert!(legacy.exit_observations.is_empty());
    }

    #[test]
    fn observes_signalled_zombie_without_pid_reuse_or_reaping_it() {
        let mut child = Command::new("/bin/sleep").arg("30").spawn().unwrap();
        let identity = process_identity(child.id()).unwrap();
        child.kill().unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        let exit = loop {
            if let Some(exit) = observed_exit(&identity) {
                break exit;
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(exit.signal, Some(libc::SIGKILL));
        assert!(!exit.clean());
        let mut reused = identity.clone();
        reused.start_ticks += 1;
        assert!(observed_exit(&reused).is_none());
        child.wait().unwrap();
    }

    #[test]
    fn leader_exit_is_not_process_exit_and_shutdown_threads_keep_the_view_alive() {
        let runtime = runtime_directory();
        let fixture = runtime.path().join("leader-exit");
        assert!(
            Command::new("cc")
                .args(["-pthread", "-Wall", "-Wextra", "-Werror"])
                .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/leader-exit.c"))
                .arg("-o")
                .arg(&fixture)
                .status()
                .unwrap()
                .success()
        );
        for final_code in [0, 7, -libc::SIGTERM] {
            let release = runtime.path().join(format!("release-{final_code}"));
            let mut child = Command::new(&fixture)
                .arg(&release)
                .arg(final_code.to_string())
                .spawn()
                .unwrap();
            let identity = process_identity(child.id()).unwrap();
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                let stat = fs::read_to_string(format!("/proc/{}/stat", identity.pid)).unwrap();
                if stat.rsplit_once(") ").unwrap().1.starts_with("Z ") {
                    break;
                }
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(10));
            }
            // The old recorder prematurely latched code 5 here, then its
            // sticky-abnormal rule masked the real final process exit.
            let premature = observed_exit(&identity);
            let alive = process_is_alive(&identity);
            let path = runtime.path().join(format!("launch-{final_code}.json"));
            let mut registration = LaunchRegistration {
                version: REGISTRATION_VERSION,
                session_id: "thread-group-fixture".into(),
                token: "fixture-token".into(),
                expected_executable: "leader-exit".into(),
                state: LaunchState::Running,
                launcher: None,
                game: Some(identity.clone()),
                visibility_probe: None,
                visibility_confirmed: false,
                game_exit: None,
                launcher_exit: None,
                exit_observations: vec![],
                updated_unix_seconds: 0,
            };
            registration.write_atomic(&path).unwrap();
            let monitor_path = path.clone();
            let monitor =
                thread::spawn(move || adopt_and_monitor(&monitor_path, Duration::from_secs(3)));
            thread::sleep(Duration::from_millis(100));
            let prematurely_finished = monitor.is_finished();
            fs::write(&release, b"finish").unwrap();
            let exit = loop {
                if let Some(exit) = observed_exit(&identity) {
                    break exit;
                }
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(10));
            };
            monitor.join().unwrap().unwrap();
            let waited = ExitOutcome::from_status(child.wait().unwrap());
            let recorded = LaunchRegistration::read(&path).unwrap();
            assert!(
                !prematurely_finished,
                "monitor must not finish while shutdown threads remain"
            );
            assert_eq!(recorded.game_exit.as_ref(), Some(&waited));
            assert_eq!(recorded.settings_publishable(), final_code == 0);
            assert!(
                recorded
                    .exit_observations
                    .iter()
                    .any(|item| item.event == "leader_exited_threads_running")
            );
            assert!(
                recorded
                    .exit_observations
                    .iter()
                    .any(|item| item.source == "proc_stat_after_process_pidfd"
                        && item.outcome.as_ref() == Some(&waited))
            );
            assert!(
                premature.is_none(),
                "leader-only status must not become game exit: {premature:?}"
            );
            assert!(alive, "remaining shutdown threads still own the process");
            assert_eq!(exit, waited);
        }
    }

    #[test]
    fn tracks_tagged_process_after_submission_parent_exits() {
        let runtime = runtime_directory();
        let registration = runtime.path().join("launch.json");
        let visibility_probe = runtime.path().join("visible-from-process");
        fs::write(&visibility_probe, b"probe").unwrap();
        let (gate, release) = game_until_running(&registration);
        launch_and_monitor(
            &registration,
            "session-one".into(),
            format!("token-{}", Uuid::new_v4()),
            "cat".into(),
            Some(visibility_probe),
            Duration::from_secs(10),
            &[
                OsString::from("/bin/sh"),
                OsString::from("-c"),
                OsString::from("cat \"$0\" &"),
                gate.clone().into(),
            ],
        )
        .unwrap();
        release.join().unwrap();
        let result = LaunchRegistration::read(&registration).unwrap();
        assert_eq!(result.state, LaunchState::Finished);
        assert!(result.visibility_confirmed);
        assert_eq!(
            result.game.unwrap().command,
            format!("cat {}", gate.display())
        );
    }

    #[test]
    fn adopted_monitor_retains_launcher_exit_after_game_shutdown() {
        let runtime = runtime_directory();
        for code in [0, 7] {
            let path = runtime.path().join(format!("adopt-{code}.json"));
            let mut game = Command::new("/bin/sleep").arg("0.05").spawn().unwrap();
            let mut launcher = Command::new("/bin/sh")
                .args(["-c", &format!("sleep 0.2; exit {code}")])
                .spawn()
                .unwrap();
            let mut registration = LaunchRegistration {
                version: REGISTRATION_VERSION,
                session_id: "adopt-exits".into(),
                token: "fixture-token".into(),
                expected_executable: "not-tagged-fixture".into(),
                state: LaunchState::Running,
                game: Some(process_identity(game.id()).unwrap()),
                launcher: Some(process_identity(launcher.id()).unwrap()),
                visibility_probe: None,
                visibility_confirmed: false,
                game_exit: None,
                launcher_exit: None,
                exit_observations: vec![],
                updated_unix_seconds: 0,
            };
            registration.write_atomic(&path).unwrap();
            adopt_and_monitor(&path, Duration::from_secs(2)).unwrap();
            let recorded = LaunchRegistration::read(&path).unwrap();
            assert_eq!(
                recorded.game_exit,
                Some(ExitOutcome::from_status(game.wait().unwrap()))
            );
            assert_eq!(
                recorded.launcher_exit,
                Some(ExitOutcome::from_status(launcher.wait().unwrap()))
            );
            assert_eq!(
                recorded.exit_status(),
                if code == 0 { "clean" } else { "abnormal" }
            );
            assert!(
                recorded
                    .exit_observations
                    .iter()
                    .any(|item| item.role == "launcher"
                        && item.source == "proc_stat_after_process_pidfd")
            );
        }
    }

    #[test]
    fn adopted_launcher_exiting_after_it_was_sampled_keeps_its_exit() {
        let mut launcher = Command::new("/bin/sleep").arg("30").spawn().unwrap();
        let identity = process_identity(launcher.id()).unwrap();
        let mut registration = LaunchRegistration {
            version: REGISTRATION_VERSION,
            session_id: "adopt-race".into(),
            token: "fixture-token".into(),
            expected_executable: "not-tagged-fixture".into(),
            state: LaunchState::Running,
            launcher: Some(identity.clone()),
            game: None,
            visibility_probe: None,
            visibility_confirmed: false,
            game_exit: None,
            launcher_exit: None,
            exit_observations: vec![],
            updated_unix_seconds: 0,
        };
        // The monitor samples a live launcher, which then exits before the
        // same pass decides whether the launcher is gone.
        retain_adopted_launcher_exit(&mut registration);
        assert!(!adopted_launcher_finished(&mut registration));
        assert!(registration.launcher_exit.is_none());
        launcher.kill().unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while process_is_alive(&identity) {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(10));
        }
        assert!(adopted_launcher_finished(&mut registration));
        let waited = ExitOutcome::from_status(launcher.wait().unwrap());
        assert_eq!(registration.launcher_exit, Some(waited));
        assert_eq!(registration.exit_status(), "abnormal");
    }

    #[test]
    fn timeout_is_durable_and_ambiguous() {
        let runtime = runtime_directory();
        let registration = runtime.path().join("launch.json");
        assert!(
            launch_and_monitor(
                &registration,
                "session-two".into(),
                format!("token-{}", Uuid::new_v4()),
                "never-this-process".into(),
                None,
                Duration::from_millis(100),
                &[OsString::from("/bin/true")],
            )
            .is_err()
        );
        assert_eq!(
            LaunchRegistration::read(&registration).unwrap().state,
            LaunchState::Ambiguous
        );
    }

    #[test]
    fn adopts_a_tagged_process_from_a_durable_registration() {
        let runtime = runtime_directory();
        let path = runtime.path().join("launch.json");
        let token = format!("token-{}", Uuid::new_v4());
        let (gate, release) = game_until_running(&path);
        let mut child = Command::new("/bin/cat")
            .arg(&gate)
            .env(SESSION_TOKEN_ENV, &token)
            .spawn()
            .unwrap();
        let mut registration = LaunchRegistration {
            version: REGISTRATION_VERSION,
            session_id: "adopt-session".into(),
            token,
            expected_executable: "cat".into(),
            state: LaunchState::Launching,
            launcher: None,
            game: None,
            visibility_probe: None,
            visibility_confirmed: false,
            game_exit: None,
            launcher_exit: None,
            exit_observations: vec![],
            updated_unix_seconds: 0,
        };
        registration.write_atomic(&path).unwrap();
        adopt_and_monitor(&path, Duration::from_secs(10)).unwrap();
        release.join().unwrap();
        child.wait().unwrap();
        let result = LaunchRegistration::read(&path).unwrap();
        assert_eq!(result.state, LaunchState::Finished);
        assert_eq!(result.game.unwrap().pid, child.id());
    }

    #[test]
    fn executable_matching_does_not_accept_an_intermediary_argument() {
        assert!(!matches_executable(
            Some(b"/usr/bin/bwrap"),
            "bwrap\n",
            "Cyberpunk2077.exe"
        ));
        assert!(matches_executable(
            Some(br"Z:\games\Cyberpunk2077.exe"),
            "wine64-preloader\n",
            "Cyberpunk2077.exe"
        ));
        assert!(matches_executable(
            Some(b"wine64-preloader"),
            "Cyberpunk2077.e\n",
            "Cyberpunk2077.exe"
        ));
    }
}
