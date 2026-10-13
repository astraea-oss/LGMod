use std::{
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use uuid::Uuid;

use crate::manifest::{EntrySource, MANIFEST_VERSION, ProjectionEntry, ProjectionManifest};

pub const APP_ID: &str = "1091500";

#[derive(Clone, Debug, Serialize)]
pub struct Cp77Discovery {
    pub app_id: &'static str,
    pub name: String,
    pub build_id: String,
    pub state_flags: u32,
    pub install_root: PathBuf,
    pub archive_root: PathBuf,
    pub executable: PathBuf,
    pub compatdata_root: PathBuf,
    pub prefix_root: PathBuf,
    pub windows_user_root: PathBuf,
    pub proton_version: Option<String>,
    pub proton_root: Option<PathBuf>,
    pub update_staging_present: bool,
    pub game_process_running: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct PreparedArchiveProbe {
    pub session_directory: PathBuf,
    pub manifest: PathBuf,
    pub baseline: PathBuf,
    pub reservation_directory: PathBuf,
    pub visibility_probe: PathBuf,
    pub launch_registration: PathBuf,
    pub launch_options: String,
    pub capture_baseline_command: String,
    pub mount_command: String,
    pub verify_baseline_command: String,
    pub verify_launch_command: String,
    pub deactivate_command: String,
}

impl Cp77Discovery {
    pub fn discover(steam_root: &Path) -> Result<Self> {
        let steam_root = steam_root
            .canonicalize()
            .with_context(|| format!("resolve Steam root {}", steam_root.display()))?;
        let manifest_path = steam_root
            .join("steamapps")
            .join(format!("appmanifest_{APP_ID}.acf"));
        let manifest = fs::read_to_string(&manifest_path)
            .with_context(|| format!("read {}", manifest_path.display()))?;
        let app_id = value(&manifest, "appid").context("app manifest has no appid")?;
        if app_id != APP_ID {
            bail!("unexpected app ID {app_id}");
        }
        let install_directory = value(&manifest, "installdir").context("missing installdir")?;
        if Path::new(&install_directory).components().count() != 1
            || !matches!(
                Path::new(&install_directory).components().next(),
                Some(Component::Normal(_))
            )
        {
            bail!("unsafe Steam installdir value");
        }
        let install_root = steam_root
            .join("steamapps/common")
            .join(install_directory)
            .canonicalize()
            .context("Cyberpunk installation directory is missing")?;
        let executable = install_root.join("bin/x64/Cyberpunk2077.exe");
        if !executable.is_file() {
            bail!("Cyberpunk executable is missing: {}", executable.display());
        }
        let archive_root = install_root.join("archive/pc");
        if !archive_root.is_dir() {
            bail!("Cyberpunk archive root is missing");
        }
        let compatdata_root = steam_root.join("steamapps/compatdata").join(APP_ID);
        let prefix_root = compatdata_root.join("pfx");
        if !prefix_root.is_dir() {
            bail!("Proton prefix is missing; launch the unmodified game once");
        }
        let (proton_version, proton_root) = proton_identity(&compatdata_root);
        Ok(Self {
            app_id: APP_ID,
            name: value(&manifest, "name").unwrap_or_else(|| "Cyberpunk 2077".into()),
            build_id: value(&manifest, "buildid").context("missing buildid")?,
            state_flags: value(&manifest, "StateFlags")
                .context("missing StateFlags")?
                .parse()
                .context("invalid StateFlags")?,
            archive_root,
            executable,
            prefix_root: prefix_root.clone(),
            windows_user_root: prefix_root.join("drive_c/users/steamuser"),
            install_root,
            compatdata_root,
            proton_version,
            proton_root,
            update_staging_present: steam_root
                .join("steamapps/downloading")
                .join(APP_ID)
                .exists(),
            game_process_running: process_running("Cyberpunk2077.exe"),
        })
    }

    pub fn require_idle_and_complete(&self) -> Result<()> {
        if self.state_flags != 4 {
            bail!(
                "Steam StateFlags is {}; expected fully installed state 4",
                self.state_flags
            );
        }
        if self.update_staging_present {
            bail!("Steam has an update/download staging directory for Cyberpunk");
        }
        if self.game_process_running {
            bail!("Cyberpunk is currently running");
        }
        Ok(())
    }
}

pub fn prepare_archive_probe(
    steam_root: &Path,
    state_root: &Path,
    worker_binary: &Path,
) -> Result<PreparedArchiveProbe> {
    let discovery = Cp77Discovery::discover(steam_root)?;
    discovery.require_idle_and_complete()?;
    secure_directory(state_root)?;
    let state_root = state_root.canonicalize()?;
    if state_root.starts_with(&discovery.install_root)
        || discovery.install_root.starts_with(&state_root)
    {
        bail!("probe state directory must not overlap the game installation");
    }
    let session_id = format!("cp77-archive-probe-{}", Uuid::new_v4());
    let token = Uuid::new_v4().to_string();
    let session_directory = state_root.join(&session_id);
    fs::create_dir(&session_directory)?;
    fs::set_permissions(&session_directory, fs::Permissions::from_mode(0o700))?;
    let mod_root = session_directory.join("mod-store");
    let output_root = session_directory.join("output");
    let reservation_directory = session_directory.join("reservations");
    for directory in [&mod_root, &output_root, &reservation_directory] {
        fs::create_dir(directory)?;
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700))?;
    }
    let probe_source = mod_root.join("lgmod-m0a-probe.txt");
    fs::write(
        &probe_source,
        format!("LGMod M0a visibility probe\nsession={session_id}\n"),
    )?;
    let visibility_probe = discovery.archive_root.join("mod/lgmod-m0a-probe.txt");
    let manifest = ProjectionManifest {
        version: MANIFEST_VERSION,
        session_id: session_id.clone(),
        mount_token: token.clone(),
        base_root: discovery.archive_root.clone(),
        mod_root,
        output_root,
        entries: vec![ProjectionEntry {
            destination: "mod/lgmod-m0a-probe.txt".into(),
            source: EntrySource::Mod {
                source: "lgmod-m0a-probe.txt".into(),
            },
        }],
        writable_roots: Vec::new(),
    };
    let manifest_path = session_directory.join("manifest.json");
    write_json(&manifest_path, &manifest)?;
    let baseline = session_directory.join("archive-pc-baseline.json");
    let launch_registration = session_directory.join("launch.json");
    let binary = worker_binary
        .canonicalize()
        .unwrap_or_else(|_| worker_binary.to_path_buf());
    let capture_baseline_command = format!(
        "{} capture-baseline {} {}",
        shell_quote(&binary),
        shell_quote(&discovery.archive_root),
        shell_quote(&baseline)
    );
    let mount_command = format!(
        "{} mount {} {} --reservation-dir {} --baseline {}",
        shell_quote(&binary),
        shell_quote(&manifest_path),
        shell_quote(&discovery.archive_root),
        shell_quote(&reservation_directory),
        shell_quote(&baseline)
    );
    let verify_baseline_command = format!(
        "{} verify-baseline {}",
        shell_quote(&binary),
        shell_quote(&baseline)
    );
    let launch_options = format!(
        "{} monitor-launch {} --session {} --token {} --expected-executable Cyberpunk2077.exe --visibility-probe {} --timeout-seconds 180 -- %command%",
        shell_quote(&binary),
        shell_quote(&launch_registration),
        shell_quote_text(&session_id),
        shell_quote_text(&token),
        shell_quote(&visibility_probe)
    );
    let verify_launch_command = format!(
        "{} verify-launch {}",
        shell_quote(&binary),
        shell_quote(&launch_registration)
    );
    let deactivate_command = format!(
        "{} recover-unmount {} {} --reservation-dir {}",
        shell_quote(&binary),
        shell_quote(&manifest_path),
        shell_quote(&discovery.archive_root),
        shell_quote(&reservation_directory)
    );
    Ok(PreparedArchiveProbe {
        session_directory,
        manifest: manifest_path,
        baseline,
        reservation_directory,
        visibility_probe,
        launch_registration,
        launch_options,
        capture_baseline_command,
        mount_command,
        verify_baseline_command,
        verify_launch_command,
        deactivate_command,
    })
}

