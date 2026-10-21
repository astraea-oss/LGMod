//! Registry migration only. Frozen manifests, reports, settings, tokens and
//! paths are not rewritten. Every foreign-key owner moves in one transaction.
use anyhow::{Context, Result, bail};
use lgm_core::game_id::GameId;
use rusqlite::{Connection, Transaction, functions::FunctionFlags, params};
use std::{collections::HashSet, fs::OpenOptions, os::unix::fs::OpenOptionsExt, path::Path};

pub fn register_validator(connection: &Connection) -> Result<()> {
    connection.create_scalar_function(
        "lgm_valid_game_id",
        2,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |context| {
            let value = context.get::<String>(0)?;
            let platform = context.get::<String>(1)?;
            Ok(value
                .parse::<GameId>()
                .is_ok_and(|id| id.platform() == platform))
        },
    )?;
    Ok(())
}

pub fn migrate(transaction: &Transaction<'_>) -> Result<()> {
    let games = transaction
        .prepare("SELECT app_id, platform FROM games")?
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut identities = HashSet::new();
    let mut mapping = Vec::new();
    for (old, platform) in games {
        let id = if old.contains(':') {
            old.parse::<GameId>()?
        } else {
            if platform != "steam" {
                bail!("Cannot infer the namespace for legacy game {old}");
            }
            GameId::from_legacy_steam(&old)?
        };
        if id.platform() != platform {
            bail!("Game identity and platform disagree for {old}");
        }
        if !identities.insert(id.clone()) {
            bail!("Canonical game identity collision for {id}");
        }
        mapping.push((old, id));
    }
    transaction.execute_batch("PRAGMA defer_foreign_keys=ON;")?;
    for (old, id) in mapping {
        if old == id.as_str() {
            continue;
        }
        for table in [
            "mods",
            "conflict_choices",
            "observed_baselines",
            "projection_generations",
            "operations",
            "sessions",
            "settings_resets",
            "mod_configurations",
        ] {
            transaction.execute(
                &format!("UPDATE {table} SET game_app_id=?1 WHERE game_app_id=?2"),
                params![id.as_str(), old],
            )?;
        }
        transaction.execute(
            "UPDATE games SET app_id=?1 WHERE app_id=?2",
            params![id.as_str(), old],
        )?;
    }
    let broken: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_foreign_key_check)",
        [],
        |row| row.get(0),
    )?;
    if broken {
        bail!("Game identity migration failed foreign-key validation");
    }
    Ok(())
}

/// SQLite's backup API includes WAL contents; copying just the .db file does
/// not. Unique, private backups are never overwritten, including after retries.
pub fn backup_before_migration(connection: &Connection, path: &Path) -> Result<()> {
    let has_migrations:bool=connection.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='schema_migrations')",[],|row|row.get(0))?;
    if !has_migrations {
        return Ok(());
    }
    let version: i64 = connection.query_row(
        "SELECT COALESCE(MAX(version),0) FROM schema_migrations",
        [],
        |row| row.get(0),
    )?;
    if !(2..16).contains(&version) {
        return Ok(());
    }
    let name = path
        .file_name()
        .context("database path has no filename")?
        .to_string_lossy();
    let backup = path.with_file_name(format!(
        "{name}.before-identity-v16-{}.db",
        uuid::Uuid::new_v4()
    ));
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&backup)
        .context("create pre-migration database backup")?;
    drop(file);
    let mut destination = Connection::open(&backup)?;
    rusqlite::backup::Backup::new(connection, &mut destination)?
        .run_to_completion(128, std::time::Duration::from_millis(10), None)
        .context("save complete pre-migration database backup")?;
    // Leave a standalone backup, not a database dependent on WAL sidecars.
    destination.pragma_update(None, "journal_mode", "DELETE")?;
    eprintln!(
        "Saved database backup before game identity migration: {}",
        backup.display()
    );
    Ok(())
}
