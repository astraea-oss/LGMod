//! The Microsoft, Xbox Live and Minecraft services behind a sign-in.
//!
//! Every token enters LGMod here, so this is also where each one is wrapped
//! and registered for redaction. Responses are never quoted in errors.
use std::time::Duration;

use lgm_core::credentials::{Redactor, Secret};
use reqwest::{RequestBuilder, StatusCode, Url};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::json;

use super::error::AuthError;

const LARGEST_RESPONSE: usize = 1024 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const SCOPE: &str = "XboxLive.signin offline_access";

const MICROSOFT: &str = "Microsoft sign-in";
const XBOX: &str = "Xbox Live";
const MINECRAFT: &str = "Minecraft services";

pub struct Endpoints {
    pub microsoft: String,
    pub xbox_user: String,
    pub xbox_xsts: String,
    pub minecraft: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            // Xbox scopes only work for personal accounts.
            microsoft: "https://login.microsoftonline.com/consumers/oauth2/v2.0".into(),
            xbox_user: "https://user.auth.xboxlive.com".into(),
            xbox_xsts: "https://xsts.auth.xboxlive.com".into(),
            minecraft: "https://api.minecraftservices.com".into(),
        }
    }
}

pub struct DeviceCode {
    pub device_code: Secret,
    pub user_code: String,
    pub verification_uri: String,
    /// Seconds.
    pub expires_in: u64,
    pub interval: u64,
}

pub enum Approval {
    Pending,
    SlowDown,
    Granted(MicrosoftTokens),
}

pub struct MicrosoftTokens {
    pub access: Secret,
    /// Microsoft may keep the previous refresh token valid instead of rotating it.
    pub refresh: Option<Secret>,
}

pub struct MinecraftLogin {
    pub access: Secret,
    /// Seconds.
    pub expires_in: u64,
}

pub struct Profile {
    /// The player's UUID without dashes.
    pub id: String,
    pub username: String,
}

pub struct Client {
    http: reqwest::Client,
    endpoints: Endpoints,
    redactor: Redactor,
}

impl Client {
    pub fn new(endpoints: Endpoints, redactor: Redactor) -> anyhow::Result<Self> {
        Ok(Self {
            http: reqwest::Client::builder()
                .user_agent(concat!("LGMod/", env!("CARGO_PKG_VERSION")))
                .timeout(REQUEST_TIMEOUT)
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            endpoints,
            redactor,
        })
    }

    pub async fn device_code(&self, client_id: &str) -> Result<DeviceCode, AuthError> {
        #[derive(Deserialize)]
        struct Reply {
            device_code: String,
            user_code: String,
            verification_uri: String,
            expires_in: u64,
            #[serde(default = "default_interval")]
            interval: u64,
        }
        fn default_interval() -> u64 {
            5
        }
        let (status, body) = self
            .send(
                MICROSOFT,
                self.http
                    .post(format!("{}/devicecode", self.endpoints.microsoft))
                    .form(&[("client_id", client_id), ("scope", SCOPE)]),
            )
            .await?;
        if !status.is_success() {
            return Err(oauth_problem(&body));
        }
        let reply: Reply = parse(MICROSOFT, &body)?;
        let device_code = self.secret(MICROSOFT, reply.device_code)?;
        if !is_microsoft_page(&reply.verification_uri)
            || !(1..=32).contains(&reply.user_code.len())
            || !reply.user_code.chars().all(|c| c.is_ascii_graphic())
        {
            return Err(unexpected(MICROSOFT));
        }
        Ok(DeviceCode {
            device_code,
            user_code: reply.user_code,
            verification_uri: reply.verification_uri,
            expires_in: reply.expires_in.clamp(1, 3600),
            interval: reply.interval.clamp(1, 60),
        })
    }

