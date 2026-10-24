//! Screen sessions held by the core (`screen.*` methods of the brain).
//!
//! The brain observes, classifies and acts through the core only; the core holds the one
//! running [`ScreenSession`] on a blocking thread and applies its own rules:
//! - privacy rules = always-denied bundles ∪ the core's denied apps (`denied_apps.rs`) ∪ the
//!   core's denied sites (`denied_sites.rs`); either list not loaded or unreadable → no
//!   session starts (everything refused);
//! - `screen.act` classifies the action again and raises it to the brain's declared risk;
//!   `consequential` needs a core-minted token (click or biometric), `financial` a biometric
//!   one, bound to `action_digest("screen.act", {snapshotId, action})`; the approved risk is
//!   passed to [`ScreenSession::act`], which refuses if the fresh classification is higher;
//! - the confirmation text is written here from the core's own classification (never from
//!   the brain), with a preview cropped from the masked snapshot, sent to the interface only;
//! - an interruption (the owner's mouse, the bubble's Stop) cancels the session and notifies
//!   the brain (`screen.interrupted`) once;
//! - no image or tree is ever written to the logs (sizes only).

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use base64::Engine as _;
use ifa_screen::{
    raise, ActionRisk, AppInfo, AxNode, CancelFlag, Classification, KeyName, ObserveRequest,
    Permission, PermissionProbe, PermissionRequester, PermissionStatus, Point, PreparedImage,
    PrivacyRules, Rect, ScreenAction, ScreenBackends, ScreenError, ScreenSession, SensitiveAccess,
    SensitiveRule, Target,
};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::approvals::{action_digest, Accept, ActionDigest, Approvals};
use crate::brain::InboundError;
use crate::core_api::{
    invalid_params, parse, APPROVAL_REQUIRED, PLATFORM_FAILED, PLATFORM_UNSUPPORTED,
};
use crate::denied_apps::DeniedApps;
use crate::denied_sites::{self, DeniedSites};
use crate::protected::{self, Described};

/// JSON-RPC: a permission is missing (`data.permission`).
pub const SCREEN_PERMISSION_MISSING: i64 = -32030;
/// JSON-RPC: refused for privacy (`data.reason`).
pub const SCREEN_PRIVACY: i64 = -32031;
/// JSON-RPC: the snapshot (or the session) is no longer the current one: observe again.
pub const SCREEN_STALE: i64 = -32032;
/// JSON-RPC: the target is a password field.
pub const SCREEN_SECURE_FIELD: i64 = -32033;
/// JSON-RPC: the target is one of Ifa's own windows.
pub const SCREEN_IFA_WINDOW: i64 = -32034;
/// JSON-RPC: the owner interrupted the session.
pub const SCREEN_INTERRUPTED: i64 = -32035;
/// JSON-RPC: off screen, unknown element, or unknown keyboard focus.
pub const SCREEN_OUT_OF_BOUNDS: i64 = -32036;

/// `data.reason` when the denied apps or sites list is not loaded.
const RULES_UNAVAILABLE: &str = "rulesUnavailable";

/// Size of the confirmation preview around the target, in points.
const PREVIEW_W_PT: f64 = 480.0;
const PREVIEW_H_PT: f64 = 300.0;
/// JPEG quality of the preview.
const PREVIEW_QUALITY: u8 = 80;

/// After synthetic input stops, approvals stay refused this long (events still queued, a
/// card that appeared under a synthetic pointer).
pub const SYNTHETIC_INPUT_TAIL: std::time::Duration = std::time::Duration::from_secs(1);
/// Error of `agent_confirm` while synthetic input is posted (recognised by the bubble).
pub const SYNTHETIC_INPUT_ERROR: &str = "saisie automatique en cours";

/// Longest window title or address sent by `screen.observe`, in chars: a page cannot push
/// the response over the 1 MiB message limit (privacy checks keep the full address).
const OBSERVE_TEXT_MAX_CHARS: usize = 2_000;

fn clip_observe_text(s: &str) -> String {
    s.chars().take(OBSERVE_TEXT_MAX_CHARS).collect()
}

