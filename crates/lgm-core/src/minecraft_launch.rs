//! Turns a version's requirements and an instance's settings into the exact
//! Java command, which a session plan freezes. The account's access token is the
//! one thing left out: plans keep [`ACCESS_TOKEN`] in its place, and the session
//! worker fills it in just before starting Java.
use crate::{
    credentials::Secret,
    extract::{Limits, Tree},
    minecraft_cache::{Cache, Resource},
    minecraft_profile::Requirements,
    minecraft_runtime::RuntimeSettings,
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

/// Stands for the access token in frozen plans.
pub const ACCESS_TOKEN: &str = "${auth_access_token}";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DirectLaunch {
    pub java: PathBuf,
    pub java_major: u32,
    pub jvm_arguments: Vec<String>,
    pub main_class: String,
    /// The only arguments that may contain [`ACCESS_TOKEN`].
    pub game_arguments: Vec<String>,
    /// Jars whose shared libraries go into `natives_directory`.
    pub natives: Vec<NativeJar>,
    /// Belongs to this session alone, so an interrupted extraction or a
    /// changed library never affects another launch.
    pub natives_directory: PathBuf,
    /// For versions that read their assets from the game folder. The session
    /// adds the missing ones, while it holds the instance's reservation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resources: Vec<Resource>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NativeJar {
    pub jar: PathBuf,
    pub exclude: Vec<String>,
}

/// The player as the game sees them, without the token.
#[derive(Clone, Debug)]
pub struct Player {
    pub username: String,
    /// Without dashes.
    pub profile_id: String,
    pub client_id: String,
}

pub struct Launch<'a> {
    pub requirements: &'a Requirements,
    pub cache: &'a Cache,
    pub settings: &'a RuntimeSettings,
    pub player: &'a Player,
    pub java: &'a Path,
    pub java_major: u32,
    pub game_directory: &'a Path,
    /// The folder `${game_assets}` stands for: named assets, or the game's own
    /// resources in very old versions.
    pub named_assets: &'a Path,
    pub natives_directory: &'a Path,
    /// For versions whose metadata names one.
    pub log_configuration: Option<&'a Path>,
    pub resources: &'a [Resource],
}

fn text(path: &Path) -> Result<&str> {
    path.to_str()
        .with_context(|| format!("{} is not valid UTF-8", path.display()))
}

