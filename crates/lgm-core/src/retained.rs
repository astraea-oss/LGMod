//! Bounded, read-only inventory of sealed output; never promotes or deletes files.
use crate::{paths::AppPaths, state::StateSnapshot};
use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::{
    fs,
    io::Read,
    os::unix::fs::OpenOptionsExt,
    path::{Component, Path},
    time::UNIX_EPOCH,
};

const MAX_MANIFEST: u64 = 8 * 1024 * 1024;
const MAX_FILES: usize = 20_000;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RetainedSession {
    pub id: String,
    pub modified_at: u64,
    pub sealed: bool,
    pub game_build: String,
    pub files: Vec<RetainedFile>,
    pub total_file_count: usize,
    pub error: Option<String>,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RetainedFile {
    pub path: String,
    pub category: String,
    pub owner: String,
    pub size: u64,
    pub deleted: bool,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TextPreview {
    pub text: String,
    pub truncated: bool,
}

fn relative(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}
fn session_id(id: &str) -> Result<()> {
    if !relative(Path::new(id)) || Path::new(id).components().count() != 1 {
        bail!("invalid session ID");
    }
    Ok(())
}
fn read_manifest(paths: &AppPaths, id: &str) -> Result<StateSnapshot> {
    session_id(id)?;
    let directory = paths.sessions_dir.join(id);
    if directory.symlink_metadata()?.file_type().is_symlink() {
        bail!("session directory is a symlink");
    }
    let path = directory.join("state.json");
    let metadata = path.symlink_metadata()?;
    if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() > MAX_MANIFEST {
        bail!("invalid or oversized output manifest");
    }
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let mut bytes = Vec::new();
    file.take(MAX_MANIFEST + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_MANIFEST {
        bail!("output manifest exceeded size limit");
    }
    let snapshot: StateSnapshot = serde_json::from_slice(&bytes)?;
    if snapshot.version != 1 || snapshot.files.len() > MAX_FILES {
        bail!("unsupported or oversized output inventory");
    }
    for file in &snapshot.files {
        if !relative(&file.path) || !relative(&file.backing) {
            bail!("output manifest contains an unsafe path");
        }
    }
    Ok(snapshot)
}

pub fn inventory(paths: &AppPaths) -> Result<Vec<RetainedSession>> {
    inventory_scoped(paths, None)
}

pub fn inventory_for_sessions(paths: &AppPaths, ids: &[String]) -> Result<Vec<RetainedSession>> {
    inventory_scoped(paths, Some(ids))
}

fn inventory_scoped(paths: &AppPaths, ids: Option<&[String]>) -> Result<Vec<RetainedSession>> {
    let mut sessions = fs::read_dir(&paths.sessions_dir)?.collect::<std::io::Result<Vec<_>>>()?;
    if let Some(ids) = ids {
        sessions.retain(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|id| ids.iter().any(|allowed| allowed == id))
        });
    }
    sessions
        .sort_by_key(|entry| std::cmp::Reverse(entry.metadata().and_then(|m| m.modified()).ok()));
    let mut result = Vec::new();
    for entry in sessions.into_iter().take(200) {
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let id = entry.file_name().to_string_lossy().into_owned();
        let modified_at = entry
            .metadata()?
            .modified()?
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let mut session = RetainedSession {
            id: id.clone(),
            modified_at,
            sealed: false,
            game_build: String::new(),
            files: vec![],
            total_file_count: 0,
            error: None,
        };
        match read_manifest(paths, &id) {
            Ok(snapshot) => {
                session.sealed = true;
                session.game_build = snapshot.policy.game_build;
                session.total_file_count = snapshot.files.len();
                session.files = snapshot
                    .files
                    .into_iter()
                    .take(500)
                    .map(|file| RetainedFile {
                        path: file.path.display().to_string(),
                        category: file.category,
                        owner: file.owner,
                        size: file.size,
                        deleted: file.deleted,
                    })
                    .collect();
            }
            Err(error) => session.error = Some(format!("Not available as sealed output: {error}")),
        }
        result.push(session);
    }
    Ok(result)
}

pub fn preview(paths: &AppPaths, id: &str, requested: &str) -> Result<TextPreview> {
    let snapshot = read_manifest(paths, id)?;
    let file = snapshot
        .files
        .iter()
        .find(|file| file.path == Path::new(requested))
        .context("file is absent from sealed output")?;
    if file.deleted {
        bail!("this entry records a deletion, not readable contents");
    }
    let extension = file
        .path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ![
        "json", "ini", "toml", "log", "txt", "yaml", "yml", "xml", "cfg", "reds", "lua",
    ]
    .contains(&extension.as_str())
    {
        bail!("preview is limited to text/configuration files");
    }
    // Derive the capture root from LGMod's own session record, not a renderer path.
    // The health report includes REDmod's separate -game capture root.
    let report_path = paths.sessions_dir.join(id).join("report.json");
    let metadata = report_path.symlink_metadata()?;
    if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() > MAX_MANIFEST {
        bail!("invalid session report");
    }
    let input = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(report_path)?;
    let mut report_bytes = Vec::new();
    input
        .take(MAX_MANIFEST + 1)
        .read_to_end(&mut report_bytes)?;
    if report_bytes.len() as u64 > MAX_MANIFEST {
        bail!("session report exceeded size limit");
    }
    let report: crate::session_report::SessionReport = serde_json::from_slice(&report_bytes)?;
    let root = report.output_root;
    let expected = paths.outputs_dir.join(id);
    if root != expected && root != paths.outputs_dir.join(format!("{id}-game")) {
        bail!("output root is outside this session's capture");
    }
    let mut target = root;
    if target.symlink_metadata()?.file_type().is_symlink() {
        bail!("output root is a symlink");
    }
    for part in file.backing.components() {
        target.push(part);
        if target.symlink_metadata()?.file_type().is_symlink() {
            bail!("output file traverses a symlink");
        }
    }
    let input = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&target)?;
    if !input.metadata()?.is_file() {
        bail!("output is not a regular file");
    }
    let mut bytes = Vec::new();
    input.take(65537).read_to_end(&mut bytes)?;
    let truncated = bytes.len() > 65536;
    bytes.truncate(65536);
    Ok(TextPreview {
        text: String::from_utf8_lossy(&bytes).into_owned(),
        truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        policy::WritePolicy,
        session_report::{SessionReport, write_atomic},
        state::{StateFile, StateSnapshot},
    };

    fn paths(temp: &Path) -> AppPaths {
        let dir = |name: &str| {
            let path = temp.join(name);
            fs::create_dir_all(&path).unwrap();
            path
        };
        AppPaths {
            runtime_dir: dir("runtime"),
            socket: temp.join("runtime/socket"),
            data_dir: temp.into(),
            database: temp.join("db"),
            store_dir: dir("store"),
            archives_dir: dir("archives"),
            staging_dir: dir("staging"),
            generations_dir: dir("generations"),
            baseline_dir: dir("baseline"),
            sessions_dir: dir("sessions"),
            outputs_dir: dir("outputs"),
            reservations_dir: dir("reservations"),
        }
    }
    fn seal_fixture(paths: &AppPaths, id: &str) {
        let directory = paths.sessions_dir.join(id);
        let output = paths.outputs_dir.join(id);
        fs::create_dir_all(&directory).unwrap();
        fs::create_dir_all(&output).unwrap();
        fs::write(output.join("config.json"), vec![b'x'; 70_000]).unwrap();
        let policy = WritePolicy {
            version: 5,
            game_build: "test".into(),
            baseline: "test".into(),
            mount_prefix: "".into(),
            rules: vec![],
            inputs: vec![],
        };
        let state = StateSnapshot {
            version: 1,
            policy,
            published_owners: Default::default(),
            files: vec![StateFile {
                path: "config.json".into(),
                backing: "config.json".into(),
                category: "quarantined".into(),
                owner: "test".into(),
                compatibility: "".into(),
                deleted: false,
                sha256: "".into(),
                size: 70_000,
            }],
        };
        write_atomic(&directory.join("state.json"), &state).unwrap();
        let report = SessionReport {
            crash: None,
            graceful_shutdown: false,
            exit_status: None,
            worker_attempts: vec![],
            session_id: id.into(),
            generation_id: "test".into(),
            game_started: false,
            projection_visible: false,
            cleanup: "unmounted".into(),
            policy_version: 5,
            frameworks: vec![],
            failures: Default::default(),
            logs: vec![],
            summary: "fixture".into(),
            output_root: output,
            inputs: vec![],
            redmod: None,
        };
        write_atomic(&directory.join("report.json"), &report).unwrap();
    }

    #[test]
    fn scoped_inventory_never_reads_foreign_session_manifests() {
        let temp = tempfile::TempDir::new().unwrap();
        let paths = paths(temp.path());
        seal_fixture(&paths, "owned");
        seal_fixture(&paths, "foreign");
        fs::write(
            paths.sessions_dir.join("foreign/state.json"),
            b"invalid private manifest",
        )
        .unwrap();
        let inventory = inventory_for_sessions(&paths, &["owned".into()]).unwrap();
        assert_eq!(inventory.len(), 1);
        assert_eq!(inventory[0].id, "owned");
        assert!(inventory[0].sealed && inventory[0].error.is_none());
        assert!(inventory_for_sessions(&paths, &[]).unwrap().is_empty());
    }

    #[test]
    fn output_browsing_is_bounded_read_only_and_symlink_safe() {
        let temp = tempfile::TempDir::new().unwrap();
        let paths = paths(temp.path());
        seal_fixture(&paths, "sealed");
        fs::create_dir(paths.sessions_dir.join("unsealed")).unwrap();
        let sessions = inventory(&paths).unwrap();
        let sealed = sessions.iter().find(|item| item.id == "sealed").unwrap();
        assert!(sealed.sealed);
        assert_eq!(sealed.files[0].category, "quarantined");
        assert!(
            !sessions
                .iter()
                .find(|item| item.id == "unsealed")
                .unwrap()
                .sealed
        );
        let text = preview(&paths, "sealed", "config.json").unwrap();
        assert!(text.truncated);
        assert_eq!(text.text.len(), 65_536);
        assert_eq!(
            fs::metadata(paths.outputs_dir.join("sealed/config.json"))
                .unwrap()
                .len(),
            70_000
        );
        assert!(preview(&paths, "../sealed", "config.json").is_err());
        assert!(preview(&paths, "sealed", "../config.json").is_err());
        let path = paths.outputs_dir.join("sealed/config.json");
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", &path).unwrap();
        assert!(preview(&paths, "sealed", "config.json").is_err());
        let manifest = paths.sessions_dir.join("sealed/state.json");
        let mut snapshot: StateSnapshot =
            serde_json::from_reader(fs::File::open(&manifest).unwrap()).unwrap();
        snapshot.files[0].backing = "../escape".into();
        write_atomic(&manifest, &snapshot).unwrap();
        assert!(read_manifest(&paths, "sealed").is_err());
    }
}
