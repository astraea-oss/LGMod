//! Microsoft accounts for Minecraft. Tokens stay in the daemon; the window
//! only sees the code the user types.
use lgm_core::paths::AppPaths;
use lgm_proto::daemon::{
    CheckMinecraftAccountRequest, ListMinecraftAccountsRequest, MinecraftAccountRequest,
    MinecraftAccounts, MinecraftSignIn, MinecraftSignInRequest, SetMinecraftClientIdRequest,
    StartMinecraftSignInRequest, lgmd_client::LgmdClient,
};
use serde::Serialize;
use tonic::{Response, Status, transport::Channel};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountsSummary {
    accounts: Vec<AccountSummary>,
    client_id: String,
    client_id_source: String,
    client_id_problem: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AccountSummary {
    id: String,
    profile_id: String,
    username: String,
    active: bool,
    ownership_verified_at: u64,
    storage: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInSummary {
    id: String,
    state: String,
    user_code: String,
    verification_uri: String,
    expires_at: u64,
    detail: String,
}

fn accounts_summary(
    reply: Result<Response<MinecraftAccounts>, Status>,
) -> Result<AccountsSummary, String> {
    let value = reply.map_err(message)?.into_inner();
    Ok(AccountsSummary {
        accounts: value
            .accounts
            .into_iter()
            .map(|account| AccountSummary {
                id: account.id,
                profile_id: account.profile_id,
                username: account.username,
                active: account.active,
                ownership_verified_at: account.ownership_verified_at,
                storage: account.storage,
            })
            .collect(),
        client_id: value.client_id,
        client_id_source: value.client_id_source,
        client_id_problem: value.client_id_problem,
    })
}

fn sign_in_summary(
    reply: Result<Response<MinecraftSignIn>, Status>,
) -> Result<SignInSummary, String> {
    let value = reply.map_err(message)?.into_inner();
    Ok(SignInSummary {
        id: value.id,
        state: value.state,
        user_code: value.user_code,
        verification_uri: value.verification_uri,
        expires_at: value.expires_at,
        detail: value.detail,
    })
}

fn message(status: Status) -> String {
    status.message().to_owned()
}

async fn daemon() -> Result<LgmdClient<Channel>, String> {
    let paths = AppPaths::discover().map_err(|error| error.to_string())?;
    crate::connect_or_start(&paths).await
}

#[tauri::command]
pub async fn minecraft_accounts() -> Result<AccountsSummary, String> {
    accounts_summary(
        daemon()
            .await?
            .list_minecraft_accounts(ListMinecraftAccountsRequest {})
            .await,
    )
}

#[tauri::command]
pub async fn set_minecraft_client_id(client_id: String) -> Result<AccountsSummary, String> {
    accounts_summary(
        daemon()
            .await?
            .set_minecraft_client_id(SetMinecraftClientIdRequest { client_id })
            .await,
    )
}

#[tauri::command]
pub async fn set_active_minecraft_account(account_id: String) -> Result<AccountsSummary, String> {
    accounts_summary(
        daemon()
            .await?
            .set_active_minecraft_account(MinecraftAccountRequest { account_id })
            .await,
    )
}

#[tauri::command]
pub async fn remove_minecraft_account(account_id: String) -> Result<AccountsSummary, String> {
    accounts_summary(
        daemon()
            .await?
            .remove_minecraft_account(MinecraftAccountRequest { account_id })
            .await,
    )
}

/// Confirms ownership online, renewing the sign-in when needed.
#[tauri::command]
pub async fn check_minecraft_account(account_id: String) -> Result<(), String> {
    daemon()
        .await?
        .check_minecraft_account(CheckMinecraftAccountRequest {
            account_id,
            offline: false,
        })
        .await
        .map_err(message)?;
    Ok(())
}

#[tauri::command]
pub async fn start_minecraft_sign_in(allow_file_storage: bool) -> Result<SignInSummary, String> {
    sign_in_summary(
        daemon()
            .await?
            .start_minecraft_sign_in(StartMinecraftSignInRequest { allow_file_storage })
            .await,
    )
}

#[tauri::command]
pub async fn minecraft_sign_in(sign_in_id: String) -> Result<SignInSummary, String> {
    sign_in_summary(
        daemon()
            .await?
            .get_minecraft_sign_in(MinecraftSignInRequest { sign_in_id })
            .await,
    )
}

#[tauri::command]
pub async fn cancel_minecraft_sign_in(sign_in_id: String) -> Result<SignInSummary, String> {
    sign_in_summary(
        daemon()
            .await?
            .cancel_minecraft_sign_in(MinecraftSignInRequest { sign_in_id })
            .await,
    )
}

/// Opens the address the daemon received and checked, never one from the window.
#[tauri::command]
pub async fn open_minecraft_sign_in_page(sign_in_id: String) -> Result<(), String> {
    let sign_in = minecraft_sign_in(sign_in_id).await?;
    std::process::Command::new("xdg-open")
        .arg(sign_in.verification_uri)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|error| format!("Open the Microsoft sign-in page: {error}"))?;
    Ok(())
}
