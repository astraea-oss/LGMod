//! Storage of LGMod-native Minecraft Instances: one folder per instance with an
//! `instance.json` manifest beside its `minecraft/` game directory.
use crate::{
    extract::{Limits, Tree},
    game_id::GameId,
    minecraft_instance::{Discovery, DiscoveryIssue, MinecraftInstance, ModLoader, Origin},
    minecraft_runtime::RuntimeSettings,
    minecraft_session::now,
};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};
use uuid::Uuid;

const MANIFEST: &str = "instance.json";
const MANIFEST_LIMIT: u64 = 1024 * 1024;
const FORMAT: u32 = 1;
const STAGING_PREFIX: &str = ".creating-";
const DRAFT_PREFIX: &str = ".importing-";
/// Folders that sessions project mods and packs into.
pub const PAYLOAD_FOLDERS: [&str; 3] = ["mods", "resourcepacks", "shaderpacks"];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    format: u32,
    /// Repeats the folder name, so a folder copied by hand is noticed.
    pub id: String,
    pub uuid: String,
    pub name: String,
    pub minecraft_version: String,
    pub loader: Option<ModLoader>,
    pub created_at: u64,
    /// Unix seconds; zero means never.
    pub last_played: u64,
    #[serde(default)]
    pub runtime: RuntimeSettings,
}
#[derive(Clone, Debug)]
pub struct NewInstance {
    pub name: String,
    pub minecraft_version: String,
    pub loader: Option<ModLoader>,
}

pub fn instances_directory(data_dir: &Path) -> PathBuf {
    data_dir.join("minecraft/instances")
}

/// Mojang identifiers include spaces and dots. Versions end up in URLs and paths.
fn validate_version(label: &str, version: &str) -> Result<()> {
    if version.is_empty()
        || version.len() > 64
        || !version.starts_with(|c: char| c.is_ascii_alphanumeric())
        || version.ends_with(' ')
        || version.contains("..")
        || !version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || " ._+-".contains(c))
    {
        bail!("Enter a valid {label} version");
    }
    Ok(())
}
impl Manifest {
    fn validate(&self) -> Result<()> {
        if self.name.trim() != self.name
            || self.name.is_empty()
            || self.name.chars().count() > 120
            || self.name.chars().any(char::is_control)
        {
            bail!("Instance name must be 1\u{2013}120 characters on one line");
        }
        validate_version("Minecraft", &self.minecraft_version)?;
        if let Some(loader) = &self.loader {
            validate_version(loader.kind.label(), &loader.version)?;
        }
        self.runtime.validate()
    }
}

/// Names are free text and may repeat, so every identity gets a random suffix.
fn new_id(name: &str) -> String {
    let words = name
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let slug = words.get(..40).unwrap_or(&words).trim_end_matches('-');
    let slug = if slug.is_empty() { "instance" } else { slug };
    let suffix = Uuid::new_v4().simple().to_string();
    format!("{slug}-{}", &suffix[..8])
}

impl Manifest {
    /// Without an identity until [`choose_id`] picks one.
    pub(crate) fn new(request: &NewInstance, runtime: RuntimeSettings) -> Result<Self> {
        let manifest = Self {
            format: FORMAT,
            id: String::new(),
            uuid: Uuid::new_v4().to_string(),
            name: request.name.trim().to_owned(),
            minecraft_version: request.minecraft_version.clone(),
            loader: request.loader.clone(),
            created_at: now(),
            last_played: 0,
            runtime,
        };
        manifest.validate()?;
        Ok(manifest)
    }
    pub(crate) fn write(&self, directory: &Path) -> Result<()> {
        crate::session_report::write_atomic(&directory.join(MANIFEST), self)
    }
}

/// Creates the private folder that holds every native instance.
pub(crate) fn secure_root(root: &Path) -> Result<PathBuf> {
    crate::paths::secure_directory(root.parent().context("Invalid instances folder")?)?;
    crate::paths::secure_directory(root)?;
    Ok(root.canonicalize()?)
}