impl Launch<'_> {
    pub fn command(&self) -> Result<DirectLaunch> {
        let needs = self.requirements;
        let settings = self.settings;
        settings.ensure_checked_output()?;
        let libraries = self.cache.libraries();
        let mut class_path = Vec::new();
        for library in needs.libraries.iter().chain([&needs.client]) {
            let path = libraries.join(&library.path);
            ensure!(
                !text(&path)?.contains(':'),
                "Java cannot use a folder with a colon in its name: {}",
                libraries.display()
            );
            class_path.push(text(&path)?.to_owned());
        }
        let class_path = class_path.join(":");
        let assets = self.cache.assets();
        let (width, height) = settings.window.map_or_else(Default::default, |window| {
            (window.width.to_string(), window.height.to_string())
        });
        let legacy_session = format!("token:{ACCESS_TOKEN}:{}", self.player.profile_id);
        let game = |name: &str| -> Option<String> {
            Some(match name {
                "auth_player_name" => self.player.username.clone(),
                "auth_uuid" => self.player.profile_id.clone(),
                "auth_access_token" => ACCESS_TOKEN.into(),
                "auth_session" => legacy_session.clone(),
                "auth_xuid" => String::new(),
                "clientid" => self.player.client_id.clone(),
                "user_type" => "msa".into(),
                "user_properties" => "{}".into(),
                "resolution_width" => width.clone(),
                "resolution_height" => height.clone(),
                _ => return None,
            })
        };
        let paths = [
            ("version_name", needs.id.as_str()),
            ("version_type", needs.kind.as_str()),
            ("game_directory", text(self.game_directory)?),
            ("assets_root", text(&assets)?),
            ("assets_index_name", &needs.asset_index.id),
            ("game_assets", text(self.named_assets)?),
            ("natives_directory", text(self.natives_directory)?),
            ("classpath", &class_path),
            ("classpath_separator", ":"),
            ("library_directory", text(&libraries)?),
            ("launcher_name", "LGMod"),
            ("launcher_version", env!("CARGO_PKG_VERSION")),
        ];
        let common = |name: &str| {
            paths
                .iter()
                .find(|(known, _)| *known == name)
                .map(|(_, value)| (*value).to_owned())
        };

        let mut jvm_arguments = Vec::new();
        let memory_chosen = settings.min_memory_mb.is_some() || settings.max_memory_mb.is_some();
        // Mojang's suggestions step aside for the player's own arguments: a
        // second garbage collector would stop Java from starting.
        if settings.jvm_arguments.is_empty() {
            jvm_arguments.extend(
                needs
                    .default_user_jvm_arguments
                    .iter()
                    .filter(|argument| !(memory_chosen && argument.starts_with("-Xm")))
                    .cloned(),
            );
        }
        for (flag, value) in [
            ("-Xms", settings.min_memory_mb),
            ("-Xmx", settings.max_memory_mb),
        ] {
            jvm_arguments.extend(value.map(|megabytes| format!("{flag}{megabytes}M")));
        }
        if let (Some(logging), Some(path)) = (&needs.logging, self.log_configuration) {
            jvm_arguments.push(logging.argument.replace("${path}", text(path)?));
        }
        for argument in &needs.jvm_arguments {
            jvm_arguments.push(substitute(argument, common)?);
        }
        // Java would keep its command line, and with it the token, in a file
        // in /tmp that stays when the game is killed.
        jvm_arguments.push("-XX:-UsePerfData".into());
        // Last, so that they win over everything above.
        jvm_arguments.extend(settings.jvm_arguments.iter().cloned());

        Ok(DirectLaunch {
            java: self.java.to_owned(),
            java_major: self.java_major,
            jvm_arguments,
            main_class: needs.main_class.clone(),
            game_arguments: needs
                .game_arguments
                .iter()
                .map(|argument| substitute(argument, |name| common(name).or_else(|| game(name))))
                .collect::<Result<_>>()?,
            natives: needs
                .natives
                .iter()
                .map(|native| NativeJar {
                    jar: libraries.join(&native.library.path),
                    exclude: native.exclude.clone(),
                })
                .collect(),
            natives_directory: self.natives_directory.to_owned(),
            resources: self.resources.to_vec(),
        })
    }
}

/// Replaces `${name}` once each; values are never searched again. A name LGMod
/// does not know would reach the game as text, so it is an error.
fn substitute(argument: &str, value: impl Fn(&str) -> Option<String>) -> Result<String> {
    let mut result = String::with_capacity(argument.len());
    let mut rest = argument;
    while let Some(start) = rest.find("${") {
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else { break };
        let name = &after[..end];
        result.push_str(&rest[..start]);
        result.push_str(&value(name).with_context(|| {
            format!("This Minecraft version uses the launch value \u{201c}{name}\u{201d}, which LGMod does not support")
        })?);
        rest = &after[end + 1..];
    }
    result.push_str(rest);
    Ok(result)
}

impl DirectLaunch {
    /// All arguments for `java`, with the real token. Never store or log them.
    pub fn arguments(&self, access_token: &Secret) -> Vec<String> {
        self.jvm_arguments
            .iter()
            .chain([&self.main_class])
            .cloned()
            .chain(
                self.game_arguments
                    .iter()
                    .map(|argument| argument.replace(ACCESS_TOKEN, access_token.expose())),
            )
            .collect()
    }

    /// Java 8 has no argument files, so there the token is visible in the
    /// process list, as with every other launcher.
    pub fn supports_argument_file(&self) -> bool {
        self.java_major >= 9
    }

    /// Unpacks shared libraries for this session, and creates the folders the
    /// arguments mention below it.
    pub fn prepare_natives(&self) -> Result<()> {
        const LIMITS: Limits = Limits {
            entries: 4096,
            file_bytes: 256 << 20,
            total_bytes: 1 << 30,
        };
        let mut tree = Tree::create(&self.natives_directory, LIMITS)?;
        let mut seen = BTreeSet::new();
        for native in &self.natives {
            let file = crate::minecraft::plain_file(&native.jar, LIMITS.total_bytes)?;
            let mut archive = zip::ZipArchive::new(file)
                .with_context(|| format!("open {}", native.jar.display()))?;
            for index in 0..archive.len() {
                let mut entry = archive.by_index(index)?;
                let name = entry.name()?.into_owned();
                // Everything the game loads sits at the top.
                if !entry.is_file()
                    || name.contains('/')
                    || !name.contains(".so")
                    || native
                        .exclude
                        .iter()
                        .any(|prefix| name.starts_with(prefix.as_str()))
                    || !seen.insert(name.clone())
                {
                    continue;
                }
                tree.file(Path::new(&name), true, &mut entry, &mut || Ok(()))?;
            }
        }
        tree.finish()?;
        let below = format!("{}/", text(&self.natives_directory)?);
        for argument in &self.jvm_arguments {
            if let Some((_, folder)) = argument.split_once(&below) {
                let folder = Path::new(folder);
                crate::projection::validate_destination(text(folder)?)?;
                fs::create_dir_all(self.natives_directory.join(folder))?;
            }
        }
        Ok(())
    }
}

