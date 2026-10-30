//! Frozen REDmod build identities, invocation and validated artifact publication.
use crate::{baseline::hash_file, projection::ProjectionGeneration};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub fn tool_path(game_root: &Path) -> Result<Option<PathBuf>> {
    let mut path = game_root.canonicalize()?;
    for part in ["tools", "redmod", "bin", "redMod.exe"] {
        path.push(part);
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                bail!("REDmod tool path traverses a symlink: {}", path.display())
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        }
    }
    if !path.is_file() {
        bail!("REDmod executable is not a regular file");
    }
    Ok(Some(path))
}

/// Imported REDmods must not be presented as deployed by a regular projection.
pub fn require_deployment_support<'a>(
    root: &Path,
    paths: impl IntoIterator<Item = &'a str>,
) -> Result<()> {
    if !paths.into_iter().any(|path| path.starts_with("mods/")) {
        return Ok(());
    }
    if tool_path(root)?.is_none() {
        bail!(
            "Enabled REDmod inputs require the free Cyberpunk REDmod DLC. Install it in Steam; LGMod's two-phase deployment support is not yet available. Disable these REDmod inputs to continue with the working framework loadout."
        );
    }
    Ok(())
}

pub fn order(generation: &ProjectionGeneration) -> Result<Vec<String>> {
    let mut folders = std::collections::BTreeSet::new();
    for entry in &generation.entries {
        if let Some(rest) = entry.destination.strip_prefix("mods/") {
            if rest == "mods.json" {
                continue;
            }
            let (folder, _) = rest
                .split_once('/')
                .context("REDmod input is outside a mod folder")?;
            if folder.is_empty()
                || folder.trim() != folder
                || folder == "."
                || folder == ".."
                || !folder
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_-. ".contains(&byte))
            {
                bail!("unsupported REDmod folder name: {folder}");
            }
            folders.insert(folder.to_owned());
        }
    }
    for folder in &folders {
        let manifest = generation
            .entries
            .iter()
            .find(|entry| entry.destination == format!("mods/{folder}/info.json"))
            .context("REDmod folder is missing info.json")?;
        if manifest.size > 1024 * 1024 {
            bail!("REDmod info.json exceeds the metadata limit");
        }
        let metadata: serde_json::Value =
            serde_json::from_reader(fs::File::open(&manifest.source)?)?;
        if !metadata.is_object() {
            bail!("REDmod info.json must be an object");
        }
    }
    if !generation.redmod_order.is_empty() {
        let selected = generation
            .redmod_order
            .iter()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>();
        if selected != folders || selected.len() != generation.redmod_order.len() {
            bail!("REDmod load order must list each selected mod folder exactly once");
        }
        return Ok(generation.redmod_order.clone());
    }
    Ok(folders.into_iter().collect())
}

