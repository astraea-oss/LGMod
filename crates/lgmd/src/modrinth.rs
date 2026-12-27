//! Explicit, read-only identification of installed JAR bytes. Never downloads
//! payloads, searches names, follows returned URLs or changes dependency checks.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256, Sha512};
use std::{
    collections::BTreeMap,
    io::Read,
    os::unix::fs::MetadataExt,
    path::Path,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

pub const BATCH_SIZE: usize = 100;
pub static LOOKUP_LOCK: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
static RETRY_AT: OnceLock<Arc<AtomicU64>> = OnceLock::new();
const MAX_RESPONSE: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FileStamp {
    device: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}
impl FileStamp {
    fn from_metadata(meta: &std::fs::Metadata) -> Self {
        Self {
            device: meta.dev(),
            inode: meta.ino(),
            size: meta.len(),
            modified: (meta.mtime(), meta.mtime_nsec()),
            changed: (meta.ctime(), meta.ctime_nsec()),
        }
    }
    pub fn read(path: &Path) -> Result<Self> {
        let meta = path.symlink_metadata()?;
        ensure!(meta.is_file(), "Expected a regular mod file");
        Ok(Self::from_metadata(&meta))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Identity {
    pub stamp: FileStamp,
    pub sha256: String,
    pub sha512: String,
}
pub fn identity(path: &Path) -> Result<Identity> {
    let mut file = lgm_core::minecraft::plain_file(path, lgm_core::minecraft::JAR_LIMIT)?;
    let stamp = FileStamp::from_metadata(&file.metadata()?);
    let mut sha256 = Sha256::new();
    let mut sha512 = Sha512::new();
    let mut buffer = [0u8; 128 * 1024];
    let mut size = 0u64;
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        size += count as u64;
        ensure!(size <= stamp.size, "Mod file changed while hashing");
        sha256.update(&buffer[..count]);
        sha512.update(&buffer[..count]);
    }
    ensure!(
        size == stamp.size
            && stamp == FileStamp::from_metadata(&file.metadata()?)
            && FileStamp::read(path)? == stamp,
        "Mod file changed while hashing"
    );
    Ok(Identity {
        stamp,
        sha256: format!("{:x}", sha256.finalize()),
        sha512: format!("{:x}", sha512.finalize()),
    })
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MatchedVersion {
    pub project_id: String,
    pub version_id: String,
    pub project_title: Option<String>,
    pub name: String,
    pub version_number: String,
    pub version_type: String,
    pub date_published: String,
    pub game_versions: Vec<String>,
    pub loaders: Vec<String>,
    pub file_name: String,
    pub metadata_warning: Option<String>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    pub sha256: String,
    pub sha512: String,
    pub checked_at: u64,
    pub attempted_at: u64,
    pub version: Option<MatchedVersion>,
    pub error: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub identity: Option<Identity>,
    pub source: Source,
}
impl Record {
    pub fn current(&self, path: &Path) -> bool {
        self.identity
            .as_ref()
            .is_some_and(|id| FileStamp::read(path).is_ok_and(|stamp| stamp == id.stamp))
    }
}

pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric())
}
fn text(value: &str, max: usize) -> Result<()> {
    ensure!(
        !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control),
        "Invalid Modrinth metadata text"
    );
    Ok(())
}
#[derive(Deserialize)]
struct ApiVersion {
    id: String,
    project_id: String,
    name: String,
    version_number: String,
    version_type: String,
    date_published: String,
    game_versions: Vec<String>,
    loaders: Vec<String>,
    files: Vec<ApiFile>,
}
#[derive(Deserialize)]
struct ApiFile {
    hashes: BTreeMap<String, String>,
    filename: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    size: u64,
}

/// Where Modrinth offers a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub url: String,
    pub sha512: String,
    pub size: u64,
}

