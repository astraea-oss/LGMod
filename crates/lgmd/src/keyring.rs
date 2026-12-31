//! The desktop keyring, reached through the Secret Service D-Bus API.
use std::{collections::HashMap, future::Future, time::Duration};

use lgm_core::credentials::Secret;
use secret_service::{Collection, EncryptionType, Error, Item, SecretService};

/// Starting the provider through D-Bus activation can take a few seconds.
const REPLY_TIMEOUT: Duration = Duration::from_secs(15);
/// The provider asks the user for a password, with no time limit of its own.
const UNLOCK_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug)]
pub enum KeyringError {
    /// There is no keyring to use. Only this may lead to the file fallback,
    /// and only after the user agreed to it.
    Unavailable(String),
    /// A keyring exists but did not do as asked, for example because it is locked.
    Failed(String),
}

/// Stores one secret per id: a refresh token per account, or an API key.
#[tonic::async_trait]
pub trait Keyring: Send + Sync {
    /// Checks that tokens can be stored, asking the user to unlock if needed.
    async fn prepare(&self) -> Result<(), KeyringError>;
    async fn store(&self, account_id: &str, token: &Secret) -> Result<(), KeyringError>;
    async fn load(&self, account_id: &str) -> Result<Option<Secret>, KeyringError>;
    async fn delete(&self, account_id: &str) -> Result<(), KeyringError>;
}

pub struct DesktopKeyring;

/// Stands in place of an account for the user's CurseForge API key.
pub const CURSEFORGE_KEY: &str = "curseforge-api-key";

/// Attributes are stored unencrypted, so they only hold the opaque id.
fn attributes(account_id: &str) -> HashMap<&str, &str> {
    HashMap::from([
        ("application", "lgmod"),
        ("lgmod-minecraft-account", account_id),
    ])
}

fn failure(error: Error) -> KeyringError {
    KeyringError::Failed(match error {
        Error::Prompt | Error::Locked | Error::PromptDisconnected => {
            "The desktop keyring is still locked. Unlock it, then try again.".into()
        }
        error => format!("The desktop keyring reported a problem: {error}"),
    })
}

fn no_answer() -> KeyringError {
    KeyringError::Failed("The desktop keyring did not answer in time.".into())
}

async fn reply<T>(call: impl Future<Output = Result<T, Error>>) -> Result<T, KeyringError> {
    match tokio::time::timeout(REPLY_TIMEOUT, call).await {
        Ok(result) => result.map_err(failure),
        Err(_) => Err(no_answer()),
    }
}

async fn unlocked(call: impl Future<Output = Result<(), Error>>) -> Result<(), KeyringError> {
    match tokio::time::timeout(UNLOCK_TIMEOUT, call).await {
        Ok(result) => result.map_err(failure),
        Err(_) => Err(KeyringError::Failed(
            "The desktop keyring was not unlocked in time. Unlock it, then try again.".into(),
        )),
    }
}

async fn connect() -> Result<SecretService<'static>, KeyringError> {
    match tokio::time::timeout(REPLY_TIMEOUT, SecretService::connect(EncryptionType::Dh)).await {
        Ok(Ok(service)) => Ok(service),
        Ok(Err(error)) => {
            tracing::info!(%error, "no Secret Service is available");
            Err(KeyringError::Unavailable(
                "No desktop keyring is running.".into(),
            ))
        }
        Err(_) => Err(KeyringError::Unavailable(
            "The desktop keyring service did not start in time.".into(),
        )),
    }
}

async fn default_collection<'a>(
    service: &'a SecretService<'static>,
) -> Result<Collection<'a>, KeyringError> {
    let collection =
        match tokio::time::timeout(REPLY_TIMEOUT, service.get_default_collection()).await {
            Ok(Ok(collection)) => collection,
            // A fresh installation can run the service without any keyring in it.
            Ok(Err(Error::NoResult)) => {
                return Err(KeyringError::Unavailable(
                    "The desktop keyring has not been set up yet.".into(),
                ));
            }
            Ok(Err(error)) => return Err(failure(error)),
            Err(_) => return Err(no_answer()),
        };
    if reply(collection.is_locked()).await? {
        unlocked(collection.unlock()).await?;
    }
    Ok(collection)
}

async fn items<'a>(
    service: &'a SecretService<'static>,
    account_id: &str,
) -> Result<Vec<Item<'a>>, KeyringError> {
    let found = reply(service.search_items(attributes(account_id))).await?;
    for item in &found.locked {
        unlocked(item.unlock()).await?;
    }
    Ok(found.unlocked.into_iter().chain(found.locked).collect())
}

