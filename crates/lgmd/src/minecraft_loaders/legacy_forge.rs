//! Forge for Minecraft 1.7.10 to 1.12.2, which starts through LaunchWrapper.
//! Its installer is a jar that describes the libraries and contains Forge
//! itself; LGMod reads it and never runs it. The last builds, from 14.23.5.2851,
//! come in the format of newer versions, without any steps to run.
use super::installer;
use crate::{
    download::Refused,
    minecraft_install::{Check, File, Installer, hash_file, remember},
};
use anyhow::{Context, Result, bail, ensure};
pub use lgm_core::minecraft_profile::legacy_forge::Repositories;
use lgm_core::{
    forge_installer::Archive,
    java_runtime::JavaRuntime,
    minecraft_cache::Cache,
    minecraft_instance::ModLoader,
    minecraft_profile::{Library, Profile, legacy_forge::LegacyForge},
};
use sha1::{Digest, Sha1};
use std::{fs, path::Path};
use uuid::Uuid;

const PROFILE_LIMIT: u64 = 8 << 20;
const JAR_LIMIT: u64 = 64 << 20;

pub fn covers(minecraft_version: &str) -> bool {
    let mut parts = minecraft_version.split('.').map(str::parse::<u32>);
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(Ok(1)), Some(Ok(7)), Some(Ok(10)), None) => true,
        (Some(Ok(1)), Some(Ok(8..=12)), None | Some(Ok(_)), None) => true,
        _ => false,
    }
}

/// Forge's Maven versions start with the Minecraft version, and at times end
/// with it too. Launchers record only the part in between.
fn full_versions(version: &str, minecraft_version: &str) -> Vec<String> {
    let prefix = format!("{minecraft_version}-");
    let full = format!(
        "{prefix}{}",
        version.strip_prefix(&prefix).unwrap_or(version)
    );
    [
        "",
        &format!("-{minecraft_version}"),
        &format!("-{minecraft_version}.0"),
    ]
    .map(|suffix| format!("{full}{suffix}"))
    .into()
}

pub async fn install(
    installer: &mut Installer,
    loader: &ModLoader,
    minecraft: &Profile,
    java: &JavaRuntime,
) -> Result<Profile> {
    let (version, minecraft_version) = (&loader.version, minecraft.id());
    let repositories = installer.upstream.loaders.legacy_forge.clone();
    let candidates = full_versions(version, minecraft_version)
        .iter()
        .map(|version| {
            let name = format!("net.minecraftforge:forge:{version}:installer");
            Library::from_maven(&name, &repositories.forge, None, None)
        })
        .collect::<Result<Vec<_>>>()?;
    let target = installer.cache.libraries().join(&candidates[0].path);
    let file = File {
        target: target.clone(),
        urls: candidates.into_iter().flat_map(|c| c.urls).collect(),
        sha1: None,
        size: None,
        check: Check::Contents,
    };
    if let Err(error) = installer
        .files(vec![file.clone()], "Downloading Forge")
        .await
    {
        if error
            .downcast_ref::<Refused>()
            .is_some_and(|refused| refused.status == 404)
        {
            bail!("Forge has published no version {version} for Minecraft {minecraft_version}");
        }
        return Err(error);
    }
    let cache = installer.cache.clone();
    let unpacked =
        tokio::task::spawn_blocking(move || unpack(&target, &repositories, &cache)).await??;
    match unpacked {
        Some(forge) => {
            ensure!(
                !forge.needs_java_7 || java.major < 8,
                "Forge {version} does not work with Java 8. Choose Forge 10.13.1.1210 or later"
            );
            Ok(forge.profile)
        }
        None => installer::run(installer, loader, file, minecraft, java).await,
    }
}

/// `None` when the installer uses the newer format.
fn unpack(
    installer: &Path,
    repositories: &Repositories,
    cache: &Cache,
) -> Result<Option<LegacyForge>> {
    let mut archive = Archive::open(installer)?;
    let description = archive.read("install_profile.json", PROFILE_LIMIT)?;
    let Some(forge) = LegacyForge::parse(&description, repositories)? else {
        return Ok(None);
    };
    let jar = archive.read(&forge.embedded, JAR_LIMIT)?;
    let sha1 = format!("{:x}", Sha1::digest(&jar));
    let target = cache.libraries().join(&forge.path);
    if !hash_file(&target).is_ok_and(|present| present == sha1) {
        fs::create_dir_all(target.parent().context("Invalid cache path")?)?;
        let staging = cache.downloads().join(Uuid::new_v4().to_string());
        let published = fs::write(&staging, &jar).and_then(|()| fs::rename(&staging, &target));
        if published.is_err() {
            let _ = fs::remove_file(&staging);
        }
        published.with_context(|| format!("Cannot save {}", target.display()))?;
    }
    // Nobody publishes this file by itself, so its hash is known only here.
    remember(&target, &sha1)?;
    Ok(Some(forge))
}

#[cfg(test)]
#[path = "legacy_forge_tests.rs"]
pub(crate) mod tests;
