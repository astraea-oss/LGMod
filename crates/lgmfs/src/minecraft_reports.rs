//! Crash reports and logs the game wrote itself, which can hold the account's
//! token: finding them, and removing it.
use anyhow::{Context, Result};
use lgm_core::{credentials::Redactor, minecraft::plain_file, minecraft_session::Plan};
use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

const SIZE_LIMIT: u64 = 64 << 20;
const MAX_CRASH_REPORTS: usize = 20;

/// Crash reports of the game and of Java itself, relative to the game folder.
pub fn crash_reports(game: &Path, since: SystemTime) -> Vec<String> {
    all_crash_reports(game, since)
        .iter()
        .filter_map(|path| Some(path.strip_prefix(game).ok()?.to_str()?.to_owned()))
        .take(MAX_CRASH_REPORTS)
        .collect()
}
fn all_crash_reports(game: &Path, since: SystemTime) -> Vec<PathBuf> {
    let mut found = written_since(&game.join("crash-reports"), since, |name| {
        name.starts_with("crash-") && name.ends_with(".txt")
    });
    found.extend(written_since(game, since, |name| {
        name.starts_with("hs_err_pid") && name.ends_with(".log")
    }));
    found
}

/// Plain files written directly in a plain folder.
fn written_since(
    directory: &Path,
    since: SystemTime,
    wanted: impl Fn(&str) -> bool,
) -> Vec<PathBuf> {
    // File times come from a coarser clock than the start time.
    let since = since - Duration::from_secs(1);
    if !directory.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return vec![];
    }
    let mut found = fs::read_dir(directory)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_str().is_some_and(&wanted))
        .filter(|entry| {
            entry.metadata().is_ok_and(|metadata| {
                metadata.is_file() && metadata.modified().is_ok_and(|time| time >= since)
            })
        })
        .map(|entry| entry.path())
        .collect::<Vec<_>>();
    found.sort();
    found
}

/// Removes tokens from everything the game wrote since then. Failing to is
/// reported, but must not turn a finished game into a broken session.
pub fn redact(game: &Path, since: SystemTime, redactor: &Redactor) {
    let mut files = all_crash_reports(game, since);
    // Old versions write the session token to their own log.
    files.extend(written_since(&game.join("logs"), since, |name| {
        name.ends_with(".log")
    }));
    for path in files {
        if let Err(error) = redact_file(&path, redactor) {
            eprintln!("cannot check {} for the token: {error:#}", path.display());
        }
    }
}

/// For a session whose worker died, and the token with it. Credentials are
/// then recognised by where they stand, such as after `--accessToken`.
pub fn redact_after_worker(plan: &Plan) {
    if plan.direct.is_none() {
        return;
    }
    let Some(game) = &plan.instance.game_directory else {
        return;
    };
    // Written just before the worker started. Without it, check every report.
    let since = fs::metadata(plan.session_dir.join("minecraft-plan.json"))
        .and_then(|metadata| metadata.modified())
        .unwrap_or(SystemTime::UNIX_EPOCH + Duration::from_secs(1));
    redact(game, since, &Redactor::default());
}

fn redact_file(path: &Path, redactor: &Redactor) -> Result<()> {
    let mut file = plain_file(path, SIZE_LIMIT)?;
    let mode = file.metadata()?.permissions().mode();
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let cleaned = match std::str::from_utf8(&bytes) {
        Ok(text) => redactor.redact(text).into_bytes(),
        // Another encoding, where only lines with a token may change.
        Err(_) => bytes
            .split_inclusive(|byte| *byte == b'\n')
            .flat_map(|line| {
                let text = String::from_utf8_lossy(line);
                let cleaned = redactor.redact(&text);
                if cleaned == text {
                    line.to_vec()
                } else {
                    cleaned.into_bytes()
                }
            })
            .collect(),
    };
    if cleaned == bytes {
        return Ok(());
    }
    let name = path.file_name().context("Invalid log name")?;
    let temporary = path.with_file_name(format!(".{}.lgmod", name.to_string_lossy()));
    let result = (|| -> Result<()> {
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        output.write_all(&cleaned)?;
        output.set_permissions(fs::Permissions::from_mode(mode & 0o777))?;
        fs::rename(&temporary, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}
