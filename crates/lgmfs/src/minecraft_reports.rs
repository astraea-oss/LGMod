//! Crash reports and logs the game wrote itself, which can hold the account's
//! token: finding them, and having it removed.
use crate::log_redaction::redact_file;
use lgm_core::{credentials::Redactor, minecraft_session::Plan};
use std::{
    collections::HashSet,
    ffi::OsStr,
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

const MAX_CRASH_REPORTS: usize = 20;
/// More would not fit into a session's description.
const MAX_NAMED: usize = 5;

fn is_crash_report(name: &str) -> bool {
    name.starts_with("crash-") && name.ends_with(".txt")
}
fn is_java_report(name: &str) -> bool {
    name.starts_with("hs_err_pid") && name.ends_with(".log")
}
/// Log4j packs the current log when a day or a game starts, whoever starts it.
fn is_log(name: &str) -> bool {
    name.ends_with(".log") || name.ends_with(".log.gz")
}

/// Crash reports of the game and of Java itself, relative to the game folder.
pub fn crash_reports(game: &Path, since: SystemTime) -> Vec<String> {
    let mut found = written_since(&game.join("crash-reports"), since, is_crash_report).files;
    found.extend(written_since(game, since, is_java_report).files);
    found
        .iter()
        .filter_map(|path| Some(path.strip_prefix(game).ok()?.to_str()?.to_owned()))
        .take(MAX_CRASH_REPORTS)
        .collect()
}

#[derive(Default)]
struct Written {
    files: Vec<PathBuf>,
    /// Links are never followed: they can lead anywhere.
    links: Vec<PathBuf>,
    /// Could not be looked at, and why.
    failed: Vec<(PathBuf, String)>,
}
impl Written {
    /// What does not exist, or not any more, is not missed.
    fn fail(&mut self, path: &Path, error: &std::io::Error) {
        if error.kind() != std::io::ErrorKind::NotFound {
            self.failed.push((path.to_owned(), error.to_string()));
        }
    }
}
/// Files written directly in a plain folder.
fn written_since(directory: &Path, since: SystemTime, wanted: fn(&str) -> bool) -> Written {
    // File times come from a coarser clock than the start time.
    let since = since - Duration::from_secs(1);
    let mut found = Written::default();
    match directory.symlink_metadata() {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(metadata) if metadata.is_symlink() => {
            found.links.push(directory.to_owned());
            return found;
        }
        Ok(_) => return found,
        Err(error) => {
            found.fail(directory, &error);
            return found;
        }
    }
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) => {
            found.fail(directory, &error);
            return found;
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                found.fail(directory, &error);
                continue;
            }
        };
        if !wanted(&entry.file_name().to_string_lossy()) {
            continue;
        }
        let path = entry.path();
        // Of what a link leads to, if it is one.
        match fs::metadata(&path).and_then(|metadata| metadata.modified()) {
            Ok(time) if time >= since => {}
            Ok(_) => continue,
            Err(error) => {
                found.fail(&path, &error);
                continue;
            }
        }
        match entry.file_type() {
            Ok(kind) if kind.is_file() => found.files.push(path),
            Ok(kind) if kind.is_symlink() => found.links.push(path),
            Ok(_) => {}
            Err(error) => found.fail(&path, &error),
        }
    }
    found.files.sort();
    found.links.sort();
    found
}

/// What could not be checked, for the user to know. Empty is the normal case.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Unchecked {
    /// Path in the game folder, and why.
    pub files: Vec<(String, String)>,
    /// Some program still had one of them open, so trying again can help.
    pub in_use: bool,
}
impl Unchecked {
    /// Ends a session's description. Empty when everything was checked.
    pub fn warning(&self) -> String {
        if self.files.is_empty() {
            return String::new();
        }
        let mut names = self
            .files
            .iter()
            .take(MAX_NAMED)
            .map(|(name, reason)| format!("{name} ({reason})"))
            .collect::<Vec<_>>()
            .join(", ");
        if self.files.len() > MAX_NAMED {
            names.push_str(&format!(" and {} more", self.files.len() - MAX_NAMED));
        }
        format!(
            ". LGMod could not check these for your sign-in token: {names}. Do not share them without looking through them"
        )
    }
}

