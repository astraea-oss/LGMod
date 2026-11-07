//! Durable, token-free worker evidence. An absent exit record is never success.
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    fs,
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    pub pid: u32,
    pub start_ticks: u64,
    pub boot_id: String,
}
impl Identity {
    pub fn capture(pid: u32) -> Result<Self> {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat"))?;
        let fields: Vec<_> = stat
            .rsplit_once(')')
            .context("invalid process stat")?
            .1
            .split_whitespace()
            .collect();
        Ok(Self {
            pid,
            start_ticks: fields
                .get(19)
                .context("missing process start time")?
                .parse()?,
            boot_id: fs::read_to_string("/proc/sys/kernel/random/boot_id")?
                .trim()
                .into(),
        })
    }
    pub fn alive(&self) -> bool {
        Self::capture(self.pid).is_ok_and(|other| other == *self)
            && fs::read_to_string(format!("/proc/{}/stat", self.pid))
                .ok()
                .and_then(|stat| {
                    stat.rsplit_once(')')
                        .map(|(_, rest)| rest.trim_start().starts_with('Z'))
                })
                .is_some_and(|zombie| !zombie)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Inspection,
    RedmodBuild,
    Gameplay,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Intent {
    pub version: u32,
    pub attempt_id: String,
    pub session_id: String,
    pub generation_id: String,
    pub role: Role,
    pub created_ms: u64,
}
impl Intent {
    pub fn validate(&self) -> Result<()> {
        if self.version != 1
            || uuid::Uuid::parse_str(&self.attempt_id).is_err()
            || !component(&self.session_id)
            || !component(&self.generation_id)
        {
            bail!("invalid worker attempt identity");
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Exit {
    pub code: Option<i32>,
    pub signal: Option<i32>,
    pub core_dumped: bool,
}
impl Exit {
    pub fn clean(&self) -> bool {
        self.code == Some(0) && self.signal.is_none() && !self.core_dumped
    }
    pub fn describe(&self) -> String {
        if let Some(signal) = self.signal {
            let name = match signal {
                libc::SIGKILL => "SIGKILL",
                libc::SIGTERM => "SIGTERM",
                libc::SIGSEGV => "SIGSEGV",
                libc::SIGABRT => "SIGABRT",
                libc::SIGHUP => "SIGHUP",
                libc::SIGINT => "SIGINT",
                _ => "signal",
            };
            format!(
                "terminated by {name} (signal {signal}){}",
                if self.core_dumped {
                    " (core dumped)"
                } else {
                    ""
                }
            )
        } else {
            format!(
                "exited with code {}",
                self.code
                    .map(|code| code.to_string())
                    .unwrap_or_else(|| "unknown".into())
            )
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Record {
    pub intent: Intent,
    pub supervisor: Option<Identity>,
    pub worker: Option<Identity>,
    pub state: String,
    pub updated_ms: u64,
    pub ready_ms: Option<u64>,
    pub ended_ms: Option<u64>,
    pub exit: Option<Exit>,
    pub error: Option<String>,
    pub shutdown_reason: Option<String>,
    pub progress: Option<crate::startup::Progress>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Shutdown {
    pub attempt_id: String,
    pub reason: String,
    pub requested_ms: u64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Observation {
    pub record: Record,
    pub state: String,
    pub detail: String,
}
impl Observation {
    pub fn from_record(record: Record) -> Self {
        let (state, detail) = if record.state == "exited_pending_logs" {
            (
                "finalizing",
                "Worker exit recorded; log capture is still finalizing".into(),
            )
        } else if let Some(exit) = &record.exit {
            let expected = exit.clean() && record.shutdown_reason.is_some();
            (
                if expected {
                    "expected_exit"
                } else {
                    "unexpected_exit"
                },
                format!(
                    "{:?} worker {}; {}",
                    record.intent.role,
                    exit.describe(),
                    record
                        .shutdown_reason
                        .as_deref()
                        .unwrap_or("no shutdown was requested")
                ),
            )
        } else if record.state == "spawn_failed" {
            (
                "spawn_failed",
                record
                    .error
                    .clone()
                    .unwrap_or_else(|| "Worker could not start".into()),
            )
        } else if !record.supervisor.as_ref().is_some_and(Identity::alive) {
            if record.worker.as_ref().is_some_and(Identity::alive) {
                ("supervisor_unavailable","Worker is alive but its supervisor disappeared; future exit evidence is unavailable".into())
            } else {
                (
                    "unknown_exit",
                    "Worker and supervisor disappeared; exit reason unavailable".into(),
                )
            }
        } else {
            (
                "running",
                format!(
                    "{:?} worker {}; supervisor is observing it",
                    record.intent.role, record.state
                ),
            )
        };
        // An exact process exit remains available in `record`, but an observer
        // or capture error must not authorize automatic settings promotion.
        let (state, detail) = if let Some(error) = &record.error
            && state != "spawn_failed"
        {
            ("evidence_error", format!("{error}; {detail}"))
        } else {
            (state, detail)
        };
        Self {
            record,
            state: state.into(),
            detail,
        }
    }
}
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
fn component(value: &str) -> bool {
    !value.is_empty()
        && Path::new(value).components().count() == 1
        && Path::new(value)
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)))
}
pub fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.len() > 32 * 1024
    {
        bail!("invalid worker evidence file");
    }
    let mut bytes = Vec::new();
    file.take(32 * 1024 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > 32 * 1024 {
        bail!("oversized worker evidence");
    }
    Ok(serde_json::from_slice(&bytes)?)
}
pub fn check_directory(path: &Path) -> Result<()> {
    let metadata = path.symlink_metadata()?;
    if !metadata.is_dir()
        || metadata.file_type().is_symlink()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o077 != 0
    {
        bail!("worker evidence directory must be private, owned and not a symlink");
    }
    Ok(())
}
pub fn attempt_path(session: &Path, intent: &Intent) -> Result<PathBuf> {
    intent.validate()?;
    check_directory(session)?;
    check_directory(&session.join("workers"))?;
    let path = session.join("workers").join(&intent.attempt_id);
    check_directory(&path)?;
    Ok(path)
}
pub fn current(session: &Path, session_id: &str) -> Result<Option<(PathBuf, Intent)>> {
    let pointer = session.join("worker-current.json");
    if !pointer.try_exists()? {
        return Ok(None);
    }
    let intent: Intent = read_json(&pointer)?;
    intent.validate()?;
    if intent.session_id != session_id {
        bail!("worker evidence belongs to another session");
    }
    Ok(Some((attempt_path(session, &intent)?, intent)))
}
pub fn current_record(session: &Path, session_id: &str) -> Result<Option<Record>> {
    let Some((path, intent)) = current(session, session_id)? else {
        return Ok(None);
    };
    let record: Record = read_json(&path.join("status.json"))?;
    if record.intent != intent {
        bail!("worker attempt record identity mismatch");
    }
    Ok(Some(record))
}
pub fn progress(session: &Path, session_id: &str, pid: u32) -> Option<crate::startup::Progress> {
    if let Ok(Some((path, _))) = current(session, session_id) {
        return crate::startup::read(&path.join("startup.json"), session_id, pid);
    }
    crate::startup::read(&session.join("startup.json"), session_id, pid)
}
pub fn request_shutdown(session: &Path, session_id: &str, reason: &str) -> Result<()> {
    if let Some((path, intent)) = current(session, session_id)? {
        crate::session_report::write_atomic(
            &path.join("shutdown.json"),
            &Shutdown {
                attempt_id: intent.attempt_id,
                reason: reason.chars().take(160).collect(),
                requested_ms: now_ms(),
            },
        )?;
    }
    Ok(())
}
pub fn observations(session: &Path, session_id: &str) -> Result<Vec<Observation>> {
    let root = session.join("workers");
    if !root.try_exists()? {
        return Ok(vec![]);
    }
    check_directory(session)?;
    check_directory(&root)?;
    let mut result = Vec::new();
    for entry in fs::read_dir(&root)?.take(33) {
        if result.len() >= 32 {
            bail!("too many worker attempts");
        }
        let entry = entry?;
        check_directory(&entry.path())?;
        let intent: Intent = read_json(&entry.path().join("intent.json"))?;
        intent.validate()?;
        if intent.session_id != session_id || entry.file_name() != intent.attempt_id.as_str() {
            bail!("worker inventory identity mismatch");
        }
        // A supervisor can die before publishing status. Preserve the intent
        // separately; callers must not interpret an absent status as success.
        if entry.path().join("status.json").try_exists()? {
            let record: Record = read_json(&entry.path().join("status.json"))?;
            if record.intent != intent {
                bail!("worker inventory record mismatch");
            }
            result.push(Observation::from_record(record));
        } else {
            result.push(Observation::from_record(Record {
                intent,
                supervisor: None,
                worker: None,
                state: "unobserved".into(),
                updated_ms: 0,
                ready_ms: None,
                ended_ms: None,
                exit: None,
                error: Some("Supervisor did not publish a worker status record".into()),
                shutdown_reason: None,
                progress: None,
            }));
        }
    }
    result.sort_by_key(|observation| observation.record.intent.created_ms);
    Ok(result)
}

pub fn log_tail(directory: &Path, name: &str) -> Result<String> {
    if !["stdout.log", "stderr.log", "supervisor.log"].contains(&name) {
        bail!("invalid worker log name");
    }
    check_directory(directory)?;
    use std::io::{Seek, SeekFrom};
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(directory.join(name))?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.uid() != unsafe { libc::geteuid() } {
        bail!("invalid worker log file");
    }
    file.seek(SeekFrom::Start(metadata.len().saturating_sub(16 * 1024)))?;
    let mut bytes = Vec::new();
    file.take(16 * 1024).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn process_identity_rejects_reused_pid_and_other_boot() {
        let mut identity = Identity::capture(std::process::id()).unwrap();
        assert!(identity.alive());
        identity.start_ticks += 1;
        assert!(!identity.alive());
        identity.start_ticks -= 1;
        identity.boot_id = "another boot".into();
        assert!(!identity.alive());
    }
    #[test]
    fn signals_are_not_oom_and_missing_evidence_is_not_success() {
        let identity = Identity {
            pid: u32::MAX,
            start_ticks: 0,
            boot_id: "unknown".into(),
        };
        let mut record = Record {
            intent: Intent {
                version: 1,
                attempt_id: uuid::Uuid::new_v4().to_string(),
                session_id: "session".into(),
                generation_id: "generation".into(),
                role: Role::Gameplay,
                created_ms: 0,
            },
            supervisor: Some(identity.clone()),
            worker: Some(identity),
            state: "ready".into(),
            updated_ms: 0,
            ready_ms: Some(0),
            ended_ms: None,
            exit: None,
            error: None,
            shutdown_reason: None,
            progress: None,
        };
        assert_eq!(
            Observation::from_record(record.clone()).state,
            "unknown_exit"
        );
        record.exit = Some(Exit {
            code: None,
            signal: Some(9),
            core_dumped: false,
        });
        assert_eq!(
            Observation::from_record(record.clone()).state,
            "unexpected_exit"
        );
        assert!(
            !Observation::from_record(record.clone())
                .detail
                .to_lowercase()
                .contains("memory")
        );
        record.shutdown_reason = Some("normal deactivation".into());
        assert_eq!(
            Observation::from_record(record.clone()).state,
            "unexpected_exit"
        );
        record.exit = Some(Exit {
            code: Some(0),
            signal: None,
            core_dumped: false,
        });
        assert_eq!(
            Observation::from_record(record.clone()).state,
            "expected_exit"
        );
        record.error = Some("Log capture failed".into());
        let observation = Observation::from_record(record);
        assert_eq!(observation.state, "evidence_error");
        assert!(observation.detail.contains("Log capture failed"));
        assert!(observation.detail.contains("code 0"));
    }
    #[test]
    fn evidence_readers_reject_symlinks_oversized_and_nonregular_files() {
        let temp = tempfile::TempDir::new().unwrap();
        let real = temp.path().join("record.json");
        fs::write(&real, b"{}").unwrap();
        let link = temp.path().join("link.json");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(read_json::<serde_json::Value>(&link).is_err());
        assert!(read_json::<serde_json::Value>(temp.path()).is_err());
        fs::write(&real, vec![b' '; 32 * 1024 + 1]).unwrap();
        assert!(read_json::<serde_json::Value>(&real).is_err());
    }
}
