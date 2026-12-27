//! `install_profile.json` in installers of Forge for Minecraft 1.7.10 to
//! 1.12.2, before Forge 14.23.5.2851. It holds a version profile, but names its
//! libraries in Forge's own way.
use super::{ArtifactEntry, Coordinate, LibraryDownloads, LibraryEntry, Profile, plain_name};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;

/// Where Maven repositories are. Forge, Mojang and Maven Central each lack
/// some of the libraries the others have.
#[derive(Clone, Debug)]
pub struct Repositories {
    pub forge: String,
    pub mojang: String,
    pub central: String,
}

/// What the installer of one old Forge version says about itself.
#[derive(Clone, Debug)]
pub struct LegacyForge {
    /// The profile to merge onto Minecraft. Forge's own jar has no address in
    /// it, because only the installer contains that file.
    pub profile: Profile,
    /// Forge's own jar: its name inside the installer...
    pub embedded: String,
    /// ...and its path in the library cache.
    pub path: String,
    /// Up to 10.13.0.1208, Forge starts through LaunchWrapper 1.9, which stops
    /// with an error on Java 8.
    pub needs_java_7: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InstallProfile {
    install: Option<Install>,
    version_info: Option<serde_json::Value>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Install {
    path: String,
    file_path: String,
    minecraft: String,
}
#[derive(Deserialize)]
struct Libraries {
    libraries: Vec<Library>,
}
#[derive(Deserialize)]
struct Library {
    #[serde(flatten)]
    entry: LibraryEntry,
    /// The jar's SHA-1. A second one belongs to a packed form that is no
    /// longer published.
    #[serde(default)]
    checksums: Vec<String>,
    /// Only an explicit `false` means that players do not need it.
    #[serde(default = "needed", rename = "clientreq")]
    client: bool,
}
fn needed() -> bool {
    true
}

impl LegacyForge {
    /// `None` when the installer uses the format that came after this one.
    pub fn parse(install_profile: &[u8], repositories: &Repositories) -> Result<Option<Self>> {
        let parsed: InstallProfile =
            serde_json::from_slice(install_profile).context("Forge's installer is not valid")?;
        let (Some(install), Some(version)) = (parsed.install, parsed.version_info) else {
            return Ok(None);
        };
        let libraries: Libraries = serde_json::from_value(version.clone())
            .context("Forge's installer lists no libraries")?;
        let mut profile: Profile =
            serde_json::from_value(version).context("Forge's version profile is not valid")?;
        plain_name("version", &profile.id)?;
        // The first builds copy Minecraft's profile instead of naming it.
        profile.inherits_from.get_or_insert(install.minecraft);
        let path = Coordinate::parse(&install.path)?.path();
        let mut found = false;
        let needs_java_7 = libraries
            .libraries
            .iter()
            .any(|library| library.entry.name == "net.minecraft:launchwrapper:1.9");
        profile.libraries = libraries
            .libraries
            .into_iter()
            .filter(|library| library.client)
            .map(|library| {
                let mut entry = library.entry;
                if entry.name == install.path {
                    found = true;
                    entry.downloads = Some(LibraryDownloads {
                        artifact: Some(ArtifactEntry {
                            path: Some(path.clone()),
                            url: String::new(),
                            sha1: String::new(),
                            size: None,
                        }),
                        classifiers: Default::default(),
                    });
                    return entry;
                }
                // Older installers name addresses that have moved since, so an
                // address only says which repository to ask first.
                let Repositories {
                    forge,
                    mojang,
                    central,
                } = repositories.clone();
                let (first, second) = match entry.url {
                    Some(_) => (forge, mojang),
                    None => (mojang, forge),
                };
                entry.url = Some(first);
                entry.mirrors = vec![second, central];
                entry.sha1 = library.checksums.into_iter().next().or(entry.sha1);
                entry
            })
            .collect();
        ensure!(found, "Forge's installer does not list Forge itself");
        Ok(Some(Self {
            profile,
            embedded: install.file_path,
            path,
            needs_java_7,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::minecraft_profile::{Environment, Requirements};

    const BUILD_2847: &[u8] =
        include_bytes!("../tests/fixtures/minecraft/forge-1.12.2-14.23.5.2847.json");
    const BUILD_1150: &[u8] =
        include_bytes!("../tests/fixtures/minecraft/forge-1.7.10-10.13.0.1150.json");
    const LINUX: Environment = Environment {
        architecture: "x86_64",
        custom_resolution: false,
    };

    fn parse(bytes: &[u8]) -> Result<Option<LegacyForge>> {
        LegacyForge::parse(
            bytes,
            &Repositories {
                forge: "https://forge.example/".into(),
                mojang: "https://mojang.example/".into(),
                central: "https://central.example/maven2".into(),
            },
        )
    }
    fn on_minecraft() -> Requirements {
        Profile::parse(include_bytes!("../tests/fixtures/minecraft/1.12.2.json"))
            .unwrap()
            .merge(parse(BUILD_2847).unwrap().unwrap().profile)
            .unwrap()
            .requirements(LINUX)
            .unwrap()
    }
    fn library<'a>(
        needs: &'a Requirements,
        name: &str,
    ) -> Option<&'a crate::minecraft_profile::Library> {
        needs
            .libraries
            .iter()
            .find(|library| library.path.to_str().unwrap().contains(name))
    }

    #[test]
    fn launchwrapper_replaces_the_main_class_and_the_whole_argument_line() {
        let needs = on_minecraft();
        assert_eq!(needs.main_class, "net.minecraft.launchwrapper.Launch");
        let count = |name: &str| needs.game_arguments.iter().filter(|a| *a == name).count();
        // Twice would stop the game: its options accept one value each.
        assert_eq!((count("--username"), count("--tweakClass")), (1, 1));
        let tweak = needs
            .game_arguments
            .iter()
            .position(|a| a == "--tweakClass");
        assert_eq!(
            needs.game_arguments[tweak.unwrap() + 1],
            "net.minecraftforge.fml.common.launcher.FMLTweaker"
        );
        // Minecraft's own parts stay.
        assert_eq!(needs.id, "1.12.2");
        assert_eq!(needs.asset_index.id, "1.12");
        assert_eq!(needs.natives.len(), 1);
        assert!(needs.logging.is_some());
    }

    #[test]
    fn libraries_have_forges_checksums_and_other_repositories_to_fall_back_to() {
        let needs = on_minecraft();
        let config = library(&needs, "config-1.2.1.jar").unwrap();
        assert_eq!(
            config.urls,
            [
                "https://forge.example/com/typesafe/config/1.2.1/config-1.2.1.jar",
                "https://mojang.example/com/typesafe/config/1.2.1/config-1.2.1.jar",
                "https://central.example/maven2/com/typesafe/config/1.2.1/config-1.2.1.jar",
            ]
        );
        assert_eq!(
            config.sha1.as_deref(),
            Some("f771f71fdae3df231bcd54d5ca2d57f0bf93f467")
        );
        // Without an address Mojang has it, and without a checksum it is still used.
        let wrapper = library(&needs, "launchwrapper-1.12.jar").unwrap();
        assert!(wrapper.urls[0].starts_with("https://mojang.example/net/minecraft/"));
        assert_eq!((wrapper.urls.len(), &wrapper.sha1), (3, &None));
    }

    #[test]
    fn only_libraries_marked_for_servers_alone_are_left_out() {
        let needs = on_minecraft();
        assert!(library(&needs, "jline").is_none() && library(&needs, "jna").is_none());
        // Says "serverreq" and nothing about players.
        assert!(library(&needs, "launchwrapper").is_some());
    }

    #[test]
    fn forges_own_jar_comes_from_the_installer_and_never_from_the_network() {
        let forge = parse(BUILD_2847).unwrap().unwrap();
        assert!(!forge.needs_java_7);
        assert_eq!(forge.embedded, "forge-1.12.2-14.23.5.2847-universal.jar");
        assert_eq!(
            forge.path,
            "net/minecraftforge/forge/1.12.2-14.23.5.2847/forge-1.12.2-14.23.5.2847.jar"
        );
        let needs = on_minecraft();
        let library = library(&needs, &forge.path).unwrap();
        assert!(library.urls.is_empty() && library.sha1.is_none());
    }

    #[test]
    fn the_first_builds_only_name_their_minecraft_version_outside_the_profile() {
        let forge = parse(BUILD_1150).unwrap().unwrap();
        let minecraft = Profile::parse(include_bytes!("../tests/fixtures/minecraft/1.12.2.json"));
        let error = minecraft.unwrap().merge(forge.profile).unwrap_err();
        assert!(error.to_string().contains("made for Minecraft 1.7.10"));
        // They list Minecraft's native libraries again, in the short form.
        let forge = parse(BUILD_1150).unwrap().unwrap();
        assert!(forge.needs_java_7);
        let (_, natives) = forge.profile.resolve_libraries(LINUX).unwrap();
        assert_eq!(natives.len(), 1);
        assert!(natives[0].library.urls[0].starts_with("https://mojang.example/org/lwjgl/"));
        assert_eq!(natives[0].exclude, ["META-INF/"]);
    }

    #[test]
    fn other_installers_are_recognised_or_refused() {
        let newer = br#"{"spec":0,"json":"/version.json","libraries":[],"processors":[]}"#;
        assert!(parse(newer).unwrap().is_none());
        assert!(parse(b"<html>").is_err());
        let changed = |from: &str, to: &str| {
            let text = String::from_utf8(BUILD_2847.to_vec()).unwrap();
            assert!(text.contains(from));
            parse(text.replacen(from, to, 1).as_bytes())
        };
        assert!(changed("\"path\": \"net.", "\"path\": \"../net.").is_err());
        let error = changed("\"path\": \"net.", "\"path\": \"org.").unwrap_err();
        assert!(error.to_string().contains("does not list Forge itself"));
    }
}
