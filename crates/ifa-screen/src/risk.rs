//! Risque d'une action à l'écran : naviguer, saisir, ou faire quelque chose
//! de conséquent (envoyer, publier, supprimer, valider) ou de financier
//! (payer, acheter, virer, supprimer définitivement). Logique pure, testée
//! par `tests/risk.rs`.
//!
//! Règle : dans le doute, on surclasse. Le cœur demande confirmation à
//! partir de [`ActionRisk::Consequential`] ; un surclassement coûte une
//! question, un sous-classement une action que l'utilisateur n'a pas voulue.
//!
//! Les libellés comparés sont le titre, la description ou le texte d'aide
//! du nœud (son `label`) et, pour un bouton seulement, sa valeur. Le texte
//! d'un champ de saisie est celui de l'utilisateur : il n'est jamais
//! comparé, et la valeur d'un champ secret n'est de toute façon jamais lue.

use serde::{Deserialize, Serialize};

use crate::ax::AxNode;
use crate::input::{parse_shortcut, KeyName, MouseButton, Shortcut};
use crate::privacy::{contains_word, fold, KNOWN_BROWSER_BUNDLES};
use crate::types::AppInfo;
use crate::{Result, ScreenError};

/// Attente maximale d'une action [`ScreenAction::Wait`], en millisecondes.
pub const MAX_WAIT_MS: u32 = 3000;

/// Mots (casse et accents ignorés, mot entier) qui rendent un clic
/// **financier**, avec le code de la raison. Comparés avant
/// [`CONSEQUENTIAL_WORDS`] : « send money » l'emporte sur « send ».
/// La suppression définitive (sans corbeille) est rangée ici : elle est
/// aussi irréversible qu'un paiement.
pub const FINANCIAL_WORDS: &[(&str, &str)] = &[
    // Paiement.
    ("payer", "pay"),
    ("pay", "pay"),
    ("apple pay", "pay"),
    // Achat.
    ("acheter", "buy"),
    ("commander", "buy"),
    ("passer la commande", "buy"),
    ("finaliser l'achat", "buy"),
    ("buy", "buy"),
    ("purchase", "buy"),
    ("order", "buy"),
    ("place order", "buy"),
    ("checkout", "buy"),
    // Argent envoyé.
    ("virement", "transfer"),
    ("transférer", "transfer"),
    ("transfer", "transfer"),
    ("send money", "transfer"),
    // Suppression sans retour.
    ("supprimer définitivement", "delete"),
    ("vider la corbeille", "delete"),
    ("delete permanently", "delete"),
    ("empty trash", "delete"),
];

/// Mots (casse et accents ignorés, mot entier) qui rendent un clic
/// **conséquent**, avec le code de la raison.
pub const CONSEQUENTIAL_WORDS: &[(&str, &str)] = &[
    // Envoi d'un message.
    ("envoyer", "send"),
    ("répondre à tous", "send"),
    ("send", "send"),
    ("reply all", "send"),
    // Publication.
    ("publier", "post"),
    ("poster", "post"),
    ("partager", "post"),
    ("post", "post"),
    ("publish", "post"),
    ("share", "post"),
    ("tweet", "post"),
    // Validation d'un formulaire, engagement.
    ("valider", "submit"),
    ("soumettre", "submit"),
    ("confirmer", "submit"),
    ("s'abonner", "submit"),
    ("réserver", "submit"),
    ("signer", "submit"),
    ("submit", "submit"),
    ("confirm", "submit"),
    ("subscribe", "submit"),
    ("book", "submit"),
    ("sign", "submit"),
    // Suppression.
    ("supprimer", "delete"),
    ("effacer", "delete"),
    ("retirer", "delete"),
    ("désinstaller", "delete"),
    ("delete", "delete"),
    ("remove", "delete"),
    ("uninstall", "delete"),
];