    pub async fn poll(&self, client_id: &str, device_code: &Secret) -> Result<Approval, AuthError> {
        let (status, body) = self
            .token_request(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ("client_id", client_id),
                ("device_code", device_code.expose()),
            ])
            .await?;
        if status.is_success() {
            return Ok(Approval::Granted(self.microsoft_tokens(&body)?));
        }
        match oauth_error(&body).as_str() {
            "authorization_pending" => Ok(Approval::Pending),
            "slow_down" => Ok(Approval::SlowDown),
            // Microsoft's name, then the one RFC 8628 defines.
            "authorization_declined" | "access_denied" => Err(AuthError::refused(
                "The sign-in was declined on the Microsoft page.",
            )),
            "expired_token" => Err(code_expired()),
            _ => Err(oauth_problem(&body)),
        }
    }

    pub async fn refresh(
        &self,
        client_id: &str,
        refresh_token: &Secret,
    ) -> Result<MicrosoftTokens, AuthError> {
        let (status, body) = self
            .token_request(&[
                ("grant_type", "refresh_token"),
                ("client_id", client_id),
                ("refresh_token", refresh_token.expose()),
                ("scope", SCOPE),
            ])
            .await?;
        if status.is_success() {
            return self.microsoft_tokens(&body);
        }
        Err(match oauth_error(&body).as_str() {
            "invalid_grant" | "interaction_required" => AuthError::sign_in_again(
                "Microsoft no longer accepts this saved sign-in. Sign in to the account again.",
            ),
            _ => oauth_problem(&body),
        })
    }

    async fn token_request(
        &self,
        form: &[(&str, &str)],
    ) -> Result<(StatusCode, Vec<u8>), AuthError> {
        self.send(
            MICROSOFT,
            self.http
                .post(format!("{}/token", self.endpoints.microsoft))
                .form(form),
        )
        .await
    }

    fn microsoft_tokens(&self, body: &[u8]) -> Result<MicrosoftTokens, AuthError> {
        #[derive(Deserialize)]
        struct Reply {
            access_token: String,
            refresh_token: Option<String>,
        }
        let reply: Reply = parse(MICROSOFT, body)?;
        Ok(MicrosoftTokens {
            access: self.secret(MICROSOFT, reply.access_token)?,
            refresh: reply
                .refresh_token
                .map(|token| self.secret(MICROSOFT, token))
                .transpose()?,
        })
    }

    /// Exchanges a Microsoft token for a Minecraft one through Xbox Live and XSTS.
    pub async fn minecraft_login(&self, access: &Secret) -> Result<MinecraftLogin, AuthError> {
        let (status, body) = self
            .send(
                XBOX,
                self.http
                    .post(format!("{}/user/authenticate", self.endpoints.xbox_user))
                    .header("x-xbl-contract-version", "1")
                    .json(&json!({
                        "Properties": {
                            "AuthMethod": "RPS",
                            "SiteName": "user.auth.xboxlive.com",
                            "RpsTicket": format!("d={}", access.expose()),
                        },
                        "RelyingParty": "http://auth.xboxlive.com",
                        "TokenType": "JWT",
                    })),
            )
            .await?;
        if !status.is_success() {
            return Err(rejected(XBOX, status));
        }
        let (user_token, user_hash) = self.xbox_token(&body)?;

        let (status, body) = self
            .send(
                XBOX,
                self.http
                    .post(format!("{}/xsts/authorize", self.endpoints.xbox_xsts))
                    .header("x-xbl-contract-version", "1")
                    .json(&json!({
                        "Properties": {
                            "SandboxId": "RETAIL",
                            "UserTokens": [user_token.expose()],
                        },
                        "RelyingParty": "rp://api.minecraftservices.com/",
                        "TokenType": "JWT",
                    })),
            )
            .await?;
        if !status.is_success() {
            return Err(xsts_problem(status, &body));
        }
        let (xsts_token, xsts_hash) = self.xbox_token(&body)?;
        if xsts_hash != user_hash {
            return Err(unexpected(XBOX));
        }

        let (status, body) = self
            .send(
                MINECRAFT,
                self.http
                    .post(format!(
                        "{}/authentication/login_with_xbox",
                        self.endpoints.minecraft
                    ))
                    .json(&json!({
                        "identityToken":
                            format!("XBL3.0 x={user_hash};{}", xsts_token.expose()),
                    })),
            )
            .await?;
        if status == StatusCode::FORBIDDEN {
            return Err(AuthError::refused(
                "Minecraft services do not accept this Microsoft client ID yet. Mojang has to approve each app's client ID first (https://aka.ms/mce-reviewappid).",
            ));
        }
        if !status.is_success() {
            return Err(rejected(MINECRAFT, status));
        }
        #[derive(Deserialize)]
        struct Reply {
            access_token: String,
            expires_in: u64,
        }
        let reply: Reply = parse(MINECRAFT, &body)?;
        Ok(MinecraftLogin {
            access: self.secret(MINECRAFT, reply.access_token)?,
            expires_in: reply.expires_in,
        })
    }

    fn xbox_token(&self, body: &[u8]) -> Result<(Secret, String), AuthError> {
        #[derive(Deserialize)]
        struct Reply {
            #[serde(rename = "Token")]
            token: String,
            #[serde(rename = "DisplayClaims")]
            claims: Claims,
        }
        #[derive(Deserialize)]
        struct Claims {
            xui: Vec<User>,
        }
        #[derive(Deserialize)]
        struct User {
            uhs: String,
        }
        let reply: Reply = parse(XBOX, body)?;
        let user = reply.claims.xui.first().ok_or_else(|| unexpected(XBOX))?;
        Ok((self.secret(XBOX, reply.token)?, user.uhs.clone()))
    }

    /// The Java profile of an account that owns Minecraft: Java Edition.
    pub async fn owned_profile(&self, access: &Secret) -> Result<Profile, AuthError> {
        #[derive(Deserialize)]
        struct Entitlements {
            #[serde(default)]
            items: Vec<Item>,
        }
        #[derive(Deserialize)]
        struct Item {
            name: String,
        }
        #[derive(Deserialize)]
        struct Reply {
            id: String,
            name: String,
        }
        let (status, body) = self
            .send(
                MINECRAFT,
                self.http
                    .get(format!("{}/entitlements/mcstore", self.endpoints.minecraft))
                    .bearer_auth(access.expose()),
            )
            .await?;
        if !status.is_success() {
            return Err(rejected(MINECRAFT, status));
        }
        let entitlements: Entitlements = parse(MINECRAFT, &body)?;
        let owned = entitlements
            .items
            .iter()
            .any(|item| matches!(item.name.as_str(), "product_minecraft" | "game_minecraft"));

        let (status, body) = self
            .send(
                MINECRAFT,
                self.http
                    .get(format!("{}/minecraft/profile", self.endpoints.minecraft))
                    .bearer_auth(access.expose()),
            )
            .await?;
        if status == StatusCode::NOT_FOUND {
            return Err(AuthError::not_owned(if owned {
                "This account owns Minecraft: Java Edition but has no player profile yet. Start the official Minecraft Launcher once to choose a name, then sign in again."
            } else {
                "This Microsoft account does not own Minecraft: Java Edition."
            }));
        }
        if !status.is_success() {
            return Err(rejected(MINECRAFT, status));
        }
        if !owned {
            return Err(AuthError::not_owned(
                "This account has a Java player profile, but Minecraft services do not list the game as owned. This can happen when the game comes from Game Pass, which LGMod cannot confirm yet.",
            ));
        }
        let profile: Reply = parse(MINECRAFT, &body)?;
        if profile.id.len() != 32
            || !profile.id.bytes().all(|b| b.is_ascii_hexdigit())
            || !(1..=32).contains(&profile.name.len())
            || !profile.name.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(unexpected(MINECRAFT));
        }
        Ok(Profile {
            id: profile.id.to_ascii_lowercase(),
            username: profile.name,
        })
    }

    fn secret(&self, service: &str, token: String) -> Result<Secret, AuthError> {
        if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(unexpected(service));
        }
        let secret = Secret::new(token);
        self.redactor.register(&secret);
        Ok(secret)
    }

    async fn send(
        &self,
        service: &str,
        request: RequestBuilder,
    ) -> Result<(StatusCode, Vec<u8>), AuthError> {
        let interrupted = |error: reqwest::Error| {
            AuthError::unavailable(format!(
                "{service} {}. Check your connection, then try again.",
                if error.is_timeout() {
                    "did not answer in time"
                } else {
                    "cannot be reached"
                }
            ))
        };
        let mut response = request.send().await.map_err(interrupted)?;
        let status = response.status();
        if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
            return Err(AuthError::unavailable(format!(
                "{service} is busy or down (HTTP {}). Try again later.",
                status.as_u16()
            )));
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(interrupted)? {
            if body.len() + chunk.len() > LARGEST_RESPONSE {
                return Err(unexpected(service));
            }
            body.extend_from_slice(&chunk);
        }
        Ok((status, body))
    }
}

