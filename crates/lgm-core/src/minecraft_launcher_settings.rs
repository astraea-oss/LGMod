//! What another launcher would have applied when starting its own instance.
//! Read-only: LGMod uses these where it has no setting of its own, and says
//! which of them it leaves out.
use crate::{
    minecraft_instance::{MinecraftInstance, Origin},
    minecraft_runtime::{RuntimeSettings, WindowSize, unchecked_output},
    prism,
};
use anyhow::{Result, bail};
use std::{collections::BTreeMap, path::PathBuf};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LauncherSettings {
    pub runtime: RuntimeSettings,
    /// What a direct launch does differently, for the user to know.
    pub notes: Vec<String>,
}

/// CurseForge's own settings are not in the instance, so they are not used.
pub fn read(instance: &MinecraftInstance) -> Result<LauncherSettings> {
    match instance.origin() {
        Origin::Prism => Ok(from_prism(&prism::settings_text(
            &instance.instance_directory,
        )?)),
        Origin::Native | Origin::CurseForge => Ok(LauncherSettings::default()),
    }
}

/// Why LGMod cannot reproduce this instance by itself, if it cannot.
pub fn direct_launch_problem(instance: &MinecraftInstance) -> Result<Option<String>> {
    if instance.origin() != Origin::Prism {
        return Ok(None);
    }
    for uid in prism::enabled_components(&instance.instance_directory)? {
        // Prism replaces the component's official definition with this file.
        if instance
            .instance_directory
            .join("patches")
            .join(format!("{uid}.json"))
            .symlink_metadata()
            .is_ok()
        {
            return Ok(Some(format!(
                "The component {uid} was customized in Prism, which only Prism can start"
            )));
        }
    }
    Ok(None)
}

/// The quoting of Qt's settings files.
fn unquoted(value: &str) -> String {
    let Some(inner) = value
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
    else {
        return value.to_owned();
    };
    let mut result = String::new();
    let mut characters = inner.chars();
    while let Some(character) = characters.next() {
        result.push(match character {
            '\\' => match characters.next() {
                Some('n' | 'r' | 't') => ' ',
                Some(other) => other,
                None => '\\',
            },
            other => other,
        });
    }
    result
}

fn values(text: &str) -> BTreeMap<&str, String> {
    let mut general = false;
    let mut values = BTreeMap::new();
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            general = line == "[General]";
        } else if general && let Some((key, value)) = line.split_once('=') {
            values.insert(key.trim(), unquoted(value.trim()));
        }
    }
    values
}

/// Splits like a shell, as Prism does. Fails on an unfinished quote.
fn arguments(line: &str) -> Result<Vec<String>> {
    let mut result = Vec::new();
    let mut current: Option<String> = None;
    let mut quote = None;
    let mut characters = line.chars();
    while let Some(character) = characters.next() {
        match (quote, character) {
            (Some(open), character) if character == open => quote = None,
            (None, '"' | '\'') => {
                quote = Some(character);
                current.get_or_insert_default();
            }
            (_, '\\') => match characters.next() {
                Some(next) => current.get_or_insert_default().push(next),
                None => bail!("they end with a backslash"),
            },
            (None, character) if character.is_whitespace() => result.extend(current.take()),
            (_, character) => current.get_or_insert_default().push(character),
        }
    }
    if quote.is_some() {
        bail!("a quote is not closed");
    }
    result.extend(current);
    Ok(result)
}

