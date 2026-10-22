//! Token endpoint requests (code exchange, refresh) and the vault entries of a module's
//! tokens. Values are checked before they are stored or sent in a header; error messages
//! never quote a token, a code or a body.

use ifa_vault::{Vault, VaultError};
use serde::Deserialize;
use serde_json::Value;
use url::Url;
use zeroize::Zeroizing;

use super::{entry, OAuthHttp};

/// Longest scope list asked or kept.
const MAX_SCOPES: usize = 32;

/// What a token endpoint returned.
pub struct TokenSet {
    pub access: Zeroizing<String>,
    pub refresh: Option<Zeroizing<String>>,
    pub expires_in: Option<u64>,
    /// Granted scopes, when the server says which.
    pub scopes: Option<Vec<String>>,
}

fn printable(s: &str, max: usize) -> bool {
    (1..=max).contains(&s.len()) && s.bytes().all(|b| (0x21..0x7f).contains(&b))
}

pub fn validate_client_id(id: &str) -> Result<String, String> {
    printable(id, 256)
        .then(|| id.to_string())
        .ok_or_else(|| "invalid client id".to_string())
}

/// A token or client secret: 1..=8192 printable ASCII characters without space (it goes into
/// one HTTP header or form field).
pub fn validate_token(t: &str) -> Result<Zeroizing<String>, String> {
    printable(t, 8192)
        .then(|| Zeroizing::new(t.to_string()))
        .ok_or_else(|| "invalid token".to_string())
}

fn is_scope(s: &str) -> bool {
    printable(s, 128) && !s.contains(['"', '\\', '*'])
}

/// The owner's scopes: each a plain scope token, never a wildcard.
pub fn validate_scopes(scopes: &[String]) -> Result<Vec<String>, String> {
    if scopes.len() > MAX_SCOPES || !scopes.iter().all(|s| is_scope(s)) {
        return Err("invalid scopes".into());
    }
    Ok(scopes.to_vec())
}

/// The server's advertised scopes, wildcard-like and malformed ones left out.
pub fn usable_scopes(scopes: &[String]) -> Vec<String> {
    scopes
        .iter()
        .filter(|s| is_scope(s))
        .take(MAX_SCOPES)
        .cloned()
        .collect()
}

pub fn form(pairs: &[(&str, &str)]) -> Zeroizing<String> {
    let mut s = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        s.append_pair(k, v);
    }
    Zeroizing::new(s.finish())
}

#[derive(Deserialize)]
struct Raw {
    access_token: Zeroizing<String>,
    token_type: String,
    #[serde(default)]
    expires_in: Option<Value>,
    #[serde(default)]
    refresh_token: Option<Zeroizing<String>>,
    #[serde(default)]
    scope: Option<String>,
}

/// POSTs `pairs` to the token endpoint; a non-200 answer gives only its `error` code.
pub async fn request(
    http: &dyn OAuthHttp,
    endpoint: &Url,
    pairs: &[(&str, &str)],
) -> Result<TokenSet, String> {
    let body = form(pairs);
    let resp = http
        .send(
            endpoint,
            Some((
                "application/x-www-form-urlencoded",
                body.as_bytes().to_vec(),
            )),
        )
        .await?;
    let bytes = Zeroizing::new(resp.body);
    if resp.status != 200 {
        let code = serde_json::from_slice::<Value>(&bytes)
            .ok()
            .and_then(|v| v["error"].as_str().map(String::from))
            .filter(|c| c.len() <= 64 && c.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'))
            .unwrap_or_else(|| resp.status.to_string());
        return Err(format!("token endpoint refused: {code}"));
    }
    let raw: Raw =
        serde_json::from_slice(&bytes).map_err(|_| "token endpoint: invalid answer".to_string())?;
    if !raw.token_type.eq_ignore_ascii_case("bearer") {
        return Err("token endpoint: not a bearer token".into());
    }
    let expires_in = match raw.expires_in {
        Some(Value::Number(n)) => n.as_u64(),
        Some(Value::String(s)) => s.parse().ok(),
        _ => None,
    };
    Ok(TokenSet {
        access: validate_token(&raw.access_token)?,
        refresh: raw
            .refresh_token
            .as_deref()
            .map(|r| validate_token(r))
            .transpose()?,
        expires_in,
        scopes: raw
            .scope
            .map(|s| usable_scopes(&s.split(' ').map(String::from).collect::<Vec<_>>())),
    })
}

/// Stores a token set. At sign-in (`sign_in` = the scopes asked), entries the server did not
/// renew are cleared; on a refresh they are kept. Order: refresh token first (a rotated one
/// must never be lost), then the access token, its expiry and the scopes, so a failure
/// half-way leaves at worst an expired-looking token that is refreshed again.
pub fn store(
    vault: &dyn Vault,
    slug: &str,
    set: &TokenSet,
    sign_in: Option<&[String]>,
    now: u64,
) -> Result<(), VaultError> {
    match &set.refresh {
        Some(r) => vault.set(&entry(slug, "refresh"), r.as_bytes())?,
        None if sign_in.is_some() => vault.delete(&entry(slug, "refresh"))?,
        None => {}
    }
    vault.set(&entry(slug, "access"), set.access.as_bytes())?;
    match set.expires_in {
        Some(s) => vault.set(
            &entry(slug, "expires_at"),
            now.saturating_add(s).to_string().as_bytes(),
        )?,
        None => vault.delete(&entry(slug, "expires_at"))?,
    }
    let scopes = set.scopes.as_deref().or(sign_in);
    if let Some(scopes) = scopes {
        vault.set(&entry(slug, "scopes"), scopes.join(" ").as_bytes())?;
    }
    Ok(())
}
