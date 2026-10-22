//! Metadata discovery of the MCP authorization flow: the server's protected resource metadata
//! (RFC 9728, from a `401` `WWW-Authenticate` or the well-known URL), then its authorization
//! server's metadata (RFC 8414, or OpenID configuration); and dynamic client registration
//! (RFC 7591), as the MCP authorization spec says. Every URL is https; resource metadata only from
//! the server's origin; the authorization server is the one that metadata names (it may be on
//! another host), and its endpoints are the ones its own validated metadata gives (`issuer` must
//! match; they may be on other hosts too); `S256` required.

use serde_json::{json, Value};
use url::Url;
use zeroize::Zeroizing;

use super::tokens::{validate_client_id, validate_token};
use super::OAuthHttp;

/// Redirect URI registered for every client: loopback, any port (RFC 8252 §7.3).
pub const REGISTERED_REDIRECT: &str = "http://127.0.0.1/callback";

#[derive(Debug, Clone)]
pub struct Metadata {
    /// RFC 8707 resource indicator: the server's URL, as its metadata names it.
    pub resource: String,
    pub issuer: String,
    pub authorization_endpoint: Url,
    pub token_endpoint: Url,
    pub registration_endpoint: Option<Url>,
    pub revocation_endpoint: Option<Url>,
    pub scopes_supported: Vec<String>,
}

/// https, a host, no credentials, no fragment.
fn https(u: &str) -> Option<Url> {
    Url::parse(u).ok().filter(|u| {
        u.scheme() == "https"
            && u.host().is_some()
            && u.username().is_empty()
            && u.password().is_none()
            && u.fragment().is_none()
    })
}

fn refused(what: &str) -> String {
    format!("authorization metadata refused: {what}")
}

/// `resource_metadata` parameter of a `WWW-Authenticate: Bearer …` header.
fn resource_metadata_param(header: &str) -> Option<&str> {
    let rest = &header[header.find("resource_metadata=")? + "resource_metadata=".len()..];
    match rest.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next(),
        None => rest.split([',', ' ']).next(),
    }
}

/// `{origin}/.well-known/{name}{path}` (path insertion), then `{origin}/.well-known/{name}`.
fn well_known(base: &Url, name: &str) -> Vec<Url> {
    let path = base.path().trim_end_matches('/');
    let origin = base.origin().ascii_serialization();
    let mut out = vec![format!("{origin}/.well-known/{name}{path}")];
    if !path.is_empty() {
        out.push(format!("{origin}/.well-known/{name}"));
    }
    out.iter().filter_map(|u| Url::parse(u).ok()).collect()
}

async fn fetch_json(http: &dyn OAuthHttp, url: &Url) -> Result<Option<Value>, String> {
    let resp = http.send(url, None).await?;
    Ok((resp.status == 200)
        .then(|| serde_json::from_slice::<Value>(&resp.body).ok())
        .flatten()
        .filter(Value::is_object))
}

