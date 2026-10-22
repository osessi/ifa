//! Standing send grants for automations (step 5 Task 13), held by the core only.
//!
//! An automation that sends (« chaque matin, envoie « Bonjour » à Maman sur WhatsApp ») is
//! approved once, at creation, on a core-written card and with Touch ID, for one app (its keys:
//! bundle ids or https hosts), one recipient (an exact email address or chat name) and one exact
//! text. The vault keeps only digests of the recipient and the text; the index file keeps ids,
//! the app name and the creation time. At each run, `grants.standing` matches what the core
//! itself reads on screen (app, recipient, live field value, its own typed log) and mints a
//! single-use `Kind::Grant` token for that one action; anything else goes back to the owner.
//! Payments, deletions, credentials, posts and account pages are never covered.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use ifa_platform::{BiometricUnlock, SystemControl};
use ifa_screen::{ActionRisk, AppInfo, ScreenAction, WebUrl};
use ifa_vault::{send_grant_entry, Vault};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::approvals::{action_digest, Approvals, Kind, APPROVAL_TTL};
use crate::brain::InboundError;
use crate::core_api::{invalid_params, parse};
use crate::denied_apps::DeniedApps;
use crate::protected::{self, CONFIRM_WINDOW, MIN_APPROVE_DELAY};
use crate::screen_api::{act_digest, lock, random_id, same_frame, ScreenApi};

/// File name in the application data folder.
pub const FILE_NAME: &str = "send_grants.json";
/// Grants kept at most.
pub const MAX_GRANTS: usize = 50;
/// Shortest gap between two runs a grant may cover (15 min).
pub const MIN_GAP_MS: u64 = 900_000;
/// A run may come this much earlier than `minGapMs` after the last use (scheduler drift).
const GAP_SLACK_MS: u64 = 300_000;
/// Longest text a grant covers: the card shows it whole.
const TEXT_SHOWN_MAX_CHARS: usize = 300;
const TEXT_MAX_CHARS: usize = 1000;
const NAME_MAX_CHARS: usize = 80;
const KEYS_MAX: usize = 4;
/// JSON-RPC: the core refused to create the grant (`data.reason: 'refused'`).
pub const GRANT_REFUSED: i64 = -32040;
/// Ifa's own bundle id.
const IFA_BUNDLE: &str = "app.ifa.desktop";
/// Reasons whose action sends what was typed and that a grant may cover.
const GRANT_REASONS: [&str; 2] = ["send", "enter_in_field"];

/// One line of the index: no recipient, no text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GrantIndexEntry {
    pub automation_id: String,
    pub grant_id: String,
    pub app_name: String,
    pub created_at: u64,
}

/// State of the index: only `Loaded` creates or uses grants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Grants {
    NotLoaded,
    Unavailable,
    Loaded(Vec<GrantIndexEntry>),
}

/// What the vault keeps of a grant: digests only.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoredGrant {
    v: u8,
    grant_id: String,
    automation_id: String,
    keys: Vec<String>,
    recipient_digest: String,
    text_digest: String,
    min_gap_ms: u64,
    created_at: u64,
    last_used_at: Option<u64>,
}

/// `automation` of `screen.session.start`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct AutomationRun {
    automation_id: String,
    run_id: String,
}

/// The grant a screen session runs under: started for that automation's run.
#[derive(Debug, Clone)]
pub(crate) struct SessionGrant {
    pub(crate) grant_id: String,
    pub(crate) run_id: String,
    pub(crate) keys: Vec<String>,
}

/// A grant card waiting for the owner's click: when it was shown, and where the answer goes.
pub(crate) type PendingGrant = (Instant, tokio::sync::oneshot::Sender<bool>);

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn refused(message: &str) -> InboundError {
    InboundError {
        code: GRANT_REFUSED,
        message: message.into(),
        data: Some(json!({ "reason": "refused" })),
    }
}

fn valid_id(id: &str) -> bool {
    send_grant_entry(id).is_some()
}

fn run_id_ok(id: &str) -> bool {
    (1..=128).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_graphic())
}

/// `entry` is `family` or one of its helpers and variants (`family.…`).
fn in_family(key: &str, family: &str) -> bool {
    key == family || key.strip_prefix(family).is_some_and(|r| r.starts_with('.'))
}