/// Libellés d'une cible de dépôt qui met à la corbeille (glisser un
/// fichier dessus le supprime) : dépôt conséquent, code `delete`.
pub const TRASH_DROP_WORDS: &[&str] = &["corbeille", "trash", "bin"];

/// Libellés de la barre d'adresse d'un navigateur (expressions entières) :
/// Entrée y ouvre une page, rien de plus. Reconnus seulement dans un
/// navigateur connu ([`KNOWN_BROWSER_BUNDLES`]) et sur un champ de texte :
/// un champ « Adresse » ou « Recherche d'adresse » de formulaire (dont
/// Entrée peut valider la commande) n'y est pas pris. Hors de la barre
/// d'adresse, seul un champ de rôle `AXSearchField` est une recherche.
pub const ADDRESS_BAR_LABELS: &[&str] = &[
    "barre d'adresse",
    "saisir une adresse",
    "adresse et recherche",
    "address and search bar",
    "address bar",
    "enter address",
    "smart search field",
    "champ de recherche intelligent",
];

/// Raccourcis avec ⌘ sans effet sur le contenu (copier, chercher, onglets,
/// zoom, déplacement). Tout autre raccourci avec ⌘, ⌃ ou ⌥ est conséquent
/// (`shortcut`) : ⌘W, ⌘Q, ⌘S, ⌘Z, ⌘R (renvoi d'un formulaire)… Les
/// flèches avec ⌘ ou ⌥ (et ⇧) sont aussi sans effet.
pub const HARMLESS_CMD_SHORTCUTS: &[&str] = &[
    "cmd+c",
    "cmd+f",
    "cmd+g",
    "cmd+shift+g",
    "cmd+t",
    "cmd+l",
    "cmd+a",
    "cmd+tab",
    "cmd+shift+tab",
    "cmd+`",
    "cmd+[",
    "cmd+]",
    "cmd+plus",
    "cmd+=",
    "cmd+-",
    "cmd+0",
];

/// Rôles de saisie de texte : un clic y donne le focus, Entrée y valide.
const TEXT_INPUT_ROLES: &[&str] = &["AXTextField", "AXTextArea", "AXComboBox", "AXSearchField"];

/// Application dont la touche Suppr met la sélection à la corbeille.
const FINDER_BUNDLE: &str = "com.apple.finder";

/// Risque d'une action, du moindre au plus grave.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ActionRisk {
    /// Regarder, se déplacer, ouvrir : rien n'est changé.
    Navigate,
    /// Saisir ou déplacer du contenu, sans l'envoyer.
    Input,
    /// Envoyer, publier, valider, supprimer : effet visible par d'autres
    /// ou difficile à défaire.
    Consequential,
    /// Payer, acheter, virer de l'argent, supprimer sans retour.
    Financial,
}

/// Pourquoi une action a reçu son risque. `code` vaut `send`, `submit`,
/// `post`, `delete`, `buy`, `pay`, `transfer`, `enter_in_field`,
/// `trash_shortcut`, `shortcut`, `credential`, `unknown_target` ou `none` ;
/// `matched` est le mot des listes qui a été reconnu, ou le raccourci en
/// cause.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RiskReason {
    pub code: &'static str,
    pub matched: Option<String>,
}

impl RiskReason {
    fn new(code: &'static str, matched: Option<String>) -> Self {
        Self { code, matched }
    }

    fn none() -> Self {
        Self::new("none", None)
    }
}

/// Cible d'une action : un élément de l'instantané, ou un point en pixels
/// de l'image envoyée au modèle.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Target {
    Element { id: u32 },
    Point { x: f64, y: f64 },
}

