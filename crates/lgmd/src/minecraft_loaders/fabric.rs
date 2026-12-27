//! Fabric and Quilt. Quilt began as a fork of Fabric, and both publish their
//! versions and ready-made profiles in the same form.
use super::{LoaderVersion, metadata};
use crate::{
    download::Refused,
    minecraft_install::{Installer, Upstream, requirements},
};
use anyhow::{Context, Result};
use lgm_core::{
    minecraft_cache::Cache,
    minecraft_instance::{Loader, ModLoader},
    minecraft_profile::Profile,
    paths::AppPaths,
};
use reqwest::Url;
use serde::Deserialize;
use std::time::Duration;

/// Quilt's list for one Minecraft version is almost 1 MB.
const LIST_LIMIT: u64 = 4 << 20;
const LIST_AGE: Duration = Duration::from_secs(30 * 60);
const PROFILE_LIMIT: u64 = 256 << 10;
/// A published version does not change, but a mistake in it may be corrected.
const PROFILE_AGE: Duration = Duration::from_secs(24 * 60 * 60);

fn folder(loader: Loader) -> &'static str {
    if loader == Loader::Quilt {
        "quilt"
    } else {
        "fabric"
    }
}

/// Some Minecraft versions have spaces in their names.
fn address(upstream: &Upstream, loader: Loader, parts: &[&str]) -> Result<String> {
    let mut url = Url::parse(if loader == Loader::Quilt {
        &upstream.loaders.quilt
    } else {
        &upstream.loaders.fabric
    })?;
    url.path_segments_mut()
        .ok()
        .context("Invalid metadata address")?
        .extend(parts);
    Ok(url.into())
}

/// How both answer for versions they do not have: Fabric with 400, Quilt with
/// 404.
fn unknown(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<Refused>()
        .is_some_and(|refused| matches!(refused.status.as_u16(), 400 | 404))
}

pub async fn versions(
    paths: &AppPaths,
    upstream: &Upstream,
    loader: Loader,
    minecraft_version: &str,
) -> Result<Vec<LoaderVersion>> {
    let cache = Cache::open(&paths.data_dir)?;
    let file = metadata::file(&cache, folder(loader), minecraft_version, "versions")?;
    let url = address(upstream, loader, &[minecraft_version])?;
    let parse = |bytes: &[u8]| Ok(serde_json::from_slice(bytes)?);
    metadata::cached(&cache, &file, LIST_LIMIT, LIST_AGE, parse, async {
        let versions = match upstream.client.bytes(&url, LIST_LIMIT).await {
            Ok(bytes) => published(&bytes)
                .with_context(|| format!("{}'s version list is not valid", loader.label()))?,
            Err(error) if unknown(&error) => Vec::new(),
            Err(error) => return Err(error),
        };
        Ok(serde_json::to_vec(&versions)?)
    })
    .await
}

/// The caller downloads the libraries it names, from the loader's own Maven
/// repositories.
pub async fn profile(
    installer: &mut Installer,
    loader: &ModLoader,
    minecraft: &Profile,
) -> Result<Profile> {
    let (kind, version) = (loader.kind, loader.version.as_str());
    let label = format!("{} {version}", kind.label());
    installer
        .handle
        .report(0, 0, &format!("Checking {label}"))?;
    let file = metadata::file(
        &installer.cache,
        folder(kind),
        minecraft.id(),
        &format!("profile-{version}"),
    )?;
    let url = address(
        &installer.upstream,
        kind,
        &[minecraft.id(), version, "profile", "json"],
    )?;
    let parse = |bytes: &[u8]| {
        let profile = Profile::parse(bytes)?;
        profile.ensure_loader_for(minecraft)?;
        // Also checks the libraries, so that nothing unusable is saved.
        requirements(&minecraft.clone().merge(profile.clone())?, false)?;
        Ok(profile)
    };
    let client = installer.upstream.client.clone();
    let handle = installer.handle.clone();
    let fetch = handle.cancellable(async {
        let bytes = client.bytes(&url, PROFILE_LIMIT).await.map_err(|error| {
            if unknown(&error) {
                error.context(format!(
                    "{label} is not published for Minecraft {}. Choose another version",
                    minecraft.id()
                ))
            } else {
                error.context(format!("Cannot read the description of {label}"))
            }
        })?;
        parse(&bytes).with_context(|| format!("The description of {label} cannot be used"))?;
        Ok(bytes)
    });
    let profile = metadata::cached(
        &installer.cache,
        &file,
        PROFILE_LIMIT,
        PROFILE_AGE,
        parse,
        fetch,
    )
    .await;
    // A saved copy must not hide that the launch was cancelled.
    installer.handle.check()?;
    profile
}

fn published(bytes: &[u8]) -> Result<Vec<LoaderVersion>> {
    #[derive(Deserialize)]
    struct Entry {
        loader: Release,
    }
    #[derive(Deserialize)]
    struct Release {
        version: String,
    }
    let mut versions = serde_json::from_slice::<Vec<Entry>>(bytes)?
        .into_iter()
        .map(|entry| LoaderVersion {
            // Quilt does not say, and Fabric calls only its newest one stable.
            stable: !entry.loader.version.contains('-'),
            version: entry.loader.version,
        })
        .collect::<Vec<_>>();
    versions.sort_by_cached_key(|v| std::cmp::Reverse(order(&v.version)));
    Ok(versions)
}

/// Orders `0.31.0-beta.10` after `0.31.0-beta.9` and before `0.31.0`, and
/// `0.4.0+build.121` after `0.4.0+build.120`.
fn order(version: &str) -> (Vec<u64>, bool, String, Vec<u64>, Vec<u64>) {
    let numbers = |text: &str| {
        text.split(|c: char| !c.is_ascii_digit())
            .filter_map(|part| part.parse().ok())
            .collect::<Vec<u64>>()
    };
    let (version, build) = version.split_once('+').unwrap_or((version, ""));
    let (release, stage) = version.split_once('-').unwrap_or((version, ""));
    let name = stage.split('.').next().unwrap_or_default().to_owned();
    (
        numbers(release),
        stage.is_empty(),
        name,
        numbers(stage),
        numbers(build),
    )
}

#[cfg(test)]
#[path = "fabric_tests.rs"]
pub(crate) mod tests;
