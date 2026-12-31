//! Where downloaded Minecraft files live. All instances share them, and their
//! names come from checked metadata only.
use crate::paths::secure_directory;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

const DOWNLOADS: &str = ".downloads";

#[derive(Clone, Debug)]
pub struct Cache {
    root: PathBuf,
}
impl Cache {
    pub fn open(data_dir: &Path) -> Result<Self> {
        let root = data_dir.join("minecraft");
        secure_directory(&root)?;
        // Class paths and frozen plans need the real location.
        let cache = Self {
            root: root.canonicalize()?,
        };
        for directory in [
            cache.meta(),
            cache.libraries(),
            cache.assets(),
            cache.downloads(),
        ] {
            secure_directory(&directory)?;
        }
        Ok(cache)
    }
    /// Removes what an interrupted daemon left behind. Only finished files are
    /// ever moved into place, so nothing else needs repair.
    pub fn sweep(&self) -> Result<()> {
        for entry in fs::read_dir(self.downloads())? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                fs::remove_dir_all(entry.path())?;
            } else {
                fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }
    pub fn meta(&self) -> PathBuf {
        self.root.join("meta")
    }
    pub fn libraries(&self) -> PathBuf {
        self.root.join("libraries")
    }
    pub fn assets(&self) -> PathBuf {
        self.root.join("assets")
    }
    /// Unfinished files, on the same filesystem as the rest.
    pub fn downloads(&self) -> PathBuf {
        self.root.join(DOWNLOADS)
    }
    pub fn version(&self, id: &str) -> PathBuf {
        self.meta().join("versions").join(format!("{id}.json"))
    }
    pub fn log_configuration(&self, id: &str) -> PathBuf {
        self.assets().join("log_configs").join(id)
    }
    /// The same, changed by LGMod to leave out credentials.
    pub fn filtered_log_configuration(&self, id: &str) -> PathBuf {
        self.assets()
            .join("log_configs")
            .join(format!("lgmod-{id}"))
    }
    pub fn asset_index(&self, id: &str) -> PathBuf {
        self.assets().join("indexes").join(format!("{id}.json"))
    }
    pub fn asset(&self, hash: &str) -> PathBuf {
        self.assets().join("objects").join(&hash[..2]).join(hash)
    }
    /// Assets laid out by name, for versions that cannot read the index.
    pub fn named_assets(&self, index: &str) -> PathBuf {
        self.assets().join("virtual").join(index)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct Asset {
    pub hash: String,
    pub size: u64,
}
/// An asset index, with every name and hash checked.
#[derive(Clone, Debug, Deserialize)]
pub struct Assets {
    pub objects: BTreeMap<String, Asset>,
    /// 1.6 to 1.7.2 read their assets by name.
    #[serde(default, rename = "virtual")]
    by_name: bool,
    /// Older versions read them from the game folder.
    #[serde(default, rename = "map_to_resources")]
    in_game_folder: bool,
}
/// How a version finds its assets.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AssetLayout {
    Indexed,
    Named,
    GameResources,
}
impl Assets {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let assets: Self = serde_json::from_slice(bytes).context("The asset index is not valid")?;
        for (name, asset) in &assets.objects {
            crate::projection::validate_destination(name)?;
            ensure!(
                asset.hash.len() == 40
                    && asset
                        .hash
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
                "The asset index contains an invalid checksum"
            );
        }
        Ok(assets)
    }
    pub fn layout(&self) -> AssetLayout {
        if self.in_game_folder {
            AssetLayout::GameResources
        } else if self.by_name {
            AssetLayout::Named
        } else {
            AssetLayout::Indexed
        }
    }
    /// Copies assets to their names below `root`. Existing files of the right
    /// size are kept. Copies, because a game may write to them.
    pub fn lay_out(
        &self,
        cache: &Cache,
        root: &Path,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<()> {
        for (name, asset) in &self.objects {
            check()?;
            let target = root.join(name);
            if target
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && m.len() == asset.size)
            {
                continue;
            }
            fs::create_dir_all(target.parent().context("Invalid asset name")?)?;
            let staging = cache.downloads().join(uuid::Uuid::new_v4().to_string());
            fs::copy(cache.asset(&asset.hash), &staging)
                .with_context(|| format!("copy asset {name}"))?;
            // The game folder may be on another filesystem.
            if fs::rename(&staging, &target).is_err() {
                let copied = fs::copy(&staging, &target);
                let _ = fs::remove_file(&staging);
                copied.with_context(|| format!("copy asset {name}"))?;
            }
        }
        Ok(())
    }
}

