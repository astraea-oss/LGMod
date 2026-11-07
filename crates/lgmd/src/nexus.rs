//! Anonymous, read-only Nexus adapter. No credentials, downloads or game access.
use std::{
    fs::OpenOptions,
    io::Read,
    os::unix::fs::OpenOptionsExt,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use md5::Md5;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const QUERY: &str = "query LGModIdentify($md5s:[String!]!){fileHashes(md5s:$md5s){md5 gameId modFileId fileName modFile{name version mod{name modId category game{domainName}}}}}";
const MAX_RESPONSE: usize = 1024 * 1024;
pub static LOOKUP_LOCK: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
static LAST_LOOKUP: AtomicU64 = AtomicU64::new(0);

pub fn reserve_lookup(now: u64) -> Result<()> {
    reserve_lookup_on(&LAST_LOOKUP, now)
}

fn reserve_lookup_on(last_lookup: &AtomicU64, now: u64) -> Result<()> {
    // Avoid fetch_update's deprecation on newer Rust while retaining MSRV
    // compatibility and an atomic conditional update.
    let mut last = last_lookup.load(Ordering::SeqCst);
    loop {
        ensure!(
            now.saturating_sub(last) >= 5,
            "please wait a few seconds before another Nexus lookup"
        );
        match last_lookup.compare_exchange(last, now, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return Ok(()),
            Err(current) => last = current,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    pub game_domain: String,
    pub mod_id: u64,
    pub file_id: u64,
    pub mod_name: String,
    pub file_name: String,
    pub version: String,
    #[serde(default)]
    pub category: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    pub md5: String,
    pub checked_at: u64,
    pub selected_file_id: u64,
    pub candidates: Vec<Candidate>,
}

impl Source {
    pub fn category(&self) -> Option<&str> {
        let candidate = if self.selected_file_id != 0 {
            self.candidates
                .iter()
                .find(|candidate| candidate.file_id == self.selected_file_id)?
        } else {
            self.display_name()?;
            let first = self.candidates.first()?;
            if !self
                .candidates
                .iter()
                .all(|candidate| candidate.category == first.category)
            {
                return None;
            }
            first
        };
        candidate
            .category
            .as_deref()
            .map(str::trim)
            .filter(|category| !category.is_empty())
    }
    pub fn display_name(&self) -> Option<&str> {
        let candidate = if self.selected_file_id != 0 {
            self.candidates
                .iter()
                .find(|c| c.file_id == self.selected_file_id)?
        } else {
            let first = self.candidates.first()?;
            if !self.candidates.iter().all(|c| {
                c.mod_id == first.mod_id
                    && c.game_domain == first.game_domain
                    && c.mod_name == first.mod_name
            }) {
                return None;
            }
            first
        };
        let name = candidate.mod_name.trim();
        (!name.is_empty()).then_some(name)
    }
}

pub fn selected_match(previous: Option<&Source>, candidates: &[Candidate]) -> u64 {
    match previous {
        Some(source) => candidates
            .iter()
            .find(|c| c.file_id == source.selected_file_id)
            .map_or(0, |c| c.file_id),
        None if candidates.len() == 1 => candidates[0].file_id,
        _ => 0,
    }
}

/// Only the retained archive is read. SHA-256 must still agree with the registry;
/// MD5 is a Nexus lookup key, not a replacement for our content identity.
pub fn archive_md5(root: &Path, sha256: &str, format: &str) -> Result<String> {
    archive_md5_with_cancel(root, sha256, format, || Ok(()))
}

pub fn archive_md5_with_cancel(
    root: &Path,
    sha256: &str,
    format: &str,
    mut check: impl FnMut() -> Result<()>,
) -> Result<String> {
    ensure!(
        sha256.len() == 64 && sha256.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid archive identity"
    );
    ensure!(
        ["zip", "7z", "rar"].contains(&format),
        "unsupported cached archive format"
    );
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(root.join(format!("{sha256}.{format}")))
        .context("cached archive unavailable; re-import the original archive to identify it")?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file() && metadata.len() <= 8 * 1024 * 1024 * 1024,
        "cached archive is not a bounded regular file"
    );
    let mut sha = Sha256::new();
    let mut md5 = Md5::new();
    let mut buffer = [0u8; 128 * 1024];
    let mut size = 0u64;
    loop {
        check()?;
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        size += count as u64;
        ensure!(
            size <= metadata.len(),
            "cached archive changed while reading"
        );
        sha.update(&buffer[..count]);
        md5.update(&buffer[..count]);
    }
    ensure!(
        size == metadata.len() && format!("{:x}", sha.finalize()) == sha256,
        "cached archive failed SHA-256 verification; no lookup sent"
    );
    Ok(format!("{:x}", md5.finalize()))
}

pub async fn lookup(md5: &str) -> Result<Vec<Candidate>> {
    lookup_at("https://api.nexusmods.com/v2/graphql", md5).await
}

async fn lookup_at(endpoint: &str, md5: &str) -> Result<Vec<Candidate>> {
    let mut results = lookup_batch_at(endpoint, vec![md5.to_owned()]).await?;
    Ok(results.remove(md5).unwrap_or_default())
}

pub async fn lookup_batch(
    hashes: Vec<String>,
) -> Result<std::collections::BTreeMap<String, Vec<Candidate>>> {
    lookup_batch_at("https://api.nexusmods.com/v2/graphql", hashes).await
}

async fn lookup_batch_at(
    endpoint: &str,
    hashes: Vec<String>,
) -> Result<std::collections::BTreeMap<String, Vec<Candidate>>> {
    ensure!(
        !hashes.is_empty() && hashes.len() <= 50,
        "invalid Nexus lookup batch size"
    );
    let bytes = graphql_at(endpoint, QUERY, serde_json::json!({"md5s": hashes})).await?;
    parse_batch(&bytes, &hashes)
}

pub async fn graphql(query: &str, variables: serde_json::Value) -> Result<Vec<u8>> {
    graphql_at("https://api.nexusmods.com/v2/graphql", query, variables).await
}

async fn graphql_at(endpoint: &str, query: &str, variables: serde_json::Value) -> Result<Vec<u8>> {
    let client = reqwest::Client::builder()
        .user_agent(concat!("LGMod/", env!("CARGO_PKG_VERSION")))
        .default_headers({
            let mut headers = reqwest::header::HeaderMap::new();
            headers.insert("application-name", "LGMod".parse()?);
            headers.insert("application-version", env!("CARGO_PKG_VERSION").parse()?);
            headers
        })
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let mut response = client
        .post(endpoint)
        .json(&serde_json::json!({"query": query, "variables": variables}))
        .send()
        .await
        .context("Nexus lookup could not connect")?;
    ensure!(
        response.status().is_success(),
        "Nexus lookup returned HTTP {}; try again later",
        response.status()
    );
    ensure!(
        response.content_length().unwrap_or(0) <= MAX_RESPONSE as u64,
        "Nexus response too large"
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            bytes.len() + chunk.len() <= MAX_RESPONSE,
            "Nexus response too large"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn parse_batch(
    bytes: &[u8],
    hashes: &[String],
) -> Result<std::collections::BTreeMap<String, Vec<Candidate>>> {
    let value: serde_json::Value = serde_json::from_slice(bytes).context("invalid Nexus JSON")?;
    if value
        .get("errors")
        .is_some_and(|errors| errors.as_array().is_none_or(|e| !e.is_empty()))
    {
        bail!("Nexus rejected the lookup; saved source information was not changed");
    }
    let rows = value
        .pointer("/data/fileHashes")
        .and_then(|v| v.as_array())
        .context("Nexus response missing fileHashes")?;
    ensure!(rows.len() <= 1000, "too many Nexus hash matches");
    for row in rows.iter().filter(|row| !row.is_null()) {
        ensure!(
            row["md5"]
                .as_str()
                .is_some_and(|md5| hashes.iter().any(|hash| hash.eq_ignore_ascii_case(md5))),
            "Nexus returned an unrequested hash"
        );
    }
    hashes
        .iter()
        .map(|hash| {
            let matching: Vec<_> = rows
                .iter()
                .filter(|row| {
                    row["md5"]
                        .as_str()
                        .is_some_and(|md5| md5.eq_ignore_ascii_case(hash))
                })
                .collect();
            let filtered =
                serde_json::to_vec(&serde_json::json!({"data":{"fileHashes":matching}}))?;
            Ok((hash.clone(), parse(&filtered, hash)?))
        })
        .collect()
}

pub fn parse(bytes: &[u8], md5: &str) -> Result<Vec<Candidate>> {
    let value: serde_json::Value = serde_json::from_slice(bytes).context("invalid Nexus JSON")?;
    if value
        .get("errors")
        .is_some_and(|errors| errors.as_array().is_none_or(|errors| !errors.is_empty()))
    {
        // Do not expose arbitrary upstream error text in logs/UI.
        bail!("Nexus rejected the lookup; saved source information was not changed");
    }
    let rows = value
        .pointer("/data/fileHashes")
        .and_then(|v| v.as_array())
        .context("Nexus response missing fileHashes")?;
    ensure!(rows.len() <= 1000, "too many Nexus hash matches");
    let mut candidates = Vec::new();
    for row in rows {
        if row.is_null() {
            continue;
        }
        ensure!(
            row["md5"]
                .as_str()
                .is_some_and(|v| v.eq_ignore_ascii_case(md5)),
            "Nexus returned a different hash"
        );
        // One hash may occur in several games. Never attribute another game.
        let game_id = row["gameId"].as_u64().context("invalid Nexus game ID")?;
        if game_id != 3333 {
            continue;
        }
        if row["modFile"].is_null() {
            continue;
        } // unavailable/deleted file
        let file = &row["modFile"];
        let domain = file
            .pointer("/mod/game/domainName")
            .and_then(|v| v.as_str())
            .context("Nexus match missing game domain")?;
        ensure!(domain == "cyberpunk2077", "Nexus game identity disagrees");
        let text = |v: &serde_json::Value| -> Result<String> {
            let text = v.as_str().context("Nexus match missing text field")?;
            ensure!(
                text.len() <= 4096 && !text.chars().any(char::is_control),
                "invalid Nexus text"
            );
            Ok(text.to_owned())
        };
        let candidate = Candidate {
            game_domain: domain.into(),
            mod_id: file["mod"]["modId"]
                .as_u64()
                .filter(|id| *id > 0)
                .context("invalid Nexus mod ID")?,
            file_id: row["modFileId"]
                .as_u64()
                .filter(|id| *id > 0)
                .context("invalid Nexus file ID")?,
            mod_name: text(&file["mod"]["name"])?,
            file_name: text(&row["fileName"])?,
            version: text(&file["version"])?,
            category: file["mod"]
                .get("category")
                .filter(|value| !value.is_null())
                .map(text)
                .transpose()?,
        };
        if let Some(existing) = candidates
            .iter()
            .find(|c: &&Candidate| c.file_id == candidate.file_id)
        {
            ensure!(*existing == candidate, "conflicting Nexus file identities");
        } else {
            candidates.push(candidate);
        }
    }
    candidates.sort_by_key(|c| (c.mod_id, c.file_id));
    Ok(candidates)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_reservation_preserves_spacing_and_rejects_clock_rollback() {
        let last = AtomicU64::new(100);
        for now in [0, 99, 100, 104] {
            assert!(reserve_lookup_on(&last, now).is_err());
            assert_eq!(last.load(Ordering::SeqCst), 100);
        }
        reserve_lookup_on(&last, 105).unwrap();
        assert_eq!(last.load(Ordering::SeqCst), 105);
        assert!(reserve_lookup_on(&last, 109).is_err());
        reserve_lookup_on(&last, 110).unwrap();
    }

    #[test]
    fn concurrent_lookup_reservations_allow_only_one_request_per_slot() {
        let last = AtomicU64::new(100);
        let barrier = std::sync::Barrier::new(8);
        let accepted = std::thread::scope(|scope| {
            let threads = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        reserve_lookup_on(&last, 105).is_ok()
                    })
                })
                .collect::<Vec<_>>();
            threads
                .into_iter()
                .map(|thread| usize::from(thread.join().unwrap()))
                .sum::<usize>()
        });
        assert_eq!(accepted, 1);
        assert_eq!(last.load(Ordering::SeqCst), 105);
    }

    #[test]
    fn display_names_and_revoked_choices_survive_reidentification() {
        let first = Candidate {
            game_domain: "cyberpunk2077".into(),
            mod_id: 7780,
            file_id: 1,
            mod_name: "Codeware".into(),
            file_name: "Codeware-123-1-2.zip".into(),
            version: "1.2".into(),
            category: Some("Modders Resources".into()),
        };
        let mut second = first.clone();
        second.file_id = 2;
        let mut source = Source {
            md5: "a".repeat(32),
            checked_at: 42,
            selected_file_id: 0,
            candidates: vec![first.clone(), second],
        };
        assert_eq!(source.display_name(), Some("Codeware"));
        assert_eq!(source.category(), Some("Modders Resources"));
        source.candidates[1].category = Some("Utilities".into());
        assert_eq!(source.category(), None);
        assert_eq!(
            selected_match(Some(&source), std::slice::from_ref(&first)),
            0
        );
        assert_eq!(selected_match(None, std::slice::from_ref(&first)), 1);
        source.candidates[1].mod_id = 9;
        source.candidates[1].mod_name = "Different mod".into();
        assert_eq!(source.display_name(), None);
        source.selected_file_id = 2;
        assert_eq!(source.category(), Some("Utilities"));
        assert_eq!(source.display_name(), Some("Different mod"));
        assert_eq!(selected_match(Some(&source), &source.candidates), 2);
        assert_eq!(
            selected_match(Some(&source), std::slice::from_ref(&first)),
            0
        );
    }
    fn row(game: u64, file_id: u64) -> serde_json::Value {
        serde_json::json!({"md5":"abc", "gameId":game,"modFileId":file_id,"fileName":"example.zip","modFile":{"version":"1.2","mod":{"modId":7780,"name":"Codeware","game":{"domainName":"cyberpunk2077"}}}})
    }

    #[test]
    fn category_metadata_is_validated_and_old_cached_sources_remain_readable() {
        let mut value = row(3333, 1);
        value["modFile"]["mod"]["category"] = serde_json::json!("Armour and Clothing");
        let encode = |value| {
            serde_json::to_vec(&serde_json::json!({"data":{"fileHashes":[value]}})).unwrap()
        };
        let candidates = parse(&encode(value.clone()), "abc").unwrap();
        assert_eq!(
            candidates[0].category.as_deref(),
            Some("Armour and Clothing")
        );
        let mut legacy = serde_json::to_value(&candidates[0]).unwrap();
        legacy.as_object_mut().unwrap().remove("category");
        let legacy: Candidate = serde_json::from_value(legacy).unwrap();
        assert!(legacy.category.is_none());
        value["modFile"]["mod"]["category"] = serde_json::Value::Null;
        assert!(
            parse(&encode(value.clone()), "abc").unwrap()[0]
                .category
                .is_none()
        );
        value["modFile"]["mod"]["category"] = serde_json::json!("bad\ncategory");
        assert!(parse(&encode(value), "abc").is_err());
    }
    fn response(rows: Vec<serde_json::Value>) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({"data":{"fileHashes": rows}})).unwrap()
    }
    #[test]
    fn contract_handles_missing_unique_multiple_and_cross_game_results() {
        assert!(parse(&response(vec![]), "abc").unwrap().is_empty());
        let rows = vec![
            row(3333, 1),
            row(3333, 1),
            row(1704, 4),
            serde_json::Value::Null,
        ];
        assert_eq!(parse(&response(rows), "abc").unwrap().len(), 1);
        assert_eq!(
            parse(&response(vec![row(3333, 2), row(3333, 1)]), "abc")
                .unwrap()
                .len(),
            2
        );
        assert!(parse(&response(vec![row(3333, 1)]), "different").is_err());
        assert!(
            parse(
                br#"{"errors":[{"message":"failure"}],"data":{"fileHashes":[]}}"#,
                "abc"
            )
            .is_err()
        );
        assert!(parse(br#"{"data":{"fileHashes":null}}"#, "abc").is_err());
        let mut invalid = row(3333, 1);
        invalid["modFile"]["mod"]["game"]["domainName"] = "skyrim".into();
        assert!(parse(&response(vec![invalid]), "abc").is_err());
    }

    #[test]
    fn batch_contract_maps_unordered_and_missing_hashes_without_cross_attribution() {
        let first = row(3333, 1);
        let mut second = row(3333, 2);
        second["md5"] = "def".into();
        let matches = parse_batch(
            &response(vec![second, first]),
            &["abc".into(), "def".into(), "missing".into()],
        )
        .unwrap();
        assert_eq!(matches["abc"][0].file_id, 1);
        assert_eq!(matches["def"][0].file_id, 2);
        assert!(matches["missing"].is_empty());
        assert!(parse_batch(&response(vec![row(3333, 1)]), &["different".into()]).is_err());
    }
    #[test]
    fn archive_identity_is_checked_before_lookup() {
        let root = tempfile::tempdir().unwrap();
        let hash = format!("{:x}", Sha256::digest(b"archive"));
        let path = root.path().join(format!("{hash}.zip"));
        std::fs::write(&path, b"archive").unwrap();
        assert_eq!(
            archive_md5(root.path(), &hash, "zip").unwrap(),
            format!("{:x}", Md5::digest(b"archive"))
        );
        std::fs::write(&path, b"changed").unwrap();
        assert!(archive_md5(root.path(), &hash, "zip").is_err());
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", &path).unwrap();
        assert!(archive_md5(root.path(), &hash, "zip").is_err());
        assert!(archive_md5(root.path(), "../bad", "zip").is_err());
    }

    #[tokio::test]
    async fn http_contract_rejects_errors_redirects_and_oversized_responses() {
        use std::{io::Write, net::TcpListener};
        for (status, body, extra, succeeds) in [
            (
                "200 OK",
                String::from_utf8(response(vec![row(3333, 1)])).unwrap(),
                "",
                true,
            ),
            (
                "200 OK",
                "{\"errors\":[{\"message\":\"unavailable\"}]}".into(),
                "",
                false,
            ),
            ("429 Too Many Requests", "".into(), "", false),
            (
                "302 Found",
                "".into(),
                "Location: https://example.com/\r\n",
                false,
            ),
            ("200 OK", "x".repeat(MAX_RESPONSE + 1), "", false),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let task = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut request = Vec::new();
                let mut buffer = [0u8; 4096];
                loop {
                    let n = stream.read(&mut buffer).unwrap();
                    assert!(n > 0);
                    request.extend_from_slice(&buffer[..n]);
                    if let Some(end) = request.windows(4).position(|v| v == b"\r\n\r\n") {
                        let header = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
                        let length: usize = header
                            .lines()
                            .find_map(|line| line.strip_prefix("content-length:"))
                            .unwrap()
                            .trim()
                            .parse()
                            .unwrap();
                        if request.len() >= end + 4 + length {
                            break;
                        }
                    }
                }
                let request = String::from_utf8(request).unwrap();
                assert!(request.contains("LGModIdentify") && request.contains("abc"));
                assert!(!request.to_lowercase().contains("apikey:"));
                let header = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Type: application/json\r\n{extra}Connection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(body.as_bytes());
            });
            assert_eq!(lookup_at(&endpoint, "abc").await.is_ok(), succeeds);
            task.join().unwrap();
        }
    }

    #[tokio::test]
    #[ignore = "contacts Nexus anonymously; explicit network contract smoke test"]
    async fn live_anonymous_known_archive_lookups() {
        for (md5, mod_id, file_id) in [
            ("6b4a8689d604cde7f3066fb55e197f48", 3518, 63684),
            ("b95025d0543f842d67d00db3ac1d3a8f", 7780, 161780),
            ("3eb3987d19f7da23592821fb4e2a7a1e", 9450, 114378),
        ] {
            let candidates = lookup(md5).await.unwrap();
            assert!(
                candidates
                    .iter()
                    .any(|c| c.mod_id == mod_id && c.file_id == file_id)
            );
        }
        assert!(
            lookup("00000000000000000000000000000000")
                .await
                .unwrap()
                .is_empty()
        );
    }
}
