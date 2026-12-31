//! CurseForge's official API, which only answers with the user's own API key,
//! and the storage of that key.
use crate::{
    database::{Database, Storage},
    download::{Client, Refused},
    keyring::{CURSEFORGE_KEY, DesktopKeyring, Keyring, KeyringError},
    secret_store::{Place, SecretStore, StoreError},
};
use anyhow::{Context, Result, anyhow, bail, ensure};
use lgm_core::{
    child_environment::CURSEFORGE_API_KEY as VARIABLE,
    credentials::{Redactor, Secret},
};
use lgm_proto::daemon as proto;
use serde::Deserialize;
use std::{path::Path, sync::Arc};

const REPLY_LIMIT: u64 = 32 << 20;
/// Files or projects per request.
const BATCH: usize = 500;

/// Never logged, returned to a client, or written to the database.
pub struct Keys {
    secrets: SecretStore,
    place: Place<'static>,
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
fn inaccessible(error: StoreError) -> anyhow::Error {
    let detail = match error {
        StoreError::Keyring(KeyringError::Unavailable(detail) | KeyringError::Failed(detail)) => {
            detail
        }
        StoreError::File(error) => format!("{error:#}"),
    };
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
            secrets: SecretStore::new(keyring),
            place: Place {
                keyring_id: CURSEFORGE_KEY,
                file: data_dir.join("curseforge/api-key.json"),
                field: "key",
            },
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
            Box::new(crate::keyring::tests::FakeKeyring::default()),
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
        let storage = match self.secrets.prepare_keyring().await {
            Ok(()) => Storage::Keyring,
            Err(KeyringError::Unavailable(_)) if request.allow_file_storage => Storage::File,
            Err(KeyringError::Unavailable(detail)) => {
                return Ok(proto::CurseForgeKey {
                    storage_confirmation_required: true,
                    detail,
                    ..self.reply()?
                });
            }
            Err(error) => return Err(inaccessible(error.into())),
        };
        let previous = self.database.curseforge_key_storage()?;
        self.secrets
            .store(storage, &self.place, &key)
            .await
            .map_err(inaccessible)?;
        self.database.set_curseforge_key_storage(Some(storage))?;
        if previous == Some(Storage::File) && storage == Storage::Keyring {
            self.delete(Storage::File).await?;
        }
        self.reply()
    }

    async fn delete(&self, storage: Storage) -> Result<()> {
        self.secrets
            .delete(storage, &self.place)
            .await
            .map_err(inaccessible)
            .context("The saved CurseForge API key could not be deleted")
    }

    async fn remove(&self) -> Result<()> {
        if let Some(storage) = self.database.curseforge_key_storage()? {
            self.delete(storage).await?;
        }
        self.database.set_curseforge_key_storage(None)
    }

    /// `None` when the user has not given one. A key that exists but cannot be
    /// read is an error, so that nothing quietly goes on without it.
    pub async fn load(&self) -> Result<Option<Secret>> {
        if let Some(key) = &self.environment {
            return Ok(Some(key.clone()));
        }
        let Some(storage) = self.database.curseforge_key_storage()? else {
            return Ok(None);
        };
        let key = self
            .secrets
            .load(storage, &self.place)
            .await
            .map_err(inaccessible)?
            .context("The saved CurseForge API key is gone. Enter it again")?;
        let key = valid(key.expose())
            .context("The saved CurseForge API key is damaged. Enter the key again")?;
        self.redactor.register(&key);
        Ok(Some(key))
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
    use crate::{keyring::tests::FakeKeyring, minecraft_workspace::tests::setup};
    use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf};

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
        assert!(!keys.place.file.exists());
        let saved = keys.set(request(&format!(" {KEY}\n"), true)).await.unwrap();
        assert_eq!(saved.storage, "file");
        assert_eq!(
            keys.place.file.metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(keys.load().await.unwrap().unwrap().expose(), KEY);
        assert!(!redactor.redact(&format!("key {KEY}")).contains(KEY));

        keyring.missing(false);
        assert_eq!(
            keys.set(request(KEY, false)).await.unwrap().storage,
            "keyring"
        );
        assert!(!keys.place.file.exists());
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
