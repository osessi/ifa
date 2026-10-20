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
pub const KNOWN_BROWSER_BUNDLES: [&str; 14] = [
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
];

/// Source des fenêtres et de l'application active. Aucune méthode n'affiche
/// d'invite : sans autorisation, les informations manquent (titres inconnus,
/// URL absente) mais aucune demande n'est faite.
pub trait WindowSource: Send + Sync {
    /// Fenêtres à l'écran, de l'avant vers l'arrière.
    fn windows(&self) -> Result<Vec<WindowInfo>>;
    /// Application au premier plan, ou `None` si elle est inconnue.
    fn frontmost(&self) -> Result<Option<AppInfo>>;
    /// URL de la zone web de la fenêtre active (attribut d'accessibilité
    /// `AXURL`), si elle est lisible.
    fn focused_window_url(&self) -> Option<String>;
}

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
/// 2. hôte de `front_url` interdit (ou sous-domaine), ou titre de la fenêtre
///    active qui contient un hôte interdit → `Refuse(DeniedSite)` ;
/// 3. titre de la fenêtre active avec un marqueur privé, ou fenêtre active
///    d'un navigateur dont le titre est inconnu (ou absente) →
///    `Refuse(PrivateWindow)` ;
/// 4. sinon `Allow` : les fenêtres des processus interdits (quel que soit
///    leur niveau, même sans identifiant) et celles d'Ifa sont masquées.
///
/// La fenêtre active est la première fenêtre de niveau 0 de l'application
/// active.
pub fn privacy_verdict(
    windows: &[WindowInfo],
    frontmost: Option<&AppInfo>,
    front_url: Option<&str>,
    rules: &PrivacyRules,
    region: Rect,
) -> PrivacyVerdict {
    let mut denied_pids: Vec<i32> = Vec::new();
    for w in windows {
        if rules.app_access(&w.owner) == AppAccess::Denied && !denied_pids.contains(&w.owner.pid) {
            denied_pids.push(w.owner.pid);
        }
    }

    let Some(front) = frontmost else {
        return PrivacyVerdict::Refuse(PrivacyReason::DeniedApp);
    };
    if rules.app_access(front) == AppAccess::Denied || denied_pids.contains(&front.pid) {
        return PrivacyVerdict::Refuse(PrivacyReason::DeniedApp);
    }

    let front_window = windows
        .iter()
        .find(|w| w.owner.pid == front.pid && w.layer == 0);
    let title = front_window
        .and_then(|w| w.title.as_deref())
        .filter(|t| !t.trim().is_empty());

    let url_denied = front_url
        .and_then(url_host)
        .is_some_and(|host| rules.denied_hosts.iter().any(|d| host_matches(host, d)));
    let title_denied =
        title.is_some_and(|t| rules.denied_hosts.iter().any(|d| title_mentions_host(t, d)));
    if url_denied || title_denied {
        return PrivacyVerdict::Refuse(PrivacyReason::DeniedSite);
    }

    let private = match title {
        Some(t) => {
            let t = fold(t);
            rules
                .private_title_markers
                .iter()
                .map(|m| fold(m))
                .any(|m| !m.trim().is_empty() && t.contains(&m))
        }
        // Titre inconnu : privé jusqu'à preuve du contraire, pour un navigateur.
        None => is_browser(front),
    };
    if private {
        return PrivacyVerdict::Refuse(PrivacyReason::PrivateWindow);
    }

    let mut mask = Vec::new();
    let mut exclude_pids = Vec::new();
    for w in windows {
        let pid = w.owner.pid;
        if pid != rules.own_pid && !denied_pids.contains(&pid) {
            continue;
        }
        if let Some(r) = w.bounds.intersection(&region) {
            mask.push(r);
        }
        if !exclude_pids.contains(&pid) {
            exclude_pids.push(pid);
        }
    }
    if !exclude_pids.contains(&rules.own_pid) {
        exclude_pids.push(rules.own_pid);
    }
    PrivacyVerdict::Allow { mask, exclude_pids }
}

/// Vrai si `host` est `denied` ou l'un de ses sous-domaines. Les deux sont
/// comparés en minuscules (IDN compris, sous leur forme Unicode ou `xn--`
/// telle quelle : pas de conversion), sans port ni point final ; une règle
/// `*.exemple.org` ou `.exemple.org` vaut `exemple.org`. Vide : jamais.
pub fn host_matches(host: &str, denied: &str) -> bool {
    let host = normalize_host(host);
    let denied = normalize_host(denied);
    let denied = denied.trim_start_matches("*.").trim_start_matches('.');
    if host.is_empty() || denied.is_empty() {
        return false;
    }
    host == denied
        || host
            .strip_suffix(denied)
            .is_some_and(|prefix| prefix.ends_with('.'))
}

/// Hôte en minuscules, sans port, sans crochets IPv6, sans point final.
fn normalize_host(host: &str) -> String {
    let host = host.trim();
    let host = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else if host.matches(':').count() == 1 {
        host.split(':').next().unwrap_or("")
    } else {
        host
    };
    host.trim_end_matches('.').to_lowercase()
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
/// sous-domaines, comme mot entier (`notexample-bank.com` ne compte pas ;
/// `example-bank.com.pdf` compte : dans le doute, on protège).
fn title_mentions_host(title: &str, denied: &str) -> bool {
    let denied = fold(&normalize_host(denied));
    let denied = denied.trim_start_matches("*.").trim_start_matches('.');
    if denied.is_empty() {
        return false;
    }
    let title = fold(title);
    let is_host_char = |c: char| c.is_alphanumeric() || c == '-';
    title.match_indices(denied).any(|(i, _)| {
        let before = title[..i].chars().next_back();
        let after = title[i + denied.len()..].chars().next();
        !before.is_some_and(is_host_char) && !after.is_some_and(is_host_char)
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

fn is_browser(app: &AppInfo) -> bool {
    app.bundle_id
        .as_deref()
        .is_some_and(|b| KNOWN_BROWSER_BUNDLES.iter().any(|k| bundle_matches(b, k)))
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
