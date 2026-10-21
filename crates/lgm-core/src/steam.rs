use std::{
    collections::HashSet,
    env, fs,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

pub const CYBERPUNK_APP_ID: &str = "1091500";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameInstallation {
    pub app_id: String,
    pub name: String,
    pub platform: String,
    pub install_path: PathBuf,
    pub build_id: String,
    pub runtime: Option<String>,
    pub state: GameState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GameState {
    Found,
    Incomplete,
}

impl GameState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Found => "found",
            Self::Incomplete => "incomplete",
        }
    }
}

pub fn discover_cyberpunk() -> Result<Option<GameInstallation>> {
    // Reject malformed explicit configuration instead of silently switching installs.
    crate::game_library::load(&crate::game_library::config_path()?)?;
    discover_cyberpunk_from_roots(&steam_roots())
}

pub fn discover_cyberpunk_from_roots(roots: &[PathBuf]) -> Result<Option<GameInstallation>> {
    let libraries = steam_libraries(roots);
    for library in &libraries {
        let manifest_path = library
            .join("steamapps")
            .join(format!("appmanifest_{CYBERPUNK_APP_ID}.acf"));
        if !manifest_path.is_file() {
            continue;
        }
        let manifest = fs::read_to_string(&manifest_path)
            .with_context(|| format!("read Steam manifest {}", manifest_path.display()))?;
        let app_id = vdf_value(&manifest, "appid").context("Steam manifest has no appid")?;
        if app_id != CYBERPUNK_APP_ID {
            bail!("unexpected app ID {app_id} in {}", manifest_path.display());
        }
        let install_dir = vdf_value(&manifest, "installdir").context("missing installdir")?;
        validate_install_dir(&install_dir)?;
        let install_path = library.join("steamapps/common").join(install_dir);
        if !install_path.is_dir() {
            continue;
        }
        let install_path = install_path.canonicalize().with_context(|| {
            format!("resolve Cyberpunk installation {}", install_path.display())
        })?;
        let executable = install_path.join("bin/x64/Cyberpunk2077.exe");
        let archive_root = install_path.join("archive/pc");
        let state = if executable.is_file() && archive_root.is_dir() {
            GameState::Found
        } else {
            GameState::Incomplete
        };
        let runtime = proton_version(library, CYBERPUNK_APP_ID);
        return Ok(Some(GameInstallation {
            app_id,
            name: vdf_value(&manifest, "name").unwrap_or_else(|| "Cyberpunk 2077".into()),
            platform: "steam".into(),
            install_path,
            build_id: vdf_value(&manifest, "buildid").unwrap_or_else(|| "unknown".into()),
            runtime,
            state,
        }));
    }
    Ok(None)
}

/// Artwork the Steam client caches for its own library view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LibraryArt {
    Capsule,
    Header,
    Hero,
    Logo,
}

impl LibraryArt {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "capsule" => Some(Self::Capsule),
            "header" => Some(Self::Header),
            "hero" => Some(Self::Hero),
            "logo" => Some(Self::Logo),
            _ => None,
        }
    }

    fn file_stems(self) -> &'static [&'static str] {
        match self {
            Self::Capsule => &["library_600x900", "library_capsule"],
            Self::Header => &["library_header", "header"],
            Self::Hero => &["library_hero"],
            Self::Logo => &["logo"],
        }
    }
}

/// Finds cached Steam library art. Current clients store it as
/// `librarycache/<app>/[<hash>/]<name>.jpg`; older ones as `librarycache/<app>_<name>.jpg`.
/// When several hashed revisions exist, the most recently written one wins.
pub fn library_art(roots: &[PathBuf], app_id: &str, art: LibraryArt) -> Option<PathBuf> {
    if app_id.is_empty() || !app_id.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    for root in roots {
        let cache = root.join("appcache/librarycache");
        let app_dir = cache.join(app_id);
        let revisions: Vec<PathBuf> = fs::read_dir(&app_dir)
            .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
            .unwrap_or_default();
        for stem in art.file_stems() {
            for extension in ["jpg", "png"] {
                let file = format!("{stem}.{extension}");
                let newest = revisions
                    .iter()
                    .map(|revision| revision.join(&file))
                    .chain([app_dir.join(&file), cache.join(format!("{app_id}_{file}"))])
                    .filter_map(|path| Some((path.metadata().ok()?.modified().ok()?, path)))
                    .filter(|(_, path)| path.is_file())
                    .max_by_key(|(modified, _)| *modified);
                if let Some((_, path)) = newest {
                    return Some(path);
                }
            }
        }
    }
    None
}

pub fn steam_roots() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(root) = env::var_os("LGM_STEAM_ROOT") {
        candidates.push(PathBuf::from(root));
    }
    if let Some(home) = env::var_os("HOME").map(PathBuf::from) {
        candidates.extend([
            home.join(".local/share/Steam"),
            home.join(".steam/steam"),
            home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"),
        ]);
    }
    if let Ok(path) = crate::game_library::config_path()
        && let Ok(games) = crate::game_library::load(&path)
    {
        candidates.extend(games.into_iter().map(|game| game.library_path));
    }
    unique_existing(candidates)
}

