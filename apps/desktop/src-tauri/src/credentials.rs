//! Index of the owner's site credentials, held by the core in its own file: host and account
//! only. Passwords live in the vault (`ifa_vault::credential_entry`), are typed by the core
//! into a real password field, and never reach the brain, the logs or the interface.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ifa_screen::{ActionRisk, AxNode, ObserveRequest, ScreenAction, ScreenError, Target};
use ifa_vault::{credential_entry, Vault};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use zeroize::{Zeroize, Zeroizing};

use crate::approvals::{action_digest, Accept, Approvals};
use crate::brain::InboundError;
use crate::core_api::{invalid_params, parse, APPROVAL_REQUIRED};
use crate::protected::{self, Described};
use crate::screen_api::{lock, random_id, screen_error, stale, ScreenApi, SCREEN_PRIVACY};

/// File name in the application data folder.
pub const FILE_NAME: &str = "credentials.json";

/// Longest account name.
const ACCOUNT_MAX_CHARS: usize = 254;

/// One stored credential, without its password.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Credential {
    /// Exact host the password is for (subdomains not included).
    pub host: String,
    pub account: String,
}

/// State of the index: only `Loaded` lets a credential be typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Credentials {
    NotLoaded,
    Unavailable,
    Loaded(Vec<Credential>),
}

/// Account typed by the owner: trimmed, 1..=254 characters, no control or format character
/// (it is typed as is into the page).
pub fn normalize_account(account: &str) -> Option<String> {
    let account = account.trim();
    let n = account.chars().count();
    let clean = crate::protected::display_text(account, usize::MAX) == account;
    ((1..=ACCOUNT_MAX_CHARS).contains(&n) && clean).then(|| account.to_string())
}

/// Missing file: empty index. Unreadable or invalid: `Unavailable`.
pub fn load(path: &Path) -> Credentials {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Credentials::Loaded(Vec::new())
        }
        Err(e) => {
            log::error!("credentials index unreadable: {e}");
            return Credentials::Unavailable;
        }
    };
    match serde_json::from_str::<Vec<Credential>>(&text) {
        Ok(list)
            if list.iter().all(|c| {
                crate::denied_sites::is_host(&c.host)
                    && normalize_account(&c.account).as_deref() == Some(c.account.as_str())
            }) =>
        {
            Credentials::Loaded(list)
        }
        _ => {
            log::error!("credentials index invalid");
            Credentials::Unavailable
        }
    }
}

/// Atomic write (sibling temporary file, then rename).
pub fn save(path: &Path, list: &[Credential]) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    let text = serde_json::to_string(list).map_err(std::io::Error::other)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

/// Host a credential may be typed on: the exact host of an `https` page address.
fn page_host(url: Option<&str>) -> Option<String> {
    let url = url::Url::parse(url?).ok()?;
    (url.scheme() == "https")
        .then(|| url.host_str().map(str::to_string))
        .flatten()
}

fn refused(reason: &str, message: &str) -> InboundError {
    InboundError {
        code: SCREEN_PRIVACY,
        message: message.into(),
        data: Some(json!({ "reason": reason })),
    }
}

/// Digest of typing `account`'s credential on `host` in this snapshot.
fn fill_digest(host: &str, account: &str, snapshot_id: &str) -> crate::approvals::ActionDigest {
    action_digest(
        "screen.fill_credential",
        &json!({ "host": host, "account": account, "snapshotId": snapshot_id }),
    )
}

/// How long the bubble waits for the owner's code.
const FILL_WAIT: Duration = Duration::from_secs(120);
const PROMPT_MAX_CHARS: usize = 120;

impl ScreenApi {
    /// Index file of the credentials, read now. Before this call, or if it is unreadable, no
    /// credential is typed.
    pub fn with_credentials_file(mut self, path: PathBuf) -> Self {
        *self
            .credentials
            .get_mut()
            .unwrap_or_else(|e| e.into_inner()) = load(&path);
        self.credentials_file = Some(path);
        self
    }

    /// Stored credentials (no password), if the index is loaded.
    pub fn credentials(&self) -> Option<Vec<Credential>> {
        match &*self.credentials.read().unwrap_or_else(|e| e.into_inner()) {
            Credentials::Loaded(list) => Some(list.clone()),
            _ => None,
        }
    }

