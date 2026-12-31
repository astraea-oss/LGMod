//! Java runtime commands. All decisions are made by the daemon.
use super::*;
use lgm_proto::daemon::{
    ListJavaRuntimesRequest, ResolveJavaRuntimeRequest, StartJavaDownloadRequest,
};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct JavaRuntime {
    source: String,
    executable: String,
    major: u32,
    version: String,
    vendor: String,
    architecture: String,
    headless: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct JavaSnapshot {
    runtimes: Vec<JavaRuntime>,
    downloads: Vec<OperationSummary>,
    architecture: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct JavaResolution {
    required_major: u32,
    selection: String,
    runtime: Option<JavaRuntime>,
    warnings: Vec<String>,
}

fn runtime(value: lgm_proto::daemon::JavaRuntime) -> JavaRuntime {
    JavaRuntime {
        source: value.source,
        executable: value.executable,
        major: value.major,
        version: value.version,
        vendor: value.vendor,
        architecture: value.architecture,
        headless: value.headless,
    }
}

#[tauri::command]
pub(super) async fn java_runtimes() -> Result<JavaSnapshot, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let reply = client
        .list_java_runtimes(ListJavaRuntimesRequest {})
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    Ok(JavaSnapshot {
        runtimes: reply.runtimes.into_iter().map(runtime).collect(),
        downloads: reply.downloads.into_iter().map(operation_summary).collect(),
        architecture: reply.architecture,
    })
}

#[tauri::command]
pub(super) async fn resolve_java_runtime(
    minecraft_version: String,
    java_override: String,
) -> Result<JavaResolution, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let reply = client
        .resolve_java_runtime(ResolveJavaRuntimeRequest {
            minecraft_version,
            declared_major: 0,
            java_override,
        })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    Ok(JavaResolution {
        required_major: reply.required_major,
        selection: reply.selection,
        runtime: reply.runtime.map(runtime),
        warnings: reply.warnings,
    })
}

#[tauri::command]
pub(super) async fn download_java_runtime(major: u32) -> Result<OperationSummary, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    let mut client = connect_or_start(&paths).await?;
    let operation = client
        .start_java_download(StartJavaDownloadRequest { major })
        .await
        .map_err(|error| error.message().to_owned())?
        .into_inner();
    Ok(operation_summary(operation))
}
