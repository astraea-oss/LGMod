//! Does the work of an official NeoForge or Forge installer in the shared cache.
//! Its steps run once: later launches only check what they created.
//!
//! Steps write to a folder of their own. Only when all of them succeeded are the
//! results moved into the cache, so a failed or cancelled step leaves nothing
//! that could be mistaken for a finished file.
use super::process;
use crate::minecraft_install::{Check, File, Installer, hash_file, remember, requirements};
use anyhow::{Context, Result, bail, ensure};
use lgm_core::{
    forge_installer::{Archive, Command, InstallProfile, Places, main_class},
    java_runtime::JavaRuntime,
    minecraft::plain_file,
    minecraft_instance::ModLoader,
    minecraft_profile::Profile,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::CString,
    fs,
    io::Read,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::ExitStatus,
    time::Duration,
};

const METADATA_LIMIT: u64 = 8 << 20;
/// The slowest known step takes about 20 seconds on an ordinary computer.
const STEP_LIMIT: Duration = Duration::from_secs(15 * 60);
/// Several times what any known installer writes. Steps that run out of space
/// fail with little more than a Java stack trace.
const FREE_SPACE: u64 = 512 << 20;

/// Different versions share some results, and a step can use all of the
/// computer's memory, so installers take turns.
static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Kept beside the installer: what it created. Each file's hash is remembered
/// beside that file.
#[derive(Deserialize, Serialize)]
struct Record {
    installer: String,
    /// Relative to the library folder.
    files: BTreeSet<String>,
}

/// Returns the loader's profile once every file only its installer can supply is
/// in the cache. `jar` is the installer itself; it has to use the format
/// [`InstallProfile`] reads. Installers without steps never start Java.
pub async fn run(
    installer: &mut Installer,
    loader: &ModLoader,
    jar: File,
    minecraft: &Profile,
    java: &JavaRuntime,
) -> Result<Profile> {
    let label = loader.kind.label();
    installer
        .files(
            vec![jar.clone()],
            &format!("Downloading the {label} installer"),
        )
        .await
        .with_context(|| {
            format!(
                "Cannot get {label} {} for Minecraft {}. Check that this version exists",
                loader.version,
                minecraft.id()
            )
        })?;
    let path = jar.target.clone();
    let (profile, version) = tokio::task::spawn_blocking(move || {
        let mut archive = Archive::open(&path)?;
        let profile =
            InstallProfile::parse(&archive.read("install_profile.json", METADATA_LIMIT)?)?;
        let version = Profile::parse(&archive.read(profile.version_entry(), METADATA_LIMIT)?)?;
        Ok::<_, anyhow::Error>((profile, version))
    })
    .await??;
    ensure!(
        profile.minecraft() == minecraft.id(),
        "{label} {} is made for Minecraft {}, not {}",
        loader.version,
        profile.minecraft(),
        minecraft.id()
    );
    let mut build = Build {
        installer,
        label,
        jar,
        minecraft,
        java,
        profile,
    };
    if !build.finished().await? {
        let turn = TURN.lock();
        let _turn = build
            .installer
            .handle
            .cancellable(async { Ok(turn.await) })
            .await?;
        // Another instance may have done it in the meantime.
        if !build.finished().await? {
            build.run(&version).await?;
        }
    }
    Ok(version)
}

fn beside(path: &Path, extension: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(extension);
    name.into()
}
fn cached(libraries: &Path, path: &str, sha1: Option<String>) -> File {
    File {
        target: libraries.join(path),
        urls: Vec::new(),
        sha1,
        size: None,
        check: Check::Contents,
    }
}
async fn all_present(files: Vec<File>) -> Result<bool> {
    Ok(tokio::task::spawn_blocking(move || files.iter().all(File::present)).await?)
}

/// Removed with everything in it.
struct Staging(PathBuf);
impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Build<'a> {
    installer: &'a mut Installer,
    label: &'static str,
    jar: File,
    minecraft: &'a Profile,
    java: &'a JavaRuntime,
    profile: InstallProfile,
}

