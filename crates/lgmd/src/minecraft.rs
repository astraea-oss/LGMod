//! Read-only RPC adapter. Discovery never registers a numeric Steam game or
//! touches the mod registry, sessions, launcher accounts or game contents.
use anyhow::Result;
use lgm_core::prism::{self, Loader};
use lgm_proto::daemon::{ListPrismInstancesReply, PrismDiscoveryIssue, PrismInstance};
use std::path::PathBuf;

pub fn discover(directory: &str) -> Result<ListPrismInstancesReply> {
    let directory = if directory.is_empty() {
        prism::default_instances_directory()?
    } else {
        PathBuf::from(directory)
    };
    let discovery = prism::discover(&directory)?;
    Ok(ListPrismInstancesReply {
        instances_directory: discovery.instances_directory.display().to_string(),
        instances: discovery.instances.into_iter().map(summary).collect(),
        issues: discovery
            .issues
            .into_iter()
            .map(|issue| PrismDiscoveryIssue {
                instance_id: issue.instance_id,
                detail: issue.detail,
            })
            .collect(),
    })
}

fn summary(instance: prism::PrismInstance) -> PrismInstance {
    let ready = instance.game_directory.is_some() && instance.warnings.is_empty();
    let unclassified = instance
        .warnings
        .iter()
        .any(|warning| warning.starts_with("Unclassified component"));
    let (loader, loader_version) = instance
        .loader
        .map(|loader| {
            (
                match loader.kind {
                    Loader::Fabric => "Fabric",
                    Loader::Forge => "Forge",
                    Loader::NeoForge => "NeoForge",
                    Loader::Quilt => "Quilt",
                }
                .to_owned(),
                loader.version,
            )
        })
        .unwrap_or_else(|| {
            (
                if unclassified {
                    "Unconfirmed"
                } else {
                    "Vanilla"
                }
                .into(),
                String::new(),
            )
        });
    PrismInstance {
        game_id: instance.game_id.to_string(),
        instance_id: instance.instance_id,
        name: instance.name,
        instance_directory: instance.instance_directory.display().to_string(),
        game_directory: instance
            .game_directory
            .map(|path| path.display().to_string())
            .unwrap_or_default(),
        minecraft_version: instance.minecraft_version,
        loader,
        loader_version,
        java_override: instance
            .java_override
            .map(|path| path.display().to_string())
            .unwrap_or_default(),
        warnings: instance.warnings,
        last_played: instance.last_played,
        // These refer to the dedicated instance workspace RPC, never Steam's
        // generic import/launch endpoints. Runtime prerequisites are rechecked.
        can_import: ready,
        can_launch: ready && super::minecraft_workspace::prism_executable().is_ok(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rpc_discovery_preserves_instance_identity_and_does_not_change_content() {
        let root = tempfile::tempdir().unwrap();
        let before_cfg = b"[General]\nname=Identical display name\nInstanceType=OneSix\nlastLaunchTime=1792535226572\n";
        let before_pack = br#"{"formatVersion":1,"components":[{"uid":"net.minecraft","version":"26.3"},{"uid":"net.fabricmc.fabric-loader","version":"0.19.5"}]}"#;
        for id in ["1091500", "other"] {
            let instance = root.path().join(id);
            std::fs::create_dir_all(instance.join("minecraft/saves/private-world")).unwrap();
            std::fs::write(instance.join("instance.cfg"), before_cfg).unwrap();
            std::fs::write(instance.join("mmc-pack.json"), before_pack).unwrap();
            std::fs::write(
                instance.join("minecraft/saves/private-world/level.dat"),
                b"world",
            )
            .unwrap();
        }
        let malformed = root.path().join("broken");
        std::fs::create_dir(&malformed).unwrap();
        let result = discover(root.path().to_str().unwrap()).unwrap();
        assert_eq!(result.instances.len(), 2);
        assert_eq!(result.issues.len(), 1);
        assert_eq!(result.instances[0].game_id, "prism:1091500");
        assert_eq!(result.instances[1].game_id, "prism:other");
        for instance in result.instances {
            assert!(instance.can_import);
            assert_eq!(instance.loader, "Fabric");
            assert_eq!(instance.minecraft_version, "26.3");
            assert_eq!(instance.last_played, 1_792_535_226);
            let path = PathBuf::from(instance.instance_directory);
            assert_eq!(
                std::fs::read(path.join("instance.cfg")).unwrap(),
                before_cfg
            );
            assert_eq!(
                std::fs::read(path.join("mmc-pack.json")).unwrap(),
                before_pack
            );
            assert_eq!(
                std::fs::read(path.join("minecraft/saves/private-world/level.dat")).unwrap(),
                b"world"
            );
            assert!(!path.join("mods").exists());
        }
    }

    #[test]
    fn missing_root_is_empty_and_relative_root_is_rejected() {
        let root = tempfile::tempdir().unwrap();
        let missing = root.path().join("not-installed");
        assert!(
            discover(missing.to_str().unwrap())
                .unwrap()
                .instances
                .is_empty()
        );
        assert!(!missing.exists());
        assert!(discover("relative/instances").is_err());
    }

    #[test]
    fn custom_components_are_not_mislabeled_as_vanilla() {
        let root = tempfile::tempdir().unwrap();
        let instance = root.path().join("custom");
        std::fs::create_dir_all(instance.join("minecraft")).unwrap();
        std::fs::write(
            instance.join("instance.cfg"),
            "[General]\nname=Custom instance\n",
        )
        .unwrap();
        std::fs::write(instance.join("mmc-pack.json"), r#"{"formatVersion":1,"components":[{"uid":"net.minecraft","version":"26.3"},{"uid":"org.example.custom-loader","version":"1"}]}"#).unwrap();
        let reply = discover(root.path().to_str().unwrap()).unwrap();
        assert_eq!(reply.instances[0].loader, "Unconfirmed");
        assert!(!reply.instances[0].warnings.is_empty());
        assert!(!reply.instances[0].can_import && !reply.instances[0].can_launch);
    }
}