fn parse_versions(
    bytes: &[u8],
    hashes: &[String],
) -> Result<BTreeMap<String, Option<MatchedVersion>>> {
    let versions: BTreeMap<String, ApiVersion> =
        serde_json::from_slice(bytes).context("Invalid Modrinth version response")?;
    ensure!(versions.len() <= hashes.len(), "Too many Modrinth matches");
    let mut result: BTreeMap<_, _> = hashes.iter().map(|h| (h.clone(), None)).collect();
    for (hash, v) in versions {
        ensure!(
            result.contains_key(&hash),
            "Modrinth returned an unrequested hash"
        );
        ensure!(
            valid_id(&v.id) && valid_id(&v.project_id),
            "Invalid Modrinth identity"
        );
        for value in [&v.name, &v.version_number, &v.date_published] {
            text(value, 512)?;
        }
        ensure!(
            ["release", "beta", "alpha"].contains(&v.version_type.as_str()),
            "Invalid Modrinth release channel"
        );
        ensure!(
            v.game_versions.len() <= 1000 && v.loaders.len() <= 100 && v.files.len() <= 1000,
            "Oversized Modrinth metadata"
        );
        for value in v.game_versions.iter().chain(&v.loaders) {
            text(value, 128)?;
        }
        let files: Vec<_> = v
            .files
            .iter()
            .filter(|f| f.hashes.get("sha512") == Some(&hash))
            .collect();
        ensure!(
            files.len() == 1,
            "Modrinth result does not contain exactly one matching file"
        );
        text(&files[0].filename, 512)?;
        result.insert(
            hash,
            Some(MatchedVersion {
                project_id: v.project_id,
                version_id: v.id,
                project_title: None,
                name: v.name,
                version_number: v.version_number,
                version_type: v.version_type,
                date_published: v.date_published,
                game_versions: v.game_versions,
                loaders: v.loaders,
                file_name: files[0].filename.clone(),
                metadata_warning: None,
            }),
        );
    }
    Ok(result)
}
fn parse_projects(bytes: &[u8], ids: &[String]) -> Result<BTreeMap<String, String>> {
    #[derive(Deserialize)]
    struct Project {
        id: String,
        title: String,
    }
    let projects: Vec<Project> =
        serde_json::from_slice(bytes).context("Invalid Modrinth project response")?;
    ensure!(projects.len() <= ids.len(), "Too many Modrinth projects");
    let mut result = BTreeMap::new();
    for p in projects {
        ensure!(
            ids.contains(&p.id),
            "Modrinth returned an unrequested project"
        );
        text(&p.title, 512)?;
        ensure!(
            result.insert(p.id, p.title).is_none(),
            "Duplicate Modrinth project"
        );
    }
    Ok(result)
}

