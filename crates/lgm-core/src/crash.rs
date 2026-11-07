//! Bounded crash evidence correlated with the launch, never an older dump.
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Read,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CrashEvidence {
    pub path: PathBuf,
    pub reason: String,
    pub written_at: u64,
}

pub fn latest(roots: &[PathBuf], started: u64, ended: u64) -> Result<Option<CrashEvidence>> {
    let mut found = None;
    for root in roots {
        let queue = root.join("steamapps/compatdata/1091500/pfx/drive_c/users/steamuser/AppData/Local/REDEngine/ReportQueue");
        let entries = match fs::read_dir(queue) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        for (index, entry) in entries.enumerate() {
            if index >= 2048 {
                anyhow::bail!("Crash report queue exceeds the review limit");
            }
            let entry = entry?;
            if !entry
                .file_name()
                .to_string_lossy()
                .starts_with("Cyberpunk2077-")
                || !entry.file_type()?.is_dir()
            {
                continue;
            }
            let path = entry.path().join("stacktrace.txt");
            let meta = match path.symlink_metadata() {
                Ok(meta) => meta,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > 64 * 1024 {
                continue;
            }
            let written = meta.modified()?.duration_since(UNIX_EPOCH)?.as_secs();
            if written < started || written > ended {
                continue;
            }
            let mut bytes = Vec::new();
            fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&path)?
                .take(64 * 1024)
                .read_to_end(&mut bytes)?;
            let text = String::from_utf8_lossy(&bytes);
            if !text.contains("Unhandled exception") && !text.contains("EXCEPTION_") {
                continue;
            }
            if found
                .as_ref()
                .is_none_or(|previous: &CrashEvidence| previous.written_at < written)
            {
                found = Some(CrashEvidence {
                    path,
                    reason: text.chars().take(4096).collect(),
                    written_at: written,
                });
            }
        }
    }
    Ok(found)
}

pub fn report_end(path: &Path) -> Option<u64> {
    path.metadata()
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|time| time.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn excludes_stale_future_and_symlink_reports() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("steamapps/compatdata/1091500/pfx/drive_c/users/steamuser/AppData/Local/REDEngine/ReportQueue/Cyberpunk2077-fixture");
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join("stacktrace.txt");
        fs::write(&path, "Unhandled exception\nEXCEPTION_ACCESS_VIOLATION").unwrap();
        let now = report_end(&path).unwrap();
        let roots = vec![temp.path().into()];
        assert!(latest(&roots, now, now).unwrap().is_some());
        assert!(latest(&roots, now + 1, now + 10).unwrap().is_none());
        assert!(latest(&roots, now - 10, now - 1).unwrap().is_none());
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(temp.path().join("outside"), &path).unwrap();
        assert!(latest(&roots, now, now).unwrap().is_none());
    }
}
