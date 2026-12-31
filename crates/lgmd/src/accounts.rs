//! Microsoft accounts for Minecraft: signing in, renewing, switching and
//! handing launch credentials to the game.
//!
//! Refresh tokens live in [`tokens`]; Minecraft access tokens only in memory.
//! Only accounts whose ownership was verified online are ever saved.
use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use lgm_core::{
    credentials::{Redactor, Secret},
    minecraft_session::now,
};
use lgm_proto::daemon as proto;
use tokio::{sync::Notify, time::Instant};
use tonic::Status;
use uuid::Uuid;

use crate::{
    database::{AccountRecord, Database, Storage},
    keyring::{DesktopKeyring, Keyring, KeyringError},
};

mod error;
mod microsoft;
#[cfg(test)]
mod tests;
mod tokens;

pub use error::{AuthError, Problem};
use microsoft::{Approval, Client, DeviceCode, Endpoints, Profile};
use tokens::Tokens;

const CLIENT_ID_VARIABLE: &str = "LGMOD_MSA_CLIENT_ID";
/// Renew early: servers check the token again when the player joins them.
const RENEW_BEFORE_EXPIRY: u64 = 60 * 60;
/// Launchers pass a placeholder offline, since the game rejects an empty value.
const OFFLINE_TOKEN: &str = "0";

pub struct Config {
    endpoints: Endpoints,
    keyring: Box<dyn Keyring>,
    environment_client_id: Option<String>,
    /// The length of the seconds Microsoft counts in; shorter in tests.
    second: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            endpoints: Endpoints::default(),
            keyring: Box::new(DesktopKeyring),
            environment_client_id: std::env::var(CLIENT_ID_VARIABLE)
                .ok()
                .map(|id| id.trim().to_owned())
                .filter(|id| !id.is_empty()),
            second: Duration::from_secs(1),
        }
    }
}

/// Everything the game needs to know about the player. Only `access_token`
/// is secret; deliver it to the game without storing it anywhere.
#[derive(Clone, Debug)]
pub struct LaunchCredentials {
    /// LGMod's identity for the account, to ask for the same one again.
    pub account_id: String,
    pub username: String,
    /// The player's UUID without dashes.
    pub profile_id: String,
    pub access_token: Secret,
    pub client_id: String,
    pub play: Play,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Play {
    Online,
    Offline,
}

struct CachedLogin {
    access: Secret,
    expires_at: u64,
}

pub struct Accounts {
    database: Arc<Database>,
    client: Client,
    tokens: Tokens,
    environment_client_id: Option<String>,
    second: Duration,
    /// Held while an account's stored token changes, so a renewal cannot
    /// bring back an account that was just removed.
    changing: tokio::sync::Mutex<()>,
    logins: Mutex<HashMap<String, CachedLogin>>,
    sign_in: Mutex<Option<Arc<SignIn>>>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|lock| lock.into_inner())
}

impl Accounts {
    pub fn new(
        database: Arc<Database>,
        data_dir: &Path,
        redactor: Redactor,
    ) -> anyhow::Result<Self> {
        Self::with(database, data_dir, redactor, Config::default())
    }

