//! Read-only native Prism instance discovery. Reads only launcher metadata and
//! checks game-directory existence; never opens accounts, jars, worlds or Java.
use crate::game_id::GameId;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    env, fs,
    io::Read,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

const METADATA_LIMIT: u64 = 1024 * 1024;
const INSTANCE_LIMIT: usize = 4096;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Loader {
    Fabric,
    Forge,
    NeoForge,
    Quilt,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ModLoader {
    pub kind: Loader,
    pub version: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PrismInstance {
    pub game_id: GameId,
    /// Folder name used by Prism --launch, never the display name or UUID.
    pub instance_id: String,
    pub name: String,
    pub uuid: Option<String>,
    pub instance_directory: PathBuf,
    pub game_directory: Option<PathBuf>,
    pub minecraft_version: String,
    pub loader: Option<ModLoader>,
    /// Only a manual enabled instance override. Prism's automatic Java cache
    /// also sets OverrideJavaLocation, but remains launcher-owned.
    pub java_override: Option<PathBuf>,
    /// Last Minecraft start recorded by Prism, in Unix seconds; zero means unknown.
    #[serde(default)]
    pub last_played: u64,
    pub warnings: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DiscoveryIssue {
    pub instance_id: String,
    pub detail: String,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Discovery {
    pub instances_directory: PathBuf,
    pub instances: Vec<PrismInstance>,
    pub issues: Vec<DiscoveryIssue>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pack {
    format_version: u32,
    components: Vec<Component>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Component {
    uid: String,
    version: Option<String>,
    cached_version: Option<String>,
    #[serde(default)]
    disabled: bool,
}

pub fn default_instances_directory() -> Result<PathBuf> {
    let data = env::var_os("XDG_DATA_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
        .context("HOME and XDG_DATA_HOME are unavailable")?;
    if !data.is_absolute() {
        bail!("Prism data directory must be absolute");
    }
    Ok(data.join("PrismLauncher/instances"))
}

fn metadata(path: &Path) -> Result<String> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .with_context(|| {
            format!(
                "open {}",
                path.file_name().unwrap_or_default().to_string_lossy()
            )
        })?;
    let attributes = file.metadata()?;
    if !attributes.is_file() || attributes.len() > METADATA_LIMIT {
        bail!("Prism metadata must be a bounded regular file");
    }
    let mut bytes = Vec::new();
    file.take(METADATA_LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > METADATA_LIMIT {
        bail!("Prism metadata grew beyond its limit");
    }
    Ok(String::from_utf8(bytes)?)
}
fn general_settings(text: &str) -> Result<BTreeMap<String, String>> {
    let mut general = false;
    let mut values = BTreeMap::new();
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            general = line == "[General]";
            continue;
        }
        if !general || line.is_empty() || line.starts_with(['#', ';']) {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if ![
            "name",
            "uuid",
            "InstanceType",
            "JavaPath",
            "OverrideJavaLocation",
            "AutomaticJava",
            "lastLaunchTime",
        ]
        .contains(&key)
        {
            continue;
        }
        if value.len() > 4096 || value.chars().any(char::is_control) {
            bail!("Invalid or oversized Prism instance setting {key}");
        }
        if values
            .insert(key.to_owned(), value.trim().to_owned())
            .is_some()
        {
            bail!("Duplicate Prism instance setting {key}");
        }
    }
    Ok(values)
}
fn version(component: &Component, warnings: &mut Vec<String>) -> Result<String> {
    let value = if let Some(version) = &component.version {
        version
    } else {
        warnings.push(format!(
            "{} has no requested version; showing its cached version",
            component.uid
        ));
        component
            .cached_version
            .as_ref()
            .context("Component has no requested or cached version")?
    };
    if value.is_empty() || value.len() > 200 || value.chars().any(char::is_control) {
        bail!("Invalid component version");
    }
    Ok(value.clone())
}
fn actual_directory(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => Ok(true),
        _ => bail!("Prism instance/game directory is not a plain directory"),
    }
}
pub(crate) fn read_instance(directory: &Path, instance_id: &str) -> Result<PrismInstance> {
    let game_id = GameId::prism(instance_id)?;
    if !actual_directory(directory)? {
        bail!("Instance directory is missing");
    }
    let settings = general_settings(&metadata(&directory.join("instance.cfg"))?)?;
    if settings
        .get("InstanceType")
        .is_some_and(|kind| kind != "OneSix")
    {
        bail!("Unsupported Prism instance type");
    }
    let pack: Pack = serde_json::from_str(&metadata(&directory.join("mmc-pack.json"))?)?;
    if pack.format_version != 1 || pack.components.len() > 128 {
        bail!("Unsupported or oversized Prism component manifest");
    }
    let mut warnings = Vec::new();
    let mut components = BTreeMap::new();
    for component in &pack.components {
        if component.uid.is_empty()
            || component.uid.len() > 200
            || component.uid.chars().any(char::is_control)
        {
            bail!("Invalid component identifier");
        }
        if component.disabled {
            continue;
        }
        if components
            .insert(component.uid.as_str(), component)
            .is_some()
        {
            bail!("Duplicate enabled Prism component {}", component.uid);
        }
    }
    let minecraft_version = version(
        components
            .get("net.minecraft")
            .context("Missing Minecraft component")?,
        &mut warnings,
    )?;
    let mut loaders = Vec::new();
    for (uid, kind) in [
        ("net.fabricmc.fabric-loader", Loader::Fabric),
        ("net.minecraftforge", Loader::Forge),
        ("net.neoforged", Loader::NeoForge),
        ("org.quiltmc.quilt-loader", Loader::Quilt),
    ] {
        if let Some(component) = components.get(uid) {
            loaders.push(ModLoader {
                kind,
                version: version(component, &mut warnings)?,
            });
        }
    }
    if loaders.len() > 1 {
        bail!("Multiple active mod loaders require review");
    }
    for uid in components.keys() {
        if ![
            "net.minecraft",
            "org.lwjgl",
            "org.lwjgl3",
            "net.minecraft.java",
            "net.fabricmc.fabric-loader",
            "net.fabricmc.intermediary",
            "net.minecraftforge",
            "net.neoforged",
            "org.quiltmc.quilt-loader",
            "org.quiltmc.hashed",
        ]
        .contains(uid)
        {
            warnings.push(format!(
                "Unclassified component {uid}; modding support is not established"
            ));
        }
    }
    let current = directory.join("minecraft");
    let legacy = directory.join(".minecraft");
    let game_directory = match (actual_directory(&current)?, actual_directory(&legacy)?) {
        (true, false) => Some(current),
        (false, true) => Some(legacy),
        (true, true) => bail!("Both minecraft/ and .minecraft/ exist; game directory is ambiguous"),
        (false, false) => {
            warnings.push("Game directory is absent; LGMod will not create it".into());
            None
        }
    };
    let uuid = settings
        .get("uuid")
        .map(|value| uuid::Uuid::parse_str(value).map(|id| id.to_string()))
        .transpose()
        .context("Invalid instance UUID")?;
    let java_override = if settings
        .get("OverrideJavaLocation")
        .is_some_and(|value| value == "true")
        && !settings
            .get("AutomaticJava")
            .is_some_and(|value| value == "true")
    {
        settings
            .get("JavaPath")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    } else {
        None
    };
    Ok(PrismInstance {
        game_id,
        instance_id: instance_id.into(),
        name: settings
            .get("name")
            .filter(|name| !name.is_empty())
            .cloned()
            .unwrap_or_else(|| instance_id.into()),
        uuid,
        instance_directory: directory.into(),
        game_directory,
        minecraft_version,
        loader: loaders.pop(),
        java_override,
        // Prism persists lastLaunchTime in milliseconds, only when Minecraft
        // starts (not when its instance is inspected or prepared).
        last_played: settings
            .get("lastLaunchTime")
            .and_then(|value| value.parse::<u64>().ok())
            .map(|milliseconds| milliseconds / 1000)
            .filter(|seconds| *seconds <= 253_402_300_799)
            .unwrap_or_default(),
        warnings,
    })
}

pub fn discover(instances_directory: &Path) -> Result<Discovery> {
    if !instances_directory.is_absolute() {
        bail!("Prism instances directory must be absolute");
    }
    let mut result = Discovery {
        instances_directory: instances_directory.into(),
        instances: vec![],
        issues: vec![],
    };
    if !instances_directory.try_exists()? {
        return Ok(result);
    }
    let root = instances_directory.canonicalize()?;
    if !root.is_dir() {
        bail!("Prism instances root is not a directory");
    }
    result.instances_directory = root.clone();
    let mut entries = fs::read_dir(&root)?
        .take(INSTANCE_LIMIT + 1)
        .collect::<std::io::Result<Vec<_>>>()?;
    if entries.len() > INSTANCE_LIMIT {
        bail!("Too many Prism instance entries");
    }
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        // Prism's import staging directory is not a user instance.
        if entry.file_name() == ".tmp" {
            continue;
        }
        let kind = entry.file_type()?;
        if !kind.is_dir() && !kind.is_symlink() {
            continue;
        }
        let id = match entry.file_name().into_string() {
            Ok(id) => id,
            Err(name) => {
                result.issues.push(DiscoveryIssue {
                    instance_id: name.to_string_lossy().into_owned(),
                    detail: "Non-UTF-8 instance folder cannot be assigned a lossless game identity"
                        .into(),
                });
                continue;
            }
        };
        match read_instance(&entry.path(), &id) {
            Ok(instance) => result.instances.push(instance),
            Err(error) => result.issues.push(DiscoveryIssue {
                instance_id: id,
                detail: format!("{error:#}"),
            }),
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::symlink;
    use tempfile::TempDir;

    fn fixture(root: &Path, id: &str, loader: Option<&str>, game_dir: Option<&str>) -> PathBuf {
        let directory = root.join(id);
        fs::create_dir_all(&directory).unwrap();
        let mut components = vec![
            json!({"uid":"org.lwjgl3","version":"3.3.3"}),
            json!({"uid":"net.minecraft","version":"1.21.1"}),
        ];
        if let Some(uid) = loader {
            components.push(json!({"uid":uid,"version":"0.16.0"}));
        }
        fs::write(
            directory.join("mmc-pack.json"),
            serde_json::to_vec(&json!({"formatVersion":1,"components":components})).unwrap(),
        )
        .unwrap();
        fs::write(directory.join("instance.cfg"), "[General]\nname=Same name\nuuid=3132cf8ef4f74e00ad70ff651a7e7b58\nInstanceType=OneSix\nOverrideJavaLocation=false\nJavaPath=/stale-java-must-not-be-used\n[Other]\nname=Must not replace display name\n").unwrap();
        if let Some(game_dir) = game_dir {
            fs::create_dir(directory.join(game_dir)).unwrap();
        }
        directory
    }
    fn snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        walkdir::WalkDir::new(root)
            .into_iter()
            .map(|entry| entry.unwrap())
            .filter(|entry| entry.file_type().is_file())
            .map(|entry| {
                (
                    entry.path().strip_prefix(root).unwrap().to_path_buf(),
                    fs::read(entry.path()).unwrap(),
                )
            })
            .collect()
    }

    #[test]
    fn recognizes_vanilla_four_loaders_and_legacy_paths_without_changing_any_bytes() {
        let temp = TempDir::new().unwrap();
        fixture(temp.path(), "Vanilla", None, Some("minecraft"));
        for (id, uid) in [
            ("Fabric", "net.fabricmc.fabric-loader"),
            ("Forge", "net.minecraftforge"),
            ("NeoForge", "net.neoforged"),
            ("Quilt", "org.quiltmc.quilt-loader"),
        ] {
            fixture(
                temp.path(),
                id,
                Some(uid),
                Some(if id == "Forge" {
                    ".minecraft"
                } else {
                    "minecraft"
                }),
            );
        }
        fs::write(
            temp.path().join("Vanilla/minecraft/options.txt"),
            b"launcher-owned",
        )
        .unwrap();
        fs::create_dir(temp.path().join(".tmp")).unwrap();
        fs::write(
            temp.path().join(".tmp/mmc-pack.json"),
            b"in-progress import",
        )
        .unwrap();
        let before = snapshot(temp.path());
        let discovered = discover(temp.path()).unwrap();
        assert!(discovered.issues.is_empty());
        assert_eq!(discovered.instances.len(), 5);
        let kinds = discovered
            .instances
            .iter()
            .map(|instance| {
                (
                    instance.instance_id.as_str(),
                    instance.loader.as_ref().map(|loader| loader.kind),
                )
            })
            .collect::<BTreeMap<_, _>>();
        assert_eq!(kinds["Vanilla"], None);
        assert_eq!(kinds["Fabric"], Some(Loader::Fabric));
        assert_eq!(kinds["Forge"], Some(Loader::Forge));
        assert_eq!(kinds["NeoForge"], Some(Loader::NeoForge));
        assert_eq!(kinds["Quilt"], Some(Loader::Quilt));
        for instance in &discovered.instances {
            assert_eq!(instance.minecraft_version, "1.21.1");
            assert_eq!(instance.name, "Same name");
            assert_eq!(instance.game_id.local_id(), instance.instance_id);
            assert_eq!(
                instance.uuid.as_deref(),
                Some("3132cf8e-f4f7-4e00-ad70-ff651a7e7b58")
            );
            assert!(instance.java_override.is_none());
        }
        assert_eq!(snapshot(temp.path()), before);
    }
    #[test]
    fn automatic_java_is_launcher_owned_but_manual_overrides_are_exposed() {
        let temp = TempDir::new().unwrap();
        let directory = fixture(temp.path(), "Java", None, Some("minecraft"));
        for (settings, manual) in [
            ("OverrideJavaLocation=false\nJavaPath=/cached/java\n", false),
            ("OverrideJavaLocation=true\nJavaPath=/manual/java\n", true),
            (
                "OverrideJavaLocation=true\nJavaPath=/manual/java\nAutomaticJava=false\n",
                true,
            ),
            (
                "OverrideJavaLocation=true\nJavaPath=/managed/java\nAutomaticJava=true\n",
                false,
            ),
        ] {
            let content = format!("[General]\nname=Java\n{settings}");
            fs::write(directory.join("instance.cfg"), &content).unwrap();
            let instance = discover(temp.path()).unwrap().instances.remove(0);
            assert_eq!(instance.java_override.is_some(), manual);
            assert_eq!(
                fs::read_to_string(directory.join("instance.cfg")).unwrap(),
                content
            );
        }
    }

    #[test]
    fn last_played_reads_persisted_prism_history_without_modifying_it() {
        let temp = TempDir::new().unwrap();
        let directory = fixture(temp.path(), "Played", None, Some("minecraft"));
        let cfg = directory.join("instance.cfg");
        assert_eq!(discover(temp.path()).unwrap().instances[0].last_played, 0);
        for (raw, expected) in [
            ("1792535226572", 1_792_535_226),
            ("1792621626000", 1_792_621_626),
            ("0", 0),
            ("-1", 0),
            ("not-a-time", 0),
            ("18446744073709551615", 0),
        ] {
            let content = format!("[General]\nname=Played\nlastLaunchTime={raw}\n");
            fs::write(&cfg, &content).unwrap();
            let instance = discover(temp.path()).unwrap().instances.remove(0);
            assert_eq!(instance.last_played, expected, "timestamp: {raw}");
            assert_eq!(fs::read_to_string(&cfg).unwrap(), content);
            // Frozen plans from before history was exposed remain readable.
            let mut old = serde_json::to_value(&instance).unwrap();
            old.as_object_mut().unwrap().remove("last_played");
            assert_eq!(
                serde_json::from_value::<PrismInstance>(old)
                    .unwrap()
                    .last_played,
                0
            );
        }
    }

    #[test]
    fn missing_root_or_unlaunched_instance_is_not_created() {
        let temp = TempDir::new().unwrap();
        let missing = temp.path().join("missing");
        assert!(discover(&missing).unwrap().instances.is_empty());
        assert!(!missing.exists());
        fixture(temp.path(), "Unlaunched", None, None);
        let result = discover(temp.path()).unwrap();
        assert!(result.instances[0].game_directory.is_none());
        assert!(!result.instances[0].warnings.is_empty());
        assert!(!temp.path().join("Unlaunched/minecraft").exists());
        assert!(discover(Path::new("relative")).is_err());
    }
    #[test]
    fn cached_versions_and_custom_components_are_explicit_review_not_silent_compatibility() {
        let temp = TempDir::new().unwrap();
        let directory = fixture(temp.path(), "custom", None, Some("minecraft"));
        fs::write(
            directory.join("mmc-pack.json"),
            serde_json::to_vec(&json!({"formatVersion":1,"components":[
                {"uid":"net.minecraft","cachedVersion":"26.3-snapshot-1"},
                {"uid":"custom.loader","version":"1"},
                {"uid":"net.fabricmc.fabric-loader","version":"1","disabled":true}
            ]}))
            .unwrap(),
        )
        .unwrap();
        let found = discover(temp.path()).unwrap().instances.remove(0);
        assert_eq!(found.minecraft_version, "26.3-snapshot-1");
        assert!(found.loader.is_none());
        assert_eq!(found.warnings.len(), 2);
    }
    #[test]
    fn one_broken_instance_does_not_hide_valid_instances_and_symlinks_are_not_followed() {
        let temp = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        fixture(temp.path(), "valid", None, Some("minecraft"));
        let bad = fixture(temp.path(), "broken", None, None);
        fs::write(bad.join("mmc-pack.json"), b"{invalid").unwrap();
        fixture(outside.path(), "external", None, Some("minecraft"));
        symlink(
            outside.path().join("external"),
            temp.path().join("linked-instance"),
        )
        .unwrap();
        let linked_metadata = fixture(temp.path(), "linked-metadata", None, None);
        fs::remove_file(linked_metadata.join("instance.cfg")).unwrap();
        symlink(
            outside.path().join("external/instance.cfg"),
            linked_metadata.join("instance.cfg"),
        )
        .unwrap();
        let linked_game = fixture(temp.path(), "linked-game", None, None);
        symlink(
            outside.path().join("external/minecraft"),
            linked_game.join("minecraft"),
        )
        .unwrap();
        let result = discover(temp.path()).unwrap();
        assert_eq!(result.instances.len(), 1);
        assert_eq!(result.instances[0].instance_id, "valid");
        assert_eq!(result.issues.len(), 4);
    }
    #[test]
    fn duplicate_components_competing_loaders_and_ambiguous_game_roots_require_review() {
        let temp = TempDir::new().unwrap();
        let duplicate = fixture(temp.path(), "duplicate", None, None);
        fs::write(duplicate.join("mmc-pack.json"), br#"{"formatVersion":1,"components":[{"uid":"net.minecraft","version":"1"},{"uid":"net.minecraft","version":"2"}]}"#).unwrap();
        let competing = fixture(temp.path(), "competing", None, None);
        fs::write(competing.join("mmc-pack.json"), br#"{"formatVersion":1,"components":[{"uid":"net.minecraft","version":"1"},{"uid":"net.minecraftforge","version":"1"},{"uid":"net.neoforged","version":"2"}]}"#).unwrap();
        let ambiguous = fixture(temp.path(), "ambiguous", None, Some("minecraft"));
        fs::create_dir(ambiguous.join(".minecraft")).unwrap();
        let result = discover(temp.path()).unwrap();
        assert!(result.instances.is_empty());
        assert_eq!(result.issues.len(), 3);
    }
    #[test]
    fn oversized_files_future_formats_duplicate_settings_and_special_files_fail_closed() {
        let temp = TempDir::new().unwrap();
        let huge = fixture(temp.path(), "huge", None, None);
        fs::write(
            huge.join("mmc-pack.json"),
            vec![b' '; METADATA_LIMIT as usize + 1],
        )
        .unwrap();
        let future = fixture(temp.path(), "future", None, None);
        fs::write(
            future.join("mmc-pack.json"),
            br#"{"formatVersion":2,"components":[]}"#,
        )
        .unwrap();
        let repeated = fixture(temp.path(), "repeated", None, None);
        fs::write(repeated.join("instance.cfg"), "[General]\nname=a\nname=b\n").unwrap();
        let fifo = fixture(temp.path(), "fifo", None, None);
        fs::remove_file(fifo.join("instance.cfg")).unwrap();
        let fifo_path =
            std::ffi::CString::new(fifo.join("instance.cfg").as_os_str().as_encoded_bytes())
                .unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo_path.as_ptr(), 0o600) }, 0);
        let result = discover(temp.path()).unwrap();
        assert!(result.instances.is_empty());
        assert_eq!(result.issues.len(), 4);
    }
}