pub fn code_expired() -> AuthError {
    AuthError::refused("The sign-in code expired before it was used. Start again for a new code.")
}

/// The desktop opens this address, so it must not lead anywhere else.
fn is_microsoft_page(address: &str) -> bool {
    Url::parse(address).is_ok_and(|url| {
        url.scheme() == "https"
            && url.host_str().is_some_and(|host| {
                ["microsoft.com", "microsoftonline.com", "live.com"]
                    .iter()
                    .any(|domain| {
                        host.strip_suffix(domain)
                            .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
                    })
            })
    })
}

fn parse<T: DeserializeOwned>(service: &str, body: &[u8]) -> Result<T, AuthError> {
    // The parser's own message could quote a token.
    serde_json::from_slice(body).map_err(|_| unexpected(service))
}

fn unexpected(service: &str) -> AuthError {
    AuthError::refused(format!(
        "{service} sent a response LGMod does not understand."
    ))
}

fn rejected(service: &str, status: StatusCode) -> AuthError {
    AuthError::refused(format!(
        "{service} rejected the sign-in (HTTP {}).",
        status.as_u16()
    ))
}

/// The OAuth error code. The description beside it is not used: it can echo
/// the request.
fn oauth_error(body: &[u8]) -> String {
    #[derive(Deserialize)]
    struct Reply {
        error: String,
    }
    serde_json::from_slice::<Reply>(body)
        .map(|reply| reply.error)
        .ok()
        .filter(|code| {
            (1..=64).contains(&code.len())
                && code.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
        })
        .unwrap_or_else(|| "unknown_error".into())
}

