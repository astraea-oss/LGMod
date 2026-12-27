//! `lgm minecraft minecraft:<id> launch`: start one of LGMod's own instances.
use anyhow::{Result, bail};
use lgm_core::game_id::GameId;
use lgm_proto::daemon::{
    GetOperationRequest, StartMinecraftLaunchRequest, lgmd_client::LgmdClient,
};
use tonic::{Code, transport::Channel};

pub async fn run(
    client: &mut LgmdClient<Channel>,
    id: GameId,
    account: Option<String>,
    offline: bool,
) -> Result<()> {
    let started = client
        .start_minecraft_launch(StartMinecraftLaunchRequest {
            game_id: id.to_string(),
            instances_directory: String::new(),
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
    println!(
        "Launch operation: {0} (stop it with lgm cancel {0})",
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
            "succeeded" => println!("{} (session {})", operation.message, operation.result_id),
            _ if operation.total_units > 0 => println!(
                "{} ({}%)",
                operation.message,
                operation.completed_units * 100 / operation.total_units
            ),
            _ => println!("{}", operation.message),
        }
    }
    Ok(())
}
