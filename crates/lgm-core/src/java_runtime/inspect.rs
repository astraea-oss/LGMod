//! What one Java executable is. The `release` file beside it is preferred;
//! running the executable is the fallback, with a time limit.
use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read},
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};

use super::{JavaRuntime, Source};

const TEXT_LIMIT: u64 = 64 * 1024;
const PROBE_TIME: Duration = Duration::from_secs(5);

/// The runtime installed in a Java home directory.
pub(super) fn installed(home: &Path, source: Source) -> Result<JavaRuntime> {
    executable_runtime(&java_in(home)?, source)
}
fn java_in(home: &Path) -> Result<PathBuf> {
    // Some Java 8 packages only have the inner runtime.
    ["bin/java", "jre/bin/java"]
        .into_iter()
        .map(|name| home.join(name))
        .find(|path| path.is_file())
        .context("No Java executable here")
}

/// A runtime found by looking around, not chosen by anyone: scripts and
/// launchers that merely sit at a `java` path are not run.
pub(super) fn executable_runtime(path: &Path, source: Source) -> Result<JavaRuntime> {
    let executable = path.canonicalize()?;
    ensure!(
        executable.file_name().is_some_and(|name| name == "java"),
        "Not a Java executable"
    );
    let architecture = elf_architecture(&executable)?.context("Not a Linux program")?;
    let home = executable
        .parent()
        .and_then(Path::parent)
        .context("Java has no home directory")?;
    let details = match release(home) {
        Ok(details) => details,
        Err(_) => {
            // Only run what no other user could have replaced.
            ensure!(
                private_to_user(&executable),
                "Java executable can be changed by other users"
            );
            probe(&executable)?
        }
    };
    Ok(JavaRuntime {
        source,
        major: details.major,
        version: details.version,
        vendor: details.vendor,
        architecture,
        headless: !has_window_libraries(home),
        executable,
    })
}

/// Whether only this user and the administrator can change what is at this real
/// path: the file, and every folder on the way to it.
pub(super) fn private_to_user(path: &Path) -> bool {
    let user = unsafe { libc::geteuid() };
    let own_group = std::cell::LazyCell::new(|| {
        let read = |path| fs::read_to_string(path).unwrap_or_default();
        own_group(user, &read("/etc/passwd"), &read("/etc/group"))
    });
    path.ancestors().all(|part| {
        part.symlink_metadata().is_ok_and(|metadata| {
            let mode = metadata.mode();
            // In a sticky folder such as /tmp, others can only add.
            let sticky = metadata.is_dir() && mode & 0o1000 != 0;
            [0, user].contains(&metadata.uid())
                && (sticky
                    || mode & 0o022 == 0
                    || mode & 0o002 == 0 && *own_group == Some(metadata.gid()))
        })
    })
}
/// The user's main group, if nobody else is in it. Many systems give each user
/// such a group, and let it write by default. `None` when that is not certain.
fn own_group(user: u32, passwd: &str, groups: &str) -> Option<u32> {
    let accounts: Vec<_> = passwd
        .lines()
        .filter_map(|line| {
            let mut fields = line.split(':');
            let name = fields.next()?;
            let id: u32 = fields.nth(1)?.parse().ok()?;
            Some((name, id, fields.next()?.parse::<u32>().ok()?))
        })
        .collect();
    let (name, _, group) = *accounts.iter().find(|(_, id, _)| *id == user)?;
    let members = groups.lines().find_map(|line| {
        let mut fields = line.split(':').skip(2);
        (fields.next()?.parse() == Ok(group)).then(|| fields.next().unwrap_or_default())
    })?;
    let alone = members
        .split(',')
        .all(|member| member.is_empty() || member == name)
        && accounts
            .iter()
            .all(|(_, id, main)| *main != group || *id == user);
    alone.then_some(group)
}

/// A path the user picked: a Java home, a `java` executable, or a script that
/// starts one. Because they picked it, it may be run to find out what it is.
pub(super) fn chosen(path: &Path) -> Result<JavaRuntime> {
    ensure!(path.is_absolute(), "The path must be absolute");
    let home = path.is_dir().then(|| java_in(path)).transpose()?;
    let path = home.as_deref().unwrap_or(path);
    ensure!(path.is_file(), "There is no Java at this path");
    if let Ok(runtime) = executable_runtime(path, Source::System) {
        return Ok(runtime);
    }
    let details = probe(path)?;
    Ok(JavaRuntime {
        source: Source::System,
        // The path is kept as given: a version manager may choose by name.
        executable: path.to_owned(),
        major: details.major,
        version: details.version,
        vendor: details.vendor,
        headless: details
            .home
            .is_some_and(|home| !has_window_libraries(&home)),
        architecture: details.architecture,
    })
}

pub(super) struct Details {
    pub major: u32,
    pub version: String,
    pub vendor: String,
    architecture: String,
    home: Option<PathBuf>,
}

fn release(home: &Path) -> Result<Details> {
    // For the runtime inside a Java 8 JDK the file is one level up.
    let outer = home
        .file_name()
        .is_some_and(|name| name == "jre")
        .then(|| home.parent())
        .flatten();
    let text = [Some(home), outer]
        .into_iter()
        .flatten()
        .find_map(|directory| bounded_text(&directory.join("release")).ok())
        .context("No release file")?;
    let values: HashMap<_, _> = text
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.trim(), value.trim().trim_matches('"')))
        .collect();
    details(
        values.get("JAVA_VERSION").copied(),
        values.get("IMPLEMENTOR").copied(),
        values.get("OS_ARCH").copied(),
        None,
    )
}

