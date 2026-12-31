//! LGMod's own runtime overrides for one Minecraft Instance. Native instances
//! keep them in `instance.json`; external ones in their workspace document, never
//! in the launcher's files.
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::{os::unix::ffi::OsStrExt, path::PathBuf};

/// Every unset field means "choose automatically".
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RuntimeSettings {
    pub java_path: Option<PathBuf>,
    pub min_memory_mb: Option<u32>,
    pub max_memory_mb: Option<u32>,
    /// One entry per process argument, in order.
    pub jvm_arguments: Vec<String>,
    pub window: Option<WindowSize>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WindowSize {
    pub width: u32,
    pub height: u32,
}

const MEMORY_MB: std::ops::RangeInclusive<u32> = 256..=1024 * 1024;
const WINDOW: std::ops::RangeInclusive<u32> = 100..=16384;
/// `java` options whose value may be the next argument.
const VALUE_OPTIONS: [&str; 6] = [
    "--add-opens",
    "--add-exports",
    "--add-reads",
    "--add-modules",
    "--limit-modules",
    "--patch-module",
];
/// These replace what the launch itself has to supply.
const LAUNCH_OPTIONS: [&str; 7] = [
    "-jar",
    "-cp",
    "-classpath",
    "--class-path",
    "-m",
    "--module",
    "--source",
];

/// Java writes these files itself, wherever it is told to. They can hold the
/// command line or the game's memory, and with them the account's token, which
/// LGMod only removes from the places it knows.
fn writes_elsewhere(argument: &str) -> bool {
    let name = argument.split('=').next().unwrap_or(argument);
    match name {
        "-XX:ErrorFile"
        | "-XX:HeapDumpPath"
        | "-XX:+HeapDumpOnOutOfMemoryError"
        | "-XX:+HeapDumpBeforeFullGC"
        | "-XX:+HeapDumpAfterFullGC"
        | "-XX:LogFile"
        | "-XX:+LogVMOutput"
        | "-XX:+LogCompilation"
        | "-XX:+UsePerfData"
        | "-XX:+PerfDataSaveToFile"
        | "-XX:PerfDataSaveFile"
        | "-XX:StartFlightRecording"
        | "-XX:FlightRecorderOptions"
        // These read more options from a file.
        | "-XX:Flags"
        | "-XX:VMOptionsFile" => true,
        _ if name.starts_with("-XX:StartFlightRecording:")
            || name.starts_with("-XX:FlightRecorderOptions:")
            || name.starts_with("-Xloggc:") =>
        {
            true
        }
        // -Xlog:<what>:<where>:..., on the console without <where>.
        _ if argument.starts_with("-Xlog:") => {
            let place = argument.split(':').nth(2).unwrap_or_default();
            !matches!(place, "" | "stdout" | "stderr")
        }
        _ => false,
    }
}

/// The first argument that would make Java write reports to a place where
/// LGMod does not remove the account's token.
pub fn unchecked_output(arguments: &[String]) -> Option<&str> {
    arguments
        .iter()
        .map(String::as_str)
        .find(|argument| writes_elsewhere(argument))
}

impl RuntimeSettings {
    /// Apart from [`Self::validate`], so that an instance that already has such
    /// an argument can still be opened and changed.
    pub fn ensure_checked_output(&self) -> Result<()> {
        if let Some(argument) = unchecked_output(&self.jvm_arguments) {
            bail!(
                "Remove the JVM argument {argument}: Java would write a file that can contain your sign-in token, where LGMod does not remove it"
            );
        }
        Ok(())
    }
    pub fn validate(&self) -> Result<()> {
        if let Some(java) = &self.java_path
            && (!java.is_absolute()
                || java.as_os_str().len() > 4096
                || java.as_os_str().as_bytes().iter().any(u8::is_ascii_control))
        {
            bail!("Java must be an absolute path to a java executable");
        }
        if [self.min_memory_mb, self.max_memory_mb]
            .into_iter()
            .flatten()
            .any(|value| !MEMORY_MB.contains(&value))
        {
            bail!("Memory must be between 256 MB and 1 TB");
        }
        if let (Some(min), Some(max)) = (self.min_memory_mb, self.max_memory_mb)
            && min > max
        {
            bail!("Minimum memory is larger than the maximum");
        }
        if let Some(window) = self.window
            && (!WINDOW.contains(&window.width) || !WINDOW.contains(&window.height))
        {
            bail!("Window size must be between 100 and 16384 pixels");
        }
        validate_arguments(&self.jvm_arguments)
    }
}

fn validate_arguments(arguments: &[String]) -> Result<()> {
    if arguments.len() > 256 {
        bail!("Use at most 256 JVM arguments");
    }
    let mut awaiting_value: Option<&str> = None;
    for argument in arguments {
        if argument.len() > 4096 || argument.chars().any(char::is_control) {
            bail!("JVM arguments must be under 4096 bytes and contain no control characters");
        }
        if awaiting_value.take().is_some() && !argument.is_empty() && !argument.starts_with('-') {
            continue;
        }
        // java treats the first other word as the main class and @file as more
        // arguments, which would replace Minecraft's own.
        if !argument.starts_with('-') {
            bail!("JVM argument \u{201c}{argument}\u{201d} must start with a dash");
        }
        if ["-Xmx", "-Xms"]
            .iter()
            .any(|flag| argument.starts_with(flag))
        {
            bail!("Use the memory settings instead of {argument}");
        }
        let name = argument.split('=').next().unwrap_or(argument);
        if LAUNCH_OPTIONS.contains(&name) {
            bail!("{name} is chosen by LGMod and cannot be overridden");
        }
        if VALUE_OPTIONS.contains(&argument.as_str()) {
            awaiting_value = Some(argument);
        }
    }
    if let Some(option) = awaiting_value {
        bail!("{option} needs a value");
    }
    Ok(())
}

/// Installed memory, for choosing sensible limits. `None` when unknown.
pub fn system_memory_mb() -> Option<u64> {
    std::fs::read_to_string("/proc/meminfo")
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("MemTotal:"))?
        .split_whitespace()
        .next()?
        .parse::<u64>()
        .ok()
        .map(|kib| kib / 1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arguments(values: &[&str]) -> RuntimeSettings {
        RuntimeSettings {
            jvm_arguments: values.iter().map(|v| (*v).to_owned()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn settings_accept_partial_overrides_and_multi_part_java_options() {
        RuntimeSettings::default().validate().unwrap();
        RuntimeSettings {
            java_path: Some("/opt/java 21/bin/java".into()),
            min_memory_mb: Some(1024),
            max_memory_mb: Some(4096),
            jvm_arguments: vec![
                "-XX:+UseG1GC".into(),
                "-Dname=a value".into(),
                "--add-opens".into(),
                "java.base/java.lang=ALL-UNNAMED".into(),
            ],
            window: Some(WindowSize {
                width: 1920,
                height: 1080,
            }),
        }
        .validate()
        .unwrap();
        RuntimeSettings {
            min_memory_mb: Some(8192),
            ..Default::default()
        }
        .validate()
        .unwrap();
    }

    #[test]
    fn java_may_not_write_reports_where_nobody_removes_the_token() {
        for refused in [
            "-XX:ErrorFile=/tmp/hs.log",
            "-XX:HeapDumpPath=/tmp",
            "-XX:+HeapDumpOnOutOfMemoryError",
            "-XX:StartFlightRecording",
            "-XX:StartFlightRecording:filename=/tmp/x.jfr",
            "-XX:Flags=/tmp/flags",
            "-Xloggc:/tmp/gc.log",
            "-Xlog:all:file=/tmp/all.log",
            "-Xlog:gc:gc.log",
            "-XX:+LogCompilation",
            "-XX:+UsePerfData",
            "-XX:+PerfDataSaveToFile",
        ] {
            let settings = arguments(&["-XX:+UseG1GC", refused]);
            settings.validate().unwrap();
            let error = settings.ensure_checked_output().unwrap_err().to_string();
            assert!(error.contains(refused), "{error}");
        }
        arguments(&[
            "-XX:+UseZGC",
            "-Xlog:gc*",
            "-Xlog:gc:stderr:time",
            "-XX:-HeapDumpOnOutOfMemoryError",
            "-Dmod.log=/tmp/x",
        ])
        .ensure_checked_output()
        .unwrap();
    }

    #[test]
    fn settings_reject_values_java_or_the_launcher_would_misread() {
        let memory = |min, max| RuntimeSettings {
            min_memory_mb: min,
            max_memory_mb: max,
            ..Default::default()
        };
        let window = |width, height| RuntimeSettings {
            window: Some(WindowSize { width, height }),
            ..Default::default()
        };
        let java = |path: &str| RuntimeSettings {
            java_path: Some(path.into()),
            ..Default::default()
        };
        for (settings, reason) in [
            (memory(Some(4096), Some(2048)), "larger than the maximum"),
            (memory(None, Some(16)), "between 256 MB"),
            (memory(Some(u32::MAX), None), "between 256 MB"),
            (window(0, 1080), "Window size"),
            (window(1920, 100_000), "Window size"),
            (java("bin/java"), "absolute"),
            (java("/bin/ja\nva"), "absolute"),
            (arguments(&["-Xmx4G"]), "memory settings"),
            (arguments(&["-Xms512m"]), "memory settings"),
            (arguments(&["net.example.Main"]), "must start with"),
            (arguments(&["-XX:+UseG1GC", "stray"]), "must start with"),
            (arguments(&["@/tmp/arguments"]), "must start with"),
            (arguments(&["-jar"]), "chosen by LGMod"),
            (arguments(&["-cp"]), "chosen by LGMod"),
            (arguments(&["--class-path=/x"]), "chosen by LGMod"),
            (arguments(&["--add-opens"]), "needs a value"),
            (arguments(&["-Da=b\0"]), "control characters"),
            (arguments(&[""]), "must start with"),
            (arguments(&["-a"; 257]), "at most 256"),
        ] {
            let error = settings.validate().unwrap_err().to_string();
            assert!(error.contains(reason), "{settings:?}: {error}");
        }
    }
}
