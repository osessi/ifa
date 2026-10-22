//! Fenêtres, application active et filtres de confidentialité. Logique pure,
//! testée par `tests/privacy.rs`.
//!
//! Règle générale : **dans le doute, on protège**. Une fenêtre sans
//! identifiant d'un processus interdit est masquée ; une application active
//! inconnue est refusée ; une fenêtre de navigateur dont on ne sait pas si
//! elle est privée est traitée comme privée.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::oslists::{
    always_denied_apps, always_private_browsers, browser_private_markers, known_browsers,
};
use crate::types::PrivacyReason;
use crate::types::{AppInfo, Rect, WindowInfo};
use crate::Result;
use ifa_platform::TargetOs;

/// Gestionnaires de mots de passe : toujours interdits, en plus des règles
/// de l'utilisateur.
/// Entries also cover their helpers and variants (`<entry>.…`); vendor
/// prefixes are used when the vendor only ships the password manager.
pub const ALWAYS_DENIED_BUNDLES: [&str; 11] = [
    "com.1password.1password",
    "com.agilebits.onepassword7",
    "com.bitwarden.desktop",
    "com.apple.keychainaccess",
    "com.apple.passwords",
    "com.lastpass.lastpass",
    "org.keepassxc.keepassxc",
    // Dashlane (com.dashlane.Dashlane, App Store com.dashlane.dashlanephonefinal).
    "com.dashlane",
    // Proton Pass (me.proton.pass.electron).
    "me.proton.pass",
    // Enpass (in.sinew.Enpass-Desktop, in.sinew.Enpass-Desktop.App).
    "in.sinew.enpass-desktop",
    "com.nordsec.nordpass",
];

/// Marqueurs de navigation privée dans un titre de fenêtre (casse et accents
/// ignorés).
pub const DEFAULT_PRIVATE_TITLE_MARKERS: [&str; 4] = [
    "navigation privée",
    "private browsing",
    "incognito",
    "inprivate",
];

/// Navigateurs reconnus (préfixes d'identifiant, en minuscules). Leur fenêtre
/// active est privée par défaut tant que son titre ne prouve pas le contraire.
pub const KNOWN_BROWSER_BUNDLES: [&str; 22] = [
    "com.apple.safari",
    "com.apple.safaritechnologypreview",
    "com.google.chrome",
    "org.chromium.chromium",
    "com.brave.browser",
    "org.mozilla.firefox",
    "org.mozilla.firefoxdeveloperedition",
    "org.mozilla.nightly",
    "com.microsoft.edgemac",
    // Opera, Opera GX, Opera Air and their beta/developer builds.
    "com.operasoftware",
    "com.vivaldi.vivaldi",
    // Arc and Dia.
    "company.thebrowser",
    "app.zen-browser.zen",
    "com.duckduckgo.macos.browser",
    // Orion (and its RC and profile apps).
    "com.kagi.kagimacos",
    "io.gitlab.librewolf-community",
    "net.waterfox.waterfox",
    "one.ablaze.floorp",
    "ru.yandex.desktop.yandex-browser",
    "com.sigmaos.sigmaos.macos",
    "org.torproject.torbrowser",
    "net.mullvad.mullvadbrowser",
];

/// Navigateurs dont toute fenêtre est privée : refusés au premier plan,
/// masqués et exclus de la capture à l'arrière, quel que soit le titre.
pub const ALWAYS_PRIVATE_BROWSER_BUNDLES: [&str; 2] =
    ["org.torproject.torbrowser", "net.mullvad.mullvadbrowser"];

/// Marqueurs propres à un navigateur (en plus des règles), cherchés comme
/// mots entiers : « Private » seul serait trop large pour tous.
pub(crate) const BROWSER_PRIVATE_MARKERS: [(&str, &[&str]); 5] = [
    (
        "com.brave.browser",
        &["private", "privé", "navigation privée"],
    ),
    ("com.google.chrome", &["incognito", "navigation privée"]),
    (
        "org.mozilla.firefox",
        &["private browsing", "navigation privée"],
    ),
    ("com.microsoft.edgemac", &["inprivate"]),
    ("com.apple.safari", &["private", "navigation privée"]),
];

/// Source des fenêtres et de l'application active. Aucune méthode n'affiche
/// d'invite : sans autorisation, les informations manquent (titres inconnus,
/// URL absente) mais aucune demande n'est faite.
pub trait WindowSource: Send + Sync {
    /// Fenêtres à l'écran, de l'avant vers l'arrière.
    fn windows(&self) -> Result<Vec<WindowInfo>>;
    /// Application au premier plan, ou `None` si elle est inconnue.
    fn frontmost(&self) -> Result<Option<AppInfo>>;
    /// Adresse de la zone web de la fenêtre active de l'application `pid`
    /// (attribut d'accessibilité `AXURL`). `pid` vient de
    /// [`WindowSource::frontmost`] ; s'il n'est plus au premier plan après
    /// la lecture : [`WebUrl::Unreadable`].
    fn focused_window_url(&self, pid: i32) -> WebUrl;
    /// Window `id` of `pid` still exists, on screen or not (minimised, hidden, other Space).
    /// By default: assumed to exist (callers never release a protection on a guess).
    fn window_exists(&self, _pid: i32, _id: u32) -> Result<bool> {
        Ok(true)
    }
    /// Brings the running app `pid` to the front (an error if it quit). By default:
    /// `Unsupported`.
    fn activate(&self, _pid: i32) -> Result<()> {
        Err(crate::ScreenError::Unsupported)
    }
}

/// Adresse de la zone web de la fenêtre active, dans n'importe quelle
/// application (navigateur, application web intégrée…). Par défaut :
/// `Unreadable` (dans le doute, on protège).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum WebUrl {
    /// Arbre parcouru en entier : la fenêtre n'a aucune zone web.
    NoWebArea,
    /// Adresse de l'unique zone web.
    Url(String),
    /// Adresses de toutes les zones web de la fenêtre (vues web juxtaposées,
    /// panneaux intégrés) : chacune est vérifiée.
    Urls(Vec<String>),
    /// Impossible à savoir : pas d'Accessibilité, délai, adresse absente,
    /// arbre trop grand, ou application active changée pendant la lecture.
    #[default]
    Unreadable,
}

impl WebUrl {
    /// Résultat d'un parcours : une entrée par zone web (`None` si son
    /// adresse est illisible), `complete` faux si l'arbre n'a pas été lu en
    /// entier. Dans le doute (adresse illisible, lecture partielle) :
    /// `Unreadable`.
    pub fn from_web_areas(areas: Vec<Option<String>>, complete: bool) -> WebUrl {
        if !complete || areas.iter().any(Option::is_none) {
            return WebUrl::Unreadable;
        }
        let mut urls: Vec<String> = areas.into_iter().flatten().collect();
        match urls.len() {
            0 => WebUrl::NoWebArea,
            1 => WebUrl::Url(urls.remove(0)),
            _ => WebUrl::Urls(urls),
        }
    }
}

