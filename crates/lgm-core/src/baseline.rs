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

const VERSION: u32 = 1;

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
    /// statfs identity does not depend on the mount's boot-local device number.
    #[serde(default)]
    pub root_filesystem: Option<String>,
    pub entries: Vec<BaselineEntry>,
    pub identity_sha256: String,
    pub verified_original: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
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
        Self::capture_with_progress(root, |_, _, _| Ok(()))
    }

    pub fn capture_with_progress(
        root: &Path,
        mut progress: impl FnMut(u64, u64, &Path) -> Result<()>,
    ) -> Result<Self> {
        let root = root
            .canonicalize()
            .with_context(|| format!("resolve baseline root {}", root.display()))?;
        let metadata = root.metadata()?;
        if !metadata.is_dir() {
            bail!("baseline root is not a directory");
        }
        let entries = scan(&root, &mut progress)?;
        let root_filesystem = Some(filesystem_identity(&root)?);
        Ok(Self {
            version: VERSION,
            root,
            root_device: metadata.dev(),
            root_inode: metadata.ino(),
            root_filesystem,
            identity_sha256: entries_identity(&entries)?,
            entries,
            verified_original: false,
        })
    }

    /// Stands for a folder that does not exist yet and will be created empty.
    pub fn absent(root: &Path) -> Result<Self> {
        Ok(Self {
            version: VERSION,
            root: root.to_owned(),
            root_device: 0,
            root_inode: 0,
            root_filesystem: None,
            entries: vec![],
            identity_sha256: entries_identity(&[])?,
            verified_original: false,
        })
    }

    pub fn read(path: &Path) -> Result<Self> {
        let value: Self = serde_json::from_reader(
            File::open(path).with_context(|| format!("open baseline {}", path.display()))?,
        )?;
        if value.version != VERSION || value.verified_original {
            bail!("invalid observed baseline");
        }
        if entries_identity(&value.entries)? != value.identity_sha256 {
            bail!("baseline manifest identity does not match its entries");
        }
        Ok(value)
    }

    pub fn write_atomic(&self, path: &Path) -> Result<()> {
        write_json_atomic(path, self, ".baseline")
    }

    pub fn verify(&self) -> Result<BaselineDiff> {
        self.verify_with_progress(|_, _, _| Ok(()))
    }

    pub fn verify_root_identity(&self) -> Result<()> {
        let root = self
            .root
            .canonicalize()
            .context("baseline root is missing")?;
        let metadata = root.metadata()?;
        if root != self.root || metadata.ino() != self.root_inode {
            bail!("baseline root identity changed");
        }
        match &self.root_filesystem {
            Some(identity) if *identity != filesystem_identity(&root)? => {
                bail!("baseline filesystem identity changed");
            }
            None if metadata.dev() != self.root_device => {
                // Legacy manifests had only a boot-local device number. Require
                // the complete path/type/size/mode layout before adopting them.
                // This is deliberately NOT a byte-level drift verification.
                self.verify_layout_metadata()?;
            }
            _ => {}
        }
        Ok(())
    }

    pub fn verify_layout_metadata(&self) -> Result<()> {
        let mut current = BTreeMap::new();
        for entry in WalkDir::new(&self.root).follow_links(false).min_depth(1) {
            let entry = entry?;
            let relative = entry.path().strip_prefix(&self.root)?.to_path_buf();
            if runtime_generated(&relative) {
                continue;
            }
            let metadata = entry.path().symlink_metadata()?;
            let kind = if metadata.is_dir() {
                BaselineKind::Directory
            } else if metadata.is_file() {
                BaselineKind::File
            } else {
                bail!("unsupported baseline path: {}", entry.path().display());
            };
            current.insert(relative, (kind, metadata.len(), metadata.mode()));
        }
        if current.len()
            != self
                .entries
                .iter()
                .filter(|entry| !runtime_generated(&entry.path))
                .count()
        {
            bail!("baseline directory layout changed");
        }
        for entry in &self.entries {
            if runtime_generated(&entry.path) {
                continue;
            }
            let Some((kind, size, mode)) = current.get(&entry.path) else {
                bail!("baseline path disappeared: {}", entry.path.display());
            };
            if *kind != entry.kind
                || *mode != entry.mode
                || (entry.kind == BaselineKind::File && *size != entry.size)
            {
                bail!("baseline path metadata changed: {}", entry.path.display());
            }
        }
        Ok(())
    }

    /// Enroll an old manifest without replacing its previously recorded hashes.
    pub fn upgrade_root_identity(&mut self) -> Result<()> {
        self.verify_root_identity()?;
        self.root_filesystem = Some(filesystem_identity(&self.root)?);
        self.root_device = self.root.metadata()?.dev();
        Ok(())
    }

    pub fn verify_with_progress(
        &self,
        mut progress: impl FnMut(u64, u64, &Path) -> Result<()>,
    ) -> Result<BaselineDiff> {
        self.verify_root_identity()?;
        Ok(diff(&self.entries, &scan(&self.root, &mut progress)?))
    }

    pub fn file_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.kind == BaselineKind::File)
            .count()
    }

    pub fn total_size(&self) -> u64 {
        self.entries
            .iter()
            .filter(|entry| entry.kind == BaselineKind::File)
            .map(|entry| entry.size)
            .sum()
    }
}

