//! The source-agnostic Minecraft Instance shared by discovery, workspaces and
//! session plans. Everything that differs by origin is answered here, so callers
//! never branch on a launcher name.
use crate::{game_id::GameId, integration::LaunchMode};
use anyhow::{Result, bail};
use serde::{Deserialize, Deserializer, Serialize, de::Error};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Loader {
    Fabric,
    Forge,
    NeoForge,
    Quilt,
}
impl Loader {
    /// Stable wire name, which `from_str` reads back.
    pub fn id(self) -> &'static str {
        match self {
            Self::Fabric => "fabric",
            Self::Forge => "forge",
            Self::NeoForge => "neoforge",
            Self::Quilt => "quilt",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Fabric => "Fabric",
            Self::Forge => "Forge",
            Self::NeoForge => "NeoForge",
            Self::Quilt => "Quilt",
        }
    }
}
impl std::str::FromStr for Loader {
    type Err = anyhow::Error;
    /// Accepts the id in any case.
    fn from_str(value: &str) -> Result<Self> {
        match value.to_ascii_lowercase().as_str() {
            "fabric" => Ok(Self::Fabric),
            "forge" => Ok(Self::Forge),
            "neoforge" => Ok(Self::NeoForge),
            "quilt" => Ok(Self::Quilt),
            _ => bail!("Unknown mod loader {value}"),
        }
    }
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ModLoader {
    pub kind: Loader,
    pub version: String,
}

/// Who owns an instance's metadata and files.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Origin {
    Native,
    Prism,
    CurseForge,
}

/// What LGMod supports for an origin. A supported launch backend can still be
/// unavailable at runtime, for example when Prism is not installed.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    /// Name, versions and loader belong to LGMod. External metadata is read-only.
    pub can_edit_metadata: bool,
    pub can_launch_direct: bool,
    pub can_launch_prism: bool,
    /// Can be copied or moved into a native instance.
    pub can_adopt: bool,
}

impl Origin {
    /// `None` when the identity does not belong to Minecraft.
    pub fn of(id: &GameId) -> Option<Self> {
        match id.platform() {
            "minecraft" => Some(Self::Native),
            "prism" => Some(Self::Prism),
            "curseforge" => Some(Self::CurseForge),
            _ => None,
        }
    }
    /// Stable wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Prism => "prism",
            Self::CurseForge => "curseforge",
        }
    }
    /// The application that owns the instance's files, as shown to users.
    pub fn owner(self) -> &'static str {
        match self {
            Self::Native => "LGMod",
            Self::Prism => "Prism",
            Self::CurseForge => "CurseForge",
        }
    }
    pub fn capabilities(self) -> Capabilities {
        let native = self == Self::Native;
        Capabilities {
            can_edit_metadata: native,
            can_launch_direct: true,
            can_launch_prism: self == Self::Prism,
            can_adopt: !native,
        }
    }
    /// The preferred launch backend. Prism is only a fallback: for instances the
    /// direct backend does not support, or when the user chooses it.
    pub fn launch_mode(self) -> LaunchMode {
        let capabilities = self.capabilities();
        if capabilities.can_launch_direct {
            LaunchMode::MinecraftDirect
        } else if capabilities.can_launch_prism {
            LaunchMode::Prism
        } else {
            LaunchMode::Unavailable
        }
    }
}

/// Serialized inside frozen session plans. The origin is derived from the
/// identity, so plans written before other origins existed still load.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MinecraftInstance {
    #[serde(deserialize_with = "minecraft_identity")]
    pub game_id: GameId,
    /// Folder name, never the display name or UUID.
    pub instance_id: String,
    pub name: String,
    pub uuid: Option<String>,
    pub instance_directory: PathBuf,
    pub game_directory: Option<PathBuf>,
    pub minecraft_version: String,
    pub loader: Option<ModLoader>,
    /// Only a manual override recorded by the owner of the metadata.
    pub java_override: Option<PathBuf>,
    /// Last recorded Minecraft start, in Unix seconds; zero means unknown.
    #[serde(default)]
    pub last_played: u64,
    /// The metadata names a component LGMod does not know, so without a loader
    /// this is not confirmed to be vanilla. The warnings say which.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unclassified: bool,
    pub warnings: Vec<String>,
}

fn minecraft_identity<'de, D: Deserializer<'de>>(deserializer: D) -> Result<GameId, D::Error> {
    let id = GameId::deserialize(deserializer)?;
    if Origin::of(&id).is_none() {
        return Err(D::Error::custom(format!(
            "{id} is not a Minecraft identity"
        )));
    }
    Ok(id)
}

pub(crate) fn unclassified_warning(component: &str) -> String {
    format!("Unclassified component {component}; modding support is not established")
}

