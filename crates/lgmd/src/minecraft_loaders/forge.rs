//! Forge and NeoForge, whose installers share one format.
use super::{LoaderVersion, installer, metadata};
use crate::minecraft_install::{Installer, Upstream};
use anyhow::{Context, Result, bail};
use lgm_core::{
    java_runtime::JavaRuntime,
    minecraft_cache::Cache,
    minecraft_instance::{Loader, ModLoader},
    minecraft_profile::{Library, Profile},
    paths::AppPaths,
};
use serde::Deserialize;
use std::{collections::BTreeMap, time::Duration};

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

const LIST_LIMIT: u64 = 4 << 20;
const LIST_AGE: Duration = Duration::from_secs(30 * 60);

pub async fn versions(
    paths: &AppPaths,
    upstream: &Upstream,
    loader: Loader,
    minecraft: &str,
) -> Result<Vec<LoaderVersion>> {
    let servers = &upstream.loaders.installers;
    let url = match loader {
        Loader::Forge => format!(
            "{}/net/minecraftforge/forge/maven-metadata.json",
            servers.forge_lists
        ),
        _ => format!(
            "{}/api/maven/versions/releases/net/neoforged/{}",
            servers.neoforge,
            if minecraft == FIRST_NEOFORGE {
                "forge"
            } else {
                "neoforge"
            }
        ),
    };
    let cache = Cache::open(&paths.data_dir)?;
    let folder = if loader == Loader::Forge {
        "forge"
    } else {
        "neoforge"
    };
    let file = metadata::file(&cache, folder, minecraft, "versions")?;
    let parse = |bytes: &[u8]| Ok(serde_json::from_slice(bytes)?);
    metadata::cached(&cache, &file, LIST_LIMIT, LIST_AGE, parse, async {
        let bytes = upstream.client.bytes(&url, LIST_LIMIT).await?;
        let versions = if loader == Loader::Forge {
            forge_versions(&bytes, minecraft)
        } else {
            neoforge_versions(&bytes, minecraft)
        }?;
        Ok(serde_json::to_vec(&versions)?)
    })
    .await
    .with_context(|| format!("Cannot read {}'s version list", loader.label()))
}

/// By Minecraft version, oldest first.
fn forge_versions(list: &[u8], minecraft: &str) -> Result<Vec<LoaderVersion>> {
    let mut lists: BTreeMap<String, Vec<String>> = serde_json::from_slice(list)?;
    let suffix = format!("-{minecraft}");
    Ok(lists
        .remove(minecraft)
        .unwrap_or_default()
        .iter()
        .rev()
        .map(|version| {
            let version = plain(version, minecraft);
            LoaderVersion {
                version: version.strip_suffix(&suffix).unwrap_or(version).into(),
                stable: true,
            }
        })
        .collect())
}

fn neoforge_versions(list: &[u8], minecraft: &str) -> Result<Vec<LoaderVersion>> {
    #[derive(Deserialize)]
    struct List {
        versions: Vec<String>,
    }
    let list: List = serde_json::from_slice(list)?;
    let mut versions = list
        .versions
        .iter()
        .filter(|version| {
            if minecraft == FIRST_NEOFORGE {
                version.starts_with("1.20.1-")
            } else {
                neoforge_minecraft(version).as_deref() == Some(minecraft)
            }
        })
        .map(|version| plain(version, minecraft))
        .collect::<Vec<_>>();
    // Upstream sorts "alpha.10" before "alpha.2".
    versions.sort_by_cached_key(|version| {
        let number = version.split('+').next().unwrap_or_default();
        number
            .split(|c: char| !c.is_ascii_digit())
            .filter_map(|part| part.parse::<u64>().ok())
            .collect::<Vec<_>>()
    });
    Ok(versions
        .into_iter()
        .rev()
        .map(|version| LoaderVersion {
            version: version.into(),
            stable: !version.contains('-'),
        })
        .collect())
}

