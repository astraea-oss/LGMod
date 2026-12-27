use super::*;

macro_rules! mojang {
    ($version:literal) => {
        Profile::parse(include_bytes!(concat!(
            "../tests/fixtures/minecraft/",
            $version,
            ".json"
        )))
        .unwrap()
    };
}
const LINUX: Environment = Environment {
    architecture: "x86_64",
    custom_resolution: false,
};
fn paths(libraries: &[Library]) -> Vec<&str> {
    libraries.iter().map(|l| l.path.to_str().unwrap()).collect()
}
fn loader(value: serde_json::Value) -> Profile {
    Profile::parse(&serde_json::to_vec(&value).unwrap()).unwrap()
}

#[test]
fn old_lwjgl_is_chosen_by_rules_and_its_natives_are_unpacked() {
    let profile = mojang!("1.12.2");
    assert_eq!(profile.java_major(), Some(8));
    let needs = profile.requirements(LINUX).unwrap();
    assert_eq!(
        paths(&needs.libraries),
        [
            "net/sf/jopt-simple/jopt-simple/5.0.3/jopt-simple-5.0.3.jar",
            "org/lwjgl/lwjgl/lwjgl/2.9.4-nightly-20150209/lwjgl-2.9.4-nightly-20150209.jar",
            "org/lwjgl/lwjgl/lwjgl_util/2.9.4-nightly-20150209/lwjgl_util-2.9.4-nightly-20150209.jar",
            // Mojang lists the platform entry's own jar beside its natives.
            "org/lwjgl/lwjgl/lwjgl-platform/2.9.4-nightly-20150209/lwjgl-platform-2.9.4-nightly-20150209.jar",
        ]
    );
    assert_eq!(needs.natives.len(), 1);
    assert_eq!(
        needs.natives[0].library.path.to_str().unwrap(),
        "org/lwjgl/lwjgl/lwjgl-platform/2.9.4-nightly-20150209/lwjgl-platform-2.9.4-nightly-20150209-natives-linux.jar"
    );
    assert_eq!(needs.natives[0].exclude, ["META-INF/"]);
    assert_eq!(
        needs.jvm_arguments,
        [
            "-Djava.library.path=${natives_directory}",
            "-cp",
            "${classpath}"
        ]
    );
    assert_eq!(needs.game_arguments[0], "--username");
    assert!(!needs.game_arguments.contains(&"--width".to_owned()));
}

#[test]
fn lwjgl_3_with_old_style_natives_keeps_both_the_jar_and_the_natives() {
    let needs = mojang!("1.16.5").requirements(LINUX).unwrap();
    assert_eq!(
        paths(&needs.libraries),
        ["org/lwjgl/lwjgl/3.2.2/lwjgl-3.2.2.jar"]
    );
    assert_eq!(
        needs.natives[0].library.path.to_str().unwrap(),
        "org/lwjgl/lwjgl/3.2.2/lwjgl-3.2.2-natives-linux.jar"
    );
}

#[test]
fn new_style_natives_are_ordinary_class_path_jars() {
    let needs = mojang!("1.21.1").requirements(LINUX).unwrap();
    assert!(needs.natives.is_empty());
    assert_eq!(
        paths(&needs.libraries),
        [
            "com/mojang/brigadier/1.3.10/brigadier-1.3.10.jar",
            "org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3.jar",
            "org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3-natives-linux.jar",
        ]
    );
    assert_eq!(
        needs.client.sha1.as_deref(),
        Some("30c73b1c5da787909b2f73340419fdf13b9def88")
    );
    assert_eq!(
        needs.client.path.to_str().unwrap(),
        "com/mojang/minecraft/1.21.1/1.21.1.jar"
    );
    assert_eq!(needs.asset_index.id, "17");
    assert_eq!(needs.logging.unwrap().id, "client-1.12.xml");
    assert!(!needs.jvm_arguments.iter().any(|a| a == "-Xss1M"));
    assert!(!needs.game_arguments.iter().any(|a| a == "--demo"));
}