pub struct Api {
    client: reqwest::Client,
    endpoint: String,
    next_request: Instant,
    retry_at: Arc<AtomicU64>,
}
impl Api {
    pub fn new() -> Result<Self> {
        let mut api = Self::at("https://api.modrinth.com/v2")?;
        api.retry_at = RETRY_AT.get_or_init(|| Arc::new(AtomicU64::new(0))).clone();
        Ok(api)
    }
    pub(crate) fn at(endpoint: &str) -> Result<Self> {
        Ok(Self {
            client: reqwest::Client::builder()
                .user_agent(concat!(
                    "astraea-oss/LGMod/",
                    env!("CARGO_PKG_VERSION"),
                    " (https://github.com/astraea-oss/LGMod)"
                ))
                .timeout(Duration::from_secs(20))
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            endpoint: endpoint.into(),
            next_request: Instant::now(),
            retry_at: Arc::new(AtomicU64::new(0)),
        })
    }
    async fn read(&mut self, request: reqwest::RequestBuilder) -> Result<Vec<u8>> {
        let now = lgm_core::minecraft_session::now();
        ensure!(
            now >= self.retry_at.load(Ordering::SeqCst),
            "Modrinth rate limit reached; try again later"
        );
        tokio::time::sleep(self.next_request.saturating_duration_since(Instant::now())).await;
        self.next_request = Instant::now() + Duration::from_millis(250);
        let mut response = request
            .send()
            .await
            .context("Cannot connect to Modrinth; try again later")?;
        if response.status().as_u16() == 429
            || response
                .headers()
                .get("x-ratelimit-remaining")
                .is_some_and(|v| v == "0")
        {
            let reset = response
                .headers()
                .get("x-ratelimit-reset")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(60)
                .clamp(1, 3600);
            self.retry_at
                .fetch_max(lgm_core::minecraft_session::now() + reset, Ordering::SeqCst);
        }
        ensure!(
            response.status().is_success(),
            "Modrinth returned HTTP {}; try again later",
            response.status()
        );
        ensure!(
            response.content_length().unwrap_or(0) <= MAX_RESPONSE as u64,
            "Modrinth response too large"
        );
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            ensure!(
                bytes.len() + chunk.len() <= MAX_RESPONSE,
                "Modrinth response too large"
            );
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }
    pub async fn lookup(
        &mut self,
        hashes: &[String],
    ) -> Result<BTreeMap<String, Option<MatchedVersion>>> {
        ensure!(
            !hashes.is_empty()
                && hashes.len() <= BATCH_SIZE
                && hashes
                    .iter()
                    .all(|h| h.len() == 128 && h.bytes().all(|b| b.is_ascii_hexdigit())),
            "Invalid Modrinth hash batch"
        );
        let request = self
            .client
            .post(format!("{}/version_files", self.endpoint))
            .json(&serde_json::json!({"hashes":hashes,"algorithm":"sha512"}));
        let mut versions = parse_versions(&self.read(request).await?, hashes)?;
        let ids: Vec<_> = versions
            .values()
            .flatten()
            .map(|v| v.project_id.clone())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        if !ids.is_empty() {
            let request = self
                .client
                .get(format!("{}/projects", self.endpoint))
                .query(&[("ids", serde_json::to_string(&ids)?)]);
            let titles = match self.read(request).await {
                Ok(bytes) => parse_projects(&bytes, &ids),
                Err(error) => Err(error),
            };
            for version in versions.values_mut().flatten() {
                match &titles {
                    Ok(titles) => {
                        version.project_title = titles.get(&version.project_id).cloned();
                        if version.project_title.is_none() { version.metadata_warning = Some("Project details are unavailable; the file/version hash match is confirmed.".into()); }
                    }
                    Err(_) => version.metadata_warning = Some("Project details could not be refreshed; the file/version hash match is confirmed.".into()),
                }
            }
        }
        Ok(versions)
    }

