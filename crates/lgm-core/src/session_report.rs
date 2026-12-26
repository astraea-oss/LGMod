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

fn plugin_loaded(lines: &[&str], destination: &str) -> bool {
    let destination = destination.replace('\\', "/").to_ascii_lowercase();
    let mut loading = false;
    for line in lines {
        let text = line.replace('\\', "/").to_ascii_lowercase();
        if text.contains("loading plugin from") {
            loading = text.contains(&destination);
        } else if loading && text.contains("has been loaded") {
            return true;
        }
    }
    false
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crash: Option<crate::crash::CrashEvidence>,
    #[serde(default)]
    pub graceful_shutdown: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub worker_attempts: Vec<crate::worker::Observation>,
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
        let mut cet_log_completeness = None;
        let mut candidates = Vec::new();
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
            candidates.push((path, entry.path().to_path_buf()));
        }
        // Reserve the budget for compiler/framework evidence before optional
        // per-mod logs. Empty sandbox logs must never evict the compiler.
        candidates.sort_by_key(|(path, _)| {
            let game = policy.mount_prefix.join(path);
            let priority = if game.starts_with("r6/logs") {
                0
            } else if game.starts_with("red4ext/logs") {
                1
            } else if game
                == Path::new("bin/x64/plugins/cyber_engine_tweaks/cyber_engine_tweaks.log")
                || game == Path::new("bin/x64/plugins/cyber_engine_tweaks/scripting.log")
            {
                2
            } else if game.starts_with("red4ext/plugins") {
                3
            } else {
                4
            };
            (priority, game)
        });
        for (path, source) in candidates.into_iter().take(64) {
            let mut file = File::open(source)?;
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
            if policy.mount_prefix.join(&path)
                == Path::new("bin/x64/plugins/cyber_engine_tweaks/cyber_engine_tweaks.log")
            {
                cet_log_completeness = Some((size, bytes.last() == Some(&b'\n')));
            }
            head.extend(bytes);
            logs.push(LogExcerpt {
                path,
                text: String::from_utf8_lossy(&head).into_owned(),
            });
        }
        if let Some((bytes, ends_with_newline)) = cet_log_completeness {
            logs.push(LogExcerpt {
                path: "[CET log completeness]".into(),
                text: serde_json::to_string_pretty(&serde_json::json!({
                    "bytes": bytes,
                    "ends_with_newline": ends_with_newline,
                    "note": "An incomplete or buffered log is not proof of initialization failure. Only explicit markers establish initialization."
                }))?,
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
                .filter(|log| {
                    let path = policy.mount_prefix.join(&log.path);
                    if name == "RED4ext" {
                        path.parent() == Some(Path::new(folder))
                            && path
                                .file_name()
                                .and_then(|n| n.to_str())
                                .is_some_and(|n| n.to_ascii_lowercase().starts_with("red4ext"))
                    } else {
                        path.parent() == Some(Path::new(folder))
                    }
                })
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
                    if name == "CET" {
                        cet_log_completeness.map(|(bytes, complete)| format!(
                            "Initialization marker absent; CET log contains {bytes} bytes{}. Incomplete logging is not proof of failed startup",
                            if complete { "" } else { " and ends mid-line" }
                        )).unwrap_or_else(|| "No positive initialization evidence; missing/empty logs are not success".into())
                    } else {
                        "No positive initialization evidence; missing/empty logs are not success"
                            .into()
                    },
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
                    "input_loader" => "Input Loader",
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
                }) || plugin_loaded(&lines, destination);
                let plugin_folder = path.parent().unwrap_or(path);
                let own_error = logs
                    .iter()
                    .filter(|log| {
                        policy
                            .mount_prefix
                            .join(&log.path)
                            .starts_with(plugin_folder)
                            || policy.mount_prefix.join(&log.path)
                                == Path::new(&format!("red4ext/logs/{name}.log"))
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
                        || name == "input_loader"
                            && policy.mount_prefix.join(&failure.path) == Path::new("r6/input")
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
                } else if let Some(line) = error {
                    ("failed", (*line).to_owned())
                } else if let Some(line) = own_error {
                    ("failed", line.into())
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
            .any(|framework| framework.state == "unknown")
        {
            "Game launch tracked; framework initialization remains unconfirmed"
        } else if !game_started {
            "No verified game process observed"
        } else {
            "Framework initialization evidence found; verify dependent mod behavior in-game"
        }
        .into();
        let mut report = Self {
            exit_status: None,
            crash: None,
            graceful_shutdown: false,
            worker_attempts: vec![],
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
        };
        report.refresh_diagnostics();
        Ok(report)
    }

    /// Reinterpret retained evidence without changing the recorded session outcome.
    /// TweakXL can reject individual tweaks and still finish its startup work.
    pub fn refresh_diagnostics(&mut self) {
        let tweak_logs = self
            .logs
            .iter()
            .filter(|log| {
                let path = log.path.to_string_lossy().replace('\\', "/");
                path.starts_with("red4ext/plugins/TweakXL/")
            })
            .collect::<Vec<_>>();
        let completed_with_errors = tweak_logs.iter().any(|log| {
            log.text.contains("Import completed.") && log.text.contains("Execution completed.")
        }) && !tweak_logs
            .iter()
            .any(|log| log.text.to_ascii_lowercase().contains("[critical"));
        let loader_lines = self
            .logs
            .iter()
            .filter(|log| {
                log.path
                    .to_string_lossy()
                    .replace('\\', "/")
                    .starts_with("red4ext/logs/")
            })
            .flat_map(|log| log.text.lines())
            .collect::<Vec<_>>();
        let loaded = loader_lines
            .iter()
            .any(|line| line.contains("TweakXL (version:") && line.contains("has been loaded"))
            && !loader_lines.iter().any(|line| {
                line.contains("TweakXL")
                    && (line.contains("Could not load")
                        || line.contains("did not initialize")
                        || line.contains("incompatible"))
            });
        if completed_with_errors && loaded {
            for framework in &mut self.frameworks {
                // A load failure or denied filesystem operation must stay failed.
                if framework.name == "TweakXL"
                    && framework.state == "failed"
                    && !self
                        .failures
                        .failures
                        .iter()
                        .any(|failure| failure.owner == framework.owner)
                    && framework.evidence.to_ascii_lowercase().contains("[error")
                    && self.logs.iter().any(|log| {
                        log.path
                            .to_string_lossy()
                            .replace('\\', "/")
                            .starts_with("red4ext/plugins/TweakXL/")
                            && log.text.lines().any(|line| line == framework.evidence)
                    })
                {
                    framework.state = "loaded_with_errors".into();
                }
            }
        }
        if self.summary
            == "Framework startup or script compilation failed; inspect framework evidence and logs"
            && !self
                .frameworks
                .iter()
                .any(|framework| framework.state == "failed")
            && self
                .frameworks
                .iter()
                .any(|framework| framework.state == "loaded_with_errors")
        {
            self.summary = "TweakXL loaded and completed tweak processing, but reported errors in mod tweaks; inspect its logs".into();
        }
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
                if (rule.id.starts_with("cet-mod-")
                    || rule.id.starts_with("owned-settings-")
                        && rule
                            .path
                            .starts_with("bin/x64/plugins/cyber_engine_tweaks/mods"))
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
                && !self
                    .failures
                    .failures
                    .iter()
                    .any(|failure| &failure.owner == owner)
        });
        if self
            .frameworks
            .iter()
            .any(|framework| framework.name == "redscript" && framework.state == "initialized")
        {
            for rule in &policy.rules {
                if rule.id.starts_with("owned-settings-")
                    && rule.category == "settings"
                    && rule.path.starts_with("r6/scripts")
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
        owners
    }

    /// A completed framework shutdown is positive application-level evidence
    /// when Wine's process status was reaped before the monitor could read it.
    /// A crash, explicit failed process exit or failed worker always overrides it.
    pub fn shutdown_confirmed(&self) -> bool {
        self.logs.iter().any(|log| {
            let name = log
                .path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            name.to_ascii_lowercase().starts_with("red4ext")
                && log
                    .path
                    .parent()
                    .is_some_and(|p| p.ends_with("red4ext/logs"))
                && log
                    .text
                    .to_ascii_lowercase()
                    .contains("red4ext has been shut down")
        })
    }
}

pub fn redact_text(text: &str, session_token: &str) -> String {
    crate::credentials::redact_credentials(text)
        .lines()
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
    #[test]
    fn compiler_and_main_framework_evidence_survive_many_optional_logs() {
        use super::*;
        let temp = tempfile::tempdir().unwrap();
        let output = temp.path().join("output");
        for root in [
            "r6/logs",
            "red4ext/logs",
            "bin/x64/plugins/cyber_engine_tweaks/mods/optional",
        ] {
            fs::create_dir_all(output.join(root)).unwrap();
        }
        for i in 0..100 {
            fs::write(
                output.join(format!(
                    "bin/x64/plugins/cyber_engine_tweaks/mods/optional/{i}.log"
                )),
                "",
            )
            .unwrap();
        }
        fs::write(
            output.join("r6/logs/redscript_rCURRENT.log"),
            "[INFO] Compilation complete\nOutput successfully saved\n",
        )
        .unwrap();
        fs::write(output.join("red4ext/logs/red4ext.log"), "RED4ext has been successfully initialized\nInput Loader (version: 0.1.1) has been loaded\nRED4ext has been shut down\n").unwrap();
        fs::write(
            output.join("red4ext/logs/input_loader.log"),
            "[error] Directory could not be read\n",
        )
        .unwrap();
        let policy = WritePolicy {
            version: 7,
            game_build: "42".into(),
            baseline: "baseline".into(),
            mount_prefix: "".into(),
            rules: vec![crate::policy::WriteRule {
                id: "red4ext-config".into(),
                path: "red4ext/config.ini".into(),
                subtree: false,
                extensions: vec![],
                category: "settings".into(),
                owner: "framework".into(),
                compatibility: "version".into(),
                operations: vec!["write".into()],
            }],
            inputs: vec![
                crate::policy::PolicyInput {
                    owner: "compiler".into(),
                    name: "redscript".into(),
                    version: "v1".into(),
                    destinations: vec!["engine/tools/scc.exe".into()],
                },
                crate::policy::PolicyInput {
                    owner: "input".into(),
                    name: "Input Loader".into(),
                    version: "v1".into(),
                    destinations: vec!["red4ext/plugins/input_loader/input_loader.dll".into()],
                },
            ],
        };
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
        assert_eq!(
            report
                .frameworks
                .iter()
                .find(|f| f.name == "RED4ext")
                .unwrap()
                .state,
            "initialized"
        );
        assert_eq!(
            report
                .frameworks
                .iter()
                .find(|f| f.name == "redscript")
                .unwrap()
                .state,
            "initialized"
        );
        assert_eq!(
            report
                .frameworks
                .iter()
                .find(|f| f.owner == "input")
                .unwrap()
                .state,
            "failed"
        );
        assert!(
            report.confirmed_owners(&policy).contains("framework"),
            "an unrelated plugin failure must not discard healthy settings"
        );
        assert!(report.shutdown_confirmed());
    }
    use super::*;
    use crate::policy::WriteRule;
    #[test]
    fn tweak_errors_with_completed_processing_do_not_claim_startup_failed() {
        let temp = tempfile::tempdir().unwrap();
        let output = temp.path().join("output");
        fs::create_dir_all(output.join("red4ext/logs")).unwrap();
        fs::create_dir_all(output.join("red4ext/plugins/TweakXL")).unwrap();
        let policy = WritePolicy {
            version: 7,
            game_build: "42".into(),
            baseline: "baseline".into(),
            mount_prefix: "".into(),
            rules: vec![],
            inputs: vec![crate::policy::PolicyInput {
                owner: "tweakxl".into(),
                name: "TweakXL".into(),
                version: "1.12.0".into(),
                destinations: vec!["red4ext/plugins/TweakXL/TweakXL.dll".into()],
            }],
        };
        let error = "[error] Cannot modify Items.scorpion_combat_tshirt_trauma_Iconic.statModifiers, it's not an array.";
        let loaded = "TweakXL (version: 1.12.0) has been loaded";
        for (loader, completion, expected) in [
            (
                loaded,
                "Import completed.\nExecution completed.",
                "loaded_with_errors",
            ),
            (loaded, "Import completed.", "failed"),
            (
                "Loading plugin from TweakXL.dll",
                "Import completed.\nExecution completed.",
                "failed",
            ),
            (
                "TweakXL (version: 1.12.0) has been loaded\nCould not load TweakXL: incompatible",
                "Import completed.\nExecution completed.",
                "failed",
            ),
            (
                loaded,
                "Import completed.\nExecution completed.\n[critical] Fatal startup error",
                "failed",
            ),
        ] {
            fs::write(output.join("red4ext/logs/red4ext.log"), loader).unwrap();
            fs::write(
                output.join("red4ext/plugins/TweakXL/TweakXL.log"),
                format!("{error}\n{completion}\n"),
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
            assert_eq!(report.frameworks[0].state, expected);
            if expected == "loaded_with_errors" {
                assert_eq!(report.frameworks[0].evidence, error);
                assert!(
                    !report
                        .summary
                        .contains("startup or script compilation failed")
                );
                // Old saved reports are corrected in memory, keeping their
                // process/crash/cleanup evidence and original file intact.
                let mut retained: SessionReport =
                    serde_json::from_str(&serde_json::to_string(&report).unwrap()).unwrap();
                retained.frameworks[0].state = "failed".into();
                retained.summary = "Framework startup or script compilation failed; inspect framework evidence and logs".into();
                retained.graceful_shutdown = true;
                retained.exit_status = Some("unknown".into());
                retained.refresh_diagnostics();
                assert_eq!(retained.frameworks[0].state, expected);
                assert_eq!(retained.summary, report.summary);
                assert!(retained.graceful_shutdown);
                assert_eq!(retained.exit_status.as_deref(), Some("unknown"));
                assert_eq!(retained.cleanup, "unmounted");
                retained.summary =
                    "Cyberpunk crashed; settings from this session were quarantined".into();
                retained.refresh_diagnostics();
                assert!(retained.summary.starts_with("Cyberpunk crashed"));
                // Older collectors preferred the plugin log error over an
                // explicit load failure. Do not downgrade that failure either.
                retained.frameworks[0].state = "failed".into();
                retained.logs.push(LogExcerpt {
                    path: "red4ext/logs/red4ext-extra.log".into(),
                    text: "TweakXL is incompatible with the current patch".into(),
                });
                retained.refresh_diagnostics();
                assert_eq!(retained.frameworks[0].state, "failed");
            }
        }
    }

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

    #[test]
    fn reports_redact_minecraft_launch_credentials() {
        let output = redact_text(
            "Launching --username Steve --accessToken mc-private --version 1.21\n--session token:legacy-private:uuid\njwt eyJh.eyJz.c2ln done",
            "",
        );
        for token in ["mc-private", "legacy-private", "eyJ"] {
            assert!(!output.contains(token), "{output}");
        }
        assert!(output.contains("--username Steve"));
        assert!(output.contains("--version 1.21"));
    }

    #[test]
    fn incomplete_cet_log_reports_completeness_without_claiming_startup_failure() {
        let temp = tempfile::TempDir::new().unwrap();
        let output = temp.path().join("output");
        let folder = output.join("bin/x64/plugins/cyber_engine_tweaks");
        fs::create_dir_all(&folder).unwrap();
        let policy = WritePolicy {
            version: 6,
            game_build: "1".into(),
            baseline: "base".into(),
            mount_prefix: "".into(),
            inputs: vec![],
            rules: vec![WriteRule {
                id: "cet-config.json".into(),
                path: "bin/x64/plugins/cyber_engine_tweaks/config.json".into(),
                subtree: false,
                extensions: vec![],
                owner: "cet".into(),
                compatibility: "1".into(),
                category: "settings".into(),
                operations: vec!["write".into()],
            }],
        };
        let log = folder.join("cyber_engine_tweaks.log");
        fs::write(&log, vec![b'x'; 4096]).unwrap();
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
        assert!(
            report.frameworks[0]
                .evidence
                .contains("4096 bytes and ends mid-line")
        );
        assert!(report.confirmed_owners(&policy).is_empty());
        assert!(
            report
                .logs
                .iter()
                .any(|log| log.path == Path::new("[CET log completeness]"))
        );
        fs::write(&log, b"LuaVM: Initialization finished!\n").unwrap();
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
        assert!(report.confirmed_owners(&policy).contains("cet"));
    }
}