/// Suivi de la lecture des zones web, par processus (pid **et** date de
/// lancement : un pid réutilisé est un autre processus) :
///
/// - demandes d'arbre web (`AXManualAccessibility`) : tant que l'arbre peut
///   être en construction ([`WebTreeRequests::GRACE`] après la demande), ou
///   si la demande n'a pas été retenue (date de lancement inconnue),
///   « aucune zone web » n'est pas fiable et devient `Unreadable` ;
/// - « aucune zone web » mémorisé par fenêtre pendant
///   [`WebTreeRequests::NO_WEB_AREA_TTL`], pour ne pas reparcourir un grand
///   arbre natif à chaque observation, et seulement tant que l'empreinte de
///   la fenêtre ([`NoWebAreaKey`]) est inchangée.
///
/// Au plus [`WebTreeRequests::CAPACITY`] entrées de chaque sorte (les plus
/// anciennes oubliées : redemande ou reparcours, sans dommage).
#[derive(Debug, Default)]
pub struct WebTreeRequests {
    requested: Vec<(i32, u64, Instant)>,
    no_web_area: Vec<(NoWebAreaKey, Instant)>,
}

impl WebTreeRequests {
    pub const CAPACITY: usize = 256;
    pub const GRACE: Duration = Duration::from_secs(2);
    pub const NO_WEB_AREA_TTL: Duration = Duration::from_secs(5);

    pub const fn new() -> Self {
        Self {
            requested: Vec::new(),
            no_web_area: Vec::new(),
        }
    }

    /// Vrai s'il faut (re)demander l'arbre web : processus jamais retenu, ou
    /// date de lancement inconnue.
    pub fn should_request(&self, pid: i32, launch: Option<u64>) -> bool {
        self.requested_at(pid, launch).is_none()
    }

    /// Retient une demande réussie (ou sans objet pour l'application) faite
    /// à `at`. Sans date de lancement, rien n'est retenu.
    pub fn record(&mut self, pid: i32, launch: Option<u64>, at: Instant) {
        let Some(launch) = launch else {
            return;
        };
        if self.requested_at(pid, Some(launch)).is_none() {
            push_bounded(&mut self.requested, (pid, launch, at));
        }
    }

    /// Lecture faite à `now` : `NoWebArea` n'est gardé que si la demande est
    /// retenue depuis au moins [`Self::GRACE`].
    pub fn settle(&self, pid: i32, launch: Option<u64>, now: Instant, url: WebUrl) -> WebUrl {
        if url != WebUrl::NoWebArea {
            return url;
        }
        let reliable = self
            .requested_at(pid, launch)
            .is_some_and(|at| now.saturating_duration_since(at) >= Self::GRACE);
        if reliable {
            WebUrl::NoWebArea
        } else {
            WebUrl::Unreadable
        }
    }

    /// Mémorise « aucune zone web » pour la fenêtre de `key`, avec son
    /// empreinte du moment (lue **avant** le parcours).
    pub fn cache_no_web_area(&mut self, key: NoWebAreaKey, at: Instant) {
        self.no_web_area.retain(|(k, _)| !k.same_window(&key));
        push_bounded(&mut self.no_web_area, (key, at));
    }

    /// Vrai si « aucune zone web » a été mémorisé pour cette fenêtre il y a
    /// moins de [`Self::NO_WEB_AREA_TTL`] **et** si son empreinte n'a pas
    /// changé depuis ; sinon, il faut reparcourir.
    pub fn cached_no_web_area(&self, key: &NoWebAreaKey, now: Instant) -> bool {
        self.no_web_area
            .iter()
            .any(|(k, at)| k == key && now.saturating_duration_since(*at) < Self::NO_WEB_AREA_TTL)
    }

    /// Rôles dont le sous-arbre n'est pas parcouru en cherchant les zones
    /// web : seulement des éléments natifs qui ne peuvent pas contenir de
    /// vue web (textes, images, menus, barres de défilement et autres
    /// commandes simples d'AppKit). Les tableaux, listes, lignes et cellules
    /// sont parcourus : une vue web peut s'y trouver.
    pub fn skips_subtree(role: &str) -> bool {
        matches!(
            role,
            "AXStaticText"
                | "AXImage"
                | "AXScrollBar"
                | "AXValueIndicator"
                | "AXIncrementor"
                | "AXProgressIndicator"
                | "AXBusyIndicator"
                | "AXSlider"
                | "AXSplitter"
        ) || role.starts_with("AXMenu")
    }

    /// Attributs qui donnent les enfants d'un élément de rôle `role`, par
    /// ordre de préférence : pour les tableaux et listes, d'abord ce qui
    /// est à l'écran (`AXVisibleRows`, `AXVisibleChildren`), puis
    /// `AXChildren`. Une liste visible vide ne fait pas foi : `AXChildren`
    /// est alors parcouru ; pour un tableau, les enfants de `AXChildren` qui
    /// ne sont pas des lignes (en-têtes, groupes…) le sont toujours
    /// ([`find_web_areas`]).
    pub fn child_attributes(role: &str) -> &'static [&'static str] {
        match role {
            "AXTable" | "AXOutline" => &["AXVisibleRows", "AXChildren"],
            "AXList" | "AXGrid" => &["AXVisibleChildren", "AXChildren"],
            _ => &["AXChildren"],
        }
    }

    /// Demandes retenues.
    pub fn len(&self) -> usize {
        self.requested.len()
    }

    pub fn is_empty(&self) -> bool {
        self.requested.is_empty()
    }

    fn requested_at(&self, pid: i32, launch: Option<u64>) -> Option<Instant> {
        let launch = launch?;
        self.requested
            .iter()
            .find(|(p, l, _)| *p == pid && *l == launch)
            .map(|(_, _, at)| *at)
    }
}

/// Empreinte peu coûteuse d'une fenêtre : son titre (`AXTitle`, vide s'il
/// n'en a pas) et le nombre de ses enfants directs. Une fenêtre qui charge
/// une vue web ou change de page change le plus souvent l'un des deux.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowFingerprint {
    title: String,
    children: usize,
}

impl WindowFingerprint {
    pub fn new(title: impl Into<String>, children: usize) -> Self {
        Self {
            title: title.into(),
            children,
        }
    }
}

/// Fenêtre dont « aucune zone web » peut être mémorisé : processus (pid et
/// date de lancement), fenêtre, et empreinte au moment de la lecture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoWebAreaKey {
    pid: i32,
    launch: u64,
    window: u64,
    fingerprint: WindowFingerprint,
}

