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
    fn element_at(&self, p: Point) -> Result<Option<AxRef>>;
    /// Élément qui a le focus clavier, toutes applications.
    fn focused_element(&self) -> Result<Option<AxRef>>;
    fn press(&self, e: AxRef) -> Result<()>;
    fn set_focus(&self, e: AxRef) -> Result<()>;
    /// Oublie toutes les poignées sauf `keep` (appelé à la fin de chaque
    /// [`build_snapshot`] : seul le dernier instantané reste valide).
    fn release_except(&self, _keep: &[AxRef]) {}
}

/// Rôles de saisie de texte.
const TEXT_INPUT_ROLES: [&str; 4] = ["AXTextField", "AXTextArea", "AXComboBox", "AXSearchField"];

/// Mots qui désignent un secret dans le libellé d'un champ de texte (casse
/// et accents ignorés, mot entier).
const SECRET_LABEL_WORDS: [&str; 22] = [
    "password",
    "passwort",
    "contrasena",
    "mot de passe",
    "mdp",
    "passcode",
    "passphrase",
    "pin",
    "totp",
    "otp",
    "2fa",
    "one-time",
    "one time code",
    "verification code",
    "code de verification",
    "code de confirmation",
    "security code",
    "code de securite",
    "cvv",
    "cvc",
    "cryptogramme",
    "secret",
];

/// Champ secret : rôle ou sous-rôle `AXSecureTextField` (champs de mot de
/// passe natifs, et `<input type="password">` dans Safari, Chrome…), ou
/// champ de texte dont le libellé désigne un secret (mot de passe affiché
/// en clair, code reçu par SMS…). Dans le doute, secret.
pub fn is_secure(a: &AxAttrs) -> bool {
    const SECURE: &str = "AXSecureTextField";
    if a.role == SECURE || a.subrole.as_deref() == Some(SECURE) {
        return true;
    }
    let text_input = TEXT_INPUT_ROLES.contains(&a.role.as_str())
        || a.subrole.as_deref() == Some("AXSearchField");
    text_input
        && [&a.title, &a.description, &a.placeholder]
            .into_iter()
            .flatten()
            .any(|label| names_secret(label))
}

fn names_secret(label: &str) -> bool {
    let label = crate::privacy::fold(label);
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
}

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
/// n'est jamais demandée. Budget (nœuds, profondeur, temps mesuré par
/// `clock` avant chaque appel) ou taille JSON dépassés, ou élément
/// illisible : arbre tronqué (`truncated`). Sans fenêtre active : arbre
/// vide. Seules les poignées de l'index restent gardées par `src`.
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
    let mut queue: VecDeque<(AxRef, u8)> = root.map(|r| (r, 0)).into_iter().collect();
    while let Some((e, depth)) = queue.pop_front() {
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
        let visible = attrs.frame.and_then(|f| f.intersection(&window_bounds));
        let outside = attrs.frame.is_some_and(|f| f.w > 0.0 && f.h > 0.0) && visible.is_none();
        if !outside {
            if out_of_time() {
                truncated = true;
                break;
            }
            match src.children(e) {
                Ok(children) if depth < budget.max_depth => {
                    queue.extend(children.into_iter().map(|c| (c, depth + 1)));
                }
                Ok(children) => truncated |= !children.is_empty(),
                Err(_) => truncated = true,
            }
        }
        let Some(frame) = visible else {
            continue;
        };
        let mut secure = is_secure(&attrs);
        let mut value = None;
        if !secure && VALUE_ROLES.contains(&attrs.role.as_str()) {
            if out_of_time() {
                truncated = true;
            } else {
                // Second temps : la valeur, sauf si l'élément est devenu
                // secret entre-temps.
                match src.attrs(e, true) {
                    Ok(full) if is_secure(&full) => secure = true,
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
        let label = label_of(&attrs);
        let pressable = attrs.actions.iter().any(|a| a == "AXPress");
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
            label,
            value,
            secure,
            frame,
            enabled: attrs.enabled,
            focused: attrs.focused,
            pressable,
            depth,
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
    [&a.title, &a.description, &a.placeholder]
        .into_iter()
        .flatten()
        .find_map(|t| clean(t, AX_LABEL_MAX_CHARS))
        .unwrap_or_default()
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
const FRAME_TOLERANCE: f64 = 1.0;

/// Complète les titres inconnus des fenêtres de `pid` par ceux lus par
/// l'accessibilité (`ax` : cadre et titre de chaque fenêtre de
/// l'application). Une fenêtre reçoit un titre seulement si une seule
/// fenêtre d'accessibilité a les mêmes bornes, ou si toutes celles qui les
/// ont portent le même titre non vide ; sinon elle reste sans titre (et
/// donc traitée comme possiblement privée).
pub fn fill_titles_from_ax(windows: &mut [WindowInfo], pid: i32, ax: &[(Rect, Option<String>)]) {
    for w in windows.iter_mut() {
        let known = w.title.as_deref().is_some_and(|t| !t.trim().is_empty());
        if w.owner.pid != pid || known {
            continue;
        }
        let mut titles = ax
            .iter()
            .filter(|(frame, _)| same_frame(frame, &w.bounds))
            .map(|(_, title)| title.as_deref().map(str::trim).filter(|t| !t.is_empty()));
        let Some(Some(first)) = titles.next() else {
            continue;
        };
        if titles.all(|t| t == Some(first)) {
            w.title = Some(first.to_string());
        }
    }
}

fn same_frame(a: &Rect, b: &Rect) -> bool {
    (a.x - b.x).abs() <= FRAME_TOLERANCE
        && (a.y - b.y).abs() <= FRAME_TOLERANCE
        && (a.w - b.w).abs() <= FRAME_TOLERANCE
        && (a.h - b.h).abs() <= FRAME_TOLERANCE
}
