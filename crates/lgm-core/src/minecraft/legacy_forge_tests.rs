use super::*;
use crate::minecraft::{Jar, check_dependencies, inspect_zip};
use serde_json::json;
use std::io::{Cursor, Write};

fn utf_entry(pool: &mut Vec<Vec<u8>>, value: &str) -> u16 {
    let mut entry = vec![1];
    entry.extend((value.len() as u16).to_be_bytes());
    entry.extend(value.as_bytes());
    pool.push(entry);
    pool.len() as u16
}
fn entry(pool: &mut Vec<Vec<u8>>, tag: u8, index: u16) -> u16 {
    let mut entry = vec![tag];
    entry.extend(index.to_be_bytes());
    pool.push(entry);
    pool.len() as u16
}
fn value(pool: &mut Vec<Vec<u8>>, v: &Value, out: &mut Vec<u8>) {
    match v {
        Value::String(s) => {
            out.push(b's');
            out.extend(utf_entry(pool, s).to_be_bytes());
        }
        Value::Bool(v) => {
            out.push(b'Z');
            let mut p = vec![3];
            p.extend(i32::from(*v).to_be_bytes());
            pool.push(p);
            out.extend((pool.len() as u16).to_be_bytes());
        }
        Value::Array(items) => {
            out.push(b'[');
            out.extend((items.len() as u16).to_be_bytes());
            for item in items {
                value(pool, item, out);
            }
        }
        _ => panic!("unsupported test value"),
    }
}
// Minimal class-file fixtures: no JDK, Java process, or executable code is used.
fn class(annotation: Option<Value>, signature: &str, constant: Option<&str>) -> Vec<u8> {
    let mut pool = Vec::new();
    let name = utf_entry(&mut pool, "Example");
    let this = entry(&mut pool, 7, name);
    let name = utf_entry(&mut pool, "java/lang/Object");
    let parent = entry(&mut pool, 7, name);
    let marker = utf_entry(&mut pool, signature);
    let mut body = Vec::new();
    body.extend(0x21u16.to_be_bytes());
    body.extend(this.to_be_bytes());
    body.extend(parent.to_be_bytes());
    body.extend(0u16.to_be_bytes());
    body.extend(u16::from(constant.is_some()).to_be_bytes());
    if let Some(version) = constant {
        body.extend(0x19u16.to_be_bytes());
        body.extend(utf_entry(&mut pool, "VERSION").to_be_bytes());
        body.extend(utf_entry(&mut pool, "Ljava/lang/String;").to_be_bytes());
        body.extend(1u16.to_be_bytes());
        body.extend(utf_entry(&mut pool, "ConstantValue").to_be_bytes());
        body.extend(2u32.to_be_bytes());
        let text = utf_entry(&mut pool, version);
        body.extend(entry(&mut pool, 8, text).to_be_bytes());
    }
    body.extend(0u16.to_be_bytes()); // methods
    body.extend(u16::from(annotation.is_some()).to_be_bytes());
    if let Some(annotation) = annotation {
        let mut data = Vec::new();
        data.extend(1u16.to_be_bytes());
        data.extend(marker.to_be_bytes());
        let fields = annotation.as_object().unwrap();
        data.extend((fields.len() as u16).to_be_bytes());
        for (key, v) in fields {
            data.extend(utf_entry(&mut pool, key).to_be_bytes());
            value(&mut pool, v, &mut data);
        }
        body.extend(utf_entry(&mut pool, "RuntimeVisibleAnnotations").to_be_bytes());
        body.extend((data.len() as u32).to_be_bytes());
        body.extend(data);
    }
    let mut bytes = 0xcafebabeu32.to_be_bytes().to_vec();
    bytes.extend(0u16.to_be_bytes());
    bytes.extend(52u16.to_be_bytes());
    bytes.extend(((pool.len() + 1) as u16).to_be_bytes());
    for entry in pool {
        bytes.extend(entry);
    }
    bytes.extend(body);
    bytes
}
fn mod_class(v: Value) -> Vec<u8> {
    class(Some(v), MOD_ANNOTATIONS[0], None)
}
fn zip(entries: Vec<(&str, Vec<u8>)>) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in entries {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(&bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}
fn parse(entries: Vec<(&str, Vec<u8>)>) -> Result<Vec<ModMetadata>> {
    inspect_zip(Cursor::new(zip(entries)), 0, &mut 0, Some(Loader::Forge))
}
fn jar(name: &str, mods: Vec<ModMetadata>) -> Jar {
    Jar {
        path: name.into(),
        filename: name.into(),
        enabled: true,
        mods,
        issues: vec![],
    }
}
fn instance() -> crate::minecraft_instance::MinecraftInstance {
    let mut instance = crate::minecraft::tests::instance();
    instance.minecraft_version = "1.12.2".into();
    instance.loader = Some(crate::minecraft_instance::ModLoader {
        kind: Loader::Forge,
        version: "14.23.0.2491".into(),
    });
    instance
}

#[test]
fn annotations_override_stale_descriptions_and_dependencies_respect_sides_and_optionality() {
    let mods=parse(vec![
        ("Main.class",mod_class(json!({"modid":"example","name":"Annotation name","version":"2.0","dependencies":"required-after:FML;required-after:library@[2,3);after:optional;required-after-server:server_only","acceptedMinecraftVersions":"[1.12.2]"}))),
        ("mcmod.info",serde_json::to_vec(&json!([{"modid":"example","name":"Display name","version":"1.0","mcversion":"1.7.10","dependencies":["stale"]}])).unwrap()),
    ]).unwrap();
    assert_eq!(mods[0].name, "Display name");
    assert_eq!(mods[0].version, "2.0");
    assert!(mods[0].dependencies.iter().any(|d| d.id == "fml"));
    assert!(
        !mods[0]
            .dependencies
            .iter()
            .any(|d| d.id == "server_only" || d.id == "stale")
    );
    let library = parse(vec![(
        "Library.class",
        mod_class(json!({"modid":"library","version":"2.5"})),
    )])
    .unwrap();
    let mut jars = vec![jar("main.jar", mods), jar("library.jar", library)];
    assert!(check_dependencies(&instance(), &jars).is_empty());
    jars[1].enabled = false;
    assert!(
        check_dependencies(&instance(), &jars)
            .iter()
            .any(|i| i.dependency == "library" && i.severity == "blocker")
    );
    jars[1].enabled = true;
    jars.push(jar("duplicate.jar", jars[1].mods.clone()));
    assert!(
        check_dependencies(&instance(), &jars)
            .iter()
            .any(|i| i.detail == "Duplicate mod ID")
    );
    let mut wrong = instance();
    wrong.loader.as_mut().unwrap().kind = Loader::Fabric;
    assert!(
        check_dependencies(&wrong, &jars)
            .iter()
            .any(|i| i.dependency == "loader" && i.severity == "blocker")
    );
}

#[test]
fn object_mod_list_and_use_dependency_information_are_supported_without_inventing_versions() {
    let found=parse(vec![
        ("Main.class",mod_class(json!({"modid":"example","version":"2.0","useMetadata":true,"dependencies":"required-after:ignored"}))),
        ("mcmod.info",serde_json::to_vec(&json!({"modListVersion":2,"modList":[{"modid":"example","name":"Example","version":"1.0","useDependencyInformation":true,"requiredMods":["library@[1,)"]}]})).unwrap()),
    ]).unwrap();
    assert_eq!(found[0].version, "2.0");
    assert!(found[0].dependencies.iter().any(|d| d.id == "library"));
    assert!(!found[0].dependencies.iter().any(|d| d.id == "ignored"));
    let described = parse(vec![(
        "mcmod.info",
        br#"[{"modid":"example","name":"Example","version":"${version}"}]"#.to_vec(),
    )])
    .unwrap();
    assert_eq!(described[0].version, "unresolved");
    assert_eq!(
        described[0].legacy_forge.as_ref().unwrap().kind,
        "metadata_only"
    );
    assert!(
        check_dependencies(&instance(), &[jar("described.jar", described)])
            .iter()
            .all(|i| i.severity == "warning")
    );
}

#[test]
fn malformed_descriptions_can_fall_back_to_verified_annotations_but_not_hide_broken_jars() {
    let found = parse(vec![
        ("mcmod.info", b"not JSON".to_vec()),
        (
            "Main.class",
            mod_class(json!({"modid":"example","version":"1"})),
        ),
    ])
    .unwrap();
    assert_eq!(found[0].id, "example");
    assert!(!found[0].legacy_forge.as_ref().unwrap().warnings.is_empty());
    assert!(parse(vec![("mcmod.info", b"not JSON".to_vec())]).is_err());
    assert!(
        parse(vec![(
            "Main.class",
            mod_class(json!({"modid":true,"version":"1"}))
        )])
        .is_err()
    );
    assert!(
        parse(vec![(
            "mcmod.info",
            vec![b' '; METADATA_LIMIT as usize + 1]
        )])
        .is_err()
    );
    assert!(
        parse(vec![(
            "mcmod.info",
            br#"[{"modid":"dup"},{"modid":"dup"}]"#.to_vec()
        )])
        .is_err()
    );
    assert!(
        parse(vec![
            ("One.class", mod_class(json!({"modid":"dup"}))),
            ("Two.class", mod_class(json!({"modid":"dup"})))
        ])
        .is_err()
    );
    let err = parse(vec![(
        "plugin.yml",
        b"name: ServerPlugin\nmain: example.Server".to_vec(),
    )])
    .unwrap_err();
    assert!(err.to_string().contains("Server plugin"));
}

#[test]
fn hook_entry_points_are_verified_and_remain_reviewable_not_fabricated_mods() {
    let manifest = b"Manifest-Version: 1.0\nTweakClass: optifine.OptiFineForgeTweaker\n".to_vec();
    let found = parse(vec![
        ("META-INF/MANIFEST.MF", manifest.clone()),
        (
            "optifine/OptiFineForgeTweaker.class",
            class(None, MOD_ANNOTATIONS[0], None),
        ),
        (
            "Config.class",
            class(None, MOD_ANNOTATIONS[0], Some("OptiFine_1.12.2_HD_U_C5")),
        ),
    ])
    .unwrap();
    assert_eq!(found[0].name, "OptiFine");
    assert_eq!(found[0].version, "OptiFine_1.12.2_HD_U_C5");
    assert_eq!(found[0].legacy_forge.as_ref().unwrap().kind, "tweaker");
    assert!(
        check_dependencies(&instance(), &[jar("optifine.jar", found)])
            .iter()
            .all(|i| i.severity == "warning")
    );
    assert!(parse(vec![("META-INF/MANIFEST.MF", manifest)]).is_err());
    let core = b"Manifest-Version: 1.0\nFMLCorePlugin: example.Core\n".to_vec();
    let found = parse(vec![
        ("META-INF/MANIFEST.MF", core),
        (
            "example/Core.class",
            mod_class(json!({"modid":"not_a_regular_mod","version":"1"})),
        ),
    ])
    .unwrap();
    assert_eq!(found[0].legacy_forge.as_ref().unwrap().kind, "coremod");
    assert_ne!(found[0].id, "not_a_regular_mod");
}

#[test]
fn unknown_dependency_syntax_is_reviewable_and_class_reading_is_bounded() {
    let mut warnings = Vec::new();
    let deps = annotation_dependencies(
        "required-after-client:lib@[1,);required-after-server:server;required-after-magic:other;client-server-required-after:ambiguous",
        &mut warnings,
    );
    assert_eq!(deps.len(), 1);
    assert_eq!(deps[0].id, "lib");
    assert_eq!(warnings.len(), 2);
    let bytes = mod_class(json!({"modid":"example","version":"1"}));
    for end in 0..bytes.len() {
        assert!(
            Class::parse(&bytes[..end]).is_err(),
            "truncation at {end} accepted"
        );
    }
    let fake_marker = class(None, MOD_ANNOTATIONS[0], None);
    assert!(Class::parse(&fake_marker).unwrap().mods.is_empty());
    assert!(parse(vec![("Marker.class", fake_marker)]).is_err());
    let data = zip(vec![("Main.class", bytes)]);
    let mut archive = zip::ZipArchive::new(Cursor::new(data)).unwrap();
    let names = BTreeSet::from(["Main.class".to_string()]);
    let mut budget = CLASS_BUDGET as u64;
    assert!(
        inspect(&mut archive, &names, &BTreeMap::new(), 0, &mut budget)
            .unwrap_err()
            .to_string()
            .contains("budget")
    );
    let cpw = class(
        Some(json!({"modid":"old","version":"1"})),
        MOD_ANNOTATIONS[1],
        None,
    );
    assert_eq!(parse(vec![("Old.class", cpw)]).unwrap()[0].id, "old");
}

#[test]
fn malformed_description_shapes_fall_back_but_nested_or_unknown_bytecode_does_not() {
    let found = parse(vec![
        ("mcmod.info", b"{}".to_vec()),
        (
            "Main.class",
            mod_class(json!({"modid":"example","version":"1"})),
        ),
    ])
    .unwrap();
    assert!(!found[0].legacy_forge.as_ref().unwrap().warnings.is_empty());
    let mut nested = Value::String("value".into());
    for _ in 0..20 {
        nested = Value::Array(vec![nested]);
    }
    assert!(
        parse(vec![(
            "Main.class",
            mod_class(json!({"modid":"example","customProperties":nested}))
        )])
        .is_err()
    );
    let mut bytes = mod_class(json!({"modid":"example"}));
    bytes[10] = 255;
    assert!(Class::parse(&bytes).is_err());
    assert!(
        parse(vec![(
            "Main.class",
            mod_class(json!({"modid":"UPPERCASE","version":"1"}))
        )])
        .is_err()
    );
}

#[test]
fn case_insensitive_manifest_hooks_follow_forge_precedence() {
    let found=parse(vec![("META-INF/MANIFEST.MF",b"Manifest-Version: 1.0\ntweakclass: example.Tweaker\nTweakName: Custom tweaks\nTweakVersion: 1.2\nFMLCorePlugin: missing.Unused\n".to_vec()),("example/Tweaker.class",mod_class(json!({"modid":"ignored_regular_mod","version":"1"})))]).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].legacy_forge.as_ref().unwrap().kind, "tweaker");
    assert_eq!(found[0].name, "Custom tweaks");
    assert_eq!(found[0].version, "1.2");
    assert_ne!(found[0].id, "ignored_regular_mod");
    let found=parse(vec![("META-INF/MANIFEST.MF",b"Manifest-Version: 1.0\nFMLCorePlugin: example.Core\nFMLCorePluginContainsFMLMod: true\n".to_vec()),("example/Core.class",mod_class(json!({"modid":"regular","version":"1"})))]).unwrap();
    assert_eq!(found[0].id, "regular");
    assert_eq!(found[0].legacy_forge.as_ref().unwrap().kind, "mod");
}

#[test]
fn modified_utf8_constants_decode_without_failing() {
    // C0 80 is the JVM encoding of NUL; ED A0 BD ED B8 80 is U+1F600 as CESU-8.
    assert_eq!(
        super::modified_utf8(b"a\xc0\x80b\xed\xa0\xbd\xed\xb8\x80").as_deref(),
        Some("a\0b\u{1f600}")
    );
    assert_eq!(super::modified_utf8(b"\xff"), None);
}