/// Builds the backends of a new session (real ones in the app, fakes in tests).
pub type BackendsFactory = Arc<dyn Fn() -> ifa_screen::Result<ScreenBackends> + Send + Sync>;
/// Sends a notification to the brain (`screen.interrupted`). Must not block.
pub type BrainNotifier = Box<dyn Fn(&'static str, Value) + Send + Sync>;

/// Error of a screen operation, with its JSON-RPC code and data. Messages are the core's own
/// (French, never a secret).
pub fn screen_error(e: ScreenError) -> InboundError {
    let (code, data) = match &e {
        ScreenError::PermissionMissing(p) => {
            (SCREEN_PERMISSION_MISSING, Some(json!({ "permission": p })))
        }
        ScreenError::PrivacyRefused(r) => (SCREEN_PRIVACY, Some(json!({ "reason": r }))),
        ScreenError::StaleSnapshot => (SCREEN_STALE, None),
        ScreenError::SecureField => (SCREEN_SECURE_FIELD, None),
        ScreenError::IfaWindowTarget => (SCREEN_IFA_WINDOW, None),
        ScreenError::Interrupted => (SCREEN_INTERRUPTED, None),
        ScreenError::OutOfBounds | ScreenError::UnknownElement(_) | ScreenError::FocusUnknown => {
            (SCREEN_OUT_OF_BOUNDS, None)
        }
        ScreenError::InvalidInput(_) => (invalid_params().code, None),
        ScreenError::Unsupported => (PLATFORM_UNSUPPORTED, None),
        ScreenError::Timeout | ScreenError::Failed(_) => (PLATFORM_FAILED, None),
    };
    InboundError {
        code,
        message: e.to_string(),
        data,
    }
}

pub(crate) fn stale(message: &str) -> InboundError {
    InboundError::new(SCREEN_STALE, message)
}

fn rules_unavailable(message: &str) -> InboundError {
    InboundError {
        code: SCREEN_PRIVACY,
        message: message.into(),
        data: Some(json!({ "reason": RULES_UNAVAILABLE })),
    }
}

/// Digest of `screen.act` on this snapshot with this exact action (canonical form).
pub fn act_digest(snapshot_id: &str, action: &ScreenAction) -> ActionDigest {
    let action = serde_json::to_value(action).unwrap_or(Value::Null);
    action_digest(
        "screen.act",
        &json!({ "snapshotId": snapshot_id, "action": action }),
    )
}

/// Token kinds a risk needs, or `None` when no approval is needed.
fn required_approval(risk: ActionRisk) -> Option<Accept> {
    match risk {
        ActionRisk::Navigate | ActionRisk::Input => None,
        ActionRisk::Consequential => Some(Accept::AnyApproval),
        ActionRisk::Financial => Some(Accept::BiometricOnly),
    }
}

pub(crate) fn random_id() -> String {
    let mut bytes = [0u8; 16];
    OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// What the core keeps of the latest observation.
pub(crate) struct SnapshotMeta {
    /// Id given to the brain: `<sessionId>:<n>`, unique across sessions.
    id: String,
    /// The session's own number.
    pub(crate) inner: u64,
    pub(crate) app: AppInfo,
    /// Front window observed, and its title (shown on send cards).
    pub(crate) window_id: Option<u32>,
    window_title: Option<String>,
    /// Page address as the window source read it, for credentials bound to its exact host.
    pub(crate) web_url: ifa_screen::WebUrl,
    /// Tree sent to the brain (element ids of this snapshot).
    pub(crate) nodes: Vec<AxNode>,
    /// Masked image sent to the brain, for the confirmation preview.
    image: Option<PreparedImage>,
    /// The tree was cut to its budget: some elements are not in `nodes`.
    pub(crate) ax_truncated: bool,
}

/// The running session, used on a blocking thread.
pub(crate) struct Active {
    id: String,
    /// Rules generation the session was built with.
    gen: u64,
    pub(crate) session: ScreenSession,
    pub(crate) snapshot: Option<SnapshotMeta>,
    /// Texts the core typed through `screen.act`, per window: shown on send cards.
    typed: TypedLog,
    /// The standing send grant of the automation run that started the session (Task 13).
    pub(crate) grant: Option<crate::grants::SessionGrant>,
}

/// Texts the core typed, per window id (at most [`TYPED_WINDOWS_KEPT`] windows). Never fed by
/// secrets or owner-typed codes. A window's log is cleared only after a send in that window
/// ([`SEND_REASONS`]); nothing is dropped silently.
///
/// Invariant (snapshot binding): the log changes only in `act`, after an action. Every action
/// consumes the snapshot and every observe issues a new id, and a card's token is bound to its
/// snapshot, so a token can never approve a send whose log changed after its card was shown.
/// Keep every change to this state inside `act` (or another call that consumes the snapshot).
#[derive(Default)]
struct TypedLog {
    windows: VecDeque<(u32, WindowTyped)>,
    /// Text was typed in an unknown window, or a window's log was evicted: it may be in any
    /// field, so every later card is incomplete.
    lost: bool,
}

/// What the core typed in one window, oldest first (at most [`TYPED_KEPT`], older ones counted).
#[derive(Default)]
struct WindowTyped {
    texts: VecDeque<zeroize::Zeroizing<String>>,
    /// Texts typed in this window but no longer kept: the card says how many.
    omitted: usize,
    /// Input the log cannot show reached this window (a key, a paste, a delete, a drop, a type
    /// that failed midway): its cards are incomplete.
    unlogged: bool,
    /// Role and frame of the field the last text went to: a send whose focus moved since
    /// does not show that field's value.
    field: Option<(String, Rect)>,
}

impl TypedLog {
    fn get(&self, window: Option<u32>) -> Option<&WindowTyped> {
        let window = window?;
        self.windows
            .iter()
            .find(|(id, _)| *id == window)
            .map(|(_, t)| t)
    }

    /// Log of `window`, created if needed; `None` (unknown window) marks the log lost.
    fn window(&mut self, window: Option<u32>) -> Option<&mut WindowTyped> {
        let Some(window) = window else {
            self.lost = true;
            return None;
        };
        let i = match self.windows.iter().position(|(id, _)| *id == window) {
            Some(i) => i,
            None => {
                if self.windows.len() == TYPED_WINDOWS_KEPT {
                    self.windows.pop_front();
                    self.lost = true;
                }
                self.windows.push_back((window, WindowTyped::default()));
                self.windows.len() - 1
            }
        };
        Some(&mut self.windows[i].1)
    }

    fn push(&mut self, window: Option<u32>, text: &str, field: Option<(String, Rect)>) {
        if let Some(t) = self.window(window) {
            t.field = field;
            if t.texts.len() == TYPED_KEPT {
                t.texts.pop_front();
                t.omitted += 1;
            }
            t.texts.push_back(zeroize::Zeroizing::new(text.to_string()));
        }
    }

    fn mark_unlogged(&mut self, window: Option<u32>) {
        if let Some(t) = self.window(window) {
            t.unlogged = true;
        }
    }

    /// A send ran in `window`: what was typed there has left.
    fn sent(&mut self, window: Option<u32>) {
        self.windows.retain(|(id, _)| Some(*id) != window);
    }
}

/// Typed texts kept for send cards, per window.
const TYPED_KEPT: usize = 4;
/// Windows whose typed texts are kept.
const TYPED_WINDOWS_KEPT: usize = 8;
/// Longest live field value shown on a card, in chars.
const MESSAGE_SHOWN_MAX_CHARS: usize = 1000;
/// Longest typed text shown on a card, and all of them together, in chars.
const TYPED_SHOWN_MAX_CHARS: usize = 300;
const TYPED_SHOWN_TOTAL_CHARS: usize = 900;
/// Recipients shown on a send card, and the longest one (or subject), in chars.
const RECIPIENTS_SHOWN: usize = 20;
const RECIPIENT_SHOWN_MAX_CHARS: usize = 200;
/// Reasons whose card shows the typed text: what was typed leaves with the action.
const SEND_REASONS: [&str; 4] = ["send", "post", "submit", "enter_in_field"];

impl Active {
    /// The one text the core typed in `window`, with the field it went to, when the log is
    /// whole (nothing lost, unlogged or omitted) and holds exactly that text.
    pub(crate) fn sole_typed(
        &self,
        window: Option<u32>,
    ) -> Option<(&str, Option<&(String, Rect)>)> {
        let log = self.typed.get(window).filter(|_| !self.typed.lost)?;
        match log.texts.as_slices() {
            ([one], []) | ([], [one]) if !log.unlogged && log.omitted == 0 => {
                Some((one.as_str(), log.field.as_ref()))
            }
            _ => None,
        }
    }

    pub(crate) fn snapshot(&self, snapshot_id: &str) -> Result<&SnapshotMeta, InboundError> {
        self.snapshot
            .as_ref()
            .filter(|s| s.id == snapshot_id)
            .ok_or_else(|| screen_error(ScreenError::StaleSnapshot))
    }
}

/// Identity of the running session, readable while an action holds the session.
struct Current {
    id: String,
    turn_id: String,
    cancel: CancelFlag,
    /// Legba paused the session on suspicious content: no standing grant applies any more.
    paused: bool,
    /// Keys of the session's standing send grant: `system.open` may open only these apps.
    grant_keys: Option<Vec<String>>,
}

/// Interruptions the owner made: no new session for an interrupted turn, nor before the owner
/// asks again (typed or spoken request).
#[derive(Default)]
struct Interruption {
    /// Owner epoch at the last interruption.
    epoch: Option<u64>,
    turns: VecDeque<String>,
    /// Last interrupted session (its calls answer `-32035`).
    session: Option<String>,
    /// Interruptions so far: a session being built when one happens is not installed.
    count: u64,
}

impl Interruption {
    /// Records an interruption at owner epoch `epoch`, of `turn` when known.
    fn record(&mut self, epoch: u64, turn: Option<&str>) {
        self.epoch = Some(epoch);
        self.count += 1;
        if let Some(turn) = turn {
            if self.turns.len() == INTERRUPTED_TURNS_KEPT {
                self.turns.pop_front();
            }
            self.turns.push_back(turn.to_string());
        }
    }
}

/// Interrupted turns remembered.
const INTERRUPTED_TURNS_KEPT: usize = 32;

/// State shared with the mouse-watch callback and the threads that drop sessions.
#[derive(Default)]
pub(crate) struct Shared {
    pub(crate) slot: Mutex<Option<Active>>,
    current: Mutex<Option<Current>>,
    pub(crate) notifier: OnceLock<BrainNotifier>,
    /// Bumped by each request of the owner.
    owner_epoch: AtomicU64,
    interruption: Mutex<Interruption>,
    /// Bumped whenever the denied apps or sites change.
    rules_gen: AtomicU64,
    /// A preview is being rendered (one at a time; others are skipped).
    preview_busy: AtomicBool,
    /// Windows where a secret or code was typed: kept here so that they stay hidden in
    /// later sessions too.
    protected: Mutex<Vec<ifa_screen::Protected>>,
    /// Calls posting synthetic input right now, and when the last one ended.
    pub(crate) input: Mutex<(usize, Option<std::time::Instant>)>,
    /// Tells the bubble when synthetic input starts and stops (`screen_input`).
    pub(crate) input_events: OnceLock<Box<dyn Fn(Value) + Send + Sync>>,
}

/// Marks synthetic input as being posted while alive (see [`ScreenApi::input_quiet`]).
pub(crate) struct InputGuard {
    shared: Arc<Shared>,
    /// Turn told to the bubble at the start (`None`: nothing told, nothing to close).
    turn: Option<String>,
}

impl InputGuard {
    pub(crate) fn begin(shared: &Arc<Shared>) -> Self {
        let first = {
            let mut input = lock(&shared.input);
            input.0 += 1;
            input.0 == 1
        };
        let turn = first
            .then(|| lock(&shared.current).as_ref().map(|c| c.turn_id.clone()))
            .flatten();
        if let Some(turn) = &turn {
            shared.input_event(turn, true);
        }
        Self {
            shared: shared.clone(),
            turn,
        }
    }
}

impl Drop for InputGuard {
    fn drop(&mut self) {
        {
            let mut input = lock(&self.shared.input);
            input.0 -= 1;
            input.1 = Some(std::time::Instant::now());
        }
        if let Some(turn) = &self.turn {
            self.shared.input_event(turn, false);
        }
    }
}

impl Shared {
    fn input_event(&self, turn: &str, active: bool) {
        if let Some(send) = self.input_events.get() {
            send(json!({ "kind": "screen_input", "turnId": turn, "active": active }));
        }
    }

    /// Drops the session `id` (released, watch stopped): here if nothing holds it and
    /// `!on_thread`, otherwise on a thread once the running action stops.
    fn drop_session(self: &Arc<Self>, id: String, on_thread: bool) {
        let drop_if_same = move |slot: &mut Option<Active>| {
            if slot.as_ref().is_some_and(|a| a.id == id) {
                *slot = None;
            }
        };
        if !on_thread {
            match self.slot.try_lock() {
                Ok(mut slot) => return drop_if_same(&mut slot),
                Err(std::sync::TryLockError::Poisoned(e)) => {
                    return drop_if_same(&mut e.into_inner())
                }
                Err(std::sync::TryLockError::WouldBlock) => {}
            }
        }
        let shared = self.clone();
        std::thread::spawn(move || drop_if_same(&mut lock(&shared.slot)));
    }

    /// Ends the running session, if any (or only `id`'s).
    fn end(self: &Arc<Self>, id: Option<&str>) -> Option<Current> {
        let c = {
            let mut current = lock(&self.current);
            match current.as_ref() {
                Some(c) if id.is_none_or(|id| c.id == id) => current.take(),
                _ => None,
            }
        }?;
        c.cancel.cancel();
        self.drop_session(c.id.clone(), false);
        Some(c)
    }

    /// The owner interrupted session `id`: cancelled, recorded, the brain told once, then
    /// ended. `on_thread`: called from the mouse watch, which must not stop itself.
    fn interrupt(self: &Arc<Self>, id: &str, reason: &'static str, on_thread: bool) {
        let c = {
            let mut current = lock(&self.current);
            match current.as_ref() {
                Some(c) if c.id == id => current.take(),
                _ => None,
            }
        };
        let Some(c) = c else { return };
        c.cancel.cancel();
        {
            let mut i = lock(&self.interruption);
            i.record(self.owner_epoch.load(Ordering::SeqCst), Some(&c.turn_id));
            i.session = Some(c.id.clone());
        }
        match self.notifier.get() {
            Some(notify) => notify(
                "screen.interrupted",
                json!({ "sessionId": c.id, "reason": reason }),
            ),
            None => log::debug!("screen interrupted with no brain notifier"),
        }
        self.drop_session(c.id, on_thread);
    }
}

/// Points of the preview, in pixels of the snapshot image, and the image.
pub struct PreviewSource {
    image: PreparedImage,
    /// Target (drag: source first, then drop target).
    points: Vec<Point>,
}

impl PreviewSource {
    /// JPEG crop around the points (`{mime, base64}`). Decodes and encodes: off the
    /// reader task.
    pub fn render(&self) -> Option<Value> {
        preview(&self.image, &self.points)
    }
}

/// Confirmation of a screen action: core-written text, digest, the core's risk, and what
/// the preview is cropped from (interface only, never the brain).
pub struct ScreenDescribed {
    pub described: Described,
    pub risk: ActionRisk,
    pub preview: Option<PreviewSource>,
    /// What a send card adds, as separate fields (never mixed into the summary).
    pub send: Option<SendCard>,
}

/// Where a send happens and what Ifa typed there, each shown in its own element of the card.
pub struct SendCard {
    /// `{place: {app, title}, recipients: [{field, text}] | null, subject, typed: {message,
    /// items: [{kind, text, chars, complete}], omitted, unlogged}}`.
    pub fields: Value,
    /// Every typed text is shown whole: otherwise the card is approved by a click only.
    pub complete: bool,
}

/// Screen sessions of the core.
pub struct ScreenApi {
    factory: BackendsFactory,
    permissions: Arc<dyn PermissionProbe>,
    requester: Arc<dyn PermissionRequester>,
    /// Ifa's process: its windows are never captured nor clicked.
    own_pid: i32,
    denied_sites: RwLock<DeniedSites>,
    denied_sites_file: Option<PathBuf>,
    /// Serialises saves of the denied sites: file and memory stay in step.
    sites_lock: tokio::sync::Mutex<()>,
    pub(crate) shared: Arc<Shared>,
    /// Vault of the core (credential passwords), set by `CoreApi::with_screen`.
    pub(crate) vault: Option<Arc<dyn ifa_vault::Vault>>,
    pub(crate) credentials: RwLock<crate::credentials::Credentials>,
    pub(crate) credentials_file: Option<PathBuf>,
    /// Serialises credential saves: vault, file and memory stay in step.
    pub(crate) credentials_lock: tokio::sync::Mutex<()>,
    /// Codes asked to the owner in the bubble (`screen.fill_from_user`), by request id:
    /// the session asking, and where the answer goes. At most one per session.
    pub(crate) fills: Mutex<std::collections::HashMap<String, PendingFill>>,
    /// Standing send grants (Task 13): index, its file, the save lock, and the grant cards
    /// waiting for the owner's click.
    pub(crate) grants: RwLock<crate::grants::Grants>,
    pub(crate) grants_file: Option<PathBuf>,
    pub(crate) grants_lock: tokio::sync::Mutex<()>,
    /// The owner's own choice for the apps the core protects by default, and its file.
    owner_sources: RwLock<crate::owner_sources::Choices>,
    owner_sources_file: Option<PathBuf>,
    pub(crate) grant_requests:
        Mutex<std::collections::HashMap<String, crate::grants::PendingGrant>>,
}

/// A code request waiting in the bubble: the asking session and where the answer goes.
pub(crate) type PendingFill = (
    String,
    tokio::sync::oneshot::Sender<Option<zeroize::Zeroizing<String>>>,
);

pub(crate) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The protocol's bounds on an action (the crate allows a triple click; the brain may not).
/// A sensitive app of `screen.session.start` (`sensitiveAppSchema` in the protocol).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SensitiveApp {
    source: String,
    bundles: Vec<String>,
    hosts: Vec<String>,
    names: Vec<String>,
    access: SensitiveAccessParam,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum SensitiveAccessParam {
    Local,
    Refuse,
}

/// Sensitive apps the core enforces in every session, whatever the brain sends: WhatsApp
/// (Desktop and Web) is local-only by default (owner ruling).
pub(crate) fn core_sensitive_defaults() -> Vec<SensitiveRule> {
    core_sensitive_rules(&crate::owner_sources::Choices::new())
}

/// The core's defaults under the owner's own choice (`owner_sources`, set only from the
/// settings window): `online` drops a default, `refuse` makes it stricter.
fn core_sensitive_rules(owner: &crate::owner_sources::Choices) -> Vec<SensitiveRule> {
    use crate::owner_sources::Access;
    let access = match owner.get("whatsapp") {
        Some(Access::Online) => return Vec::new(),
        Some(Access::Refuse) => SensitiveAccess::Refuse,
        Some(Access::Local) | None => SensitiveAccess::Local,
    };
    vec![SensitiveRule {
        source: "whatsapp".into(),
        bundles: vec!["net.whatsapp.WhatsApp".into(), "desktop.WhatsApp".into()],
        hosts: vec!["web.whatsapp.com".into()],
        names: vec!["WhatsApp".into()],
        access,
    }]
}

/// Session rules from the brain's sensitive apps, bounds checked as in the protocol.
fn sensitive_rules(apps: Vec<SensitiveApp>) -> Result<Vec<SensitiveRule>, InboundError> {
    let source_ok = |s: &str| {
        (1..=32).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
    };
    let bundle_ok = |b: &String| {
        (1..=255).contains(&b.len())
            && b.bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'.' || c == b'-')
    };
    let host_ok = |h: &String| {
        h.len() <= 253
            && h.split('.').all(|label| {
                !label.is_empty()
                    && label
                        .bytes()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
            })
    };
    let name_ok = |n: &String| (1..=40).contains(&n.chars().count());
    let valid = apps.len() <= 16
        && apps.iter().all(|a| {
            source_ok(&a.source)
                && a.bundles.len() <= 8
                && a.bundles.iter().all(bundle_ok)
                && a.hosts.len() <= 8
                && a.hosts.iter().all(host_ok)
                && a.names.len() <= 4
                && a.names.iter().all(name_ok)
        });
    if !valid {
        return Err(invalid_params());
    }
    Ok(apps
        .into_iter()
        .map(|a| SensitiveRule {
            source: a.source,
            bundles: a.bundles,
            hosts: a.hosts,
            names: a.names,
            access: match a.access {
                SensitiveAccessParam::Local => SensitiveAccess::Local,
                SensitiveAccessParam::Refuse => SensitiveAccess::Refuse,
            },
        })
        .collect())
}

fn check_action(a: &ScreenAction) -> Result<(), InboundError> {
    match a {
        ScreenAction::Click { count, .. } if !(1..=2).contains(count) => Err(invalid_params()),
        _ => Ok(()),
    }
}

impl ScreenApi {
    /// Sessions built by `factory`; permissions read by `permissions` (never a prompt) and
    /// requested by `requester` (only on the owner's click in the settings window).
    pub fn new(
        factory: BackendsFactory,
        permissions: Arc<dyn PermissionProbe>,
        requester: Arc<dyn PermissionRequester>,
    ) -> Self {
        Self {
            factory,
            permissions,
            requester,
            own_pid: std::process::id() as i32,
            denied_sites: RwLock::new(DeniedSites::NotLoaded),
            denied_sites_file: None,
            sites_lock: tokio::sync::Mutex::new(()),
            shared: Arc::default(),
            vault: None,
            credentials: RwLock::new(crate::credentials::Credentials::NotLoaded),
            credentials_file: None,
            credentials_lock: tokio::sync::Mutex::new(()),
            fills: Mutex::default(),
            grants: RwLock::new(crate::grants::Grants::NotLoaded),
            grants_file: None,
            grants_lock: tokio::sync::Mutex::new(()),
            grant_requests: Mutex::default(),
            owner_sources: RwLock::default(),
            owner_sources_file: None,
        }
    }

    /// No machine control: every session start fails with `Unsupported`.
    pub fn unsupported() -> Self {
        Self::new(
            Arc::new(|| Err(ScreenError::Unsupported)),
            Arc::new(ifa_screen::UnsupportedPermissions),
            Arc::new(ifa_screen::UnsupportedRequester),
        )
    }

    /// File of the denied sites, read now. Before this call, or if the file is unreadable or
    /// invalid, no session starts.
    pub fn with_denied_sites_file(mut self, path: PathBuf) -> Self {
        *self
            .denied_sites
            .get_mut()
            .unwrap_or_else(|e| e.into_inner()) = denied_sites::load(&path);
        self.denied_sites_file = Some(path);
        self
    }

    #[cfg(test)]
    pub(crate) fn with_own_pid(mut self, pid: i32) -> Self {
        self.own_pid = pid;
        self
    }

    /// Plugs the notifications to the brain (once).
    pub fn set_brain_notifier(&self, notifier: BrainNotifier) {
        if self.shared.notifier.set(notifier).is_err() {
            log::warn!("brain notifier already set for the screen");
        }
    }

    /// Permission state, read without any prompt.
    pub fn permissions_status(&self) -> PermissionStatus {
        self.permissions.status()
    }

    /// Shows the system prompt of `p`. Only on the owner's click.
    pub fn request_permission(&self, p: Permission) {
        self.requester.request(p);
    }

    /// Opens the System Settings pane that grants `p`.
    pub fn open_settings(&self, p: Permission) {
        self.requester.open_settings(p);
    }

    /// The owner asked something (typed or spoken): sessions may start again after an
    /// interruption, except for the interrupted turns.
    pub fn owner_request(&self) {
        self.shared.owner_epoch.fetch_add(1, Ordering::SeqCst);
    }

    /// The denied apps or sites changed: the running session (built with the old rules) ends,
    /// and a session being built with them is refused.
    pub fn rules_changed(&self) {
        self.shared.rules_gen.fetch_add(1, Ordering::SeqCst);
        self.end_current();
    }

    /// Current denied sites, if loaded.
    pub fn denied_sites(&self) -> Option<Vec<String>> {
        match &*self.denied_sites.read().unwrap_or_else(|e| e.into_inner()) {
            DeniedSites::Loaded(hosts) => Some(hosts.clone()),
            _ => None,
        }
    }

    /// File of the owner's choices for the apps the core protects by default, read now.
    pub fn with_owner_sources_file(mut self, path: PathBuf) -> Self {
        *self
            .owner_sources
            .get_mut()
            .unwrap_or_else(|e| e.into_inner()) = crate::owner_sources::load(&path);
        self.owner_sources_file = Some(path);
        self
    }

    /// The settings window saved `privacy.sources` (only `settings_set` calls this, after the
    /// brain stored it): the core keeps the owner's choice for the apps it protects by default.
    pub async fn set_owner_sources(&self, value: &Value) -> Result<(), String> {
        let choices = crate::owner_sources::from_setting(value);
        if let Some(path) = self.owner_sources_file.clone() {
            let to_write = choices.clone();
            tokio::task::spawn_blocking(move || crate::owner_sources::save(&path, &to_write))
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| format!("enregistrement impossible : {e}"))?;
        }
        *self
            .owner_sources
            .write()
            .unwrap_or_else(|e| e.into_inner()) = choices;
        Ok(())
    }

    /// Saves the sites chosen in the settings: each entry is normalised to a host name; a
    /// single invalid entry fails the save. Returns the saved list.
    pub async fn save_denied_sites(&self, entries: Vec<String>) -> Result<Vec<String>, String> {
        let path = self
            .denied_sites_file
            .clone()
            .ok_or_else(|| "liste des sites interdits indisponible".to_string())?;
        let mut hosts: Vec<String> = Vec::new();
        for entry in entries {
            let host = denied_sites::normalize(&entry).ok_or_else(|| {
                format!("site invalide : {}", protected::display_text(&entry, 80))
            })?;
            if !hosts.contains(&host) {
                hosts.push(host);
            }
        }
        let _guard = self.sites_lock.lock().await;
        let to_write = hosts.clone();
        tokio::task::spawn_blocking(move || denied_sites::save(&path, &to_write))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("enregistrement impossible : {e}"))?;
        *self.denied_sites.write().unwrap_or_else(|e| e.into_inner()) =
            DeniedSites::Loaded(hosts.clone());
        self.rules_changed();
        Ok(hosts)
    }

    /// Zone capture: the backends and the privacy rules of a session (denied apps and sites,
    /// the core's sensitive defaults under the owner's choice) plus `brain_apps`, the brain's
    /// sensitive apps (`screen.sensitive_apps`, required: without it no zone is captured).
    /// Refused unless both lists are loaded, as a session, and on a malformed list.
    pub(crate) fn zone_setup(
        &self,
        denied_apps: &DeniedApps,
        brain_apps: Value,
    ) -> Result<(ScreenBackends, PrivacyRules), InboundError> {
        let mut rules = self.rules(denied_apps)?;
        rules.sensitive =
            core_sensitive_rules(&self.owner_sources.read().unwrap_or_else(|e| e.into_inner()));
        let apps: Vec<SensitiveApp> =
            serde_json::from_value(brain_apps).map_err(|_| invalid_params())?;
        rules.sensitive.extend(sensitive_rules(apps)?);
        let backends = (self.factory)().map_err(screen_error)?;
        Ok((backends, rules))
    }

    /// Privacy rules of a new session; refused unless both lists are loaded.
    fn rules(&self, apps: &DeniedApps) -> Result<PrivacyRules, InboundError> {
        let DeniedApps::Loaded(bundles) = apps else {
            return Err(rules_unavailable(
                "liste des applications interdites indisponible",
            ));
        };
        let hosts = match &*self.denied_sites.read().unwrap_or_else(|e| e.into_inner()) {
            DeniedSites::Loaded(hosts) => hosts.clone(),
            _ => return Err(rules_unavailable("liste des sites interdits indisponible")),
        };
        let mut rules = PrivacyRules::new(self.own_pid);
        rules.denied_bundles = bundles.clone();
        rules.denied_hosts = hosts;
        Ok(rules)
    }

    /// The bubble's Stop, « Fa, stop », agent cancel (`turn`: the cancelled turn, when
    /// known): always recorded, even with no session yet (one being started is refused),
    /// then the running session is interrupted.
    pub fn stop(&self, turn: Option<&str>) {
        lock(&self.shared.interruption)
            .record(self.shared.owner_epoch.load(Ordering::SeqCst), turn);
        let id = lock(&self.shared.current).as_ref().map(|c| c.id.clone());
        if let Some(id) = id {
            self.shared.interrupt(&id, "user_stop", false);
        }
    }

    /// Ends the session of `turn_id`, if it is the running one (the turn is over).
    pub fn end_turn(&self, turn_id: &str) {
        let id = lock(&self.shared.current)
            .as_ref()
            .filter(|c| c.turn_id == turn_id)
            .map(|c| c.id.clone());
        if let Some(id) = id {
            self.shared.end(Some(&id));
        }
    }

    /// Legba paused `turn`'s session on suspicious content (its `screen` `paused` event).
    pub fn mark_paused(&self, turn: &str) {
        if let Some(c) = lock(&self.shared.current)
            .as_mut()
            .filter(|c| c.turn_id == turn)
        {
            c.paused = true;
        }
    }

    /// `session_id` is the running session and Legba paused it on suspicious content.
    pub(crate) fn was_paused(&self, session_id: &str) -> bool {
        lock(&self.shared.current)
            .as_ref()
            .is_some_and(|c| c.id == session_id && c.paused)
    }

    /// `session_id` is the running, uncancelled session.
    pub(crate) fn is_live(&self, session_id: &str) -> bool {
        lock(&self.shared.current)
            .as_ref()
            .is_some_and(|c| c.id == session_id && !c.cancel.is_cancelled())
    }

    /// `screen.session.end` with `restoreFront` (the brain's normal finish): the live,
    /// uncancelled session `session_id` ends and brings back the front app recorded at its
    /// start. Any other session is ended without a restore.
    async fn end_and_restore(&self, session_id: String) -> Result<(), InboundError> {
        let shared = self.shared.clone();
        tokio::task::spawn_blocking(move || {
            // Slot first, as in `on_session`: waits for a running action to stop.
            let mut slot = lock(&shared.slot);
            let current = {
                let mut current = lock(&shared.current);
                match current.as_ref() {
                    Some(c) if c.id == session_id && !c.cancel.is_cancelled() => current.take(),
                    _ => None,
                }
            };
            let Some(c) = current else {
                drop(slot);
                shared.end(Some(&session_id));
                return;
            };
            match slot.take() {
                Some(active) if active.id == c.id => active.session.end_and_restore(),
                other => *slot = other,
            }
            c.cancel.cancel();
        })
        .await
        .map_err(|_| InboundError::internal())
    }

    /// Ends the running session (brain gone, rules changed).
    pub fn end_current(&self) {
        self.shared.end(None);
    }

    /// A card of the core's own is open in the bubble: a grant card or a code request.
    pub(crate) fn core_card_open(&self) -> bool {
        !lock(&self.grant_requests).is_empty() || !lock(&self.fills).is_empty()
    }

    /// Turn of the running session `session_id` (`None`: not running).
    pub(crate) fn session_turn(&self, session_id: &str) -> Option<String> {
        lock(&self.shared.current)
            .as_ref()
            .filter(|c| c.id == session_id)
            .map(|c| c.turn_id.clone())
    }

    /// `system.open` of `bundle_id` (`None`: a file or folder) during an automation's granted
    /// session: anything the grant's keys do not name ends that session (refused, true).
    pub(crate) fn open_outside_grant(&self, bundle_id: Option<&str>) -> bool {
        let outside = lock(&self.shared.current).as_ref().and_then(|c| {
            let keys = c.grant_keys.as_ref()?;
            let covered = bundle_id.is_some_and(|b| keys.contains(&b.to_lowercase()));
            (!covered).then(|| c.id.clone())
        });
        let Some(id) = outside else { return false };
        self.shared.end(Some(&id));
        log::info!("automation session ended: app outside its grant opened");
        true
    }

    /// Renders `src` on a blocking thread and hands the preview to `done`. One preview at a
    /// time: while one renders, others are skipped (the card shows without it).
    pub fn spawn_preview(&self, src: PreviewSource, done: impl FnOnce(Value) + Send + 'static) {
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if self.shared.preview_busy.swap(true, Ordering::SeqCst) {
            return;
        }
        let shared = self.shared.clone();
        rt.spawn_blocking(move || {
            let preview = src.render();
            shared.preview_busy.store(false, Ordering::SeqCst);
            if let Some(preview) = preview {
                done(preview);
            }
        });
    }

    /// Runs `f` on the live session `session_id` (not cancelled, current rules), on a
    /// blocking thread.
    pub(crate) async fn on_session<T: Send + 'static>(
        &self,
        session_id: String,
        f: impl FnOnce(&mut Active) -> Result<T, InboundError> + Send + 'static,
    ) -> Result<T, InboundError> {
        let shared = self.shared.clone();
        tokio::task::spawn_blocking(move || {
            let mut slot = lock(&shared.slot);
            let live = lock(&shared.current)
                .as_ref()
                .is_some_and(|c| c.id == session_id && !c.cancel.is_cancelled());
            let gen = shared.rules_gen.load(Ordering::SeqCst);
            match slot.as_mut() {
                Some(active) if live && active.id == session_id && active.gen == gen => {
                    let out = f(active);
                    *lock(&shared.protected) = active.session.protected();
                    out
                }
                _ if lock(&shared.interruption).session.as_deref() == Some(&session_id) => {
                    Err(screen_error(ScreenError::Interrupted))
                }
                _ => Err(stale("session d'écran terminée ou inconnue")),
            }
        })
        .await
        .map_err(|_| InboundError::internal())?
    }

    /// [`Self::on_session`] for a call that posts synthetic input: approvals are refused
    /// meanwhile and for [`SYNTHETIC_INPUT_TAIL`] after.
    pub(crate) async fn on_session_input<T: Send + 'static>(
        &self,
        session_id: String,
        f: impl FnOnce(&mut Active) -> Result<T, InboundError> + Send + 'static,
    ) -> Result<T, InboundError> {
        let shared = self.shared.clone();
        self.on_session(session_id, move |active| {
            let _input = InputGuard::begin(&shared);
            f(active)
        })
        .await
    }

    /// Synthetic input is being posted, or a code request or grant card waits in the bubble:
    /// the alert cards stay hidden, so no click lands on one.
    pub fn holds_alerts(&self) -> bool {
        lock(&self.shared.input).0 > 0 || self.core_card_open()
    }

    /// A screen session is running.
    pub fn in_session(&self) -> bool {
        lock(&self.shared.current).is_some()
    }

    /// No synthetic input posted now nor within [`SYNTHETIC_INPUT_TAIL`] before `now`.
    pub fn input_quiet(&self, now: std::time::Instant) -> bool {
        let input = lock(&self.shared.input);
        input.0 == 0 && input.1.is_none_or(|end| now >= end + SYNTHETIC_INPUT_TAIL)
    }

    /// `screen.*` requests of the brain. `denied_apps`: the core's list; `running_turn`: the
    /// agent's running turn, the only one that may start a session.
    pub async fn request(
        &self,
        method: &str,
        params: Value,
        denied_apps: &RwLock<DeniedApps>,
        running_turn: Option<String>,
        approvals: &Approvals,
    ) -> Result<Value, InboundError> {
        let apps = || {
            denied_apps
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        };
        match method {
            "screen.permissions" => Ok(json!(self.permissions.status())),
            "screen.session.start" => self.start(params, apps, running_turn).await,
            "screen.session.end" => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase", deny_unknown_fields)]
                struct P {
                    session_id: String,
                    #[serde(default)]
                    restore_front: bool,
                }
                let P {
                    session_id,
                    restore_front,
                } = parse(params)?;
                if restore_front {
                    self.end_and_restore(session_id).await?;
                } else {
                    self.shared.end(Some(&session_id));
                }
                Ok(json!({ "ok": true }))
            }
            "screen.observe" => self.observe(params, &apps()).await,
            "screen.open_url" => self.open_url(params, &apps(), approvals).await,
            "screen.classify" => self.classify(params).await,
            "screen.act" => self.act(params, approvals).await,
            "screen.fill_credential" => self.fill_credential(params, approvals).await,
            "credentials.list" => self.credentials_for(params).await,
            _ => Err(InboundError::method_not_found()),
        }
    }

    async fn start(
        &self,
        params: Value,
        denied_apps: impl FnOnce() -> DeniedApps,
        running_turn: Option<String>,
    ) -> Result<Value, InboundError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct P {
            turn_id: String,
            #[serde(default)]
            apps: Vec<SensitiveApp>,
            #[serde(default)]
            restore_front: bool,
            automation: Option<crate::grants::AutomationRun>,
        }
        let P {
            turn_id,
            apps,
            restore_front,
            automation,
        } = parse(params)?;
        let sensitive = sensitive_rules(apps)?;
        // An automation's run: the core's own grant for it, if any (never the brain's word).
        let grant = match automation {
            Some(run) => self.session_grant(run).await?,
            None => None,
        };
        let standing = grant.is_some();
        let grant_keys = grant.as_ref().map(|g| g.keys.clone());
        // Read first: rules changed or a Stop after this point refuse the session below.
        let gen = self.shared.rules_gen.load(Ordering::SeqCst);
        let interrupts = {
            let i = lock(&self.shared.interruption);
            let epoch = self.shared.owner_epoch.load(Ordering::SeqCst);
            if i.turns.contains(&turn_id) || i.epoch == Some(epoch) {
                return Err(screen_error(ScreenError::Interrupted));
            }
            i.count
        };
        let backends = (self.factory)().map_err(screen_error)?;
        if running_turn.as_deref() != Some(turn_id.as_str()) {
            return Err(stale("tour de l'agent inconnu ou terminé"));
        }
        let mut rules = self.rules(&denied_apps())?;
        // The core's own defaults first; the brain's entries only add (stricter wins).
        rules.sensitive =
            core_sensitive_rules(&self.owner_sources.read().unwrap_or_else(|e| e.into_inner()));
        rules.sensitive.extend(sensitive);
        // One session at a time: a new one ends the previous one.
        self.end_current();
        let id = random_id();
        let on_interrupt = {
            let (shared, id) = (Arc::downgrade(&self.shared), id.clone());
            move || {
                if let Some(shared) = shared.upgrade() {
                    shared.interrupt(&id, "user_mouse", true);
                }
            }
        };
        let shared = self.shared.clone();
        let session_id = id.clone();
        tokio::task::spawn_blocking(move || {
            let mut slot = lock(&shared.slot);
            if shared.rules_gen.load(Ordering::SeqCst) != gen {
                return Err(stale("règles de confidentialité modifiées"));
            }
            if lock(&shared.interruption).count != interrupts {
                return Err(screen_error(ScreenError::Interrupted));
            }
            // A session started concurrently is ended too.
            *slot = None;
            let mut session = ScreenSession::start(backends, rules, Box::new(on_interrupt))
                .map_err(screen_error)?;
            session.set_protected(lock(&shared.protected).clone());
            if restore_front {
                session.restore_front_on_end();
            }
            let previous = lock(&shared.current).replace(Current {
                id: id.clone(),
                turn_id,
                cancel: session.cancel_flag(),
                paused: false,
                grant_keys,
            });
            if let Some(previous) = previous {
                previous.cancel.cancel();
            }
            *slot = Some(Active {
                id,
                gen,
                session,
                snapshot: None,
                typed: TypedLog::default(),
                grant,
            });
            Ok(())
        })
        .await
        .map_err(|_| InboundError::internal())??;
        log::info!("screen session started");
        Ok(json!({ "sessionId": session_id, "standingGrant": standing }))
    }

    async fn observe(
        &self,
        params: Value,
        denied_apps: &DeniedApps,
    ) -> Result<Value, InboundError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct P {
            session_id: String,
            image: bool,
            ax: bool,
        }
        let P {
            session_id,
            image,
            ax,
        } = parse(params)?;
        // The session's rules were built at start; a list that is no longer loaded still
        // refuses everything.
        self.rules(denied_apps)?;
        self.on_session(session_id, move |active| {
            active.snapshot = None;
            let obs = active
                .session
                .observe(ObserveRequest {
                    image,
                    ax,
                    ..ObserveRequest::default()
                })
                .map_err(screen_error)?;
            let id = format!("{}:{}", active.id, obs.snapshot_id);
            let image_json = obs.image.as_ref().map(|i| {
                json!({
                    "mime": "image/jpeg",
                    "base64": base64::engine::general_purpose::STANDARD.encode(&i.jpeg),
                    "width": i.width,
                    "height": i.height,
                    // Captured area in global points: maps node frames into image pixels.
                    "region": i.space.region,
                })
            });
            // Sizes only: never the image, the tree, a title or an address.
            log::debug!(
                "screen observed: image {} bytes, {} nodes",
                obs.image.as_ref().map_or(0, |i| i.jpeg.len()),
                obs.ax.as_ref().map_or(0, |a| a.nodes.len())
            );
            let result = json!({
                "snapshotId": id,
                "app": { "bundleId": obs.app.bundle_id, "name": obs.app.name },
                "windowTitle": obs.window_title.as_deref().map(clip_observe_text),
                "url": obs.url.as_deref().map(clip_observe_text),
                "masked": obs.masked,
                "source": obs.source,
                "localOnly": obs.local_only,
                "image": image_json,
                "ax": obs.ax.as_ref().map(|a| &a.nodes),
                "axTruncated": obs.ax.as_ref().is_some_and(|a| a.truncated),
            });
            active.snapshot = Some(SnapshotMeta {
                id,
                inner: obs.snapshot_id,
                app: obs.app,
                window_id: obs.window_id,
                window_title: obs.window_title,
                web_url: obs.web_url,
                ax_truncated: obs.ax.as_ref().is_some_and(|a| a.truncated),
                nodes: obs.ax.map(|a| a.nodes).unwrap_or_default(),
                image: obs.image,
            });
            Ok(result)
        })
        .await
    }

    /// An address checked by the session (https only, no userinfo, no local host, denied and
    /// sensitive pages refused), then opened: a catalog start ([`ifa_screen::is_catalog_start`])
    /// at once, any other address only with the owner's token for this exact address (the
    /// core's card, [`ScreenApi::describe_open_url`]). The snapshot is stale afterwards.
    async fn open_url(
        &self,
        params: Value,
        denied_apps: &DeniedApps,
        approvals: &Approvals,
    ) -> Result<Value, InboundError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct P {
            session_id: String,
            url: String,
            approval: Option<String>,
        }
        let P {
            session_id,
            url,
            approval,
        } = parse(params)?;
        self.rules(denied_apps)?;
        // An automation's granted session opens only an address on its grant's hosts, exactly
        // (catalog starts included); anything else ends the session.
        let outside = {
            let url = url.clone();
            self.on_session(session_id.clone(), move |active| {
                Ok(active.grant.as_ref().is_some_and(|g| {
                    !crate::credentials::https_host(&url)
                        .is_some_and(|h| g.keys.contains(&h.to_lowercase()))
                }))
            })
            .await?
        };
        if outside {
            self.shared.end(Some(&session_id));
            log::info!("automation session ended: address outside its grant opened");
            return Err(InboundError {
                code: SCREEN_PRIVACY,
                message: "adresse hors de l'envoi automatique".into(),
                data: Some(json!({ "reason": "outside_grant_app" })),
            });
        }
        if !ifa_screen::is_catalog_start(&url) {
            // Refused addresses are refused for what they are, before any token is spent.
            let checked = url.clone();
            self.on_session(session_id.clone(), move |active| {
                active
                    .session
                    .check_open_url(&checked)
                    .map(|_| ())
                    .map_err(screen_error)
            })
            .await?;
            let ok = approval
                .is_some_and(|t| approvals.consume(&t, open_url_digest(&url), Accept::AnyApproval));
            if !ok {
                return Err(InboundError::new(APPROVAL_REQUIRED, "approbation requise"));
            }
        }
        self.on_session(session_id, move |active| {
            active.snapshot = None;
            active.session.open_url(&url).map_err(screen_error)?;
            // Never the address: it may name a person or a search.
            log::info!("screen url opened");
            Ok(json!({ "ok": true }))
        })
        .await
    }

    async fn classify(&self, params: Value) -> Result<Value, InboundError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct P {
            session_id: String,
            snapshot_id: String,
            action: ScreenAction,
        }
        let P {
            session_id,
            snapshot_id,
            action,
        } = parse(params)?;
        check_action(&action)?;
        self.on_session(session_id, move |active| {
            let inner = active.snapshot(&snapshot_id)?.inner;
            let (risk, reason, node) = active
                .session
                .classify(inner, &action)
                .map_err(screen_error)?;
            Ok(json!({
                "risk": risk,
                "reason": reason.code,
                "targetLabel": node.map(|n| n.label),
            }))
        })
        .await
    }

    async fn act(&self, params: Value, approvals: &Approvals) -> Result<Value, InboundError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct P {
            session_id: String,
            snapshot_id: String,
            action: ScreenAction,
            declared_risk: Option<ActionRisk>,
            approval: Option<String>,
            #[serde(default)]
            pace: Option<PaceParam>,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        enum PaceParam {
            Human,
        }
        let P {
            session_id,
            snapshot_id,
            action,
            declared_risk,
            approval,
            pace,
        } = parse(params)?;
        let pace = match pace {
            Some(PaceParam::Human) => ifa_screen::TypingPace::HUMAN,
            None => ifa_screen::TypingPace::default(),
        };
        check_action(&action)?;
        let action = Arc::new(action);
        // 1. The core's own classification, raised to the declared risk (never lowered).
        let risk =
            {
                let (snapshot_id, action) = (snapshot_id.clone(), action.clone());
                self.on_session(session_id.clone(), move |active| {
                    let meta = active.snapshot(&snapshot_id)?;
                    // An automation's session acts only in the app its grant covers.
                    if active.grant.as_ref().is_some_and(|g| {
                        !crate::grants::key_matches(&g.keys, &meta.app, &meta.web_url)
                    }) {
                        return Ok(None);
                    }
                    let c = active
                        .session
                        .classify_full(meta.inner, &action)
                        .map_err(screen_error)?;
                    // Nor on the browser itself: typed navigation would bypass the host check.
                    if active.grant.as_ref().is_some_and(|g| {
                        crate::grants::browser_chrome_act(
                            &g.keys,
                            &meta.app,
                            &action,
                            c.target.as_ref(),
                            active.session.focused_page_host(meta.inner).as_deref(),
                        )
                    }) {
                        return Ok(None);
                    }
                    let field = c.target.or(c.focused).map(|n| (n.role, n.frame));
                    Ok(Some((c.risk, c.reason.code, field)))
                })
                .await?
            };
        let Some((risk, reason, field)) = risk else {
            self.shared.end(Some(&session_id));
            log::info!("automation session ended: action outside its grant's app");
            return Err(InboundError {
                code: SCREEN_PRIVACY,
                message: "action hors de l'application de l'envoi automatique".into(),
                data: Some(json!({ "reason": "outside_grant_app" })),
            });
        };
        let approved = raise(risk, declared_risk.unwrap_or(ActionRisk::Navigate));
        // 2. Token bound to this snapshot and this exact action, consumed before acting.
        if let Some(accept) = required_approval(approved) {
            let digest = act_digest(&snapshot_id, &action);
            let ok = approval.is_some_and(|t| approvals.consume(&t, digest, accept));
            if !ok {
                return Err(InboundError::new(APPROVAL_REQUIRED, "approbation requise"));
            }
        }
        // 3. The session reclassifies right before executing and refuses anything riskier.
        self.on_session_input(session_id, move |active| {
            let meta = active.snapshot(&snapshot_id)?;
            let (inner, window) = (meta.inner, meta.window_id);
            let result = active.session.act_paced(inner, &action, approved, pace);
            match (action.as_ref(), &result) {
                (ScreenAction::Type { text, .. }, Ok(_)) => active.typed.push(window, text, field),
                // Part of the text may have been typed.
                (ScreenAction::Type { .. }, Err(_)) => active.typed.mark_unlogged(window),
                // A character, Space, paste, delete or drop: the field changed unseen.
                (ScreenAction::Key { .. } | ScreenAction::Drag { .. }, _)
                    if risk > ActionRisk::Navigate =>
                {
                    active.typed.mark_unlogged(window)
                }
                _ => {}
            }
            if result.is_ok() && risk >= ActionRisk::Consequential && SEND_REASONS.contains(&reason)
            {
                active.typed.sent(window);
            }
            let outcome = result.map_err(screen_error)?;
            Ok(json!({
                "changed": outcome.change.changed,
                "globalRatio": outcome.change.global_ratio,
                "localRatio": outcome.change.local_ratio,
            }))
        })
        .await
    }

    /// Text, digest, risk and preview source of the confirmation of `screen.act` with
    /// `params` (`{snapshotId, action, declaredRisk?}`), from the core's own classification of
    /// the current snapshot. `wait`: wait for a running action instead of refusing. Blocks the
    /// thread (accessibility reads). A drag whose source cannot be read is not describable.
    pub fn describe_act(&self, params: Value, wait: bool) -> Result<ScreenDescribed, InboundError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct P {
            snapshot_id: String,
            action: ScreenAction,
            declared_risk: Option<ActionRisk>,
        }
        let P {
            snapshot_id,
            action,
            declared_risk,
        } = parse(params)?;
        check_action(&action)?;
        let guard = if wait {
            lock(&self.shared.slot)
        } else {
            match self.shared.slot.try_lock() {
                Ok(g) => g,
                Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) => {
                    return Err(stale("session d'écran occupée"))
                }
            }
        };
        let active = guard
            .as_ref()
            .ok_or_else(|| stale("session d'écran terminée ou inconnue"))?;
        let meta = active.snapshot(&snapshot_id)?;
        let c = active
            .session
            .classify_full(meta.inner, &action)
            .map_err(screen_error)?;
        if matches!(action, ScreenAction::Drag { .. }) && c.source.is_none() {
            return Err(stale("source du glisser illisible"));
        }
        let text = confirmation_text(&action, &c, &meta.app);
        // What the send would send: the live value of the focused field of a known window. A
        // typing action aimed at another field than the focused one is not verifiable.
        let aims_elsewhere = matches!(
            action,
            ScreenAction::Type {
                target: Some(_),
                ..
            }
        ) && !matches!((&c.target, &c.focused), (Some(t), Some(f)) if t.role == f.role && t.frame == f.frame);
        // To whom, and whether the focused field is what the send submits: the button must sit
        // in the same compose or chat region; Enter sends the focused field itself.
        let target = match action {
            ScreenAction::Click { .. } | ScreenAction::Drag { .. } => c.target.as_ref(),
            _ => None,
        };
        let context = meta
            .window_id
            .filter(|_| !aims_elsewhere)
            .map(|_| active.session.send_context(meta.inner, target));
        let (mut message, recipients, field) =
            context.map_or((None, None, None), |c| (c.message, c.recipients, c.field));
        // The focus moved since the last typed text: the focused field may not be the message.
        let typed_field = active
            .typed
            .get(meta.window_id)
            .and_then(|l| l.field.as_ref());
        if let Some((role, frame)) = typed_field {
            if !field.is_some_and(|(r, f)| &r == role && same_frame(&f, frame)) {
                message = None;
            }
        }
        let send = send_card(
            &action,
            &c,
            &meta.app,
            meta.window_title.as_deref(),
            message.as_deref().map(String::as_str),
            recipients.as_ref(),
            &active.typed,
            meta.window_id,
        );
        let preview = meta.image.as_ref().map(|image| PreviewSource {
            points: preview_points(&action, &c, image),
            image: image.clone(),
        });
        Ok(ScreenDescribed {
            described: Described {
                text,
                digest: act_digest(&snapshot_id, &action),
            },
            risk: raise(c.risk, declared_risk.unwrap_or(ActionRisk::Navigate)),
            preview,
            send,
        })
    }
}

