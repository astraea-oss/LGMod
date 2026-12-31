//! What programs that LGMod starts must not inherit from it.
use std::process::Command;

/// A CurseForge API key for the daemon alone; see `docs/minecraft/modpacks.md`.
pub const CURSEFORGE_API_KEY: &str = "LGMOD_CURSEFORGE_API_KEY";
const SECRETS: [&str; 1] = [CURSEFORGE_API_KEY];
/// Java adds these to the arguments LGMod chose.
const JAVA_OPTIONS: [&str; 3] = ["JAVA_TOOL_OPTIONS", "_JAVA_OPTIONS", "JDK_JAVA_OPTIONS"];
/// These load other code. A game keeps them, because overlays need them.
const LOADED_CODE: [&str; 3] = ["CLASSPATH", "LD_LIBRARY_PATH", "LD_PRELOAD"];

fn remove<'a>(command: &'a mut Command, names: &[&str]) -> &'a mut Command {
    for name in names {
        command.env_remove(name);
    }
    command
}
/// For every program that runs a game, or code of a mod or a loader.
pub fn without_secrets(command: &mut Command) -> &mut Command {
    remove(command, &SECRETS)
}
/// For the game's own Java.
pub fn for_game(command: &mut Command) -> &mut Command {
    remove(without_secrets(command), &JAVA_OPTIONS)
}
/// For Java that LGMod runs for itself.
pub fn for_tool(command: &mut Command) -> &mut Command {
    remove(for_game(command), &LOADED_CODE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_gets_neither_the_key_nor_what_changes_java() {
        let seen = |prepare: fn(&mut Command) -> &mut Command| {
            let mut command = Command::new("/usr/bin/env");
            for name in SECRETS.iter().chain(&JAVA_OPTIONS).chain(&LOADED_CODE) {
                command.env(name, "");
            }
            let output = prepare(&mut command).output().unwrap();
            assert!(output.status.success());
            let output = String::from_utf8(output.stdout).unwrap();
            let has = |names: &[&str]| {
                names
                    .iter()
                    .filter(|name| output.lines().any(|line| line == format!("{name}=")))
                    .count()
            };
            (has(&SECRETS), has(&JAVA_OPTIONS), has(&LOADED_CODE))
        };
        assert_eq!(seen(without_secrets), (0, 3, 3));
        assert_eq!(seen(for_game), (0, 0, 3));
        assert_eq!(seen(for_tool), (0, 0, 0));
    }
}
