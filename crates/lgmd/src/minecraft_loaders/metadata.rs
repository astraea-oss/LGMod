//! Loader metadata kept in the shared cache: used while it is recent, and an
//! older copy when the server cannot help.
use anyhow::{Context, Result, ensure};
use lgm_core::{minecraft::plain_file, minecraft_cache::Cache, projection::validate_destination};
use std::{
    fs,
    future::Future,
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;

/// `meta/<loader>/<Minecraft version>/<name>.json`. Versions reach this from
/// requests, so they are checked here.
pub fn file(cache: &Cache, loader: &str, minecraft_version: &str, name: &str) -> Result<PathBuf> {
    for part in [minecraft_version, name] {
        ensure!(
            !part.contains(['/', '\\']) && part.len() <= 128,
            "\u{201c}{part}\u{201d} is not a valid version"
        );
        validate_destination(part)?;
    }
    Ok(cache
        .meta()
        .join(loader)
        .join(minecraft_version)
        .join(format!("{name}.json")))
}

/// `fetch` returns the document to keep, already checked. Whatever it rejects
/// never replaces a saved document.
pub async fn cached<T>(
    cache: &Cache,
    file: &Path,
    limit: u64,
    max_age: Duration,
    parse: impl Fn(&[u8]) -> Result<T>,
    fetch: impl Future<Output = Result<Vec<u8>>>,
) -> Result<T> {
    let mut older = None;
    if let Ok((bytes, age)) = saved(file, limit)
        && let Ok(value) = parse(&bytes)
    {
        if age.is_some_and(|age| age < max_age) {
            return Ok(value);
        }
        older = Some(value);
    }
    match fetch.await {
        Ok(bytes) => {
            let value = parse(&bytes)?;
            publish(cache, file, &bytes)?;
            Ok(value)
        }
        Err(error) => {
            let Some(value) = older else {
                return Err(error);
            };
            tracing::warn!(error = %format!("{error:#}"), file = %file.display(), "using saved loader metadata");
            Ok(value)
        }
    }
}

/// With its age, or without one when it seems to come from the future.
fn saved(file: &Path, limit: u64) -> Result<(Vec<u8>, Option<Duration>)> {
    let mut file = plain_file(file, limit)?;
    let age = file.metadata()?.modified()?.elapsed().ok();
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok((bytes, age))
}

fn publish(cache: &Cache, file: &Path, bytes: &[u8]) -> Result<()> {
    fs::create_dir_all(file.parent().context("Invalid cache path")?)?;
    let staging = cache.downloads().join(Uuid::new_v4().to_string());
    fs::write(&staging, bytes)?;
    fs::rename(&staging, file)?;
    Ok(())
}