impl NoWebAreaKey {
    /// `None` (jamais mémorisé, toujours reparcouru) pour un navigateur
    /// reconnu, une application sans identifiant, une date de lancement
    /// inconnue ou une empreinte illisible : dans le doute, on relit.
    pub fn new(
        pid: i32,
        launch: Option<u64>,
        bundle_id: Option<&str>,
        window: u64,
        fingerprint: Option<WindowFingerprint>,
    ) -> Option<Self> {
        let bundle = bundle_id.filter(|b| !b.trim().is_empty())?;
        if is_known_browser(bundle) {
            return None;
        }
        Some(Self {
            pid,
            launch: launch?,
            window,
            fingerprint: fingerprint?,
        })
    }

    fn same_window(&self, other: &Self) -> bool {
        self.pid == other.pid && self.launch == other.launch && self.window == other.window
    }
}

/// Lecture d'accessibilité impossible (délai, élément disparu…).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AxUnreadable;

/// Élément d'un arbre d'accessibilité, vu par [`find_web_areas`].
pub trait AxElement: Sized {
    /// Rôle (`AXRole`) ; `Ok(None)` s'il n'en a pas.
    fn role(&self) -> std::result::Result<Option<String>, AxUnreadable>;
    /// Adresse (`AXURL`) d'une zone web, `None` si illisible.
    fn url(&self) -> Option<String>;
    /// Enfants donnés par `attribute` ; `Ok(None)` si l'élément ne connaît
    /// pas l'attribut ou n'a pas de valeur.
    fn children(
        &self,
        attribute: &'static str,
    ) -> std::result::Result<Option<Vec<Self>>, AxUnreadable>;
    /// Nombre d'éléments de `attribute` sans les lire ; `Ok(None)` si
    /// l'élément ne connaît pas l'attribut.
    fn count(&self, attribute: &'static str) -> std::result::Result<Option<usize>, AxUnreadable>;
    /// Au plus `max` éléments de `attribute` à partir de `index`, sans lire
    /// les autres ; `Ok(None)` si l'élément ne connaît pas l'attribut.
    fn children_range(
        &self,
        attribute: &'static str,
        index: usize,
        max: usize,
    ) -> std::result::Result<Option<Vec<Self>>, AxUnreadable>;
}

/// Au-delà de ce nombre d'enfants en plus des lignes visibles, les enfants
/// d'un tableau (`AXChildren`) ne sont plus lus un à un : seuls ses en-têtes
/// le sont ([`children_to_walk`]).
pub const TABLE_FILTER_WALK_MAX: usize = 64;

/// Limites d'un parcours : au-delà, il est incomplet (`Unreadable`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalkBudget {
    pub max_nodes: usize,
    pub max_time: Duration,
}

impl WalkBudget {
    /// Assez pour la partie visible d'une application ordinaire (lignes
    /// et cellules comprises), sans geler l'observation.
    pub const DEFAULT: WalkBudget = WalkBudget {
        max_nodes: 1_500,
        max_time: Duration::from_millis(300),
    };
}

/// Toutes les zones web (`AXWebArea`) sous `root`, en largeur, sans
/// descendre dans une zone web ni dans les sous-arbres de
/// [`WebTreeRequests::skips_subtree`] ; les enfants sont lus par
/// [`WebTreeRequests::child_attributes`] (voir [`children_to_walk`]).
/// Budget dépassé (éléments ou temps mesuré par `clock`) ou erreur de
/// lecture : `Unreadable`.
pub fn find_web_areas<N: AxElement>(
    root: N,
    budget: WalkBudget,
    clock: impl Fn() -> Instant,
) -> WebUrl {
    let start = clock();
    let mut queue = VecDeque::from([(root, false)]);
    let mut areas: Vec<Option<String>> = Vec::new();
    let mut visited = 0;
    while let Some((el, rows_listed)) = queue.pop_front() {
        if clock().saturating_duration_since(start) > budget.max_time {
            return WebUrl::from_web_areas(areas, false);
        }
        let Ok(role) = el.role() else {
            return WebUrl::from_web_areas(areas, false);
        };
        let role = role.unwrap_or_default();
        // Ligne d'un tableau déjà parcouru par ses lignes visibles : seuls
        // ses autres enfants comptent.
        if rows_listed && role == "AXRow" {
            continue;
        }
        visited += 1;
        if visited > budget.max_nodes {
            return WebUrl::from_web_areas(areas, false);
        }
        if role == "AXWebArea" {
            areas.push(el.url());
            continue;
        }
        if WebTreeRequests::skips_subtree(&role) {
            continue;
        }
        match children_to_walk(&el, &role) {
            Ok(children) => queue.extend(children),
            Err(AxUnreadable) => return WebUrl::from_web_areas(areas, false),
        }
    }
    WebUrl::from_web_areas(areas, true)
}

/// Enfants de `el` à parcourir, chacun avec « ses lignes sont déjà
/// parcourues » (vrai pour les enfants d'un tableau lus par `AXChildren`
/// après ses lignes visibles). Une liste visible vide ou absente : tous les
/// enfants (`AXChildren`).
///
/// Tableau avec des lignes visibles : ses autres enfants (en-têtes,
/// groupes…) sont lus par `AXChildren` (lignes écartées) si celui-ci a au
/// plus [`TABLE_FILTER_WALK_MAX`] éléments de plus que les lignes
/// visibles ; sinon (des milliers de lignes, comme une liste du Finder),
/// seuls les enfants de `AXChildren` qui suivent les lignes (`AXRows`) sont
/// lus, par leur position (au plus [`TABLE_FILTER_WALK_MAX`]) : les
/// colonnes par leur seul en-tête, tout autre enfant (en-tête, groupe, vue
/// web…) entièrement ; l'en-tête du tableau (`AXHeader`) l'est toujours.
/// La première et la dernière ligne du début doivent être des lignes, et
/// les colonnes lues autant que `AXColumns`. Compte inconnu ou illisible,
/// trop d'enfants hors lignes, une ligne parmi eux ou une borne qui n'est
/// pas une ligne : `Unreadable`.
///
/// Reste accepté : une application native pourrait glisser un autre
/// élément au milieu de ses lignes sans qu'il soit lu. Le filtre vise le
/// contenu web, qu'une page ne peut pas placer dans un tableau natif.
fn children_to_walk<N: AxElement>(
    el: &N,
    role: &str,
) -> std::result::Result<Vec<(N, bool)>, AxUnreadable> {
    let attributes = WebTreeRequests::child_attributes(role);
    let (visible, rest) = match attributes {
        [visible, rest @ ..] if attributes.len() > 1 => (Some(*visible), rest),
        _ => (None, attributes),
    };
    let is_table = matches!(role, "AXTable" | "AXOutline");
    let mut out = Vec::new();
    if let Some(visible) = visible {
        if let Some(children) = el.children(visible)?.filter(|c| !c.is_empty()) {
            let shown = children.len();
            out.extend(children.into_iter().map(|c| (c, false)));
            if !is_table {
                return Ok(out);
            }
            out.extend(table_extras(el, shown)?);
            return Ok(out);
        }
    }
    for attribute in rest {
        if let Some(children) = el.children(attribute)? {
            out.extend(children.into_iter().map(|c| (c, false)));
            break;
        }
    }
    Ok(out)
}

