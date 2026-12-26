//! `lgm java`: installed Java runtimes and the ones LGMod manages.
use std::path::PathBuf;

use anyhow::{Result, bail};
use clap::Subcommand;
use lgm_proto::daemon::{
    GetOperationRequest, JavaRuntime, ListJavaRuntimesRequest, ResolveJavaRuntimeRequest,
    StartJavaDownloadRequest, lgmd_client::LgmdClient,
};
use tonic::transport::Channel;

#[derive(Subcommand)]
pub enum JavaCommand {
    /// List the Java runtimes on this system and those managed by LGMod.
    List,
    /// Download the newest Temurin runtime of a major version, such as 21.
    Install { major: u32 },
    /// Show which Java a Minecraft version would run on.
    Resolve {
        minecraft_version: String,
        /// Check this Java home or executable instead of choosing automatically.
        #[arg(long = "java")]
        java_override: Option<PathBuf>,
    },
}

fn print_runtime(runtime: &JavaRuntime) {
    let vendor = if runtime.vendor.is_empty() {
        "unknown vendor"
    } else {
        &runtime.vendor
    };
    println!(
        "Java {} — {} ({vendor}, {}, {}{})\n  {}",
        runtime.major,
        runtime.version,
        runtime.architecture,
        runtime.source,
        if runtime.headless { ", headless" } else { "" },
        runtime.executable
    );
}

pub async fn run(client: &mut LgmdClient<Channel>, command: JavaCommand) -> Result<()> {
    match command {
        JavaCommand::List => {
            let reply = client
                .list_java_runtimes(ListJavaRuntimesRequest {})
                .await?
                .into_inner();
            if reply.runtimes.is_empty() {
                println!("No Java runtimes found. Use lgm java install <major>.");
            }
            reply.runtimes.iter().for_each(print_runtime);
            for operation in reply.downloads {
                println!("{} (operation {})", operation.message, operation.id);
            }
        }
        JavaCommand::Install { major } => {
            let operation = client
                .start_java_download(StartJavaDownloadRequest { major })
                .await?
                .into_inner();
            println!(
                "Java download operation: {0} (stop it with lgm cancel {0})",
                operation.id
            );
            let mut stream = client
                .watch_operation(GetOperationRequest {
                    operation_id: operation.id,
                })
                .await?
                .into_inner();
            while let Some(operation) = stream.message().await? {
                match operation.state.as_str() {
                    "failed" | "cancelled" => bail!("{}", operation.error),
                    _ if operation.total_units > 0 => println!(
                        "{} ({}%)",
                        operation.message,
                        operation.completed_units * 100 / operation.total_units
                    ),
                    _ => println!("{}", operation.message),
                }
            }
        }
        JavaCommand::Resolve {
            minecraft_version,
            java_override,
        } => {
            let reply = client
                .resolve_java_runtime(ResolveJavaRuntimeRequest {
                    minecraft_version,
                    declared_major: 0,
                    java_override: java_override
                        .map(std::path::absolute)
                        .transpose()?
                        .map(|path| path.display().to_string())
                        .unwrap_or_default(),
                })
                .await?
                .into_inner();
            println!("Needs Java {}", reply.required_major);
            match &reply.runtime {
                Some(runtime) => print_runtime(runtime),
                None => println!(
                    "Not installed. Use lgm java install {}.",
                    reply.required_major
                ),
            }
            for warning in reply.warnings {
                println!("  review: {warning}");
            }
        }
    }
    Ok(())
}