/// Removes tokens from everything the game wrote since then. Failing to must
/// not turn a finished game into a broken session, so it is only reported.
pub fn redact(game: &Path, since: SystemTime, redactor: &Redactor) -> Unchecked {
    let mut unchecked = Unchecked::default();
    let mut missed = |path: &Path, reason: String| {
        let name = path.strip_prefix(game).unwrap_or(path);
        unchecked.files.push((name.display().to_string(), reason));
    };
    let mut files = Vec::new();
    for (directory, wanted) in [
        (game.join("crash-reports"), is_crash_report as fn(&str) -> _),
        (game.to_owned(), is_java_report),
        (game.join("logs"), is_log),
    ] {
        let found = written_since(&directory, since, wanted);
        files.extend(found.files);
        for link in found.links {
            missed(&link, "it is a link to another place".into());
        }
        for (path, reason) in found.failed {
            missed(&path, format!("it cannot be read: {reason}"));
        }
    }
    let open = if files.is_empty() {
        HashSet::new()
    } else {
        open_files()
    };
    let mut in_use = false;
    for path in files {
        // Its writer would go on writing into the replaced file.
        if path
            .symlink_metadata()
            .is_ok_and(|metadata| open.contains(&(metadata.dev(), metadata.ino())))
        {
            in_use = true;
            missed(&path, "a program still has it open".into());
        } else if let Err(error) = redact_file(&path, redactor) {
            missed(&path, format!("{error:#}"));
        }
    }
    unchecked.in_use = in_use;
    unchecked
}

/// Device and inode of every file the user's Java processes have open.
fn open_files() -> HashSet<(u64, u64)> {
    fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|process| process.path())
        .filter(|process| {
            fs::read_link(process.join("exe"))
                .ok()
                .as_deref()
                .and_then(Path::file_name)
                .is_some_and(|name| name == OsStr::new("java") || name == OsStr::new("javaw"))
        })
        .filter_map(|process| fs::read_dir(process.join("fd")).ok())
        .flatten()
        .filter_map(|descriptor| fs::metadata(descriptor.ok()?.path()).ok())
        .filter(|metadata| metadata.is_file())
        .map(|metadata| (metadata.dev(), metadata.ino()))
        .collect()
}

