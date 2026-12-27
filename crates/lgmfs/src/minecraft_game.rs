//! The Java process of a direct launch: how it receives the account's token,
//! what it prints, and how it ended.
use crate::minecraft_reports;
use anyhow::{Context, Result, ensure};
use lgm_core::{
    credentials::{Redactor, Secret},
    minecraft_instance::Origin,
    minecraft_launch::{DirectLaunch, argument_file},
    minecraft_log::{LogText, LogWriter},
    minecraft_native,
    minecraft_session::{self as runtime, Plan, Process, Session},
};
use std::{
    fs::File,
    io::{BufRead, BufReader, PipeReader, Read, Seek, Write},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::process::{CommandExt, ExitStatusExt},
    },
    process::{Child, Command, Stdio},
    sync::mpsc::{Receiver, RecvTimeoutError, channel},
    time::{Duration, SystemTime},
};

/// Minecraft tokens are about 2 KB.
const TOKEN_LIMIT: u64 = 64 << 10;
const LINE_LIMIT: u64 = 256 << 10;

/// The daemon writes the token to this process's input and closes it. It is
/// never an argument, an environment variable or a file.
pub fn receive_token() -> Result<Secret> {
    let mut token = String::new();
    std::io::stdin()
        .lock()
        .take(TOKEN_LIMIT + 1)
        .read_to_string(&mut token)
        .context("Cannot receive the account's sign-in")?;
    ensure!(
        !token.is_empty() && token.len() as u64 <= TOKEN_LIMIT,
        "The account's sign-in was not received"
    );
    Ok(Secret::new(token))
}

/// An anonymous file in memory that only the started Java inherits.
fn arguments_in_memory(contents: &[u8]) -> Result<File> {
    let created = unsafe { libc::memfd_create(c"minecraft-arguments".as_ptr(), libc::MFD_CLOEXEC) };
    if created < 0 {
        return Err(std::io::Error::last_os_error()).context("prepare Java's arguments");
    }
    let mut file = File::from(unsafe { OwnedFd::from_raw_fd(created) });
    file.write_all(contents)?;
    file.rewind()?;
    // Clear of the low numbers that shells in wrapper scripts use themselves.
    let moved = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 100) };
    if moved < 0 {
        return Err(std::io::Error::last_os_error()).context("prepare Java's arguments");
    }
    Ok(File::from(unsafe { OwnedFd::from_raw_fd(moved) }))
}

pub struct Game {
    child: Child,
    started: SystemTime,
    redactor: Redactor,
    output: Receiver<()>,
    ended: bool,
}

