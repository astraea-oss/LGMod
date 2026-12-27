//! Imports a modpack as a native instance: resolves and downloads its files,
//! fills a hidden folder, and makes the instance visible in one step. Until then
//! a failure, a cancellation or a crash leaves nothing behind.
use super::{
    Payload, Workspace,
    downloads::{ManualDownload, kind_of, valid_filename},
    lock, store_payload,
};
use crate::{
    curseforge,
    database::{Database, StoredOperation},
    download::{Checksum, Client, Limit, Refused},
    minecraft_loaders, minecraft_versions, modrinth,
    operations::{self, Finished, Handle},
};
use anyhow::{Context, Result, bail, ensure};
use lgm_core::{
    extract::Limits,
    minecraft::JAR_LIMIT,
    minecraft_cache::Cache,
    minecraft_native::{self, Draft, NewInstance, PAYLOAD_FOLDERS},
    minecraft_runtime::{self, RuntimeSettings},
    modpack::{Archive, Format, Modpack, Reference},
    paths::AppPaths,
};
use lgm_proto::daemon as proto;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::task::JoinSet;
use uuid::Uuid;

const KIND: &str = "minecraft_modpack";
const OWNER: &str = "lgmod:modpack";
const PARALLEL: usize = 8;
const ATTEMPTS: u32 = 3;
const FILE_LIMIT: u64 = 4 << 30;
const TOTAL_LIMIT: u64 = 64 << 30;
const LIMITS: Limits = Limits {
    entries: 100_000,
    file_bytes: 4 << 30,
    total_bytes: 8 << 30,
};
/// What the .mrpack format allows, and where GitHub redirects to.
const MODPACK_HOSTS: [&str; 6] = [
    "cdn.modrinth.com",
    "github.com",
    "raw.githubusercontent.com",
    "gitlab.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];
const CURSEFORGE_HOSTS: [&str; 3] = [
    "edge.forgecdn.net",
    "mediafilez.forgecdn.net",
    "media.forgecdn.net",
];

/// The official servers, or a fixture standing in for them.
pub(crate) struct Sources {
    files: Client,
    curseforge_files: Client,
    versions: minecraft_versions::Api,
    modrinth: modrinth::Api,
    curseforge: curseforge::Api,
}
impl Sources {
    pub fn official() -> Result<Self> {
        Ok(Self {
            files: Client::new(&MODPACK_HOSTS)?,
            curseforge_files: Client::new(&CURSEFORGE_HOSTS)?,
            versions: minecraft_versions::Api::new()?,
            modrinth: modrinth::Api::new()?,
            curseforge: curseforge::Api::official()?,
        })
    }
}

fn open(path: &str) -> Result<Archive> {
    let archive = Archive::open(Path::new(path))?;
    let pack = &archive.pack;
    if let Some(loader) = &pack.loader {
        ensure!(
            minecraft_loaders::supported(loader.kind, &pack.minecraft_version),
            "LGMod cannot start {} on Minecraft {}, which this modpack needs",
            loader.kind.label(),
            pack.minecraft_version
        );
    }
    Ok(archive)
}

/// Everything that can be refused without asking a server.
fn check_addresses(pack: &Modpack, files: &Client) -> Result<()> {
    let mut total = 0u64;
    for file in &pack.files {
        ensure!(
            file.urls.iter().any(|url| files.allows(url)),
            "The modpack wants to download {} from a server that modpacks may not use",
            file.path.display()
        );
        total = total.saturating_add(file.size);
        ensure!(
            file.size <= FILE_LIMIT && total <= TOTAL_LIMIT,
            "The modpack's files are larger than LGMod allows"
        );
    }
    Ok(())
}

pub(crate) async fn preview(
    keys: &curseforge::Keys,
    request: proto::PreviewMinecraftModpackRequest,
) -> Result<proto::MinecraftModpack> {
    let pack =
        tokio::task::spawn_blocking(move || open(&request.path).map(|open| open.pack)).await??;
    check_addresses(&pack, &Client::new(&MODPACK_HOSTS)?)?;
    let mut notes = Vec::new();
    if pack.format == Format::CurseForge && !pack.references.is_empty() {
        if keys.status()?.storage.is_empty() {
            notes.push(format!(
                "CurseForge modpacks only name their files by number. Without a CurseForge API key, \
                 LGMod cannot look them up: you would have to download {} files in your browser and \
                 add each one by hand. With a key, LGMod downloads all files their authors allow.",
                pack.references.len()
            ));
        }
        let optional = pack.references.iter().filter(|file| !file.required).count();
        if optional > 0 {
            notes.push(format!(
                "{optional} optional files will be added but disabled."
            ));
        }
    }
    if pack.server_only > 0 {
        notes.push(format!(
            "{} files are only for servers and will be left out.",
            pack.server_only
        ));
    }
    if let Some(memory) = pack.recommended_memory_mb {
        notes.push(match memory_limit(&pack) {
            Some(_) => format!("The modpack recommends {memory} MB of memory, which will be set."),
            None => format!(
                "The modpack recommends {memory} MB of memory, more than this computer can give it."
            ),
        });
    }
    Ok(proto::MinecraftModpack {
        format: match pack.format {
            Format::Modrinth => "modrinth",
            Format::CurseForge => "curseforge",
        }
        .into(),
        loader: pack
            .loader
            .as_ref()
            .map_or("vanilla", |loader| loader.kind.id())
            .into(),
        loader_version: pack.loader.map(|loader| loader.version).unwrap_or_default(),
        file_count: (pack.files.len() + pack.references.len()) as u32,
        optional_files: pack
            .files
            .iter()
            .filter(|file| file.optional)
            .map(|file| file.path.to_string_lossy().into_owned())
            .collect(),
        name: pack.name,
        version: pack.version,
        minecraft_version: pack.minecraft_version,
        notes,
    })
}

fn memory_limit(pack: &Modpack) -> Option<u32> {
    pack.recommended_memory_mb.filter(|&memory| {
        minecraft_runtime::system_memory_mb().is_none_or(|system| u64::from(memory) < system)
    })
}

pub(crate) fn start(
    paths: Arc<AppPaths>,
    database: Arc<Database>,
    keys: Arc<curseforge::Keys>,
    sources: Sources,
    request: proto::StartMinecraftModpackImportRequest,
) -> Result<StoredOperation> {
    ensure!(
        Path::new(&request.path).is_absolute(),
        "The modpack path must be absolute"
    );
    operations::start(database.clone(), KIND, OWNER, move |handle| {
        Import {
            paths,
            database,
            keys,
            sources,
            handle,
        }
        .run(request)
    })
}

/// One address for a file, and what its contents must be.
#[derive(Clone)]
struct Source {
    client: Client,
    url: String,
    checksum: Checksum,
}
struct Download {
    name: String,
    target: Target,
    sources: Vec<Source>,
    size: u64,
    enabled: bool,
}
enum Target {
    /// Relative to the game folder, as the modpack says.
    Path(PathBuf),
    /// CurseForge does not say where a file belongs; its contents do.
    /// `manual` is what the user is asked for when it cannot be placed.
    ByContents(Box<ManualDownload>),
}
#[derive(Default)]
struct Files {
    downloads: Vec<Download>,
    manual: Vec<ManualDownload>,
}
struct Downloaded {
    download: Download,
    /// Or why it could not be downloaded.
    file: Result<PathBuf, String>,
}

/// Holds this import's downloads until they are placed.
struct Staging(PathBuf);
impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Import {
    paths: Arc<AppPaths>,
    database: Arc<Database>,
    keys: Arc<curseforge::Keys>,
    sources: Sources,
    handle: Handle,
}

impl Import {
    async fn run(mut self, request: proto::StartMinecraftModpackImportRequest) -> Result<Finished> {
        self.handle.report(0, 0, "Reading the modpack")?;
        let path = request.path.clone();
        let archive = tokio::task::spawn_blocking(move || open(&path)).await??;
        let mut pack = archive.pack.clone();
        for skipped in &request.skip_files {
            let index = pack
                .files
                .iter()
                .position(|file| file.optional && file.path.as_path() == Path::new(skipped))
                .with_context(|| format!("{skipped} is not an optional file of this modpack"))?;
            pack.files.remove(index);
        }
        check_addresses(&pack, &self.sources.files)?;
        let instance = NewInstance {
            name: Some(request.name.trim())
                .filter(|name| !name.is_empty())
                .map_or_else(
                    || pack.name.chars().take(120).collect(),
                    |name| name.to_owned(),
                ),
            minecraft_version: pack.minecraft_version.clone(),
            loader: pack.loader.clone(),
        };
        self.handle
            .cancellable(minecraft_versions::ensure_exists(
                &self.paths,
                &self.sources.versions,
                &pack.minecraft_version,
            ))
            .await?;
        let runtime = RuntimeSettings {
            max_memory_mb: memory_limit(&pack),
            ..Default::default()
        };
        // Also refuses an invalid name before anything is downloaded.
        let draft = Draft::create(
            &minecraft_native::instances_directory(&self.paths.data_dir),
            &instance,
            runtime,
        )?;
        let files = match pack.format {
            Format::Modrinth => Files {
                downloads: pack.files.iter().map(|file| self.modrinth(file)).collect(),
                manual: vec![],
            },
            Format::CurseForge => {
                self.handle.report(0, 0, "Looking up the modpack's files")?;
                let handle = self.handle.clone();
                handle
                    .cancellable(self.curseforge(&pack.references))
                    .await?
            }
        };
        let staging = Staging(
            Cache::open(&self.paths.data_dir)?
                .downloads()
                .join(format!("modpack-{}", Uuid::new_v4())),
        );
        fs::create_dir(&staging.0)?;
        let downloaded = self.download(files.downloads, &staging.0).await?;
        self.handle.report(0, 0, "Creating the instance")?;
        let work = Assembly {
            paths: self.paths,
            database: self.database,
            handle: self.handle,
            workspace: Workspace {
                manual_downloads: files.manual,
                ..Default::default()
            },
            loader: pack.loader.as_ref().map(|loader| loader.kind),
            taken: BTreeSet::new(),
        };
        tokio::task::spawn_blocking(move || {
            let result = work.finish(archive, draft, downloaded);
            drop(staging);
            result
        })
        .await?
    }

    fn modrinth(&self, file: &lgm_core::modpack::PackFile) -> Download {
        Download {
            name: file.path.display().to_string(),
            target: Target::Path(file.path.clone()),
            sources: file
                .urls
                .iter()
                .filter(|url| self.sources.files.allows(url))
                .map(|url| Source {
                    client: self.sources.files.clone(),
                    url: url.clone(),
                    checksum: Checksum::Sha512(file.sha512.clone()),
                })
                .collect(),
            size: file.size,
            enabled: true,
        }
    }

    /// Finds an official download for each numbered file: Modrinth when it has
    /// the same contents, then CurseForge when the author allows it. The user
    /// has to get the rest.
    async fn curseforge(&mut self, references: &[Reference]) -> Result<Files> {
        let unknown = |reference: &Reference, reason: &str| ManualDownload {
            id: format!("{}-{}", reference.project_id, reference.file_id),
            project_id: reference.project_id,
            file_id: reference.file_id,
            name: None,
            filename: None,
            sha1: None,
            url: format!(
                "https://www.curseforge.com/projects/{}",
                reference.project_id
            ),
            required: reference.required,
            reason: reason.into(),
        };
        let mut result = Files::default();
        if references.is_empty() {
            return Ok(result);
        }
        let Some(key) = self.keys.load().await? else {
            result.manual = references
                .iter()
                .map(|reference| {
                    unknown(
                        reference,
                        "Looking up CurseForge files needs an API key, and none is set",
                    )
                })
                .collect();
            return Ok(result);
        };
        let ids = |id: fn(&Reference) -> u32| {
            references
                .iter()
                .map(id)
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect::<Vec<_>>()
        };
        // Answers may be shuffled or incomplete, so they are matched by number.
        let files: BTreeMap<_, _> = self
            .sources
            .curseforge
            .files(&key, &ids(|reference| reference.file_id))
            .await?
            .into_iter()
            .map(|file| (file.id, file))
            .collect();
        let projects: BTreeMap<_, _> = self
            .sources
            .curseforge
            .projects(&key, &ids(|reference| reference.project_id))
            .await?
            .into_iter()
            .map(|project| (project.id, project))
            .collect();
        let hashes: Vec<_> = files
            .values()
            .filter_map(curseforge::RemoteFile::sha1)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let offers = self
            .sources
            .modrinth
            .find(&hashes)
            .await
            .context("The modpack's files could not be looked up on Modrinth")?;
        for reference in references {
            let project = projects.get(&reference.project_id);
            let mut manual = unknown(reference, "CurseForge does not know this file any more");
            manual.name = project.map(|project| project.name.clone());
            if let Some(page) = project.and_then(|project| project.file_page(reference.file_id)) {
                manual.url = page;
            }
            let Some(file) = files
                .get(&reference.file_id)
                .filter(|file| file.project_id == reference.project_id)
            else {
                result.manual.push(manual);
                continue;
            };
            if valid_filename(&file.file_name).is_ok() {
                manual.filename = Some(file.file_name.clone());
            }
            manual.sha1 = file.sha1();
            let mut sources = Vec::new();
            if let Some(sha1) = &manual.sha1 {
                if let Some(offer) = offers.get(sha1)
                    && offer.size == file.file_length
                    && self.sources.files.allows(&offer.url)
                {
                    sources.push(Source {
                        client: self.sources.files.clone(),
                        url: offer.url.clone(),
                        checksum: Checksum::Sha512(offer.sha512.clone()),
                    });
                }
                if let Some(url) = &file.download_url
                    && file.is_available != Some(false)
                    && self.sources.curseforge_files.allows(url)
                {
                    sources.push(Source {
                        client: self.sources.curseforge_files.clone(),
                        url: url.clone(),
                        checksum: Checksum::Sha1(sha1.clone()),
                    });
                }
            }
            manual.reason = if manual.filename.is_none() {
                "Its file name cannot be used"
            } else if manual.sha1.is_none() {
                "CurseForge publishes no checksum for it"
            } else if file.file_length > FILE_LIMIT {
                "It is larger than LGMod allows"
            } else if sources.is_empty() && file.is_available == Some(false) {
                "It was removed from CurseForge"
            } else if sources.is_empty() {
                "Its author does not allow other apps to download it"
            } else {
                result.downloads.push(Download {
                    name: file.file_name.clone(),
                    target: Target::ByContents(Box::new(manual)),
                    sources,
                    size: file.file_length,
                    enabled: reference.required,
                });
                continue;
            }
            .into();
            result.manual.push(manual);
        }
        Ok(result)
    }

    async fn download(
        &mut self,
        downloads: Vec<Download>,
        directory: &Path,
    ) -> Result<Vec<Downloaded>> {
        let count = downloads.len();
        let total = downloads
            .iter()
            .fold(0u64, |total, file| total.saturating_add(file.size));
        ensure!(
            total <= TOTAL_LIMIT,
            "The modpack's files are larger than LGMod allows"
        );
        let received = Arc::new(AtomicU64::new(0));
        let mut waiting = downloads.into_iter().enumerate();
        // Dropping the set stops what is still running.
        let mut running = JoinSet::new();
        let mut finished = Vec::new();
        loop {
            while running.len() < PARALLEL {
                let Some((index, download)) = waiting.next() else {
                    break;
                };
                let target = directory.join(index.to_string());
                let received = received.clone();
                running.spawn(async move {
                    let file = fetch(&download, &target, &received).await;
                    (index, download, file.map(|()| target))
                });
            }
            tokio::select! {
                next = running.join_next() => {
                    let Some(next) = next else { break };
                    let (index, download, file) = next?;
                    let file = match (file, &download.target) {
                        (Ok(file), _) => Ok(file),
                        // The user can still get it from its page.
                        (Err(error), Target::ByContents(_)) if !unreachable(&error) => {
                            Err(format!("The download failed: {error:#}"))
                        }
                        (Err(error), _) => {
                            return Err(error.context(format!("Cannot download {}", download.name)));
                        }
                    };
                    finished.push((index, Downloaded { download, file }));
                }
                () = tokio::time::sleep(Duration::from_millis(150)) => {}
            }
            self.handle.check()?;
            self.handle.tick(
                received.load(Ordering::Relaxed) >> 10,
                total.div_ceil(1024),
                &format!(
                    "Downloading the modpack's files ({} of {count})",
                    finished.len()
                ),
            )?;
        }
        // Which of two files with one name wins must not depend on the network.
        finished.sort_by_key(|(index, _)| *index);
        Ok(finished.into_iter().map(|(_, file)| file).collect())
    }
}

/// Without a connection every file would fail, which is no reason to ask the
/// user for them.
fn unreachable(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| cause.is::<reqwest::Error>())
}