/// One file that very old versions read from the game folder.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Resource {
    pub source: PathBuf,
    /// Below the game's `resources` folder.
    pub name: String,
}
impl Assets {
    pub fn resources(&self, cache: &Cache) -> Vec<Resource> {
        self.objects
            .iter()
            .map(|(name, asset)| Resource {
                source: cache.asset(&asset.hash),
                name: name.clone(),
            })
            .collect()
    }
}
/// Adds what is missing. Whatever is there already belongs to the player, even
/// when it differs, and links are left to lead where they do.
pub fn add_missing_resources(resources: &[Resource], root: &Path) -> Result<()> {
    // False when something other than a plain folder is in the way.
    let folder = |path: &Path| -> Result<bool> {
        match path.symlink_metadata() {
            Ok(metadata) => Ok(metadata.is_dir()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                fs::create_dir(path).with_context(|| format!("create {}", path.display()))?;
                Ok(true)
            }
            Err(error) => Err(error.into()),
        }
    };
    'files: for resource in resources {
        crate::projection::validate_destination(&resource.name)?;
        let mut directory = root.to_owned();
        let mut parts = resource.name.split('/').collect::<Vec<_>>();
        let name = parts.pop().context("Invalid asset name")?;
        for part in [None].into_iter().chain(parts.into_iter().map(Some)) {
            directory.extend(part);
            if !folder(&directory)? {
                continue 'files;
            }
        }
        let target = directory.join(name);
        if target.symlink_metadata().is_ok() {
            continue;
        }
        let staging = directory.join(format!(".lgmod-{}", uuid::Uuid::new_v4()));
        let added = fs::copy(&resource.source, &staging)
            .and_then(|_| crate::minecraft_adopt::rename_new(&staging, &target));
        if added.is_err() {
            let _ = fs::remove_file(&staging);
        }
        match added {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => {
                return Err(error).with_context(|| format!("add {}", target.display()));
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resources_never_replace_a_file_or_follow_a_link() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("object");
        fs::write(&source, "mojang").unwrap();
        let (root, outside) = (temp.path().join("resources"), temp.path().join("outside"));
        fs::create_dir_all(root.join("sound")).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(root.join("sound/own.ogg"), "the player's").unwrap();
        symlink(&outside, root.join("music")).unwrap();
        symlink(outside.join("target"), root.join("sound/link.ogg")).unwrap();
        let resources = [
            "sound/own.ogg",
            "sound/link.ogg",
            "sound/new/step.ogg",
            "music/calm.ogg",
            "top.ogg",
        ]
        .map(|name| Resource {
            source: source.clone(),
            name: name.into(),
        });
        for _ in 0..2 {
            add_missing_resources(&resources, &root).unwrap();
        }
        let read = |name: &str| fs::read_to_string(root.join(name)).unwrap();
        assert_eq!(read("sound/own.ogg"), "the player's");
        assert_eq!(read("sound/new/step.ogg"), "mojang");
        assert_eq!(read("top.ogg"), "mojang");
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
        assert_eq!(fs::read_dir(root.join("sound")).unwrap().count(), 3);

        // The whole folder may be a link too.
        let linked = temp.path().join("linked");
        symlink(&outside, &linked).unwrap();
        add_missing_resources(&resources, &linked).unwrap();
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
    }

    fn index(name: &str, extra: &str) -> Result<Assets> {
        Assets::parse(
            format!(
                r#"{{"objects":{{"{name}":{{"hash":"a9993e364706816aba3e25717850c26c9cd0d89d","size":3}}}}{extra}}}"#
            )
            .as_bytes(),
        )
    }

    #[test]
    fn old_versions_get_their_assets_by_name() {
        let temp = tempfile::tempdir().unwrap();
        let cache = Cache::open(temp.path()).unwrap();
        let assets = index("sound/a b.ogg", r#","virtual":true"#).unwrap();
        assert_eq!(assets.layout(), AssetLayout::Named);
        let stored = cache.asset("a9993e364706816aba3e25717850c26c9cd0d89d");
        fs::create_dir_all(stored.parent().unwrap()).unwrap();
        fs::write(&stored, "abc").unwrap();
        let root = cache.named_assets("legacy");
        for _ in 0..2 {
            assets.lay_out(&cache, &root, &mut || Ok(())).unwrap();
        }
        // The game may change its copy without damaging the shared one.
        fs::write(root.join("sound/a b.ogg"), "changed by the game").unwrap();
        assert_eq!(fs::read(&stored).unwrap(), b"abc");
        assets.lay_out(&cache, &root, &mut || Ok(())).unwrap();
        assert_eq!(fs::read(root.join("sound/a b.ogg")).unwrap(), b"abc");
        assert_eq!(fs::read_dir(cache.downloads()).unwrap().count(), 0);
    }

    #[test]
    fn asset_names_and_hashes_cannot_leave_the_cache() {
        for name in ["../options.txt", "/etc/passwd", "a/../../b", ""] {
            assert!(index(name, "").is_err(), "{name}");
        }
        assert!(
            Assets::parse(
                br#"{"objects":{"a":{"hash":"../../../../../../../../../../../etc/x","size":1}}}"#
            )
            .is_err()
        );
        assert_eq!(
            index("a", r#","map_to_resources":true"#).unwrap().layout(),
            AssetLayout::GameResources
        );
        assert_eq!(index("a", "").unwrap().layout(), AssetLayout::Indexed);
    }

    #[test]
    fn a_sweep_removes_only_unfinished_downloads() {
        let temp = tempfile::tempdir().unwrap();
        let cache = Cache::open(temp.path()).unwrap();
        fs::write(cache.downloads().join("partial"), "x").unwrap();
        fs::write(cache.libraries().join("kept.jar"), "x").unwrap();
        cache.sweep().unwrap();
        assert_eq!(fs::read_dir(cache.downloads()).unwrap().count(), 0);
        assert!(cache.libraries().join("kept.jar").exists());
    }
}
