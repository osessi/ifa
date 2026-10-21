//! OAuth sign-in of remote (HTTP) modules, done by the core: authorization code + PKCE S256,
//! `state` and the `resource` indicator, the system browser, a one-shot loopback redirect.
//! The core exchanges and refreshes the tokens and keeps them in the vault
//! (`module-oauth:<slug>:{access,refresh,expires_at,scopes,client_secret}`); the brain only
//! ever gets a fresh access token through `secrets.get`, bound to the module's origin.
//! Never logged: codes, verifiers, states, tokens, client secrets, full URLs (hosts only).

pub mod discovery;
pub mod loopback;
pub mod pkce;
pub mod tokens;

use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use ifa_vault::{Vault, VaultError};
use serde::Serialize;
use url::Url;
use zeroize::{Zeroize, Zeroizing};

use crate::core_api::CoreApi;
use crate::modules_registry::OAuthClient;

/// How long the loopback waits for the browser's redirect.
pub const CALLBACK_TIMEOUT: Duration = Duration::from_secs(300);
/// An access token expiring within this margin is refreshed before it is served.
pub const REFRESH_MARGIN_SECS: u64 = 60;
/// Token entries of a module (the client secret is kept across sign-outs).
pub const TOKEN_ENTRIES: [&str; 4] = ["access", "refresh", "expires_at", "scopes"];

const HTTP_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_BODY: usize = 256 * 1024;
const FORM: &str = "application/x-www-form-urlencoded";

/// Vault entry `module-oauth:<slug>:<suffix>`.
pub fn entry(slug: &str, suffix: &str) -> String {
    format!("module-oauth:{slug}:{suffix}")
}

pub struct HttpResponse {
    pub status: u16,
    pub www_authenticate: Option<String>,
    pub body: Vec<u8>,
}

