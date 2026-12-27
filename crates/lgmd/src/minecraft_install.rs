//! Puts everything one Minecraft version needs into the shared cache, from
//! Mojang's official servers. Mod loaders add their part through
//! [`minecraft_loaders::install`], using the same [`Installer`].
//!
//! Files are downloaded elsewhere, checked, and moved into place, so a file in
//! the cache is always complete. It is still checked again before every launch.
use crate::{
    database::Database,
    download::{Checksum, Client, Limit, Refused},
    java_runtimes::{self, Adoptium},
    minecraft_loaders,
    minecraft_versions::{self, Api},
    operations::Handle,
};
use anyhow::{Context, Result, bail, ensure};
use lgm_core::{
    java_runtime::{JavaRuntime, Requirement},
    minecraft::plain_file,
    minecraft_cache::{AssetLayout, Assets, Cache, Resource},
    minecraft_instance::ModLoader,
    minecraft_log_filter::without_credentials,
    minecraft_profile::{Environment, Library, Profile, Requirements},
    paths::AppPaths,
};
use sha1::{Digest, Sha1};
use std::{
    collections::BTreeSet,
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::task::JoinSet;
use uuid::Uuid;

const MOJANG_HOSTS: [&str; 6] = [
    "piston-meta.mojang.com",
    "piston-data.mojang.com",
    "launchermeta.mojang.com",
    "launcher.mojang.com",
    "libraries.minecraft.net",
    "resources.download.minecraft.net",
];
const PARALLEL: usize = 16;
const ATTEMPTS: u32 = 3;
const METADATA_LIMIT: u64 = 8 << 20;
/// For files whose size is not published.
const FILE_LIMIT: u64 = 256 << 20;

/// The official servers, or a fixture standing in for them.
#[derive(Clone)]
pub struct Upstream {
    pub client: Client,
    pub versions: Api,
    /// Where asset objects are, by hash.
    pub assets: String,
    pub java: Adoptium,
    pub loaders: minecraft_loaders::Servers,
}
impl Upstream {
    pub fn official() -> Result<Self> {
        let hosts = [&MOJANG_HOSTS, minecraft_loaders::HOSTS].concat();
        Ok(Self {
            client: Client::new(&hosts)?,
            versions: Api::new()?,
            assets: "https://resources.download.minecraft.net".into(),
            java: Adoptium::new()?,
            loaders: minecraft_loaders::Servers::official(),
        })
    }
}

/// How an existing file is checked before it is used again.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Check {
    Contents,
    /// For assets: thousands of files that only ever hold sounds and pictures.
    Size,
}
#[derive(Clone, Debug)]
pub struct File {
    pub target: PathBuf,
    /// Tried in order. Empty when a loader's installer has to supply the file.
    pub urls: Vec<String>,
    /// When unknown, the repository's own `.sha1` file is used, and without
    /// that the hash of the first download, which is remembered.
    pub sha1: Option<String>,
    pub size: Option<u64>,
    pub check: Check,
}

fn remembered(target: &Path) -> PathBuf {
    let mut name = target.as_os_str().to_owned();
    name.push(".sha1");
    name.into()
}
fn valid_sha1(text: &str) -> Option<String> {
    // Some repositories add the file name.
    let hash = text.split_whitespace().next()?;
    (hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| hash.to_ascii_lowercase())
}
/// What [`remember`] saved for this file.
fn recorded_sha1(target: &Path) -> Option<String> {
    let mut text = String::new();
    plain_file(&remembered(target), 1024)
        .ok()?
        .read_to_string(&mut text)
        .ok()?;
    valid_sha1(&text)
}
pub fn hash_file(path: &Path) -> Result<String> {
    let mut file = plain_file(path, u64::MAX)?;
    let mut hasher = Sha1::new();
    std::io::copy(&mut file, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()))
}
/// Remembers the hash of a file that has none published, so that a later
/// change to it is noticed. Call it for files a loader's installer produced.
pub fn remember(target: &Path, sha1: &str) -> Result<()> {
    let record = remembered(target);
    let staging = record.with_extension(format!("{}.tmp", Uuid::new_v4()));
    fs::write(&staging, sha1)?;
    fs::rename(&staging, &record)?;
    Ok(())
}