/// Hashes only runtime identities, never retains raw environment/launch secrets.
pub fn runtime_identity(command: &[std::ffi::OsString]) -> Result<String> {
    let index = game_index(command)?;
    let mut hash = Sha256::new();
    for argument in &command[..index] {
        hash.update(argument.as_encoded_bytes());
        hash.update([0]);
        let path = Path::new(argument);
        if path.is_file() {
            hash.update(hash_file(path)?.as_bytes());
        }
    }
    for name in [
        "STEAM_COMPAT_DATA_PATH",
        "STEAM_COMPAT_CLIENT_INSTALL_PATH",
        "WINEDLLOVERRIDES",
        "STEAM_COMPAT_CONFIG",
        "PROTON_NO_ESYNC",
        "PROTON_NO_FSYNC",
        "PROTON_USE_WINED3D",
    ] {
        hash.update(name.as_bytes());
        if let Some(value) = std::env::var_os(name) {
            hash.update(value.as_encoded_bytes());
            if name == "STEAM_COMPAT_DATA_PATH" {
                let config = Path::new(&value).join("config_info");
                if config.is_file() {
                    hash.update(hash_file(&config)?.as_bytes());
                }
                for dll in ["msvcp140.dll", "vcruntime140.dll"] {
                    for directory in ["system32", "syswow64"] {
                        let path = Path::new(&value)
                            .join("pfx/drive_c/windows")
                            .join(directory)
                            .join(dll);
                        if path.is_file() {
                            hash.update(hash_file(&path)?.as_bytes());
                        }
                    }
                }
            }
        }
        hash.update([0]);
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn game_index(command: &[std::ffi::OsString]) -> Result<usize> {
    command.iter().position(|arg| arg.to_string_lossy().replace('\\', "/").rsplit('/').next()
        .is_some_and(|name| name.eq_ignore_ascii_case("Cyberpunk2077.exe") || name.eq_ignore_ascii_case("REDprelauncher.exe")))
        .context("Steam command does not expose a supported Cyberpunk/REDprelauncher executable; REDmod deployment cannot safely replace it")
}

pub fn gameplay_command(
    command: &[std::ffi::OsString],
    root: &Path,
) -> Result<Vec<std::ffi::OsString>> {
    let index = game_index(command)?;
    let game = root.join("bin/x64/Cyberpunk2077.exe");
    if !game.is_file() {
        bail!("Cyberpunk executable is missing after deployment");
    }
    let mut result = command[..index].to_vec();
    result.push(game.into_os_string());
    result.extend(
        command[index + 1..]
            .iter()
            .filter(|arg| *arg != "--launcher-skip")
            .cloned(),
    );
    if !result.iter().any(|arg| arg == "-modded") {
        result.push("-modded".into());
    }
    Ok(result)
}

pub fn deploy_command(
    command: &[std::ffi::OsString],
    tool: &Path,
    root: &Path,
    order: &[String],
) -> Result<Vec<std::ffi::OsString>> {
    let mut result = command[..game_index(command)?].to_vec();
    result.push(tool.as_os_str().into());
    result.push("deploy".into());
    result.push("-root".into());
    result.push(
        format!(
            "Z:{}",
            root.to_str()
                .context("game path is not UTF-8")?
                .replace('/', "\\")
        )
        .into(),
    );
    result.push("-force".into());
    // REDmod otherwise looks for ../metadata.json relative to cwd, which is
    // intentionally the projected root rather than the tool's bin directory.
    let schema = tool
        .parent()
        .and_then(Path::parent)
        .context("REDmod tool directory missing")?
        .join("metadata.json");
    result.push("-rttiSchemaPath".into());
    result.push(
        format!(
            "Z:{}",
            schema
                .to_str()
                .context("REDmod schema path is not UTF-8")?
                .replace('/', "\\")
        )
        .into(),
    );
    for name in order {
        result.push("-mod".into());
        result.push(name.into());
    }
    Ok(result)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BuildIdentity {
    pub recipe: u32,
    pub game_build: String,
    pub baseline: String,
    pub tool_hash: String,
    pub tool_data_hash: String,
    pub runtime_identity: String,
    pub order: Vec<String>,
    pub inputs: Vec<(String, String)>,
}
impl BuildIdentity {
    pub fn capture(generation: &ProjectionGeneration, runtime: &str) -> Result<Self> {
        if runtime.len() != 64 || !runtime.bytes().all(|b| b.is_ascii_hexdigit()) {
            bail!("invalid runtime identity");
        }
        let tool = tool_path(&generation.base_root)?.context("REDmod tool is missing")?;
        let data = generation.base_root.join("tools/redmod");
        let mut hashes = Vec::new();
        for entry in walkdir::WalkDir::new(&data).follow_links(false) {
            let entry = entry?;
            if entry.file_type().is_symlink() {
                bail!("REDmod tool data traverses a symlink");
            }
            if entry.file_type().is_file() {
                hashes.push((
                    entry
                        .path()
                        .strip_prefix(&data)?
                        .to_string_lossy()
                        .into_owned(),
                    hash_file(entry.path())?,
                ));
            }
        }
        hashes.sort();
        Ok(Self {
            recipe: 4,
            game_build: generation.game_build_id.clone(),
            baseline: generation.baseline_identity_sha256.clone(),
            tool_hash: hash_file(&tool)?,
            tool_data_hash: format!("{:x}", Sha256::digest(serde_json::to_vec(&hashes)?)),
            runtime_identity: runtime.into(),
            order: order(generation)?,
            inputs: generation
                .entries
                .iter()
                .filter(|e| !e.source.components().any(|c| c.as_os_str() == "_redmod"))
                .map(|e| (e.destination.clone(), e.content_sha256.clone()))
                .collect(),
        })
    }
    pub fn key(&self) -> Result<String> {
        Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(self)?)))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    pub path: PathBuf,
    pub sha256: String,
    pub size: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactSet {
    pub identity: BuildIdentity,
    pub files: Vec<Artifact>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildSession {
    pub phase: String,
    pub input_generation: String,
    pub identity: Option<BuildIdentity>,
    #[serde(default)]
    pub cache_reused: bool,
    #[serde(default)]
    pub deployment_only: bool,
}
pub fn artifact_path(path: &Path) -> bool {
    path.components()
        .all(|part| matches!(part, std::path::Component::Normal(_)))
        && (path == Path::new("mods/mods.json")
            || path != Path::new("r6/cache/modded") && path.starts_with("r6/cache/modded"))
        && !matches!(
            path.extension()
                .and_then(|x| x.to_str())
                .unwrap_or("")
                .to_ascii_lowercase()
                .as_str(),
            "exe" | "dll" | "asi" | "lua" | "reds"
        )
}

/// Steam's loader emits these warnings before the Windows tool runs. Ignore
/// only its known, explicitly ignored overlay ELF mismatch, not arbitrary
/// error lines or REDmod's own diagnostics.
pub fn deployment_error(text: &str, runtime_log: bool) -> Option<&str> {
    text.lines().find(|line| {
        let lower = line.to_ascii_lowercase();
        let overlay_warning = runtime_log
            && lower.starts_with("error: ld.so: object '")
            && lower.contains("/gameoverlayrenderer.so'")
            && lower.contains("cannot be preloaded (wrong elf class: elfclass")
            && lower.ends_with("): ignored.");
        !overlay_warning
            && (lower.contains("error:")
                || lower.contains("[error]")
                || lower.contains("[fatal]")
                || !runtime_log
                    && (lower.contains("no root specified")
                        || lower.contains("invalid root path found")
                        || lower.contains("no mods found")))
    })
}

pub fn check_deployment_log(path: &Path, runtime_log: bool) -> Result<()> {
    use std::io::Read;
    let metadata = match path.symlink_metadata() {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    if !metadata.is_file()
        || metadata.file_type().is_symlink()
        || metadata.len() > 1024 * 1024 + 128
    {
        bail!(
            "invalid or oversized REDmod diagnostic log: {}",
            path.display()
        );
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(1024 * 1024 + 129)
        .read_to_end(&mut bytes)?;
    if bytes.len() > 1024 * 1024 + 128 {
        bail!("REDmod diagnostic log grew beyond its limit");
    }
    let text = String::from_utf8_lossy(&bytes);
    if deployment_error(&text, runtime_log).is_some() {
        bail!(
            "REDmod reported an error in {}; inspect retained deployment logs",
            path.file_name().unwrap_or_default().to_string_lossy()
        );
    }
    Ok(())
}
/// Short summary of redscript compile errors from a build's output, so a
/// failed deployment names the offending scripts instead of only "failed".
pub fn redscript_errors(output: &Path) -> Option<String> {
    use std::io::Read;
    let path = output.join("r6/logs/redscript_rCURRENT.log");
    let metadata = path.symlink_metadata().ok()?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(&path)
        .ok()?
        .take(4 * 1024 * 1024)
        .read_to_end(&mut bytes)
        .ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let lines = text.lines().collect::<Vec<_>>();
    let mut errors = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if !line.starts_with("[ERROR") {
            continue;
        }
        let Some((_, location)) = line.split_once(" At ") else {
            let message = line
                .rsplit_once("] ")
                .map_or(*line, |(_, rest)| rest)
                .trim();
            errors.push(message.to_string());
            continue;
        };
        let location = location.trim().trim_end_matches(':').replace('\\', "/");
        let location = location
            .split_once("r6/scripts/")
            .map_or(location.as_str(), |(_, rest)| rest);
        // Drop the column; file and line are what a user can act on.
        let location = match location.rsplit_once(':') {
            Some((head, column))
                if column.bytes().all(|b| b.is_ascii_digit()) && head.contains(':') =>
            {
                head
            }
            _ => location,
        };
        let message = lines
            .get(index + 3)
            .map(|line| line.trim())
            .filter(|line| !line.is_empty() && !line.starts_with('['))
            .unwrap_or("compile error");
        errors.push(format!("{location} — {message}"));
    }
    if errors.is_empty() {
        return None;
    }
    let total = errors.len();
    let mut summary = errors.into_iter().take(5).collect::<Vec<_>>().join("; ");
    if total > 5 {
        summary.push_str(&format!("; and {} more", total - 5));
    }
    Some(format!("Script errors: {summary}"))
}
pub fn retain_tool_log(path: &Path, token: &str) -> Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = fs::File::open(path)?;
    let size = file.metadata()?.len();
    let mut bytes = Vec::new();
    (&mut file).take(512 * 1024).read_to_end(&mut bytes)?;
    if size > 512 * 1024 {
        bytes.extend_from_slice(b"\n[... bounded REDmod log ...]\n");
        file.seek(SeekFrom::Start(size.saturating_sub(512 * 1024)))?;
        file.take(512 * 1024).read_to_end(&mut bytes)?;
    }
    fs::write(
        path,
        crate::session_report::redact_text(&String::from_utf8_lossy(&bytes), token),
    )?;
    Ok(())
}

pub fn validate_artifacts(directory: &Path, identity: &BuildIdentity) -> Result<ArtifactSet> {
    if directory
        .parent()
        .context("cache has no parent")?
        .symlink_metadata()?
        .file_type()
        .is_symlink()
    {
        bail!("REDmod cache parent is a symlink");
    }
    if directory.symlink_metadata()?.file_type().is_symlink() {
        bail!("REDmod cache directory is a symlink");
    }
    let manifest = directory.join("artifacts.json");
    let metadata = manifest.symlink_metadata()?;
    if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() > 16 * 1024 * 1024
    {
        bail!("invalid REDmod artifact manifest");
    }
    let set: ArtifactSet = serde_json::from_reader(fs::File::open(manifest)?)?;
    if &set.identity != identity || set.files.is_empty() {
        bail!("REDmod artifact identity/completeness mismatch");
    }
    if set.files.len() > 20_000 {
        bail!("too many REDmod artifacts");
    }
    let mut paths = std::collections::BTreeSet::new();
    let mut total = 0u64;
    for file in &set.files {
        total = total
            .checked_add(file.size)
            .context("artifact size overflow")?;
        if file.size > 2 * 1024 * 1024 * 1024
            || total > 8 * 1024 * 1024 * 1024
            || !paths.insert(file.path.to_string_lossy().to_ascii_lowercase())
        {
            bail!("REDmod artifact bounds/path collision");
        }
        if !artifact_path(&file.path) {
            bail!("invalid REDmod artifact path");
        }
        let mut path = directory.to_path_buf();
        for component in file.path.components() {
            path.push(component);
            if path.symlink_metadata()?.file_type().is_symlink() {
                bail!("REDmod artifact traverses a symlink");
            }
        }
        if !path.is_file()
            || path.metadata()?.len() != file.size
            || hash_file(&path)? != file.sha256
        {
            bail!("REDmod artifact changed");
        }
    }
    validate_completeness(directory, &set)?;
    Ok(set)
}

fn validate_completeness(directory: &Path, set: &ArtifactSet) -> Result<()> {
    let metadata = set
        .files
        .iter()
        .find(|f| {
            f.path.file_name().is_some_and(|name| name == "mods.json")
                && f.size > 0
                && f.size <= 1024 * 1024
        })
        .context("REDmod did not produce bounded deployment metadata")?;
    let value: serde_json::Value =
        serde_json::from_reader(fs::File::open(directory.join(&metadata.path))?)?;
    if !value.is_object() && !value.is_array() {
        bail!("invalid REDmod deployment metadata");
    }
    let text = serde_json::to_string(&value)?;
    if !set
        .identity
        .order
        .iter()
        .all(|name| text.contains(&serde_json::to_string(name).unwrap()))
    {
        bail!("REDmod metadata does not identify the selected mods");
    }
    for (input, output) in [("scripts", "final.redscripts"), ("tweaks", "tweakdb.bin")] {
        if set
            .identity
            .inputs
            .iter()
            .any(|(path, _)| path.starts_with("mods/") && path.contains(&format!("/{input}/")))
            && !set
                .files
                .iter()
                .any(|f| f.path == Path::new("r6/cache/modded").join(output) && f.size > 0)
        {
            bail!("REDmod output is incomplete: missing {output}");
        }
    }
    Ok(())
}

pub fn publish_artifacts(
    output: &Path,
    store: &Path,
    identity: &BuildIdentity,
    generation: &ProjectionGeneration,
) -> Result<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let parent = store.join("_redmod");
    match parent.symlink_metadata() {
        Ok(metadata) if !metadata.is_dir() || metadata.file_type().is_symlink() => {
            bail!("invalid REDmod store directory")
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => fs::create_dir(&parent)?,
        Err(error) => return Err(error.into()),
    }
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o700))?;
    let target = parent.join(identity.key()?);
    if target.exists() {
        validate_artifacts(&target, identity)?;
        return Ok(target);
    }
    let staging = parent.join(format!(".build-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&staging)?;
    fs::set_permissions(&staging, fs::Permissions::from_mode(0o700))?;
    let mut files = Vec::new();
    let mut total = 0u64;
    for entry in walkdir::WalkDir::new(output)
        .follow_links(false)
        .min_depth(1)
    {
        let entry = entry?;
        if entry.file_type().is_dir() {
            continue;
        }
        let relative = entry.path().strip_prefix(output)?;
        if relative == Path::new("REDmodLog.txt") {
            check_deployment_log(entry.path(), false)?;
            // Retain diagnostics in the session, never in the immutable cache
            // or projected gameplay artifacts.
            continue;
        }
        if relative.starts_with("r6/logs") {
            // Compiler logs are session diagnostics, never cached artifacts.
            continue;
        }
        if relative.starts_with(".lgm-whiteouts") && entry.file_type().is_file() {
            if entry.metadata()?.len() > 4096 {
                bail!("oversized REDmod deletion record");
            }
            let deleted = PathBuf::from(fs::read_to_string(entry.path())?);
            if deleted != Path::new("r6/cache/modded") && !artifact_path(&deleted) {
                bail!("undeclared REDmod deletion");
            }
            // The final worker masks the old compiled tree and exposes only
            // the complete remaining artifacts, never these bookkeeping files.
            continue;
        }
        if !entry.file_type().is_file() || !artifact_path(relative) {
            bail!("undeclared REDmod output: {}", relative.display());
        }
        let size = entry.metadata()?.len();
        total = total.checked_add(size).context("artifact size overflow")?;
        if size > 2 * 1024 * 1024 * 1024 || total > 8 * 1024 * 1024 * 1024 || files.len() >= 20_000
        {
            bail!("REDmod output exceeds limits");
        }
        let destination = staging.join(relative);
        fs::create_dir_all(destination.parent().unwrap())?;
        fs::copy(entry.path(), &destination)?;
        fs::set_permissions(&destination, fs::Permissions::from_mode(0o444))?;
        fs::File::open(&destination)?.sync_all()?;
        files.push(Artifact {
            path: relative.into(),
            sha256: hash_file(&destination)?,
            size,
        });
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    if !files
        .iter()
        .any(|f| f.path.file_name().is_some_and(|name| name == "mods.json") && f.size > 0)
    {
        bail!("REDmod did not produce deployment metadata");
    }
    for (input, output_name) in [("scripts", "final.redscripts"), ("tweaks", "tweakdb.bin")] {
        if generation.entries.iter().any(|e| {
            e.destination.starts_with("mods/") && e.destination.contains(&format!("/{input}/"))
        }) && !files
            .iter()
            .any(|f| f.path == Path::new("r6/cache/modded").join(output_name) && f.size > 0)
        {
            bail!("REDmod output is incomplete: missing {output_name}");
        }
    }
    for metadata in files
        .iter()
        .filter(|f| f.path.file_name().is_some_and(|name| name == "mods.json"))
    {
        let value: serde_json::Value =
            serde_json::from_reader(fs::File::open(staging.join(&metadata.path))?)?;
        if !value.is_object() && !value.is_array() {
            bail!("invalid REDmod deployment metadata");
        }
    }
    let set = ArtifactSet {
        identity: identity.clone(),
        files,
    };
    validate_completeness(&staging, &set)?;
    crate::session_report::write_atomic(&staging.join("artifacts.json"), &set)?;
    fs::rename(&staging, &target)?;
    fs::File::open(&parent)?.sync_all()?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> (tempfile::TempDir, ProjectionGeneration) {
        let temp = tempfile::TempDir::new().unwrap();
        let tool = temp.path().join("tools/redmod/bin/redMod.exe");
        fs::create_dir_all(tool.parent().unwrap()).unwrap();
        fs::write(tool, b"fixture tool").unwrap();
        let input = temp.path().join("info.json");
        fs::write(&input, br#"{"name":"fixture","version":"1"}"#).unwrap();
        let generation = ProjectionGeneration {
            redmod_order: Vec::new(),
            version: 1,
            id: "fixture".into(),
            game_app_id: "1091500".into(),
            game_build_id: "42".into(),
            base_root: temp.path().into(),
            baseline_id: "base".into(),
            baseline_identity_sha256: "a".repeat(64),
            entries: vec![crate::projection::ProjectionGenerationEntry {
                destination: "mods/fixture/info.json".into(),
                source: input.clone(),
                mod_id: "owner".into(),
                mod_name: "fixture".into(),
                content_sha256: hash_file(&input).unwrap(),
                size: input.metadata().unwrap().len(),
            }],
        };
        (temp, generation)
    }
    #[test]
    fn command_replaces_only_the_game_and_preserves_runtime_without_shell_interpolation() {
        let command = [
            "/runtime/entry",
            "--verb=waitforexitandrun",
            "--",
            "/proton/proton",
            "waitforexitandrun",
            "/game/Cyberpunk2077.exe",
            "--launcher-skip",
        ]
        .map(std::ffi::OsString::from);
        let deploy = deploy_command(
            &command,
            Path::new("/game/tools/redmod/bin/redMod.exe"),
            Path::new("/game with spaces"),
            &["mod one".into(), "mod-two".into()],
        )
        .unwrap();
        assert_eq!(&deploy[..5], &command[..5]);
        assert!(
            deploy
                .windows(2)
                .any(|args| args == ["-root", "Z:\\game with spaces"])
        );
        assert!(deploy.windows(2).any(|args| args == ["-mod", "mod one"]));
        assert!(
            deploy
                .windows(2)
                .any(|args| args == ["-rttiSchemaPath", "Z:\\game\\tools\\redmod\\metadata.json"])
        );
        assert!(!deploy.iter().any(|arg| arg == "--launcher-skip"));
        assert!(
            deploy_command(
                &["/game/unknown-launcher.exe".into()],
                Path::new("/tool"),
                Path::new("/game"),
                &[]
            )
            .is_err()
        );
    }
    #[test]
    fn explicit_order_is_frozen_validated_and_invalidates_the_build() {
        let (_temp, mut generation) = fixture();
        generation
            .entries
            .push(crate::projection::ProjectionGenerationEntry {
                destination: "mods/second/info.json".into(),
                ..generation.entries[0].clone()
            });
        let default = BuildIdentity::capture(&generation, &"1".repeat(64)).unwrap();
        generation.redmod_order = vec!["second".into(), "fixture".into()];
        assert_eq!(order(&generation).unwrap(), generation.redmod_order);
        assert_ne!(
            default.key().unwrap(),
            BuildIdentity::capture(&generation, &"1".repeat(64))
                .unwrap()
                .key()
                .unwrap()
        );
        generation.redmod_order = vec!["fixture".into(), "fixture".into()];
        assert!(order(&generation).is_err());
        generation.redmod_order = vec!["unknown".into()];
        assert!(order(&generation).is_err());
    }
    #[test]
    fn recorded_steam_prelauncher_is_supported_without_redeploying_in_the_launcher() {
        let temp = tempfile::TempDir::new().unwrap();
        fs::create_dir_all(temp.path().join("bin/x64")).unwrap();
        fs::write(temp.path().join("bin/x64/Cyberpunk2077.exe"), b"fixture").unwrap();
        let launcher = [
            "/proton/proton",
            "waitforexitandrun",
            "/game/REDprelauncher.exe",
            "--launcher-skip",
            "--user-argument",
        ]
        .map(std::ffi::OsString::from);
        assert!(
            deploy_command(
                &launcher,
                Path::new("/tool/redmod/bin/redMod.exe"),
                temp.path(),
                &["fixture".into()]
            )
            .is_ok()
        );
        let gameplay = gameplay_command(&launcher, temp.path()).unwrap();
        assert_eq!(&gameplay[..2], &launcher[..2]);
        assert_eq!(gameplay[2], temp.path().join("bin/x64/Cyberpunk2077.exe"));
        assert!(gameplay.iter().any(|arg| arg == "--user-argument"));
        assert!(gameplay.iter().any(|arg| arg == "-modded"));
        assert!(!gameplay.iter().any(|arg| arg == "--launcher-skip"));
    }
    #[test]
    fn redscript_errors_name_the_failing_scripts() {
        let temp = tempfile::tempdir().unwrap();
        assert!(redscript_errors(temp.path()).is_none());
        fs::create_dir_all(temp.path().join("r6/logs")).unwrap();
        fs::write(
            temp.path().join("r6/logs/redscript_rCURRENT.log"),
            "[INFO - Tue] Compiling\n\
[ERROR - Tue, 28 Oct 2026] [UNRESOLVED_METHOD] At Z:\\game\\r6\\scripts\\Dealer\\Core.reds:12:5:\n\
    VehicleSystem.EnablePlayerVehicleID(id);\n\
                  ^^^^^^^^^^^^^^^^^^^^^\n\
method EnablePlayerVehicleID not found on VehicleSystem\n\
[ERROR - Tue, 28 Oct 2026] Compilation failed\n",
        )
        .unwrap();
        assert_eq!(
            redscript_errors(temp.path()).unwrap(),
            "Script errors: Dealer/Core.reds:12 — method EnablePlayerVehicleID not found on VehicleSystem; Compilation failed"
        );
    }
    #[test]
    fn artifacts_are_atomic_identity_bound_complete_and_tamper_checked() {
        let (temp, generation) = fixture();
        let identity = BuildIdentity::capture(&generation, &"1".repeat(64)).unwrap();
        let output = temp.path().join("output");
        fs::create_dir_all(output.join("r6/cache/modded")).unwrap();
        fs::write(output.join("REDmodLog.txt"), b"Deployment successful\n").unwrap();
        fs::create_dir_all(output.join("r6/logs")).unwrap();
        fs::write(output.join("r6/logs/redscript_rCURRENT.log"), b"ok\n").unwrap();
        fs::write(
            output.join("r6/cache/modded/mods.json"),
            br#"{"mods":["fixture"]}"#,
        )
        .unwrap();
        fs::create_dir(output.join(".lgm-whiteouts")).unwrap();
        fs::write(
            output.join(".lgm-whiteouts/deleted"),
            b"r6/cache/modded/deleted.bin",
        )
        .unwrap();
        let store = temp.path().join("store");
        fs::create_dir(&store).unwrap();
        let target = publish_artifacts(&output, &store, &identity, &generation).unwrap();
        assert!(!target.join("REDmodLog.txt").exists());
        assert!(!target.join("r6/logs").exists());
        assert_eq!(
            validate_artifacts(&target, &identity).unwrap().files.len(),
            1
        );
        let other_runtime = BuildIdentity::capture(&generation, &"2".repeat(64)).unwrap();
        assert_ne!(identity.key().unwrap(), other_runtime.key().unwrap());
        assert!(validate_artifacts(&target, &other_runtime).is_err());
        let mut scripted = generation.clone();
        scripted
            .entries
            .push(crate::projection::ProjectionGenerationEntry {
                destination: "mods/fixture/scripts/main.script".into(),
                ..generation.entries[0].clone()
            });
        let scripted_identity = BuildIdentity::capture(&scripted, &"1".repeat(64)).unwrap();
        assert!(publish_artifacts(&output, &store, &scripted_identity, &scripted).is_err());
        assert!(
            !store
                .join("_redmod")
                .join(scripted_identity.key().unwrap())
                .exists()
        );
        fs::write(
            output.join("r6/cache/modded/final.redscripts"),
            b"fixture compiled script",
        )
        .unwrap();
        publish_artifacts(&output, &store, &scripted_identity, &scripted).unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            target.join("r6/cache/modded/mods.json"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        fs::write(target.join("r6/cache/modded/mods.json"), b"tampered").unwrap();
        assert!(validate_artifacts(&target, &identity).is_err());
        assert!(!artifact_path(Path::new("../outside")));
        assert!(!artifact_path(Path::new("r6/cache/modded/injected.dll")));
        fs::write(
            temp.path().join("tools/redmod/bin/redMod.exe"),
            b"updated tool",
        )
        .unwrap();
        assert_ne!(
            BuildIdentity::capture(&generation, &"1".repeat(64))
                .unwrap()
                .key()
                .unwrap(),
            identity.key().unwrap()
        );
    }

    #[test]
    fn deployment_errors_ignore_only_known_runtime_overlay_noise() {
        let warning = "ERROR: ld.so: object '/steam/ubuntu12_32/gameoverlayrenderer.so' from LD_PRELOAD cannot be preloaded (wrong ELF class: ELFCLASS32): ignored.";
        assert!(deployment_error(warning, true).is_none());
        assert!(deployment_error(&warning.replace("32", "64"), true).is_none());
        assert!(deployment_error(warning, false).is_some());
        for error in [
            "ERROR: deployment failed",
            "[error] script compilation failed",
            "[fatal] cannot read input",
            "ERROR: ld.so: object '/other/library.so' cannot be preloaded: ignored.",
        ] {
            assert!(deployment_error(error, true).is_some());
            assert!(deployment_error(&format!("{warning}\n{error}"), true).is_some());
        }
        let temp = tempfile::TempDir::new().unwrap();
        let log = temp.path().join("REDmodLog.txt");
        for failure in [
            "No root specified, using default root path.",
            "Invalid root path found: S:\\!",
            "No mods found, no deployment is needed!",
        ] {
            assert!(deployment_error(failure, false).is_some());
        }
        fs::write(&log, b"ERROR: unable to compile scripts\n").unwrap();
        assert!(check_deployment_log(&log, false).is_err());
        fs::write(&log, b"deployment successful\n").unwrap();
        assert!(check_deployment_log(&log, false).is_ok());
        fs::write(&log, vec![b'x'; 1024 * 1024 + 129]).unwrap();
        assert!(check_deployment_log(&log, false).is_err());
    }
    #[test]
    fn missing_tool_is_distinct_from_tool_readiness() {
        let temp = tempfile::TempDir::new().unwrap();
        assert!(tool_path(temp.path()).unwrap().is_none());
        require_deployment_support(temp.path(), ["archive/pc/mod/regular.archive"]).unwrap();
        assert!(
            require_deployment_support(temp.path(), ["mods/example/info.json"])
                .unwrap_err()
                .to_string()
                .contains("DLC")
        );
        let tool = temp.path().join("tools/redmod/bin/redMod.exe");
        fs::create_dir_all(tool.parent().unwrap()).unwrap();
        fs::write(&tool, b"fixture tool, never executed").unwrap();
        assert_eq!(tool_path(temp.path()).unwrap(), Some(tool.clone()));
        require_deployment_support(temp.path(), ["mods/example/info.json"]).unwrap();
        fs::remove_file(&tool).unwrap();
        std::os::unix::fs::symlink("/bin/true", &tool).unwrap();
        assert!(tool_path(temp.path()).is_err());
    }
}
