//! Read-only discovery through the real binary; no daemon is started.
use std::{fs, process::Command};

#[test]
fn lists_prism_and_curseforge_instances_by_identity() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("instances");
    let prism = root.join("vanilla");
    fs::create_dir_all(prism.join("minecraft")).unwrap();
    fs::write(prism.join("instance.cfg"), "[General]\nname=Vanilla pack\n").unwrap();
    fs::write(
        prism.join("mmc-pack.json"),
        br#"{"formatVersion":1,"components":[{"uid":"net.minecraft","version":"1.21.1"}]}"#,
    )
    .unwrap();
    let curseforge = root.join("cursed");
    fs::create_dir(&curseforge).unwrap();
    fs::write(
        curseforge.join("minecraftinstance.json"),
        br#"{"gameTypeID":432,"name":"Forge pack","gameVersion":"1.20.1","baseModLoader":{"name":"forge-47.4.0"}}"#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lgm"))
        .args(["prism-instances", "--instances-dir"])
        .arg(&root)
        .env("HOME", temp.path())
        .env("XDG_DATA_HOME", temp.path().join("data"))
        .env("XDG_RUNTIME_DIR", temp.path().join("runtime"))
        .output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("prism:vanilla — Vanilla pack (Prism)\n  Minecraft 1.21.1 · Vanilla\n"));
    assert!(text.contains(
        "curseforge:cursed — Forge pack (CurseForge)\n  Minecraft 1.20.1 · Forge 47.4.0\n"
    ));
    assert!(text.contains("2 instance(s), 0 issue(s)"));
    assert!(!temp.path().join("data").exists());
}