/// Enfants d'un tableau autres que ses lignes, `shown` lignes visibles
/// étant déjà retenues (voir [`children_to_walk`]).
fn table_extras<N: AxElement>(
    el: &N,
    shown: usize,
) -> std::result::Result<Vec<(N, bool)>, AxUnreadable> {
    let Some(total) = el.count("AXChildren")? else {
        return Ok(Vec::new());
    };
    if total <= shown + TABLE_FILTER_WALK_MAX {
        let children = el.children("AXChildren")?.unwrap_or_default();
        return Ok(children.into_iter().map(|c| (c, true)).collect());
    }
    // Trop d'enfants pour les lire tous : AppKit range d'abord les lignes
    // (`AXRows`), puis les autres enfants (colonnes, en-tête…). Seuls ces
    // derniers sont lus, par leur position, avec la première et la dernière
    // ligne du début (qui doivent être des lignes). Nombre de lignes
    // inconnu, trop d'autres enfants, une ligne parmi eux, des bornes qui ne
    // sont pas des lignes, des colonnes qui ne correspondent pas à
    // `AXColumns` ou une lecture en erreur : invérifiable.
    let Some(rows) = el.count("AXRows")? else {
        return Err(AxUnreadable);
    };
    let tail = total.checked_sub(rows).ok_or(AxUnreadable)?;
    if tail > TABLE_FILTER_WALK_MAX {
        return Err(AxUnreadable);
    }
    if rows > 0 {
        for index in [0, rows - 1] {
            let bound = el
                .children_range("AXChildren", index, 1)?
                .ok_or(AxUnreadable)?;
            let [bound] = bound.as_slice() else {
                return Err(AxUnreadable);
            };
            if bound.role()?.as_deref() != Some("AXRow") {
                return Err(AxUnreadable);
            }
        }
    }
    let others = if tail == 0 {
        Vec::new()
    } else {
        el.children_range("AXChildren", rows, tail)?
            .ok_or(AxUnreadable)?
    };
    if others.len() != tail {
        return Err(AxUnreadable);
    }
    // L'en-tête du tableau, qu'il soit ou non parmi ses enfants (il est
    // petit : parcouru deux fois au pire).
    let mut out: Vec<(N, bool)> = el
        .children("AXHeader")?
        .unwrap_or_default()
        .into_iter()
        .map(|h| (h, false))
        .collect();
    let mut columns = 0;
    for child in others {
        match child.role()?.as_deref() {
            Some("AXRow") => return Err(AxUnreadable),
            // Une colonne contient les cellules de toutes les lignes : seul
            // son en-tête est parcouru.
            Some("AXColumn") => {
                columns += 1;
                out.extend(
                    child
                        .children("AXHeader")?
                        .unwrap_or_default()
                        .into_iter()
                        .map(|h| (h, false)),
                );
            }
            _ => out.push((child, false)),
        }
    }
    if columns != el.count("AXColumns")?.unwrap_or(0) {
        return Err(AxUnreadable);
    }
    Ok(out)
}

fn push_bounded<T>(list: &mut Vec<T>, item: T) {
    if list.len() >= WebTreeRequests::CAPACITY {
        list.remove(0);
    }
    list.push(item);
}

/// Pages `about:` permises sans vérification (internes au navigateur,
/// jamais un site) : correspondance exacte, sans requête ni fragment.
const ABOUT_ALLOWED: [&str; 5] = ["blank", "newtab", "home", "preferences", "settings"];

/// Ce qu'Ifa peut faire d'une application. Décision prise en un seul
/// endroit, [`PrivacyRules::app_access`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AppAccess {
    Allowed,
    Denied,
    /// Owner's per-source choice « local »: observed only for an on-device model.
    LocalOnly,
}

/// Owner's per-source choice for a sensitive app (`online` sources are not sent).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SensitiveAccess {
    Local,
    Refuse,
}

/// A sensitive app of the session, recognised by bundle id (helpers included), page host
/// (subdomains included), or name in a window title (whole word, case and accents folded).
/// Only ever adds restrictions to the denied lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SensitiveRule {
    pub source: String,
    pub bundles: Vec<String>,
    pub hosts: Vec<String>,
    pub names: Vec<String>,
    pub access: SensitiveAccess,
}

impl SensitiveRule {
    fn has_bundle(&self, bundle: &str) -> bool {
        self.bundles.iter().any(|b| bundle_matches(bundle, b))
    }

    fn has_host(&self, host: &str) -> bool {
        self.hosts.iter().any(|h| host_matches(host, h))
    }

    fn in_title(&self, title: &str) -> bool {
        let folded = fold(title);
        self.hosts.iter().any(|h| title_mentions_host(title, h))
            || self
                .names
                .iter()
                .any(|n| contains_word(&folded, fold(n).trim(), |c| c.is_alphanumeric()))
    }
}

/// Règles de confidentialité d'une session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrivacyRules {
    /// Identifiants d'applications interdites (comparés sans casse). Les
    /// [`ALWAYS_DENIED_BUNDLES`] s'y ajoutent toujours.
    pub denied_bundles: Vec<String>,
    /// Sites interdits ; leurs sous-domaines le sont aussi.
    pub denied_hosts: Vec<String>,
    /// Processus d'Ifa : ses fenêtres (orbe, bulle) sont toujours masquées.
    pub own_pid: i32,
    /// Marqueurs de navigation privée (casse et accents ignorés).
    pub private_title_markers: Vec<String>,
    /// Sensitive apps of the session (`Refuse`: as denied; `Local`: tagged local-only).
    pub sensitive: Vec<SensitiveRule>,
}

impl PrivacyRules {
    /// Aucune application ni aucun site interdits par l'utilisateur ;
    /// marqueurs privés par défaut.
    pub fn new(own_pid: i32) -> Self {
        Self {
            denied_bundles: Vec::new(),
            denied_hosts: Vec::new(),
            own_pid,
            private_title_markers: DEFAULT_PRIVATE_TITLE_MARKERS
                .iter()
                .map(|m| m.to_string())
                .collect(),
            sensitive: Vec::new(),
        }
    }

