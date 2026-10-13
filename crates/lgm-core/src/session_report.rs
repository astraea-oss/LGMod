//! Framework health from retained logs, not launcher completion.
use crate::{diagnostics::FailureReport, policy::WritePolicy};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

#[derive(Debug, Serialize, Deserialize)]
pub struct FrameworkHealth {
    pub name: String,
    pub owner: String,
    pub state: String,
    pub evidence: String,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct LogExcerpt {
    pub path: PathBuf,
    pub text: String,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct SessionReport {
    pub session_id: String,
    pub generation_id: String,
    pub game_started: bool,
    pub projection_visible: bool,
    pub cleanup: String,
    pub policy_version: u32,
    pub frameworks: Vec<FrameworkHealth>,
    pub failures: FailureReport,
    pub logs: Vec<LogExcerpt>,
    pub summary: String,
    pub output_root: PathBuf,
    pub inputs: Vec<crate::policy::PolicyInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redmod: Option<crate::redmod::BuildSession>,
}
impl SessionReport {
    #[allow(clippy::too_many_arguments)]
    pub fn collect(
        session: &str,
        generation: &str,
        output: &Path,
        directory: &Path,
        policy: &WritePolicy,
        game_started: bool,
        visible: bool,
        cleanup: &str,
    ) -> Result<Self> {
        let failures: FailureReport = match fs::read(directory.join("failures.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|_| diagnostic_failure()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => FailureReport::default(),
            Err(_) => diagnostic_failure(),
        };
        let mut logs = Vec::new();
        for entry in walkdir::WalkDir::new(output)
            .follow_links(false)
            .min_depth(1)
        {
            let entry = entry?;
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path().strip_prefix(output)?.to_path_buf();
            if entry.path().extension().and_then(|x| x.to_str()) != Some("log") {
                continue;
            }
            if logs.len() >= 24 {
                break;
            }
            let mut file = File::open(entry.path())?;
            let size = file.metadata()?.len();
            let start = size.saturating_sub(32 * 1024);
            let mut head = Vec::new();
            if start > 0 {
                (&mut file).take(8 * 1024).read_to_end(&mut head)?;
                head.extend_from_slice(b"\n[... bounded log excerpt ...]\n");
            }
            file.seek(SeekFrom::Start(start))?;
            let mut bytes = Vec::new();
            file.take(32 * 1024).read_to_end(&mut bytes)?;
            head.extend(bytes);
            logs.push(LogExcerpt {
                path,
                text: String::from_utf8_lossy(&head).into_owned(),
            });
        }
        let mut frameworks = Vec::new();
        for (name, rule_id, folder, marker) in [
            (
                "RED4ext",
                "red4ext-config",
                "red4ext/logs",
                "red4ext has been successfully initialized",
            ),
            (
                "CET",
                "cet-config.json",
                "bin/x64/plugins/cyber_engine_tweaks",
                "luavm: initialization finished!",
            ),
        ] {
            let Some(rule) = policy.rules.iter().find(|r| r.id == rule_id) else {
                continue;
            };
            let owned = logs
                .iter()
                .filter(|log| policy.mount_prefix.join(&log.path).starts_with(folder))
                .collect::<Vec<_>>();
            let errors = owned.iter().flat_map(|log| log.text.lines()).find(|line| {
                let text = line.to_ascii_lowercase();
                text.contains("[error]")
                    || text.contains("[critical]")
                    || text.contains("did not initialize properly")
            });
            let denied = failures.failures.iter().find(|failure| {
                failure.owner == rule.owner || policy.mount_prefix.join(&failure.path) == rule.path
            });
            let initialized = owned
                .iter()
                .any(|log| log.text.to_ascii_lowercase().contains(marker));
            let (state, evidence) = if let Some(failure) = denied {
                (
                    "failed",
                    format!(
                        "{}: {} (errno {})",
                        failure.operation,
                        failure.path.display(),
                        failure.errno
                    ),
                )
            } else if let Some(error) = errors {
                ("failed", error.to_owned())
            } else if initialized {
                (
                    "initialized",
                    format!("Initialization marker found in {name} logs"),
                )
            } else {
                (
                    "unknown",
                    "No positive initialization evidence; missing/empty logs are not success"
                        .into(),
                )
            };
            frameworks.push(FrameworkHealth {
                name: name.into(),
                owner: rule.owner.clone(),
                state: state.into(),
                evidence,
            });
        }
        for input in &policy.inputs {
            for destination in &input.destinations {
                let path = Path::new(destination);
                let Some(name) = path.file_stem().and_then(|stem| stem.to_str()) else {
                    continue;
                };
                if !destination.starts_with("red4ext/plugins/")
                    || path.extension().and_then(|ext| ext.to_str()) != Some("dll")
                    || !matches!(
                        name,
                        "ArchiveXL" | "TweakXL" | "ModSettings" | "mod_settings" | "Codeware"
                    )
                {
                    continue;
                }
                let lines = logs
                    .iter()
                    .filter(|log| {
                        policy
                            .mount_prefix
                            .join(&log.path)
                            .starts_with("red4ext/logs")
                    })
                    .flat_map(|log| log.text.lines())
                    .collect::<Vec<_>>();
                // RED4ext logs the plugin's display name, which need not
                // match its DLL filename (mod_settings.dll -> Mod Settings).
                let display_name = match name {
                    "ModSettings" | "mod_settings" => "Mod Settings",
                    _ => name,
                };
                let error = lines.iter().find(|line| {
                    (line.contains(name) || line.contains(display_name))
                        && (line.contains("Could not load")
                            || line.contains("did not initialize")
                            || line.contains("incompatible"))
                });
                let loaded = lines.iter().any(|line| {
                    (line.contains(&format!("{name} (version:"))
                        || line.contains(&format!("{display_name} (version:")))
                        && line.contains("has been loaded")
                });
                let plugin_folder = path.parent().unwrap_or(path);
                let own_error = logs
                    .iter()
                    .filter(|log| {
                        policy
                            .mount_prefix
                            .join(&log.path)
                            .starts_with(plugin_folder)
                    })
                    .flat_map(|log| log.text.lines())
                    .find(|line| {
                        let line = line.to_ascii_lowercase();
                        line.contains("[error") || line.contains("[critical")
                    });
                let denied = failures.failures.iter().find(|failure| {
                    failure.owner == input.owner
                        || policy
                            .mount_prefix
                            .join(&failure.path)
                            .starts_with(plugin_folder)
                });
                let (state, evidence) = if let Some(failure) = denied {
                    (
                        "failed",
                        format!(
                            "{}: {} (errno {})",
                            failure.operation,
                            failure.path.display(),
                            failure.errno
                        ),
                    )
                } else if let Some(line) = own_error {
                    ("failed", line.into())
                } else if let Some(line) = error {
                    ("failed", (*line).to_owned())
                } else if loaded {
                    ("initialized", "RED4ext reported this plugin loaded".into())
                } else {
                    ("unknown", "No plugin loading confirmation found".into())
                };
                frameworks.push(FrameworkHealth {
                    name: if matches!(name, "mod_settings" | "ModSettings") {
                        "ModSettings"
                    } else {
                        name
                    }
                    .into(),
                    owner: input.owner.clone(),
                    state: state.into(),
                    evidence,
                });
            }
        }
        if let Some(input) = policy.inputs.iter().find(|input| {
            input
                .destinations
                .iter()
                .any(|path| path == "engine/tools/scc.exe")
        }) {
            let compiler = logs
                .iter()
                .filter(|log| policy.mount_prefix.join(&log.path).starts_with("r6/logs"));
            let error = compiler
                .clone()
                .flat_map(|log| log.text.lines())
                .find(|line| {
                    line.contains("[ERROR") || line.contains("REDScript compilation has failed")
                });
            let complete = compiler
                .clone()
                .any(|log| log.text.contains("Compilation complete"));
            let dependency = compiler.flat_map(|log| log.text.lines()).find(|line| {
                line.contains("depends on") && line.contains("don't have it installed")
            });
            frameworks.push(FrameworkHealth {
                name: "redscript".into(),
                owner: input.owner.clone(),
                state: if error.is_some() {
                    "failed"
                } else if complete {
                    "initialized"
                } else {
                    "unknown"
                }
                .into(),
                evidence: dependency
                    .or(error)
                    .unwrap_or(if complete {
                        "redscript reported Compilation complete"
                    } else {
                        "No positive compilation evidence; inspect compiler logs"
                    })
                    .into(),
            });
        }
        // Preserve startup crash evidence even when it is far from the log tail.
        let proton_path = directory.join("proton/steam-1091500.log");
        if let Ok(file) = File::open(proton_path) {
            let mut bytes = Vec::new();
            file.take(8 * 1024 * 1024).read_to_end(&mut bytes)?;
            let text = String::from_utf8_lossy(&bytes);
            for (name, module) in [
                ("CET", "cyber_engine_tweaks.asi"),
                ("RED4ext", "red4ext.dll"),
            ] {
                if let Some(evidence) = startup_crash(&text, module) {
                    if let Some(framework) = frameworks
                        .iter_mut()
                        .find(|framework| framework.name == name)
                    {
                        framework.state = "failed".into();
                        framework.evidence = evidence.clone();
                    }
                    logs.push(LogExcerpt {
                        path: format!("[Proton {name} startup exception]").into(),
                        text: evidence,
                    });
                }
            }
        }
        let summary = if frameworks
            .iter()
            .any(|framework| framework.state == "failed")
        {
            "Framework startup or script compilation failed; inspect framework evidence and logs"
        } else if !failures.failures.is_empty() {
            "Filesystem operations failed; inspect denied paths before retrying"
        } else if frameworks
            .iter()
            .any(|framework| framework.state == "failed")
        {
            "Framework errors detected; game launch does not imply mods loaded"
        } else if frameworks
            .iter()
            .any(|framework| framework.state == "unknown")
        {
            "Game launch tracked; framework initialization remains unconfirmed"
        } else if !game_started {
            "No verified game process observed"
        } else {
            "Framework initialization evidence found; verify dependent mod behavior in-game"
        }
        .into();
        Ok(Self {
            session_id: session.into(),
            generation_id: generation.into(),
            game_started,
            projection_visible: visible,
            cleanup: cleanup.into(),
            policy_version: policy.version,
            frameworks,
            failures,
            logs,
            summary,
            output_root: output.into(),
            inputs: policy.inputs.clone(),
            redmod: None,
        })
    }
    pub fn confirmed_owners(&self, policy: &WritePolicy) -> BTreeSet<String> {
        let mut owners = self
            .frameworks
            .iter()
            .filter(|framework| framework.state == "initialized")
            .map(|framework| framework.owner.clone())
            .collect::<BTreeSet<_>>();
        if self
            .frameworks
            .iter()
            .any(|framework| framework.name == "CET" && framework.state == "initialized")
        {
            for rule in &policy.rules {
                if rule.id.starts_with("cet-mod-")
                    && !self
                        .failures
                        .failures
                        .iter()
                        .any(|failure| failure.owner == rule.owner)
                {
                    owners.insert(rule.owner.clone());
                }
            }
        }
        owners.retain(|owner| {
            policy
                .rules
                .iter()
                .any(|rule| rule.category == "settings" && &rule.owner == owner)
        });
        owners
    }
}

pub fn redact_text(text: &str, session_token: &str) -> String {
    text.lines()
        .map(|line| {
            let lower = line.to_ascii_lowercase();
            if [
                "password",
                "secret",
                "authorization",
                "cookie",
                "api_key",
                "apikey",
                "access_token",
                "refresh_token",
                "lgm_session_token",
            ]
            .iter()
            .any(|word| lower.contains(word))
            {
                "[sensitive diagnostic line redacted]".into()
            } else if session_token.is_empty() {
                line.into()
            } else {
                line.replace(session_token, "[session token redacted]")
            }
        })
        .collect::<Vec<String>>()
        .join("\n")
}

pub fn finalize_proton(directory: &Path, token: &str) -> Result<()> {
    let path = directory.join("proton/steam-1091500.log");
    if !path.exists() {
        return Ok(());
    }
    if !path.symlink_metadata()?.file_type().is_file() {
        anyhow::bail!("invalid Proton diagnostic file");
    }
    let mut file = File::open(&path)?;
    let size = file.metadata()?.len();
    let mut bytes = Vec::new();
    const LIMIT: u64 = 8 * 1024 * 1024;
    if size > LIMIT {
        (&mut file).take(256 * 1024).read_to_end(&mut bytes)?;
        bytes.extend_from_slice(b"\n[... middle of Proton log omitted ...]\n");
        file.seek(SeekFrom::Start(size - (LIMIT - 256 * 1024)))?;
        file.take(LIMIT - 256 * 1024).read_to_end(&mut bytes)?;
    } else {
        file.take(LIMIT).read_to_end(&mut bytes)?;
    }
    let text = redact_text(&String::from_utf8_lossy(&bytes), token);
    write_text_atomic(
        &path,
        &format!(
            "Retained bounded startup/tail diagnostics (original size: {size} bytes).\n{text}\n"
        ),
    )
}

pub fn write_text_atomic(path: &Path, text: &str) -> Result<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let temporary = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| -> Result<()> {
        let mut file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::rename(&temporary, path)?;
        File::open(path.parent().unwrap())?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

pub fn write_atomic<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let temporary = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| -> Result<()> {
        let mut file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&temporary)?;
        serde_json::to_writer_pretty(&mut file, value)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        fs::rename(&temporary, path)?;
        File::open(path.parent().unwrap())?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

fn startup_crash(text: &str, module: &str) -> Option<String> {
    let lines = text.lines().collect::<Vec<_>>();
    for (index, line) in lines.iter().enumerate() {
        if !line.contains("warn:seh:dispatch_exception backtrace: --- Exception 0xc0000005") {
            continue;
        }
        let thread = line.split(':').next()?;
        let context = lines[index..]
            .iter()
            .take(60)
            .take_while(|next| {
                *next == line
                    || !next.contains("warn:seh:dispatch_exception backtrace: --- Exception")
            })
            .filter(|next| next.starts_with(&format!("{thread}:")))
            .collect::<Vec<_>>();
        if !context.iter().any(|next| {
            next.contains("virtual_unwind backtrace:") && next.to_ascii_lowercase().contains(module)
        }) {
            continue;
        }
        let stack = context
            .iter()
            .filter(|next| next.contains("virtual_unwind backtrace:"))
            .take(8)
            .map(|next| **next)
            .collect::<Vec<_>>()
            .join("\n");
        let runtime = if stack.to_ascii_lowercase().contains("msvcp140.dll") {
            "Shared Visual C++ runtime is implicated; check the loaded runtime version."
        } else {
            "Framework initialization encountered an access violation; root cause remains unconfirmed."
        };
        return Some(format!(
            "Access violation (0xc0000005) in the {module} startup stack. {runtime}\n{stack}"
        ));
    }
    None
}

fn diagnostic_failure() -> FailureReport {
    FailureReport {
        failures: vec![crate::diagnostics::Failure {
            path: "failures.json".into(),
            operation: "read-diagnostics".into(),
            errno: libc::EIO,
            rule: "diagnostic-integrity".into(),
            owner: "unknown".into(),
            count: 1,
            first: 0,
            last: 0,
        }],
        dropped: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::WriteRule;
    #[test]
    fn mod_settings_uses_red4ext_display_name_without_accepting_load_attempts() {
        let temp = tempfile::TempDir::new().unwrap();
        let output = temp.path().join("output");
        fs::create_dir_all(output.join("red4ext/logs")).unwrap();
        for dll in ["mod_settings", "ModSettings"] {
            let policy = WritePolicy {
                version: 3,
                game_build: "1".into(),
                baseline: "base".into(),
                mount_prefix: "".into(),
                rules: vec![],
                inputs: vec![crate::policy::PolicyInput {
                    owner: "settings-owner".into(),
                    name: "Mod Settings".into(),
                    version: "hash".into(),
                    destinations: vec![format!("red4ext/plugins/mod_settings/{dll}.dll")],
                }],
            };
            for (line, expected) in [
                ("Loading plugin from mod_settings.dll", "unknown"),
                (
                    "Mod Settings (version: 0.2.21, author(s): Jack Humbert) has been loaded",
                    "initialized",
                ),
                (
                    "Mod Settings (version: 0.2.21) has been loaded\nCould not load Mod Settings: incompatible",
                    "failed",
                ),
            ] {
                fs::write(output.join("red4ext/logs/red4ext.log"), line).unwrap();
                let report = SessionReport::collect(
                    "session",
                    "generation",
                    &output,
                    temp.path(),
                    &policy,
                    true,
                    true,
                    "unmounted",
                )
                .unwrap();
                assert_eq!(report.frameworks.len(), 1);
                assert_eq!(report.frameworks[0].name, "ModSettings");
                assert_eq!(report.frameworks[0].state, expected);
            }
        }
    }
    #[test]
    fn startup_evidence_does_not_confuse_loading_with_initialization() {
        let text = "0170:warn:seh:dispatch_exception backtrace: --- Exception 0xc0000005.\n0170:trace:seh:dispatch_exception code=c0000005 (EXCEPTION_ACCESS_VIOLATION)\n0170:warn:seh:virtual_unwind backtrace: MSVCP140.dll + 0x12EB0\n0170:warn:seh:virtual_unwind backtrace: cyber_engine_tweaks.asi + 0x2C9A7\n0170:trace:loaddll:build_module Loaded RED4ext.dll";
        assert!(
            startup_crash(text, "cyber_engine_tweaks.asi")
                .unwrap()
                .contains("Shared Visual C++ runtime")
        );
        assert!(startup_crash(text, "red4ext.dll").is_none());
        assert!(
            startup_crash("Loaded cyber_engine_tweaks.asi", "cyber_engine_tweaks.asi").is_none()
        );
    }
    #[test]
    fn bounded_proton_logs_preserve_startup_and_exit() {
        let temp = tempfile::TempDir::new().unwrap();
        fs::create_dir(temp.path().join("proton")).unwrap();
        let mut text = b"startup evidence\n".to_vec();
        text.extend(vec![b'x'; 9 * 1024 * 1024]);
        text.extend_from_slice(b"\nexit evidence\nLGM_SESSION_TOKEN=secret");
        let path = temp.path().join("proton/steam-1091500.log");
        fs::write(&path, text).unwrap();
        finalize_proton(temp.path(), "secret").unwrap();
        let retained = fs::read_to_string(path).unwrap();
        assert!(retained.starts_with("Retained bounded"));
        assert!(retained.contains("startup evidence"));
        assert!(retained.contains("exit evidence"));
        assert!(!retained.contains("secret"));
        assert!(retained.len() < 8 * 1024 * 1024 + 1024);
    }
    #[test]
    fn process_success_and_empty_logs_do_not_claim_framework_health() {
        let temp = tempfile::TempDir::new().unwrap();
        let output = temp.path().join("output");
        fs::create_dir_all(output.join("red4ext/logs")).unwrap();
        let policy = WritePolicy {
            version: 1,
            game_build: "1".into(),
            baseline: "base".into(),
            mount_prefix: "".into(),
            inputs: vec![],
            rules: vec![WriteRule {
                id: "red4ext-config".into(),
                path: "red4ext/config.ini".into(),
                subtree: false,
                extensions: vec![],
                owner: "red4ext".into(),
                compatibility: "1".into(),
                category: "settings".into(),
                operations: vec!["write".into()],
            }],
        };
        let log = output.join("red4ext/logs/red4ext.log");
        fs::write(&log, b"").unwrap();
        let report = SessionReport::collect(
            "session",
            "generation",
            &output,
            temp.path(),
            &policy,
            true,
            true,
            "unmounted",
        )
        .unwrap();
        assert_eq!(report.frameworks[0].state, "unknown");
        assert!(report.confirmed_owners(&policy).is_empty());
        fs::write(&log, b"[info] RED4ext has been successfully initialized\n").unwrap();
        let report = SessionReport::collect(
            "session",
            "generation",
            &output,
            temp.path(),
            &policy,
            true,
            true,
            "unmounted",
        )
        .unwrap();
        assert_eq!(report.frameworks[0].state, "initialized");
        assert!(report.confirmed_owners(&policy).contains("red4ext"));
        fs::write(
            &log,
            b"[info] RED4ext has been successfully initialized\n[error] failed\n",
        )
        .unwrap();
        let report = SessionReport::collect(
            "session",
            "generation",
            &output,
            temp.path(),
            &policy,
            true,
            true,
            "unmounted",
        )
        .unwrap();
        assert_eq!(report.frameworks[0].state, "failed");
        fs::write(temp.path().join("failures.json"), b"partial publication").unwrap();
        let report = SessionReport::collect(
            "session",
            "generation",
            &output,
            temp.path(),
            &policy,
            true,
            true,
            "unmounted",
        )
        .unwrap();
        assert_eq!(report.failures.failures[0].operation, "read-diagnostics");
    }
    #[test]
    fn exports_redact_tokens_and_sensitive_lines() {
        let output = redact_text(
            "normal\nLGM_SESSION_TOKEN=private\nauth access_token=secret\nknown-session-id",
            "known-session-id",
        );
        assert!(!output.contains("private"));
        assert!(!output.contains("secret"));
        assert!(!output.contains("known-session-id"));
        assert!(output.contains("normal"));
    }
}
