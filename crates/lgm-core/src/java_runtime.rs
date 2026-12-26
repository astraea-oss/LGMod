//! Java runtimes for Minecraft: which major version an instance needs, which
//! installed runtimes provide it, and the runtimes LGMod manages itself.
//!
//! Nothing here uses the network or knows where an override is stored. A caller
//! passes the override in and gets back either a runtime or the major version
//! to download.
use std::{
    fs::{self, File},
    os::fd::AsRawFd,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};

use crate::{
    extract::{self, Limits},
    paths::{AppPaths, secure_directory},
};

mod inspect;
mod scan;
pub use scan::ScanLocations;

/// The architecture of this computer, as Rust and Java 9+ name it.
pub const HOST_ARCHITECTURE: &str = std::env::consts::ARCH;

/// A Temurin JRE unpacks to about 200 MB and 330 entries.
const LIMITS: Limits = Limits {
    entries: 20_000,
    file_bytes: 512 << 20,
    total_bytes: 1 << 30,
};
const STAGING: &str = ".staging-";

/// The Java major version an instance runs on.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Requirement(u32);

impl Requirement {
    /// From `javaVersion.majorVersion` in Mojang's version metadata. Versions
    /// without one predate every other Java, and Java 16 (declared by 1.17 and
    /// 1.17.1) has no maintained runtime, so its successor is used.
    pub fn declared(major: Option<u32>) -> Self {
        Self(match major {
            None => 8,
            Some(16) => 17,
            Some(major) => major,
        })
    }
    /// The usual Java for a release whose metadata has not been fetched yet.
    /// `None` for snapshots and unrecognised versions.
    pub fn for_minecraft(version: &str) -> Option<Self> {
        let release = version.split(['-', ' ']).next()?;
        let mut parts = release.split('.').map(str::parse::<u32>);
        let (first, second) = (parts.next()?.ok()?, parts.next()?.ok()?);
        let third = parts.next().transpose().ok()?.unwrap_or(0);
        Some(Self(match (first, second, third) {
            (1, ..=16, _) => 8,
            (1, 17..=19, _) | (1, 20, ..=4) => 17,
            (1, _, _) => 21,
            (26.., _, _) => 25,
            _ => return None,
        }))
    }
    pub fn major(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Source {
    /// Downloaded and owned by LGMod.
    Managed,
    System,
}
impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Managed => "managed",
            Self::System => "system",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JavaRuntime {
    pub source: Source,
    pub executable: PathBuf,
    pub major: u32,
    /// As the runtime reports it, such as `21.0.13.1` or `1.8.0_514`.
    pub version: String,
    /// Empty when the runtime does not say.
    pub vendor: String,
    pub architecture: String,
    /// Lacks the window libraries that Minecraft 1.12.2 and older need.
    pub headless: bool,
}
impl JavaRuntime {
    fn suits(&self, major: u32) -> bool {
        self.major == major
            && self.architecture == HOST_ARCHITECTURE
            && !(self.headless && major == 8)
    }
}

/// What an instance should run on.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Resolution {
    /// The instance's own choice, with anything the user should know about it.
    Override {
        runtime: JavaRuntime,
        warnings: Vec<String>,
    },
    Managed(JavaRuntime),
    System(JavaRuntime),
    /// Nothing suitable is installed; LGMod can download this major version.
    Download {
        major: u32,
    },
}
impl Resolution {
    pub fn runtime(&self) -> Option<&JavaRuntime> {
        match self {
            Self::Override { runtime, .. } | Self::Managed(runtime) | Self::System(runtime) => {
                Some(runtime)
            }
            Self::Download { .. } => None,
        }
    }
    /// What the user should know about their own choice.
    pub fn warnings(&self) -> &[String] {
        match self {
            Self::Override { warnings, .. } => warnings,
            _ => &[],
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Override { .. } => "override",
            Self::Managed(_) => "managed",
            Self::System(_) => "system",
            Self::Download { .. } => "download",
        }
    }
}

pub struct JavaRuntimes {
    directory: PathBuf,
    locations: ScanLocations,
}

impl JavaRuntimes {
    pub fn new(paths: &AppPaths, locations: ScanLocations) -> Result<Self> {
        let shared = paths.data_dir.join("minecraft");
        let directory = shared.join("runtimes");
        secure_directory(&shared)?;
        secure_directory(&directory)?;
        Ok(Self {
            // Executables are compared with it by their real path.
            directory: directory.canonicalize()?,
            locations,
        })
    }

    /// Managed runtimes first, each group from the newest version down.
    pub fn list(&self) -> Result<Vec<JavaRuntime>> {
        let mut runtimes = self.managed()?;
        runtimes.extend(self.system());
        Ok(runtimes)
    }

    fn system(&self) -> Vec<JavaRuntime> {
        let mut found = scan::system(&self.locations);
        found.retain(|runtime| !runtime.executable.starts_with(&self.directory));
        found.sort_by_key(|r| std::cmp::Reverse(order(r)));
        found
    }

