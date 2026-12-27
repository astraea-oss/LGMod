//! Finds Minecraft instances for RPCs. Discovery never registers a numeric
//! Steam game or touches the mod registry, sessions, launcher accounts or game
//! contents.
use crate::{database::Database, minecraft_loaders, minecraft_workspace};
use anyhow::{Context, Result, bail};
use lgm_core::{
    game_id::GameId,
    integration::LaunchMode,
    minecraft_instance::{self, Discovery, MinecraftInstance, Origin},
    minecraft_launcher_settings, minecraft_native,
    paths::AppPaths,
    prism,
};
use lgm_proto::daemon::{self as proto, ListMinecraftInstancesReply, ListPrismInstancesReply};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// An empty request selects the default folder.
fn instances_directory(requested: &str) -> Result<PathBuf> {
    if requested.is_empty() {
        prism::default_instances_directory()
    } else {
        Ok(PathBuf::from(requested))
    }
}

fn discover_native(paths: &AppPaths) -> Result<Discovery> {
    minecraft_native::discover(&minecraft_native::instances_directory(&paths.data_dir))
}

fn discover(directory: &str) -> Result<Discovery> {
    minecraft_instance::discover_external(&instances_directory(directory)?)
}

/// Finds one instance by identity. Workspace actions reach instances only here.
/// `directory` only matters for external instances.
pub fn resolve(paths: &AppPaths, game_id: &str, directory: &str) -> Result<MinecraftInstance> {
    let id: GameId = game_id.parse()?;
    let discovery = match Origin::of(&id) {
        None => bail!("Minecraft actions require a Minecraft instance identity"),
        Some(Origin::Native) => discover_native(paths)?,
        Some(Origin::Prism | Origin::CurseForge) => discover(directory)?,
    };
    discovery
        .instances
        .into_iter()
        .find(|instance| instance.game_id == id)
        .context("Instance is missing or its metadata needs review")
}

/// Who starts the game, when the user decided it.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Launcher {
    Direct,
    Prism,
}

/// A launch backend that is usable right now.
pub enum LaunchBackend {
    Prism {
        executable: PathBuf,
    },
    /// LGMod installs the game and starts Java itself.
    Direct,
}
impl LaunchBackend {
    pub fn mode(&self) -> LaunchMode {
        match self {
            Self::Prism { .. } => LaunchMode::Prism,
            Self::Direct => LaunchMode::MinecraftDirect,
        }
    }
}

/// What this computer and its user could start a game with.
#[derive(Clone, Debug, Default)]
pub struct Launchers {
    /// The account a launch uses by default, with verified ownership.
    signed_in: bool,
    prism: Option<PathBuf>,
}
impl Launchers {
    pub fn now(database: &Database) -> Result<Self> {
        Ok(Self {
            signed_in: database
                .minecraft_accounts()?
                .iter()
                .any(|account| account.active && account.ownership_verified_at.is_some()),
            prism: prism_executable(database),
        })
    }
    /// Until someone can sign in to LGMod, Prism and its account keep working.
    fn prefer_prism(&self, instance: &MinecraftInstance) -> bool {
        !self.signed_in
            && self.prism.is_some()
            && instance.capabilities().can_launch_prism
            && prism_can_find(instance)
    }
}
/// Prism only knows instances in this folder of its data.
pub fn prism_can_find(instance: &MinecraftInstance) -> bool {
    instance
        .instance_directory
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|name| name == "instances")
}

/// Without a choice, LGMod starts everything it can. It leaves the rest to
/// Prism where that is possible, and Prism's own instances while nobody is
/// signed in to LGMod.
pub fn launch_backend(
    instance: &MinecraftInstance,
    choice: Option<Launcher>,
    launchers: &Launchers,
) -> Result<LaunchBackend> {
    let prism = || -> Result<LaunchBackend> {
        if !instance.capabilities().can_launch_prism {
            bail!(
                "{} instances cannot be launched through Prism",
                instance.origin().owner()
            );
        }
        Ok(LaunchBackend::Prism {
            executable: launchers
                .prism
                .clone()
                .context("Native prismlauncher is not available on PATH")?,
        })
    };
    if choice == Some(Launcher::Prism) || choice.is_none() && launchers.prefer_prism(instance) {
        return prism();
    }
    match direct_problem(instance)? {
        None => Ok(LaunchBackend::Direct),
        Some(problem) if choice.is_none() => prism().map_err(|_| anyhow::anyhow!(problem)),
        Some(problem) => bail!(problem),
    }
}

