//! `lgm instances`: create, configure and delete Minecraft Instances.
use crate::{minecraft_id, operations};
use anyhow::{Context, Result, bail};
use clap::Subcommand;
use lgm_core::game_id::GameId;
use lgm_proto::daemon::{self as proto, lgmd_client::LgmdClient};
use std::path::PathBuf;
use tonic::transport::Channel;

#[derive(Subcommand)]
pub enum InstanceCommand {
    /// List LGMod, Prism and CurseForge instances.
    List {
        #[arg(long)]
        instances_dir: Option<PathBuf>,
    },
    /// Create an LGMod instance. Without a loader it is vanilla.
    Create {
        name: String,
        #[arg(long)]
        minecraft_version: String,
        /// fabric, quilt, forge or neoforge.
        #[arg(long, requires = "loader_version")]
        loader: Option<String>,
        #[arg(long, requires = "loader")]
        loader_version: Option<String>,
    },
    /// Rename an LGMod instance or change its versions.
    Edit {
        /// Instance ID such as minecraft:<id>.
        instance: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        minecraft_version: Option<String>,
        /// fabric, quilt, forge, neoforge, or vanilla to remove the loader.
        #[arg(long)]
        loader: Option<String>,
        #[arg(long)]
        loader_version: Option<String>,
    },
    /// Show or change Java, memory, JVM arguments and window size for any instance.
    ///
    /// Only the given settings change. Prism and CurseForge files are never modified.
    Settings {
        /// Instance ID. A bare folder name means Prism.
        instance: String,
        #[arg(long)]
        instances_dir: Option<PathBuf>,
        /// Absolute path to a java executable, or auto.
        #[arg(long)]
        java: Option<String>,
        /// Megabytes, or auto.
        #[arg(long, value_parser = automatic_number)]
        min_memory: Option<u32>,
        /// Megabytes, or auto.
        #[arg(long, value_parser = automatic_number)]
        max_memory: Option<u32>,
        /// One JVM argument; repeat for more. Replaces the saved list.
        #[arg(
            long = "jvm-arg",
            allow_hyphen_values = true,
            conflicts_with = "clear_jvm_args"
        )]
        jvm_args: Vec<String>,
        #[arg(long)]
        clear_jvm_args: bool,
        /// WIDTHxHEIGHT such as 1280x720, or auto.
        #[arg(long, value_parser = resolution)]
        resolution: Option<(u32, u32)>,
    },
    /// Turn a Prism or CurseForge instance into an LGMod instance, with its
    /// worlds, settings and LGMod mods. Copies it unless --move is given.
    Adopt {
        /// Instance ID. A bare folder name means Prism.
        instance: String,
        #[arg(long)]
        instances_dir: Option<PathBuf>,
        /// Take the instance away from its launcher instead of copying it.
        #[arg(long = "move")]
        move_files: bool,
        /// Confirm the move.
        #[arg(long)]
        yes: bool,
    },
    /// Create an instance from a .mrpack or a CurseForge .zip.
    Import {
        modpack: PathBuf,
        /// Instead of the modpack's name.
        #[arg(long)]
        name: Option<String>,
        /// An optional file to leave out; repeat for more.
        #[arg(long)]
        skip: Vec<String>,
        /// Only show what the modpack contains.
        #[arg(long)]
        preview: bool,
    },
    /// Move an instance's whole folder, including worlds, to the system Trash.
    Delete {
        /// Instance ID. A bare folder name means Prism.
        instance: String,
        #[arg(long)]
        instances_dir: Option<PathBuf>,
        /// Confirm the deletion.
        #[arg(long)]
        yes: bool,
    },
    /// List Minecraft versions, newest first.
    Versions {
        /// Include snapshots and old alpha/beta versions.
        #[arg(long)]
        all: bool,
        #[arg(long)]
        refresh: bool,
    },
}

/// Zero is the wire value for "choose automatically".
fn automatic_number(value: &str) -> Result<u32, String> {
    if value == "auto" {
        return Ok(0);
    }
    value
        .parse()
        .ok()
        .filter(|number| *number > 0)
        .ok_or_else(|| "use a number of megabytes, or auto".into())
}
fn resolution(value: &str) -> Result<(u32, u32), String> {
    if value == "auto" {
        return Ok((0, 0));
    }
    value
        .split_once('x')
        .and_then(|(width, height)| Some((width.parse().ok()?, height.parse().ok()?)))
        .filter(|(width, height)| *width > 0 && *height > 0)
        .ok_or_else(|| "use WIDTHxHEIGHT such as 1280x720, or auto".into())
}