    fn managed(&self) -> Result<Vec<JavaRuntime>> {
        let mut found = Vec::new();
        for entry in fs::read_dir(&self.directory)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some((major, _)) = name.to_str().and_then(|name| name.split_once('-')) else {
                continue;
            };
            // A damaged runtime is not offered; downloading replaces it.
            if entry.file_type()?.is_dir()
                && let Ok(runtime) = inspect::installed(&entry.path(), Source::Managed)
                && runtime.major.to_string() == major
            {
                found.push(runtime);
            }
        }
        found.sort_by_key(|r| std::cmp::Reverse(order(r)));
        Ok(found)
    }

    /// An override is used even when its version looks wrong, but never
    /// replaced silently when it cannot run.
    pub fn resolve(
        &self,
        requirement: Requirement,
        java_override: Option<&Path>,
    ) -> Result<Resolution> {
        let major = requirement.major();
        if let Some(path) = java_override {
            let mut runtime = inspect::chosen(path).with_context(|| {
                format!(
                    "The Java chosen for this instance cannot be used: {}",
                    path.display()
                )
            })?;
            if runtime.executable.starts_with(&self.directory) {
                runtime.source = Source::Managed;
            }
            ensure!(
                runtime.architecture == HOST_ARCHITECTURE,
                "The Java chosen for this instance is built for {}, but Minecraft needs {HOST_ARCHITECTURE}: {}",
                runtime.architecture,
                path.display()
            );
            let mut warnings = Vec::new();
            if runtime.major != major {
                warnings.push(format!(
                    "This instance needs Java {major}, but the chosen Java is version {}",
                    runtime.version
                ));
            }
            if runtime.headless {
                warnings.push(
                    "The chosen Java is a headless build and cannot open some game windows".into(),
                );
            }
            return Ok(Resolution::Override { runtime, warnings });
        }
        if let Some(runtime) = self.managed()?.into_iter().find(|r| r.suits(major)) {
            return Ok(Resolution::Managed(runtime));
        }
        if let Some(runtime) = self.system().into_iter().find(|r| r.suits(major)) {
            return Ok(Resolution::System(runtime));
        }
        Ok(Resolution::Download { major })
    }

    /// Removes what an interrupted download left behind. Only the process that
    /// installs runtimes may call this, before it starts any download.
    pub fn sweep(&self) -> Result<()> {
        for entry in fs::read_dir(&self.directory)? {
            let entry = entry?;
            if entry.file_name().to_string_lossy().starts_with(STAGING) {
                fs::remove_dir_all(entry.path())?;
            }
        }
        Ok(())
    }

    /// A private directory on the same filesystem, for the archive and the
    /// unpacked runtime. Removed when dropped.
    pub fn staging(&self) -> Result<Staging> {
        let path = self
            .directory
            .join(format!("{STAGING}{}", uuid::Uuid::new_v4()));
        secure_directory(&path)?;
        Ok(Staging(path))
    }

    /// Unpacks a verified `.tar.gz`, runs its `java -version`, and publishes it
    /// as `<major>-<version>` in one rename. Returns that name.
    pub fn install(
        &self,
        staging: &Staging,
        archive: &Path,
        major: u32,
        version: &str,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<String> {
        ensure!(
            !version.is_empty()
                && version.len() <= 64
                && version
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b)),
            "Java runtime has an unusable version name"
        );
        let name = format!("{major}-{version}");
        let tree = staging.0.join("runtime");
        extract::tar_gz(archive, &tree, LIMITS, check).context("Cannot unpack the Java runtime")?;
        let runtime = inspect::installed(&tree, Source::Managed)
            .context("The downloaded Java runtime is incomplete")?;
        let reported = inspect::probe(&runtime.executable)
            .context("The downloaded Java runtime does not run on this system")?;
        if (runtime.major, reported.major) != (major, major)
            || runtime.architecture != HOST_ARCHITECTURE
        {
            bail!("The downloaded runtime is not Java {major} for {HOST_ARCHITECTURE}");
        }
        sync_filesystem(&tree)?;
        check()?;
        let target = self.directory.join(&name);
        if target.symlink_metadata().is_ok() {
            if inspect::installed(&target, Source::Managed).is_ok_and(|r| r.major == major) {
                return Ok(name);
            }
            // Damaged, so nothing can be running from it.
            fs::rename(&target, staging.0.join("replaced"))?;
        }
        fs::rename(&tree, &target).context("Cannot publish the Java runtime")?;
        File::open(&self.directory)?.sync_all()?;
        Ok(name)
    }
}

pub struct Staging(PathBuf);
impl Staging {
    pub fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// One call instead of an fsync for each of several hundred files.
fn sync_filesystem(directory: &Path) -> Result<()> {
    let file = File::open(directory)?;
    if unsafe { libc::syncfs(file.as_raw_fd()) } != 0 {
        return Err(std::io::Error::last_os_error()).context("Cannot save the Java runtime");
    }
    Ok(())
}

/// Newest first, and a complete runtime before a headless one.
fn order(runtime: &JavaRuntime) -> (u32, bool, Vec<u64>) {
    (
        runtime.major,
        !runtime.headless,
        runtime
            .version
            .split(|c: char| !c.is_ascii_digit())
            .filter_map(|part| part.parse().ok())
            .collect(),
    )
}

#[cfg(test)]
#[path = "java_runtime/tests.rs"]
mod tests;