pub(crate) fn steam_libraries(roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut candidates = roots.to_vec();
    for root in roots {
        let path = root.join("steamapps/libraryfolders.vdf");
        let Ok(contents) = fs::read_to_string(path) else {
            continue;
        };
        for line in contents.lines() {
            if let Some(path) = vdf_line_value(line, "path") {
                candidates.push(PathBuf::from(path.replace("\\\\", "\\")));
            }
        }
    }
    unique_existing(candidates)
}

fn unique_existing(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    paths
        .into_iter()
        .filter_map(|path| path.canonicalize().ok())
        .filter(|path| seen.insert(path.clone()))
        .collect()
}

pub(crate) fn validate_install_dir(value: &str) -> Result<()> {
    let path = Path::new(value);
    if path.components().count() != 1
        || !matches!(path.components().next(), Some(Component::Normal(_)))
    {
        bail!("unsafe Steam installdir value");
    }
    Ok(())
}

pub(crate) fn proton_version(library: &Path, app_id: &str) -> Option<String> {
    let config = fs::read_to_string(
        library
            .join("steamapps/compatdata")
            .join(app_id)
            .join("config_info"),
    )
    .ok()?;
    config
        .lines()
        .next()
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
}

pub(crate) fn vdf_value(contents: &str, key: &str) -> Option<String> {
    contents.lines().find_map(|line| vdf_line_value(line, key))
}

fn vdf_line_value(line: &str, key: &str) -> Option<String> {
    let mut quoted = line.split('"');
    quoted.next()?;
    let candidate = quoted.next()?;
    quoted.next()?;
    let value = quoted.next()?;
    candidate
        .eq_ignore_ascii_case(key)
        .then(|| value.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn discovers_cyberpunk_in_an_external_library() {
        let temp = TempDir::new().unwrap();
        let root = temp.path().join("root");
        let library = temp.path().join("games");
        fs::create_dir_all(root.join("steamapps")).unwrap();
        fs::create_dir_all(library.join("steamapps/common/Cyberpunk 2077/archive/pc")).unwrap();
        fs::create_dir_all(library.join("steamapps/common/Cyberpunk 2077/bin/x64")).unwrap();
        fs::create_dir_all(library.join("steamapps/compatdata/1091500")).unwrap();
        fs::write(
            root.join("steamapps/libraryfolders.vdf"),
            format!("\"path\" \"{}\"", library.display()),
        )
        .unwrap();
        fs::write(
            library.join("steamapps/appmanifest_1091500.acf"),
            "\"AppState\"\n{\n\"appid\" \"1091500\"\n\"name\" \"Cyberpunk 2077\"\n\"installdir\" \"Cyberpunk 2077\"\n\"buildid\" \"42\"\n}",
        )
        .unwrap();
        fs::write(
            library.join("steamapps/common/Cyberpunk 2077/bin/x64/Cyberpunk2077.exe"),
            b"fixture",
        )
        .unwrap();
        fs::write(
            library.join("steamapps/compatdata/1091500/config_info"),
            "GE-Proton-test\n",
        )
        .unwrap();

        let game = discover_cyberpunk_from_roots(&[root]).unwrap().unwrap();
        assert_eq!(game.build_id, "42");
        assert_eq!(game.runtime.as_deref(), Some("GE-Proton-test"));
        assert_eq!(game.state, GameState::Found);
        assert_eq!(
            game.install_path,
            library
                .join("steamapps/common/Cyberpunk 2077")
                .canonicalize()
                .unwrap()
        );
    }

    #[test]
    fn rejects_manifest_path_traversal() {
        let temp = TempDir::new().unwrap();
        fs::create_dir_all(temp.path().join("steamapps")).unwrap();
        fs::write(
            temp.path().join("steamapps/appmanifest_1091500.acf"),
            "\"appid\" \"1091500\"\n\"installdir\" \"../escape\"",
        )
        .unwrap();
        let error = discover_cyberpunk_from_roots(&[temp.path().to_path_buf()]).unwrap_err();
        assert!(error.to_string().contains("unsafe Steam installdir"));
    }

    #[test]
    fn finds_library_art_in_flat_and_hashed_caches() {
        let temp = TempDir::new().unwrap();
        let root = temp.path().to_path_buf();
        let cache = root.join("appcache/librarycache");
        fs::create_dir_all(cache.join("1091500/6399de67")).unwrap();
        fs::write(
            cache.join("1091500/6399de67/library_capsule.jpg"),
            b"capsule",
        )
        .unwrap();
        fs::write(cache.join("1091500/logo.png"), b"logo").unwrap();
        fs::write(cache.join("1086940_library_hero.jpg"), b"hero").unwrap();
        let roots = [root];

        let capsule = library_art(&roots, "1091500", LibraryArt::Capsule).unwrap();
        assert!(capsule.ends_with("1091500/6399de67/library_capsule.jpg"));
        let logo = library_art(&roots, "1091500", LibraryArt::Logo).unwrap();
        assert!(logo.ends_with("1091500/logo.png"));
        let hero = library_art(&roots, "1086940", LibraryArt::Hero).unwrap();
        assert!(hero.ends_with("1086940_library_hero.jpg"));
        assert_eq!(library_art(&roots, "1091500", LibraryArt::Hero), None);
        assert_eq!(library_art(&roots, "../1091500", LibraryArt::Logo), None);
        assert_eq!(LibraryArt::parse("banner"), None);
    }
}
