//! Desktop-only preferences. Storage migration and game discovery remain separate.
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DesktopSettings {
    pub renderer: Renderer,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Renderer {
    #[default]
    Auto,
    Xwayland,
    NativeWayland,
}

pub fn settings_path() -> Result<PathBuf> {
    let root = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .context("HOME and XDG_CONFIG_HOME are unavailable")?;
    Ok(root.join("lgmod/desktop.json"))
}

pub fn load(path: &Path) -> Result<DesktopSettings> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(DesktopSettings::default())
        }
        Err(error) => Err(error.into()),
        Ok(metadata) => {
            if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() > 4096 {
                bail!("desktop preferences must be a small regular file");
            }
            Ok(serde_json::from_reader(fs::File::open(path)?)?)
        }
    }
}

pub fn save(path: &Path, settings: &DesktopSettings) -> Result<()> {
    let parent = path.parent().context("preferences have no parent")?;
    crate::paths::secure_directory(parent)?;
    crate::session_report::write_atomic(path, settings)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preferences_round_trip_and_reject_invalid_renderer() {
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("config/desktop.json");
        assert_eq!(load(&path).unwrap(), DesktopSettings::default());
        let settings = DesktopSettings {
            renderer: Renderer::Xwayland,
        };
        save(&path, &settings).unwrap();
        assert_eq!(load(&path).unwrap(), settings);
        assert!(
            serde_json::from_str::<DesktopSettings>(r#"{"renderer":"shell-command"}"#).is_err()
        );
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", &path).unwrap();
        assert!(load(&path).is_err());
    }
}
