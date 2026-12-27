//! Mod loaders: their version lists for the pickers, and their part of a
//! launch. Each loader's upstream client plugs in here; everything that calls
//! this module works for any loader.
use crate::minecraft_install::{Installer, Upstream};
use anyhow::{Result, bail};
use lgm_core::{
    java_runtime::JavaRuntime,
    minecraft_instance::{Loader, ModLoader},
    minecraft_profile::Profile,
    paths::AppPaths,
};
use serde::{Deserialize, Serialize};

pub(crate) mod fabric;
mod metadata;

/// The official servers loaders publish on, in addition to Mojang's.
pub const HOSTS: &[&str] = &[
    "meta.fabricmc.net",
    "maven.fabricmc.net",
    "meta.quiltmc.org",
    "maven.quiltmc.org",
];

/// Where each loader describes its versions, or a fixture standing in for it.
#[derive(Clone)]
pub struct Servers {
    pub fabric: String,
    pub quilt: String,
}
impl Servers {
    pub fn official() -> Self {
        Self {
            fabric: "https://meta.fabricmc.net/v2/versions/loader".into(),
            quilt: "https://meta.quiltmc.org/v3/versions/loader".into(),
        }
    }
    #[cfg(test)]
    pub fn loopback(endpoint: &str) -> Self {
        Self {
            fabric: format!("{endpoint}/fabric"),
            quilt: format!("{endpoint}/quilt"),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct LoaderVersion {
    pub version: String,
    pub stable: bool,
}

/// Versions of `loader` for one Minecraft version, newest first. `None` when
/// LGMod has no live list for this loader, and the user types the version.
/// An empty list means upstream publishes nothing for this Minecraft version.
pub async fn versions(
    paths: &AppPaths,
    upstream: &Upstream,
    loader: Loader,
    minecraft_version: &str,
) -> Result<Option<Vec<LoaderVersion>>> {
    match loader {
        Loader::Fabric | Loader::Quilt => {
            fabric::versions(paths, upstream, loader, minecraft_version)
                .await
                .map(Some)
        }
        Loader::Forge | Loader::NeoForge => Ok(None),
    }
}

/// Whether [`install`] supports this loader for this Minecraft version. Until
/// it does, instances using it cannot be prepared or launched directly.
pub fn supported(loader: Loader, _minecraft_version: &str) -> bool {
    match loader {
        // Both only publish profiles for Minecraft versions they support.
        Loader::Fabric | Loader::Quilt => true,
        Loader::Forge | Loader::NeoForge => false,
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
        Loader::Fabric | Loader::Quilt => fabric::profile(installer, loader, minecraft).await,
        Loader::Forge | Loader::NeoForge => {
            bail!("LGMod cannot launch {} instances yet", loader.kind.label())
        }
    }
}