/// `is_free` rejects identities that LGMod already used, because their saved
/// loadout outlives deleted files.
pub(crate) fn choose_id(
    root: &Path,
    name: &str,
    is_free: &mut dyn FnMut(&str) -> Result<bool>,
) -> Result<String> {
    (0..32)
        .map(|_| new_id(name))
        .find_map(|id| {
            if root.join(&id).symlink_metadata().is_ok() {
                return None;
            }
            match is_free(&id) {
                Ok(true) => Some(Ok(id)),
                Ok(false) => None,
                Err(error) => Some(Err(error)),
            }
        })
        .context("Could not choose an unused instance identity")?
}

/// An instance whose game folder is filled before anything can see it. Dropping
/// it unpublished removes it; [`clear_drafts`] removes what a crash left.
pub struct Draft {
    root: PathBuf,
    staging: PathBuf,
    manifest: Manifest,
}

impl Draft {
    pub fn create(root: &Path, request: &NewInstance, runtime: RuntimeSettings) -> Result<Self> {
        Self::staged(root, DRAFT_PREFIX, request, runtime)
    }

    fn staged(
        root: &Path,
        prefix: &str,
        request: &NewInstance,
        runtime: RuntimeSettings,
    ) -> Result<Self> {
        let manifest = Manifest::new(request, runtime)?;
        let root = secure_root(root)?;
        let draft = Self {
            staging: root.join(format!("{prefix}{}", Uuid::new_v4())),
            root,
            manifest,
        };
        crate::paths::secure_directory(&draft.staging)?;
        fs::create_dir(draft.game_directory())?;
        ensure_payload_folders(&draft.game_directory())?;
        Ok(draft)
    }

    pub fn game_directory(&self) -> PathBuf {
        self.staging.join("minecraft")
    }

    /// Fills the game folder from an untrusted archive.
    pub fn extract(
        &self,
        limits: Limits,
        fill: impl FnOnce(&mut Tree) -> Result<()>,
    ) -> Result<()> {
        let game = self.game_directory();
        fs::remove_dir_all(&game)?;
        let mut tree = Tree::create(&game, limits)?;
        fill(&mut tree)?;
        tree.finish()?;
        ensure_payload_folders(&game)
    }

    /// Makes the instance visible in one step. `register` runs just before,
    /// with the identity and the final folder; its failure leaves nothing.
    /// Callers serialize publishing.
    pub fn publish(
        mut self,
        mut is_free: impl FnMut(&str) -> Result<bool>,
        register: impl FnOnce(&GameId, &Path) -> Result<()>,
    ) -> Result<MinecraftInstance> {
        self.manifest.id = choose_id(&self.root, &self.manifest.name, &mut is_free)?;
        let directory = self.root.join(&self.manifest.id);
        self.manifest.write(&self.staging)?;
        crate::minecraft_adopt::sync_filesystem(&self.staging)?;
        register(&GameId::minecraft(&self.manifest.id)?, &directory)?;
        fs::rename(&self.staging, &directory)?;
        fs::File::open(&self.root)?.sync_all()?;
        read_instance(&directory, &self.manifest.id)
    }
}

impl Drop for Draft {
    /// Once published, the staging folder no longer exists.
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.staging);
    }
}

/// Callers serialize creation.
pub fn create(
    root: &Path,
    request: &NewInstance,
    is_free: impl FnMut(&str) -> Result<bool>,
) -> Result<MinecraftInstance> {
    Manifest::new(request, RuntimeSettings::default())?;
    clear_prefix(&secure_root(root)?, STAGING_PREFIX)?;
    Draft::staged(root, STAGING_PREFIX, request, RuntimeSettings::default())
        .and_then(|draft| draft.publish(is_free, |_, _| Ok(())))
        .context("Could not create the instance folder")
}

/// Creation publishes by renaming, so a leftover staging folder is never an instance.
fn clear_prefix(root: &Path, prefix: &str) -> Result<()> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().starts_with(prefix) && entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(())
}

