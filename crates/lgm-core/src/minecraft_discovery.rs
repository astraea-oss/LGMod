//! Read-only discovery of external CurseForge instances. They have their own
//! identities and never enter Prism's launch path.
use crate::{
    game_id::GameId,
    minecraft_instance::{Loader, MinecraftInstance, ModLoader, unclassified_warning},
};
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::{fs, io::Read, os::unix::fs::OpenOptionsExt, path::Path};

const PROFILE_LIMIT: u64 = 8 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Profile {
    #[serde(rename = "gameTypeID")]
    game_type_id: u32,
    name: String,
    game_version: String,
    is_valid: Option<bool>,
    base_mod_loader: Option<DeclaredLoader>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeclaredLoader {
    name: String,
    forge_version: Option<String>,
    minecraft_version: Option<String>,
}
fn valid_text(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
}

/// Reads one CurseForge instance folder. Prism's own metadata takes precedence
/// where both exist.
pub(crate) fn read_instance(directory: &Path, instance_id: &str) -> Result<MinecraftInstance> {
    let game_id = GameId::curseforge(instance_id)?;
    if !directory.symlink_metadata()?.is_dir() {
        bail!("CurseForge instance is not a plain directory");
    }
    if directory.join("instance.cfg").exists() {
        bail!("Folder is managed by Prism");
    }
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(directory.join("minecraftinstance.json"))
        .context("open minecraftinstance.json")?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > PROFILE_LIMIT {
        bail!("CurseForge metadata must be a bounded regular file");
    }
    let mut bytes = Vec::new();
    file.take(PROFILE_LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > PROFILE_LIMIT {
        bail!("CurseForge metadata grew beyond its limit");
    }
    let profile: Profile = serde_json::from_slice(&bytes)?;
    if profile.game_type_id != 432
        || profile.is_valid == Some(false)
        || !valid_text(&profile.name)
        || !valid_text(&profile.game_version)
    {
        bail!("Not a valid CurseForge Minecraft instance");
    }
    let mut warnings = Vec::new();
    let mut loader = None;
    let mut unclassified = false;
    if let Some(declared) = profile.base_mod_loader {
        if !valid_text(&declared.name)
            || declared
                .minecraft_version
                .as_ref()
                .is_some_and(|version| version != &profile.game_version)
            || declared
                .forge_version
                .as_ref()
                .is_some_and(|version| !valid_text(version))
        {
            bail!("Invalid CurseForge mod loader");
        }
        let recognized = [
            ("fabric-", Loader::Fabric),
            ("neoforge-", Loader::NeoForge),
            ("forge-", Loader::Forge),
            ("quilt-", Loader::Quilt),
        ]
        .into_iter()
        .find_map(|(prefix, kind)| Some((kind, declared.name.strip_prefix(prefix)?)));
        match recognized {
            Some((kind, version)) => {
                // Names look like fabric-0.16.0-1.21.1, forge-47.4.0 or
                // neoforge-1.20.1-47.1.84.
                let version = version
                    .strip_suffix(&format!("-{}", profile.game_version))
                    .unwrap_or(version);
                let version = version
                    .strip_prefix(&format!("{}-", profile.game_version))
                    .unwrap_or(version);
                // Its forgeVersion is not Fabric's or Quilt's own version.
                let version = declared
                    .forge_version
                    .filter(|_| matches!(kind, Loader::Forge | Loader::NeoForge))
                    .unwrap_or_else(|| version.into());
                loader = Some(ModLoader { kind, version })
            }
            None => {
                unclassified = true;
                warnings.push(unclassified_warning(&declared.name));
            }
        }
    }
    let directory = directory.canonicalize()?;
    Ok(MinecraftInstance {
        game_id,
        instance_id: instance_id.into(),
        name: profile.name,
        uuid: None,
        instance_directory: directory.clone(),
        // CurseForge keeps its metadata beside the game's own files.
        game_directory: Some(directory),
        minecraft_version: profile.game_version,
        loader,
        java_override: None,
        last_played: 0,
        unclassified,
        warnings,
    })
}

/// Skips every folder that is not a readable CurseForge instance.
pub fn discover(root: &Path) -> Result<Vec<MinecraftInstance>> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(error) => return Err(error.into()),
    };
    let entries = entries.take(4097).collect::<std::io::Result<Vec<_>>>()?;
    if entries.len() > 4096 {
        bail!("Too many Minecraft profile entries");
    }
    let mut instances = entries
        .iter()
        .filter(|entry| entry.file_name() != ".tmp")
        .filter_map(|entry| read_instance(&entry.path(), entry.file_name().to_str()?).ok())
        .collect::<Vec<_>>();
    instances.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(instances)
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
        let found = discover(temp.path()).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "Existing pack");
        assert_eq!(found[0].game_id.as_str(), "curseforge:Existing pack");
        assert_eq!(found[0].minecraft_version, "1.21.1");
        assert_eq!(
            found[0].loader,
            Some(ModLoader {
                kind: Loader::NeoForge,
                version: "21.1.231".into()
            })
        );
        assert_eq!(found[0].game_directory.as_ref(), Some(&directory));
        assert!(found[0].warnings.is_empty());
        assert!(!directory.join("instance.cfg").exists());
        assert_eq!(
            fs::read(directory.join("minecraftinstance.json")).unwrap(),
            before
        );
    }

    #[test]
    fn loaders_are_read_from_their_name_and_unknown_ones_need_review() {
        let temp = tempfile::tempdir().unwrap();
        let directory = fixture(temp.path(), "Custom");
        fs::write(
            directory.join("minecraftinstance.json"),
            br#"{"gameTypeID":432,"name":"Pack","gameVersion":"1.21.1","baseModLoader":{"name":"other-1"}}"#,
        )
        .unwrap();
        let found = discover(temp.path()).unwrap();
        assert_eq!(found[0].loader_label(), "Unconfirmed");
        assert_eq!(found[0].loader_id(), "");
        assert_eq!(found[0].warnings.len(), 1);
        fs::write(
            directory.join("minecraftinstance.json"),
            br#"{"gameTypeID":432,"name":"Pack","gameVersion":"1.21.1","baseModLoader":{"name":"fabric-0.16.0-1.21.1"}}"#,
        )
        .unwrap();
        assert_eq!(
            discover(temp.path()).unwrap()[0].loader,
            Some(ModLoader {
                kind: Loader::Fabric,
                version: "0.16.0".into()
            })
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
        assert!(discover(temp.path()).unwrap().is_empty());
        assert!(discover(&temp.path().join("absent")).unwrap().is_empty());
    }
}
