//! Canonical multi-game identities. Bare Steam IDs are accepted only through
//! explicit discovery/migration and immutable legacy-manifest conversions.
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::{fmt, str::FromStr};

pub const CYBERPUNK_GAME_ID: &str = "steam:1091500";

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct GameId(String);

impl GameId {
    pub fn steam(app_id: u64) -> Result<Self> {
        if app_id == 0 {
            bail!("Steam app ID must be positive");
        }
        Ok(Self(format!("steam:{app_id}")))
    }
    /// An LGMod-native Minecraft Instance.
    pub fn minecraft(id: &str) -> Result<Self> {
        Self::instance("minecraft", id)
    }
    /// An external Prism Launcher instance folder.
    pub fn prism(folder: &str) -> Result<Self> {
        Self::instance("prism", folder)
    }
    /// An external CurseForge instance folder.
    pub fn curseforge(folder: &str) -> Result<Self> {
        Self::instance("curseforge", folder)
    }
    /// Local instance IDs are joined to a data root and passed to launchers.
    fn instance(platform: &str, id: &str) -> Result<Self> {
        if id.is_empty()
            || id.len() > 200
            || matches!(id, "." | "..")
            || id.starts_with('-')
            || id
                .chars()
                .any(|c| c.is_control() || matches!(c, '/' | '\\' | ':'))
        {
            bail!("Minecraft instance ID must be a safe, nonempty folder name");
        }
        Ok(Self(format!("{platform}:{id}")))
    }
    pub fn from_legacy_steam(app_id: &str) -> Result<Self> {
        format!("steam:{app_id}").parse()
    }
    /// Only for pre-namespace, immutable persisted manifests. New registry and
    /// RPC input must use FromStr, which deliberately rejects bare Steam IDs.
    pub fn from_frozen_manifest(value: &str) -> Result<Self> {
        if value.bytes().all(|byte| byte.is_ascii_digit()) {
            Self::from_legacy_steam(value)
        } else {
            value.parse()
        }
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
    pub fn local_id(&self) -> &str {
        self.0.split_once(':').unwrap().1
    }
    pub fn platform(&self) -> &str {
        self.0.split_once(':').unwrap().0
    }
}
impl fmt::Display for GameId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
impl FromStr for GameId {
    type Err = anyhow::Error;
    fn from_str(value: &str) -> Result<Self> {
        let Some((platform, local)) = value.split_once(':') else {
            bail!("Game identity requires an explicit platform");
        };
        match platform {
            "steam" => {
                let parsed = local.parse::<u64>()?;
                if parsed.to_string() != local {
                    bail!("Noncanonical Steam identity");
                }
                Self::steam(parsed)
            }
            "minecraft" => Self::minecraft(local),
            "prism" => Self::prism(local),
            "curseforge" => Self::curseforge(local),
            _ => bail!("Unsupported game identity platform"),
        }
    }
}
impl TryFrom<String> for GameId {
    type Error = anyhow::Error;
    fn try_from(value: String) -> Result<Self> {
        value.parse()
    }
}
impl From<GameId> for String {
    fn from(value: GameId) -> String {
        value.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_namespaces_round_trip_without_aliasing_steam_or_prism() {
        for value in [
            "steam:1091500",
            "prism:1091500",
            "prism:26.3(1)",
            "prism:My pack 日本語",
            "minecraft:1091500",
            "minecraft:my-pack",
            "curseforge:1091500",
            "curseforge:All the Mods 10 (1)",
        ] {
            let id: GameId = value.parse().unwrap();
            assert_eq!(id.to_string(), value);
            assert_eq!(
                serde_json::from_str::<GameId>(&serde_json::to_string(&id).unwrap()).unwrap(),
                id
            );
        }
        let same_local_id = [
            GameId::steam(1091500).unwrap(),
            GameId::minecraft("1091500").unwrap(),
            GameId::prism("1091500").unwrap(),
            GameId::curseforge("1091500").unwrap(),
        ];
        assert_eq!(
            same_local_id.each_ref().map(GameId::platform),
            ["steam", "minecraft", "prism", "curseforge"]
        );
        assert!(same_local_id.iter().all(|id| id.local_id() == "1091500"));
        assert_eq!(
            GameId::from_legacy_steam("1091500").unwrap().as_str(),
            "steam:1091500"
        );
    }
    #[test]
    fn unsafe_and_ambiguous_identities_are_rejected() {
        let mut rejected = [
            "1091500",
            "steam:0",
            "steam:01091500",
            "steam:-1",
            "steam:18446744073709551616",
            "unknown:1",
            "Minecraft:pack",
            "PRISM:pack",
            " minecraft:pack",
        ]
        .map(str::to_owned)
        .to_vec();
        for platform in ["minecraft", "prism", "curseforge"] {
            for local in [
                "",
                ".",
                "..",
                "../escape",
                "/absolute",
                "a/b",
                "a\\b",
                "-help",
                "a:b",
                "prism:a",
                "a\nb",
                "a\0b",
                "a\u{85}b",
                &"界".repeat(67),
            ] {
                rejected.push(format!("{platform}:{local}"));
            }
        }
        for value in rejected {
            assert!(value.parse::<GameId>().is_err(), "{value:?}");
            assert!(
                serde_json::from_str::<GameId>(&serde_json::to_string(&value).unwrap()).is_err()
            );
        }
    }
}
