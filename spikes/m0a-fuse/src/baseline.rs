use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{BufReader, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;
use walkdir::WalkDir;

const BASELINE_VERSION: u32 = 1;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BaselineKind {
    Directory,
    File,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BaselineEntry {
    pub path: PathBuf,
    pub kind: BaselineKind,
    pub size: u64,
    pub mode: u32,
    pub sha256: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ObservedBaseline {
    pub version: u32,
    pub root: PathBuf,
    pub root_device: u64,
    pub root_inode: u64,
    pub entries: Vec<BaselineEntry>,
    pub identity_sha256: String,
    /// An observed inventory is not proof that Steam considers these files pristine.
    pub verified_original: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
pub struct BaselineDiff {
    pub added: Vec<PathBuf>,
    pub removed: Vec<PathBuf>,
    pub changed: Vec<PathBuf>,
}

impl BaselineDiff {
    pub fn is_clean(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.changed.is_empty()
    }
}

impl ObservedBaseline {
    pub fn capture(root: &Path) -> Result<Self> {
        let root = root
            .canonicalize()
            .with_context(|| format!("resolve baseline root {}", root.display()))?;
        let root_metadata = root.metadata()?;
        if !root_metadata.is_dir() {
            bail!("baseline root is not a directory");
        }
        let entries = scan(&root)?;
        let identity_sha256 = identity(&entries)?;
        Ok(Self {
            version: BASELINE_VERSION,
            root,
            root_device: root_metadata.dev(),
            root_inode: root_metadata.ino(),
            entries,
            identity_sha256,
            verified_original: false,
        })
    }

    pub fn read(path: &Path) -> Result<Self> {
        let baseline: Self = serde_json::from_reader(
            File::open(path).with_context(|| format!("open baseline {}", path.display()))?,
        )
        .with_context(|| format!("parse baseline {}", path.display()))?;
        if baseline.version != BASELINE_VERSION || baseline.verified_original {
            bail!("invalid observed baseline");
        }
        if identity(&baseline.entries)? != baseline.identity_sha256 {
            bail!("baseline manifest identity does not match its entries");
        }
        Ok(baseline)
    }

    pub fn write_atomic(&self, path: &Path) -> Result<()> {
        let parent = path.parent().context("baseline path has no parent")?;
        let temporary = parent.join(format!(".baseline-{}.tmp", Uuid::new_v4()));
        let result = (|| -> Result<()> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&temporary)?;
            serde_json::to_writer_pretty(&mut file, self)?;
            file.write_all(b"\n")?;
            file.sync_all()?;
            fs::rename(&temporary, path)?;
            File::open(parent)?.sync_all()?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result
    }

    pub fn verify(&self) -> Result<BaselineDiff> {
        let root = self
            .root
            .canonicalize()
            .context("baseline root is missing")?;
        let metadata = root.metadata()?;
        if metadata.dev() != self.root_device || metadata.ino() != self.root_inode {
            bail!("baseline root identity changed");
        }
        let current = scan(&root)?;
        Ok(diff(&self.entries, &current))
    }
}

fn scan(root: &Path) -> Result<Vec<BaselineEntry>> {
    let mut entries = Vec::new();
    for item in WalkDir::new(root).follow_links(false).min_depth(1) {
        let item = item.context("walk baseline root")?;
        let relative = item.path().strip_prefix(root)?.to_path_buf();
        let metadata = item.path().symlink_metadata()?;
        if metadata.file_type().is_symlink() {
            bail!(
                "baseline contains unsupported symlink: {}",
                relative.display()
            );
        }
        let (kind, sha256) = if metadata.is_dir() {
            (BaselineKind::Directory, None)
        } else if metadata.is_file() {
            (BaselineKind::File, Some(hash_file(item.path())?))
        } else {
            bail!("baseline contains special file: {}", relative.display());
        };
        entries.push(BaselineEntry {
            path: relative,
            kind,
            size: metadata.len(),
            mode: metadata.mode(),
            sha256,
        });
    }
    entries.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(entries)
}

fn hash_file(path: &Path) -> Result<String> {
    let mut reader = BufReader::with_capacity(1024 * 1024, File::open(path)?);
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 1024 * 1024];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn identity(entries: &[BaselineEntry]) -> Result<String> {
    let encoded = serde_json::to_vec(entries)?;
    Ok(format!("{:x}", Sha256::digest(encoded)))
}

fn diff(before: &[BaselineEntry], after: &[BaselineEntry]) -> BaselineDiff {
    let before: BTreeMap<_, _> = before.iter().map(|entry| (&entry.path, entry)).collect();
    let after: BTreeMap<_, _> = after.iter().map(|entry| (&entry.path, entry)).collect();
    let mut result = BaselineDiff::default();
    for (path, entry) in &before {
        match after.get(path) {
            None => result.removed.push((*path).clone()),
            Some(current) if *entry != *current => result.changed.push((*path).clone()),
            Some(_) => {}
        }
    }
    for path in after.keys() {
        if !before.contains_key(path) {
            result.added.push((*path).clone());
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn reports_added_removed_and_content_changed_paths() {
        let temp = TempDir::new().unwrap();
        let root = temp.path().join("game");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("changed"), b"before").unwrap();
        fs::write(root.join("removed"), b"removed").unwrap();
        let baseline = ObservedBaseline::capture(&root).unwrap();
        fs::write(root.join("changed"), b"after").unwrap();
        fs::remove_file(root.join("removed")).unwrap();
        fs::write(root.join("added"), b"added").unwrap();
        let result = baseline.verify().unwrap();
        assert_eq!(result.added, [PathBuf::from("added")]);
        assert_eq!(result.removed, [PathBuf::from("removed")]);
        assert_eq!(result.changed, [PathBuf::from("changed")]);
    }

    #[test]
    fn persisted_manifest_detects_tampering() {
        let temp = TempDir::new().unwrap();
        let root = temp.path().join("game");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("file"), b"content").unwrap();
        let mut baseline = ObservedBaseline::capture(&root).unwrap();
        let path = temp.path().join("baseline.json");
        baseline.write_atomic(&path).unwrap();
        assert!(ObservedBaseline::read(&path).is_ok());
        baseline.entries[0].size += 1;
        fs::write(&path, serde_json::to_vec(&baseline).unwrap()).unwrap();
        assert!(ObservedBaseline::read(&path).is_err());
    }
}
