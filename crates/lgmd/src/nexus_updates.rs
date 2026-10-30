//! Anonymous update checks, scoped to the confirmed installed file's update group.
use std::{
    collections::BTreeMap,
    future::Future,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail, ensure};
use lgm_core::integration::{Capability, GameIntegration, Integration};
use serde::{Deserialize, Serialize};

use crate::{
    database::Database,
    nexus::{self, Candidate},
};

const QUERY: &str = "query LGModUpdates($modId:ID!){modFiles(gameId:\"3333\",modId:$modId){fileId modId game{domainName} name version category date groupId changelogText}}";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Update {
    pub checked_at: u64,
    pub nexus_mod_id: u64,
    pub installed_file_id: u64,
    pub installed_version: String,
    pub state: String,
    pub reason: String,
    pub latest: Option<File>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct File {
    pub file_id: u64,
    pub name: String,
    pub version: String,
    pub category: String,
    pub uploaded_at: u64,
    pub group_id: Option<u64>,
    pub changelog: Vec<String>,
}

impl File {
    fn available(&self) -> bool {
        matches!(
            self.category.as_str(),
            "MAIN" | "UPDATE" | "OPTIONAL" | "MISCELLANEOUS"
        )
    }
}

pub async fn lookup(mod_id: u64) -> Result<Vec<File>> {
    ensure!(mod_id > 0, "invalid Nexus mod ID");
    let bytes = nexus::graphql(QUERY, serde_json::json!({"modId": mod_id.to_string()})).await?;
    parse(&bytes, mod_id)
}

fn parse(bytes: &[u8], mod_id: u64) -> Result<Vec<File>> {
    let value: serde_json::Value = serde_json::from_slice(bytes).context("invalid Nexus JSON")?;
    ensure!(
        !value
            .get("errors")
            .is_some_and(|v| v.as_array().is_none_or(|e| !e.is_empty())),
        "Nexus rejected the update check; previous results were kept"
    );
    let rows = value
        .pointer("/data/modFiles")
        .and_then(|v| v.as_array())
        .context("Nexus response missing modFiles")?;
    ensure!(rows.len() <= 3000, "too many Nexus files");
    let mut files = BTreeMap::new();
    for row in rows {
        ensure!(
            row["modId"].as_u64() == Some(mod_id)
                && row.pointer("/game/domainName").and_then(|v| v.as_str())
                    == Some("cyberpunk2077"),
            "Nexus file identity disagrees"
        );
        let text = |key: &str| -> Result<String> {
            let text = row[key].as_str().context("Nexus file missing text")?;
            ensure!(
                text.len() <= 4096 && !text.chars().any(char::is_control),
                "invalid Nexus text"
            );
            Ok(text.into())
        };
        let group_id = match &row["groupId"] {
            serde_json::Value::Null => None,
            v => Some(
                v.as_u64()
                    .filter(|id| *id > 0)
                    .context("invalid Nexus update group")?,
            ),
        };
        let changelog = row["changelogText"]
            .as_array()
            .context("invalid Nexus changelog")?;
        ensure!(changelog.len() <= 128, "Nexus changelog too large");
        let changelog = changelog
            .iter()
            .map(|v| {
                let text = v.as_str().context("invalid Nexus changelog text")?;
                ensure!(
                    text.len() <= 16384
                        && !text
                            .chars()
                            .any(|c| c.is_control() && c != '\n' && c != '\r' && c != '\t'),
                    "invalid Nexus changelog text"
                );
                Ok(text.to_owned())
            })
            .collect::<Result<Vec<_>>>()?;
        ensure!(
            changelog.iter().map(String::len).sum::<usize>() <= 65536,
            "Nexus changelog too large"
        );
        let file = File {
            file_id: row["fileId"]
                .as_u64()
                .filter(|id| *id > 0)
                .context("invalid Nexus file ID")?,
            name: text("name")?,
            version: text("version")?,
            category: text("category")?,
            uploaded_at: row["date"]
                .as_u64()
                .filter(|date| *date > 0)
                .context("invalid Nexus upload date")?,
            group_id,
            changelog,
        };
        ensure!(
            matches!(
                file.category.as_str(),
                "MAIN"
                    | "UPDATE"
                    | "OPTIONAL"
                    | "MISCELLANEOUS"
                    | "OLD_VERSION"
                    | "ARCHIVED"
                    | "REMOVED"
                    | "DELETED"
            ),
            "unknown Nexus file category"
        );
        if let Some(previous) = files.insert(file.file_id, file.clone()) {
            ensure!(previous == file, "conflicting Nexus file identities");
        }
    }
    Ok(files.into_values().collect())
}

pub fn compare(installed: &Candidate, files: &[File], now: u64) -> Update {
    let mut result = Update {
        checked_at: now,
        nexus_mod_id: installed.mod_id,
        installed_file_id: installed.file_id,
        installed_version: installed.version.clone(),
        state: "needs_review".into(),
        reason: "The installed file is no longer listed on Nexus. Review the available downloads."
            .into(),
        latest: None,
    };
    let Some(current) = files.iter().find(|f| f.file_id == installed.file_id) else {
        return result;
    };
    let Some(group) = current.group_id else {
        result.reason = "Nexus has no update group for this file. Review downloads to choose the correct variant.".into();
        return result;
    };
    let newer: Vec<_> = files
        .iter()
        .filter(|f| {
            f.group_id == Some(group) && f.available() && f.uploaded_at > current.uploaded_at
        })
        .collect();
    let newest_date = newer.iter().map(|f| f.uploaded_at).max();
    let newest: Vec<_> = newer
        .into_iter()
        .filter(|f| Some(f.uploaded_at) == newest_date)
        .collect();
    if newest.len() > 1 {
        result.reason = "Several newer files share the latest upload time in this update group. Review the downloads.".into();
    } else if let Some(latest) = newest.first() {
        result.state = "update_available".into();
        result.reason =
            "A newer upload is available in the installed file's Nexus update group.".into();
        result.latest = Some((*latest).clone());
    } else if current.available() {
        result.state = "current".into();
        result.reason = "No newer download was found in this file's Nexus update group.".into();
    } else {
        result.reason = "The installed file is archived or an old version, and no newer download is available in its update group.".into();
    }
    result
}

fn check_cancel(db: &Database, id: &str) -> Result<()> {
    ensure!(
        !db.operation_cancel_requested(id)?,
        "Update check cancelled; already saved results were kept"
    );
    Ok(())
}

pub async fn run(database: Arc<Database>, id: &str, refresh: bool) -> Result<()> {
    run_with_lookup(database, id, refresh, lookup).await
}

async fn run_with_lookup<F, Fut>(
    db: Arc<Database>,
    id: &str,
    refresh: bool,
    lookup: F,
) -> Result<()>
where
    F: Fn(u64) -> Fut,
    Fut: Future<Output = Result<Vec<File>>>,
{
    let game = db.operation_game_id(id)?;
    Integration::for_id(game.clone()).require(Capability::Nexus)?;
    let mods = db.list_mods(game.as_str())?;
    let total = mods.len() as u64;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let (mut available, mut current, mut review, mut skipped, mut unavailable) = (0, 0, 0, 0, 0);
    let mut warnings = Vec::new();
    let mut responses = BTreeMap::<u64, Vec<File>>::new();
    db.update_operation_progress(id, 0, total, "Checking Nexus updates for identified mods")?;
    for (index, item) in mods.iter().enumerate() {
        check_cancel(&db, id)?;
        db.update_operation_progress(
            id,
            index as u64,
            total,
            &format!("Checking updates: {}", item.name),
        )?;
        let Some(details) = db.get_mod(&item.id)? else {
            skipped += 1;
            continue;
        };
        let selected = details.nexus.as_ref().and_then(|s| {
            s.candidates
                .iter()
                .find(|c| c.file_id == s.selected_file_id)
        });
        let Some(selected) = selected else {
            skipped += 1;
            continue;
        };
        let cached = details
            .r#mod
            .metadata
            .nexus_update
            .filter(|u| now.saturating_sub(u.checked_at) < if refresh { 60 } else { 3600 });
        let update = if let Some(cached) = cached {
            cached
        } else {
            if let std::collections::btree_map::Entry::Vacant(entry) =
                responses.entry(selected.mod_id)
            {
                loop {
                    check_cancel(&db, id)?;
                    if nexus::reserve_lookup(
                        SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
                    )
                    .is_ok()
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(150)).await;
                }
                let cancel = async {
                    loop {
                        check_cancel(&db, id)?;
                        tokio::time::sleep(Duration::from_millis(150)).await;
                    }
                    #[allow(unreachable_code)]
                    Ok::<(), anyhow::Error>(())
                };
                let files = tokio::select! { result = lookup(selected.mod_id) => result, result = cancel => { result?; unreachable!() } };
                check_cancel(&db, id)?;
                match files {
                    Ok(files) => {
                        entry.insert(files);
                    }
                    Err(error) => {
                        // Avoid repeatedly hitting the service after a failed request.
                        bail!(
                            "Nexus update check stopped for {}: {error}. Previous results were kept; {available} updates found so far",
                            item.name
                        );
                    }
                }
            }
            let update = compare(selected, &responses[&selected.mod_id], now);
            check_cancel(&db, id)?;
            if let Err(error) =
                db.save_nexus_update(&item.id, &item.version_id, &item.archive_hash, &update)
            {
                unavailable += 1;
                if warnings.len() < 8 {
                    warnings.push(format!("{}: {error}", item.name));
                }
                continue;
            }
            update
        };
        match update.state.as_str() {
            "update_available" => available += 1,
            "current" => current += 1,
            _ => review += 1,
        }
    }
    check_cancel(&db, id)?;
    let mut summary = format!(
        "Nexus update check complete: {available} updates available, {current} current in their update group, {review} need review, {skipped} need an identified source, {unavailable} unavailable"
    );
    if !warnings.is_empty() {
        summary.push_str(&format!(". {}", warnings.join("; ")));
    }
    db.finish_operation_message(id, &summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lgm_core::{
        archive::ExtractedArchive,
        game_id::GameId,
        steam::{GameInstallation, GameState},
    };
    use std::{
        path::Path,
        sync::atomic::{AtomicUsize, Ordering},
    };

    fn candidate() -> Candidate {
        Candidate {
            game_domain: "cyberpunk2077".into(),
            mod_id: 7780,
            file_id: 10,
            mod_name: "Codeware".into(),
            file_name: "codeware.zip".into(),
            version: "1.10-hotfix".into(),
            category: None,
        }
    }

    fn file(id: u64, date: u64, group: Option<u64>, category: &str) -> File {
        File {
            file_id: id,
            name: "Codeware".into(),
            version: "release-final".into(),
            category: category.into(),
            uploaded_at: date,
            group_id: group,
            changelog: vec!["Fixes".into()],
        }
    }

    #[test]
    fn updates_follow_group_and_time_instead_of_version_strings_or_other_variants() {
        let files = vec![
            file(10, 100, Some(5), "OLD_VERSION"),
            file(20, 200, Some(5), "MAIN"),
            file(30, 300, Some(99), "OPTIONAL"),
            file(40, 400, Some(5), "ARCHIVED"),
        ];
        let update = compare(&candidate(), &files, 500);
        assert_eq!(update.state, "update_available");
        assert_eq!(update.latest.unwrap().file_id, 20);
        // An upload with the same version label can still replace the archive.
        let mut same_version = files[..2].to_vec();
        same_version[1].version = candidate().version;
        assert_eq!(
            compare(&candidate(), &same_version, 500).state,
            "update_available"
        );
        let files = vec![
            file(10, 100, Some(5), "MAIN"),
            file(30, 300, Some(99), "MAIN"),
        ];
        assert_eq!(compare(&candidate(), &files, 500).state, "current");
    }

    #[test]
    fn missing_groups_missing_files_old_files_and_tied_uploads_need_review() {
        for files in [
            vec![],
            vec![file(10, 100, None, "MAIN")],
            vec![file(10, 100, Some(5), "OLD_VERSION")],
            vec![
                file(10, 100, Some(5), "MAIN"),
                file(20, 200, Some(5), "MAIN"),
                file(21, 200, Some(5), "MAIN"),
            ],
        ] {
            let update = compare(&candidate(), &files, 500);
            assert_eq!(update.state, "needs_review");
            assert!(update.latest.is_none());
        }
    }

    fn response() -> serde_json::Value {
        serde_json::json!({"data":{"modFiles":[{"fileId":10,"modId":7780,"game":{"domainName":"cyberpunk2077"},
            "name":"Codeware","version":"1.10-hotfix","category":"MAIN","date":100,"groupId":5,"changelogText":["Line one\nLine two"]}]}})
    }

    #[test]
    fn parsing_rejects_partial_graphql_errors_cross_game_conflicts_and_malformed_fields() {
        let parse_value = |v: &serde_json::Value| parse(&serde_json::to_vec(v).unwrap(), 7780);
        assert_eq!(parse_value(&response()).unwrap().len(), 1);
        let mut v = response();
        v["data"]["modFiles"][0]["groupId"] = serde_json::Value::Null;
        assert_eq!(parse_value(&v).unwrap()[0].group_id, None);
        for (pointer, value) in [
            ("/errors", serde_json::json!([{"message":"partial"}])),
            ("/data/modFiles/0/modId", serde_json::json!(99)),
            (
                "/data/modFiles/0/game/domainName",
                serde_json::json!("skyrim"),
            ),
            ("/data/modFiles/0/fileId", serde_json::json!(0)),
            ("/data/modFiles/0/groupId", serde_json::json!("bad")),
            (
                "/data/modFiles/0/category",
                serde_json::json!("NEW_UNKNOWN_CATEGORY"),
            ),
            ("/data/modFiles/0/date", serde_json::json!(-1)),
            ("/data/modFiles/0/name", serde_json::json!("bad\u{0}name")),
            (
                "/data/modFiles/0/changelogText",
                serde_json::json!(["x".repeat(16385)]),
            ),
        ] {
            let mut v = response();
            if pointer == "/errors" {
                v["errors"] = value;
            } else {
                *v.pointer_mut(pointer).unwrap() = value;
            }
            assert!(parse_value(&v).is_err(), "accepted {pointer}");
        }
        let mut v = response();
        let mut duplicate = v["data"]["modFiles"][0].clone();
        v["data"]["modFiles"]
            .as_array_mut()
            .unwrap()
            .push(duplicate.clone());
        assert_eq!(parse_value(&v).unwrap().len(), 1);
        duplicate["version"] = serde_json::json!("conflict");
        v["data"]["modFiles"]
            .as_array_mut()
            .unwrap()
            .push(duplicate);
        assert!(parse_value(&v).is_err());
    }

    fn fixture() -> (tempfile::TempDir, Arc<Database>) {
        let temp = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::open(&temp.path().join("registry.db")).unwrap());
        db.store_discovery(Some(&GameInstallation {
            app_id: "1091500".into(),
            name: "Cyberpunk".into(),
            platform: "steam".into(),
            install_path: temp.path().join("unread-game"),
            build_id: "42".into(),
            runtime: None,
            state: GameState::Found,
        }))
        .unwrap();
        (temp, db)
    }

    fn add(db: &Database, id: &str, selected: bool) {
        db.register_import(
            &GameId::steam(1091500).unwrap(),
            id,
            &format!("v-{id}"),
            id,
            Path::new("/missing/store"),
            crate::database::ManualImportSource {
                path: Path::new("/missing/mod.zip"),
                archive_size: 1,
            },
            &ExtractedArchive {
                sha256: id.repeat(64),
                format: "zip".into(),
                files: vec![],
            },
            false,
        )
        .unwrap();
        db.save_nexus_source(
            id,
            &format!("v-{id}"),
            &id.repeat(64),
            &nexus::Source {
                md5: "a".repeat(32),
                checked_at: 1,
                selected_file_id: if selected { 10 } else { 0 },
                candidates: vec![candidate()],
            },
        )
        .unwrap();
    }

    #[test]
    fn persisted_results_survive_restart_but_not_source_revocation_or_stale_identity() {
        let (temp, db) = fixture();
        add(&db, "a", true);
        let update = compare(&candidate(), &[file(10, 100, Some(5), "MAIN")], 500);
        db.save_nexus_update("a", "v-a", &"a".repeat(64), &update)
            .unwrap();
        let reopened = Database::open(&temp.path().join("registry.db")).unwrap();
        assert_eq!(
            reopened.list_mods("steam:1091500").unwrap()[0]
                .metadata
                .nexus_update,
            Some(update.clone())
        );
        assert!(
            db.save_nexus_update("a", "stale", &"a".repeat(64), &update)
                .is_err()
        );
        assert!(
            db.save_nexus_update("a", "v-a", &"f".repeat(64), &update)
                .is_err()
        );
        db.select_nexus_source("a", 0).unwrap();
        assert!(
            db.save_nexus_update("a", "v-a", &"a".repeat(64), &update)
                .is_err()
        );
        assert!(
            db.get_mod("a")
                .unwrap()
                .unwrap()
                .r#mod
                .metadata
                .nexus_update
                .is_none()
        );
        db.select_nexus_source("a", 10).unwrap();
        assert!(
            db.get_mod("a")
                .unwrap()
                .unwrap()
                .r#mod
                .metadata
                .nexus_update
                .is_none()
        );
        db.remove_mod("a").unwrap();
        assert!(
            db.save_nexus_update("a", "v-a", &"a".repeat(64), &update)
                .is_err()
        );
    }

    #[tokio::test]
    async fn operation_deduplicates_mod_requests_skips_unselected_sources_and_preserves_loadout() {
        let (_temp, db) = fixture();
        add(&db, "a", true);
        add(&db, "b", true);
        add(&db, "c", false);
        db.set_mod_enabled("b", false).unwrap();
        let before: Vec<_> = db
            .list_mods("steam:1091500")
            .unwrap()
            .into_iter()
            .map(|m| {
                (
                    m.id,
                    m.name,
                    m.enabled,
                    m.version_id,
                    m.archive_hash,
                    m.metadata.installed_at,
                )
            })
            .collect();
        let calls = AtomicUsize::new(0);
        db.create_operation("updates", "check_nexus_updates", "steam:1091500")
            .unwrap();
        run_with_lookup(db.clone(), "updates", false, |mod_id| {
            assert_eq!(mod_id, 7780);
            calls.fetch_add(1, Ordering::SeqCst);
            async {
                Ok(vec![
                    file(10, 100, Some(5), "OLD_VERSION"),
                    file(20, 200, Some(5), "MAIN"),
                ])
            }
        })
        .await
        .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let op = db.get_operation("updates").unwrap().unwrap();
        assert_eq!(op.state, "succeeded");
        assert_eq!((op.completed_units, op.total_units), (3, 3));
        assert!(op.message.contains("2 updates available"));
        assert!(op.message.contains("1 need an identified source"));
        let after: Vec<_> = db
            .list_mods("steam:1091500")
            .unwrap()
            .into_iter()
            .map(|m| {
                (
                    m.id,
                    m.name,
                    m.enabled,
                    m.version_id,
                    m.archive_hash,
                    m.metadata.installed_at,
                )
            })
            .collect();
        assert_eq!(before, after);
        db.create_operation("cached", "check_nexus_updates", "steam:1091500")
            .unwrap();
        run_with_lookup(db.clone(), "cached", true, |_| async {
            panic!("one-minute cache must also apply to force checks")
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn network_failure_and_cancellation_preserve_previous_results() {
        let (_temp, db) = fixture();
        add(&db, "a", true);
        let update = compare(&candidate(), &[file(10, 100, Some(5), "MAIN")], 1);
        db.save_nexus_update("a", "v-a", &"a".repeat(64), &update)
            .unwrap();
        db.create_operation("failure", "check_nexus_updates", "steam:1091500")
            .unwrap();
        assert!(
            run_with_lookup(db.clone(), "failure", true, |_| async {
                bail!("Nexus unavailable")
            })
            .await
            .is_err()
        );
        assert_eq!(
            db.get_mod("a")
                .unwrap()
                .unwrap()
                .r#mod
                .metadata
                .nexus_update,
            Some(update.clone())
        );
        db.fail_operation("failure", "Nexus unavailable", false)
            .unwrap();
        db.create_operation("cancel", "check_nexus_updates", "steam:1091500")
            .unwrap();
        let cancel_db = db.clone();
        let error = run_with_lookup(db.clone(), "cancel", true, move |_| {
            let db = cancel_db.clone();
            async move {
                db.request_operation_cancel("cancel")?;
                std::future::pending::<Result<Vec<File>>>().await
            }
        })
        .await
        .unwrap_err();
        assert!(error.to_string().contains("cancelled"));
        assert_eq!(
            db.get_mod("a")
                .unwrap()
                .unwrap()
                .r#mod
                .metadata
                .nexus_update,
            Some(update)
        );
    }

    #[tokio::test]
    #[ignore = "opt-in read-only Nexus request"]
    async fn live_anonymous_codeware_update_check() {
        let files = lookup(7780).await.unwrap();
        assert!(files.iter().any(|f| f.file_id == 161780));
        let mut installed = candidate();
        installed.file_id = 161780;
        installed.version = "1.20.5".into();
        let update = compare(
            &installed,
            &files,
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs(),
        );
        assert_eq!(update.state, "update_available");
        assert!(update.latest.unwrap().file_id != installed.file_id);
    }
}
