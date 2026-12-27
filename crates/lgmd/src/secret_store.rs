//! Where secrets are kept: the desktop keyring, or an owner-only file per secret
//! after the user explicitly allowed it.
use std::{
    collections::BTreeMap,
    fs,
    io::{ErrorKind, Read},
    os::unix::fs::MetadataExt,
    path::PathBuf,
};

use anyhow::{Context, Result, ensure};
use lgm_core::{
    credentials::Secret, minecraft::plain_file, paths::secure_directory,
    session_report::write_atomic,
};

use crate::{
    database::Storage,
    keyring::{Keyring, KeyringError},
};

const LARGEST_FILE: u64 = 64 * 1024;

/// Names one secret in both places. Changing any of these loses saved secrets.
pub struct Place<'a> {
    pub keyring_id: &'a str,
    pub file: PathBuf,
    /// The file is a JSON object with only this field.
    pub field: &'static str,
}

#[derive(Debug)]
pub enum StoreError {
    Keyring(KeyringError),
    File(anyhow::Error),
}
impl From<KeyringError> for StoreError {
    fn from(error: KeyringError) -> Self {
        Self::Keyring(error)
    }
}
impl From<anyhow::Error> for StoreError {
    fn from(error: anyhow::Error) -> Self {
        Self::File(error)
    }
}

pub struct SecretStore {
    keyring: Box<dyn Keyring>,
}

impl SecretStore {
    pub fn new(keyring: Box<dyn Keyring>) -> Self {
        Self { keyring }
    }

    /// `Unavailable` means only the file fallback is left.
    pub async fn prepare_keyring(&self) -> Result<(), KeyringError> {
        self.keyring.prepare().await
    }

    pub async fn store(
        &self,
        storage: Storage,
        place: &Place<'_>,
        secret: &Secret,
    ) -> Result<(), StoreError> {
        match storage {
            Storage::Keyring => self.keyring.store(place.keyring_id, secret).await?,
            Storage::File => write(place, secret)?,
        }
        Ok(())
    }

    pub async fn load(
        &self,
        storage: Storage,
        place: &Place<'_>,
    ) -> Result<Option<Secret>, StoreError> {
        Ok(match storage {
            Storage::Keyring => self.keyring.load(place.keyring_id).await?,
            Storage::File => read(place)?,
        })
    }

    pub async fn delete(&self, storage: Storage, place: &Place<'_>) -> Result<(), StoreError> {
        match storage {
            Storage::Keyring => self.keyring.delete(place.keyring_id).await?,
            Storage::File => match fs::remove_file(&place.file) {
                Err(error) if error.kind() != ErrorKind::NotFound => {
                    return Err(StoreError::File(error.into()));
                }
                _ => {}
            },
        }
        Ok(())
    }
}

fn write(place: &Place, secret: &Secret) -> Result<()> {
    secure_directory(place.file.parent().context("Invalid secret path")?)?;
    write_atomic(
        &place.file,
        &BTreeMap::from([(place.field, secret.expose())]),
    )
}

fn read(place: &Place) -> Result<Option<Secret>> {
    let file = match plain_file(&place.file, LARGEST_FILE) {
        Err(error)
            if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|error| error.kind() == ErrorKind::NotFound) =>
        {
            return Ok(None);
        }
        result => result?,
    };
    let metadata = file.metadata()?;
    ensure!(
        metadata.uid() == unsafe { libc::geteuid() } && metadata.mode() & 0o077 == 0,
        "its file must belong to you and be readable by nobody else"
    );
    let mut bytes = Vec::new();
    file.take(LARGEST_FILE).read_to_end(&mut bytes)?;
    // The parser's own message could quote the secret.
    serde_json::from_slice::<BTreeMap<String, String>>(&bytes)
        .ok()
        .and_then(|mut saved| saved.remove(place.field))
        .map(|secret| Some(Secret::new(secret)))
        .context("its file is damaged")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keyring::tests::FakeKeyring;
    use std::os::unix::fs::PermissionsExt;

    /// The files as LGMod has always written them.
    #[tokio::test]
    async fn saved_files_stay_readable_and_are_kept_private() {
        let temp = tempfile::tempdir().unwrap();
        let store = SecretStore::new(Box::new(FakeKeyring::default()));
        for (field, text) in [
            ("refreshToken", r#"{"refreshToken":"saved before"}"#),
            ("key", "{\n  \"key\": \"saved before\"\n}"),
        ] {
            let place = Place {
                keyring_id: "id",
                file: temp.path().join(field).join("secret.json"),
                field,
            };
            assert_eq!(store.load(Storage::File, &place).await.unwrap(), None);
            fs::create_dir_all(place.file.parent().unwrap()).unwrap();
            fs::write(&place.file, text).unwrap();
            fs::set_permissions(&place.file, fs::Permissions::from_mode(0o644)).unwrap();
            assert!(store.load(Storage::File, &place).await.is_err());
            fs::set_permissions(&place.file, fs::Permissions::from_mode(0o600)).unwrap();
            let saved = store.load(Storage::File, &place).await.unwrap().unwrap();
            assert_eq!(saved.expose(), "saved before");

            store
                .store(Storage::File, &place, &Secret::new("saved now"))
                .await
                .unwrap();
            let written: serde_json::Value =
                serde_json::from_slice(&fs::read(&place.file).unwrap()).unwrap();
            assert_eq!(written, serde_json::json!({ field: "saved now" }));
            assert_eq!(place.file.metadata().unwrap().mode() & 0o777, 0o600);
            store.delete(Storage::File, &place).await.unwrap();
            store.delete(Storage::File, &place).await.unwrap();
            assert!(!place.file.exists());
        }
    }
}
