//! Sign-in through the daemon RPCs, against recorded shapes of the Microsoft,
//! Xbox and Minecraft responses.
// tonic owns this by-value error contract at the RPC boundary.
#![allow(clippy::result_large_err)]
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    thread::JoinHandle,
};

use lgm_core::paths::AppPaths;
use lgm_proto::daemon::{
    CheckMinecraftAccountRequest, ListMinecraftAccountsRequest, MinecraftAccountCheck,
    MinecraftAccountRequest, MinecraftAccounts, MinecraftSignIn, MinecraftSignInRequest,
    SetMinecraftClientIdRequest, StartMinecraftSignInRequest, lgmd_server::Lgmd,
};
use serde_json::{Value, json};
use tonic::{Code, Request};

use super::*;
use crate::{DaemonService, modrinth::tests::server};

const CLIENT_ID: &str = "11111111-2222-3333-4444-555555555555";
const OTHER_CLIENT_ID: &str = "99999999-2222-3333-4444-555555555555";
const STEVE: &str = "986dec87b7ec47ff89ff033fdb95c4b5";
const ALEX: &str = "ec561538f3fd461daff5086b22154bce";
/// Appears in every fixture token, so one search finds any leak.
const MARKER: &str = "Tok3nFixture";

type Response = (u16, String, String);
type Stored = Arc<Mutex<HashMap<String, String>>>;

fn reply(status: u16, body: Value) -> Response {
    (status, String::new(), body.to_string())
}

fn token(name: &str) -> String {
    format!("{MARKER}-{name}-0123456789")
}

fn device_code(expires_in: u64) -> Response {
    reply(
        200,
        json!({
            "device_code": token("device"), "user_code": "FJC3DDDD",
            "verification_uri": "https://www.microsoft.com/link",
            "expires_in": expires_in, "interval": 1,
            "message": "To sign in, use a web browser to open the page",
        }),
    )
}

fn oauth_error(code: &str) -> Response {
    reply(
        400,
        json!({"error": code, "error_description": format!("AADSTS70016: {}", token("echo"))}),
    )
}

fn microsoft_tokens(refresh: &str) -> Response {
    reply(
        200,
        json!({
            "token_type": "Bearer", "scope": "XboxLive.signin", "expires_in": 3600,
            "access_token": token("microsoft"), "refresh_token": token(refresh),
        }),
    )
}

fn xbox(name: &str) -> Response {
    reply(
        200,
        json!({
            "IssueInstant": "2026-12-26T10:00:00.0Z", "NotAfter": "2027-01-09T10:00:00.0Z",
            "Token": token(name), "DisplayClaims": {"xui": [{"uhs": "1234567890"}]},
        }),
    )
}

fn minecraft_login(expires_in: u64) -> Response {
    reply(
        200,
        json!({
            "username": "0b8e1b3c-0000-4000-8000-000000000000", "roles": [],
            "access_token": token("minecraft"), "token_type": "Bearer", "expires_in": expires_in,
        }),
    )
}

fn entitlements(names: &[&str]) -> Response {
    let items: Vec<_> = names
        .iter()
        .map(|name| json!({"name": name, "signature": "signature"}))
        .collect();
    reply(
        200,
        json!({"items": items, "signature": "signature", "keyId": "1"}),
    )
}

fn profile(id: &str, name: &str) -> Response {
    reply(
        200,
        json!({"id": id, "name": name, "skins": [], "capes": []}),
    )
}

fn no_profile() -> Response {
    reply(
        404,
        json!({"path": "/minecraft/profile", "error": "NOT_FOUND", "errorMessage": "Not Found"}),
    )
}

/// Everything after Microsoft's approval, for an account that owns the game.
fn owned(id: &str, name: &str, expires_in: u64) -> Vec<Response> {
    vec![
        xbox("user"),
        xbox("xsts"),
        minecraft_login(expires_in),
        entitlements(&["product_minecraft", "game_minecraft"]),
        profile(id, name),
    ]
}

fn signing_in(id: &str, name: &str, expires_in: u64) -> Vec<Response> {
    let mut responses = vec![device_code(900), microsoft_tokens("refresh-first")];
    responses.extend(owned(id, name, expires_in));
    responses
}

fn renewal(refresh: &str, rest: Vec<Response>) -> Vec<Response> {
    std::iter::once(microsoft_tokens(refresh))
        .chain(rest)
        .collect()
}