/// Tries every address a few times.
async fn fetch(download: &Download, target: &Path, received: &AtomicU64) -> Result<()> {
    let mut last = None;
    for attempt in 0..ATTEMPTS {
        let mut hopeless = true;
        for source in &download.sources {
            let mut counted = 0;
            let error = match source
                .client
                .file(
                    &source.url,
                    &source.checksum,
                    Limit::Exactly(download.size),
                    target,
                    |bytes| {
                        received.fetch_add(bytes - counted, Ordering::Relaxed);
                        counted = bytes;
                        Ok(())
                    },
                )
                .await
            {
                Ok(()) => return Ok(()),
                Err(error) => error,
            };
            received.fetch_sub(counted, Ordering::Relaxed);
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
}

/// Puts everything together, without the network.
struct Assembly {
    paths: Arc<AppPaths>,
    database: Arc<Database>,
    handle: Handle,
    workspace: Workspace,
    loader: Option<lgm_core::minecraft_instance::Loader>,
    /// Paths in the game folder that have a file, in lower case.
    taken: BTreeSet<String>,
}

impl Assembly {
    fn finish(
        mut self,
        mut archive: Archive,
        draft: Draft,
        downloaded: Vec<Downloaded>,
    ) -> Result<Finished> {
        // The modpack's own files win over the downloaded ones.
        self.taken = archive
            .unpacked_files()?
            .iter()
            .map(|path| folded(path))
            .collect();
        let handle = self.handle.clone();
        draft.extract(LIMITS, |tree| archive.unpack(tree, &mut || handle.check()))?;
        let game = draft.game_directory();
        for Downloaded { download, file } in downloaded {
            self.handle.check()?;
            let name = download.name.clone();
            self.place(&game, download, file)
                .with_context(|| format!("Cannot add {name}"))?;
        }
        let missing = self.workspace.manual_downloads.len();
        if missing > 0 {
            self.workspace.manual_links = archive.pack.links.clone();
        }
        let document = serde_json::to_string(&self.workspace)?;
        let _lock = lock()?;
        self.handle.check()?;
        let instance = draft.publish(
            |id| {
                Ok(self
                    .database
                    .minecraft_workspace(&format!("minecraft:{id}"))?
                    .is_none())
            },
            |game_id, directory| {
                self.database.save_minecraft_workspace(
                    game_id.as_str(),
                    directory.to_str().context("Non-UTF8 instance directory")?,
                    &document,
                )
            },
        )?;
        Ok(Finished {
            result_id: instance.game_id.to_string(),
            message: match missing {
                0 => format!("Imported {}", instance.name),
                1 => format!(
                    "Imported {}. One file must be downloaded by hand",
                    instance.name
                ),
                _ => format!(
                    "Imported {}. {missing} files must be downloaded by hand",
                    instance.name
                ),
            },
        })
    }

    fn place(
        &mut self,
        game: &Path,
        download: Download,
        file: Result<PathBuf, String>,
    ) -> Result<()> {
        let (path, file) = match (download.target, file) {
            (Target::Path(path), Ok(file)) => (path, file),
            (Target::Path(_), Err(reason)) => bail!(reason),
            (Target::ByContents(mut manual), file) => {
                let reason = match &file {
                    Ok(file) => match kind_of(file, &download.name) {
                        Some(kind) => {
                            let path = Path::new(kind).join(&download.name);
                            if self.taken.contains(&folded(&path)) {
                                return Ok(());
                            }
                            return self.add(game, &path, file, download.enabled);
                        }
                        None => "It is not a mod, resource pack or shader pack. Put it where its \
                                 page says, then skip it here"
                            .into(),
                    },
                    Err(reason) => reason.clone(),
                };
                manual.reason = reason;
                self.workspace.manual_downloads.push(*manual);
                return Ok(());
            }
        };
        if self.taken.contains(&folded(&path)) {
            return Ok(());
        }
        self.add(game, &path, &file, download.enabled)
    }

    /// Mods and packs become part of the loadout, so that they can be changed
    /// like any others. Everything else is a normal file of the instance.
    fn add(&mut self, game: &Path, path: &Path, file: &Path, enabled: bool) -> Result<()> {
        self.taken.insert(folded(path));
        let mut parts = path.iter().filter_map(|part| part.to_str());
        if let (Some(kind), Some(filename), None) = (parts.next(), parts.next(), parts.next())
            && PAYLOAD_FOLDERS.contains(&kind)
            && filename.ends_with(if kind == "mods" { ".jar" } else { ".zip" })
            && file.metadata()?.len() <= JAR_LIMIT
            && store_payload(
                &self.paths,
                self.loader,
                &mut self.workspace,
                file,
                Payload {
                    filename: filename.into(),
                    kind,
                    enabled,
                    unverified: false,
                },
            )
            .is_ok()
        {
            return Ok(());
        }
        let mut target = game.join(path);
        if !enabled {
            // The name launchers give to mods that are switched off.
            let mut name = target.file_name().unwrap_or_default().to_owned();
            name.push(".disabled");
            target.set_file_name(name);
        }
        let parent = target.parent().context("Invalid path")?;
        fs::create_dir_all(parent)?;
        ensure!(
            target.symlink_metadata().is_err(),
            "Something else already has its name"
        );
        // Both are LGMod's own folders on one filesystem.
        fs::rename(file, &target)?;
        Ok(())
    }
}

fn folded(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

#[cfg(test)]
#[path = "minecraft_modpack_tests.rs"]
mod tests;
