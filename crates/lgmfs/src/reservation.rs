use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

const RESERVATION_VERSION: u32 = 1;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReservedRoot {
    pub canonical_path: PathBuf,
    pub device: u64,
    pub inode: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RootReservation {
    pub version: u32,
    pub session_id: String,
    pub mount_token: String,
    pub roots: Vec<ReservedRoot>,
}

pub struct ReservationStore {
    directory: PathBuf,
}

impl ReservationStore {
    pub fn open(directory: &Path) -> Result<Self> {
        let directory = directory
            .canonicalize()
            .with_context(|| format!("resolve reservation directory {}", directory.display()))?;
        let metadata = directory.symlink_metadata()?;
        if !metadata.is_dir()
            || metadata.file_type().is_symlink()
            || metadata.uid() != unsafe { libc::geteuid() }
            || metadata.permissions().mode() & 0o077 != 0
        {
            bail!("reservation directory must be owned by this user and mode 0700");
        }
        Ok(Self { directory })
    }

    pub fn acquire(
        &self,
        session_id: &str,
        mount_token: &str,
        roots: &[PathBuf],
    ) -> Result<RootReservation> {
        if session_id.is_empty() || mount_token.is_empty() || roots.is_empty() {
            bail!("session ID, mount token, and at least one root are required");
        }
        let _lock = self.lock()?;
        let requested = normalize_roots(roots)?;
        let path = self.record_path(session_id);
        if path.exists() {
            let existing = read_record(&path)?;
            if existing.session_id == session_id
                && existing.mount_token == mount_token
                && existing.roots == requested
            {
                return Ok(existing);
            }
            bail!("session already has a different durable reservation");
        }
        for existing in self.list_locked()? {
            for held in &existing.roots {
                for candidate in &requested {
                    if roots_overlap(held, candidate) {
                        bail!(
                            "root {} overlaps session {} reservation {}",
                            candidate.canonical_path.display(),
                            existing.session_id,
                            held.canonical_path.display()
                        );
                    }
                }
            }
        }
        let reservation = RootReservation {
            version: RESERVATION_VERSION,
            session_id: session_id.to_owned(),
            mount_token: mount_token.to_owned(),
            roots: requested,
        };
        write_record(&path, &reservation)?;
        File::open(&self.directory)?.sync_all()?;
        Ok(reservation)
    }

    pub fn release(&self, session_id: &str, mount_token: &str) -> Result<()> {
        let _lock = self.lock()?;
        let path = self.record_path(session_id);
        if !path.exists() {
            return Ok(());
        }
        let existing = read_record(&path).context("reservation does not exist")?;
        if existing.session_id != session_id || existing.mount_token != mount_token {
            bail!("reservation identity mismatch; refusing release");
        }
        fs::remove_file(path)?;
        File::open(&self.directory)?.sync_all()?;
        Ok(())
    }

    pub fn list(&self) -> Result<Vec<RootReservation>> {
        let _lock = self.lock()?;
        self.list_locked()
    }

    fn list_locked(&self) -> Result<Vec<RootReservation>> {
        let mut records = Vec::new();
        for entry in fs::read_dir(&self.directory)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|value| value.to_str()) == Some("reservation") {
                records.push(read_record(&path)?);
            }
        }
        records.sort_by(|left, right| left.session_id.cmp(&right.session_id));
        Ok(records)
    }

    fn lock(&self) -> Result<StoreLock> {
        let path = self.directory.join("reservations.lock");
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(path)?;
        file.lock_exclusive()?;
        Ok(StoreLock(file))
    }

    fn record_path(&self, session_id: &str) -> PathBuf {
        let digest = Sha256::digest(session_id.as_bytes());
        self.directory.join(format!("{digest:x}.reservation"))
    }
}

struct StoreLock(File);

impl Drop for StoreLock {
    fn drop(&mut self) {
        let _ = FileExt::unlock(&self.0);
    }
}

