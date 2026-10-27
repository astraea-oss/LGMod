//! Reuse payload verification only within one launch, including its REDmod
//! handover. A new launch starts without a receipt. Changed metadata, sources,
//! digests or game bindings require fresh hashing; receipts never waive checks.
use crate::projection::ProjectionGeneration;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::{self, File, Metadata, OpenOptions},
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf},
};

pub struct SessionReceipt<'a> {
    pub path: &'a Path,
    pub session_id: &'a str,
    pub mount_token: &'a str,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct VerificationStats {
    pub hashed_bytes: u64,
    pub reused_files: usize,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Stamp {
    device: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}
impl Stamp {
    fn of(metadata: &Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            size: metadata.len(),
            modified: (metadata.mtime(), metadata.mtime_nsec()),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct VerifiedSource {
    source: PathBuf,
    digest: String,
    stamp: Stamp,
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Binding {
    session_id: String,
    mount_token: String,
    boot_id: String,
    store_root: PathBuf,
    game_id: String,
    game_build: String,
    baseline: String,
    base_root: PathBuf,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    version: u32,
    binding: Binding,
    sources: Vec<VerifiedSource>,
}

fn read_receipt(path: &Path) -> Option<Receipt> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o077 != 0
        || metadata.len() > 16 * 1024 * 1024
    {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(16 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn open_source(store_root: &Path, source: &Path, size: u64) -> Result<(File, Stamp)> {
    let relative = source.strip_prefix(store_root).with_context(|| {
        format!(
            "source is outside the immutable store: {}",
            source.display()
        )
    })?;
    let mut current = store_root.to_path_buf();
    for component in relative.components() {
        if !matches!(component, Component::Normal(_)) {
            bail!("unsafe stored source path: {}", source.display());
        }
        current.push(component);
        if current.symlink_metadata()?.file_type().is_symlink() {
            bail!("stored source traverses a symlink: {}", source.display());
        }
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(source)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() != size {
        bail!("stored source metadata changed: {}", source.display());
    }
    Ok((file, Stamp::of(&metadata)))
}

pub fn verify(
    generation: &ProjectionGeneration,
    store_root: &Path,
    session: Option<SessionReceipt<'_>>,
    mut progress: impl FnMut(u64, u64, &str) -> Result<()>,
) -> Result<VerificationStats> {
    generation.validate()?;
    let store_root = store_root
        .canonicalize()
        .context("resolve immutable store root")?;
    let binding = if let Some(session) = &session {
        crate::worker::check_directory(session.path.parent().context("receipt parent missing")?)?;
        if session.session_id.is_empty() || session.mount_token.is_empty() {
            bail!("source verification requires a launch identity");
        }
        // No reuse across a reboot or when boot identity cannot be read.
        fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .ok()
            .filter(|boot| !boot.trim().is_empty())
            .map(|boot_id| Binding {
                session_id: session.session_id.into(),
                mount_token: session.mount_token.into(),
                boot_id,
                store_root: store_root.clone(),
                game_id: generation.game_app_id.clone(),
                game_build: generation.game_build_id.clone(),
                baseline: generation.baseline_identity_sha256.clone(),
                base_root: generation.base_root.clone(),
            })
    } else {
        None
    };
    let previous = session
        .as_ref()
        .and_then(|session| read_receipt(session.path));
    let cached = previous
        .filter(|receipt| receipt.version == 1 && Some(&receipt.binding) == binding.as_ref())
        .map(|receipt| {
            receipt
                .sources
                .into_iter()
                .map(|source| ((source.source.clone(), source.digest.clone()), source))
                .collect::<HashMap<_, _>>()
        })
        .unwrap_or_default();
    let mut sources = Vec::with_capacity(generation.entries.len());
    let mut pending = Vec::new();
    let mut stats = VerificationStats::default();
    for entry in &generation.entries {
        let (file, stamp) = open_source(&store_root, &entry.source, entry.size)?;
        if cached
            .get(&(entry.source.clone(), entry.content_sha256.clone()))
            .is_some_and(|prior| prior.stamp == stamp)
        {
            stats.reused_files += 1;
            sources.push(VerifiedSource {
                source: entry.source.clone(),
                digest: entry.content_sha256.clone(),
                stamp,
            });
        } else {
            // Reopen below instead of keeping thousands of descriptors alive.
            pending.push((entry, stamp));
        }
        drop(file);
    }
    let total = pending.iter().try_fold(0_u64, |total, (entry, _)| {
        total
            .checked_add(entry.size)
            .context("mod verification size overflow")
    })?;
    // A receipt-only handover has no hashing phase to display.
    if !pending.is_empty() {
        progress(0, total, "")?;
    }
    let mut buffer = vec![0_u8; 1024 * 1024];
    for (entry, expected) in pending {
        let (mut file, stamp) = open_source(&store_root, &entry.source, entry.size)?;
        if stamp != expected {
            bail!(
                "stored source changed during verification: {}",
                entry.source.display()
            );
        }
        progress(stats.hashed_bytes, total, &entry.destination)?;
        let mut digest = Sha256::new();
        loop {
            let read = file.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            digest.update(&buffer[..read]);
            stats.hashed_bytes = stats
                .hashed_bytes
                .checked_add(read as u64)
                .context("mod verification size overflow")?;
            progress(stats.hashed_bytes, total, &entry.destination)?;
        }
        if Stamp::of(&file.metadata()?) != stamp {
            bail!(
                "stored source changed during verification: {}",
                entry.source.display()
            );
        }
        if format!("{:x}", digest.finalize()) != entry.content_sha256 {
            bail!("stored source hash changed: {}", entry.source.display());
        }
        sources.push(VerifiedSource {
            source: entry.source.clone(),
            digest: entry.content_sha256.clone(),
            stamp,
        });
    }
    // Recheck all sources after hashing, including those reused earlier in the
    // pass. Do not publish evidence if a file changed while another was hashed.
    for source in &sources {
        let (_, current) = open_source(&store_root, &source.source, source.stamp.size)?;
        if current != source.stamp {
            bail!(
                "stored source changed during verification: {}",
                source.source.display()
            );
        }
    }
    if total > 0 {
        progress(stats.hashed_bytes, total, "")?;
    }
    if let (Some(session), Some(binding)) = (session, binding) {
        crate::session_report::write_atomic(
            session.path,
            &Receipt {
                version: 1,
                binding,
                sources,
            },
        )?;
    }
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projection::ProjectionGenerationEntry;
    use std::os::unix::fs::{PermissionsExt, symlink};

    struct Fixture {
        _temp: tempfile::TempDir,
        store: PathBuf,
        receipt: PathBuf,
        generation: ProjectionGeneration,
    }
    impl Fixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let store = temp.path().join("store");
            let session = temp.path().join("session");
            fs::create_dir(&store).unwrap();
            fs::create_dir(&session).unwrap();
            fs::set_permissions(&session, fs::Permissions::from_mode(0o700)).unwrap();
            let mut generation = ProjectionGeneration {
                version: 1,
                id: "input".into(),
                game_app_id: "steam:1091500".into(),
                game_build_id: "42".into(),
                base_root: temp.path().join("game"),
                baseline_id: "baseline".into(),
                baseline_identity_sha256: "a".repeat(64),
                entries: vec![],
                redmod_order: vec![],
            };
            for (name, bytes) in [
                ("one.archive", vec![7; 2 * 1024 * 1024]),
                ("two.ini", b"settings".to_vec()),
            ] {
                let source = store.join(name);
                fs::write(&source, &bytes).unwrap();
                generation.entries.push(ProjectionGenerationEntry {
                    destination: format!("archive/pc/mod/{name}"),
                    source,
                    mod_id: "mod".into(),
                    mod_name: "Mod".into(),
                    content_sha256: format!("{:x}", Sha256::digest(&bytes)),
                    size: bytes.len() as u64,
                });
            }
            Self {
                _temp: temp,
                store,
                receipt: session.join("verified-sources.json"),
                generation,
            }
        }
        fn session(&self) -> SessionReceipt<'_> {
            SessionReceipt {
                path: &self.receipt,
                session_id: "session",
                mount_token: "token",
            }
        }
        fn check(&self) -> VerificationStats {
            verify(
                &self.generation,
                &self.store,
                Some(self.session()),
                |_, _, _| Ok(()),
            )
            .unwrap()
        }
        fn total(&self) -> u64 {
            self.generation.entries.iter().map(|e| e.size).sum()
        }
    }

    #[test]
    fn redmod_handover_hashes_only_new_output_and_skips_unchanged_payload_progress() {
        let mut fixture = Fixture::new();
        assert_eq!(
            fixture.check(),
            VerificationStats {
                hashed_bytes: fixture.total(),
                reused_files: 0
            }
        );
        let mut samples = vec![];
        let stats = verify(
            &fixture.generation,
            &fixture.store,
            Some(fixture.session()),
            |n, t, p| {
                samples.push((n, t, p.to_owned()));
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(
            stats,
            VerificationStats {
                hashed_bytes: 0,
                reused_files: 2
            }
        );
        assert!(
            samples.is_empty(),
            "unchanged handover must not restart the progress bar"
        );
        fixture.generation.id = "compiled-gameplay".into();
        let output = fixture.store.join("_redmod/final.redscripts");
        fs::create_dir_all(output.parent().unwrap()).unwrap();
        fs::write(&output, b"compiled").unwrap();
        fixture.generation.entries.push(ProjectionGenerationEntry {
            destination: "r6/cache/modded/final.redscripts".into(),
            source: output,
            content_sha256: format!("{:x}", Sha256::digest(b"compiled")),
            size: 8,
            mod_id: "mod".into(),
            mod_name: "Mod".into(),
        });
        samples.clear();
        let stats = verify(
            &fixture.generation,
            &fixture.store,
            Some(fixture.session()),
            |n, t, p| {
                samples.push((n, t, p.to_owned()));
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(
            stats,
            VerificationStats {
                hashed_bytes: 8,
                reused_files: 2
            }
        );
        assert!(samples.iter().all(|(_, total, path)| *total == 8
            && (path.is_empty() || path == "r6/cache/modded/final.redscripts")));
        assert_eq!(
            fixture.check(),
            VerificationStats {
                hashed_bytes: 0,
                reused_files: 3
            }
        );
        // Direct verification and a new launch must still hash every byte.
        assert_eq!(
            verify(&fixture.generation, &fixture.store, None, |_, _, _| Ok(()))
                .unwrap()
                .hashed_bytes,
            fixture.total()
        );
        fs::remove_file(&fixture.receipt).unwrap();
        assert_eq!(fixture.check().hashed_bytes, fixture.total());
    }

    #[test]
    fn changed_content_is_rejected_even_when_size_and_mtime_are_preserved() {
        let fixture = Fixture::new();
        fixture.check();
        let before = fs::read(&fixture.receipt).unwrap();
        let source = &fixture.generation.entries[0].source;
        let modified = source.metadata().unwrap().modified().unwrap();
        fs::write(source, vec![9; fixture.generation.entries[0].size as usize]).unwrap();
        File::open(source)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(modified))
            .unwrap();
        let error = verify(
            &fixture.generation,
            &fixture.store,
            Some(fixture.session()),
            |_, _, _| Ok(()),
        )
        .unwrap_err();
        assert!(error.to_string().contains("hash changed"));
        assert_eq!(
            fs::read(&fixture.receipt).unwrap(),
            before,
            "failed verification must not publish evidence"
        );
    }

    #[test]
    fn replaced_file_is_rehashed_and_new_corrupt_output_cannot_use_an_old_receipt() {
        let mut fixture = Fixture::new();
        fixture.check();
        let source = &fixture.generation.entries[1].source;
        let replacement = fixture.store.join("replacement");
        fs::write(&replacement, fs::read(source).unwrap()).unwrap();
        fs::rename(replacement, source).unwrap();
        assert_eq!(
            fixture.check(),
            VerificationStats {
                hashed_bytes: 8,
                reused_files: 1
            }
        );
        let output = fixture.store.join("compiled");
        fs::write(&output, b"bad!").unwrap();
        fixture.generation.entries.push(ProjectionGenerationEntry {
            destination: "r6/cache/modded/final.redscripts".into(),
            source: output,
            size: 4,
            content_sha256: format!("{:x}", Sha256::digest(b"good")),
            mod_id: "mod".into(),
            mod_name: "Mod".into(),
        });
        assert!(
            verify(
                &fixture.generation,
                &fixture.store,
                Some(fixture.session()),
                |_, _, _| Ok(())
            )
            .unwrap_err()
            .to_string()
            .contains("hash changed")
        );
    }

    #[test]
    fn receipts_are_bound_to_launch_boot_store_and_game_identity() {
        let fixture = Fixture::new();
        fixture.check();
        let bytes = fs::read(&fixture.receipt).unwrap();
        for field in [
            "session_id",
            "mount_token",
            "boot_id",
            "store_root",
            "game_id",
            "game_build",
            "baseline",
            "base_root",
        ] {
            let mut receipt: Receipt = serde_json::from_slice(&bytes).unwrap();
            match field {
                "session_id" => receipt.binding.session_id = "other".into(),
                "mount_token" => receipt.binding.mount_token = "other".into(),
                "boot_id" => receipt.binding.boot_id = "other".into(),
                "store_root" => receipt.binding.store_root = "/other".into(),
                "game_id" => receipt.binding.game_id = "other".into(),
                "game_build" => receipt.binding.game_build = "other".into(),
                "baseline" => receipt.binding.baseline = "other".into(),
                "base_root" => receipt.binding.base_root = "/other".into(),
                _ => unreachable!(),
            }
            crate::session_report::write_atomic(&fixture.receipt, &receipt).unwrap();
            assert_eq!(fixture.check().hashed_bytes, fixture.total(), "{field}");
        }
        let mut receipt: Receipt = serde_json::from_slice(&bytes).unwrap();
        receipt.version = 99;
        crate::session_report::write_atomic(&fixture.receipt, &receipt).unwrap();
        assert_eq!(fixture.check().hashed_bytes, fixture.total());
        fs::write(&fixture.receipt, b"interrupted receipt").unwrap();
        assert_eq!(fixture.check().hashed_bytes, fixture.total());
        fs::set_permissions(&fixture.receipt, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(fixture.check().hashed_bytes, fixture.total());
    }

    #[test]
    fn receipt_never_bypasses_digest_paths_symlinks_or_regular_file_checks() {
        let mut fixture = Fixture::new();
        fixture.check();
        let source = fixture.generation.entries[0].source.clone();
        fixture.generation.entries[0].content_sha256 = "f".repeat(64);
        assert!(
            verify(
                &fixture.generation,
                &fixture.store,
                Some(fixture.session()),
                |_, _, _| Ok(())
            )
            .unwrap_err()
            .to_string()
            .contains("hash changed")
        );
        fixture.generation.entries[0].content_sha256 =
            format!("{:x}", Sha256::digest(fs::read(&source).unwrap()));
        let outside = fixture.store.parent().unwrap().join("outside");
        fs::rename(&source, &outside).unwrap();
        symlink(&outside, &source).unwrap();
        assert!(
            verify(
                &fixture.generation,
                &fixture.store,
                Some(fixture.session()),
                |_, _, _| Ok(())
            )
            .unwrap_err()
            .to_string()
            .contains("symlink")
        );
        fixture.generation.entries[0].source = outside;
        assert!(
            verify(
                &fixture.generation,
                &fixture.store,
                Some(fixture.session()),
                |_, _, _| Ok(())
            )
            .unwrap_err()
            .to_string()
            .contains("outside")
        );
        fixture.generation.entries[0].source = fixture.store.clone();
        assert!(
            verify(
                &fixture.generation,
                &fixture.store,
                Some(fixture.session()),
                |_, _, _| Ok(())
            )
            .is_err()
        );
    }

    #[test]
    fn mutation_during_hashing_or_cancellation_does_not_publish_a_receipt() {
        let fixture = Fixture::new();
        let error = verify(
            &fixture.generation,
            &fixture.store,
            Some(fixture.session()),
            |n, _, _| {
                if n > 0 {
                    fs::write(&fixture.generation.entries[1].source, b"modified")?;
                }
                Ok(())
            },
        )
        .unwrap_err();
        assert!(error.to_string().contains("changed during verification"));
        assert!(!fixture.receipt.exists());
        assert!(
            verify(
                &fixture.generation,
                &fixture.store,
                Some(fixture.session()),
                |_, _, _| bail!("cancel")
            )
            .unwrap_err()
            .to_string()
            .contains("cancel")
        );
        assert!(!fixture.receipt.exists());
    }
}
