use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail};
use lgm_core::projection::{ModCandidate, ProjectionGeneration, ProjectionGenerationEntry};
use lgm_core::{archive::ExtractedArchive, steam::GameInstallation};
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};

#[path = "accounts/records.rs"]
mod accounts;
#[path = "configurations.rs"]
mod configurations;
#[cfg(test)]
#[path = "identity_tests.rs"]
mod identity_tests;
#[path = "versions.rs"]
mod versions;
pub use accounts::{AccountRecord, Storage};
pub use configurations::StoredConfiguration;
pub use versions::StoredVersion;

const MIGRATIONS: &[(i64, &str)] = &[
    (2, include_str!("../migrations/0002_games.sql")),
    (3, include_str!("../migrations/0003_mod_registry.sql")),
    (4, include_str!("../migrations/0004_conflict_choices.sql")),
    (
        5,
        include_str!("../migrations/0005_baselines_generations.sql"),
    ),
    (6, include_str!("../migrations/0006_operations.sql")),
    (7, include_str!("../migrations/0007_mod_lifecycle.sql")),
    (8, include_str!("../migrations/0008_import_sources.sql")),
    (9, include_str!("../migrations/0009_sessions.sql")),
    (10, include_str!("../migrations/0010_launches.sql")),
    (11, include_str!("../migrations/0011_settings_resets.sql")),
    (12, include_str!("../migrations/0012_nexus_sources.sql")),
    (13, include_str!("../migrations/0013_display_names.sql")),
    (
        14,
        include_str!("../migrations/0014_legacy_archive_display_names.sql"),
    ),
    (
        15,
        include_str!("../migrations/0015_mod_configurations.sql"),
    ),
    (16, include_str!("../migrations/0016_game_identities.sql")),
    (
        17,
        include_str!("../migrations/0017_minecraft_workspaces.sql"),
    ),
    (18, include_str!("../migrations/0018_nexus_updates.sql")),
    (19, include_str!("../migrations/0019_mod_versions.sql")),
    (20, include_str!("../migrations/0020_minecraft_origins.sql")),
    (21, include_str!("../migrations/0021_operation_owners.sql")),
    (
        23,
        include_str!("../migrations/0023_minecraft_accounts.sql"),
    ),
    (24, include_str!("../migrations/0024_curseforge_key.sql")),
];

#[derive(Clone, Debug)]
pub struct StoredGame {
    pub app_id: String,
    pub name: String,
    pub platform: String,
    pub install_path: String,
    pub build_id: String,
    pub runtime: String,
    pub state: String,
}

#[derive(Clone, Debug)]
pub struct StoredMod {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub version_id: String,
    pub archive_hash: String,
    pub file_count: u32,
    pub metadata: ModMetadata,
}

#[derive(Clone, Debug, Default)]
pub struct ModMetadata {
    pub installed_at: u64,
    pub source_version: String,
    pub nexus_mod_id: u64,
    pub archive_format: String,
    pub nexus_category: String,
    pub nexus_update: Option<crate::nexus_updates::Update>,
    /// Confirmed Nexus version, else a display-only label from the download name.
    pub version_label: String,
    pub version_count: u32,
}

#[derive(Clone, Debug)]
pub struct StoredModFile {
    pub source_path: String,
    pub destination: String,
    pub kind: String,
    pub content_hash: String,
    pub size: u64,
}

pub struct StoredModDetails {
    pub r#mod: StoredMod,
    pub files: Vec<StoredModFile>,
    pub source: Option<StoredImportSource>,
    pub nexus: Option<crate::nexus::Source>,
}

pub struct StoredImportSource {
    pub kind: String,
    pub original_path: String,
    pub original_filename: String,
    pub archive_size: u64,
    pub imported_at: u64,
}

