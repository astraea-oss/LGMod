//! Live mod loader version lists for the instance pickers. Each loader's
//! upstream client plugs in here; clients of the RPC need no change.
use anyhow::Result;
use lgm_core::{minecraft_instance::Loader, paths::AppPaths};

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
