//! OAuth sign-in of remote modules, against a fake authorization server behind an injected
//! HTTPS client. No browser: the test plays the browser and calls the loopback callback itself.
//! No network beyond `127.0.0.1`, no real key.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use ifa_desktop_lib::brain::InboundHandler;
use ifa_desktop_lib::core_api::{CoreApi, SECRET_NOT_ALLOWED};
use ifa_desktop_lib::modules_registry::FILE_NAME;
use ifa_desktop_lib::oauth::{
    discovery, loopback, pkce, BeginRequest, HttpResponse, OAuthHttp, OAuthStatus,
};
use ifa_vault::{MemoryVault, Vault};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use url::Url;

const SERVER: &str = "https://mcp.notes.example/mcp";
const ORIGIN: &str = "https://mcp.notes.example";
const ISSUER: &str = "https://auth.notes.example";
const CODE: &str = "zq9-auth-code";
const CLIENT_SECRET: &str = "zq9-client-secret";
const ACCESS_1: &str = "zq9-access-one";
const REFRESH_1: &str = "zq9-refresh-one";
const ACCESS_2: &str = "zq9-access-two";
const REFRESH_2: &str = "zq9-refresh-two";

// ---- captured log -------------------------------------------------------------------------

static LOGS: OnceLock<Mutex<String>> = OnceLock::new();

struct Capture;
impl log::Log for Capture {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }
    fn log(&self, r: &log::Record) {
        let mut logs = LOGS.get_or_init(Default::default).lock().unwrap();
        logs.push_str(&format!("{} {}\n", r.target(), r.args()));
    }
    fn flush(&self) {}
}

fn capture_logs() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        log::set_boxed_logger(Box::new(Capture)).unwrap();
        log::set_max_level(log::LevelFilter::Trace);
    });
}

// ---- fake authorization server ------------------------------------------------------------

#[derive(Default)]
struct State {
    /// Authorization server metadata served; tests change it to hit the checks.
    metadata: Value,
    resource_metadata: Value,
    /// `WWW-Authenticate` of the MCP endpoint's 401.
    challenge_header: Option<String>,
    /// PKCE challenge read from the authorize URL the "browser" opened.
    code_challenge: String,
    expires_in: u64,
    refresh_fails: bool,
    refresh_token: String,
    /// Every request: (url, form or JSON body).
    requests: Vec<(String, String)>,
}

struct FakeAs(Mutex<State>);

impl FakeAs {
    fn new() -> Arc<Self> {
        Arc::new(Self(Mutex::new(State {
            metadata: json!({
                "issuer": ISSUER,
                "authorization_endpoint": format!("{ISSUER}/authorize"),
                "token_endpoint": format!("{ISSUER}/token"),
                "registration_endpoint": format!("{ISSUER}/register"),
                "revocation_endpoint": format!("{ISSUER}/revoke"),
                "code_challenge_methods_supported": ["S256"],
            }),
            resource_metadata: json!({
                "resource": SERVER,
                "authorization_servers": [ISSUER],
                "scopes_supported": ["notes.read", "notes.write", "*"],
            }),
            challenge_header: Some(format!(
                "Bearer resource_metadata=\"{ORIGIN}/.well-known/oauth-protected-resource/mcp\""
            )),
            expires_in: 3600,
            refresh_token: REFRESH_1.into(),
            ..Default::default()
        })))
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }

    fn hits(&self, path: &str) -> Vec<String> {
        self.state()
            .requests
            .iter()
            .filter(|(u, _)| Url::parse(u).unwrap().path() == path)
            .map(|(_, b)| b.clone())
            .collect()
    }
}

fn json_response(status: u16, v: Value) -> HttpResponse {
    HttpResponse {
        status,
        www_authenticate: None,
        body: v.to_string().into_bytes(),
    }
}

