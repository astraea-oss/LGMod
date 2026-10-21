//! Worker startup progress and phase-specific supervision. Progress describes
//! real work (bytes hashed / directory entries visited), not timer heartbeats.
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Initializing,
    Verifying,
    Indexing,
    Mounting,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    pub session_id: String,
    pub worker_pid: u32,
    pub phase: Phase,
    pub completed: u64,
    pub total: u64,
    pub path: String,
}

pub fn read(path: &Path, session_id: &str, worker_pid: u32) -> Option<Progress> {
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(16_385)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > 16_384 {
        return None;
    }
    let progress: Progress = serde_json::from_slice(&bytes).ok()?;
    (progress.session_id == session_id && progress.worker_pid == worker_pid).then_some(progress)
}

pub struct Publisher {
    path: Option<PathBuf>,
    progress: Progress,
    last_write: Instant,
}
impl Publisher {
    pub fn new(path: Option<PathBuf>, session_id: String) -> Result<Self> {
        let mut publisher = Self {
            path,
            progress: Progress {
                session_id,
                worker_pid: std::process::id(),
                phase: Phase::Initializing,
                completed: 0,
                total: 0,
                path: String::new(),
            },
            last_write: Instant::now(),
        };
        publisher.publish()?;
        Ok(publisher)
    }
    pub fn update(&mut self, phase: Phase, completed: u64, total: u64, path: &str) -> Result<()> {
        let force = phase != self.progress.phase || (total != 0 && completed == total);
        self.progress.phase = phase;
        self.progress.completed = completed;
        self.progress.total = total;
        self.progress.path = path.chars().take(512).collect();
        if force || self.last_write.elapsed() >= Duration::from_millis(250) {
            self.publish()?;
        }
        Ok(())
    }
    fn publish(&mut self) -> Result<()> {
        if let Some(path) = &self.path {
            crate::session_report::write_atomic(path, &self.progress)?;
        }
        eprintln!(
            "startup {:?}: {} / {} {}",
            self.progress.phase, self.progress.completed, self.progress.total, self.progress.path
        );
        self.last_write = Instant::now();
        Ok(())
    }
}

pub struct Watch {
    started: Instant,
    advanced: Instant,
    mounting: Option<Instant>,
    last: Option<Progress>,
}
impl Watch {
    pub fn new(now: Instant) -> Self {
        Self {
            started: now,
            advanced: now,
            mounting: None,
            last: None,
        }
    }
    pub fn timeout(&mut self, now: Instant, progress: Option<Progress>) -> Option<String> {
        if let Some(next) = progress {
            let forward = self.last.as_ref().is_none_or(|last| {
                next.phase > last.phase
                    || (next.phase == last.phase && next.completed >= last.completed)
            });
            if forward && self.last.as_ref() != Some(&next) {
                if next.phase == Phase::Mounting && self.mounting.is_none() {
                    self.mounting = Some(now);
                }
                self.last = Some(next);
                self.advanced = now;
            }
        }
        let reason = if now.duration_since(self.started) >= Duration::from_secs(30 * 60) {
            "worker startup exceeded the 30-minute safety limit"
        } else if self
            .mounting
            .is_some_and(|start| now.duration_since(start) >= Duration::from_secs(8))
        {
            "FUSE mount was not published within 8 seconds after verification and indexing completed"
        } else if now.duration_since(self.advanced) >= Duration::from_secs(60) {
            "worker startup made no progress for 60 seconds"
        } else {
            return None;
        };
        Some(format!(
            "{reason}; last progress: {}. Inspect worker.log",
            self.last
                .as_ref()
                .map(|p| format!("{:?} {} / {} {}", p.phase, p.completed, p.total, p.path))
                .unwrap_or_else(|| "initializing (no progress received)".into())
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn progress(phase: Phase, completed: u64) -> Progress {
        Progress {
            session_id: "session".into(),
            worker_pid: 42,
            phase,
            completed,
            total: 100,
            path: "mod.archive".into(),
        }
    }
    #[test]
    fn large_verification_and_indexing_do_not_consume_mount_deadline() {
        let start = Instant::now();
        let mut watch = Watch::new(start);
        for seconds in 0..120 {
            assert!(
                watch
                    .timeout(
                        start + Duration::from_secs(seconds),
                        Some(progress(
                            if seconds < 90 {
                                Phase::Verifying
                            } else {
                                Phase::Indexing
                            },
                            seconds
                        ))
                    )
                    .is_none()
            );
        }
        assert!(
            watch
                .timeout(
                    start + Duration::from_secs(120),
                    Some(progress(Phase::Mounting, 0))
                )
                .is_none()
        );
        assert!(
            watch
                .timeout(start + Duration::from_secs(127), None)
                .is_none()
        );
        assert!(
            watch
                .timeout(start + Duration::from_secs(128), None)
                .unwrap()
                .contains("after verification")
        );
    }
    #[test]
    fn stalled_missing_and_regressing_progress_are_bounded() {
        let start = Instant::now();
        let mut watch = Watch::new(start);
        assert!(
            watch
                .timeout(start + Duration::from_secs(59), None)
                .is_none()
        );
        assert!(
            watch
                .timeout(start + Duration::from_secs(60), None)
                .unwrap()
                .contains("no progress")
        );
        let mut watch = Watch::new(start);
        watch.timeout(start, Some(progress(Phase::Verifying, 50)));
        watch.timeout(
            start + Duration::from_secs(30),
            Some(progress(Phase::Verifying, 49)),
        );
        assert!(
            watch
                .timeout(
                    start + Duration::from_secs(60),
                    Some(progress(Phase::Verifying, 50))
                )
                .is_some()
        );
        let mut watch = Watch::new(start);
        assert!(
            watch
                .timeout(
                    start + Duration::from_secs(1800),
                    Some(progress(Phase::Indexing, 10))
                )
                .unwrap()
                .contains("safety limit")
        );
    }
    #[test]
    fn progress_is_atomic_bounded_and_bound_to_worker_identity() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("startup.json");
        let mut publisher = Publisher::new(Some(path.clone()), "session".into()).unwrap();
        publisher
            .update(Phase::Verifying, 5, 100, "mod.archive")
            .unwrap();
        assert_eq!(
            read(&path, "session", std::process::id())
                .unwrap()
                .completed,
            5
        );
        assert!(read(&path, "other-session", std::process::id()).is_none());
        assert!(read(&path, "session", 0).is_none());
        std::fs::write(&path, b"incomplete").unwrap();
        assert!(read(&path, "session", 0).is_none());
    }
}
