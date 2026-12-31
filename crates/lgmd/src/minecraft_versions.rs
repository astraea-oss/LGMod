//! Mojang's version list for pickers, version checks and dependency ordering.
//! Network work happens here, never under the workspace lock.
use anyhow::{Context, Result, bail};
use lgm_core::{minecraft, minecraft_session::now, paths::AppPaths, session_report::write_atomic};
use serde::Deserialize;
use std::{
    path::PathBuf,
    time::{Duration, UNIX_EPOCH},
};

const LIMIT: u64 = 4 * 1024 * 1024;
const MAX_AGE_SECONDS: u64 = 6 * 60 * 60;

#[derive(Clone)]
pub struct Api {
    client: reqwest::Client,
    endpoint: String,
}
impl Api {
    pub fn new() -> Result<Self> {
        Self::at("https://piston-meta.mojang.com/mc/game/version_manifest_v2.json")
    }
    pub(crate) fn at(endpoint: &str) -> Result<Self> {
        Ok(Self {
            client: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(15))
                .build()?,
            endpoint: endpoint.into(),
        })
    }
    async fn fetch(&self) -> Result<Vec<u8>> {
        let mut response = self
            .client
            .get(&self.endpoint)
            .send()
            .await
            .context("Cannot connect to Mojang's version list")?;
        if !response.status().is_success() {
            bail!("Mojang's version list returned HTTP {}", response.status());
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if (bytes.len() + chunk.len()) as u64 > LIMIT {
                bail!("Mojang version catalog exceeds its size limit");
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Version {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub release_time: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub sha1: String,
}
#[derive(Debug)]
pub struct Catalog {
    /// Newest first.
    pub versions: Vec<Version>,
    pub checked_at: u64,
    /// Set when an older cached list stands in for a failed refresh.
    pub refresh_error: Option<String>,
}

/// Also read by dependency checks for version ordering.
pub fn catalog_file(paths: &AppPaths) -> PathBuf {
    paths.data_dir.join("minecraft-version-catalog.json")
}
fn parse(bytes: &[u8]) -> Result<Vec<Version>> {
    #[derive(Deserialize)]
    struct Manifest {
        versions: Vec<Version>,
    }
    minecraft::version_catalog(bytes)?;
    Ok(serde_json::from_slice::<Manifest>(bytes)?.versions)
}
fn cached(paths: &AppPaths) -> Result<Catalog> {
    use std::io::Read;
    let mut file = minecraft::plain_file(&catalog_file(paths), LIMIT)?;
    let checked_at = file.metadata()?.modified()?.duration_since(UNIX_EPOCH)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(Catalog {
        versions: parse(&bytes)?,
        checked_at: checked_at.as_secs(),
        refresh_error: None,
    })
}

/// Uses the cached list while it is recent, and an old one when Mojang cannot
/// be reached.
pub async fn catalog(paths: &AppPaths, api: &Api, refresh: bool) -> Result<Catalog> {
    let known = match cached(paths) {
        Ok(known) if !refresh && now().saturating_sub(known.checked_at) < MAX_AGE_SECONDS => {
            return Ok(known);
        }
        known => known.ok(),
    };
    let fetched = async {
        let bytes = api.fetch().await?;
        let versions = parse(&bytes)?;
        let value: serde_json::Value = serde_json::from_slice(&bytes)?;
        write_atomic(&catalog_file(paths), &value)?;
        Ok::<_, anyhow::Error>(Catalog {
            versions,
            checked_at: now(),
            refresh_error: None,
        })
    }
    .await;
    match (fetched, known) {
        (Ok(catalog), _) => Ok(catalog),
        (Err(error), Some(known)) => Ok(Catalog {
            refresh_error: Some(format!("{error:#}")),
            ..known
        }),
        (Err(error), None) => Err(error),
    }
}

/// Rejects versions Mojang does not list. Without any list, for example on a
/// first offline start, the version is accepted; downloading it checks it again.
pub async fn ensure_exists(paths: &AppPaths, api: &Api, version: &str) -> Result<()> {
    let listed = |catalog: &Catalog| catalog.versions.iter().any(|v| v.id == version);
    match catalog(paths, api, false).await {
        Err(_) => return Ok(()),
        Ok(catalog) if listed(&catalog) => return Ok(()),
        Ok(_) => {}
    }
    // Perhaps released after the list was cached.
    let latest = catalog(paths, api, true).await?;
    if listed(&latest) {
        return Ok(());
    }
    match latest.refresh_error {
        Some(error) => bail!(
            "Minecraft {version} is not in the saved version list, and it could not be refreshed: {error}"
        ),
        None => bail!("Mojang does not list Minecraft {version}"),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{minecraft_workspace::tests::setup, modrinth::tests::server};
    use std::fs;

    const LIST: &str = r#"{"latest":{"release":"1.21.1"},"versions":[
        {"id":"24w33a","type":"snapshot","url":"https://example.invalid","releaseTime":"2024-08-15T12:39:34+00:00"},
        {"id":"1.21.1","type":"release","url":"https://example.invalid","releaseTime":"2024-08-08T12:24:45+00:00"},
        {"id":"1.20.1","type":"release","url":"https://example.invalid","releaseTime":"2023-06-12T13:25:51+00:00"}]}"#;

    /// A recent list, so that RPC tests never reach the network.
    pub(crate) fn seed(paths: &AppPaths) {
        fs::write(catalog_file(paths), LIST).unwrap();
    }
    fn unreachable() -> Api {
        Api::at("http://127.0.0.1:1/").unwrap()
    }
    fn age(paths: &AppPaths) {
        fs::File::options()
            .write(true)
            .open(catalog_file(paths))
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(1000))
            .unwrap();
    }

    #[tokio::test]
    async fn the_list_is_fetched_once_and_survives_an_unreachable_server() {
        let (_temp, paths, _db, _) = setup();
        assert!(catalog(&paths, &unreachable(), false).await.is_err());
        let (endpoint, requests) = server(vec![(200, String::new(), LIST.into())]);
        let fetched = catalog(&paths, &Api::at(&endpoint).unwrap(), false)
            .await
            .unwrap();
        assert_eq!(requests.join().unwrap().len(), 1);
        assert_eq!(fetched.versions[1].id, "1.21.1");
        assert_eq!(fetched.versions[0].kind, "snapshot");
        let recent = catalog(&paths, &unreachable(), false).await.unwrap();
        assert_eq!(recent.versions, fetched.versions);
        assert!(recent.refresh_error.is_none());
        age(&paths);
        let old = catalog(&paths, &unreachable(), false).await.unwrap();
        assert_eq!(old.versions, fetched.versions);
        assert_eq!(old.checked_at, 1000);
        assert!(old.refresh_error.is_some());
        // A broken reply never replaces a good list.
        let (endpoint, _requests) = server(vec![(200, String::new(), "{}".into())]);
        let broken = catalog(&paths, &Api::at(&endpoint).unwrap(), true)
            .await
            .unwrap();
        assert_eq!(broken.versions, fetched.versions);
        assert!(broken.refresh_error.is_some());
    }

    #[tokio::test]
    async fn unknown_versions_are_rejected_only_after_asking_mojang_again() {
        let (_temp, paths, _db, _) = setup();
        ensure_exists(&paths, &unreachable(), "1.21.1")
            .await
            .unwrap();
        seed(&paths);
        ensure_exists(&paths, &unreachable(), "1.20.1")
            .await
            .unwrap();
        let error = ensure_exists(&paths, &unreachable(), "9.9")
            .await
            .unwrap_err();
        assert!(error.to_string().contains("could not be refreshed"));
        let newer = LIST.replace("24w33a", "9.9");
        let (endpoint, _requests) = server(vec![
            (200, String::new(), LIST.into()),
            (200, String::new(), newer),
        ]);
        let api = Api::at(&endpoint).unwrap();
        let error = ensure_exists(&paths, &api, "9.9").await.unwrap_err();
        assert!(error.to_string().contains("does not list Minecraft 9.9"));
        ensure_exists(&paths, &api, "9.9").await.unwrap();
    }
}
