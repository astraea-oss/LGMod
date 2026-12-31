use super::*;
use std::{
    os::unix::fs::{PermissionsExt, symlink},
    process::Command,
    sync::LazyLock,
};

// Real Temurin release files, shortened.
const RELEASE_21: &str = "IMPLEMENTOR=\"Eclipse Adoptium\"\nJAVA_RUNTIME_VERSION=\"21.0.13.1+2-LTS\"\nJAVA_VERSION=\"21.0.13.1\"\nLIBC=\"gnu\"\nMODULES=\"java.base java.compiler\"\nOS_ARCH=\"x86_64\"\nOS_NAME=\"Linux\"\nIMAGE_TYPE=\"JRE\"\n";
const RELEASE_8: &str = "JAVA_VERSION=\"1.8.0_514\"\nOS_NAME=\"Linux\"\nOS_VERSION=\"2.6\"\nOS_ARCH=\"amd64\"\nIMPLEMENTOR=\"Eclipse Adoptium\"\nFULL_VERSION=\"1.8.0_514-b01\"\nIMAGE_TYPE=\"JRE\"\n";

/// Answers like `java -XshowSettings:properties -version`, on stderr.
static PROGRAM: LazyLock<(tempfile::TempDir, PathBuf)> = LazyLock::new(|| {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("java.c");
    fs::write(
        &source,
        r#"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
int main(int argc, char **argv) {
    char path[4096], text[4096] = {0};
    long n = readlink("/proc/self/exe", path, sizeof path - 1);
    path[n] = 0;
    strcpy(strrchr(path, '/'), "/reports");
    FILE *f = fopen(path, "r");
    if (!f) return 3;
    fread(text, 1, sizeof text - 1, f);
    if (!strncmp(text, "hang", 4)) sleep(60);
    if (getenv("JAVA_TOOL_OPTIONS")) return 4;
    if (argc != 3 || strcmp(argv[2], "-version")) return 5;
    fprintf(stderr, "Property settings:\n%s\nopenjdk version\n", text);
    return 0;
}
"#,
    )
    .unwrap();
    let program = temp.path().join("java");
    assert!(
        Command::new("cc")
            .arg(&source)
            .arg("-o")
            .arg(&program)
            .status()
            .unwrap()
            .success()
    );
    (temp, program)
});

fn write(path: &Path, bytes: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn make_executable(path: &Path) {
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A program for this computer that does nothing, so only `release` can
/// identify it.
fn silent_java(path: &Path) {
    let machine: u16 = if HOST_ARCHITECTURE == "aarch64" {
        183
    } else {
        62
    };
    let mut bytes = b"\x7fELF\x02\x01\x01".to_vec();
    bytes.resize(18, 0);
    bytes.extend(machine.to_le_bytes());
    bytes.resize(64, 0);
    write(path, bytes);
    make_executable(path);
}

/// A program that answers the version question.
fn answering_java(path: &Path, reports: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::copy(&PROGRAM.1, path).unwrap();
    write(&path.with_file_name("reports"), reports);
}

fn properties(version: &str) -> String {
    format!(
        "    java.home = /nowhere\n    java.vendor = Fixture Vendor\n    java.version = {version}\n    os.arch = {}\n",
        if HOST_ARCHITECTURE == "x86_64" {
            "amd64"
        } else {
            HOST_ARCHITECTURE
        }
    )
}

struct Fixture {
    temp: tempfile::TempDir,
    runtimes: JavaRuntimes,
}
impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let paths = AppPaths {
            runtime_dir: root.join("run"),
            socket: root.join("run/socket"),
            data_dir: root.join("data"),
            database: root.join("data/lgmd.db"),
            store_dir: root.join("store"),
            archives_dir: root.join("archives"),
            staging_dir: root.join("staging"),
            generations_dir: root.join("generations"),
            baseline_dir: root.join("baseline"),
            sessions_dir: root.join("sessions"),
            outputs_dir: root.join("outputs"),
            reservations_dir: root.join("reservations"),
        };
        let locations = ScanLocations {
            collections: vec![root.join("jvm")],
            homes: vec![root.join("java-home")],
            programs: vec![root.join("bin")],
        };
        let runtimes = JavaRuntimes::new(&paths, locations).unwrap();
        Self { temp, runtimes }
    }
    fn path(&self, name: &str) -> PathBuf {
        self.temp.path().canonicalize().unwrap().join(name)
    }
    fn managed(&self, name: &str) -> PathBuf {
        self.path("data/minecraft/runtimes").join(name)
    }
    fn java(&self, home: &Path, release: &str) {
        silent_java(&home.join("bin/java"));
        write(&home.join("release"), release);
        write(&home.join("lib/libawt_xawt.so"), "");
    }
}