/// A bundle id or host name, lower case: `[a-z0-9.-]`, dotted, 1..=253 bytes.
fn key_ok(k: &str) -> bool {
    crate::denied_sites::is_host(k) && k.contains('.')
}

/// The front app is covered by `keys`: its bundle id, or the https host of its single page,
/// exactly (no subdomain: a key never covers more than the host the owner saw on the card).
pub(crate) fn key_matches(keys: &[String], app: &AppInfo, web_url: &WebUrl) -> bool {
    let bundle = app.bundle_id.as_deref().map(str::to_lowercase);
    if bundle.is_some_and(|b| keys.contains(&b)) {
        return true;
    }
    crate::credentials::page_host(web_url).is_some_and(|h| keys.contains(&h))
}

/// In a granted session, an act on the browser itself rather than its page: ⌘L, ⌘T, ⌘N (or an
/// unreadable shortcut), a click or drag on an element outside the page (address bar, toolbar),
/// and keys or typing whose focus is not on a page of the grant's hosts (`focus_host`, read live;
/// `None`: outside any page or unknown). The session then ends: the model never navigates off
/// the grant's host. It applies in a known browser, and in any app the grant matched by its page
/// host (an unknown browser), never in an app the grant names by bundle id.
pub(crate) fn browser_chrome_act(
    keys: &[String],
    app: &AppInfo,
    action: &ScreenAction,
    target: Option<&ifa_screen::AxNode>,
    focus_host: Option<&str>,
) -> bool {
    let bundle = app.bundle_id.as_deref().map(str::to_lowercase);
    let browser = bundle.as_deref().is_some_and(|b| {
        ifa_screen::KNOWN_BROWSER_BUNDLES
            .iter()
            .any(|k| in_family(b, k))
    });
    let by_host = !bundle.is_some_and(|b| keys.contains(&b));
    if !(browser || by_host) {
        return false;
    }
    let off_page = |n: Option<&ifa_screen::AxNode>| n.is_none_or(|n| !n.in_web_area);
    let focus_off = !focus_host.is_some_and(|h| keys.iter().any(|k| k == h));
    match action {
        ScreenAction::Key { keys } => {
            let navigates = ifa_screen::parse_shortcut(keys).map_or(true, |s| {
                s.mods.cmd
                    && matches!(s.key, ifa_screen::KeyName::Char(c)
                        if matches!(c.to_ascii_lowercase(), 'l' | 't' | 'n'))
            });
            navigates || focus_off
        }
        // Typing into an element clicks it first.
        ScreenAction::Type {
            target: Some(_), ..
        } => off_page(target),
        ScreenAction::Type { .. } => focus_off,
        ScreenAction::Click { .. } | ScreenAction::Drag { .. } => off_page(target),
        _ => false,
    }
}

