//! Arbre d'accessibilité de la fenêtre active, tel que le modèle le voit.
//! Logique pure, testée par `tests/ax.rs` avec `fakes::FakeAx`.
//!
//! Règle : la valeur d'un champ secret (mot de passe, code) n'est **jamais
//! demandée** au système. L'arbre est lu en deux temps : d'abord sans valeur
//! (rôle, sous-rôle, libellés…), puis, seulement pour un élément visible qui
//! n'est pas secret, avec sa valeur. Un élément illisible est écarté.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::types::{Point, Rect, WindowInfo};
use crate::Result;

/// Taille maximale de l'arbre sérialisé en JSON envoyé au cerveau (un
/// message JSON-RPC fait au plus 1 Mo).
pub const AX_MAX_JSON_BYTES: usize = 150_000;
/// Longueur maximale d'un libellé, en caractères.
pub const AX_LABEL_MAX_CHARS: usize = 120;
/// Longueur maximale d'une valeur, en caractères.
pub const AX_VALUE_MAX_CHARS: usize = 200;
/// Longueur maximale du titre de fenêtre et de l'adresse, en caractères.
pub const AX_TEXT_MAX_CHARS: usize = 2_000;

/// Poignée opaque vers un élément d'accessibilité, valable tant que la
/// source qui l'a rendue la garde ([`AxSource::release_except`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AxRef(pub u64);

/// Attributs bruts d'un élément. `value` vaut toujours `None` quand la
/// valeur n'a pas été demandée.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AxAttrs {
    pub role: String,
    pub subrole: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub placeholder: Option<String>,
    pub value: Option<String>,
    /// Cadre en points globaux Core Graphics.
    pub frame: Option<Rect>,
    pub enabled: bool,
    pub focused: bool,
    pub actions: Vec<String>,
    /// Adresse d'une zone web (`AXWebArea`), `None` pour les autres.
    pub url: Option<String>,
    /// Texte de l'élément qui sert de libellé (`AXTitleUIElement`), par
    /// exemple « Mot de passe » à côté d'un champ.
    pub labelled_by: Option<String>,
    /// Un attribut qui décide du secret (rôle, sous-rôle, libellés) n'a pas
    /// pu être lu : l'élément est traité comme secret ([`is_secure`]).
    pub uncertain: bool,
}

/// Accès bas niveau à l'accessibilité du système (faux en test). Aucune
/// méthode n'affiche d'invite ; sans Accessibilité accordée, elles
/// échouent par `PermissionMissing`.
pub trait AxSource: Send + Sync {
    /// Fenêtre active de l'application `pid`.
    fn focused_window(&self, pid: i32) -> Result<Option<AxRef>>;
    fn children(&self, e: AxRef) -> Result<Vec<AxRef>>;
    /// Attributs de `e`. La valeur n'est lue que si `want_value` ; une
    /// implémentation ne la lit jamais pour un élément secret
    /// ([`is_secure`]), même si elle est demandée.
    fn attrs(&self, e: AxRef, want_value: bool) -> Result<AxAttrs>;
    /// Élément sous le point `p` (points globaux), toutes applications.
    /// Poignée valable jusqu'au prochain [`build_snapshot`].
    fn element_at(&self, p: Point) -> Result<Option<AxRef>>;
    /// Élément qui a le focus clavier, toutes applications. Poignée
    /// valable jusqu'au prochain [`build_snapshot`].
    fn focused_element(&self) -> Result<Option<AxRef>>;
    /// Processus propriétaire de `e` (`AXUIElementGetPid`) : `None` s'il
    /// est inconnu.
    fn pid_of(&self, e: AxRef) -> Result<Option<i32>>;
    fn press(&self, e: AxRef) -> Result<()>;
    fn set_focus(&self, e: AxRef) -> Result<()>;
    /// Parent of `e` (`AXParent`); `None` when unknown (callers fail closed).
    fn parent(&self, _e: AxRef) -> Result<Option<AxRef>> {
        Ok(None)
    }
    /// Oublie toutes les poignées sauf `keep` (appelé à la fin de chaque
    /// [`build_snapshot`] : seul le dernier instantané reste valide). Une
    /// poignée oubliée, y compris celle rendue par `element_at` ou
    /// `focused_element` avant l'instantané, échoue ensuite par
    /// `StaleSnapshot` : il faut la redemander.
    fn release_except(&self, _keep: &[AxRef]) {}
}

