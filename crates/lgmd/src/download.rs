//! Bounded, verified HTTPS downloads from a fixed set of official hosts.
use std::{
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use lgm_core::credentials::Secret;
use reqwest::{Response, Url, redirect};
use sha2::Digest;

const REDIRECTS: usize = 5;

/// The hexadecimal digest an official source publishes for a file.
#[derive(Clone, Debug, Eq, PartialEq)]
#[allow(dead_code, reason = "Mojang and Maven publish SHA-1, Modrinth SHA-512")]
pub enum Checksum {
    Sha1(String),
    Sha256(String),
    Sha512(String),
    /// The source publishes none. Only the caller can decide whether the file
    /// is acceptable, and has to check it in some other way.
    Unpublished,
}

/// The server answered, but not with the file.
#[derive(Debug)]
pub struct Refused {
    host: String,
    pub status: reqwest::StatusCode,
}
impl std::fmt::Display for Refused {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{} returned HTTP {}; try again later",
            self.host, self.status
        )
    }
}
impl std::error::Error for Refused {}

enum Hasher {
    Sha1(sha1::Sha1),
    Sha256(sha2::Sha256),
    Sha512(sha2::Sha512),
    None,
}

impl Checksum {
    fn value(&self) -> &str {
        match self {
            Self::Sha1(value) | Self::Sha256(value) | Self::Sha512(value) => value,
            Self::Unpublished => "",
        }
    }
    fn hasher(&self) -> Result<Hasher> {
        let (length, hasher) = match self {
            Self::Sha1(_) => (40, Hasher::Sha1(Default::default())),
            Self::Sha256(_) => (64, Hasher::Sha256(Default::default())),
            Self::Sha512(_) => (128, Hasher::Sha512(Default::default())),
            Self::Unpublished => (0, Hasher::None),
        };
        let value = self.value();
        ensure!(
            value.len() == length && value.bytes().all(|b| b.is_ascii_hexdigit()),
            "The published checksum is not valid"
        );
        Ok(hasher)
    }
}

impl Hasher {
    fn update(&mut self, bytes: &[u8]) {
        match self {
            Self::Sha1(hasher) => hasher.update(bytes),
            Self::Sha256(hasher) => hasher.update(bytes),
            Self::Sha512(hasher) => hasher.update(bytes),
            Self::None => {}
        }
    }
    fn hex(self) -> String {
        match self {
            Self::Sha1(hasher) => format!("{:x}", hasher.finalize()),
            Self::Sha256(hasher) => format!("{:x}", hasher.finalize()),
            Self::Sha512(hasher) => format!("{:x}", hasher.finalize()),
            Self::None => String::new(),
        }
    }
}

/// The hosts one source may use, including those it redirects to.
#[derive(Clone)]
struct Hosts {
    names: Vec<String>,
    scheme: &'static str,
}
impl Hosts {
    fn allow(&self, url: &Url) -> bool {
        url.scheme() == self.scheme
            && url
                .host_str()
                .is_some_and(|host| self.names.iter().any(|name| name == host))
    }
}

/// Cheap to clone; clones share connections.
#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    hosts: Hosts,
}

impl Client {
    pub fn new(hosts: &[&str]) -> Result<Self> {
        Self::build(hosts, "https")
    }

    /// Plain HTTP to this computer, for fixture servers.
    #[cfg(test)]
    pub fn loopback() -> Self {
        Self::build(&["127.0.0.1"], "http").unwrap()
    }

    fn build(names: &[&str], scheme: &'static str) -> Result<Self> {
        let hosts = Hosts {
            names: names.iter().map(|&name| name.into()).collect(),
            scheme,
        };
        let redirects = hosts.clone();
        Ok(Self {
            http: reqwest::Client::builder()
                .user_agent(concat!(
                    "astraea-oss/LGMod/",
                    env!("CARGO_PKG_VERSION"),
                    " (https://github.com/astraea-oss/LGMod)"
                ))
                .connect_timeout(Duration::from_secs(20))
                // Between two reads; a large file may take any time overall.
                .read_timeout(Duration::from_secs(30))
                .redirect(redirect::Policy::custom(move |attempt| {
                    if attempt.previous().len() > REDIRECTS {
                        attempt.error("too many redirects")
                    } else if redirects.allow(attempt.url()) {
                        attempt.follow()
                    } else {
                        attempt.error("redirect to a host that is not allowed")
                    }
                }))
                .build()?,
            hosts,
        })
    }