#[test]
fn unknown_conditions_never_apply_and_the_last_matching_rule_wins() {
    let profile = mojang!("26.3");
    let needs = profile.requirements(LINUX).unwrap();
    // Windows is limited by os.versionRange, which only LGMod's absence of a
    // match keeps out.
    assert!(
        needs
            .default_user_jvm_arguments
            .contains(&"-XX:+UseZGC".into())
    );
    assert!(
        !needs
            .default_user_jvm_arguments
            .contains(&"-XX:+UseG1GC".into())
    );
    let allows = |rules: serde_json::Value| {
        LINUX.allows(&serde_json::from_value::<Vec<Rule>>(rules).unwrap())
    };
    use serde_json::json;
    assert!(allows(json!([])));
    assert!(!allows(
        json!([{"action":"allow","os":{"name":"linux","kernel":"6"}}])
    ));
    assert!(!allows(
        json!([{"action":"allow","features":{"is_future_feature":true}}])
    ));
    assert!(!allows(
        json!([{"action":"allow"},{"action":"disallow","os":{"name":"linux"}}])
    ));
    assert!(allows(
        json!([{"action":"disallow"},{"action":"allow","os":{"name":"linux"}}])
    ));
}

#[test]
fn a_window_size_adds_arguments_in_old_and_new_versions() {
    let sized = Environment {
        custom_resolution: true,
        ..LINUX
    };
    for profile in [mojang!("1.6.4"), mojang!("1.12.2"), mojang!("1.21.1")] {
        let needs = profile.requirements(sized).unwrap();
        assert!(
            needs
                .game_arguments
                .ends_with(&["--height".into(), "${resolution_height}".into()]),
            "{}",
            profile.id()
        );
    }
    assert_eq!(mojang!("1.6.4").java_major(), None);
}

#[test]
fn other_architectures_are_refused_with_a_reason() {
    let error = mojang!("1.21.1")
        .requirements(Environment {
            architecture: "aarch64",
            ..LINUX
        })
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("only for x86_64") && error.contains("aarch64"),
        "{error}"
    );
}

#[test]
fn a_loader_replaces_the_main_class_and_conflicting_libraries_only() {
    let merged = mojang!("1.21.1")
        .merge(loader(serde_json::json!({
            "id": "fabric-loader-0.16.0-1.21.1",
            "inheritsFrom": "1.21.1",
            "mainClass": "net.fabricmc.loader.impl.launch.knot.KnotClient",
            "arguments": {"game": ["--loader"], "jvm": ["-DFabricMcEmu= net.minecraft.client.main.Main "]},
            "libraries": [
                {"name": "net.fabricmc:fabric-loader:0.16.0", "url": "https://maven.fabricmc.net/"},
                {"name": "com.mojang:brigadier:9.9", "url": "https://maven.fabricmc.net",
                 "sha1": "a9993e364706816aba3e25717850c26c9cd0d89d", "size": 3},
                {"name": "net.minecraft:launchwrapper:1.12"},
                {"name": "example:produced:1:client", "downloads": {"artifact": {
                    "path": "example/produced/1/produced-1-client.jar", "url": ""}}}
            ]
        })))
        .unwrap();
    let needs = merged.requirements(LINUX).unwrap();
    assert_eq!(needs.id, "1.21.1");
    assert_eq!(
        needs.main_class,
        "net.fabricmc.loader.impl.launch.knot.KnotClient"
    );
    assert_eq!(needs.game_arguments.last().unwrap(), "--loader");
    assert_eq!(
        needs.jvm_arguments.last().unwrap(),
        "-DFabricMcEmu= net.minecraft.client.main.Main "
    );
    assert_eq!(
        paths(&needs.libraries),
        [
            "net/fabricmc/fabric-loader/0.16.0/fabric-loader-0.16.0.jar",
            "com/mojang/brigadier/9.9/brigadier-9.9.jar",
            "net/minecraft/launchwrapper/1.12/launchwrapper-1.12.jar",
            "example/produced/1/produced-1-client.jar",
            "org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3.jar",
            "org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3-natives-linux.jar",
        ]
    );
    assert_eq!(
        needs.libraries[0].urls,
        ["https://maven.fabricmc.net/net/fabricmc/fabric-loader/0.16.0/fabric-loader-0.16.0.jar"]
    );
    assert_eq!(needs.libraries[0].sha1, None);
    assert_eq!(needs.libraries[1].size, Some(3));
    assert!(needs.libraries[2].urls[0].starts_with("https://libraries.minecraft.net/net/"));
    assert!(needs.libraries[3].urls.is_empty());
}

