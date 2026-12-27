//! Forge and NeoForge, whose installers share one format.
use super::installer;
use crate::minecraft_install::Installer;
use anyhow::{Result, bail};
use lgm_core::{
    java_runtime::JavaRuntime,
    minecraft_instance::{Loader, ModLoader},
    minecraft_profile::{Library, Profile},
};

/// Where the projects publish, or a fixture standing in for them.
#[derive(Clone)]
pub struct Repositories {
    pub forge: String,
    pub forge_lists: String,
    pub neoforge: String,
}
impl Repositories {
    pub fn official() -> Self {
        Self {
            forge: "https://maven.minecraftforge.net".into(),
            forge_lists: "https://files.minecraftforge.net".into(),
            neoforge: "https://maven.neoforged.net".into(),
        }
    }
    #[cfg(test)]
    pub fn loopback(endpoint: &str) -> Self {
        Self {
            forge: format!("{endpoint}/forge"),
            forge_lists: format!("{endpoint}/lists"),
            neoforge: format!("{endpoint}/neoforge"),
        }
    }
}

/// NeoForge began as a continuation of Forge for this version, and still
/// publishes it under Forge's name and numbering.
const FIRST_NEOFORGE: &str = "1.20.1";

/// The loader's own version, without the Minecraft version some lists and
/// launchers put in front of it.
fn plain<'a>(version: &'a str, minecraft: &str) -> &'a str {
    version
        .strip_prefix(minecraft)
        .and_then(|rest| rest.strip_prefix('-'))
        .unwrap_or(version)
}

/// Until 1.12.2, Forge changed the game while it started, and most of its
/// installers have another format.
pub fn supported(minecraft: &str) -> bool {
    let mut numbers = minecraft.split('.').map(|part| part.parse::<u32>().ok());
    match (numbers.next().flatten(), numbers.next().flatten()) {
        (Some(1), Some(minor)) => minor >= 13,
        (Some(major), Some(_)) => major > 1,
        _ => false,
    }
}

fn installer_jar(
    repositories: &Repositories,
    loader: &ModLoader,
    minecraft: &str,
) -> Result<Library> {
    let version = plain(&loader.version, minecraft);
    let (repository, name) = match loader.kind {
        Loader::Forge => (
            repositories.forge.clone(),
            format!("net.minecraftforge:forge:{minecraft}-{version}"),
        ),
        Loader::NeoForge => (
            format!("{}/releases", repositories.neoforge),
            if minecraft == FIRST_NEOFORGE {
                format!("net.neoforged:forge:{minecraft}-{version}")
            } else {
                format!("net.neoforged:neoforge:{version}")
            },
        ),
        other => bail!("{} has no installer of this kind", other.label()),
    };
    Library::from_maven(&format!("{name}:installer"), &repository, None, None)
}

pub async fn install(
    installer: &mut Installer,
    loader: &ModLoader,
    minecraft: &Profile,
    java: &JavaRuntime,
) -> Result<Profile> {
    let jar = installer_jar(
        &installer.upstream.loaders.installers,
        loader,
        minecraft.id(),
    )?;
    let jar = installer.library(&jar);
    installer::run(installer, loader, jar, minecraft, java).await
}
