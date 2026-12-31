//! `lgm curseforge-key`: the API key that lets LGMod look up CurseForge files.
use std::io::Read;

use anyhow::{Result, bail};
use clap::Subcommand;
use lgm_proto::daemon::{
    CurseForgeKey, GetCurseForgeKeyRequest, SetCurseForgeKeyRequest, lgmd_client::LgmdClient,
};
use tonic::transport::Channel;

#[derive(Subcommand)]
pub enum KeyCommand {
    /// Show whether a key is saved, and where. The key itself is never shown.
    Status,
    /// Save the key given on standard input, as in: lgm curseforge-key set < key.txt
    Set {
        /// Without a desktop keyring, keep the key in an unencrypted file that
        /// only your user can read.
        #[arg(long)]
        store_in_file: bool,
    },
    /// Delete the saved key.
    Remove,
}

pub async fn run(client: &mut LgmdClient<Channel>, command: KeyCommand) -> Result<()> {
    let set = |key, allow_file_storage| SetCurseForgeKeyRequest {
        key,
        allow_file_storage,
    };
    let status = match command {
        KeyCommand::Status => client.get_curse_forge_key(GetCurseForgeKeyRequest {}).await,
        // Never an argument: other processes can read those.
        KeyCommand::Set { store_in_file } => {
            let mut key = String::new();
            std::io::stdin().take(4096).read_to_string(&mut key)?;
            if key.trim().is_empty() {
                bail!("Give the key on standard input, as in: lgm curseforge-key set < key.txt");
            }
            client.set_curse_forge_key(set(key, store_in_file)).await
        }
        KeyCommand::Remove => client.set_curse_forge_key(set(String::new(), false)).await,
    }?
    .into_inner();
    if status.storage_confirmation_required {
        bail!(
            "Nothing was saved. {} Use --store-in-file to keep the key in an unencrypted file that only your user can read.",
            status.detail
        );
    }
    println!("{}", describe(&status));
    Ok(())
}

fn describe(status: &CurseForgeKey) -> &'static str {
    match status.storage.as_str() {
        "" => "No CurseForge API key is saved.",
        "keyring" => "A CurseForge API key is saved in the desktop keyring.",
        "file" => "A CurseForge API key is saved in an unencrypted file only your user can read.",
        _ => "The CurseForge API key comes from LGMOD_CURSEFORGE_API_KEY.",
    }
}