/// What the card shows of `keys` (sorted), every one of them: each installed app as « name
/// (bundle id) », any other key verbatim. Also the grant's stored label.
fn shown_keys(keys: &[String], names: &[Option<String>]) -> String {
    keys.iter()
        .zip(names)
        .map(|(k, n)| match n {
            Some(n) => format!("{n} ({k})"),
            None => k.clone(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// One key, or keys of one app of the core's catalog (its bundles and hosts): never an app
/// and an unrelated site, nor two apps.
fn one_app(keys: &[String]) -> bool {
    keys.len() == 1
        || crate::screen_api::core_sensitive_defaults()
            .iter()
            .any(|r| {
                keys.iter().all(|k| {
                    r.bundles
                        .iter()
                        .chain(&r.hosts)
                        .any(|x| x.eq_ignore_ascii_case(k))
                })
            })
}

fn digest_hex(kind: &str, automation: &str, keys: &[String], value: &str) -> String {
    hex::encode(action_digest(
        kind,
        &json!({ "v": 1, "automation": automation, "keys": keys, "value": value }),
    ))
}

/// Missing file: empty index. Unreadable or invalid: `Unavailable`.
pub fn load(path: &Path) -> Grants {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Grants::Loaded(Vec::new()),
        Err(e) => {
            log::error!("send grants index unreadable: {e}");
            return Grants::Unavailable;
        }
    };
    match serde_json::from_str::<Vec<GrantIndexEntry>>(&text) {
        Ok(list) if list.len() <= MAX_GRANTS && list.iter().all(|g| valid_id(&g.automation_id)) => {
            Grants::Loaded(list)
        }
        _ => {
            log::error!("send grants index invalid");
            Grants::Unavailable
        }
    }
}

/// Atomic write, owner only (sibling temporary file, then rename).
pub fn save(path: &Path, list: &[GrantIndexEntry]) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    let text = serde_json::to_string(list).map_err(std::io::Error::other)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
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

/// Why a standing check did not approve.
type Refusal = &'static str;

impl ScreenApi {
    /// Index file of the grants, read now. Before this call, or if it is unreadable, no grant
    /// is created or used.
    pub fn with_grants_file(mut self, path: PathBuf) -> Self {
        *self.grants.get_mut().unwrap_or_else(|e| e.into_inner()) = load(&path);
        self.grants_file = Some(path);
        self
    }

    /// Stored grants (no recipient, no text), if the index is loaded.
    pub fn send_grants(&self) -> Option<Vec<GrantIndexEntry>> {
        match &*self.grants.read().unwrap_or_else(|e| e.into_inner()) {
            Grants::Loaded(list) => Some(list.clone()),
            _ => None,
        }
    }

    fn grant_vault(&self) -> Result<Arc<dyn Vault>, InboundError> {
        self.vault.clone().ok_or_else(InboundError::internal)
    }

    /// The vault entry of `automation_id`, if the index lists it.
    async fn read_grant(&self, automation_id: &str) -> Result<Option<StoredGrant>, InboundError> {
        let listed = self
            .send_grants()
            .is_some_and(|l| l.iter().any(|g| g.automation_id == automation_id));
        let Some(entry) = send_grant_entry(automation_id).filter(|_| listed) else {
            return Ok(None);
        };
        let vault = self.grant_vault()?;
        let bytes = tokio::task::spawn_blocking(move || vault.get(&entry))
            .await
            .map_err(|_| InboundError::internal())?
            .map_err(|_| InboundError::internal())?;
        Ok(bytes
            .and_then(|b| serde_json::from_slice::<StoredGrant>(&b).ok())
            .filter(|g| g.v == 1 && g.automation_id == automation_id))
    }

    async fn write_grant(&self, g: &StoredGrant) -> Result<(), InboundError> {
        let entry = send_grant_entry(&g.automation_id).ok_or_else(invalid_params)?;
        let bytes = serde_json::to_vec(g).map_err(|_| InboundError::internal())?;
        let vault = self.grant_vault()?;
        tokio::task::spawn_blocking(move || vault.set(&entry, &bytes))
            .await
            .map_err(|_| InboundError::internal())?
            .map_err(|_| InboundError::internal())
    }

    /// Writes the index after `change`, under the caller's `grants_lock`.
    async fn save_grants(
        &self,
        change: impl FnOnce(&mut Vec<GrantIndexEntry>),
    ) -> Result<(), InboundError> {
        let path = self
            .grants_file
            .clone()
            .ok_or_else(InboundError::internal)?;
        let mut list = self
            .send_grants()
            .ok_or_else(|| refused("liste des envois automatiques indisponible"))?;
        change(&mut list);
        let to_write = list.clone();
        tokio::task::spawn_blocking(move || save(&path, &to_write))
            .await
            .map_err(|_| InboundError::internal())?
            .map_err(|e| {
                log::error!("send grants index not saved: {e}");
                InboundError::internal()
            })?;
        *self.grants.write().unwrap_or_else(|e| e.into_inner()) = Grants::Loaded(list);
        Ok(())
    }

    /// The grant of an automation's run, for `screen.session.start`.
    pub(crate) async fn session_grant(
        &self,
        run: AutomationRun,
    ) -> Result<Option<SessionGrant>, InboundError> {
        if !valid_id(&run.automation_id) || !run_id_ok(&run.run_id) {
            return Err(invalid_params());
        }
        Ok(self
            .read_grant(&run.automation_id)
            .await?
            .map(|g| SessionGrant {
                grant_id: g.grant_id,
                run_id: run.run_id,
                keys: g.keys,
            }))
    }

    /// `grants.create`: checks the request, shows the core's card in the bubble (`ui` gets
    /// `grant_request` then `grant_closed`), and on the owner's click asks Touch ID with a
    /// core-written reason. Only then is the grant stored. `turn`: the agent's running turn.
    pub(crate) async fn grant_create(
        &self,
        params: Value,
        system: Arc<dyn SystemControl>,
        biometric: Arc<dyn BiometricUnlock>,
        denied_apps: DeniedApps,
        turn: Option<String>,
        ui: impl Fn(Value),
    ) -> Result<Value, InboundError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct App {
            name: String,
            keys: Vec<String>,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct P {
            automation_id: String,
            app: App,
            recipient: String,
            text: String,
            min_gap_ms: u64,
        }
        let P {
            automation_id,
            app,
            recipient,
            text,
            min_gap_ms,
        } = parse(params)?;
        let name_ok = (1..=NAME_MAX_CHARS).contains(&app.name.chars().count())
            && protected::display_text(&app.name, NAME_MAX_CHARS) == app.name;
        let mut keys: Vec<String> = app.keys.iter().map(|k| k.to_lowercase()).collect();
        keys.sort();
        keys.dedup();
        let recipient_key = ifa_screen::recipient_key(&recipient);
        let text_chars = text.chars().count();
        if !valid_id(&automation_id)
            || !name_ok
            || !(1..=KEYS_MAX).contains(&app.keys.len())
            || !keys.iter().all(|k| key_ok(k))
            || !(1..=NAME_MAX_CHARS).contains(&recipient.chars().count())
            || recipient_key.is_none()
            || !(1..=TEXT_MAX_CHARS).contains(&text_chars)
            || ifa_screen::grant_text(&text).is_empty()
            || min_gap_ms < MIN_GAP_MS
        {
            return Err(invalid_params());
        }
        // The card shows the text whole, as it is typed: nothing hidden, no line break (Enter).
        if text_chars > TEXT_SHOWN_MAX_CHARS
            || protected::display_text(&text, usize::MAX) != text
            || protected::display_text(&recipient, usize::MAX) != recipient
        {
            return Err(refused("texte non affichable en entier"));
        }
        if ifa_screen::looks_like_code(&text) {
            return Err(refused("un code ne s'envoie jamais automatiquement"));
        }
        let DeniedApps::Loaded(denied) = &denied_apps else {
            return Err(refused("liste des applications interdites indisponible"));
        };
        let Some(sites) = self.denied_sites() else {
            return Err(refused("liste des sites interdits indisponible"));
        };
        let covered_elsewhere = |k: &String| {
            denied.contains(k)
                || sites.iter().any(|s| ifa_screen::host_matches(k, s))
                || in_family(k, IFA_BUNDLE)
                || ifa_screen::ALWAYS_DENIED_BUNDLES
                    .iter()
                    .any(|b| in_family(k, b))
                // A browser key would cover every site.
                || ifa_screen::KNOWN_BROWSER_BUNDLES
                    .iter()
                    .any(|b| in_family(k, b))
                || ifa_screen::is_account_host(k)
        };
        if keys.iter().any(covered_elsewhere) {
            return Err(refused("application ou site non autorisé"));
        }
        if !one_app(&keys) {
            return Err(refused("plusieurs applications pour un envoi automatique"));
        }
        match self.send_grants() {
            None => return Err(refused("liste des envois automatiques indisponible")),
            Some(l) if l.len() >= MAX_GRANTS => return Err(refused("trop d'envois automatiques")),
            Some(l) if l.iter().any(|g| g.automation_id == automation_id) => {
                return Err(refused("envoi automatique déjà autorisé"))
            }
            Some(_) => {}
        }
        let turn = turn.ok_or_else(|| refused("aucune demande en cours"))?;
        // The card is written from the keys the grant binds, never from the brain's app name.
        let names = {
            let keys = keys.clone();
            tokio::task::spawn_blocking(move || {
                keys.iter()
                    .map(|k| {
                        system
                            .app_display_name(k)
                            .ok()
                            .map(|n| protected::display_text(&n, NAME_MAX_CHARS))
                            .filter(|n| !n.trim().is_empty())
                    })
                    .collect::<Vec<_>>()
            })
            .await
            .map_err(|_| InboundError::internal())?
        };
        let shown_app = shown_keys(&keys, &names);
        // The brain's name must be the installed app's (hosts alone: nothing to check it with).
        if names
            .iter()
            .flatten()
            .any(|n| n.to_lowercase() != app.name.to_lowercase())
        {
            return Err(refused(
                "nom d'application différent de l'application autorisée",
            ));
        }
        let shown_to = protected::display_text(&recipient, NAME_MAX_CHARS);
        let reason = protected::fit(
            "autoriser l'envoi automatique de « {} » à {} dans {}",
            &[text.clone(), shown_to.clone(), shown_app.clone()],
        );
        // Touch ID names every key too.
        if !reason.ends_with(&shown_app) {
            return Err(refused("texte non affichable en entier"));
        }
        let card = format!(
            "Envoyer automatiquement « {text} » à {shown_to} dans {shown_app}, à chaque exécution \
             de cette automatisation. Le destinataire est reconnu à son nom affiché ou à son \
             adresse. Les autres envois resteront à confirmer."
        );
        let request_id = random_id();
        let (tx, rx) = tokio::sync::oneshot::channel();
        lock(&self.grant_requests).insert(request_id.clone(), (Instant::now(), tx));
        ui(
            json!({ "kind": "grant_request", "turnId": turn, "requestId": request_id, "text": card }),
        );
        let clicked = matches!(tokio::time::timeout(CONFIRM_WINDOW, rx).await, Ok(Ok(true)));
        lock(&self.grant_requests).remove(&request_id);
        ui(json!({ "kind": "grant_closed", "turnId": turn, "requestId": request_id }));
        if !clicked {
            return Err(refused("refusé"));
        }
        let authenticated = tokio::task::spawn_blocking(move || biometric.authenticate(&reason))
            .await
            .map_err(|_| InboundError::internal())?
            .unwrap_or(false);
        if !authenticated {
            return Err(refused("Touch ID refusé"));
        }
        let _guard = self.grants_lock.lock().await;
        // The index may have changed while the owner decided.
        if self.send_grants().is_none_or(|l| {
            l.len() >= MAX_GRANTS || l.iter().any(|g| g.automation_id == automation_id)
        }) {
            return Err(refused("envoi automatique déjà autorisé"));
        }
        let created_at = now_ms();
        let stored = StoredGrant {
            v: 1,
            grant_id: random_id(),
            recipient_digest: digest_hex(
                "send_grant.recipient",
                &automation_id,
                &keys,
                &recipient_key.unwrap_or_default(),
            ),
            text_digest: digest_hex(
                "send_grant.text",
                &automation_id,
                &keys,
                &ifa_screen::grant_text(&text),
            ),
            automation_id: automation_id.clone(),
            keys,
            min_gap_ms,
            created_at,
            last_used_at: None,
        };
        self.write_grant(&stored).await?;
        let line = GrantIndexEntry {
            automation_id: automation_id.clone(),
            grant_id: stored.grant_id.clone(),
            app_name: shown_app,
            created_at,
        };
        if let Err(e) = self.save_grants(move |l| l.push(line)).await {
            self.delete_grant_entry(&automation_id).await;
            return Err(e);
        }
        log::info!("send grant created");
        Ok(json!({ "grantId": stored.grant_id }))
    }

    /// The owner's click on a grant card (`false`: refused). An approval within
    /// `MIN_APPROVE_DELAY` of the card, or during synthetic input, is refused and the card stays.
    pub fn answer_grant(&self, request_id: &str, approved: bool) -> Result<bool, String> {
        self.answer_grant_at(request_id, approved, Instant::now())
    }

    pub(crate) fn answer_grant_at(
        &self,
        request_id: &str,
        approved: bool,
        now: Instant,
    ) -> Result<bool, String> {
        let mut pending = lock(&self.grant_requests);
        let Some((shown, _)) = pending.get(request_id) else {
            return Ok(false);
        };
        if approved && now.saturating_duration_since(*shown) < MIN_APPROVE_DELAY {
            return Err("réponse trop rapide".into());
        }
        if approved && !self.input_quiet(now) {
            return Err(crate::screen_api::SYNTHETIC_INPUT_ERROR.into());
        }
        Ok(pending
            .remove(request_id)
            .is_some_and(|(_, tx)| tx.send(approved).is_ok()))
    }

    async fn delete_grant_entry(&self, automation_id: &str) {
        let (Some(entry), Ok(vault)) = (send_grant_entry(automation_id), self.grant_vault()) else {
            return;
        };
        if !matches!(
            tokio::task::spawn_blocking(move || vault.delete(&entry)).await,
            Ok(Ok(()))
        ) {
            log::error!("send grant vault entry not deleted");
        }
    }

    /// Removes the grants of `ids` (vault entries, then the index). Returns how many were listed.
    async fn revoke_grants(&self, ids: &[String]) -> Result<usize, InboundError> {
        let _guard = self.grants_lock.lock().await;
        let listed = self
            .send_grants()
            .ok_or_else(|| refused("liste des envois automatiques indisponible"))?;
        for id in ids {
            self.delete_grant_entry(id).await;
        }
        let gone: HashSet<&String> = ids.iter().collect();
        let n = listed
            .iter()
            .filter(|g| gone.contains(&g.automation_id))
            .count();
        if n > 0 {
            self.save_grants(|l| l.retain(|g| !gone.contains(&g.automation_id)))
                .await?;
        }
        Ok(n)
    }

    /// « Retirer » in the settings: removes the grant of `automation_id`, then tells the brain
    /// (`grants.revoked`, ids only) so that its audit records the owner's revocation.
    pub async fn revoke_send_grant(&self, automation_id: &str) -> Result<(), String> {
        if !valid_id(automation_id) {
            return Err("automatisation inconnue".into());
        }
        let n = self
            .revoke_grants(&[automation_id.to_string()])
            .await
            .map_err(|e| e.message)?;
        if n > 0 {
            match self.shared.notifier.get() {
                Some(notify) => notify("grants.revoked", json!({ "automationId": automation_id })),
                None => log::warn!("send grant revoked with no brain notifier"),
            }
        }
        Ok(())
    }

    /// `grants.revoke`, `grants.sync` and `grants.list`.
    pub(crate) async fn grants_request(
        &self,
        method: &str,
        params: Value,
    ) -> Result<Value, InboundError> {
        match method {
            "grants.revoke" => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase", deny_unknown_fields)]
                struct P {
                    automation_id: String,
                }
                let P { automation_id } = parse(params)?;
                if !valid_id(&automation_id) {
                    return Err(invalid_params());
                }
                self.revoke_grants(&[automation_id]).await?;
                Ok(json!({ "ok": true }))
            }
            "grants.sync" => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase", deny_unknown_fields)]
                struct P {
                    automation_ids: Vec<String>,
                }
                let P { automation_ids } = parse(params)?;
                if automation_ids.len() > MAX_GRANTS || !automation_ids.iter().all(|i| valid_id(i))
                {
                    return Err(invalid_params());
                }
                let keep: HashSet<&String> = automation_ids.iter().collect();
                let orphans: Vec<String> = self
                    .send_grants()
                    .ok_or_else(|| refused("liste des envois automatiques indisponible"))?
                    .into_iter()
                    .map(|g| g.automation_id)
                    .filter(|id| !keep.contains(id))
                    .collect();
                let revoked = self.revoke_grants(&orphans).await?;
                Ok(json!({ "revoked": revoked }))
            }
            "grants.list" => {
                let list = self
                    .send_grants()
                    .ok_or_else(|| refused("liste des envois automatiques indisponible"))?;
                let mut items = Vec::new();
                for g in list {
                    let last = self
                        .read_grant(&g.automation_id)
                        .await?
                        .and_then(|s| s.last_used_at);
                    items.push(json!({
                        "automationId": g.automation_id,
                        "grantId": g.grant_id,
                        "appName": g.app_name,
                        "createdAt": g.created_at,
                        "lastUsedAt": last,
                    }));
                }
                Ok(json!({ "items": items }))
            }
            _ => Err(InboundError::method_not_found()),
        }
    }

    /// `grants.standing`: approves one send of an automation's run, minting a `Kind::Grant`
    /// token for exactly this action on this snapshot, only when everything the core reads
    /// matches the grant. Never shows a card.
    pub(crate) async fn grant_standing(
        &self,
        params: Value,
        approvals: &Approvals,
    ) -> Result<Value, InboundError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct P {
            session_id: String,
            snapshot_id: String,
            action: ScreenAction,
            automation_id: String,
            run_id: String,
            tainted: bool,
        }
        let P {
            session_id,
            snapshot_id,
            action,
            automation_id,
            run_id,
            tainted,
        } = parse(params)?;
        if !valid_id(&automation_id) || !run_id_ok(&run_id) {
            return Err(invalid_params());
        }
        let no = |reason: Refusal| {
            log::info!("standing send refused: {reason}");
            Ok(json!({ "approved": false, "reason": reason }))
        };
        // One check at a time: a grant's last use is read and written in step.
        let _guard = self.grants_lock.lock().await;
        let Some(mut grant) = self.read_grant(&automation_id).await? else {
            return no("no_grant");
        };
        if tainted || self.was_paused(&session_id) {
            return no("tainted");
        }
        let seen = {
            let (grant_id, keys, snapshot_id, action) = (
                grant.grant_id.clone(),
                grant.keys.clone(),
                snapshot_id.clone(),
                action.clone(),
            );
            self.on_session(session_id, move |active| {
                Ok(read_send(
                    active,
                    &grant_id,
                    &run_id,
                    &keys,
                    &snapshot_id,
                    &action,
                ))
            })
            .await
        };
        let (recipient, text) = match seen {
            Ok(Ok(seen)) => seen,
            Ok(Err(reason)) => return no(reason),
            Err(_) => return no("session"),
        };
        if digest_hex(
            "send_grant.recipient",
            &automation_id,
            &grant.keys,
            &recipient,
        ) != grant.recipient_digest
        {
            return no("recipient");
        }
        if digest_hex("send_grant.text", &automation_id, &grant.keys, &text) != grant.text_digest {
            return no("text");
        }
        let now = now_ms();
        if grant
            .last_used_at
            .is_some_and(|last| now < last + grant.min_gap_ms.saturating_sub(GAP_SLACK_MS))
        {
            return no("rate");
        }
        grant.last_used_at = Some(now);
        if self.write_grant(&grant).await.is_err() {
            return no("unreadable");
        }
        let token = approvals.issue(act_digest(&snapshot_id, &action), Kind::Grant, APPROVAL_TTL);
        log::info!("standing send approved");
        Ok(json!({ "approved": true, "token": token, "grantId": grant.grant_id }))
    }
}