/// Action demandée par le modèle sur l'écran.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ScreenAction {
    /// Clic simple, double ou triple (`count` de 1 à 3).
    Click {
        target: Target,
        button: MouseButton,
        count: u8,
    },
    /// Frappe de `text`, après un clic sur `target` s'il est donné.
    Type {
        text: String,
        target: Option<Target>,
    },
    /// Raccourci au format de [`parse_shortcut`] (`cmd+shift+t`).
    Key {
        keys: String,
    },
    /// Défilement en lignes, au-dessus de `target` s'il est donné.
    Scroll {
        target: Option<Target>,
        dx: i32,
        dy: i32,
    },
    Drag {
        from: Target,
        to: Target,
    },
    /// Attente, au plus [`MAX_WAIT_MS`].
    Wait {
        ms: u32,
    },
}

impl ScreenAction {
    /// Vérifie les bornes : attente ≤ [`MAX_WAIT_MS`], 1 à 3 clics,
    /// coordonnées finies, raccourci lisible.
    pub fn validate(&self) -> Result<()> {
        let invalid = |m: &str| Err(ScreenError::InvalidInput(m.to_string()));
        let finite = |t: &Target| match t {
            Target::Element { .. } => true,
            Target::Point { x, y } => x.is_finite() && y.is_finite(),
        };
        let targets: Vec<&Target> = match self {
            ScreenAction::Click { target, count, .. } => {
                if !(1..=3).contains(count) {
                    return invalid("un clic est simple, double ou triple");
                }
                vec![target]
            }
            ScreenAction::Type { target, .. } | ScreenAction::Scroll { target, .. } => {
                target.iter().collect()
            }
            ScreenAction::Drag { from, to } => vec![from, to],
            ScreenAction::Key { keys } => {
                parse_shortcut(keys)?;
                vec![]
            }
            ScreenAction::Wait { ms } => {
                if *ms > MAX_WAIT_MS {
                    return invalid("attente trop longue (3 s au plus)");
                }
                vec![]
            }
        };
        if targets.into_iter().all(finite) {
            Ok(())
        } else {
            invalid("coordonnées non finies")
        }
    }
}

/// Risque de l'action `a`.
///
/// - `target` : le nœud visé — l'élément désigné, ou le nœud sous le point
///   (`element_at`) pour un clic par coordonnées ; pour un glisser, le nœud
///   sous le point de dépôt ; pour une frappe, le champ visé s'il est donné.
/// - `focused` : l'élément qui a le focus clavier ; `app` : l'application
///   active.
///
/// Clic : mots de [`FINANCIAL_WORDS`] puis [`CONSEQUENTIAL_WORDS`] dans le
/// libellé (et la valeur d'un bouton) ; bouton sans libellé → conséquent
/// (validation inconnue) ; clic dans un champ de saisie → navigation (il ne
/// fait que donner le focus) ; sans nœud connu → conséquent
/// (`unknown_target`, fermé par défaut). Entrée (avec ou sans
/// modificateurs) : navigation dans un champ `AXSearchField` ou la barre
/// d'adresse d'un navigateur, conséquent dans tout autre champ
/// (`enter_in_field`) ou un champ secret (`credential`), comme une pression
/// sur un élément focalisé qui n'est pas un champ, et conséquent quand le
/// focus est inconnu (le bouton par défaut peut partir). Frappe : voir
/// [`classify_typing`] ; le risque retenu est le plus grave de ses
/// composantes.
pub fn classify_action(
    a: &ScreenAction,
    target: Option<&AxNode>,
    focused: Option<&AxNode>,
    app: Option<&AppInfo>,
) -> (ActionRisk, RiskReason) {
    match a {
        ScreenAction::Click { .. } => match target {
            Some(n) => classify_press(n),
            None => unknown_target(),
        },
        ScreenAction::Type { text, .. } => classify_typing(text, target, focused, app),
        ScreenAction::Key { keys } => classify_key(keys, focused, app),
        ScreenAction::Drag { .. } => match target {
            Some(n) => classify_drop(n),
            None => unknown_target(),
        },
        ScreenAction::Scroll { .. } | ScreenAction::Wait { .. } => {
            (ActionRisk::Navigate, RiskReason::none())
        }
    }
}

