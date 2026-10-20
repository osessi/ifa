//! Fenêtres, application active et filtres de confidentialité. Logique pure,
//! testée par `tests/privacy.rs`.
//!
//! Règle générale : **dans le doute, on protège**. Une fenêtre sans
//! identifiant d'un processus interdit est masquée ; une application active
//! inconnue est refusée ; une fenêtre de navigateur dont on ne sait pas si
//! elle est privée est traitée comme privée.

use crate::types::PrivacyReason;
use crate::types::{AppInfo, Rect, WindowInfo};
use crate::Result;

/// Gestionnaires de mots de passe : toujours interdits, en plus des règles
/// de l'utilisateur.
pub const ALWAYS_DENIED_BUNDLES: [&str; 6] = [
    "com.1password.1password",
    "com.agilebits.onepassword7",
    "com.bitwarden.desktop",
    "com.apple.keychainaccess",
    "com.apple.passwords",
    "com.lastpass.lastpass",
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
pub const KNOWN_BROWSER_BUNDLES: [&str; 15] = [
    "com.apple.safari",
    "com.apple.safaritechnologypreview",
    "com.google.chrome",
    "org.chromium.chromium",
    "com.brave.browser",
    "org.mozilla.firefox",
    "org.mozilla.firefoxdeveloperedition",
    "org.mozilla.nightly",
    "com.microsoft.edgemac",
    "com.operasoftware.opera",
    "com.vivaldi.vivaldi",
    "company.thebrowser.browser",
    "app.zen-browser.zen",
    "org.torproject.torbrowser",
    "net.mullvad.mullvadbrowser",
];

/// Navigateurs dont toute fenêtre est privée : refusés au premier plan,
/// masqués et exclus de la capture à l'arrière, quel que soit le titre.
pub const ALWAYS_PRIVATE_BROWSER_BUNDLES: [&str; 2] =
    ["org.torproject.torbrowser", "net.mullvad.mullvadbrowser"];

/// Marqueurs propres à un navigateur (en plus des règles), cherchés comme
/// mots entiers : « Private » seul serait trop large pour tous.
const BROWSER_PRIVATE_MARKERS: [(&str, &[&str]); 5] = [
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
}

/// Adresse de la zone web de la fenêtre active, dans n'importe quelle
/// application (navigateur, application web intégrée…). Par défaut :
/// `Unreadable` (dans le doute, on protège).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum WebUrl {
    /// Arbre parcouru en entier : la fenêtre n'a aucune zone web.
    NoWebArea,
    /// Adresse de la première zone web trouvée.
    Url(String),
    /// Impossible à savoir : pas d'Accessibilité, délai, adresse absente,
    /// arbre trop grand, ou application active changée pendant la lecture.
    #[default]
    Unreadable,
}

/// Processus à qui l'arbre web (`AXManualAccessibility`) a déjà été demandé,
/// reconnus par pid **et** date de lancement : un pid réutilisé est un
/// autre processus. Au plus [`WebTreeRequests::CAPACITY`] entrées (les plus
/// anciennes oubliées : l'arbre est alors redemandé, sans dommage).
#[derive(Debug, Default)]
pub struct WebTreeRequests {
    seen: Vec<(i32, u64)>,
}

impl WebTreeRequests {
    pub const CAPACITY: usize = 256;

    pub const fn new() -> Self {
        Self { seen: Vec::new() }
    }

    /// Vrai la première fois pour ce processus : il faut demander l'arbre.
    pub fn first_request(&mut self, pid: i32, launch: u64) -> bool {
        if self.seen.contains(&(pid, launch)) {
            return false;
        }
        if self.seen.len() >= Self::CAPACITY {
            self.seen.remove(0);
        }
        self.seen.push((pid, launch));
        true
    }

    pub fn len(&self) -> usize {
        self.seen.len()
    }

    pub fn is_empty(&self) -> bool {
        self.seen.is_empty()
    }

    /// Lecture faite juste après la première demande (`first`) : l'arbre
    /// peut être en construction, « aucune zone web » n'est donc pas fiable
    /// et devient `Unreadable`.
    pub fn settle(first: bool, url: WebUrl) -> WebUrl {
        match url {
            WebUrl::NoWebArea if first => WebUrl::Unreadable,
            other => other,
        }
    }
}

/// Pages `about:` permises sans vérification (internes au navigateur,
/// jamais un site) : correspondance exacte, sans requête ni fragment.
const ABOUT_ALLOWED: [&str; 5] = ["blank", "newtab", "home", "preferences", "settings"];

