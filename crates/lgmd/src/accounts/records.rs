//! Account records. Nothing stored here is secret.
use anyhow::{Context, Result, ensure};
use rusqlite::{OptionalExtension, Row, params};

use super::{Database, unix_seconds};

/// Where an account's refresh token is kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Storage {
    Keyring,
    File,
}

impl Storage {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Keyring => "keyring",
            Self::File => "file",
        }
    }
    fn parse(value: &str) -> Self {
        if value == "file" {
            Self::File
        } else {
            Self::Keyring
        }
    }
}

#[derive(Clone, Debug)]
pub struct AccountRecord {
    /// Opaque: keyrings store item attributes unencrypted.
    pub id: String,
    pub profile_id: String,
    pub username: String,
    pub client_id: String,
    pub storage: Storage,
    pub active: bool,
    pub ownership_verified_at: Option<u64>,
}

fn record(row: &Row<'_>) -> rusqlite::Result<AccountRecord> {
    Ok(AccountRecord {
        id: row.get(0)?,
        profile_id: row.get(1)?,
        username: row.get(2)?,
        client_id: row.get(3)?,
        storage: Storage::parse(&row.get::<_, String>(4)?),
        active: row.get(5)?,
        ownership_verified_at: row.get(6)?,
    })
}

const COLUMNS: &str = "id, profile_id, username, client_id, storage, active, ownership_verified_at";

impl Database {
    pub fn minecraft_accounts(&self) -> Result<Vec<AccountRecord>> {
        let connection = self.lock()?;
        let mut statement = connection.prepare(&format!(
            "SELECT {COLUMNS} FROM minecraft_accounts ORDER BY added_at, rowid"
        ))?;
        Ok(statement
            .query_map([], record)?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Adds or replaces the account with this profile and makes it active.
    pub fn save_minecraft_account(&self, account: &AccountRecord) -> Result<()> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        transaction.execute("UPDATE minecraft_accounts SET active = 0", [])?;
        transaction.execute(
            "INSERT INTO minecraft_accounts
                (id, profile_id, username, client_id, storage, active, ownership_verified_at, added_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6, ?7)
             ON CONFLICT(profile_id) DO UPDATE SET
                username = excluded.username, client_id = excluded.client_id,
                storage = excluded.storage, active = 1,
                ownership_verified_at = excluded.ownership_verified_at",
            params![
                account.id,
                account.profile_id,
                account.username,
                account.client_id,
                account.storage.as_str(),
                account.ownership_verified_at,
                unix_seconds()?,
            ],
        )?;
        transaction.commit()?;
        Ok(())
    }

    pub fn set_active_minecraft_account(&self, id: &str) -> Result<()> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        transaction.execute("UPDATE minecraft_accounts SET active = 0", [])?;
        let changed = transaction.execute(
            "UPDATE minecraft_accounts SET active = 1 WHERE id = ?1",
            [id],
        )?;
        ensure!(
            changed == 1,
            "This Minecraft account is no longer signed in"
        );
        transaction.commit()?;
        Ok(())
    }

    pub fn confirm_minecraft_ownership(&self, id: &str, username: &str, at: u64) -> Result<()> {
        self.lock()?.execute(
            "UPDATE minecraft_accounts SET username = ?2, ownership_verified_at = ?3 WHERE id = ?1",
            params![id, username, at],
        )?;
        Ok(())
    }

    pub fn revoke_minecraft_ownership(&self, id: &str) -> Result<()> {
        self.lock()?.execute(
            "UPDATE minecraft_accounts SET ownership_verified_at = NULL WHERE id = ?1",
            [id],
        )?;
        Ok(())
    }

    /// The oldest remaining account takes over when the active one is removed.
    pub fn remove_minecraft_account(&self, id: &str) -> Result<()> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        transaction.execute("DELETE FROM minecraft_accounts WHERE id = ?1", [id])?;
        transaction.execute(
            "UPDATE minecraft_accounts SET active = 1
             WHERE id = (SELECT id FROM minecraft_accounts ORDER BY added_at, rowid LIMIT 1)
               AND NOT EXISTS (SELECT 1 FROM minecraft_accounts WHERE active = 1)",
            [],
        )?;
        transaction.commit()?;
        Ok(())
    }

    pub fn minecraft_client_id(&self) -> Result<Option<String>> {
        self.lock()?
            .query_row(
                "SELECT client_id FROM minecraft_auth_settings WHERE id = 1",
                [],
                |row| row.get(0),
            )
            .optional()
            .context("read the saved Microsoft client ID")
    }

    pub fn save_minecraft_client_id(&self, client_id: Option<&str>) -> Result<()> {
        let connection = self.lock()?;
        match client_id {
            Some(client_id) => connection.execute(
                "INSERT INTO minecraft_auth_settings (id, client_id) VALUES (1, ?1)
                 ON CONFLICT(id) DO UPDATE SET client_id = excluded.client_id",
                [client_id],
            )?,
            None => connection.execute("DELETE FROM minecraft_auth_settings", [])?,
        };
        Ok(())
    }

    /// `None` when the user saved no CurseForge API key.
    pub fn curseforge_key_storage(&self) -> Result<Option<Storage>> {
        self.lock()?
            .query_row(
                "SELECT key_storage FROM curseforge_settings WHERE id = 1",
                [],
                |row| Ok(Storage::parse(&row.get::<_, String>(0)?)),
            )
            .optional()
            .context("read where the CurseForge API key is stored")
    }

    pub fn set_curseforge_key_storage(&self, storage: Option<Storage>) -> Result<()> {
        let connection = self.lock()?;
        match storage {
            Some(storage) => connection.execute(
                "INSERT INTO curseforge_settings (id, key_storage) VALUES (1, ?1)
                 ON CONFLICT(id) DO UPDATE SET key_storage = excluded.key_storage",
                [storage.as_str()],
            )?,
            None => connection.execute("DELETE FROM curseforge_settings", [])?,
        };
        Ok(())
    }
}