fn details(
    version: Option<&str>,
    vendor: Option<&str>,
    architecture: Option<&str>,
    home: Option<&str>,
) -> Result<Details> {
    let version = version.context("Java does not report its version")?;
    let clean = |value: &str| -> String {
        value
            .chars()
            .filter(|c| !c.is_control())
            .take(120)
            .collect()
    };
    Ok(Details {
        major: major(version).context("Java reports an unrecognised version")?,
        version: clean(version),
        vendor: clean(vendor.unwrap_or_default()),
        architecture: match architecture.unwrap_or_default() {
            "amd64" | "x64" => "x86_64".into(),
            "i386" | "i586" | "i686" => "x86".into(),
            other => clean(other),
        },
        home: home.map(PathBuf::from),
    })
}

/// `1.8.0_514` is Java 8; `21.0.13.1`, `25-ea` and `17` name it directly.
fn major(version: &str) -> Option<u32> {
    let mut numbers = version
        .split(|c: char| !c.is_ascii_digit())
        .map(str::parse::<u32>);
    match numbers.next()?.ok()? {
        1 => numbers.next()?.ok(),
        major => Some(major),
    }
}

/// Reads through links, because some distributions link this file, but never
/// waits on or reads anything except a small regular file.
fn bounded_text(path: &Path) -> Result<String> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file() && metadata.len() <= TEXT_LIMIT,
        "Unusable release file"
    );
    let mut text = String::new();
    file.take(TEXT_LIMIT).read_to_string(&mut text)?;
    Ok(text)
}

/// `None` when the file is not a Linux program.
fn elf_architecture(path: &Path) -> Result<Option<String>> {
    let mut header = [0u8; 20];
    ensure!(fs::metadata(path)?.is_file(), "Not a file");
    if File::open(path)?.read_exact(&mut header).is_err()
        || header[..4] != *b"\x7fELF"
        || header[5] != 1
    {
        return Ok(None);
    }
    Ok(Some(
        match (header[4], u16::from_le_bytes([header[18], header[19]])) {
            (2, 62) => "x86_64".into(),
            (2, 183) => "aarch64".into(),
            (1, 3) => "x86".into(),
            (1, 40) => "arm".into(),
            (_, other) => format!("machine {other}"),
        },
    ))
}

fn has_window_libraries(home: &Path) -> bool {
    [
        "lib",
        "lib/amd64",
        "lib/aarch64",
        "lib/i386",
        "jre/lib/amd64",
        "jre/lib/aarch64",
    ]
    .iter()
    .any(|directory| home.join(directory).join("libawt_xawt.so").is_file())
}

/// A program unpacked a moment ago can still be open for writing in a process
/// that another thread is just starting.
fn start(command: &mut Command) -> std::io::Result<Child> {
    let mut attempts = 0;
    loop {
        match command.spawn() {
            Err(error) if error.kind() == ErrorKind::ExecutableFileBusy && attempts < 50 => {
                attempts += 1;
                std::thread::sleep(Duration::from_millis(10));
            }
            result => return result,
        }
    }
}

/// Runs `java -version` without any inherited Java options, which could load
/// other code, and stops it with everything it started after a few seconds.
pub(super) fn probe(executable: &Path) -> Result<Details> {
    let mut command = Command::new(executable);
    command
        .args(["-XshowSettings:properties", "-version"])
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .process_group(0);
    crate::child_environment::for_tool(&mut command);
    let mut child = start(&mut command).context("Cannot start Java")?;
    let group = -(child.id() as i32);
    let output = child.stderr.take().unwrap();
    // Not joined: whatever keeps the pipe open is killed or left behind.
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = output.take(TEXT_LIMIT).read_to_end(&mut bytes);
        let _ = send.send(bytes);
    });
    let deadline = Instant::now() + PROBE_TIME;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if Instant::now() >= deadline {
            break None;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    if status.is_none() {
        unsafe { libc::kill(group, libc::SIGKILL) };
        let _ = child.wait();
    }
    let Some(status) = status else {
        bail!(
            "Java did not answer within {} seconds",
            PROBE_TIME.as_secs()
        );
    };
    ensure!(status.success(), "Java stopped with {status}");
    let bytes = receive
        .recv_timeout(Duration::from_secs(1))
        .context("Java did not close its output")?;
    let text = String::from_utf8_lossy(&bytes);
    let value = |key: &str| {
        text.lines().find_map(|line| {
            let (name, value) = line.split_once('=')?;
            (name.trim() == key).then(|| value.trim())
        })
    };
    details(
        value("java.version"),
        value("java.vendor"),
        value("os.arch"),
        value("java.home"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_group_without_anyone_else_counts_as_the_users_own() {
        let passwd = "root:x:0:0::/root:/bin/sh\nalex:x:1000:1000::/home/alex:/bin/sh\n";
        let own = |passwd: &str, groups: &str| own_group(1000, passwd, groups);
        assert_eq!(
            own(passwd, "wheel:x:10:alex,sam\nalex:x:1000:\n"),
            Some(1000)
        );
        assert_eq!(own(passwd, "alex:x:1000:alex\n"), Some(1000));
        assert_eq!(own(passwd, "alex:x:1000:sam\n"), None);
        assert_eq!(own(passwd, "wheel:x:10:alex\n"), None, "unknown group");
        let shared = format!("{passwd}sam:x:1001:1000::/home/sam:/bin/sh\n");
        assert_eq!(own(&shared, "alex:x:1000:\n"), None);
        assert_eq!(own("", "alex:x:1000:\n"), None, "unknown user");
    }
}