impl Build<'_> {
    async fn finished(&self) -> Result<bool> {
        let (jar, libraries) = (self.jar.clone(), self.installer.cache.libraries());
        Ok(tokio::task::spawn_blocking(move || {
            let mut bytes = Vec::new();
            let record = plain_file(&beside(&jar.target, ".files.json"), METADATA_LIMIT)
                .and_then(|mut file| Ok(file.read_to_end(&mut bytes)?))
                .and_then(|_| Ok(serde_json::from_slice::<Record>(&bytes)?));
            record.is_ok_and(|record| {
                Some(record.installer) == jar.expected_sha1()
                    && record.files.iter().all(|path| {
                        lgm_core::projection::validate_destination(path).is_ok()
                            && cached(&libraries, path, None).present()
                    })
            })
        })
        .await?)
    }

    async fn run(&mut self, version: &Profile) -> Result<()> {
        let libraries = self.installer.cache.libraries();
        enough_space(&libraries)?;
        ensure!(
            !libraries.to_string_lossy().contains(':'),
            "Java cannot use a folder with a colon in its name: {}",
            libraries.display()
        );
        let needs = requirements(&self.minecraft.clone().merge(version.clone())?, false)?;
        let mut downloads = Vec::new();
        // Paths the steps find in the cache; all others are in the staging folder.
        let mut ready = BTreeSet::new();
        let mut published = BTreeMap::new();
        for library in self.profile.libraries().iter().chain(&needs.libraries) {
            let path = library
                .path
                .to_str()
                .context("Invalid library path")?
                .to_owned();
            if !library.urls.is_empty() {
                ready.insert(path);
                downloads.push(self.installer.library(library));
            } else if let Some(sha1) = &library.sha1 {
                published.insert(path, sha1.to_ascii_lowercase());
            }
        }
        // What can be downloaded never comes from the installer.
        let downloadable = ready.clone();
        self.installer
            .files(
                downloads,
                &format!("Downloading what the {} installer needs", self.label),
            )
            .await?;

        let staging = Staging(
            self.installer
                .cache
                .downloads()
                .join(uuid::Uuid::new_v4().to_string()),
        );
        self.unpack(&staging.0).await?;
        let mut reused = Vec::new();
        let mut expected = BTreeSet::new();
        let count = self.profile.client_processors().count();
        for index in 0..count {
            let command = self.command(index, &staging.0, &ready)?;
            let title = format!("step {} of {count} ({})", index + 1, command.name);
            self.installer.handle.report(
                index as u64,
                count as u64,
                &format!("Preparing {}: {title}", self.label),
            )?;
            let outputs = command
                .outputs
                .iter()
                .map(|(path, sha1)| cached(&libraries, path, Some(sha1.clone())))
                .collect::<Vec<_>>();
            if !outputs.is_empty() && all_present(outputs).await? {
                for (path, _) in command.outputs {
                    ready.insert(path.clone());
                    reused.push(path);
                }
                continue;
            }
            self.step(&command, &title, &staging.0, &ready).await?;
            expected.extend(command.artifacts);
            published.extend(command.outputs);
        }
        expected.retain(|path| !ready.contains(path));
        let handle = self.installer.handle.clone();
        let (jar, label) = (self.jar.clone(), self.label);
        self.installer
            .handle
            .report(count as u64, count as u64, &format!("Saving {label}"))?;
        tokio::task::spawn_blocking(move || {
            let staged = staging.0.join("libraries");
            for path in &expected {
                ensure!(
                    staged.join(path).is_file(),
                    "{label}'s installer finished without creating {path}"
                );
            }
            let mut files = Vec::new();
            list(&staged, "", &mut files)?;
            files.retain(|path| !downloadable.contains(path));
            // Everything is checked before anything is moved.
            let mut hashes = Vec::new();
            for path in files {
                handle.check()?;
                hashes.push((check(&staged, &path, published.get(&path), label)?, path));
            }
            let mut record = Record {
                installer: jar.expected_sha1().context("The installer has no hash")?,
                files: reused.into_iter().collect(),
            };
            for (sha1, path) in hashes {
                publish(&staged, &libraries, &path, &sha1, published.get(&path))?;
                record.files.insert(path);
            }
            lgm_core::session_report::write_atomic(
                &beside(&jar.target, ".files.json"),
                &serde_json::to_value(record)?,
            )
        })
        .await?
    }

    async fn unpack(&self, staging: &Path) -> Result<()> {
        let data = self.profile.embedded_data()?;
        let (jar, staging) = (self.jar.target.clone(), staging.to_owned());
        let handle = self.installer.handle.clone();
        tokio::task::spawn_blocking(move || {
            for folder in ["", "temporary", "empty"] {
                fs::create_dir(staging.join(folder))?;
            }
            let mut check = || handle.check();
            let mut archive = Archive::open(&jar)?;
            archive.unpack(&staging.join("libraries"), &mut check, |name| {
                name.strip_prefix("maven/")
            })?;
            let unpacked = staging.join("unpacked");
            archive.unpack(&unpacked, &mut check, |name| {
                data.contains(name).then_some(name)
            })?;
            for name in &data {
                ensure!(
                    unpacked.join(name).is_file(),
                    "The installer has no {name}, which it needs"
                );
            }
            Ok(())
        })
        .await?
    }

    fn command(&self, index: usize, staging: &Path, ready: &BTreeSet<String>) -> Result<Command> {
        let cache = self.installer.cache.libraries();
        let staged = staging.join("libraries");
        let artifact = |path: &str| {
            if ready.contains(path) {
                cache.join(path)
            } else {
                staged.join(path)
            }
        };
        self.profile
            .client_processors()
            .nth(index)
            .context("Missing step")?
            .command(&Places {
                root: staging,
                libraries: &staged,
                data: &staging.join("unpacked"),
                installer: &self.jar.target,
                minecraft_jar: &cache.join(self.minecraft.client()?.path),
                artifact: &artifact,
            })
    }

    async fn step(
        &mut self,
        command: &Command,
        title: &str,
        staging: &Path,
        ready: &BTreeSet<String>,
    ) -> Result<()> {
        let staged = staging.join("libraries");
        for path in command
            .artifacts
            .iter()
            .filter(|path| !ready.contains(*path))
        {
            fs::create_dir_all(staged.join(path).parent().context("Invalid path")?)?;
        }
        // The step would fetch the same file itself, unchecked.
        if let Some(path) = command.mojang_mappings()
            && let Some(mappings) = self.minecraft.client_mappings()?
        {
            let file = File {
                target: staged.join(path),
                ..self.installer.library(&mappings)
            };
            return self
                .installer
                .files(vec![file], "Downloading Mojang's mappings")
                .await;
        }
        let failed = || format!("{}'s installer failed in {title}", self.label);
        let mut java = std::process::Command::new(&self.java.executable);
        java.arg(format!(
            "-Djava.io.tmpdir={}",
            staging.join("temporary").display()
        ))
        .arg("-cp")
        .arg(std::env::join_paths(&command.class_path)?)
        .arg(main_class(&command.class_path[0]).with_context(failed)?)
        .args(&command.arguments)
        .current_dir(staging.join("empty"));
        for name in [
            "JAVA_TOOL_OPTIONS",
            "_JAVA_OPTIONS",
            "JDK_JAVA_OPTIONS",
            "CLASSPATH",
            "LD_LIBRARY_PATH",
            "LD_PRELOAD",
        ] {
            java.env_remove(name);
        }
        let ended = process::run(&self.installer.handle, java, STEP_LIMIT).await?;
        let problem = match ended.status {
            Some(status) if status.success() => {
                let (staged, outputs) = (staged.clone(), command.outputs.clone());
                tokio::task::spawn_blocking(move || {
                    outputs
                        .iter()
                        .find_map(|(path, sha1)| match hash_file(&staged.join(path)) {
                            Ok(hash) if hash == *sha1 => None,
                            Ok(_) => Some(format!("{path} does not match its published checksum")),
                            Err(_) => Some(format!("{path} was not created")),
                        })
                })
                .await?
            }
            Some(status) => Some(describe(status)),
            None => Some(format!(
                "it did not finish within {} minutes",
                STEP_LIMIT.as_secs() / 60
            )),
        };
        let Some(problem) = problem else {
            return Ok(());
        };
        let log = beside(&self.jar.target, ".log");
        let saved = match fs::write(&log, &ended.output) {
            Ok(()) => format!("\nFull output: {}", log.display()),
            Err(_) => String::new(),
        };
        bail!("{}: {problem}{}{saved}", failed(), excerpt(&ended.output));
    }
}

