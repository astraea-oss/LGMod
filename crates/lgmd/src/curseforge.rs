//! CurseForge's official API, which only answers with the user's own API key,
//! and the storage of that key.
use crate::{
    accounts::keyring::{CURSEFORGE_KEY, DesktopKeyring, Keyring, KeyringError},
    database::{Database, Storage},
    download::{Client, Refused},
};
use anyhow::{Context, Result, anyhow, bail, ensure};
use lgm_core::{
    credentials::{Redactor, Secret},
    minecraft::plain_file,
    paths::secure_directory,
    session_report::write_atomic,
};
use lgm_proto::daemon as proto;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::Arc,
};

const VARIABLE: &str = "LGMOD_CURSEFORGE_API_KEY";
const REPLY_LIMIT: u64 = 32 << 20;
/// Files or projects per request.
const BATCH: usize = 500;

/// Never logged, returned to a client, or written to the database.
pub struct Keys {
    keyring: Box<dyn Keyring>,
    file: PathBuf,
    database: Arc<Database>,
    redactor: Redactor,
    environment: Option<Secret>,
}

fn valid(key: &str) -> Result<Secret> {
    let key = key.trim();
    ensure!(
        (16..=512).contains(&key.len()) && key.bytes().all(|byte| byte.is_ascii_graphic()),
        "This is not a CurseForge API key"
    );
    Ok(Secret::new(key))
}
fn keyring_error(error: KeyringError) -> anyhow::Error {
    let (KeyringError::Unavailable(detail) | KeyringError::Failed(detail)) = error;
    anyhow!("The CurseForge API key is not accessible. {detail}")
}

impl Keys {
    pub fn new(database: Arc<Database>, data_dir: &Path, redactor: Redactor) -> Self {
        let environment = std::env::var(VARIABLE)
            .ok()
            .filter(|key| !key.trim().is_empty())
            .and_then(|key| {
                valid(&key)
                    .inspect_err(|error| tracing::warn!("{VARIABLE} is ignored: {error}"))
                    .ok()
            });
        Self::with(
            database,
            data_dir,
            redactor,
            Box::new(DesktopKeyring),
            environment,
        )
    }

    fn with(
        database: Arc<Database>,
        data_dir: &Path,
        redactor: Redactor,
        keyring: Box<dyn Keyring>,
        environment: Option<Secret>,
    ) -> Self {
        if let Some(key) = &environment {
            redactor.register(key);
        }
        Self {
            keyring,
            file: data_dir.join("curseforge/api-key.json"),
            database,
            redactor,
            environment,
        }
    }

    #[cfg(test)]
    pub fn fixture(database: Arc<Database>, data_dir: &Path, key: Option<&str>) -> Self {
        Self::with(
            database,
            data_dir,
            Redactor::default(),
            Box::new(crate::accounts::tests::FakeKeyring::default()),
            key.map(Secret::new),
        )
    }

    fn reply(&self) -> Result<proto::CurseForgeKey> {
        let storage = match (&self.environment, self.database.curseforge_key_storage()?) {
            (Some(_), _) => "environment",
            (None, Some(Storage::Keyring)) => "keyring",
            (None, Some(Storage::File)) => "file",
            (None, None) => "",
        };
        Ok(proto::CurseForgeKey {
            storage: storage.into(),
            ..Default::default()
        })
    }

    /// Never contacts the keyring, which could ask the user for a password.
    pub fn status(&self) -> Result<proto::CurseForgeKey> {
        self.reply()
    }

    pub async fn set(
        &self,
        request: proto::SetCurseForgeKeyRequest,
    ) -> Result<proto::CurseForgeKey> {
        if self.environment.is_some() {
            bail!("The key is set by {VARIABLE}; change it there");
        }
        if request.key.trim().is_empty() {
            self.remove().await?;
            return self.reply();
        }
        let key = valid(&request.key)?;
        self.redactor.register(&key);
        let storage = match self.keyring.prepare().await {
            Ok(()) => Storage::Keyring,
            Err(KeyringError::Unavailable(_)) if request.allow_file_storage => Storage::File,
            Err(KeyringError::Unavailable(detail)) => {
                return Ok(proto::CurseForgeKey {
                    storage_confirmation_required: true,
                    detail,
                    ..self.reply()?
                });
            }
            Err(error) => return Err(keyring_error(error)),
        };
        let previous = self.database.curseforge_key_storage()?;
        match storage {
            Storage::Keyring => self
                .keyring
                .store(CURSEFORGE_KEY, &key)
                .await
                .map_err(keyring_error)?,
            Storage::File => {
                secure_directory(self.file.parent().context("Invalid key path")?)?;
                write_atomic(&self.file, &BTreeMap::from([("key", key.expose())]))?;
            }
        }
        self.database.set_curseforge_key_storage(Some(storage))?;
        if previous == Some(Storage::File) && storage == Storage::Keyring {
            self.remove_file()?;
        }
        self.reply()
    }