/// The core's HTTPS client for OAuth (injected in tests).
#[async_trait]
pub trait OAuthHttp: Send + Sync {
    /// GET when `body` is `None`, else POST `(content type, bytes)`. https only, never follows
    /// a redirect; errors never contain the URL or the body.
    async fn send(
        &self,
        url: &Url,
        body: Option<(&'static str, Vec<u8>)>,
    ) -> Result<HttpResponse, String>;
}

/// `reqwest` with rustls, built on first use.
#[derive(Default)]
pub struct ReqwestHttp(OnceLock<reqwest::Client>);

#[async_trait]
impl OAuthHttp for ReqwestHttp {
    async fn send(
        &self,
        url: &Url,
        body: Option<(&'static str, Vec<u8>)>,
    ) -> Result<HttpResponse, String> {
        use reqwest::header::{ACCEPT, CONTENT_TYPE, WWW_AUTHENTICATE};
        let host = url.host_str().unwrap_or_default().to_string();
        if url.scheme() != "https" {
            return Err(format!("{host}: https only"));
        }
        let client = match self.0.get() {
            Some(c) => c.clone(),
            None => {
                let c = reqwest::Client::builder()
                    .https_only(true)
                    .redirect(reqwest::redirect::Policy::none())
                    .timeout(HTTP_TIMEOUT)
                    .build()
                    .map_err(|_| "HTTPS client unavailable".to_string())?;
                self.0.get_or_init(|| c).clone()
            }
        };
        let req = match body {
            None => client.get(url.clone()),
            Some((ct, bytes)) => client
                .post(url.clone())
                .header(CONTENT_TYPE, ct)
                .body(bytes),
        };
        // reqwest's errors quote the URL: only the host is reported.
        let mut resp = req
            .header(ACCEPT, "application/json")
            .send()
            .await
            .map_err(|_| format!("{host} unreachable"))?;
        let status = resp.status().as_u16();
        let www_authenticate = resp
            .headers()
            .get(WWW_AUTHENTICATE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let mut out = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|_| format!("{host}: answer interrupted"))?
        {
            if out.len() + chunk.len() > MAX_BODY {
                out.zeroize();
                return Err(format!("{host}: answer too large"));
            }
            out.extend_from_slice(&chunk);
        }
        Ok(HttpResponse {
            status,
            www_authenticate,
            body: out,
        })
    }
}

/// A sign-in asked from the settings window.
pub struct BeginRequest {
    /// The MCP server's URL, on the module's registered https origin.
    pub url: String,
    /// The owner's client id; `None`: the one registered before, or dynamic registration.
    pub client_id: Option<String>,
    /// The draft's scopes; empty: the server's advertised ones.
    pub scopes: Vec<String>,
}

/// Shown while the browser is open: where the owner signs in and what is asked.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthBegin {
    pub authorize_host: String,
    pub scopes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthStatus {
    pub signed_in: bool,
    /// The granted scopes.
    pub scopes: Vec<String>,
    /// Expiry of the access token, in seconds since the epoch.
    pub expires_at: Option<u64>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn read(vault: &dyn Vault, name: &str) -> Result<Option<Zeroizing<String>>, VaultError> {
    Ok(vault.get(name)?.and_then(|bytes| {
        String::from_utf8(bytes)
            .map_err(|e| e.into_bytes().zeroize())
            .ok()
            .map(Zeroizing::new)
    }))
}

impl CoreApi {
    async fn with_vault<T: Send + 'static>(
        &self,
        f: impl FnOnce(&dyn Vault) -> Result<T, VaultError> + Send + 'static,
    ) -> Result<T, String> {
        let vault = self.vault.clone();
        tokio::task::spawn_blocking(move || f(&*vault))
            .await
            .map_err(|_| "vault unavailable".to_string())?
            .map_err(|e| {
                log::error!("module token vault access failed: {e}");
                "vault unavailable".to_string()
            })
    }

    /// Starts a sign-in from the settings window: discovers the server's authorization
    /// metadata, settles the client, opens the authorize URL with `open` (the default browser)
    /// and returns what to show with the pending flow, which ends when the loopback got the
    /// redirect and the tokens are stored, or on failure, or after [`CALLBACK_TIMEOUT`].
    /// A new sign-in of the same module cancels the previous one.
    pub async fn oauth_begin(
        self: &Arc<Self>,
        slug: &str,
        req: BeginRequest,
        open: impl FnOnce(&str) -> Result<(), String>,
    ) -> Result<(OAuthBegin, tokio::task::JoinHandle<Result<(), String>>), String> {
        let module = self
            .module_entry(slug)
            .ok_or_else(|| "unknown module".to_string())?;
        let url = Url::parse(req.url.trim())
            .ok()
            .filter(|u| {
                u.scheme() == "https" && Some(u.origin().ascii_serialization()) == module.origin
            })
            .ok_or_else(|| "the URL is not on the module's https origin".to_string())?;
        let owner_client = req
            .client_id
            .as_deref()
            .map(tokens::validate_client_id)
            .transpose()?;
        let asked = tokens::validate_scopes(&req.scopes)?;
        let meta = discovery::discover(&*self.oauth_http, &url).await?;
        let scopes = if asked.is_empty() {
            tokens::usable_scopes(&meta.scopes_supported)
        } else {
            asked
        };
        let client = self
            .oauth_client(slug, module.origin.as_deref(), &meta, owner_client)
            .await?;
        let lb = loopback::Loopback::bind()
            .await
            .map_err(|_| "could not open the sign-in callback".to_string())?;
        let redirect = lb.redirect_uri();
        let state = pkce::state();
        let verifier = pkce::verifier();
        let mut authorize = meta.authorization_endpoint.clone();
        {
            let mut q = authorize.query_pairs_mut();
            q.append_pair("response_type", "code")
                .append_pair("client_id", &client.client_id)
                .append_pair("redirect_uri", &redirect)
                .append_pair("state", &state)
                .append_pair("code_challenge", &pkce::challenge(&verifier))
                .append_pair("code_challenge_method", "S256")
                .append_pair("resource", &client.resource);
            if !scopes.is_empty() {
                q.append_pair("scope", &scopes.join(" "));
            }
        }
        let host = authorize.host_str().unwrap_or_default().to_string();
        open(authorize.as_str())?;
        log::info!("module {slug}: sign-in opened at {host}");

        let api = self.clone();
        let owned = slug.to_string();
        let asked = scopes.clone();
        let task = tokio::spawn(async move {
            let res = match lb.wait(&state, CALLBACK_TIMEOUT).await {
                Ok(cb) => {
                    let res = api
                        .oauth_finish(&owned, &client, &cb.code, &verifier, &redirect, asked)
                        .await;
                    cb.finish(res.is_ok()).await;
                    res
                }
                Err(e) => Err(e),
            };
            match &res {
                Ok(()) => log::info!("module {owned}: signed in"),
                Err(e) => log::warn!("module {owned}: sign-in failed: {e}"),
            }
            res
        });
        let previous = self
            .oauth_flows
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(slug.to_string(), task.abort_handle());
        if let Some(previous) = previous {
            previous.abort();
        }
        Ok((
            OAuthBegin {
                authorize_host: host,
                scopes,
            },
            task,
        ))
    }

    /// The client of this sign-in, recorded in the registry: the owner's id, the one used
    /// before with this issuer, or a new dynamic registration (its secret into the vault).
    /// A different client or server drops the former tokens.
    async fn oauth_client(
        &self,
        slug: &str,
        origin: Option<&str>,
        meta: &discovery::Metadata,
        owner: Option<String>,
    ) -> Result<OAuthClient, String> {
        let _guard = self.modules_lock.lock().await;
        let mut current = self
            .module_entry(slug)
            .filter(|e| e.origin.as_deref() == origin)
            .ok_or_else(|| "the module changed".to_string())?;
        let reuse = current
            .oauth
            .as_ref()
            .filter(|o| o.issuer == meta.issuer)
            .filter(|o| owner.as_ref().is_none_or(|id| *id == o.client_id))
            .map(|o| o.client_id.clone());
        // `None`: keep the stored client secret; `Some(s)`: replace it (or delete it).
        let (client_id, secret) = match (reuse, owner) {
            (Some(id), _) => (id, None),
            (None, Some(id)) => (id, Some(None)),
            (None, None) => {
                let (id, secret) = discovery::register(&*self.oauth_http, meta).await?;
                (id, Some(secret))
            }
        };
        let client = OAuthClient {
            client_id,
            issuer: meta.issuer.clone(),
            resource: meta.resource.clone(),
            token_endpoint: meta.token_endpoint.to_string(),
            revocation_endpoint: meta.revocation_endpoint.as_ref().map(Url::to_string),
        };
        if !client.is_valid(origin) {
            return Err("invalid authorization metadata".into());
        }
        let mut delete: Vec<String> = match &current.oauth {
            Some(o) if o.client_id != client.client_id || o.issuer != client.issuer => {
                TOKEN_ENTRIES.iter().map(|s| entry(slug, s)).collect()
            }
            _ => Vec::new(),
        };
        match secret {
            Some(Some(value)) => {
                let name = entry(slug, "client_secret");
                self.with_vault(move |v| v.set(&name, value.as_bytes()))
                    .await?;
            }
            Some(None) => delete.push(entry(slug, "client_secret")),
            None => {}
        }
        current.oauth = Some(client.clone());
        self.modules_commit(slug, Some(current), delete).await?;
        Ok(client)
    }

    /// Exchanges the code, then stores the tokens, unless the module was removed or its client
    /// changed meanwhile.
    async fn oauth_finish(
        &self,
        slug: &str,
        client: &OAuthClient,
        code: &str,
        verifier: &str,
        redirect: &str,
        asked: Vec<String>,
    ) -> Result<(), String> {
        let _guard = self.modules_lock.lock().await;
        if self.module_entry(slug).and_then(|e| e.oauth).as_ref() != Some(client) {
            return Err("the module changed during sign-in".into());
        }
        let name = entry(slug, "client_secret");
        let secret = self.with_vault(move |v| read(v, &name)).await?;
        let mut pairs = vec![
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect),
            ("client_id", client.client_id.as_str()),
            ("code_verifier", verifier),
            ("resource", client.resource.as_str()),
        ];
        if let Some(s) = &secret {
            pairs.push(("client_secret", s.as_str()));
        }
        let endpoint = Url::parse(&client.token_endpoint).map_err(|_| "invalid token endpoint")?;
        let set = tokens::request(&*self.oauth_http, &endpoint, &pairs).await?;
        let slug = slug.to_string();
        self.with_vault(move |v| tokens::store(v, &slug, &set, Some(&asked), now()))
            .await
    }

