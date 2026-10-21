//! Modules registered from the settings window: slug, secret names and, for a remote (HTTP)
//! module, the origin its secrets are bound to. Kept by the core in its own file, like the
//! custom providers; the brain can neither add nor remove an entry, and `secrets.get` serves
//! `module-secret:<slug>:<NAME>` only for a registered slug that lists the name.
//! Unreadable or invalid file: no module secret is served.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use ifa_vault::{is_module_slug, module_secret_entry};
use serde::{Deserialize, Serialize};

use crate::endpoints::normalize_origin;

pub use crate::endpoints::save_json as save;

/// File name in the app's data folder.
pub const FILE_NAME: &str = "modules-registry.json";
/// Most secrets one module may declare.
pub const MAX_SECRETS: usize = 8;
/// OAuth entries a module may own (`module-oauth:<slug>:<suffix>`, Task 16).
const OAUTH_SUFFIXES: [&str; 5] = ["access", "refresh", "expires_at", "scopes", "client_secret"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModuleEntry {
    pub secrets: Vec<String>,
    /// `scheme://host[:port]` of a remote module; `None` for a local (stdio) one.
    pub origin: Option<String>,
    /// OAuth client of a remote module once its sign-in started (Task 16): no secret here,
    /// the client secret and the tokens live in the vault.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth: Option<OAuthClient>,
}

/// What the core needs to refresh and revoke a module's OAuth tokens: the client id (the
/// owner's, or the one dynamic registration returned) and the authorization server's
/// endpoints, all https, discovered and validated at sign-in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct OAuthClient {
    pub client_id: String,
    pub issuer: String,
    /// RFC 8707 resource indicator: the MCP server's URL, on the module's origin.
    pub resource: String,
    pub token_endpoint: String,
    pub revocation_endpoint: Option<String>,
}

impl OAuthClient {
    /// Well-formed client id, every URL https without credentials, the resource on `origin`.
    pub fn is_valid(&self, origin: Option<&str>) -> bool {
        let https = |u: &str| {
            url::Url::parse(u).is_ok_and(|u| {
                u.scheme() == "https"
                    && u.host().is_some()
                    && u.username().is_empty()
                    && u.password().is_none()
            })
        };
        crate::oauth::tokens::validate_client_id(&self.client_id).is_ok()
            && https(&self.issuer)
            && https(&self.token_endpoint)
            && self.revocation_endpoint.as_deref().is_none_or(https)
            && https(&self.resource)
            && url::Url::parse(&self.resource)
                .is_ok_and(|u| Some(u.origin().ascii_serialization().as_str()) == origin)
    }
}

pub type Registry = BTreeMap<String, ModuleEntry>;

/// Registry state: until it is loaded, no module secret is served.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Modules {
    NotLoaded,
    Unavailable,
    Loaded(Registry),
}

/// Validates a registration from the settings window: well-formed slug, at most
/// [`MAX_SECRETS`] distinct well-formed names, origin normalised (a full URL is reduced).
pub fn validate(
    slug: &str,
    secrets: Vec<String>,
    origin: Option<String>,
) -> Result<ModuleEntry, String> {
    if !is_module_slug(slug) {
        return Err(format!("invalid module id: {slug}"));
    }
    if secrets.len() > MAX_SECRETS {
        return Err(format!("at most {MAX_SECRETS} secrets per module"));
    }
    let mut seen = HashSet::new();
    for name in &secrets {
        if module_secret_entry(slug, name).is_none() {
            return Err(format!("invalid secret name: {name}"));
        }
        if !seen.insert(name) {
            return Err(format!("duplicate secret name: {name}"));
        }
    }
    let origin = origin.map(|o| normalize_origin(&o)).transpose()?;
    Ok(ModuleEntry {
        secrets,
        origin,
        oauth: None,
    })
}

/// Every vault entry a module may own: its listed secrets and its OAuth entries.
pub fn vault_entries(slug: &str, entry: &ModuleEntry) -> Vec<String> {
    entry
        .secrets
        .iter()
        .filter_map(|n| module_secret_entry(slug, n))
        .chain(
            OAUTH_SUFFIXES
                .iter()
                .map(|s| format!("module-oauth:{slug}:{s}")),
        )
        .collect()
}

