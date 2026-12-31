//! Reads modpacks: Modrinth's `.mrpack` and CurseForge's `.zip`. Both hold a
//! list of files to download and a folder of files to unpack. Everything in
//! them is untrusted; nothing here downloads or runs anything.
use crate::{
    archive::ensure_ratio,
    extract::{Limits, Tree},
    minecraft::plain_file,
    minecraft_instance::{Loader, ModLoader},
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read},
    path::{Component, Path, PathBuf},
};
use zip::ZipArchive;

const MODRINTH_INDEX: &str = "modrinth.index.json";
const CURSEFORGE_MANIFEST: &str = "manifest.json";
const CURSEFORGE_NAMES: &str = "modlist.html";
const INDEX_LIMIT: u64 = 4 << 20;
const ARCHIVE_LIMIT: u64 = 8 << 30;
const ENTRY_LIMIT: usize = 100_000;
const FILE_LIMIT: usize = 5_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Format {
    Modrinth,
    CurseForge,
}

/// A file Modrinth's index describes completely.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PackFile {
    /// Relative to the game folder.
    pub path: PathBuf,
    pub sha512: String,
    pub size: u64,
    pub urls: Vec<String>,
    pub optional: bool,
}

/// A file CurseForge only names by number.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Reference {
    pub project_id: u32,
    pub file_id: u32,
    pub required: bool,
}

/// From the readable list in a CurseForge pack. It does not say which of the
/// numbered files a name belongs to.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Link {
    pub name: String,
    pub url: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Modpack {
    pub format: Format,
    pub name: String,
    pub version: String,
    pub minecraft_version: String,
    pub loader: Option<ModLoader>,
    pub files: Vec<PackFile>,
    pub references: Vec<Reference>,
    pub links: Vec<Link>,
    /// Files that only a server uses, which are left out.
    pub server_only: usize,
    pub recommended_memory_mb: Option<u32>,
    /// Archive folders with files to unpack. Later ones win.
    overrides: Vec<PathBuf>,
}

/// An entry that must not hold more than the archive says, because the limits
/// and the free space were checked with that.
struct Declared<R> {
    entry: R,
    left: u64,
}
impl<R: Read> Read for Declared<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.entry.read(buffer)?;
        self.left = self
            .left
            .checked_sub(count as u64)
            .ok_or_else(|| io::Error::other("it is larger than the archive says"))?;
        Ok(count)
    }
}

pub struct Archive {
    pub pack: Modpack,
    zip: ZipArchive<File>,
}

