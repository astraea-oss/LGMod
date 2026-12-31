//! Follows a daemon Operation until it ends.
use anyhow::{Context, Result, bail};
use lgm_proto::daemon::{GetOperationRequest, Operation, lgmd_client::LgmdClient};
use tonic::transport::Channel;

/// Prints progress. A failed or cancelled operation is an error.
pub async fn follow(
    client: &mut LgmdClient<Channel>,
    label: &str,
    started: Operation,
) -> Result<Operation> {
    println!(
        "{label} operation: {0} (stop it with lgm cancel {0})",
        started.id
    );
    let mut stream = client
        .watch_operation(GetOperationRequest {
            operation_id: started.id,
        })
        .await?
        .into_inner();
    let mut shown = String::new();
    while let Some(operation) = stream.message().await? {
        let line = match operation.state.as_str() {
            "failed" | "cancelled" => bail!("{}", operation.error),
            "succeeded" => return Ok(operation),
            _ if operation.total_units > 0 => format!(
                "{} ({}%)",
                operation.message,
                operation.completed_units * 100 / operation.total_units
            ),
            _ => operation.message,
        };
        if line != shown {
            println!("{line}");
            shown = line;
        }
    }
    None.context("LGMod's background service stopped before the operation ended")
}