/// What the core reads of a send in `active`'s snapshot, for the grant `grant_id`: the
/// recipient key and the message text, or why it does not qualify.
fn read_send(
    active: &crate::screen_api::Active,
    grant_id: &str,
    run_id: &str,
    keys: &[String],
    snapshot_id: &str,
    action: &ScreenAction,
) -> Result<(String, String), Refusal> {
    if !active
        .grant
        .as_ref()
        .is_some_and(|g| g.grant_id == grant_id && g.run_id == run_id)
    {
        return Err("session");
    }
    let meta = active.snapshot(snapshot_id).map_err(|_| "session")?;
    let c = active
        .session
        .classify_full(meta.inner, action)
        .map_err(|_| "unreadable")?;
    // A click on the send button or Enter in the field: never a type, never financial.
    let target = match action {
        ScreenAction::Click { .. } => c.target.as_ref(),
        ScreenAction::Key { .. } => None,
        _ => return Err("risk"),
    };
    if c.risk != ActionRisk::Consequential || !GRANT_REASONS.contains(&c.reason.code) {
        return Err("risk");
    }
    if !key_matches(keys, &meta.app, &meta.web_url) {
        return Err("app");
    }
    meta.window_id.ok_or("unreadable")?;
    let context = active.session.send_context(meta.inner, target);
    let recipient = context
        .recipients
        .as_ref()
        .and_then(ifa_screen::recipient_identity)
        .ok_or("unreadable")?;
    // Another chat or contact shown with that name (list, search results): not told apart.
    if let Some(name) = recipient.strip_prefix("chat:") {
        let folded = ifa_screen::fold_identity(name).ok_or("unreadable")?;
        if meta.ax_truncated || ifa_screen::name_groups(&meta.nodes, &folded) > 2 {
            return Err("recipient");
        }
    }
    let message = context.message.as_deref().ok_or("unreadable")?;
    let (typed, field) = active.sole_typed(meta.window_id).ok_or("text")?;
    // The message is the field the text went to, and holds exactly that text.
    let same_field = matches!((field, &context.field), (Some((r, f)), Some((cr, cf))) if r == cr && same_frame(f, cf));
    let typed = ifa_screen::grant_text(typed);
    if !same_field || ifa_screen::grant_text(message) != typed {
        return Err("text");
    }
    Ok((recipient, typed))
}

#[cfg(test)]
mod tests;