    fn with(
        database: Arc<Database>,
        data_dir: &Path,
        redactor: Redactor,
        config: Config,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            database,
            client: Client::new(config.endpoints, redactor)?,
            tokens: Tokens::new(config.keyring, data_dir),
            environment_client_id: config.environment_client_id,
            second: config.second,
            changing: tokio::sync::Mutex::new(()),
            logins: Mutex::default(),
            sign_in: Mutex::default(),
        })
    }

    /// The configured client ID, or why signing in is not possible.
    fn client_id(&self) -> Result<String, AuthError> {
        let id = match &self.environment_client_id {
            Some(id) => id.clone(),
            None => self.database.minecraft_client_id()?.ok_or_else(|| {
                AuthError::refused(format!(
                    "Signing in is not available yet: LGMod's own Microsoft client ID is still waiting for approval. To use your own app registration, save its client ID in LGMod or start lgmd with {CLIENT_ID_VARIABLE}."
                ))
            })?,
        };
        valid_client_id(&id)?;
        Ok(id)
    }

    fn account(&self, id: &str) -> Result<AccountRecord, AuthError> {
        self.database
            .minecraft_accounts()?
            .into_iter()
            .find(|account| {
                if id.is_empty() {
                    account.active
                } else {
                    account.id == id
                }
            })
            .ok_or_else(|| {
                AuthError::sign_in_again(if id.is_empty() {
                    "Sign in to a Minecraft account first."
                } else {
                    "This Minecraft account is no longer signed in."
                })
            })
    }

    /// Credentials for one launch, renewing the sign-in when needed. An empty
    /// `account_id` means the active account.
    ///
    /// Offline play is only for accounts whose ownership was verified before.
    /// A failed online check with [`Problem::Unavailable`] leaves that intact.
    pub async fn launch_credentials(
        self: &Arc<Self>,
        account_id: &str,
        play: Play,
    ) -> Result<LaunchCredentials, AuthError> {
        if play == Play::Offline {
            let account = self.account(account_id)?;
            if account.ownership_verified_at.is_none() {
                return Err(AuthError::not_owned(format!(
                    "{} cannot play offline: ownership of Minecraft: Java Edition is not verified. Go online and check the account first.",
                    account.username
                )));
            }
            return Ok(credentials(account, Secret::new(OFFLINE_TOKEN), play));
        }
        // A caller that gives up must not interrupt the exchange between
        // receiving a rotated refresh token and storing it.
        let accounts = self.clone();
        let account_id = account_id.to_owned();
        tokio::spawn(async move { accounts.online_credentials(&account_id).await })
            .await
            .map_err(|_| AuthError::refused("The account check stopped unexpectedly."))?
    }

    async fn online_credentials(&self, account_id: &str) -> Result<LaunchCredentials, AuthError> {
        let _changing = self.changing.lock().await;
        let mut account = self.account(account_id)?;
        if let Some(login) = locked(&self.logins).get(&account.id)
            && login.expires_at > now() + RENEW_BEFORE_EXPIRY
        {
            return Ok(credentials(account, login.access.clone(), Play::Online));
        }
        let stored = self
            .tokens
            .load(account.storage, &account.id)
            .await?
            .ok_or_else(|| {
                AuthError::sign_in_again(format!(
                    "The saved sign-in for {} is missing. Sign in to the account again.",
                    account.username
                ))
            })?;
        let renewed = self.client.refresh(&account.client_id, &stored).await?;
        // The previous refresh token may stop working, so store the new one
        // before anything else can fail.
        if let Some(refresh) = &renewed.refresh {
            self.tokens
                .store(account.storage, &account.id, refresh)
                .await?;
        }
        let (profile, login) = match self.verified_login(&renewed.access).await {
            Err(error) if error.problem == Problem::NotOwned => {
                locked(&self.logins).remove(&account.id);
                self.database.revoke_minecraft_ownership(&account.id)?;
                return Err(error);
            }
            result => result?,
        };
        if profile.id != account.profile_id {
            return Err(AuthError::sign_in_again(
                "The saved sign-in belongs to a different player. Sign in to the account again.",
            ));
        }
        self.database
            .confirm_minecraft_ownership(&account.id, &profile.username, now())?;
        account.username = profile.username;
        let access = login.access.clone();
        locked(&self.logins).insert(account.id.clone(), login);
        Ok(credentials(account, access, Play::Online))
    }

    async fn verified_login(
        &self,
        microsoft_access: &Secret,
    ) -> Result<(Profile, CachedLogin), AuthError> {
        let login = self.client.minecraft_login(microsoft_access).await?;
        let profile = self.client.owned_profile(&login.access).await?;
        let login = CachedLogin {
            access: login.access,
            expires_at: now().saturating_add(login.expires_in),
        };
        Ok((profile, login))
    }

    /// Runs one sign-in from the shown code to a saved account.
    async fn complete(
        &self,
        sign_in: &SignIn,
        client_id: String,
        storage: Storage,
        device: DeviceCode,
    ) -> Result<String, AuthError> {
        let microsoft = self.approval(&client_id, &device).await?;
        let refresh = microsoft.refresh.ok_or_else(|| {
            AuthError::refused("Microsoft did not allow LGMod to stay signed in. Try again.")
        })?;
        sign_in.advance(State::Verifying);
        let (profile, login) = self.verified_login(&microsoft.access).await?;

        let _changing = self.changing.lock().await;
        if !sign_in.advance(State::Saving) {
            return Err(AuthError::refused("The sign-in was cancelled."));
        }
        let previous = self
            .database
            .minecraft_accounts()?
            .into_iter()
            .find(|account| account.profile_id == profile.id);
        let id = previous
            .as_ref()
            .map_or_else(|| Uuid::new_v4().to_string(), |account| account.id.clone());
        // Only the old token surely fits the old record, should that one stay.
        // Signing in is also how a damaged one is repaired, so not being able
        // to read it is no error; then the new one is the best there is.
        let in_place = previous
            .as_ref()
            .is_some_and(|account| account.storage == storage);
        let replaced = if in_place {
            self.tokens.load(storage, &id).await.ok().flatten()
        } else {
            None
        };
        self.tokens.store(storage, &id, &refresh).await?;
        let saved = self.database.save_minecraft_account(&AccountRecord {
            id: id.clone(),
            profile_id: profile.id,
            username: profile.username,
            client_id,
            storage,
            active: true,
            ownership_verified_at: Some(now()),
        });
        if let Err(error) = saved {
            let undone = match replaced {
                Some(token) => self.tokens.store(storage, &id, &token).await,
                None if in_place => Ok(()),
                None => self.tokens.delete(storage, &id).await,
            };
            if let Err(error) = undone {
                tracing::warn!(%error, "an unused Minecraft sign-in could not be removed");
            }
            return Err(error.into());
        }
        if let Some(previous) = previous
            && previous.storage != storage
            && let Err(error) = self.tokens.delete(previous.storage, &id).await
        {
            tracing::warn!(%error, "an older copy of a Minecraft sign-in could not be deleted");
        }
        locked(&self.logins).insert(id.clone(), login);
        Ok(id)
    }

    async fn approval(
        &self,
        client_id: &str,
        device: &DeviceCode,
    ) -> Result<microsoft::MicrosoftTokens, AuthError> {
        let seconds = |count: u64| self.second * u32::try_from(count).unwrap_or(u32::MAX);
        let deadline = Instant::now() + seconds(device.expires_in);
        let mut interval = device.interval;
        loop {
            tokio::time::sleep(seconds(interval)).await;
            if Instant::now() >= deadline {
                return Err(microsoft::code_expired());
            }
            match self.client.poll(client_id, &device.device_code).await {
                Ok(Approval::Granted(tokens)) => return Ok(tokens),
                Ok(Approval::Pending) => {}
                Ok(Approval::SlowDown) => interval += 5,
                // RFC 8628 asks for a back-off when the server is unreachable.
                Err(error) if error.problem == Problem::Unavailable => {
                    interval = (interval * 2).min(60);
                }
                Err(error) => return Err(error),
            }
        }
    }
}