/// Stands in for the D-Bus service.
#[derive(Clone, Default)]
pub(crate) struct FakeKeyring {
    stored: Stored,
    missing: Arc<AtomicBool>,
    locked: Arc<AtomicBool>,
}

impl FakeKeyring {
    pub(crate) fn missing(&self, missing: bool) {
        self.missing.store(missing, Ordering::SeqCst);
    }
    fn usable(&self) -> Result<(), KeyringError> {
        if self.missing.load(Ordering::SeqCst) {
            return Err(KeyringError::Unavailable(
                "No desktop keyring is running.".into(),
            ));
        }
        if self.locked.load(Ordering::SeqCst) {
            return Err(KeyringError::Failed("The keyring is still locked.".into()));
        }
        Ok(())
    }
}

#[tonic::async_trait]
impl Keyring for FakeKeyring {
    async fn prepare(&self) -> Result<(), KeyringError> {
        self.usable()
    }
    async fn store(&self, id: &str, token: &Secret) -> Result<(), KeyringError> {
        self.usable()?;
        self.stored
            .lock()
            .unwrap()
            .insert(id.into(), token.expose().into());
        Ok(())
    }
    async fn load(&self, id: &str) -> Result<Option<Secret>, KeyringError> {
        self.usable()?;
        Ok(self.stored.lock().unwrap().get(id).map(Secret::new))
    }
    async fn delete(&self, id: &str) -> Result<(), KeyringError> {
        self.usable()?;
        self.stored.lock().unwrap().remove(id);
        Ok(())
    }
}

struct Fixture {
    temp: tempfile::TempDir,
    paths: AppPaths,
    keyring: FakeKeyring,
    redactor: Redactor,
    client_id: Option<String>,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let data = root.join("data");
        let paths = AppPaths {
            runtime_dir: root.join("runtime"),
            socket: root.join("runtime/lgmd.sock"),
            database: data.join("lgmd.db"),
            store_dir: data.join("store"),
            archives_dir: data.join("archives"),
            staging_dir: data.join("staging"),
            generations_dir: data.join("generations"),
            baseline_dir: data.join("baseline"),
            sessions_dir: data.join("sessions"),
            outputs_dir: data.join("outputs"),
            reservations_dir: root.join("runtime/reservations"),
            data_dir: data,
        };
        for directory in [&paths.data_dir, &paths.store_dir, &paths.sessions_dir] {
            fs::create_dir_all(directory).unwrap();
            fs::set_permissions(directory, fs::Permissions::from_mode(0o700)).unwrap();
        }
        Self {
            temp,
            paths,
            keyring: FakeKeyring::default(),
            redactor: Redactor::default(),
            client_id: Some(CLIENT_ID.into()),
        }
    }

    /// A daemon whose services all answer from `responses`, in order. Calling
    /// this again is a daemon restart: only stored state carries over.
    fn daemon(&self, responses: Vec<Response>) -> (DaemonService, JoinHandle<Vec<String>>) {
        let (endpoint, requests) = server(responses);
        (self.daemon_at(&endpoint), requests)
    }

    fn daemon_at(&self, endpoint: &str) -> DaemonService {
        let database = Arc::new(Database::open(&self.paths.database).unwrap());
        let accounts = Accounts::with(
            database.clone(),
            &self.paths.data_dir,
            self.redactor.clone(),
            Config {
                endpoints: Endpoints {
                    microsoft: endpoint.into(),
                    xbox_user: endpoint.into(),
                    xbox_xsts: endpoint.into(),
                    minecraft: endpoint.into(),
                },
                keyring: Box::new(self.keyring.clone()),
                environment_client_id: self.client_id.clone(),
                second: Duration::from_millis(10),
            },
        )
        .unwrap();
        let curseforge =
            crate::curseforge::Keys::fixture(database.clone(), &self.paths.data_dir, None);
        DaemonService::new(Arc::new(self.paths.clone()), database, accounts, curseforge)
    }

    /// Signs in and stops the daemon again.
    async fn signed_in(&self, id: &str, name: &str) -> String {
        let (daemon, requests) = self.daemon(signing_in(id, name, 86_400));
        let signed_in = sign_in(&daemon).await;
        assert_eq!(signed_in.state, "succeeded", "{}", signed_in.detail);
        requests.join().unwrap();
        signed_in.account_id
    }

    fn token_file(&self, account: &str) -> PathBuf {
        self.paths
            .data_dir
            .join(format!("minecraft-accounts/{account}.json"))
    }

    fn stored_token(&self, account: &str) -> Option<String> {
        self.keyring.stored.lock().unwrap().get(account).cloned()
    }
}

