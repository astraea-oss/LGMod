//! Reviewed CP77 rules shared by the worker, output sealing and replay.
use crate::projection::ProjectionGeneration;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Component, Path, PathBuf},
};

pub const GAMEPLAY_POLICY_VERSION: u32 = 7;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WritePolicy {
    pub version: u32,
    pub game_build: String,
    pub baseline: String,
    pub mount_prefix: PathBuf,
    pub rules: Vec<WriteRule>,
    pub inputs: Vec<PolicyInput>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PolicyInput {
    pub owner: String,
    pub name: String,
    pub version: String,
    pub destinations: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WriteRule {
    pub id: String,
    pub path: PathBuf,
    pub subtree: bool,
    pub extensions: Vec<String>,
    pub category: String,
    pub owner: String,
    pub compatibility: String,
    pub operations: Vec<String>,
}

fn sqlite_name(name: &str) -> bool {
    let base = ["-journal", "-wal", "-shm"]
        .iter()
        .find_map(|suffix| name.strip_suffix(suffix))
        .unwrap_or(name);
    [".db", ".sqlite", ".sqlite3"]
        .iter()
        .any(|suffix| base.ends_with(suffix))
}

fn owned_settings_rules(generation: &ProjectionGeneration) -> Vec<WriteRule> {
    let mut roots: BTreeMap<String, BTreeMap<String, Vec<String>>> = BTreeMap::new();
    for entry in &generation.entries {
        for prefix in [
            "red4ext/plugins/",
            "bin/x64/plugins/cyber_engine_tweaks/mods/",
            "r6/scripts/",
        ] {
            if prefix.starts_with("bin/")
                && !generation
                    .entries
                    .iter()
                    .any(|entry| entry.destination == "bin/x64/plugins/cyber_engine_tweaks.asi")
            {
                continue;
            }
            if prefix == "r6/scripts/"
                && !generation
                    .entries
                    .iter()
                    .any(|entry| entry.destination == "engine/tools/scc.exe")
            {
                continue;
            }
            if let Some(rest) = entry.destination.strip_prefix(prefix)
                && let Some((folder, _)) = rest.split_once('/')
            {
                roots
                    .entry(format!("{prefix}{folder}"))
                    .or_default()
                    .entry(entry.mod_id.clone())
                    .or_default()
                    .push(format!("{}:{}", entry.destination, entry.content_sha256));
            }
        }
    }
    let mut rules = Vec::new();
    for (root, owners) in roots {
        if owners.len() != 1 {
            continue;
        }
        let (owner, mut hashes) = owners.into_iter().next().unwrap();
        hashes.sort();
        let compatibility = hashes.join(":");
        for (kind, extensions, category) in [
            (
                "config",
                vec!["json", "ini", "toml", "yaml", "yml", "xml", "cfg", "conf"],
                "settings",
            ),
            ("db", vec![], "settings"),
            (
                "temporary",
                vec![
                    "json.tmp", "json.bak", "ini.tmp", "ini.bak", "toml.tmp", "toml.bak",
                    "yaml.tmp", "yaml.bak", "yml.tmp", "yml.bak", "xml.tmp", "xml.bak", "cfg.tmp",
                    "cfg.bak", "conf.tmp", "conf.bak",
                ],
                "disposable",
            ),
            ("logs", vec!["log", "log.1", "log.2", "log.3"], "disposable"),
        ] {
            rules.push(WriteRule {
                id: format!("owned-settings-{kind}-{owner}-{root}"),
                path: root.clone().into(),
                subtree: true,
                extensions: extensions.into_iter().map(String::from).collect(),
                category: category.into(),
                owner: owner.clone(),
                compatibility: compatibility.clone(),
                operations: [
                    "write", "create", "setattr", "rename", "unlink", "mkdir", "rmdir", "access",
                ]
                .into_iter()
                .map(String::from)
                .collect(),
            });
        }
    }
    rules
}
impl WritePolicy {
    /// Build-only outputs. Gameplay never receives this policy.
    pub fn redmod_build(generation: &ProjectionGeneration) -> Self {
        Self {
            version: 2,
            game_build: generation.game_build_id.clone(),
            baseline: generation.baseline_identity_sha256.clone(),
            mount_prefix: "".into(),
            inputs: vec![],
            rules: [
                ("redmod-cache", "r6/cache/modded", true),
                ("redmod-metadata", "mods/mods.json", false),
                ("redmod-log", "REDmodLog.txt", false),
                // redscript's compiler log; the only record of why scripts failed.
                ("redmod-script-logs", "r6/logs", true),
            ]
            .into_iter()
            .map(|(id, path, subtree)| WriteRule {
                id: id.into(),
                path: path.into(),
                subtree,
                extensions: vec![],
                category: "disposable".into(),
                owner: "redmod-build".into(),
                compatibility: "recipe-2".into(),
                operations: [
                    "create", "write", "setattr", "rename", "unlink", "mkdir", "rmdir", "access",
                ]
                .into_iter()
                .map(String::from)
                .collect(),
            })
            .collect(),
        }
    }
    pub fn cp77(generation: &ProjectionGeneration, prefix: &Path) -> Self {
        let mut rules = Vec::new();
        let mut add = |id: &str,
                       path: &str,
                       subtree: bool,
                       extensions: &[&str],
                       category: &str,
                       owner: &str,
                       compatibility: &str| {
            rules.push(WriteRule {
                id: id.into(),
                path: path.into(),
                subtree,
                extensions: extensions.iter().map(|x| (*x).into()).collect(),
                category: category.into(),
                owner: owner.into(),
                compatibility: compatibility.into(),
                operations: [
                    "write", "create", "setattr", "rename", "unlink", "mkdir", "rmdir", "access",
                ]
                .iter()
                .map(|x| (*x).into())
                .collect(),
            });
        };
        let framework = |destination: &str| {
            generation
                .entries
                .iter()
                .find(|e| e.destination == destination)
        };
        if let Some(entry) = framework("red4ext/RED4ext.dll") {
            for suffix in ["", ".tmp", ".bak"] {
                add(
                    &format!("red4ext-config{suffix}"),
                    &format!("red4ext/config.ini{suffix}"),
                    false,
                    &[],
                    if suffix.is_empty() {
                        "settings"
                    } else {
                        "disposable"
                    },
                    &entry.mod_id,
                    &entry.content_sha256,
                );
            }
            add(
                "red4ext-logs",
                "red4ext/logs",
                true,
                &[],
                "disposable",
                &entry.mod_id,
                &entry.content_sha256,
            );
        }
        if let Some(entry) = framework("bin/x64/plugins/cyber_engine_tweaks.asi") {
            let root = "bin/x64/plugins/cyber_engine_tweaks";
            for name in [
                "config.json",
                "bindings.json",
                "persistent.json",
                "layout.ini",
            ] {
                for suffix in ["", ".tmp", ".bak"] {
                    add(
                        &format!("cet-{name}{suffix}"),
                        &format!("{root}/{name}{suffix}"),
                        false,
                        &[],
                        if suffix.is_empty() {
                            "settings"
                        } else {
                            "disposable"
                        },
                        &entry.mod_id,
                        &entry.content_sha256,
                    );
                }
            }
            add(
                "cet-logs",
                root,
                true,
                &["log", "log.1", "log.2", "log.3", "tmp"],
                "disposable",
                &entry.mod_id,
                &entry.content_sha256,
            );
            // A mod directory's provenance is resolved from the frozen inputs.
            let mut owners = BTreeMap::new();
            for item in &generation.entries {
                if let Some(rest) = item.destination.strip_prefix(&format!("{root}/mods/"))
                    && let Some((name, _)) = rest.split_once('/')
                {
                    let key = format!("{root}/mods/{name}");
                    owners
                        .entry((key, item.mod_id.clone()))
                        .or_insert_with(Vec::new)
                        .push(item.content_sha256.clone());
                }
            }
            let mut directories = BTreeMap::new();
            for ((path, owner), mut hashes) in owners {
                hashes.sort();
                let compatibility = hashes.join(":");
                directories
                    .entry(path)
                    .or_insert_with(Vec::new)
                    .push((owner, compatibility));
            }
            for (path, owners) in directories {
                if owners.len() == 1 {
                    let (owner, compatibility) = &owners[0];
                    // CET opens a SQLite database for every mod sandbox. Capture
                    // the complete, exact family under its unique frozen owner.
                    // Clean-session sealing retains sidecars together with the
                    // database; abnormal output is never automatically replayed.
                    for suffix in ["", "-journal", "-wal", "-shm"] {
                        add(
                            &format!("cet-mod-sqlite-{owner}-{path}{suffix}"),
                            &format!("{path}/db.sqlite3{suffix}"),
                            false,
                            &[],
                            "settings",
                            owner,
                            compatibility,
                        );
                    }
                    add(
                        &format!("cet-mod-{owner}-{path}"),
                        &path,
                        true,
                        &["json", "ini", "toml"],
                        "settings",
                        owner,
                        compatibility,
                    );
                    add(
                        &format!("cet-mod-log-{owner}-{path}"),
                        &path,
                        true,
                        &["log", "tmp", "bak"],
                        "disposable",
                        owner,
                        compatibility,
                    );
                }
            }
        }
        if let Some(entry) = framework("red4ext/plugins/TweakXL/TweakXL.dll") {
            add(
                "tweakxl-directory",
                "r6/tweaks",
                true,
                &[],
                "disposable",
                &entry.mod_id,
                &entry.content_sha256,
            );
        }
        if let Some(entry) = framework("red4ext/plugins/input_loader/input_loader.dll") {
            add(
                "input-loader-directory",
                "r6/input",
                true,
                &[],
                "disposable",
                &entry.mod_id,
                &entry.content_sha256,
            );
        }
        add(
            "script-cache",
            "r6/cache",
            true,
            &[],
            "disposable",
            "cp77-compiler",
            "1",
        );
        add(
            "script-logs",
            "r6/logs",
            true,
            &[],
            "disposable",
            "cp77-compiler",
            "1",
        );
        // Reviewed plugin-local logger output. No writable plugin payload tree.
        for (folder, dll) in [
            ("ArchiveXL", "ArchiveXL"),
            ("TweakXL", "TweakXL"),
            ("Codeware", "Codeware"),
            ("mod_settings", "mod_settings"),
        ] {
            if let Some(entry) = framework(&format!("red4ext/plugins/{folder}/{dll}.dll")) {
                add(
                    &format!("red4ext-plugin-logs-{folder}"),
                    &format!("red4ext/plugins/{folder}"),
                    true,
                    &[],
                    "disposable",
                    &entry.mod_id,
                    &entry.content_sha256,
                );
            }
        }
        // Address-library bins are generated caches, not imported plugin payloads.
        if let Some(entry) = framework("bin/x64/plugins/cyber_engine_tweaks.asi") {
            add(
                "address-library",
                "bin/x64/plugins/address_library",
                true,
                &["bin"],
                "disposable",
                &entry.mod_id,
                &entry.content_sha256,
            );
        }
        if let Some(entry) = framework("red4ext/plugins/Codeware/Codeware.dll") {
            add(
                "codeware-state",
                "red4ext/plugins/Codeware/Persistent/ScriptableServiceContainer.dat",
                false,
                &[],
                "settings",
                &entry.mod_id,
                &entry.content_sha256,
            );
        }
        for directory in ["", "bin/x64/"] {
            for name in [
                "vkd3d-proton.cache",
                "vkd3d-proton.cache.write",
                "CrashInfo.json",
            ] {
                add(
                    &format!("cp77-runtime-{directory}{name}"),
                    &format!("{directory}{name}"),
                    false,
                    &[],
                    "disposable",
                    "cp77-runtime",
                    "1",
                );
            }
            add(
                &format!("cp77-crash-reports-{directory}"),
                directory.trim_end_matches('/'),
                true,
                &["txt"],
                "disposable",
                "cp77-runtime",
                "1",
            );
        }
        // Folder contracts are derived from frozen ownership, not plugin names
        // or individual settings filenames. Shared folders receive no grant.
        rules.extend(owned_settings_rules(generation));
        let mut inputs = BTreeMap::new();
        for entry in &generation.entries {
            let components = entry
                .source
                .components()
                .map(|part| part.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>();
            let version = components
                .iter()
                .position(|part| part == &entry.mod_id)
                .and_then(|index| components.get(index + 1))
                .cloned()
                .unwrap_or_default();
            let input = inputs
                .entry(entry.mod_id.clone())
                .or_insert_with(|| PolicyInput {
                    owner: entry.mod_id.clone(),
                    name: entry.mod_name.clone(),
                    version,
                    destinations: Vec::new(),
                });
            input.destinations.push(entry.destination.clone());
        }
        Self {
            version: GAMEPLAY_POLICY_VERSION,
            game_build: generation.game_build_id.clone(),
            baseline: generation.baseline_identity_sha256.clone(),
            mount_prefix: prefix.into(),
            rules,
            inputs: inputs.into_values().collect(),
        }
    }
    pub fn rule(&self, relative: &Path, operation: &str) -> Option<&WriteRule> {
        if relative
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
        {
            return None;
        }
        let path = self.mount_prefix.join(relative);
        let parts = path.components().collect::<Vec<_>>();
        if parts.iter().enumerate().any(|(index, part)| {
            let name = part.as_os_str().to_string_lossy();
            sqlite_name(&name)
                && (index + 1 != parts.len() || matches!(operation, "mkdir" | "rmdir"))
                || name
                    .strip_suffix(".tmp")
                    .or_else(|| name.strip_suffix(".bak"))
                    .is_some_and(sqlite_name)
        }) {
            return None;
        }
        // Executable/script/asset replacement is never ordinary captured state.
        let extension = path
            .extension()
            .and_then(|x| x.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if matches!(
            extension.as_str(),
            "dll" | "asi" | "exe" | "lua" | "reds" | "archive" | "ttf" | "otf"
        ) {
            return None;
        }
        self.rules.iter().find(|r| {
            // Generic mod .tmp/.bak rules must not bypass the reviewed
            // SQLite family or admit database-shaped directories.
            if path.components().any(|part| {
                part.as_os_str()
                    .to_str()
                    .is_some_and(|name| name.starts_with("db.sqlite3"))
            }) && !r.id.starts_with("native-settings-sqlite")
                && !r.id.starts_with("cet-mod-sqlite-")
                && !r.id.starts_with("owned-settings-db-")
            {
                return false;
            }
            if (r.id.starts_with("cet-mod-sqlite-") || r.id.starts_with("native-settings-sqlite"))
                && matches!(operation, "mkdir" | "rmdir")
            {
                return false;
            }
            if r.id == "tweakxl-directory" || r.id == "input-loader-directory" {
                return path == r.path
                    && r.operations.iter().any(|op| op == operation)
                    && matches!(operation, "mkdir" | "rmdir" | "access" | "setattr");
            }
            if r.id.starts_with("owned-settings-db-") {
                if matches!(operation, "mkdir" | "rmdir") || path.parent().is_none() {
                    return false;
                }
                // SQLite's journal/WAL/SHM travel with the database; they are
                // never interchangeable with arbitrary temporary files.
                if path.strip_prefix(&r.path).ok().is_none_or(|relative| {
                    let parts = relative.components().collect::<Vec<_>>();
                    parts.is_empty()
                        || parts[..parts.len() - 1]
                            .iter()
                            .any(|part| sqlite_name(&part.as_os_str().to_string_lossy()))
                        || !parts
                            .last()
                            .is_some_and(|part| sqlite_name(&part.as_os_str().to_string_lossy()))
                }) {
                    return false;
                }
            }
            if let Some(plugin) = r.id.strip_prefix("red4ext-plugin-logs-") {
                if path == r.path {
                    return r.operations.iter().any(|op| op == operation)
                        && matches!(operation, "mkdir" | "rmdir" | "access" | "setattr");
                }
                let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                    return false;
                };
                let name = name.to_ascii_lowercase();
                let Some((stem, rotation)) = name.rsplit_once(".log") else {
                    return false;
                };
                let plugin = plugin.to_ascii_lowercase().replace('_', "");
                // spdlog inserts rotation numbers before .log; accept the
                // alternate .log.N form too, without permitting other suffixes.
                let stem = if let Some((base, number)) = stem.rsplit_once('.') {
                    if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
                        return false;
                    }
                    base
                } else {
                    stem
                };
                let stem = stem.replace('_', "");
                let matches_name = stem == plugin
                    || stem
                        .strip_prefix(&format!("{plugin}-"))
                        .is_some_and(|date| {
                            !date.is_empty()
                                && date
                                    .bytes()
                                    .all(|byte| byte.is_ascii_digit() || byte == b'-')
                        });
                let matches_rotation = rotation.is_empty()
                    || rotation.strip_prefix('.').is_some_and(|number| {
                        !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
                    });
                if path.parent() != Some(r.path.as_path())
                    || !matches_name
                    || !matches_rotation
                    || matches!(operation, "mkdir" | "rmdir")
                {
                    return false;
                }
            }
            if r.id == "address-library" && matches!(operation, "mkdir" | "rmdir") && path != r.path
            {
                return false;
            }
            if r.id == "address-library" && !matches!(operation, "mkdir" | "rmdir") {
                let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                    return false;
                };
                let Some(version) = name
                    .strip_prefix("version-")
                    .and_then(|name| name.strip_suffix(".bin"))
                else {
                    return false;
                };
                if path.parent() != Some(r.path.as_path())
                    || version.is_empty()
                    || !version.bytes().all(|byte| byte.is_ascii_digit())
                {
                    return false;
                }
            }
            if r.id.starts_with("cp77-crash-reports") {
                let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                    return false;
                };
                let suffix = name
                    .strip_prefix("Cyberpunk2077.exe-")
                    .or_else(|| name.strip_prefix("REDEngineErrorReporter.exe-"));
                let valid = suffix
                    .and_then(|name| name.strip_suffix(".txt"))
                    .is_some_and(|name| {
                        !name.is_empty()
                            && name
                                .bytes()
                                .all(|byte| byte.is_ascii_digit() || byte == b'-')
                    });
                if path.parent() != Some(r.path.as_path())
                    || !valid
                    || matches!(operation, "mkdir" | "rmdir")
                {
                    return false;
                }
            }
            if !r.subtree && matches!(operation, "mkdir" | "rmdir") {
                return false;
            }
            r.operations.iter().any(|op| op == operation)
                && (path == r.path || r.subtree && path.starts_with(&r.path))
                && (r.extensions.is_empty()
                    || (matches!(operation, "mkdir" | "rmdir") && r.subtree)
                    || r.extensions
                        .iter()
                        .any(|ext| path.to_string_lossy().ends_with(&format!(".{ext}"))))
        })
    }
    pub fn directories(&self) -> Vec<PathBuf> {
        let mut roots = self
            .rules
            .iter()
            .filter_map(|r| {
                if r.id.starts_with("cp77-crash-reports") {
                    return None;
                }
                let directory = if r.subtree {
                    r.path.as_path()
                } else {
                    r.path.parent()?
                };
                directory
                    .strip_prefix(&self.mount_prefix)
                    .ok()
                    .map(PathBuf::from)
            })
            .collect::<Vec<_>>();
        roots.sort();
        roots.dedup();
        roots
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn runtime_rules_are_narrow_and_mount_relative() {
        let generation = ProjectionGeneration {
            redmod_order: Vec::new(),
            version: 1,
            id: "generation".into(),
            game_app_id: "1091500".into(),
            game_build_id: "42".into(),
            base_root: "/fixture".into(),
            baseline_id: "base".into(),
            baseline_identity_sha256: "a".repeat(64),
            entries: [
                "bin/x64/plugins/cyber_engine_tweaks.asi",
                "red4ext/plugins/Codeware/Codeware.dll",
                "red4ext/plugins/TweakXL/TweakXL.dll",
                "red4ext/plugins/mod_settings/mod_settings.dll",
                "red4ext/plugins/input_loader/input_loader.dll",
                "bin/x64/plugins/cyber_engine_tweaks/mods/nativeSettings/init.lua",
                "bin/x64/plugins/cyber_engine_tweaks/mods/NeureSpec/init.lua",
                "bin/x64/plugins/cyber_engine_tweaks/mods/SilentSilencersAndKnives/init.lua",
                "bin/x64/plugins/cyber_engine_tweaks/mods/SimpleXPMultiplier/init.lua",
                "bin/x64/plugins/cyber_engine_tweaks/mods/SmoothMovement/init.lua",
            ]
            .iter()
            .map(|path| crate::projection::ProjectionGenerationEntry {
                destination: (*path).into(),
                source: "owner/version/file".into(),
                mod_id: "owner".into(),
                mod_name: "fixture".into(),
                content_sha256: "a".repeat(64),
                size: 1,
            })
            .collect(),
        };
        let policy = WritePolicy::cp77(&generation, Path::new("bin/x64"));
        assert_eq!(policy.version, GAMEPLAY_POLICY_VERSION);
        let root_policy = WritePolicy::cp77(&generation, Path::new(""));
        for path in [
            "red4ext/plugins/mod_settings/user.ini",
            "red4ext/plugins/Codeware/custom/named-settings.yaml",
            "red4ext/plugins/Codeware/custom/data.db-wal",
            "bin/x64/plugins/cyber_engine_tweaks/mods/NeureSpec/arbitrary-name.cfg",
        ] {
            assert_eq!(
                root_policy
                    .rule(Path::new(path), "create")
                    .unwrap()
                    .category,
                "settings",
                "{path}"
            );
        }
        for path in [
            "red4ext/plugins/unknown/user.ini",
            "red4ext/plugins/Codeware/malware.dll",
            "red4ext/plugins/Codeware/data.db/child.ini",
            "red4ext/plugins/Codeware/data.db-wal.tmp",
        ] {
            assert!(
                root_policy.rule(Path::new(path), "create").is_none(),
                "{path}"
            );
        }
        assert!(
            root_policy
                .directories()
                .contains(&PathBuf::from("r6/input"))
        );
        assert!(root_policy.rule(Path::new("r6/input"), "mkdir").is_some());
        assert!(
            root_policy
                .rule(Path::new("r6/input/override.xml"), "create")
                .is_none()
        );
        let mut ambiguous = generation.clone();
        let mut foreign = ambiguous
            .entries
            .iter()
            .find(|entry| entry.destination == "red4ext/plugins/Codeware/Codeware.dll")
            .unwrap()
            .clone();
        foreign.mod_id = "another-owner".into();
        foreign.destination = "red4ext/plugins/Codeware/other.dll".into();
        ambiguous.entries.push(foreign);
        assert!(
            WritePolicy::cp77(&ambiguous, Path::new(""))
                .rule(Path::new("red4ext/plugins/Codeware/new.ini"), "create")
                .is_none()
        );
        for path in [
            "vkd3d-proton.cache.write",
            "vkd3d-proton.cache",
            "Cyberpunk2077.exe-20261014-121001-320-324.txt",
        ] {
            assert!(root_policy.rule(Path::new(path), "create").is_some());
            assert_eq!(
                root_policy.rule(Path::new(path), "write").unwrap().category,
                "disposable"
            );
        }
        for path in [
            "arbitrary.txt",
            "vkd3d-proton.cache.bak",
            "other/vkd3d-proton.cache.write",
            "Cyberpunk2077.exe-other.txt",
        ] {
            assert!(root_policy.rule(Path::new(path), "create").is_none());
        }
        let build = WritePolicy::redmod_build(&generation);
        assert!(
            build
                .rule(Path::new("r6/cache/modded/final.redscripts"), "create")
                .is_some()
        );
        assert!(build.rule(Path::new("mods/mods.json"), "create").is_some());
        assert!(build.rule(Path::new("REDmodLog.txt"), "create").is_some());
        assert!(
            build
                .rule(Path::new("r6/logs/redscript_rCURRENT.log"), "create")
                .is_some()
        );
        assert!(policy.rule(Path::new("REDmodLog.txt"), "create").is_none());
        for denied in [
            "original.bin",
            "REDmodLog.txt/child",
            "REDmodLog.txt.bak",
            "OtherLog.txt",
            "mods/fixture/info.json",
            "mods/mods.json/child",
            "bin/x64/plugins/cyber_engine_tweaks/config.json",
            "r6/cache/modded/payload.dll",
            "r6/logs/payload.reds",
            "../outside",
        ] {
            assert!(
                build.rule(Path::new(denied), "create").is_none(),
                "{denied}"
            );
        }
        for allowed in [
            "plugins/address_library/version-123.bin",
            "vkd3d-proton.cache.write",
            "Cyberpunk2077.exe-20261010-1-2.txt",
        ] {
            assert!(
                policy.rule(Path::new(allowed), "create").is_some(),
                "{allowed}"
            );
        }
        for denied in [
            "plugins/address_library/random.bin",
            "plugins/address_library/sub/version-123.bin",
            "arbitrary.txt",
            "Cyberpunk2077.exe-other.txt",
            "plugins/foo.dll",
            "../CrashInfo.json",
        ] {
            assert!(
                policy.rule(Path::new(denied), "create").is_none(),
                "{denied}"
            );
        }
        assert!(
            policy
                .rule(Path::new("plugins/address_library/sub"), "mkdir")
                .is_none()
        );
        let policy = WritePolicy::cp77(&generation, Path::new(""));
        let layout = Path::new("bin/x64/plugins/cyber_engine_tweaks/layout.ini");
        assert_eq!(policy.rule(layout, "write").unwrap().category, "settings");
        let db = "bin/x64/plugins/cyber_engine_tweaks/mods/nativeSettings/db.sqlite3";
        for name in [
            "nativeSettings",
            "NeureSpec",
            "SilentSilencersAndKnives",
            "SimpleXPMultiplier",
            "SmoothMovement",
        ] {
            let database = db.replace("nativeSettings", name);
            for suffix in ["", "-journal", "-wal", "-shm"] {
                let path = format!("{database}{suffix}");
                for operation in ["create", "write", "setattr", "rename", "unlink", "access"] {
                    let rule = policy.rule(Path::new(&path), operation).unwrap();
                    assert_eq!(rule.owner, "owner");
                    assert_eq!(rule.category, "settings");
                    assert!(!rule.subtree);
                }
                assert!(policy.rule(Path::new(&path), "mkdir").is_none());
                assert!(policy.rule(Path::new(&path), "rmdir").is_none());
            }
            for suffix in [
                ".bak",
                ".tmp",
                "-wal.tmp",
                "/settings.json",
                "-shm/child.log",
            ] {
                assert!(
                    policy
                        .rule(Path::new(&format!("{database}{suffix}")), "create")
                        .is_none()
                );
            }
        }
        for suffix in ["", "-journal", "-wal", "-shm"] {
            assert_eq!(
                policy
                    .rule(Path::new(&format!("{db}{suffix}")), "create")
                    .unwrap()
                    .category,
                "settings"
            );
        }
        for denied in [
            format!("{db}.bak"),
            format!("{db}-wal/child"),
            db.replace("nativeSettings", "unreviewedMod"),
            "bin/x64/plugins/cyber_engine_tweaks/unknown.ini".into(),
            "r6/tweaks/fixture.yaml".into(),
        ] {
            assert!(
                policy.rule(Path::new(&denied), "create").is_none(),
                "{denied}"
            );
        }
        assert!(policy.rule(Path::new("r6/tweaks"), "mkdir").is_some());
        assert!(policy.rule(Path::new("r6/tweaks"), "create").is_none());
        assert!(policy.rule(Path::new("r6/tweaks/sub"), "mkdir").is_none());
        assert!(policy.directories().contains(&PathBuf::from("r6/tweaks")));
        let relative_policy = WritePolicy::cp77(&generation, Path::new("bin/x64"));
        assert!(
            relative_policy
                .rule(
                    Path::new("plugins/cyber_engine_tweaks/layout.ini"),
                    "create"
                )
                .is_some()
        );
        assert!(
            !relative_policy
                .directories()
                .contains(&PathBuf::from("r6/tweaks"))
        );
        // Ambiguous ownership must not authorize another mod's database.
        let mut collision = generation.clone();
        let mut entry = collision
            .entries
            .iter()
            .find(|entry| entry.destination.ends_with("nativeSettings/init.lua"))
            .unwrap()
            .clone();
        entry.mod_id = "other-owner".into();
        collision.entries.push(entry);
        let ambiguous = WritePolicy::cp77(&collision, Path::new(""));
        assert!(ambiguous.rule(Path::new(db), "create").is_none());
        let mut no_cet = generation.clone();
        no_cet
            .entries
            .retain(|entry| !entry.destination.ends_with("cyber_engine_tweaks.asi"));
        assert!(
            WritePolicy::cp77(&no_cet, Path::new(""))
                .rule(Path::new(db), "create")
                .is_none()
        );
        assert!(
            policy
                .rule(
                    Path::new("red4ext/plugins/Codeware/Persistent/ScriptableServiceContainer.dat"),
                    "create"
                )
                .is_some()
        );
        assert!(
            policy
                .rule(
                    Path::new("red4ext/plugins/Codeware/Persistent/unknown.dat"),
                    "create"
                )
                .is_none()
        );
    }
    #[test]
    fn exact_config_and_staging_do_not_authorize_sibling_payloads() {
        let rule = WriteRule {
            id: "config".into(),
            path: "red4ext/config.ini".into(),
            subtree: false,
            extensions: vec![],
            category: "settings".into(),
            owner: "red4ext".into(),
            compatibility: "1".into(),
            operations: vec!["create".into(), "rename".into()],
        };
        let policy = WritePolicy {
            version: 1,
            game_build: "1".into(),
            baseline: "hash".into(),
            mount_prefix: "red4ext".into(),
            rules: vec![rule],
            inputs: vec![],
        };
        assert!(policy.rule(Path::new("config.ini"), "create").is_some());
        assert!(policy.rule(Path::new("config.ini/x"), "create").is_none());
        assert!(policy.rule(Path::new("config.dll"), "create").is_none());
        assert!(policy.rule(Path::new("../config.ini"), "create").is_none());
    }
}