    fn known(&self, host: &str, account: &str) -> bool {
        self.credentials()
            .is_some_and(|l| l.iter().any(|c| c.host == host && c.account == account))
    }

    fn vault(&self) -> Result<Arc<dyn Vault>, String> {
        self.vault
            .clone()
            .ok_or_else(|| "coffre indisponible".to_string())
    }

    /// Writes the index after `change`, under the save lock.
    async fn save_index(&self, change: impl FnOnce(&mut Vec<Credential>)) -> Result<(), String> {
        let path = self
            .credentials_file
            .clone()
            .ok_or_else(|| "liste des identifiants indisponible".to_string())?;
        let mut list = self
            .credentials()
            .ok_or_else(|| "liste des identifiants indisponible".to_string())?;
        change(&mut list);
        let to_write = list.clone();
        tokio::task::spawn_blocking(move || save(&path, &to_write))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("enregistrement impossible : {e}"))?;
        *self.credentials.write().unwrap_or_else(|e| e.into_inner()) = Credentials::Loaded(list);
        Ok(())
    }

    /// Stores `password` for `account` on `host` (settings window only). Returns the stored
    /// entry (no password).
    pub async fn set_credential(
        &self,
        host: &str,
        account: &str,
        password: Zeroizing<String>,
    ) -> Result<Credential, String> {
        let host = crate::denied_sites::normalize(host).ok_or("site invalide")?;
        let account = normalize_account(account).ok_or("identifiant invalide")?;
        if password.is_empty() {
            return Err("mot de passe vide".into());
        }
        let entry = credential_entry(&host, &account).ok_or("identifiant invalide")?;
        let _guard = self.credentials_lock.lock().await;
        let vault = self.vault()?;
        tokio::task::spawn_blocking(move || vault.set(&entry, password.as_bytes()))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        let c = Credential { host, account };
        let added = c.clone();
        self.save_index(move |list| {
            if !list.contains(&added) {
                list.push(added);
            }
        })
        .await?;
        Ok(c)
    }

    /// Deletes the credential (vault entry and index line).
    pub async fn delete_credential(&self, host: &str, account: &str) -> Result<(), String> {
        let host = crate::denied_sites::normalize(host).ok_or("site invalide")?;
        let account = normalize_account(account).ok_or("identifiant invalide")?;
        let entry = credential_entry(&host, &account).ok_or("identifiant invalide")?;
        let _guard = self.credentials_lock.lock().await;
        let vault = self.vault()?;
        tokio::task::spawn_blocking(move || vault.delete(&entry))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        self.save_index(|list| list.retain(|c| !(c.host == host && c.account == account)))
            .await
    }

    /// `credentials.list {host}`: accounts stored for exactly this host.
    pub(crate) fn credentials_for(&self, params: Value) -> Result<Value, InboundError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct P {
            host: String,
        }
        let P { host } = parse(params)?;
        let host = crate::denied_sites::normalize(&host).ok_or_else(invalid_params)?;
        let accounts: Vec<String> = self
            .credentials()
            .unwrap_or_default()
            .into_iter()
            .filter(|c| c.host == host)
            .map(|c| c.account)
            .collect();
        Ok(json!({ "accounts": accounts }))
    }

    /// Touch ID text and digest of `screen.fill_credential` (`{snapshotId, account}`): the
    /// host is the snapshot page's own. Blocks the thread.
    pub fn describe_credential(&self, params: Value) -> Result<Described, InboundError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct P {
            snapshot_id: String,
            account: String,
        }
        let P {
            snapshot_id,
            account,
        } = parse(params)?;
        let host = {
            let slot = lock(&self.shared.slot);
            let active = slot
                .as_ref()
                .ok_or_else(|| stale("session d'écran terminée ou inconnue"))?;
            page_host(active.snapshot(&snapshot_id)?.url.as_deref())
                .ok_or_else(|| refused("credentialHost", "page sans adresse https"))?
        };
        if !self.known(&host, &account) {
            return Err(refused(
                "unknownCredential",
                "identifiant inconnu pour ce site",
            ));
        }
        Ok(Described {
            text: protected::fit(
                "Ifa veut saisir votre mot de passe de « {} » sur {}",
                &[account.clone(), host.clone()],
            ),
            digest: fill_digest(&host, &account, &snapshot_id),
        })
    }

    /// `screen.fill_credential`: types the account (if `usernameElement`) then the password
    /// of the credential stored for the exact host of the snapshot page, after Touch ID.
    pub(crate) async fn fill_credential(
        &self,
        params: Value,
        approvals: &Approvals,
    ) -> Result<Value, InboundError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct P {
            session_id: String,
            snapshot_id: String,
            username_element: Option<u32>,
            password_element: u32,
            account: String,
            approval: Option<String>,
        }
        let P {
            session_id,
            snapshot_id,
            username_element,
            password_element,
            account,
            approval,
        } = parse(params)?;
        // 1. Host of the page itself, a real password field, a plain username field.
        let (host, password_frame) = {
            let snapshot_id = snapshot_id.clone();
            self.on_session(session_id.clone(), move |active| {
                let meta = active.snapshot(&snapshot_id)?;
                let host = page_host(meta.url.as_deref())
                    .ok_or_else(|| refused("credentialHost", "page sans adresse https"))?;
                let field = |id: u32| meta.nodes.get(id as usize);
                let password = field(password_element)
                    .filter(|n| n.secure)
                    .ok_or_else(|| {
                        screen_error(ScreenError::InvalidInput(
                            "l'élément n'est pas un champ de mot de passe".into(),
                        ))
                    })?;
                if username_element.is_some_and(|u| field(u).is_none_or(|n| n.secure)) {
                    return Err(invalid_params());
                }
                Ok((host, password.frame))
            })
            .await?
        };
        if !self.known(&host, &account) {
            return Err(refused(
                "unknownCredential",
                "identifiant inconnu pour ce site",
            ));
        }
        // 2. Touch ID for exactly this host, account and snapshot.
        let digest = fill_digest(&host, &account, &snapshot_id);
        if !approval.is_some_and(|t| approvals.consume(&t, digest, Accept::BiometricOnly)) {
            return Err(InboundError::new(APPROVAL_REQUIRED, "approbation requise"));
        }
        // 3. The password, from the vault only.
        let vault = self.vault.clone().ok_or_else(InboundError::internal)?;
        let entry = credential_entry(&host, &account).ok_or_else(invalid_params)?;
        let password = tokio::task::spawn_blocking(move || vault.get(&entry))
            .await
            .map_err(|_| InboundError::internal())?
            .map_err(|_| InboundError::internal())?
            .ok_or_else(|| refused("unknownCredential", "mot de passe absent du coffre"))?;
        let password = match String::from_utf8(password) {
            Ok(p) => Zeroizing::new(p),
            Err(e) => {
                e.into_bytes().zeroize();
                return Err(InboundError::internal());
            }
        };
        // 4. Typed by the core: the account as plain input, then the password into the same
        //    password field read again.
        self.on_session(session_id, move |active| {
            let mut inner = active.snapshot(&snapshot_id)?.inner;
            let mut password_id = password_element;
            active.snapshot = None;
            if let Some(u) = username_element {
                let typing = ScreenAction::Type {
                    text: account,
                    target: Some(Target::Element { id: u }),
                };
                active
                    .session
                    .act(inner, &typing, ActionRisk::Input)
                    .map_err(screen_error)?;
                let obs = active
                    .session
                    .observe(ObserveRequest {
                        image: false,
                        ..ObserveRequest::default()
                    })
                    .map_err(screen_error)?;
                if page_host(obs.url.as_deref()).as_deref() != Some(host.as_str()) {
                    return Err(refused("credentialHost", "la page a changé"));
                }
                let same = |n: &&AxNode| {
                    n.secure
                        && (n.frame.x - password_frame.x).abs() <= 2.0
                        && (n.frame.y - password_frame.y).abs() <= 2.0
                        && (n.frame.w - password_frame.w).abs() <= 2.0
                        && (n.frame.h - password_frame.h).abs() <= 2.0
                };
                password_id = obs
                    .ax
                    .as_ref()
                    .and_then(|a| a.nodes.iter().find(same))
                    .map(|n| n.id)
                    .ok_or_else(|| stale("champ de mot de passe introuvable"))?;
                inner = obs.snapshot_id;
            }
            let outcome = active
                .session
                .type_secret(inner, password_id, password)
                .map_err(screen_error)?;
            Ok(json!({ "changed": outcome.change.changed }))
        })
        .await
    }

    /// `screen.fill_from_user`: asks the owner in the bubble (`ui` gets the `fill_request`
    /// event) and types the answer straight into the element; the brain only learns whether
    /// it was filled. Refusal, an empty or multi-line answer, or 120 s → `false`.
    pub(crate) async fn fill_from_user(
        &self,
        params: Value,
        ui: impl FnOnce(Value),
    ) -> Result<Value, InboundError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct P {
            session_id: String,
            snapshot_id: String,
            element: u32,
            prompt: String,
            // Accepted by the protocol; the answer is typed as plain input (never riskier).
            #[allow(dead_code)]
            approval: Option<String>,
        }
        let P {
            session_id,
            snapshot_id,
            element,
            prompt,
            ..
        } = parse(params)?;
        if !(1..=PROMPT_MAX_CHARS).contains(&prompt.chars().count()) {
            return Err(invalid_params());
        }
        let secure = {
            let snapshot_id = snapshot_id.clone();
            self.on_session(session_id.clone(), move |active| {
                let meta = active.snapshot(&snapshot_id)?;
                meta.nodes
                    .get(element as usize)
                    .map(|n| n.secure)
                    .ok_or_else(|| screen_error(ScreenError::UnknownElement(element)))
            })
            .await?
        };
        let request_id = random_id();
        let (tx, rx) = tokio::sync::oneshot::channel();
        lock(&self.fills).insert(request_id.clone(), tx);
        ui(json!({
            "kind": "fill_request",
            "requestId": request_id,
            "prompt": protected::display_text(&prompt, PROMPT_MAX_CHARS),
            "secure": secure,
        }));
        let answer = tokio::time::timeout(FILL_WAIT, rx).await;
        lock(&self.fills).remove(&request_id);
        let Ok(Ok(Some(value))) = answer else {
            return Ok(json!({ "filled": false }));
        };
        if value.is_empty() || value.chars().any(char::is_control) {
            return Ok(json!({ "filled": false }));
        }
        self.on_session(session_id, move |active| {
            let inner = active.snapshot(&snapshot_id)?.inner;
            active.snapshot = None;
            if secure {
                active
                    .session
                    .type_secret(inner, element, value)
                    .map_err(screen_error)?;
            } else {
                let mut typing = ScreenAction::Type {
                    text: value.to_string(),
                    target: Some(Target::Element { id: element }),
                };
                let done = active.session.act(inner, &typing, ActionRisk::Input);
                if let ScreenAction::Type { text, .. } = &mut typing {
                    text.zeroize();
                }
                done.map_err(screen_error)?;
            }
            Ok(json!({ "filled": true }))
        })
        .await
    }

    /// The owner's answer in the bubble (`None`: refused). False if nothing waits for it.
    pub fn answer_fill(&self, request_id: &str, value: Option<Zeroizing<String>>) -> bool {
        lock(&self.fills)
            .remove(request_id)
            .is_some_and(|tx| tx.send(value).is_ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accounts_are_trimmed_and_clean() {
        assert_eq!(normalize_account(" moi@ex.com "), Some("moi@ex.com".into()));
        for bad in ["", "  ", "a\nb", "a\u{202E}b", &"a".repeat(255)] {
            assert_eq!(normalize_account(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn index_roundtrip_and_invalid_is_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE_NAME);
        assert_eq!(load(&file), Credentials::Loaded(vec![]));
        let list = vec![Credential {
            host: "login.example.com".into(),
            account: "moi".into(),
        }];
        save(&file, &list).unwrap();
        assert_eq!(load(&file), Credentials::Loaded(list));
        std::fs::write(&file, r#"[{"host":"Bad Host","account":"x"}]"#).unwrap();
        assert_eq!(load(&file), Credentials::Unavailable);
    }
}