    /// Files with exactly these contents, by lowercase SHA-1. Hashes Modrinth
    /// does not know are absent.
    pub async fn find(&mut self, sha1: &[String]) -> Result<BTreeMap<String, Offer>> {
        let mut found = BTreeMap::new();
        for hashes in sha1.chunks(BATCH_SIZE) {
            let request = self
                .client
                .post(format!("{}/version_files", self.endpoint))
                .json(&serde_json::json!({"hashes": hashes, "algorithm": "sha1"}));
            let versions: BTreeMap<String, ApiVersion> =
                serde_json::from_slice(&self.read(request).await?)
                    .context("Invalid Modrinth version response")?;
            for (hash, version) in versions {
                let file = version.files.into_iter().find(|file| {
                    file.hashes
                        .get("sha1")
                        .is_some_and(|sha1| sha1.eq_ignore_ascii_case(&hash))
                });
                if let Some(mut file) = file
                    && let Some(sha512) = file.hashes.remove("sha512")
                {
                    found.insert(
                        hash.to_ascii_lowercase(),
                        Offer {
                            url: file.url,
                            sha512,
                            size: file.size,
                        },
                    );
                }
            }
        }
        Ok(found)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::{io::Write, net::TcpListener, thread};

    pub fn version(hash: &str) -> Value {
        json!({"id":"Version1","project_id":"Project1","name":"Fixture release","version_number":"1.0.0","version_type":"release","date_published":"2026-10-21T10:00:00Z","game_versions":["1.21.1"],"loaders":["fabric"],"files":[{"hashes":{"sha512":hash},"filename":"remote-name.jar"}]})
    }

    #[tokio::test]
    #[ignore = "contacts Modrinth anonymously; public metadata only, no payload downloads"]
    async fn live_public_file_hash_identification() {
        let mut api = Api::new().unwrap();
        let request = api
            .client
            .get(format!("{}/project/P7dR8mSH/version", api.endpoint))
            .query(&[
                ("game_versions", "[\"1.21.1\"]"),
                ("loaders", "[\"fabric\"]"),
            ]);
        let bytes = api.read(request).await.unwrap();
        let versions: Vec<ApiVersion> = serde_json::from_slice(&bytes).unwrap();
        let expected = versions.first().unwrap();
        let hash = expected.files[0].hashes.get("sha512").unwrap();
        let result = api.lookup(std::slice::from_ref(hash)).await.unwrap();
        let matched = result[hash].as_ref().unwrap();
        assert_eq!(matched.project_id, "P7dR8mSH");
        assert_eq!(matched.version_id, expected.id);
        assert_eq!(matched.version_number, expected.version_number);
        assert!(matched.project_title.is_some());
        assert!(matched.metadata_warning.is_none());
    }
    pub fn server(
        responses: Vec<(u16, String, String)>,
    ) -> (String, thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let handle = thread::spawn(move || {
            let mut requests = Vec::new();
            for (status, headers, body) in responses {
                let deadline = Instant::now() + Duration::from_secs(5);
                let mut socket = loop {
                    match listener.accept() {
                        Ok((socket, _)) => break socket,
                        Err(error)
                            if error.kind() == std::io::ErrorKind::WouldBlock
                                && Instant::now() < deadline =>
                        {
                            thread::sleep(Duration::from_millis(5))
                        }
                        Err(error) => panic!("Fixture did not receive its request: {error}"),
                    }
                };
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                socket
                    .set_write_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut bytes = Vec::new();
                loop {
                    let mut buffer = [0u8; 4096];
                    let count = socket.read(&mut buffer).unwrap();
                    assert_ne!(count, 0);
                    bytes.extend_from_slice(&buffer[..count]);
                    if let Some(end) = bytes.windows(4).position(|b| b == b"\r\n\r\n") {
                        let header = String::from_utf8_lossy(&bytes[..end]).to_ascii_lowercase();
                        let length = header
                            .lines()
                            .find_map(|line| {
                                line.strip_prefix("content-length:")
                                    .and_then(|v| v.trim().parse::<usize>().ok())
                            })
                            .unwrap_or(0);
                        if bytes.len() >= end + 4 + length {
                            break;
                        }
                    }
                    assert!(bytes.len() < 100_000);
                }
                requests.push(String::from_utf8(bytes).unwrap());
                let _ = write!(
                    socket,
                    "HTTP/1.1 {status} Fixture\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",
                    body.len()
                );
            }
            requests
        });
        (endpoint, handle)
    }

    #[test]
    fn hash_lookup_accepts_only_requested_exact_file_bytes_and_bounded_metadata() {
        let hash = "a".repeat(128);
        let missing = "b".repeat(128);
        let body = json!({hash.clone():version(&hash)});
        let parse = |body: &Value| {
            parse_versions(
                &serde_json::to_vec(body).unwrap(),
                &[hash.clone(), missing.clone()],
            )
        };
        let result = parse(&body).unwrap();
        assert!(result[&hash].is_some());
        assert!(result[&missing].is_none());
        let mut bad = body.clone();
        bad[&hash]["files"][0]["hashes"]["sha512"] = missing.clone().into();
        assert!(parse(&bad).is_err());
        bad = body.clone();
        bad[&hash]["project_id"] = "../other?target=evil".into();
        assert!(parse(&bad).is_err());
        bad = body.clone();
        bad[&hash]["name"] = "injected\nname".into();
        assert!(parse(&bad).is_err());
        assert!(parse(&json!({"c".repeat(128):version(&hash)})).is_err());
        assert!(parse_versions(b"[]", std::slice::from_ref(&hash)).is_err());
        assert!(
            parse_projects(br#"[{"id":"Other","title":"Wrong"}]"#, &["Project1".into()]).is_err()
        );
    }

    #[test]
    fn file_identity_is_read_only_and_invalidates_replacements_and_symlinks() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("arbitrary-name.jar.disabled");
        std::fs::write(&path, b"same installed bytes").unwrap();
        let first = identity(&path).unwrap();
        let renamed = temp.path().join("unrelated.jar");
        std::fs::rename(&path, &renamed).unwrap();
        assert_eq!(identity(&renamed).unwrap().sha512, first.sha512);
        assert_eq!(std::fs::read(&renamed).unwrap(), b"same installed bytes");
        let record = Record {
            identity: Some(identity(&renamed).unwrap()),
            source: Source::default(),
        };
        assert!(record.current(&renamed));
        std::fs::write(&renamed, b"replacement payload").unwrap();
        assert!(!record.current(&renamed));
        std::os::unix::fs::symlink(&renamed, &path).unwrap();
        assert!(identity(&path).is_err());
        assert!(identity(temp.path()).is_err());
    }

    #[tokio::test]
    async fn http_contract_uses_hash_only_batches_and_retains_confirmed_versions_without_project_details()
     {
        let hash = "a".repeat(128);
        let body = json!({hash.clone():version(&hash)}).to_string();
        let (endpoint, server) = server(vec![
            (200, String::new(), body.clone()),
            (
                200,
                String::new(),
                json!([{"id":"Project1","title":"Fixture project"}]).to_string(),
            ),
        ]);
        let result = Api::at(&endpoint)
            .unwrap()
            .lookup(std::slice::from_ref(&hash))
            .await
            .unwrap();
        assert_eq!(
            result[&hash].as_ref().unwrap().project_title.as_deref(),
            Some("Fixture project")
        );
        let requests = server.join().unwrap();
        assert!(requests[0].starts_with("POST /version_files "));
        assert!(requests[0].contains("astraea-oss/LGMod/"));
        let payload: Value =
            serde_json::from_str(requests[0].split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(payload, json!({"algorithm":"sha512","hashes":[hash]}));
        assert!(requests[1].starts_with("GET /projects?ids="));
        let (endpoint, server) = self::server(vec![
            (200, String::new(), body),
            (503, String::new(), "{}".into()),
        ]);
        let result = Api::at(&endpoint)
            .unwrap()
            .lookup(std::slice::from_ref(&hash))
            .await
            .unwrap();
        assert!(result[&hash].as_ref().unwrap().metadata_warning.is_some());
        server.join().unwrap();
    }

    #[tokio::test]
    async fn http_contract_rejects_redirects_errors_oversized_responses_and_honours_rate_limits() {
        let hashes = vec!["a".repeat(128)];
        for (status, headers, body) in [
            (
                302,
                "Location: http://127.0.0.1:1/unsafe\r\n".into(),
                "{}".into(),
            ),
            (503, String::new(), "{}".into()),
            (200, String::new(), "invalid json".into()),
        ] {
            let (endpoint, server) = server(vec![(status, headers, body)]);
            assert!(Api::at(&endpoint).unwrap().lookup(&hashes).await.is_err());
            server.join().unwrap();
        }
        let (endpoint, server) = server(vec![(
            429,
            "X-Ratelimit-Remaining: 0\r\nX-Ratelimit-Reset: 60\r\n".into(),
            "{}".into(),
        )]);
        let mut api = Api::at(&endpoint).unwrap();
        assert!(api.lookup(&hashes).await.is_err());
        server.join().unwrap();
        assert!(
            api.lookup(&hashes)
                .await
                .unwrap_err()
                .to_string()
                .contains("rate limit")
        );
        let (endpoint, server) =
            self::server(vec![(200, String::new(), " ".repeat(MAX_RESPONSE + 1))]);
        assert!(Api::at(&endpoint).unwrap().lookup(&hashes).await.is_err());
        // The client may close immediately after seeing Content-Length.
        let _ = server.join();
    }
}