/// Missing file: empty registry (first launch). Unreadable, invalid JSON or a malformed
/// entry: unavailable.
pub fn load(path: &Path) -> Modules {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Modules::Loaded(Registry::new())
        }
        Err(e) => {
            log::error!("module registry unreadable: {e}");
            return Modules::Unavailable;
        }
    };
    match serde_json::from_str::<Registry>(&text) {
        Ok(reg)
            if reg.iter().all(|(slug, e)| {
                validate(slug, e.secrets.clone(), e.origin.clone())
                    .is_ok_and(|v| v.secrets == e.secrets && v.origin == e.origin)
                    && e.oauth
                        .as_ref()
                        .is_none_or(|o| o.is_valid(e.origin.as_deref()))
            }) =>
        {
            Modules::Loaded(reg)
        }
        _ => {
            log::error!("module registry invalid");
            Modules::Unavailable
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_name_validation() {
        let ok = validate("mail", vec!["API_KEY".into()], None).unwrap();
        assert_eq!(ok.secrets, ["API_KEY"]);
        assert_eq!(
            validate("notes", vec![], Some("https://Notes.example/mcp".into()))
                .unwrap()
                .origin
                .as_deref(),
            Some("https://notes.example")
        );
        for (slug, names) in [
            ("m", vec![]),
            ("mail2", vec![]),
            ("mail", vec!["key"]),
            ("mail", vec!["A:B"]),
            ("mail", vec!["A", "A"]),
            ("mail", vec!["A", "B", "C", "D", "E", "F", "G", "H", "I"]),
        ] {
            let names = names.into_iter().map(String::from).collect();
            assert!(validate(slug, names, None).is_err(), "{slug}");
        }
        assert!(validate("mail", vec![], Some("http://lan.example".into())).is_err());
        assert_eq!(
            vault_entries("mail", &ok)[..2],
            ["module-secret:mail:API_KEY", "module-oauth:mail:access"]
        );
    }

    fn oauth(token: &str, resource: &str, client: &str) -> String {
        format!(
            r#"{{"notes":{{"secrets":[],"origin":"https://mcp.example","oauth":{{"clientId":"{client}","issuer":"https://as.example","resource":"{resource}","tokenEndpoint":"{token}","revocationEndpoint":null}}}}}}"#
        )
    }

    #[test]
    fn oauth_client_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE_NAME);
        std::fs::write(
            &file,
            oauth("https://as.example/token", "https://mcp.example/mcp", "c"),
        )
        .unwrap();
        let Modules::Loaded(reg) = load(&file) else {
            panic!("valid OAuth client refused")
        };
        assert_eq!(reg["notes"].oauth.as_ref().unwrap().client_id, "c");
        save(&file, &reg).unwrap();
        assert_eq!(load(&file), Modules::Loaded(reg));
    }

    #[test]
    fn save_then_load_roundtrip_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sub").join(FILE_NAME);
        let reg = Registry::from([(
            "mail".to_string(),
            validate("mail", vec!["API_KEY".into()], None).unwrap(),
        )]);
        save(&file, &reg).unwrap();
        assert_eq!(load(&file), Modules::Loaded(reg));
        assert_eq!(
            load(&dir.path().join("absent.json")),
            Modules::Loaded(Registry::new())
        );
        for bad in [
            "{",
            r#"{"../x":{"secrets":[],"origin":null}}"#,
            r#"{"mail":{"secrets":["bad name"],"origin":null}}"#,
            r#"{"mail":{"secrets":[],"origin":"http://evil.example"}}"#,
            r#"{"mail":{"secrets":[],"origin":"https://A.example/x"}}"#,
            // OAuth client: http token endpoint, resource on another origin, bad client id.
            &oauth("http://as.example/token", "https://mcp.example/mcp", "c"),
            &oauth("https://as.example/token", "https://evil.example/mcp", "c"),
            &oauth("https://as.example/token", "https://mcp.example/mcp", "a b"),
        ] {
            std::fs::write(&file, bad).unwrap();
            assert_eq!(load(&file), Modules::Unavailable, "{bad}");
        }
    }
}