async fn start(
    daemon: &DaemonService,
    allow_file_storage: bool,
) -> Result<MinecraftSignIn, Status> {
    daemon
        .start_minecraft_sign_in(Request::new(StartMinecraftSignInRequest {
            allow_file_storage,
        }))
        .await
        .map(|reply| reply.into_inner())
}

async fn state(daemon: &DaemonService, id: &str) -> MinecraftSignIn {
    daemon
        .get_minecraft_sign_in(Request::new(MinecraftSignInRequest {
            sign_in_id: id.into(),
        }))
        .await
        .unwrap()
        .into_inner()
}

async fn finished(daemon: &DaemonService, id: &str) -> MinecraftSignIn {
    for _ in 0..1000 {
        let current = state(daemon, id).await;
        if !matches!(current.state.as_str(), "waiting" | "verifying" | "saving") {
            return current;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("the sign-in never finished");
}

async fn sign_in(daemon: &DaemonService) -> MinecraftSignIn {
    let started = start(daemon, false).await.unwrap();
    finished(daemon, &started.id).await
}

async fn accounts(daemon: &DaemonService) -> MinecraftAccounts {
    daemon
        .list_minecraft_accounts(Request::new(ListMinecraftAccountsRequest {}))
        .await
        .unwrap()
        .into_inner()
}

async fn check(
    daemon: &DaemonService,
    account_id: &str,
    offline: bool,
) -> Result<MinecraftAccountCheck, Status> {
    daemon
        .check_minecraft_account(Request::new(CheckMinecraftAccountRequest {
            account_id: account_id.into(),
            offline,
        }))
        .await
        .map(|reply| reply.into_inner())
}

/// Every file below `root` whose content includes `text`.
fn files_containing(root: &Path, text: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files_containing(&path, text));
        } else if fs::read(&path)
            .unwrap()
            .windows(text.len())
            .any(|window| window == text.as_bytes())
        {
            found.push(path);
        }
    }
    found
}

#[tokio::test]
async fn signing_in_verifies_ownership_and_saves_the_account() {
    let fixture = Fixture::new();
    let mut responses = signing_in(STEVE, "Steve", 86_400);
    responses.insert(1, oauth_error("authorization_pending"));
    let (daemon, requests) = fixture.daemon(responses);

    let started = start(&daemon, false).await.unwrap();
    assert_eq!(started.state, "waiting");
    assert_eq!(started.user_code, "FJC3DDDD");
    assert_eq!(started.verification_uri, "https://www.microsoft.com/link");
    assert!(started.expires_at > now());

    let done = finished(&daemon, &started.id).await;
    assert_eq!(
        (done.state.as_str(), done.detail.as_str()),
        ("succeeded", "")
    );
    let listed = accounts(&daemon).await.accounts;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, done.account_id);
    assert_eq!(listed[0].username, "Steve");
    assert_eq!(listed[0].profile_id, STEVE);
    assert_eq!(listed[0].storage, "keyring");
    assert!(listed[0].active && listed[0].ownership_verified_at > 0);
    assert_eq!(
        fixture.stored_token(&done.account_id),
        Some(token("refresh-first"))
    );

    let requests = requests.join().unwrap();
    let expected = [
        ("POST /devicecode ", "scope=XboxLive.signin+offline_access"),
        (
            "POST /token ",
            "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Adevice_code",
        ),
        ("POST /token ", CLIENT_ID),
        (
            "POST /user/authenticate ",
            r#""RpsTicket":"d=Tok3nFixture-microsoft-0123456789""#,
        ),
        (
            "POST /xsts/authorize ",
            r#""UserTokens":["Tok3nFixture-user-0123456789"]"#,
        ),
        (
            "POST /authentication/login_with_xbox ",
            r#"{"identityToken":"XBL3.0 x=1234567890;Tok3nFixture-xsts-0123456789"}"#,
        ),
        (
            "GET /entitlements/mcstore ",
            "authorization: Bearer Tok3nFixture-minecraft-0123456789",
        ),
        (
            "GET /minecraft/profile ",
            "authorization: Bearer Tok3nFixture-minecraft-0123456789",
        ),
    ];
    assert_eq!(requests.len(), expected.len());
    for (request, (line, content)) in requests.iter().zip(expected) {
        assert!(request.starts_with(line), "{request}");
        assert!(request.contains(content), "{request}");
    }
}

