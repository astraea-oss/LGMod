//! Bounded metadata-only worker diagnostics; no captured bytes or launch tokens.
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Failure {
    pub path: PathBuf,
    pub operation: String,
    pub errno: i32,
    pub rule: String,
    pub owner: String,
    pub count: u64,
    pub first: u64,
    pub last: u64,
}
#[derive(Default, Debug, Serialize, Deserialize)]
pub struct FailureReport {
    pub failures: Vec<Failure>,
    pub dropped: u64,
}
#[derive(Default)]
pub struct Recorder {
    entries: BTreeMap<(PathBuf, String, i32), Failure>,
    dropped: u64,
}
impl Recorder {
    pub fn record(
        &mut self,
        path: &Path,
        operation: &str,
        errno: i32,
        rule: &str,
        owner: &str,
        destination: &Path,
    ) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let key = (path.into(), operation.into(), errno);
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.count += 1;
            entry.last = now;
        } else if self.entries.len() < 256 {
            self.entries.insert(
                key,
                Failure {
                    path: path.into(),
                    operation: operation.into(),
                    errno,
                    rule: rule.into(),
                    owner: owner.into(),
                    count: 1,
                    first: now,
                    last: now,
                },
            );
        } else {
            self.dropped += 1;
        }
        let report = FailureReport {
            failures: self.entries.values().cloned().collect(),
            dropped: self.dropped,
        };
        // Diagnostics are best effort and must never affect filesystem decisions.
        let _ = (|| -> std::io::Result<()> {
            let temporary = destination.with_extension("tmp");
            let mut file = OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .mode(0o600)
                .open(&temporary)?;
            serde_json::to_writer(&mut file, &report)?;
            file.flush()?;
            fs::rename(temporary, destination)
        })();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn diagnostics_are_deduplicated_bounded_and_metadata_only() {
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("failures.json");
        let mut recorder = Recorder::default();
        for _ in 0..3 {
            recorder.record(
                Path::new("red4ext/config.ini"),
                "create",
                libc::EROFS,
                "undeclared",
                "unknown",
                &path,
            );
        }
        let report: FailureReport =
            serde_json::from_reader(fs::File::open(&path).unwrap()).unwrap();
        assert_eq!(report.failures.len(), 1);
        assert_eq!(report.failures[0].count, 3);
        for index in 0..300 {
            recorder.record(
                Path::new(&format!("path-{index}")),
                "write",
                libc::EROFS,
                "undeclared",
                "unknown",
                &path,
            );
        }
        let report: FailureReport =
            serde_json::from_reader(fs::File::open(&path).unwrap()).unwrap();
        assert_eq!(report.failures.len(), 256);
        assert!(report.dropped > 0);
        recorder.record(
            Path::new("ignored"),
            "write",
            libc::EROFS,
            "undeclared",
            "unknown",
            &temp.path().join("missing/failures.json"),
        );
    }
}