fn directory(path: Option<PathBuf>) -> String {
    path.map(|path| path.display().to_string())
        .unwrap_or_default()
}

fn describe(instance: &proto::MinecraftInstance) -> String {
    let owner = match instance.origin.as_str() {
        "native" => "LGMod",
        "prism" => "Prism",
        "curseforge" => "CurseForge",
        other => other,
    };
    let mut text = format!(
        "{} — {} ({owner})\n  Minecraft {} · {}",
        instance.game_id, instance.name, instance.minecraft_version, instance.loader
    );
    if !instance.loader_version.is_empty() {
        text += &format!(" {}", instance.loader_version);
    }
    text += &format!("\n  folder: {}", instance.instance_directory);
    for warning in &instance.warnings {
        text += &format!("\n  review: {warning}");
    }
    text
}

fn describe_settings(settings: &proto::MinecraftRuntimeSettings) -> String {
    let memory = |value: u32| {
        if value == 0 {
            "auto".to_owned()
        } else {
            format!("{value} MB")
        }
    };
    let java = if settings.java_path.is_empty() {
        "auto"
    } else {
        &settings.java_path
    };
    let window = if settings.window_width == 0 {
        "auto".to_owned()
    } else {
        format!("{}x{}", settings.window_width, settings.window_height)
    };
    let mut text = format!(
        "java: {java}\nminimum memory: {}\nmaximum memory: {}\nwindow: {window}\nJVM arguments:",
        memory(settings.min_memory_mb),
        memory(settings.max_memory_mb)
    );
    if settings.jvm_arguments.is_empty() {
        text += " none";
    }
    for argument in &settings.jvm_arguments {
        text += &format!("\n  {argument}");
    }
    text
}

fn describe_modpack(pack: &proto::MinecraftModpack) -> String {
    let mut text = format!(
        "{} {}\n  Minecraft {} · {} {}\n  files to download: {}",
        pack.name,
        pack.version,
        pack.minecraft_version,
        pack.loader,
        pack.loader_version,
        pack.file_count
    );
    for file in &pack.optional_files {
        text += &format!("\n  optional: {file}");
    }
    for note in &pack.notes {
        text += &format!("\n  note: {note}");
    }
    text
}

async fn list(
    client: &mut LgmdClient<Channel>,
    instances_directory: String,
) -> Result<proto::ListMinecraftInstancesReply> {
    Ok(client
        .list_minecraft_instances(proto::ListMinecraftInstancesRequest {
            instances_directory,
        })
        .await?
        .into_inner())
}

