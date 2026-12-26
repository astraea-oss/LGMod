//! Refresh token storage: the desktop keyring, or an owner-only file per
//! account after the user explicitly allowed it.
use std::{
    fs,
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use lgm_core::credentials::Secret;
use serde::{Deserialize, Serialize};

use super::{
    error::AuthError,
    keyring::{Keyring, KeyringError},
};
use crate::database::Storage;

const LARGEST_TOKEN_FILE: u64 = 64 * 1024;

pub struct Tokens {
    keyring: Box<dyn Keyring>,
    directory: PathBuf,
}

/// Exists only while a token file is written or read.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TokenFile {
    refresh_token: String,
}

impl Tokens {
    pub fn new(keyring: Box<dyn Keyring>, data_dir: &Path) -> Self {
        Self {
            keyring,
            directory: data_dir.join("minecraft-accounts"),
        }
    }

    /// `Unavailable` means only the file fallback is left.
    pub async fn prepare_keyring(&self) -> Result<(), KeyringError> {
        self.keyring.prepare().await
    }

    pub async fn store(
        &self,
        storage: Storage,
        account_id: &str,
        token: &Secret,
    ) -> Result<(), AuthError> {
        match storage {
            Storage::Keyring => self
                .keyring
                .store(account_id, token)
                .await
                .map_err(keyring_problem),
            Storage::File => self
                .write(account_id, token)
                .map_err(|error| AuthError::refused(format!("Cannot save the sign-in: {error:#}"))),
        }
    }

    pub async fn load(
        &self,
        storage: Storage,
        account_id: &str,
    ) -> Result<Option<Secret>, AuthError> {
        match storage {
            Storage::Keyring => self.keyring.load(account_id).await.map_err(keyring_problem),
            Storage::File => self.read(account_id).map_err(|error| {
                AuthError::refused(format!("Cannot read the saved sign-in: {error:#}"))
            }),
        }
    }

    pub async fn delete(&self, storage: Storage, account_id: &str) -> Result<(), AuthError> {
        match storage {
            Storage::Keyring => self
                .keyring
                .delete(account_id)
                .await
                .map_err(keyring_problem),
            Storage::File => match fs::remove_file(self.path(account_id)) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(
                    AuthError::refused(format!("Cannot delete the saved sign-in: {error}")),
                ),
                _ => Ok(()),
            },
        }
    }

    fn path(&self, account_id: &str) -> PathBuf {
        self.directory.join(format!("{account_id}.json"))
    }

    fn write(&self, account_id: &str, token: &Secret) -> Result<()> {
        lgm_core::paths::secure_directory(&self.directory)?;
        lgm_core::session_report::write_atomic(
            &self.path(account_id),
            &TokenFile {
                refresh_token: token.expose().into(),
            },
        )
    }

    fn read(&self, account_id: &str) -> Result<Option<Secret>> {
        let file = match fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.path(account_id))
        {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            result => result?,
        };
        let metadata = file.metadata()?;
        ensure!(
            metadata.is_file()
                && metadata.uid() == unsafe { libc::geteuid() }
                && metadata.mode() & 0o077 == 0,
            "its file must belong to you and be readable by nobody else"
        );
        let mut bytes = Vec::new();
        file.take(LARGEST_TOKEN_FILE).read_to_end(&mut bytes)?;
        // The parser's own message could quote the token.
        let file: TokenFile = serde_json::from_slice(&bytes)
            .ok()
            .context("its file is damaged")?;
        Ok(Some(Secret::new(file.refresh_token)))
    }
}

fn keyring_problem(error: KeyringError) -> AuthError {
    match error {
        KeyringError::Unavailable(detail) => AuthError::refused(format!(
            "{detail} This account's sign-in is stored there. Start the keyring, then try again."
        )),
        KeyringError::Failed(detail) => AuthError::refused(detail),
    }
}
