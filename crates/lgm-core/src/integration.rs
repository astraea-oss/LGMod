//! Game rules and capabilities, separate from the projection worker. Unknown
//! games and Minecraft instances never inherit Cyberpunk behaviour.
use crate::{
    game_id::{CYBERPUNK_GAME_ID, GameId},
    minecraft_instance::Origin,
    policy::WritePolicy,
    projection::ProjectionGeneration,
    steam,
};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaunchMode {
    Steam,
    /// External launcher fallback for Prism instances.
    Prism,
    /// LGMod runs Java itself, without another launcher.
    MinecraftDirect,
    Unavailable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Capability {
    ReadRegistry,
    Import,
    ManageMods,
    Prepare,
    Activate,
    Launch,
    Settings,
    Conflicts,
    Nexus,
    LoadOrder,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    pub import: bool,
    pub manage_mods: bool,
    pub prepare: bool,
    pub activate: bool,
    pub launch: bool,
    pub settings: bool,
    pub conflicts: bool,
    pub nexus: bool,
    pub load_order: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GameRoots {
    pub game: PathBuf,
    pub payloads: Vec<PathBuf>,
    /// These remain game-owned; never a captured payload projection root.
    pub game_state: Vec<PathBuf>,
}

/// The daemon invokes these hooks only after requiring the relevant capability.
/// Generic Steam endpoints deliberately deny Minecraft. Minecraft management and
/// external-launcher sessions use the isolated instance workspace contract.
pub trait GameIntegration {
    fn game_id(&self) -> &GameId;
    fn family(&self) -> &'static str;
    fn capabilities(&self) -> Capabilities;
    fn launch_mode(&self) -> LaunchMode;
    fn nexus_domain(&self) -> Option<&'static str>;
    fn roots(&self, game_root: &Path) -> Result<GameRoots>;
    fn mount_root(&self, game_root: &Path, destinations: &[&str]) -> Result<PathBuf>;
    fn preview_archive(&self, path: &Path) -> Result<crate::archive::ArchivePreview>;
    fn executable_path(&self) -> Result<&'static str>;
    fn discover_steam(&self) -> Result<Option<steam::GameInstallation>>;
    fn executable(&self) -> Result<&'static str>;
    fn launch_arguments(&self) -> Result<Vec<String>>;
    fn write_policy(&self, generation: &ProjectionGeneration, prefix: &Path)
    -> Result<WritePolicy>;
    fn load_order(&self, generation: &ProjectionGeneration) -> Result<Vec<String>>;
    fn require(&self, capability: Capability) -> Result<()>;
}

#[derive(Clone, Debug)]
pub struct Integration {
    id: GameId,
}
impl Integration {
    pub fn for_id(id: GameId) -> Self {
        Self { id }
    }
    pub fn parse(value: &str) -> Result<Self> {
        Ok(Self::for_id(value.parse()?))
    }
    pub fn cyberpunk() -> Self {
        Self::parse(CYBERPUNK_GAME_ID).expect("constant identity")
    }
    fn is_cyberpunk(&self) -> bool {
        self.id.as_str() == CYBERPUNK_GAME_ID
    }
    fn origin(&self) -> Option<Origin> {
        Origin::of(&self.id)
    }
    fn check_generation(&self, generation: &ProjectionGeneration) -> Result<()> {
        if GameId::from_frozen_manifest(&generation.game_app_id)? != self.id {
            bail!("generation belongs to another game");
        }
        Ok(())
    }
}
impl GameIntegration for Integration {
    fn game_id(&self) -> &GameId {
        &self.id
    }
    fn family(&self) -> &'static str {
        if self.is_cyberpunk() {
            "cyberpunk2077"
        } else if self.origin().is_some() {
            "minecraft"
        } else {
            "unsupported"
        }
    }
    fn capabilities(&self) -> Capabilities {
        if self.is_cyberpunk() {
            Capabilities {
                import: true,
                manage_mods: true,
                prepare: true,
                activate: true,
                launch: true,
                settings: true,
                conflicts: true,
                nexus: true,
                load_order: true,
            }
        } else {
            Capabilities::default()
        }
    }
    fn launch_mode(&self) -> LaunchMode {
        if self.is_cyberpunk() {
            LaunchMode::Steam
        } else {
            self.origin()
                .map_or(LaunchMode::Unavailable, Origin::launch_mode)
        }
    }
    fn nexus_domain(&self) -> Option<&'static str> {
        self.is_cyberpunk().then_some("cyberpunk2077")
    }
    fn require(&self, capability: Capability) -> Result<()> {
        let caps = self.capabilities();
        let allowed = match capability {
            Capability::ReadRegistry => true,
            Capability::Import => caps.import,
            Capability::ManageMods => caps.manage_mods,
            Capability::Prepare => caps.prepare,
            Capability::Activate => caps.activate,
            Capability::Launch => caps.launch,
            Capability::Settings => caps.settings,
            Capability::Conflicts => caps.conflicts,
            Capability::Nexus => caps.nexus,
            Capability::LoadOrder => caps.load_order,
        };
        if !allowed {
            bail!("{:?} is not implemented for {}", capability, self.id);
        }
        Ok(())
    }
    fn roots(&self, game_root: &Path) -> Result<GameRoots> {
        if !game_root.is_absolute() {
            bail!("game root must be absolute");
        }
        if self.is_cyberpunk() {
            Ok(GameRoots {
                game: game_root.into(),
                payloads: ["archive/pc/mod", "bin/x64/plugins", "red4ext", "r6", "mods"]
                    .map(|path| game_root.join(path))
                    .into(),
                game_state: vec![],
            })
        } else if self.origin().is_some() {
            Ok(GameRoots {
                game: game_root.into(),
                payloads: ["mods", "resourcepacks", "shaderpacks"]
                    .map(|path| game_root.join(path))
                    .into(),
                game_state: ["saves", "config", "logs", "crash-reports", "options.txt"]
                    .map(|path| game_root.join(path))
                    .into(),
            })
        } else {
            bail!("root layout is not implemented for {}", self.id);
        }
    }
    fn discover_steam(&self) -> Result<Option<steam::GameInstallation>> {
        self.require(Capability::Prepare)?;
        steam::discover_cyberpunk()
    }
    fn mount_root(&self, game_root: &Path, destinations: &[&str]) -> Result<PathBuf> {
        self.require(Capability::Activate)?;
        let game_root = self.roots(game_root)?.game.canonicalize()?;
        let mut roots = Vec::new();
        for destination in destinations {
            crate::projection::validate_destination(destination)?;
            let mut parent = Path::new(destination).parent().unwrap_or(Path::new(""));
            loop {
                let candidate = game_root.join(parent);
                if candidate.is_dir() {
                    let candidate = candidate.canonicalize()?;
                    if !candidate.starts_with(&game_root) {
                        bail!("mount root escapes the game installation");
                    }
                    roots.push(candidate);
                    break;
                }
                parent = parent.parent().unwrap_or(Path::new(""));
            }
        }
        let mut selected = roots.first().cloned().unwrap_or_else(|| game_root.clone());
        while roots.iter().any(|root| !root.starts_with(&selected)) {
            selected = selected
                .parent()
                .ok_or_else(|| anyhow::anyhow!("mount root escaped the game installation"))?
                .to_path_buf();
            if !selected.starts_with(&game_root) {
                bail!("mount root escaped the game installation");
            }
        }
        Ok(selected)
    }
    fn preview_archive(&self, path: &Path) -> Result<crate::archive::ArchivePreview> {
        self.require(Capability::Import)?;
        crate::archive::preview_archive(path)
    }
    fn executable_path(&self) -> Result<&'static str> {
        self.require(Capability::Launch)?;
        Ok("bin/x64/Cyberpunk2077.exe")
    }
    fn executable(&self) -> Result<&'static str> {
        self.require(Capability::Launch)?;
        Ok("Cyberpunk2077.exe")
    }
    fn launch_arguments(&self) -> Result<Vec<String>> {
        self.require(Capability::Launch)?;
        Ok(vec![
            "-applaunch".into(),
            self.id.local_id().into(),
            "--launcher-skip".into(),
        ])
    }
    fn write_policy(
        &self,
        generation: &ProjectionGeneration,
        prefix: &Path,
    ) -> Result<WritePolicy> {
        self.require(Capability::Activate)?;
        self.check_generation(generation)?;
        Ok(WritePolicy::cp77(generation, prefix))
    }
    fn load_order(&self, generation: &ProjectionGeneration) -> Result<Vec<String>> {
        self.require(Capability::LoadOrder)?;
        self.check_generation(generation)?;
        crate::redmod::order(generation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn frozen_steam_policy_is_preserved_and_cannot_cross_game_ownership() {
        let mut generation = ProjectionGeneration {
            version: 1,
            id: "frozen".into(),
            game_app_id: "1091500".into(),
            game_build_id: "42".into(),
            base_root: "/fixture".into(),
            baseline_id: "baseline".into(),
            baseline_identity_sha256: "a".repeat(64),
            entries: vec![],
            redmod_order: vec![],
        };
        let cp = Integration::cyberpunk();
        let prefix = Path::new("bin/x64");
        assert_eq!(
            serde_json::to_value(cp.write_policy(&generation, prefix).unwrap()).unwrap(),
            serde_json::to_value(WritePolicy::cp77(&generation, prefix)).unwrap()
        );
        assert!(cp.load_order(&generation).unwrap().is_empty());
        generation.game_app_id = "prism:1091500".into();
        assert!(cp.write_policy(&generation, prefix).is_err());
        assert!(cp.load_order(&generation).is_err());
        let prism = Integration::parse("prism:1091500").unwrap();
        assert!(prism.write_policy(&generation, prefix).is_err());
        assert!(
            prism
                .preview_archive(Path::new("/nonexistent.zip"))
                .unwrap_err()
                .to_string()
                .contains("not implemented")
        );
    }

    #[test]
    fn mount_layout_preserves_cp77_and_refuses_escapes_or_unsupported_games() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join("bin/x64")).unwrap();
        std::fs::create_dir_all(root.join("r6")).unwrap();
        let cp = Integration::cyberpunk();
        assert_eq!(
            cp.mount_root(&root, &["bin/x64/plugins/a.ini"]).unwrap(),
            root.join("bin/x64")
        );
        assert_eq!(
            cp.mount_root(&root, &["bin/x64/a.dll", "r6/a.ini"])
                .unwrap(),
            root
        );
        assert!(cp.mount_root(&root, &["../escape/a.ini"]).is_err());
        std::os::unix::fs::symlink("/tmp", root.join("outside")).unwrap();
        assert!(cp.mount_root(&root, &["outside/a.ini"]).is_err());
        assert!(
            Integration::parse("prism:pack")
                .unwrap()
                .mount_root(&root, &[])
                .is_err()
        );
    }

    #[test]
    fn numeric_prism_folder_cannot_inherit_steam_capabilities() {
        let cp = Integration::cyberpunk();
        let prism = Integration::parse("prism:1091500").unwrap();
        assert_ne!(cp.game_id(), prism.game_id());
        assert_eq!(
            cp.launch_arguments().unwrap(),
            ["-applaunch", "1091500", "--launcher-skip"]
        );
        assert_eq!(cp.nexus_domain(), Some("cyberpunk2077"));
        assert_eq!(prism.launch_mode(), LaunchMode::MinecraftDirect);
        for (id, mode) in [
            ("minecraft:pack", LaunchMode::MinecraftDirect),
            ("curseforge:pack", LaunchMode::MinecraftDirect),
            ("steam:1086940", LaunchMode::Unavailable),
        ] {
            assert_eq!(Integration::parse(id).unwrap().launch_mode(), mode, "{id}");
        }
        for id in [
            "minecraft:1091500",
            "prism:1091500",
            "prism:other",
            "curseforge:1091500",
            "steam:1086940",
        ] {
            let integration = Integration::parse(id).unwrap();
            for cap in [
                Capability::Import,
                Capability::ManageMods,
                Capability::Prepare,
                Capability::Activate,
                Capability::Launch,
                Capability::Settings,
                Capability::Conflicts,
                Capability::Nexus,
                Capability::LoadOrder,
            ] {
                assert!(integration.require(cap).is_err(), "{id} {cap:?}");
            }
            assert!(integration.executable().is_err());
            assert!(integration.launch_arguments().is_err());
            assert!(integration.discover_steam().is_err());
            assert!(integration.nexus_domain().is_none());
        }
        assert!(Integration::parse("1091500").is_err());
    }
    #[test]
    fn minecraft_state_is_not_a_payload_root() {
        for id in ["minecraft:pack", "prism:pack", "curseforge:pack"] {
            let integration = Integration::parse(id).unwrap();
            assert_eq!(integration.family(), "minecraft");
            let roots = integration
                .roots(Path::new("/instances/pack/minecraft"))
                .unwrap();
            for state in &roots.game_state {
                assert!(
                    !roots
                        .payloads
                        .iter()
                        .any(|payload| state.starts_with(payload))
                );
            }
            assert!(roots.game_state.contains(&roots.game.join("saves")));
        }
    }
}