fn credentials(account: AccountRecord, access_token: Secret, play: Play) -> LaunchCredentials {
    LaunchCredentials {
        account_id: account.id,
        username: account.username,
        profile_id: account.profile_id,
        access_token,
        client_id: account.client_id,
        play,
    }
}

fn valid_client_id(id: &str) -> Result<(), AuthError> {
    // Uuid also accepts braces and undashed forms, which Microsoft does not.
    if id.len() == 36 && Uuid::parse_str(id).is_ok() {
        return Ok(());
    }
    Err(AuthError::refused(
        "The Microsoft client ID is not valid. It looks like 00000000-0000-0000-0000-000000000000 and is shown as \"Application (client) ID\" in the app registration.",
    ))
}

/// One attempt to sign in. It only exists in memory.
struct SignIn {
    id: String,
    user_code: String,
    verification_uri: String,
    expires_at: u64,
    progress: Mutex<Progress>,
    cancelled: Notify,
}

struct Progress {
    state: State,
    detail: String,
    account_id: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Waiting,
    Verifying,
    Saving,
    Succeeded,
    Failed,
    Cancelled,
}

impl State {
    fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Verifying => "verifying",
            Self::Saving => "saving",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

impl SignIn {
    fn new(device: &DeviceCode) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            user_code: device.user_code.clone(),
            verification_uri: device.verification_uri.clone(),
            expires_at: now() + device.expires_in,
            progress: Mutex::new(Progress {
                state: State::Waiting,
                detail: String::new(),
                account_id: String::new(),
            }),
            cancelled: Notify::new(),
        }
    }

    /// False when the user cancelled first.
    fn advance(&self, state: State) -> bool {
        let mut progress = locked(&self.progress);
        if progress.state == State::Cancelled {
            return false;
        }
        progress.state = state;
        true
    }

    /// Saving takes a moment and leaves nothing half done, so it runs to the end.
    fn cancel(&self) {
        let mut progress = locked(&self.progress);
        if matches!(progress.state, State::Waiting | State::Verifying) {
            progress.state = State::Cancelled;
            self.cancelled.notify_one();
        }
    }

    fn finish(&self, result: Result<String, AuthError>) {
        let mut progress = locked(&self.progress);
        if progress.state == State::Cancelled {
            return;
        }
        match result {
            Ok(account_id) => {
                progress.state = State::Succeeded;
                progress.account_id = account_id;
            }
            Err(error) => {
                progress.state = State::Failed;
                progress.detail = error.to_string();
            }
        }
    }

    fn message(&self) -> proto::MinecraftSignIn {
        let progress = locked(&self.progress);
        proto::MinecraftSignIn {
            id: self.id.clone(),
            state: progress.state.as_str().into(),
            user_code: self.user_code.clone(),
            verification_uri: self.verification_uri.clone(),
            expires_at: self.expires_at,
            detail: progress.detail.clone(),
            account_id: progress.account_id.clone(),
        }
    }
}