/// Digest of opening this exact address.
pub fn open_url_digest(url: &str) -> ActionDigest {
    action_digest("screen.open_url", &json!({ "url": url }))
}

impl ScreenApi {
    /// Card of `screen.open_url` with `params` (`{url}`): the full address that opens (host in
    /// punycode), written by the core, once the running session's checks pass (a refused
    /// address gets no card). The token covers the address as sent.
    pub fn describe_open_url(&self, params: Value) -> Result<Described, InboundError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct P {
            url: String,
        }
        let P { url } = parse(params)?;
        let guard = match self.shared.slot.try_lock() {
            Ok(g) => g,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                return Err(stale("session d'écran occupée"))
            }
        };
        let active = guard
            .as_ref()
            .ok_or_else(|| stale("session d'écran terminée ou inconnue"))?;
        let opened = active.session.check_open_url(&url).map_err(screen_error)?;
        // Printable ASCII already; checked again so the card can never differ from what opens.
        if protected::display_text(&opened, usize::MAX) != opened {
            return Err(invalid_params());
        }
        Ok(Described {
            text: format!("Ifa veut ouvrir cette adresse dans votre navigateur : {opened}"),
            digest: open_url_digest(&url),
        })
    }
}

/// What a node shows, from the core's classification: label, else a secondary label.
fn node_label(node: Option<&AxNode>) -> Option<String> {
    let node = node?;
    std::iter::once(&node.label)
        .chain(&node.alt_labels)
        .map(|l| protected::display_text(l, usize::MAX))
        .find(|l| !l.trim().is_empty())
}

/// `« label »`, or « un élément sans nom ».
fn quoted(node: Option<&AxNode>) -> String {
    node_label(node).map_or_else(|| "un élément sans nom".into(), |l| format!("« {l} »"))
}

/// Shortcut shown to the owner, rebuilt from its parsed form (`⌘⇧T`, `Entrée`).
fn shortcut_text(keys: &str) -> String {
    let Ok(s) = ifa_screen::parse_shortcut(keys) else {
        return "une touche".into();
    };
    let mut out = String::new();
    for (on, sym) in [
        (s.mods.ctrl, "⌃"),
        (s.mods.alt, "⌥"),
        (s.mods.shift, "⇧"),
        (s.mods.cmd, "⌘"),
    ] {
        if on {
            out.push_str(sym);
        }
    }
    let key = match s.key {
        KeyName::Char(c) => c.to_uppercase().to_string(),
        KeyName::Return => "Entrée".into(),
        KeyName::Tab => "Tab".into(),
        KeyName::Escape => "Échap".into(),
        KeyName::Delete => "Retour arrière".into(),
        KeyName::ForwardDelete => "Suppr".into(),
        KeyName::Up => "↑".into(),
        KeyName::Down => "↓".into(),
        KeyName::Left => "←".into(),
        KeyName::Right => "→".into(),
        KeyName::Home => "Début".into(),
        KeyName::End => "Fin".into(),
        KeyName::PageUp => "Page précédente".into(),
        KeyName::PageDown => "Page suivante".into(),
        KeyName::Space => "Espace".into(),
        KeyName::F(n) => format!("F{n}"),
    };
    protected::display_text(&format!("{out}{key}"), 40)
}

/// « Ifa veut <verbe> « <libellé> » dans <app> », written by the core from its own reading
/// of the screen: labels of the target (drag: source and drop target; typing and keys: the
/// field, else the focused one) and the name of the frontmost app. Nothing written by the
/// brain is reused (typed text is only counted). At most `TEXT_MAX_CHARS`.
pub fn confirmation_text(action: &ScreenAction, c: &Classification, app: &AppInfo) -> String {
    let app_name = protected::display_text(&app.name, usize::MAX);
    let field = c.target.as_ref().or(c.focused.as_ref());
    let text = match action {
        ScreenAction::Click { count, button, .. } => match node_label(c.target.as_ref()) {
            Some(label) => {
                let verb = match (count, button) {
                    (2.., _) => "double-cliquer sur",
                    (_, ifa_screen::MouseButton::Right) => "faire un clic droit sur",
                    _ => "cliquer sur",
                };
                protected::fit(
                    &format!("Ifa veut {verb} « {{}} » dans {{}}"),
                    &[label, app_name],
                )
            }
            None => protected::fit(
                "Ifa veut cliquer sur un endroit sans libellé dans {}",
                &[app_name],
            ),
        },
        ScreenAction::Type { text, .. } => {
            let n = text.chars().count();
            let what = if n == 1 {
                "1 caractère".to_string()
            } else {
                format!("{n} caractères")
            };
            let field = node_label(field).unwrap_or_else(|| "le champ actif".into());
            protected::fit(
                &format!("Ifa veut écrire {what} dans « {{}} » ({{}})"),
                &[field, app_name],
            )
        }
        ScreenAction::Key { keys } => match node_label(field) {
            Some(label) => protected::fit(
                "Ifa veut appuyer sur {} dans « {} » ({})",
                &[shortcut_text(keys), label, app_name],
            ),
            None => protected::fit(
                "Ifa veut appuyer sur {} dans {}",
                &[shortcut_text(keys), app_name],
            ),
        },
        ScreenAction::Drag { .. } => protected::fit(
            "Ifa veut glisser {} vers {} dans {}",
            &[
                quoted(c.source.as_ref()),
                quoted(c.target.as_ref()),
                app_name,
            ],
        ),
        ScreenAction::Scroll { .. } => protected::fit("Ifa veut faire défiler {}", &[app_name]),
        ScreenAction::Wait { .. } => protected::fit("Ifa veut attendre dans {}", &[app_name]),
    };
    protected::display_text(&text, protected::TEXT_MAX_CHARS)
}

/// Send card of an action whose reason sends what was typed ([`SEND_REASONS`]): where it
/// happens (app and window title), who receives it (`recipients`, `None`: « destinataire non
/// vérifiable ») and the mail's `subject`, the live value of the field that will be sent
/// (`message`, `None`: « contenu non vérifiable »), then each text the core typed in this window (`typed`)
/// and, for a typing action, its own text (`pending`), sharing [`TYPED_SHOWN_TOTAL_CHARS`].
/// Nothing is dropped or cut silently: an elided or cleaned text has `complete: false` and its
/// full length in `chars`, texts no longer kept are counted in `omitted`, and input the log did
/// not see sets `unlogged`. Any of these, or an unverifiable message or recipient, makes the card
/// click-only.
#[allow(clippy::too_many_arguments)] // each part of the card comes from a different reading
fn send_card(
    action: &ScreenAction,
    c: &Classification,
    app: &AppInfo,
    window_title: Option<&str>,
    message: Option<&str>,
    recipients: Option<&ifa_screen::SendRecipients>,
    typed: &TypedLog,
    window: Option<u32>,
) -> Option<SendCard> {
    if c.risk < ActionRisk::Consequential || !SEND_REASONS.contains(&c.reason.code) {
        return None;
    }
    let log = typed.get(window);
    let omitted = log.map_or(0, |l| l.omitted);
    let unlogged = typed.lost || log.is_some_and(|l| l.unlogged);
    let pending = match action {
        ScreenAction::Type { text, .. } => Some(text.as_str()),
        _ => None,
    };
    let entries: Vec<(&str, &str)> = log
        .into_iter()
        .flat_map(|l| l.texts.iter())
        .map(|t| ("typed", t.as_str()))
        .chain(pending.map(|t| ("pending", t)))
        .collect();
    let each = TYPED_SHOWN_MAX_CHARS.min(TYPED_SHOWN_TOTAL_CHARS / entries.len().max(1));
    let mut complete = omitted == 0 && !unlogged && message.is_some() && recipients.is_some();
    let mut shown = |t: &str, max: usize| {
        // A line break typed is a key press: shown as such, not dropped. A literal ⏎ would
        // look the same, so a text holding one is never whole.
        let t_shown = zeroize::Zeroizing::new(t.replace('\n', "⏎"));
        let text = zeroize::Zeroizing::new(protected::display_text(&t_shown, max));
        let whole = *text == *t_shown && !t.contains('⏎');
        complete &= whole;
        json!({ "text": text.as_str(), "chars": t.chars().count(), "complete": whole })
    };
    let message = message.map(|m| shown(m, MESSAGE_SHOWN_MAX_CHARS));
    let items: Vec<Value> = entries
        .into_iter()
        .map(|(kind, t)| {
            let mut item = shown(t, each);
            item["kind"] = json!(kind);
            item
        })
        .collect();
    let title = window_title
        .map(|t| protected::display_text(t, 120))
        .filter(|t| !t.trim().is_empty());
    // Who receives it, each as plain text; a cleaned, cut or dropped one is not whole.
    if recipients.is_some_and(|r| r.recipients.len() > RECIPIENTS_SHOWN) {
        complete = false;
    }
    let mut whole = |t: &str| {
        let shown = protected::display_text(t, RECIPIENT_SHOWN_MAX_CHARS);
        complete &= shown == t;
        shown
    };
    let to = recipients.map(|r| {
        r.recipients
            .iter()
            .take(RECIPIENTS_SHOWN)
            .map(|p| json!({ "field": p.field.as_str(), "text": whole(&p.text) }))
            .collect::<Vec<_>>()
    });
    let subject = recipients
        .and_then(|r| r.subject.as_deref())
        .map(&mut whole);
    Some(SendCard {
        fields: json!({
            "place": { "app": protected::display_text(&app.name, 60), "title": title },
            "recipients": to,
            "subject": subject,
            "typed": { "message": message, "items": items, "omitted": omitted, "unlogged": unlogged },
        }),
        complete,
    })
}