fn oauth_problem(body: &[u8]) -> AuthError {
    let code = oauth_error(body);
    AuthError::refused(match code.as_str() {
        "invalid_client" | "unauthorized_client" => format!(
            "Microsoft does not accept this client ID ({code}). Check it, and check that its app registration supports personal accounts and allows public client flows."
        ),
        _ => format!("Microsoft sign-in failed ({code})."),
    })
}

fn xsts_problem(status: StatusCode, body: &[u8]) -> AuthError {
    #[derive(Deserialize)]
    struct Reply {
        #[serde(rename = "XErr")]
        code: serde_json::Value,
    }
    // Too large for 32 bits, and described as a string in some places.
    let code = serde_json::from_slice::<Reply>(body)
        .ok()
        .and_then(|reply| match reply.code {
            serde_json::Value::String(code) => code.parse().ok(),
            code => code.as_u64(),
        });
    let Some(code) = code else {
        return rejected(XBOX, status);
    };
    let explanation = match code {
        2148916227 => "Xbox has banned this account.",
        2148916229 => {
            "A parent or guardian has turned off online play for this account. They can change this in the family settings on account.microsoft.com."
        }
        2148916233 => {
            "This Microsoft account has no Xbox profile. Create one by signing in at xbox.com, then try again."
        }
        2148916234 => {
            "This account has not accepted the Xbox terms of service. Sign in at xbox.com to accept them, then try again."
        }
        2148916235 => "Xbox Live is not available in this account's country or region.",
        2148916236 | 2148916237 => {
            "Xbox needs proof that this account belongs to an adult. Complete the check at xbox.com, then try again."
        }
        2148916238 => {
            "This is a child account. An adult has to add it to a Microsoft family group before it can be used here."
        }
        2148916262 => "Xbox Live did not accept this sign-in. Try signing in again.",
        _ => "Xbox Live refused this account.",
    };
    AuthError::refused(format!("{explanation} (Xbox error {code})"))
}