    /// Accès à l'application d'après son identifiant. Un identifiant
    /// interdit l'est aussi pour ses processus auxiliaires
    /// (`com.1password.1password.helper`). Une application sans identifiant
    /// n'est interdite que par son pid (voir [`privacy_verdict`]).
    pub fn app_access(&self, app: &AppInfo) -> AppAccess {
        let Some(bundle) = app.bundle_id.as_deref() else {
            return AppAccess::Allowed;
        };
        let denied = always_denied_apps(TargetOs::current())
            .iter()
            .copied()
            .chain(self.denied_bundles.iter().map(String::as_str))
            .any(|d| bundle_matches(bundle, d));
        let rule = |access| self.rules(access).any(|r| r.has_bundle(bundle));
        if denied || rule(SensitiveAccess::Refuse) {
            AppAccess::Denied
        } else if rule(SensitiveAccess::Local) {
            AppAccess::LocalOnly
        } else {
            AppAccess::Allowed
        }
    }

    fn rules(&self, access: SensitiveAccess) -> impl Iterator<Item = &SensitiveRule> {
        self.sensitive.iter().filter(move |r| r.access == access)
    }

    /// Denied hosts and the hosts of `Refuse` rules.
    fn refused_hosts(&self) -> impl Iterator<Item = &str> {
        self.denied_hosts.iter().map(String::as_str).chain(
            self.rules(SensitiveAccess::Refuse)
                .flat_map(|r| r.hosts.iter().map(String::as_str)),
        )
    }
}

/// Décision de confidentialité pour une observation.
#[derive(Debug, Clone, PartialEq)]
pub enum PrivacyVerdict {
    /// Observation permise : `mask` = zones à noircir (∩ région), dans l'ordre
    /// des fenêtres ; `exclude_pids` = processus à exclure de la capture
    /// (toujours celui d'Ifa).
    Allow {
        mask: Vec<Rect>,
        exclude_pids: Vec<i32>,
        /// Source of the `Local` rule the front app or page matched.
        source: Option<String>,
        /// Only an on-device model may see it: a `Local` rule matched, or the page cannot
        /// be verified while local sites are configured (`source` then unknown).
        local_only: bool,
    },
    Refuse(PrivacyReason),
}

/// Décision pour la région `region` (points globaux) :
///
/// 1. application active inconnue, interdite (identifiant, ou pid d'une
///    fenêtre interdite) → `Refuse(DeniedApp)` ;
/// 2. hôte de `front_url` interdit (ou sous-domaine ; pour `about:…?url=…`,
///    l'hôte de l'adresse décodée), ou titre de la fenêtre active qui
///    contient un hôte interdit → `Refuse(DeniedSite)` ;
/// 3. navigateur toujours privé (Tor, Mullvad), titre de la fenêtre active
///    avec un marqueur privé, ou fenêtre active d'un navigateur dont le titre
///    est inconnu (ou absente) → `Refuse(PrivateWindow)` ;
/// 4. sites interdits configurés et site de la fenêtre active invérifiable,
///    dans **n'importe quelle** application → `Refuse(UnknownSite)` :
///    [`WebUrl::Unreadable`], adresse sans hôte, page `about:` hors de la
///    liste exacte (`about:blank`, `newtab`, `home`, `preferences`,
///    `settings`), ou navigateur sans zone web lisible
///    ([`WebUrl::NoWebArea`]) ;
/// 5. sinon `Allow`. Masquées : les fenêtres des processus interdits ou
///    toujours privés (quel que soit leur niveau, même sans identifiant) et
///    celles d'Ifa, ces processus étant aussi exclus de la capture ; les
///    fenêtres d'arrière-plan dont le titre est privé ou cite un site
///    interdit, celles d'un navigateur au titre inconnu et, si des sites
///    sont interdits, toutes les fenêtres de navigateur sauf la fenêtre
///    active (seule dont l'adresse est vérifiée), menus compris. Celles-ci
///    sont masquées seulement : leur processus reste capturé.
///
/// La fenêtre active est la première fenêtre de niveau 0 de l'application
/// active.
pub fn privacy_verdict(
    windows: &[WindowInfo],
    frontmost: Option<&AppInfo>,
    front_url: &WebUrl,
    rules: &PrivacyRules,
    region: Rect,
) -> PrivacyVerdict {
    let denied_pids = pids_where(windows, |a| rules.app_access(a) == AppAccess::Denied);
    let private_pids = pids_where(windows, is_always_private);

    let Some(front) = frontmost else {
        return PrivacyVerdict::Refuse(PrivacyReason::DeniedApp);
    };
    let front_denied =
        rules.app_access(front) == AppAccess::Denied || denied_pids.contains(&front.pid);
    if front_denied {
        return PrivacyVerdict::Refuse(PrivacyReason::DeniedApp);
    }

    let front_window = windows
        .iter()
        .find(|w| w.owner.pid == front.pid && w.layer == 0);
    let title = front_window.and_then(known_title);

    let sites: Vec<Site> = match front_url {
        WebUrl::Url(url) => vec![classify_url(url)],
        WebUrl::Urls(urls) if urls.is_empty() => vec![Site::Unknown],
        WebUrl::Urls(urls) => urls.iter().map(|u| classify_url(u)).collect(),
        WebUrl::NoWebArea if is_browser(front) => vec![Site::Unknown],
        WebUrl::NoWebArea => vec![],
        WebUrl::Unreadable => vec![Site::Unknown],
    };
    if sites.contains(&Site::Sensitive) {
        return PrivacyVerdict::Refuse(PrivacyReason::SensitivePage);
    }
    let url_denied = sites.iter().any(
        |site| matches!(site, Site::Host(h) if rules.refused_hosts().any(|d| host_matches(h, d))),
    );
    if url_denied || title.is_some_and(|t| mentions_denied_host(t, rules)) {
        return PrivacyVerdict::Refuse(PrivacyReason::DeniedSite);
    }

    let private = is_always_private(front)
        || private_pids.contains(&front.pid)
        || match front_window {
            Some(w) => window_is_private(w, rules),
            None => is_browser(front),
        };
    if private {
        return PrivacyVerdict::Refuse(PrivacyReason::PrivateWindow);
    }

    if sites_denied(rules) && sites.contains(&Site::Unknown) {
        return PrivacyVerdict::Refuse(PrivacyReason::UnknownSite);
    }

    let local_rule = rules.rules(SensitiveAccess::Local).find(|r| {
        front.bundle_id.as_deref().is_some_and(|b| r.has_bundle(b))
            || sites
                .iter()
                .any(|s| matches!(s, Site::Host(h) if r.has_host(h)))
            || title.is_some_and(|t| r.in_title(t))
    });
    let local_sites = rules
        .rules(SensitiveAccess::Local)
        .any(|r| r.hosts.iter().any(|h| !normalize_rule(h).is_empty()));
    let source = local_rule.map(|r| r.source.clone());
    // A browser window other than the front one may show a local site under any title
    // (its address is never read): in doubt, local-only. Menus of the front app do not count.
    let background_browser = windows.iter().any(|w| {
        w.on_screen
            && is_browser(&w.owner)
            && w.bounds.intersects(&region)
            && front_window.is_none_or(|f| f.id != w.id || f.owner.pid != w.owner.pid)
            && !(w.owner.pid == front.pid && w.layer != 0)
    });
    let local_only =
        source.is_some() || (local_sites && (sites.contains(&Site::Unknown) || background_browser));

    let mut mask = Vec::new();
    let mut exclude_pids = Vec::new();
    for w in windows {
        let Some(m) = window_mask(windows, w, front_window, rules) else {
            continue;
        };
        if let Some(r) = w.bounds.intersection(&region) {
            mask.push(r);
        }
        if m.excluded && !exclude_pids.contains(&w.owner.pid) {
            exclude_pids.push(w.owner.pid);
        }
    }
    if !exclude_pids.contains(&rules.own_pid) {
        exclude_pids.push(rules.own_pid);
    }
    PrivacyVerdict::Allow {
        mask,
        exclude_pids,
        source,
        local_only,
    }
}