#[test]
fn requirements_follow_mojang_with_safe_answers_for_old_versions() {
    let declared = |major| Requirement::declared(major).major();
    for major in [8, 17, 21, 25, 30] {
        assert_eq!(declared(Some(major)), major);
    }
    assert_eq!(declared(Some(16)), 17, "1.17 declares an unmaintained Java");
    assert_eq!(declared(None), 8, "1.6.4 declares nothing");

    let usual = |version| Requirement::for_minecraft(version).map(Requirement::major);
    for (version, major) in [
        ("1.0", 8),
        ("1.6.4", 8),
        ("1.7.10", 8),
        ("1.16.5", 8),
        ("1.17", 17),
        ("1.18.2", 17),
        ("1.20", 17),
        ("1.20.4", 17),
        ("1.20.5", 21),
        ("1.21.11", 21),
        ("1.21-pre1", 21),
        ("26.1", 25),
        ("26.4.1", 25),
    ] {
        assert_eq!(usual(version), Some(major), "{version}");
    }
    for unknown in ["24w14a", "", "2.0", "b1.7.3", "1.x"] {
        assert_eq!(usual(unknown), None, "{unknown}");
    }
}

#[test]
fn the_scanner_lists_each_installed_java_once_with_its_details() {
    let fixture = Fixture::new();
    fixture.java(&fixture.path("jvm/temurin-21"), RELEASE_21);
    fixture.java(
        &fixture.path("jvm/java-25"),
        "JAVA_VERSION=\"25-ea\"\nOS_ARCH=\"x86_64\"\n",
    );
    fixture.java(
        &fixture.path("java-home"),
        "JAVA_VERSION=\"17.0.9\"\nIMPLEMENTOR=\"Debian\"\n",
    );
    // A Java 8 JDK whose runtime is one level down, without window libraries.
    silent_java(&fixture.path("jvm/java-8/jre/bin/java"));
    write(&fixture.path("jvm/java-8/release"), RELEASE_8);
    // Links to a runtime already found.
    symlink("temurin-21", fixture.path("jvm/default")).unwrap();
    fs::create_dir(fixture.path("bin")).unwrap();
    symlink(
        fixture.path("jvm/default/bin/java"),
        fixture.path("bin/java"),
    )
    .unwrap();
    // Neither of these is a runtime.
    fs::create_dir(fixture.path("jvm/empty")).unwrap();
    let marker = fixture.path("script-ran");
    let script = fixture.path("jvm/shim/bin/java");
    write(&script, format!("#!/bin/sh\ntouch {}\n", marker.display()));
    make_executable(&script);

    let found = fixture.runtimes.list().unwrap();
    let summary: Vec<_> = found
        .iter()
        .map(|r| (r.major, r.version.as_str(), r.vendor.as_str(), r.headless))
        .collect();
    assert_eq!(
        summary,
        [
            (25, "25-ea", "", false),
            (21, "21.0.13.1", "Eclipse Adoptium", false),
            (17, "17.0.9", "Debian", false),
            (8, "1.8.0_514", "Eclipse Adoptium", true),
        ]
    );
    assert!(
        found
            .iter()
            .all(|r| r.architecture == HOST_ARCHITECTURE && r.source == Source::System)
    );
    assert_eq!(found[1].executable, fixture.path("jvm/temurin-21/bin/java"));
    assert!(!marker.exists(), "a script was run");
}

#[test]
fn java_without_a_release_file_is_asked_unless_others_could_have_changed_it() {
    let fixture = Fixture::new();
    let java = fixture.path("jvm/plain/bin/java");
    answering_java(&java, &properties("21.0.4"));
    let found = fixture.runtimes.list().unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(
        (found[0].major, found[0].vendor.as_str()),
        (21, "Fixture Vendor")
    );

    fs::set_permissions(&java, fs::Permissions::from_mode(0o777)).unwrap();
    assert!(fixture.runtimes.list().unwrap().is_empty());
}

#[test]
fn java_that_others_could_change_is_used_only_when_chosen() {
    let fixture = Fixture::new();
    let home = fixture.path("jvm/shared");
    fixture.java(&home, "JAVA_VERSION=\"21.0.4\"\nOS_ARCH=\"x86_64\"\n");
    let mode = |path: &Path, mode| {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    };
    let listed = || fixture.runtimes.list().unwrap().len();
    assert_eq!(listed(), 1);
    for part in ["bin/java", "bin", ""] {
        let part = home.join(part);
        mode(&part, 0o777);
        assert_eq!(listed(), 0, "{}", part.display());
        let need = Requirement::declared(Some(21));
        let chosen = fixture.runtimes.resolve(need, Some(&home)).unwrap();
        assert!(matches!(chosen, Resolution::Override { .. }));
        assert!(matches!(
            fixture.runtimes.resolve(need, None).unwrap(),
            Resolution::Download { .. }
        ));
        mode(&part, 0o755);
    }
    assert_eq!(listed(), 1);

    // Without a release file, a chosen one is asked what it is.
    let home = fixture.path("jvm/unnamed");
    answering_java(&home.join("bin/java"), &properties("21.0.4"));
    mode(&home, 0o777);
    assert_eq!(listed(), 1);
    let need = Requirement::declared(Some(21));
    let chosen = fixture.runtimes.resolve(need, Some(&home)).unwrap();
    assert_eq!(chosen.runtime().unwrap().major, 21);
}

