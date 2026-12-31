//! Java runtime RPCs, and managed Temurin runtimes from the Adoptium API.
use std::{path::Path, sync::Arc, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use lgm_core::{
    java_runtime::{HOST_ARCHITECTURE, JavaRuntime, JavaRuntimes, Requirement, ScanLocations},
    paths::AppPaths,
};
use lgm_proto::daemon;
use serde::Deserialize;

use crate::{
    database::{Database, StoredOperation},
    download::{Checksum, Client, Limit},
    operations::{self, Finished, Handle},
};

const KIND: &str = "java_runtime";
const METADATA_LIMIT: u64 = 1 << 20;
/// A JRE is about 60 MB.
const ARCHIVE_LIMIT: u64 = 300 << 20;

pub(crate) fn runtimes(paths: &AppPaths) -> Result<JavaRuntimes> {
    JavaRuntimes::new(paths, ScanLocations::of_this_system())
}

pub fn sweep(paths: &AppPaths) -> Result<()> {
    runtimes(paths)?.sweep()
}

fn message(runtime: JavaRuntime) -> daemon::JavaRuntime {
    daemon::JavaRuntime {
        source: runtime.source.as_str().into(),
        executable: runtime.executable.display().to_string(),
        major: runtime.major,
        version: runtime.version,
        vendor: runtime.vendor,
        architecture: runtime.architecture,
        headless: runtime.headless,
    }
}

pub async fn list(
    paths: Arc<AppPaths>,
    database: Arc<Database>,
) -> Result<daemon::ListJavaRuntimesReply> {
    // Read first: a download that ends in between shows up as a runtime.
    let downloads = database.active_operations(KIND)?;
    let found = tokio::task::spawn_blocking(move || runtimes(&paths)?.list()).await??;
    Ok(daemon::ListJavaRuntimesReply {
        runtimes: found.into_iter().map(message).collect(),
        downloads: downloads
            .into_iter()
            .map(crate::stored_operation_message)
            .collect(),
        architecture: HOST_ARCHITECTURE.into(),
    })
}

pub async fn resolve(
    paths: Arc<AppPaths>,
    request: daemon::ResolveJavaRuntimeRequest,
) -> Result<daemon::ResolveJavaRuntimeReply> {
    let requirement = match request.declared_major {
        0 => Requirement::for_minecraft(&request.minecraft_version).with_context(|| {
            format!(
                "The Java version for Minecraft {} is not known yet",
                request.minecraft_version
            )
        })?,
        major => Requirement::declared(Some(major)),
    };
    let resolution = tokio::task::spawn_blocking(move || {
        let chosen = (!request.java_override.is_empty()).then(|| Path::new(&request.java_override));
        runtimes(&paths)?.resolve(requirement, chosen)
    })
    .await??;
    Ok(daemon::ResolveJavaRuntimeReply {
        required_major: requirement.major(),
        selection: resolution.as_str().into(),
        runtime: resolution.runtime().cloned().map(message),
        warnings: resolution.warnings().to_vec(),
    })
}

/// Fails unless this Java home or executable can run here. Its version may
/// still be wrong for an instance; that is a warning, not an error. Can block
/// for seconds.
pub fn check_override(paths: &AppPaths, java: &Path) -> Result<()> {
    runtimes(paths)?
        .resolve(Requirement::declared(None), Some(java))
        .map(|_| ())
}

/// Downloads the newest Temurin JRE of one major version. Different versions
/// can download at the same time; the same one cannot.
pub fn start_download(
    paths: Arc<AppPaths>,
    database: Arc<Database>,
    source: Adoptium,
    major: u32,
) -> Result<StoredOperation> {
    ensure!((8..=99).contains(&major), "Java {major} is not available");
    let owner = format!("lgmod:java-{major}");
    operations::start(database, KIND, &owner, move |handle| {
        download(paths, source, major, handle)
    })
    .with_context(|| format!("Cannot start the Java {major} download"))
}

/// Waits until this Java version is installed, for work that cannot go on
/// without it. Joins a download that is already running; cancelling stops only
/// a download that was started here.
pub async fn install(
    paths: Arc<AppPaths>,
    database: Arc<Database>,
    source: Adoptium,
    major: u32,
    handle: &mut Handle,
) -> Result<()> {
    let owner = format!("lgmod:java-{major}");
    let (id, ours) = match database.active_operation_of(KIND, &owner)? {
        Some(running) => (running.id, false),
        None => (
            start_download(paths, database.clone(), source, major)?.id,
            true,
        ),
    };
    loop {
        let current = database
            .get_operation(&id)?
            .context("The Java download is missing")?;
        match current.state.as_str() {
            "succeeded" => return Ok(()),
            "failed" | "cancelled" => bail!("Java {major} was not installed: {}", current.message),
            _ => {}
        }
        let progress = handle.tick(
            current.completed_units,
            current.total_units,
            &current.message,
        );
        if let Err(error) = progress {
            if ours {
                let _ = database.request_operation_cancel(&id);
            }
            return Err(error);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn download(
    paths: Arc<AppPaths>,
    source: Adoptium,
    major: u32,
    mut handle: Handle,
) -> Result<Finished> {
    handle.report(0, 0, &format!("Finding Java {major}"))?;
    let build = handle.cancellable(source.latest(major)).await?;
    let runtimes = runtimes(&paths)?;
    let staging = runtimes.staging()?;
    let archive = staging.path().join("runtime.tar.gz");
    let progress = format!("Downloading Java {}", build.version);
    let mut reporter = handle.clone();
    handle
        .cancellable(source.client.file(
            &build.link,
            &build.checksum,
            Limit::Exactly(build.size),
            &archive,
            |bytes| reporter.tick(bytes, build.size, &progress),
        ))
        .await?;
    handle.report(
        build.size,
        build.size,
        &format!("Installing Java {}", build.version),
    )?;
    let version = build.version.clone();
    let result_id = tokio::task::spawn_blocking(move || {
        runtimes.install(&staging, &archive, major, &version, &mut || handle.check())
    })
    .await??;
    Ok(Finished {
        result_id,
        message: format!("Java {} is installed", build.version),
    })
}

/// The official Temurin builds.
#[derive(Clone)]
pub struct Adoptium {
    client: Client,
    endpoint: String,
}

#[derive(Debug)]
struct Build {
    version: String,
    link: String,
    checksum: Checksum,
    size: u64,
}

impl Adoptium {
    pub fn new() -> Result<Self> {
        Ok(Self {
            // The API links to GitHub, which redirects to its file host.
            client: Client::new(&[
                "api.adoptium.net",
                "github.com",
                "release-assets.githubusercontent.com",
            ])?,
            endpoint: "https://api.adoptium.net".into(),
        })
    }

    /// A fixture server on this computer.
    #[cfg(test)]
    pub fn loopback(endpoint: &str) -> Self {
        Self {
            client: Client::loopback(),
            endpoint: endpoint.into(),
        }
    }

    async fn latest(&self, major: u32) -> Result<Build> {
        let architecture = match HOST_ARCHITECTURE {
            "x86_64" => "x64",
            other => other,
        };
        let url = format!(
            "{}/v3/assets/latest/{major}/hotspot?architecture={architecture}&os=linux&image_type=jre&vendor=eclipse",
            self.endpoint
        );
        let bytes = self
            .client
            .bytes(&url, METADATA_LIMIT)
            .await
            .context("Cannot look up Java runtimes")?;
        parse(&bytes, major, architecture)
    }
}

#[derive(Deserialize)]
struct Asset {
    binary: Binary,
    release_name: String,
    version: Version,
}
#[derive(Deserialize)]
struct Version {
    major: u32,
}
#[derive(Deserialize)]
struct Binary {
    architecture: String,
    image_type: String,
    os: String,
    package: Package,
}
#[derive(Deserialize)]
struct Package {
    checksum: String,
    link: String,
    size: u64,
}

fn parse(bytes: &[u8], major: u32, architecture: &str) -> Result<Build> {
    let assets: Vec<Asset> =
        serde_json::from_slice(bytes).context("Adoptium returned an unrecognised answer")?;
    // An unavailable version is an empty list, not an HTTP error.
    let asset = assets.into_iter().next().with_context(|| {
        format!("Adoptium has no Java {major} runtime for Linux on {HOST_ARCHITECTURE}")
    })?;
    let binary = asset.binary;
    ensure!(
        asset.version.major == major
            && binary.architecture == architecture
            && binary.os == "linux"
            && binary.image_type == "jre",
        "Adoptium returned a different Java runtime than requested"
    );
    ensure!(
        (1..=ARCHIVE_LIMIT).contains(&binary.package.size),
        "The Java runtime is larger than expected"
    );
    // jdk-21.0.13.1+2 and jdk8u514-b01.
    let version = asset.release_name.trim_start_matches("jdk");
    Ok(Build {
        version: version.trim_start_matches('-').into(),
        link: binary.package.link,
        checksum: Checksum::Sha256(binary.package.checksum),
        size: binary.package.size,
    })
}

#[cfg(test)]
#[path = "java_runtimes_tests.rs"]
mod tests;