#[tokio::test]
async fn polling_slows_down_when_microsoft_asks() {
    let fixture = Fixture::new();
    let mut responses = signing_in(STEVE, "Steve", 86_400);
    responses.insert(1, oauth_error("slow_down"));
    let (daemon, requests) = fixture.daemon(responses);
    let before = std::time::Instant::now();
    assert_eq!(sign_in(&daemon).await.state, "succeeded");
    // One second, then one plus five; a second lasts 10 ms here.
    assert!(before.elapsed() >= Duration::from_millis(70));
    requests.join().unwrap();
}

#[tokio::test]
async fn a_brief_outage_while_waiting_does_not_end_the_sign_in() {
    let fixture = Fixture::new();
    let mut responses = signing_in(STEVE, "Steve", 86_400);
    responses.insert(1, reply(503, json!({})));
    let (daemon, requests) = fixture.daemon(responses);
    assert_eq!(sign_in(&daemon).await.state, "succeeded");
    requests.join().unwrap();
}

#[tokio::test]
async fn failed_sign_ins_explain_themselves_and_save_nothing() {
    let approved = || vec![device_code(900), microsoft_tokens("refresh-first")];
    let then = |rest: Vec<Response>| approved().into_iter().chain(rest).collect::<Vec<_>>();
    let java = || entitlements(&["product_minecraft"]);
    let cases: Vec<(Vec<Response>, &str)> = vec![
        (
            vec![device_code(900), oauth_error("authorization_declined")],
            "declined",
        ),
        (
            vec![device_code(900), oauth_error("access_denied")],
            "declined",
        ),
        (
            vec![device_code(900), oauth_error("expired_token")],
            "expired",
        ),
        (
            vec![device_code(900), oauth_error("invalid_client")],
            "public client flows",
        ),
        (
            vec![device_code(900), reply(200, json!([]))],
            "does not understand",
        ),
        (
            then(vec![
                xbox("user"),
                xbox("xsts"),
                reply(
                    403,
                    json!({
                        "path": "/authentication/login_with_xbox",
                        "errorMessage": "Invalid app registration, see https://aka.ms/AppRegInfo for more information",
                    }),
                ),
            ]),
            "Mojang has to approve",
        ),
        (
            then(vec![
                xbox("user"),
                xbox("xsts"),
                minecraft_login(86_400),
                entitlements(&[]),
                no_profile(),
            ]),
            "does not own Minecraft: Java Edition",
        ),
        (
            then(vec![
                xbox("user"),
                xbox("xsts"),
                minecraft_login(86_400),
                entitlements(&["product_minecraft_bedrock", "product_dungeons"]),
                no_profile(),
            ]),
            "does not own Minecraft: Java Edition",
        ),
        (
            then(vec![
                xbox("user"),
                xbox("xsts"),
                minecraft_login(86_400),
                java(),
                no_profile(),
            ]),
            "no player profile yet",
        ),
        (
            then(vec![
                xbox("user"),
                xbox("xsts"),
                minecraft_login(86_400),
                entitlements(&[]),
                profile(STEVE, "Steve"),
            ]),
            "Game Pass",
        ),
        (
            then(vec![
                xbox("user"),
                xbox("xsts"),
                minecraft_login(86_400),
                java(),
                profile("../../etc", "Steve"),
            ]),
            "does not understand",
        ),
    ];
    let fixture = Fixture::new();
    let responses = cases.iter().flat_map(|(responses, _)| responses.clone());
    let (daemon, requests) = fixture.daemon(responses.collect());
    for (_, expected) in &cases {
        let failed = sign_in(&daemon).await;
        assert_eq!(failed.state, "failed", "{expected}");
        assert!(failed.detail.contains(expected), "{}", failed.detail);
        assert!(!failed.detail.contains(MARKER), "{}", failed.detail);
    }
    requests.join().unwrap();
    assert!(accounts(&daemon).await.accounts.is_empty());
    assert!(fixture.keyring.stored.lock().unwrap().is_empty());
}