#[test]
fn java_that_never_answers_does_not_stop_the_scan() {
    let fixture = Fixture::new();
    answering_java(&fixture.path("jvm/stuck/bin/java"), "hang");
    fixture.java(&fixture.path("jvm/good"), RELEASE_21);
    let started = std::time::Instant::now();
    assert_eq!(fixture.runtimes.list().unwrap().len(), 1);
    assert!(started.elapsed().as_secs() < 20);
}

#[test]
fn resolution_prefers_the_override_then_managed_then_system_then_a_download() {
    let fixture = Fixture::new();
    let need = |major| Requirement::declared(Some(major));
    let resolve = |major, path: Option<&Path>| fixture.runtimes.resolve(need(major), path);
    assert_eq!(
        resolve(21, None).unwrap(),
        Resolution::Download { major: 21 }
    );

    fixture.java(&fixture.path("jvm/system"), RELEASE_21);
    let system = resolve(21, None).unwrap();
    assert_eq!(system.as_str(), "system");
    // A newer Java is no substitute.
    assert_eq!(
        resolve(17, None).unwrap(),
        Resolution::Download { major: 17 }
    );

    fixture.java(&fixture.managed("21-21.0.9+1"), "JAVA_VERSION=\"21.0.9\"\n");
    fixture.java(
        &fixture.managed("21-21.0.10+1"),
        "JAVA_VERSION=\"21.0.10\"\n",
    );
    // Wrongly labelled or damaged runtimes are not used.
    fixture.java(&fixture.managed("21-99"), RELEASE_8);
    fs::create_dir(fixture.managed("21-100")).unwrap();
    let managed = resolve(21, None).unwrap();
    assert_eq!(managed.as_str(), "managed");
    assert_eq!(managed.runtime().unwrap().version, "21.0.10");

    let chosen = fixture.path("chosen");
    fixture.java(&chosen, "JAVA_VERSION=\"21.0.1\"\n");
    for path in [chosen.clone(), chosen.join("bin/java")] {
        let Resolution::Override { runtime, warnings } = resolve(21, Some(&path)).unwrap() else {
            panic!("override ignored");
        };
        assert_eq!(runtime.executable, chosen.join("bin/java"));
        assert!(warnings.is_empty());
    }
    let Resolution::Override { warnings, .. } = resolve(8, Some(&chosen)).unwrap() else {
        panic!("override ignored");
    };
    assert!(warnings[0].contains("needs Java 8"), "{warnings:?}");
}

#[test]
fn an_unusable_override_is_an_error_not_a_silent_replacement() {
    let fixture = Fixture::new();
    fixture.java(&fixture.path("jvm/system"), RELEASE_21);
    let need = Requirement::declared(Some(21));
    let missing = fixture.path("gone/bin/java");
    let error = fixture.runtimes.resolve(need, Some(&missing)).unwrap_err();
    assert!(error.to_string().contains("gone/bin/java"), "{error:#}");
    assert!(
        fixture
            .runtimes
            .resolve(need, Some(Path::new("java")))
            .is_err()
    );

    // A 32-bit program cannot load the game's native libraries.
    let old = fixture.path("old");
    fixture.java(&old, RELEASE_21);
    let mut bytes = fs::read(old.join("bin/java")).unwrap();
    bytes[4] = 1;
    bytes[18..20].copy_from_slice(&3u16.to_le_bytes());
    fs::write(old.join("bin/java"), bytes).unwrap();
    let error = fixture.runtimes.resolve(need, Some(&old)).unwrap_err();
    assert!(error.to_string().contains("built for x86,"), "{error:#}");
}

#[test]
fn a_chosen_script_that_starts_java_is_kept_as_the_command() {
    let fixture = Fixture::new();
    let java = fixture.path("real/bin/java");
    answering_java(&java, &properties("21.0.4"));
    let script = fixture.path("my-java");
    write(
        &script,
        format!("#!/bin/sh\nexec {} \"$@\"\n", java.display()),
    );
    make_executable(&script);
    let resolution = fixture
        .runtimes
        .resolve(Requirement::declared(Some(21)), Some(&script))
        .unwrap();
    assert_eq!(resolution.runtime().unwrap().executable, script);
    assert_eq!(resolution.runtime().unwrap().major, 21);
}