#[async_trait]
impl OAuthHttp for FakeAs {
    async fn send(
        &self,
        url: &Url,
        body: Option<(&'static str, Vec<u8>)>,
    ) -> Result<HttpResponse, String> {
        assert_eq!(url.scheme(), "https", "the core only speaks https");
        let body = body
            .map(|(_, b)| String::from_utf8(b).unwrap())
            .unwrap_or_default();
        let mut s = self.state();
        s.requests.push((url.to_string(), body.clone()));
        let form: HashMap<String, String> = url::form_urlencoded::parse(body.as_bytes())
            .into_owned()
            .collect();
        Ok(match (url.host_str().unwrap(), url.path()) {
            ("mcp.notes.example", "/mcp") => HttpResponse {
                status: 401,
                www_authenticate: s.challenge_header.clone(),
                body: Vec::new(),
            },
            ("mcp.notes.example", "/.well-known/oauth-protected-resource/mcp") => {
                json_response(200, s.resource_metadata.clone())
            }
            ("auth.notes.example", "/.well-known/oauth-authorization-server") => {
                json_response(200, s.metadata.clone())
            }
            ("auth.notes.example", "/register") => json_response(
                201,
                json!({ "client_id": "dyn-client", "client_secret": CLIENT_SECRET }),
            ),
            ("auth.notes.example", "/token") => match form["grant_type"].as_str() {
                "authorization_code" => {
                    let ok = form["code"] == CODE
                        && pkce::challenge(&form["code_verifier"]) == s.code_challenge
                        && form["resource"] == SERVER
                        && form["redirect_uri"].starts_with("http://127.0.0.1:");
                    if !ok {
                        json_response(400, json!({ "error": "invalid_grant" }))
                    } else {
                        json_response(
                            200,
                            json!({
                                "access_token": ACCESS_1, "token_type": "Bearer",
                                "expires_in": s.expires_in, "refresh_token": REFRESH_1,
                                "scope": "notes.read",
                            }),
                        )
                    }
                }
                "refresh_token" => {
                    if s.refresh_fails || form["refresh_token"] != s.refresh_token {
                        json_response(400, json!({ "error": "invalid_grant" }))
                    } else {
                        s.refresh_token = REFRESH_2.into();
                        json_response(
                            200,
                            json!({
                                "access_token": ACCESS_2, "token_type": "bearer",
                                "expires_in": 3600, "refresh_token": REFRESH_2,
                            }),
                        )
                    }
                }
                _ => json_response(400, json!({ "error": "unsupported_grant_type" })),
            },
            ("auth.notes.example", "/revoke") => json_response(200, json!({})),
            _ => json_response(404, json!({})),
        })
    }
}

// ---- helpers -------------------------------------------------------------------------------

struct Setup {
    api: Arc<CoreApi>,
    vault: Arc<MemoryVault>,
    fake: Arc<FakeAs>,
    dir: tempfile::TempDir,
}

async fn setup() -> Setup {
    capture_logs();
    let vault = Arc::new(MemoryVault::new());
    let fake = FakeAs::new();
    let dir = tempfile::tempdir().unwrap();
    let api = CoreApi::with_platform(
        vault.clone(),
        Arc::new(ifa_platform::UnsupportedSystem),
        Arc::new(ifa_platform::UnsupportedBiometric),
        Arc::new(ifa_platform::BasicHardware),
    )
    .with_modules_file(dir.path().join(FILE_NAME))
    .with_oauth_http(fake.clone());
    let api = Arc::new(api);
    api.module_register("notes", vec![], Some(ORIGIN.into()))
        .await
        .unwrap();
    Setup {
        api,
        vault,
        fake,
        dir,
    }
}

/// Starts a sign-in; returns the pending flow and the authorize URL the browser got.
async fn begin(
    t: &Setup,
    client_id: Option<&str>,
) -> (
    ifa_desktop_lib::oauth::OAuthBegin,
    tokio::task::JoinHandle<Result<(), String>>,
    Url,
) {
    let opened = Arc::new(Mutex::new(None));
    let o = opened.clone();
    let (info, pending) = t
        .api
        .oauth_begin(
            "notes",
            BeginRequest {
                url: SERVER.into(),
                client_id: client_id.map(String::from),
                scopes: vec![],
            },
            move |u: &str| {
                *o.lock().unwrap() = Some(u.to_string());
                Ok(())
            },
        )
        .await
        .unwrap();
    let url = Url::parse(&opened.lock().unwrap().clone().unwrap()).unwrap();
    t.fake.state().code_challenge = param(&url, "code_challenge");
    (info, pending, url)
}

fn param(url: &Url, name: &str) -> String {
    url.query_pairs()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.into_owned())
        .unwrap_or_default()
}