    /// `secrets.get` of `module-oauth:<slug>:access`: `None` (not served) unless the slug is a
    /// registered remote module with an OAuth client; else its origin and a valid access token,
    /// refreshed first when it expires within [`REFRESH_MARGIN_SECS`], or `None` as value when
    /// there is none (the brain then asks the owner to sign in again). Refresh failures keep
    /// the entries.
    pub(crate) async fn oauth_access(
        &self,
        slug: &str,
    ) -> Result<Option<(Option<Zeroizing<String>>, String)>, String> {
        let _guard = self.modules_lock.lock().await;
        let Some((origin, client)) = self
            .module_entry(slug)
            .and_then(|e| Some((e.origin?, e.oauth?)))
        else {
            return Ok(None);
        };
        let s = slug.to_string();
        let (access, refresh, expires) = self
            .with_vault(move |v| {
                Ok((
                    read(v, &entry(&s, "access"))?,
                    read(v, &entry(&s, "refresh"))?,
                    read(v, &entry(&s, "expires_at"))?,
                ))
            })
            .await?;
        // A malformed expiry counts as expired.
        let fresh = expires
            .map(|t| t.parse::<u64>().unwrap_or(0))
            .is_none_or(|t| t > now().saturating_add(REFRESH_MARGIN_SECS));
        let value = match (access, refresh) {
            (Some(access), _) if fresh => Some(access),
            (_, Some(refresh)) => match self.oauth_refresh(slug, &client, &refresh).await {
                Ok(access) => Some(access),
                Err(e) => {
                    log::warn!("module {slug}: token refresh failed: {e}");
                    None
                }
            },
            _ => None,
        };
        Ok(Some((value, origin)))
    }

