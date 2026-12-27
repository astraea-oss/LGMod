//! Mod loaders: their version lists for the pickers, and their part of a
//! launch. Each loader's upstream client plugs in here; everything that calls
//! this module works for any loader.
use crate::minecraft_install::Installer;
use anyhow::{Result, bail};
use lgm_core::{
    java_runtime::JavaRuntime,
    minecraft_instance::{Loader, ModLoader},
    minecraft_profile::{MOJANG_LIBRARIES, Profile, legacy_forge::Repositories},
    paths::AppPaths,
};

mod legacy_forge;

/// The official servers loaders publish on, in addition to Mojang's.
pub const HOSTS: &[&str] = &["maven.minecraftforge.net", "repo1.maven.org"];

/// Where each loader publishes its files, or a fixture standing in for it.
#[derive(Clone)]
pub struct Servers {
    /// Forge's own Maven repository, and the two that old versions also need.
    pub forge: Repositories,
}
impl Servers {
    pub fn official() -> Self {
        Self {
            forge: Repositories {
                forge: "https://maven.minecraftforge.net/".into(),
                mojang: MOJANG_LIBRARIES.into(),
                central: "https://repo1.maven.org/maven2/".into(),
            },
        }
    }
    #[cfg(test)]
    pub fn loopback(endpoint: &str) -> Self {
        Self {
            forge: Repositories {
                forge: format!("{endpoint}/forge/"),
                mojang: format!("{endpoint}/mojang/"),
                central: format!("{endpoint}/central/"),
            },
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LoaderVersion {
    pub version: String,
    pub stable: bool,
}

/// Versions of `loader` for one Minecraft version, newest first. `None` when
/// LGMod has no live list for this loader, and the user types the version.
/// An empty list means upstream publishes nothing for this Minecraft version.
pub async fn versions(
    _paths: &AppPaths,
    loader: Loader,
    _minecraft_version: &str,
) -> Result<Option<Vec<LoaderVersion>>> {
    match loader {
        Loader::Fabric | Loader::Quilt | Loader::Forge | Loader::NeoForge => Ok(None),
    }
}

/// Whether [`install`] supports this loader for this Minecraft version. Until
/// it does, instances using it cannot be prepared or launched directly.
pub fn supported(loader: Loader, minecraft_version: &str) -> bool {
    match loader {
        Loader::Forge => legacy_forge::covers(minecraft_version),
        Loader::Fabric | Loader::Quilt | Loader::NeoForge => false,
    }
}

/// Returns the loader's own profile, which the caller merges onto `minecraft`
/// and whose libraries it then downloads. Minecraft's jar and Java are already
/// installed. Work a loader needs beyond that, such as running its installer,
/// happens here, using the installer's downloads, cache and cancellation.
///
/// Runs before every launch, so finished work has to be recognised.
pub async fn install(
    installer: &mut Installer,
    loader: &ModLoader,
    minecraft: &Profile,
    _java: &JavaRuntime,
) -> Result<Profile> {
    match loader.kind {
        Loader::Forge if legacy_forge::covers(minecraft.id()) => {
            legacy_forge::install(installer, &loader.version, minecraft.id()).await
        }
        Loader::Fabric | Loader::Quilt | Loader::Forge | Loader::NeoForge => {
            bail!("LGMod cannot launch {} instances yet", loader.kind.label())
        }
    }
}
