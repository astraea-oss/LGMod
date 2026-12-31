//! Crash reports and logs the game wrote itself, which can hold the account's
//! token: finding them, and having it removed.
use crate::log_redaction::redact_file;
use lgm_core::{
    credentials::Redactor,
    minecraft_session::{Plan, is_java, recorded},
};
use std::{
    collections::HashSet,
    ffi::OsStr,
    fs::{self, File, OpenOptions},
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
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
    PLACES[..2]
        .iter()
        .flat_map(|(folder, wanted)| written_since(game, folder, since, *wanted).files)
        .filter_map(|path| Some(path.to_str()?.to_owned()))
        .take(MAX_CRASH_REPORTS)
        .collect()
}

type Wanted = fn(&str) -> bool;
/// Folders in the game folder, and what in them can hold a token.
const PLACES: [(&str, Wanted); 3] = [
    ("crash-reports", is_crash_report),
    (".", is_java_report),
    ("logs", is_log),
];

/// Paths are relative to the game folder.
#[derive(Default)]
struct Written {
    /// Kept open: a folder that is swapped for a link changes nothing.
    folder: Option<File>,
    files: Vec<PathBuf>,
    /// Links are never followed: they can lead anywhere.
    links: Vec<PathBuf>,
    /// Could not be looked at, and why.
    failed: Vec<(PathBuf, String)>,
}
impl Written {
    /// What does not exist, or not any more, is not missed.
    fn fail(&mut self, path: PathBuf, error: &std::io::Error) {
        if error.kind() != std::io::ErrorKind::NotFound {
            self.failed.push((path, error.to_string()));
        }
    }
}
fn open_folder(path: &Path, flags: i32) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | flags)
        .open(path)
}
/// The open folder itself, wherever its path leads by now.
fn through(folder: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", folder.as_raw_fd()))
}
/// Files written directly in one plain folder of the game.
fn written_since(game: &Path, folder: &str, since: SystemTime, wanted: Wanted) -> Written {
    // File times come from a coarser clock than the start time.
    let since = since - Duration::from_secs(1);
    let mut found = Written::default();
    let label = |name: &OsStr| match folder {
        "." => PathBuf::from(name),
        folder => Path::new(folder).join(name),
    };
    let path = game.join(folder);
    match path.symlink_metadata() {
        Ok(metadata) if metadata.is_symlink() => {
            found.links.push(folder.into());
            return found;
        }
        Ok(metadata) if !metadata.is_dir() => return found,
        _ => {}
    }
    let opened = open_folder(&path, libc::O_NOFOLLOW)
        .and_then(|open| Ok((fs::read_dir(through(&open))?, open)));
    let (entries, open) = match opened {
        Ok(opened) => opened,
        Err(error) => {
            found.fail(folder.into(), &error);
            return found;
        }
    };
    found.folder = Some(open);
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                found.fail(folder.into(), &error);
                continue;
            }
        };
        let name = entry.file_name();
        if !wanted(&name.to_string_lossy()) {
            continue;
        }
        // Of what a link leads to, if it is one.
        match fs::metadata(entry.path()).and_then(|metadata| metadata.modified()) {
            Ok(time) if time >= since => {}
            Ok(_) => continue,
            Err(error) => {
                found.fail(label(&name), &error);
                continue;
            }
        }
        match entry.file_type() {
            Ok(kind) if kind.is_file() => found.files.push(label(&name)),
            Ok(kind) if kind.is_symlink() => found.links.push(label(&name)),
            Ok(_) => {}
            Err(error) => found.fail(label(&name), &error),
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
///
/// `folder` is the game folder this session began with. Another one at the same
/// path is not the session's to change.
pub fn redact(
    game: &Path,
    folder: Option<(u64, u64)>,
    since: SystemTime,
    redactor: &Redactor,
) -> Unchecked {
    let mut unchecked = Unchecked::default();
    let mut missed =
        |path: &Path, reason: String| unchecked.files.push((path.display().to_string(), reason));
    let whole = Path::new("the game folder");
    let game = match open_folder(game, 0).and_then(|open| Ok((open.metadata()?, open))) {
        Ok((metadata, open)) if folder == Some((metadata.dev(), metadata.ino())) => open,
        Ok(_) => {
            missed(whole, "it is not the one this session began with".into());
            return unchecked;
        }
        Err(error) => {
            missed(whole, format!("it cannot be read: {error}"));
            return unchecked;
        }
    };
    let mut files = Vec::new();
    let mut folders = Vec::new();
    for (folder, wanted) in PLACES {
        let found = written_since(&through(&game), folder, since, wanted);
        for link in found.links {
            missed(&link, "it is a link to another place".into());
        }
        for (path, reason) in found.failed {
            missed(&path, format!("it cannot be read: {reason}"));
        }
        if let Some(open) = found.folder {
            files.extend(found.files.into_iter().map(|label| {
                let path = through(&open).join(label.file_name().unwrap_or_default());
                (label, path)
            }));
            folders.push(open);
        }
    }
    let open = if files.is_empty() {
        Some(HashSet::new())
    } else {
        open_files()
    };
    let mut in_use = false;
    for (label, path) in files {
        // Its writer would go on writing into the replaced file.
        let used = path.symlink_metadata().is_ok_and(|metadata| {
            open.as_ref()
                .is_none_or(|open| open.contains(&(metadata.dev(), metadata.ino())))
        });
        if used {
            in_use = true;
            missed(&label, "a program may still have it open".into());
        } else if let Err(error) = redact_file(&path, redactor) {
            missed(&label, format!("{error:#}"));
        }
    }
    unchecked.in_use = in_use;
    unchecked
}

/// Device and inode of every file the user's Java processes have open. `None`
/// when one of them cannot be looked into.
fn open_files() -> Option<HashSet<(u64, u64)>> {
    let mut open = HashSet::new();
    for process in fs::read_dir("/proc").ok()?.filter_map(Result::ok) {
        let own = process
            .metadata()
            .is_ok_and(|metadata| metadata.uid() == unsafe { libc::geteuid() });
        if !own || !is_java(&process.path()) {
            continue;
        }
        let descriptors = match fs::read_dir(process.path().join("fd")) {
            Ok(descriptors) => descriptors,
            Err(_) if !process.path().exists() => continue,
            Err(_) => return None,
        };
        open.extend(
            descriptors
                .filter_map(|descriptor| fs::metadata(descriptor.ok()?.path()).ok())
                .filter(|metadata| metadata.is_file())
                .map(|metadata| (metadata.dev(), metadata.ino())),
        );
    }
    Some(open)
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
    let folder = recorded(plan).and_then(|session| session.game_folder);
    redact(game, folder, since, redactor)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, read::GzDecoder, write::GzEncoder};
    use lgm_core::{credentials::Secret, minecraft_session::folder_identity};
    use std::io::{BufWriter, Read, Write};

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
                folder_identity(self.0.path()).ok(),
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

    #[test]
    fn nothing_is_changed_in_another_folder_at_the_same_path() {
        let other = Game::new();
        let log = other.path("logs/latest.log");
        fs::write(&log, TOKEN).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let game = temp.path().join("game");
        fs::create_dir(&game).unwrap();
        let folder = folder_identity(&game).ok();
        fs::remove_dir(&game).unwrap();
        std::os::unix::fs::symlink(other.0.path(), &game).unwrap();
        let redactor = Redactor::default();
        redactor.register(&Secret::new(TOKEN));
        let since = SystemTime::now() - Duration::from_secs(60);
        for expected in [folder, None] {
            let unchecked = redact(&game, expected, since, &redactor);
            assert!(unchecked.warning().contains("the game folder"));
            assert_eq!(fs::read_to_string(&log).unwrap(), TOKEN);
        }
        // A link that was there from the beginning is how some keep instances.
        let unchecked = redact(&game, folder_identity(&game).ok(), since, &redactor);
        assert_eq!(unchecked, Unchecked::default());
        assert_eq!(fs::read_to_string(&log).unwrap(), "[redacted]");
    }

    #[test]
    fn a_file_with_the_name_of_a_temporary_one_is_left_alone() {
        let game = Game::new();
        fs::write(game.path("logs/latest.log"), TOKEN).unwrap();
        let theirs = game.path("logs/.latest.log.lgmod");
        fs::write(&theirs, "theirs").unwrap();
        assert_eq!(game.redact(), Unchecked::default());
        assert_eq!(fs::read_to_string(&theirs).unwrap(), "theirs");
        assert_eq!(fs::read_dir(game.path("logs")).unwrap().count(), 2);
    }
}