#[test]
fn headless_java_is_only_a_last_choice_and_never_for_java_8() {
    let fixture = Fixture::new();
    let headless = fixture.path("jvm/headless-8");
    fixture.java(&headless, RELEASE_8);
    fs::remove_file(headless.join("lib/libawt_xawt.so")).unwrap();
    let resolve = |major| {
        fixture
            .runtimes
            .resolve(Requirement::declared(Some(major)), None)
            .unwrap()
    };
    assert_eq!(resolve(8), Resolution::Download { major: 8 });

    let newer = fixture.path("jvm/headless-21");
    fixture.java(&newer, "JAVA_VERSION=\"21.0.99\"\n");
    fs::remove_file(newer.join("lib/libawt_xawt.so")).unwrap();
    assert_eq!(resolve(21).as_str(), "system");
    fixture.java(&fixture.path("jvm/full-21"), RELEASE_21);
    assert_eq!(resolve(21).runtime().unwrap().version, "21.0.13.1");
}

/// A `.tar.gz` like Temurin's, made with the system's own tar.
fn archive(fixture: &Fixture, version: &str) -> PathBuf {
    let home = fixture.path("build/jdk-21.0.13.1+2-jre");
    let _ = fs::remove_dir_all(&home);
    answering_java(&home.join("bin/java"), &properties(version));
    write(
        &home.join("release"),
        format!("JAVA_VERSION=\"{version}\"\nIMPLEMENTOR=\"Eclipse Adoptium\"\n"),
    );
    write(&home.join("lib/libawt_xawt.so"), "");
    write(&home.join("legal/java.base/LICENSE"), "text");
    fs::create_dir_all(home.join("legal/java.xml")).unwrap();
    symlink("../java.base/LICENSE", home.join("legal/java.xml/LICENSE")).unwrap();
    let archive = fixture.path("runtime.tar.gz");
    assert!(
        Command::new("tar")
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(home.parent().unwrap())
            .arg("jdk-21.0.13.1+2-jre")
            .status()
            .unwrap()
            .success()
    );
    archive
}

fn installed_names(fixture: &Fixture) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(fixture.managed(""))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn installing_publishes_a_working_runtime_and_repairs_a_damaged_one() {
    let fixture = Fixture::new();
    let archive = archive(&fixture, "21.0.13.1");
    let install = || {
        let staging = fixture.runtimes.staging().unwrap();
        fixture
            .runtimes
            .install(&staging, &archive, 21, "21.0.13.1+2", &mut || Ok(()))
    };
    assert_eq!(install().unwrap(), "21-21.0.13.1+2");
    assert_eq!(installed_names(&fixture), ["21-21.0.13.1+2"]);
    let resolve = || {
        fixture
            .runtimes
            .resolve(Requirement::declared(Some(21)), None)
            .unwrap()
    };
    assert_eq!(resolve().as_str(), "managed");
    // Installing it again changes nothing.
    install().unwrap();

    let java = fixture.managed("21-21.0.13.1+2/bin/java");
    fs::remove_file(&java).unwrap();
    assert_eq!(resolve(), Resolution::Download { major: 21 });
    install().unwrap();
    assert!(java.is_file());
    assert_eq!(resolve().as_str(), "managed");
    assert_eq!(installed_names(&fixture), ["21-21.0.13.1+2"]);
}

#[test]
fn a_wrong_or_interrupted_install_publishes_nothing() {
    let fixture = Fixture::new();
    let archive = archive(&fixture, "17.0.9");
    {
        let staging = fixture.runtimes.staging().unwrap();
        let mut allow = || Ok(());
        let error = fixture
            .runtimes
            .install(&staging, &archive, 21, "21.0.13.1+2", &mut allow)
            .unwrap_err();
        assert!(error.to_string().contains("not Java 21"), "{error:#}");
        for name in ["../17", "", "a/b"] {
            assert!(
                fixture
                    .runtimes
                    .install(&staging, &archive, 17, name, &mut allow)
                    .is_err()
            );
        }
    }
    {
        let staging = fixture.runtimes.staging().unwrap();
        let cancelled = fixture
            .runtimes
            .install(&staging, &archive, 17, "17.0.9", &mut || bail!("cancelled"));
        assert!(cancelled.is_err());
    }
    assert!(installed_names(&fixture).is_empty());

    // A killed daemon never drops its staging directory; the next start does.
    let staging = fixture.runtimes.staging().unwrap();
    write(&staging.path().join("runtime/bin/java"), "partial");
    std::mem::forget(staging);
    assert_eq!(installed_names(&fixture).len(), 1);
    assert!(fixture.runtimes.list().unwrap().is_empty());
    fixture.runtimes.sweep().unwrap();
    assert!(installed_names(&fixture).is_empty());
}