    async fn oauth_refresh(
        &self,
        slug: &str,
        client: &OAuthClient,
        refresh: &str,
    ) -> Result<Zeroizing<String>, String> {
        let name = entry(slug, "client_secret");
        let secret = self.with_vault(move |v| read(v, &name)).await?;
        let mut pairs = vec![
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh),
            ("client_id", client.client_id.as_str()),
            ("resource", client.resource.as_str()),
        ];
        if let Some(s) = &secret {
            pairs.push(("client_secret", s.as_str()));
        }
        let endpoint = Url::parse(&client.token_endpoint).map_err(|_| "invalid token endpoint")?;
        let set = tokens::request(&*self.oauth_http, &endpoint, &pairs).await?;
        let access = set.access.clone();
        let slug = slug.to_string();
        self.with_vault(move |v| tokens::store(v, &slug, &set, None, now()))
            .await?;
        Ok(access)
    }

    /// Signs a module out: cancels a pending sign-in, revokes the refresh (else access) token
    /// when the server has a revocation endpoint (a failure is only logged), deletes the token
    /// entries. Returns the deleted vault entries.
    pub async fn oauth_sign_out(&self, slug: &str) -> Result<Vec<String>, String> {
        if let Some(flow) = self
            .oauth_flows
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(slug)
        {
            flow.abort();
        }
        let _guard = self.modules_lock.lock().await;
        let module = self
            .module_entry(slug)
            .ok_or_else(|| "unknown module".to_string())?;
        let revocation = module.oauth.as_ref().and_then(|c| {
            let url = Url::parse(c.revocation_endpoint.as_deref()?).ok()?;
            Some((c, url))
        });
        if let Some((client, url)) = revocation {
            let s = slug.to_string();
            let (refresh, access, secret) = self
                .with_vault(move |v| {
                    Ok((
                        read(v, &entry(&s, "refresh"))?,
                        read(v, &entry(&s, "access"))?,
                        read(v, &entry(&s, "client_secret"))?,
                    ))
                })
                .await?;
            let token = refresh
                .map(|t| (t, "refresh_token"))
                .or(access.map(|t| (t, "access_token")));
            if let Some((token, hint)) = token {
                let mut pairs = vec![
                    ("token", token.as_str()),
                    ("token_type_hint", hint),
                    ("client_id", client.client_id.as_str()),
                ];
                if let Some(s) = &secret {
                    pairs.push(("client_secret", s.as_str()));
                }
                let body = tokens::form(&pairs).as_bytes().to_vec();
                match self.oauth_http.send(&url, Some((FORM, body))).await {
                    Ok(r) if r.status == 200 => {}
                    _ => log::warn!(
                        "module {slug}: token revocation failed at {}",
                        url.host_str().unwrap_or_default()
                    ),
                }
            }
        }
        let names: Vec<String> = TOKEN_ENTRIES.iter().map(|s| entry(slug, s)).collect();
        let to_delete = names.clone();
        self.with_vault(move |v| to_delete.iter().try_for_each(|e| v.delete(e)))
            .await?;
        log::info!("module {slug}: signed out");
        Ok(names)
    }

    /// Sign-in state of a registered module, never a token.
    pub async fn oauth_status(&self, slug: &str) -> Result<OAuthStatus, String> {
        self.module_entry(slug)
            .ok_or_else(|| "unknown module".to_string())?;
        let s = slug.to_string();
        let (access, refresh, scopes, expires) = self
            .with_vault(move |v| {
                Ok((
                    read(v, &entry(&s, "access"))?.is_some(),
                    read(v, &entry(&s, "refresh"))?.is_some(),
                    read(v, &entry(&s, "scopes"))?,
                    read(v, &entry(&s, "expires_at"))?,
                ))
            })
            .await?;
        Ok(OAuthStatus {
            signed_in: access || refresh,
            scopes: scopes
                .map(|s| {
                    s.split(' ')
                        .filter(|s| !s.is_empty())
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default(),
            expires_at: expires.and_then(|t| t.parse().ok()),
        })
    }
}