/// Masquage d'une fenêtre ([`window_mask`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WindowMask {
    /// Processus retiré de la capture (Ifa, application interdite ou
    /// toujours privée) ; sinon fenêtre seulement masquée.
    pub(crate) excluded: bool,
    /// Motif, pour un refus d'agir sur cette fenêtre (Ifa : `DeniedApp`,
    /// à vérifier avant par le pid).
    pub(crate) reason: PrivacyReason,
}

/// La fenêtre `w` (de la liste `windows`) est-elle masquée, et pourquoi ?
/// Seule règle de masquage, partagée par [`privacy_verdict`] et la session
/// (un clic sur une fenêtre masquée est refusé) : processus d'Ifa, interdit
/// ou toujours privé ; fenêtre privée ; titre qui cite un site interdit ;
/// et, si des sites sont interdits, toute fenêtre de navigateur autre que la
/// fenêtre active `front_window`.
pub(crate) fn window_mask(
    windows: &[WindowInfo],
    w: &WindowInfo,
    front_window: Option<&WindowInfo>,
    rules: &PrivacyRules,
) -> Option<WindowMask> {
    let pid = w.owner.pid;
    let has_pid = |pred: &dyn Fn(&AppInfo) -> bool| {
        pred(&w.owner) || windows.iter().any(|o| o.owner.pid == pid && pred(&o.owner))
    };
    let mask = |excluded, reason| Some(WindowMask { excluded, reason });
    if pid == rules.own_pid || has_pid(&|a| rules.app_access(a) == AppAccess::Denied) {
        return mask(true, PrivacyReason::DeniedApp);
    }
    if has_pid(&is_always_private) {
        return mask(true, PrivacyReason::PrivateWindow);
    }
    if window_is_private(w, rules) {
        return mask(false, PrivacyReason::PrivateWindow);
    }
    if known_title(w).is_some_and(|t| mentions_denied_host(t, rules)) {
        return mask(false, PrivacyReason::DeniedSite);
    }
    let is_front = front_window.is_some_and(|f| f.id == w.id && f.owner.pid == pid);
    if sites_denied(rules) && is_browser(&w.owner) && !is_front {
        return mask(false, PrivacyReason::UnknownSite);
    }
    // Local apps never reach an online model from the background; the front app's own
    // process is never excluded (that would blank the front window).
    let front_pid = front_window.map(|f| f.owner.pid);
    if front_pid != Some(pid) && has_pid(&|a| rules.app_access(a) == AppAccess::LocalOnly) {
        return mask(true, PrivacyReason::DeniedApp);
    }
    let local_title =
        known_title(w).is_some_and(|t| rules.rules(SensitiveAccess::Local).any(|r| r.in_title(t)));
    if !is_front && local_title {
        return mask(false, PrivacyReason::DeniedSite);
    }
    None
}

/// Des sites interdits sont configurés (règles non vides).
pub(crate) fn sites_denied(rules: &PrivacyRules) -> bool {
    rules.refused_hosts().any(|d| !normalize_rule(d).is_empty())
}

/// Pids des fenêtres dont l'application vérifie `pred`, sans doublon.
fn pids_where(windows: &[WindowInfo], pred: impl Fn(&AppInfo) -> bool) -> Vec<i32> {
    let mut pids = Vec::new();
    for w in windows {
        if pred(&w.owner) && !pids.contains(&w.owner.pid) {
            pids.push(w.owner.pid);
        }
    }
    pids
}

/// Titre connu et non vide.
fn known_title(w: &WindowInfo) -> Option<&str> {
    w.title.as_deref().filter(|t| !t.trim().is_empty())
}

/// Fenêtre privée, ou peut-être : navigateur toujours privé, titre avec un
/// marqueur (règles, ou marqueurs propres au navigateur), ou fenêtre d'un
/// navigateur au titre inconnu.
fn window_is_private(w: &WindowInfo, rules: &PrivacyRules) -> bool {
    title_is_private_on(
        TargetOs::current(),
        w.owner.bundle_id.as_deref(),
        known_title(w),
        rules,
    )
}

/// A window of app `bundle` titled `title` (`None`: unknown) is private under the lists of
/// `os`: an always-private browser, a marker of the rules or of the browser, or a browser
/// window whose title is unknown.
pub fn title_is_private_on(
    os: TargetOs,
    bundle: Option<&str>,
    title: Option<&str>,
    rules: &PrivacyRules,
) -> bool {
    if bundle.is_some_and(|b| {
        always_private_browsers(os)
            .iter()
            .any(|k| bundle_matches(b, k))
    }) {
        return true;
    }
    let Some(title) = title.filter(|t| !t.trim().is_empty()) else {
        return bundle.is_some_and(|b| is_known_browser_on(os, b));
    };
    let title = fold(title);
    let by_rules = rules
        .private_title_markers
        .iter()
        .map(|m| fold(m))
        .any(|m| !m.trim().is_empty() && title.contains(&m));
    let by_browser = bundle.is_some_and(|b| {
        browser_private_markers(os)
            .iter()
            .filter(|(k, _)| bundle_matches(b, k))
            .flat_map(|(_, markers)| markers.iter())
            .any(|m| contains_word(&title, &fold(m), |c| c.is_alphanumeric()))
    });
    by_rules || by_browser
}

/// A denied host, or a `Refuse` rule's host or name, in `title`.
fn mentions_denied_host(title: &str, rules: &PrivacyRules) -> bool {
    rules
        .denied_hosts
        .iter()
        .any(|d| title_mentions_host(title, d))
        || rules
            .rules(SensitiveAccess::Refuse)
            .any(|r| r.in_title(title))
}

