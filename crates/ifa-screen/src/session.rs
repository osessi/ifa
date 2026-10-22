//! Session de contrôle de la machine : observer (capture et arbre, la
//! confidentialité d'abord), classer, agir avec tous les garde-fous, puis
//! vérifier l'effet. Logique pure sur les traits des autres modules, testée
//! par `tests/session.rs` avec `fakes::FakeScreen`.
//!
//! Règles tenues ici :
//! - aucune capture sans Enregistrement de l'écran, aucun événement ni
//!   écoute sans Accessibilité (rien qui puisse afficher une invite) ;
//! - le verdict de confidentialité (adresse de la page comprise) précède la
//!   capture **et** la lecture de l'arbre, et il est vérifié de nouveau
//!   après chacune ;
//! - seul le dernier instantané est valable, et une seule action par
//!   instantané : après une action, il faut réobserver ;
//! - jamais de clic dans une fenêtre d'Ifa ni de touche quand le focus y
//!   est ; jamais de frappe dans un champ secret, sauf par
//!   [`ScreenSession::type_secret`] (appelé par le cœur, jamais par le
//!   modèle) ;
//! - l'interruption est vérifiée entre chaque événement ; sur interruption,
//!   erreur, fin ou destruction de la session, tout ce qui reste enfoncé est
//!   relâché ([`EventPoster::release_all`]).
//!
//! L'écoute de l'interruption ne voit que la souris (déplacements, appuis,
//! défilement à la molette ou au trackpad) : les gestes du trackpad
//! (pincement, rotation, balayage à trois doigts) ne sont pas dans son
//! masque et n'interrompent pas ; « Fa, stop » ou le bouton de la bulle
//! lèvent le même drapeau ([`ScreenSession::cancel_flag`]).

use std::sync::{Arc, OnceLock};
use std::time::Instant;

use unicode_segmentation::UnicodeSegmentation;
use zeroize::{Zeroize, Zeroizing};

use crate::ax::{
    build_snapshot, is_secure, AxAttrs, AxBudget, AxIndex, AxNode, AxRef, AxSnapshot, AxSource,
    AX_ALT_LABELS_MAX, AX_ANCESTOR_LABELS_MAX, AX_LABEL_MAX_CHARS, AX_VALUE_MAX_CHARS,
    FRAME_TOLERANCE,
};
use crate::capture::{front_window, CaptureTarget, ModelCapture, Scene, EVERYWHERE};
use crate::diff::{
    frame_change, is_settled, FrameChange, Thumbnail, SETTLE_MAX_MS, SETTLE_POLL_MS,
};
use crate::geometry::{DisplayLayout, DisplaySource, ImageSpace, MAX_IMAGE_LONG_EDGE};
use crate::image::PreparedImage;
use crate::input::{
    click_plan, drag_plan, parse_shortcut, scroll_plan, shortcut_plan, typing_plan, EventPoster,
    InputEvent, KeyName, KeyboardLayout, MouseButton, TypingPace, MAX_TYPED_CHARS,
    MAX_UNICODE_UNITS,
};
use crate::interrupt::{ActivityWatch, CancelFlag, WatchGuard};
use crate::permissions::PermissionProbe;
use crate::privacy::{
    page_host, privacy_verdict, window_mask, AppAccess, PrivacyRules, PrivacyVerdict, WebUrl,
    WindowSource,
};
use crate::risk::{classify_action, classify_drag, ActionRisk, RiskReason, ScreenAction, Target};
use crate::types::{AppInfo, Permission, PermissionState, Point, PrivacyReason, Rect, WindowInfo};
use crate::{Result, ScreenError};

/// Pause entre deux morceaux d'un secret tapé, en millisecondes (fixe : le
/// rythme ne dit rien du secret ; pas d'événement `Sleep` posté).
const SECRET_PACE_MS: u64 = 20;
/// Tranche d'une attente ([`ScreenAction::Wait`]) : l'interruption est
/// vérifiée entre deux tranches.
const WAIT_SLICE_MS: u32 = 100;

/// Horloge de la session : instant courant et attente. Injectée pour que
/// les tests ne dorment pas.
pub trait SessionClock: Send + Sync {
    /// Millisecondes écoulées depuis une origine fixe.
    fn now_ms(&self) -> u64;
    fn sleep_ms(&self, ms: u64);
}

/// Horloge du système.
#[derive(Debug, Clone, Copy)]
pub struct SystemClock {
    origin: Instant,
}

impl SystemClock {
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionClock for SystemClock {
    fn now_ms(&self) -> u64 {
        u64::try_from(self.origin.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn sleep_ms(&self, ms: u64) {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
}

/// Disposition du clavier lue au premier raccourci de la session (et non à
/// sa création : la lecture passe par le fil principal sur macOS). Une
/// lecture qui échoue laisse la disposition vide : chaque raccourci à
/// caractère est alors refusé (`InvalidInput`), les touches nommées passent.
pub(crate) struct LazyLayout {
    cell: OnceLock<Option<Box<dyn KeyboardLayout>>>,
    load: Box<dyn Fn() -> Result<Box<dyn KeyboardLayout>> + Send + Sync>,
}

impl LazyLayout {
    pub(crate) fn new(
        load: impl Fn() -> Result<Box<dyn KeyboardLayout>> + Send + Sync + 'static,
    ) -> Self {
        Self {
            cell: OnceLock::new(),
            load: Box::new(load),
        }
    }
}

impl KeyboardLayout for LazyLayout {
    fn keycode_for(&self, c: char) -> Option<u16> {
        self.cell
            .get_or_init(|| (self.load)().ok())
            .as_ref()
            .and_then(|l| l.keycode_for(c))
    }
}

/// Tout ce dont une session a besoin, chaque partie derrière son trait.
/// `default_screen()` construit celles du système ; `fakes::FakeScreen`,
/// un écran simulé.
#[derive(Clone)]
pub struct ScreenBackends {
    pub permissions: Arc<dyn PermissionProbe>,
    pub displays: Arc<dyn DisplaySource>,
    pub windows: Arc<dyn WindowSource>,
    /// Capture pour le modèle : confidentialité toujours appliquée.
    pub capture: Arc<ModelCapture>,
    pub ax: Arc<dyn AxSource>,
    pub poster: Arc<dyn EventPoster>,
    pub layout: Arc<dyn KeyboardLayout>,
    pub watch: Arc<dyn ActivityWatch>,
    /// Opens trusted starts in the default browser ([`ScreenSession::open_url`]).
    pub opener: Arc<dyn crate::open::UrlOpener>,
    pub clock: Arc<dyn SessionClock>,
}

impl std::fmt::Debug for ScreenBackends {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScreenBackends").finish_non_exhaustive()
    }
}

/// Ce qu'une observation doit rendre.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObserveRequest {
    pub target: CaptureTarget,
    /// Capture d'écran (Enregistrement de l'écran requis).
    pub image: bool,
    /// Arbre d'accessibilité de la fenêtre active.
    pub ax: bool,
    /// Grand côté maximal de l'image (borné à [`MAX_IMAGE_LONG_EDGE`]).
    pub max_long_edge: u32,
}

impl Default for ObserveRequest {
    fn default() -> Self {
        Self {
            target: CaptureTarget::FrontWindow,
            image: true,
            ax: true,
            max_long_edge: MAX_IMAGE_LONG_EDGE,
        }
    }
}

/// Résultat d'une observation : ce que le modèle voit.
#[derive(Debug, Clone, PartialEq)]
pub struct Observation {
    /// À rappeler à [`ScreenSession::act`] ; seul le dernier est valable.
    pub snapshot_id: u64,
    pub app: AppInfo,
    /// Front window observed (`None`: none found).
    pub window_id: Option<u32>,
    pub window_title: Option<String>,
    /// Adresse de la page de la fenêtre active, si elle en a une.
    pub url: Option<String>,
    pub image: Option<PreparedImage>,
    pub ax: Option<AxSnapshot>,
    /// Une zone au moins de l'image a été noircie.
    pub masked: bool,
    /// Page address of the active window as the window source read it (`Url` only when
    /// there is exactly one readable web area): what credentials are bound to.
    pub web_url: WebUrl,
    /// Source of the local-only rule the front app or page matched.
    pub source: Option<String>,
    /// Only an on-device model may see this observation.
    pub local_only: bool,
}

/// Effet d'une action.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ActOutcome {
    pub change: FrameChange,
    /// Temps d'attente de la stabilité de l'écran, en millisecondes.
    pub settled_ms: u32,
}

/// Classification of an action with the nodes it was read from, for the
/// core's confirmation text: target (drop target of a drag), drag source,
/// and keyboard focus for typing and keys.
#[derive(Debug, Clone, PartialEq)]
pub struct Classification {
    pub risk: ActionRisk,
    pub reason: RiskReason,
    pub target: Option<AxNode>,
    pub source: Option<AxNode>,
    pub focused: Option<AxNode>,
}

/// What a send would send ([`ScreenSession::send_context`]): `None` fields are not verifiable.
#[derive(Debug)]
pub struct SendContext {
    pub message: Option<Zeroizing<String>>,
    pub recipients: Option<crate::send_to::SendRecipients>,
    /// Role and visible frame of the focused field the message was read from.
    pub field: Option<(String, Rect)>,
}

/// Façade du contrôle de la machine (spec §8), implémentée par
/// [`ScreenSession`].
pub trait ScreenControl: Sized {
    fn start(
        b: ScreenBackends,
        rules: PrivacyRules,
        on_interrupt: Box<dyn Fn() + Send + Sync>,
    ) -> Result<Self>;
    fn observe(&mut self, req: ObserveRequest) -> Result<Observation>;
    fn classify(
        &self,
        snapshot_id: u64,
        a: &ScreenAction,
    ) -> Result<(ActionRisk, RiskReason, Option<AxNode>)>;
    fn act(
        &mut self,
        snapshot_id: u64,
        a: &ScreenAction,
        approved: ActionRisk,
    ) -> Result<ActOutcome>;
    fn type_secret(
        &mut self,
        snapshot_id: u64,
        element: u32,
        secret: Zeroizing<String>,
    ) -> Result<ActOutcome>;
    fn end(self);
}

/// Ce que la session retient d'une observation.
#[derive(Debug)]
struct Snapshot {
    id: u64,
    layout_fingerprint: u64,
    app: AppInfo,
    /// Fenêtre active au moment de l'observation.
    window: Option<WindowInfo>,
    /// Adresse de la page de la fenêtre active lue à l'observation : une
    /// autre adresse au moment d'agir périme l'instantané.
    url: WebUrl,
    space: Option<ImageSpace>,
    /// Cible capturée (fenêtre résolue), pour les miniatures de vérification.
    capture_target: Option<CaptureTarget>,
    thumbnail: Option<Thumbnail>,
    nodes: Vec<AxNode>,
    index: AxIndex,
    ax_signature: Option<u64>,
}

impl Snapshot {
    fn window_id(&self) -> Option<u32> {
        self.window.as_ref().map(|w| w.id)
    }
}

/// État vérifié juste avant une action (garde-fous 2 et 3).
struct Checked {
    scene: Scene,
    layout: DisplayLayout,
}

/// Étape d'un plan d'exécution. Avant chaque appui de touche ou texte, la
/// session vérifie que l'application et la fenêtre actives sont celles de
/// l'instantané ; avant chaque appui de la souris (et chaque pression
/// d'accessibilité), la fenêtre sous le point.
enum Step {
    Event(InputEvent),
    /// Pression d'accessibilité sur l'élément, au centre `Point` de son cadre.
    Press(AxRef, Point),
    /// Après le clic qui précède une frappe : focus vérifié en entier.
    CheckFocus,
}

/// Suivi d'une exécution ([`ScreenSession::run`]).
struct RunState {
    pace_ms: u64,
    /// Frappe d'un secret : cadre du champ de mot de passe, revérifié juste
    /// avant chaque morceau.
    secret: Option<(Rect, Option<String>)>,
    /// Point d'appui de la souris tant que le bouton est enfoncé.
    down: Option<Point>,
    /// Point de dépôt d'un glisser (relâchement ailleurs qu'à l'appui).
    drop_at: Option<Point>,
    /// Événements clavier déjà vérifiés.
    keyboard: usize,
    /// Événements déjà envoyés.
    posted: usize,
}

/// Plan d'une action, prêt à exécuter, et point visé.
struct Plan {
    steps: Vec<Step>,
    focus: Option<Point>,
}

/// Étapes d'un secret : chaque texte est effacé de la mémoire à la
/// destruction, même sur une sortie anticipée.
struct SecretSteps(Vec<Step>);

impl Drop for SecretSteps {
    fn drop(&mut self) {
        for step in &mut self.0 {
            if let Step::Event(InputEvent::Unicode(s)) = step {
                s.zeroize();
            }
        }
    }
}

/// Nombre d'événements clavier entre deux vérifications complètes du focus
/// pendant une frappe (en plus de la première et de chaque Entrée).
const FOCUS_CHECK_EVERY: usize = 8;
/// Écart toléré entre le cadre du focus et celui du champ secret visé, en
/// points, sur chaque bord.
const SECRET_FRAME_TOLERANCE: f64 = 2.0;
/// Ancestors searched for the web area around a secret field.
const WEB_AREA_SEARCH_DEPTH: usize = 64;
/// Rôle d'un champ de mot de passe.
const SECURE_ROLE: &str = "AXSecureTextField";

/// Session de contrôle de la machine. Tant qu'elle existe, l'écoute de la
/// souris tourne ; elle s'arrête à [`ScreenSession::end`] ou à la
/// destruction, après le relâchement de tout ce qui reste enfoncé.
///
/// Une interruption (souris de l'utilisateur, [`CancelFlag`] levé) est
/// définitive pour la session : toute action suivante rend `Interrupted`,
/// l'observation reste permise ; reprendre demande une nouvelle session.
pub struct ScreenSession {
    b: ScreenBackends,
    rules: PrivacyRules,
    cancel: CancelFlag,
    guard: Option<WatchGuard>,
    next_id: u64,
    current: Option<Snapshot>,
    rng: fastrand::Rng,
    /// Origin of a mouse button still held by a running plan (released at
    /// that point on drop).
    held_origin: std::sync::Mutex<Option<Point>>,
    /// Windows where a secret or code was typed (kept by the core across sessions).
    protected: Vec<Protected>,
    /// Front app to bring back when the session ends ([`ScreenSession::restore_front_on_end`]).
    restore: Option<AppInfo>,
}

/// A window where a secret or code was typed. Whenever that window is on screen and shows
/// that page (an unreadable address counts as that page), every text field in it is hidden:
/// no value in the tree, blacked out in images. Released only when the window no longer
/// exists (closed, or its app quit) — never on a page change, minimising or hiding.
#[derive(Debug, Clone, PartialEq)]
pub struct Protected {
    pub pid: i32,
    /// `None`: every window of `pid`.
    pub window: Option<u32>,
    /// Origin and path of each web area of the page (empty: not a readable web page).
    pub pages: Vec<String>,
    /// Frame of the filled field when it was typed into, always masked.
    pub frame: Option<Rect>,
}

/// Padding around masked fields, for movement between the capture and the tree read.
const MASK_PAD: f64 = 8.0;

fn padded(r: Rect) -> Rect {
    Rect::new(
        r.x - MASK_PAD,
        r.y - MASK_PAD,
        r.w + 2.0 * MASK_PAD,
        r.h + 2.0 * MASK_PAD,
    )
}

/// `scheme://host[:port]/path` of `url`, lower-case origin, without query or fragment.
fn page_of(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    let path = &tail[..tail.find(['?', '#']).unwrap_or(tail.len())];
    Some(format!(
        "{}://{}{}",
        scheme.to_ascii_lowercase(),
        authority.to_ascii_lowercase(),
        path
    ))
}

/// Pages of the window's address (empty when unknown or not a web page).
fn page_keys(url: &WebUrl) -> Vec<String> {
    match url {
        WebUrl::Url(u) => page_of(u).into_iter().collect(),
        WebUrl::Urls(us) => us.iter().filter_map(|u| page_of(u)).collect(),
        WebUrl::NoWebArea | WebUrl::Unreadable => Vec::new(),
    }
}

/// The front window of the front app in `scene`.
fn front_window_of(scene: &Scene) -> Option<&WindowInfo> {
    scene
        .front
        .as_ref()
        .and_then(|f| front_window(&scene.windows, f))
}

impl Protected {
    /// Applies to window `w` of `scene`: same window, and the same page when `w` is the
    /// front window (any page of the window matching, or an unknown address).
    fn shows(&self, w: &WindowInfo, scene: &Scene) -> bool {
        if w.owner.pid != self.pid || self.window.is_some_and(|id| id != w.id) {
            return false;
        }
        if front_window_of(scene).is_none_or(|f| f.id != w.id) {
            return true;
        }
        let now = page_keys(&scene.url);
        self.pages.is_empty() || now.is_empty() || now.iter().any(|k| self.pages.contains(k))
    }