pub async fn run(client: &mut LgmdClient<Channel>, command: InstanceCommand) -> Result<()> {
    match command {
        InstanceCommand::List { instances_dir } => {
            let reply = list(client, directory(instances_dir)).await?;
            for instance in &reply.instances {
                println!("{}", describe(instance));
            }
            for issue in &reply.issues {
                println!("Needs review: {} — {}", issue.instance_id, issue.detail);
            }
            println!(
                "{} instance(s), {} issue(s). External folder: {}",
                reply.instances.len(),
                reply.issues.len(),
                reply.instances_directory
            );
        }
        InstanceCommand::Create {
            name,
            minecraft_version,
            loader,
            loader_version,
        } => {
            let created = client
                .create_minecraft_instance(proto::CreateMinecraftInstanceRequest {
                    name,
                    minecraft_version,
                    loader: loader.unwrap_or_default(),
                    loader_version: loader_version.unwrap_or_default(),
                })
                .await?
                .into_inner();
            println!("Created {}", describe(&created));
        }
        InstanceCommand::Edit {
            instance,
            name,
            minecraft_version,
            loader,
            loader_version,
        } => {
            if [&name, &minecraft_version, &loader, &loader_version]
                .into_iter()
                .flatten()
                .any(|value| value.is_empty())
            {
                bail!("Values cannot be empty; leave out what should not change");
            }
            let updated = client
                .update_minecraft_instance(proto::UpdateMinecraftInstanceRequest {
                    game_id: instance.parse::<GameId>()?.to_string(),
                    name: name.unwrap_or_default(),
                    minecraft_version: minecraft_version.unwrap_or_default(),
                    loader: loader.unwrap_or_default(),
                    loader_version: loader_version.unwrap_or_default(),
                })
                .await?
                .into_inner();
            println!("{}", describe(&updated));
        }
        InstanceCommand::Settings {
            instance,
            instances_dir,
            java,
            min_memory,
            max_memory,
            jvm_args,
            clear_jvm_args,
            resolution,
        } => {
            let game_id = minecraft_id(&instance)?.to_string();
            let instances_directory = directory(instances_dir);
            let current = client
                .get_minecraft_runtime_settings(proto::GetMinecraftRuntimeSettingsRequest {
                    game_id: game_id.clone(),
                    instances_directory: instances_directory.clone(),
                })
                .await?
                .into_inner();
            let mut settings = current.clone();
            if let Some(java) = java {
                settings.java_path = if java == "auto" { String::new() } else { java };
            }
            if let Some(memory) = min_memory {
                settings.min_memory_mb = memory;
            }
            if let Some(memory) = max_memory {
                settings.max_memory_mb = memory;
            }
            if clear_jvm_args || !jvm_args.is_empty() {
                settings.jvm_arguments = jvm_args;
            }
            if let Some((width, height)) = resolution {
                (settings.window_width, settings.window_height) = (width, height);
            }
            if settings != current {
                settings = client
                    .set_minecraft_runtime_settings(proto::SetMinecraftRuntimeSettingsRequest {
                        game_id,
                        instances_directory,
                        settings: Some(settings),
                    })
                    .await?
                    .into_inner();
            }
            println!("{}", describe_settings(&settings));
        }
        InstanceCommand::Adopt {
            instance,
            instances_dir,
            move_files,
            yes,
        } => {
            let id = minecraft_id(&instance)?;
            let reply = list(client, directory(instances_dir)).await?;
            let target = reply
                .instances
                .into_iter()
                .find(|instance| instance.game_id == id.as_str())
                .with_context(|| format!("{id} was not found"))?;
            if move_files && !yes {
                bail!(
                    "This takes the whole instance, including worlds, away from its launcher. Repeat with --yes to continue, or leave out --move to copy it.\n{}",
                    describe(&target)
                );
            }
            let started = client
                .start_minecraft_adoption(proto::StartMinecraftAdoptionRequest {
                    game_id: target.game_id,
                    instances_directory: reply.instances_directory,
                    instance_directory: target.instance_directory,
                    move_files,
                })
                .await?
                .into_inner();
            let done = operations::follow(client, "Adoption", started).await?;
            println!("{}: {}", done.result_id, done.message);
        }
        InstanceCommand::Import {
            modpack,
            name,
            skip,
            preview,
        } => {
            let path = std::path::absolute(modpack)?.display().to_string();
            let pack = client
                .preview_minecraft_modpack(proto::PreviewMinecraftModpackRequest {
                    path: path.clone(),
                })
                .await?
                .into_inner();
            println!("{}", describe_modpack(&pack));
            if preview {
                return Ok(());
            }
            let started = client
                .start_minecraft_modpack_import(proto::StartMinecraftModpackImportRequest {
                    path,
                    name: name.unwrap_or_default(),
                    skip_files: skip,
                })
                .await?
                .into_inner();
            let done = operations::follow(client, "Import", started).await?;
            println!("{}: {}", done.result_id, done.message);
        }
        InstanceCommand::Delete {
            instance,
            instances_dir,
            yes,
        } => {
            let id = minecraft_id(&instance)?;
            let reply = list(client, directory(instances_dir)).await?;
            let target = reply
                .instances
                .into_iter()
                .find(|instance| instance.game_id == id.as_str())
                .with_context(|| format!("{id} was not found"))?;
            if !yes {
                bail!(
                    "This moves the whole folder, including worlds, to the Trash. Repeat with --yes to continue.\n{}",
                    describe(&target)
                );
            }
            client
                .delete_minecraft_instance(proto::DeleteMinecraftInstanceRequest {
                    instances_directory: reply.instances_directory,
                    instance_id: target.instance_id,
                    instance_directory: target.instance_directory,
                    game_id: target.game_id,
                })
                .await?;
            println!("Moved {} to the Trash.", target.name);
        }
        InstanceCommand::Versions { all, refresh } => {
            let reply = client
                .list_minecraft_versions(proto::ListMinecraftVersionsRequest { refresh })
                .await?
                .into_inner();
            for version in &reply.versions {
                if version.kind == "release" {
                    println!("{}", version.id);
                } else if all {
                    println!("{} ({})", version.id, version.kind.replace('_', " "));
                }
            }
            if !reply.refresh_error.is_empty() {
                eprintln!("Showing the saved list: {}", reply.refresh_error);
            }
        }
    }
    Ok(())
}
