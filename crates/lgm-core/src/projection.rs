use std::{
    collections::{BTreeMap, HashMap},
    fs::{self, File, OpenOptions},
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::baseline::hash_file;

const VERSION: u32 = 1;

#[derive(Clone, Debug)]
pub struct ModCandidate {
    pub destination: String,
    pub source: PathBuf,
    pub mod_id: String,
    pub mod_name: String,
    pub content_hash: String,
    pub size: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectionGeneration {
    pub version: u32,
    pub id: String,
    pub game_app_id: String,
    pub game_build_id: String,
    pub base_root: PathBuf,
    pub baseline_id: String,
    pub baseline_identity_sha256: String,
    pub entries: Vec<ProjectionGenerationEntry>,
    #[serde(default)]
    pub redmod_order: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectionGenerationEntry {
    pub destination: String,
    pub source: PathBuf,
    pub mod_id: String,
    pub mod_name: String,
    pub content_sha256: String,
    pub size: u64,
}

impl ProjectionGeneration {
    pub fn read_verified(path: &Path, expected_sha256: &str) -> Result<Self> {
        let bytes = fs::read(path)
            .with_context(|| format!("read generation manifest {}", path.display()))?;
        let actual = format!("{:x}", Sha256::digest(&bytes));
        if actual != expected_sha256 {
            bail!("generation manifest hash does not match the registry");
        }
        let generation: Self = serde_json::from_slice(&bytes)
            .with_context(|| format!("parse generation manifest {}", path.display()))?;
        generation.validate()?;
        Ok(generation)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn resolve(
        id: String,
        game_app_id: String,
        game_build_id: String,
        base_root: PathBuf,
        baseline_id: String,
        baseline_identity_sha256: String,
        candidates: Vec<ModCandidate>,
        choices: &HashMap<String, String>,
    ) -> Result<Self> {
        let mut grouped: BTreeMap<String, Vec<ModCandidate>> = BTreeMap::new();
        for candidate in candidates {
            validate_destination(&candidate.destination)?;
            grouped
                .entry(candidate.destination.to_lowercase())
                .or_default()
                .push(candidate);
        }
        let mut entries = Vec::with_capacity(grouped.len());
        for (key, providers) in grouped {
            let selected = choices
                .get(&key)
                .and_then(|winner| providers.iter().find(|item| item.mod_id == *winner))
                .unwrap_or_else(|| providers.last().expect("grouped provider is non-empty"));
            let metadata = selected
                .source
                .metadata()
                .with_context(|| format!("read stored file {}", selected.source.display()))?;
            if !metadata.is_file() || metadata.len() != selected.size {
                bail!(
                    "stored mod file metadata changed: {}",
                    selected.source.display()
                );
            }
            if hash_file(&selected.source)? != selected.content_hash {
                bail!(
                    "stored mod file hash changed: {}",
                    selected.source.display()
                );
            }
            entries.push(ProjectionGenerationEntry {
                destination: selected.destination.clone(),
                source: selected.source.clone(),
                mod_id: selected.mod_id.clone(),
                mod_name: selected.mod_name.clone(),
                content_sha256: selected.content_hash.clone(),
                size: selected.size,
            });
        }
        Ok(Self {
            version: VERSION,
            id,
            game_app_id,
            game_build_id,
            base_root,
            baseline_id,
            baseline_identity_sha256,
            entries,
            redmod_order: Vec::new(),
        })
    }

    pub fn write_atomic(&self, path: &Path) -> Result<String> {
        let parent = path.parent().context("generation path has no parent")?;
        fs::create_dir_all(parent)?;
        let mut encoded = serde_json::to_vec_pretty(self)?;
        encoded.push(b'\n');
        let hash = format!("{:x}", Sha256::digest(&encoded));
        let temporary = parent.join(format!(".generation-{}.tmp", Uuid::new_v4()));
        let result = (|| -> Result<()> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&temporary)?;
            file.write_all(&encoded)?;
            file.sync_all()?;
            fs::rename(&temporary, path)?;
            File::open(parent)?.sync_all()?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result.map(|()| hash)
    }

    pub fn validate(&self) -> Result<()> {
        if self.version != VERSION {
            bail!("unsupported generation manifest version {}", self.version);
        }
        if self.id.is_empty()
            || self.game_app_id.is_empty()
            || self.game_build_id.is_empty()
            || self.baseline_id.is_empty()
            || self.baseline_identity_sha256.len() != 64
            || !self.base_root.is_absolute()
        {
            bail!("generation identity is incomplete");
        }
        let mut destinations = std::collections::HashSet::new();
        for entry in &self.entries {
            validate_destination(&entry.destination)?;
            if !destinations.insert(entry.destination.to_lowercase()) {
                bail!("duplicate normalized destination: {}", entry.destination);
            }
            if !entry.source.is_absolute()
                || entry.mod_id.is_empty()
                || entry.content_sha256.len() != 64
            {
                bail!("invalid generation entry for {}", entry.destination);
            }
        }
        Ok(())
    }

    pub fn verify_sources_beneath(&self, store_root: &Path) -> Result<()> {
        self.verify_sources_beneath_with_progress(store_root, |_, _, _| Ok(()))
    }

    pub fn verify_sources_beneath_with_progress(
        &self,
        store_root: &Path,
        mut progress: impl FnMut(u64, u64, &str) -> Result<()>,
    ) -> Result<()> {
        let store_root = store_root
            .canonicalize()
            .context("resolve immutable store root")?;
        let total = self.entries.iter().try_fold(0_u64, |total, entry| {
            total
                .checked_add(entry.size)
                .context("mod verification size overflow")
        })?;
        let mut completed = 0_u64;
        progress(0, total, "")?;
        for entry in &self.entries {
            let relative = entry.source.strip_prefix(&store_root).with_context(|| {
                format!(
                    "source is outside the immutable store: {}",
                    entry.source.display()
                )
            })?;
            let mut current = store_root.clone();
            for component in relative.components() {
                current.push(component);
                if current.symlink_metadata()?.file_type().is_symlink() {
                    bail!(
                        "stored source traverses a symlink: {}",
                        entry.source.display()
                    );
                }
            }
            let metadata = entry.source.metadata()?;
            if !metadata.is_file() || metadata.len() != entry.size {
                bail!("stored source metadata changed: {}", entry.source.display());
            }
            progress(completed, total, &entry.destination)?;
            if crate::baseline::hash_file_with_progress(&entry.source, |bytes| {
                progress(completed.saturating_add(bytes), total, &entry.destination)
            })? != entry.content_sha256
            {
                bail!("stored source hash changed: {}", entry.source.display());
            }
            completed = completed.saturating_add(entry.size);
        }
        progress(completed, total, "")?;
        Ok(())
    }
}

pub fn validate_destination(value: &str) -> Result<()> {
    let path = Path::new(value);
    if value.is_empty() || path.is_absolute() {
        bail!("invalid projection destination: {value}");
    }
    if path
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
    {
        bail!("unsafe projection destination: {value}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn source_verification_reports_chunk_progress_and_still_rejects_tampering() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("mod.archive");
        let bytes = vec![7_u8; 3 * 1024 * 1024];
        fs::write(&source, &bytes).unwrap();
        let generation = ProjectionGeneration {
            version: VERSION,
            id: "fixture".into(),
            game_app_id: "1091500".into(),
            game_build_id: "42".into(),
            base_root: temp.path().into(),
            baseline_id: "baseline".into(),
            baseline_identity_sha256: "a".repeat(64),
            redmod_order: vec![],
            entries: vec![ProjectionGenerationEntry {
                destination: "archive/pc/mod/mod.archive".into(),
                source: source.clone(),
                mod_id: "mod".into(),
                mod_name: "Mod".into(),
                content_sha256: format!("{:x}", Sha256::digest(&bytes)),
                size: bytes.len() as u64,
            }],
        };
        let mut samples = Vec::new();
        generation
            .verify_sources_beneath_with_progress(temp.path(), |completed, total, _| {
                samples.push((completed, total));
                Ok(())
            })
            .unwrap();
        assert!(
            samples
                .iter()
                .any(|(completed, total)| *completed > 0 && completed < total)
        );
        assert!(samples.windows(2).all(|p| p[0].0 <= p[1].0));
        assert_eq!(
            samples.last(),
            Some(&(bytes.len() as u64, bytes.len() as u64))
        );
        assert!(
            generation
                .verify_sources_beneath_with_progress(temp.path(), |_, _, _| bail!(
                    "cancel verification"
                ))
                .unwrap_err()
                .to_string()
                .contains("cancel")
        );
        fs::write(&source, vec![8_u8; bytes.len()]).unwrap();
        assert!(
            generation
                .verify_sources_beneath(temp.path())
                .unwrap_err()
                .to_string()
                .contains("hash changed")
        );
    }
    use tempfile::TempDir;

    #[test]
    fn resolves_default_and_explicit_winners_and_checks_store_integrity() {
        let temp = TempDir::new().unwrap();
        let first = temp.path().join("first");
        let second = temp.path().join("second");
        fs::write(&first, b"first").unwrap();
        fs::write(&second, b"second").unwrap();
        let candidate = |id: &str, source: PathBuf, bytes: &[u8]| ModCandidate {
            destination: "Archive/PC/Mod/shared.archive".into(),
            source,
            mod_id: id.into(),
            mod_name: id.into(),
            content_hash: format!("{:x}", Sha256::digest(bytes)),
            size: bytes.len() as u64,
        };
        let candidates = vec![
            candidate("first", first.clone(), b"first"),
            candidate("second", second, b"second"),
        ];
        let generation = ProjectionGeneration::resolve(
            "generation".into(),
            "game".into(),
            "build".into(),
            temp.path().into(),
            "baseline".into(),
            "c".repeat(64),
            candidates.clone(),
            &HashMap::new(),
        )
        .unwrap();
        assert_eq!(generation.entries[0].mod_id, "second");
        let choices = HashMap::from([("archive/pc/mod/shared.archive".into(), "first".into())]);
        let generation = ProjectionGeneration::resolve(
            "generation".into(),
            "game".into(),
            "build".into(),
            temp.path().into(),
            "baseline".into(),
            "c".repeat(64),
            candidates.clone(),
            &choices,
        )
        .unwrap();
        assert_eq!(generation.entries[0].mod_id, "first");
        let manifest = temp.path().join("manifest.json");
        let manifest_hash = generation.write_atomic(&manifest).unwrap();
        assert_eq!(manifest_hash, hash_file(&manifest).unwrap());
        let parsed = ProjectionGeneration::read_verified(&manifest, &manifest_hash).unwrap();
        parsed.verify_sources_beneath(temp.path()).unwrap();
        assert_eq!(parsed, generation);
        assert!(ProjectionGeneration::read_verified(&manifest, "bad").is_err());
        fs::write(first, b"tampered").unwrap();
        assert!(
            ProjectionGeneration::resolve(
                "generation".into(),
                "game".into(),
                "build".into(),
                temp.path().into(),
                "baseline".into(),
                "c".repeat(64),
                candidates,
                &choices,
            )
            .is_err()
        );
    }
}
