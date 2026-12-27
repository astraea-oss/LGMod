//! Forge for Minecraft 1.7.10 to 1.12.2, which starts through LaunchWrapper.
//! Its installer is a jar that describes the libraries and contains Forge
//! itself; LGMod reads it and never runs it.
use crate::{
    download::Refused,
    minecraft_install::{Check, File, Installer, hash_file, remember},
};
use anyhow::{Context, Result, bail};
use lgm_core::{
    minecraft::plain_file,
    minecraft_cache::Cache,
    minecraft_profile::{
        Library, Profile,
        legacy_forge::{LegacyForge, Repositories},
    },
};
use sha1::{Digest, Sha1};
use std::{fs, io::Read, path::Path};
use uuid::Uuid;

const INSTALLER_LIMIT: u64 = 256 << 20;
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
    version: &str,
    minecraft_version: &str,
) -> Result<Profile> {
    let repositories = installer.upstream.loaders.forge.clone();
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
    if let Err(error) = installer.files(vec![file], "Downloading Forge").await {
        if error
            .downcast_ref::<Refused>()
            .is_some_and(|refused| refused.status == 404)
        {
            bail!("Forge has published no version {version} for Minecraft {minecraft_version}");
        }
        return Err(error);
    }
    let cache = installer.cache.clone();
    tokio::task::spawn_blocking(move || unpack(&target, &repositories, &cache)).await?
}

fn unpack(installer: &Path, repositories: &Repositories, cache: &Cache) -> Result<Profile> {
    let mut archive = zip::ZipArchive::new(plain_file(installer, INSTALLER_LIMIT)?)
        .context("Forge's installer is not a readable jar")?;
    let description = entry(&mut archive, "install_profile.json", PROFILE_LIMIT)?;
    let forge = LegacyForge::parse(&description, repositories)?
        .context("LGMod does not support this Forge version yet")?;
    let jar = entry(&mut archive, &forge.embedded, JAR_LIMIT)?;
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
    Ok(forge.profile)
}

fn entry(archive: &mut zip::ZipArchive<fs::File>, name: &str, limit: u64) -> Result<Vec<u8>> {
    let entry = archive
        .by_name(name)
        .with_context(|| format!("Forge's installer does not contain {name}"))?;
    let mut bytes = Vec::new();
    entry.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        bail!("{name} in Forge's installer is too large");
    }
    Ok(bytes)
}

#[cfg(test)]
#[path = "legacy_forge_tests.rs"]
mod tests;