/// Rôles de saisie de texte.
pub(crate) const TEXT_INPUT_ROLES: [&str; 4] =
    ["AXTextField", "AXTextArea", "AXComboBox", "AXSearchField"];

/// Mots qui désignent un secret dans le libellé d'un champ de texte, sous
/// leur forme normalisée ([`normalize_label`] : sans casse ni accents,
/// ponctuation et tirets remplacés par des espaces), en mots entiers.
const SECRET_LABEL_WORDS: [&str; 32] = [
    "password",
    "passwort",
    "kennwort",
    "senha",
    "wachtwoord",
    "contrasena",
    "mot de passe",
    "mdp",
    "pwd",
    "passcode",
    "passphrase",
    "pin",
    "totp",
    "otp",
    "2fa",
    "one time",
    "verification code",
    "code de verification",
    "code de confirmation",
    "security code",
    "code de securite",
    "code d acces",
    "access code",
    "code a usage unique",
    "recovery code",
    "code de recuperation",
    "backup code",
    "code de secours",
    "cvv",
    "cvc",
    "cryptogramme",
    "secret",
];

/// Champ secret, dans le doute :
/// - rôle ou sous-rôle `AXSecureTextField` (champs de mot de passe natifs,
///   et `<input type="password">` dans Safari, Chrome…) ;
/// - champ de texte dont un libellé (titre, description, texte d'aide,
///   élément libellé `AXTitleUIElement`) désigne un secret (mot de passe
///   affiché en clair, code reçu par SMS…) ;
/// - élément dont le rôle ou un libellé n'a pas pu être lu (`uncertain`).
pub fn is_secure(a: &AxAttrs) -> bool {
    const SECURE: &str = "AXSecureTextField";
    if a.uncertain || a.role == SECURE || a.subrole.as_deref() == Some(SECURE) {
        return true;
    }
    let text_input = TEXT_INPUT_ROLES.contains(&a.role.as_str())
        || a.subrole.as_deref() == Some("AXSearchField");
    text_input
        && [&a.title, &a.description, &a.placeholder, &a.labelled_by]
            .into_iter()
            .flatten()
            .any(|label| names_secret(label))
}

/// Whether the text of a labelling element (`AXTitleUIElement`) may be read
/// from its value: only for static text. A text input, a secure field or any
/// other role gives its title only — never what the user typed.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))] // used by the macOS bindings only
pub(crate) fn label_uses_value(role: &str, subrole: Option<&str>) -> bool {
    role == "AXStaticText" && subrole != Some("AXSecureTextField")
}

/// Libellé sans casse ni accents, chaque suite de caractères non
/// alphanumériques (tirets, apostrophes, ponctuation) remplacée par une
/// espace.
pub(crate) fn normalize_label(label: &str) -> String {
    crate::privacy::fold(label)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn names_secret(label: &str) -> bool {
    let label = normalize_label(label);
    SECRET_LABEL_WORDS
        .iter()
        .any(|w| crate::privacy::contains_word(&label, w, char::is_alphanumeric))
}

/// Élément de l'arbre envoyé au modèle.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AxNode {
    /// Numéro dans l'instantané (celui que le modèle désigne).
    pub id: u32,
    pub role: String,
    /// Titre, sinon description, sinon texte d'aide ; au plus
    /// [`AX_LABEL_MAX_CHARS`] caractères.
    pub label: String,
    /// Au plus [`AX_VALUE_MAX_CHARS`] caractères ; toujours `None` pour un
    /// champ secret.
    pub value: Option<String>,
    pub secure: bool,
    /// Partie visible du cadre (dans la fenêtre), en points globaux.
    pub frame: Rect,
    pub enabled: bool,
    pub focused: bool,
    /// L'élément accepte `AXPress`.
    pub pressable: bool,
    pub depth: u8,
    /// L'élément est dans une page web (`AXWebArea` ou l'un de ses
    /// descendants), et non dans l'interface du navigateur.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub in_web_area: bool,
    /// Libellés des ancêtres pressables (bouton qui contient une icône ou
    /// un texte), du plus proche au plus lointain : seulement ceux qui
    /// contiennent une lettre ou un chiffre, au plus
    /// [`AX_ANCESTOR_LABELS_MAX`], chacun au plus [`AX_LABEL_MAX_CHARS`]
    /// caractères.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ancestor_labels: Vec<String>,
    /// Plus d'ancêtres pressables au libellé utile que
    /// [`AX_ANCESTOR_LABELS_MAX`] : les plus lointains manquent, et l'un
    /// d'eux pouvait rendre l'action conséquente (classée telle, fermé par
    /// défaut).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ancestors_truncated: bool,
    /// Titre, description et libellé associé quand ils diffèrent de
    /// `label` (au plus [`AX_ALT_LABELS_MAX`], chacun au plus
    /// [`AX_LABEL_MAX_CHARS`] caractères).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alt_labels: Vec<String>,
    /// Address of the nearest `AXWebArea` around the node, for the core only (never
    /// serialised to the brain). `None` outside a web area, or when that area's address is
    /// unreadable (the subtree is then bound to no site).
    #[serde(skip)]
    pub web_area_url: Option<String>,
    /// Text field of a window where a secret or code was typed: its value is withheld and
    /// its frame blacked out in the image (not necessarily a password field).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub masked: bool,
}