/// The contents of a Java `@file`, in which every argument is quoted.
pub fn argument_file(arguments: &[String]) -> Result<Vec<u8>> {
    let mut file = String::new();
    for argument in arguments {
        if argument.contains('\0') {
            bail!("A launch argument contains a null byte");
        }
        file.push('"');
        for character in argument.chars() {
            match character {
                '\\' => file.push_str("\\\\"),
                '"' => file.push_str("\\\""),
                '\n' => file.push_str("\\n"),
                '\r' => file.push_str("\\r"),
                character => file.push(character),
            }
        }
        file.push_str("\"\n");
    }
    Ok(file.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        minecraft_profile::{Environment, Profile},
        minecraft_runtime::WindowSize,
    };
    use std::io::Write;

    const TOKEN: &str = "a-real-looking-access-token";

    struct Fixture {
        temp: tempfile::TempDir,
        settings: RuntimeSettings,
    }
    impl Fixture {
        fn new(settings: RuntimeSettings) -> Self {
            Self {
                temp: tempfile::tempdir().unwrap(),
                settings,
            }
        }
        fn command(&self, metadata: &[u8]) -> Result<DirectLaunch> {
            self.launch(Profile::parse(metadata)?)
        }
        fn launch(&self, profile: Profile) -> Result<DirectLaunch> {
            // Paths with spaces must stay one argument.
            let data = self.temp.path().join("my data");
            crate::paths::secure_directory(&data).unwrap();
            let cache = Cache::open(&data).unwrap();
            let requirements = profile.requirements(Environment {
                architecture: "x86_64",
                custom_resolution: self.settings.window.is_some(),
            })?;
            Launch {
                requirements: &requirements,
                cache: &cache,
                settings: &self.settings,
                player: &Player {
                    username: "Steve".into(),
                    profile_id: "986dec87b7ec47ff89ff033fdb95c4b5".into(),
                    client_id: "client".into(),
                },
                java: Path::new("/java/bin/java"),
                java_major: 21,
                game_directory: Path::new("/games/my pack/minecraft"),
                named_assets: Path::new("/assets/virtual/legacy"),
                natives_directory: &data.join("natives"),
                log_configuration: requirements
                    .logging
                    .as_ref()
                    .map(|logging| cache.log_configuration(&logging.id))
                    .as_deref(),
                resources: &[],
            }
            .command()
        }
    }
    fn value<'a>(arguments: &'a [String], name: &str) -> &'a str {
        let index = arguments.iter().position(|a| a == name).unwrap();
        &arguments[index + 1]
    }
    const V1_6: &[u8] = include_bytes!("../tests/fixtures/minecraft/1.6.4.json");
    const V1_12: &[u8] = include_bytes!("../tests/fixtures/minecraft/1.12.2.json");
    const V1_21: &[u8] = include_bytes!("../tests/fixtures/minecraft/1.21.1.json");
    const V26: &[u8] = include_bytes!("../tests/fixtures/minecraft/26.3.json");

    #[test]
    fn modern_versions_get_every_value_and_the_players_settings() {
        let fixture = Fixture::new(RuntimeSettings {
            min_memory_mb: Some(1024),
            max_memory_mb: Some(4096),
            jvm_arguments: vec!["-XX:+UseG1GC".into()],
            window: Some(WindowSize {
                width: 1280,
                height: 720,
            }),
            ..Default::default()
        });
        let launch = fixture.command(V1_21).unwrap();
        let game = &launch.game_arguments;
        for (name, expected) in [
            ("--username", "Steve"),
            ("--version", "1.21.1"),
            ("--gameDir", "/games/my pack/minecraft"),
            ("--assetIndex", "17"),
            ("--uuid", "986dec87b7ec47ff89ff033fdb95c4b5"),
            ("--clientId", "client"),
            ("--xuid", ""),
            ("--userType", "msa"),
            ("--versionType", "release"),
            ("--width", "1280"),
            ("--height", "720"),
            ("--accessToken", ACCESS_TOKEN),
        ] {
            assert_eq!(value(game, name), expected, "{name}");
        }
        let jvm = &launch.jvm_arguments;
        assert_eq!(jvm[..2], ["-Xms1024M", "-Xmx4096M"]);
        assert_eq!(jvm[jvm.len() - 2..], ["-XX:-UsePerfData", "-XX:+UseG1GC"]);
        let class_path = value(jvm, "-cp").split(':').collect::<Vec<_>>();
        assert!(
            class_path
                .last()
                .unwrap()
                .ends_with("/my data/minecraft/libraries/com/mojang/minecraft/1.21.1/1.21.1.jar")
        );
        assert_eq!(class_path.len(), 4);
        assert!(jvm.iter().any(
            |a| a.starts_with("-Dlog4j.configurationFile=/") && a.ends_with("client-1.12.xml")
        ));
    }

    #[test]
    fn a_frozen_plan_never_holds_the_token_and_the_worker_puts_it_back() {
        let fixture = Fixture::new(RuntimeSettings::default());
        for (metadata, name, expected) in [
            (V1_21, "--accessToken", TOKEN.to_owned()),
            (
                V1_6,
                "--session",
                format!("token:{TOKEN}:986dec87b7ec47ff89ff033fdb95c4b5"),
            ),
        ] {
            let launch = fixture.command(metadata).unwrap();
            let arguments = launch.arguments(&Secret::new(TOKEN));
            assert_eq!(value(&arguments, name), expected);
            assert!(!serde_json::to_string(&launch).unwrap().contains(TOKEN));
        }
    }

    #[test]
    fn old_versions_get_a_class_path_and_assets_by_name() {
        let fixture = Fixture::new(RuntimeSettings::default());
        let launch = fixture.command(V1_6).unwrap();
        assert_eq!(
            value(&launch.game_arguments, "--assetsDir"),
            "/assets/virtual/legacy"
        );
        assert!(value(&launch.jvm_arguments, "-cp").contains("jopt-simple"));
        assert!(launch.jvm_arguments[0].starts_with("-Djava.library.path=/"));
        assert_eq!(launch.natives.len(), 1);
    }

    #[test]
    fn mojangs_suggested_jvm_arguments_never_compete_with_the_players() {
        let arguments = |settings| Fixture::new(settings).command(V26).unwrap().jvm_arguments;
        let automatic = arguments(RuntimeSettings::default());
        assert!(automatic.contains(&"-Xmx4G".into()) && automatic.contains(&"-XX:+UseZGC".into()));
        let memory = arguments(RuntimeSettings {
            max_memory_mb: Some(8192),
            ..Default::default()
        });
        let heap = |arguments: &[String]| {
            arguments
                .iter()
                .filter(|a| a.starts_with("-Xm"))
                .cloned()
                .collect::<Vec<_>>()
        };
        assert_eq!(heap(&memory), ["-Xmx8192M"]);
        assert!(memory.contains(&"-XX:+UseZGC".into()));
        let own = arguments(RuntimeSettings {
            jvm_arguments: vec!["-XX:+UseG1GC".into()],
            ..Default::default()
        });
        assert!(!own.contains(&"-XX:+UseZGC".into()) && heap(&own).is_empty());
    }

    #[test]
    fn fabric_and_quilt_start_minecraft_through_their_own_main_class() {
        for (minecraft, loader, main_class, jar) in [
            (
                V1_21,
                &include_bytes!("../tests/fixtures/minecraft/fabric-1.21.1.json")[..],
                "net.fabricmc.loader.impl.launch.knot.KnotClient",
                "/net/fabricmc/fabric-loader/0.20.1/fabric-loader-0.20.1.jar",
            ),
            (
                V26,
                &include_bytes!("../tests/fixtures/minecraft/quilt-26.3.json")[..],
                "org.quiltmc.loader.impl.launch.knot.KnotClient",
                "/org/quiltmc/quilt-loader/0.30.2/quilt-loader-0.30.2.jar",
            ),
        ] {
            let merged = Profile::parse(minecraft)
                .unwrap()
                .merge(Profile::parse(loader).unwrap())
                .unwrap();
            let fixture = Fixture::new(RuntimeSettings {
                jvm_arguments: vec!["-Dplayer=yes".into()],
                ..Default::default()
            });
            let launch = fixture.launch(merged).unwrap();
            let jvm = &launch.jvm_arguments;
            let class_path = value(jvm, "-cp").split(':').collect::<Vec<_>>();
            assert!(class_path.iter().any(|entry| entry.ends_with(jar)));
            // The loader finds Minecraft's jar on the class path.
            assert!(
                class_path
                    .last()
                    .unwrap()
                    .contains("/com/mojang/minecraft/")
            );
            let position = |name: &str| jvm.iter().position(|a| a == name).unwrap();
            assert!(position("-XX:-UseBASE64Intrinsics") > position("-cp"));
            assert_eq!(jvm.last().unwrap(), "-Dplayer=yes");
            if main_class.starts_with("net.fabricmc") {
                // Fabric needs the spaces inside this argument.
                let emulated = "-DFabricMcEmu= net.minecraft.client.main.Main ";
                let file = argument_file(&launch.arguments(&Secret::new(TOKEN))).unwrap();
                let file = String::from_utf8(file).unwrap();
                assert!(file.contains(&format!("\n\"{emulated}\"\n")), "{file}");
            }
            let arguments = launch.arguments(&Secret::new(TOKEN));
            let start = arguments.iter().position(|a| a == main_class).unwrap();
            assert_eq!(arguments[start + 1], "--username");
            assert!(!arguments.contains(&"net.minecraft.client.main.Main".into()));
        }
    }

    /// Settings saved before the rule existed are still there.
    #[test]
    fn saved_arguments_that_write_reports_elsewhere_stop_the_launch() {
        let fixture = Fixture::new(RuntimeSettings {
            jvm_arguments: vec!["-XX:ErrorFile=/tmp/hs.log".into()],
            ..Default::default()
        });
        let error = fixture.command(V1_21).unwrap_err().to_string();
        assert!(error.contains("ErrorFile"), "{error}");
    }

    #[test]
    fn an_unknown_placeholder_stops_the_launch() {
        let metadata = String::from_utf8(V1_12.to_vec())
            .unwrap()
            .replace("${user_type}", "${future_value}");
        let error = Fixture::new(RuntimeSettings::default())
            .command(metadata.as_bytes())
            .unwrap_err();
        assert!(error.to_string().contains("future_value"));
    }

    fn jar(path: &Path, entries: &[(&str, &[u8])]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
        for (name, bytes) in entries {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn natives_are_unpacked_per_session_and_only_shared_libraries() {
        let fixture = Fixture::new(RuntimeSettings::default());
        let launch = fixture.command(V1_12).unwrap();
        jar(
            &launch.natives[0].jar,
            &[
                ("liblwjgl64.so", b"library"),
                ("META-INF/MANIFEST.MF", b"x"),
                ("META-INF/evil.so", b"x"),
                ("../escape.so", b"x"),
                ("readme.txt", b"x"),
            ],
        );
        launch.prepare_natives().unwrap();
        let names = fs::read_dir(&launch.natives_directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(names, ["liblwjgl64.so"]);

        // 26.3 expects folders of its own inside the natives folder.
        let fixture = Fixture::new(RuntimeSettings::default());
        let launch = fixture.command(V26).unwrap();
        launch.prepare_natives().unwrap();
        for folder in ["java", "jna", "lwjgl", "netty"] {
            assert!(launch.natives_directory.join(folder).is_dir(), "{folder}");
        }
    }

    #[test]
    fn argument_files_quote_everything_java_would_interpret() {
        let file = argument_file(&[
            "-Dpath=C:\\a b".into(),
            "say \"hi\" #1".into(),
            String::new(),
            "two\nlines".into(),
        ])
        .unwrap();
        assert_eq!(
            String::from_utf8(file).unwrap(),
            "\"-Dpath=C:\\\\a b\"\n\"say \\\"hi\\\" #1\"\n\"\"\n\"two\\nlines\"\n"
        );
        assert!(argument_file(&["a\0b".into()]).is_err());
    }
}