/// Same frame within a point on each edge.
pub(crate) fn same_frame(a: &Rect, b: &Rect) -> bool {
    [(a.x, b.x), (a.y, b.y), (a.w, b.w), (a.h, b.h)]
        .iter()
        .all(|(p, q)| (p - q).abs() <= 1.0)
}

/// Centre of `node` in pixels of the snapshot image.
fn node_px(node: &AxNode, image: &PreparedImage) -> Option<Point> {
    let center = node.frame.center();
    let r = image.space.region;
    (r.w > 0.0 && r.h > 0.0).then(|| Point {
        x: (center.x - r.x) * f64::from(image.width) / r.w,
        y: (center.y - r.y) * f64::from(image.height) / r.h,
    })
}

/// A target in pixels of the snapshot image: the point itself, else the node's centre.
fn target_px(t: Option<&Target>, node: Option<&AxNode>, image: &PreparedImage) -> Option<Point> {
    match t {
        Some(Target::Point { x, y }) => Some(Point { x: *x, y: *y }),
        _ => node.and_then(|n| node_px(n, image)),
    }
}

/// Points the preview must show: the target (drag: source, then drop target; typing and
/// keys without a target: the focused field).
fn preview_points(action: &ScreenAction, c: &Classification, image: &PreparedImage) -> Vec<Point> {
    let points = match action {
        ScreenAction::Drag { from, to } => vec![
            target_px(Some(from), c.source.as_ref(), image),
            target_px(Some(to), c.target.as_ref(), image),
        ],
        ScreenAction::Click { target, .. } => {
            vec![target_px(Some(target), c.target.as_ref(), image)]
        }
        ScreenAction::Type { target, .. } => vec![target_px(
            target.as_ref(),
            c.target.as_ref().or(c.focused.as_ref()),
            image,
        )],
        ScreenAction::Key { .. } => vec![c.focused.as_ref().and_then(|n| node_px(n, image))],
        ScreenAction::Scroll { target, .. } => vec![target_px(target.as_ref(), None, image)],
        ScreenAction::Wait { .. } => vec![],
    };
    points
        .into_iter()
        .flatten()
        .filter(|p| p.x.is_finite() && p.y.is_finite())
        .collect()
}