pub struct ManualImportSource<'a> {
    pub path: &'a Path,
    pub archive_size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredConflictProvider {
    pub mod_id: String,
    pub mod_name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredConflict {
    pub destination: String,
    pub winner_mod_id: String,
    pub providers: Vec<StoredConflictProvider>,
}

#[derive(Clone, Debug)]
pub struct StoredBaseline {
    pub id: String,
    pub build_id: String,
    pub install_path: String,
    pub identity_hash: String,
    pub manifest_path: String,
    pub file_count: u64,
    pub total_size: u64,
}

pub struct PreparationInput {
    pub game: StoredGame,
    pub candidates: Vec<ModCandidate>,
    pub choices: HashMap<String, String>,
}

#[derive(Clone, Debug)]
pub struct StoredPreparation {
    pub generation_id: String,
    pub baseline_id: String,
    pub baseline_identity_hash: String,
    pub game_build_id: String,
    pub baseline_file_count: u64,
    pub baseline_total_size: u64,
    pub entry_count: u32,
    pub state: String,
}

pub struct StoredGeneration {
    pub id: String,
    pub game_app_id: String,
    pub state: String,
    pub manifest_hash: String,
    pub manifest_path: String,
    pub baseline: StoredBaseline,
    pub entries: Vec<ProjectionGenerationEntry>,
}

#[derive(Clone, Debug)]
pub struct StoredOperation {
    pub id: String,
    pub kind: String,
    pub state: String,
    pub completed_units: u64,
    pub total_units: u64,
    pub message: String,
    pub error: Option<String>,
    pub result_id: Option<String>,
    pub cancel_requested: bool,
}

#[derive(Clone, Debug)]
pub struct StoredSession {
    pub id: String,
    pub game_app_id: String,
    pub generation_id: String,
    pub state: String,
    pub mount_token: String,
    pub mount_root: String,
    pub output_root: String,
    pub worker_pid: Option<u32>,
    pub error: Option<String>,
}

pub struct Database {
    connection: Mutex<Connection>,
}

impl Database {
    pub fn minecraft_workspace(&self, game_id: &str) -> Result<Option<(String, String)>> {
        Ok(self
            .lock()?
            .query_row(
                "SELECT instance_directory, document FROM minecraft_workspaces WHERE game_id=?1",
                [game_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?)
    }
    pub fn minecraft_workspace_documents(&self) -> Result<Vec<String>> {
        Ok(self
            .lock()?
            .prepare("SELECT document FROM minecraft_workspaces")?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }
    pub fn save_minecraft_workspace(
        &self,
        game_id: &str,
        directory: &str,
        document: &str,
    ) -> Result<()> {
        let saved = self.lock()?.execute("INSERT INTO minecraft_workspaces(game_id,instance_directory,document) VALUES(?1,?2,?3) ON CONFLICT(game_id) DO UPDATE SET document=excluded.document WHERE instance_directory=excluded.instance_directory",params![game_id,directory,document])?;
        if saved != 1 {
            bail!("This instance ID belongs to another folder; its settings were not saved");
        }
        Ok(())
    }
    /// Records an adopted instance, and forgets the one it replaces, in one
    /// step. Repeating it changes nothing, not even after the user went on.
    pub fn adopt_minecraft_workspace(
        &self,
        game_id: &str,
        directory: &str,
        document: &str,
        replaced: Option<(&str, &str)>,
    ) -> Result<()> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        let added = transaction.execute(
            "INSERT INTO minecraft_workspaces(game_id, instance_directory, document)
             VALUES (?1, ?2, ?3) ON CONFLICT(game_id) DO NOTHING",
            params![game_id, directory, document],
        )?;
        if added == 1
            && let Some((game_id, directory)) = replaced
        {
            transaction.execute(
                "DELETE FROM minecraft_workspaces WHERE game_id = ?1 AND instance_directory = ?2",
                [game_id, directory],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }
    /// Makes every later change to workspaces fail, like a full disk would.
    #[cfg(test)]
    pub fn refuse_minecraft_workspaces(&self) {
        self.lock()
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER refuse BEFORE INSERT ON minecraft_workspaces
                 BEGIN SELECT RAISE(ABORT, 'refused'); END;",
            )
            .unwrap();
    }
    pub fn mod_game_id(&self, mod_id: &str) -> Result<lgm_core::game_id::GameId> {
        let value: String = self
            .lock()?
            .query_row(
                "SELECT game_app_id FROM mods WHERE id=?1 AND deleted_at IS NULL",
                [mod_id],
                |row| row.get(0),
            )
            .context("mod does not exist")?;
        value.parse()
    }

    pub fn operation_game_id(&self, operation_id: &str) -> Result<lgm_core::game_id::GameId> {
        let value: String = self
            .lock()?
            .query_row(
                "SELECT game_app_id FROM operations WHERE id=?1",
                [operation_id],
                |row| row.get(0),
            )
            .context("operation does not exist")?;
        value.parse()
    }

    pub fn session_ids_for_game(&self, game_id: &str) -> Result<Vec<String>> {
        let _: lgm_core::game_id::GameId = game_id.parse()?;
        let connection = self.lock()?;
        let mut statement = connection
            .prepare("SELECT id FROM sessions WHERE game_app_id=?1 ORDER BY rowid DESC")?;
        Ok(statement
            .query_map([game_id], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }

    #[cfg(test)]
    pub fn directory(&self) -> Option<std::path::PathBuf> {
        let connection = self.lock().ok()?;
        Some(Path::new(connection.path()?).parent()?.to_owned())
    }

    pub fn open(path: &Path) -> Result<Self> {
        let mut connection =
            Connection::open(path).with_context(|| format!("open database {}", path.display()))?;
        connection.pragma_update(None, "journal_mode", "WAL")?;
        connection.pragma_update(None, "foreign_keys", "ON")?;
        crate::identity::register_validator(&connection)?;
        crate::identity::backup_before_migration(&connection, path)?;
        apply_migrations(&mut connection)?;
        repair_legacy_generation_hashes(&mut connection)?;
        connection.execute(
            "UPDATE operations SET state = 'failed',
                    message = 'Daemon stopped before the operation completed',
                    error = 'Daemon stopped before the operation completed', updated_at = ?1
             WHERE state IN ('queued', 'running')",
            [unix_seconds()?],
        )?;
        // Only startup may abandon setup; do not race a live activation.
        connection.execute(
            "UPDATE sessions SET state = 'recovery_required',
                error = 'Daemon restarted during projection setup; captured output is retained',
                updated_at = ?1 WHERE state = 'preparing'",
            [unix_seconds()?],
        )?;
        Ok(Self {
            connection: Mutex::new(connection),
        })
    }

    pub fn store_discovery(&self, game: Option<&GameInstallation>) -> Result<()> {
        let game_id = match game {
            Some(game) => lgm_core::game_id::GameId::from_legacy_steam(&game.app_id)?,
            None => lgm_core::game_id::GameId::steam(1091500)?,
        };
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        let now = unix_seconds()?;
        if let Some(game) = game {
            transaction.execute(
                "INSERT INTO games (
                    app_id, name, platform, install_path, build_id, runtime,
                    state, discovered_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)
                 ON CONFLICT(app_id) DO UPDATE SET
                    name = excluded.name,
                    platform = excluded.platform,
                    install_path = excluded.install_path,
                    build_id = excluded.build_id,
                    runtime = excluded.runtime,
                    state = excluded.state,
                    updated_at = excluded.updated_at",
                params![
                    lgm_core::game_id::GameId::from_legacy_steam(&game.app_id)?.to_string(),
                    game.name,
                    game.platform,
                    game.install_path.to_string_lossy(),
                    game.build_id,
                    game.runtime,
                    game.state.as_str(),
                    now,
                ],
            )?;
        } else {
            transaction.execute(
                "UPDATE games SET state = 'missing', updated_at = ?1 WHERE app_id = 'steam:1091500'",
                [now],
            )?;
        }
        // Discovery can refresh a game whose build/path already changed in an
        // older daemon. Compare against each frozen baseline, not just the prior
        // games row. Live generations remain pinned until normal cleanup.
        transaction.execute(
            "UPDATE projection_generations SET state = 'retired'
             WHERE game_app_id = ?1 AND state = 'prepared' AND EXISTS (
                 SELECT 1 FROM observed_baselines b
                 JOIN games current ON current.app_id = b.game_app_id
                 WHERE b.id = projection_generations.baseline_id
                   AND b.game_app_id = projection_generations.game_app_id
                   AND (b.build_id <> current.build_id OR b.install_path <> current.install_path)
             )",
            [game_id.as_str()],
        )?;
        transaction.commit()?;
        Ok(())
    }

    pub fn list_games(&self) -> Result<Vec<StoredGame>> {
        let connection = self.lock()?;
        let mut statement = connection.prepare(
            "SELECT app_id, name, platform, install_path, build_id,
                    COALESCE(runtime, ''), state
             FROM games
             ORDER BY name COLLATE NOCASE",
        )?;
        let games = statement
            .query_map([], |row| {
                Ok(StoredGame {
                    app_id: row.get(0)?,
                    name: row.get(1)?,
                    platform: row.get(2)?,
                    install_path: row.get(3)?,
                    build_id: row.get(4)?,
                    runtime: row.get(5)?,
                    state: row.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(games)
    }

    /// Registers an imported archive as a new mod or, with `new_version`, as the
    /// active version of an existing mod. A new version keeps the mod's name,
    /// enabled state, creation order and conflict choices.
    #[allow(clippy::too_many_arguments)]
    pub fn register_import(
        &self,
        game_id: &lgm_core::game_id::GameId,
        mod_id: &str,
        version_id: &str,
        name: &str,
        store_path: &Path,
        source: ManualImportSource<'_>,
        extracted: &ExtractedArchive,
        new_version: bool,
    ) -> Result<()> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        let now = unix_seconds()?;
        // Serialize duplicate detection with publication, including concurrent clients.
        let duplicate: bool = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM mods m JOIN mod_versions v ON v.mod_id = m.id
             WHERE m.game_app_id = ?2 AND m.deleted_at IS NULL AND v.archive_hash = ?1)",
            params![extracted.sha256, game_id.as_str()],
            |row| row.get(0),
        )?;
        if duplicate {
            bail!("This exact archive is already installed; refresh the mod list");
        }
        if new_version {
            let exists: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM mods WHERE id = ?1 AND game_app_id = ?2
                 AND deleted_at IS NULL)",
                params![mod_id, game_id.as_str()],
                |row| row.get(0),
            )?;
            if !exists {
                bail!("The mod to update was removed; import the archive as a separate mod");
            }
        } else {
            transaction.execute(
                "INSERT INTO mods(id, game_app_id, name, enabled, created_at, updated_at, display_name_override)
                 VALUES (?1, ?5, ?2, 1, ?3, ?3, ?4)",
                params![mod_id, name, now, (source.path.file_stem().and_then(|s| s.to_str()) != Some(name)).then_some(name),game_id.as_str()],
            )?;
        }
        transaction.execute(
            "INSERT INTO mod_versions(
                id, mod_id, content_hash, archive_hash, archive_format, store_path, imported_at
             ) VALUES (?1, ?2, ?3, ?3, ?4, ?5, ?6)",
            params![
                version_id,
                mod_id,
                extracted.sha256,
                extracted.format,
                store_path.to_string_lossy(),
                now,
            ],
        )?;
        transaction.execute(
            "INSERT INTO import_sources(
                version_id, source_kind, original_path, original_filename, archive_size, imported_at
             ) VALUES (?1, 'manual', ?2, ?3, ?4, ?5)",
            params![
                version_id,
                source.path.to_string_lossy(),
                source
                    .path
                    .file_name()
                    .and_then(|value| value.to_str())
                    .unwrap_or("archive"),
                source.archive_size,
                now,
            ],
        )?;
        let mut insert = transaction.prepare(
            "INSERT INTO files(
                version_id, source_path, destination_path, kind, content_hash, size
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        for file in &extracted.files {
            insert.execute(params![
                version_id,
                file.source_path,
                file.destination,
                file.kind,
                file.sha256,
                file.size,
            ])?;
        }
        drop(insert);
        if new_version {
            transaction.execute(
                "UPDATE mods SET active_version_id = ?2, updated_at = ?3 WHERE id = ?1",
                params![mod_id, version_id, now],
            )?;
        }
        transaction.execute(
            "UPDATE projection_generations SET state = 'retired'
             WHERE game_app_id = ?1 AND state = 'prepared'",
            [game_id.as_str()],
        )?;
        transaction.commit()?;
        Ok(())
    }

    pub fn imported_archive(
        &self,
        game_id: &lgm_core::game_id::GameId,
        sha256: &str,
    ) -> Result<Option<StoredMod>> {
        let id: Option<String> = self
            .lock()?
            .query_row(
                "SELECT m.id FROM mods m JOIN mod_versions v ON v.mod_id = m.id
             WHERE m.game_app_id = ?2 AND m.deleted_at IS NULL AND v.archive_hash = ?1
             ORDER BY m.created_at, m.rowid LIMIT 1",
                params![sha256, game_id.as_str()],
                |row| row.get(0),
            )
            .optional()?;
        Ok(match id {
            Some(id) => self.get_mod(&id)?.map(|details| details.r#mod),
            None => None,
        })
    }

    pub fn list_mods(&self, app_id: &str) -> Result<Vec<StoredMod>> {
        let connection = self.lock()?;
        let mut statement = connection.prepare(
            "SELECT m.id, m.name, m.enabled, v.id, v.archive_hash, COUNT(f.destination_path)
             FROM mods m
             JOIN mod_versions v ON v.id = m.active_version_id
             LEFT JOIN files f ON f.version_id = v.id
             WHERE m.game_app_id = ?1 AND m.deleted_at IS NULL
             GROUP BY m.id, v.id
             ORDER BY m.created_at ASC, m.rowid ASC",
        )?;
        let mut mods = statement
            .query_map([app_id], |row| {
                Ok(StoredMod {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    enabled: row.get(2)?,
                    version_id: row.get(3)?,
                    archive_hash: row.get(4)?,
                    file_count: row.get(5)?,
                    metadata: ModMetadata::default(),
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for item in &mut mods {
            enrich_mod(&connection, item)?;
        }
        Ok(mods)
    }

    pub fn get_mod(&self, mod_id: &str) -> Result<Option<StoredModDetails>> {
        let connection = self.lock()?;
        let stored = connection
            .query_row(
                "SELECT m.id, m.name, m.enabled, v.id, v.archive_hash,
                        COUNT(f.destination_path)
                 FROM mods m
                 JOIN mod_versions v ON v.id = m.active_version_id
                 LEFT JOIN files f ON f.version_id = v.id
                 WHERE m.id = ?1 AND m.deleted_at IS NULL GROUP BY m.id, v.id",
                [mod_id],
                |row| {
                    Ok(StoredMod {
                        id: row.get(0)?,
                        name: row.get(1)?,
                        enabled: row.get(2)?,
                        version_id: row.get(3)?,
                        archive_hash: row.get(4)?,
                        file_count: row.get(5)?,
                        metadata: ModMetadata::default(),
                    })
                },
            )
            .optional()?;
        let Some(mut stored) = stored else {
            return Ok(None);
        };
        enrich_mod(&connection, &mut stored)?;
        let mut statement = connection.prepare(
            "SELECT source_path, destination_path, kind, content_hash, size
             FROM files WHERE version_id = ?1 ORDER BY lower(destination_path)",
        )?;
        let files = statement
            .query_map([&stored.version_id], |row| {
                Ok(StoredModFile {
                    source_path: row.get(0)?,
                    destination: row.get(1)?,
                    kind: row.get(2)?,
                    content_hash: row.get(3)?,
                    size: row.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let source = connection
            .query_row(
                "SELECT source_kind, original_path, original_filename, archive_size, imported_at
                 FROM import_sources WHERE version_id = ?1",
                [&stored.version_id],
                |row| {
                    Ok(StoredImportSource {
                        kind: row.get(0)?,
                        original_path: row.get(1)?,
                        original_filename: row.get(2)?,
                        archive_size: row.get(3)?,
                        imported_at: row.get(4)?,
                    })
                },
            )
            .optional()?;
        let nexus_json: Option<String> = connection.query_row(
            "SELECT source_json FROM nexus_sources WHERE version_id = ?1 AND archive_sha256 = ?2",
            params![stored.version_id, stored.archive_hash], |row| row.get(0),
        ).optional()?;
        let nexus = nexus_json
            .map(|json| serde_json::from_str(&json))
            .transpose()?;
        Ok(Some(StoredModDetails {
            r#mod: stored,
            files,
            source,
            nexus,
        }))
    }

    pub fn archive_identity(
        &self,
        game_id: &lgm_core::game_id::GameId,
        mod_id: &str,
    ) -> Result<(String, String, String)> {
        self.lock()?
            .query_row(
                "SELECT v.id, v.archive_hash, v.archive_format FROM mod_versions v
             JOIN mods m ON v.id = m.active_version_id WHERE m.id = ?1 AND m.deleted_at IS NULL
             AND m.game_app_id = ?2",
                params![mod_id, game_id.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .context("supported mod does not exist")
    }

    pub fn save_nexus_source(
        &self,
        mod_id: &str,
        version_id: &str,
        sha256: &str,
        source: &crate::nexus::Source,
    ) -> Result<()> {
        let changed = self.lock()?.execute(
            "INSERT INTO nexus_sources(version_id, archive_sha256, source_json)
             SELECT v.id, v.archive_hash, ?4 FROM mod_versions v JOIN mods m ON v.mod_id = m.id
             WHERE m.id = ?1 AND v.id = ?2 AND v.archive_hash = ?3 AND m.deleted_at IS NULL
             ON CONFLICT(version_id) DO UPDATE SET source_json = excluded.source_json,
                 archive_sha256 = excluded.archive_sha256",
            params![mod_id, version_id, sha256, serde_json::to_string(source)?],
        )?;
        if changed != 1 {
            bail!("mod changed while identifying its source; retry from mod details");
        }
        Ok(())
    }

    pub fn select_nexus_source(&self, mod_id: &str, file_id: u64) -> Result<crate::nexus::Source> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        let (version_id, json): (String, String) = transaction
            .query_row(
                "SELECT n.version_id, n.source_json FROM nexus_sources n
             JOIN mod_versions v ON n.version_id = v.id AND n.archive_sha256 = v.archive_hash
             JOIN mods m ON v.id = m.active_version_id WHERE m.id = ?1 AND m.deleted_at IS NULL",
                [mod_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .context("identify this archive before choosing its source")?;
        let mut source: crate::nexus::Source = serde_json::from_str(&json)?;
        if file_id != 0 && !source.candidates.iter().any(|c| c.file_id == file_id) {
            bail!("file is not a verified hash match for this archive");
        }
        source.selected_file_id = file_id;
        transaction.execute(
            "DELETE FROM nexus_updates WHERE version_id = ?1",
            [&version_id],
        )?;
        transaction.execute(
            "UPDATE nexus_sources SET source_json = ?2 WHERE version_id = ?1",
            params![version_id, serde_json::to_string(&source)?],
        )?;
        transaction.commit()?;
        Ok(source)
    }

    pub fn save_nexus_update(
        &self,
        mod_id: &str,
        version_id: &str,
        sha256: &str,
        update: &crate::nexus_updates::Update,
    ) -> Result<()> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        let json: String = transaction
            .query_row(
                "SELECT n.source_json FROM nexus_sources n
             JOIN mod_versions v ON v.id = n.version_id AND v.archive_hash = n.archive_sha256
             JOIN mods m ON m.id = v.mod_id
             WHERE m.id = ?1 AND v.id = ?2 AND v.archive_hash = ?3 AND m.deleted_at IS NULL",
                params![mod_id, version_id, sha256],
                |row| row.get(0),
            )
            .context("mod changed during update check")?;
        let source: crate::nexus::Source = serde_json::from_str(&json)?;
        if !source.candidates.iter().any(|c| {
            c.file_id == source.selected_file_id
                && c.file_id == update.installed_file_id
                && c.mod_id == update.nexus_mod_id
                && c.version == update.installed_version
                && c.game_domain == "cyberpunk2077"
        }) {
            bail!("source changed during update check; check again");
        }
        transaction.execute(
            "INSERT INTO nexus_updates(version_id, archive_sha256, source_file_id, update_json)
             VALUES (?1, ?2, ?3, ?4) ON CONFLICT(version_id) DO UPDATE SET
             archive_sha256=excluded.archive_sha256, source_file_id=excluded.source_file_id,
             update_json=excluded.update_json",
            params![
                version_id,
                sha256,
                update.installed_file_id,
                serde_json::to_string(update)?
            ],
        )?;
        transaction.commit()?;
        Ok(())
    }

    pub fn rename_mod(&self, mod_id: &str, name: &str) -> Result<StoredMod> {
        let changed = self.lock()?.execute(
            "UPDATE mods SET name = ?2, display_name_override = ?2, updated_at = ?3
             WHERE id = ?1 AND deleted_at IS NULL",
            params![mod_id, name, unix_seconds()?],
        )?;
        if changed == 0 {
            bail!("mod does not exist");
        }
        self.lock()?.execute(
            "UPDATE projection_generations SET state = 'retired'
             WHERE game_app_id = (SELECT game_app_id FROM mods WHERE id = ?1)
               AND state = 'prepared'",
            [mod_id],
        )?;
        Ok(self
            .get_mod(mod_id)?
            .context("renamed mod is missing")?
            .r#mod)
    }

    pub fn remove_mod(&self, mod_id: &str) -> Result<StoredMod> {
        let mut stored = self.get_mod(mod_id)?.context("mod does not exist")?.r#mod;
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        let changed = transaction.execute(
            "UPDATE mods SET enabled = 0, deleted_at = ?2, updated_at = ?2
             WHERE id = ?1 AND deleted_at IS NULL",
            params![mod_id, unix_seconds()?],
        )?;
        if changed == 0 {
            bail!("mod does not exist");
        }
        transaction.execute(
            "UPDATE projection_generations SET state = 'retired'
             WHERE game_app_id = (SELECT game_app_id FROM mods WHERE id = ?1)
               AND state = 'prepared'",
            [mod_id],
        )?;
        transaction.commit()?;
        stored.enabled = false;
        Ok(stored)
    }

    pub fn set_mod_enabled(&self, mod_id: &str, enabled: bool) -> Result<StoredMod> {
        let connection = self.lock()?;
        let changed = connection.execute(
            "UPDATE mods SET enabled = ?2, updated_at = ?3
             WHERE id = ?1 AND deleted_at IS NULL",
            params![mod_id, enabled, unix_seconds()?],
        )?;
        if changed == 0 {
            bail!("mod does not exist");
        }
        connection.execute(
            "UPDATE projection_generations SET state = 'retired'
             WHERE game_app_id = (SELECT game_app_id FROM mods WHERE id = ?1)
               AND state = 'prepared'",
            [mod_id],
        )?;
        let mut stored = connection
            .query_row(
                "SELECT m.id, m.name, m.enabled, v.id, v.archive_hash,
                        COUNT(f.destination_path)
                 FROM mods m
                 JOIN mod_versions v ON v.id = m.active_version_id
                 LEFT JOIN files f ON f.version_id = v.id
                 WHERE m.id = ?1
                 GROUP BY m.id, v.id",
                [mod_id],
                |row| {
                    Ok(StoredMod {
                        id: row.get(0)?,
                        name: row.get(1)?,
                        enabled: row.get(2)?,
                        version_id: row.get(3)?,
                        archive_hash: row.get(4)?,
                        file_count: row.get(5)?,
                        metadata: ModMetadata::default(),
                    })
                },
            )
            .context("read updated mod")?;
        enrich_mod(&connection, &mut stored)?;
        Ok(stored)
    }

    pub fn list_conflicts(&self, app_id: &str) -> Result<Vec<StoredConflict>> {
        let connection = self.lock()?;
        list_conflicts_with_connection(&connection, app_id)
    }

    pub fn set_conflict_winner(
        &self,
        app_id: &str,
        destination: &str,
        winner_mod_id: &str,
    ) -> Result<StoredConflict> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        let key = destination.to_lowercase();
        let conflicts = list_conflicts_with_connection(&transaction, app_id)?;
        let conflict = conflicts
            .into_iter()
            .find(|item| item.destination.to_lowercase() == key)
            .context("destination is not currently in conflict")?;
        if !conflict
            .providers
            .iter()
            .any(|provider| provider.mod_id == winner_mod_id)
        {
            bail!("selected mod does not provide this destination");
        }
        transaction.execute(
            "INSERT INTO conflict_choices(game_app_id, destination_key, winner_mod_id, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(game_app_id, destination_key) DO UPDATE SET
                winner_mod_id = excluded.winner_mod_id,
                updated_at = excluded.updated_at",
            params![app_id, key, winner_mod_id, unix_seconds()?],
        )?;
        transaction.execute(
            "UPDATE projection_generations SET state = 'retired'
             WHERE game_app_id = ?1 AND state = 'prepared'",
            [app_id],
        )?;
        transaction.commit()?;
        Ok(StoredConflict {
            winner_mod_id: winner_mod_id.to_owned(),
            ..conflict
        })
    }

    pub fn preparation_input(&self, app_id: &str) -> Result<PreparationInput> {
        let connection = self.lock()?;
        let game = connection
            .query_row(
                "SELECT app_id, name, platform, install_path, build_id,
                        COALESCE(runtime, ''), state
                 FROM games WHERE app_id = ?1",
                [app_id],
                |row| {
                    Ok(StoredGame {
                        app_id: row.get(0)?,
                        name: row.get(1)?,
                        platform: row.get(2)?,
                        install_path: row.get(3)?,
                        build_id: row.get(4)?,
                        runtime: row.get(5)?,
                        state: row.get(6)?,
                    })
                },
            )
            .context("game is not registered")?;
        if game.state != "found" {
            bail!("game installation is not available");
        }
        let mut statement = connection.prepare(
            "SELECT f.destination_path, v.store_path, m.id, m.name,
                    f.content_hash, f.size
             FROM mods m
             JOIN mod_versions v ON v.id = m.active_version_id
             JOIN files f ON f.version_id = v.id
             WHERE m.game_app_id = ?1 AND m.enabled = 1 AND m.deleted_at IS NULL
             ORDER BY m.created_at ASC, m.rowid ASC, lower(f.destination_path)",
        )?;
        let candidates = statement
            .query_map([app_id], |row| {
                let destination: String = row.get(0)?;
                let store_path: String = row.get(1)?;
                Ok(ModCandidate {
                    source: Path::new(&store_path).join(&destination),
                    destination,
                    mod_id: row.get(2)?,
                    mod_name: row.get(3)?,
                    content_hash: row.get(4)?,
                    size: row.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut choices_statement = connection.prepare(
            "SELECT destination_key, winner_mod_id
             FROM conflict_choices WHERE game_app_id = ?1",
        )?;
        let choices = choices_statement
            .query_map([app_id], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<HashMap<_, _>>>()?;
        Ok(PreparationInput {
            game,
            candidates,
            choices,
        })
    }

    pub fn latest_baseline(&self, app_id: &str) -> Result<Option<StoredBaseline>> {
        let connection = self.lock()?;
        connection
            .query_row(
                "SELECT id, build_id, install_path, identity_hash, manifest_path,
                        file_count, total_size
                 FROM observed_baselines WHERE game_app_id = ?1
                 ORDER BY created_at DESC, rowid DESC LIMIT 1",
                [app_id],
                |row| {
                    Ok(StoredBaseline {
                        id: row.get(0)?,
                        build_id: row.get(1)?,
                        install_path: row.get(2)?,
                        identity_hash: row.get(3)?,
                        manifest_path: row.get(4)?,
                        file_count: row.get(5)?,
                        total_size: row.get(6)?,
                    })
                },
            )
            .optional()
            .context("read latest baseline")
    }

    pub fn register_baseline(&self, app_id: &str, baseline: &StoredBaseline) -> Result<()> {
        self.lock()?.execute(
            "INSERT INTO observed_baselines(
                id, game_app_id, build_id, install_path, identity_hash,
                manifest_path, file_count, total_size, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                baseline.id,
                app_id,
                baseline.build_id,
                baseline.install_path,
                baseline.identity_hash,
                baseline.manifest_path,
                baseline.file_count,
                baseline.total_size,
                unix_seconds()?,
            ],
        )?;
        Ok(())
    }

    pub fn register_generation(
        &self,
        generation: &ProjectionGeneration,
        manifest_hash: &str,
        manifest_path: &Path,
    ) -> Result<()> {
        let game_id = lgm_core::game_id::GameId::from_frozen_manifest(&generation.game_app_id)?;
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        let baseline_owned: bool = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM observed_baselines WHERE id=?1 AND game_app_id=?2)",
            params![generation.baseline_id, game_id.as_str()],
            |row| row.get(0),
        )?;
        if !baseline_owned {
            bail!("generation baseline belongs to another game or is missing");
        }
        for mod_id in generation
            .entries
            .iter()
            .map(|entry| entry.mod_id.as_str())
            .collect::<std::collections::BTreeSet<_>>()
        {
            let owned: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM mods WHERE id=?1 AND game_app_id=?2)",
                params![mod_id, game_id.as_str()],
                |row| row.get(0),
            )?;
            if !owned {
                bail!("generation mod belongs to another game or is missing");
            }
        }
        transaction.execute(
            "UPDATE projection_generations SET state = 'retired'
             WHERE game_app_id = ?1 AND state = 'prepared'",
            [game_id.as_str()],
        )?;
        transaction.execute(
            "INSERT INTO projection_generations(
                id, game_app_id, baseline_id, manifest_hash, manifest_path,
                entry_count, state, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'prepared', ?7)",
            params![
                generation.id,
                game_id.as_str(),
                generation.baseline_id,
                manifest_hash,
                manifest_path.to_string_lossy(),
                generation.entries.len() as u64,
                unix_seconds()?,
            ],
        )?;
        let mut insert = transaction.prepare(
            "INSERT INTO projection_entries(
                generation_id, destination_path, source_path, mod_id, content_hash, size
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        for entry in &generation.entries {
            insert.execute(params![
                generation.id,
                entry.destination,
                entry.source.to_string_lossy(),
                entry.mod_id,
                entry.content_sha256,
                entry.size,
            ])?;
        }
        drop(insert);
        transaction.commit()?;
        Ok(())
    }

    pub fn latest_preparation(&self, app_id: &str) -> Result<Option<StoredPreparation>> {
        let connection = self.lock()?;
        connection
            .query_row(
                "SELECT g.id, b.id, b.identity_hash, b.build_id, b.file_count,
                        b.total_size, g.entry_count,
                        CASE WHEN b.build_id <> current.build_id THEN 'build_changed'
                             WHEN b.install_path <> current.install_path THEN 'installation_changed'
                             ELSE g.state END
                 FROM projection_generations g
                 JOIN observed_baselines b ON b.id = g.baseline_id
                 JOIN games current ON current.app_id = g.game_app_id
                 WHERE g.game_app_id = ?1
                 ORDER BY g.created_at DESC, g.rowid DESC LIMIT 1",
                [app_id],
                |row| {
                    Ok(StoredPreparation {
                        generation_id: row.get(0)?,
                        baseline_id: row.get(1)?,
                        baseline_identity_hash: row.get(2)?,
                        game_build_id: row.get(3)?,
                        baseline_file_count: row.get(4)?,
                        baseline_total_size: row.get(5)?,
                        entry_count: row.get(6)?,
                        state: row.get(7)?,
                    })
                },
            )
            .optional()
            .context("read latest preparation")
    }

    pub fn generation(&self, generation_id: &str) -> Result<Option<StoredGeneration>> {
        let connection = self.lock()?;
        let stored = connection
            .query_row(
                "SELECT g.id, g.game_app_id, g.state, g.manifest_hash, g.manifest_path,
                        b.id, b.build_id, b.install_path, b.identity_hash,
                        b.manifest_path, b.file_count, b.total_size
                 FROM projection_generations g
                 JOIN observed_baselines b ON b.id = g.baseline_id
                 WHERE g.id = ?1",
                [generation_id],
                |row| {
                    Ok(StoredGeneration {
                        id: row.get(0)?,
                        game_app_id: row.get(1)?,
                        state: row.get(2)?,
                        manifest_hash: row.get(3)?,
                        manifest_path: row.get(4)?,
                        baseline: StoredBaseline {
                            id: row.get(5)?,
                            build_id: row.get(6)?,
                            install_path: row.get(7)?,
                            identity_hash: row.get(8)?,
                            manifest_path: row.get(9)?,
                            file_count: row.get(10)?,
                            total_size: row.get(11)?,
                        },
                        entries: Vec::new(),
                    })
                },
            )
            .optional()?;
        let Some(mut stored) = stored else {
            return Ok(None);
        };
        let mut statement = connection.prepare(
            "SELECT e.destination_path, e.source_path, e.mod_id, m.name,
                    e.content_hash, e.size
             FROM projection_entries e
             JOIN mods m ON m.id = e.mod_id
             WHERE e.generation_id = ?1
             ORDER BY lower(e.destination_path)",
        )?;
        stored.entries = statement
            .query_map([generation_id], |row| {
                Ok(ProjectionGenerationEntry {
                    destination: row.get(0)?,
                    source: PathBuf::from(row.get::<_, String>(1)?),
                    mod_id: row.get(2)?,
                    mod_name: row.get(3)?,
                    content_sha256: row.get(4)?,
                    size: row.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(Some(stored))
    }

    /// The owner is a registered game, a Minecraft instance, or `lgmod:<name>`
    /// for work shared by every instance. One owner runs one operation per kind.
    pub fn create_operation(&self, id: &str, kind: &str, owner: &str) -> Result<StoredOperation> {
        let now = unix_seconds()?;
        self.require_operation_owner(owner)?;
        self.lock()?.execute(
            "INSERT INTO operations(id, kind, game_app_id, state, message, created_at, updated_at)
             VALUES (?1, ?2, ?3, 'queued', 'Waiting to start', ?4, ?4)",
            params![id, kind, owner, now],
        )?;
        self.get_operation(id)?
            .context("created operation is missing")
    }

    fn require_operation_owner(&self, owner: &str) -> Result<()> {
        if let Some(name) = owner.strip_prefix("lgmod:") {
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            {
                bail!("invalid shared operation owner {owner}");
            }
            return Ok(());
        }
        let id: lgm_core::game_id::GameId = owner.parse()?;
        if lgm_core::minecraft_instance::Origin::of(&id).is_some() {
            return Ok(());
        }
        let known: bool = self.lock()?.query_row(
            "SELECT EXISTS(SELECT 1 FROM games WHERE app_id = ?1)",
            [id.as_str()],
            |row| row.get(0),
        )?;
        if !known {
            bail!("{id} is not a registered game");
        }
        Ok(())
    }

    pub fn active_operations(&self, kind: &str) -> Result<Vec<StoredOperation>> {
        let ids = self
            .lock()?
            .prepare(
                "SELECT id FROM operations
                 WHERE kind = ?1 AND state IN ('queued', 'running') ORDER BY rowid",
            )?
            .query_map([kind], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        ids.iter()
            .filter_map(|id| self.get_operation(id).transpose())
            .collect()
    }

    /// An owner runs at most one operation of a kind.
    pub fn active_operation_of(&self, kind: &str, owner: &str) -> Result<Option<StoredOperation>> {
        let id: Option<String> = self
            .lock()?
            .query_row(
                "SELECT id FROM operations
                 WHERE kind = ?1 AND game_app_id = ?2 AND state IN ('queued', 'running')",
                [kind, owner],
                |row| row.get(0),
            )
            .optional()?;
        id.map_or(Ok(None), |id| self.get_operation(&id))
    }

    pub fn update_operation_progress(
        &self,
        id: &str,
        completed: u64,
        total: u64,
        message: &str,
    ) -> Result<()> {
        self.lock()?.execute(
            "UPDATE operations SET state = 'running', completed_units = ?2,
                    total_units = ?3, message = ?4, updated_at = ?5
             WHERE id = ?1 AND state IN ('queued', 'running')",
            params![id, completed, total, message, unix_seconds()?],
        )?;
        Ok(())
    }

    pub fn finish_operation(&self, id: &str, result_id: &str) -> Result<()> {
        self.lock()?.execute(
            "UPDATE operations SET state = 'succeeded', completed_units = total_units,
                    message = CASE kind
                        WHEN 'import' THEN 'Import complete'
                        ELSE 'Preparation complete'
                    END,
                    result_id = ?2, updated_at = ?3
             WHERE id = ?1",
            params![id, result_id, unix_seconds()?],
        )?;
        Ok(())
    }

    /// Records a result that is already published. A cancellation that arrived
    /// after publication does not turn it into a failure.
    pub fn complete_operation(&self, id: &str, result_id: &str, message: &str) -> Result<()> {
        let changed = self.lock()?.execute(
            "UPDATE operations SET state = 'succeeded', completed_units = total_units,
                message = ?3, result_id = ?2, updated_at = ?4
             WHERE id = ?1 AND state IN ('queued', 'running')",
            params![id, result_id, message, unix_seconds()?],
        )?;
        if changed != 1 {
            bail!("operation is no longer active");
        }
        Ok(())
    }

    /// Import has committed before its optional Nexus stage. Cancellation of
    /// that stage still reports the saved import and its result ID correctly.
    pub fn finish_import_operation(&self, id: &str, mod_id: &str, message: &str) -> Result<()> {
        let changed = self.lock()?.execute(
            "UPDATE operations SET state = 'succeeded', completed_units = total_units,
                message = ?3, result_id = ?2, updated_at = ?4 WHERE id = ?1
                AND kind = 'import' AND state IN ('queued', 'running')",
            params![id, mod_id, message, unix_seconds()?],
        )?;
        if changed != 1 {
            bail!("import operation is no longer active");
        }
        Ok(())
    }

    pub fn fail_operation(&self, id: &str, error: &str, cancelled: bool) -> Result<()> {
        self.lock()?.execute(
            "UPDATE operations SET state = ?2, message = ?3, error = ?3, updated_at = ?4
             WHERE id = ?1",
            params![
                id,
                if cancelled { "cancelled" } else { "failed" },
                error,
                unix_seconds()?,
            ],
        )?;
        Ok(())
    }

    pub fn finish_operation_message(&self, id: &str, message: &str) -> Result<()> {
        let changed = self.lock()?.execute(
            "UPDATE operations SET state = 'succeeded', completed_units = total_units,
                message = ?2, updated_at = ?3 WHERE id = ?1
                AND state IN ('queued', 'running') AND cancel_requested = 0",
            params![id, message, unix_seconds()?],
        )?;
        if changed != 1 {
            bail!("operation cancelled or no longer active");
        }
        Ok(())
    }

    pub fn request_operation_cancel(&self, id: &str) -> Result<StoredOperation> {
        let changed = self.lock()?.execute(
            "UPDATE operations SET cancel_requested = 1,
                    message = 'Cancellation requested', updated_at = ?2
             WHERE id = ?1 AND state IN ('queued', 'running')",
            params![id, unix_seconds()?],
        )?;
        if changed == 0 {
            bail!("operation is not active");
        }
        self.get_operation(id)?.context("operation is missing")
    }

    pub fn operation_cancel_requested(&self, id: &str) -> Result<bool> {
        self.lock()?
            .query_row(
                "SELECT cancel_requested FROM operations WHERE id = ?1",
                [id],
                |row| row.get(0),
            )
            .context("operation is missing")
    }

    pub fn create_session(
        &self,
        id: &str,
        game_app_id: &str,
        generation_id: &str,
        mount_token: &str,
        mount_root: &Path,
        output_root: &Path,
    ) -> Result<StoredSession> {
        let now = unix_seconds()?;
        let changed = self.lock()?.execute(
            "INSERT INTO sessions(
                id, game_app_id, generation_id, state, mount_token, mount_root,
                output_root, created_at, updated_at
             ) SELECT ?1, ?2, ?3, 'preparing', ?4, ?5, ?6, ?7, ?7
             WHERE EXISTS(SELECT 1 FROM projection_generations WHERE id=?3 AND game_app_id=?2)",
            params![
                id,
                game_app_id,
                generation_id,
                mount_token,
                mount_root.to_string_lossy(),
                output_root.to_string_lossy(),
                now,
            ],
        )?;
        if changed != 1 {
            bail!("session generation belongs to another game or is missing");
        }
        self.session(id)?.context("created session is missing")
    }

    pub fn set_session_worker(&self, id: &str, worker_pid: u32) -> Result<()> {
        self.lock()?.execute(
            "UPDATE sessions SET worker_pid = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, worker_pid, unix_seconds()?],
        )?;
        Ok(())
    }

    pub fn begin_redmod_transition(&self, id: &str) -> Result<()> {
        let changed = self.lock()?.execute("UPDATE sessions SET state='preparing',updated_at=?2 WHERE id=?1 AND state='mounted' AND error IS NULL", params![id, unix_seconds()?])?;
        if changed != 1 {
            bail!("REDmod session is not eligible for transition");
        }
        Ok(())
    }

    pub fn set_redmod_generation(
        &self,
        id: &str,
        generation: &str,
        output: &Path,
        mount_root: &Path,
    ) -> Result<()> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        transaction.execute("UPDATE projection_generations SET state='retired' WHERE id=(SELECT generation_id FROM sessions WHERE id=?1) AND state='active'", [id])?;
        let changed = transaction.execute("UPDATE sessions SET generation_id=?2,output_root=?3,mount_root=?4,worker_pid=NULL WHERE id=?1 AND state='preparing'", params![id,generation,output.to_string_lossy(),mount_root.to_string_lossy()])?;
        if changed != 1 {
            bail!("REDmod transition state changed");
        }
        transaction.execute(
            "UPDATE session_launches SET requested_at=?2 WHERE session_id=?1",
            params![id, unix_seconds()?],
        )?;
        transaction.commit()?;
        Ok(())
    }

    pub fn mark_session_mounted(&self, id: &str) -> Result<StoredSession> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        transaction.execute(
            "UPDATE sessions SET state = 'mounted', error = NULL, updated_at = ?2
             WHERE id = ?1 AND state = 'preparing'",
            params![id, unix_seconds()?],
        )?;
        transaction.execute(
            "UPDATE projection_generations SET state = 'active'
             WHERE id = (SELECT generation_id FROM sessions WHERE id = ?1)",
            [id],
        )?;
        transaction.commit()?;
        drop(connection);
        self.session(id)?.context("mounted session is missing")
    }

    pub fn mark_session_recovery_required(&self, id: &str, error: &str) -> Result<()> {
        self.lock()?.execute(
            "UPDATE sessions SET state = 'recovery_required', error = ?2, updated_at = ?3
             WHERE id = ?1",
            params![id, error, unix_seconds()?],
        )?;
        Ok(())
    }

    pub fn mark_session_failed(&self, id: &str, error: &str) -> Result<()> {
        self.lock()?.execute(
            "UPDATE sessions SET state = 'unmounted', error = ?2, updated_at = ?3
             WHERE id = ?1",
            params![id, error, unix_seconds()?],
        )?;
        Ok(())
    }

    pub fn mark_session_draining(&self, id: &str) -> Result<()> {
        self.lock()?.execute(
            "UPDATE sessions SET state = 'draining', updated_at = ?2 WHERE id = ?1",
            params![id, unix_seconds()?],
        )?;
        Ok(())
    }

    pub fn mark_session_unmounted(&self, id: &str) -> Result<StoredSession> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        transaction.execute(
            "UPDATE projection_generations SET state = CASE WHEN EXISTS (
                 SELECT 1 FROM observed_baselines b
                 JOIN games current ON current.app_id = b.game_app_id
                 WHERE b.id = projection_generations.baseline_id
                   AND b.build_id = current.build_id AND b.install_path = current.install_path
             ) THEN 'prepared' ELSE 'retired' END
             WHERE id = (SELECT generation_id FROM sessions WHERE id = ?1)
               AND state = 'active'",
            [id],
        )?;
        transaction.execute(
            "UPDATE sessions SET state = 'unmounted', updated_at = ?2 WHERE id = ?1",
            params![id, unix_seconds()?],
        )?;
        transaction.commit()?;
        drop(connection);
        self.session(id)?.context("unmounted session is missing")
    }

    pub fn active_session(&self, game_app_id: &str) -> Result<Option<StoredSession>> {
        self.lock()?
            .query_row(
                "SELECT id, game_app_id, generation_id, state, mount_token, mount_root,
                        output_root, worker_pid, error
                 FROM sessions WHERE game_app_id = ?1
                   AND state IN ('preparing', 'mounted', 'draining', 'recovery_required')
                 ORDER BY created_at DESC LIMIT 1",
                [game_app_id],
                stored_session_from_row,
            )
            .optional()
            .context("read active session")
    }

    pub fn session(&self, id: &str) -> Result<Option<StoredSession>> {
        self.lock()?
            .query_row(
                "SELECT id, game_app_id, generation_id, state, mount_token, mount_root,
                        output_root, worker_pid, error FROM sessions WHERE id = ?1",
                [id],
                stored_session_from_row,
            )
            .optional()
            .context("read session")
    }

    pub fn request_launch(&self, session_id: &str, token: &str) -> Result<()> {
        self.lock()?.execute(
            "INSERT INTO session_launches(session_id, token, state, requested_at)
             VALUES (?1, ?2, 'requested', ?3)",
            params![session_id, token, unix_seconds()?],
        )?;
        Ok(())
    }

    pub fn retained_outputs(&self, game_app_id: &str) -> Result<Vec<(String, String, i64)>> {
        let connection = self.lock()?;
        let mut statement = connection.prepare("SELECT id, output_root, rowid FROM sessions WHERE game_app_id = ?1 AND state = 'unmounted' ORDER BY rowid DESC")?;
        Ok(statement
            .query_map([game_app_id], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn latest_session(&self, game_app_id: &str) -> Result<Option<StoredSession>> {
        let connection = self.lock()?;
        connection.query_row("SELECT id, game_app_id, generation_id, state, mount_token, mount_root, output_root, worker_pid, error FROM sessions WHERE game_app_id = ?1 ORDER BY rowid DESC LIMIT 1", [game_app_id], stored_session_from_row).optional().context("read last session")
    }

    pub fn settings_resets(&self, app_id: &str) -> Result<HashMap<String, i64>> {
        let connection = self.lock()?;
        let mut statement = connection
            .prepare("SELECT owner, session_floor FROM settings_resets WHERE game_app_id = ?1")?;
        Ok(statement
            .query_map([app_id], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<HashMap<_, _>>>()?)
    }

    pub fn reset_settings(&self, app_id: &str, owner: &str) -> Result<()> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        let active: bool = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE game_app_id = ?1 AND state != 'unmounted')",
            [app_id],
            |row| row.get(0),
        )?;
        if active {
            bail!("deactivate before resetting settings");
        }
        transaction.execute("INSERT INTO settings_resets(game_app_id, owner, session_floor) VALUES (?1, ?2, (SELECT COALESCE(MAX(rowid), 0) FROM sessions)) ON CONFLICT(game_app_id, owner) DO UPDATE SET session_floor = excluded.session_floor", params![app_id, owner])?;
        transaction.commit()?;
        Ok(())
    }

    pub fn claim_launch(&self, session_id: &str) -> Result<String> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        let token: String = transaction
            .query_row(
                "SELECT token FROM session_launches WHERE session_id = ?1 AND state = 'requested'",
                [session_id],
                |row| row.get(0),
            )
            .context("no pending LGMod launch; start the game with Play modded")?;
        transaction.execute(
            "UPDATE session_launches SET state = 'claimed' WHERE session_id = ?1",
            [session_id],
        )?;
        transaction.commit()?;
        Ok(token)
    }

    pub fn launch_record(&self, session_id: &str) -> Result<Option<(String, String, u64)>> {
        self.lock()?
            .query_row(
                "SELECT token, state, requested_at FROM session_launches WHERE session_id = ?1",
                [session_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .context("read launch record")
    }

    pub fn set_launch_state(&self, session_id: &str, state: &str) -> Result<()> {
        self.lock()?.execute(
            "UPDATE session_launches SET state = ?2 WHERE session_id = ?1",
            params![session_id, state],
        )?;
        Ok(())
    }

    pub fn get_operation(&self, id: &str) -> Result<Option<StoredOperation>> {
        let connection = self.lock()?;
        connection
            .query_row(
                "SELECT id, kind, state, completed_units, total_units, message,
                        error, result_id, cancel_requested
                 FROM operations WHERE id = ?1",
                [id],
                |row| {
                    Ok(StoredOperation {
                        id: row.get(0)?,
                        kind: row.get(1)?,
                        state: row.get(2)?,
                        completed_units: row.get(3)?,
                        total_units: row.get(4)?,
                        message: row.get(5)?,
                        error: row.get(6)?,
                        result_id: row.get(7)?,
                        cancel_requested: row.get(8)?,
                    })
                },
            )
            .optional()
            .context("read operation")
    }

    fn lock(&self) -> Result<MutexGuard<'_, Connection>> {
        self.connection
            .lock()
            .map_err(|_| anyhow::anyhow!("database lock is poisoned"))
    }
}

fn stored_session_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredSession> {
    Ok(StoredSession {
        id: row.get(0)?,
        game_app_id: row.get(1)?,
        generation_id: row.get(2)?,
        state: row.get(3)?,
        mount_token: row.get(4)?,
        mount_root: row.get(5)?,
        output_root: row.get(6)?,
        worker_pid: row.get(7)?,
        error: row.get(8)?,
    })
}

fn repair_legacy_generation_hashes(connection: &mut Connection) -> Result<()> {
    let candidates = {
        let mut statement = connection
            .prepare("SELECT id, manifest_path, manifest_hash FROM projection_generations")?;
        statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    let transaction = connection.transaction()?;
    for (id, path, recorded) in candidates {
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        if bytes.last() != Some(&b'\n') {
            continue;
        }
        let legacy_hash = format!("{:x}", Sha256::digest(&bytes[..bytes.len() - 1]));
        if legacy_hash != recorded {
            continue;
        }
        let complete_hash = format!("{:x}", Sha256::digest(&bytes));
        transaction.execute(
            "UPDATE projection_generations SET manifest_hash = ?2 WHERE id = ?1",
            params![id, complete_hash],
        )?;
    }
    transaction.commit()?;
    Ok(())
}

fn list_conflicts_with_connection(
    connection: &Connection,
    app_id: &str,
) -> Result<Vec<StoredConflict>> {
    let mut destinations = connection.prepare(
        "SELECT MIN(f.destination_path), lower(f.destination_path)
         FROM files f
         JOIN mod_versions v ON v.id = f.version_id
         JOIN mods m ON m.active_version_id = v.id
         WHERE m.game_app_id = ?1 AND m.enabled = 1 AND m.deleted_at IS NULL
         GROUP BY lower(f.destination_path)
         HAVING COUNT(DISTINCT m.id) > 1
         ORDER BY lower(f.destination_path)",
    )?;
    let destinations = destinations
        .query_map([app_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut conflicts = Vec::with_capacity(destinations.len());
    for (destination, key) in destinations {
        let mut providers = connection.prepare(
            "SELECT DISTINCT m.id, m.name, m.created_at, m.rowid
             FROM files f
             JOIN mod_versions v ON v.id = f.version_id
             JOIN mods m ON m.active_version_id = v.id
             WHERE m.game_app_id = ?1 AND m.enabled = 1 AND m.deleted_at IS NULL
               AND lower(f.destination_path) = ?2
             ORDER BY m.created_at ASC, m.rowid ASC",
        )?;
        let providers = providers
            .query_map(params![app_id, key], |row| {
                Ok(StoredConflictProvider {
                    mod_id: row.get(0)?,
                    mod_name: row.get(1)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let selected: Option<String> = connection
            .query_row(
                "SELECT winner_mod_id FROM conflict_choices
                 WHERE game_app_id = ?1 AND destination_key = ?2",
                params![app_id, key],
                |row| row.get(0),
            )
            .optional()?;
        let winner_mod_id = selected
            .filter(|id| providers.iter().any(|provider| provider.mod_id == *id))
            .or_else(|| providers.last().map(|provider| provider.mod_id.clone()))
            .context("conflict has no providers")?;
        conflicts.push(StoredConflict {
            destination,
            winner_mod_id,
            providers,
        });
    }
    Ok(conflicts)
}

fn enrich_mod(connection: &Connection, item: &mut StoredMod) -> Result<()> {
    item.name = mod_display_name(connection, item)?;
    let (installed_at, archive_format, source): (u64, String, Option<String>) = connection
        .query_row(
            "SELECT v.imported_at, v.archive_format, n.source_json FROM mods m
         JOIN mod_versions v ON v.mod_id=m.id AND v.id=?2
         LEFT JOIN nexus_sources n ON n.version_id=v.id AND n.archive_sha256=v.archive_hash
         WHERE m.id=?1",
            params![item.id, item.version_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
    let source = source
        .map(|json| serde_json::from_str::<crate::nexus::Source>(&json))
        .transpose()?;
    let candidate = source.as_ref().and_then(|source| {
        if source.selected_file_id != 0 {
            source
                .candidates
                .iter()
                .find(|c| c.file_id == source.selected_file_id)
        } else if source.display_name().is_some() {
            source.candidates.first()
        } else {
            None
        }
    });
    let (version_count, original_filename): (u32, Option<String>) = connection.query_row(
        "SELECT (SELECT COUNT(*) FROM mod_versions WHERE mod_id = ?1),
                (SELECT original_filename FROM import_sources WHERE version_id = ?2)",
        params![item.id, item.version_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let nexus_mod_id = candidate.map_or(0, |c| c.mod_id);
    let source_version = source
        .as_ref()
        .filter(|s| s.selected_file_id != 0)
        .and(candidate)
        .map_or_else(String::new, |c| c.version.clone());
    let version_label = if source_version.is_empty() {
        original_filename
            .map(|name| crate::mod_matching::filename_version(&name, nexus_mod_id))
            .unwrap_or_default()
    } else {
        source_version.clone()
    };
    item.metadata = ModMetadata {
        version_label,
        version_count,
        installed_at,
        archive_format,
        nexus_mod_id,
        nexus_category: source
            .as_ref()
            .and_then(|source| source.category())
            .unwrap_or_default()
            .to_owned(),
        // A shared mod identity does not prove a particular file version.
        source_version,
        nexus_update: if let Some(selected) = source
            .as_ref()
            .filter(|s| s.selected_file_id != 0)
            .and(candidate)
        {
            let json: Option<String> = connection.query_row(
                "SELECT update_json FROM nexus_updates WHERE version_id=?1 AND archive_sha256=?2 AND source_file_id=?3",
                params![item.version_id, item.archive_hash, selected.file_id], |row| row.get(0),
            ).optional()?;
            json.map(|json| serde_json::from_str::<crate::nexus_updates::Update>(&json))
                .transpose()?
                .filter(|u| {
                    u.nexus_mod_id == selected.mod_id && u.installed_version == selected.version
                })
        } else {
            None
        },
    };
    Ok(())
}

fn mod_display_name(connection: &Connection, item: &StoredMod) -> Result<String> {
    let (custom, source, legacy): (Option<String>, Option<String>, bool) = connection.query_row(
        "SELECT m.display_name_override, n.source_json,
            m.updated_at <= CAST(strftime('%s', (SELECT applied_at FROM schema_migrations WHERE version=13)) AS INTEGER)
            AND NOT EXISTS (SELECT 1 FROM import_sources WHERE version_id=?2)
         FROM mods m
         LEFT JOIN nexus_sources n ON n.version_id = ?2 AND n.archive_sha256 = ?3
         WHERE m.id = ?1",
        params![item.id, item.version_id, item.archive_hash],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let source = source
        .map(|json| serde_json::from_str::<crate::nexus::Source>(&json))
        .transpose()?;
    if let Some(custom) = custom {
        // Metadata may arrive after the legacy-name migration has run.
        let archive_name = legacy
            && custom == item.name
            && source.as_ref().is_some_and(|source| {
                source.candidates.iter().any(|candidate| {
                    Path::new(&candidate.file_name)
                        .file_stem()
                        .and_then(|s| s.to_str())
                        == Some(custom.as_str())
                })
            });
        if !archive_name {
            return Ok(custom);
        }
    }
    Ok(source
        .as_ref()
        .and_then(|s| s.display_name())
        .unwrap_or(&item.name)
        .to_owned())
}

fn apply_migrations(connection: &mut Connection) -> Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            version INTEGER PRIMARY KEY,
            applied_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
         );
         INSERT OR IGNORE INTO schema_migrations(version) VALUES (1);",
    )?;
    for (version, sql) in MIGRATIONS {
        let applied = connection
            .query_row(
                "SELECT 1 FROM schema_migrations WHERE version = ?1",
                [version],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if applied {
            continue;
        }
        let transaction = connection.transaction()?;
        if *version == 16 {
            crate::identity::migrate(&transaction)?;
        }
        transaction.execute_batch(sql)?;
        transaction.execute(
            "INSERT INTO schema_migrations(version) VALUES (?1)",
            [version],
        )?;
        transaction.commit()?;
    }
    Ok(())
}

fn unix_seconds() -> Result<i64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lgm_core::archive::ExtractedFile;
    use lgm_core::steam::GameState;
    use tempfile::TempDir;

    #[test]
    fn nexus_display_names_upgrade_without_losing_originals_or_custom_names() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("lgmd.db");
        let db = Database::open(&path).unwrap();
        db.store_discovery(Some(&GameInstallation {
            app_id: "1091500".into(),
            name: "Cyberpunk".into(),
            platform: "steam".into(),
            install_path: "/games/fixture".into(),
            build_id: "42".into(),
            runtime: None,
            state: GameState::Found,
        }))
        .unwrap();
        let source = crate::nexus::Source {
            md5: "b".repeat(32),
            checked_at: 42,
            selected_file_id: 1,
            candidates: vec![crate::nexus::Candidate {
                game_domain: "cyberpunk2077".into(),
                mod_id: 7780,
                file_id: 1,
                mod_name: "Codeware".into(),
                file_name: "Codeware-123-1-2.zip".into(),
                version: "1.2".into(),
                category: Some("Modders Resources".into()),
            }],
        };
        for (id, name) in [
            ("default", "Codeware-123-1-2"),
            ("custom", "My custom label"),
            ("legacy", "Codeware-123-1-2"),
            ("late", "Codeware-123-1-2"),
        ] {
            let archive_hash = format!("{:x}", Sha256::digest(id.as_bytes()));
            db.register_import(
                &lgm_core::game_id::GameId::steam(1091500).unwrap(),
                id,
                &format!("v-{id}"),
                name,
                Path::new("/store/fixture"),
                ManualImportSource {
                    path: Path::new("/downloads/Codeware-123-1-2.zip"),
                    archive_size: 10,
                },
                &ExtractedArchive {
                    sha256: archive_hash.clone(),
                    format: "zip".into(),
                    files: vec![],
                },
                false,
            )
            .unwrap();
            if id != "late" {
                db.save_nexus_source(id, &format!("v-{id}"), &archive_hash, &source)
                    .unwrap();
            }
        }
        // Existing version-12 installations have no explicit override column.
        db.lock().unwrap().execute_batch("DELETE FROM import_sources WHERE version_id IN ('v-legacy','v-late'); DROP TRIGGER mod_versions_first_active; DROP INDEX mod_versions_mod_idx; ALTER TABLE mods DROP COLUMN active_version_id; ALTER TABLE mods DROP COLUMN display_name_override; DROP TABLE mod_configurations; DROP TABLE minecraft_workspaces; DROP TABLE nexus_updates; DROP TABLE minecraft_accounts; DROP TABLE minecraft_auth_settings; DROP TABLE curseforge_settings; DELETE FROM schema_migrations WHERE version>=13;").unwrap();
        drop(db);
        let db = Database::open(&path).unwrap();
        let names: Vec<_> = db
            .list_mods("steam:1091500")
            .unwrap()
            .into_iter()
            .map(|m| m.name)
            .collect();
        assert_eq!(
            names,
            [
                "Codeware",
                "My custom label",
                "Codeware",
                "Codeware-123-1-2"
            ]
        );
        db.save_nexus_source(
            "late",
            "v-late",
            &format!("{:x}", Sha256::digest(b"late")),
            &source,
        )
        .unwrap();
        assert_eq!(db.get_mod("late").unwrap().unwrap().r#mod.name, "Codeware");
        let details = db.get_mod("default").unwrap().unwrap();
        assert_eq!(details.r#mod.name, "Codeware");
        assert!(details.r#mod.metadata.installed_at > 0);
        assert_eq!(details.r#mod.metadata.archive_format, "zip");
        assert_eq!(details.r#mod.metadata.source_version, "1.2");
        assert_eq!(details.r#mod.metadata.nexus_mod_id, 7780);
        assert_eq!(details.r#mod.metadata.nexus_category, "Modders Resources");
        assert_eq!(
            details.source.unwrap().original_filename,
            "Codeware-123-1-2.zip"
        );
        let original: String = db
            .lock()
            .unwrap()
            .query_row("SELECT name FROM mods WHERE id='default'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(original, "Codeware-123-1-2");
        assert_eq!(
            db.select_nexus_source("default", 0)
                .unwrap()
                .selected_file_id,
            0
        );
        assert_eq!(
            db.get_mod("default")
                .unwrap()
                .unwrap()
                .nexus
                .unwrap()
                .selected_file_id,
            0
        );
        assert_eq!(
            db.rename_mod("default", "My new label").unwrap().name,
            "My new label"
        );
        assert_eq!(
            db.get_mod("default").unwrap().unwrap().r#mod.name,
            "My new label"
        );
    }

    #[test]
    fn nexus_provenance_survives_upgrade_restart_and_explicit_selection() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("lgmd.db");
        let database = Database::open(&path).unwrap();
        // Simulate an existing version-11 database before the additive migration.
        database
            .lock()
            .unwrap()
            .execute_batch(
                "DROP TABLE nexus_sources; DELETE FROM schema_migrations WHERE version = 12;",
            )
            .unwrap();
        drop(database);
        let database = Database::open(&path).unwrap();
        database
            .store_discovery(Some(&GameInstallation {
                app_id: "1091500".into(),
                name: "Cyberpunk 2077".into(),
                platform: "steam".into(),
                install_path: "/games/Cyberpunk".into(),
                build_id: "42".into(),
                runtime: None,
                state: GameState::Found,
            }))
            .unwrap();
        let sha256 = "a".repeat(64);
        database
            .register_import(
                &lgm_core::game_id::GameId::steam(1091500).unwrap(),
                "mod",
                "version",
                "My custom name",
                Path::new("/store/mod"),
                ManualImportSource {
                    path: Path::new("/downloads/original.zip"),
                    archive_size: 10,
                },
                &ExtractedArchive {
                    sha256: sha256.clone(),
                    format: "zip".into(),
                    files: Vec::new(),
                },
                false,
            )
            .unwrap();
        assert!(database.get_mod("mod").unwrap().unwrap().nexus.is_none());
        let mut source = crate::nexus::Source {
            md5: "b".repeat(32),
            checked_at: 42,
            selected_file_id: 0,
            candidates: vec![],
        };
        database
            .save_nexus_source("mod", "version", &sha256, &source)
            .unwrap();
        assert!(
            database
                .get_mod("mod")
                .unwrap()
                .unwrap()
                .nexus
                .unwrap()
                .candidates
                .is_empty()
        );
        source.candidates = [1, 2]
            .into_iter()
            .map(|id| crate::nexus::Candidate {
                game_domain: "cyberpunk2077".into(),
                mod_id: 7780,
                file_id: id,
                mod_name: "Codeware".into(),
                file_name: "Codeware.zip".into(),
                version: "1.2".into(),
                category: Some("Modders Resources".into()),
            })
            .collect();
        database
            .save_nexus_source("mod", "version", &sha256, &source)
            .unwrap();
        assert!(database.select_nexus_source("mod", 99).is_err());
        assert_eq!(
            database
                .select_nexus_source("mod", 2)
                .unwrap()
                .selected_file_id,
            2
        );
        assert!(
            database
                .save_nexus_source("mod", "stale-version", &sha256, &source)
                .is_err()
        );
        assert!(
            database
                .save_nexus_source("mod", "version", &"c".repeat(64), &source)
                .is_err()
        );
        drop(database);
        let database = Database::open(&path).unwrap();
        let details = database.get_mod("mod").unwrap().unwrap();
        assert_eq!(details.nexus.unwrap().selected_file_id, 2);
        assert_eq!(details.r#mod.name, "My custom name");
        assert!(details.r#mod.enabled);
        assert_eq!(details.source.unwrap().original_filename, "original.zip");
        database.remove_mod("mod").unwrap();
        assert!(database.select_nexus_source("mod", 1).is_err());
        assert!(
            database
                .save_nexus_source("mod", "version", &sha256, &source)
                .is_err()
        );
    }

    #[test]
    fn discovery_is_persisted_and_can_become_missing() {
        let temp = TempDir::new().unwrap();
        let database = Database::open(&temp.path().join("lgmd.db")).unwrap();
        let game = GameInstallation {
            app_id: "1091500".into(),
            name: "Cyberpunk 2077".into(),
            platform: "steam".into(),
            install_path: "/games/Cyberpunk 2077".into(),
            build_id: "42".into(),
            runtime: Some("Proton Test".into()),
            state: GameState::Found,
        };
        database.store_discovery(Some(&game)).unwrap();
        assert_eq!(database.list_games().unwrap()[0].state, "found");
        database.store_discovery(None).unwrap();
        assert_eq!(database.list_games().unwrap()[0].state, "missing");
    }

    fn frozen_discovery_fixture(database: &Database, root: &Path) -> GameInstallation {
        let game = GameInstallation {
            app_id: "1091500".into(),
            name: "Cyberpunk fixture".into(),
            platform: "steam".into(),
            install_path: root.join("game"),
            build_id: "42".into(),
            runtime: None,
            state: GameState::Found,
        };
        fs::create_dir(&game.install_path).unwrap();
        fs::write(game.install_path.join("original.bin"), b"original").unwrap();
        database.store_discovery(Some(&game)).unwrap();
        let baseline = lgm_core::baseline::ObservedBaseline::capture(&game.install_path).unwrap();
        let baseline_path = root.join("baseline.json");
        baseline.write_atomic(&baseline_path).unwrap();
        database
            .register_baseline(
                "steam:1091500",
                &StoredBaseline {
                    id: "baseline".into(),
                    build_id: game.build_id.clone(),
                    install_path: game.install_path.display().to_string(),
                    identity_hash: baseline.identity_sha256.clone(),
                    manifest_path: baseline_path.display().to_string(),
                    file_count: baseline.file_count() as u64,
                    total_size: baseline.total_size(),
                },
            )
            .unwrap();
        let generation = ProjectionGeneration::resolve(
            "frozen-plan".into(),
            "steam:1091500".into(),
            game.build_id.clone(),
            game.install_path.clone(),
            "baseline".into(),
            baseline.identity_sha256,
            vec![],
            &HashMap::new(),
        )
        .unwrap();
        let path = root.join("generation.json");
        let hash = generation.write_atomic(&path).unwrap();
        database
            .register_generation(&generation, &hash, &path)
            .unwrap();
        game
    }

    #[test]
    fn steam_build_and_path_changes_invalidate_plans_without_rewriting_frozen_content() {
        for change in ["build", "path"] {
            let temp = TempDir::new().unwrap();
            let path = temp.path().join("lgmd.db");
            let db = Database::open(&path).unwrap();
            let game = frozen_discovery_fixture(&db, temp.path());
            let manifests = [
                temp.path().join("baseline.json"),
                temp.path().join("generation.json"),
            ]
            .map(|p| fs::read(p).unwrap());
            let mut current = game.clone();
            current.runtime = Some("New Proton".into());
            db.store_discovery(Some(&current)).unwrap();
            assert_eq!(
                db.latest_preparation("steam:1091500")
                    .unwrap()
                    .unwrap()
                    .state,
                "prepared"
            );
            let expected = if change == "build" {
                current.build_id = "43".into();
                // Older daemons may already have refreshed games without
                // retiring the frozen generation. Status must still be stale.
                db.lock()
                    .unwrap()
                    .execute(
                        "UPDATE games SET build_id='43' WHERE app_id='steam:1091500'",
                        [],
                    )
                    .unwrap();
                "build_changed"
            } else {
                current.install_path = temp.path().join("moved-game");
                db.lock()
                    .unwrap()
                    .execute(
                        "UPDATE games SET install_path=?1 WHERE app_id='steam:1091500'",
                        [current.install_path.to_str().unwrap()],
                    )
                    .unwrap();
                "installation_changed"
            };
            assert_eq!(
                db.latest_preparation("steam:1091500")
                    .unwrap()
                    .unwrap()
                    .state,
                expected
            );
            assert_eq!(
                db.generation("frozen-plan").unwrap().unwrap().state,
                "prepared"
            );
            db.store_discovery(Some(&current)).unwrap();
            assert_eq!(
                db.generation("frozen-plan").unwrap().unwrap().state,
                "retired"
            );
            drop(db);
            let db = Database::open(&path).unwrap();
            let status = db.latest_preparation("steam:1091500").unwrap().unwrap();
            assert_eq!(status.state, expected);
            assert_eq!(status.game_build_id, "42");
            assert_eq!(status.generation_id, "frozen-plan");
            for (file, before) in ["baseline.json", "generation.json"]
                .into_iter()
                .zip(&manifests)
            {
                assert_eq!(&fs::read(temp.path().join(file)).unwrap(), before);
            }
            assert_eq!(
                fs::read(game.install_path.join("original.bin")).unwrap(),
                b"original"
            );
            // Switching Steam back must not silently resurrect a retired plan.
            db.store_discovery(Some(&game)).unwrap();
            assert_eq!(
                db.latest_preparation("steam:1091500")
                    .unwrap()
                    .unwrap()
                    .state,
                "retired"
            );
        }
    }

    #[test]
    fn discovery_keeps_live_sessions_pinned_and_only_retires_changed_plans_after_cleanup() {
        for changed in [false, true] {
            let temp = TempDir::new().unwrap();
            let db = Database::open(&temp.path().join("lgmd.db")).unwrap();
            let mut game = frozen_discovery_fixture(&db, temp.path());
            db.create_session(
                "session",
                "steam:1091500",
                "frozen-plan",
                "token",
                &game.install_path,
                &temp.path().join("output"),
            )
            .unwrap();
            db.mark_session_mounted("session").unwrap();
            if changed {
                game.build_id = "43".into();
            }
            db.store_discovery(Some(&game)).unwrap();
            assert_eq!(
                db.generation("frozen-plan").unwrap().unwrap().state,
                "active"
            );
            assert_eq!(db.session("session").unwrap().unwrap().state, "mounted");
            assert_eq!(
                db.latest_preparation("steam:1091500")
                    .unwrap()
                    .unwrap()
                    .state,
                if changed { "build_changed" } else { "active" }
            );
            db.mark_session_unmounted("session").unwrap();
            assert_eq!(
                db.generation("frozen-plan").unwrap().unwrap().state,
                if changed { "retired" } else { "prepared" }
            );
        }
    }

    #[test]
    fn mods_remain_in_stable_installation_order() {
        let temp = TempDir::new().unwrap();
        let database = Database::open(&temp.path().join("lgmd.db")).unwrap();
        let game = GameInstallation {
            app_id: "1091500".into(),
            name: "Cyberpunk 2077".into(),
            platform: "steam".into(),
            install_path: "/games/Cyberpunk 2077".into(),
            build_id: "42".into(),
            runtime: Some("Proton Test".into()),
            state: GameState::Found,
        };
        database.store_discovery(Some(&game)).unwrap();
        let mut extracted = ExtractedArchive {
            sha256: "a".repeat(64),
            format: "zip".into(),
            files: Vec::new(),
        };
        database
            .register_import(
                &lgm_core::game_id::GameId::steam(1091500).unwrap(),
                "first",
                "first-version",
                "First",
                Path::new("/store/first"),
                ManualImportSource {
                    path: Path::new("/downloads/first.zip"),
                    archive_size: 10,
                },
                &extracted,
                false,
            )
            .unwrap();
        assert!(
            database
                .register_import(
                    &lgm_core::game_id::GameId::steam(1091500).unwrap(),
                    "duplicate",
                    "duplicate-version",
                    "Duplicate",
                    Path::new("/store/duplicate"),
                    ManualImportSource {
                        path: Path::new("/downloads/copy.zip"),
                        archive_size: 10
                    },
                    &extracted,
                    false,
                )
                .is_err()
        );
        assert_eq!(database.list_mods("steam:1091500").unwrap().len(), 1);
        database
            .register_import(
                &lgm_core::game_id::GameId::steam(1091500).unwrap(),
                "second",
                "second-version",
                "Second",
                Path::new("/store/second"),
                ManualImportSource {
                    path: Path::new("/downloads/second.zip"),
                    archive_size: 20,
                },
                {
                    extracted.sha256 = "b".repeat(64);
                    &extracted
                },
                false,
            )
            .unwrap();

        let mods = database.list_mods("steam:1091500").unwrap();
        assert_eq!(
            mods.iter()
                .map(|item| item.name.as_str())
                .collect::<Vec<_>>(),
            ["First", "Second"]
        );
        assert_eq!(
            database.rename_mod("first", "Renamed").unwrap().name,
            "Renamed"
        );
        database.remove_mod("second").unwrap();
        let remaining = database.list_mods("steam:1091500").unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].name, "Renamed");
        assert!(database.get_mod("second").unwrap().is_none());
        // Removing a registry entry makes its archive eligible for a fresh import.
        database
            .register_import(
                &lgm_core::game_id::GameId::steam(1091500).unwrap(),
                "reinstalled",
                "reinstalled-version",
                "Reinstalled",
                Path::new("/store/reinstalled"),
                ManualImportSource {
                    path: Path::new("/downloads/second.zip"),
                    archive_size: 20,
                },
                &extracted,
                false,
            )
            .unwrap();
    }

    #[test]
    fn enabled_mod_conflicts_have_a_persisted_winner() {
        let temp = TempDir::new().unwrap();
        let database = Database::open(&temp.path().join("lgmd.db")).unwrap();
        let game = GameInstallation {
            app_id: "1091500".into(),
            name: "Cyberpunk 2077".into(),
            platform: "steam".into(),
            install_path: "/games/Cyberpunk 2077".into(),
            build_id: "42".into(),
            runtime: Some("Proton Test".into()),
            state: GameState::Found,
        };
        database.store_discovery(Some(&game)).unwrap();
        for (id, name, hash) in [("first", "First", "a"), ("second", "Second", "b")] {
            let extracted = ExtractedArchive {
                sha256: hash.repeat(64),
                format: "zip".into(),
                files: vec![ExtractedFile {
                    source_path: "shared.archive".into(),
                    destination: "archive/pc/mod/Shared.archive".into(),
                    kind: "archive".into(),
                    size: 1,
                    sha256: hash.repeat(64),
                }],
            };
            database
                .register_import(
                    &lgm_core::game_id::GameId::steam(1091500).unwrap(),
                    id,
                    &format!("{id}-version"),
                    name,
                    Path::new("/store/mod"),
                    ManualImportSource {
                        path: Path::new("/downloads/mod.zip"),
                        archive_size: 10,
                    },
                    &extracted,
                    false,
                )
                .unwrap();
        }

        let conflict = database.list_conflicts("steam:1091500").unwrap().remove(0);
        assert_eq!(conflict.winner_mod_id, "second");
        assert_eq!(conflict.providers.len(), 2);
        database
            .set_conflict_winner("steam:1091500", "ARCHIVE/PC/MOD/SHARED.ARCHIVE", "first")
            .unwrap();
        assert_eq!(
            database.list_conflicts("steam:1091500").unwrap()[0].winner_mod_id,
            "first"
        );
        database.set_mod_enabled("second", false).unwrap();
        assert!(database.list_conflicts("steam:1091500").unwrap().is_empty());
    }

    #[test]
    fn settings_reset_is_durable_scoped_and_keeps_prior_files() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("lgmd.db");
        let retained = temp.path().join("old-settings.json");
        std::fs::write(&retained, b"retained settings").unwrap();
        let database = Database::open(&path).unwrap();
        database
            .store_discovery(Some(&GameInstallation {
                app_id: "1091500".into(),
                name: "Cyberpunk 2077".into(),
                platform: "steam".into(),
                install_path: "/games/Cyberpunk 2077".into(),
                build_id: "42".into(),
                runtime: None,
                state: GameState::Found,
            }))
            .unwrap();
        database
            .reset_settings("steam:1091500", "cet-owner")
            .unwrap();
        drop(database);
        let reopened = Database::open(&path).unwrap();
        assert_eq!(
            reopened.settings_resets("steam:1091500").unwrap()["cet-owner"],
            0
        );
        assert!(reopened.settings_resets("another-game").unwrap().is_empty());
        assert_eq!(std::fs::read(retained).unwrap(), b"retained settings");
    }

    #[test]
    fn operations_belong_to_a_known_game_a_minecraft_instance_or_shared_work() {
        let temp = TempDir::new().unwrap();
        let database = Database::open(&temp.path().join("lgmd.db")).unwrap();
        // Neither has a row in the game library, and neither gains one.
        database
            .create_operation("instance", "download_game", "minecraft:pack")
            .unwrap();
        database
            .create_operation("java", "java_runtime", "lgmod:java-21")
            .unwrap();
        assert!(
            database
                .create_operation("java-again", "java_runtime", "lgmod:java-21")
                .is_err()
        );
        database
            .create_operation("other-java", "java_runtime", "lgmod:java-8")
            .unwrap();
        assert!(database.list_games().unwrap().is_empty());

        for owner in [
            "steam:1091500",
            "lgmod:",
            "lgmod:Java 21",
            "java-21",
            "epic:game",
        ] {
            assert!(
                database.create_operation("bad", "import", owner).is_err(),
                "{owner}"
            );
        }

        let active = database.active_operations("java_runtime").unwrap();
        assert_eq!(
            active.iter().map(|o| o.id.as_str()).collect::<Vec<_>>(),
            ["java", "other-java"]
        );
        // A published result is reported even when cancellation came too late.
        database.request_operation_cancel("java").unwrap();
        database
            .complete_operation("java", "21-21.0.13", "Java 21 installed")
            .unwrap();
        let done = database.get_operation("java").unwrap().unwrap();
        assert_eq!(done.state, "succeeded");
        assert_eq!(done.result_id.as_deref(), Some("21-21.0.13"));
        assert_eq!(done.message, "Java 21 installed");
        assert!(database.complete_operation("java", "x", "again").is_err());
    }

    #[test]
    fn migration_21_keeps_recorded_operations() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("lgmd.db");
        let database = Database::open(&path).unwrap();
        // Put the version-6 table back with one finished record.
        database
            .lock()
            .unwrap()
            .execute_batch(&format!(
                "DROP TABLE operations; {}
                 INSERT INTO games VALUES('steam:1091500','Cyberpunk','steam','/g','1',NULL,'found',1,1);
                 INSERT INTO operations VALUES('old','import','steam:1091500','succeeded',3,3,'Import complete',NULL,'mod',0,10,11);
                 DELETE FROM schema_migrations WHERE version=21;",
                include_str!("../migrations/0006_operations.sql")
            ))
            .unwrap();
        drop(database);
        let database = Database::open(&path).unwrap();
        let old = database.get_operation("old").unwrap().unwrap();
        assert_eq!(old.message, "Import complete");
        assert_eq!(old.result_id.as_deref(), Some("mod"));
        assert_eq!(
            database.operation_game_id("old").unwrap().as_str(),
            "steam:1091500"
        );
        database
            .create_operation("java", "java_runtime", "lgmod:java-21")
            .unwrap();
    }

    #[test]
    fn operations_are_durable_exclusive_and_recovered_after_restart() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("lgmd.db");
        let database = Database::open(&path).unwrap();
        let game = GameInstallation {
            app_id: "1091500".into(),
            name: "Cyberpunk 2077".into(),
            platform: "steam".into(),
            install_path: "/games/Cyberpunk 2077".into(),
            build_id: "42".into(),
            runtime: Some("Proton Test".into()),
            state: GameState::Found,
        };
        database.store_discovery(Some(&game)).unwrap();
        database
            .create_operation("operation", "prepare", "steam:1091500")
            .unwrap();
        assert!(
            database
                .create_operation("other", "prepare", "steam:1091500")
                .is_err()
        );
        database
            .update_operation_progress("operation", 5, 10, "Checking fixture")
            .unwrap();
        assert_eq!(
            database
                .get_operation("operation")
                .unwrap()
                .unwrap()
                .completed_units,
            5
        );
        drop(database);

        let reopened = Database::open(&path).unwrap();
        let recovered = reopened.get_operation("operation").unwrap().unwrap();
        assert_eq!(recovered.state, "failed");
        assert!(recovered.error.unwrap().contains("Daemon stopped"));
        reopened
            .create_operation("replacement", "prepare", "steam:1091500")
            .unwrap();
        assert!(
            reopened
                .request_operation_cancel("replacement")
                .unwrap()
                .cancel_requested
        );
    }
}
