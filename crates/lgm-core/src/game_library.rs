//! Explicit Steam installations added to the desktop library. No game files are written.
use crate::steam::{self, GameInstallation, GameState};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Read,
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RegisteredGame {
    pub app_id: String,
    pub library_path: PathBuf,
}

pub fn config_path() -> Result<PathBuf> {
    Ok(crate::desktop_settings::settings_path()?.with_file_name("library.json"))
}

pub fn load(path: &Path) -> Result<Vec<RegisteredGame>> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        Err(error) => Err(error.into()),
        Ok(metadata) => {
            if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() > 65536 {
                bail!("invalid game library configuration");
            }
            let games: Vec<RegisteredGame> =
                serde_json::from_reader(fs::File::open(path)?.take(65537))?;
            if games.len() > 128
                || games
                    .iter()
                    .any(|game| !valid_app_id(&game.app_id) || !game.library_path.is_absolute())
            {
                bail!("invalid or oversized game library");
            }
            Ok(games)
        }
    }
}

fn valid_app_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 20 && id.bytes().all(|byte| byte.is_ascii_digit())
}

pub fn installation(registration: &RegisteredGame) -> Result<GameInstallation> {
    if !valid_app_id(&registration.app_id) {
        bail!("invalid Steam app ID");
    }
    let manifest = registration
        .library_path
        .join("steamapps")
        .join(format!("appmanifest_{}.acf", registration.app_id));
    if fs::metadata(&manifest)?.len() > 1024 * 1024 {
        bail!("Steam manifest is too large");
    }
    let contents = fs::read_to_string(&manifest)?;
    let app_id = steam::vdf_value(&contents, "appid").context("Steam manifest has no app ID")?;
    if app_id != registration.app_id {
        bail!("Steam manifest app ID does not match its filename");
    }
    let install_dir = steam::vdf_value(&contents, "installdir")
        .context("Steam manifest has no installation directory")?;
    steam::validate_install_dir(&install_dir)?;
    let install_path = registration
        .library_path
        .join("steamapps/common")
        .join(install_dir)
        .canonicalize()?;
    if !install_path.is_dir() {
        bail!("game installation is not a directory");
    }
    let state = if app_id == steam::CYBERPUNK_APP_ID
        && (!install_path.join("bin/x64/Cyberpunk2077.exe").is_file()
            || !install_path.join("archive/pc").is_dir())
    {
        GameState::Incomplete
    } else {
        GameState::Found
    };
    Ok(GameInstallation {
        name: steam::vdf_value(&contents, "name").unwrap_or_else(|| format!("Steam game {app_id}")),
        platform: "steam".into(),
        build_id: steam::vdf_value(&contents, "buildid").unwrap_or_else(|| "unknown".into()),
        runtime: steam::proton_version(&registration.library_path, &app_id),
        app_id,
        install_path,
        state,
    })
}

pub fn identify(directory: &Path) -> Result<(RegisteredGame, GameInstallation)> {
    let directory = directory
        .canonicalize()
        .context("resolve selected game directory")?;
    let common = directory.parent().context("game directory has no parent")?;
    let steamapps = common.parent().context("not a Steam installation")?;
    if common.file_name().and_then(|name| name.to_str()) != Some("common")
        || steamapps.file_name().and_then(|name| name.to_str()) != Some("steamapps")
    {
        bail!(
            "Choose the game's installation folder inside a Steam library's steamapps/common directory. Non-Steam registration is not supported yet."
        );
    }
    let library = steamapps.parent().context("Steam library has no root")?;
    let mut entries = fs::read_dir(steamapps)?
        .take(4097)
        .collect::<std::io::Result<Vec<_>>>()?;
    if entries.len() > 4096 {
        bail!("Steam library directory has too many entries to identify safely");
    }
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries.into_iter().take(4096) {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(id) = name
            .strip_prefix("appmanifest_")
            .and_then(|name| name.strip_suffix(".acf"))
        else {
            continue;
        };
        if !valid_app_id(id) {
            continue;
        }
        let registration = RegisteredGame {
            app_id: id.into(),
            library_path: library.into(),
        };
        if let Ok(game) = installation(&registration)
            && game.install_path == directory
        {
            return Ok((registration, game));
        }
    }
    bail!(
        "No matching Steam app manifest was found for this folder. Select the game folder, not steamapps or the library root."
    )
}

pub fn register(config: &Path, game: RegisteredGame) -> Result<()> {
    if !game.library_path.is_absolute() {
        bail!("Steam library path must be absolute");
    }
    installation(&game)?;
    crate::paths::secure_directory(
        config
            .parent()
            .context("library configuration has no parent")?,
    )?;
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(config.with_extension("lock"))?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let mut games = load(config)?;
    if let Some(existing) = games.iter().find(|existing| existing.app_id == game.app_id) {
        if existing.library_path == game.library_path {
            return Ok(());
        }
        bail!(
            "This game is already registered from another library; changing its installation is not supported here."
        );
    }
    if games.len() >= 128 {
        bail!("game registration limit reached");
    }
    games.push(game);
    crate::paths::secure_directory(
        config
            .parent()
            .context("library configuration has no parent")?,
    )?;
    crate::session_report::write_atomic(config, &games)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(root: &Path, id: &str, name: &str) -> PathBuf {
        let game = root.join("steamapps/common").join(name);
        fs::create_dir_all(&game).unwrap();
        fs::write(root.join("steamapps").join(format!("appmanifest_{id}.acf")), format!("\"appid\" \"{id}\"\n\"name\" \"{name}\"\n\"installdir\" \"{name}\"\n\"buildid\" \"42\"\n")).unwrap();
        game
    }
    #[test]
    fn explicit_registration_is_persistent_deduplicated_and_read_only() {
        let temp = tempfile::TempDir::new().unwrap();
        let library = temp.path().join("SteamLibrary");
        let game = fixture(&library, "1086940", "Baldurs Gate 3");
        fs::write(game.join("untouched"), b"original").unwrap();
        let config = temp.path().join("config/library.json");
        let (registration, found) = identify(&game).unwrap();
        assert_eq!(found.app_id, "1086940");
        assert_eq!(found.build_id, "42");
        register(&config, registration.clone()).unwrap();
        register(&config, registration).unwrap();
        let stored = load(&config).unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(installation(&stored[0]).unwrap().install_path, game);
        assert_eq!(fs::read(game.join("untouched")).unwrap(), b"original");
        let other = temp.path().join("other");
        fixture(&other, "1086940", "Baldurs Gate 3");
        assert!(
            register(
                &config,
                RegisteredGame {
                    app_id: "1086940".into(),
                    library_path: other
                }
            )
            .is_err()
        );
        assert!(identify(&library).is_err());
        assert!(identify(temp.path()).is_err());
        assert!(
            installation(&RegisteredGame {
                app_id: "../escape".into(),
                library_path: library.clone()
            })
            .is_err()
        );
        fs::write(
            library.join("steamapps/appmanifest_1086940.acf"),
            "\"appid\" \"1086940\"\n\"installdir\" \"../escape\"\n",
        )
        .unwrap();
        assert!(installation(&stored[0]).is_err());
        fs::remove_file(&config).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", &config).unwrap();
        assert!(load(&config).is_err());
    }
}