impl File {
    pub fn expected_sha1(&self) -> Option<String> {
        self.sha1.clone().or_else(|| recorded_sha1(&self.target))
    }
    pub fn present(&self) -> bool {
        let Ok(metadata) = self.target.symlink_metadata() else {
            return false;
        };
        if !metadata.is_file() || self.size.is_some_and(|size| size != metadata.len()) {
            return false;
        }
        match self.check {
            Check::Size => true,
            Check::Contents => self.expected_sha1().is_some_and(|expected| {
                hash_file(&self.target).is_ok_and(|hash| hash.eq_ignore_ascii_case(&expected))
            }),
        }
    }
    /// Tries every address a few times, since one lost connection among
    /// thousands of files must not end the launch.
    async fn fetch(&self, client: &Client, cache: &Cache, received: &AtomicU64) -> Result<()> {
        let name = || {
            self.target
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        };
        ensure!(
            !self.urls.is_empty(),
            "{} is missing, and only the mod loader's installer can create it",
            name()
        );
        let mut last = None;
        for attempt in 0..ATTEMPTS {
            let mut hopeless = true;
            for url in &self.urls {
                let error = match self.fetch_from(url, client, cache, received).await {
                    Ok(()) => return Ok(()),
                    Err(error) => error,
                };
                hopeless &= error
                    .downcast_ref::<Refused>()
                    .is_some_and(|refused| refused.status.is_client_error());
                last = Some(error);
            }
            if hopeless || attempt + 1 == ATTEMPTS {
                break;
            }
            tokio::time::sleep(Duration::from_millis(500 << attempt)).await;
        }
        Err(last.context("No download address")?)
            .with_context(|| format!("Cannot download {}", name()))
    }
    async fn fetch_from(
        &self,
        url: &str,
        client: &Client,
        cache: &Cache,
        received: &AtomicU64,
    ) -> Result<()> {
        let published = match &self.sha1 {
            Some(sha1) => Some(sha1.clone()),
            None => repository_sha1(url, client).await?,
        };
        let staging = cache.downloads().join(Uuid::new_v4().to_string());
        let limit = self.size.map_or(Limit::AtMost(FILE_LIMIT), Limit::Exactly);
        let checksum = published
            .clone()
            .map_or(Checksum::Unpublished, Checksum::Sha1);
        let mut counted = 0;
        let result = client
            .file(url, &checksum, limit, &staging, |bytes| {
                received.fetch_add(bytes - counted, Ordering::Relaxed);
                counted = bytes;
                Ok(())
            })
            .await;
        if let Err(error) = result {
            received.fetch_sub(counted, Ordering::Relaxed);
            return Err(error);
        }
        let file = self.clone();
        tokio::task::spawn_blocking(move || file.publish(&staging, published)).await?
    }
    fn publish(&self, staging: &Path, published: Option<String>) -> Result<()> {
        let result = (|| -> Result<()> {
            fs::create_dir_all(self.target.parent().context("Invalid cache path")?)?;
            if self.sha1.is_none() {
                if published.is_none() && self.target.extension().is_some_and(|e| e == "jar") {
                    zip::ZipArchive::new(fs::File::open(staging)?)
                        .context("The download is not a readable jar")?;
                }
                let sha1 = match published {
                    Some(sha1) => sha1,
                    None => hash_file(staging)?,
                };
                remember(&self.target, &sha1)?;
            }
            fs::rename(staging, &self.target)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(staging);
        }
        result
    }
}

/// The `.sha1` file beside a Maven artifact. Only a clear "not found" means
/// there is none: an unreachable server must not lower the checks.
async fn repository_sha1(url: &str, client: &Client) -> Result<Option<String>> {
    match client.bytes(&format!("{url}.sha1"), 1024).await {
        Ok(bytes) => valid_sha1(&String::from_utf8_lossy(&bytes))
            .map(Some)
            .context("The repository's checksum is not valid"),
        Err(error)
            if error
                .downcast_ref::<Refused>()
                .is_some_and(|refused| matches!(refused.status.as_u16(), 404 | 410)) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// A version that is ready to start.
pub struct Installed {
    pub minecraft_version: String,
    pub loader: Option<ModLoader>,
    /// With the loader merged in.
    pub profile: Profile,
    pub java: JavaRuntime,
    /// The Java the instance chose itself, if any.
    pub java_override: Option<PathBuf>,
    pub named_assets: PathBuf,
    pub log_configuration: Option<PathBuf>,
    /// What the session has to add to `named_assets` in the game folder.
    pub resources: Vec<Resource>,
}

/// One installation, with its progress and cancellation.
pub struct Installer {
    pub paths: Arc<AppPaths>,
    pub database: Arc<Database>,
    pub upstream: Upstream,
    pub cache: Cache,
    pub handle: Handle,
}

impl Installer {
    pub fn new(
        paths: Arc<AppPaths>,
        database: Arc<Database>,
        upstream: Upstream,
        handle: Handle,
    ) -> Result<Self> {
        Ok(Self {
            cache: Cache::open(&paths.data_dir)?,
            paths,
            database,
            upstream,
            handle,
        })
    }

    /// Nothing is written to `game_directory`: only a session may do that.
    pub async fn install(
        &mut self,
        minecraft_version: &str,
        loader: Option<&ModLoader>,
        java_override: Option<PathBuf>,
        game_directory: &Path,
    ) -> Result<Installed> {
        self.handle
            .report(0, 0, &format!("Checking Minecraft {minecraft_version}"))?;
        let mut profile = self.version(minecraft_version).await?;
        // Refuses unsupported computers before anything large is downloaded.
        requirements(&profile, false)?;
        let java = self
            .java(profile.java_major(), java_override.clone())
            .await?;
        self.files(
            vec![self.library(&profile.client()?)],
            &format!("Downloading Minecraft {minecraft_version}"),
        )
        .await?;
        if let Some(loader) = loader {
            let added = minecraft_loaders::install(self, loader, &profile, &java).await?;
            profile = profile.merge(added)?;
        }
        let needs = requirements(&profile, false)?;
        let mut metadata = vec![File {
            target: self.cache.asset_index(&needs.asset_index.id),
            urls: vec![needs.asset_index.url.clone()],
            sha1: Some(needs.asset_index.sha1.clone()),
            size: Some(needs.asset_index.size),
            check: Check::Contents,
        }];
        if let Some(logging) = &needs.logging {
            metadata.push(File {
                target: self.cache.log_configuration(&logging.id),
                urls: vec![logging.url.clone()],
                sha1: Some(logging.sha1.clone()),
                size: Some(logging.size),
                check: Check::Contents,
            });
        }
        self.files(metadata, "Downloading game metadata").await?;
        let log_configuration = needs
            .logging
            .as_ref()
            .map(|logging| self.log_configuration(&logging.id))
            .transpose()?;
        let assets = Assets::parse(&read(&self.cache.asset_index(&needs.asset_index.id))?)?;
        let mut files = needs
            .libraries
            .iter()
            .chain(needs.natives.iter().map(|native| &native.library))
            .map(|library| self.library(library))
            .collect::<Vec<_>>();
        files.extend(assets.objects.values().map(|asset| File {
            target: self.cache.asset(&asset.hash),
            urls: vec![format!(
                "{}/{}/{}",
                self.upstream.assets,
                &asset.hash[..2],
                asset.hash
            )],
            sha1: Some(asset.hash.clone()),
            size: Some(asset.size),
            check: Check::Size,
        }));
        self.files(files, "Downloading libraries and assets")
            .await?;
        let (named_assets, resources) = self
            .name_assets(assets, &needs.asset_index.id, game_directory)
            .await?;
        Ok(Installed {
            minecraft_version: minecraft_version.into(),
            loader: loader.cloned(),
            profile,
            java,
            java_override,
            named_assets,
            log_configuration,
            resources,
        })
    }

    /// Written again every time, so that a changed copy never lasts.
    fn log_configuration(&self, id: &str) -> Result<PathBuf> {
        let original = self.cache.log_configuration(id);
        let text = String::from_utf8(read(&original)?)?;
        let Some(filtered) = without_credentials(&text) else {
            tracing::warn!(%id, "the game's log configuration is new; its log is only cleaned afterwards");
            return Ok(original);
        };
        let target = self.cache.filtered_log_configuration(id);
        let staging = self.cache.downloads().join(Uuid::new_v4().to_string());
        fs::write(&staging, filtered)?;
        fs::rename(&staging, &target)?;
        Ok(target)
    }

    pub fn library(&self, library: &Library) -> File {
        File {
            target: self.cache.libraries().join(&library.path),
            urls: library.urls.clone(),
            sha1: library.sha1.clone(),
            size: library.size,
            check: Check::Contents,
        }
    }

    /// Mojang may republish a version, so its list decides which file is
    /// current. Without a connection, the one from an earlier launch is used.
    async fn version(&mut self, id: &str) -> Result<Profile> {
        let mut listed = Err(anyhow::anyhow!("Mojang does not list Minecraft {id}"));
        for refresh in [false, true] {
            let catalog = self
                .handle
                .cancellable(minecraft_versions::catalog(
                    &self.paths,
                    &self.upstream.versions,
                    refresh,
                ))
                .await;
            self.handle.check()?;
            match catalog {
                Ok(catalog) => {
                    if let Some(version) = catalog.versions.into_iter().find(|v| v.id == id) {
                        listed = Ok(version);
                        break;
                    }
                }
                Err(error) => listed = Err(error),
            }
        }
        // An identity from the list names a file below, so it is checked first.
        lgm_core::projection::validate_destination(id)?;
        ensure!(!id.contains('/'), "Invalid Minecraft version {id}");
        let target = self.cache.version(id);
        let current = match listed {
            Ok(version) => {
                let file = File {
                    target: target.clone(),
                    urls: vec![version.url],
                    sha1: Some(version.sha1.clone()),
                    size: None,
                    check: Check::Contents,
                };
                match self.files(vec![file], "Downloading version metadata").await {
                    Ok(()) => remember(&target, &version.sha1),
                    failed => failed,
                }
            }
            Err(error) => Err(error),
        };
        self.handle.check()?;
        // It names the hashes of everything else, so without Mojang's current
        // one it must still be exactly what was verified when it was saved.
        let verified = recorded_sha1(&target);
        let saved = read(&target).ok().filter(|bytes| {
            verified.as_deref() == Some(format!("{:x}", Sha1::digest(bytes)).as_str())
        });
        let profile = match (current, saved) {
            (_, Some(saved)) => Profile::parse(&saved)?,
            (Err(error), None) => return Err(error),
            (Ok(()), None) => bail!("The saved metadata of Minecraft {id} changed; try again"),
        };
        ensure!(
            profile.id() == id,
            "Mojang's metadata for Minecraft {id} describes {}",
            profile.id()
        );
        Ok(profile)
    }

    async fn java(&mut self, major: Option<u32>, chosen: Option<PathBuf>) -> Result<JavaRuntime> {
        let requirement = Requirement::declared(major);
        for _ in 0..2 {
            let (paths, chosen) = (self.paths.clone(), chosen.clone());
            // Inspecting installed runtimes may start each of them.
            let resolution = tokio::task::spawn_blocking(move || {
                java_runtimes::runtimes(&paths)?.resolve(requirement, chosen.as_deref())
            })
            .await??;
            if let Some(runtime) = resolution.runtime() {
                return Ok(runtime.clone());
            }
            java_runtimes::install(
                self.paths.clone(),
                self.database.clone(),
                self.upstream.java.clone(),
                requirement.major(),
                &mut self.handle,
            )
            .await?;
        }
        bail!(
            "Java {} was installed but cannot be used",
            requirement.major()
        );
    }

    /// Downloads whatever is missing or damaged, several files at a time.
    pub async fn files(&mut self, files: Vec<File>, label: &str) -> Result<()> {
        let check = self.handle.clone();
        let missing = tokio::task::spawn_blocking(move || {
            let mut seen = BTreeSet::new();
            let mut missing = Vec::new();
            for file in files {
                // One asset may have several names.
                if !seen.insert(file.target.clone()) {
                    continue;
                }
                // Asking the database for every tiny asset would be slower
                // than looking at the asset.
                if file.check == Check::Contents || seen.len() % 256 == 0 {
                    check.check()?;
                }
                if !file.present() {
                    missing.push(file);
                }
            }
            Ok::<_, anyhow::Error>(missing)
        })
        .await??;
        if missing.is_empty() {
            return Ok(());
        }
        let count = missing.len();
        let total = missing.iter().filter_map(|file| file.size).sum::<u64>();
        let received = Arc::new(AtomicU64::new(0));
        let mut waiting = missing.into_iter();
        // Dropping the set stops the downloads and removes their partial files.
        let mut running = JoinSet::new();
        let mut done = 0;
        let mut timer = tokio::time::interval(Duration::from_millis(200));
        while done < count {
            while running.len() < PARALLEL
                && let Some(file) = waiting.next()
            {
                let (client, cache, received) = (
                    self.upstream.client.clone(),
                    self.cache.clone(),
                    received.clone(),
                );
                running.spawn(async move { file.fetch(&client, &cache, &received).await });
            }
            tokio::select! {
                Some(finished) = running.join_next() => {
                    finished??;
                    done += 1;
                }
                _ = timer.tick() => {}
            }
            let bytes = received.load(Ordering::Relaxed);
            let message = format!("{label} ({done} of {count} files)");
            self.handle.tick(bytes.min(total), total, &message)?;
        }
        Ok(())
    }

    async fn name_assets(
        &mut self,
        assets: Assets,
        index: &str,
        game_directory: &Path,
    ) -> Result<(PathBuf, Vec<Resource>)> {
        let root = match assets.layout() {
            AssetLayout::Indexed => return Ok((self.cache.assets(), vec![])),
            AssetLayout::Named => self.cache.named_assets(index),
            AssetLayout::GameResources => {
                let resources = assets.resources(&self.cache);
                return Ok((game_directory.join("resources"), resources));
            }
        };
        self.handle.report(0, 0, "Arranging assets")?;
        let (cache, handle, target) = (self.cache.clone(), self.handle.clone(), root.clone());
        tokio::task::spawn_blocking(move || {
            assets.lay_out(&cache, &target, &mut || handle.check())
        })
        .await??;
        Ok((root, vec![]))
    }
}

pub fn requirements(profile: &Profile, custom_resolution: bool) -> Result<Requirements> {
    profile.requirements(Environment {
        architecture: lgm_core::java_runtime::HOST_ARCHITECTURE,
        custom_resolution,
    })
}

fn read(path: &Path) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    plain_file(path, METADATA_LIMIT)?.read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
#[path = "minecraft_install_tests.rs"]
pub(crate) mod tests;