/// Removes unfinished drafts. Only for when none can be in use, at daemon start.
pub fn clear_drafts(root: &Path) -> Result<()> {
    if root.try_exists()? {
        clear_prefix(root, DRAFT_PREFIX)?;
    }
    Ok(())
}

pub fn ensure_payload_folders(game_directory: &Path) -> Result<()> {
    for folder in PAYLOAD_FOLDERS {
        match fs::create_dir(game_directory.join(folder)) {
            Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => {
                return Err(error).with_context(|| format!("create {folder} folder"));
            }
            _ => {}
        }
    }
    Ok(())
}

fn plain_directory(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.is_dir())
}

pub fn read_manifest(directory: &Path, id: &str) -> Result<Manifest> {
    if !plain_directory(directory) {
        bail!("Instance folder is missing or not a plain folder");
    }
    let value: serde_json::Value = serde_json::from_reader(
        crate::minecraft::plain_file(&directory.join(MANIFEST), MANIFEST_LIMIT)
            .context("Cannot read instance.json")?,
    )
    .context("instance.json is not valid")?;
    if value["format"].as_u64().is_some_and(|f| f > FORMAT.into()) {
        bail!("This instance was saved by a newer LGMod");
    }
    let manifest: Manifest = serde_json::from_value(value).context("instance.json is not valid")?;
    if manifest.format != FORMAT {
        bail!("instance.json has an unsupported format");
    }
    if manifest.id != id {
        bail!(
            "This folder belongs to instance \u{201c}{}\u{201d}; it was copied or renamed outside LGMod",
            manifest.id
        );
    }
    manifest.validate()?;
    Ok(manifest)
}

pub fn read_instance(directory: &Path, id: &str) -> Result<MinecraftInstance> {
    let game_id = GameId::minecraft(id)?;
    let manifest = read_manifest(directory, id)?;
    let game_directory = Some(directory.join("minecraft")).filter(|path| plain_directory(path));
    let warnings = if game_directory.is_none() {
        vec!["The instance's minecraft folder is missing".to_owned()]
    } else {
        vec![]
    };
    Ok(MinecraftInstance {
        game_id,
        instance_id: manifest.id,
        name: manifest.name,
        uuid: Some(manifest.uuid),
        instance_directory: directory.to_owned(),
        game_directory,
        minecraft_version: manifest.minecraft_version,
        loader: manifest.loader,
        // LGMod's own override is a runtime setting, read when launching. Here
        // it would invalidate prepared loadouts.
        java_override: None,
        last_played: manifest.last_played,
        unclassified: false,
        warnings,
    })
}

/// Folders without a usable manifest are reported, never repaired or removed.
pub fn discover(root: &Path) -> Result<Discovery> {
    let mut discovery = Discovery {
        instances_directory: root.to_owned(),
        instances: vec![],
        issues: vec![],
    };
    if !root.try_exists()? {
        return Ok(discovery);
    }
    discovery.instances_directory = root.canonicalize()?;
    let mut entries =
        fs::read_dir(&discovery.instances_directory)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let id = entry.file_name().to_string_lossy().into_owned();
        if id.starts_with('.') || entry.file_type()?.is_file() {
            continue;
        }
        match read_instance(&entry.path(), &id) {
            Ok(instance) => discovery.instances.push(instance),
            Err(error) => discovery.issues.push(DiscoveryIssue {
                instance_id: id,
                detail: format!("{error:#}"),
            }),
        }
    }
    Ok(discovery)
}