#[tokio::test]
async fn xbox_refusals_name_the_cause() {
    let cases = [
        (json!(2148916227u64), "banned"),
        (json!(2148916229u64), "parent or guardian"),
        (json!(2148916233u64), "no Xbox profile"),
        (json!(2148916234u64), "terms of service"),
        (json!(2148916235u64), "country or region"),
        (json!(2148916236u64), "adult"),
        (json!(2148916237u64), "adult"),
        (json!(2148916238u64), "child account"),
        (json!("2148916238"), "child account"),
        (json!(2148919999u64), "2148919999"),
        (json!(null), "HTTP 401"),
    ];
    let fixture = Fixture::new();
    let responses = cases.iter().flat_map(|(code, _)| {
        let refusal = json!({
            "Identity": "0", "XErr": code, "Message": "",
            "Redirect": "https://start.ui.xboxlive.com/AddChildToFamily",
        });
        [
            device_code(900),
            microsoft_tokens("refresh-first"),
            xbox("user"),
            reply(401, refusal),
        ]
    });
    let (daemon, requests) = fixture.daemon(responses.collect());
    for (_, expected) in &cases {
        let failed = sign_in(&daemon).await;
        assert_eq!(failed.state, "failed");
        assert!(failed.detail.contains(expected), "{}", failed.detail);
    }
    requests.join().unwrap();
}

#[tokio::test]
async fn an_unused_code_expires() {
    let fixture = Fixture::new();
    let (daemon, _requests) = fixture.daemon(vec![device_code(1)]);
    let expired = sign_in(&daemon).await;
    assert_eq!(expired.state, "failed");
    assert!(expired.detail.contains("expired"), "{}", expired.detail);
}

#[tokio::test]
async fn a_cancelled_or_replaced_sign_in_saves_nothing() {
    let fixture = Fixture::new();
    // Nobody approves: later polls find no server and keep waiting.
    let (daemon, requests) = fixture.daemon(vec![device_code(900), device_code(900)]);
    let first = start(&daemon, false).await.unwrap();
    let second = start(&daemon, false).await.unwrap();
    requests.join().unwrap();
    let replaced = daemon
        .get_minecraft_sign_in(Request::new(MinecraftSignInRequest {
            sign_in_id: first.id,
        }))
        .await
        .unwrap_err();
    assert_eq!(replaced.code(), Code::NotFound);
    let cancelled = daemon
        .cancel_minecraft_sign_in(Request::new(MinecraftSignInRequest {
            sign_in_id: second.id.clone(),
        }))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(cancelled.state, "cancelled");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(state(&daemon, &second.id).await.state, "cancelled");
    assert!(accounts(&daemon).await.accounts.is_empty());
}

#[tokio::test]
async fn sign_in_pages_outside_microsoft_are_refused() {
    let addresses = [
        "https://microsoft.com.example.org/link",
        "https://notmicrosoft.com/link",
        "http://www.microsoft.com/link",
        "file:///etc/passwd",
    ];
    let fixture = Fixture::new();
    let responses = addresses.iter().map(|address| {
        let (status, headers, body) = device_code(900);
        let body = body.replace("https://www.microsoft.com/link", address);
        (status, headers, body)
    });
    let (daemon, requests) = fixture.daemon(responses.collect());
    for address in addresses {
        assert!(start(&daemon, false).await.is_err(), "{address}");
    }
    requests.join().unwrap();
}