    /// Its window still exists, on screen or not.
    fn alive(&self, scene: &Scene, src: &dyn WindowSource) -> bool {
        let on_screen = scene
            .windows
            .iter()
            .any(|w| w.owner.pid == self.pid && self.window.is_none_or(|id| w.id == id));
        match self.window {
            _ if on_screen => true,
            Some(id) => src.window_exists(self.pid, id).unwrap_or(true),
            None => true,
        }
    }
}

/// Text input of the tree (password field included).
fn is_text_input(n: &AxNode) -> bool {
    n.secure || crate::ax::TEXT_INPUT_ROLES.contains(&n.role.as_str()) || n.role == SECURE_ROLE
}

impl std::fmt::Debug for ScreenSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScreenSession")
            .field("snapshot", &self.current.as_ref().map(|s| s.id))
            .field("cancelled", &self.cancel.is_cancelled())
            .field("watching", &self.guard.is_some())
            .finish_non_exhaustive()
    }
}

/// `Ok` si `p` est accordée ; `Unsupported` sur un système sans
/// implémentation ; `PermissionMissing(p)` sinon.
fn require(probe: &dyn PermissionProbe, p: Permission) -> Result<()> {
    match probe.status().get(p) {
        PermissionState::Granted => Ok(()),
        PermissionState::Unsupported => Err(ScreenError::Unsupported),
        PermissionState::Denied => Err(ScreenError::PermissionMissing(p)),
    }
}

/// Vrai champ de mot de passe : rôle ou sous-rôle `AXSecureTextField`, lus
/// sans incertitude (un champ seulement libellé « Mot de passe » ne l'est
/// pas : le texte y serait affiché en clair).
fn is_password_field(a: &AxAttrs) -> bool {
    !a.uncertain && (a.role == SECURE_ROLE || a.subrole.as_deref() == Some(SECURE_ROLE))
}

/// Même cadre, à [`SECRET_FRAME_TOLERANCE`] près sur chaque bord.
fn same_frame(a: &Rect, b: &Rect) -> bool {
    let t = SECRET_FRAME_TOLERANCE;
    (a.x - b.x).abs() <= t
        && (a.y - b.y).abs() <= t
        && (a.w - b.w).abs() <= t
        && (a.h - b.h).abs() <= t
}

impl ScreenSession {
    /// Ouvre une session : exige l'Accessibilité (sinon
    /// `PermissionMissing(Accessibility)`, sans rien démarrer), puis démarre
    /// l'écoute de la souris. `on_interrupt` est appelé à chaque
    /// interruption détectée (peut-être plusieurs fois), après la levée du
    /// drapeau d'annulation ; l'écoute continue jusqu'à la fin de la session.
    pub fn start(
        b: ScreenBackends,
        rules: PrivacyRules,
        on_interrupt: Box<dyn Fn() + Send + Sync>,
    ) -> Result<Self> {
        require(b.permissions.as_ref(), Permission::Accessibility)?;
        let cancel = CancelFlag::new();
        let flag = cancel.clone();
        let guard = b.watch.start(Box::new(move || {
            flag.cancel();
            on_interrupt();
        }))?;
        Ok(Self {
            b,
            rules,
            cancel,
            guard: Some(guard),
            next_id: 1,
            current: None,
            rng: fastrand::Rng::new(),
            held_origin: std::sync::Mutex::new(None),
            protected: Vec::new(),
            restore: None,
        })
    }

    /// Records the front app now; [`Self::end_and_restore`] brings it back to the front if it
    /// is still running, not denied, and no longer in front.
    pub fn restore_front_on_end(&mut self) {
        self.restore = self.b.windows.frontmost().ok().flatten();
    }

    fn restore_front(&mut self) {
        let Some(app) = self.restore.take() else {
            return;
        };
        let windows = self.b.windows.as_ref();
        let Ok(scene) = Scene::read(windows) else {
            return;
        };
        // Never over a front app Ifa may not see (denied, private, unverifiable page), Ifa
        // itself or a protected window: the owner went there on purpose.
        let Some(front) = scene.front.as_ref() else {
            return;
        };
        if self.rules.app_access(&app) == AppAccess::Denied
            || front.pid == app.pid
            || front.pid == self.rules.own_pid
            || self.protected.iter().any(|p| p.pid == front.pid)
            || matches!(
                scene.verdict(&self.rules, EVERYWHERE),
                PrivacyVerdict::Refuse(_)
            )
        {
            return;
        }
        // An app that quit cannot be activated: nothing to bring back.
        if windows.activate(app.pid).is_err() {
            log::debug!("front app not restored");
        }
    }