fn describe(status: ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt;
    match (status.code(), status.signal()) {
        (Some(code), _) => format!("exit code {code}"),
        (_, Some(signal)) => format!("ended by signal {signal}"),
        _ => "it ended unexpectedly".into(),
    }
}
/// The last lines, without the frames of a stack trace, short enough for a
/// message. Java names the reason before the frames.
fn excerpt(output: &str) -> String {
    let lines = output
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.is_empty() && !line.trim_start().starts_with("at "))
        .collect::<Vec<_>>();
    lines[lines.len().saturating_sub(6)..]
        .iter()
        .map(|line| format!("\n{}", line.chars().take(200).collect::<String>()))
        .collect()
}

fn enough_space(folder: &Path) -> Result<()> {
    let path = CString::new(folder.as_os_str().as_bytes())?;
    let mut space: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &mut space) } != 0 {
        return Err(std::io::Error::last_os_error()).context("Cannot check the free space");
    }
    ensure!(
        space.f_bavail.saturating_mul(space.f_frsize) >= FREE_SPACE,
        "Less than {} MB are free in {}",
        FREE_SPACE >> 20,
        folder.display()
    );
    Ok(())
}

/// All files below `root`, relative to it. Links and devices are refused.
fn list(root: &Path, below: &str, files: &mut Vec<String>) -> Result<()> {
    for entry in fs::read_dir(root.join(below))? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_str().context("A step created an invalid name")?;
        let path = if below.is_empty() {
            name.to_owned()
        } else {
            format!("{below}/{name}")
        };
        let kind = entry.file_type()?;
        if kind.is_dir() {
            list(root, &path, files)?;
        } else {
            ensure!(kind.is_file(), "A step created an unusual file: {path}");
            lgm_core::projection::validate_destination(&path)?;
            files.push(path);
        }
    }
    Ok(())
}
fn check(staged: &Path, path: &str, published: Option<&String>, label: &str) -> Result<String> {
    let file = staged.join(path);
    let sha1 = hash_file(&file)?;
    match published {
        Some(expected) => ensure!(
            sha1 == *expected,
            "{path} from {label}'s installer does not match its published checksum"
        ),
        // Nothing else says whether it is complete.
        None if path.ends_with(".jar") => {
            zip::ZipArchive::new(fs::File::open(&file)?)
                .with_context(|| format!("{label}'s installer created an unreadable {path}"))?;
        }
        None => {}
    }
    Ok(sha1)
}
/// Several versions create some of the same files, not always with the same
/// bytes. A good one stays, because a running game may be using it.
fn publish(
    staged: &Path,
    libraries: &Path,
    path: &str,
    sha1: &str,
    published: Option<&String>,
) -> Result<()> {
    let file = cached(libraries, path, published.cloned());
    if file.present() {
        if published.is_some() {
            remember(&file.target, sha1)?;
        }
        return Ok(());
    }
    fs::create_dir_all(file.target.parent().context("Invalid path")?)?;
    remember(&file.target, sha1)?;
    fs::rename(staged.join(path), &file.target)?;
    Ok(())
}

#[cfg(test)]
#[path = "installer_tests.rs"]
pub(crate) mod tests;
