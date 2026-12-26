use super::*;
use crate::{
    DaemonService,
    download::tests::{Reply, Server},
};
use lgm_proto::daemon::{
    CancelOperationRequest, GetOperationRequest, ListJavaRuntimesRequest, Operation,
    ResolveJavaRuntimeRequest, StartJavaDownloadRequest, lgmd_server::Lgmd,
};
use sha2::{Digest, Sha256};
use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf, process::Command, time::Duration};
use tonic::Request;

struct Fixture {
    temp: tempfile::TempDir,
    service: DaemonService,
    server: Server,
}

/// A real answer of `/v3/assets/latest/21/hotspot`, shortened. The fields that
/// name the archive are replaced per test.
fn answer(link: &str, checksum: &str, size: usize) -> String {
    let architecture = match HOST_ARCHITECTURE {
        "x86_64" => "x64",
        other => other,
    };
    format!(
        r#"[{{"binary":{{"architecture":"{architecture}","heap_size":"normal","image_type":"jre","jvm_impl":"hotspot","os":"linux",
  "package":{{"checksum":"{checksum}","link":"{link}","name":"OpenJDK21U-jre_x64_linux_hotspot_21.0.13.1_2.tar.gz","size":{size}}},
  "project":"jdk","scm_ref":"jdk-21.0.13.1+2_adopt"}},
 "release_name":"jdk-21.0.13.1+2","vendor":"eclipse",
 "version":{{"build":2,"major":21,"minor":0,"openjdk_version":"21.0.13.1+2-LTS","optional":"LTS","patch":1,"security":13,"semver":"21.0.13+100000002.0.LTS"}}}}]"#
    )
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let service = service(temp.path());
        Self {
            temp,
            service,
            server: Server::start(),
        }
    }
    fn runtimes(&self) -> PathBuf {
        self.temp.path().join("data/minecraft/runtimes")
    }
    fn names(&self) -> Vec<String> {
        fs::read_dir(self.runtimes())
            .map(|entries| {
                entries
                    .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                    .collect()
            })
            .unwrap_or_default()
    }
    /// Publishes an answer for Java 21 pointing at `archive`.
    fn publish(&self, archive: Reply, checksum: Option<&str>) {
        let digest = format!("{:x}", Sha256::digest(&archive.body));
        let size = archive.body.len() + usize::from(archive.stall);
        let link = self.server.reply("/runtime.tar.gz", archive);
        self.lookup(
            21,
            &answer(&link, checksum.unwrap_or(digest.as_str()), size),
        );
    }
    fn lookup(&self, major: u32, body: &str) {
        let architecture = match HOST_ARCHITECTURE {
            "x86_64" => "x64",
            other => other,
        };
        self.server.reply(
            &format!("/v3/assets/latest/{major}/hotspot?architecture={architecture}&os=linux&image_type=jre&vendor=eclipse"),
            Reply::ok(body),
        );
    }
    fn start(&self, major: u32) -> Result<String> {
        let source = Adoptium {
            client: Client::loopback(),
            endpoint: self.server.endpoint.clone(),
        };
        start_download(
            self.service.paths.clone(),
            self.service.database.clone(),
            source,
            major,
        )
        .map(|operation| operation.id)
    }
    async fn operation(&self, id: &str) -> Operation {
        self.service
            .get_operation(Request::new(GetOperationRequest {
                operation_id: id.into(),
            }))
            .await
            .unwrap()
            .into_inner()
    }
    async fn finish(&self, id: &str) -> Operation {
        for _ in 0..1000 {
            let operation = self.operation(id).await;
            if !matches!(operation.state.as_str(), "queued" | "running") {
                return operation;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("operation did not finish");
    }
    async fn resolve(&self, java_override: &str) -> daemon::ResolveJavaRuntimeReply {
        self.service
            .resolve_java_runtime(Request::new(ResolveJavaRuntimeRequest {
                declared_major: 21,
                java_override: java_override.into(),
                ..Default::default()
            }))
            .await
            .unwrap()
            .into_inner()
    }
}

fn service(root: &Path) -> DaemonService {
    let directory = |name: &str| {
        let path = root.join(name);
        fs::create_dir_all(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        path
    };
    let paths = AppPaths {
        runtime_dir: directory("runtime"),
        socket: root.join("runtime/lgmd.sock"),
        data_dir: directory("data"),
        database: root.join("data/lgmd.db"),
        store_dir: directory("store"),
        archives_dir: directory("archives"),
        staging_dir: directory("staging"),
        generations_dir: directory("generations"),
        baseline_dir: directory("baseline"),
        sessions_dir: directory("sessions"),
        outputs_dir: directory("outputs"),
        reservations_dir: directory("reservations"),
    };
    DaemonService {
        database: Arc::new(Database::open(&paths.database).unwrap()),
        paths: Arc::new(paths),
        started_unix_seconds: 0,
    }
}

/// A `.tar.gz` holding a program that answers like Temurin 21.
fn archive() -> Vec<u8> {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("jdk-21.0.13.1+2-jre");
    fs::create_dir_all(home.join("bin")).unwrap();
    fs::create_dir_all(home.join("lib")).unwrap();
    fs::write(home.join("lib/libawt_xawt.so"), "").unwrap();
    fs::write(
        home.join("release"),
        "IMPLEMENTOR=\"Eclipse Adoptium\"\nJAVA_VERSION=\"21.0.13.1\"\n",
    )
    .unwrap();
    let source = temp.path().join("java.c");
    fs::write(
        &source,
        "#include <stdio.h>\nint main(void) { fputs(\"    java.version = 21.0.13.1\\n\", stderr); return 0; }\n",
    )
    .unwrap();
    let run = |command: &mut Command| assert!(command.status().unwrap().success());
    run(Command::new("cc")
        .arg(&source)
        .arg("-o")
        .arg(home.join("bin/java")));
    let output = temp.path().join("runtime.tar.gz");
    run(Command::new("tar")
        .arg("-czf")
        .arg(&output)
        .arg("-C")
        .arg(temp.path())
        .arg("jdk-21.0.13.1+2-jre"));
    fs::read(output).unwrap()
}

#[tokio::test]
async fn a_downloaded_runtime_is_verified_used_and_kept_across_a_restart() {
    let mut fixture = Fixture::new();
    fixture.publish(Reply::ok(archive()), None);
    let id = fixture.start(21).unwrap();
    let done = fixture.finish(&id).await;
    assert_eq!(done.state, "succeeded", "{}", done.error);
    assert_eq!(done.kind, "java_runtime");
    assert_eq!(done.result_id, "21-21.0.13.1+2");
    assert_eq!(done.message, "Java 21.0.13.1+2 is installed");
    assert_eq!(done.completed_units, done.total_units);
    assert_eq!(fixture.names(), ["21-21.0.13.1+2"]);

    fixture.service = service(fixture.temp.path());
    sweep(&fixture.service.paths).unwrap();
    let listed = fixture
        .service
        .list_java_runtimes(Request::new(ListJavaRuntimesRequest {}))
        .await
        .unwrap()
        .into_inner();
    assert!(listed.downloads.is_empty());
    let managed = &listed.runtimes[0];
    assert_eq!(
        (
            managed.source.as_str(),
            managed.major,
            managed.version.as_str()
        ),
        ("managed", 21, "21.0.13.1")
    );

    let automatic = fixture.resolve("").await;
    assert_eq!(automatic.selection, "managed");
    assert_eq!(automatic.runtime.as_ref(), Some(managed));
    let chosen = fixture.resolve(&managed.executable).await;
    assert_eq!(chosen.selection, "override");
    assert_eq!(chosen.runtime.as_ref(), Some(managed));
}

#[tokio::test]
async fn a_download_that_does_not_match_its_checksum_is_not_installed() {
    let fixture = Fixture::new();
    fixture.publish(Reply::ok(archive()), Some(&"0".repeat(64)));
    let id = fixture.start(21).unwrap();
    let failed = fixture.finish(&id).await;
    assert_eq!(failed.state, "failed");
    assert!(
        failed.error.contains("published checksum"),
        "{}",
        failed.error
    );
    assert!(fixture.names().is_empty());

    // Another attempt is possible, and a good archive then installs.
    fixture.publish(Reply::ok(archive()), None);
    let id = fixture.start(21).unwrap();
    assert_eq!(fixture.finish(&id).await.state, "succeeded");
}

#[tokio::test]
async fn a_stalled_download_can_be_seen_and_cancelled() {
    let fixture = Fixture::new();
    fixture.publish(
        Reply {
            stall: true,
            ..Reply::ok("partial")
        },
        None,
    );
    let id = fixture.start(21).unwrap();
    while !fixture
        .server
        .requests()
        .iter()
        .any(|path| path == "/runtime.tar.gz")
    {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let listed = fixture
        .service
        .list_java_runtimes(Request::new(ListJavaRuntimesRequest {}))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(listed.downloads[0].id, id);
    let error = fixture.start(21).unwrap_err().to_string();
    assert!(error.contains("Java 21"), "{error}");

    fixture
        .service
        .cancel_operation(Request::new(CancelOperationRequest {
            operation_id: id.clone(),
        }))
        .await
        .unwrap();
    let cancelled = tokio::time::timeout(Duration::from_secs(5), fixture.finish(&id))
        .await
        .unwrap();
    assert_eq!(cancelled.state, "cancelled");
    assert!(fixture.names().is_empty());
}

#[tokio::test]
async fn unavailable_and_mismatched_builds_are_explained() {
    let fixture = Fixture::new();
    fixture.lookup(24, "[]");
    let id = fixture.start(24).unwrap();
    let missing = fixture.finish(&id).await;
    assert!(missing.error.contains("no Java 24"), "{}", missing.error);

    fixture.lookup(25, &answer("http://127.0.0.1/x", &"0".repeat(64), 5));
    let id = fixture.start(25).unwrap();
    let wrong = fixture.finish(&id).await;
    assert!(wrong.error.contains("different Java"), "{}", wrong.error);

    let refused = fixture
        .service
        .start_java_download(Request::new(StartJavaDownloadRequest { major: 7 }))
        .await
        .unwrap_err();
    assert!(refused.message().contains("Java 7"), "{refused}");
}

#[tokio::test]
async fn resolution_explains_unknown_versions_and_broken_overrides() {
    let fixture = Fixture::new();
    let ask = |minecraft_version: &str, java_override: &str| {
        fixture
            .service
            .resolve_java_runtime(Request::new(ResolveJavaRuntimeRequest {
                minecraft_version: minecraft_version.into(),
                declared_major: 0,
                java_override: java_override.into(),
            }))
    };
    let usual = ask("1.20.1", "").await.unwrap().into_inner();
    assert_eq!(usual.required_major, 17);
    let unknown = ask("24w14a", "").await.unwrap_err();
    assert!(unknown.message().contains("24w14a"), "{unknown}");
    let broken = ask("1.20.1", "/nowhere/java").await.unwrap_err();
    assert!(broken.message().contains("/nowhere/java"), "{broken}");
}