/// Vrai si `host` est `denied` ou l'un de ses sous-domaines. Les deux sont
/// normalisés : minuscules, sans port ni point final, puis forme ASCII
/// UTS-46 (`banque-é.fr` et `xn--banque--hya.fr` sont le même hôte) ; une
/// règle `*.exemple.org` ou `.exemple.org` vaut `exemple.org`. Vide : jamais.
pub fn host_matches(host: &str, denied: &str) -> bool {
    let host = normalize_host(host);
    let denied = normalize_rule(denied);
    if host.is_empty() || denied.is_empty() {
        return false;
    }
    host == denied
        || host
            .strip_suffix(denied.as_str())
            .is_some_and(|prefix| prefix.ends_with('.'))
}

/// Host of the single page of `url` (`None`: no page, several pages, unreadable, or not an
/// `http(s)` page).
pub(crate) fn page_host(url: &WebUrl) -> Option<String> {
    match url {
        WebUrl::Url(u) => match classify_url(u) {
            Site::Host(h) => Some(h),
            _ => None,
        },
        _ => None,
    }
}

/// Why the page at `url` may not be opened: sensitive, or a denied or `Refuse` host
/// (`None`: allowed). An address with no checkable host is `UnknownSite`.
pub(crate) fn url_refusal(rules: &PrivacyRules, url: &str) -> Option<PrivacyReason> {
    match classify_url(url) {
        Site::Sensitive => Some(PrivacyReason::SensitivePage),
        Site::Host(h) if rules.refused_hosts().any(|d| host_matches(&h, d)) => {
            Some(PrivacyReason::DeniedSite)
        }
        Site::Host(_) => None,
        Site::Internal | Site::Unknown => Some(PrivacyReason::UnknownSite),
    }
}

/// Règle d'hôte normalisée, sans préfixe `*.` ni `.`.
fn normalize_rule(denied: &str) -> String {
    let denied = denied.trim();
    let denied = denied.strip_prefix("*.").unwrap_or(denied);
    normalize_host(denied.trim_start_matches('.'))
}

/// Hôte en minuscules, sans port, sans crochets IPv6, sans point final, en
/// forme ASCII UTS-46 (inchangé, en minuscules, si la conversion échoue).
fn normalize_host(host: &str) -> String {
    let host = host.trim();
    let host = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else if host.matches(':').count() == 1 {
        host.split(':').next().unwrap_or("")
    } else {
        host
    };
    let host = host.to_lowercase();
    // Trim after UTS-46: it maps `。`, `．` and `｡` to `.`.
    let ascii = idna::domain_to_ascii(&host).unwrap_or(host);
    ascii.trim_end_matches('.').to_string()
}

/// Site d'une adresse lue.
#[derive(Debug, PartialEq, Eq)]
enum Site {
    /// Page interne du navigateur permise (`about:blank`…).
    Internal,
    Host(String),
    /// Page de mots de passe, d'historique ou d'extension : toujours refusée.
    Sensitive,
    /// Invérifiable.
    Unknown,
}

/// Navigateurs dont les pages internes `schéma://page` sont reconnues.
const INTERNAL_SCHEMES: [&str; 6] = ["chrome", "brave", "edge", "vivaldi", "opera", "arc"];
/// Pages internes de mots de passe et d'historique.
const SENSITIVE_INTERNAL_PAGES: [&str; 3] = ["password-manager", "history", "wallet"];
/// Sections de `…://settings` (à n'importe quel niveau du chemin, comme
/// `edge://settings/profiles/passwords`) qui montrent mots de passe, clés
/// d'accès, cartes ou adresses.
const SENSITIVE_SETTINGS: [&str; 6] = [
    "passwords",
    "autofill",
    "payments",
    "addresses",
    "passkeys",
    "personalinfo",
];
/// Schémas des pages d'extensions (gestionnaires de mots de passe…) :
/// Chromium, Firefox, Safari, ancien Edge, et `extension:` de certains
/// dérivés de Chromium.
const EXTENSION_SCHEMES: [&str; 7] = [
    "chrome-extension",
    "moz-extension",
    "safari-web-extension",
    "safari-extension",
    "edge-extension",
    "ms-browser-extension",
    "extension",
];

/// Site d'une adresse. Seuls `http`/`https` donnent un hôte ; `blob:` et
/// `view-source:` sont vérifiés par l'adresse qu'ils enveloppent ; `about:`
/// est permis pour la liste exacte, ou vérifié par son paramètre `url=`
/// décodé, comme `read:` et `chrome-distiller:`. Tout autre schéma est
/// invérifiable. Les pages sensibles priment.
fn classify_url(url: &str) -> Site {
    classify_at(url.trim(), 0)
}

fn classify_at(url: &str, depth: u8) -> Site {
    if depth > 3 {
        return Site::Unknown;
    }
    if is_sensitive_page(url) {
        return Site::Sensitive;
    }
    let Some((scheme, rest)) = url.split_once(':') else {
        return Site::Unknown;
    };
    // Adresse enveloppée : jamais une page interne permise.
    let inner = |u: &str| match classify_at(u, depth + 1) {
        Site::Internal => Site::Unknown,
        other => other,
    };
    match scheme.to_ascii_lowercase().as_str() {
        "http" | "https" if rest.starts_with("//") => {
            url_host(url).map_or(Site::Unknown, |h| Site::Host(h.to_string()))
        }
        "blob" | "view-source" => inner(rest),
        "about" if ABOUT_ALLOWED.iter().any(|a| rest.eq_ignore_ascii_case(a)) => Site::Internal,
        "about" | "read" | "chrome-distiller" => {
            url_param(rest).map_or(Site::Unknown, |u| inner(&u))
        }
        _ => Site::Unknown,
    }
}

/// Valeur décodée du paramètre `url=` de la requête de `rest`.
fn url_param(rest: &str) -> Option<String> {
    let (_, query) = rest.split_once('?')?;
    let query = query.split('#').next().unwrap_or("");
    query
        .split('&')
        .find_map(|kv| kv.strip_prefix("url="))
        .and_then(percent_decode)
        .filter(|u| !u.is_empty())
}

/// Google account control pages (forwarding addresses, OAuth grants: classic injection
/// goals): any page of these hosts (or their subdomains), refused like password pages.
const SENSITIVE_ACCOUNT_HOSTS: [&str; 2] = ["myaccount.google.com", "passwords.google.com"];
/// Hosts whose pages are sensitive when the path holds the given route (OAuth consent, whose
/// button is often « Continuer »).
const SENSITIVE_ACCOUNT_PATHS: [(&str, &str); 2] = [
    ("accounts.google.com", "/o/oauth2"),
    ("accounts.google.com", "/signin/oauth"),
];
/// Hosts whose pages are sensitive when the fragment starts with the given route (Gmail
/// settings: `#settings/fwdandpop`…).
const SENSITIVE_ACCOUNT_FRAGMENTS: [(&str, &str); 1] = [("mail.google.com", "settings")];

/// `host` (or a parent of it) holds Google account control pages ([`is_account_page`]): no
/// standing send grant may cover it.
pub fn is_account_host(host: &str) -> bool {
    SENSITIVE_ACCOUNT_HOSTS
        .iter()
        .chain(SENSITIVE_ACCOUNT_PATHS.iter().map(|(h, _)| h))
        .any(|h| host_matches(host, h))
}

