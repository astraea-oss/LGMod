//! `lgm account`: Microsoft accounts for Minecraft.
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use clap::Subcommand;
use lgm_proto::daemon::{
    CheckMinecraftAccountRequest, ListMinecraftAccountsRequest, MinecraftAccountRequest,
    MinecraftAccounts, MinecraftSignInRequest, SetMinecraftClientIdRequest,
    StartMinecraftSignInRequest, lgmd_client::LgmdClient,
};
use tonic::{Status, transport::Channel};

#[derive(Subcommand)]
pub enum AccountCommand {
    /// Show the signed-in Minecraft accounts.
    List,
    /// Sign in with a code on Microsoft's website.
    Login {
        /// Without a desktop keyring, keep the sign-in in an unencrypted file
        /// that only your user can read.
        #[arg(long)]
        store_in_file: bool,
    },
    /// Choose the account that Minecraft starts with.
    Use {
        /// Username or account ID.
        account: String,
    },
    /// Delete an account's saved sign-in from this computer.
    Logout {
        /// Username or account ID.
        account: String,
    },
    /// Confirm that an account can start Minecraft, renewing its sign-in if needed.
    Check {
        /// Username or account ID; the active account when omitted.
        account: Option<String>,
        /// Check offline play, without contacting Microsoft.
        #[arg(long)]
        offline: bool,
    },
    /// Show, save or clear the Microsoft client ID used for signing in.
    ClientId {
        id: Option<String>,
        #[arg(long, conflicts_with = "id")]
        clear: bool,
    },
}

pub async fn run(client: &mut LgmdClient<Channel>, command: AccountCommand) -> Result<()> {
    // The daemon writes these messages for the user; drop the gRPC details.
    execute(client, command)
        .await
        .map_err(|error| match error.downcast::<Status>() {
            Ok(status) => anyhow!("{}", status.message()),
            Err(error) => error,
        })
}

async fn execute(client: &mut LgmdClient<Channel>, command: AccountCommand) -> Result<()> {
    match command {
        AccountCommand::List => print_accounts(&list(client).await?),
        AccountCommand::Login { store_in_file } => login(client, store_in_file).await?,
        AccountCommand::Use { account } => {
            let account_id = find(&list(client).await?, &account)?;
            let accounts = client
                .set_active_minecraft_account(MinecraftAccountRequest { account_id })
                .await?
                .into_inner();
            print_accounts(&accounts);
        }
        AccountCommand::Logout { account } => {
            let account_id = find(&list(client).await?, &account)?;
            client
                .remove_minecraft_account(MinecraftAccountRequest { account_id })
                .await?;
            println!(
                "Signed out. To also remove the app's access, visit https://account.microsoft.com/privacy/app-access"
            );
        }
        AccountCommand::Check { account, offline } => {
            let account_id = match account {
                Some(account) => find(&list(client).await?, &account)?,
                None => String::new(),
            };
            let checked = client
                .check_minecraft_account(CheckMinecraftAccountRequest {
                    account_id,
                    offline,
                })
                .await?
                .into_inner();
            println!(
                "{} ({}) is ready to play {}.",
                checked.username,
                checked.profile_id,
                if checked.offline { "offline" } else { "online" }
            );
        }
        AccountCommand::ClientId { id, clear } => {
            let accounts = if clear || id.is_some() {
                client
                    .set_minecraft_client_id(SetMinecraftClientIdRequest {
                        client_id: id.unwrap_or_default(),
                    })
                    .await?
                    .into_inner()
            } else {
                list(client).await?
            };
            print_client_id(&accounts);
        }
    }
    Ok(())
}

async fn list(client: &mut LgmdClient<Channel>) -> Result<MinecraftAccounts> {
    Ok(client
        .list_minecraft_accounts(ListMinecraftAccountsRequest {})
        .await?
        .into_inner())
}

/// Usernames are unique at any moment, but a stored one can be out of date.
fn find(accounts: &MinecraftAccounts, wanted: &str) -> Result<String> {
    if let Some(account) = accounts
        .accounts
        .iter()
        .find(|account| account.id == wanted)
    {
        return Ok(account.id.clone());
    }
    let matches: Vec<_> = accounts
        .accounts
        .iter()
        .filter(|account| account.username.eq_ignore_ascii_case(wanted))
        .collect();
    match matches[..] {
        [account] => Ok(account.id.clone()),
        [] => bail!("No signed-in Minecraft account is called {wanted}"),
        _ => bail!(
            "Several accounts are called {wanted}; use the account ID from `lgm account list`"
        ),
    }
}

async fn login(client: &mut LgmdClient<Channel>, allow_file_storage: bool) -> Result<()> {
    let mut sign_in = client
        .start_minecraft_sign_in(StartMinecraftSignInRequest { allow_file_storage })
        .await?
        .into_inner();
    if sign_in.state == "storage_confirmation_required" {
        bail!(
            "{}\nWithout one, LGMod can only keep your sign-in in an unencrypted file. Any program running as your user could read it and use your account.\nTo accept this, run: lgm account login --store-in-file",
            sign_in.detail
        );
    }
    println!(
        "Open {} and enter the code {}\nWaiting for approval. Ctrl+C stops waiting.",
        sign_in.verification_uri, sign_in.user_code
    );
    let request = MinecraftSignInRequest {
        sign_in_id: sign_in.id.clone(),
    };
    while matches!(sign_in.state.as_str(), "waiting" | "verifying" | "saving") {
        tokio::select! {
            () = tokio::time::sleep(Duration::from_secs(1)) => {
                sign_in = client.get_minecraft_sign_in(request.clone()).await?.into_inner();
            }
            result = tokio::signal::ctrl_c() => {
                result?;
                sign_in = client.cancel_minecraft_sign_in(request.clone()).await?.into_inner();
            }
        }
    }
    match sign_in.state.as_str() {
        "succeeded" => {
            println!("Signed in.");
            print_accounts(&list(client).await?);
            Ok(())
        }
        "cancelled" => bail!("The sign-in was cancelled"),
        _ => bail!("{}", sign_in.detail),
    }
}

fn print_accounts(accounts: &MinecraftAccounts) {
    if accounts.accounts.is_empty() {
        println!("No Minecraft account is signed in.");
    }
    for account in &accounts.accounts {
        println!(
            "{} {}\n  id: {}\n  offline play: {}\n  sign-in stored in: {}",
            if account.active { "*" } else { " " },
            account.username,
            account.id,
            if account.ownership_verified_at > 0 {
                "allowed"
            } else {
                "not allowed until ownership is verified online"
            },
            if account.storage == "file" {
                "an unencrypted file"
            } else {
                "the desktop keyring"
            }
        );
    }
    if !accounts.client_id_problem.is_empty() {
        println!("{}", accounts.client_id_problem);
    }
}

fn print_client_id(accounts: &MinecraftAccounts) {
    match accounts.client_id_source.as_str() {
        "environment" => println!("{} (from LGMOD_MSA_CLIENT_ID)", accounts.client_id),
        "saved" => println!("{}", accounts.client_id),
        _ => {}
    }
    if !accounts.client_id_problem.is_empty() {
        println!("{}", accounts.client_id_problem);
    }
}