#[tokio::test]
async fn signing_in_needs_a_valid_client_id() {
    let mut fixture = Fixture::new();
    fixture.client_id = None;
    let set = |id: &'static str| {
        Request::new(SetMinecraftClientIdRequest {
            client_id: id.into(),
        })
    };

    let daemon = fixture.daemon_at("http://127.0.0.1:9");
    let none = accounts(&daemon).await;
    assert_eq!(
        (none.client_id.as_str(), none.client_id_source.as_str()),
        ("", "none")
    );
    let refused = start(&daemon, false).await.unwrap_err();
    assert_eq!(refused.code(), Code::FailedPrecondition);
    assert_eq!(refused.message(), none.client_id_problem);
    assert!(refused.message().contains("LGMOD_MSA_CLIENT_ID"));

    assert!(
        daemon
            .set_minecraft_client_id(set("not-an-id"))
            .await
            .is_err()
    );
    let saved = daemon
        .set_minecraft_client_id(set(CLIENT_ID))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(saved.client_id, CLIENT_ID);
    assert_eq!(
        (
            saved.client_id_source.as_str(),
            saved.client_id_problem.as_str()
        ),
        ("saved", "")
    );

    // The environment wins, and a broken value there is not silently skipped.
    fixture.client_id = Some(OTHER_CLIENT_ID.into());
    let environment = accounts(&fixture.daemon_at("http://127.0.0.1:9")).await;
    assert_eq!(environment.client_id, OTHER_CLIENT_ID);
    assert_eq!(environment.client_id_source, "environment");
    fixture.client_id = Some("broken".into());
    let broken = accounts(&fixture.daemon_at("http://127.0.0.1:9")).await;
    assert!(broken.client_id_problem.contains("not valid"));

    let cleared = daemon
        .set_minecraft_client_id(set(""))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(cleared.client_id_source, "none");
}

#[tokio::test]
async fn without_a_keyring_file_storage_needs_confirmation() {
    let fixture = Fixture::new();
    fixture.keyring.missing.store(true, Ordering::SeqCst);
    let (daemon, requests) = fixture.daemon(signing_in(STEVE, "Steve", 86_400));

    let asked = start(&daemon, false).await.unwrap();
    assert_eq!(asked.state, "storage_confirmation_required");
    assert_eq!(asked.detail, "No desktop keyring is running.");
    assert!(asked.id.is_empty() && asked.user_code.is_empty());
    assert!(!fixture.paths.data_dir.join("minecraft-accounts").exists());

    let started = start(&daemon, true).await.unwrap();
    let done = finished(&daemon, &started.id).await;
    assert_eq!(done.state, "succeeded", "{}", done.detail);
    requests.join().unwrap();
    assert_eq!(accounts(&daemon).await.accounts[0].storage, "file");
    let file = fixture.token_file(&done.account_id);
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&file), 0o600);
    assert_eq!(mode(file.parent().unwrap()), 0o700);

    // A restarted daemon uses the stored token.
    let (daemon, requests) =
        fixture.daemon(renewal("refresh-second", owned(STEVE, "Steve", 86_400)));
    check(&daemon, "", false).await.unwrap();
    assert!(requests.join().unwrap()[0].contains(&token("refresh-first")));

    // Others must not be able to read it, or to have replaced it with a link.
    let daemon = fixture.daemon_at("http://127.0.0.1:9");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    let exposed = check(&daemon, "", false).await.unwrap_err();
    assert!(exposed.message().contains("readable by nobody else"));
    let elsewhere = fixture.temp.path().join("elsewhere.json");
    fs::rename(&file, &elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &file).unwrap();
    assert!(check(&daemon, "", false).await.is_err());

    daemon
        .remove_minecraft_account(Request::new(MinecraftAccountRequest {
            account_id: done.account_id,
        }))
        .await
        .unwrap();
    assert!(file.symlink_metadata().is_err());
}

#[tokio::test]
async fn a_locked_keyring_never_leads_to_file_storage() {
    let fixture = Fixture::new();
    fixture.keyring.locked.store(true, Ordering::SeqCst);
    let daemon = fixture.daemon_at("http://127.0.0.1:9");
    for allow_file_storage in [false, true] {
        let refused = start(&daemon, allow_file_storage).await.unwrap_err();
        assert!(refused.message().contains("locked"));
    }
}

#[tokio::test]
async fn a_working_keyring_is_used_even_when_files_are_allowed() {
    let fixture = Fixture::new();
    let (daemon, requests) = fixture.daemon(signing_in(STEVE, "Steve", 86_400));
    let started = start(&daemon, true).await.unwrap();
    let done = finished(&daemon, &started.id).await;
    requests.join().unwrap();
    assert!(fixture.stored_token(&done.account_id).is_some());
    assert!(!fixture.token_file(&done.account_id).exists());
}

