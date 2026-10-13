//! Sealed session output. Replay is bound to one exact frozen generation.
use crate::baseline::hash_file;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Component, Path, PathBuf},
};
use walkdir::WalkDir;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputReport {
    pub generation_id: String,
    pub mount_prefix: PathBuf,
    pub files: Vec<OutputFile>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputFile {
    pub path: PathBuf,
    pub category: String,
    pub sha256: String,
    pub size: u64,
}

fn category(path: &Path) -> &'static str {
    let text = path.to_string_lossy().to_ascii_lowercase();
    if text.starts_with("bin/x64/plugins/cyber_engine_tweaks/") {
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if matches!(extension.as_str(), "json" | "ini" | "toml") {
            return "settings";
        }
        if matches!(extension.as_str(), "log" | "tmp") {
            return "disposable";
        }
    }
    if text.starts_with("red4ext/logs/") || text.starts_with("r6/cache/") {
        return "disposable";
    }
    "quarantined"
}

pub fn seal(
    output: &Path,
    report_path: &Path,
    generation_id: &str,
    mount_prefix: &Path,
    clean: bool,
) -> Result<()> {
    let mut files = Vec::new();
    for entry in WalkDir::new(output).follow_links(false).min_depth(1) {
        let entry = entry?;
        if entry.file_type().is_dir() {
            continue;
        }
        if !entry.file_type().is_file() {
            bail!("unsupported captured output: {}", entry.path().display());
        }
        let path = entry.path().strip_prefix(output)?.to_path_buf();
        let category = if clean {
            category(&mount_prefix.join(&path))
        } else {
            "quarantined"
        };
        File::open(entry.path())?.sync_all()?;
        files.push(OutputFile {
            path,
            category: category.into(),
            sha256: hash_file(entry.path())?,
            size: entry.metadata()?.len(),
        });
    }
    files.sort_by(|left, right| left.path.cmp(&right.path));
    let report = OutputReport {
        generation_id: generation_id.into(),
        mount_prefix: mount_prefix.into(),
        files,
    };
    let temporary = report_path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)?;
    serde_json::to_writer_pretty(&mut file, &report)?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    fs::rename(&temporary, report_path)?;
    File::open(report_path.parent().context("report has no parent")?)?.sync_all()?;
    Ok(())
}

pub fn replay(
    source: &Path,
    report_path: &Path,
    destination: &Path,
    generation_id: &str,
    mount_prefix: &Path,
) -> Result<usize> {
    let report: OutputReport = serde_json::from_reader(File::open(report_path)?)?;
    if report.generation_id != generation_id || report.mount_prefix != mount_prefix {
        bail!("captured settings belong to another generation or mount root");
    }
    let mut count = 0;
    for file in report
        .files
        .iter()
        .filter(|file| file.category == "settings")
    {
        if file.path.as_os_str().is_empty()
            || file
                .path
                .components()
                .any(|part| !matches!(part, Component::Normal(_)))
            || category(&mount_prefix.join(&file.path)) != "settings"
        {
            bail!("invalid captured settings path");
        }
        let mut current = source.to_path_buf();
        for part in file.path.components() {
            current.push(part);
            if current.symlink_metadata()?.file_type().is_symlink() {
                bail!("captured settings traverse a symlink");
            }
        }
        let metadata = current.metadata()?;
        if !metadata.is_file() || metadata.len() != file.size || hash_file(&current)? != file.sha256
        {
            bail!(
                "captured settings changed after sealing: {}",
                current.display()
            );
        }
        let target = destination.join(&file.path);
        fs::create_dir_all(target.parent().context("settings have no parent")?)?;
        fs::copy(current, &target)?;
        fs::set_permissions(target, fs::Permissions::from_mode(0o600))?;
        count += 1;
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn settings_replay_is_generation_bound_and_detects_tampering() {
        let temp = tempfile::TempDir::new().unwrap();
        let output = temp.path().join("output");
        let settings = output.join("bin/x64/plugins/cyber_engine_tweaks/config.json");
        fs::create_dir_all(settings.parent().unwrap()).unwrap();
        fs::write(&settings, b"settings").unwrap();
        fs::write(settings.with_extension("dll"), b"unexpected").unwrap();
        let report = temp.path().join("report.json");
        seal(&output, &report, "generation", Path::new(""), true).unwrap();
        let next = temp.path().join("next");
        assert_eq!(
            replay(&output, &report, &next, "generation", Path::new("")).unwrap(),
            1
        );
        assert!(
            !next
                .join("bin/x64/plugins/cyber_engine_tweaks/config.dll")
                .exists()
        );
        assert!(replay(&output, &report, &next, "other", Path::new("")).is_err());
        fs::write(settings, b"tampered").unwrap();
        assert!(replay(&output, &report, &next, "generation", Path::new("")).is_err());
    }
}