    /// Drapeau d'annulation de la session (« Fa, stop », bouton de la bulle).
    pub fn cancel_flag(&self) -> CancelFlag {
        self.cancel.clone()
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    /// Termine la session : relâche ce qui reste enfoncé, arrête l'écoute.
    pub fn end(self) {
        drop(self);
    }

    /// Ends the session after a normal finish: the front app recorded by
    /// [`Self::restore_front_on_end`] is brought back unless the session was cancelled or
    /// interrupted. Plain [`Self::end`] or a drop never restores.
    pub fn end_and_restore(mut self) {
        if !self.cancel.is_cancelled() {
            self.restore_front();
        }
    }

    /// The checks of [`ScreenSession::open_url`], without opening (for the owner's card):
    /// gives the address that would open (ASCII host, printable ASCII only).
    pub fn check_open_url(&self, url: &str) -> Result<String> {
        self.ensure_not_cancelled()?;
        crate::open::check_open_url(url, &self.rules)
    }

    /// Opens `url` in the owner's default browser (a trusted start, never a model action):
    /// `Interrupted` once the session is cancelled; `InvalidInput` unless https, at most
    /// [`crate::MAX_URL_BYTES`], no userinfo and a valid host; `PrivacyRefused` for a denied,
    /// refused or sensitive page. Nothing is opened on a refusal. The current snapshot is
    /// stale afterwards, even on failure (the front window is about to change).
    pub fn open_url(&mut self, url: &str) -> Result<()> {
        self.current = None;
        self.ensure_not_cancelled()?;
        let opened = crate::open::check_open_url(url, &self.rules)?;
        self.b.opener.open(&opened)
    }

    /// Observe l'écran, dans cet ordre :
    ///
    /// 1. autorisations : image demandée sans Enregistrement de l'écran →
    ///    `PermissionMissing(ScreenRecording)` sans aucune capture ; arbre
    ///    demandé sans Accessibilité → `PermissionMissing(Accessibility)` ;
    /// 2. Ifa au premier plan → `IfaWindowTarget`, sans capture ;
    /// 3. fenêtres et verdict de confidentialité (adresse de la page
    ///    comprise) : refus → `PrivacyRefused` ;
    /// 4. capture (processus interdits et Ifa exclus, nouvelle vérification
    ///    juste après) et image préparée avec les masques ;
    /// 5. arbre de la fenêtre active, puis nouvelle vérification (même
    ///    application, fenêtre et adresse, verdict toujours permis, adresse
    ///    de l'arbre permise) : sinon l'arbre est jeté.
    ///
    /// Tout instantané précédent devient périmé, même en cas d'échec.
    pub fn observe(&mut self, req: ObserveRequest) -> Result<Observation> {
        self.current = None;
        if req.max_long_edge == 0 {
            return Err(ScreenError::InvalidInput(
                "grand côté maximal nul".to_string(),
            ));
        }
        if req.image {
            require(self.b.permissions.as_ref(), Permission::ScreenRecording)?;
        }
        if req.ax {
            require(self.b.permissions.as_ref(), Permission::Accessibility)?;
        }
        let windows = self.b.windows.as_ref();
        if windows
            .frontmost()?
            .is_some_and(|f| f.pid == self.rules.own_pid)
        {
            return Err(ScreenError::IfaWindowTarget);
        }
        let layout_fingerprint = self.b.displays.layout()?.fingerprint();

        let mut image = None;
        let mut masked = false;
        let mut capture_target = None;
        let mut thumbnail = None;
        // Tree read right after the capture when a protected window is in front: its text
        // fields are blacked out wherever they are now.
        let mut early_tree: Option<(AxSnapshot, AxIndex)> = None;
        let scene = if req.image {
            let ax_src = self.b.ax.as_ref();
            let permissions = self.b.permissions.as_ref();
            let protected = &self.protected;
            // Every protected window on screen over the capture: its text fields (front
            // window, tree fully read) or the whole window (behind, or tree incomplete).
            let mut mask_fields = |scene: &Scene, region: Rect| -> Result<Vec<Rect>> {
                let mut rects = Vec::new();
                for w in scene
                    .windows
                    .iter()
                    .filter(|w| w.on_screen && w.bounds.intersects(&region))
                {
                    let entries: Vec<&Protected> =
                        protected.iter().filter(|p| p.shows(w, scene)).collect();
                    if entries.is_empty() {
                        continue;
                    }
                    rects.extend(entries.iter().filter_map(|p| p.frame).map(padded));
                    let front = front_window_of(scene).is_some_and(|f| f.id == w.id);
                    let tree = (front && require(permissions, Permission::Accessibility).is_ok())
                        .then(|| build_snapshot(ax_src, w.owner.pid, w.bounds, AxBudget::DEFAULT))
                        .and_then(|t| t.ok())
                        .filter(|(t, _)| !t.truncated);
                    match tree {
                        Some((tree, idx)) => {
                            rects.extend(
                                tree.nodes
                                    .iter()
                                    .filter(|n| is_text_input(n))
                                    .map(|n| padded(n.frame)),
                            );
                            early_tree = Some((tree, idx));
                        }
                        None => rects.push(w.bounds),
                    }
                }
                Ok(rects)
            };
            let (mc, target, scene) = self.b.capture.capture_with_scene(
                windows,
                &self.rules,
                req.target,
                req.max_long_edge,
                layout_fingerprint,
                &mut mask_fields,
            )?;
            image = Some(mc.image);
            masked = mc.masked;
            capture_target = Some(target);
            thumbnail = Some(mc.thumbnail);
            scene
        } else {
            let scene = Scene::read(windows)?;
            if let PrivacyVerdict::Refuse(reason) = scene.verdict(&self.rules, EVERYWHERE) {
                return Err(ScreenError::PrivacyRefused(reason));
            }
            scene
        };
        let (source, local_only) = match scene.verdict(&self.rules, EVERYWHERE) {
            PrivacyVerdict::Allow {
                source, local_only, ..
            } => (source, local_only),
            PrivacyVerdict::Refuse(reason) => return Err(ScreenError::PrivacyRefused(reason)),
        };
        let src = self.b.windows.as_ref();
        self.protected.retain(|p| p.alive(&scene, src));
        // Fail closed: a protected app whose front window cannot be resolved stays masked.
        let protect = match front_window_of(&scene) {
            Some(w) => self.protected.iter().any(|p| p.shows(w, &scene)),
            None => scene
                .front
                .as_ref()
                .is_some_and(|f| self.protected.iter().any(|p| p.pid == f.pid)),
        };
        let app = scene
            .front
            .clone()
            .ok_or(ScreenError::PrivacyRefused(PrivacyReason::DeniedApp))?;
        if app.pid == self.rules.own_pid {
            return Err(ScreenError::IfaWindowTarget);
        }
        let window = front_window(&scene.windows, &app).cloned();

        let mut ax = None;
        let mut index = AxIndex::new();
        if req.ax {
            let bounds = window
                .as_ref()
                .map(|w| w.bounds)
                .or(image.as_ref().map(|i: &PreparedImage| i.space.region))
                .unwrap_or(EVERYWHERE);
            let (snapshot, idx) = match early_tree.take() {
                Some(tree) => tree,
                None => build_snapshot(self.b.ax.as_ref(), app.pid, bounds, AxBudget::DEFAULT)?,
            };
            self.recheck_after_ax(
                &app,
                window.as_ref(),
                &scene.url,
                (&source, local_only),
                &snapshot,
            )?;
            let mut snapshot = snapshot;
            if protect {
                for n in snapshot.nodes.iter_mut().filter(|n| is_text_input(n)) {
                    n.value = None;
                    n.masked = true;
                }
            }
            ax = Some(snapshot);
            index = idx;
        }

        let url = match &scene.url {
            WebUrl::Url(u) => Some(u.clone()),
            WebUrl::Urls(urls) => urls.first().cloned(),
            WebUrl::NoWebArea | WebUrl::Unreadable => None,
        }
        .or_else(|| ax.as_ref().and_then(|a: &AxSnapshot| a.url.clone()));
        let window_title = window
            .as_ref()
            .and_then(|w| w.title.clone())
            .filter(|t| !t.trim().is_empty())
            .or_else(|| ax.as_ref().and_then(|a| a.window_title.clone()));

        let id = self.next_id;
        self.next_id += 1;
        let window_id = window.as_ref().map(|w| w.id);
        self.current = Some(Snapshot {
            id,
            layout_fingerprint,
            app: app.clone(),
            window,
            url: scene.url.clone(),
            space: image.as_ref().map(|i| i.space),
            capture_target,
            thumbnail,
            nodes: ax.as_ref().map(|a| a.nodes.clone()).unwrap_or_default(),
            index,
            ax_signature: ax.as_ref().map(|a| a.signature),
        });
        Ok(Observation {
            snapshot_id: id,
            app,
            window_id,
            window_title,
            url,
            image,
            ax,
            masked,
            web_url: scene.url,
            source,
            local_only,
        })
    }

    /// Après la lecture de l'arbre : même application, même fenêtre et même
    /// adresse au premier plan, verdict toujours permis, et l'adresse lue
    /// dans l'arbre elle-même permise. The local-only tag must not have changed.
    fn recheck_after_ax(
        &self,
        app: &AppInfo,
        window: Option<&WindowInfo>,
        url: &WebUrl,
        tag: (&Option<String>, bool),
        snapshot: &AxSnapshot,
    ) -> Result<()> {
        let after = Scene::read(self.b.windows.as_ref())?;
        match after.verdict(&self.rules, EVERYWHERE) {
            PrivacyVerdict::Refuse(reason) => return Err(ScreenError::PrivacyRefused(reason)),
            PrivacyVerdict::Allow {
                source, local_only, ..
            } if (&source, local_only) != tag => return Err(ScreenError::StaleSnapshot),
            PrivacyVerdict::Allow { .. } => {}
        }
        let front = after.front.as_ref();
        let same_window = front
            .and_then(|f| front_window(&after.windows, f))
            .map(|w| w.id)
            == window.map(|w| w.id);
        if front.map(|f| f.pid) != Some(app.pid) || !same_window || after.url != *url {
            return Err(ScreenError::StaleSnapshot);
        }
        if let Some(url) = &snapshot.url {
            let verdict = privacy_verdict(
                &after.windows,
                front,
                &WebUrl::Url(url.clone()),
                &self.rules,
                EVERYWHERE,
            );
            match verdict {
                PrivacyVerdict::Refuse(reason) => return Err(ScreenError::PrivacyRefused(reason)),
                // The tree's page is local-only but the observation was not tagged so.
                PrivacyVerdict::Allow {
                    local_only: true, ..
                } if !tag.1 => return Err(ScreenError::StaleSnapshot),
                PrivacyVerdict::Allow { .. } => {}
            }
        }
        Ok(())
    }

    /// Le dernier instantané, s'il porte ce numéro.
    fn snapshot(&self, snapshot_id: u64) -> Result<&Snapshot> {
        self.current
            .as_ref()
            .filter(|s| s.id == snapshot_id)
            .ok_or(ScreenError::StaleSnapshot)
    }

    /// Risque de `a` sur l'instantané : le nœud visé (élément désigné, ou
    /// celui sous le point pour des coordonnées ; point de dépôt d'un
    /// glisser), le focus clavier pour une frappe ou une touche. Le nœud
    /// visé est rendu au cœur pour le texte de la confirmation.
    ///
    /// Une cible par coordonnées est d'abord vérifiée comme pour agir
    /// (écran et fenêtre actifs inchangés, fenêtre sous le point ni d'Ifa,
    /// ni interdite, ni masquée) : sinon l'erreur de l'action est rendue.
    pub fn classify(
        &self,
        snapshot_id: u64,
        a: &ScreenAction,
    ) -> Result<(ActionRisk, RiskReason, Option<AxNode>)> {
        let c = self.classify_full(snapshot_id, a)?;
        Ok((c.risk, c.reason, c.target))
    }

    /// [`ScreenSession::classify`] with every node read: a drag's source is
    /// resolved like its target and the drag takes the worse of both
    /// ([`classify_drag`]).
    pub fn classify_full(&self, snapshot_id: u64, a: &ScreenAction) -> Result<Classification> {
        a.validate()?;
        let snap = self.snapshot(snapshot_id)?;
        let target = match a {
            ScreenAction::Click { target, .. } | ScreenAction::Drag { to: target, .. } => {
                Some(target)
            }
            ScreenAction::Type {
                target: Some(target),
                ..
            } => Some(target),
            _ => None,
        };
        let source = match a {
            ScreenAction::Drag { from, .. } => Some(from),
            _ => None,
        };
        let any_point = [target, source]
            .iter()
            .any(|t| matches!(t, Some(Target::Point { .. })));
        let checked = if any_point {
            Some(self.check_screen(snapshot_id)?)
        } else {
            None
        };
        let resolve = |t: Option<&Target>| match t {
            Some(t) => self.node_for(snap, checked.as_ref(), t),
            None => Ok(None),
        };
        let target = resolve(target)?;
        let source = resolve(source)?;
        let focused = match a {
            ScreenAction::Type { .. } | ScreenAction::Key { .. } => self.focused_node(snap),
            _ => None,
        };
        let (risk, reason) = match a {
            ScreenAction::Drag { .. } => classify_drag(source.as_ref(), target.as_ref()),
            _ => classify_action(
                a,
                target.as_ref(),
                focused.as_ref(),
                Some(&snap.app),
                page_host(&snap.url).as_deref(),
            ),
        };
        Ok(Classification {
            risk,
            reason,
            target,
            source,
            focused,
        })
    }

    /// Nœud visé par `t` : celui de l'instantané, ou l'élément sous le point
    /// (`c` : état vérifié, requis pour un point, dont la fenêtre au premier
    /// plan est contrôlée par [`ScreenSession::check_point`]). Sous un
    /// point :
    /// - élément d'une autre application que celle de l'instantané, ou
    ///   illisible → `None` (classé fermé par défaut) ;
    /// - nœud de l'instantané de même rôle et même libellé qui contient le
    ///   point → ce nœud (il porte ses ancêtres pressables) ;
    /// - sinon, l'élément lu à part, compté dans une page web, avec pour
    ///   ancêtres ceux du plus petit nœud de l'instantané qui contient le
    ///   point (et ce nœud lui-même s'il est pressable) ; aucun nœud ne le
    ///   contient, ou rien n'est libellé → `None`.
    fn node_for(&self, snap: &Snapshot, c: Option<&Checked>, t: &Target) -> Result<Option<AxNode>> {
        if let Target::Element { id } = t {
            return snap
                .nodes
                .get(*id as usize)
                .cloned()
                .map(Some)
                .ok_or(ScreenError::UnknownElement(*id));
        }
        let p = self.global_point(snap, t)?;
        let c = c.ok_or(ScreenError::StaleSnapshot)?;
        self.node_at(snap, c, p)
    }

    /// Element under the global point `p`, resolved as for a coordinate
    /// target ([`ScreenSession::node_for`]).
    fn node_at(&self, snap: &Snapshot, c: &Checked, p: Point) -> Result<Option<AxNode>> {
        self.check_point(c, p)?;
        let Ok(Some(r)) = self.b.ax.element_at(p) else {
            return Ok(None);
        };
        if !matches!(self.b.ax.pid_of(r), Ok(Some(pid)) if pid == snap.app.pid) {
            return Ok(None);
        }
        let Some(mut node) = self.node_of(r) else {
            return Ok(None);
        };
        if let Some(n) = snap
            .nodes
            .iter()
            .rev()
            .find(|n| n.role == node.role && n.label == node.label && n.frame.contains(p))
        {
            return Ok(Some(n.clone()));
        }
        let area = |n: &AxNode| n.frame.w * n.frame.h;
        let Some(container) = snap
            .nodes
            .iter()
            .filter(|n| n.frame.contains(p))
            .min_by(|a, b| area(a).total_cmp(&area(b)))
        else {
            return Ok(None);
        };
        let mut ancestors = Vec::with_capacity(AX_ANCESTOR_LABELS_MAX);
        if container.pressable && container.label.chars().any(char::is_alphanumeric) {
            ancestors.push(container.label.clone());
        }
        let room = AX_ANCESTOR_LABELS_MAX - ancestors.len();
        ancestors.extend(container.ancestor_labels.iter().take(room).cloned());
        // Les ancêtres entre l'élément et ce nœud restent inconnus :
        // `ancestors_truncated` reste vrai (classé conséquent au moins).
        node.ancestor_labels = ancestors;
        let labelled = !node.label.is_empty()
            || !node.alt_labels.is_empty()
            || !node.ancestor_labels.is_empty();
        Ok(labelled.then_some(node))
    }

    /// Élément qui a le focus clavier, s'il est connu et appartient à
    /// l'application de l'instantané.
    fn focused_node(&self, snap: &Snapshot) -> Option<AxNode> {
        let r = self.b.ax.focused_element().ok()??;
        if !matches!(self.b.ax.pid_of(r), Ok(Some(pid)) if pid == snap.app.pid) {
            return None;
        }
        self.node_of(r)
    }

    /// Live text of the focused text field (what a send would send), for the owner's card.
    /// `None` when it cannot be read reliably: focus unknown or in another app, an app where a
    /// secret or code was typed, not a text input (a web area without a value), a secret or
    /// uncertain field, or no value (an empty field reads as none too).
    pub fn focused_field_text(&self, snapshot_id: u64) -> Option<Zeroizing<String>> {
        self.focused_field(snapshot_id).map(|(_, _, v)| v)
    }

    /// What a send from the focused text field would send, and to whom, read live: the field's
    /// value counts only when the field and the send `target` (role and visible frame of the
    /// button; `None` when the field itself sends by Enter) sit in one compose or chat region
    /// of the snapshot's window — the nearest ancestor holding recipient fields or a header,
    /// below the web area and the window. Otherwise nothing is verifiable. A recipient or
    /// subject field is never the message.
    pub fn send_context(&self, snapshot_id: u64, target: Option<&AxNode>) -> SendContext {
        let none = SendContext {
            message: None,
            recipients: None,
            field: None,
        };
        let Some((focused, field, value)) = self.focused_field(snapshot_id) else {
            return none;
        };
        if crate::send_to::recipient_field(&field).is_some()
            || crate::send_to::is_subject_field(&field)
        {
            return none;
        }
        let Some(window) = self
            .snapshot(snapshot_id)
            .ok()
            .and_then(|s| s.window.as_ref().map(|w| w.bounds))
        else {
            return none;
        };
        // Ancestors of the field up to its window, which must be the snapshot's.
        let mut ancestors = Vec::new();
        let mut r = focused;
        let in_window = loop {
            if ancestors.len() == crate::send_to::SEND_REGION_MAX_DEPTH {
                break false;
            }
            let Ok(Some(p)) = self.b.ax.parent(r) else {
                break false;
            };
            let Ok(a) = self.b.ax.attrs(p, false) else {
                break false;
            };
            if a.role == "AXWindow" {
                break a.frame.is_some_and(|f| frames_match(&f, &window));
            }
            ancestors.push((p, a.role));
            r = p;
        };
        if !in_window {
            return none;
        }
        let target = target.map(|t| (t.role.as_str(), &t.frame));
        let visible = |f: &Rect| f.intersection(&window);
        let mut budget = crate::send_to::SEND_REGION_MAX_NODES;
        for (region, role) in ancestors {
            // The whole page is not a compose region.
            if role == "AXWebArea" {
                break;
            }
            match crate::send_to::read_region(
                self.b.ax.as_ref(),
                region,
                target,
                &visible,
                &frames_match,
                &mut budget,
            ) {
                Some(crate::send_to::Region::Nothing) => continue,
                Some(crate::send_to::Region::Found {
                    target_inside: true,
                    recipients,
                }) => {
                    return SendContext {
                        message: Some(value),
                        recipients,
                        field: field
                            .frame
                            .and_then(|f| visible(&f))
                            .map(|f| (field.role.clone(), f)),
                    }
                }
                _ => return none,
            }
        }
        none
    }

    /// The focused text field of the snapshot's app, its attributes and live value.
    /// Host of the `https` page that holds the keyboard focus in the snapshot's app (see
    /// `web_area_host`); `None` when the focus is outside any page (the browser's own address
    /// bar or toolbar) or unknown.
    pub fn focused_page_host(&self, snapshot_id: u64) -> Option<String> {
        let snap = self.snapshot(snapshot_id).ok()?;
        let r = self.b.ax.focused_element().ok()??;
        if !matches!(self.b.ax.pid_of(r), Ok(Some(pid)) if pid == snap.app.pid) {
            return None;
        }
        self.web_area_host(r)
    }

    fn focused_field(&self, snapshot_id: u64) -> Option<(AxRef, AxAttrs, Zeroizing<String>)> {
        let snap = self.snapshot(snapshot_id).ok()?;
        if self.protected.iter().any(|p| p.pid == snap.app.pid) {
            return None;
        }
        let r = self.b.ax.focused_element().ok()??;
        if !matches!(self.b.ax.pid_of(r), Ok(Some(pid)) if pid == snap.app.pid) {
            return None;
        }
        let text_input =
            |a: &AxAttrs| !is_secure(a) && crate::ax::TEXT_INPUT_ROLES.contains(&a.role.as_str());
        if !text_input(&self.b.ax.attrs(r, false).ok()?) {
            return None;
        }
        // Read again with the value: the element may have changed in between.
        let mut full = self.b.ax.attrs(r, true).ok()?;
        if !text_input(&full) {
            return None;
        }
        let value = Zeroizing::new(full.value.take()?);
        Some((r, full, value))
    }

    /// Nœud d'un élément hors instantané (`id` = `u32::MAX`, compté dans une
    /// page web, ancêtres inconnus : `ancestors_truncated`). La valeur n'est lue que pour un bouton
    /// qui n'est pas secret.
    fn node_of(&self, r: AxRef) -> Option<AxNode> {
        let attrs = self.b.ax.attrs(r, false).ok()?;
        let secure = is_secure(&attrs);
        let shown = attrs.role.ends_with("Button") || attrs.role == "AXStaticText";
        let value = if !secure && shown {
            self.b
                .ax
                .attrs(r, true)
                .ok()
                .filter(|full| !is_secure(full))
                .and_then(|full| full.value)
                .map(|v| clip(&v, AX_VALUE_MAX_CHARS))
        } else {
            None
        };
        Some(node_from_attrs(&attrs, secure, value))
    }

    /// Point global d'une cible : centre du cadre d'un élément, ou point de
    /// l'image converti par le repère de l'instantané.
    fn global_point(&self, snap: &Snapshot, t: &Target) -> Result<Point> {
        match t {
            Target::Element { id } => snap
                .nodes
                .get(*id as usize)
                .map(|n| n.frame.center())
                .ok_or(ScreenError::UnknownElement(*id)),
            Target::Point { x, y } => snap
                .space
                .as_ref()
                .ok_or_else(|| {
                    ScreenError::InvalidInput(
                        "coordonnées sans image dans l'instantané".to_string(),
                    )
                })?
                .to_global(Point { x: *x, y: *y }),
        }
    }

    /// Garde-fous 1 à 3 : interruption, Accessibilité, instantané le
    /// dernier sous la même configuration d'écrans, même application, même
    /// fenêtre et même adresse au premier plan, verdict toujours permis. Un
    /// échec des garde-fous 2 et 3 périme l'instantané.
    fn check_state(&mut self, snapshot_id: u64) -> Result<Checked> {
        if self.cancel.is_cancelled() {
            return Err(ScreenError::Interrupted);
        }
        require(self.b.permissions.as_ref(), Permission::Accessibility)?;
        let checked = self.check_screen(snapshot_id);
        if checked.is_err() && self.current.as_ref().is_some_and(|s| s.id == snapshot_id) {
            self.current = None;
        }
        checked
    }

    fn check_screen(&self, snapshot_id: u64) -> Result<Checked> {
        let snap = self.snapshot(snapshot_id)?;
        let layout = self.b.displays.layout()?;
        if layout.fingerprint() != snap.layout_fingerprint {
            return Err(ScreenError::StaleSnapshot);
        }
        let scene = Scene::read(self.b.windows.as_ref())?;
        if let PrivacyVerdict::Refuse(reason) = scene.verdict(&self.rules, EVERYWHERE) {
            return Err(ScreenError::PrivacyRefused(reason));
        }
        let front = scene.front.as_ref();
        if front.map(|f| f.pid) != Some(snap.app.pid) {
            return Err(ScreenError::StaleSnapshot);
        }
        let window = front.and_then(|f| front_window(&scene.windows, f));
        if window.map(|w| w.id) != snap.window_id() || scene.url != snap.url {
            return Err(ScreenError::StaleSnapshot);
        }
        Ok(Checked { scene, layout })
    }

    /// Garde-fou 4 sur l'état vérifié.
    fn check_point(&self, c: &Checked, p: Point) -> Result<()> {
        self.check_point_in(&c.scene.windows, c.scene.front.as_ref(), &c.layout, p)
    }

    /// Garde-fou 4, d'après la fenêtre la plus en avant sous le point :
    /// fenêtre d'Ifa → `IfaWindowTarget` ; fenêtre masquée (application
    /// interdite, fenêtre privée, site interdit ou invérifiable : même règle
    /// que les masques de la capture) → `PrivacyRefused` avec son motif.
    /// Puis, hors de tout écran → `OutOfBounds`. Une fenêtre interdite
    /// cachée derrière la cible ne bloque pas le clic : il atteint la
    /// fenêtre de devant.
    fn check_point_in(
        &self,
        windows: &[WindowInfo],
        front: Option<&AppInfo>,
        layout: &DisplayLayout,
        p: Point,
    ) -> Result<()> {
        if !p.x.is_finite() || !p.y.is_finite() {
            return Err(ScreenError::OutOfBounds);
        }
        let top = windows.iter().find(|w| w.on_screen && w.bounds.contains(p));
        if let Some(w) = top {
            if w.owner.pid == self.rules.own_pid {
                return Err(ScreenError::IfaWindowTarget);
            }
            let front_window = front.and_then(|f| front_window(windows, f));
            if let Some(m) = window_mask(windows, w, front_window, &self.rules) {
                return Err(ScreenError::PrivacyRefused(m.reason));
            }
        }
        if layout.display_at(p).is_none() {
            return Err(ScreenError::OutOfBounds);
        }
        Ok(())
    }

    /// Application et fenêtre actives relues maintenant (sans adresse :
    /// vérification légère, avant chaque événement) : celles de
    /// l'instantané, sinon `StaleSnapshot`. Rend les fenêtres lues.
    fn check_front(&self, snap: &Snapshot) -> Result<(Vec<WindowInfo>, AppInfo)> {
        let windows = self.b.windows.windows()?;
        let front = self
            .b
            .windows
            .frontmost()?
            .filter(|f| f.pid == snap.app.pid)
            .ok_or(ScreenError::StaleSnapshot)?;
        if front_window(&windows, &front).map(|w| w.id) != snap.window_id() {
            return Err(ScreenError::StaleSnapshot);
        }
        Ok((windows, front))
    }

    /// Garde-fou 5, avant toute frappe ou touche : le focus clavier est
    /// connu ([`ScreenError::FocusUnknown`] sinon : pas de frappe à
    /// l'aveugle), hors d'une fenêtre d'Ifa (même sans qu'Ifa soit au
    /// premier plan : panneau qui prend le clavier), dans l'application
    /// `app_pid` de l'instantané (sinon `PrivacyRefused(DeniedApp)` : son
    /// contenu n'a pas été vérifié) et pas dans un champ secret. Un focus
    /// aux attributs incertains est traité comme secret.
    fn check_focus(&self, windows: &[WindowInfo], app_pid: i32) -> Result<()> {
        let r = self
            .b
            .ax
            .focused_element()?
            .ok_or(ScreenError::FocusUnknown)?;
        let attrs = self.focus_attrs(r)?;
        self.check_focus_owner(windows, app_pid, r, &attrs)?;
        if is_secure(&attrs) {
            return Err(ScreenError::SecureField);
        }
        Ok(())
    }

    /// Attributs du focus : illisibles → `FocusUnknown` (autorisation
    /// retirée : `PermissionMissing`).
    fn focus_attrs(&self, r: AxRef) -> Result<AxAttrs> {
        match self.b.ax.attrs(r, false) {
            Ok(a) => Ok(a),
            Err(e @ ScreenError::PermissionMissing(_)) => Err(e),
            Err(_) => Err(ScreenError::FocusUnknown),
        }
    }

    /// Cadre et propriétaire du focus `r` : cadre connu, hors des fenêtres
    /// d'Ifa, processus connu, ni Ifa, ni une autre application que
    /// `app_pid`.
    fn check_focus_owner(
        &self,
        windows: &[WindowInfo],
        app_pid: i32,
        r: AxRef,
        attrs: &AxAttrs,
    ) -> Result<Rect> {
        let frame = attrs.frame.ok_or(ScreenError::FocusUnknown)?;
        let center = frame.center();
        let in_ifa = windows
            .iter()
            .any(|w| w.on_screen && w.owner.pid == self.rules.own_pid && w.bounds.contains(center));
        if in_ifa {
            return Err(ScreenError::IfaWindowTarget);
        }
        let pid = match self.b.ax.pid_of(r) {
            Ok(Some(pid)) => pid,
            Ok(None) => return Err(ScreenError::FocusUnknown),
            Err(e @ ScreenError::PermissionMissing(_)) => return Err(e),
            Err(_) => return Err(ScreenError::FocusUnknown),
        };
        if pid == self.rules.own_pid {
            return Err(ScreenError::IfaWindowTarget);
        }
        if pid != app_pid {
            return Err(ScreenError::PrivacyRefused(PrivacyReason::DeniedApp));
        }
        Ok(frame)
    }

    /// Plan de `a`, après les garde-fous 4 et 5. Aucune action n'a encore
    /// d'effet.
    fn plan(
        &mut self,
        snap: &Snapshot,
        c: &Checked,
        a: &ScreenAction,
        pace: TypingPace,
    ) -> Result<Plan> {
        let mut steps = Vec::new();
        let app_pid = snap.app.pid;
        let focus = match a {
            ScreenAction::Click {
                target,
                button,
                count,
            } => {
                let p = self.global_point(snap, target)?;
                self.check_point(c, p)?;
                let pressable = match target {
                    Target::Element { id } if *button == MouseButton::Left && *count == 1 => snap
                        .nodes
                        .get(*id as usize)
                        .filter(|n| n.pressable)
                        .map(|_| {
                            snap.index
                                .get(id)
                                .copied()
                                .ok_or(ScreenError::UnknownElement(*id))
                        })
                        .transpose()?,
                    _ => None,
                };
                match pressable {
                    Some(r) => steps.push(Step::Press(r, p)),
                    None => {
                        steps.extend(click_plan(p, *button, *count).into_iter().map(Step::Event))
                    }
                }
                Some(p)
            }
            ScreenAction::Type { text, target } => {
                let typing = typing_plan(text, pace, &mut self.rng)?;
                let p = match target {
                    Some(t) => {
                        let p = self.global_point(snap, t)?;
                        self.check_point(c, p)?;
                        let secure = match t {
                            Target::Element { id } => {
                                snap.nodes.get(*id as usize).is_some_and(|n| n.secure)
                            }
                            Target::Point { .. } => {
                                self.node_for(snap, Some(c), t)?.is_some_and(|n| n.secure)
                            }
                        };
                        if secure {
                            return Err(ScreenError::SecureField);
                        }
                        steps.extend(
                            click_plan(p, MouseButton::Left, 1)
                                .into_iter()
                                .map(Step::Event),
                        );
                        steps.push(Step::CheckFocus);
                        Some(p)
                    }
                    None => {
                        self.check_focus(&c.scene.windows, app_pid)?;
                        None
                    }
                };
                steps.extend(typing.into_iter().map(Step::Event));
                p
            }
            ScreenAction::Key { keys } => {
                let plan = shortcut_plan(&parse_shortcut(keys)?, self.b.layout.as_ref())?;
                self.check_focus(&c.scene.windows, app_pid)?;
                steps.extend(plan.into_iter().map(Step::Event));
                None
            }
            ScreenAction::Scroll { target, dx, dy } => {
                let p = match target {
                    Some(t) => self.global_point(snap, t)?,
                    None => match &snap.window {
                        Some(w) => w.bounds.center(),
                        None => self.b.poster.cursor()?,
                    },
                };
                self.check_point(c, p)?;
                steps.extend(scroll_plan(p, *dx, *dy)?.into_iter().map(Step::Event));
                Some(p)
            }
            ScreenAction::Drag { from, to } => {
                let from = self.global_point(snap, from)?;
                let to = self.global_point(snap, to)?;
                self.check_point(c, from)?;
                self.check_point(c, to)?;
                steps.extend(drag_plan(from, to).into_iter().map(Step::Event));
                Some(to)
            }
            ScreenAction::Wait { ms } => {
                let mut left = *ms;
                while left > 0 {
                    let slice = left.min(WAIT_SLICE_MS);
                    steps.push(Step::Event(InputEvent::Sleep(slice)));
                    left -= slice;
                }
                None
            }
        };
        Ok(Plan { steps, focus })
    }

    /// Exécute `a` sur le dernier instantané, après les garde-fous (dans
    /// l'ordre) : interruption et Accessibilité ; instantané le dernier,
    /// écrans inchangés ; même application, fenêtre et adresse au premier
    /// plan, verdict permis ; cible hors des fenêtres d'Ifa et masquées, sur
    /// un écran ; focus clavier connu, dans l'application, hors d'Ifa et des
    /// champs secrets. Puis exécution (pression d'accessibilité pour un clic
    /// gauche simple sur un élément qui l'accepte, événements sinon ;
    /// interruption, application et fenêtre actives revérifiées avant chaque
    /// événement, fenêtre sous le point avant chaque appui, focus complet
    /// au premier événement clavier, tous les [`FOCUS_CHECK_EVERY`] et avant
    /// chaque Entrée) et vérification de l'effet. L'instantané est consommé
    /// dès l'exécution : il faut réobserver.
    ///
    /// `approved`: the risk the core approved (after Legba's confirmation
    /// when needed). Right before executing, the target is read again and
    /// the action classified again: a target whose role or label changed
    /// since the snapshot, or a risk above `approved`, is refused with
    /// `StaleSnapshot` (the snapshot is consumed: observe again).
    pub fn act(
        &mut self,
        snapshot_id: u64,
        a: &ScreenAction,
        approved: ActionRisk,
    ) -> Result<ActOutcome> {
        self.act_paced(snapshot_id, a, approved, TypingPace::default())
    }

    /// [`ScreenSession::act`], typing at `pace` (a `Type` action only).
    pub fn act_paced(
        &mut self,
        snapshot_id: u64,
        a: &ScreenAction,
        approved: ActionRisk,
        pace: TypingPace,
    ) -> Result<ActOutcome> {
        a.validate()?;
        let checked = self.check_state(snapshot_id)?;
        let snap = self.current.take().ok_or(ScreenError::StaleSnapshot)?;
        let plan = match self.plan(&snap, &checked, a, pace) {
            Ok(plan) => plan,
            Err(e) => {
                // Refus sans effet : l'instantané reste valable.
                self.current = Some(snap);
                return Err(e);
            }
        };
        self.check_risk(&snap, &checked, a, approved)?;
        let baseline = self.baseline(&snap);
        // Typed text is wiped once sent.
        let steps = SecretSteps(plan.steps);
        self.run(&steps.0, &snap, 0, None)?;
        Ok(self.verify(&snap, baseline, plan.focus))
    }

    /// Risk of `a` recomputed from a fresh read of its target and of the
    /// keyboard focus; above `approved` → `StaleSnapshot`.
    fn check_risk(
        &self,
        snap: &Snapshot,
        c: &Checked,
        a: &ScreenAction,
        approved: ActionRisk,
    ) -> Result<()> {
        let target = match a {
            ScreenAction::Click { target, .. } | ScreenAction::Drag { to: target, .. } => {
                Some(target)
            }
            ScreenAction::Type {
                target: Some(target),
                ..
            } => Some(target),
            _ => None,
        };
        let node = match target {
            Some(Target::Element { id }) => Some(self.fresh_node(snap, *id)?),
            Some(t) => self.node_for(snap, Some(c), t)?,
            None => None,
        };
        let focused = match a {
            ScreenAction::Type { .. } | ScreenAction::Key { .. } => self.focused_node(snap),
            _ => None,
        };
        let (risk, _) = match a {
            ScreenAction::Drag { from, .. } => {
                let source = match from {
                    Target::Element { id } => Some(self.fresh_node(snap, *id)?),
                    t => self.node_for(snap, Some(c), t)?,
                };
                classify_drag(source.as_ref(), node.as_ref())
            }
            // The page as read now, not at observe time (a site's own keys).
            _ => classify_action(
                a,
                node.as_ref(),
                focused.as_ref(),
                Some(&snap.app),
                page_host(&c.scene.url).as_deref(),
            ),
        };
        if risk > approved {
            return Err(ScreenError::StaleSnapshot);
        }
        // Element targets executed as pointer events: the live element under
        // the planned point must still be the target (or inside it), and the
        // action on it must not be riskier than approved.
        for (id, classified) in pointer_element_targets(snap, a) {
            let target = &snap.nodes[id as usize];
            let live = self.live_node_at(snap, c, target)?;
            if classified {
                let host = page_host(&c.scene.url);
                let (risk, _) = classify_action(
                    a,
                    Some(&live),
                    focused.as_ref(),
                    Some(&snap.app),
                    host.as_deref(),
                );
                if risk > approved {
                    return Err(ScreenError::StaleSnapshot);
                }
            }
        }
        Ok(())
    }

    /// Live element under the centre of `target` (never a snapshot copy):
    /// from the snapshot app, and either the target itself (same role and
    /// label, same visible frame within [`FRAME_TOLERANCE`]: it keeps the
    /// target's ancestors) or an element lying inside the target's frame
    /// (ancestors unknown: `ancestors_truncated`). Anything else, a decoy
    /// with the same label elsewhere included → `StaleSnapshot`.
    fn live_node_at(&self, snap: &Snapshot, c: &Checked, target: &AxNode) -> Result<AxNode> {
        let p = target.frame.center();
        self.check_point(c, p)?;
        let r = self
            .b
            .ax
            .element_at(p)
            .ok()
            .flatten()
            .ok_or(ScreenError::StaleSnapshot)?;
        if !matches!(self.b.ax.pid_of(r), Ok(Some(pid)) if pid == snap.app.pid) {
            return Err(ScreenError::StaleSnapshot);
        }
        let mut live = self.node_of(r).ok_or(ScreenError::StaleSnapshot)?;
        let visible = match &snap.window {
            Some(w) => live.frame.intersection(&w.bounds),
            None => Some(live.frame),
        }
        .ok_or(ScreenError::StaleSnapshot)?;
        let itself = live.role == target.role
            && live.label == target.label
            && frames_match(&visible, &target.frame);
        let inside = visible
            .intersection(&target.frame)
            .is_some_and(|i| frames_match(&i, &visible));
        if itself {
            live.ancestor_labels = target.ancestor_labels.clone();
            live.ancestors_truncated = target.ancestors_truncated;
            live.in_web_area = target.in_web_area;
        } else if !inside {
            return Err(ScreenError::StaleSnapshot);
        }
        live.frame = visible;
        Ok(live)
    }

    /// Snapshot node `id` read again: same role and label required (else
    /// `StaleSnapshot`); its value, secondary labels and secrecy refreshed,
    /// its ancestors kept from the snapshot.
    fn fresh_node(&self, snap: &Snapshot, id: u32) -> Result<AxNode> {
        let before = snap
            .nodes
            .get(id as usize)
            .ok_or(ScreenError::UnknownElement(id))?;
        let r = snap
            .index
            .get(&id)
            .copied()
            .ok_or(ScreenError::UnknownElement(id))?;
        let fresh = self.node_of(r).ok_or(ScreenError::StaleSnapshot)?;
        // Visible part, as in the snapshot (clipped to the window).
        let visible = match &snap.window {
            Some(w) => fresh.frame.intersection(&w.bounds),
            None => Some(fresh.frame),
        };
        let moved = !visible.is_some_and(|f| frames_match(&f, &before.frame));
        if fresh.role != before.role || fresh.label != before.label || moved {
            return Err(ScreenError::StaleSnapshot);
        }
        let mut node = before.clone();
        node.value = fresh.value;
        node.alt_labels = fresh.alt_labels;
        node.secure |= fresh.secure;
        Ok(node)
    }

    /// Miniature prise juste avant d'agir (l'écran a pu bouger depuis
    /// l'observation : animation, curseur) ; à défaut, celle de
    /// l'instantané.
    fn baseline(&self, snap: &Snapshot) -> Option<Thumbnail> {
        let target = snap.capture_target?;
        let before = snap.thumbnail.clone()?;
        match self
            .b
            .capture
            .thumbnail(self.b.windows.as_ref(), &self.rules, target)
        {
            Ok((t, app)) if app.pid == snap.app.pid => Some(t),
            _ => Some(before),
        }
    }

    /// Exécute les étapes. Chaque contrôle a lieu juste avant l'envoi
    /// qu'il protège, après la pause éventuelle ; `pace_ms` : pause avant
    /// chaque événement après le premier (hors plan) ; `secret` : les textes
    /// sont les morceaux d'un secret pour le champ de ce cadre. Sur
    /// interruption ou erreur, tout est relâché.
    fn run(
        &self,
        steps: &[Step],
        snap: &Snapshot,
        pace_ms: u64,
        secret: Option<(Rect, Option<String>)>,
    ) -> Result<()> {
        let mut state = RunState {
            pace_ms,
            secret,
            down: None,
            drop_at: drop_point(steps),
            keyboard: 0,
            posted: 0,
        };
        for step in steps {
            if let Err(e) = self.run_step(step, snap, &mut state) {
                self.abort_drag(state.down);
                self.release();
                return Err(e);
            }
        }
        if self.cancel.is_cancelled() {
            self.abort_drag(state.down);
            self.release();
            return Err(ScreenError::Interrupted);
        }
        Ok(())
    }

    fn run_step(&self, step: &Step, snap: &Snapshot, state: &mut RunState) -> Result<()> {
        let app_pid = snap.app.pid;
        let Step::Event(ev) = step else {
            self.ensure_not_cancelled()?;
            return match step {
                Step::Press(r, p) => {
                    self.check_live_point(snap, *p)?;
                    self.b.ax.press(*r)
                }
                Step::CheckFocus => {
                    let (windows, front) = self.check_front(snap)?;
                    self.check_url(snap, front.pid)?;
                    self.check_focus(&windows, app_pid)
                }
                Step::Event(_) => unreachable!(),
            };
        };
        if state.posted > 0 && state.pace_ms > 0 {
            self.b.clock.sleep_ms(state.pace_ms);
        }
        self.ensure_not_cancelled()?;
        match ev {
            InputEvent::Unicode(_) if state.secret.is_some() => {
                let (frame, host) = state.secret.as_ref().expect("cadre du secret");
                let (windows, front) = self.check_front(snap)?;
                self.check_url(snap, front.pid)?;
                self.check_secret_focus(&windows, app_pid, frame, host.as_deref())?;
            }
            InputEvent::Key { down: true, .. } | InputEvent::Unicode(_) => {
                let (windows, front) = self.check_front(snap)?;
                let is_return = matches!(ev,
                    InputEvent::Key { keycode, .. }
                        if Some(*keycode) == KeyName::Return.named_keycode());
                if state.keyboard.is_multiple_of(FOCUS_CHECK_EVERY) || is_return {
                    self.check_url(snap, front.pid)?;
                    self.check_focus(&windows, app_pid)?;
                }
                state.keyboard += 1;
            }
            InputEvent::MouseDown(_, p, _) => {
                self.check_live_point(snap, *p)?;
                state.down = Some(*p);
                *self.held_origin() = Some(*p);
            }
            InputEvent::MouseMove(p) | InputEvent::MouseUp(_, p, _) => {
                let dropping = match ev {
                    InputEvent::MouseUp(..) => state.down.is_some_and(|from| from != *p),
                    _ => state.down.is_some() && state.drop_at == Some(*p),
                };
                if dropping {
                    // On failure, `run` moves back to the origin before releasing.
                    self.check_live_point(snap, *p)?;
                }
                if matches!(ev, InputEvent::MouseUp(..)) {
                    state.down = None;
                }
            }
            _ => {}
        }
        state.posted += 1;
        let posted = self.b.poster.post(ev);
        if matches!(ev, InputEvent::MouseUp(..)) {
            *self.held_origin() = None;
        }
        posted
    }

    /// Where the mouse button went down, while it is held.
    fn held_origin(&self) -> std::sync::MutexGuard<'_, Option<Point>> {
        self.held_origin.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Before releasing an aborted plan (error, cancellation, interruption,
    /// end of session) with the button still held: move back to where it went
    /// down, so the release never drops anything on the drag target.
    fn abort_drag(&self, down: Option<Point>) {
        let origin = down.or_else(|| self.held_origin().take());
        if let Some(from) = origin {
            let _ = self.b.poster.post(&InputEvent::MouseMove(from));
        }
        *self.held_origin() = None;
    }

    fn ensure_not_cancelled(&self) -> Result<()> {
        if self.cancel.is_cancelled() {
            Err(ScreenError::Interrupted)
        } else {
            Ok(())
        }
    }

    /// La page de la fenêtre active (`front_pid`) est toujours celle de
    /// l'instantané, sinon `StaleSnapshot`.
    fn check_url(&self, snap: &Snapshot, front_pid: i32) -> Result<()> {
        if self.b.windows.focused_window_url(front_pid) != snap.url {
            return Err(ScreenError::StaleSnapshot);
        }
        Ok(())
    }

    /// Fenêtre sous `p` relue maintenant (avec l'application, la fenêtre et
    /// la page actives) : garde-fou 4 juste avant l'appui ou le dépôt.
    fn check_live_point(&self, snap: &Snapshot, p: Point) -> Result<()> {
        let (windows, front) = self.check_front(snap)?;
        self.check_url(snap, front.pid)?;
        let layout = self.b.displays.layout()?;
        if layout.fingerprint() != snap.layout_fingerprint {
            return Err(ScreenError::StaleSnapshot);
        }
        self.check_point_in(&windows, Some(&front), &layout, p)
    }

    /// Relâche ce qui reste enfoncé ; une erreur ici ne masque pas celle
    /// qui a arrêté le plan.
    fn release(&self) {
        let _ = self.b.poster.release_all();
    }

    /// Tape `secret` dans le champ de mot de passe `element` du dernier
    /// instantané : seul chemin qui tape dans un champ secret, appelé par le
    /// cœur (jamais exposé au modèle). Mêmes garde-fous
    /// qu'[`ScreenSession::act`] ; l'élément, relu, doit être un vrai champ
    /// de mot de passe (`AXSecureTextField`, sans incertitude) ; il reçoit
    /// le focus par l'accessibilité ; avant **chaque** morceau tapé, le
    /// focus est revérifié (même champ à 2 points près, même application,
    /// fenêtre et page, hors d'Ifa) : sinon tout s'arrête et ce qui est
    /// enfoncé est relâché. Le texte part en événements Unicode, sans
    /// événement de pause. Le secret n'apparaît dans aucun message ni
    /// aucune sortie `Debug`, et chaque copie est effacée de la mémoire.
    ///
    /// Pour valider une connexion (Task 12) : presser le bouton
    /// (« Se connecter ») par l'accessibilité ; Entrée est refusée tant que
    /// le focus est dans un champ secret.
    pub fn type_secret(
        &mut self,
        snapshot_id: u64,
        element: u32,
        secret: Zeroizing<String>,
    ) -> Result<ActOutcome> {
        self.type_secret_on(snapshot_id, element, secret, None)
    }

    /// [`ScreenSession::type_secret`] bound to a site: before each chunk, the focused field's
    /// nearest `AXWebArea` must be an `https` page of exactly `host` (no port), else all
    /// stops and what is held is released.
    pub fn type_secret_for_host(
        &mut self,
        snapshot_id: u64,
        element: u32,
        secret: Zeroizing<String>,
        host: &str,
    ) -> Result<ActOutcome> {
        self.type_secret_on(snapshot_id, element, secret, Some(host.to_string()))
    }

    fn type_secret_on(
        &mut self,
        snapshot_id: u64,
        element: u32,
        secret: Zeroizing<String>,
        host: Option<String>,
    ) -> Result<ActOutcome> {
        let chunks = SecretSteps(secret_chunks(&secret)?);
        drop(secret);
        let checked = self.check_state(snapshot_id)?;
        let snap = self.current.take().ok_or(ScreenError::StaleSnapshot)?;
        let (r, p, frame) = match self.secret_target(&snap, &checked, element) {
            Ok(t) => t,
            Err(e) => {
                self.current = Some(snap);
                return Err(e);
            }
        };
        let baseline = self.baseline(&snap);
        self.b.ax.set_focus(r)?;
        self.run(&chunks.0, &snap, SECRET_PACE_MS, Some((frame, host)))?;
        self.protect(&snap, frame);
        Ok(self.verify(&snap, baseline, Some(p)))
    }

    /// Types a code into the plain text field `element` (not a password field) like
    /// [`ScreenSession::act`] with approved risk `Input`, every typed copy wiped; the field is
    /// then masked like a secret one. Called by the core with the owner's answer.
    pub fn type_private(
        &mut self,
        snapshot_id: u64,
        element: u32,
        text: Zeroizing<String>,
    ) -> Result<ActOutcome> {
        let snap = self.snapshot(snapshot_id)?;
        let key = Protected {
            pid: snap.app.pid,
            window: snap.window_id(),
            pages: page_keys(&snap.url),
            frame: snap.nodes.get(element as usize).map(|n| n.frame),
        };
        let mut a = ScreenAction::Type {
            text: text.as_str().to_string(),
            target: Some(Target::Element { id: element }),
        };
        drop(text);
        let done = self.act(snapshot_id, &a, ActionRisk::Input);
        if let ScreenAction::Type { text, .. } = &mut a {
            text.zeroize();
        }
        if done.is_ok() {
            self.add_protected(key);
        }
        done
    }

    /// Windows where a secret or code was typed, for the core to keep across sessions.
    pub fn protected(&self) -> Vec<Protected> {
        self.protected.clone()
    }

    /// Windows to protect, kept by the core from earlier sessions.
    pub fn set_protected(&mut self, protected: Vec<Protected>) {
        self.protected = protected;
    }

    fn protect(&mut self, snap: &Snapshot, frame: Rect) {
        self.add_protected(Protected {
            pid: snap.app.pid,
            window: snap.window_id(),
            pages: page_keys(&snap.url),
            frame: Some(frame),
        });
    }

    fn add_protected(&mut self, p: Protected) {
        if !self.protected.contains(&p) {
            self.protected.push(p);
        }
    }

    /// Champ visé par `type_secret` : élément de l'instantané, relu, vrai
    /// champ de mot de passe, sur un écran, hors d'Ifa et des fenêtres
    /// masquées. Rend sa poignée, son centre visible et son cadre.
    fn secret_target(
        &self,
        snap: &Snapshot,
        c: &Checked,
        element: u32,
    ) -> Result<(AxRef, Point, Rect)> {
        let node = snap
            .nodes
            .get(element as usize)
            .ok_or(ScreenError::UnknownElement(element))?;
        let r = snap
            .index
            .get(&element)
            .copied()
            .ok_or(ScreenError::UnknownElement(element))?;
        let not_password = || {
            ScreenError::InvalidInput("l'élément n'est pas un champ de mot de passe".to_string())
        };
        if !node.secure {
            return Err(not_password());
        }
        let attrs = self.b.ax.attrs(r, false)?;
        if !is_password_field(&attrs) {
            return Err(not_password());
        }
        let frame = attrs.frame.ok_or_else(not_password)?;
        let p = node.frame.center();
        if !frame.contains(p) {
            return Err(ScreenError::StaleSnapshot);
        }
        self.check_point(c, p)?;
        Ok((r, p, frame))
    }

    /// Le focus est le champ de mot de passe attendu (cadre `frame` à
    /// [`SECRET_FRAME_TOLERANCE`] près) de l'application `app_pid`, hors des
    /// fenêtres d'Ifa.
    fn check_secret_focus(
        &self,
        windows: &[WindowInfo],
        app_pid: i32,
        frame: &Rect,
        host: Option<&str>,
    ) -> Result<()> {
        let moved = || ScreenError::Failed("le focus a quitté le champ secret".to_string());
        let r = self.b.ax.focused_element()?.ok_or_else(moved)?;
        let attrs = self.b.ax.attrs(r, false).map_err(|_| moved())?;
        let focus = self.check_focus_owner(windows, app_pid, r, &attrs)?;
        if !is_password_field(&attrs) || !same_frame(&focus, frame) {
            return Err(moved());
        }
        if let Some(host) = host {
            if self.web_area_host(r).as_deref() != Some(host) {
                return Err(ScreenError::Failed(
                    "le champ secret n'est plus sur le site attendu".to_string(),
                ));
            }
        }
        Ok(())
    }

    /// Host of the `https` page of the nearest `AXWebArea` around `e` (lower case; a port
    /// is kept, so it never matches a bare host). `None` if unknown.
    fn web_area_host(&self, mut e: AxRef) -> Option<String> {
        for _ in 0..WEB_AREA_SEARCH_DEPTH {
            let attrs = self.b.ax.attrs(e, false).ok()?;
            if attrs.role == "AXWebArea" {
                let rest = attrs.url?.strip_prefix("https://")?.to_string();
                let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
                return (!authority.is_empty() && !authority.contains('@'))
                    .then(|| authority.to_ascii_lowercase());
            }
            e = self.b.ax.parent(e).ok()??;
        }
        None
    }

    /// Garde-fou 7 : nouvelle miniature toutes les [`SETTLE_POLL_MS`]
    /// jusqu'à un écran stable ou [`SETTLE_MAX_MS`], puis comparaison avec
    /// `baseline` (et signature de l'arbre relu, confidentialité vérifiée
    /// d'abord). Une capture devenue impossible (application ou fenêtre
    /// active changée, refus de confidentialité, autorisation retirée)
    /// compte comme un changement : il faut réobserver, et le modèle ne doit
    /// pas répéter l'action.
    fn verify(
        &self,
        snap: &Snapshot,
        baseline: Option<Thumbnail>,
        focus: Option<Point>,
    ) -> ActOutcome {
        let clock = self.b.clock.as_ref();
        let start = clock.now_ms();
        let mut lost = false;
        let mut last: Option<Thumbnail> = None;
        match snap.capture_target {
            Some(target) if baseline.is_some() => loop {
                clock.sleep_ms(SETTLE_POLL_MS);
                match self
                    .b
                    .capture
                    .thumbnail(self.b.windows.as_ref(), &self.rules, target)
                {
                    Ok((t, app)) if app.pid == snap.app.pid => {
                        let settled = last.as_ref().is_some_and(|prev| is_settled(prev, &t));
                        last = Some(t);
                        if settled {
                            break;
                        }
                    }
                    _ => {
                        lost = true;
                        break;
                    }
                }
                if clock.now_ms().saturating_sub(start) >= SETTLE_MAX_MS {
                    break;
                }
            },
            _ => clock.sleep_ms(SETTLE_POLL_MS),
        }
        let settled_ms = u32::try_from(clock.now_ms().saturating_sub(start)).unwrap_or(u32::MAX);
        lost |= self.check_front(snap).is_err();
        let ax_changed = !lost
            && snap
                .ax_signature
                .is_some_and(|sig| self.ax_signature_now(snap) != Some(sig));
        let change = match (&baseline, &last) {
            _ if lost => FrameChange {
                global_ratio: 1.0,
                local_ratio: None,
                changed: true,
            },
            (Some(before), Some(after)) => frame_change(before, after, focus, ax_changed),
            _ => FrameChange {
                global_ratio: 0.0,
                local_ratio: None,
                changed: ax_changed,
            },
        };
        ActOutcome { change, settled_ms }
    }

    /// Signature de l'arbre de la fenêtre active relu maintenant, si la
    /// confidentialité le permet et si c'est toujours la même fenêtre
    /// (sinon `None` : changé).
    fn ax_signature_now(&self, snap: &Snapshot) -> Option<u64> {
        let scene = Scene::read(self.b.windows.as_ref()).ok()?;
        if matches!(
            scene.verdict(&self.rules, EVERYWHERE),
            PrivacyVerdict::Refuse(_)
        ) {
            return None;
        }
        let front = scene.front.as_ref().filter(|f| f.pid == snap.app.pid)?;
        let window = front_window(&scene.windows, front);
        if window.map(|w| w.id) != snap.window_id() {
            return None;
        }
        let bounds = window.map_or(EVERYWHERE, |w| w.bounds);
        build_snapshot(self.b.ax.as_ref(), front.pid, bounds, AxBudget::DEFAULT)
            .ok()
            .map(|(s, _)| s.signature)
    }
}

impl Drop for ScreenSession {
    fn drop(&mut self) {
        self.abort_drag(None);
        self.release();
        // L'écoute s'arrête après le relâchement (ses événements sont marqués).
        self.guard.take();
    }
}

impl ScreenControl for ScreenSession {
    fn start(
        b: ScreenBackends,
        rules: PrivacyRules,
        on_interrupt: Box<dyn Fn() + Send + Sync>,
    ) -> Result<Self> {
        ScreenSession::start(b, rules, on_interrupt)
    }

    fn observe(&mut self, req: ObserveRequest) -> Result<Observation> {
        ScreenSession::observe(self, req)
    }

    fn classify(
        &self,
        snapshot_id: u64,
        a: &ScreenAction,
    ) -> Result<(ActionRisk, RiskReason, Option<AxNode>)> {
        ScreenSession::classify(self, snapshot_id, a)
    }

    fn act(
        &mut self,
        snapshot_id: u64,
        a: &ScreenAction,
        approved: ActionRisk,
    ) -> Result<ActOutcome> {
        ScreenSession::act(self, snapshot_id, a, approved)
    }

    fn type_secret(
        &mut self,
        snapshot_id: u64,
        element: u32,
        secret: Zeroizing<String>,
    ) -> Result<ActOutcome> {
        ScreenSession::type_secret(self, snapshot_id, element, secret)
    }

    fn end(self) {
        ScreenSession::end(self)
    }
}

/// Same frame within [`FRAME_TOLERANCE`] on each edge.
fn frames_match(a: &Rect, b: &Rect) -> bool {
    let t = FRAME_TOLERANCE;
    (a.x - b.x).abs() <= t
        && (a.y - b.y).abs() <= t
        && (a.w - b.w).abs() <= t
        && (a.h - b.h).abs() <= t
}

/// Element targets of `a` that are executed as pointer events at their
/// centre (not by an accessibility press), with whether the action is
/// classified on that element (click, typing target, drop target).
fn pointer_element_targets(snap: &Snapshot, a: &ScreenAction) -> Vec<(u32, bool)> {
    let element = |t: &Target| match t {
        Target::Element { id } if (*id as usize) < snap.nodes.len() => Some(*id),
        _ => None,
    };
    match a {
        ScreenAction::Click {
            target,
            button,
            count,
        } => element(target)
            .filter(|id| {
                let pressed = *button == MouseButton::Left
                    && *count == 1
                    && snap.nodes[*id as usize].pressable;
                !pressed
            })
            .map(|id| vec![(id, true)])
            .unwrap_or_default(),
        ScreenAction::Type {
            target: Some(t), ..
        } => element(t).map(|id| vec![(id, true)]).unwrap_or_default(),
        ScreenAction::Drag { from, to } => element(from)
            .map(|id| (id, false))
            .into_iter()
            .chain(element(to).map(|id| (id, true)))
            .collect(),
        ScreenAction::Scroll {
            target: Some(t), ..
        } => element(t).map(|id| vec![(id, false)]).unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// Point de dépôt d'un plan : relâchement de la souris ailleurs qu'à
/// l'appui qui le précède (glisser).
fn drop_point(steps: &[Step]) -> Option<Point> {
    let mut down = None;
    for step in steps {
        match step {
            Step::Event(InputEvent::MouseDown(_, p, _)) => down = Some(*p),
            Step::Event(InputEvent::MouseUp(_, p, _)) if down.is_some_and(|d| d != *p) => {
                return Some(*p)
            }
            _ => {}
        }
    }
    None
}

/// Morceaux Unicode d'un secret : un par graphème (découpé à
/// [`MAX_UNICODE_UNITS`] unités). Vide, trop long ou avec un caractère de
/// contrôle : `InvalidInput`, sans jamais recopier le secret.
fn secret_chunks(secret: &str) -> Result<Vec<Step>> {
    let invalid = |m: &str| Err(ScreenError::InvalidInput(format!("secret : {m}")));
    if secret.is_empty() {
        return invalid("vide");
    }
    if secret.chars().count() > MAX_TYPED_CHARS {
        return invalid("trop long");
    }
    if secret.chars().any(char::is_control) {
        return invalid("caractère de contrôle impossible à taper");
    }
    let mut chunks = SecretSteps(Vec::new());
    for g in secret.graphemes(true) {
        // Capacité fixée d'avance : pas de réallocation qui laisserait une
        // copie non effacée.
        let mut chunk = String::with_capacity(g.len());
        let mut units = 0;
        for c in g.chars() {
            if units + c.len_utf16() > MAX_UNICODE_UNITS {
                let full = std::mem::replace(&mut chunk, String::with_capacity(g.len()));
                chunks.0.push(Step::Event(InputEvent::Unicode(full)));
                units = 0;
            }
            chunk.push(c);
            units += c.len_utf16();
        }
        chunks.0.push(Step::Event(InputEvent::Unicode(chunk)));
    }
    Ok(std::mem::take(&mut chunks.0))
}

/// Nœud d'un élément lu hors instantané (mêmes règles de libellé que
/// l'arbre).
fn node_from_attrs(a: &AxAttrs, secure: bool, value: Option<String>) -> AxNode {
    let clean = |t: &String| {
        let line = t.split_whitespace().collect::<Vec<_>>().join(" ");
        (!line.is_empty()).then(|| clip(&line, AX_LABEL_MAX_CHARS))
    };
    let label = [&a.title, &a.description, &a.placeholder, &a.labelled_by]
        .into_iter()
        .flatten()
        .find_map(clean)
        .unwrap_or_default();
    let mut alt_labels: Vec<String> = Vec::new();
    for t in [&a.title, &a.description, &a.labelled_by]
        .into_iter()
        .flatten()
        .filter_map(clean)
    {
        if t != label && !alt_labels.contains(&t) && alt_labels.len() < AX_ALT_LABELS_MAX {
            alt_labels.push(t);
        }
    }
    AxNode {
        id: u32::MAX,
        role: clip(&a.role, AX_LABEL_MAX_CHARS),
        label,
        value,
        secure,
        frame: a.frame.unwrap_or(Rect::new(0.0, 0.0, 0.0, 0.0)),
        enabled: a.enabled,
        focused: a.focused,
        pressable: a.actions.iter().any(|x| x == "AXPress"),
        depth: 0,
        in_web_area: true,
        ancestor_labels: Vec::new(),
        // Ancêtres inconnus : l'un d'eux pouvait rendre l'action conséquente.
        ancestors_truncated: true,
        alt_labels,
        web_area_url: None,
        masked: false,
    }
}

/// `text` coupé à `max` caractères (« … » compris).
fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}