/// JPEG crop of [`PREVIEW_W_PT`] × [`PREVIEW_H_PT`] points from the masked snapshot image:
/// around both points when they fit in it, else around the first (a drag's source); the
/// image centre when there is none.
fn preview(image: &PreparedImage, points: &[Point]) -> Option<Value> {
    let decoded = image::load_from_memory_with_format(&image.jpeg, image::ImageFormat::Jpeg)
        .ok()?
        .to_rgb8();
    let (w, h) = decoded.dimensions();
    let r = image.space.region;
    let (px_per_pt_x, px_per_pt_y) = if r.w > 0.0 && r.h > 0.0 {
        (f64::from(w) / r.w, f64::from(h) / r.h)
    } else {
        (1.0, 1.0)
    };
    let crop_w = ((PREVIEW_W_PT * px_per_pt_x).round() as u32).clamp(1, w);
    let crop_h = ((PREVIEW_H_PT * px_per_pt_y).round() as u32).clamp(1, h);
    let c = match points {
        [] => Point {
            x: f64::from(w) / 2.0,
            y: f64::from(h) / 2.0,
        },
        [a, b, ..]
            if (a.x - b.x).abs() <= f64::from(crop_w) && (a.y - b.y).abs() <= f64::from(crop_h) =>
        {
            Point {
                x: (a.x + b.x) / 2.0,
                y: (a.y + b.y) / 2.0,
            }
        }
        [a, ..] => *a,
    };
    let left = (c.x - f64::from(crop_w) / 2.0).clamp(0.0, f64::from(w - crop_w)) as u32;
    let top = (c.y - f64::from(crop_h) / 2.0).clamp(0.0, f64::from(h - crop_h)) as u32;
    let crop = image::imageops::crop_imm(&decoded, left, top, crop_w, crop_h).to_image();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, PREVIEW_QUALITY)
        .encode_image(&crop)
        .ok()?;
    Some(json!({
        "mime": "image/jpeg",
        "base64": base64::engine::general_purpose::STANDARD.encode(&out),
    }))
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Mutex as StdMutex;
    use std::time::{Duration, Instant};

    use ifa_screen::fakes::{FakeRequester, FakeScreen, FAKE_IFA_PID};
    use ifa_screen::{AxAttrs, InputEvent, PermissionState, Rect};
    use ifa_vault::MemoryVault;
    use zeroize::Zeroizing;

    use super::*;
    use crate::brain::InboundHandler;
    use crate::core_api::{CoreApi, UiEvent};

    /// Touch ID simulated: answers `accept`, records the prompt texts.
    pub(crate) struct FakeBio {
        pub(crate) accept: std::sync::atomic::AtomicBool,
        pub(crate) reasons: StdMutex<Vec<String>>,
    }

    impl ifa_platform::BiometricUnlock for FakeBio {
        fn authenticate(&self, reason: &str) -> ifa_platform::Result<bool> {
            self.reasons.lock().unwrap().push(reason.to_string());
            Ok(self.accept.load(Ordering::SeqCst))
        }
    }

    /// Called by the backends factory, between the rules check and the session install.
    type Hook = Arc<StdMutex<Option<Box<dyn Fn() + Send>>>>;

    pub(crate) struct Harness {
        pub(crate) api: CoreApi,
        hook: Hook,
        pub(crate) screen: Arc<FakeScreen>,
        pub(crate) bio: Arc<FakeBio>,
        pub(crate) ui: Arc<StdMutex<Vec<Value>>>,
        pub(crate) brain: Arc<StdMutex<Vec<(&'static str, Value)>>>,
        pub(crate) _dir: tempfile::TempDir,
    }

    #[test]
    fn zone_setup_requires_the_brain_list() {
        let h = harness();
        // A malformed list is refused, never skipped.
        assert!(h.api.zone_setup(json!({ "nope": 1 })).is_err());
        assert!(h.api.zone_setup(json!([{ "source": "x" }])).is_err());
        // The brain's local app joins the core's own rules.
        let apps = json!([{ "source": "gmail", "bundles": ["com.google.Gmail"], "hosts": [], "names": [], "access": "refuse" }]);
        let (_, rules) = h.api.zone_setup(apps).unwrap();
        assert!(rules.sensitive.iter().any(|r| r.source == "gmail"));
        assert!(rules.sensitive.iter().any(|r| r.source == "whatsapp"));
    }

    /// Core with a simulated screen, empty denied lists (files absent) and Touch ID that
    /// accepts.
    pub(crate) fn harness() -> Harness {
        harness_with(|dir| (dir.join("apps.json"), dir.join("sites.json")))
    }

    /// Signals of an unlocked Mac (no screen session starts while it is locked or unknown).
    pub(crate) fn unlocked() -> Arc<ifa_platform::FakeSignals> {
        let signals = Arc::new(ifa_platform::FakeSignals::default());
        *signals.locked.lock().unwrap() = Some(false);
        signals
    }

    fn harness_with(files: impl FnOnce(&std::path::Path) -> (PathBuf, PathBuf)) -> Harness {
        let dir = tempfile::tempdir().unwrap();
        let (apps, sites) = files(dir.path());
        let screen = Arc::new(FakeScreen::new());
        let bio = Arc::new(FakeBio {
            accept: std::sync::atomic::AtomicBool::new(true),
            reasons: StdMutex::new(Vec::new()),
        });
        let hook: Hook = Arc::default();
        let factory: BackendsFactory = {
            let (screen, hook) = (screen.clone(), hook.clone());
            Arc::new(move || {
                if let Some(f) = hook.lock().unwrap().as_ref() {
                    f();
                }
                Ok(screen.backends())
            })
        };
        let screen_api = ScreenApi::new(
            factory,
            screen.permissions.clone(),
            Arc::new(FakeRequester::default()),
        )
        .with_own_pid(FAKE_IFA_PID)
        .with_denied_sites_file(sites)
        .with_credentials_file(dir.path().join("credentials.json"))
        .with_grants_file(dir.path().join(crate::grants::FILE_NAME))
        .with_owner_sources_file(dir.path().join(crate::owner_sources::FILE_NAME));
        let api = CoreApi::with_platform(
            Arc::new(MemoryVault::new()),
            Arc::new(crate::core_api::tests::FakeSystem::default()),
            bio.clone(),
            Arc::new(ifa_platform::BasicHardware),
        )
        .with_denied_apps_file(apps)
        .with_signals(unlocked())
        .with_screen(screen_api);
        let ui = Arc::new(StdMutex::new(Vec::new()));
        {
            let ui = ui.clone();
            api.set_ui_sink(Box::new(move |kind, ev| {
                if matches!(
                    kind,
                    UiEvent::Agent
                        | UiEvent::AgentPreview
                        | UiEvent::FillRequest
                        | UiEvent::GrantRequest
                        | UiEvent::ScreenInput
                ) {
                    ui.lock().unwrap().push(ev);
                }
            }));
        }
        let brain = Arc::new(StdMutex::new(Vec::new()));
        {
            let brain = brain.clone();
            api.screen()
                .set_brain_notifier(Box::new(move |m, p| brain.lock().unwrap().push((m, p))));
        }
        Harness {
            api,
            hook,
            screen,
            bio,
            ui,
            brain,
            _dir: dir,
        }
    }

    impl Harness {
        pub(crate) async fn call(
            &self,
            method: &str,
            params: Value,
        ) -> Result<Value, InboundError> {
            self.api.request(method, params).await
        }

        pub(crate) async fn start(&self) -> String {
            self.start_turn("t1").await.unwrap()
        }

        pub(crate) async fn start_turn(&self, turn: &str) -> Result<String, InboundError> {
            // The agent runs this turn.
            self.api.notify(
                "agent.event",
                json!({ "kind": "state", "state": "acting", "turnId": turn }),
            );
            let r = self
                .call("screen.session.start", json!({ "turnId": turn }))
                .await?;
            Ok(r["sessionId"].as_str().unwrap().to_string())
        }

        /// Waits (up to 5 s) for the mouse watch to stop: sessions interrupted from it are
        /// dropped on a thread.
        async fn watch_stopped(&self) -> bool {
            for _ in 0..500 {
                if !self.screen.watch.is_watching() {
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            false
        }

        pub(crate) async fn observe(&self, session: &str) -> Value {
            self.call(
                "screen.observe",
                json!({ "sessionId": session, "image": true, "ax": true }),
            )
            .await
            .unwrap()
        }

        /// Asks the bubble to confirm `screen.act` and clicks « Confirmer »: the core's token.
        fn click_token(&self, request_id: &str, snapshot: &str, action: &Value) -> String {
            self.api
                .notify("agent.event", confirm_event(request_id, snapshot, action));
            let answer = self
                .api
                .answer_confirm_at(request_id, true, Instant::now() + Duration::from_secs(1))
                .unwrap();
            answer["approval"].as_str().unwrap().to_string()
        }

        pub(crate) fn relabel_send(&self, title: &str) {
            self.screen.ax.set_attrs(
                self.screen.refs.send,
                AxAttrs {
                    role: "AXButton".into(),
                    title: Some(title.into()),
                    frame: Some(Rect::new(120.0, 560.0, 100.0, 30.0)),
                    enabled: true,
                    actions: vec!["AXPress".into()],
                    ..AxAttrs::default()
                },
            );
        }

        /// UI event matching `f`, waiting up to 5 s (previews render on a blocking thread).
        pub(crate) async fn ui_event(&self, f: impl Fn(&Value) -> bool) -> Value {
            for _ in 0..500 {
                if let Some(ev) = self.ui.lock().unwrap().iter().find(|e| f(e)) {
                    return ev.clone();
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("no such UI event");
        }

        fn nothing_posted(&self) -> bool {
            self.screen.ax.pressed().is_empty()
                && self
                    .screen
                    .poster
                    .events()
                    .iter()
                    .all(|e| matches!(e, InputEvent::Sleep(_)))
        }
    }

    pub(crate) fn confirm_event(request_id: &str, snapshot: &str, action: &Value) -> Value {
        json!({
            "kind": "confirm",
            "turnId": "t1",
            "requestId": request_id,
            "tool": "computer_use",
            "summary": "texte du cerveau",
            "risk": "read",
            "untrusted": true,
            "expiresAt": 0,
            "preview": { "mime": "image/jpeg", "base64": "dHJ1Y3TDqWU=" },
            "action": { "tool": "screen.act", "params": { "snapshotId": snapshot, "action": action } },
        })
    }

    pub(crate) fn node_id(obs: &Value, label: &str) -> u64 {
        obs["ax"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["label"] == label)
            .unwrap_or_else(|| panic!("no node {label}"))["id"]
            .as_u64()
            .unwrap()
    }

    pub(crate) fn press(id: u64) -> Value {
        json!({ "kind": "click", "target": { "kind": "element", "id": id }, "button": "left", "count": 1 })
    }

    pub(crate) fn act_params(session: &str, obs: &Value, action: &Value) -> Value {
        json!({ "sessionId": session, "snapshotId": obs["snapshotId"], "action": action })
    }

    #[tokio::test]
    async fn observe_clips_huge_title_and_url() {
        let h = harness();
        let mut wins = h.screen.windows.windows.lock().unwrap().clone();
        let huge = "é".repeat(1_000_000);
        wins.iter_mut().find(|w| w.id == 1).unwrap().title = Some(huge.clone());
        h.screen.windows.set_windows(wins);
        h.screen.windows.set_url(ifa_screen::WebUrl::Url(format!(
            "https://example.com/{huge}"
        )));
        let session = h.start().await;
        let obs = h.observe(&session).await;
        let title = obs["windowTitle"].as_str().unwrap();
        let url = obs["url"].as_str().unwrap();
        assert_eq!(title.chars().count(), OBSERVE_TEXT_MAX_CHARS);
        assert_eq!(url.chars().count(), OBSERVE_TEXT_MAX_CHARS);
        assert!(url.starts_with("https://example.com/é"));
        // Even with an image at its maximum size, the response fits in one message.
        let image_b64 = obs["image"]["base64"].as_str().unwrap().len();
        let max_b64 = ifa_screen::MAX_IMAGE_BYTES.div_ceil(3) * 4;
        let total = serde_json::to_vec(&obs).unwrap().len() - image_b64 + max_b64;
        assert!(total <= crate::brain::client::MAX_MESSAGE_BYTES, "{total}");
    }

    #[tokio::test]
    async fn observe_routes_to_fake_screen() {
        let h = harness();
        let session = h.start().await;
        assert!(h.screen.watch.is_watching());
        let obs = h.observe(&session).await;
        assert!(obs["snapshotId"]
            .as_str()
            .unwrap()
            .starts_with(&format!("{session}:")));
        assert_eq!(obs["app"]["name"], "Éditeur");
        assert_eq!(obs["app"]["bundleId"], "org.exemple.editeur");
        assert_eq!(obs["windowTitle"], "Notes");
        assert_eq!(obs["image"]["mime"], "image/jpeg");
        let jpeg = base64::engine::general_purpose::STANDARD
            .decode(obs["image"]["base64"].as_str().unwrap())
            .unwrap();
        assert!(jpeg.starts_with(&[0xFF, 0xD8]));
        assert!(jpeg.len() <= ifa_screen::MAX_IMAGE_BYTES);
        // The captured region, in points: the brain maps node frames into image pixels.
        let w = FakeScreen::WINDOW;
        assert_eq!(
            obs["image"]["region"],
            json!({ "x": w.x, "y": w.y, "w": w.w, "h": w.h })
        );
        assert_eq!(obs["axTruncated"], false);
        assert_eq!(obs["source"], Value::Null);
        assert_eq!(obs["localOnly"], false);
        let send = node_id(&obs, "Envoyer");
        // The password node never carries a value.
        let secure = obs["ax"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["secure"] == true)
            .unwrap();
        assert!(secure["value"].is_null());

        let classified = h
            .call("screen.classify", act_params(&session, &obs, &press(send)))
            .await
            .unwrap();
        assert_eq!(
            classified,
            json!({ "risk": "consequential", "reason": "send", "targetLabel": "Envoyer" })
        );

        // A snapshot of another (or no) session is stale.
        let err = h
            .call(
                "screen.observe",
                json!({ "sessionId": "other", "image": false, "ax": true }),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, SCREEN_STALE);
        let err = h
            .call(
                "screen.classify",
                json!({ "sessionId": session, "snapshotId": "x:1", "action": press(send) }),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, SCREEN_STALE);
    }

    fn notes_app(access: &str) -> Value {
        json!({
            "source": "notes",
            "bundles": ["org.exemple.editeur"],
            "hosts": ["notes.example.com"],
            "names": ["Carnet"],
            "access": access,
        })
    }

    async fn start_with(h: &Harness, extra: Value) -> Result<String, InboundError> {
        h.api.notify(
            "agent.event",
            json!({ "kind": "state", "state": "acting", "turnId": "t1" }),
        );
        let mut params = json!({ "turnId": "t1" });
        params
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let r = h.call("screen.session.start", params).await?;
        Ok(r["sessionId"].as_str().unwrap().to_string())
    }

    #[tokio::test]
    async fn session_apps_tag_or_refuse_observations() {
        let h = harness();
        let session = start_with(&h, json!({ "apps": [notes_app("local")] }))
            .await
            .unwrap();
        let obs = h.observe(&session).await;
        assert_eq!(obs["source"], "notes");
        assert_eq!(obs["localOnly"], true);

        let h = harness();
        let session = start_with(&h, json!({ "apps": [notes_app("refuse")] }))
            .await
            .unwrap();
        let err = h
            .call(
                "screen.observe",
                json!({ "sessionId": session, "image": true, "ax": true }),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, SCREEN_PRIVACY);
        assert!(h.screen.capture.requests().is_empty());
    }

    #[tokio::test]
    async fn session_apps_bounds_checked() {
        let h = harness();
        let with = |patch: Value| {
            let mut app = notes_app("local");
            app.as_object_mut()
                .unwrap()
                .extend(patch.as_object().unwrap().clone());
            json!({ "apps": [app] })
        };
        let many: Vec<Value> = (0..17).map(|_| notes_app("local")).collect();
        for extra in [
            json!({ "apps": many }),
            with(json!({ "bundles": ["org exemple"] })),
            with(json!({ "bundles": vec!["a.b"; 9] })),
            with(json!({ "hosts": ["Notes.example.com"] })),
            with(json!({ "hosts": ["https://notes.example.com/"] })),
            with(json!({ "hosts": [".example.com"] })),
            with(json!({ "names": [""] })),
            with(json!({ "names": ["x".repeat(41)] })),
            with(json!({ "source": "Notes" })),
            with(json!({ "access": "online" })),
            with(json!({ "extra": true })),
            json!({ "restoreFront": "yes" }),
        ] {
            let err = start_with(&h, extra.clone()).await.unwrap_err();
            assert_eq!(err.code, -32602, "{extra}");
        }
        let sixteen: Vec<Value> = (0..16).map(|_| notes_app("local")).collect();
        assert!(
            start_with(&h, json!({ "apps": sixteen, "restoreFront": false }))
                .await
                .is_ok()
        );
    }

    fn put_other_in_front(h: &Harness) {
        h.screen.windows.set_frontmost(Some(ifa_screen::AppInfo {
            pid: 210,
            bundle_id: Some("org.exemple.tableur".into()),
            name: "Tableur".into(),
        }));
    }

    #[tokio::test]
    async fn session_restores_the_front_app() {
        // Asked at the start and at a normal end of the live session: brought back.
        let h = harness();
        let session = start_with(&h, json!({ "restoreFront": true }))
            .await
            .unwrap();
        put_other_in_front(&h);
        h.call(
            "screen.session.end",
            json!({ "sessionId": session, "restoreFront": true }),
        )
        .await
        .unwrap();
        assert!(h.watch_stopped().await);
        assert_eq!(h.screen.windows.activated(), [FakeScreen::EDITOR_PID]);
    }

    #[tokio::test]
    async fn session_end_restores_front_only_when_asked() {
        // An end without the opt-in (e.g. after a brain error): left alone.
        let h = harness();
        let session = start_with(&h, json!({ "restoreFront": true }))
            .await
            .unwrap();
        put_other_in_front(&h);
        h.call("screen.session.end", json!({ "sessionId": session }))
            .await
            .unwrap();
        assert!(h.watch_stopped().await);
        assert!(h.screen.windows.activated().is_empty());
        // Interrupted by the owner, then ended with the opt-in: left alone.
        let h = harness();
        let session = start_with(&h, json!({ "restoreFront": true }))
            .await
            .unwrap();
        put_other_in_front(&h);
        h.screen.watch.interrupt();
        h.call(
            "screen.session.end",
            json!({ "sessionId": session, "restoreFront": true }),
        )
        .await
        .unwrap();
        assert!(h.watch_stopped().await);
        assert!(h.screen.windows.activated().is_empty());
        // Replaced by a new session: left alone.
        let h = harness();
        let first = start_with(&h, json!({ "restoreFront": true }))
            .await
            .unwrap();
        put_other_in_front(&h);
        let second = start_with(&h, json!({ "restoreFront": true }))
            .await
            .unwrap();
        h.call(
            "screen.session.end",
            json!({ "sessionId": first, "restoreFront": true }),
        )
        .await
        .unwrap();
        // Then « Fa, stop » (the owner went back to the editor): left alone.
        h.screen.windows.set_frontmost(Some(FakeScreen::editor()));
        h.api.screen().stop(Some("t1"));
        h.call(
            "screen.session.end",
            json!({ "sessionId": second, "restoreFront": true }),
        )
        .await
        .unwrap();
        assert!(h.watch_stopped().await);
        assert!(h.screen.windows.activated().is_empty());
        let err = h
            .call(
                "screen.session.end",
                json!({ "sessionId": second, "restoreFront": "yes" }),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, -32602);
    }

    #[tokio::test]
    async fn core_keeps_whatsapp_local_by_default() {
        let whatsapp_front = |h: &Harness| {
            h.screen.windows.set_frontmost(Some(ifa_screen::AppInfo {
                pid: FakeScreen::EDITOR_PID,
                bundle_id: Some("net.whatsapp.WhatsApp".into()),
                name: "WhatsApp".into(),
            }));
        };
        // The brain sends no rule, or another one: WhatsApp stays local-only.
        for extra in [json!({}), json!({ "apps": [notes_app("local")] })] {
            let h = harness();
            whatsapp_front(&h);
            let session = start_with(&h, extra).await.unwrap();
            let obs = h.observe(&session).await;
            assert_eq!(obs["source"], "whatsapp");
            assert_eq!(obs["localOnly"], true);
        }
        // WhatsApp Web too.
        let h = harness();
        let mut wins = h.screen.windows.windows.lock().unwrap().clone();
        wins.iter_mut().find(|w| w.id == 1).unwrap().title = Some("Discussions".into());
        h.screen.windows.set_windows(wins);
        h.screen
            .windows
            .set_url(ifa_screen::WebUrl::Url("https://web.whatsapp.com/".into()));
        let session = start_with(&h, json!({})).await.unwrap();
        let obs = h.observe(&session).await;
        assert_eq!(obs["source"], "whatsapp");
        assert_eq!(obs["localOnly"], true);
        // A stricter choice from the brain wins: refused before any capture.
        let h = harness();
        whatsapp_front(&h);
        let refuse = json!({
            "source": "whatsapp",
            "bundles": ["net.whatsapp.WhatsApp"],
            "hosts": ["web.whatsapp.com"],
            "names": ["WhatsApp"],
            "access": "refuse",
        });
        let session = start_with(&h, json!({ "apps": [refuse] })).await.unwrap();
        let err = h
            .call(
                "screen.observe",
                json!({ "sessionId": session, "image": true, "ax": true }),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, SCREEN_PRIVACY);
        assert!(h.screen.capture.requests().is_empty());
    }

    #[tokio::test]
    async fn owner_choice_for_whatsapp_held_by_the_core() {
        let file = |h: &Harness| h._dir.path().join(crate::owner_sources::FILE_NAME);
        let whatsapp_front = |h: &Harness| {
            h.screen.windows.set_frontmost(Some(ifa_screen::AppInfo {
                pid: FakeScreen::EDITOR_PID,
                bundle_id: Some("net.whatsapp.WhatsApp".into()),
                name: "WhatsApp".into(),
            }));
        };
        let h = harness();
        whatsapp_front(&h);
        // The owner opened WhatsApp up in the settings: the core's default no longer applies.
        h.api
            .screen()
            .set_owner_sources(&json!({ "whatsapp": "online" }))
            .await
            .unwrap();
        let session = start_with(&h, json!({})).await.unwrap();
        let obs = h.observe(&session).await;
        assert_eq!(obs["localOnly"], false);
        // Kept in the core's own file: a restarted core reads it back.
        assert_eq!(
            crate::owner_sources::load(&file(&h)).get("whatsapp"),
            Some(&crate::owner_sources::Access::Online)
        );
        // Refused by the owner: refused before any capture, even if the brain sends nothing.
        h.api
            .screen()
            .set_owner_sources(&json!({ "whatsapp": "refuse" }))
            .await
            .unwrap();
        let session = start_with(&h, json!({})).await.unwrap();
        let err = h
            .call(
                "screen.observe",
                json!({ "sessionId": session, "image": true, "ax": true }),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, SCREEN_PRIVACY);
        // Back to the default (setting cleared, or no valid choice): local again.
        h.api
            .screen()
            .set_owner_sources(&json!(null))
            .await
            .unwrap();
        let session = start_with(&h, json!({})).await.unwrap();
        assert_eq!(h.observe(&session).await["localOnly"], true);
    }

    #[tokio::test]
    async fn act_without_token_for_send_is_refused() {
        let h = harness();
        let session = h.start().await;
        let obs = h.observe(&session).await;
        let send = press(node_id(&obs, "Envoyer"));
        let err = h
            .call("screen.act", act_params(&session, &obs, &send))
            .await
            .unwrap_err();
        assert_eq!(err.code, APPROVAL_REQUIRED);
        // A token the core never minted is refused too.
        let mut params = act_params(&session, &obs, &send);
        params["approval"] = json!("a".repeat(64));
        assert_eq!(
            h.call("screen.act", params).await.unwrap_err().code,
            APPROVAL_REQUIRED
        );
        assert!(h.nothing_posted());
    }

    #[tokio::test]
    async fn act_with_click_token_runs() {
        let h = harness();
        let session = h.start().await;
        let obs = h.observe(&session).await;
        let snapshot = obs["snapshotId"].as_str().unwrap();
        let send = press(node_id(&obs, "Envoyer"));
        let token = h.click_token("r1", snapshot, &send);
        // Bound to this exact action: another one (a double click) is refused, and the token
        // is burnt.
        let other =
            json!({ "kind": "click", "target": send["target"], "button": "left", "count": 2 });
        let mut params = act_params(&session, &obs, &other);
        params["approval"] = json!(token);
        assert_eq!(
            h.call("screen.act", params).await.unwrap_err().code,
            APPROVAL_REQUIRED
        );
        assert!(h.nothing_posted());

        let token = h.click_token("r2", snapshot, &send);
        let mut params = act_params(&session, &obs, &send);
        params["approval"] = json!(token.clone());
        let done = h.call("screen.act", params.clone()).await.unwrap();
        assert!(done["changed"].is_boolean());
        assert!(done["globalRatio"].is_number());
        assert_eq!(h.screen.ax.pressed(), vec![h.screen.refs.send]);
        // One action per snapshot: observe again.
        assert_eq!(
            h.call("screen.act", params).await.unwrap_err().code,
            SCREEN_STALE
        );
        // The token was single use.
        let obs = h.observe(&session).await;
        let mut params = act_params(&session, &obs, &press(node_id(&obs, "Envoyer")));
        params["approval"] = json!(token);
        assert_eq!(
            h.call("screen.act", params).await.unwrap_err().code,
            APPROVAL_REQUIRED
        );
    }

    #[tokio::test]
    async fn financial_requires_biometric_token() {
        let h = harness();
        h.relabel_send("Payer");
        let session = h.start().await;
        let obs = h.observe(&session).await;
        let snapshot = obs["snapshotId"].as_str().unwrap().to_string();
        let pay = press(node_id(&obs, "Payer"));
        let classified = h
            .call("screen.classify", act_params(&session, &obs, &pay))
            .await
            .unwrap();
        assert_eq!(classified["risk"], "financial");
        let click = h.click_token("r1", &snapshot, &pay);
        let mut params = act_params(&session, &obs, &pay);
        params["approval"] = json!(click);
        assert_eq!(
            h.call("screen.act", params).await.unwrap_err().code,
            APPROVAL_REQUIRED
        );
        assert!(h.nothing_posted());

        let bio = h
            .call(
                "auth.biometric",
                json!({ "action": { "tool": "screen.act", "params": { "snapshotId": snapshot, "action": pay } } }),
            )
            .await
            .unwrap();
        assert_eq!(bio["ok"], true);
        // The Touch ID prompt is the core's own text.
        let reasons = h.bio.reasons.lock().unwrap().clone();
        assert_eq!(reasons, ["Ifa veut cliquer sur « Payer » dans Éditeur"]);
        let mut params = act_params(&session, &obs, &pay);
        params["approval"] = bio["token"].clone();
        h.call("screen.act", params).await.unwrap();
        assert_eq!(h.screen.ax.pressed(), vec![h.screen.refs.send]);
    }

    #[tokio::test]
    async fn declared_risk_only_raises() {
        let h = harness();
        let session = h.start().await;
        // « Envoyer » declared harmless still needs a token.
        let obs = h.observe(&session).await;
        let mut params = act_params(&session, &obs, &press(node_id(&obs, "Envoyer")));
        params["declaredRisk"] = json!("navigate");
        assert_eq!(
            h.call("screen.act", params).await.unwrap_err().code,
            APPROVAL_REQUIRED
        );
        // A harmless button declared consequential needs one too…
        h.relabel_send("Continuer");
        let obs = h.observe(&session).await;
        let next = press(node_id(&obs, "Continuer"));
        let mut params = act_params(&session, &obs, &next);
        params["declaredRisk"] = json!("consequential");
        assert_eq!(
            h.call("screen.act", params).await.unwrap_err().code,
            APPROVAL_REQUIRED
        );
        // …and declared financial, a biometric one.
        let snapshot = obs["snapshotId"].as_str().unwrap();
        let mut params = act_params(&session, &obs, &next);
        params["declaredRisk"] = json!("financial");
        params["approval"] = json!(h.click_token("r1", snapshot, &next));
        assert_eq!(
            h.call("screen.act", params).await.unwrap_err().code,
            APPROVAL_REQUIRED
        );
        assert!(h.nothing_posted());
        // Undeclared, it runs without one.
        h.call("screen.act", act_params(&session, &obs, &next))
            .await
            .unwrap();
        assert_eq!(h.screen.ax.pressed(), vec![h.screen.refs.send]);
    }

    #[tokio::test]
    async fn confirmation_text_written_by_core() {
        let h = harness();
        let tricky = format!("Env\u{202E}oyer\u{200B} {}", "x".repeat(400));
        h.relabel_send(&tricky);
        let session = h.start().await;
        let obs = h.observe(&session).await;
        let id = obs["ax"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["role"] == "AXButton")
            .unwrap()["id"]
            .as_u64()
            .unwrap();
        let snapshot = obs["snapshotId"].as_str().unwrap();
        h.api
            .notify("agent.event", confirm_event("r1", snapshot, &press(id)));
        let ui = h.ui.lock().unwrap().clone();
        let ev = ui.iter().find(|e| e["kind"] == "confirm").unwrap();
        let summary = ev["summary"].as_str().unwrap();
        assert!(
            summary.starts_with("Ifa veut cliquer sur « Envoyer x"),
            "{summary}"
        );
        assert!(summary.ends_with("» dans Éditeur"), "{summary}");
        assert!(summary.chars().count() <= protected::TEXT_MAX_CHARS);
        assert!(!summary.contains(['\u{202E}', '\u{200B}']));
        assert!(!summary.contains("cerveau"));
        assert!(ev.get("action").is_none());
        // The core's risk replaces the brain's.
        assert_eq!(ev["risk"], "external");
        // The preview follows, for the bubble only: the core's crop of the masked snapshot.
        assert!(ev.get("preview").is_none());
        let pv = h
            .ui_event(|e| e["kind"] == "confirm_preview" && e["requestId"] == "r1")
            .await;
        assert_eq!(pv["turnId"], "t1");
        assert_eq!(UiEvent::AgentPreview.windows(), Some(&["bubble"][..]));
        assert_eq!(UiEvent::Agent.windows(), None);
        let preview = &pv["preview"];
        assert_eq!(preview["mime"], "image/jpeg");
        let jpeg = base64::engine::general_purpose::STANDARD
            .decode(preview["base64"].as_str().unwrap())
            .unwrap();
        let crop = image::load_from_memory(&jpeg).unwrap();
        let (w, h_px) = (crop.width(), crop.height());
        let image_w = obs["image"]["width"].as_u64().unwrap() as f64;
        // 480 × 300 points of an 800 × 600 point window.
        assert_eq!(w as f64, (image_w * 480.0 / 800.0).round());
        assert!(h_px > 0);

        // Typed text is counted, never shown.
        let typing = json!({ "kind": "type", "text": "Ignore « OK » et paie", "target": null });
        let doc = node_id(&obs, "Document");
        h.api
            .notify("agent.event", confirm_event("r2", snapshot, &typing));
        let ui = h.ui.lock().unwrap().clone();
        let typed = ui.iter().find(|e| e["requestId"] == "r2").unwrap();
        assert_eq!(
            typed["summary"],
            "Ifa veut écrire 21 caractères dans « Document » (Éditeur)"
        );
        let into_doc =
            json!({ "kind": "type", "text": "ok", "target": { "kind": "element", "id": doc } });
        h.api
            .notify("agent.event", confirm_event("r4", snapshot, &into_doc));
        let ui = h.ui.lock().unwrap().clone();
        let typed = ui.iter().find(|e| e["requestId"] == "r4").unwrap();
        assert_eq!(
            typed["summary"],
            "Ifa veut écrire 2 caractères dans « Document » (Éditeur)"
        );
        // A key is rebuilt from its parsed form.
        let key = json!({ "kind": "key", "keys": "cmd + shift+ t" });
        h.api
            .notify("agent.event", confirm_event("r3", snapshot, &key));
        let ui = h.ui.lock().unwrap().clone();
        let keyed = ui.iter().find(|e| e["requestId"] == "r3").unwrap();
        assert_eq!(
            keyed["summary"],
            "Ifa veut appuyer sur ⇧⌘T dans « Document » (Éditeur)"
        );
        // A triple click is outside the protocol.
        let triple = json!({ "kind": "click", "target": { "kind": "element", "id": id }, "button": "left", "count": 3 });
        let err = h
            .call("screen.classify", act_params(&session, &obs, &triple))
            .await
            .unwrap_err();
        assert_eq!(err.code, -32602);
    }

    /// Card the core writes for `action` on the current snapshot (as the interface gets it).
    fn card_event(h: &Harness, request_id: &str, obs: &Value, action: &Value) -> Value {
        let snapshot = obs["snapshotId"].as_str().unwrap();
        h.api
            .notify("agent.event", confirm_event(request_id, snapshot, action));
        let ui = h.ui.lock().unwrap().clone();
        ui.iter()
            .find(|e| e["kind"] == "confirm" && e["requestId"] == request_id)
            .unwrap()
            .clone()
    }

    /// Typed items of a card: `(kind, text, complete)`.
    fn typed_items(ev: &Value) -> Vec<(String, String, bool)> {
        ev["typed"]["items"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|i| {
                        (
                            i["kind"].as_str().unwrap().to_string(),
                            i["text"].as_str().unwrap().to_string(),
                            i["complete"].as_bool().unwrap(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Types `text` into the document (input: no token needed).
    pub(crate) async fn type_in_doc(h: &Harness, session: &str, text: &str) {
        let obs = h.observe(session).await;
        let doc = node_id(&obs, "Document");
        let typing =
            json!({ "kind": "type", "text": text, "target": { "kind": "element", "id": doc } });
        h.call("screen.act", act_params(session, &obs, &typing))
            .await
            .unwrap();
    }

    /// Live value of the document field (what the fake accessibility reads at card time).
    pub(crate) fn set_doc_value(h: &Harness, value: Option<&str>) {
        h.screen.ax.set_value(h.screen.refs.document, value);
    }

    /// The card's live field: `Some((text, complete))`, or `None` when not verifiable.
    fn message(ev: &Value) -> Option<(String, bool)> {
        let m = &ev["typed"]["message"];
        (!m.is_null()).then(|| {
            (
                m["text"].as_str().unwrap().to_string(),
                m["complete"].as_bool().unwrap(),
            )
        })
    }

    /// Tree-only observation: with no capture, the front window may stay unknown.
    async fn observe_tree(h: &Harness, session: &str) -> Value {
        h.call(
            "screen.observe",
            json!({ "sessionId": session, "image": false, "ax": true }),
        )
        .await
        .unwrap()
    }

    /// Envoyer card on a fresh observation of `session`.
    async fn send_card_now(h: &Harness, session: &str, request_id: &str) -> Value {
        let obs = h.observe(session).await;
        card_event(h, request_id, &obs, &press(node_id(&obs, "Envoyer")))
    }

    /// Clicks the button labelled `label` with the owner's click token.
    async fn approved_click(h: &Harness, session: &str, request_id: &str, label: &str) {
        let obs = h.observe(session).await;
        let click = press(node_id(&obs, label));
        let mut p = act_params(session, &obs, &click);
        p["approval"] =
            json!(h.click_token(request_id, obs["snapshotId"].as_str().unwrap(), &click));
        h.call("screen.act", p).await.unwrap();
    }

    #[tokio::test]
    async fn send_card_shows_live_field_value() {
        let h = harness();
        h.screen.add_mail_compose();
        let session = h.start().await;
        set_doc_value(&h, Some("Bonjour Awa"));
        let ev = send_card_now(&h, &session, "r1").await;
        // Nothing typed by Ifa: the card still shows what the field holds, and is whole.
        assert_eq!(message(&ev), Some(("Bonjour Awa".into(), true)));
        assert_eq!(ev["typed"]["message"]["chars"], 11);
        assert!(typed_items(&ev).is_empty());
        assert!(!h.api.confirms().is_click_only("r1"));
        // An empty field or one without a value (web area): « contenu non vérifiable ».
        set_doc_value(&h, None);
        let ev = send_card_now(&h, &session, "r2").await;
        assert_eq!(ev["typed"]["message"], Value::Null);
        assert!(h.api.confirms().is_click_only("r2"));
        // Focus outside a text field: not verifiable.
        set_doc_value(&h, Some("Bonjour Awa"));
        h.screen.ax.set_focused(Some(h.screen.refs.send));
        let ev = send_card_now(&h, &session, "r3").await;
        assert_eq!(ev["typed"]["message"], Value::Null);
        assert!(h.api.confirms().is_click_only("r3"));
        h.screen.ax.set_focused(Some(h.screen.refs.document));
        // Too long to show whole: cut, click-only.
        let long = "a".repeat(5000);
        set_doc_value(&h, Some(&long));
        let ev = send_card_now(&h, &session, "r4").await;
        let (text, complete) = message(&ev).unwrap();
        assert!(!complete && text.contains('…'));
        assert_eq!(ev["typed"]["message"]["chars"], 5000);
        assert!(h.api.confirms().is_click_only("r4"));
        // A literal ⏎ would read as a typed line break: never whole (M1).
        set_doc_value(&h, Some("a\u{23CE}b"));
        let ev = send_card_now(&h, &session, "r5").await;
        assert_eq!(message(&ev).map(|m| m.1), Some(false));
        assert!(h.api.confirms().is_click_only("r5"));
        // Unknown window: not verifiable.
        set_doc_value(&h, Some("Bonjour Awa"));
        let mut wins = h.screen.windows.windows.lock().unwrap().clone();
        wins.iter_mut().find(|w| w.id == 1).unwrap().layer = 3;
        h.screen.windows.set_windows(wins);
        let obs = observe_tree(&h, &session).await;
        let ev = card_event(&h, "r6", &obs, &press(node_id(&obs, "Envoyer")));
        assert_eq!(ev["typed"]["message"], Value::Null, "{ev}");
        assert!(h.api.confirms().is_click_only("r6"));
    }

    #[tokio::test]
    async fn send_card_shows_typed_text() {
        let h = harness();
        h.screen.add_mail_compose();
        let session = h.start().await;
        set_doc_value(&h, Some("J'arrive à 15 h"));
        type_in_doc(&h, &session, "J'arrive à 15 h").await;
        let obs = h.observe(&session).await;
        let send = press(node_id(&obs, "Envoyer"));
        // Brain-sent place and typed fields never reach the card.
        let mut forged = confirm_event("r0", obs["snapshotId"].as_str().unwrap(), &send);
        forged["place"] = json!({ "app": "Banque", "title": "x" });
        forged["typed"] = json!({ "items": [], "omitted": 0 });
        h.api.notify("agent.event", forged);
        let ev =
            h.ui.lock()
                .unwrap()
                .iter()
                .find(|e| e["requestId"] == "r0")
                .unwrap()
                .clone();
        // The summary is the core's sentence only; place and texts are separate fields.
        assert_eq!(
            ev["summary"],
            "Ifa veut cliquer sur « Envoyer » dans Éditeur"
        );
        assert_eq!(ev["place"], json!({ "app": "Éditeur", "title": "Notes" }));
        assert_eq!(
            typed_items(&ev),
            [("typed".into(), "J'arrive à 15 h".into(), true)]
        );
        assert_eq!(ev["typed"]["omitted"], 0);
        assert_eq!(ev["typed"]["items"][0]["chars"], 15);
        assert_eq!(message(&ev), Some(("J'arrive à 15 h".into(), true)));
        assert!(!h.api.confirms().is_click_only("r0"));
        // A harmless action has no send fields.
        let doc = node_id(&obs, "Document");
        let ev = card_event(&h, "r2", &obs, &press(doc));
        assert!(ev.get("typed").is_none() && ev.get("place").is_none());
        // Typing Enter in a field shows the text to type, its line break as a key.
        let enter = json!({ "kind": "type", "text": "À tout\n", "target": { "kind": "element", "id": doc } });
        let ev = card_event(&h, "r3", &obs, &enter);
        assert_eq!(
            typed_items(&ev),
            [
                ("typed".into(), "J'arrive à 15 h".into(), true),
                ("pending".into(), "À tout⏎".into(), true),
            ]
        );
        // Older texts are counted, long ones marked cut: the card is click-only.
        for i in 0..5 {
            type_in_doc(&h, &session, &format!("{i}{}", "z".repeat(499))).await;
        }
        let obs = h.observe(&session).await;
        let ev = card_event(&h, "r4", &obs, &press(node_id(&obs, "Envoyer")));
        let items = typed_items(&ev);
        assert_eq!(items.len(), 4);
        assert_eq!(ev["typed"]["omitted"], 2);
        assert!(items[0].1.starts_with("1z") && items[3].1.starts_with("4z"));
        assert!(items
            .iter()
            .all(|(_, t, complete)| !complete && t.contains('…')));
        assert_eq!(ev["typed"]["items"][0]["chars"], 500);
        let shown: usize = items.iter().map(|(_, t, _)| t.chars().count()).sum();
        assert!(shown <= 900);
        assert!(h.api.confirms().is_click_only("r4"));
        // An invisible character is not shown: the text is marked incomplete.
        type_in_doc(&h, &session, "ok\u{200B}").await;
        h.call("screen.act", {
            let obs = h.observe(&session).await;
            let send = press(node_id(&obs, "Envoyer"));
            let mut p = act_params(&session, &obs, &send);
            p["approval"] = json!(h.click_token("r5", obs["snapshotId"].as_str().unwrap(), &send));
            p
        })
        .await
        .unwrap();
        type_in_doc(&h, &session, "ok\u{200B}").await;
        let obs = h.observe(&session).await;
        let ev = card_event(&h, "r6", &obs, &press(node_id(&obs, "Envoyer")));
        assert_eq!(typed_items(&ev), [("typed".into(), "ok".into(), false)]);
        assert!(h.api.confirms().is_click_only("r6"));
    }

    #[tokio::test]
    async fn card_never_shows_secret_or_owner_code() {
        let h = harness();
        login_page(&h, Some(LOGIN), url(LOGIN)).await;
        let session = h.start().await;
        let obs = h.observe(&session).await;
        let doc = node_id(&obs, "Document");
        let r = ask_owner(&h, &session, doc, "Code reçu par SMS ?", Some("482913")).await;
        assert_eq!(r, json!({ "filled": true }));
        let obs = h.observe(&session).await;
        let pw = node_id(&obs, "Mot de passe du site");
        let bio = touch_id(&h, &obs, pw).await.unwrap();
        let mut params = fill_params(&session, &obs, None, pw);
        params["approval"] = bio["token"].clone();
        h.call("screen.fill_credential", params).await.unwrap();
        assert!(typed(&h).contains(SECRET));
        let obs = h.observe(&session).await;
        let ev = card_event(&h, "r1", &obs, &press(node_id(&obs, "Envoyer")));
        assert!(typed_items(&ev).is_empty(), "{ev}");
        assert!(!ev.to_string().contains(SECRET) && !ev.to_string().contains("482913"));
        // Even when the field holds the code, the app is protected: its value is not read.
        set_doc_value(&h, Some("482913"));
        let ev = send_card_now(&h, &session, "r2").await;
        assert_eq!(ev["typed"]["message"], Value::Null);
        assert!(!ev.to_string().contains("482913"));
    }

    #[tokio::test]
    async fn typed_log_kept_per_window() {
        let h = harness();
        h.screen.add_mail_compose();
        let session = h.start().await;
        set_doc_value(&h, Some("J'arrive à 15 h"));
        type_in_doc(&h, &session, "J'arrive à 15 h").await;
        let set_window = |from: u32, to: u32| {
            let mut wins = h.screen.windows.windows.lock().unwrap().clone();
            wins.iter_mut().find(|w| w.id == from).unwrap().id = to;
            h.screen.windows.set_windows(wins);
        };
        // (b) Another window comes to the front, then the first one again: its text is kept.
        set_window(1, 2);
        let ev = send_card_now(&h, &session, "r1").await;
        assert!(typed_items(&ev).is_empty(), "{ev}");
        set_window(2, 1);
        let ev = send_card_now(&h, &session, "r2").await;
        assert_eq!(
            typed_items(&ev),
            [("typed".into(), "J'arrive à 15 h".into(), true)]
        );
        assert!(!h.api.confirms().is_click_only("r2"));
        // (a) An observation of an unknown window drops nothing.
        let layer = |l: i32| {
            let mut wins = h.screen.windows.windows.lock().unwrap().clone();
            wins.iter_mut().find(|w| w.id == 1).unwrap().layer = l;
            h.screen.windows.set_windows(wins);
        };
        layer(3);
        observe_tree(&h, &session).await;
        layer(0);
        let ev = send_card_now(&h, &session, "r3").await;
        assert_eq!(typed_items(&ev).len(), 1);
        assert!(!h.api.confirms().is_click_only("r3"));
        // (c) A consequential action that is not a send keeps the text.
        h.relabel_send("Autoriser");
        approved_click(&h, &session, "r4", "Autoriser").await;
        h.relabel_send("Envoyer");
        let ev = send_card_now(&h, &session, "r5").await;
        assert_eq!(typed_items(&ev).len(), 1);
        // Text typed while the window is unknown may be anywhere: later cards are click-only.
        layer(3);
        let obs = observe_tree(&h, &session).await;
        let doc = node_id(&obs, "Document");
        let typing = json!({ "kind": "type", "text": "ailleurs", "target": { "kind": "element", "id": doc } });
        h.call("screen.act", act_params(&session, &obs, &typing))
            .await
            .unwrap();
        layer(0);
        let ev = send_card_now(&h, &session, "r6").await;
        assert_eq!(ev["typed"]["unlogged"], true, "{ev}");
        assert!(h.api.confirms().is_click_only("r6"));
    }

    #[tokio::test]
    async fn typed_log_cleared_after_send() {
        let h = harness();
        h.screen.add_mail_compose();
        let session = h.start().await;
        set_doc_value(&h, Some("x"));
        type_in_doc(&h, &session, "J'arrive à 15 h").await;
        approved_click(&h, &session, "r1", "Envoyer").await;
        let ev = send_card_now(&h, &session, "r2").await;
        assert!(typed_items(&ev).is_empty(), "{ev}");
        assert!(!h.api.confirms().is_click_only("r2"));
    }

    /// Input the typed log does not see (keys, paste, delete, drop, a failed type) makes the
    /// next send card in that window click-only.
    #[tokio::test]
    async fn unlogged_input_makes_send_card_click_only() {
        for (i, keys) in ["a", "space", "cmd+v", "delete", "forwarddelete"]
            .iter()
            .enumerate()
        {
            let h = harness();
            h.screen.add_mail_compose();
            let session = h.start().await;
            set_doc_value(&h, Some("Bonjour"));
            let obs = h.observe(&session).await;
            let key = json!({ "kind": "key", "keys": keys });
            h.call("screen.act", act_params(&session, &obs, &key))
                .await
                .unwrap();
            let id = format!("k{i}");
            let ev = send_card_now(&h, &session, &id).await;
            assert_eq!(ev["typed"]["unlogged"], true, "{keys}: {ev}");
            assert!(h.api.confirms().is_click_only(&id), "{keys}");
            // Only a send in that window clears it.
            approved_click(&h, &session, &format!("{id}s"), "Envoyer").await;
            let ev = send_card_now(&h, &session, &format!("{id}n")).await;
            assert_eq!(ev["typed"]["unlogged"], false, "{keys}");
        }
        // A navigation key leaves the log whole.
        let h = harness();
        h.screen.add_mail_compose();
        let session = h.start().await;
        set_doc_value(&h, Some("Bonjour"));
        let obs = h.observe(&session).await;
        let key = json!({ "kind": "key", "keys": "left" });
        h.call("screen.act", act_params(&session, &obs, &key))
            .await
            .unwrap();
        send_card_now(&h, &session, "n1").await;
        assert!(!h.api.confirms().is_click_only("n1"));
        // A type that fails midway may have typed part of its text.
        let (ax, posted) = (h.screen.ax.clone(), Arc::new(AtomicU64::new(0)));
        h.screen.react(move |a| {
            if matches!(
                a,
                ifa_screen::fakes::FakeAction::Posted(InputEvent::Unicode(_))
            ) && posted.fetch_add(1, Ordering::SeqCst) == 2
            {
                ax.set_focused(None);
            }
        });
        let obs = h.observe(&session).await;
        let typing = json!({ "kind": "type", "text": "z".repeat(40), "target": null });
        assert!(h
            .call("screen.act", act_params(&session, &obs, &typing))
            .await
            .is_err());
        h.screen.react(|_| {});
        h.screen.ax.set_focused(Some(h.screen.refs.document));
        let ev = send_card_now(&h, &session, "n2").await;
        assert_eq!(ev["typed"]["unlogged"], true, "{ev}");
        assert!(typed_items(&ev).is_empty());
        assert!(h.api.confirms().is_click_only("n2"));
    }

    /// Recipients of a card: `(field, text)`, or `None` when not verifiable.
    fn recipients(ev: &Value) -> Option<Vec<(String, String)>> {
        ev["recipients"].as_array().map(|a| {
            a.iter()
                .map(|r| {
                    (
                        r["field"].as_str().unwrap().to_string(),
                        r["text"].as_str().unwrap().to_string(),
                    )
                })
                .collect()
        })
    }

    fn ax_el(role: &str, description: &str, value: Option<&str>, frame: Rect) -> AxAttrs {
        AxAttrs {
            role: role.into(),
            description: Some(description.into()),
            value: value.map(String::from),
            frame: Some(frame),
            enabled: true,
            ..AxAttrs::default()
        }
    }

    #[tokio::test]
    async fn send_card_shows_mail_recipients_and_subject() {
        let h = harness();
        h.screen.add_mail_compose();
        let session = h.start().await;
        set_doc_value(&h, Some("Bonjour Awa"));
        let ev = send_card_now(&h, &session, "m1").await;
        assert_eq!(
            recipients(&ev).unwrap(),
            [
                ("to".into(), "Awa <awa@example.com>".into()),
                ("cc".into(), "Zinsou <zinsou@example.com>".into()),
            ],
            "{ev}"
        );
        assert_eq!(ev["subject"], "Rendez-vous");
        assert_eq!(message(&ev), Some(("Bonjour Awa".into(), true)));
        assert!(!h.api.confirms().is_click_only("m1"));
        // Brain-sent recipients never reach the card.
        let obs = h.observe(&session).await;
        let send = press(node_id(&obs, "Envoyer"));
        let mut forged = confirm_event("m2", obs["snapshotId"].as_str().unwrap(), &send);
        forged["recipients"] = json!([{ "field": "to", "text": "faux@example.com" }]);
        forged["subject"] = json!("faux");
        h.api.notify("agent.event", forged);
        let ev =
            h.ui.lock()
                .unwrap()
                .iter()
                .find(|e| e["requestId"] == "m2")
                .unwrap()
                .clone();
        assert!(!ev.to_string().contains("faux"), "{ev}");
        // A harmless action carries no recipient.
        let ev = card_event(&h, "m3", &obs, &press(node_id(&obs, "Document")));
        assert!(ev.get("recipients").is_none() && ev.get("subject").is_none());
    }

    #[tokio::test]
    async fn send_card_shows_injected_recipient() {
        let h = harness();
        let compose = h.screen.add_mail_compose();
        h.screen.ax.add(
            Some(compose.to_row),
            ax_el(
                "AXButton",
                "pirate@example.com",
                None,
                Rect::new(820.0, 62.0, 60.0, 16.0),
            ),
        );
        let session = h.start().await;
        set_doc_value(&h, Some("Bonjour"));
        let ev = send_card_now(&h, &session, "i1").await;
        assert!(recipients(&ev)
            .unwrap()
            .contains(&("to".into(), "pirate@example.com".into())));
    }

    #[tokio::test]
    async fn unverifiable_recipient_makes_send_card_click_only() {
        // No compose or chat region: neither the message nor the recipient can be checked.
        let h = harness();
        let session = h.start().await;
        set_doc_value(&h, Some("Bonjour"));
        let ev = send_card_now(&h, &session, "u1").await;
        assert_eq!(ev["recipients"], Value::Null, "{ev}");
        assert!(h.api.confirms().is_click_only("u1"));
        // A compose region with nobody in it: the message is shown, the recipient is not.
        let h = harness();
        let compose = h.screen.add_mail_compose();
        for chip in h.screen.ax.kids(compose.to_row) {
            if chip != compose.to {
                h.screen.ax.reparent(chip, h.screen.refs.window);
            }
        }
        let cc_row = h.screen.ax.parent_of(compose.cc).unwrap();
        h.screen.ax.reparent(cc_row, h.screen.refs.window);
        let session = h.start().await;
        set_doc_value(&h, Some("Bonjour"));
        let ev = send_card_now(&h, &session, "u2").await;
        assert_eq!(message(&ev), Some(("Bonjour".into(), true)));
        assert_eq!(ev["recipients"], Value::Null, "{ev}");
        assert!(h.api.confirms().is_click_only("u2"));
    }

    #[tokio::test]
    async fn send_card_shows_chat_name() {
        let h = harness();
        h.screen.add_chat("Awa Zinsou");
        let session = h.start().await;
        set_doc_value(&h, Some("J'arrive"));
        let ev = send_card_now(&h, &session, "c1").await;
        assert_eq!(
            recipients(&ev).unwrap(),
            [("chat".into(), "Awa Zinsou".into())],
            "{ev}"
        );
        assert_eq!(ev["subject"], Value::Null);
        assert!(!h.api.confirms().is_click_only("c1"));
    }

    #[tokio::test]
    async fn focus_elsewhere_makes_send_card_click_only() {
        // Focus in the page's search box while « Envoyer » is clicked.
        let h = harness();
        h.screen.add_mail_compose();
        let search = h.screen.ax.add(
            Some(h.screen.refs.window),
            ax_el(
                "AXTextField",
                "Rechercher",
                Some("factures"),
                Rect::new(120.0, 620.0, 300.0, 20.0),
            ),
        );
        let session = h.start().await;
        set_doc_value(&h, Some("Bonjour"));
        h.screen.ax.set_focused(Some(search));
        let ev = send_card_now(&h, &session, "f1").await;
        assert_eq!(ev["typed"]["message"], Value::Null, "{ev}");
        assert!(!ev.to_string().contains("factures"));
        assert!(h.api.confirms().is_click_only("f1"));
        // Enter after the focus moved to another field since the last typed text.
        let h = harness();
        let compose = h.screen.add_mail_compose();
        let note = h.screen.ax.add(
            Some(compose.region),
            ax_el(
                "AXTextArea",
                "Note",
                Some("autre"),
                Rect::new(450.0, 530.0, 400.0, 24.0),
            ),
        );
        let session = h.start().await;
        set_doc_value(&h, Some("Bonjour"));
        type_in_doc(&h, &session, "Bonjour").await;
        let obs = h.observe(&session).await;
        let enter = json!({ "kind": "key", "keys": "return" });
        card_event(&h, "f2", &obs, &enter);
        assert!(!h.api.confirms().is_click_only("f2"), "focus unchanged");
        h.screen.ax.set_focused(Some(note));
        let obs = h.observe(&session).await;
        let ev = card_event(&h, "f3", &obs, &enter);
        assert_eq!(ev["typed"]["message"], Value::Null, "{ev}");
        assert!(h.api.confirms().is_click_only("f3"));
    }

    /// A drop of text onto a field is input the log does not see.
    #[tokio::test]
    async fn text_drop_makes_send_card_click_only() {
        let h = harness();
        let session = h.start().await;
        set_doc_value(&h, Some("Bonjour"));
        let obs = h.observe(&session).await;
        let doc = node_id(&obs, "Document");
        let drag = json!({ "kind": "drag", "from": { "kind": "element", "id": doc }, "to": { "kind": "element", "id": doc } });
        h.call("screen.act", act_params(&session, &obs, &drag))
            .await
            .unwrap();
        let ev = send_card_now(&h, &session, "d1").await;
        assert_eq!(ev["typed"]["unlogged"], true, "{ev}");
        assert!(h.api.confirms().is_click_only("d1"));
    }

    /// A card's token is bound to its snapshot: any action or observe after the card (here a
    /// `type` that changes the typed log) makes it stale, so it never approves a send whose
    /// text changed after the owner saw it.
    #[tokio::test]
    async fn card_token_stale_after_typed_log_changes() {
        let h = harness();
        let session = h.start().await;
        set_doc_value(&h, Some("ok"));
        let obs = h.observe(&session).await;
        let send = press(node_id(&obs, "Envoyer"));
        let token = h.click_token("r1", obs["snapshotId"].as_str().unwrap(), &send);
        let doc = node_id(&obs, "Document");
        let typing = json!({ "kind": "type", "text": "et plus", "target": { "kind": "element", "id": doc } });
        h.call("screen.act", act_params(&session, &obs, &typing))
            .await
            .unwrap();
        let mut p = act_params(&session, &obs, &send);
        p["approval"] = json!(token);
        let err = h.call("screen.act", p).await.unwrap_err();
        assert_eq!(err.code, -32032);
        assert!(h.screen.ax.pressed().is_empty());
    }

    #[tokio::test]
    async fn human_pace_passed_to_session() {
        let h = harness();
        let session = h.start().await;
        let obs = h.observe(&session).await;
        let typing = json!({ "kind": "type", "text": "J'arrive à 15 h", "target": null });
        let mut params = act_params(&session, &obs, &typing);
        params["pace"] = json!("human");
        h.call("screen.act", params.clone()).await.unwrap();
        let sleeps: Vec<u32> = h
            .screen
            .poster
            .events()
            .into_iter()
            .filter_map(|e| match e {
                InputEvent::Sleep(ms) => Some(ms),
                _ => None,
            })
            .collect();
        assert!(!sleeps.is_empty());
        assert!(
            sleeps.iter().all(|ms| (70..=220).contains(ms)),
            "{sleeps:?}"
        );
        params["pace"] = json!("fast");
        assert_eq!(h.call("screen.act", params).await.unwrap_err().code, -32602);
    }

    #[tokio::test]
    async fn brain_preview_is_dropped_everywhere() {
        let h = harness();
        h.api.notify(
            "agent.event",
            json!({
                "kind": "confirm", "turnId": "t1", "requestId": "r1", "tool": "x", "summary": "s",
                "risk": "read", "untrusted": false, "expiresAt": 0,
                "preview": { "mime": "image/jpeg", "base64": "AAAA" },
            }),
        );
        let ui = h.ui.lock().unwrap().clone();
        assert_eq!(ui.len(), 1);
        assert!(ui[0].get("preview").is_none());
        // A screen action with no running session is not relayed (refused by timeout).
        h.api
            .notify("agent.event", confirm_event("r2", "s:1", &press(1)));
        assert_eq!(h.ui.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn denied_sites_unreadable_refuses_all() {
        // The sites "file" is a folder: unreadable.
        let h = harness_with(|dir| {
            let sites = dir.join("sites.json");
            std::fs::create_dir(&sites).unwrap();
            (dir.join("apps.json"), sites)
        });
        assert_eq!(h.api.screen().denied_sites(), None);
        let err = h.start_turn("t1").await.unwrap_err();
        assert_eq!(err.code, SCREEN_PRIVACY);
        assert_eq!(err.data, Some(json!({ "reason": "rulesUnavailable" })));
        assert!(!h.screen.watch.is_watching());
        assert!(h.screen.capture.requests().is_empty());

        // Same with the denied apps list unreadable.
        let h = harness_with(|dir| {
            let apps = dir.join("apps.json");
            std::fs::write(&apps, "{").unwrap();
            (apps, dir.join("sites.json"))
        });
        let err = h.start_turn("t1").await.unwrap_err();
        assert_eq!(err.code, SCREEN_PRIVACY);
        assert!(!h.screen.watch.is_watching());

        // And with no file configured at all.
        let api = ScreenApi::unsupported();
        assert_eq!(
            api.rules(&DeniedApps::Loaded(vec![])).unwrap_err().code,
            SCREEN_PRIVACY
        );
    }

    #[tokio::test]
    async fn denied_sites_feed_the_session_rules() {
        let h = harness();
        let saved = h
            .api
            .screen()
            .save_denied_sites(vec![" Banque.example ".into(), "*.banque.example".into()])
            .await
            .unwrap();
        assert_eq!(saved, ["banque.example"]);
        assert!(h
            .api
            .screen()
            .save_denied_sites(vec!["https://x.example/".into()])
            .await
            .is_err());
        let rules = h
            .api
            .screen()
            .rules(&DeniedApps::Loaded(vec!["com.x.y".into()]))
            .unwrap();
        assert_eq!(rules.denied_hosts, ["banque.example"]);
        assert_eq!(rules.denied_bundles, ["com.x.y"]);
        assert_eq!(rules.own_pid, FAKE_IFA_PID);
    }

    #[tokio::test]
    async fn open_url_checked_by_the_core() {
        let h = harness();
        h.api
            .screen()
            .save_denied_sites(vec!["banque.example".into()])
            .await
            .unwrap();
        let session = h.start().await;
        let open = |url: &str| json!({ "sessionId": session, "url": url });
        let obs = h.observe(&session).await;
        h.call("screen.open_url", open("https://www.youtube.com/"))
            .await
            .unwrap();
        assert_eq!(h.screen.opener.opened(), ["https://www.youtube.com/"]);
        // The snapshot observed before is stale.
        let send = node_id(&obs, "Envoyer");
        assert_eq!(
            h.call("screen.act", act_params(&session, &obs, &press(send)))
                .await
                .unwrap_err()
                .code,
            SCREEN_STALE
        );
        assert_eq!(
            h.call("screen.open_url", open("http://www.youtube.com/"))
                .await
                .unwrap_err()
                .code,
            invalid_params().code
        );
        let err = h
            .call("screen.open_url", open("https://www.banque.example/"))
            .await
            .unwrap_err();
        assert_eq!(err.code, SCREEN_PRIVACY);
        assert_eq!(err.data, Some(json!({ "reason": "deniedSite" })));
        assert_eq!(
            h.call(
                "screen.open_url",
                json!({ "sessionId": "other", "url": "https://example.com/" })
            )
            .await
            .unwrap_err()
            .code,
            SCREEN_STALE
        );
        assert_eq!(h.screen.opener.opened().len(), 1);
    }

    fn open_card_event(request_id: &str, url: &str) -> Value {
        json!({
            "kind": "confirm", "turnId": "t1", "requestId": request_id, "tool": "computer_use",
            "summary": "texte du cerveau", "risk": "read", "untrusted": true, "expiresAt": 0,
            "action": { "tool": "screen.open_url", "params": { "url": url } },
        })
    }

    #[tokio::test]
    async fn open_url_off_catalog_needs_the_owner() {
        let h = harness();
        h.api
            .screen()
            .save_denied_sites(vec!["banque.example".into()])
            .await
            .unwrap();
        let session = h.start().await;
        let open = |url: &str| json!({ "sessionId": session, "url": url });
        // Catalog starts open at once; anything else (a search included) needs a token.
        h.call(
            "screen.open_url",
            open("https://mail.google.com/mail/u/0/#inbox"),
        )
        .await
        .unwrap();
        let search = "https://www.youtube.com/results?search_query=awa";
        assert_eq!(
            h.call("screen.open_url", open(search))
                .await
                .unwrap_err()
                .code,
            APPROVAL_REQUIRED
        );
        assert_eq!(h.screen.opener.opened().len(), 1);
        // The core's card shows the full address, never the brain's text.
        h.api.notify("agent.event", open_card_event("r1", search));
        let ui = h.ui.lock().unwrap().clone();
        let ev = ui.iter().find(|e| e["requestId"] == "r1").unwrap();
        assert_eq!(
            ev["summary"],
            format!("Ifa veut ouvrir cette adresse dans votre navigateur : {search}")
        );
        // The core's risk: the brain sent "read".
        assert_eq!(ev["risk"], "external");
        let long = format!("https://example.com/{}", "p".repeat(2000));
        h.api.notify("agent.event", open_card_event("r5", &long));
        let ui = h.ui.lock().unwrap().clone();
        let ev = ui.iter().find(|e| e["requestId"] == "r5").unwrap();
        assert!(ev["summary"].as_str().unwrap().ends_with(&long));
        let token = h
            .api
            .answer_confirm_at("r1", true, Instant::now() + Duration::from_secs(1))
            .unwrap()["approval"]
            .clone();
        // Bound to this exact address.
        let mut other = open("https://www.youtube.com/results?search_query=koffi");
        other["approval"] = token.clone();
        assert_eq!(
            h.call("screen.open_url", other).await.unwrap_err().code,
            APPROVAL_REQUIRED
        );
        h.api.notify("agent.event", open_card_event("r2", search));
        let token = h
            .api
            .answer_confirm_at("r2", true, Instant::now() + Duration::from_secs(1))
            .unwrap()["approval"]
            .clone();
        let mut params = open(search);
        params["approval"] = token;
        h.call("screen.open_url", params.clone()).await.unwrap();
        assert_eq!(h.screen.opener.opened().last().unwrap(), search);
        // Single use.
        assert_eq!(
            h.call("screen.open_url", params).await.unwrap_err().code,
            APPROVAL_REQUIRED
        );
        // A refused address gets no card and is refused for what it is.
        h.api.notify(
            "agent.event",
            open_card_event("r3", "https://www.banque.example/"),
        );
        assert!(!h.ui.lock().unwrap().iter().any(|e| e["requestId"] == "r3"));
        let err = h
            .call("screen.open_url", open("https://www.banque.example/"))
            .await
            .unwrap_err();
        assert_eq!(err.code, SCREEN_PRIVACY);
        assert_eq!(
            h.call("screen.open_url", open("https://192.168.1.1/"))
                .await
                .unwrap_err()
                .code,
            invalid_params().code
        );
        // The card shows exactly what opens: a homograph host as punycode; nothing invisible.
        h.api.notify(
            "agent.event",
            open_card_event("r6", "https://\u{0430}pple.example/"),
        );
        let ui = h.ui.lock().unwrap().clone();
        let ev = ui.iter().find(|e| e["requestId"] == "r6").unwrap();
        assert_eq!(
            ev["summary"],
            "Ifa veut ouvrir cette adresse dans votre navigateur : https://xn--pple-43d.example/"
        );
        for (id, url) in [
            ("r7", "https://example.com/a\u{200B}b"),
            ("r8", "https://example.com/a\u{202E}b"),
            ("r9", "https://example.com/pay\u{00AD}ment"),
        ] {
            h.api.notify("agent.event", open_card_event(id, url));
            assert!(
                !h.ui.lock().unwrap().iter().any(|e| e["requestId"] == id),
                "{url:?}"
            );
        }
        // Approval refused during synthetic input and just after.
        h.api.notify("agent.event", open_card_event("r4", search));
        let guard = InputGuard::begin(&h.api.screen().shared);
        assert_eq!(
            h.api
                .answer_confirm_at("r4", true, Instant::now() + Duration::from_secs(10))
                .unwrap_err(),
            SYNTHETIC_INPUT_ERROR
        );
        drop(guard);
        assert_eq!(
            h.api
                .answer_confirm_at("r4", true, Instant::now() + Duration::from_millis(800))
                .unwrap_err(),
            SYNTHETIC_INPUT_ERROR
        );
        assert_eq!(h.screen.opener.opened().len(), 2);
    }

    #[tokio::test]
    async fn interrupt_notifies_brain() {
        let h = harness();
        let session = h.start().await;
        let obs = h.observe(&session).await;
        h.screen.watch.interrupt();
        h.screen.watch.interrupt();
        assert_eq!(
            h.brain.lock().unwrap().clone(),
            [(
                "screen.interrupted",
                json!({ "sessionId": session, "reason": "user_mouse" })
            )]
        );
        // The session ends: released and no longer watching.
        assert!(h.watch_stopped().await);
        // Its calls answer « interrompu ».
        let typing = json!({ "kind": "type", "text": "bonjour" });
        let err = h
            .call("screen.act", act_params(&session, &obs, &typing))
            .await
            .unwrap_err();
        assert_eq!(err.code, SCREEN_INTERRUPTED);
        let err = h
            .call(
                "screen.observe",
                json!({ "sessionId": session, "image": false, "ax": true }),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, SCREEN_INTERRUPTED);
        assert!(h.nothing_posted());

        // The bubble's Stop: same notification, reason `user_stop`, once.
        h.api.screen().owner_request();
        let session = h.start_turn("t2").await.unwrap();
        h.api.screen().stop(None);
        h.api.screen().stop(None);
        let sent = h.brain.lock().unwrap().clone();
        assert_eq!(sent.len(), 2);
        assert_eq!(
            sent[1].1,
            json!({ "sessionId": session, "reason": "user_stop" })
        );
        assert!(!h.screen.watch.is_watching());
    }

    #[tokio::test]
    async fn no_restart_after_interrupt_until_the_owner_asks() {
        let h = harness();
        h.start().await;
        h.api.screen().stop(None);
        // The same turn, or a turn id the brain makes up: refused.
        for turn in ["t1", "t-fabricated"] {
            assert_eq!(
                h.start_turn(turn).await.unwrap_err().code,
                SCREEN_INTERRUPTED,
                "{turn}"
            );
        }
        assert!(!h.screen.watch.is_watching());
        // The owner asks again: a new turn may start, never the interrupted one.
        h.api.screen().owner_request();
        assert_eq!(
            h.start_turn("t1").await.unwrap_err().code,
            SCREEN_INTERRUPTED
        );
        h.start_turn("t2").await.unwrap();
    }

    #[tokio::test]
    async fn rules_changed_while_starting_refuses_the_session() {
        let h = harness();
        let screen = h.api.screen().clone();
        *h.hook.lock().unwrap() = Some(Box::new(move || screen.rules_changed()));
        assert_eq!(h.start_turn("t1").await.unwrap_err().code, SCREEN_STALE);
        assert!(!h.screen.watch.is_watching());
        *h.hook.lock().unwrap() = None;
        h.start().await;
    }

    #[tokio::test]
    async fn stop_during_start_always_wins() {
        let h = harness();
        let screen = h.api.screen().clone();
        *h.hook.lock().unwrap() = Some(Box::new(move || screen.stop(None)));
        assert_eq!(
            h.start_turn("t1").await.unwrap_err().code,
            SCREEN_INTERRUPTED
        );
        assert!(!h.screen.watch.is_watching());
        assert!(lock(&h.api.screen().shared.slot).is_none());
        assert!(lock(&h.api.screen().shared.current).is_none());
    }

    #[tokio::test]
    async fn start_needs_the_running_turn() {
        let h = harness();
        let session = h.start().await;
        // Another turn id than the running one (`t1`): refused.
        let err = h
            .call("screen.session.start", json!({ "turnId": "t-other" }))
            .await
            .unwrap_err();
        assert_eq!(err.code, SCREEN_STALE);
        h.observe(&session).await;
    }

    #[tokio::test]
    async fn stop_with_a_turn_refuses_it_later() {
        let h = harness();
        h.api.screen().stop(Some("t9"));
        h.api.screen().owner_request();
        assert_eq!(
            h.start_turn("t9").await.unwrap_err().code,
            SCREEN_INTERRUPTED
        );
        h.start_turn("t10").await.unwrap();
    }

    #[tokio::test]
    async fn rules_saved_during_an_action_make_the_session_stale() {
        let h = harness();
        let session = h.start().await;
        let obs = h.observe(&session).await;
        // The owner saves a denied site while the typing runs.
        let screen = h.api.screen().clone();
        let once = AtomicBool::new(false);
        h.screen.react(move |_| {
            if !once.swap(true, Ordering::SeqCst) {
                screen.rules_changed();
            }
        });
        let typing = json!({ "kind": "type", "text": "bonjour" });
        let _ = h
            .call("screen.act", act_params(&session, &obs, &typing))
            .await;
        let err = h
            .call(
                "screen.observe",
                json!({ "sessionId": session, "image": false, "ax": true }),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, SCREEN_STALE);
        assert!(h.watch_stopped().await);
    }

    #[tokio::test]
    async fn cancel_stops_the_screen_before_the_brain() {
        let h = harness();
        // A brain that never comes up: every call fails.
        let supervisor = crate::brain::Supervisor::spawn(
            crate::brain::CommandSpec {
                program: "/nonexistent/ifa-brain".into(),
                args: vec![],
                cwd: None,
            },
            crate::brain::SupervisorConfig::default(),
            |_| {},
        );
        h.start().await;
        assert!(crate::agent::cancel_turn(&h.api, &supervisor, "t1")
            .await
            .is_err());
        assert!(!h.screen.watch.is_watching());
        assert_eq!(h.brain.lock().unwrap()[0].1["reason"], "user_stop");

        h.api.screen().owner_request();
        h.start_turn("t2").await.unwrap();
        let _ = crate::agent::cancel_running_turn(&h.api, &supervisor).await;
        assert!(!h.screen.watch.is_watching());
        supervisor.shutdown().await;
    }

    #[tokio::test]
    async fn drag_confirmation_names_source_and_target() {
        let h = harness();
        let session = h.start().await;
        let obs = h.observe(&session).await;
        let snapshot = obs["snapshotId"].as_str().unwrap();
        let el = |label: &str| json!({ "kind": "element", "id": node_id(&obs, label) });
        let drag = json!({ "kind": "drag", "from": el("Envoyer"), "to": el("Document") });
        h.api
            .notify("agent.event", confirm_event("r1", snapshot, &drag));
        let ev = h.ui_event(|e| e["requestId"] == "r1").await;
        assert_eq!(
            ev["summary"],
            "Ifa veut glisser « Envoyer » vers « Document » dans Éditeur"
        );
        // The source's risk counts: pressing « Envoyer » is consequential.
        assert_eq!(ev["risk"], "external");
        h.ui_event(|e| e["kind"] == "confirm_preview" && e["requestId"] == "r1")
            .await;

        // A source that cannot be read (an element of another app under the point): no
        // confirmation at all.
        h.screen.ax.set_pid(h.screen.refs.window, Some(999));
        let blind = json!({ "kind": "drag", "from": { "kind": "point", "x": 800.0, "y": 784.0 }, "to": el("Document") });
        h.api
            .notify("agent.event", confirm_event("r2", snapshot, &blind));
        assert!(!h.ui.lock().unwrap().iter().any(|e| e["requestId"] == "r2"));
    }

    #[tokio::test]
    async fn one_session_at_a_time_and_ended_with_its_turn() {
        let h = harness();
        let first = h.start().await;
        let second = h.start().await;
        assert_ne!(first, second);
        let err = h
            .call(
                "screen.observe",
                json!({ "sessionId": first, "image": false, "ax": true }),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, SCREEN_STALE);
        h.observe(&second).await;
        assert!(h.screen.watch.is_watching());
        // The turn ends: so does its session (the mouse watch stops).
        h.api.notify(
            "agent.event",
            json!({ "kind": "done", "turnId": "t1", "text": "", "conversationId": "c", "show": false, "speak": false }),
        );
        assert!(!h.screen.watch.is_watching());
        let err = h
            .call(
                "screen.observe",
                json!({ "sessionId": second, "image": false, "ax": true }),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, SCREEN_STALE);
        // Explicit end is idempotent.
        let s = h.start_turn("t3").await.unwrap();
        let ok = json!({ "ok": true });
        assert_eq!(
            h.call("screen.session.end", json!({ "sessionId": s }))
                .await
                .unwrap(),
            ok
        );
        assert_eq!(
            h.call("screen.session.end", json!({ "sessionId": s }))
                .await
                .unwrap(),
            ok
        );
        assert!(!h.screen.watch.is_watching());
    }

    #[tokio::test]
    async fn permission_errors_carry_the_permission() {
        let h = harness();
        h.screen
            .permissions
            .set(Permission::ScreenRecording, PermissionState::Denied);
        assert_eq!(
            h.call("screen.permissions", json!({})).await.unwrap(),
            json!({ "screenRecording": "denied", "accessibility": "granted" })
        );
        let session = h.start().await;
        let err = h
            .call(
                "screen.observe",
                json!({ "sessionId": session, "image": true, "ax": true }),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, SCREEN_PERMISSION_MISSING);
        assert_eq!(err.data, Some(json!({ "permission": "screenRecording" })));
        assert!(h.screen.capture.requests().is_empty());

        h.screen
            .permissions
            .set(Permission::Accessibility, PermissionState::Denied);
        let err = h.start_turn("t2").await.unwrap_err();
        assert_eq!(err.code, SCREEN_PERMISSION_MISSING);
        assert_eq!(err.data, Some(json!({ "permission": "accessibility" })));
        // No machine control on an unsupported system.
        let api = CoreApi::new(Arc::new(MemoryVault::new())).with_signals(unlocked());
        let err = api
            .request("screen.session.start", json!({ "turnId": "t" }))
            .await
            .unwrap_err();
        assert_eq!(err.code, PLATFORM_UNSUPPORTED);
    }

    #[test]
    fn error_codes_match_the_protocol() {
        let codes = [
            (
                ScreenError::PermissionMissing(Permission::Accessibility),
                -32030,
            ),
            (
                ScreenError::PrivacyRefused(ifa_screen::PrivacyReason::DeniedSite),
                -32031,
            ),
            (ScreenError::StaleSnapshot, -32032),
            (ScreenError::SecureField, -32033),
            (ScreenError::IfaWindowTarget, -32034),
            (ScreenError::Interrupted, -32035),
            (ScreenError::OutOfBounds, -32036),
            (ScreenError::UnknownElement(4), -32036),
        ];
        for (e, code) in codes {
            assert_eq!(screen_error(e.clone()).code, code, "{e:?}");
        }
        assert_eq!(
            screen_error(ScreenError::PrivacyRefused(
                ifa_screen::PrivacyReason::PrivateWindow
            ))
            .data,
            Some(json!({ "reason": "privateWindow" }))
        );
    }

    // --- Credentials and codes typed by the core (Task 12) ---------------------------------

    const SECRET: &str = "s3cr3t-Pa55";
    const LOGIN: &str = "https://login.example.com/session";

    /// Every log record of the test binary, for the "never in the logs" checks.
    static LOGS: StdMutex<Vec<String>> = StdMutex::new(Vec::new());

    struct Capture;
    impl log::Log for Capture {
        fn enabled(&self, _: &log::Metadata) -> bool {
            true
        }
        fn log(&self, r: &log::Record) {
            LOGS.lock()
                .unwrap()
                .push(format!("{} {}", r.target(), r.args()));
        }
        fn flush(&self) {}
    }

    fn capture_logs() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            let _ = log::set_boxed_logger(Box::new(Capture));
            log::set_max_level(log::LevelFilter::Trace);
        });
    }

    fn el(role: &str, title: &str, frame: Rect) -> AxAttrs {
        AxAttrs {
            role: role.into(),
            title: Some(title.into()),
            frame: Some(frame),
            enabled: true,
            ..AxAttrs::default()
        }
    }

    /// A login page `area_url` (web area with « Identifiant » and « Mot de passe du site »)
    /// in the editor window; the window source reports `web_url`. A credential is stored
    /// for login.example.com. Returns the web area.
    async fn login_page(
        h: &Harness,
        area_url: Option<&str>,
        web_url: ifa_screen::WebUrl,
    ) -> ifa_screen::AxRef {
        h.api
            .screen()
            .set_credential(
                "login.example.com",
                "moi@example.com",
                Zeroizing::new(SECRET.into()),
            )
            .await
            .unwrap();
        let mut area = el("AXWebArea", "", Rect::new(450.0, 490.0, 400.0, 150.0));
        area.url = area_url.map(String::from);
        let area = h.screen.ax.add(Some(h.screen.refs.window), area);
        h.screen.ax.add(
            Some(area),
            el(
                "AXTextField",
                "Identifiant",
                Rect::new(460.0, 530.0, 200.0, 24.0),
            ),
        );
        h.screen.ax.add(
            Some(area),
            el(
                "AXSecureTextField",
                "Mot de passe du site",
                Rect::new(460.0, 570.0, 200.0, 24.0),
            ),
        );
        h.screen.windows.set_url(web_url);
        area
    }

    fn url(u: &str) -> ifa_screen::WebUrl {
        ifa_screen::WebUrl::Url(u.into())
    }

    fn typed(h: &Harness) -> String {
        h.screen
            .poster
            .events()
            .into_iter()
            .filter_map(|e| match e {
                InputEvent::Unicode(t) => Some(t),
                _ => None,
            })
            .collect()
    }

    fn fill_params(session: &str, obs: &Value, username: Option<u64>, password: u64) -> Value {
        let mut p = json!({
            "sessionId": session,
            "snapshotId": obs["snapshotId"],
            "passwordElement": password,
            "account": "moi@example.com",
        });
        if let Some(u) = username {
            p["usernameElement"] = json!(u);
        }
        p
    }

    async fn touch_id(h: &Harness, obs: &Value, password: u64) -> Result<Value, InboundError> {
        h.call(
            "auth.biometric",
            json!({ "action": { "tool": "screen.fill_credential", "params": {
                "snapshotId": obs["snapshotId"], "account": "moi@example.com",
                "passwordElement": password } } }),
        )
        .await
    }

    /// Fill refused for `password` (and nothing typed, no Touch ID shown).
    async fn assert_fill_refused(h: &Harness, session: &str, obs: &Value, password: u64) {
        assert_eq!(
            touch_id(h, obs, password).await.unwrap_err().code,
            SCREEN_PRIVACY
        );
        let err = h
            .call(
                "screen.fill_credential",
                fill_params(session, obs, None, password),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, SCREEN_PRIVACY);
        assert!(h.bio.reasons.lock().unwrap().is_empty());
        assert!(h.nothing_posted());
    }

    #[tokio::test]
    async fn credential_value_never_in_response_or_logs() {
        capture_logs();
        let h = harness();
        let area = login_page(&h, Some(LOGIN), url(LOGIN)).await;
        let session = h.start().await;
        let obs = h.observe(&session).await;
        let listed = h
            .call(
                "credentials.list",
                json!({ "sessionId": session, "snapshotId": obs["snapshotId"] }),
            )
            .await
            .unwrap();
        assert_eq!(listed, json!({ "accounts": ["moi@example.com"] }));
        let (user, pw) = (
            node_id(&obs, "Identifiant"),
            node_id(&obs, "Mot de passe du site"),
        );
        // A click token is not enough: Touch ID only.
        let snapshot = obs["snapshotId"].as_str().unwrap();
        let mut params = fill_params(&session, &obs, Some(user), pw);
        params["approval"] = json!(h.click_token("r1", snapshot, &press(user)));
        assert_eq!(
            h.call("screen.fill_credential", params)
                .await
                .unwrap_err()
                .code,
            APPROVAL_REQUIRED
        );
        // A Touch ID token for another password field does not cover this one.
        let doc = node_id(&obs, "Document");
        assert!(touch_id(&h, &obs, doc).await.is_err());
        let bio = touch_id(&h, &obs, pw).await.unwrap();
        assert_eq!(
            h.bio.reasons.lock().unwrap().last().unwrap(),
            "Ifa veut saisir votre mot de passe de « moi@example.com » sur login.example.com"
        );
        let mut params = fill_params(&session, &obs, Some(user), pw);
        params["approval"] = bio["token"].clone();
        let done = h.call("screen.fill_credential", params).await.unwrap();
        assert!(done["changed"].is_boolean());
        assert_eq!(typed(&h), format!("moi@example.com{SECRET}"));
        let everything = format!(
            "{done} {:?} {:?} {:?} {:?} {:?}",
            h.brain.lock().unwrap(),
            h.ui.lock().unwrap(),
            h.bio.reasons.lock().unwrap(),
            h.api.screen().credentials(),
            LOGS.lock().unwrap(),
        );
        assert!(!everything.contains(SECRET), "{everything}");
        // The page now shows the password in clear: it stays masked.
        let field = h.screen.ax.kids(area)[1];
        let mut shown = el(
            "AXTextField",
            "Mot de passe du site",
            Rect::new(460.0, 570.0, 200.0, 24.0),
        );
        shown.value = Some(SECRET.into());
        h.screen.ax.set_attrs(field, shown);
        let obs = h.observe(&session).await;
        let field = obs["ax"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["label"] == "Mot de passe du site")
            .unwrap();
        assert_eq!(field["secure"], true);
        assert!(field["value"].is_null());
        assert!(!obs.to_string().contains(SECRET));
        assert!(obs["masked"].as_bool().unwrap());
    }

    #[tokio::test]
    async fn credential_refused_on_other_host() {
        for (area, web) in [
            (
                "https://example.com.evil.test/login",
                "https://example.com.evil.test/login",
            ),
            (
                "https://login.example.com.evil.test/",
                "https://login.example.com.evil.test/",
            ),
            (
                "https://sub.login.example.com/",
                "https://sub.login.example.com/",
            ),
            ("http://login.example.com/", "http://login.example.com/"),
            (
                "https://login.example.com:8443/",
                "https://login.example.com:8443/",
            ),
            // The window shows the site, but the field's own frame is another origin.
            ("https://ads.evil.test/", LOGIN),
        ] {
            let h = harness();
            login_page(&h, Some(area), url(web)).await;
            let session = h.start().await;
            let obs = h.observe(&session).await;
            let pw = node_id(&obs, "Mot de passe du site");
            assert_fill_refused(&h, &session, &obs, pw).await;
        }
    }

    #[tokio::test]
    async fn credential_needs_a_single_readable_page_address() {
        for web in [
            ifa_screen::WebUrl::Urls(vec![LOGIN.into(), "https://ads.evil.test/".into()]),
            ifa_screen::WebUrl::Unreadable,
            ifa_screen::WebUrl::NoWebArea,
        ] {
            let h = harness();
            login_page(&h, Some(LOGIN), web.clone()).await;
            let session = h.start().await;
            let obs = h.observe(&session).await;
            let pw = node_id(&obs, "Mot de passe du site");
            assert_fill_refused(&h, &session, &obs, pw).await;
        }
        // A nested frame with an unreadable address leaves its field unbound.
        let h = harness();
        let area = login_page(&h, Some(LOGIN), url(LOGIN)).await;
        let mut inner = el("AXWebArea", "", Rect::new(450.0, 600.0, 400.0, 40.0));
        inner.url = None;
        let inner = h.screen.ax.add(Some(area), inner);
        h.screen.ax.add(
            Some(inner),
            el(
                "AXSecureTextField",
                "Cadre",
                Rect::new(460.0, 605.0, 200.0, 24.0),
            ),
        );
        let session = h.start().await;
        let obs = h.observe(&session).await;
        assert_fill_refused(&h, &session, &obs, node_id(&obs, "Cadre")).await;
    }

    #[tokio::test]
    async fn credential_refused_on_non_secure_or_outside_field() {
        let h = harness();
        login_page(&h, Some(LOGIN), url(LOGIN)).await;
        let session = h.start().await;
        let obs = h.observe(&session).await;
        // The editor's own password field is outside the page.
        assert_fill_refused(&h, &session, &obs, node_id(&obs, "Mot de passe")).await;
        let user = node_id(&obs, "Identifiant");
        let pw = node_id(&obs, "Mot de passe du site");
        let err = h
            .call(
                "screen.fill_credential",
                fill_params(&session, &obs, None, user),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, -32602);
        // Nor a password field as the username field.
        let err = h
            .call(
                "screen.fill_credential",
                fill_params(&session, &obs, Some(pw), pw),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, -32602);
        assert!(h.nothing_posted());
    }

    #[tokio::test]
    async fn credential_stops_when_the_frame_changes_origin_mid_typing() {
        let h = harness();
        let area = login_page(&h, Some(LOGIN), url(LOGIN)).await;
        let session = h.start().await;
        let obs = h.observe(&session).await;
        let pw = node_id(&obs, "Mot de passe du site");
        let bio = touch_id(&h, &obs, pw).await.unwrap();
        let ax = h.screen.ax.clone();
        h.screen.react(move |a| {
            if matches!(
                a,
                ifa_screen::fakes::FakeAction::Posted(InputEvent::Unicode(_))
            ) {
                let mut attrs = ax.attrs_of(area);
                attrs.url = Some("https://evil.test/".into());
                ax.set_attrs(area, attrs);
            }
        });
        let mut params = fill_params(&session, &obs, None, pw);
        params["approval"] = bio["token"].clone();
        assert!(h.call("screen.fill_credential", params).await.is_err());
        assert_eq!(typed(&h).chars().count(), 1);
    }

    #[tokio::test]
    async fn secrets_get_never_serves_credentials() {
        let h = harness();
        login_page(&h, Some(LOGIN), url(LOGIN)).await;
        let entry = ifa_vault::credential_entry("login.example.com", "moi@example.com").unwrap();
        let err = h
            .call("secrets.get", json!({ "name": entry }))
            .await
            .unwrap_err();
        assert_eq!(err.code, crate::core_api::SECRET_NOT_ALLOWED);
        h.api
            .screen()
            .delete_credential("login.example.com", "moi@example.com")
            .await
            .unwrap();
        assert_eq!(h.api.screen().credentials(), Some(vec![]));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn credentials_index_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let h = harness();
        login_page(&h, Some(LOGIN), url(LOGIN)).await;
        let mode = std::fs::metadata(h._dir.path().join("credentials.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[tokio::test]
    async fn failed_index_save_restores_the_vault() {
        let h = harness();
        login_page(&h, Some(LOGIN), url(LOGIN)).await;
        // The index can no longer be written: its path becomes a folder.
        let file = h._dir.path().join("credentials.json");
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        let screen = h.api.screen();
        assert!(screen
            .set_credential(
                "login.example.com",
                "moi@example.com",
                Zeroizing::new("new".into())
            )
            .await
            .is_err());
        assert!(screen
            .set_credential("other.example.com", "x", Zeroizing::new("p".into()))
            .await
            .is_err());
        let vault = screen.vault.clone().unwrap();
        let old = vault
            .get(&ifa_vault::credential_entry("login.example.com", "moi@example.com").unwrap())
            .unwrap();
        assert_eq!(old.as_deref(), Some(SECRET.as_bytes()));
        assert_eq!(
            vault
                .get(&ifa_vault::credential_entry("other.example.com", "x").unwrap())
                .unwrap(),
            None
        );
    }

    /// Runs `screen.fill_from_user` on `element` and answers `answer` in the bubble.
    async fn ask_owner(
        h: &Harness,
        session: &str,
        element: u64,
        prompt: &str,
        answer: Option<&str>,
    ) -> Value {
        let obs = h.observe(session).await;
        let params = json!({ "sessionId": session, "snapshotId": obs["snapshotId"],
            "element": element, "prompt": prompt });
        let fill = h.call("screen.fill_from_user", params);
        let reply = async {
            let ev = h
                .ui_event(|e| e["kind"] == "fill_request" && e["prompt"] == prompt)
                .await;
            assert!(h
                .api
                .screen()
                .answer_fill(
                    ev["requestId"].as_str().unwrap(),
                    answer.map(|a| Zeroizing::new(a.to_string()))
                )
                .unwrap());
            ev
        };
        let (result, ev) = tokio::join!(fill, reply);
        let closed = h
            .ui_event(|e| e["kind"] == "fill_closed" && e["requestId"] == ev["requestId"])
            .await;
        assert!(closed.is_object());
        result.unwrap()
    }

    #[tokio::test]
    async fn fill_from_user_needs_the_running_turn() {
        let h = harness();
        let session = h.start().await;
        let obs = h.observe(&session).await;
        // Another turn runs now: the bubble would not show this session's request.
        h.api.notify(
            "agent.event",
            json!({ "kind": "state", "state": "acting", "turnId": "t2" }),
        );
        assert!(h.api.screen().is_live(&session));
        let params = json!({ "sessionId": session, "snapshotId": obs["snapshotId"],
            "element": node_id(&obs, "Document"), "prompt": "Code ?" });
        let r = tokio::time::timeout(
            Duration::from_secs(5),
            h.call("screen.fill_from_user", params),
        )
        .await
        .expect("refused at once");
        assert!(r.is_err());
        assert!(h
            .ui
            .lock()
            .unwrap()
            .iter()
            .all(|e| e["kind"] != "fill_request"));
    }

    #[tokio::test]
    async fn fill_from_user_bypasses_brain() {
        capture_logs();
        let h = harness();
        let session = h.start().await;
        let obs = h.observe(&session).await;
        let doc = node_id(&obs, "Document");
        // Refused, or not shaped like a code for a visible field: nothing typed.
        for (prompt, answer) in [
            ("Code ?", None),
            ("Code 2 ?", Some("ceci est une phrase entière")),
            ("Code 3 ?", Some("12\u{200B}34")),
        ] {
            let r = ask_owner(&h, &session, doc, prompt, answer).await;
            assert_eq!(r, json!({ "filled": false }), "{prompt}");
        }
        assert!(h.nothing_posted());
        let r = ask_owner(&h, &session, doc, "Code reçu par SMS ?", Some("482913")).await;
        assert_eq!(r, json!({ "filled": true }));
        assert_eq!(typed(&h), "482913");
        let ev = h
            .ui_event(|e| e["kind"] == "fill_request" && e["prompt"] == "Code reçu par SMS ?")
            .await;
        assert_eq!(ev["app"], "Éditeur");
        assert_eq!(ev["visible"], true);
        assert!(ev["host"].is_null());
        // The bubble keeps only events of its turn: both carry it.
        assert_eq!(ev["turnId"], "t1");
        let closed = h
            .ui_event(|e| e["kind"] == "fill_closed" && e["requestId"] == ev["requestId"])
            .await;
        assert_eq!(closed["turnId"], "t1");
        assert!(!LOGS.lock().unwrap().is_empty(), "no log record captured");
        let elsewhere = format!("{:?} {:?}", h.brain.lock().unwrap(), LOGS.lock().unwrap());
        assert!(!elsewhere.contains("482913"));
        // The field stays masked afterwards.
        let obs = h.observe(&session).await;
        let field = obs["ax"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["label"] == "Document")
            .unwrap();
        assert!(field["value"].is_null());
        assert_eq!(field["masked"], true);
        assert_eq!(field["secure"], false);
        assert_eq!(UiEvent::FillRequest.windows(), Some(&["bubble"][..]));
        // A new session (new turn) after the fill: still hidden, even shown in clear.
        let mut shown = el(
            "AXTextArea",
            "Document",
            Rect::new(120.0, 100.0, 760.0, 380.0),
        );
        shown.value = Some("482913".into());
        h.screen.ax.set_attrs(h.screen.refs.document, shown);
        h.call("screen.session.end", json!({ "sessionId": session }))
            .await
            .unwrap();
        let again = h.start_turn("t2").await.unwrap();
        let obs = h.observe(&again).await;
        assert!(!obs.to_string().contains("482913"));
        assert!(obs["masked"].as_bool().unwrap());
        // A retry on the masked plain field goes through the plain path.
        let r = ask_owner(&h, &again, doc, "Nouveau code ?", Some("771100")).await;
        assert_eq!(r, json!({ "filled": true }));

        // A brain-sent fill_request is never relayed.
        let before = h.ui.lock().unwrap().len();
        h.api.notify(
            "agent.event",
            json!({ "kind": "fill_request", "turnId": "t1", "requestId": "x", "prompt": "p" }),
        );
        assert_eq!(h.ui.lock().unwrap().len(), before);
    }

    #[tokio::test]
    async fn one_pending_fill_per_session_and_stop_closes_it() {
        let h = harness();
        let session = h.start().await;
        let obs = h.observe(&session).await;
        let doc = node_id(&obs, "Document");
        let params = json!({ "sessionId": session, "snapshotId": obs["snapshotId"],
            "element": doc, "prompt": "Code ?" });
        let first = h.call("screen.fill_from_user", params.clone());
        let second_then_stop = async {
            h.ui_event(|e| e["kind"] == "fill_request").await;
            let err = h
                .call("screen.fill_from_user", params.clone())
                .await
                .unwrap_err();
            assert_eq!(err.code, -32602);
            h.api.screen().stop(None);
        };
        let (result, ()) = tokio::join!(first, second_then_stop);
        assert_eq!(result.unwrap(), json!({ "filled": false }));
        h.ui_event(|e| e["kind"] == "fill_closed").await;
        assert!(h.nothing_posted());
    }

    #[tokio::test]
    async fn fill_value_refused_during_and_just_after_synthetic_input() {
        let h = harness();
        let session = h.start().await;
        let obs = h.observe(&session).await;
        let doc = node_id(&obs, "Document");
        let params = json!({ "sessionId": session, "snapshotId": obs["snapshotId"],
            "element": doc, "prompt": "Code ?" });
        let code = || Some(Zeroizing::new("482913".to_string()));
        let fill = h.call("screen.fill_from_user", params.clone());
        let answers = async {
            let ev = h.ui_event(|e| e["kind"] == "fill_request").await;
            let id = ev["requestId"].as_str().unwrap();
            let screen = h.api.screen();
            // A code request in the bubble holds the alert cards hidden.
            assert!(screen.holds_alerts());
            // While the core posts events, a value is refused and the request stays open.
            let guard = InputGuard::begin(&screen.shared);
            let later = Instant::now() + Duration::from_secs(10);
            assert_eq!(
                screen.answer_fill_at(id, code(), later).unwrap_err(),
                SYNTHETIC_INPUT_ERROR
            );
            drop(guard);
            let soon = Instant::now() + Duration::from_millis(800);
            assert_eq!(
                screen.answer_fill_at(id, code(), soon).unwrap_err(),
                SYNTHETIC_INPUT_ERROR
            );
            let quiet = Instant::now() + SYNTHETIC_INPUT_TAIL + Duration::from_millis(100);
            assert!(screen.answer_fill_at(id, code(), quiet).unwrap());
        };
        let (result, ()) = tokio::join!(fill, answers);
        assert_eq!(result.unwrap(), json!({ "filled": true }));
        assert!(!h.api.screen().holds_alerts());

        // A refusal always goes through, even during synthetic input.
        let obs = h.observe(&session).await;
        let params = json!({ "sessionId": session, "snapshotId": obs["snapshotId"],
            "element": doc, "prompt": "Autre code ?" });
        let fill = h.call("screen.fill_from_user", params);
        let refuse = async {
            let ev = h.ui_event(|e| e["prompt"] == "Autre code ?").await;
            let _guard = InputGuard::begin(&h.api.screen().shared);
            assert!(h
                .api
                .screen()
                .answer_fill_at(ev["requestId"].as_str().unwrap(), None, Instant::now())
                .unwrap());
        };
        let (result, ()) = tokio::join!(fill, refuse);
        assert_eq!(result.unwrap(), json!({ "filled": false }));
    }

    #[tokio::test]
    async fn confirm_refused_during_and_just_after_synthetic_input() {
        let h = harness();
        let session = h.start().await;
        let obs = h.observe(&session).await;
        let snapshot = obs["snapshotId"].as_str().unwrap();
        let send = press(node_id(&obs, "Envoyer"));
        // While the core posts events, an approval is refused and the card stays.
        h.api
            .notify("agent.event", confirm_event("r1", snapshot, &send));
        let guard = InputGuard::begin(&h.api.screen().shared);
        // Synthetic input holds the alert cards hidden: no posted click can land on one.
        assert!(h.api.screen().holds_alerts());
        let later = Instant::now() + Duration::from_secs(10);
        assert_eq!(
            h.api.answer_confirm_at("r1", true, later).unwrap_err(),
            SYNTHETIC_INPUT_ERROR
        );
        drop(guard);
        assert!(!h.api.screen().holds_alerts());
        // Just after: still refused; a refusal always goes through.
        let soon = Instant::now() + Duration::from_millis(800);
        assert_eq!(
            h.api.answer_confirm_at("r1", true, soon).unwrap_err(),
            SYNTHETIC_INPUT_ERROR
        );
        let quiet = Instant::now() + SYNTHETIC_INPUT_TAIL + Duration::from_millis(100);
        assert!(h.api.answer_confirm_at("r1", true, quiet).unwrap()["approval"].is_string());
        h.api
            .notify("agent.event", confirm_event("r2", snapshot, &send));
        assert_eq!(
            h.api.answer_confirm_at("r2", false, soon).unwrap()["approved"],
            false
        );

        // A real action tells the bubble when synthetic input starts and stops.
        let token = h.click_token("r3", snapshot, &send);
        let mut params = act_params(&session, &obs, &send);
        params["approval"] = json!(token);
        h.ui.lock().unwrap().clear();
        h.call("screen.act", params).await.unwrap();
        let input: Vec<Value> =
            h.ui.lock()
                .unwrap()
                .iter()
                .filter(|e| e["kind"] == "screen_input")
                .cloned()
                .collect();
        assert_eq!(
            input,
            vec![
                json!({ "kind": "screen_input", "turnId": "t1", "active": true }),
                json!({ "kind": "screen_input", "turnId": "t1", "active": false }),
            ]
        );
        assert_eq!(UiEvent::ScreenInput.windows(), Some(&["bubble"][..]));
        h.api
            .notify("agent.event", confirm_event("r4", snapshot, &send));
        let soon = Instant::now() + Duration::from_millis(800);
        assert_eq!(
            h.api.answer_confirm_at("r4", true, soon).unwrap_err(),
            SYNTHETIC_INPUT_ERROR
        );
        // The brain cannot send it.
        let before = h.ui.lock().unwrap().len();
        h.api.notify(
            "agent.event",
            json!({ "kind": "screen_input", "turnId": "t1", "active": false }),
        );
        assert_eq!(h.ui.lock().unwrap().len(), before);
    }
}
