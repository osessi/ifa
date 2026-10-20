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
    AX_ALT_LABELS_MAX, AX_LABEL_MAX_CHARS, AX_VALUE_MAX_CHARS,
};
use crate::capture::{front_window, CaptureTarget, ModelCapture, Scene, EVERYWHERE};
use crate::diff::{
    frame_change, is_settled, FrameChange, Thumbnail, SETTLE_MAX_MS, SETTLE_POLL_MS,
};
use crate::geometry::{DisplayLayout, DisplaySource, ImageSpace, MAX_IMAGE_LONG_EDGE};
use crate::image::PreparedImage;
use crate::input::{
    click_plan, drag_plan, parse_shortcut, scroll_plan, shortcut_plan, typing_plan, EventPoster,
    InputEvent, KeyboardLayout, MouseButton, TypingPace, MAX_TYPED_CHARS, MAX_UNICODE_UNITS,
};
use crate::interrupt::{ActivityWatch, CancelFlag, WatchGuard};
use crate::permissions::PermissionProbe;
use crate::privacy::{
    privacy_verdict, AppAccess, PrivacyRules, PrivacyVerdict, WebUrl, WindowSource,
};
use crate::risk::{classify_action, ActionRisk, RiskReason, ScreenAction, Target};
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
    pub window_title: Option<String>,
    /// Adresse de la page de la fenêtre active, si elle en a une.
    pub url: Option<String>,
    pub image: Option<PreparedImage>,
    pub ax: Option<AxSnapshot>,
    /// Une zone au moins de l'image a été noircie.
    pub masked: bool,
}

/// Effet d'une action.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ActOutcome {
    pub change: FrameChange,
    /// Temps d'attente de la stabilité de l'écran, en millisecondes.
    pub settled_ms: u32,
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
    fn act(&mut self, snapshot_id: u64, a: &ScreenAction) -> Result<ActOutcome>;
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
    space: Option<ImageSpace>,
    /// Cible capturée (fenêtre résolue), pour les miniatures de vérification.
    capture_target: Option<CaptureTarget>,
    thumbnail: Option<Thumbnail>,
    nodes: Vec<AxNode>,
    index: AxIndex,
    ax_signature: Option<u64>,
}

/// État vérifié juste avant une action (garde-fous 2 et 3).
struct Checked {
    scene: Scene,
    layout: DisplayLayout,
    mask: Vec<Rect>,
}

/// Étape d'un plan d'exécution.
enum Step {
    Event(InputEvent),
    Press(AxRef),
    /// Après le clic qui précède une frappe : le focus ne doit être ni dans
    /// une fenêtre d'Ifa ni dans un champ secret.
    CheckFocus,
}

/// Plan d'une action, prêt à exécuter, et point visé.
struct Plan {
    steps: Vec<Step>,
    focus: Option<Point>,
}

/// Événements d'un secret : effacés de la mémoire à la destruction, même
/// sur une sortie anticipée.
struct SecretEvents(Vec<InputEvent>);