/// Nombre maximal de libellés secondaires d'un nœud ([`AxNode::alt_labels`]).
pub const AX_ALT_LABELS_MAX: usize = 3;
/// Nombre maximal de libellés d'ancêtres d'un nœud
/// ([`AxNode::ancestor_labels`]).
pub const AX_ANCESTOR_LABELS_MAX: usize = 3;

/// Libellés des ancêtres pressables transmis aux enfants, et s'il en
/// manque (au-delà de [`AX_ANCESTOR_LABELS_MAX`]).
type Ancestors = (Vec<String>, bool);

/// Arbre de la fenêtre active.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AxSnapshot {
    pub nodes: Vec<AxNode>,
    /// Arbre incomplet : budget atteint, élément illisible ou taille JSON.
    pub truncated: bool,
    pub window_title: Option<String>,
    /// Adresse de la première zone web rencontrée.
    pub url: Option<String>,
    /// Empreinte des rôles, libellés et valeurs, pour savoir si l'arbre a
    /// changé.
    pub signature: u64,
}

/// Numéro d'un nœud → poignée, gardé par la session avec l'instantané.
pub type AxIndex = HashMap<u32, AxRef>;

/// Limites d'une lecture de l'arbre.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AxBudget {
    /// Nœuds gardés au plus.
    pub max_nodes: usize,
    /// Profondeur maximale (la fenêtre est à 0).
    pub max_depth: u8,
    /// Durée maximale, en millisecondes.
    pub max_ms: u64,
}

impl AxBudget {
    pub const DEFAULT: AxBudget = AxBudget {
        max_nodes: 300,
        max_depth: 30,
        max_ms: 600,
    };
}