fn from_prism(text: &str) -> LauncherSettings {
    let values = values(text);
    let get = |key: &str| values.get(key).map(String::as_str).unwrap_or_default();
    // A value without its switch is Prism's remembered, unused input.
    let on = |key: &str| get(key) == "true";
    let mut settings = LauncherSettings::default();
    let mut adopt = |what: &str, change: &dyn Fn(&mut RuntimeSettings) -> Result<()>| {
        let mut changed = settings.runtime.clone();
        match change(&mut changed).and_then(|()| changed.validate()) {
            Ok(()) => settings.runtime = changed,
            Err(error) => settings.notes.push(format!(
                "{what} set in Prism cannot be used and is left out: {error:#}"
            )),
        }
    };
    if on("OverrideJavaLocation") && !on("AutomaticJava") && !get("JavaPath").is_empty() {
        adopt("The Java", &|runtime| {
            runtime.java_path = Some(PathBuf::from(get("JavaPath")));
            Ok(())
        });
    }
    if on("OverrideMemory") {
        adopt("The memory", &|runtime| {
            let memory = |key| get(key).parse::<u32>().ok().filter(|value| *value > 0);
            let (min, max) = (memory("MinMemAlloc"), memory("MaxMemAlloc"));
            // Prism also accepts them the wrong way round.
            (runtime.min_memory_mb, runtime.max_memory_mb) = match (min, max) {
                (Some(min), Some(max)) => (Some(min.min(max)), Some(min.max(max))),
                other => other,
            };
            Ok(())
        });
    }
    let mut refused = Vec::new();
    if on("OverrideJavaArgs") && !get("JvmArgs").is_empty() {
        let kept = arguments(get("JvmArgs")).map(|mut arguments| {
            while let Some(argument) = unchecked_output(&arguments).map(str::to_owned) {
                arguments.retain(|kept| *kept != argument);
                refused.push(argument);
            }
            arguments
        });
        adopt("The Java arguments", &|runtime| {
            runtime.jvm_arguments = match &kept {
                Ok(arguments) => arguments.clone(),
                Err(error) => bail!("{error:#}"),
            };
            Ok(())
        });
    }
    if on("OverrideWindow") && !on("LaunchMaximized") {
        adopt("The window size", &|runtime| {
            let size = |key| get(key).parse::<u32>().ok();
            if let (Some(width), Some(height)) =
                (size("MinecraftWinWidth"), size("MinecraftWinHeight"))
            {
                runtime.window = Some(WindowSize { width, height });
            }
            Ok(())
        });
    }
    if !refused.is_empty() {
        settings.notes.push(format!(
            "LGMod leaves out {} set in Prism: Java would write a file that can contain your sign-in token",
            refused.join(", ")
        ));
    }
    if on("OverrideCommands") {
        let commands: Vec<_> = [
            ("PreLaunchCommand", "pre-launch"),
            ("WrapperCommand", "wrapper"),
            ("PostExitCommand", "post-exit"),
        ]
        .into_iter()
        .filter(|(key, _)| !get(key).is_empty())
        .map(|(_, name)| name)
        .collect();
        if !commands.is_empty() {
            settings.notes.push(format!(
                "LGMod never runs the custom commands set in Prism ({})",
                commands.join(", ")
            ));
        }
    }
    if on("OverrideEnv") && !matches!(get("Env"), "" | "{}" | "@Invalid()") {
        settings
            .notes
            .push("LGMod does not use the environment variables set in Prism".into());
    }
    if on("OverrideWindow") && on("LaunchMaximized") {
        settings
            .notes
            .push("LGMod cannot start the game maximized, as set in Prism".into());
    }
    settings
}