/// The Minecraft version a NeoForge version belongs to, going by its number:
/// `21.1.231` is for 1.21.1, `26.1.0.5` for 26.1, and
/// `26.1.0.0-alpha.2+snapshot-1` for 26.1-snapshot-1. The installer has the last
/// word.
fn neoforge_minecraft(version: &str) -> Option<String> {
    let (version, snapshot) = version
        .split_once('+')
        .map_or((version, None), |(version, snapshot)| {
            (version, Some(snapshot))
        });
    let parts = version.split('-').next()?.split('.').collect::<Vec<_>>();
    let mut minecraft = match parts[..] {
        // An April Fools' version.
        ["0", name, _] => return Some(name.into()),
        [major, "0", _] => format!("1.{major}"),
        [major, minor, _] => format!("1.{major}.{minor}"),
        [year, drop, "0", _] => format!("{year}.{drop}"),
        [year, drop, fix, _] => format!("{year}.{drop}.{fix}"),
        _ => return None,
    };
    if let Some(snapshot) = snapshot {
        minecraft = format!("{minecraft}-{snapshot}");
    }
    Some(minecraft)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{download::tests::Reply, minecraft_install::tests::World, minecraft_instances};
    use lgm_proto::daemon::ListMinecraftLoaderVersionsRequest;

    async fn listed(world: &World, loader: Loader, minecraft: &str) -> Vec<String> {
        let request = ListMinecraftLoaderVersionsRequest {
            loader: loader.label().into(),
            minecraft_version: minecraft.into(),
        };
        let paths = &world.service.paths;
        let reply = minecraft_instances::list_loader_versions(paths, &world.upstream(), request)
            .await
            .unwrap();
        assert!(reply.available);
        reply
            .versions
            .into_iter()
            .map(|v| v.version + if v.stable { "" } else { " beta" })
            .collect()
    }

    #[tokio::test]
    async fn versions_are_listed_for_one_minecraft_version_newest_first() {
        let world = World::new();
        let serve = |path: &str, body: &str| {
            world.server.reply(path, Reply::ok(body));
        };
        // Taken from the real lists.
        serve(
            "/lists/net/minecraftforge/forge/maven-metadata.json",
            r#"{"1.7.10": ["1.7.10-10.13.0.1150", "1.7.10-10.13.4.1614-1.7.10"],
                "1.20.1": ["1.20.1-47.4.30", "1.20.1-47.4.32"]}"#,
        );
        serve(
            "/neoforge/api/maven/versions/releases/net/neoforged/neoforge",
            r#"{"isSnapshot": false, "versions": ["0.25w14craftmine.3-beta", "20.2.93",
                "21.0.1-beta", "21.1.9", "21.1.231", "21.1.230", "21.10.1",
                "26.1.0.0-alpha.10+snapshot-6", "26.1.0.0-alpha.9+snapshot-6",
                "26.1.0.3-beta", "26.1.2.4", "26.3.0.119"]}"#,
        );
        serve(
            "/neoforge/api/maven/versions/releases/net/neoforged/forge",
            r#"{"isSnapshot": false, "versions": ["1.20.1-47.1.9", "1.20.1-47.1.106", "47.1.82"]}"#,
        );
        for (loader, minecraft, expected) in [
            (Loader::Forge, "1.20.1", &["47.4.32", "47.4.30"][..]),
            (Loader::Forge, "1.7.10", &["10.13.4.1614", "10.13.0.1150"]),
            (Loader::Forge, "1.21.2", &[]),
            (Loader::NeoForge, "1.20.1", &["47.1.106", "47.1.9"]),
            (
                Loader::NeoForge,
                "1.21.1",
                &["21.1.231", "21.1.230", "21.1.9"],
            ),
            (Loader::NeoForge, "1.21", &["21.0.1-beta beta"]),
            (Loader::NeoForge, "26.1", &["26.1.0.3-beta beta"]),
            (Loader::NeoForge, "26.1.2", &["26.1.2.4"]),
            (
                Loader::NeoForge,
                "26.1-snapshot-6",
                &[
                    "26.1.0.0-alpha.10+snapshot-6 beta",
                    "26.1.0.0-alpha.9+snapshot-6 beta",
                ],
            ),
            (
                Loader::NeoForge,
                "25w14craftmine",
                &["0.25w14craftmine.3-beta beta"],
            ),
        ] {
            assert_eq!(
                listed(&world, loader, minecraft).await,
                expected,
                "{minecraft}"
            );
        }
    }

    #[test]
    fn installers_are_found_under_each_projects_own_names() {
        let address = |kind, version: &str, minecraft| {
            let loader = ModLoader {
                kind,
                version: version.into(),
            };
            installer_jar(&Repositories::official(), &loader, minecraft)
                .unwrap()
                .urls
                .remove(0)
        };
        let forge = "https://maven.minecraftforge.net/net/minecraftforge/forge/1.20.1-47.4.32/forge-1.20.1-47.4.32-installer.jar";
        assert_eq!(address(Loader::Forge, "47.4.32", "1.20.1"), forge);
        assert_eq!(address(Loader::Forge, "1.20.1-47.4.32", "1.20.1"), forge);
        assert_eq!(
            address(Loader::NeoForge, "21.1.231", "1.21.1"),
            "https://maven.neoforged.net/releases/net/neoforged/neoforge/21.1.231/neoforge-21.1.231-installer.jar"
        );
        assert_eq!(
            address(Loader::NeoForge, "47.1.106", "1.20.1"),
            "https://maven.neoforged.net/releases/net/neoforged/forge/1.20.1-47.1.106/forge-1.20.1-47.1.106-installer.jar"
        );
    }

    #[test]
    fn only_versions_with_modern_installers_are_supported() {
        for version in ["1.13.2", "1.20.1", "26.4.1", "26.1"] {
            assert!(supported(version), "{version}");
        }
        for version in ["1.12.2", "1.7.10", "b1.7.3", "24w33a", ""] {
            assert!(!supported(version), "{version}");
        }
    }
}