/// Ce qu'Ifa peut faire d'une application. Décision prise en un seul
/// endroit, [`PrivacyRules::app_access`] : le choix de l'utilisateur par
/// application (vision en ligne, vision locale seulement, jamais) s'y
/// ajoutera par de nouvelles variantes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AppAccess {
    Allowed,
    Denied,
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
        let denied = ALWAYS_DENIED_BUNDLES
            .iter()
            .copied()
            .chain(self.denied_bundles.iter().map(String::as_str))
            .any(|d| bundle_matches(bundle, d));
        if denied {
            AppAccess::Denied
        } else {
            AppAccess::Allowed
        }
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

    let site = match front_url {
        WebUrl::Url(url) => classify_url(url),
        WebUrl::NoWebArea if is_browser(front) => Site::Unknown,
        WebUrl::NoWebArea => Site::None,
        WebUrl::Unreadable => Site::Unknown,
    };
    let url_denied =
        matches!(&site, Site::Host(h) if rules.denied_hosts.iter().any(|d| host_matches(h, d)));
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

    let sites_denied = rules
        .denied_hosts
        .iter()
        .any(|d| !normalize_rule(d).is_empty());
    if sites_denied && site == Site::Unknown {
        return PrivacyVerdict::Refuse(PrivacyReason::UnknownSite);
    }

    let mut mask = Vec::new();
    let mut exclude_pids = Vec::new();
    for w in windows {
        let pid = w.owner.pid;
        let excluded =
            pid == rules.own_pid || denied_pids.contains(&pid) || private_pids.contains(&pid);
        let is_front = front_window.is_some_and(|f| std::ptr::eq(f, w));
        let sensitive = window_is_private(w, rules)
            || known_title(w).is_some_and(|t| mentions_denied_host(t, rules))
            || (sites_denied && is_browser(&w.owner) && !is_front);
        if !excluded && !sensitive {
            continue;
        }
        if let Some(r) = w.bounds.intersection(&region) {
            mask.push(r);
        }
        if excluded && !exclude_pids.contains(&pid) {
            exclude_pids.push(pid);
        }
    }
    if !exclude_pids.contains(&rules.own_pid) {
        exclude_pids.push(rules.own_pid);
    }
    PrivacyVerdict::Allow { mask, exclude_pids }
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
    if is_always_private(&w.owner) {
        return true;
    }
    let Some(title) = known_title(w) else {
        return is_browser(&w.owner);
    };
    let title = fold(title);
    let by_rules = rules
        .private_title_markers
        .iter()
        .map(|m| fold(m))
        .any(|m| !m.trim().is_empty() && title.contains(&m));
    let by_browser = w.owner.bundle_id.as_deref().is_some_and(|b| {
        BROWSER_PRIVATE_MARKERS
            .iter()
            .filter(|(k, _)| bundle_matches(b, k))
            .flat_map(|(_, markers)| markers.iter())
            .any(|m| contains_word(&title, &fold(m), |c| c.is_alphanumeric()))
    });
    by_rules || by_browser
}

fn mentions_denied_host(title: &str, rules: &PrivacyRules) -> bool {
    rules
        .denied_hosts
        .iter()
        .any(|d| title_mentions_host(title, d))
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
    let host = host.trim_end_matches('.').to_lowercase();
    idna::domain_to_ascii(&host).unwrap_or(host)
}

/// Site d'une adresse lue.
#[derive(Debug, PartialEq, Eq)]
enum Site {
    /// Pas de zone web.
    None,
    /// Page interne du navigateur permise (`about:blank`…).
    Internal,
    Host(String),
    /// Invérifiable.
    Unknown,
}

/// Site d'une adresse : son hôte ; pour `about:`, page interne permise
/// (liste exacte), hôte de l'adresse `url=` décodée, ou invérifiable.
fn classify_url(url: &str) -> Site {
    let url = url.trim();
    let about = url
        .get(..6)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("about:"));
    if !about {
        return url_host(url).map_or(Site::Unknown, |h| Site::Host(h.to_string()));
    }
    let rest = &url[6..];
    if ABOUT_ALLOWED.iter().any(|a| rest.eq_ignore_ascii_case(a)) {
        return Site::Internal;
    }
    let inner = rest
        .split_once('?')
        .map(|(_, query)| query.split('#').next().unwrap_or(""))
        .and_then(|query| query.split('&').find_map(|kv| kv.strip_prefix("url=")))
        .and_then(percent_decode);
    match inner.as_deref().and_then(url_host) {
        Some(h) => Site::Host(h.to_string()),
        None => Site::Unknown,
    }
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
fn contains_word(text: &str, needle: &str, is_word: impl Fn(char) -> bool) -> bool {
    !needle.is_empty()
        && text.match_indices(needle).any(|(i, _)| {
            let before = text[..i].chars().next_back();
            let after = text[i + needle.len()..].chars().next();
            !before.is_some_and(&is_word) && !after.is_some_and(&is_word)
        })
}

/// `bundle` vaut `denied`, ou le prolonge par un composant (`denied.…`),
/// sans casse.
fn bundle_matches(bundle: &str, denied: &str) -> bool {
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
        ALWAYS_PRIVATE_BROWSER_BUNDLES
            .iter()
            .any(|k| bundle_matches(b, k))
    })
}

fn is_browser(app: &AppInfo) -> bool {
    app.bundle_id.as_deref().is_some_and(is_browser_bundle)
}

/// Vrai si `bundle` est un navigateur reconnu (ou l'une de ses variantes).
fn is_browser_bundle(bundle: &str) -> bool {
    KNOWN_BROWSER_BUNDLES
        .iter()
        .any(|k| bundle_matches(bundle, k))
}

/// Texte en minuscules, sans accents (latins, formes composées ou
/// décomposées), blancs unifiés en espaces.
fn fold(text: &str) -> String {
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