#[test]
fn an_old_loader_argument_line_replaces_minecrafts() {
    let needs = mojang!("1.12.2")
        .merge(loader(serde_json::json!({
            "id": "1.12.2-forge", "inheritsFrom": "1.12.2",
            "mainClass": "net.minecraft.launchwrapper.Launch",
            "minecraftArguments": "--username ${auth_player_name} --tweakClass example.Tweaker"
        })))
        .unwrap()
        .requirements(LINUX)
        .unwrap();
    assert_eq!(
        needs.game_arguments,
        [
            "--username",
            "${auth_player_name}",
            "--tweakClass",
            "example.Tweaker"
        ]
    );
}

#[test]
fn new_style_loader_arguments_follow_an_old_argument_line() {
    let needs = mojang!("1.12.2")
        .merge(loader(serde_json::json!({
            "id": "loader", "arguments": {"game": ["--demo"], "jvm": ["-Dloader=1"]}
        })))
        .unwrap()
        .requirements(LINUX)
        .unwrap();
    assert_eq!(needs.game_arguments[0], "--username");
    assert_eq!(needs.game_arguments.last().unwrap(), "--demo");
    assert_eq!(needs.jvm_arguments.last().unwrap(), "-Dloader=1");
}

#[test]
fn a_loader_for_another_minecraft_version_is_refused() {
    let error = mojang!("1.21.1")
        .merge(loader(
            serde_json::json!({"id": "loader", "inheritsFrom": "1.20.1"}),
        ))
        .unwrap_err();
    assert!(error.to_string().contains("made for Minecraft 1.20.1"));
}

#[test]
fn metadata_cannot_name_files_outside_the_cache() {
    use serde_json::json;
    let base = || {
        serde_json::from_slice::<serde_json::Value>(include_bytes!(
            "../tests/fixtures/minecraft/1.21.1.json"
        ))
        .unwrap()
    };
    let library = |entry: serde_json::Value| {
        let mut value = base();
        value["libraries"] = json!([entry]);
        value
    };
    let mut bad_index = base();
    bad_index["assetIndex"]["id"] = json!("../17");
    let mut bad_log = base();
    bad_log["logging"]["client"]["file"]["id"] = json!("a/b.xml");
    let mut bad_hash = base();
    bad_hash["downloads"]["client"]["sha1"] = json!("abc");
    for value in [
        bad_index,
        bad_log,
        bad_hash,
        library(json!({"name": "a:b:../../c"})),
        library(json!({"name": "a:b"})),
        library(json!({"name": "a:b:1", "downloads": {"artifact": {
            "path": "../../evil.jar", "url": "https://libraries.minecraft.net/x", "sha1": ""}}})),
    ] {
        assert!(loader(value).requirements(LINUX).is_err());
    }
    assert!(Profile::parse(br#"{"id":"../1.21.1"}"#).is_err());
    assert_eq!(
        Coordinate::parse("net.minecraft:client:1.20.1:mappings@txt")
            .unwrap()
            .path(),
        "net/minecraft/client/1.20.1/client-1.20.1-mappings.txt"
    );
}