impl Default for AxBudget {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Rôles dont la valeur est utile au modèle (texte, état, réglage).
const VALUE_ROLES: [&str; 13] = [
    "AXTextField",
    "AXTextArea",
    "AXComboBox",
    "AXSearchField",
    "AXStaticText",
    "AXCheckBox",
    "AXRadioButton",
    "AXSlider",
    "AXPopUpButton",
    "AXProgressIndicator",
    "AXLevelIndicator",
    "AXValueIndicator",
    "AXIncrementor",
];

/// Rôles de champ : gardés même sans libellé ni valeur.
const FIELD_ROLES: [&str; 9] = [
    "AXTextField",
    "AXTextArea",
    "AXComboBox",
    "AXSearchField",
    "AXSecureTextField",
    "AXCheckBox",
    "AXRadioButton",
    "AXPopUpButton",
    "AXSlider",
];

/// Actions présentes sur presque tout élément : elles ne rendent pas un
/// élément intéressant à elles seules.
const PASSIVE_ACTIONS: [&str; 4] = [
    "AXShowMenu",
    "AXScrollToVisible",
    "AXShowDefaultUI",
    "AXShowAlternateUI",
];

/// [`build_snapshot_with_clock`] avec l'horloge du système.
pub fn build_snapshot(
    src: &dyn AxSource,
    pid: i32,
    window_bounds: Rect,
    budget: AxBudget,
) -> Result<(AxSnapshot, AxIndex)> {
    build_snapshot_with_clock(src, pid, window_bounds, budget, &Instant::now)
}

/// Arbre de la fenêtre active de `pid`, en largeur. Garde les nœuds
/// visibles (cadre ∩ `window_bounds` non vide) qui ont un libellé, une
/// valeur, une action ou qui sont des champs. Ne descend pas sous un
/// élément entièrement hors de la fenêtre. La valeur d'un élément secret
/// n'est jamais demandée, et ses enfants ne sont jamais parcourus. Budget
/// (nœuds, profondeur, temps mesuré par `clock` avant chaque appel) ou
/// taille JSON dépassés, ou élément illisible : arbre tronqué
/// (`truncated`). Sans fenêtre active : arbre vide. Seules les poignées de
/// l'index restent gardées par `src`.
///
/// Échéance : vérifiée avant chaque appel à `src`, jamais pendant. La
/// durée totale peut donc dépasser `max_ms` d'au plus un appel ; chaque
/// source borne ses appels (`MacAx` : 0,25 s par élément), soit au plus
/// `max_ms` + 250 ms sur macOS.
pub fn build_snapshot_with_clock(
    src: &dyn AxSource,
    pid: i32,
    window_bounds: Rect,
    budget: AxBudget,
    clock: &dyn Fn() -> Instant,
) -> Result<(AxSnapshot, AxIndex)> {
    let start = clock();
    let limit = Duration::from_millis(budget.max_ms);
    let out_of_time = || clock().saturating_duration_since(start) >= limit;

    let mut nodes: Vec<AxNode> = Vec::new();
    let mut refs: Vec<AxRef> = Vec::new();
    let mut truncated = false;
    let mut window_title = None;
    let mut url = None;

    let root = src.focused_window(pid)?;
    // Élément, profondeur, dans une page web, libellés des ancêtres
    // pressables (du plus proche au plus lointain) et s'il en manque.
    // Last element: address of the nearest web area (`None`: none, or unreadable).
    type Item = (AxRef, u8, bool, Rc<Ancestors>, Option<Rc<str>>);
    let mut queue: VecDeque<Item> = root
        .map(|r| (r, 0, false, Rc::new((Vec::new(), false)), None))
        .into_iter()
        .collect();
    while let Some((e, depth, parent_in_web, ancestor_labels, parent_web)) = queue.pop_front() {
        if nodes.len() >= budget.max_nodes || out_of_time() {
            truncated = true;
            break;
        }
        // Premier temps : jamais de valeur.
        let Ok(attrs) = src.attrs(e, false) else {
            truncated = true;
            continue;
        };
        if depth == 0 {
            window_title = attrs
                .title
                .as_deref()
                .and_then(|t| clean(t, AX_TEXT_MAX_CHARS));
        }
        if url.is_none() && attrs.role == "AXWebArea" {
            url = attrs
                .url
                .as_deref()
                .and_then(|u| clean(u, AX_TEXT_MAX_CHARS));
        }
        let in_web_area = parent_in_web || attrs.role == "AXWebArea";
        let web = if attrs.role == "AXWebArea" {
            attrs.url.as_deref().map(Rc::from)
        } else {
            parent_web
        };
        let label = label_of(&attrs);
        let pressable = attrs.actions.iter().any(|a| a == "AXPress");
        let visible = attrs.frame.and_then(|f| f.intersection(&window_bounds));
        let outside = attrs.frame.is_some_and(|f| f.w > 0.0 && f.h > 0.0) && visible.is_none();
        // Attribut illisible : peut-être un secret, et l'arbre est incomplet.
        truncated |= attrs.uncertain;
        let mut secure = is_secure(&attrs);
        let mut value = None;
        if visible.is_some() && !secure && VALUE_ROLES.contains(&attrs.role.as_str()) {
            if out_of_time() {
                truncated = true;
            } else {
                // Second temps : la valeur, sauf si l'élément est devenu
                // secret entre-temps.
                match src.attrs(e, true) {
                    Ok(full) if is_secure(&full) => {
                        secure = true;
                        truncated |= full.uncertain;
                    }
                    Ok(full) => {
                        value = full
                            .value
                            .as_deref()
                            .and_then(|v| clip(v, AX_VALUE_MAX_CHARS))
                    }
                    Err(_) => truncated = true,
                }
            }
        }
        // Jamais sous un élément secret : ses enfants (texte affiché en
        // clair, points…) ne sont pas lus.
        if !outside && !secure {
            if out_of_time() {
                truncated = true;
                break;
            }
            match src.children(e) {
                Ok(children) if depth < budget.max_depth => {
                    // Seul un libellé qui a du sens est transmis ; sinon
                    // ceux des ancêtres plus lointains restent.
                    let inherited = if pressable && label.chars().any(char::is_alphanumeric) {
                        let (labels, dropped) = ancestor_labels.as_ref();
                        let mut v = Vec::with_capacity(AX_ANCESTOR_LABELS_MAX);
                        v.push(label.clone());
                        v.extend(labels.iter().take(AX_ANCESTOR_LABELS_MAX - 1).cloned());
                        let dropped = *dropped || labels.len() >= AX_ANCESTOR_LABELS_MAX;
                        Rc::new((v, dropped))
                    } else {
                        Rc::clone(&ancestor_labels)
                    };
                    queue.extend(
                        children
                            .into_iter()
                            .map(|c| (c, depth + 1, in_web_area, inherited.clone(), web.clone())),
                    );
                }
                Ok(children) => truncated |= !children.is_empty(),
                Err(_) => truncated = true,
            }
        }
        let Some(frame) = visible else {
            continue;
        };
        let acts = attrs
            .actions
            .iter()
            .any(|a| !PASSIVE_ACTIONS.contains(&a.as_str()));
        let field = FIELD_ROLES.contains(&attrs.role.as_str()) || secure;
        if label.is_empty() && value.is_none() && !acts && !field {
            continue;
        }
        nodes.push(AxNode {
            id: u32::try_from(nodes.len()).unwrap_or(u32::MAX),
            role: clip(&attrs.role, AX_LABEL_MAX_CHARS).unwrap_or_default(),
            value,
            secure,
            frame,
            enabled: attrs.enabled,
            focused: attrs.focused,
            pressable,
            depth,
            in_web_area,
            ancestor_labels: ancestor_labels.0.clone(),
            ancestors_truncated: ancestor_labels.1,
            alt_labels: alt_labels_of(&attrs, &label),
            label,
            web_area_url: web.as_deref().map(String::from),
            masked: false,
        });
        refs.push(e);
    }

    let mut snapshot = AxSnapshot {
        nodes,
        truncated,
        window_title,
        url,
        signature: 0,
    };
    fit_json(&mut snapshot);
    refs.truncate(snapshot.nodes.len());
    snapshot.signature = signature(&snapshot.nodes);
    src.release_except(&refs);
    let index = refs
        .into_iter()
        .enumerate()
        .map(|(i, r)| (u32::try_from(i).unwrap_or(u32::MAX), r))
        .collect();
    Ok((snapshot, index))
}

/// Titre, sinon description, sinon texte d'aide.
fn label_of(a: &AxAttrs) -> String {
    [&a.title, &a.description, &a.placeholder, &a.labelled_by]
        .into_iter()
        .flatten()
        .find_map(|t| clean(t, AX_LABEL_MAX_CHARS))
        .unwrap_or_default()
}

/// Titre, description et libellé associé, nettoyés, distincts entre eux et
/// de `label`.
fn alt_labels_of(a: &AxAttrs, label: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in [&a.title, &a.description, &a.labelled_by]
        .into_iter()
        .flatten()
        .filter_map(|t| clean(t, AX_LABEL_MAX_CHARS))
    {
        if t != label && !out.contains(&t) && out.len() < AX_ALT_LABELS_MAX {
            out.push(t);
        }
    }
    out
}

/// Texte sur une ligne (blancs regroupés), coupé à `max` caractères ;
/// `None` s'il est vide.
fn clean(text: &str, max: usize) -> Option<String> {
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    clip(&one_line, max)
}

/// `text` coupé à `max` caractères (« … » compris), sans couper un
/// caractère ; `None` s'il est vide.
fn clip(text: &str, max: usize) -> Option<String> {
    if text.is_empty() || max == 0 {
        return None;
    }
    if text.chars().count() <= max {
        return Some(text.to_string());
    }
    let mut out: String = text.chars().take(max - 1).collect();
    out.push('…');
    Some(out)
}

/// Retire des nœuds par la fin jusqu'à ce que le JSON tienne dans
/// [`AX_MAX_JSON_BYTES`].
fn fit_json(snapshot: &mut AxSnapshot) {
    loop {
        let len = serde_json::to_vec(snapshot).map_or(usize::MAX, |v| v.len());
        if len <= AX_MAX_JSON_BYTES {
            return;
        }
        snapshot.truncated = true;
        if snapshot.nodes.is_empty() {
            // Titre et adresse sont bornés : ne peut arriver qu'en théorie.
            snapshot.window_title = None;
            snapshot.url = None;
            return;
        }
        // Proportionnel à l'excès, au moins un nœud.
        let n = snapshot.nodes.len();
        let keep = (n as u128 * AX_MAX_JSON_BYTES as u128 / len.max(1) as u128) as usize;
        snapshot.nodes.truncate(keep.min(n - 1));
    }
}

/// Empreinte des rôles, libellés et valeurs, dans l'ordre.
fn signature(nodes: &[AxNode]) -> u64 {
    let mut h = DefaultHasher::new();
    for n in nodes {
        n.role.hash(&mut h);
        n.label.hash(&mut h);
        n.value.hash(&mut h);
    }
    h.finish()
}

/// Écart toléré entre le cadre d'une fenêtre lu par l'accessibilité et ses
/// bornes Core Graphics, en points.
pub(crate) const FRAME_TOLERANCE: f64 = 1.0;

/// Complète les titres inconnus des fenêtres de `pid` par ceux lus par
/// l'accessibilité (`ax` : cadre et titre de chaque fenêtre de
/// l'application). L'appariement se fait par les bornes, un pour un : une
/// fenêtre reçoit un titre seulement si elle est la seule fenêtre de `pid`
/// à ces bornes et si une seule fenêtre d'accessibilité les a (ou si toutes
/// celles qui les ont portent le même titre non vide). Sinon elle reste
/// sans titre (et donc traitée comme possiblement privée).
pub fn fill_titles_from_ax(windows: &mut [WindowInfo], pid: i32, ax: &[(Rect, Option<String>)]) {
    let fills: Vec<Option<String>> = windows
        .iter()
        .map(|w| {
            let known = w.title.as_deref().is_some_and(|t| !t.trim().is_empty());
            if w.owner.pid != pid || known {
                return None;
            }
            let twins = windows
                .iter()
                .filter(|o| o.owner.pid == pid && same_frame(&o.bounds, &w.bounds))
                .count();
            if twins != 1 {
                return None;
            }
            let mut titles = ax
                .iter()
                .filter(|(frame, _)| same_frame(frame, &w.bounds))
                .map(|(_, title)| title.as_deref().map(str::trim).filter(|t| !t.is_empty()));
            let first = titles.next()??;
            titles.all(|t| t == Some(first)).then(|| first.to_string())
        })
        .collect();
    for (w, title) in windows.iter_mut().zip(fills) {
        if title.is_some() {
            w.title = title;
        }
    }
}

fn same_frame(a: &Rect, b: &Rect) -> bool {
    (a.x - b.x).abs() <= FRAME_TOLERANCE
        && (a.y - b.y).abs() <= FRAME_TOLERANCE
        && (a.w - b.w).abs() <= FRAME_TOLERANCE
        && (a.h - b.h).abs() <= FRAME_TOLERANCE
}

#[cfg(test)]
mod tests {
    use super::label_uses_value;

    #[test]
    fn label_value_read_only_from_static_text() {
        assert!(label_uses_value("AXStaticText", None));
        for (role, subrole) in [
            ("AXSecureTextField", None),
            ("AXTextField", None),
            ("AXTextField", Some("AXSecureTextField")),
            ("AXStaticText", Some("AXSecureTextField")),
            ("AXTextArea", None),
            ("AXComboBox", None),
            ("AXSearchField", None),
            ("AXButton", None),
            ("", None),
        ] {
            assert!(!label_uses_value(role, subrole), "{role} {subrole:?}");
        }
    }
}