#[tokio::test]
async fn an_expired_login_is_renewed_and_the_rotated_token_is_kept() {
    let fixture = Fixture::new();
    let mut responses = signing_in(STEVE, "Steve", 60);
    responses.extend(renewal("refresh-second", owned(STEVE, "Renamed", 86_400)));
    let (daemon, requests) = fixture.daemon(responses);
    let account = sign_in(&daemon).await.account_id;

    let checked = check(&daemon, "", false).await.unwrap();
    assert_eq!(
        (checked.username.as_str(), checked.offline),
        ("Renamed", false)
    );
    assert_eq!(checked.profile_id, STEVE);
    assert_eq!(
        fixture.stored_token(&account),
        Some(token("refresh-second"))
    );
    assert_eq!(accounts(&daemon).await.accounts[0].username, "Renamed");
    // Still valid for a day: this needs no request, and none is left to answer.
    check(&daemon, &account, false).await.unwrap();

    let requests = requests.join().unwrap();
    let renewal = &requests[7];
    assert!(renewal.contains("grant_type=refresh_token"), "{renewal}");
    assert!(renewal.contains(&token("refresh-first")), "{renewal}");
}

#[tokio::test]
async fn renewal_uses_the_client_id_the_account_signed_in_with() {
    let mut fixture = Fixture::new();
    fixture.signed_in(STEVE, "Steve").await;
    fixture.client_id = Some(OTHER_CLIENT_ID.into());
    let (daemon, requests) =
        fixture.daemon(renewal("refresh-second", owned(STEVE, "Steve", 86_400)));
    check(&daemon, "", false).await.unwrap();
    assert!(requests.join().unwrap()[0].contains(CLIENT_ID));
}

#[tokio::test]
async fn the_rotated_token_survives_a_failure_later_in_the_renewal() {
    let fixture = Fixture::new();
    let account = fixture.signed_in(STEVE, "Steve").await;
    let (daemon, requests) = fixture.daemon(renewal("refresh-second", vec![reply(503, json!({}))]));
    let failed = check(&daemon, "", false).await.unwrap_err();
    assert_eq!(failed.code(), Code::Unavailable);
    requests.join().unwrap();
    assert_eq!(
        fixture.stored_token(&account),
        Some(token("refresh-second"))
    );
}

#[tokio::test]
async fn a_revoked_sign_in_asks_to_sign_in_again_and_keeps_the_account() {
    let fixture = Fixture::new();
    let account = fixture.signed_in(STEVE, "Steve").await;
    let (daemon, requests) = fixture.daemon(vec![oauth_error("invalid_grant")]);
    let refused = check(&daemon, "", false).await.unwrap_err();
    assert_eq!(refused.code(), Code::Unauthenticated);
    assert!(refused.message().contains("Sign in to the account again"));
    requests.join().unwrap();
    assert!(check(&daemon, "", true).await.unwrap().offline);

    // Signing in again repairs the same account instead of adding a second one.
    let again = fixture.signed_in(STEVE, "Steve").await;
    assert_eq!(again, account);
    assert_eq!(accounts(&daemon).await.accounts.len(), 1);
}

#[tokio::test]
async fn offline_play_is_only_for_accounts_with_verified_ownership() {
    let fixture = Fixture::new();
    let daemon = fixture.daemon_at("http://127.0.0.1:9");
    let nobody = check(&daemon, "", true).await.unwrap_err();
    assert_eq!(nobody.message(), "Sign in to a Minecraft account first.");
    assert!(check(&daemon, "invented", true).await.is_err());

    let account = fixture.signed_in(STEVE, "Steve").await;
    // Being offline does not take verified ownership away.
    assert_eq!(
        check(&daemon, "", false).await.unwrap_err().code(),
        Code::Unavailable
    );
    let offline = check(&daemon, "", true).await.unwrap();
    assert_eq!(
        (offline.username.as_str(), offline.offline),
        ("Steve", true)
    );
    assert_eq!(offline.profile_id, STEVE);

    // An online check that finds no ownership does.
    let (daemon, requests) = fixture.daemon(renewal(
        "refresh-second",
        vec![
            xbox("user"),
            xbox("xsts"),
            minecraft_login(86_400),
            entitlements(&[]),
            no_profile(),
        ],
    ));
    assert!(check(&daemon, "", false).await.is_err());
    requests.join().unwrap();
    assert_eq!(accounts(&daemon).await.accounts[0].ownership_verified_at, 0);
    let rejected = check(&daemon, &account, true).await.unwrap_err();
    assert_eq!(rejected.code(), Code::FailedPrecondition);
    assert!(rejected.message().contains("Steve cannot play offline"));

    // Until ownership is verified again.
    let (daemon, requests) =
        fixture.daemon(renewal("refresh-third", owned(STEVE, "Steve", 86_400)));
    check(&daemon, "", false).await.unwrap();
    requests.join().unwrap();
    check(&daemon, "", true).await.unwrap();
}