/// Atomically replaces the manifest. Identity never changes. Callers make sure
/// no session uses the instance.
pub fn edit(
    instance: &MinecraftInstance,
    change: impl FnOnce(&mut Manifest) -> Result<()>,
) -> Result<MinecraftInstance> {
    if instance.origin() != Origin::Native {
        bail!(
            "{} owns this instance's metadata; LGMod does not change it",
            instance.origin().owner()
        );
    }
    let directory = &instance.instance_directory;
    let mut manifest = read_manifest(directory, &instance.instance_id)?;
    let identity = (manifest.id.clone(), manifest.uuid.clone());
    change(&mut manifest)?;
    if (&manifest.id, &manifest.uuid) != (&identity.0, &identity.1) {
        bail!("Instance identity cannot change");
    }
    manifest.validate()?;
    crate::session_report::write_atomic(&directory.join(MANIFEST), &manifest)?;
    read_instance(directory, &instance.instance_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::minecraft_instance::Loader;

    fn new(name: &str) -> NewInstance {
        NewInstance {
            name: name.into(),
            minecraft_version: "1.21.1".into(),
            loader: Some(ModLoader {
                kind: Loader::NeoForge,
                version: "21.1.231".into(),
            }),
        }
    }
    fn root(temp: &tempfile::TempDir) -> PathBuf {
        instances_directory(temp.path())
    }
    fn free(_: &str) -> Result<bool> {
        Ok(true)
    }

    #[test]
    fn a_created_instance_is_discovered_with_ready_payload_folders() {
        let temp = tempfile::tempdir().unwrap();
        let created = create(&root(&temp), &new("  My Pack! 1.21 "), free).unwrap();
        assert_eq!(created.origin(), Origin::Native);
        assert!(
            created.instance_id.starts_with("my-pack-1-21-"),
            "{}",
            created.instance_id
        );
        assert_eq!(created.name, "My Pack! 1.21");
        assert!(created.warnings.is_empty());
        let game = created.game_directory.as_ref().unwrap();
        assert_eq!(*game, created.instance_directory.join("minecraft"));
        for folder in ["mods", "resourcepacks", "shaderpacks"] {
            assert!(game.join(folder).is_dir(), "{folder}");
        }
        let found = discover(&root(&temp)).unwrap();
        assert!(found.issues.is_empty());
        assert_eq!(found.instances.len(), 1);
        assert_eq!(found.instances[0].game_id, created.game_id);
        assert_eq!(found.instances[0].loader_label(), "NeoForge");
        let reread = created.reread().unwrap();
        assert_eq!(reread.minecraft_version, "1.21.1");
        assert_eq!(reread.loader, created.loader);
        let manifest = read_manifest(&created.instance_directory, &created.instance_id).unwrap();
        assert!(manifest.created_at > 0);
        assert_eq!(manifest.last_played, 0);
        assert_eq!(Some(manifest.uuid), created.uuid);
    }

    #[test]
    fn identical_names_and_names_without_ascii_get_distinct_safe_identities() {
        let temp = tempfile::tempdir().unwrap();
        let a = create(&root(&temp), &new("Same"), free).unwrap();
        let b = create(&root(&temp), &new("Same"), free).unwrap();
        assert_ne!(a.game_id, b.game_id);
        let c = create(&root(&temp), &new("日本語"), free).unwrap();
        assert!(c.instance_id.starts_with("instance-"), "{}", c.instance_id);
        // An identity whose workspace outlived its files is never reissued.
        let mut refused = Vec::new();
        let d = create(&root(&temp), &new("Same"), |id| {
            refused.push(id.to_owned());
            Ok(refused.len() > 2)
        })
        .unwrap();
        assert_eq!(refused.len(), 3);
        assert_eq!(refused[2], d.instance_id);
        assert_eq!(discover(&root(&temp)).unwrap().instances.len(), 4);
    }

    #[test]
    fn invalid_requests_leave_no_folder_behind() {
        let temp = tempfile::tempdir().unwrap();
        let version = |v: &str| NewInstance {
            minecraft_version: v.into(),
            ..new("Pack")
        };
        let loader = |v: &str| NewInstance {
            loader: Some(ModLoader {
                kind: Loader::Fabric,
                version: v.into(),
            }),
            ..new("Pack")
        };
        for request in [
            new("  "),
            new("line\nbreak"),
            new(&"x".repeat(121)),
            version(""),
            version("../1.21"),
            version("1..2"),
            version("1.21?x=1"),
            loader(""),
            loader("0.16/../../x"),
        ] {
            assert!(create(&root(&temp), &request, free).is_err(), "{request:?}");
        }
        assert!(discover(&root(&temp)).unwrap().instances.is_empty());
        assert!(!root(&temp).exists() || fs::read_dir(root(&temp)).unwrap().count() == 0);
        for unusual in [
            "1.14 Pre-Release 1",
            "3D Shareware v1.34",
            "26.3-rc-1",
            "c0.0.13a_03",
        ] {
            create(&root(&temp), &version(unusual), free).unwrap();
        }
    }

    #[test]
    fn edits_replace_the_manifest_only_when_the_result_is_valid() {
        let temp = tempfile::tempdir().unwrap();
        let created = create(&root(&temp), &new("Pack"), free).unwrap();
        let edited = edit(&created, |manifest| {
            manifest.name = "Renamed".into();
            manifest.loader = None;
            manifest.runtime.max_memory_mb = Some(4096);
            Ok(())
        })
        .unwrap();
        assert_eq!(edited.game_id, created.game_id);
        assert_eq!(edited.name, "Renamed");
        assert_eq!(edited.loader_label(), "Vanilla");
        let path = created.instance_directory.join("instance.json");
        let before = fs::read(&path).unwrap();
        assert!(
            edit(&created, |manifest| {
                manifest.runtime.max_memory_mb = Some(1);
                Ok(())
            })
            .is_err()
        );
        assert!(
            edit(&created, |manifest| {
                manifest.id = "other".into();
                Ok(())
            })
            .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(
            fs::read_dir(&created.instance_directory).unwrap().count(),
            2
        );
    }

    #[test]
    fn unreadable_folders_need_review_and_interrupted_creations_are_cleared() {
        let temp = tempfile::tempdir().unwrap();
        let kept = create(&root(&temp), &new("Pack"), free).unwrap();
        let root = root(&temp);
        let copy = |id: &str, from: &str, to: &str| {
            let directory = root.join(id);
            fs::create_dir_all(directory.join("minecraft")).unwrap();
            let manifest =
                fs::read_to_string(kept.instance_directory.join("instance.json")).unwrap();
            fs::write(directory.join("instance.json"), manifest.replace(from, to)).unwrap();
        };
        // Copying a folder by hand must not create a second owner of one identity.
        copy("copied", "", "");
        fs::create_dir(root.join("empty")).unwrap();
        copy("newer", "\"format\": 1", "\"format\": 2");
        std::os::unix::fs::symlink(&kept.instance_directory, root.join("alias")).unwrap();
        copy(".creating-1", "", "");
        let found = discover(&root).unwrap();
        assert_eq!(found.instances.len(), 1);
        assert_eq!(
            found
                .issues
                .iter()
                .map(|i| i.instance_id.as_str())
                .collect::<Vec<_>>(),
            ["alias", "copied", "empty", "newer"]
        );
        assert!(found.issues[3].detail.contains("newer LGMod"));
        create(&root, &new("Next"), free).unwrap();
        assert!(!root.join(".creating-1").exists());
        assert!(root.join("empty").exists());
        fs::remove_dir_all(kept.game_directory.as_ref().unwrap()).unwrap();
        let incomplete = kept.reread().unwrap();
        assert!(incomplete.game_directory.is_none());
        assert!(!incomplete.warnings.is_empty());
    }

    #[test]
    fn deleted_payload_folders_are_restored_without_touching_the_rest() {
        let temp = tempfile::tempdir().unwrap();
        let instance = create(&root(&temp), &new("Pack"), free).unwrap();
        let game = instance.game_directory.clone().unwrap();
        fs::remove_dir(game.join("shaderpacks")).unwrap();
        fs::write(game.join("mods/a.jar"), "kept").unwrap();
        ensure_payload_folders(&game).unwrap();
        assert!(game.join("shaderpacks").is_dir());
        assert_eq!(fs::read(game.join("mods/a.jar")).unwrap(), b"kept");
    }
}