/// Without the worker's `redactor`, credentials are recognised by where they
/// stand, such as after `--accessToken`.
pub fn redact_session(plan: &Plan, redactor: &Redactor) -> Unchecked {
    let (Some(_), Some(game)) = (&plan.direct, &plan.instance.game_directory) else {
        return Unchecked::default();
    };
    // Written just before the worker started. Without it, check every report.
    let since = fs::metadata(plan.session_dir.join("minecraft-plan.json"))
        .and_then(|metadata| metadata.modified())
        .unwrap_or(SystemTime::UNIX_EPOCH + Duration::from_secs(1));
    redact(game, since, redactor)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, read::GzDecoder, write::GzEncoder};
    use lgm_core::credentials::Secret;
    use std::{
        fs::File,
        io::{BufWriter, Read, Write},
    };

    const TOKEN: &str = "fixture-token-without-any-known-form";

    struct Game(tempfile::TempDir);
    impl Game {
        fn new() -> Self {
            let game = Self(tempfile::tempdir().unwrap());
            fs::create_dir(game.0.path().join("logs")).unwrap();
            game
        }
        fn path(&self, name: &str) -> PathBuf {
            self.0.path().join(name)
        }
        fn redact(&self) -> Unchecked {
            let redactor = Redactor::default();
            redactor.register(&Secret::new(TOKEN));
            redact(
                self.0.path(),
                SystemTime::now() - Duration::from_secs(60),
                &redactor,
            )
        }
    }
    fn pack(path: &Path, text: &str) {
        let mut encoder = GzEncoder::new(File::create(path).unwrap(), Compression::fast());
        encoder.write_all(text.as_bytes()).unwrap();
        encoder.finish().unwrap();
    }
    fn unpack(path: &Path) -> String {
        let mut text = String::new();
        GzDecoder::new(File::open(path).unwrap())
            .read_to_string(&mut text)
            .unwrap();
        text
    }

    #[test]
    fn a_log_packed_during_the_session_loses_the_token_too() {
        let game = Game::new();
        let (new, old) = (
            game.path("logs/2026-12-27-1.log.gz"),
            game.path("logs/2026-12-01-1.log.gz"),
        );
        pack(&new, &format!("before\nSetting user {TOKEN}\nafter\n"));
        pack(&old, &format!("{TOKEN}\n"));
        File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(3600))
            .unwrap();
        assert_eq!(game.redact(), Unchecked::default());
        assert_eq!(unpack(&new), "before\nSetting user [redacted]\nafter\n");
        // Another session's.
        assert!(unpack(&old).contains(TOKEN));
        assert_eq!(fs::read_dir(game.path("logs")).unwrap().count(), 2);
    }

    #[test]
    fn logs_larger_than_memory_should_hold_are_cleaned_in_pieces() {
        let game = Game::new();
        let path = game.path("logs/debug.log");
        let line =
            "[12:00:00] [main/INFO]: an ordinary line of about eighty characters, repeated\n";
        let mut file = BufWriter::new(File::create(&path).unwrap());
        let mut expected = 0;
        for index in 0..70 * 16 {
            for _ in 0..850 {
                file.write_all(line.as_bytes()).unwrap();
            }
            // Values on the next line, at ever different places in a piece.
            let filler = "x".repeat(index * 37 % 2000);
            write!(file, "{filler} --accessToken\n\nsecret{index}\n{TOKEN}\n").unwrap();
            expected += 2;
        }
        file.into_inner().unwrap();
        assert!(fs::metadata(&path).unwrap().len() > 64 << 20);
        assert_eq!(game.redact(), Unchecked::default());
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains(TOKEN) && !text.contains("secret"));
        assert_eq!(text.matches("[redacted]").count(), expected);
        assert_eq!(text.matches(line).count(), 70 * 16 * 850);
    }

    #[test]
    fn what_cannot_be_checked_is_named_and_left_alone() {
        let game = Game::new();
        let elsewhere = tempfile::tempdir().unwrap();
        let target = elsewhere.path().join("other.log");
        fs::write(&target, TOKEN).unwrap();
        std::os::unix::fs::symlink(&target, game.path("logs/latest.log")).unwrap();
        std::os::unix::fs::symlink(elsewhere.path(), game.path("crash-reports")).unwrap();
        fs::write(game.path("logs/broken.log.gz"), "not packed").unwrap();
        fs::write(game.path("logs/one-line.log"), "x".repeat(20 << 20)).unwrap();
        File::create(game.path("logs/huge.log"))
            .unwrap()
            .set_len((4 << 30) + 1)
            .unwrap();
        let unchecked = game.redact();
        let names: Vec<_> = unchecked.files.iter().map(|(name, _)| &**name).collect();
        assert_eq!(
            names,
            [
                "crash-reports",
                "logs/latest.log",
                "logs/broken.log.gz",
                "logs/huge.log",
                "logs/one-line.log"
            ]
        );
        assert!(!unchecked.in_use);
        assert!(unchecked.warning().contains("logs/huge.log"));
        assert_eq!(fs::read_to_string(&target).unwrap(), TOKEN);
        assert_eq!(fs::read_dir(game.path("logs")).unwrap().count(), 4);
    }

    #[test]
    fn a_folder_or_file_that_cannot_be_looked_at_is_named() {
        use std::os::unix::fs::PermissionsExt;
        let game = Game::new();
        assert_eq!(game.redact(), Unchecked::default(), "missing is not unread");
        fs::write(game.path("logs/latest.log"), TOKEN).unwrap();
        let mode = |mode| {
            fs::set_permissions(game.path("logs"), fs::Permissions::from_mode(mode)).unwrap()
        };
        // Names cannot be listed; then they can, but not what they stand for.
        for (denied, name) in [(0o000, "logs"), (0o400, "logs/latest.log")] {
            mode(denied);
            let unchecked = game.redact();
            mode(0o700);
            assert_eq!(unchecked.files.len(), 1, "{unchecked:?}");
            assert_eq!(unchecked.files[0].0, name);
            assert!(unchecked.warning().contains("cannot be read"));
        }
        assert_eq!(game.redact(), Unchecked::default());
    }
}