impl RuntimeSettings {
    /// Fills in what is not set here. The two memory limits belong together.
    pub fn or(self, other: Self) -> Self {
        let own_memory = self.min_memory_mb.is_some() || self.max_memory_mb.is_some();
        let memory = if own_memory { &self } else { &other };
        Self {
            min_memory_mb: memory.min_memory_mb,
            max_memory_mb: memory.max_memory_mb,
            java_path: self.java_path.clone().or(other.java_path.clone()),
            window: self.window.or(other.window),
            jvm_arguments: if self.jvm_arguments.is_empty() {
                other.jvm_arguments
            } else {
                self.jvm_arguments
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn prism_settings_count_only_when_their_switch_is_on() {
        let all = "JavaPath=/opt/java/bin/java\nMinMemAlloc=4096\nMaxMemAlloc=1024\n\
            JvmArgs=\"-XX:+UseG1GC -Dname=\\\"two words\\\" '-Da=b c'\"\n\
            MinecraftWinWidth=1280\nMinecraftWinHeight=720\nPreLaunchCommand=rm -rf /\nEnv={\"A\":\"b\"}\n";
        assert_eq!(
            from_prism(&format!("[General]\n{all}")),
            LauncherSettings::default()
        );
        let switches = "OverrideJavaLocation=true\nOverrideMemory=true\nOverrideJavaArgs=true\n\
            OverrideWindow=true\nOverrideCommands=true\nOverrideEnv=true\n";
        // The same keys in another section mean something else.
        assert_eq!(
            from_prism(&format!("[UI]\n{switches}{all}")),
            LauncherSettings::default()
        );
        let settings = from_prism(&format!("[General]\n{switches}{all}"));
        assert_eq!(
            settings.runtime,
            RuntimeSettings {
                java_path: Some("/opt/java/bin/java".into()),
                min_memory_mb: Some(1024),
                max_memory_mb: Some(4096),
                jvm_arguments: vec![
                    "-XX:+UseG1GC".into(),
                    "-Dname=two words".into(),
                    "-Da=b c".into()
                ],
                window: Some(WindowSize {
                    width: 1280,
                    height: 720
                }),
            }
        );
        assert_eq!(settings.notes.len(), 2, "{:?}", settings.notes);
        assert!(
            settings.notes[0].contains("never runs the custom commands set in Prism (pre-launch)")
        );
        // Prism chose this Java by itself.
        let automatic = from_prism(&format!("[General]\nAutomaticJava=true\n{switches}{all}"));
        assert_eq!(automatic.runtime.java_path, None);
    }

    #[test]
    fn unusable_prism_settings_are_reported_and_do_not_affect_the_others() {
        let settings = from_prism(
            "[General]\nOverrideMemory=true\nMaxMemAlloc=2048\nOverrideJavaArgs=true\n\
             JvmArgs=-Xmx8G -XX:+UseZGC\nOverrideJavaLocation=true\nJavaPath=java\n",
        );
        assert_eq!(
            settings.runtime,
            RuntimeSettings {
                max_memory_mb: Some(2048),
                ..Default::default()
            }
        );
        assert_eq!(settings.notes.len(), 2, "{:?}", settings.notes);
    }

    #[test]
    fn java_reports_that_prism_sends_elsewhere_stay_in_the_game_folder() {
        let settings = from_prism(
            "[General]\nOverrideJavaArgs=true\n\
             JvmArgs=-XX:+UseZGC -XX:ErrorFile=/tmp/a.log -Da=b\n",
        );
        assert_eq!(settings.runtime.jvm_arguments, ["-XX:+UseZGC", "-Da=b"]);
        assert_eq!(settings.notes.len(), 1);
        assert!(settings.notes[0].contains("-XX:ErrorFile=/tmp/a.log"));
    }

    #[test]
    fn own_settings_win_over_the_launchers() {
        let own = RuntimeSettings {
            max_memory_mb: Some(2048),
            ..Default::default()
        };
        let other = RuntimeSettings {
            min_memory_mb: Some(4096),
            max_memory_mb: Some(8192),
            jvm_arguments: vec!["-Da=b".into()],
            ..Default::default()
        };
        let both = own.or(other);
        assert_eq!((both.min_memory_mb, both.max_memory_mb), (None, Some(2048)));
        assert_eq!(both.jvm_arguments, ["-Da=b"]);
    }

    #[test]
    fn customized_components_need_prism() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("pack");
        fs::create_dir_all(directory.join("minecraft")).unwrap();
        fs::create_dir_all(directory.join("patches")).unwrap();
        fs::write(directory.join("instance.cfg"), "[General]\n").unwrap();
        fs::write(directory.join("mmc-pack.json"), br#"{"formatVersion":1,"components":[{"uid":"net.minecraft","version":"1.21.1"},{"uid":"org.lwjgl3","version":"3","disabled":true}]}"#).unwrap();
        let instance = crate::prism::read_instance(&directory, "pack").unwrap();
        // Left over from a removed or switched-off component.
        for unused in ["org.lwjgl3", "something.else"] {
            fs::write(directory.join(format!("patches/{unused}.json")), "{}").unwrap();
        }
        assert_eq!(direct_launch_problem(&instance).unwrap(), None);
        fs::write(directory.join("patches/net.minecraft.json"), "{}").unwrap();
        let problem = direct_launch_problem(&instance).unwrap().unwrap();
        assert!(problem.contains("net.minecraft"), "{problem}");
    }
}