fn runtime_generated(path: &Path) -> bool {
    matches!(
        path.to_str(),
        Some(
            "bin/x64/CrashInfo.json"
                | "CrashInfo.json"
                | "vkd3d-proton.cache"
                | "vkd3d-proton.cache.write"
                | "bin/x64/vkd3d-proton.cache"
                | "bin/x64/vkd3d-proton.cache.write"
        )
    )
}

fn filesystem_identity(root: &Path) -> Result<String> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(root.as_os_str().as_bytes())?;
    let mut info = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // statfs initializes the structure on success. fsid_t is two integer words;
    // reading its representation avoids libc's platform-private field names.
    if unsafe { libc::statfs(path.as_ptr(), info.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error()).context("read filesystem identity");
    }
    let info = unsafe { info.assume_init() };
    let bytes = unsafe {
        std::slice::from_raw_parts(
            std::ptr::addr_of!(info.f_fsid).cast::<u8>(),
            std::mem::size_of_val(&info.f_fsid),
        )
    };
    let fsid: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    if bytes.iter().all(|byte| *byte == 0) {
        return Ok(format!("device:{}", root.metadata()?.dev()));
    }
    Ok(format!("{:x}:{fsid}", info.f_type))
}

pub fn hash_file(path: &Path) -> Result<String> {
    hash_file_with_progress(path, |_| Ok(()))
}

pub(crate) fn hash_file_with_progress(
    path: &Path,
    mut progress: impl FnMut(u64) -> Result<()>,
) -> Result<String> {
    let mut reader = BufReader::with_capacity(1024 * 1024, File::open(path)?);
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 1024 * 1024];
    let mut completed = 0_u64;
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        completed = completed.saturating_add(read as u64);
        progress(completed)?;
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn scan(
    root: &Path,
    progress: &mut impl FnMut(u64, u64, &Path) -> Result<()>,
) -> Result<Vec<BaselineEntry>> {
    let total = WalkDir::new(root)
        .follow_links(false)
        .min_depth(1)
        .into_iter()
        .try_fold(0_u64, |total, item| {
            let item = item.context("walk baseline root")?;
            let metadata = item.path().symlink_metadata()?;
            Ok::<_, anyhow::Error>(total.saturating_add(if metadata.is_file() {
                metadata.len()
            } else {
                0
            }))
        })?;
    let mut entries = Vec::new();
    let mut completed = 0_u64;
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
            let starting = completed;
            let hash = hash_file_with_progress(item.path(), |file_completed| {
                progress(starting.saturating_add(file_completed), total, &relative)
            })?;
            completed = completed.saturating_add(metadata.len());
            (BaselineKind::File, Some(hash))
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

fn entries_identity(entries: &[BaselineEntry]) -> Result<String> {
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(entries)?)
    ))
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