#[tokio::test]
async fn accounts_can_be_switched_and_signed_out() {
    let fixture = Fixture::new();
    let steve = fixture.signed_in(STEVE, "Steve").await;
    let alex = fixture.signed_in(ALEX, "Alex").await;
    let daemon = fixture.daemon_at("http://127.0.0.1:9");
    let request = |id: &str| {
        Request::new(MinecraftAccountRequest {
            account_id: id.into(),
        })
    };
    let active = |reply: &MinecraftAccounts| -> Vec<String> {
        reply
            .accounts
            .iter()
            .filter(|account| account.active)
            .map(|account| account.username.clone())
            .collect()
    };
    assert_eq!(active(&accounts(&daemon).await), ["Alex"]);
    let switched = daemon
        .set_active_minecraft_account(request(&steve))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(active(&switched), ["Steve"]);
    assert_eq!(check(&daemon, "", true).await.unwrap().username, "Steve");
    assert_eq!(check(&daemon, &alex, true).await.unwrap().username, "Alex");
    assert!(
        daemon
            .set_active_minecraft_account(request("unknown"))
            .await
            .is_err()
    );
    assert_eq!(active(&accounts(&daemon).await), ["Steve"]);

    // Without its keyring the token cannot be deleted, so the account stays.
    fixture.keyring.missing.store(true, Ordering::SeqCst);
    assert!(
        daemon
            .remove_minecraft_account(request(&steve))
            .await
            .is_err()
    );
    assert_eq!(accounts(&daemon).await.accounts.len(), 2);
    fixture.keyring.missing.store(false, Ordering::SeqCst);

    assert!(daemon.remove_minecraft_account(request("")).await.is_err());
    let remaining = daemon
        .remove_minecraft_account(request(&steve))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(active(&remaining), ["Alex"]);
    assert_eq!(remaining.accounts.len(), 1);
    assert_eq!(fixture.stored_token(&steve), None);
    assert!(fixture.stored_token(&alex).is_some());
}

/// Collects daemon log output.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn no_token_reaches_logs_replies_or_stored_state() {
    let fixture = Fixture::new();
    let log = Log::default();
    let output = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(crate::logging::RedactingWriter::new(
            fixture.redactor.clone(),
            move || output.clone(),
        ))
        .finish();
    let _logging = tracing::subscriber::set_default(subscriber);

    let mut responses = signing_in(STEVE, "Steve", 60);
    responses.extend(renewal("refresh-second", owned(STEVE, "Steve", 86_400)));
    let (daemon, requests) = fixture.daemon(responses);
    let mut replies = String::new();
    let started = start(&daemon, false).await.unwrap();
    replies += &format!("{started:?}");
    replies += &format!("{:?}", finished(&daemon, &started.id).await);
    let credentials = daemon
        .accounts
        .launch_credentials("", Play::Online)
        .await
        .unwrap();
    assert_eq!(credentials.access_token.expose(), token("minecraft"));
    replies += &format!("{credentials:?}");
    replies += &format!("{:?}", check(&daemon, "", false).await.unwrap());
    replies += &format!("{:?}", accounts(&daemon).await);
    requests.join().unwrap();

    // Even code that logs a token by mistake must not get it written.
    for name in [
        "device",
        "microsoft",
        "user",
        "xsts",
        "minecraft",
        "refresh-first",
        "refresh-second",
    ] {
        tracing::info!(value = token(name), "careless {}", token(name));
    }

    // A real session, frozen and started while signed in.
    let session =
        crate::minecraft_workspace::tests::started_session(&fixture.paths, fixture.temp.path());
    for file in ["minecraft-plan.json", "minecraft-state.json"] {
        assert!(session.join(file).is_file(), "{file}");
    }

    let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    assert!(log.contains("careless [redacted]"), "{log}");
    assert!(!log.contains(MARKER), "{log}");
    assert!(!replies.contains(MARKER), "{replies}");
    assert_eq!(
        files_containing(fixture.temp.path(), MARKER),
        Vec::<PathBuf>::new()
    );
    // The search does find what is there.
    assert!(!files_containing(fixture.temp.path(), "Steve").is_empty());
}
