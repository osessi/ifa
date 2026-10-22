//! Index of the owner's site credentials, held by the core in its own file: host and account
//! only. Passwords live in the vault (`ifa_vault::credential_entry`), are typed by the core
//! into a real password field, and never reach the brain, the logs or the interface.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ifa_screen::{ActionRisk, AxNode, ObserveRequest, ScreenAction, ScreenError, Target, WebUrl};
use ifa_vault::{credential_entry, Vault};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use zeroize::{Zeroize, Zeroizing};

use crate::approvals::{action_digest, Accept, Approvals};
use crate::brain::InboundError;
use crate::core_api::{invalid_params, parse, APPROVAL_REQUIRED};
use crate::protected::{self, Described};
use crate::screen_api::{
    lock, random_id, screen_error, stale, ScreenApi, SnapshotMeta, SCREEN_PRIVACY,
};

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
    // Owner only from creation: the file lists the owner's accounts.
    let _ = std::fs::remove_file(&tmp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    std::io::Write::write_all(&mut options.open(&tmp)?, text.as_bytes())?;
    std::fs::rename(&tmp, path)
}

/// Exact host of an `https` address on the default port, lower case (IDN in ASCII form).
pub(crate) fn https_host(url: &str) -> Option<String> {
    let url = url::Url::parse(url).ok()?;
    (url.scheme() == "https" && url.port().is_none())
        .then(|| url.host_str().map(str::to_string))
        .flatten()
}

/// Host a credential may be typed on: the page address of the window, only when it has a
/// single readable web area.
pub(crate) fn page_host(web_url: &WebUrl) -> Option<String> {
    match web_url {
        WebUrl::Url(u) => https_host(u),
        _ => None,
    }
}

/// Host of the web area a node is in (`None`: outside one, or unbound).
fn node_host(n: &AxNode) -> Option<String> {
    n.in_web_area
        .then(|| n.web_area_url.as_deref().and_then(https_host))
        .flatten()
}

fn refused(reason: &str, message: &str) -> InboundError {
    InboundError {
        code: SCREEN_PRIVACY,
        message: message.into(),
        data: Some(json!({ "reason": reason })),
    }
}

/// Digest of typing `account`'s credential on `host` into the password field `element`
/// (id and frame) of this snapshot.
fn fill_digest(
    host: &str,
    account: &str,
    snapshot_id: &str,
    element: u32,
    frame: ifa_screen::Rect,
) -> crate::approvals::ActionDigest {
    action_digest(
        "screen.fill_credential",
        &json!({ "host": host, "account": account, "snapshotId": snapshot_id,
                 "passwordElement": element, "frame": frame }),
    )
}

/// The password field `element` of the snapshot, on the page's own host; and that host.
fn password_target(
    meta: &SnapshotMeta,
    element: u32,
) -> Result<(String, ifa_screen::Rect), InboundError> {
    let host = page_host(&meta.web_url)
        .ok_or_else(|| refused("credentialHost", "page sans adresse https unique"))?;
    let node = meta
        .nodes
        .get(element as usize)
        .filter(|n| n.secure)
        .ok_or_else(|| {
            screen_error(ScreenError::InvalidInput(
                "l'élément n'est pas un champ de mot de passe".into(),
            ))
        })?;
    if node_host(node).as_deref() != Some(host.as_str()) {
        return Err(refused("credentialHost", "champ hors de la page du site"));
    }
    Ok((host, node.frame))
}

/// How long the bubble waits for the owner's code.
const FILL_WAIT: Duration = Duration::from_secs(120);
const PROMPT_MAX_CHARS: usize = 120;
/// Longest code accepted for a plain (visible) field.
const CODE_MAX_CHARS: usize = 12;

