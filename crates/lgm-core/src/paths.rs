use std::{
    env, fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::PathBuf,
};

use anyhow::{Context, Result, bail};

#[derive(Clone, Debug)]
pub struct AppPaths {
    pub runtime_dir: PathBuf,
    pub socket: PathBuf,
    pub data_dir: PathBuf,
    pub database: PathBuf,
    pub store_dir: PathBuf,
    pub archives_dir: PathBuf,
    pub staging_dir: PathBuf,
    pub generations_dir: PathBuf,
    pub baseline_dir: PathBuf,
    pub sessions_dir: PathBuf,
    pub outputs_dir: PathBuf,
    pub reservations_dir: PathBuf,
}

impl AppPaths {
    pub fn discover() -> Result<Self> {
        let runtime_base = env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                env::temp_dir().join(format!("lgmod-{}", unsafe { libc::geteuid() }))
            });
        let runtime_dir = runtime_base.join("lgmod");
        secure_directory(&runtime_dir)?;
        let data_base = env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
            .context("HOME and XDG_DATA_HOME are unavailable")?;
        let data_dir = data_base.join("lgmod");
        secure_directory(&data_dir)?;
        let store_dir = data_dir.join("store");
        let archives_dir = data_dir.join("archives");
        let staging_dir = data_dir.join("staging");
        let generations_dir = data_dir.join("generations");
        let baseline_dir = data_dir.join("baseline");
        let sessions_dir = data_dir.join("sessions");
        let outputs_dir = data_dir.join("outputs");
        let reservations_dir = runtime_dir.join("reservations");
        for directory in [
            &store_dir,
            &archives_dir,
            &staging_dir,
            &generations_dir,
            &baseline_dir,
            &sessions_dir,
            &outputs_dir,
            &reservations_dir,
        ] {
            secure_directory(directory)?;
        }
        Ok(Self {
            socket: runtime_dir.join("lgmd.sock"),
            database: data_dir.join("lgmd.db"),
            runtime_dir,
            data_dir,
            store_dir,
            archives_dir,
            staging_dir,
            generations_dir,
            baseline_dir,
            sessions_dir,
            outputs_dir,
            reservations_dir,
        })
    }
}

pub(crate) fn secure_directory(path: &std::path::Path) -> Result<()> {
    if !path.exists() {
        fs::create_dir_all(path).with_context(|| format!("create {}", path.display()))?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    let metadata = path.symlink_metadata()?;
    if !metadata.is_dir()
        || metadata.file_type().is_symlink()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.permissions().mode() & 0o077 != 0
    {
        bail!("{} must be an owner-only directory", path.display());
    }
    Ok(())
}