    /// Whether this source may be asked for an address at all.
    pub fn allows(&self, url: &str) -> bool {
        Url::parse(url).is_ok_and(|url| self.hosts.allow(&url))
    }

    async fn get(&self, url: &str) -> Result<Response> {
        self.send(url, |url| self.http.get(url)).await
    }

    async fn send(
        &self,
        url: &str,
        request: impl FnOnce(Url) -> reqwest::RequestBuilder,
    ) -> Result<Response> {
        let url = Url::parse(url).context("The download address is not valid")?;
        let host = url.host_str().unwrap_or("unknown host").to_owned();
        ensure!(
            self.hosts.allow(&url),
            "Downloads from {host} are not allowed"
        );
        // Redirect targets carry signed addresses, which must not be recorded.
        let response = request(url)
            .send()
            .await
            .map_err(reqwest::Error::without_url)
            .with_context(|| format!("Cannot download from {host}"))?;
        if !response.status().is_success() {
            return Err(Refused {
                host,
                status: response.status(),
            }
            .into());
        }
        Ok(response)
    }

    /// A small document, such as version metadata.
    pub async fn bytes(&self, url: &str, limit: u64) -> Result<Vec<u8>> {
        bounded(self.get(url).await?, limit).await
    }

    /// Asks an API that needs a key. The key travels in a header, which is
    /// marked so that nothing logs it.
    pub async fn post(
        &self,
        url: &str,
        body: &serde_json::Value,
        (header, key): (&'static str, &Secret),
        limit: u64,
    ) -> Result<Vec<u8>> {
        let mut value = reqwest::header::HeaderValue::from_str(key.expose())
            .map_err(|_| anyhow::anyhow!("The API key is not valid"))?;
        value.set_sensitive(true);
        let response = self
            .send(url, |url| {
                self.http.post(url).header(header, value).json(body)
            })
            .await?;
        bounded(response, limit).await
    }

    /// Downloads to `target`, which must not exist, and keeps it only when both
    /// size and checksum match. `limit` is the exact size when it is published.
    /// `progress` receives the bytes so far and can stop the download; dropping
    /// the future stops it too. Neither leaves a partial file.
    pub async fn file(
        &self,
        url: &str,
        checksum: &Checksum,
        limit: Limit,
        target: &Path,
        mut progress: impl FnMut(u64) -> Result<()>,
    ) -> Result<()> {
        let mut hasher = checksum.hasher()?;
        let mut response = self.get(url).await?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(target)
            .with_context(|| format!("create {}", target.display()))?;
        let partial = Partial(Some(target.to_owned()));
        let mut size = 0u64;
        while let Some(chunk) = response.chunk().await.map_err(interrupted)? {
            size += chunk.len() as u64;
            ensure!(
                size <= limit.bytes(),
                "The download is larger than expected"
            );
            hasher.update(&chunk);
            file.write_all(&chunk)?;
            progress(size)?;
        }
        if let Limit::Exactly(expected) = limit {
            ensure!(size == expected, "The download is incomplete");
        }
        if !hasher.hex().eq_ignore_ascii_case(checksum.value()) {
            bail!("The download does not match its published checksum");
        }
        tokio::task::spawn_blocking(move || file.sync_all()).await??;
        partial.keep();
        Ok(())
    }
}

async fn bounded(mut response: Response, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(interrupted)? {
        ensure!(
            (bytes.len() + chunk.len()) as u64 <= limit,
            "The server's answer is too large"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

#[derive(Clone, Copy, Debug)]
pub enum Limit {
    Exactly(u64),
    #[allow(dead_code, reason = "for sources that do not publish a size")]
    AtMost(u64),
}
impl Limit {
    fn bytes(self) -> u64 {
        match self {
            Self::Exactly(bytes) | Self::AtMost(bytes) => bytes,
        }
    }
}

fn interrupted(error: reqwest::Error) -> anyhow::Error {
    anyhow::Error::new(error.without_url()).context("The download was interrupted")
}

struct Partial(Option<PathBuf>);
impl Partial {
    fn keep(mut self) {
        self.0 = None;
    }
}
impl Drop for Partial {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::{
        collections::HashMap,
        io::{Read, Write},
        net::{TcpListener, TcpStream},
        sync::{Arc, Mutex},
        thread,
    };

    pub struct Reply {
        pub status: u16,
        pub headers: String,
        pub body: Vec<u8>,
        /// Sends the body, then neither finishes nor closes the connection.
        pub stall: bool,
    }
    impl Reply {
        pub fn ok(body: impl Into<Vec<u8>>) -> Self {
            Self {
                status: 200,
                headers: String::new(),
                body: body.into(),
                stall: false,
            }
        }
        fn redirect(location: &str) -> Self {
            Self {
                status: 302,
                headers: format!("Location: {location}\r\n"),
                ..Self::ok("")
            }
        }
    }

    /// Answers any number of parallel requests by path, until the test ends.
    pub struct Server {
        pub endpoint: String,
        replies: Arc<Mutex<HashMap<String, Reply>>>,
        requests: Arc<Mutex<Vec<String>>>,
    }
    impl Server {
        pub fn start() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let server = Self {
                endpoint: format!("http://{}", listener.local_addr().unwrap()),
                replies: Default::default(),
                requests: Default::default(),
            };
            let (replies, requests) = (server.replies.clone(), server.requests.clone());
            thread::spawn(move || {
                for socket in listener.incoming().flatten() {
                    let (replies, requests) = (replies.clone(), requests.clone());
                    thread::spawn(move || answer(socket, &replies, &requests));
                }
            });
            server
        }
        /// `path` includes the query. Returns the full address.
        pub fn reply(&self, path: &str, reply: Reply) -> String {
            self.replies.lock().unwrap().insert(path.into(), reply);
            format!("{}{path}", self.endpoint)
        }
        /// The path of each request so far.
        pub fn requests(&self) -> Vec<String> {
            self.requests.lock().unwrap().clone()
        }
    }

    fn answer(
        mut socket: TcpStream,
        replies: &Mutex<HashMap<String, Reply>>,
        requests: &Mutex<Vec<String>>,
    ) {
        let mut bytes = Vec::new();
        let mut buffer = [0u8; 4096];
        while !bytes.windows(4).any(|end| end == b"\r\n\r\n") {
            match socket.read(&mut buffer) {
                Ok(count) if count > 0 => bytes.extend_from_slice(&buffer[..count]),
                _ => return,
            }
        }
        let head = bytes.windows(4).position(|end| end == b"\r\n\r\n").unwrap() + 4;
        let text = String::from_utf8_lossy(&bytes[..head]).into_owned();
        let body = text
            .to_ascii_lowercase()
            .split("content-length: ")
            .nth(1)
            .and_then(|rest| rest.split("\r\n").next()?.parse::<usize>().ok())
            .unwrap_or(0);
        while bytes.len() < head + body {
            match socket.read(&mut buffer) {
                Ok(count) if count > 0 => bytes.extend_from_slice(&buffer[..count]),
                _ => return,
            }
        }
        let path = text.split(' ').nth(1).unwrap().to_owned();
        requests.lock().unwrap().push(path.clone());
        let (head, body, stall) = match replies.lock().unwrap().get(&path) {
            Some(reply) => (
                format!(
                    "HTTP/1.1 {} Fixture\r\nContent-Length: {}\r\nConnection: close\r\n{}\r\n",
                    reply.status,
                    reply.body.len() + usize::from(reply.stall),
                    reply.headers
                ),
                reply.body.clone(),
                reply.stall,
            ),
            None => (
                "HTTP/1.1 404 Fixture\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
                Vec::new(),
                false,
            ),
        };
        let _ = socket.write_all(head.as_bytes());
        let _ = socket.write_all(&body);
        if stall {
            // Until the client gives up.
            let _ = socket.read(&mut buffer);
        }
    }

    // Published digests of the three bytes "abc".
    const SHA1: &str = "a9993e364706816aba3e25717850c26c9cd0d89d";
    const SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    const SHA512: &str = "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f";

    #[tokio::test]
    async fn a_file_is_kept_only_when_its_size_and_checksum_match() {
        let server = Server::start();
        let url = server.reply("/abc", Reply::ok("abc"));
        let moved = server.reply("/moved", Reply::redirect(&url));
        let temp = tempfile::tempdir().unwrap();
        let client = Client::loopback();
        let good = [
            Checksum::Sha1(SHA1.into()),
            Checksum::Sha256(SHA256.to_uppercase()),
            Checksum::Sha512(SHA512.into()),
        ];
        for (index, checksum) in good.iter().enumerate() {
            let target = temp.path().join(index.to_string());
            let mut seen = 0;
            client
                .file(&moved, checksum, Limit::Exactly(3), &target, |bytes| {
                    seen = bytes;
                    Ok(())
                })
                .await
                .unwrap();
            assert_eq!((fs::read(&target).unwrap(), seen), (b"abc".to_vec(), 3));
        }

        let sha256 = || Checksum::Sha256(SHA256.into());
        let target = temp.path().join("bad");
        for (checksum, limit, reason) in [
            (
                Checksum::Sha256("0".repeat(64)),
                Limit::Exactly(3),
                "published checksum",
            ),
            (sha256(), Limit::Exactly(4), "incomplete"),
            (sha256(), Limit::Exactly(2), "larger"),
            (sha256(), Limit::AtMost(2), "larger"),
            (Checksum::Sha1(SHA256.into()), Limit::AtMost(3), "not valid"),
            (
                Checksum::Sha256(String::new()),
                Limit::AtMost(3),
                "not valid",
            ),
        ] {
            let error = client
                .file(&url, &checksum, limit, &target, |_| Ok(()))
                .await
                .unwrap_err();
            assert!(error.to_string().contains(reason), "{reason}: {error:#}");
            assert!(!target.exists(), "{reason}");
        }
        let stopped = client
            .file(&url, &sha256(), Limit::Exactly(3), &target, |_| {
                bail!("stop")
            })
            .await;
        assert!(stopped.is_err() && !target.exists());
    }

    #[tokio::test]
    async fn only_listed_hosts_are_contacted_even_through_redirects() {
        let server = Server::start();
        let port = server.endpoint.rsplit(':').next().unwrap().to_owned();
        // The same server under a name that is not on the list.
        let away = server.reply(
            "/away",
            Reply::redirect(&format!("http://localhost:{port}/secret?signature=abc")),
        );
        let endless = server.reply(
            "/loop",
            Reply::redirect(&format!("{}/loop", server.endpoint)),
        );
        let client = Client::loopback();
        let error = format!("{:#}", client.bytes(&away, 10).await.unwrap_err());
        assert!(!error.contains("signature"), "{error}");
        assert!(client.bytes(&endless, 10).await.is_err());
        assert!(!server.requests().iter().any(|path| path.contains("secret")));

        let https = Client::new(&["127.0.0.1"]).unwrap();
        for url in [away.as_str(), "https://example.org/", "file:///etc/passwd"] {
            let error = https.bytes(url, 10).await.unwrap_err().to_string();
            assert!(error.contains("not allowed"), "{url}: {error}");
        }
    }

    #[tokio::test]
    async fn documents_are_bounded_and_failures_are_explained() {
        let server = Server::start();
        let client = Client::loopback();
        let url = server.reply("/doc", Reply::ok("0123456789"));
        assert_eq!(client.bytes(&url, 10).await.unwrap(), b"0123456789");
        assert!(client.bytes(&url, 9).await.is_err());
        let missing = format!("{}/missing", server.endpoint);
        let error = client.bytes(&missing, 10).await.unwrap_err().to_string();
        assert!(error.contains("HTTP 404"), "{error}");
    }
}
