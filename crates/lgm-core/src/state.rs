//! Versioned owner-compatible snapshots; generation changes are not resets.
use crate::{baseline::hash_file, policy::WritePolicy, session_report::write_atomic};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

#[derive(Debug, Serialize, Deserialize)]
pub struct StateSnapshot {
    pub version: u32,
    pub policy: WritePolicy,
    pub published_owners: BTreeSet<String>,
    pub files: Vec<StateFile>,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct StateFile {
    pub path: PathBuf,
    pub backing: PathBuf,
    pub deleted: bool,
    pub category: String,
    pub owner: String,
    pub compatibility: String,
    pub sha256: String,
    pub size: u64,
}

/// Policy 5 adds disposable runtime outputs; it does not migrate settings.
/// Only that reviewed forward transition may cross a policy-version boundary,
/// and only with an identical owner settings contract in game-relative paths.
pub fn settings_compatible(snapshot: &StateSnapshot, policy: &WritePolicy, owner: &str) -> bool {
    let previous = &snapshot.policy;
    if snapshot.version != 1
        || !(previous.version == policy.version || (previous.version == 4 && policy.version == 5))
        || previous.game_build != policy.game_build
        || previous.baseline != policy.baseline
        || !snapshot.published_owners.contains(owner)
    {
        return false;
    }
    let old: Vec<_> = previous
        .rules
        .iter()
        .filter(|rule| rule.category == "settings" && rule.owner == owner)
        .collect();
    let current: Vec<_> = policy
        .rules
        .iter()
        .filter(|rule| rule.category == "settings" && rule.owner == owner)
        .collect();
    !current.is_empty()
        && old.len() == current.len()
        && current.iter().all(|rule| {
            old.iter().any(|prior| {
                prior.id == rule.id
                    && prior.compatibility == rule.compatibility
                    && previous.mount_prefix.join(&prior.path)
                        == policy.mount_prefix.join(&rule.path)
                    && prior.subtree == rule.subtree
                    && prior.extensions == rule.extensions
                    && prior.operations == rule.operations
            })
        })
}

pub fn seal(
    output: &Path,
    destination: &Path,
    policy: &WritePolicy,
    confirmed: &BTreeSet<String>,
    clean: bool,
) -> Result<()> {
    let published_owners = if clean {
        confirmed.clone()
    } else {
        BTreeSet::new()
    };
    let mut files = Vec::new();
    for entry in walkdir::WalkDir::new(output)
        .follow_links(false)
        .min_depth(1)
    {
        let entry = entry?;
        if entry.file_type().is_dir() {
            continue;
        }
        if !entry.file_type().is_file() {
            bail!("unsupported captured file");
        }
        let backing = entry.path().strip_prefix(output)?.to_path_buf();
        let deleted = backing.starts_with(".lgm-whiteouts");
        let path = if deleted {
            PathBuf::from(fs::read_to_string(entry.path())?)
        } else {
            backing.clone()
        };
        let rule = policy.rule(&path, if deleted { "unlink" } else { "write" });
        let category = match rule {
            Some(rule)
                if clean
                    && (rule.category != "settings" || published_owners.contains(&rule.owner)) =>
            {
                rule.category.clone()
            }
            _ => "quarantined".into(),
        };
        File::open(entry.path())?.sync_all()?;
        files.push(StateFile {
            path,
            backing,
            deleted,
            category,
            owner: rule.map(|r| r.owner.clone()).unwrap_or_default(),
            compatibility: rule.map(|r| r.compatibility.clone()).unwrap_or_default(),
            sha256: hash_file(entry.path())?,
            size: entry.metadata()?.len(),
        });
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    write_atomic(
        destination,
        &StateSnapshot {
            version: 1,
            policy: policy.clone(),
            published_owners,
            files,
        },
    )
}

/// Visit newest snapshots first. Only the newest compatible revision per owner wins.
pub fn replay(
    source: &Path,
    report: &Path,
    destination: &Path,
    policy: &WritePolicy,
    selected: &mut BTreeSet<String>,
) -> Result<usize> {
    if source.symlink_metadata()?.file_type().is_symlink()
        || report.symlink_metadata()?.file_type().is_symlink()
    {
        bail!("settings revision must not traverse a symlink");
    }
    let snapshot: StateSnapshot = serde_json::from_reader(File::open(report)?)?;
    let owners = snapshot
        .published_owners
        .iter()
        .filter(|owner| !selected.contains(*owner) && settings_compatible(&snapshot, policy, owner))
        .cloned()
        .collect::<BTreeSet<_>>();
    let mut count = 0;
    for file in &snapshot.files {
        if file.category != "settings" || !owners.contains(&file.owner) {
            continue;
        }
        let game_path = snapshot.policy.mount_prefix.join(&file.path);
        let Ok(relative) = game_path.strip_prefix(&policy.mount_prefix) else {
            continue;
        };
        let Some(rule) = policy.rule(relative, if file.deleted { "unlink" } else { "write" })
        else {
            continue;
        };
        if rule.category != "settings"
            || rule.owner != file.owner
            || rule.compatibility != file.compatibility
        {
            continue;
        }
        let mut backing = source.to_path_buf();
        if file
            .backing
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
        {
            bail!("invalid captured source path");
        }
        for part in file.backing.components() {
            backing.push(part);
            if backing.symlink_metadata()?.file_type().is_symlink() {
                bail!("captured state traverses a symlink");
            }
        }
        if !backing.is_file()
            || backing.metadata()?.len() != file.size
            || hash_file(&backing)? != file.sha256
        {
            bail!("sealed state changed: {}", file.path.display());
        }
        if file.deleted {
            if fs::read_to_string(&backing)? != file.path.to_string_lossy() {
                bail!("whiteout identity mismatch");
            }
            let directory = destination.join(".lgm-whiteouts");
            fs::create_dir_all(&directory)?;
            let hash = Sha256::digest(relative.as_os_str().as_encoded_bytes());
            fs::write(
                directory.join(format!("{hash:x}")),
                relative.as_os_str().as_encoded_bytes(),
            )?;
        } else {
            let target = destination.join(relative);
            fs::create_dir_all(target.parent().unwrap())?;
            fs::copy(backing, &target)?;
            fs::set_permissions(target, fs::Permissions::from_mode(0o600))?;
        }
        count += 1;
    }
    selected.extend(owners);
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::WriteRule;
    fn policy() -> WritePolicy {
        WritePolicy {
            version: 1,
            game_build: "42".into(),
            baseline: "baseline".into(),
            mount_prefix: "".into(),
            rules: vec![WriteRule {
                id: "config".into(),
                path: "red4ext/config.ini".into(),
                subtree: false,
                extensions: vec![],
                category: "settings".into(),
                owner: "framework".into(),
                compatibility: "schema-1".into(),
                operations: vec!["write".into(), "unlink".into()],
            }],
            inputs: vec![],
        }
    }
    #[test]
    fn reviewed_disposable_policy_upgrade_preserves_only_identical_settings() {
        let temp = tempfile::TempDir::new().unwrap();
        let source = temp.path().join("capture");
        fs::create_dir_all(source.join("red4ext")).unwrap();
        fs::write(source.join("red4ext/config.ini"), b"retained setting").unwrap();
        let report = temp.path().join("state.json");
        let mut previous = policy();
        previous.version = 4;
        seal(
            &source,
            &report,
            &previous,
            &BTreeSet::from(["framework".into()]),
            true,
        )
        .unwrap();
        let mut snapshot: StateSnapshot =
            serde_json::from_reader(File::open(&report).unwrap()).unwrap();
        let mut current = previous.clone();
        current.version = 5;
        let mut disposable = current.rules[0].clone();
        disposable.id = "runtime-cache".into();
        disposable.path = "vkd3d-proton.cache.write".into();
        disposable.category = "disposable".into();
        disposable.owner = "cp77-runtime".into();
        current.rules.push(disposable);
        assert!(settings_compatible(&snapshot, &current, "framework"));
        let replayed = temp.path().join("replay");
        assert_eq!(
            replay(&source, &report, &replayed, &current, &mut BTreeSet::new()).unwrap(),
            1
        );
        assert_eq!(
            fs::read(replayed.join("red4ext/config.ini")).unwrap(),
            b"retained setting"
        );
        for change in 0..9 {
            let mut changed = current.clone();
            match change {
                0 => changed.rules[0].path = "red4ext/other.ini".into(),
                1 => changed.rules[0].compatibility = "schema-2".into(),
                2 => changed.rules[0].subtree = true,
                3 => changed.rules[0].extensions.push("dll".into()),
                4 => changed.rules[0].operations.push("rename".into()),
                5 => changed.game_build = "changed".into(),
                6 => changed.baseline = "changed".into(),
                7 => changed.version = 6,
                _ => {
                    changed.rules.remove(0);
                }
            }
            assert!(
                !settings_compatible(&snapshot, &changed, "framework"),
                "change {change}"
            );
            assert_eq!(
                replay(
                    &source,
                    &report,
                    &temp.path().join(format!("rejected-{change}")),
                    &changed,
                    &mut BTreeSet::new()
                )
                .unwrap(),
                0
            );
        }
        snapshot.policy.version = 3;
        assert!(!settings_compatible(&snapshot, &current, "framework"));
        snapshot.policy.version = 5;
        assert!(!settings_compatible(&snapshot, &previous, "framework"));
        snapshot.policy.version = 4;
        snapshot.published_owners.clear();
        assert!(!settings_compatible(&snapshot, &current, "framework"));
        fs::write(source.join("red4ext/config.ini"), b"changed").unwrap();
        assert!(
            replay(
                &source,
                &report,
                &temp.path().join("tampered"),
                &current,
                &mut BTreeSet::new()
            )
            .is_err()
        );
    }

    #[test]
    fn revisions_survive_unrelated_changes_disable_and_reenable_and_detect_tampering() {
        let temp = tempfile::TempDir::new().unwrap();
        let source = temp.path().join("first");
        fs::create_dir_all(source.join("red4ext")).unwrap();
        let config = source.join("red4ext/config.ini");
        fs::write(&config, b"setting").unwrap();
        let report = temp.path().join("state.json");
        let policy = policy();
        seal(
            &source,
            &report,
            &policy,
            &BTreeSet::from(["framework".into()]),
            true,
        )
        .unwrap();
        let mut changed = policy.clone();
        let mut unrelated = changed.rules[0].clone();
        unrelated.owner = "another-mod".into();
        unrelated.path = "other/config.json".into();
        changed.rules.push(unrelated);
        assert_eq!(
            replay(
                &source,
                &report,
                &temp.path().join("next"),
                &changed,
                &mut BTreeSet::new()
            )
            .unwrap(),
            1
        );
        let mut disabled = policy.clone();
        disabled.rules.clear();
        assert_eq!(
            replay(
                &source,
                &report,
                &temp.path().join("disabled"),
                &disabled,
                &mut BTreeSet::new()
            )
            .unwrap(),
            0
        );
        assert_eq!(
            replay(
                &source,
                &report,
                &temp.path().join("enabled"),
                &policy,
                &mut BTreeSet::new()
            )
            .unwrap(),
            1
        );
        let mut updated = policy.clone();
        updated.rules[0].compatibility = "schema-2".into();
        assert_eq!(
            replay(
                &source,
                &report,
                &temp.path().join("updated"),
                &updated,
                &mut BTreeSet::new()
            )
            .unwrap(),
            0
        );
        fs::write(&config, b"changed").unwrap();
        assert!(
            replay(
                &source,
                &report,
                &temp.path().join("tamper"),
                &policy,
                &mut BTreeSet::new()
            )
            .is_err()
        );
    }
    #[test]
    fn unconfirmed_sessions_do_not_promote_and_whiteouts_replay() {
        let temp = tempfile::TempDir::new().unwrap();
        let source = temp.path().join("source");
        fs::create_dir_all(source.join(".lgm-whiteouts")).unwrap();
        fs::write(
            source.join(".lgm-whiteouts/deletion"),
            b"red4ext/config.ini",
        )
        .unwrap();
        let report = temp.path().join("state.json");
        let policy = policy();
        seal(&source, &report, &policy, &BTreeSet::new(), true).unwrap();
        assert_eq!(
            replay(
                &source,
                &report,
                &temp.path().join("unknown"),
                &policy,
                &mut BTreeSet::new()
            )
            .unwrap(),
            0
        );
        seal(
            &source,
            &report,
            &policy,
            &BTreeSet::from(["framework".into()]),
            false,
        )
        .unwrap();
        assert_eq!(
            replay(
                &source,
                &report,
                &temp.path().join("failed"),
                &policy,
                &mut BTreeSet::new()
            )
            .unwrap(),
            0
        );
        seal(
            &source,
            &report,
            &policy,
            &BTreeSet::from(["framework".into()]),
            true,
        )
        .unwrap();
        let next = temp.path().join("next");
        assert_eq!(
            replay(&source, &report, &next, &policy, &mut BTreeSet::new()).unwrap(),
            1
        );
        assert_eq!(
            fs::read_to_string(
                next.join(".lgm-whiteouts")
                    .read_dir()
                    .unwrap()
                    .next()
                    .unwrap()
                    .unwrap()
                    .path()
            )
            .unwrap(),
            "red4ext/config.ini"
        );
    }
}