/// An answer typed into a plain field must look like a code.
fn is_code(s: &str) -> bool {
    (1..=CODE_MAX_CHARS).contains(&s.chars().count())
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == ' ' || c == '-')
}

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
    /// entry (no password). If the index cannot be saved, the vault is put back as it was.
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
        let previous = {
            let (vault, entry) = (vault.clone(), entry.clone());
            tokio::task::spawn_blocking(move || {
                let previous = vault.get(&entry)?.map(Zeroizing::new);
                vault.set(&entry, password.as_bytes())?;
                Ok::<_, ifa_vault::VaultError>(previous)
            })
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?
        };
        let c = Credential { host, account };
        let added = c.clone();
        let saved = self
            .save_index(move |list| {
                if !list.contains(&added) {
                    list.push(added);
                }
            })
            .await;
        if let Err(e) = saved {
            let restored = tokio::task::spawn_blocking(move || match previous {
                Some(old) => vault.set(&entry, &old),
                None => vault.delete(&entry),
            })
            .await;
            if !matches!(restored, Ok(Ok(()))) {
                log::error!("credential vault entry not restored after a failed save");
            }
            return Err(e);
        }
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

    /// `credentials.list {sessionId, snapshotId}`: accounts stored for exactly the host of the
    /// snapshot page (none when it has no single https address).
    pub(crate) async fn credentials_for(&self, params: Value) -> Result<Value, InboundError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct P {
            session_id: String,
            snapshot_id: String,
        }
        let P {
            session_id,
            snapshot_id,
        } = parse(params)?;
        let host = self
            .on_session(session_id, move |active| {
                Ok(page_host(&active.snapshot(&snapshot_id)?.web_url))
            })
            .await?;
        let accounts: Vec<String> = match host {
            Some(host) => self
                .credentials()
                .unwrap_or_default()
                .into_iter()
                .filter(|c| c.host == host)
                .map(|c| c.account)
                .collect(),
            None => Vec::new(),
        };
        Ok(json!({ "accounts": accounts }))
    }

    /// Touch ID text and digest of `screen.fill_credential`
    /// (`{snapshotId, account, passwordElement}`): the host is the snapshot page's own.
    /// Blocks the thread.
    pub fn describe_credential(&self, params: Value) -> Result<Described, InboundError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct P {
            snapshot_id: String,
            account: String,
            password_element: u32,
        }
        let P {
            snapshot_id,
            account,
            password_element,
        } = parse(params)?;
        let (host, frame) = {
            let slot = lock(&self.shared.slot);
            let active = slot
                .as_ref()
                .ok_or_else(|| stale("session d'écran terminée ou inconnue"))?;
            password_target(active.snapshot(&snapshot_id)?, password_element)?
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
            digest: fill_digest(&host, &account, &snapshot_id, password_element, frame),
        })
    }

    /// `screen.fill_credential`: types the account (if `usernameElement`) then the password
    /// of the credential stored for the exact host of the snapshot page, after Touch ID; both
    /// fields must lie in a web area of that same host.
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
        // 1. Page host, a real password field and a plain username field, both on it.
        let (host, password_frame) = {
            let snapshot_id = snapshot_id.clone();
            self.on_session(session_id.clone(), move |active| {
                let meta = active.snapshot(&snapshot_id)?;
                let (host, frame) = password_target(meta, password_element)?;
                if let Some(u) = username_element {
                    let field = meta.nodes.get(u as usize).ok_or_else(invalid_params)?;
                    if field.secure {
                        return Err(invalid_params());
                    }
                    if node_host(field).as_deref() != Some(host.as_str()) {
                        return Err(refused("credentialHost", "champ hors de la page du site"));
                    }
                }
                Ok((host, frame))
            })
            .await?
        };
        if !self.known(&host, &account) {
            return Err(refused(
                "unknownCredential",
                "identifiant inconnu pour ce site",
            ));
        }
        // 2. Touch ID for exactly this host, account, snapshot and password field.
        let digest = fill_digest(
            &host,
            &account,
            &snapshot_id,
            password_element,
            password_frame,
        );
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
        //    password field read again, each chunk checked to be on `host`.
        self.on_session_input(session_id, move |active| {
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
                if page_host(&obs.web_url).as_deref() != Some(host.as_str()) {
                    return Err(refused("credentialHost", "la page a changé"));
                }
                let same = |n: &&AxNode| {
                    n.secure
                        && node_host(n).as_deref() == Some(host.as_str())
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
                .type_secret_for_host(inner, password_id, password, &host)
                .map_err(screen_error)?;
            Ok(json!({ "changed": outcome.change.changed }))
        })
        .await
    }

    /// `screen.fill_from_user`: asks the owner in the bubble (`ui` gets `fill_request`, then
    /// `fill_closed`, both with the session's turn) and types the answer straight into the
    /// element; the brain only learns whether it was filled. One request per session at a time;
    /// refusal, a malformed answer, the end of the session or 120 s → `false`. Refused unless
    /// the session's turn is `running_turn` (the bubble shows only that turn's events).
    pub(crate) async fn fill_from_user(
        &self,
        params: Value,
        running_turn: Option<String>,
        ui: impl Fn(Value),
    ) -> Result<Value, InboundError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct P {
            session_id: String,
            snapshot_id: String,
            element: u32,
            prompt: String,
        }
        let P {
            session_id,
            snapshot_id,
            element,
            prompt,
        } = parse(params)?;
        if !(1..=PROMPT_MAX_CHARS).contains(&prompt.chars().count()) {
            return Err(invalid_params());
        }
        let turn = self
            .session_turn(&session_id)
            .filter(|t| running_turn.as_deref() == Some(t.as_str()))
            .ok_or_else(|| stale("tour de l'agent inconnu ou terminé"))?;
        let (secure, host, app) = {
            let snapshot_id = snapshot_id.clone();
            self.on_session(session_id.clone(), move |active| {
                let meta = active.snapshot(&snapshot_id)?;
                let node = meta
                    .nodes
                    .get(element as usize)
                    .ok_or_else(|| screen_error(ScreenError::UnknownElement(element)))?;
                Ok((node.secure, node_host(node), meta.app.name.clone()))
            })
            .await?
        };
        let request_id = random_id();
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        {
            let mut fills = lock(&self.fills);
            if fills.values().any(|(s, _)| *s == session_id) {
                return Err(InboundError::new(
                    invalid_params().code,
                    "une demande est déjà ouverte",
                ));
            }
            fills.insert(request_id.clone(), (session_id.clone(), tx));
        }
        ui(json!({
            "kind": "fill_request",
            "turnId": turn,
            "requestId": request_id,
            "prompt": protected::display_text(&prompt, PROMPT_MAX_CHARS),
            "app": protected::display_text(&app, 80),
            "host": host,
            "visible": !secure,
        }));
        // The answer, unless the session stops (Stop, end, cancel) or time runs out.
        let deadline = tokio::time::Instant::now() + FILL_WAIT;
        let answer = loop {
            if !self.is_live(&session_id) || tokio::time::Instant::now() >= deadline {
                break None;
            }
            match tokio::time::timeout(Duration::from_millis(100), &mut rx).await {
                Ok(Ok(answer)) => break answer,
                Ok(Err(_)) => break None,
                Err(_) => {}
            }
        };
        lock(&self.fills).remove(&request_id);
        ui(json!({ "kind": "fill_closed", "turnId": turn, "requestId": request_id }));
        let Some(value) = answer else {
            return Ok(json!({ "filled": false }));
        };
        let clean = !value.is_empty()
            && !value.chars().any(char::is_control)
            && protected::display_text(&value, usize::MAX) == *value;
        if !clean || (!secure && !is_code(&value)) {
            return Ok(json!({ "filled": false }));
        }
        self.on_session_input(session_id, move |active| {
            let inner = active.snapshot(&snapshot_id)?.inner;
            active.snapshot = None;
            let done = match (secure, host) {
                (true, Some(host)) => active
                    .session
                    .type_secret_for_host(inner, element, value, &host),
                (true, None) => active.session.type_secret(inner, element, value),
                (false, _) => active.session.type_private(inner, element, value),
            };
            done.map_err(screen_error)?;
            Ok(json!({ "filled": true }))
        })
        .await
    }

    /// The owner's answer in the bubble (`None`: refused). False if nothing waits for it.
    /// A value is refused while the core posts synthetic input and just after
    /// ([`ScreenApi::input_quiet`]): the request stays open. A refusal always goes through.
    pub fn answer_fill(
        &self,
        request_id: &str,
        value: Option<Zeroizing<String>>,
    ) -> Result<bool, String> {
        self.answer_fill_at(request_id, value, std::time::Instant::now())
    }

    pub(crate) fn answer_fill_at(
        &self,
        request_id: &str,
        value: Option<Zeroizing<String>>,
        now: std::time::Instant,
    ) -> Result<bool, String> {
        if value.is_some() && !self.input_quiet(now) {
            return Err(crate::screen_api::SYNTHETIC_INPUT_ERROR.into());
        }
        Ok(lock(&self.fills)
            .remove(request_id)
            .is_some_and(|(_, tx)| tx.send(value).is_ok()))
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
