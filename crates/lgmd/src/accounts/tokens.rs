//! The refresh token of each account, in the [secret store](SecretStore).
use std::path::{Path, PathBuf};

use lgm_core::credentials::Secret;

use super::error::AuthError;
use crate::{
    database::Storage,
    keyring::{Keyring, KeyringError},
    secret_store::{Place, SecretStore, StoreError},
};

pub struct Tokens {
    secrets: SecretStore,
    directory: PathBuf,
}

impl Tokens {
    pub fn new(keyring: Box<dyn Keyring>, data_dir: &Path) -> Self {
        Self {
            secrets: SecretStore::new(keyring),
            directory: data_dir.join("minecraft-accounts"),
        }
    }

    fn place<'a>(&self, account_id: &'a str) -> Place<'a> {
        Place {
            keyring_id: account_id,
            file: self.directory.join(format!("{account_id}.json")),
            field: "refreshToken",
        }
    }

    /// `Unavailable` means only the file fallback is left.
    pub async fn prepare_keyring(&self) -> Result<(), KeyringError> {
        self.secrets.prepare_keyring().await
    }

    pub async fn store(
        &self,
        storage: Storage,
        account_id: &str,
        token: &Secret,
    ) -> Result<(), AuthError> {
        self.secrets
            .store(storage, &self.place(account_id), token)
            .await
            .map_err(|error| problem("Cannot save the sign-in", error))
    }

    pub async fn load(
        &self,
        storage: Storage,
        account_id: &str,
    ) -> Result<Option<Secret>, AuthError> {
        self.secrets
            .load(storage, &self.place(account_id))
            .await
            .map_err(|error| problem("Cannot read the saved sign-in", error))
    }

    pub async fn delete(&self, storage: Storage, account_id: &str) -> Result<(), AuthError> {
        self.secrets
            .delete(storage, &self.place(account_id))
            .await
            .map_err(|error| problem("Cannot delete the saved sign-in", error))
    }
}

fn problem(what: &str, error: StoreError) -> AuthError {
    AuthError::refused(match error {
        StoreError::Keyring(KeyringError::Unavailable(detail)) => format!(
            "{detail} This account's sign-in is stored there. Start the keyring, then try again."
        ),
        StoreError::Keyring(KeyringError::Failed(detail)) => detail,
        StoreError::File(error) => format!("{what}: {error:#}"),
    })
}