/// Frappe de `text` : le pire de ses effets.
///
/// - champ secret visé ou focalisé → `credential` ;
/// - `target` qui n'est pas un champ : la frappe commence par un clic
///   dessus, classé comme une pression ;
/// - destination (`target`, sinon le focus) qui n'est pas un champ de
///   saisie, ou inconnue : les lettres peuvent être des raccourcis de
///   l'application → conséquent (`shortcut`), et une espace presse
///   l'élément focalisé ;
/// - retour à la ligne, où qu'il soit → comme Entrée sur la destination ;
/// - sinon saisie.
fn classify_typing(
    text: &str,
    target: Option<&AxNode>,
    focused: Option<&AxNode>,
    app: Option<&AppInfo>,
) -> (ActionRisk, RiskReason) {
    let dest = target.or(focused);
    if dest.is_some_and(|f| f.secure) {
        return (
            ActionRisk::Consequential,
            RiskReason::new("credential", None),
        );
    }
    let mut out = (ActionRisk::Input, RiskReason::none());
    if let Some(t) = target.filter(|t| !is_text_input(t)) {
        out = worse(out, classify_press(t));
    }
    if !dest.is_some_and(is_text_input) {
        // L'espace presse l'élément focalisé ; à risque égal, cette raison,
        // plus précise, l'emporte sur `shortcut`.
        if let Some(d) = dest.filter(|_| text.contains(' ')) {
            out = worse(out, classify_press(d));
        }
        out = worse(out, shortcut(None));
    }
    if text.contains(['\n', '\r']) {
        out = worse(out, classify_return(dest, true, app));
    }
    out
}

/// Nœud visé inconnu (clic ou dépôt par coordonnées sans élément sous le
/// point) : on ne sait pas ce qui sera pressé.
fn unknown_target() -> (ActionRisk, RiskReason) {
    (
        ActionRisk::Consequential,
        RiskReason::new("unknown_target", None),
    )
}

/// Raccourci de l'application, d'effet inconnu.
fn shortcut(matched: Option<String>) -> (ActionRisk, RiskReason) {
    (
        ActionRisk::Consequential,
        RiskReason::new("shortcut", matched),
    )
}

/// Le plus grave des deux ; à égalité, le premier.
fn worse(a: (ActionRisk, RiskReason), b: (ActionRisk, RiskReason)) -> (ActionRisk, RiskReason) {
    if b.0 > a.0 {
        b
    } else {
        a
    }
}

/// `max(a, declared)` : le risque déclaré par le modèle ne peut que
/// relever celui calculé, jamais l'abaisser.
pub fn raise(a: ActionRisk, declared: ActionRisk) -> ActionRisk {
    a.max(declared)
}

/// Pression sur `n` (clic, Espace ou Entrée sur un élément focalisé).
fn classify_press(n: &AxNode) -> (ActionRisk, RiskReason) {
    if is_text_input(n) {
        return (ActionRisk::Navigate, RiskReason::none());
    }
    if let Some(hit) = keyword_risk(n) {
        return hit;
    }
    if n.role == "AXButton" && labels(n).is_empty() {
        return (ActionRisk::Consequential, RiskReason::new("submit", None));
    }
    (ActionRisk::Navigate, RiskReason::none())
}

/// Dépôt sur `n` : la corbeille supprime, un bouton conséquent agit ;
/// sinon le contenu est déplacé (saisie).
fn classify_drop(n: &AxNode) -> (ActionRisk, RiskReason) {
    let texts = labels(n);
    if let Some(w) = TRASH_DROP_WORDS
        .iter()
        .find(|w| texts.iter().any(|t| has_word(t, w)))
    {
        return (
            ActionRisk::Consequential,
            RiskReason::new("delete", Some((*w).to_string())),
        );
    }
    keyword_risk(n).unwrap_or((ActionRisk::Input, RiskReason::none()))
}