/// Why `launch_backend` answered that, for the user to read before playing.
pub fn launcher_reason(
    instance: &MinecraftInstance,
    choice: Option<Launcher>,
    launchers: &Launchers,
    backend: &LaunchBackend,
) -> String {
    let sign_in = "Sign in to a Minecraft account in LGMod before playing";
    match (backend, choice) {
        (LaunchBackend::Prism { .. }, Some(_)) => "You chose Prism for this instance".into(),
        (LaunchBackend::Prism { .. }, None) => match direct_problem(instance) {
            Ok(Some(problem)) => problem,
            _ => "No Minecraft account is signed in to LGMod, so Prism starts its own instance"
                .into(),
        },
        (LaunchBackend::Direct, Some(_)) if launchers.signed_in => {
            "You chose LGMod for this instance".into()
        }
        (LaunchBackend::Direct, Some(_)) => {
            format!("You chose LGMod for this instance. {sign_in}")
        }
        (LaunchBackend::Direct, None) if launchers.signed_in => {
            "LGMod starts it with your Minecraft account".into()
        }
        (LaunchBackend::Direct, None) => sign_in.into(),
    }
}

fn direct_problem(instance: &MinecraftInstance) -> Result<Option<String>> {
    if let Some(loader) = &instance.loader
        && !minecraft_loaders::supported(loader.kind, &instance.minecraft_version)
    {
        return Ok(Some(format!(
            "LGMod cannot launch {} instances yet",
            loader.kind.label()
        )));
    }
    minecraft_launcher_settings::direct_launch_problem(instance)
}

#[cfg(not(test))]
fn search_path(_: &Database) -> Option<std::ffi::OsString> {
    std::env::var_os("PATH")
}
/// Whether Prism is installed on this computer must not decide a test.
#[cfg(test)]
fn search_path(database: &Database) -> Option<std::ffi::OsString> {
    Some(database.directory()?.join("bin").into())
}
fn prism_executable(database: &Database) -> Option<PathBuf> {
    std::env::split_paths(&search_path(database)?)
        .map(|directory| directory.join("prismlauncher"))
        .find(|path| path.is_file())?
        .canonicalize()
        .ok()
}

/// Native instances first, then the external ones in one folder.
pub fn list(
    paths: &AppPaths,
    database: &Database,
    directory: &str,
) -> Result<ListMinecraftInstancesReply> {
    let discovery = discover(directory)?;
    let native = discover_native(paths)?;
    Ok(ListMinecraftInstancesReply {
        instances_directory: discovery.instances_directory.display().to_string(),
        instances: native
            .instances
            .into_iter()
            .chain(discovery.instances)
            .map(|instance| describe(database, instance))
            .collect(),
        issues: native
            .issues
            .into_iter()
            .chain(discovery.issues)
            .chain(minecraft_workspace::adoption::issues(paths, database)?)
            .map(|issue| proto::MinecraftDiscoveryIssue {
                instance_id: issue.instance_id,
                detail: issue.detail,
            })
            .collect(),
    })
}

pub fn list_prism(directory: &str) -> Result<ListPrismInstancesReply> {
    let discovery = prism::discover(&instances_directory(directory)?)?;
    Ok(ListPrismInstancesReply {
        instances_directory: discovery.instances_directory.display().to_string(),
        instances: discovery
            .instances
            .into_iter()
            .map(|instance| {
                let instance = summary(instance, None, &Launchers::default());
                proto::PrismInstance {
                    game_id: instance.game_id,
                    instance_id: instance.instance_id,
                    name: instance.name,
                    instance_directory: instance.instance_directory,
                    game_directory: instance.game_directory,
                    minecraft_version: instance.minecraft_version,
                    loader: instance.loader,
                    loader_version: instance.loader_version,
                    java_override: instance.java_override,
                    warnings: instance.warnings,
                    can_import: instance.can_import,
                    can_launch: instance.can_launch,
                    last_played: instance.last_played,
                }
            })
            .collect(),
        issues: discovery
            .issues
            .into_iter()
            .map(|issue| proto::PrismDiscoveryIssue {
                instance_id: issue.instance_id,
                detail: issue.detail,
            })
            .collect(),
    })
}

/// Includes LGMod's own Java override, which wins over the launcher's.
pub fn describe(database: &Database, instance: MinecraftInstance) -> proto::MinecraftInstance {
    // An unreadable workspace is reported when it is opened, not by listing.
    let java = minecraft_workspace::runtime_settings(database, &instance)
        .ok()
        .and_then(|settings| settings.java_path);
    let used = minecraft_workspace::launch_record(database, &instance).unwrap_or_default();
    let launchers = Launchers::now(database).unwrap_or_default();
    let mut summary = summary(instance, used.launcher, &launchers);
    // Other launchers do not record what LGMod starts.
    summary.last_played = summary.last_played.max(used.last_played);
    if let Some(java) = java {
        summary.java_override = java.display().to_string();
    }
    summary
}