    fn remove_file(&self) -> Result<()> {
        match fs::remove_file(&self.file) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                Err(error).context("The saved CurseForge API key could not be deleted")
            }
            _ => Ok(()),
        }
    }

    async fn remove(&self) -> Result<()> {
        match self.database.curseforge_key_storage()? {
            Some(Storage::Keyring) => self
                .keyring
                .delete(CURSEFORGE_KEY)
                .await
                .map_err(keyring_error)?,
            Some(Storage::File) => self.remove_file()?,
            None => {}
        }
        self.database.set_curseforge_key_storage(None)
    }

    /// `None` when the user has not given one. A key that exists but cannot be
    /// read is an error, so that nothing quietly goes on without it.
    pub async fn load(&self) -> Result<Option<Secret>> {
        if let Some(key) = &self.environment {
            return Ok(Some(key.clone()));
        }
        let key = match self.database.curseforge_key_storage()? {
            None => return Ok(None),
            Some(Storage::Keyring) => self
                .keyring
                .load(CURSEFORGE_KEY)
                .await
                .map_err(keyring_error)?
                .context(
                    "The CurseForge API key is no longer in the desktop keyring. Enter it again",
                )?,
            Some(Storage::File) => self.read_file()?,
        };
        self.redactor.register(&key);
        Ok(Some(key))
    }

    fn read_file(&self) -> Result<Secret> {
        let file = plain_file(&self.file, 64 << 10)
            .context("The saved CurseForge API key cannot be read. Enter it again")?;
        let metadata = file.metadata()?;
        ensure!(
            metadata.uid() == unsafe { libc::geteuid() } && metadata.mode() & 0o077 == 0,
            "The file with the CurseForge API key must belong to you and be readable by nobody else"
        );
        let mut text = String::new();
        file.take(64 << 10).read_to_string(&mut text)?;
        // The parser's own message could quote the key.
        serde_json::from_str::<BTreeMap<String, String>>(&text)
            .ok()
            .and_then(|mut saved| saved.remove("key"))
            .and_then(|key| valid(&key).ok())
            .context("The file with the CurseForge API key is damaged. Enter the key again")
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteFile {
    pub id: u32,
    #[serde(rename = "modId")]
    pub project_id: u32,
    #[serde(default)]
    pub is_available: Option<bool>,
    pub file_name: String,
    #[serde(default)]
    hashes: Vec<RemoteHash>,
    pub file_length: u64,
    /// Missing where the author does not allow other apps to download it.
    pub download_url: Option<String>,
}
#[derive(Clone, Debug, Deserialize)]
struct RemoteHash {
    value: String,
    algo: u32,
}
impl RemoteFile {
    pub fn sha1(&self) -> Option<String> {
        const SHA1: u32 = 1;
        self.hashes
            .iter()
            .find(|hash| {
                hash.algo == SHA1
                    && hash.value.len() == 40
                    && hash.value.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
            .map(|hash| hash.value.to_ascii_lowercase())
    }
}
#[derive(Clone, Debug, Deserialize)]
pub struct Project {
    pub id: u32,
    pub name: String,
    links: Option<Links>,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Links {
    website_url: Option<String>,
}
impl Project {
    /// The page where the user can download one file.
    pub fn file_page(&self, file_id: u32) -> Option<String> {
        let url = self.links.as_ref()?.website_url.as_ref()?;
        (url.starts_with("https://www.curseforge.com/")
            && url.len() <= 512
            && url
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b":/.-_".contains(&byte)))
        .then(|| format!("{}/files/{file_id}", url.trim_end_matches('/')))
    }
}

#[derive(Clone)]
pub struct Api {
    client: Client,
    endpoint: String,
}

impl Api {
    pub fn official() -> Result<Self> {
        Ok(Self {
            // Alone, so that a redirect cannot take the key anywhere else.
            client: Client::new(&["api.curseforge.com"])?,
            endpoint: "https://api.curseforge.com".into(),
        })
    }
    #[cfg(test)]
    pub fn loopback(endpoint: &str) -> Self {
        Self {
            client: Client::loopback(),
            endpoint: endpoint.into(),
        }
    }

    async fn post<T: serde::de::DeserializeOwned>(
        &self,
        key: &Secret,
        path: &str,
        field: &str,
        ids: &[u32],
    ) -> Result<Vec<T>> {
        #[derive(Deserialize)]
        struct Reply<T> {
            data: Vec<T>,
        }
        let mut all = Vec::new();
        for batch in ids.chunks(BATCH) {
            let body = serde_json::json!({ field: batch });
            let bytes = self
                .client
                .post(
                    &format!("{}{path}", self.endpoint),
                    &body,
                    ("x-api-key", key),
                    REPLY_LIMIT,
                )
                .await
                .map_err(|error| match error.downcast_ref::<Refused>() {
                    Some(refused) if matches!(refused.status.as_u16(), 401 | 403) => {
                        anyhow!("CurseForge refused the API key. Check it, or remove it to import without one")
                    }
                    _ => error,
                })?;
            let reply: Reply<T> =
                serde_json::from_slice(&bytes).context("CurseForge's answer cannot be read")?;
            all.extend(reply.data);
        }
        Ok(all)
    }

    /// In no particular order, and without the files CurseForge does not know.
    pub async fn files(&self, key: &Secret, ids: &[u32]) -> Result<Vec<RemoteFile>> {
        self.post(key, "/v1/mods/files", "fileIds", ids).await
    }
    pub async fn projects(&self, key: &Secret, ids: &[u32]) -> Result<Vec<Project>> {
        self.post(key, "/v1/mods", "modIds", ids).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{accounts::tests::FakeKeyring, minecraft_workspace::tests::setup};
    use std::os::unix::fs::PermissionsExt;

    const KEY: &str = "$2a$10$abcdefghijklmnopqrstuv";

    fn request(key: &str, allow_file_storage: bool) -> proto::SetCurseForgeKeyRequest {
        proto::SetCurseForgeKeyRequest {
            key: key.into(),
            allow_file_storage,
        }
    }

    #[tokio::test]
    async fn the_key_is_kept_in_the_keyring_or_after_consent_in_a_private_file() {
        let (_temp, paths, database, _) = setup();
        let database = Arc::new(database);
        let keyring = FakeKeyring::default();
        let redactor = Redactor::default();
        let keys = Keys::with(
            database.clone(),
            &paths.data_dir,
            redactor.clone(),
            Box::new(keyring.clone()),
            None,
        );
        assert_eq!(keys.status().unwrap().storage, "");
        assert!(keys.load().await.unwrap().is_none());
        assert!(keys.set(request("too short", false)).await.is_err());

        keyring.missing(true);
        let asked = keys.set(request(KEY, false)).await.unwrap();
        assert!(asked.storage_confirmation_required && asked.storage.is_empty());
        assert!(!keys.file.exists());
        let saved = keys.set(request(&format!(" {KEY}\n"), true)).await.unwrap();
        assert_eq!(saved.storage, "file");
        assert_eq!(
            keys.file.metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(keys.load().await.unwrap().unwrap().expose(), KEY);
        assert!(!redactor.redact(&format!("key {KEY}")).contains(KEY));

        keyring.missing(false);
        assert_eq!(
            keys.set(request(KEY, false)).await.unwrap().storage,
            "keyring"
        );
        assert!(!keys.file.exists());
        assert_eq!(keys.load().await.unwrap().unwrap().expose(), KEY);
        // Never as if there were no key.
        keyring.missing(true);
        assert!(keys.load().await.is_err());
        keyring.missing(false);

        for file in walk(&paths.data_dir) {
            assert!(
                !String::from_utf8_lossy(&fs::read(&file).unwrap()).contains(KEY),
                "{}",
                file.display()
            );
        }
        assert_eq!(keys.set(request("", false)).await.unwrap().storage, "");
        assert!(keys.load().await.unwrap().is_none());
    }

    fn walk(root: &Path) -> Vec<PathBuf> {
        fs::read_dir(root)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .flat_map(|path| {
                if path.is_dir() {
                    walk(&path)
                } else {
                    vec![path]
                }
            })
            .collect()
    }
}