/// What the browser does on the redirect: a GET on the loopback.
async fn hit(redirect: &str, path_query: &str) -> std::io::Result<String> {
    let port = Url::parse(redirect).unwrap().port().unwrap();
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
    s.write_all(
        format!("GET {path_query} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n")
            .as_bytes(),
    )
    .await?;
    let mut out = String::new();
    s.read_to_string(&mut out).await?;
    Ok(out)
}

async fn sign_in(t: &Setup) {
    let (_, pending, url) = begin(t, None).await;
    let redirect = param(&url, "redirect_uri");
    let page = hit(
        &redirect,
        &format!("/callback?code={CODE}&state={}", param(&url, "state")),
    )
    .await
    .unwrap();
    assert!(page.starts_with("HTTP/1.1 200"), "{page}");
    assert!(page.contains("Connexion réussie, vous pouvez fermer cet onglet"));
    pending.await.unwrap().unwrap();
}

async fn get_secret(api: &CoreApi, name: &str) -> Result<Value, i64> {
    api.request("secrets.get", json!({ "name": name }))
        .await
        .map_err(|e| e.code)
}

fn vault_str(vault: &MemoryVault, name: &str) -> Option<String> {
    vault
        .get(name)
        .unwrap()
        .map(|b| String::from_utf8(b).unwrap())
}

// ---- tests ---------------------------------------------------------------------------------