/// Accepts a path only when it means the same thing on every system, and stays
/// below the folder it is added to.
fn safe_path(path: &str) -> Result<PathBuf> {
    ensure!(
        !path.is_empty()
            && path.len() <= 1024
            && !path.contains(['\\', ':'])
            && !path.chars().any(char::is_control),
        "The modpack contains the unsafe path {path:?}"
    );
    let mut result = PathBuf::new();
    for component in Path::new(path).components() {
        match component {
            Component::Normal(part) => result.push(part),
            Component::CurDir => {}
            _ => bail!("The modpack contains the unsafe path {path:?}"),
        }
    }
    ensure!(
        !result.as_os_str().is_empty() && result.components().count() <= 48,
        "The modpack contains the unsafe path {path:?}"
    );
    Ok(result)
}
fn folded(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

fn read(zip: &mut ZipArchive<File>, name: &str) -> Result<Option<Vec<u8>>> {
    let entry = match zip.by_name(name) {
        Ok(entry) => entry,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut bytes = Vec::new();
    entry.take(INDEX_LIMIT + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= INDEX_LIMIT, "{name} is too large");
    Ok(Some(bytes))
}
fn text(value: &str, what: &str) -> Result<String> {
    let value = value.trim();
    ensure!(
        !value.is_empty() && value.len() <= 256 && !value.chars().any(char::is_control),
        "The modpack has no valid {what}"
    );
    Ok(value.to_owned())
}

impl Archive {
    pub fn open(path: &Path) -> Result<Self> {
        ensure!(path.is_absolute(), "The modpack path must be absolute");
        let mut zip = ZipArchive::new(plain_file(path, ARCHIVE_LIMIT)?)
            .context("This is not a readable modpack")?;
        ensure!(
            zip.len() <= ENTRY_LIMIT,
            "The modpack contains too many files"
        );
        let pack = if let Some(index) = read(&mut zip, MODRINTH_INDEX)? {
            modrinth(&index)?
        } else if let Some(manifest) = read(&mut zip, CURSEFORGE_MANIFEST)? {
            let names = read(&mut zip, CURSEFORGE_NAMES)?.unwrap_or_default();
            curseforge(&manifest, &names)?
        } else {
            bail!(
                "This is neither a Modrinth modpack (.mrpack) nor a CurseForge modpack: it has no \
                 {MODRINTH_INDEX} or {CURSEFORGE_MANIFEST}"
            );
        };
        let mut archive = Self { pack, zip };
        // An archive that would fail later is refused before any download.
        archive.contents()?;
        Ok(archive)
    }

    /// Every file to unpack with its archive entry; an empty folder has none.
    fn contents(&mut self) -> Result<BTreeMap<PathBuf, Option<usize>>> {
        let mut found: BTreeMap<String, (PathBuf, Option<usize>, usize)> = BTreeMap::new();
        for index in 0..self.zip.len() {
            let entry = self.zip.by_index_raw(index)?;
            let name = entry
                .name()
                .context("The modpack contains an unreadable file name")?
                .into_owned();
            let Some((layer, inside)) =
                self.pack
                    .overrides
                    .iter()
                    .enumerate()
                    .find_map(|(layer, folder)| {
                        let inside = name.strip_prefix(folder.to_str()?)?.strip_prefix('/')?;
                        Some((layer, inside.to_owned()))
                    })
            else {
                continue;
            };
            if inside.is_empty() {
                continue;
            }
            let path = safe_path(&inside)?;
            ensure!(
                !entry.is_symlink() && (entry.is_dir() || entry.is_file()),
                "The modpack contains the link {name:?}, which is not allowed"
            );
            let file = (!entry.is_dir()).then_some(index);
            if let Some((other, other_file, other_layer)) = found.get(&folded(&path)) {
                if file.is_none() && other_file.is_none() {
                    continue;
                }
                ensure!(
                    *other == path
                        && *other_layer != layer
                        && file.is_some() == other_file.is_some(),
                    "The modpack contains {name:?} twice"
                );
                if *other_layer > layer {
                    continue;
                }
            }
            found.insert(folded(&path), (path, file, layer));
        }
        Ok(found
            .into_values()
            .map(|(path, file, _)| (path, file))
            .collect())
    }

    /// How much [`Self::unpack`] will write, by what the archive says itself.
    /// Refuses what cannot stay within `limits`, which still apply to the real
    /// contents while they are written.
    pub fn unpacked_size(&mut self, limits: Limits) -> Result<u64> {
        let (mut total, mut compressed) = (0u64, 0u64);
        for index in self.contents()?.into_values().flatten() {
            let entry = self.zip.by_index_raw(index)?;
            total = total.saturating_add(entry.size());
            compressed = compressed.saturating_add(entry.compressed_size());
            ensure!(
                entry.size() <= limits.file_bytes && total <= limits.total_bytes,
                "The modpack unpacks to more than the allowed size"
            );
        }
        ensure_ratio(total, compressed)?;
        Ok(total)
    }

    /// The paths that [`Self::unpack`] writes, relative to the game folder.
    pub fn unpacked_files(&mut self) -> Result<Vec<PathBuf>> {
        Ok(self
            .contents()?
            .into_iter()
            .filter_map(|(path, file)| file.map(|_| path))
            .collect())
    }

    /// `check` runs regularly, so that unpacking can be cancelled.
    pub fn unpack(&mut self, tree: &mut Tree, check: &mut dyn FnMut() -> Result<()>) -> Result<()> {
        for (path, file) in self.contents()? {
            match file {
                Some(index) => {
                    let entry = self.zip.by_index(index)?;
                    let mut declared = Declared {
                        left: entry.size(),
                        entry,
                    };
                    tree.file(&path, false, &mut declared, check)?;
                }
                None => tree.directory(&path)?,
            }
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModrinthIndex {
    format_version: u32,
    game: String,
    version_id: String,
    name: String,
    files: Vec<ModrinthFile>,
    dependencies: BTreeMap<String, String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModrinthFile {
    path: String,
    hashes: Hashes,
    env: Option<Environment>,
    downloads: Vec<String>,
    file_size: u64,
}
#[derive(Deserialize)]
struct Hashes {
    sha1: String,
    sha512: String,
}
#[derive(Deserialize)]
struct Environment {
    client: Option<String>,
}

fn modrinth(index: &[u8]) -> Result<Modpack> {
    let index: ModrinthIndex =
        serde_json::from_slice(index).context("The modpack's index cannot be read")?;
    ensure!(
        index.format_version == 1 && index.game == "minecraft",
        "This modpack needs a newer LGMod or is for another game"
    );
    ensure!(
        index.files.len() <= FILE_LIMIT,
        "The modpack lists too many files"
    );
    let mut minecraft_version = None;
    let mut loader = None;
    for (name, version) in &index.dependencies {
        let version = text(version, &format!("{name} version"))?;
        let kind = match name.as_str() {
            "minecraft" => {
                minecraft_version = Some(version);
                continue;
            }
            "forge" => Loader::Forge,
            "neoforge" => Loader::NeoForge,
            "fabric-loader" => Loader::Fabric,
            "quilt-loader" => Loader::Quilt,
            other => bail!("The modpack needs {other:?}, which LGMod does not support"),
        };
        ensure!(
            loader.replace(ModLoader { kind, version }).is_none(),
            "The modpack names more than one mod loader"
        );
    }
    let mut files = Vec::new();
    let mut server_only = 0;
    let mut seen = std::collections::BTreeSet::new();
    for file in index.files {
        let path = safe_path(&file.path)?;
        ensure!(
            seen.insert(folded(&path)),
            "The modpack lists {:?} twice",
            file.path
        );
        let digest = |value: &str, length| {
            value.len() == length && value.bytes().all(|byte| byte.is_ascii_hexdigit())
        };
        ensure!(
            digest(&file.hashes.sha1, 40) && digest(&file.hashes.sha512, 128),
            "The modpack has no valid checksum for {:?}",
            file.path
        );
        ensure!(
            !file.downloads.is_empty(),
            "The modpack has no download address for {:?}",
            file.path
        );
        let client = file.env.and_then(|env| env.client);
        if client.as_deref() == Some("unsupported") {
            server_only += 1;
            continue;
        }
        files.push(PackFile {
            path,
            sha512: file.hashes.sha512,
            size: file.file_size,
            urls: file.downloads,
            optional: client.as_deref() == Some("optional"),
        });
    }
    Ok(Modpack {
        format: Format::Modrinth,
        name: text(&index.name, "name")?,
        version: text(&index.version_id, "version")?,
        minecraft_version: minecraft_version.context("The modpack names no Minecraft version")?,
        loader,
        files,
        references: vec![],
        links: vec![],
        server_only,
        recommended_memory_mb: None,
        overrides: vec!["overrides".into(), "client-overrides".into()],
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CurseForgeManifest {
    minecraft: CurseForgeMinecraft,
    manifest_type: String,
    manifest_version: u32,
    #[serde(default)]
    name: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    files: Vec<CurseForgeFile>,
    overrides: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CurseForgeMinecraft {
    version: String,
    #[serde(default)]
    mod_loaders: Vec<CurseForgeLoader>,
    recommended_ram: Option<f64>,
}
#[derive(Deserialize)]
struct CurseForgeLoader {
    id: String,
    #[serde(default)]
    primary: bool,
}
#[derive(Deserialize)]
struct CurseForgeFile {
    #[serde(rename = "projectID")]
    project_id: u32,
    #[serde(rename = "fileID")]
    file_id: u32,
    #[serde(default = "required")]
    required: bool,
}
fn required() -> bool {
    true
}

fn curseforge(manifest: &[u8], names: &[u8]) -> Result<Modpack> {
    let manifest: CurseForgeManifest =
        serde_json::from_slice(manifest).context("The modpack's manifest cannot be read")?;
    ensure!(
        manifest.manifest_type == "minecraftModpack" && manifest.manifest_version == 1,
        "This is not a CurseForge modpack for Minecraft that LGMod supports"
    );
    ensure!(
        manifest.files.len() <= FILE_LIMIT,
        "The modpack lists too many files"
    );
    let minecraft_version = text(
        manifest.minecraft.version.trim_end_matches('.'),
        "Minecraft version",
    )?;
    let loaders = &manifest.minecraft.mod_loaders;
    let loader = loaders
        .iter()
        .find(|loader| loader.primary)
        .or(loaders.first())
        .map(|loader| -> Result<ModLoader> {
            let (kind, version) = loader
                .id
                .split_once('-')
                .with_context(|| format!("The modpack names the unknown loader {:?}", loader.id))?;
            let kind: Loader = kind.parse().map_err(|_| {
                anyhow::anyhow!("The modpack needs {kind:?}, which LGMod does not support")
            })?;
            let version = version
                .strip_prefix(&format!("{minecraft_version}-"))
                .unwrap_or(version);
            ensure!(
                version.starts_with(|c: char| c.is_ascii_digit()),
                "The modpack does not name an exact {} version",
                kind.label()
            );
            Ok(ModLoader {
                kind,
                version: text(version, "loader version")?,
            })
        })
        .transpose()?;
    let mut seen = std::collections::BTreeSet::new();
    let references = manifest
        .files
        .into_iter()
        .filter(|file| seen.insert((file.project_id, file.file_id)))
        .map(|file| Reference {
            project_id: file.project_id,
            file_id: file.file_id,
            required: file.required,
        })
        .collect();
    let or =
        |value: &str, fallback: &str| text(value, "name").unwrap_or_else(|_| fallback.to_owned());
    Ok(Modpack {
        format: Format::CurseForge,
        name: or(&manifest.name, "CurseForge modpack"),
        version: or(&manifest.version, ""),
        minecraft_version,
        loader,
        files: vec![],
        references,
        links: links(&String::from_utf8_lossy(names)),
        server_only: 0,
        recommended_memory_mb: manifest
            .minecraft
            .recommended_ram
            .filter(|ram| (512.0..=65536.0).contains(ram))
            .map(|ram| ram as u32),
        overrides: match manifest.overrides {
            Some(folder) if !folder.is_empty() => vec![safe_path(&folder)?],
            _ => vec![],
        },
    })
}

/// Only names and project pages; anything else in the document is ignored.
fn links(html: &str) -> Vec<Link> {
    html.split("<a href=\"")
        .skip(1)
        .take(FILE_LIMIT)
        .filter_map(|part| {
            let (url, rest) = part.split_once("\">")?;
            let (name, _) = rest.split_once("</a>")?;
            let name = [
                ("&lt;", "<"),
                ("&gt;", ">"),
                ("&quot;", "\""),
                ("&#39;", "'"),
                ("&#x27;", "'"),
                ("&amp;", "&"),
            ]
            .iter()
            .fold(name.to_owned(), |name, (from, to)| name.replace(from, to));
            (url.starts_with("https://www.curseforge.com/")
                && url.len() <= 512
                && url
                    .bytes()
                    .all(|byte| byte.is_ascii_graphic() && !b"\"<>\\".contains(&byte)))
            .then_some(())?;
            Some(Link {
                name: text(&name, "name").ok()?,
                url: url.to_owned(),
            })
        })
        .collect()
}

#[cfg(test)]
#[path = "modpack_tests.rs"]
mod tests;