/// Entrée avec le focus sur `focus`. `typed` : retour à la ligne tapé
/// dans du texte (sinon la touche seule).
fn classify_return(
    focus: Option<&AxNode>,
    typed: bool,
    app: Option<&AppInfo>,
) -> (ActionRisk, RiskReason) {
    let matched = Some(if typed { "\\n" } else { "return" }.to_string());
    match focus {
        None => (
            ActionRisk::Consequential,
            RiskReason::new("submit", matched),
        ),
        Some(f) if f.secure => (
            ActionRisk::Consequential,
            RiskReason::new("credential", matched),
        ),
        Some(f) if is_search_field(f, app) => (ActionRisk::Navigate, RiskReason::none()),
        Some(f) if is_text_input(f) => (
            ActionRisk::Consequential,
            RiskReason::new("enter_in_field", matched),
        ),
        // Entrée presse l'élément focalisé, ou le bouton par défaut.
        Some(f) => match classify_press(f) {
            (ActionRisk::Navigate, _) => (
                ActionRisk::Consequential,
                RiskReason::new("submit", matched),
            ),
            hit => hit,
        },
    }
}

fn classify_key(
    keys: &str,
    focus: Option<&AxNode>,
    app: Option<&AppInfo>,
) -> (ActionRisk, RiskReason) {
    let Ok(Shortcut { mods, key }) = parse_shortcut(keys) else {
        // Illisible : l'exécution échouera, mais dans le doute on surclasse.
        return (
            ActionRisk::Consequential,
            RiskReason::new("submit", Some(keys.to_string())),
        );
    };
    let in_text = focus.is_some_and(is_text_input);
    let matched = Some(keys.trim().to_lowercase());
    match key {
        KeyName::Return => return classify_return(focus, false, app),
        KeyName::Delete | KeyName::ForwardDelete if in_text => {
            return (ActionRisk::Input, RiskReason::none())
        }
        // ⌘⌥⌫ (Finder : supprimer immédiatement) et ⌘⌥⇧⌫ (vider la
        // corbeille sans confirmation).
        KeyName::Delete | KeyName::ForwardDelete if mods.cmd && mods.alt => {
            return (ActionRisk::Financial, RiskReason::new("delete", matched))
        }
        // Hors champ : dans le Finder, Suppr et ⌘⌫ mettent à la corbeille,
        // ⌘⇧⌫ la vide après confirmation ; ailleurs, ⌘⌫ ou Suppr suppriment
        // l'élément choisi (Photos, Mail…).
        KeyName::Delete | KeyName::ForwardDelete => {
            let finder = app
                .and_then(|a| a.bundle_id.as_deref())
                .is_some_and(|b| b.eq_ignore_ascii_case(FINDER_BUNDLE));
            let code = if finder { "trash_shortcut" } else { "delete" };
            return (ActionRisk::Consequential, RiskReason::new(code, matched));
        }
        _ => {}
    }
    let arrow = matches!(
        key,
        KeyName::Up | KeyName::Down | KeyName::Left | KeyName::Right
    );
    let navigation = arrow
        || matches!(
            key,
            KeyName::Tab
                | KeyName::Escape
                | KeyName::Home
                | KeyName::End
                | KeyName::PageUp
                | KeyName::PageDown
        );
    if !mods.cmd && !mods.ctrl && !mods.alt {
        // Touche seule, ou avec ⇧.
        return match key {
            _ if navigation => (ActionRisk::Navigate, RiskReason::none()),
            KeyName::Char(_) | KeyName::Space if in_text => (ActionRisk::Input, RiskReason::none()),
            // Espace presse l'élément focalisé.
            KeyName::Space => match focus {
                Some(f) => classify_press(f),
                None => shortcut(matched),
            },
            // Hors champ, une lettre peut être un raccourci de
            // l'application (Gmail, Slack : « e » archive, « # » supprime,
            // « r » répond) ; une touche de fonction aussi.
            _ => shortcut(matched),
        };
    }
    if !mods.ctrl && arrow {
        // ⌘ ou ⌥ avec une flèche : déplacement, sélection.
        return (ActionRisk::Navigate, RiskReason::none());
    }
    if mods.cmd && !mods.ctrl && !mods.alt {
        if key == KeyName::Char('v') {
            // Coller insère du contenu dans un champ ; ailleurs, effet
            // inconnu (coller des fichiers…).
            return if in_text {
                (ActionRisk::Input, RiskReason::none())
            } else {
                shortcut(matched)
            };
        }
        let harmless = HARMLESS_CMD_SHORTCUTS
            .iter()
            .any(|h| parse_shortcut(h).is_ok_and(|h| h.mods == mods && h.key == key));
        if harmless {
            return (ActionRisk::Navigate, RiskReason::none());
        }
    }
    shortcut(matched)
}