#[test]
fn pkce_s256_challenge_matches_verifier() {
    // Computed independently (sha256, then base64url without padding).
    assert_eq!(
        pkce::challenge("dBjftJeZ4CVP-mJ0kEcEQ5sJ0Klm9ImhTTTAjOdjgZR"),
        "QtOmj82VaiCmMiYSM_iwohQb77POexkTK0IX8EaIWeA"
    );
    let (v1, v2) = (pkce::verifier(), pkce::verifier());
    assert_ne!(*v1, *v2);
    // 64 random bytes → 86 characters, inside RFC 7636's 43..=128, unreserved only.
    assert_eq!(v1.len(), 86);
    assert!(v1
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'));
    // 32 random bytes of state.
    assert_eq!(pkce::state().len(), 43);
}

#[tokio::test]
async fn begin_builds_authorize_url_and_shows_scopes() {
    let t = setup().await;
    let (info, pending, url) = begin(&t, None).await;
    assert_eq!(info.authorize_host, "auth.notes.example");
    // Nothing asked by the owner: no scope requested (the server's default), not every advertised one.
    assert!(info.scopes.is_empty());
    assert!(url.query_pairs().all(|(k, _)| k != "scope"));
    assert_eq!(url.origin().ascii_serialization(), ISSUER);
    assert_eq!(param(&url, "response_type"), "code");
    assert_eq!(param(&url, "code_challenge_method"), "S256");
    assert_eq!(param(&url, "resource"), SERVER);
    assert_eq!(param(&url, "client_id"), "dyn-client");
    let redirect = Url::parse(&param(&url, "redirect_uri")).unwrap();
    assert_eq!(redirect.host_str(), Some("127.0.0.1"));
    assert_eq!(redirect.path(), "/callback");
    assert_ne!(redirect.port(), None);
    pending.abort();
}

#[tokio::test]
async fn state_mismatch_rejected() {
    let t = setup().await;
    let (_, pending, url) = begin(&t, None).await;
    let redirect = param(&url, "redirect_uri");
    let page = hit(&redirect, &format!("/callback?code={CODE}&state=forged"))
        .await
        .unwrap();
    assert!(page.starts_with("HTTP/1.1 400"), "{page}");
    assert!(pending.await.unwrap().is_err());
    assert!(t.fake.hits("/token").is_empty(), "no code exchanged");
    assert_eq!(vault_str(&t.vault, "module-oauth:notes:access"), None);
    // One shot: the listener is closed.
    let again = hit(
        &redirect,
        &format!("/callback?code={CODE}&state={}", param(&url, "state")),
    )
    .await;
    assert!(again.is_err());
}

#[tokio::test]
async fn callback_other_path_or_second_hit_rejected() {
    let t = setup().await;
    let (_, pending, url) = begin(&t, None).await;
    let redirect = param(&url, "redirect_uri");
    let good = format!("code={CODE}&state={}", param(&url, "state"));
    // Another path (a favicon, a probe): 404, the flow keeps waiting.
    let page = hit(&redirect, &format!("/other?{good}")).await.unwrap();
    assert!(page.starts_with("HTTP/1.1 404"), "{page}");
    let page = hit(&redirect, &format!("/callback?{good}")).await.unwrap();
    assert!(page.starts_with("HTTP/1.1 200"), "{page}");
    pending.await.unwrap().unwrap();
    // Second hit: nobody listens any more.
    assert!(hit(&redirect, &format!("/callback?{good}")).await.is_err());
    assert_eq!(t.fake.hits("/token").len(), 1);
}

#[tokio::test]
async fn listener_closes_after_timeout() {
    let lb = loopback::Loopback::bind().await.unwrap();
    let redirect = lb.redirect_uri();
    let r = lb.wait("some-state", Duration::from_millis(100)).await;
    assert!(r.is_err());
    assert!(hit(&redirect, "/callback?code=x&state=some-state")
        .await
        .is_err());
}

#[tokio::test]
async fn metadata_on_foreign_origin_refused() {
    let server = Url::parse(SERVER).unwrap();
    type Change = Box<dyn Fn(&mut State)>;
    let cases: Vec<Change> = vec![
        Box::new(|s| s.metadata["token_endpoint"] = json!("http://auth.notes.example/token")),
        Box::new(|s| s.metadata["authorization_endpoint"] = json!("http://evil.example/a")),
        Box::new(|s| s.metadata["issuer"] = json!("https://evil.example")),
        Box::new(|s| s.resource_metadata["resource"] = json!("https://evil.example/mcp")),
        Box::new(|s| s.resource_metadata["authorization_servers"] = json!(["http://auth.x"])),
        Box::new(|s| {
            s.challenge_header =
                Some("Bearer resource_metadata=\"https://evil.example/prm\"".into())
        }),
    ];
    for (i, change) in cases.iter().enumerate() {
        let fake = FakeAs::new();
        change(&mut fake.state());
        assert!(
            discovery::discover(&*fake, &server).await.is_err(),
            "case {i}"
        );
        assert!(
            fake.state()
                .requests
                .iter()
                .all(|(u, _)| !u.contains("evil.example")),
            "case {i}: nothing fetched from a foreign origin"
        );
    }
    // The untouched metadata passes; no 401 header → the well-known resource URL.
    let fake = FakeAs::new();
    fake.state().challenge_header = None;
    let meta = discovery::discover(&*fake, &server).await.unwrap();
    assert_eq!(meta.issuer, ISSUER);
    assert_eq!(meta.resource, SERVER);
    // MCP auth spec: endpoints come from the validated authorization server metadata, on any
    // https host (e.g. tokens on a sibling host of the issuer); nothing is fetched from them here.
    let fake = FakeAs::new();
    fake.state().metadata["token_endpoint"] = json!("https://tokens.example/token");
    fake.state().metadata["authorization_endpoint"] = json!("https://login.example/authorize");
    let meta = discovery::discover(&*fake, &server).await.unwrap();
    assert_eq!(meta.token_endpoint.as_str(), "https://tokens.example/token");
    assert_eq!(
        meta.authorization_endpoint.host_str(),
        Some("login.example")
    );
    assert!(fake
        .state()
        .requests
        .iter()
        .all(|(u, _)| !u.contains("tokens.example") && !u.contains("login.example")));
}

#[tokio::test]
async fn no_s256_refused() {
    let server = Url::parse(SERVER).unwrap();
    for methods in [json!(["plain"]), json!(null), json!([])] {
        let fake = FakeAs::new();
        fake.state().metadata["code_challenge_methods_supported"] = methods.clone();
        assert!(
            discovery::discover(&*fake, &server).await.is_err(),
            "{methods}"
        );
    }
}

#[tokio::test]
async fn dynamic_registration_stores_client() {
    let t = setup().await;
    sign_in(&t).await;
    let reg = t.fake.hits("/register");
    assert_eq!(reg.len(), 1);
    let body: Value = serde_json::from_str(&reg[0]).unwrap();
    assert_eq!(body["redirect_uris"], json!(["http://127.0.0.1/callback"]));
    assert_eq!(body["token_endpoint_auth_method"], "none");
    // Client id in the registry file, client secret in the vault only.
    let file = std::fs::read_to_string(t.dir.path().join(FILE_NAME)).unwrap();
    assert!(file.contains("\"clientId\":\"dyn-client\""), "{file}");
    assert!(!file.contains(CLIENT_SECRET));
    assert_eq!(
        vault_str(&t.vault, "module-oauth:notes:client_secret").as_deref(),
        Some(CLIENT_SECRET)
    );
    // The secret goes with the code exchange (client_secret_post).
    assert!(t.fake.hits("/token")[0].contains(CLIENT_SECRET));
    // A second sign-in reuses the client.
    sign_in(&t).await;
    assert_eq!(t.fake.hits("/register").len(), 1);
    // The owner's client id: no registration, no client secret kept.
    let (_, pending, url) = begin(&t, Some("owner-client")).await;
    assert_eq!(param(&url, "client_id"), "owner-client");
    assert_eq!(t.fake.hits("/register").len(), 1);
    assert_eq!(
        vault_str(&t.vault, "module-oauth:notes:client_secret"),
        None
    );
    pending.abort();
}

#[tokio::test]
async fn tokens_stored_in_vault_not_registry_file() {
    let t = setup().await;
    sign_in(&t).await;
    assert_eq!(
        vault_str(&t.vault, "module-oauth:notes:access").as_deref(),
        Some(ACCESS_1)
    );
    assert_eq!(
        vault_str(&t.vault, "module-oauth:notes:refresh").as_deref(),
        Some(REFRESH_1)
    );
    assert_eq!(
        vault_str(&t.vault, "module-oauth:notes:scopes").as_deref(),
        Some("notes.read")
    );
    let expires: u64 = vault_str(&t.vault, "module-oauth:notes:expires_at")
        .unwrap()
        .parse()
        .unwrap();
    assert!(expires > 0);
    let file = std::fs::read_to_string(t.dir.path().join(FILE_NAME)).unwrap();
    for secret in [ACCESS_1, REFRESH_1, CODE, CLIENT_SECRET] {
        assert!(!file.contains(secret), "{secret}");
    }
    // The granted scopes, not the requested ones.
    let status = t
        .api
        .request("oauth.status", json!({ "slug": "notes" }))
        .await
        .unwrap();
    assert_eq!(
        status,
        json!({ "signedIn": true, "scopes": ["notes.read"], "expiresAt": expires })
    );
    // The access token reaches the brain bound to the server's origin.
    assert_eq!(
        get_secret(&t.api, "module-oauth:notes:access")
            .await
            .unwrap(),
        json!({ "value": ACCESS_1, "origin": ORIGIN })
    );
}

#[tokio::test]
async fn access_refreshed_before_expiry() {
    let t = setup().await;
    t.fake.state().expires_in = 30; // inside the 60 s margin
    sign_in(&t).await;
    assert_eq!(
        get_secret(&t.api, "module-oauth:notes:access")
            .await
            .unwrap(),
        json!({ "value": ACCESS_2, "origin": ORIGIN })
    );
    // Rotation: the new refresh token replaced the old one.
    assert_eq!(
        vault_str(&t.vault, "module-oauth:notes:refresh").as_deref(),
        Some(REFRESH_2)
    );
    let refresh_body = &t.fake.hits("/token")[1];
    assert!(refresh_body.contains("grant_type=refresh_token"));
    assert!(refresh_body.contains("resource="));
    // Fresh now: no second refresh; the scopes granted at sign-in are kept.
    get_secret(&t.api, "module-oauth:notes:access")
        .await
        .unwrap();
    assert_eq!(t.fake.hits("/token").len(), 2);
    assert_eq!(
        vault_str(&t.vault, "module-oauth:notes:scopes").as_deref(),
        Some("notes.read")
    );
}

#[tokio::test]
async fn refresh_token_never_returned_by_secrets_get() {
    let t = setup().await;
    sign_in(&t).await;
    for name in [
        "module-oauth:notes:refresh",
        "module-oauth:notes:client_secret",
        "module-oauth:notes:expires_at",
        "module-oauth:notes:scopes",
        "module-oauth:other:access",
        "module-oauth:notes:access:x",
        "module-secret:notes:refresh",
    ] {
        assert_eq!(
            get_secret(&t.api, name).await.unwrap_err(),
            SECRET_NOT_ALLOWED,
            "{name}"
        );
    }
    // A module registered without OAuth has no access token either.
    t.api
        .module_register("todo", vec![], Some("https://todo.example".into()))
        .await
        .unwrap();
    assert_eq!(
        get_secret(&t.api, "module-oauth:todo:access")
            .await
            .unwrap_err(),
        SECRET_NOT_ALLOWED
    );
}

#[tokio::test]
async fn refresh_failure_reports_needs_sign_in() {
    let t = setup().await;
    t.fake.state().expires_in = 30;
    sign_in(&t).await;
    t.fake.state().refresh_fails = true;
    // `null`: the brain marks the module `needs_sign_in`.
    assert_eq!(
        get_secret(&t.api, "module-oauth:notes:access")
            .await
            .unwrap(),
        json!({ "value": null, "origin": ORIGIN })
    );
    // Entries kept: a later refresh may still work.
    assert_eq!(
        vault_str(&t.vault, "module-oauth:notes:refresh").as_deref(),
        Some(REFRESH_1)
    );
}

#[tokio::test]
async fn remove_signs_out_and_deletes_secrets() {
    let t = setup().await;
    sign_in(&t).await;
    let deleted = t.api.module_remove("notes").await.unwrap();
    assert!(deleted.contains(&"module-oauth:notes:access".to_string()));
    assert_eq!(t.fake.hits("/revoke").len(), 1);
    for suffix in ["access", "refresh", "expires_at", "scopes", "client_secret"] {
        assert_eq!(
            vault_str(&t.vault, &format!("module-oauth:notes:{suffix}")),
            None
        );
    }
    assert!(t.api.oauth_status("notes").await.is_err());
    // Removing again: nothing left, no error.
    assert!(t.api.module_remove("notes").await.unwrap().is_empty());
}

#[tokio::test]
async fn sign_out_deletes_entries() {
    let t = setup().await;
    sign_in(&t).await;
    let deleted = t.api.oauth_sign_out("notes").await.unwrap();
    assert!(deleted.contains(&"module-oauth:notes:access".to_string()));
    // Revoked at the server with the refresh token.
    let revoke = t.fake.hits("/revoke");
    assert_eq!(revoke.len(), 1);
    assert!(revoke[0].contains(REFRESH_1));
    for suffix in ["access", "refresh", "expires_at", "scopes"] {
        assert_eq!(
            vault_str(&t.vault, &format!("module-oauth:notes:{suffix}")),
            None
        );
    }
    assert_eq!(
        t.api.oauth_status("notes").await.unwrap(),
        OAuthStatus {
            signed_in: false,
            scopes: vec![],
            expires_at: None
        }
    );
    // Removing the module deletes the rest (client secret).
    t.api.module_unregister("notes").await.unwrap();
    assert_eq!(
        vault_str(&t.vault, "module-oauth:notes:client_secret"),
        None
    );
    assert!(t.api.oauth_status("notes").await.is_err());
}

#[tokio::test]
async fn no_token_in_logs() {
    let t = setup().await;
    t.fake.state().expires_in = 30;
    // A failing flow, a full sign-in, a refresh, a failed refresh, a sign-out.
    let (_, pending, url) = begin(&t, None).await;
    let state = param(&url, "state");
    let redirect = param(&url, "redirect_uri");
    let _ = hit(&redirect, &format!("/callback?code={CODE}&state=forged")).await;
    let _ = pending.await;
    sign_in(&t).await;
    get_secret(&t.api, "module-oauth:notes:access")
        .await
        .unwrap();
    t.fake.state().refresh_fails = true;
    t.vault.set("module-oauth:notes:expires_at", b"1").unwrap();
    get_secret(&t.api, "module-oauth:notes:access")
        .await
        .unwrap();
    t.api.oauth_sign_out("notes").await.unwrap();
    let logs = LOGS.get_or_init(Default::default).lock().unwrap().clone();
    assert!(
        logs.contains("module notes: signed in"),
        "the log is captured"
    );
    for secret in [
        CODE,
        ACCESS_1,
        ACCESS_2,
        REFRESH_1,
        REFRESH_2,
        CLIENT_SECRET,
        state.as_str(),
        "code_challenge",
        "/authorize?",
    ] {
        assert!(!logs.contains(secret), "{secret} in the log");
    }
}