/// The daemon RPCs.
// tonic owns this by-value error contract at the RPC boundary.
#[allow(clippy::result_large_err)]
impl Accounts {
    pub fn list(&self) -> Result<proto::MinecraftAccounts, Status> {
        let accounts = self
            .database
            .minecraft_accounts()
            .map_err(AuthError::from)?
            .into_iter()
            .map(|account| proto::MinecraftAccount {
                id: account.id,
                profile_id: account.profile_id,
                username: account.username,
                active: account.active,
                ownership_verified_at: account.ownership_verified_at.unwrap_or_default(),
                storage: account.storage.as_str().into(),
            })
            .collect();
        let saved = self
            .database
            .minecraft_client_id()
            .map_err(AuthError::from)?;
        let (client_id, source) = match (&self.environment_client_id, saved) {
            (Some(id), _) => (id.clone(), "environment"),
            (None, Some(id)) => (id, "saved"),
            (None, None) => (String::new(), "none"),
        };
        Ok(proto::MinecraftAccounts {
            accounts,
            client_id,
            client_id_source: source.into(),
            client_id_problem: self
                .client_id()
                .err()
                .map(|error| error.to_string())
                .unwrap_or_default(),
        })
    }

    pub fn set_client_id(&self, client_id: &str) -> Result<proto::MinecraftAccounts, Status> {
        let client_id = client_id.trim();
        if client_id.is_empty() {
            self.database.save_minecraft_client_id(None)
        } else {
            valid_client_id(client_id)?;
            self.database.save_minecraft_client_id(Some(client_id))
        }
        .map_err(AuthError::from)?;
        self.list()
    }

