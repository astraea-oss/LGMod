//! Frozen Minecraft session contract shared by daemon and independent worker.
use crate::{
    baseline::ObservedBaseline, integration::LaunchMode, minecraft_instance::MinecraftInstance,
    minecraft_launch::DirectLaunch,
};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsStr,
    fs,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileProjection {
    pub destination: PathBuf,
    pub source: Option<PathBuf>,
    pub sha256: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RootProjection {
    pub root: PathBuf,
    pub baseline: ObservedBaseline,
    pub files: Vec<FileProjection>,
    /// The folder is missing. The session creates it, only to mount over it,
    /// and removes it again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub create: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Plan {
    pub session_id: String,
    pub token: String,
    pub instance: MinecraftInstance,
    pub metadata_sha256: String,
    pub roots: Vec<RootProjection>,
    pub store_root: PathBuf,
    pub reservation_dir: PathBuf,
    pub session_dir: PathBuf,
    /// Frozen so a restarted daemon or worker never picks another backend.
    #[serde(default = "prism_launch")]
    pub launch_mode: LaunchMode,
    /// Set only for Prism launches.
    #[serde(default)]
    pub prism_executable: Option<PathBuf>,
    /// The Java command of one direct launch. Prepared templates have none: it
    /// is chosen for every session, from settings that may change in between.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct: Option<DirectLaunch>,
}
/// Plans written before direct launches existed always used Prism.
fn prism_launch() -> LaunchMode {
    LaunchMode::Prism
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Process {
    pub pid: u32,
    pub start_ticks: u64,
    pub boot_id: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub id: String,
    pub state: String,
    pub detail: String,
    pub worker: Option<Process>,
    pub launcher: Option<Process>,
    pub game: Option<Process>,
    pub visibility_confirmed: bool,
    #[serde(default)]
    pub launch_requested: bool,
    pub updated_at: u64,
    pub exit_code: Option<i32>,
    /// Set instead of `exit_code` when a signal ended the game.
    #[serde(default)]
    pub exit_signal: Option<i32>,
    /// Reports this session left behind, relative to the game directory.
    #[serde(default)]
    pub crash_reports: Vec<String>,
    pub plan_sha256: String,
    /// LGMod started Java itself and has the game's log. Otherwise another
    /// launcher did.
    #[serde(default)]
    pub direct: bool,
    /// Device and inode of the game's folder when the session began. Later,
    /// something else can be at its path.
    #[serde(default)]
    pub game_folder: Option<(u64, u64)>,
}
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
pub fn process(pid: u32) -> Result<Process> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat"))?;
    let tail = stat.rsplit_once(") ").context("Invalid process stat")?.1;
    Ok(Process {
        pid,
        start_ticks: tail
            .split_whitespace()
            .nth(19)
            .context("Missing process start time")?
            .parse()?,
        boot_id: fs::read_to_string("/proc/sys/kernel/random/boot_id")?
            .trim()
            .into(),
    })
}
pub fn alive(expected: &Process) -> bool {
    if !process(expected.pid).is_ok_and(|p| p == *expected) {
        return false;
    }
    // A zombie leader can still have live threads: wait for every thread.
    let Ok(tasks) = fs::read_dir(format!("/proc/{}/task", expected.pid)) else {
        return true;
    };
    tasks.filter_map(Result::ok).any(|task| {
        fs::read_to_string(task.path().join("stat"))
            .ok()
            .and_then(|s| s.rsplit_once(") ").map(|(_, s)| !s.starts_with(['Z', 'X'])))
            .unwrap_or(true)
    })
}
/// Whether `process`, a folder in /proc, runs Java. Its program can have any
/// name, but always has the virtual machine's library loaded.
pub fn is_java(process: &Path) -> bool {
    // Not as text: other mapped files can have any name.
    named_java(process)
        || fs::read(process.join("maps")).is_ok_and(|maps| {
            let library = b"/libjvm.so";
            maps.windows(library.len()).any(|part| part == library)
        })
}
fn named_java(process: &Path) -> bool {
    fs::read_link(process.join("exe"))
        .is_ok_and(|exe| exe.file_name().is_some_and(|n| n == "java" || n == "javaw"))
}
/// Every Java process of this user that plays in this folder.
pub fn java_processes(game_directory: &Path) -> Result<Vec<Process>> {
    let target = game_directory.canonicalize()?;
    let mut result = Vec::new();
    for entry in fs::read_dir("/proc")?.filter_map(Result::ok) {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.uid() != unsafe { libc::geteuid() } {
            continue;
        }
        let path = entry.path();
        let named = named_java(&path);
        let command = match fs::read(path.join("cmdline")) {
            Ok(command) => command,
            Err(_) if !named => continue,
            Err(error) => {
                return Err(error)
                    .context("Cannot inspect a Java process; close it before continuing");
            }
        };
        let mut arguments = command.split(|byte| *byte == 0);
        let argument = arguments.find_map(|argument| {
            let rest = argument.strip_prefix(b"--gameDir")?;
            match rest.strip_prefix(b"=") {
                Some(value) => Some(value),
                None if rest.is_empty() => Some(&b""[..]),
                None => None,
            }
        });
        // Without `=`, it is the next argument.
        let argument = match argument {
            Some(b"") => arguments.next(),
            other => other,
        };
        let working = fs::read_link(path.join("cwd")).ok();
        // Before any other program's folder is looked at, which may be on a
        // server that does not answer.
        if !named && (argument.is_none() && working.as_ref() != Some(&target) || !is_java(&path)) {
            continue;
        }
        // A relative one is meant from where the game runs.
        let directory = match argument.map(|argument| Path::new(OsStr::from_bytes(argument))) {
            Some(argument) => Some(working.unwrap_or_default().join(argument)),
            None => working,
        };
        if directory.and_then(|p| p.canonicalize().ok()).as_ref() == Some(&target) {
            let p = process(pid)?;
            if alive(&p) {
                result.push(p);
            }
        }
    }
    Ok(result)
}
/// What the session's worker last recorded.
pub fn recorded(plan: &Plan) -> Option<Session> {
    let state = plan.session_dir.join("minecraft-state.json");
    serde_json::from_reader(crate::minecraft::plain_file(&state, 1024 * 1024).ok()?).ok()
}
/// Device and inode of the game's folder, whatever leads to it.
pub fn folder_identity(directory: &Path) -> Result<(u64, u64)> {
    let metadata = directory.metadata()?;
    Ok((metadata.dev(), metadata.ino()))
}
/// Whether this session's game may still run: the process its worker recorded,
/// whatever its program is called, or any Java that uses the instance.
pub fn game_running(plan: &Plan) -> Result<bool> {
    let recorded = recorded(plan).and_then(|session| session.game);
    if recorded.as_ref().is_some_and(alive) {
        return Ok(true);
    }
    let game = plan
        .instance
        .game_directory
        .as_ref()
        .context("Missing game directory")?;
    Ok(!java_processes(game)?.is_empty())
}
pub fn metadata_hash(instance: &MinecraftInstance) -> Result<String> {
    // Prism updates playtime/last-launch/runtime bookkeeping in instance.cfg
    // during a normal launch. Freeze integration identity and requested loader
    // metadata, not the unrelated launcher-owned bookkeeping bytes.
    metadata_fingerprint(&instance.reread()?)
}
fn metadata_fingerprint(current: &MinecraftInstance) -> Result<String> {
    use sha2::{Digest, Sha256};
    let bytes = serde_json::to_vec(&(
        &current.game_id,
        &current.instance_directory,
        &current.game_directory,
        &current.minecraft_version,
        &current.loader,
        &current.java_override,
        &current.uuid,
        &current.warnings,
    ))?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}
impl Plan {
    pub fn verify_metadata(&self) -> Result<()> {
        let owner = self.instance.origin().owner();
        let current = self
            .instance
            .reread()
            .with_context(|| format!("Cannot read {owner} instance metadata"))?;
        if metadata_fingerprint(&current)? == self.metadata_sha256 {
            return Ok(());
        }
        let expected = &self.instance;
        let mut changes = Vec::new();
        if current.game_id != expected.game_id || current.uuid != expected.uuid {
            changes.push("instance identity".to_owned());
        }
        if current.instance_directory != expected.instance_directory
            || current.game_directory != expected.game_directory
        {
            changes.push("instance/game directory".to_owned());
        }
        if current.minecraft_version != expected.minecraft_version {
            changes.push(format!(
                "Minecraft version ({} → {})",
                expected.minecraft_version, current.minecraft_version
            ));
        }
        if current.loader != expected.loader {
            changes.push("mod loader or loader version".to_owned());
        }
        if current.java_override != expected.java_override {
            changes.push("manual Java override".to_owned());
        }
        if current.warnings != expected.warnings {
            changes.push("instance metadata warnings".to_owned());
        }
        if changes.is_empty() {
            changes.push("frozen metadata fingerprint".to_owned());
        }
        bail!("{owner} instance metadata changed: {}", changes.join(", "));
    }

    pub fn validate(&self) -> Result<()> {
        if self.instance.game_id.local_id() != self.instance.instance_id
            || self.session_id.is_empty()
            || self.token.is_empty()
        {
            bail!("Invalid Minecraft session identity");
        }
        let capabilities = self.instance.capabilities();
        let supported = match self.launch_mode {
            LaunchMode::Prism => {
                capabilities.can_launch_prism
                    && self.prism_executable.is_some()
                    && self.direct.is_none()
            }
            LaunchMode::MinecraftDirect => {
                capabilities.can_launch_direct
                    && self.prism_executable.is_none()
                    && self.direct.as_ref().is_none_or(|direct| {
                        direct.java.is_absolute()
                            && direct.natives_directory == self.session_dir.join("natives")
                    })
            }
            LaunchMode::Steam | LaunchMode::Unavailable => false,
        };
        if !supported {
            bail!("This instance has no supported launch backend");
        }
        let game = self
            .instance
            .game_directory
            .as_ref()
            .context("Missing game directory")?
            .canonicalize()?;
        let store = self.store_root.canonicalize()?;
        self.verify_metadata()
            .context("Prepare this instance again")?;
        if self.roots.is_empty() {
            bail!("Session has no projection roots");
        }
        let mut seen = std::collections::BTreeSet::new();
        for root in &self.roots {
            if !["mods", "resourcepacks", "shaderpacks"]
                .iter()
                .any(|name| root.root == game.join(name))
                || !seen.insert(&root.root)
            {
                bail!("Unapproved or duplicate Minecraft projection root");
            }
            if root.create {
                if root.root.symlink_metadata().is_ok() {
                    bail!("A mod or pack folder appeared; prepare again");
                }
            } else {
                if root.root.symlink_metadata()?.file_type().is_symlink() {
                    bail!("Projection root is a symlink");
                }
                if root.baseline.root != root.root || !root.baseline.verify()?.is_clean() {
                    bail!("Underlying instance files changed; prepare again");
                }
            }
            let mut destinations = std::collections::BTreeSet::new();
            for file in &root.files {
                crate::projection::validate_destination(
                    file.destination.to_str().context("Non-UTF8 destination")?,
                )?;
                if file.destination.components().count() != 1
                    || !destinations.insert(&file.destination)
                {
                    bail!("Invalid or duplicate pack destination");
                }
                if let Some(source) = &file.source {
                    if !source.starts_with(&store)
                        || source.canonicalize()? != *source
                        || source.symlink_metadata()?.file_type().is_symlink()
                    {
                        bail!("Source escapes immutable store");
                    }
                    if crate::baseline::hash_file(source)? != file.sha256 {
                        bail!("Stored payload changed");
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> (tempfile::TempDir, Plan) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("example");
        fs::create_dir_all(root.join("minecraft")).unwrap();
        fs::write(root.join("instance.cfg"), "[General]\nname=Example\n").unwrap();
        fs::write(root.join("mmc-pack.json"), br#"{"formatVersion":1,"components":[{"uid":"net.minecraft","version":"1.21.1"},{"uid":"net.neoforged","version":"21.1.231"}]}"#).unwrap();
        let instance = crate::prism::discover(temp.path())
            .unwrap()
            .instances
            .remove(0);
        let plan = Plan {
            session_id: "fixture".into(),
            token: "fixture".into(),
            metadata_sha256: metadata_hash(&instance).unwrap(),
            instance,
            roots: vec![],
            store_root: temp.path().join("store"),
            reservation_dir: temp.path().join("reservations"),
            session_dir: temp.path().join("session"),
            launch_mode: LaunchMode::Prism,
            prism_executable: Some("/fixture/prism".into()),
            direct: None,
        };
        (temp, plan)
    }
    #[test]
    fn plans_written_before_launch_modes_still_load_as_prism_sessions() {
        let (_temp, plan) = fixture();
        let mut old = serde_json::to_value(&plan).unwrap();
        old.as_object_mut().unwrap().remove("launch_mode");
        let old: Plan = serde_json::from_value(old).unwrap();
        assert_eq!(old.launch_mode, LaunchMode::Prism);
        assert_eq!(old.prism_executable, plan.prism_executable);
        old.verify_metadata().unwrap();
    }
    #[test]
    fn curseforge_plans_freeze_metadata_but_cannot_enter_prism() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("pack");
        fs::create_dir_all(root.join("mods")).unwrap();
        let metadata = root.join("minecraftinstance.json");
        fs::write(
            &metadata,
            br#"{"gameTypeID":432,"name":"Pack","gameVersion":"1.21.1"}"#,
        )
        .unwrap();
        let (_other, mut plan) = fixture();
        plan.instance = crate::minecraft_discovery::discover(temp.path())
            .unwrap()
            .remove(0);
        plan.metadata_sha256 = metadata_hash(&plan.instance).unwrap();
        plan.verify_metadata().unwrap();
        assert!(
            plan.validate()
                .unwrap_err()
                .to_string()
                .contains("no supported launch backend")
        );
        fs::write(
            &metadata,
            br#"{"gameTypeID":432,"name":"Pack","gameVersion":"1.21.2"}"#,
        )
        .unwrap();
        assert!(
            plan.verify_metadata()
                .unwrap_err()
                .to_string()
                .contains("CurseForge instance metadata changed: Minecraft version")
        );
    }
    #[test]
    fn automatic_java_selection_and_cached_runtime_updates_keep_the_plan_valid() {
        let (_temp, plan) = fixture();
        let cfg = plan.instance.instance_directory.join("instance.cfg");
        for java in [
            "/prism/java/runtime-delta/bin/java",
            "/prism/java/updated-runtime/bin/java",
        ] {
            fs::write(&cfg, format!("[General]\nname=Example\nOverrideJavaLocation=true\nJavaPath={java}\nAutomaticJava=true\nJavaVersion=21.0.7\nJavaSignature=cache\nlastLaunchTime=1792535226572\n")).unwrap();
            plan.verify_metadata().unwrap();
            assert_eq!(metadata_hash(&plan.instance).unwrap(), plan.metadata_sha256);
        }
    }
    #[test]
    fn genuine_changes_report_the_actual_fields_without_guessing_loader_failure() {
        let (_temp, mut plan) = fixture();
        let cfg = plan.instance.instance_directory.join("instance.cfg");
        fs::write(
            &cfg,
            "[General]\nOverrideJavaLocation=true\nJavaPath=/manual/java\nAutomaticJava=false\n",
        )
        .unwrap();
        let message = plan.verify_metadata().unwrap_err().to_string();
        assert!(message.contains("manual Java override"));
        assert!(!message.contains("loader"));
        plan.instance = crate::prism::discover(plan.instance.instance_directory.parent().unwrap())
            .unwrap()
            .instances
            .remove(0);
        plan.metadata_sha256 = metadata_hash(&plan.instance).unwrap();
        fs::write(
            &cfg,
            "[General]\nOverrideJavaLocation=true\nJavaPath=/different/java\nAutomaticJava=false\n",
        )
        .unwrap();
        assert!(
            plan.verify_metadata()
                .unwrap_err()
                .to_string()
                .contains("manual Java override")
        );
        fs::write(
            &cfg,
            "[General]\nOverrideJavaLocation=true\nJavaPath=/manual/java\nAutomaticJava=false\n",
        )
        .unwrap();
        fs::write(plan.instance.instance_directory.join("mmc-pack.json"), br#"{"formatVersion":1,"components":[{"uid":"net.minecraft","version":"1.21.2"},{"uid":"net.neoforged","version":"21.1.232"}]}"#).unwrap();
        let message = plan.verify_metadata().unwrap_err().to_string();
        assert!(message.contains("Minecraft version (1.21.1 → 1.21.2)"));
        assert!(message.contains("mod loader or loader version"));
        assert!(!message.contains("Java"));
    }
    #[test]
    fn prism_playtime_updates_do_not_invalidate_loader_identity() {
        let temp = tempfile::tempdir().unwrap();
        let instance = temp.path().join("example");
        fs::create_dir_all(instance.join("minecraft")).unwrap();
        fs::write(instance.join("instance.cfg"), "[General]\nname=Example\n").unwrap();
        fs::write(
            instance.join("mmc-pack.json"),
            br#"{"formatVersion":1,"components":[{"uid":"net.minecraft","version":"1.21.1"}]}"#,
        )
        .unwrap();
        let instance = crate::prism::discover(temp.path())
            .unwrap()
            .instances
            .remove(0);
        let hash = metadata_hash(&instance).unwrap();
        fs::write(instance.instance_directory.join("instance.cfg"),"[General]\nname=Renamed\nlastLaunchTime=123456\ntotalTimePlayed=999\nJavaPath=/cached/java\nOverrideJavaLocation=false\n").unwrap();
        assert_eq!(metadata_hash(&instance).unwrap(), hash);
        fs::write(
            instance.instance_directory.join("mmc-pack.json"),
            br#"{"formatVersion":1,"components":[{"uid":"net.minecraft","version":"1.21.2"}]}"#,
        )
        .unwrap();
        assert_ne!(metadata_hash(&instance).unwrap(), hash);
    }

    #[test]
    fn a_game_is_found_whatever_its_program_is_called() {
        let temp = tempfile::tempdir().unwrap();
        let game = temp.path().canonicalize().unwrap();
        let library = game.join("libjvm.so");
        let source = game.join("empty.c");
        fs::write(&source, "").unwrap();
        let built = std::process::Command::new("cc")
            .args(["-shared", "-o"])
            .args([&library, &source])
            .status();
        assert!(built.unwrap().success());
        let program = game.join("my-runtime");
        let source = game.join("wait.c");
        fs::write(
            &source,
            "#include <unistd.h>\nint main(void) { sleep(60); return 0; }\n",
        )
        .unwrap();
        let built = std::process::Command::new("cc")
            .arg("-o")
            .args([&program, &source])
            .status();
        assert!(built.unwrap().success());
        let found = |java: bool, directory: &Path, arguments: &[&str]| {
            let mut command = std::process::Command::new(&program);
            if java {
                command.env("LD_PRELOAD", &library);
            }
            let mut child = command
                .args(arguments)
                .current_dir(directory)
                .spawn()
                .unwrap();
            std::thread::sleep(std::time::Duration::from_millis(200));
            let found = java_processes(&game);
            child.kill().unwrap();
            child.wait().unwrap();
            found.unwrap().iter().any(|p| p.pid == child.id())
        };
        let (root, own) = (Path::new("/"), game.to_str().unwrap());
        assert!(found(true, &game, &[]));
        assert!(found(true, &game, &["--gameDir", "."]));
        assert!(found(true, root, &["Main", "--gameDir", own]));
        assert!(found(true, root, &[&format!("--gameDir={own}")]));
        assert!(!found(true, root, &[]), "another folder");
        assert!(!found(true, &game, &["--gameDir", "/"]), "plays elsewhere");
        assert!(!found(false, &game, &[]), "a shell or file manager");
    }
}
