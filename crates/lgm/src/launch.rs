//! `lgm minecraft <instance> launch`, when LGMod starts the game itself.
use anyhow::{Result, bail};
use lgm_core::game_id::GameId;
use lgm_proto::daemon::{
    MinecraftWorkspaceRequest, StartMinecraftLaunchRequest, lgmd_client::LgmdClient,
};
use tonic::{Code, transport::Channel};

use crate::operations;

/// The user's choice, or what LGMod picks for the instance.
pub async fn is_direct(
    client: &mut LgmdClient<Channel>,
    id: &GameId,
    instances_directory: &str,
) -> Result<bool> {
    let workspace = client
        .minecraft_workspace(MinecraftWorkspaceRequest {
            game_id: id.to_string(),
            instances_directory: instances_directory.into(),
            action: "inspect".into(),
            ..Default::default()
        })
        .await?
        .into_inner();
    let workspace: serde_json::Value = serde_json::from_str(&workspace.workspace_json)?;
    Ok(workspace["launcher"] == "direct")
}

pub async fn run(
    client: &mut LgmdClient<Channel>,
    id: GameId,
    instances_directory: String,
    account: Option<String>,
    offline: bool,
) -> Result<()> {
    let started = client
        .start_minecraft_launch(StartMinecraftLaunchRequest {
            game_id: id.to_string(),
            instances_directory,
            account_id: account.unwrap_or_default(),
            offline,
        })
        .await;
    let operation = match started {
        Ok(operation) => operation.into_inner(),
        // Only the user decides to play offline.
        Err(status) if status.code() == Code::Unavailable && !offline => {
            bail!("{} (use --offline to play offline)", status.message())
        }
        Err(status) => return Err(status.into()),
    };
    let done = operations::follow(client, "Launch", operation).await?;
    println!("{} (session {})", done.message, done.result_id);
    Ok(())
}