fn secure_directory(path: &Path) -> Result<()> {
    if !path.exists() {
        fs::create_dir_all(path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    let metadata = path.symlink_metadata()?;
    if !metadata.is_dir()
        || metadata.file_type().is_symlink()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.permissions().mode() & 0o077 != 0
    {
        bail!("probe state root must be owned by this user and mode 0700");
    }
    Ok(())
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    serde_json::to_writer_pretty(&mut file, value)?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    Ok(())
}

fn shell_quote(path: &Path) -> String {
    shell_quote_text(&path.to_string_lossy())
}

fn shell_quote_text(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn value(contents: &str, key: &str) -> Option<String> {
    contents.lines().find_map(|line| {
        let mut quoted = line.split('"');
        let _prefix = quoted.next()?;
        let candidate = quoted.next()?;
        let _spacing = quoted.next()?;
        let value = quoted.next()?;
        (candidate == key).then(|| value.to_owned())
    })
}

fn proton_identity(compatdata_root: &Path) -> (Option<String>, Option<PathBuf>) {
    let Ok(config) = fs::read_to_string(compatdata_root.join("config_info")) else {
        return (None, None);
    };
    let version = config.lines().next().map(str::to_owned);
    let root = config.lines().find_map(|line| {
        let marker = "/files/";
        let index = line.find(marker)?;
        let candidate = PathBuf::from(&line[..index]);
        candidate.is_dir().then_some(candidate)
    });
    (version, root)
}

fn process_running(executable: &str) -> bool {
    let Ok(processes) = fs::read_dir("/proc") else {
        return false;
    };
    processes
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| entry.file_name().to_string_lossy().parse::<u32>().ok())
        .any(|pid| {
            let root = PathBuf::from(format!("/proc/{pid}"));
            root.metadata()
                .is_ok_and(|metadata| metadata.uid() == unsafe { libc::geteuid() })
                && fs::read(root.join("cmdline")).is_ok_and(|command| {
                    command
                        .split(|byte| *byte == 0)
                        .any(|argument| String::from_utf8_lossy(argument).contains(executable))
                })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn discovers_fixture_install_and_typed_roots() {
        let temp = TempDir::new().unwrap();
        let steam = temp.path();
        fs::create_dir_all(steam.join("steamapps/common/Cyberpunk 2077/archive/pc")).unwrap();
        fs::create_dir_all(steam.join("steamapps/common/Cyberpunk 2077/bin/x64")).unwrap();
        fs::create_dir_all(steam.join("steamapps/compatdata/1091500/pfx/drive_c/users/steamuser"))
            .unwrap();
        fs::write(
            steam.join("steamapps/common/Cyberpunk 2077/bin/x64/Cyberpunk2077.exe"),
            b"fixture",
        )
        .unwrap();
        fs::write(
            steam.join("steamapps/appmanifest_1091500.acf"),
            r#""AppState"
{
    "appid" "1091500"
    "name" "Cyberpunk 2077"
    "StateFlags" "4"
    "installdir" "Cyberpunk 2077"
    "buildid" "fixture-build"
}"#,
        )
        .unwrap();
        let discovery = Cp77Discovery::discover(steam).unwrap();
        discovery.require_idle_and_complete().unwrap();
        assert_eq!(discovery.build_id, "fixture-build");
        assert!(discovery.archive_root.ends_with("archive/pc"));
        assert!(
            discovery
                .windows_user_root
                .ends_with("drive_c/users/steamuser")
        );
    }
}