impl MinecraftInstance {
    /// Panics if constructed with a non-Minecraft identity.
    pub fn origin(&self) -> Origin {
        Origin::of(&self.game_id).expect("Minecraft Instance has a Minecraft identity")
    }
    pub fn capabilities(&self) -> Capabilities {
        self.origin().capabilities()
    }
    /// Custom components are never presented as a vanilla installation.
    pub fn loader_label(&self) -> &'static str {
        match &self.loader {
            Some(loader) => loader.kind.label(),
            None if self.unclassified => "Unconfirmed",
            None => "Vanilla",
        }
    }
    /// The loader's id, "vanilla", or empty when it is not confirmed.
    pub fn loader_id(&self) -> &'static str {
        match &self.loader {
            Some(loader) => loader.kind.id(),
            None if self.unclassified => "",
            None => "vanilla",
        }
    }
    /// Reads the owner's metadata again, without changing it.
    pub fn reread(&self) -> Result<Self> {
        match self.origin() {
            Origin::Prism => {
                crate::prism::read_instance(&self.instance_directory, &self.instance_id)
            }
            Origin::CurseForge => crate::minecraft_discovery::read_instance(
                &self.instance_directory,
                &self.instance_id,
            ),
            Origin::Native => {
                crate::minecraft_native::read_instance(&self.instance_directory, &self.instance_id)
            }
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DiscoveryIssue {
    pub instance_id: String,
    pub detail: String,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Discovery {
    pub instances_directory: PathBuf,
    pub instances: Vec<MinecraftInstance>,
    pub issues: Vec<DiscoveryIssue>,
}

/// Every external instance directly inside one folder, whichever launcher owns
/// it. Read-only.
pub fn discover_external(instances_directory: &Path) -> Result<Discovery> {
    let mut discovery = crate::prism::discover(instances_directory)?;
    let curseforge = crate::minecraft_discovery::discover(&discovery.instances_directory)?;
    // Prism reports each folder without its metadata; a recognized CurseForge
    // folder needs no review.
    discovery.issues.retain(|issue| {
        !curseforge
            .iter()
            .any(|i| i.instance_id == issue.instance_id)
    });
    discovery.instances.extend(curseforge);
    Ok(discovery)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write_prism(root: &Path, id: &str) {
        let directory = root.join(id);
        fs::create_dir_all(directory.join("minecraft")).unwrap();
        fs::write(directory.join("instance.cfg"), "[General]\nname=Pack\n").unwrap();
        fs::write(
            directory.join("mmc-pack.json"),
            br#"{"formatVersion":1,"components":[{"uid":"net.minecraft","version":"1.21.1"}]}"#,
        )
        .unwrap();
    }
    fn write_curseforge(root: &Path, id: &str) {
        let directory = root.join(id);
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join("minecraftinstance.json"), br#"{"gameTypeID":432,"name":"Pack","gameVersion":"1.20.1","baseModLoader":{"name":"forge-47.4.0","forgeVersion":"47.4.0","minecraftVersion":"1.20.1"}}"#).unwrap();
    }

    #[test]
    fn origins_state_what_lgmod_may_do_with_an_instance() {
        for (id, origin, [edit, direct, prism, adopt], mode) in [
            (
                "minecraft:pack",
                Origin::Native,
                [true, true, false, false],
                LaunchMode::MinecraftDirect,
            ),
            (
                "prism:pack",
                Origin::Prism,
                [false, true, true, true],
                LaunchMode::MinecraftDirect,
            ),
            (
                "curseforge:pack",
                Origin::CurseForge,
                [false, true, false, true],
                LaunchMode::MinecraftDirect,
            ),
        ] {
            assert_eq!(Origin::of(&id.parse().unwrap()), Some(origin));
            assert_eq!(
                origin.capabilities(),
                Capabilities {
                    can_edit_metadata: edit,
                    can_launch_direct: direct,
                    can_launch_prism: prism,
                    can_adopt: adopt,
                },
                "{id}"
            );
            assert_eq!(origin.launch_mode(), mode, "{id}");
        }
        assert_eq!(Origin::of(&"steam:1091500".parse().unwrap()), None);
    }

    #[test]
    fn one_folder_can_hold_prism_and_curseforge_instances() {
        let temp = tempfile::tempdir().unwrap();
        write_prism(temp.path(), "a");
        write_curseforge(temp.path(), "b");
        fs::create_dir(temp.path().join("broken")).unwrap();
        // A safe path name, but not a representable identity.
        write_curseforge(temp.path(), "-option");
        let found = discover_external(temp.path()).unwrap();
        assert_eq!(
            found
                .instances
                .iter()
                .map(|i| (i.game_id.as_str(), i.loader_label()))
                .collect::<Vec<_>>(),
            [("prism:a", "Vanilla"), ("curseforge:b", "Forge")]
        );
        assert_eq!(
            found
                .issues
                .iter()
                .map(|i| i.instance_id.as_str())
                .collect::<Vec<_>>(),
            ["-option", "broken"]
        );
        for instance in &found.instances {
            assert_eq!(instance.reread().unwrap().game_id, instance.game_id);
        }
        fs::write(temp.path().join("b/minecraftinstance.json"), "{}").unwrap();
        assert!(found.instances[1].reread().is_err());
    }

    #[test]
    fn serialized_instances_keep_the_prism_plan_format_and_reject_other_games() {
        let temp = tempfile::tempdir().unwrap();
        write_prism(temp.path(), "a");
        let instance = discover_external(temp.path()).unwrap().instances.remove(0);
        let mut value = serde_json::to_value(&instance).unwrap();
        assert_eq!(
            value.as_object().unwrap().keys().collect::<Vec<_>>(),
            [
                "game_directory",
                "game_id",
                "instance_directory",
                "instance_id",
                "java_override",
                "last_played",
                "loader",
                "minecraft_version",
                "name",
                "uuid",
                "warnings"
            ]
        );
        value["game_id"] = "steam:1091500".into();
        assert!(serde_json::from_value::<MinecraftInstance>(value).is_err());
    }
}