#[tonic::async_trait]
impl Keyring for DesktopKeyring {
    async fn prepare(&self) -> Result<(), KeyringError> {
        let service = connect().await?;
        default_collection(&service).await?;
        Ok(())
    }

    async fn store(&self, account_id: &str, token: &Secret) -> Result<(), KeyringError> {
        let service = connect().await?;
        let collection = default_collection(&service).await?;
        reply(collection.create_item(
            if account_id == CURSEFORGE_KEY {
                "LGMod CurseForge API key"
            } else {
                "LGMod Minecraft account"
            },
            attributes(account_id),
            token.expose().as_bytes(),
            true,
            "text/plain",
        ))
        .await?;
        Ok(())
    }

    async fn load(&self, account_id: &str) -> Result<Option<Secret>, KeyringError> {
        let service = connect().await?;
        let items = items(&service, account_id).await?;
        let Some(item) = items.first() else {
            return Ok(None);
        };
        String::from_utf8(reply(item.get_secret()).await?)
            .map(|token| Some(Secret::new(token)))
            .map_err(|_| {
                KeyringError::Failed("The desktop keyring returned a damaged sign-in.".into())
            })
    }

    async fn delete(&self, account_id: &str) -> Result<(), KeyringError> {
        let service = connect().await?;
        for item in items(&service, account_id).await? {
            reply(item.delete()).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };

    /// Stands in for the D-Bus service.
    #[derive(Clone, Default)]
    pub struct FakeKeyring {
        stored: Arc<Mutex<HashMap<String, String>>>,
        missing: Arc<AtomicBool>,
        locked: Arc<AtomicBool>,
    }

    impl FakeKeyring {
        pub fn missing(&self, missing: bool) {
            self.missing.store(missing, Ordering::SeqCst);
        }
        pub fn lock(&self) {
            self.locked.store(true, Ordering::SeqCst);
        }
        pub fn stored(&self, id: &str) -> Option<String> {
            self.stored.lock().unwrap().get(id).cloned()
        }
        pub fn is_empty(&self) -> bool {
            self.stored.lock().unwrap().is_empty()
        }
        fn usable(&self) -> Result<(), KeyringError> {
            if self.missing.load(Ordering::SeqCst) {
                return Err(KeyringError::Unavailable(
                    "No desktop keyring is running.".into(),
                ));
            }
            if self.locked.load(Ordering::SeqCst) {
                return Err(KeyringError::Failed("The keyring is still locked.".into()));
            }
            Ok(())
        }
    }

    #[tonic::async_trait]
    impl Keyring for FakeKeyring {
        async fn prepare(&self) -> Result<(), KeyringError> {
            self.usable()
        }
        async fn store(&self, id: &str, token: &Secret) -> Result<(), KeyringError> {
            self.usable()?;
            self.stored
                .lock()
                .unwrap()
                .insert(id.into(), token.expose().into());
            Ok(())
        }
        async fn load(&self, id: &str) -> Result<Option<Secret>, KeyringError> {
            self.usable()?;
            Ok(self.stored.lock().unwrap().get(id).map(Secret::new))
        }
        async fn delete(&self, id: &str) -> Result<(), KeyringError> {
            self.usable()?;
            self.stored.lock().unwrap().remove(id);
            Ok(())
        }
    }

    /// Run inside a private bus with its own keyring; see docs/minecraft/accounts.md.
    #[tokio::test]
    #[ignore = "needs a private D-Bus session with a Secret Service provider"]
    async fn live_keyring_round_trip() {
        assert_eq!(
            std::env::var("LGMOD_TEST_PRIVATE_KEYRING").as_deref(),
            Ok("1"),
            "refusing to touch the user's own keyring"
        );
        let keyring = DesktopKeyring;
        keyring.prepare().await.unwrap();
        assert_eq!(keyring.load("one").await.unwrap(), None);
        keyring.store("one", &Secret::new("first")).await.unwrap();
        keyring.store("two", &Secret::new("other")).await.unwrap();
        keyring.store("one", &Secret::new("second")).await.unwrap();
        assert_eq!(
            keyring.load("one").await.unwrap(),
            Some(Secret::new("second"))
        );
        keyring.delete("one").await.unwrap();
        assert_eq!(keyring.load("one").await.unwrap(), None);
        assert_eq!(
            keyring.load("two").await.unwrap(),
            Some(Secret::new("other"))
        );
    }

    #[tokio::test]
    #[ignore = "needs DBUS_SESSION_BUS_ADDRESS to point at a missing socket"]
    async fn live_missing_bus_is_unavailable() {
        assert!(matches!(
            DesktopKeyring.prepare().await,
            Err(KeyringError::Unavailable(_))
        ));
    }
}