async fn first_json(http: &dyn OAuthHttp, urls: &[Url]) -> Result<Option<Value>, String> {
    for url in urls {
        if let Some(v) = fetch_json(http, url).await? {
            return Ok(Some(v));
        }
    }
    Ok(None)
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|s| s.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// Discovers and validates the authorization metadata of the MCP server at `server`.
pub async fn discover(http: &dyn OAuthHttp, server: &Url) -> Result<Metadata, String> {
    if https(server.as_str()).is_none() {
        return Err(refused("the server is not https"));
    }
    let server_origin = server.origin();
    // 1. Protected resource metadata: named by the 401, else the well-known URL.
    let probe = http.send(server, None).await?;
    let named = (probe.status == 401)
        .then_some(probe.www_authenticate.as_deref())
        .flatten()
        .and_then(resource_metadata_param);
    let prm_urls = match named {
        Some(u) => match https(u).filter(|u| u.origin() == server_origin) {
            Some(u) => vec![u],
            None => return Err(refused("resource metadata on another origin")),
        },
        None => well_known(server, "oauth-protected-resource"),
    };
    let prm = first_json(http, &prm_urls)
        .await?
        .ok_or_else(|| refused("the server does not offer OAuth"))?;
    let resource = prm["resource"]
        .as_str()
        .and_then(https)
        .filter(|u| u.origin() == server_origin)
        .ok_or_else(|| refused("resource on another origin"))?;
    let issuer = prm["authorization_servers"]
        .as_array()
        .and_then(|a| a.first())
        .and_then(Value::as_str)
        .and_then(https)
        .filter(|u| u.query().is_none())
        .ok_or_else(|| refused("no https authorization server"))?;

    // 2. Authorization server metadata.
    let mut as_urls = well_known(&issuer, "oauth-authorization-server");
    as_urls.extend(well_known(&issuer, "openid-configuration"));
    let path = issuer.path().trim_end_matches('/');
    if !path.is_empty() {
        as_urls.extend(Url::parse(&format!(
            "{}{path}/.well-known/openid-configuration",
            issuer.origin().ascii_serialization()
        )));
    }
    let meta = first_json(http, &as_urls)
        .await?
        .ok_or_else(|| refused("no authorization server metadata"))?;
    let same_issuer = meta["issuer"]
        .as_str()
        .is_some_and(|i| i.trim_end_matches('/') == issuer.as_str().trim_end_matches('/'));
    if !same_issuer {
        return Err(refused("issuer mismatch"));
    }
    if !strings(&meta["code_challenge_methods_supported"])
        .iter()
        .any(|m| m == "S256")
    {
        return Err(refused("PKCE S256 not supported"));
    }
    let endpoint = |key: &str| -> Result<Option<Url>, String> {
        match &meta[key] {
            Value::Null => Ok(None),
            v => v
                .as_str()
                .and_then(https)
                .map(Some)
                .ok_or_else(|| refused(&format!("{key} not https"))),
        }
    };
    let required = |key: &str| endpoint(key)?.ok_or_else(|| refused(&format!("no {key}")));
    let mut scopes_supported = strings(&prm["scopes_supported"]);
    if scopes_supported.is_empty() {
        scopes_supported = strings(&meta["scopes_supported"]);
    }
    Ok(Metadata {
        resource: resource.to_string(),
        issuer: meta["issuer"].as_str().unwrap_or_default().to_string(),
        authorization_endpoint: required("authorization_endpoint")?,
        token_endpoint: required("token_endpoint")?,
        registration_endpoint: endpoint("registration_endpoint")?,
        revocation_endpoint: endpoint("revocation_endpoint")?,
        scopes_supported,
    })
}

/// Dynamic client registration (RFC 7591): a public client with the loopback redirect.
/// Returns the client id and, if the server issued one, the client secret.
pub async fn register(
    http: &dyn OAuthHttp,
    meta: &Metadata,
) -> Result<(String, Option<Zeroizing<String>>), String> {
    let endpoint = meta
        .registration_endpoint
        .as_ref()
        .ok_or_else(|| "this server needs a client id".to_string())?;
    let body = json!({
        "client_name": "Ifa",
        "redirect_uris": [REGISTERED_REDIRECT],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none",
    });
    let resp = http
        .send(
            endpoint,
            Some(("application/json", body.to_string().into_bytes())),
        )
        .await?;
    if !matches!(resp.status, 200 | 201) {
        return Err(format!("client registration refused ({})", resp.status));
    }
    let v: Value = serde_json::from_slice(&resp.body)
        .map_err(|_| "client registration: invalid answer".to_string())?;
    let client_id = validate_client_id(v["client_id"].as_str().unwrap_or_default())?;
    let secret = match v["client_secret"].as_str() {
        Some(s) => Some(validate_token(s)?),
        None => None,
    };
    Ok((client_id, secret))
}