/// Pages de mots de passe, d'historique et d'extensions :
/// `chrome|brave|edge|vivaldi|opera|arc://password-manager|history|wallet`,
/// `…://settings/…/passwords|autofill|payments|addresses|passkeys|personalinfo`,
/// `about:logins`, toute page d'extension ([`EXTENSION_SCHEMES`]), and the account pages
/// ([`is_account_page`]).
fn is_sensitive_page(url: &str) -> bool {
    let lower = url.to_lowercase();
    if is_account_page(&lower) {
        return true;
    }
    let scheme = lower.split_once(':').map_or("", |(s, _)| s);
    if EXTENSION_SCHEMES.contains(&scheme) {
        return true;
    }
    if let Some(rest) = lower.strip_prefix("about:logins") {
        return rest.is_empty() || rest.starts_with(['?', '#', '/']);
    }
    let Some((scheme, rest)) = lower.split_once("://") else {
        return false;
    };
    if !INTERNAL_SCHEMES.contains(&scheme) {
        return false;
    }
    let (page, path) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    SENSITIVE_INTERNAL_PAGES.contains(&page)
        || (page == "settings"
            && path
                .split(['/', '?', '#'])
                .any(|seg| SENSITIVE_SETTINGS.iter().any(|p| seg.starts_with(p))))
}

/// `http(s)` page of [`SENSITIVE_ACCOUNT_HOSTS`], of [`SENSITIVE_ACCOUNT_PATHS`] with that
/// route in its path, or of [`SENSITIVE_ACCOUNT_FRAGMENTS`] with that fragment (each
/// percent-decoded first). `lower`: the address in lower case.
fn is_account_page(lower: &str) -> bool {
    if !(lower.starts_with("https://") || lower.starts_with("http://")) {
        return false;
    }
    let Some(host) = url_host(lower) else {
        return false;
    };
    if SENSITIVE_ACCOUNT_HOSTS
        .iter()
        .any(|h| host_matches(host, h))
    {
        return true;
    }
    let after_host = lower.split_once("://").map_or("", |(_, r)| r);
    let path = after_host
        .find('/')
        .map_or("", |i| &after_host[i..])
        .split(['?', '#'])
        .next()
        .unwrap_or_default();
    let path = percent_decode(path).unwrap_or_else(|| path.to_string());
    if SENSITIVE_ACCOUNT_PATHS
        .iter()
        .any(|(h, route)| host_matches(host, h) && path.contains(route))
    {
        return true;
    }
    let fragment = lower.split_once('#').map_or("", |(_, f)| f);
    let fragment = percent_decode(fragment).unwrap_or_else(|| fragment.to_string());
    SENSITIVE_ACCOUNT_FRAGMENTS
        .iter()
        .any(|(h, route)| host_matches(host, h) && fragment.starts_with(route))
}

/// Décodage `%XX` ; `None` si une séquence est invalide ou si le résultat
/// n'est pas de l'UTF-8.
fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = text.get(i + 1..i + 3)?;
            if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Hôte d'une URL `schéma://[utilisateur@]hôte[:port]/…`, ou `None` (pas
/// d'autorité : `about:`, `data:`, `file:///`…).
fn url_host(url: &str) -> Option<&str> {
    let (_, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or("");
    (!host.is_empty()).then_some(host)
}

/// Vrai si `title` contient l'hôte interdit `denied` ou l'un de ses
/// sous-domaines, sous sa forme ASCII ou Unicode, comme mot entier
/// (`notexample-bank.com` ne compte pas ; `example-bank.com.pdf` compte :
/// dans le doute, on protège).
fn title_mentions_host(title: &str, denied: &str) -> bool {
    let ascii = normalize_rule(denied);
    if ascii.is_empty() {
        return false;
    }
    let (unicode, _) = idna::domain_to_unicode(&ascii);
    let title = fold(title);
    let is_host_char = |c: char| c.is_alphanumeric() || c == '-';
    [fold(&ascii), fold(&unicode)]
        .iter()
        .any(|form| contains_word(&title, form, is_host_char))
}

/// Vrai si `needle` (non vide) apparaît dans `text` sans être collé à un
/// caractère `is_word` de part et d'autre.
pub(crate) fn contains_word(text: &str, needle: &str, is_word: impl Fn(char) -> bool) -> bool {
    !needle.is_empty()
        && text.match_indices(needle).any(|(i, _)| {
            let before = text[..i].chars().next_back();
            let after = text[i + needle.len()..].chars().next();
            !before.is_some_and(&is_word) && !after.is_some_and(&is_word)
        })
}

/// `bundle` vaut `denied`, ou le prolonge par un composant (`denied.…`),
/// sans casse.
pub(crate) fn bundle_matches(bundle: &str, denied: &str) -> bool {
    let bundle = bundle.trim().to_lowercase();
    let denied = denied.trim().to_lowercase();
    !denied.is_empty()
        && (bundle == denied
            || bundle
                .strip_prefix(&denied)
                .is_some_and(|rest| rest.starts_with('.')))
}

fn is_always_private(app: &AppInfo) -> bool {
    app.bundle_id.as_deref().is_some_and(|b| {
        always_private_browsers(TargetOs::current())
            .iter()
            .any(|k| bundle_matches(b, k))
    })
}

fn is_browser(app: &AppInfo) -> bool {
    app.bundle_id.as_deref().is_some_and(is_known_browser)
}

/// True when `bundle` is a known browser or one of its variants (`known.…`), case-insensitive.
pub fn is_known_browser(bundle: &str) -> bool {
    is_known_browser_on(TargetOs::current(), bundle)
}

/// [`is_known_browser`] under the lists of `os`.
pub fn is_known_browser_on(os: TargetOs, bundle: &str) -> bool {
    known_browsers(os).iter().any(|k| bundle_matches(bundle, k))
}

/// Texte en minuscules, sans accents (latins, formes composées ou
/// décomposées), blancs unifiés en espaces.
pub(crate) fn fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars().flat_map(char::to_lowercase) {
        match c {
            '\u{300}'..='\u{36f}' => {} // accents combinants
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' => out.push('a'),
            'ç' | 'ć' | 'č' => out.push('c'),
            'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ė' | 'ę' | 'ě' => out.push('e'),
            'ì' | 'í' | 'î' | 'ï' | 'ī' => out.push('i'),
            'ñ' | 'ń' => out.push('n'),
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' => out.push('o'),
            'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' => out.push('u'),
            'ý' | 'ÿ' => out.push('y'),
            'œ' => out.push_str("oe"),
            'æ' => out.push_str("ae"),
            'ß' => out.push_str("ss"),
            c if c.is_whitespace() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}