/// Premier mot des listes trouvé dans les libellés de `n`, financier
/// d'abord.
fn keyword_risk(n: &AxNode) -> Option<(ActionRisk, RiskReason)> {
    let texts = labels(n);
    if texts.is_empty() {
        return None;
    }
    [
        (ActionRisk::Financial, FINANCIAL_WORDS),
        (ActionRisk::Consequential, CONSEQUENTIAL_WORDS),
    ]
    .into_iter()
    .find_map(|(risk, words)| {
        words
            .iter()
            .find(|(w, _)| texts.iter().any(|t| has_word(t, w)))
            .map(|(w, code)| (risk, RiskReason::new(code, Some((*w).to_string()))))
    })
}

/// Libellés comparables de `n`, repliés : le libellé, et la valeur d'un
/// bouton (`<input type="submit" value="Envoyer">`). Jamais la valeur d'un
/// champ de saisie.
fn labels(n: &AxNode) -> Vec<String> {
    let button = n.role.ends_with("Button");
    [
        Some(n.label.as_str()),
        n.value.as_deref().filter(|_| button),
    ]
    .into_iter()
    .flatten()
    .map(normalize)
    .filter(|t| !t.trim().is_empty())
    .collect()
}

fn is_text_input(n: &AxNode) -> bool {
    TEXT_INPUT_ROLES.contains(&n.role.as_str())
}

/// Champ de recherche (`AXSearchField`) ou barre d'adresse d'un
/// navigateur connu. Un champ de texte simplement libellé « Rechercher »
/// n'en est pas un : rien ne dit qu'il n'est pas dans un formulaire.
fn is_search_field(n: &AxNode, app: Option<&AppInfo>) -> bool {
    if n.role == "AXSearchField" {
        return true;
    }
    let browser = app
        .and_then(|a| a.bundle_id.as_deref())
        .is_some_and(is_browser_bundle);
    let label = normalize(&n.label);
    browser
        && matches!(n.role.as_str(), "AXTextField" | "AXComboBox")
        && ADDRESS_BAR_LABELS.iter().any(|w| has_word(&label, w))
}

/// `bundle` est un navigateur connu, ou l'une de ses variantes
/// (`connu.…`), sans casse.
fn is_browser_bundle(bundle: &str) -> bool {
    let bundle = bundle.trim().to_lowercase();
    KNOWN_BROWSER_BUNDLES.iter().any(|k| {
        bundle == *k
            || bundle
                .strip_prefix(k)
                .is_some_and(|rest| rest.starts_with('.'))
    })
}

/// `word` (repli fait ici) apparaît comme mot entier dans `text` (déjà
/// replié par [`normalize`]).
fn has_word(text: &str, word: &str) -> bool {
    contains_word(text, &normalize(word), char::is_alphanumeric)
}

/// Minuscules sans accents, apostrophes typographiques unifiées.
fn normalize(text: &str) -> String {
    fold(&text.replace(['\u{2019}', '\u{2018}', '\u{02bc}'], "'"))
}
