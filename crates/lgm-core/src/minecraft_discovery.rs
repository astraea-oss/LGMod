//! Read-only discovery of externally managed Minecraft profile metadata.
//! These records are never Prism identities and cannot enter its launch path.
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::{fs, io::Read, os::unix::fs::OpenOptionsExt, path::Path};

const PROFILE_LIMIT: u64 = 8 * 1024 * 1024;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalInstallation {
    pub source: String,
    pub instance_id: String,
    pub name: String,
    pub instance_directory: String,
    pub game_directory: String,
    pub minecraft_version: String,
    pub loader: String,
    pub loader_version: String,
    pub java_override: String,
    pub warnings: Vec<String>,
    pub can_import: bool,
    pub can_launch: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Profile {
    #[serde(rename = "gameTypeID")]
    game_type_id: u32,
    name: String,
    game_version: String,
    is_valid: Option<bool>,
    base_mod_loader: Option<ModLoader>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModLoader {
    name: String,
    forge_version: Option<String>,
    minecraft_version: Option<String>,
}
fn valid_text(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
}

pub fn external_profiles(root: &Path) -> Result<Vec<ExternalInstallation>> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(error) => return Err(error.into()),
    };
    let entries = entries.take(4097).collect::<std::io::Result<Vec<_>>>()?;
    if entries.len() > 4096 {
        bail!("Too many Minecraft profile entries");
    }
    let mut profiles = Vec::new();
    for entry in entries {
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let Some(instance_id) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if instance_id == ".tmp" || entry.path().join("instance.cfg").exists() {
            continue;
        }
        let Ok(file) = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(entry.path().join("minecraftinstance.json"))
        else {
            continue;
        };
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() > PROFILE_LIMIT {
            continue;
        }
        let mut bytes = Vec::new();
        file.take(PROFILE_LIMIT + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > PROFILE_LIMIT {
            continue;
        }
        let Ok(profile) = serde_json::from_slice::<Profile>(&bytes) else {
            continue;
        };
        if profile.game_type_id != 432
            || profile.is_valid == Some(false)
            || !valid_text(&profile.name)
            || !valid_text(&profile.game_version)
        {
            continue;
        }
        let (loader, loader_version) = match profile.base_mod_loader {
            None => ("Vanilla", String::new()),
            Some(loader) => {
                if !valid_text(&loader.name)
                    || loader
                        .minecraft_version
                        .as_ref()
                        .is_some_and(|version| version != &profile.game_version)
                    || loader
                        .forge_version
                        .as_ref()
                        .is_some_and(|version| !valid_text(version))
                {
                    continue;
                }
                let kind = if loader.name.starts_with("fabric-") {
                    "Fabric"
                } else if loader.name.starts_with("neoforge-") {
                    "NeoForge"
                } else if loader.name.starts_with("forge-") {
                    "Forge"
                } else if loader.name.starts_with("quilt-") {
                    "Quilt"
                } else {
                    "Unconfirmed"
                };
                (kind, loader.forge_version.unwrap_or_default())
            }
        };
        let directory = entry.path().canonicalize()?.display().to_string();
        profiles.push(ExternalInstallation {
            source: "CurseForge".into(),
            instance_id,
            name: profile.name,
            instance_directory: directory.clone(),
            game_directory: directory,
            minecraft_version: profile.game_version,
            loader: loader.into(),
            loader_version,
            java_override: String::new(),
            warnings: Vec::new(),
            can_import: false,
            can_launch: false,
        });
    }
    profiles.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(profiles)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture(root: &Path, name: &str) -> std::path::PathBuf {
        let directory = root.join(name);
        fs::create_dir_all(directory.join("mods")).unwrap();
        fs::write(directory.join("minecraftinstance.json"), serde_json::to_vec(&json!({
            "gameTypeID":432, "name":name, "gameVersion":"1.21.1", "isValid":true,
            "installPath":"/old/location/that/must/not/be/followed",
            "baseModLoader":{"name":"neoforge-21.1.231", "forgeVersion":"21.1.231", "minecraftVersion":"1.21.1"},
            "installedAddons":"x".repeat(1100000)
        })).unwrap()).unwrap();
        directory
    }

    #[test]
    fn recognizes_flat_profiles_and_large_metadata_without_inventing_prism_identity() {
        let temp = tempfile::tempdir().unwrap();
        let directory = fixture(temp.path(), "Existing pack");
        let before = fs::read(directory.join("minecraftinstance.json")).unwrap();
        let found = external_profiles(temp.path()).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "Existing pack");
        assert_eq!(found[0].source, "CurseForge");
        assert_eq!(found[0].minecraft_version, "1.21.1");
        assert_eq!(found[0].loader, "NeoForge");
        assert_eq!(Path::new(&found[0].game_directory), directory);
        assert!(!found[0].can_launch && !found[0].can_import);
        assert!(
            serde_json::to_value(&found[0])
                .unwrap()
                .get("gameId")
                .is_none()
        );
        assert!(!directory.join("instance.cfg").exists());
        assert_eq!(
            fs::read(directory.join("minecraftinstance.json")).unwrap(),
            before
        );
    }

    #[test]
    fn rejects_links_wrong_games_malformed_and_oversized_profiles_and_keeps_native_separate() {
        let temp = tempfile::tempdir().unwrap();
        let native = fixture(temp.path(), "Native");
        fs::write(native.join("instance.cfg"), "[General]\nname=Native").unwrap();
        let outside = tempfile::tempdir().unwrap();
        let linked = fixture(outside.path(), "Linked");
        std::os::unix::fs::symlink(&linked, temp.path().join("linked-directory")).unwrap();
        let linked_file = fixture(temp.path(), "Linked file");
        fs::remove_file(linked_file.join("minecraftinstance.json")).unwrap();
        std::os::unix::fs::symlink(
            linked.join("minecraftinstance.json"),
            linked_file.join("minecraftinstance.json"),
        )
        .unwrap();
        for (name, contents) in [
            ("Broken", b"not json".to_vec()),
            ("Wrong game", br#"{"gameTypeID":1,"name":"Other","gameVersion":"1"}"#.to_vec()),
            ("Conflicting version", br#"{"gameTypeID":432,"name":"Pack","gameVersion":"1.20.1","baseModLoader":{"name":"fabric-1","minecraftVersion":"1.21.1"}}"#.to_vec()),
        ] {
            let directory = fixture(temp.path(), name);
            fs::write(directory.join("minecraftinstance.json"), contents).unwrap();
        }
        let oversized = fixture(temp.path(), "Oversized");
        fs::File::create(oversized.join("minecraftinstance.json"))
            .unwrap()
            .set_len(PROFILE_LIMIT + 1)
            .unwrap();
        assert!(external_profiles(temp.path()).unwrap().is_empty());
        assert!(
            external_profiles(&temp.path().join("absent"))
                .unwrap()
                .is_empty()
        );
    }
}