fn write_json_atomic<T: Serialize>(path: &Path, value: &T, prefix: &str) -> Result<()> {
    let parent = path.parent().context("manifest path has no parent")?;
    fs::create_dir_all(parent)?;
    let temporary = parent.join(format!("{prefix}-{}.tmp", Uuid::new_v4()));
    let result = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        serde_json::to_writer_pretty(&mut file, value)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn filesystem_identity_survives_device_number_changes() {
        let temp = TempDir::new().unwrap();
        fs::write(temp.path().join("game.bin"), b"before").unwrap();
        let mut baseline = ObservedBaseline::capture(temp.path()).unwrap();
        baseline.root_device = baseline.root_device.wrapping_add(100);
        baseline.verify_root_identity().unwrap();
        baseline.root_filesystem = Some("different-filesystem".into());
        assert!(baseline.verify_root_identity().is_err());
    }

    #[test]
    fn legacy_device_change_uses_metadata_without_claiming_content_verification() {
        let temp = TempDir::new().unwrap();
        fs::write(temp.path().join("game.bin"), b"before").unwrap();
        let mut baseline = ObservedBaseline::capture(temp.path()).unwrap();
        baseline.root_filesystem = None;
        baseline.root_device = baseline.root_device.wrapping_add(100);
        fs::write(temp.path().join("game.bin"), b"AFTER!").unwrap();
        baseline.verify_root_identity().unwrap();
        assert!(!baseline.verify().unwrap().is_clean());
        baseline.upgrade_root_identity().unwrap();
        assert!(baseline.root_filesystem.is_some());
        fs::write(temp.path().join("new.bin"), b"new").unwrap();
        assert!(baseline.verify_layout_metadata().is_err());
    }

    #[test]
    fn runtime_cache_and_crash_output_do_not_invalidate_legacy_metadata_binding() {
        let temp = TempDir::new().unwrap();
        fs::create_dir_all(temp.path().join("bin/x64")).unwrap();
        fs::write(temp.path().join("bin/x64/game.exe"), b"game").unwrap();
        let mut baseline = ObservedBaseline::capture(temp.path()).unwrap();
        baseline.root_filesystem = None;
        baseline.root_device = baseline.root_device.wrapping_add(100);
        fs::write(temp.path().join("bin/x64/CrashInfo.json"), b"crash").unwrap();
        fs::write(
            temp.path().join("bin/x64/vkd3d-proton.cache.write"),
            b"cache",
        )
        .unwrap();
        baseline.verify_root_identity().unwrap();
        fs::write(temp.path().join("bin/x64/unknown.dll"), b"unknown").unwrap();
        assert!(baseline.verify_root_identity().is_err());
    }

    #[test]
    fn detects_baseline_drift_and_manifest_tampering() {
        let temp = TempDir::new().unwrap();
        fs::write(temp.path().join("game.bin"), b"before").unwrap();
        let baseline = ObservedBaseline::capture(temp.path()).unwrap();
        let manifest = temp.path().join("baseline.json");
        baseline.write_atomic(&manifest).unwrap();
        assert_eq!(ObservedBaseline::read(&manifest).unwrap().file_count(), 1);
        fs::write(temp.path().join("game.bin"), b"after").unwrap();
        assert_eq!(
            baseline.verify().unwrap().changed,
            [PathBuf::from("game.bin")]
        );
        let mut encoded = fs::read_to_string(&manifest).unwrap();
        encoded = encoded.replace("before", "altered");
        fs::write(&manifest, encoded).unwrap();
        // The replacement may not occur in a hash-only manifest, so corrupt identity directly.
        let mut value: serde_json::Value =
            serde_json::from_reader(File::open(&manifest).unwrap()).unwrap();
        value["identity_sha256"] = "bad".into();
        fs::write(&manifest, serde_json::to_vec(&value).unwrap()).unwrap();
        assert!(ObservedBaseline::read(&manifest).is_err());
    }
}