impl Drop for SecretEvents {
    fn drop(&mut self) {
        for ev in &mut self.0 {
            if let InputEvent::Unicode(s) = ev {
                s.zeroize();
            }
        }
    }
}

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
        })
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

    /// Observe l'écran, dans cet ordre :
    ///
    /// 1. autorisations : image demandée sans Enregistrement de l'écran →
    ///    `PermissionMissing(ScreenRecording)` sans aucune capture ; arbre
    ///    demandé sans Accessibilité → `PermissionMissing(Accessibility)` ;
    /// 2. fenêtres et verdict de confidentialité (adresse de la page
    ///    comprise) : refus → `PrivacyRefused` ; Ifa au premier plan →
    ///    `IfaWindowTarget` ;
    /// 3. capture (processus interdits et Ifa exclus, nouvelle vérification
    ///    juste après) et image préparée avec les masques ;
    /// 4. arbre de la fenêtre active, puis nouvelle vérification (même
    ///    application et fenêtre, verdict toujours permis, adresse de
    ///    l'arbre permise) : sinon l'arbre est jeté.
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
        let layout_fingerprint = self.b.displays.layout()?.fingerprint();

        let mut image = None;
        let mut masked = false;
        let mut capture_target = None;
        let mut thumbnail = None;
        let scene = if req.image {
            let (mc, target, scene) = self.b.capture.capture_with_scene(
                windows,
                &self.rules,
                req.target,
                req.max_long_edge,
                layout_fingerprint,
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
            let (snapshot, idx) =
                build_snapshot(self.b.ax.as_ref(), app.pid, bounds, AxBudget::DEFAULT)?;
            self.recheck_after_ax(&app, window.as_ref(), &snapshot)?;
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
        self.current = Some(Snapshot {
            id,
            layout_fingerprint,
            app: app.clone(),
            window,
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
            window_title,
            url,
            image,
            ax,
            masked,
        })
    }

    /// Après la lecture de l'arbre : même application et même fenêtre au
    /// premier plan, verdict toujours permis, et l'adresse lue dans l'arbre
    /// elle-même permise.
    fn recheck_after_ax(
        &self,
        app: &AppInfo,
        window: Option<&WindowInfo>,
        snapshot: &AxSnapshot,
    ) -> Result<()> {
        let after = Scene::read(self.b.windows.as_ref())?;
        if let PrivacyVerdict::Refuse(reason) = after.verdict(&self.rules, EVERYWHERE) {
            return Err(ScreenError::PrivacyRefused(reason));
        }
        let front = after.front.as_ref();
        let same_window = front
            .and_then(|f| front_window(&after.windows, f))
            .map(|w| w.id)
            == window.map(|w| w.id);
        if front.map(|f| f.pid) != Some(app.pid) || !same_window {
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
            if let PrivacyVerdict::Refuse(reason) = verdict {
                return Err(ScreenError::PrivacyRefused(reason));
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
    pub fn classify(
        &self,
        snapshot_id: u64,
        a: &ScreenAction,
    ) -> Result<(ActionRisk, RiskReason, Option<AxNode>)> {
        a.validate()?;
        let snap = self.snapshot(snapshot_id)?;
        let target = match a {
            ScreenAction::Click { target, .. } | ScreenAction::Drag { to: target, .. } => {
                self.node_for(snap, target)?
            }
            ScreenAction::Type {
                target: Some(target),
                ..
            } => self.node_for(snap, target)?,
            _ => None,
        };
        let focused = match a {
            ScreenAction::Type { .. } | ScreenAction::Key { .. } => self.focused_node(),
            _ => None,
        };
        let (risk, reason) = classify_action(a, target.as_ref(), focused.as_ref(), Some(&snap.app));
        Ok((risk, reason, target))
    }

    /// Nœud visé par `t` : celui de l'instantané, ou l'élément sous le point.
    /// Sous un point, le nœud de l'instantané de même rôle et même libellé
    /// qui contient le point est préféré (il porte l'ancêtre pressable et
    /// la zone web) ; à défaut, un nœud lu à part, compté dans une page web
    /// (aucune exemption de barre d'adresse). Élément inconnu, illisible ou
    /// sans aucun libellé (icône d'un bouton inconnu) : `None`, classé
    /// fermé par défaut.
    fn node_for(&self, snap: &Snapshot, t: &Target) -> Result<Option<AxNode>> {
        match t {
            Target::Element { id } => snap
                .nodes
                .get(*id as usize)
                .cloned()
                .map(Some)
                .ok_or(ScreenError::UnknownElement(*id)),
            Target::Point { .. } => {
                let p = self.global_point(snap, t)?;
                let Ok(Some(r)) = self.b.ax.element_at(p) else {
                    return Ok(None);
                };
                let Some(node) = self.node_of(r) else {
                    return Ok(None);
                };
                let known =
                    snap.nodes.iter().rev().find(|n| {
                        n.role == node.role && n.label == node.label && n.frame.contains(p)
                    });
                Ok(match known {
                    Some(n) => Some(n.clone()),
                    None if node.label.is_empty() && node.alt_labels.is_empty() => None,
                    None => Some(node),
                })
            }
        }
    }

    /// Élément qui a le focus clavier, ou `None` s'il est inconnu.
    fn focused_node(&self) -> Option<AxNode> {
        match self.b.ax.focused_element() {
            Ok(Some(r)) => self.node_of(r),
            _ => None,
        }
    }

    /// Nœud d'un élément hors instantané (`id` = `u32::MAX`, compté dans une
    /// page web, sans ancêtre connu). La valeur n'est lue que pour un bouton
    /// qui n'est pas secret.
    fn node_of(&self, r: AxRef) -> Option<AxNode> {
        let attrs = self.b.ax.attrs(r, false).ok()?;
        let secure = is_secure(&attrs);
        let value = if !secure && attrs.role.ends_with("Button") {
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
    /// dernier sous la même configuration d'écrans, même application et
    /// même fenêtre au premier plan, verdict toujours permis. Un échec des
    /// garde-fous 2 et 3 périme l'instantané.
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
        let mask = match scene.verdict(&self.rules, EVERYWHERE) {
            PrivacyVerdict::Refuse(reason) => return Err(ScreenError::PrivacyRefused(reason)),
            PrivacyVerdict::Allow { mask, .. } => mask,
        };
        let front = scene.front.as_ref();
        if front.map(|f| f.pid) != Some(snap.app.pid) {
            return Err(ScreenError::StaleSnapshot);
        }
        let window = front.and_then(|f| front_window(&scene.windows, f));
        if window.map(|w| w.id) != snap.window.as_ref().map(|w| w.id) {
            return Err(ScreenError::StaleSnapshot);
        }
        Ok(Checked {
            scene,
            layout,
            mask,
        })
    }

    /// Garde-fou 4, d'après la fenêtre la plus en avant sous le point :
    /// fenêtre d'Ifa → `IfaWindowTarget` ; fenêtre interdite →
    /// `PrivacyRefused(DeniedApp)` ; fenêtre masquée (privée, site interdit
    /// ou invérifiable) → `PrivacyRefused(UnknownSite)`. Puis, hors de tout
    /// écran → `OutOfBounds`. Une fenêtre interdite cachée derrière la cible
    /// ne bloque pas le clic : il atteint la fenêtre de devant.
    fn check_point(&self, c: &Checked, p: Point) -> Result<()> {
        if !p.x.is_finite() || !p.y.is_finite() {
            return Err(ScreenError::OutOfBounds);
        }
        let top = c
            .scene
            .windows
            .iter()
            .find(|w| w.on_screen && w.bounds.contains(p));
        if let Some(w) = top {
            if w.owner.pid == self.rules.own_pid {
                return Err(ScreenError::IfaWindowTarget);
            }
            if self.rules.app_access(&w.owner) == AppAccess::Denied {
                return Err(ScreenError::PrivacyRefused(PrivacyReason::DeniedApp));
            }
            // Masques calculés sur tout l'écran : une fenêtre masquée l'est
            // par ses bornes entières.
            if c.mask.contains(&w.bounds) {
                return Err(ScreenError::PrivacyRefused(PrivacyReason::UnknownSite));
            }
        }
        if c.layout.display_at(p).is_none() {
            return Err(ScreenError::OutOfBounds);
        }
        Ok(())
    }

    /// Garde-fou 5, avant toute frappe ou touche : le focus clavier est
    /// connu ([`ScreenError::FocusUnknown`] sinon : pas de frappe à
    /// l'aveugle), hors d'une fenêtre d'Ifa (même sans qu'Ifa soit au
    /// premier plan : panneau qui prend le clavier), dans l'application de
    /// l'instantané (sinon `PrivacyRefused(DeniedApp)` : son contenu n'a pas
    /// été vérifié) et pas dans un champ secret. Un focus aux attributs
    /// incertains est traité comme secret.
    fn check_focus(&self, c: &Checked) -> Result<()> {
        let r = self
            .b
            .ax
            .focused_element()?
            .ok_or(ScreenError::FocusUnknown)?;
        let attrs = self.focus_attrs(r)?;
        self.check_focus_owner(c, r, &attrs)?;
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
    /// d'Ifa, processus connu, ni Ifa, ni une autre application que celle
    /// de l'instantané (au premier plan, vérifiée par le garde-fou 3).
    fn check_focus_owner(&self, c: &Checked, r: AxRef, attrs: &AxAttrs) -> Result<Rect> {
        let frame = attrs.frame.ok_or(ScreenError::FocusUnknown)?;
        let center = frame.center();
        let in_ifa =
            c.scene.windows.iter().any(|w| {
                w.on_screen && w.owner.pid == self.rules.own_pid && w.bounds.contains(center)
            });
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
        if c.scene.front.as_ref().map(|f| f.pid) != Some(pid) {
            return Err(ScreenError::PrivacyRefused(PrivacyReason::DeniedApp));
        }
        Ok(frame)
    }

    /// Plan de `a`, après les garde-fous 4 et 5. Aucune action n'a encore
    /// d'effet.
    fn plan(&mut self, snap: &Snapshot, c: &Checked, a: &ScreenAction) -> Result<Plan> {
        let mut steps = Vec::new();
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
                    Some(r) => steps.push(Step::Press(r)),
                    None => {
                        steps.extend(click_plan(p, *button, *count).into_iter().map(Step::Event))
                    }
                }
                Some(p)
            }
            ScreenAction::Type { text, target } => {
                let typing = typing_plan(text, TypingPace::default(), &mut self.rng)?;
                let p = match target {
                    Some(t) => {
                        let p = self.global_point(snap, t)?;
                        self.check_point(c, p)?;
                        if let Target::Element { id } = t {
                            if snap.nodes.get(*id as usize).is_some_and(|n| n.secure) {
                                return Err(ScreenError::SecureField);
                            }
                        } else if self.node_for(snap, t)?.is_some_and(|n| n.secure) {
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
                        self.check_focus(c)?;
                        None
                    }
                };
                steps.extend(typing.into_iter().map(Step::Event));
                p
            }
            ScreenAction::Key { keys } => {
                let plan = shortcut_plan(&parse_shortcut(keys)?, self.b.layout.as_ref())?;
                self.check_focus(c)?;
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
    /// écrans inchangés ; même application et fenêtre au premier plan,
    /// verdict permis ; cible hors des fenêtres d'Ifa et interdites, sur un
    /// écran ; focus clavier hors d'Ifa et des champs secrets. Puis
    /// exécution (pression d'accessibilité pour un clic gauche simple sur
    /// un élément qui l'accepte, événements sinon, interruption vérifiée
    /// entre chaque) et vérification de l'effet. L'instantané est consommé
    /// dès l'exécution : il faut réobserver.
    pub fn act(&mut self, snapshot_id: u64, a: &ScreenAction) -> Result<ActOutcome> {
        a.validate()?;
        let checked = self.check_state(snapshot_id)?;
        let snap = self.current.take().ok_or(ScreenError::StaleSnapshot)?;
        let plan = match self.plan(&snap, &checked, a) {
            Ok(plan) => plan,
            Err(e) => {
                // Refus sans effet : l'instantané reste valable.
                self.current = Some(snap);
                return Err(e);
            }
        };
        self.run(&plan.steps, &checked, 0)?;
        Ok(self.verify(&snap, plan.focus))
    }

    /// Exécute les étapes ; `pace_ms` : pause entre deux événements (hors
    /// plan). Sur interruption ou erreur, tout est relâché.
    fn run(&self, steps: &[Step], c: &Checked, pace_ms: u64) -> Result<()> {
        for (i, step) in steps.iter().enumerate() {
            if self.cancel.is_cancelled() {
                self.release();
                return Err(ScreenError::Interrupted);
            }
            if i > 0 && pace_ms > 0 {
                self.b.clock.sleep_ms(pace_ms);
            }
            let done = match step {
                Step::Event(ev) => self.b.poster.post(ev),
                Step::Press(r) => self.b.ax.press(*r),
                Step::CheckFocus => self.check_focus(c),
            };
            if let Err(e) = done {
                self.release();
                return Err(e);
            }
        }
        if self.cancel.is_cancelled() {
            self.release();
            return Err(ScreenError::Interrupted);
        }
        Ok(())
    }

    /// Relâche ce qui reste enfoncé ; une erreur ici ne masque pas celle
    /// qui a arrêté le plan.
    fn release(&self) {
        let _ = self.b.poster.release_all();
    }

    /// Tape `secret` dans le champ secret `element` du dernier instantané :
    /// seul chemin qui tape dans un champ secret, appelé par le cœur (jamais
    /// exposé au modèle). Mêmes garde-fous qu'[`ScreenSession::act`] ;
    /// l'élément doit être secret ; il reçoit le focus par l'accessibilité,
    /// le focus est vérifié (champ secret, hors d'Ifa), puis le texte est
    /// tapé en événements Unicode, sans événement de pause. Le secret
    /// n'apparaît dans aucun message ni aucune sortie `Debug`, et chaque
    /// copie est effacée de la mémoire.
    pub fn type_secret(
        &mut self,
        snapshot_id: u64,
        element: u32,
        secret: Zeroizing<String>,
    ) -> Result<ActOutcome> {
        let events = SecretEvents(secret_events(&secret)?);
        drop(secret);
        let checked = self.check_state(snapshot_id)?;
        let snap = self.current.take().ok_or(ScreenError::StaleSnapshot)?;
        let target = match self.secret_target(&snap, &checked, element) {
            Ok(t) => t,
            Err(e) => {
                self.current = Some(snap);
                return Err(e);
            }
        };
        let (r, p) = target;
        self.b.ax.set_focus(r)?;
        self.check_secret_focus(&checked, p)?;
        let steps: Vec<Step> = events.0.iter().cloned().map(Step::Event).collect();
        let result = self.run(&steps, &checked, SECRET_PACE_MS);
        for step in steps {
            if let Step::Event(InputEvent::Unicode(mut s)) = step {
                s.zeroize();
            }
        }
        result?;
        Ok(self.verify(&snap, Some(p)))
    }

    /// Champ secret visé par `type_secret` : élément de l'instantané, secret,
    /// sur un écran, hors d'Ifa et des fenêtres interdites.
    fn secret_target(&self, snap: &Snapshot, c: &Checked, element: u32) -> Result<(AxRef, Point)> {
        let node = snap
            .nodes
            .get(element as usize)
            .ok_or(ScreenError::UnknownElement(element))?;
        if !node.secure {
            return Err(ScreenError::InvalidInput(
                "l'élément n'est pas un champ secret".to_string(),
            ));
        }
        let r = snap
            .index
            .get(&element)
            .copied()
            .ok_or(ScreenError::UnknownElement(element))?;
        let p = node.frame.center();
        self.check_point(c, p)?;
        Ok((r, p))
    }

    /// Après `set_focus` : le focus est un champ secret de l'application
    /// de l'instantané, qui contient `p`, hors des fenêtres d'Ifa.
    fn check_secret_focus(&self, c: &Checked, p: Point) -> Result<()> {
        let missed = || ScreenError::Failed("le champ secret n'a pas reçu le focus".to_string());
        let r = self.b.ax.focused_element()?.ok_or_else(missed)?;
        let attrs = self.b.ax.attrs(r, false).map_err(|_| missed())?;
        let frame = self.check_focus_owner(c, r, &attrs)?;
        if !is_secure(&attrs) || !frame.contains(p) {
            return Err(missed());
        }
        Ok(())
    }

    /// Garde-fou 7 : nouvelle miniature toutes les [`SETTLE_POLL_MS`]
    /// jusqu'à un écran stable ou [`SETTLE_MAX_MS`], puis comparaison avec
    /// l'instantané (et signature de l'arbre relu, confidentialité vérifiée
    /// d'abord). Une capture devenue impossible (application active
    /// changée, refus de confidentialité, autorisation retirée) compte comme
    /// un changement : il faut réobserver, et le modèle ne doit pas répéter
    /// l'action.
    fn verify(&self, snap: &Snapshot, focus: Option<Point>) -> ActOutcome {
        let clock = self.b.clock.as_ref();
        let start = clock.now_ms();
        let mut lost = false;
        let mut last: Option<Thumbnail> = None;
        match snap.capture_target {
            Some(target) if snap.thumbnail.is_some() => loop {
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
        let ax_changed = !lost
            && snap
                .ax_signature
                .is_some_and(|sig| self.ax_signature_now(snap) != Some(sig));
        let change = match (&snap.thumbnail, &last) {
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
        if window.map(|w| w.id) != snap.window.as_ref().map(|w| w.id) {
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

    fn act(&mut self, snapshot_id: u64, a: &ScreenAction) -> Result<ActOutcome> {
        ScreenSession::act(self, snapshot_id, a)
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

/// Événements Unicode d'un secret : un par graphème (découpé à
/// [`MAX_UNICODE_UNITS`] unités). Vide, trop long ou avec un caractère de
/// contrôle : `InvalidInput`, sans jamais recopier le secret.
fn secret_events(secret: &str) -> Result<Vec<InputEvent>> {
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
    let mut events = SecretEvents(Vec::new());
    for g in secret.graphemes(true) {
        // Capacité fixée d'avance : pas de réallocation qui laisserait une
        // copie non effacée.
        let mut chunk = String::with_capacity(g.len());
        let mut units = 0;
        for c in g.chars() {
            if units + c.len_utf16() > MAX_UNICODE_UNITS {
                let full = std::mem::replace(&mut chunk, String::with_capacity(g.len()));
                events.0.push(InputEvent::Unicode(full));
                units = 0;
            }
            chunk.push(c);
            units += c.len_utf16();
        }
        events.0.push(InputEvent::Unicode(chunk));
    }
    Ok(std::mem::take(&mut events.0))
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
        ancestors_truncated: false,
        alt_labels,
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