fn normalize_roots(roots: &[PathBuf]) -> Result<Vec<ReservedRoot>> {
    let mut normalized: Vec<ReservedRoot> = Vec::new();
    for root in roots {
        let canonical_path = root
            .canonicalize()
            .with_context(|| format!("reservation root is missing: {}", root.display()))?;
        let metadata = canonical_path.metadata()?;
        if !metadata.is_dir() {
            bail!("reservation root is not a directory: {}", root.display());
        }
        let candidate = ReservedRoot {
            canonical_path,
            device: metadata.dev(),
            inode: metadata.ino(),
        };
        if normalized.iter().any(|existing| {
            (existing.device == candidate.device && existing.inode == candidate.inode)
                || candidate
                    .canonical_path
                    .starts_with(&existing.canonical_path)
        }) {
            continue;
        }
        normalized.retain(|existing| {
            !existing
                .canonical_path
                .starts_with(&candidate.canonical_path)
        });
        normalized.push(candidate);
    }
    normalized.sort_by(|left, right| left.canonical_path.cmp(&right.canonical_path));
    Ok(normalized)
}

fn roots_overlap(left: &ReservedRoot, right: &ReservedRoot) -> bool {
    (left.device == right.device && left.inode == right.inode)
        || left.canonical_path.starts_with(&right.canonical_path)
        || right.canonical_path.starts_with(&left.canonical_path)
}

fn read_record(path: &Path) -> Result<RootReservation> {
    let metadata = path.symlink_metadata()?;
    if !metadata.is_file()
        || metadata.file_type().is_symlink()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.permissions().mode() & 0o077 != 0
    {
        bail!("unsafe reservation record: {}", path.display());
    }
    let record: RootReservation = serde_json::from_reader(File::open(path)?)?;
    if record.version != RESERVATION_VERSION
        || record.session_id.is_empty()
        || record.mount_token.is_empty()
        || record.roots.is_empty()
    {
        bail!("invalid reservation record: {}", path.display());
    }
    Ok(record)
}

fn write_record(path: &Path, reservation: &RootReservation) -> Result<()> {
    let parent = path.parent().context("reservation path has no parent")?;
    let temporary = parent.join(format!(".reservation-{}.tmp", Uuid::new_v4()));
    let result = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        serde_json::to_writer_pretty(&mut file, reservation)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        fs::rename(&temporary, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;
    use tempfile::TempDir;

    fn fixture() -> (TempDir, ReservationStore, PathBuf, PathBuf) {
        let temp = TempDir::new().unwrap();
        let state = temp.path().join("state");
        let root = temp.path().join("game");
        let child = root.join("archive");
        fs::create_dir(&state).unwrap();
        fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
        fs::create_dir(&root).unwrap();
        fs::create_dir(&child).unwrap();
        let store = ReservationStore::open(&state).unwrap();
        (temp, store, root, child)
    }

    #[test]
    fn rejects_ancestor_descendant_and_alias_collisions() {
        let (temp, store, root, child) = fixture();
        store
            .acquire("first", "token-one", std::slice::from_ref(&child))
            .unwrap();
        assert!(
            store
                .acquire("ancestor", "token-two", std::slice::from_ref(&root))
                .is_err()
        );
        let alias = temp.path().join("alias");
        symlink(&child, &alias).unwrap();
        assert!(store.acquire("alias", "token-three", &[alias]).is_err());
    }

    #[test]
    fn acquisition_is_idempotent_but_release_requires_token() {
        let (_temp, store, root, _child) = fixture();
        let first = store
            .acquire("session", "correct", std::slice::from_ref(&root))
            .unwrap();
        let second = store
            .acquire("session", "correct", std::slice::from_ref(&root))
            .unwrap();
        assert_eq!(first, second);
        assert!(store.release("session", "wrong").is_err());
        assert_eq!(store.list().unwrap().len(), 1);
        store.release("session", "correct").unwrap();
        assert!(store.list().unwrap().is_empty());
    }
}
