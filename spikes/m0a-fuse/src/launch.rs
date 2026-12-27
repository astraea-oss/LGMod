use std::{
    ffi::OsString,
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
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
    pub updated_unix_seconds: u64,
}

impl LaunchRegistration {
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
        updated_unix_seconds: 0,
    };
    registration.write_atomic(registration_path)?;

    let child = Command::new(&command[0])
        .args(&command[1..])
        .env(SESSION_TOKEN_ENV, &registration.token)
        .spawn();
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

fn monitor_loop(
    registration_path: &Path,
    registration: &mut LaunchRegistration,
    mut launcher: Option<&mut Child>,
    timeout: Duration,
) -> Result<()> {
    let deadline = Instant::now() + timeout;
    let mut observed_game = registration.game.is_some();
    loop {
        if let Some(child) = launcher.as_deref_mut() {
            let _ = child.try_wait();
        }
        let matches = tagged_processes(&registration.token, &registration.expected_executable);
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
        } else if observed_game {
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

fn process_sees_path(pid: u32, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix("/") else {
        return false;
    };
    PathBuf::from(format!("/proc/{pid}/root"))
        .join(relative)
        .is_file()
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

fn matches_executable(argument_zero: Option<&[u8]>, command_name: &str, expected: &str) -> bool {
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
