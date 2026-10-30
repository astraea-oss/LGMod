//! Durable library-wide identification. Changes only supplemental provenance.
use std::{
    collections::BTreeMap,
    future::Future,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail};
use lgm_core::integration::{Capability, GameIntegration, Integration};
use lgm_core::paths::AppPaths;

use crate::{
    database::Database,
    nexus::{self, Candidate, Source},
};

fn check_cancel(database: &Database, id: &str) -> Result<()> {
    if database.operation_cancel_requested(id)? {
        bail!("Identification cancelled; already saved matches were kept");
    }
    Ok(())
}

pub async fn run(
    paths: Arc<AppPaths>,
    database: Arc<Database>,
    id: &str,
    refresh: bool,
) -> Result<()> {
    run_with_lookup(paths, database, id, refresh, nexus::lookup_batch).await
}

async fn run_with_lookup<F, Fut>(
    paths: Arc<AppPaths>,
    database: Arc<Database>,
    id: &str,
    refresh: bool,
    lookup: F,
) -> Result<()>
where
    F: Fn(Vec<String>) -> Fut,
    Fut: Future<Output = Result<BTreeMap<String, Vec<Candidate>>>>,
{
    let game_id = database.operation_game_id(id)?;
    Integration::for_id(game_id.clone()).require(Capability::Nexus)?;
    let mods = database.list_mods(game_id.as_str())?;
    let total = mods.len() as u64;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let (mut completed, mut recognised, mut ambiguous, mut unmatched, mut unavailable) =
        (0, 0, 0, 0, 0);
    let mut warnings = Vec::new();
    let mut choices = Vec::new();
    database.update_operation_progress(
        id,
        0,
        total,
        "Identifying Nexus sources for installed mods",
    )?;
    for chunk in mods.chunks(50) {
        let mut pending = Vec::new();
        for item in chunk {
            check_cancel(&database, id)?;
            database.update_operation_progress(
                id,
                completed,
                total,
                &format!("Checking mod archive: {}", item.name),
            )?;
            let details = database.get_mod(&item.id)?;
            let previous = details.and_then(|d| d.nexus);
            // Matches and pending choices are kept until the user asks for a
            // refresh; only unmatched archives are retried after a day.
            if let Some(source) = previous.as_ref().filter(|s| {
                let age = now.saturating_sub(s.checked_at);
                if refresh {
                    age < 60
                } else {
                    !s.candidates.is_empty() || age < 86400
                }
            }) {
                classify(source, &mut recognised, &mut ambiguous, &mut unmatched);
                if source.selected_file_id == 0
                    && !source.candidates.is_empty()
                    && choices.len() < 8
                {
                    choices.push(item.name.clone());
                }
                completed += 1;
                continue;
            }
            let identity = database.archive_identity(&game_id, &item.id);
            let hashed = match (identity, previous.as_ref()) {
                // A saved source belongs to this exact archive, so its MD5 is reusable.
                (Ok((version, sha, _)), Some(source)) => Ok((version, sha, source.md5.clone())),
                (Ok((version, sha, format)), None) => {
                    let root = paths.archives_dir.clone();
                    let hash = sha.clone();
                    let db = database.clone();
                    let operation_id = id.to_owned();
                    tokio::task::spawn_blocking(move || {
                        nexus::archive_md5_with_cancel(&root, &hash, &format, || {
                            check_cancel(&db, &operation_id)
                        })
                    })
                    .await?
                    .map(|md5| (version, sha, md5))
                }
                (Err(error), _) => Err(error),
            };
            check_cancel(&database, id)?;
            completed += 1;
            match hashed {
                Ok((version, sha, md5)) => pending.push((item, version, sha, md5, previous)),
                Err(error) => {
                    unavailable += 1;
                    if warnings.len() < 8 {
                        warnings.push(format!("{}: {error}", item.name));
                    }
                }
            }
        }
        if !pending.is_empty() {
            // Share the per-process pacing with individual lookups. Waiting and
            // HTTP requests remain cancellable; no game or baseline is read.
            loop {
                check_cancel(&database, id)?;
                let time = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
                if nexus::reserve_lookup(time).is_ok() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            database.update_operation_progress(
                id,
                completed,
                total,
                &format!("Looking up {} archive hashes on Nexus", pending.len()),
            )?;
            let hashes = pending
                .iter()
                .map(|(_, _, _, hash, _)| hash.clone())
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect();
            let cancel = async {
                loop {
                    check_cancel(&database, id)?;
                    tokio::time::sleep(Duration::from_millis(150)).await;
                }
                #[allow(unreachable_code)]
                Ok::<(), anyhow::Error>(())
            };
            let matches = tokio::select! {
                result = lookup(hashes) => result?,
                result = cancel => { result?; unreachable!() },
            };
            for (item, version, sha, md5, previous) in pending {
                check_cancel(&database, id)?;
                // Duplicate archives share one response but each installed version
                // gets its own provenance and retains its own chosen source.
                let candidates = matches
                    .get(&md5)
                    .context("Nexus lookup omitted a requested hash")?
                    .clone();
                let selected_file_id = nexus::selected_match(previous.as_ref(), &candidates);
                let source = Source {
                    md5,
                    checked_at: now,
                    selected_file_id,
                    candidates,
                };
                match database.save_nexus_source(&item.id, &version, &sha, &source) {
                    Ok(()) => {
                        classify(&source, &mut recognised, &mut ambiguous, &mut unmatched);
                        if source.selected_file_id == 0
                            && !source.candidates.is_empty()
                            && choices.len() < 8
                        {
                            choices.push(item.name.clone());
                        }
                    }
                    Err(error) => {
                        unavailable += 1;
                        if warnings.len() < 8 {
                            warnings.push(format!("{}: {error}", item.name));
                        }
                    }
                }
            }
        }
    }
    check_cancel(&database, id)?;
    let mut summary = format!(
        "Nexus identification complete: {recognised} recognised, {ambiguous} need a choice, {unmatched} unmatched, {unavailable} unavailable"
    );
    if !choices.is_empty() {
        summary.push_str(&format!(". Review sources for: {}", choices.join("; ")));
    }
    if !warnings.is_empty() {
        summary.push_str(&format!(". {}", warnings.join("; ")));
    }
    database.finish_operation_message(id, &summary)
}

fn classify(source: &Source, recognised: &mut u64, ambiguous: &mut u64, unmatched: &mut u64) {
    if source.candidates.is_empty() {
        *unmatched += 1;
    } else if source.selected_file_id == 0 {
        *ambiguous += 1;
    } else {
        *recognised += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lgm_core::{
        archive::ExtractedArchive,
        steam::{GameInstallation, GameState},
    };
    use sha2::{Digest, Sha256};
    use std::{fs, path::Path};

    fn fixture() -> (tempfile::TempDir, Arc<AppPaths>, Arc<Database>) {
        let temp = tempfile::tempdir().unwrap();
        let directory = |name| {
            let path = temp.path().join(name);
            fs::create_dir(&path).unwrap();
            path
        };
        let paths = AppPaths {
            runtime_dir: directory("runtime"),
            socket: temp.path().join("runtime/socket"),
            data_dir: directory("data"),
            database: temp.path().join("data/lgmd.db"),
            store_dir: directory("store"),
            archives_dir: directory("archives"),
            staging_dir: directory("staging"),
            generations_dir: directory("generations"),
            baseline_dir: directory("baseline"),
            sessions_dir: directory("sessions"),
            outputs_dir: directory("outputs"),
            reservations_dir: directory("reservations"),
        };
        let database = Arc::new(Database::open(&paths.database).unwrap());
        database
            .store_discovery(Some(&GameInstallation {
                app_id: "1091500".into(),
                name: "Cyberpunk".into(),
                platform: "steam".into(),
                install_path: directory("game"),
                build_id: "42".into(),
                runtime: None,
                state: GameState::Found,
            }))
            .unwrap();
        (temp, Arc::new(paths), database)
    }

    fn add(paths: &AppPaths, db: &Database, id: &str, bytes: &[u8]) -> String {
        let sha = format!("{:x}", Sha256::digest(bytes));
        fs::write(paths.archives_dir.join(format!("{sha}.zip")), bytes).unwrap();
        db.register_import(
            &lgm_core::game_id::GameId::steam(1091500).unwrap(),
            id,
            &format!("v-{id}"),
            id,
            Path::new("/store/fixture"),
            crate::database::ManualImportSource {
                path: Path::new("/downloads/mod.zip"),
                archive_size: bytes.len() as u64,
            },
            &ExtractedArchive {
                sha256: sha.clone(),
                format: "zip".into(),
                files: Vec::new(),
            },
            false,
        )
        .unwrap();
        sha
    }

    fn candidate(file_id: u64) -> Candidate {
        Candidate {
            game_domain: "cyberpunk2077".into(),
            mod_id: 7780,
            file_id,
            mod_name: "Codeware".into(),
            file_name: "Codeware.zip".into(),
            version: "1".into(),
            category: Some("Modders Resources".into()),
        }
    }

    #[tokio::test]
    async fn bulk_identification_batches_deduplicates_caches_and_persists_summary() {
        let (temp, paths, db) = fixture();
        add(&paths, &db, "one", b"one");
        add(&paths, &db, "duplicate", b"legacy duplicate");
        // Model an existing duplicate from before imports became idempotent.
        rusqlite::Connection::open(&paths.database)
            .unwrap()
            .execute(
                "UPDATE mod_versions SET archive_hash = ?1 WHERE mod_id = 'duplicate'",
                [format!("{:x}", Sha256::digest(b"one"))],
            )
            .unwrap();
        add(&paths, &db, "two", b"two");
        add(&paths, &db, "three", b"three");
        let missing = add(&paths, &db, "missing", b"missing");
        fs::remove_file(paths.archives_dir.join(format!("{missing}.zip"))).unwrap();
        let cached = add(&paths, &db, "cached", b"cached");
        fs::remove_file(paths.archives_dir.join(format!("{cached}.zip"))).unwrap();
        db.save_nexus_source(
            "cached",
            "v-cached",
            &cached,
            &Source {
                md5: "c".repeat(32),
                checked_at: SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_secs(),
                selected_file_id: 9,
                candidates: vec![candidate(9)],
            },
        )
        .unwrap();
        let registry = |db: &Database| {
            db.list_mods("steam:1091500")
                .unwrap()
                .into_iter()
                .map(|m| {
                    (
                        m.id,
                        m.name,
                        m.enabled,
                        m.version_id,
                        m.archive_hash,
                        m.file_count,
                    )
                })
                .collect::<Vec<_>>()
        };
        let before = registry(&db);
        fs::write(temp.path().join("game/original"), b"untouched").unwrap();
        db.create_operation("bulk", "identify_sources", "steam:1091500")
            .unwrap();
        run_with_lookup(
            paths.clone(),
            db.clone(),
            "bulk",
            false,
            |hashes| async move {
                assert_eq!(hashes.len(), 3);
                Ok(hashes
                    .into_iter()
                    .map(|hash| {
                        let matches = if hash == format!("{:x}", md5::Md5::digest(b"one")) {
                            vec![candidate(1)]
                        } else if hash == format!("{:x}", md5::Md5::digest(b"two")) {
                            vec![candidate(2), candidate(3)]
                        } else {
                            vec![]
                        };
                        (hash, matches)
                    })
                    .collect())
            },
        )
        .await
        .unwrap();
        let operation = db.get_operation("bulk").unwrap().unwrap();
        assert_eq!(operation.state, "succeeded");
        assert_eq!((operation.completed_units, operation.total_units), (6, 6));
        assert!(
            operation
                .message
                .contains("3 recognised, 1 need a choice, 1 unmatched, 1 unavailable")
        );
        assert!(operation.message.contains("missing:"));
        assert_eq!(registry(&db), before);
        assert_eq!(
            fs::read(temp.path().join("game/original")).unwrap(),
            b"untouched"
        );
        let reopened = Database::open(&paths.database).unwrap();
        assert_eq!(
            reopened
                .get_mod("one")
                .unwrap()
                .unwrap()
                .nexus
                .unwrap()
                .selected_file_id,
            1
        );
        assert_eq!(
            reopened
                .get_mod("two")
                .unwrap()
                .unwrap()
                .nexus
                .unwrap()
                .selected_file_id,
            0
        );
        assert!(
            reopened
                .get_mod("three")
                .unwrap()
                .unwrap()
                .nexus
                .unwrap()
                .candidates
                .is_empty()
        );
        assert!(
            reopened
                .get_mod("missing")
                .unwrap()
                .unwrap()
                .nexus
                .is_none()
        );
        assert_eq!(
            reopened.get_operation("bulk").unwrap().unwrap().message,
            operation.message
        );
    }

    #[tokio::test]
    async fn stale_matches_are_kept_and_rechecks_reuse_the_saved_md5() {
        let (_temp, paths, db) = fixture();
        let source = |md5: &str, candidates: Vec<Candidate>| Source {
            md5: md5.into(),
            checked_at: 1,
            selected_file_id: candidates.first().map_or(0, |c| c.file_id),
            candidates,
        };
        // Archives are removed, so any lookup must come from the saved MD5.
        for (id, md5, candidates) in [
            ("matched", "a", vec![candidate(1)]),
            ("unmatched", "b", vec![]),
        ] {
            let sha = add(&paths, &db, id, id.as_bytes());
            fs::remove_file(paths.archives_dir.join(format!("{sha}.zip"))).unwrap();
            db.save_nexus_source(
                id,
                &format!("v-{id}"),
                &sha,
                &source(&md5.repeat(32), candidates),
            )
            .unwrap();
        }
        add(&paths, &db, "new", b"new");
        let lookup = |db: Arc<Database>, operation: &'static str, expected: Vec<String>| {
            move |hashes: Vec<String>| {
                let progress = db
                    .get_operation(operation)
                    .unwrap()
                    .unwrap()
                    .completed_units;
                let expected = expected.clone();
                async move {
                    assert_eq!(progress, 3, "progress counts archives before the lookup");
                    assert_eq!(hashes, expected);
                    Ok(hashes.into_iter().map(|hash| (hash, vec![])).collect())
                }
            }
        };
        let new_md5 = format!("{:x}", md5::Md5::digest(b"new"));
        db.create_operation("stale", "identify_sources", "steam:1091500")
            .unwrap();
        let mut expected = vec!["b".repeat(32), new_md5.clone()];
        expected.sort();
        run_with_lookup(
            paths.clone(),
            db.clone(),
            "stale",
            false,
            lookup(db.clone(), "stale", expected),
        )
        .await
        .unwrap();
        assert_eq!(
            db.get_mod("matched")
                .unwrap()
                .unwrap()
                .nexus
                .unwrap()
                .checked_at,
            1
        );
        db.create_operation("refresh", "identify_sources", "steam:1091500")
            .unwrap();
        // Refresh rechecks the old match; archives checked moments ago are skipped.
        let expected = vec!["a".repeat(32)];
        run_with_lookup(paths, db.clone(), "refresh", true, |hashes: Vec<String>| {
            let expected = expected.clone();
            async move {
                assert_eq!(hashes, expected);
                Ok(hashes.into_iter().map(|hash| (hash, vec![])).collect())
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn cancellation_before_hashing_and_during_network_keeps_prior_metadata() {
        let (_temp, paths, db) = fixture();
        add(&paths, &db, "one", b"one");
        db.create_operation("cancel-before", "identify_sources", "steam:1091500")
            .unwrap();
        db.request_operation_cancel("cancel-before").unwrap();
        assert!(
            run_with_lookup(
                paths.clone(),
                db.clone(),
                "cancel-before",
                false,
                |_| async { panic!("no lookup after cancellation") }
            )
            .await
            .is_err()
        );
        db.fail_operation("cancel-before", "cancelled", true)
            .unwrap();
        db.create_operation("cancel-network", "identify_sources", "steam:1091500")
            .unwrap();
        let cancel_db = db.clone();
        let result = run_with_lookup(paths, db.clone(), "cancel-network", false, move |_| {
            let db = cancel_db.clone();
            async move {
                db.request_operation_cancel("cancel-network")?;
                std::future::pending().await
            }
        })
        .await;
        assert!(result.unwrap_err().to_string().contains("cancelled"));
        assert!(db.get_mod("one").unwrap().unwrap().nexus.is_none());
    }
}