    /// Asks Microsoft for a code and waits for its approval in the background.
    pub async fn start_sign_in(
        self: &Arc<Self>,
        allow_file_storage: bool,
    ) -> Result<proto::MinecraftSignIn, Status> {
        let client_id = self.client_id()?;
        // Settle where the token goes before the user signs in for nothing.
        let storage = match self.tokens.prepare_keyring().await {
            Ok(()) => Storage::Keyring,
            Err(KeyringError::Unavailable(_)) if allow_file_storage => Storage::File,
            Err(KeyringError::Unavailable(detail)) => {
                return Ok(proto::MinecraftSignIn {
                    state: "storage_confirmation_required".into(),
                    detail,
                    ..Default::default()
                });
            }
            Err(KeyringError::Failed(detail)) => return Err(AuthError::refused(detail).into()),
        };
        let device = self.client.device_code(&client_id).await?;
        let sign_in = Arc::new(SignIn::new(&device));
        if let Some(replaced) = locked(&self.sign_in).replace(sign_in.clone()) {
            replaced.cancel();
        }
        let message = sign_in.message();
        let accounts = self.clone();
        tokio::spawn(async move {
            let running = accounts.complete(&sign_in, client_id, storage, device);
            tokio::pin!(running);
            let result = tokio::select! {
                result = &mut running => result,
                () = sign_in.cancelled.notified() => return,
            };
            sign_in.finish(result);
        });
        Ok(message)
    }

    fn current_sign_in(&self, id: &str) -> Result<Arc<SignIn>, Status> {
        locked(&self.sign_in)
            .clone()
            .filter(|sign_in| sign_in.id == id)
            .ok_or_else(|| Status::not_found("This sign-in has ended. Start again."))
    }

    pub fn sign_in(&self, id: &str) -> Result<proto::MinecraftSignIn, Status> {
        Ok(self.current_sign_in(id)?.message())
    }

    pub fn cancel_sign_in(&self, id: &str) -> Result<proto::MinecraftSignIn, Status> {
        let sign_in = self.current_sign_in(id)?;
        sign_in.cancel();
        Ok(sign_in.message())
    }

    pub fn set_active(&self, account_id: &str) -> Result<proto::MinecraftAccounts, Status> {
        self.database
            .set_active_minecraft_account(account_id)
            .map_err(AuthError::from)?;
        self.list()
    }

    /// Signs out. The token goes first: a record without a token is harmless,
    /// a token without a record would be forgotten.
    pub async fn remove(&self, account_id: &str) -> Result<proto::MinecraftAccounts, Status> {
        let _changing = self.changing.lock().await;
        if account_id.is_empty() {
            return Err(Status::invalid_argument("Choose an account to sign out"));
        }
        let account = self.account(account_id)?;
        self.tokens.delete(account.storage, &account.id).await?;
        locked(&self.logins).remove(&account.id);
        self.database
            .remove_minecraft_account(&account.id)
            .map_err(AuthError::from)?;
        self.list()
    }

    pub async fn check(
        self: &Arc<Self>,
        request: proto::CheckMinecraftAccountRequest,
    ) -> Result<proto::MinecraftAccountCheck, Status> {
        let play = if request.offline {
            Play::Offline
        } else {
            Play::Online
        };
        let credentials = self.launch_credentials(&request.account_id, play).await?;
        Ok(proto::MinecraftAccountCheck {
            username: credentials.username,
            profile_id: credentials.profile_id,
            offline: credentials.play == Play::Offline,
        })
    }
}