impl Game {
    pub fn start(plan: &Plan, launch: &DirectLaunch, token: &Secret) -> Result<Self> {
        let directory = plan
            .instance
            .game_directory
            .as_ref()
            .context("Game directory missing")?;
        let redactor = Redactor::default();
        redactor.register(token);
        let log = LogWriter::create(&plan.session_dir)?;
        let (reader, writer) = std::io::pipe()?;
        let arguments = launch.arguments(token);
        let mut command = Command::new(&launch.java);
        let file;
        if launch.supports_argument_file() {
            file = arguments_in_memory(&argument_file(&arguments)?)?;
            let descriptor = file.as_raw_fd();
            command.arg(format!("@/proc/self/fd/{descriptor}"));
            unsafe {
                command.pre_exec(move || {
                    if libc::fcntl(descriptor, libc::F_SETFD, 0) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        } else {
            command.args(&arguments);
        }
        command
            // Also how a running game is recognised, and where Java puts
            // reports of its own crashes.
            .current_dir(directory)
            // Java would add these to the arguments chosen for the instance.
            .env_remove("JDK_JAVA_OPTIONS")
            .env_remove("JAVA_TOOL_OPTIONS")
            .env_remove("_JAVA_OPTIONS")
            .stdin(Stdio::null())
            .stdout(writer.try_clone()?)
            .stderr(writer);
        let started = SystemTime::now();
        let child = command
            .spawn()
            .with_context(|| format!("Cannot start Java at {}", launch.java.display()))?;
        // The command still holds the writing end of the pipe.
        drop(command);
        let (done, output) = channel();
        let redaction = redactor.clone();
        std::thread::spawn(move || {
            capture(reader, log, &redaction);
            let _ = done.send(());
        });
        Ok(Self {
            child,
            started,
            redactor,
            output,
            ended: false,
        })
    }

    pub fn process(&self) -> Result<Process> {
        runtime::process(self.child.id())
    }

    /// True once the game has ended; its result is then part of `state`.
    pub fn poll(&mut self, plan: &Plan, state: &mut Session) -> Result<bool> {
        if self.ended {
            return Ok(true);
        }
        let Some(status) = self.child.try_wait()? else {
            return Ok(false);
        };
        self.ended = true;
        state.exit_code = status.code();
        state.exit_signal = status.signal();
        // Something the game opened, such as a browser, may keep the pipe.
        if self.output.recv_timeout(Duration::from_secs(2)) == Err(RecvTimeoutError::Timeout) {
            eprintln!("the game's output is still open after it ended");
        }
        let game = plan
            .instance
            .game_directory
            .as_ref()
            .context("Game directory missing")?;
        state.crash_reports = minecraft_reports::crash_reports(game, self.started);
        // As early as possible. The end of the session checks everything again,
        // and reports what could not be checked.
        minecraft_reports::redact(game, self.started, &self.redactor);
        Ok(true)
    }

    /// Knows this session's token.
    pub fn redactor(&self) -> &Redactor {
        &self.redactor
    }
}

/// Reads until the game closes its output, even when the log cannot be
/// written: a full pipe would freeze the game.
fn capture(reader: PipeReader, mut log: LogWriter, redactor: &Redactor) {
    let mut reader = BufReader::new(reader);
    let mut text = LogText::default();
    let mut writable = true;
    let mut write = |line: &str| {
        if writable && let Err(error) = log.line(line) {
            eprintln!("the game's output is no longer saved: {error:#}");
            writable = false;
        }
    };
    let mut bytes = Vec::new();
    // Inside a line that was too long to keep.
    let mut skipping = false;
    loop {
        bytes.clear();
        match reader
            .by_ref()
            .take(LINE_LIMIT)
            .read_until(b'\n', &mut bytes)
        {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let complete = bytes.ends_with(b"\n");
        let cut = !complete && bytes.len() as u64 == LINE_LIMIT;
        if !skipping {
            if cut {
                // The cut may run through a token, so its surroundings go too.
                bytes.truncate((LINE_LIMIT - TOKEN_LIMIT) as usize);
            }
            let line = String::from_utf8_lossy(&bytes);
            let mut line = redactor.redact(line.trim_end_matches(['\n', '\r']));
            if cut {
                line.push_str(" [line shortened]");
            }
            // Again after unpacking, where an entry's lines are together.
            if let Some(line) = text.line(&line) {
                write(&redactor.redact(&line));
            }
        }
        skipping = cut;
    }
    if let Some(line) = text.finish() {
        write(&redactor.redact(&line));
    }
}

/// Only shown in lists, so a failure is not worth stopping the game for.
pub fn record_play(plan: &Plan) {
    if plan.instance.origin() != Origin::Native {
        return;
    }
    let recorded = minecraft_native::edit(&plan.instance, |manifest| {
        manifest.last_played = runtime::now();
        Ok(())
    });
    if let Err(error) = recorded {
        eprintln!("the last played time was not saved: {error:#}");
    }
}

pub fn ending(state: &Session) -> String {
    let reports = match state.crash_reports.len() {
        0 => "",
        1 => " and left a crash report",
        _ => " and left crash reports",
    };
    match (state.exit_code, state.exit_signal) {
        (Some(code), _) if code != 0 => {
            format!("Minecraft ended with exit code {code}{reports}")
        }
        (_, Some(signal)) => format!("Minecraft was ended by signal {signal}{reports}"),
        _ => format!("Minecraft exited{reports}"),
    }
}