fn summary(
    instance: MinecraftInstance,
    launcher: Option<Launcher>,
    launchers: &Launchers,
) -> proto::MinecraftInstance {
    let ready = instance.game_directory.is_some() && instance.warnings.is_empty();
    let backend = launch_backend(&instance, launcher, launchers)
        .ok()
        .filter(|_| ready);
    let capabilities = instance.capabilities();
    let path = |path: Option<&PathBuf>| path.map(|p| p.display().to_string()).unwrap_or_default();
    proto::MinecraftInstance {
        game_id: instance.game_id.to_string(),
        origin: instance.origin().as_str().into(),
        capabilities: Some(proto::MinecraftCapabilities {
            can_edit_metadata: capabilities.can_edit_metadata,
            can_launch_direct: capabilities.can_launch_direct,
            can_launch_prism: capabilities.can_launch_prism,
            can_adopt: capabilities.can_adopt,
        }),
        // These refer to the dedicated instance workspace RPC, never Steam's
        // generic import/launch endpoints. Runtime prerequisites are rechecked.
        can_import: ready,
        can_launch: backend.is_some(),
        launcher: match backend {
            Some(LaunchBackend::Direct) => "direct",
            Some(LaunchBackend::Prism { .. }) => "prism",
            None => "",
        }
        .into(),
        loader: instance.loader_label().into(),
        loader_id: instance.loader_id().into(),
        instance_directory: path(Some(&instance.instance_directory)),
        game_directory: path(instance.game_directory.as_ref()),
        java_override: path(instance.java_override.as_ref()),
        instance_id: instance.instance_id,
        name: instance.name,
        minecraft_version: instance.minecraft_version,
        loader_version: instance
            .loader
            .map(|loader| loader.version)
            .unwrap_or_default(),
        warnings: instance.warnings,
        last_played: instance.last_played,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::minecraft_workspace::tests::setup;

    #[test]
    fn rpc_discovery_preserves_instance_identity_and_does_not_change_content() {
        let (_temp, paths, database, _) = setup();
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
        let curseforge = root.path().join("cursed");
        std::fs::create_dir(&curseforge).unwrap();
        std::fs::write(
            curseforge.join("minecraftinstance.json"),
            br#"{"gameTypeID":432,"name":"Pack","gameVersion":"1.21.1"}"#,
        )
        .unwrap();
        let malformed = root.path().join("broken");
        std::fs::create_dir(&malformed).unwrap();
        let prism = list_prism(root.path().to_str().unwrap()).unwrap();
        assert_eq!(
            prism
                .instances
                .iter()
                .map(|i| i.game_id.as_str())
                .collect::<Vec<_>>(),
            ["prism:1091500", "prism:other"]
        );
        let mut result = list(&paths, &database, root.path().to_str().unwrap()).unwrap();
        assert_eq!(result.instances.len(), 3);
        let external = result.instances.pop().unwrap();
        assert_eq!(external.game_id, "curseforge:cursed");
        assert_eq!(external.origin, "curseforge");
        assert!(external.can_import && external.can_launch);
        assert_eq!(external.launcher, "direct");
        assert!(external.capabilities.unwrap().can_adopt);
        assert_eq!(result.issues.len(), 1);
        assert_eq!(result.instances[0].game_id, "prism:1091500");
        assert_eq!(result.instances[1].game_id, "prism:other");
        for instance in result.instances {
            assert!(instance.can_import);
            assert_eq!(instance.origin, "prism");
            assert!(instance.capabilities.unwrap().can_launch_prism);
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
        let (_temp, paths, database, _) = setup();
        let root = tempfile::tempdir().unwrap();
        let missing = root.path().join("not-installed");
        assert!(
            list(&paths, &database, missing.to_str().unwrap())
                .unwrap()
                .instances
                .is_empty()
        );
        assert!(!missing.exists());
        assert!(list(&paths, &database, "relative/instances").is_err());
    }

    #[test]
    fn custom_components_are_not_mislabeled_as_vanilla() {
        let (_temp, paths, database, _) = setup();
        let root = tempfile::tempdir().unwrap();
        let instance = root.path().join("custom");
        std::fs::create_dir_all(instance.join("minecraft")).unwrap();
        std::fs::write(
            instance.join("instance.cfg"),
            "[General]\nname=Custom instance\n",
        )
        .unwrap();
        std::fs::write(instance.join("mmc-pack.json"), r#"{"formatVersion":1,"components":[{"uid":"net.minecraft","version":"26.3"},{"uid":"org.example.custom-loader","version":"1"}]}"#).unwrap();
        let reply = list(&paths, &database, root.path().to_str().unwrap()).unwrap();
        assert_eq!(reply.instances[0].loader, "Unconfirmed");
        assert!(!reply.instances[0].warnings.is_empty());
        assert!(!reply.instances[0].can_import && !reply.instances[0].can_launch);
    }
}
