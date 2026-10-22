//! Synthèse des entrées : événements souris et clavier, raccourcis et plans
//! purs (clic, glisser, défilement, frappe). Les plans sont des suites
//! d'[`InputEvent`] qu'un [`EventPoster`] envoie ; ils ne touchent pas l'OS.
//!
//! Le texte est tapé par événements Unicode (un par graphème) : il ne dépend
//! pas de la disposition du clavier, et les accents passent tels quels. Les
//! raccourcis, eux, visent une touche physique : le caractère est traduit en
//! code de touche par la disposition courante ([`KeyboardLayout`]), les
//! touches nommées par leur code `kVK_*`, le même sur toute disposition.

use serde::{Deserialize, Serialize};
use unicode_segmentation::UnicodeSegmentation;

use crate::types::Point;
use crate::{Result, ScreenError};

/// Marque portée par chaque événement synthétique (champ
/// `kCGEventSourceUserData`) : « IFA1 ». L'écoute de la souris s'en sert
/// pour distinguer l'utilisateur de l'agent.
pub const SYNTHETIC_TAG: i64 = 0x4946_4131;

/// Longueur maximale d'un texte tapé, en caractères (scalaires Unicode).
pub const MAX_TYPED_CHARS: usize = 2000;

/// Défilement maximal par action, en lignes, sur chaque axe.
pub const MAX_SCROLL_LINES: i32 = 50;

/// Unités UTF-16 au plus par événement Unicode (limite du système).
pub const MAX_UNICODE_UNITS: usize = 20;

/// Pause entre le déplacement et l'appui, en millisecondes.
const SETTLE_MS: u32 = 40;
/// Pause entre deux clics d'un double ou triple clic.
const MULTI_CLICK_MS: u32 = 80;
/// Nombre de déplacements intermédiaires d'un glisser, et leur pause.
const DRAG_STEPS: u32 = 10;
const DRAG_STEP_MS: u32 = 15;

/// Bouton de la souris.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MouseButton {
    Left,
    Right,
}

/// Touches de modification enfoncées.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Modifiers {
    /// ⌘ on macOS, the Windows/Super key elsewhere.
    pub cmd: bool,
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

/// Pause maximale d'un événement [`InputEvent::Sleep`], en millisecondes.
pub const MAX_SLEEP_MS: u32 = 5000;

/// Pause maximale entre deux graphèmes tapés ([`TypingPace::max_ms`]).
pub const MAX_TYPING_PAUSE_MS: u32 = 1000;

/// Événement d'entrée synthétique, en points globaux Core Graphics. Sa
/// sortie `Debug` ne montre jamais le texte tapé (il peut être un secret).
#[derive(Clone, PartialEq)]
pub enum InputEvent {
    /// Déplacement du pointeur (glissement si un bouton est enfoncé).
    MouseMove(Point),
    /// Appui ; le dernier champ est le rang du clic (`clickState` : 1, 2, 3).
    MouseDown(MouseButton, Point, u8),
    /// Relâchement ; même rang que l'appui.
    MouseUp(MouseButton, Point, u8),
    /// Défilement en lignes : `dy > 0` vers le bas, `dx > 0` vers la droite
    /// (sens du contenu parcouru, comme un humain le dit).
    Scroll { at: Point, dx: i32, dy: i32 },
    /// Touche physique (code `kVK_*`), avec les modificateurs actifs.
    Key {
        keycode: u16,
        down: bool,
        flags: Modifiers,
    },
    /// Texte tapé tel quel, au plus [`MAX_UNICODE_UNITS`] unités UTF-16.
    Unicode(String),
    /// Pause, en millisecondes.
    Sleep(u32),
}

/// Envoi des événements au système.
impl std::fmt::Debug for InputEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            InputEvent::MouseMove(p) => f.debug_tuple("MouseMove").field(p).finish(),
            InputEvent::MouseDown(b, p, n) => f
                .debug_tuple("MouseDown")
                .field(b)
                .field(p)
                .field(n)
                .finish(),
            InputEvent::MouseUp(b, p, n) => {
                f.debug_tuple("MouseUp").field(b).field(p).field(n).finish()
            }
            InputEvent::Scroll { at, dx, dy } => f
                .debug_struct("Scroll")
                .field("at", at)
                .field("dx", dx)
                .field("dy", dy)
                .finish(),
            InputEvent::Key {
                keycode,
                down,
                flags,
            } => f
                .debug_struct("Key")
                .field("keycode", keycode)
                .field("down", down)
                .field("flags", flags)
                .finish(),
            InputEvent::Unicode(text) => {
                write!(f, "Unicode({} unités)", text.encode_utf16().count())
            }
            InputEvent::Sleep(ms) => f.debug_tuple("Sleep").field(ms).finish(),
        }
    }
}

/// Vérifie qu'un événement est envoyable, quel que soit le plan qui l'a
/// produit : points finis, défilement d'au plus [`MAX_SCROLL_LINES`] lignes
/// par axe, rang de clic 1 à 3, texte de 1 à [`MAX_UNICODE_UNITS`] unités,
/// pause d'au plus [`MAX_SLEEP_MS`]. Chaque [`EventPoster`] l'applique.
pub fn validate_event(ev: &InputEvent) -> Result<()> {
    let finite = |p: &Point| p.x.is_finite() && p.y.is_finite();
    match ev {
        InputEvent::MouseMove(p) if !finite(p) => Err(invalid("position non finie")),
        InputEvent::MouseDown(_, p, n) | InputEvent::MouseUp(_, p, n) => {
            if !finite(p) {
                Err(invalid("position non finie"))
            } else if !(1..=3).contains(n) {
                Err(invalid("rang de clic de 1 à 3"))
            } else {
                Ok(())
            }
        }
        InputEvent::Scroll { at, dx, dy } => {
            let limit = MAX_SCROLL_LINES.unsigned_abs();
            if !finite(at) {
                Err(invalid("position non finie"))
            } else if dx.unsigned_abs() > limit || dy.unsigned_abs() > limit {
                Err(invalid(format!(
                    "défilement trop grand : {MAX_SCROLL_LINES} lignes au plus par action"
                )))
            } else {
                Ok(())
            }
        }
        InputEvent::Unicode(text) => {
            let units = text.encode_utf16().count();
            if units == 0 || units > MAX_UNICODE_UNITS {
                Err(invalid(format!(
                    "événement de texte de 1 à {MAX_UNICODE_UNITS} unités"
                )))
            } else {
                Ok(())
            }
        }
        InputEvent::Sleep(ms) if *ms > MAX_SLEEP_MS => Err(invalid(format!(
            "pause trop longue : {MAX_SLEEP_MS} ms au plus"
        ))),
        _ => Ok(()),
    }
}

/// Envoi des événements au système.
pub trait EventPoster: Send + Sync {
    /// Envoie un événement, après [`validate_event`].
    fn post(&self, ev: &InputEvent) -> Result<()>;
    /// Position actuelle du pointeur.
    fn cursor(&self) -> Result<Point>;
    /// Relâche ce que les événements envoyés ont laissé enfoncé (touches de
    /// modification, puis bouton de la souris à la position du pointeur),
    /// par des événements marqués comme les autres. À appeler quand un plan
    /// s'arrête avant sa fin : interruption, erreur, fin de session. Sans
    /// rien d'enfoncé, n'envoie rien.
    fn release_all(&self) -> Result<()> {
        Ok(())
    }
}

/// Touches de modification et bouton de la souris enfoncés par les
/// événements envoyés, pour les relâcher si un plan est interrompu.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HeldInputs {
    button: Option<MouseButton>,
    /// Codes des modificateurs enfoncés, dans l'ordre d'appui.
    modifiers: Vec<u16>,
}

impl HeldInputs {
    /// Met à jour l'état d'après un événement sur le point d'être envoyé.
    /// Un relâchement compte dès sa tentative : en cas d'échec, mieux vaut
    /// un relâchement en trop qu'une touche bloquée.
    pub fn track(&mut self, ev: &InputEvent) {
        match ev {
            InputEvent::MouseDown(b, _, _) => self.button = Some(*b),
            InputEvent::MouseUp(..) => self.button = None,
            InputEvent::Key { keycode, down, .. } if is_modifier(*keycode) => {
                self.modifiers.retain(|c| c != keycode);
                if *down {
                    self.modifiers.push(*keycode);
                }
            }
            _ => {}
        }
    }

    /// Bouton de la souris enfoncé.
    pub fn button(&self) -> Option<MouseButton> {
        self.button
    }

    /// Vrai si rien n'est enfoncé.
    pub fn is_empty(&self) -> bool {
        self.button.is_none() && self.modifiers.is_empty()
    }

    /// Événements qui relâchent tout (modificateurs dans l'ordre inverse de
    /// l'appui, chacun avec les modificateurs encore tenus, puis le bouton
    /// en `cursor`), et état remis à zéro.
    pub fn take_release_plan(&mut self, cursor: Point) -> Vec<InputEvent> {
        let mut plan = Vec::new();
        while let Some(code) = self.modifiers.pop() {
            let mut flags = Modifiers::default();
            for held in &self.modifiers {
                *modifier_flag(&mut flags, *held) = true;
            }
            plan.push(InputEvent::Key {
                keycode: code,
                down: false,
                flags,
            });
        }
        if let Some(b) = self.button.take() {
            plan.push(InputEvent::MouseUp(b, cursor, 1));
        }
        plan
    }
}

/// Disposition du clavier : touche physique qui produit un caractère (sans
/// modificateur de préférence).
pub trait KeyboardLayout: Send + Sync {
    fn keycode_for(&self, c: char) -> Option<u16>;
}

/// Touche d'un raccourci.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyName {
    /// Caractère, traduit par la disposition (minuscule).
    Char(char),
    Return,
    Tab,
    Escape,
    /// Retour arrière.
    Delete,
    /// Suppression vers l'avant.
    ForwardDelete,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Space,
    /// Touche de fonction F1 à F20.
    F(u8),
}

/// Codes `kVK_*` (Carbon `Events.h`), indépendants de la disposition.
mod kvk {
    pub const RETURN: u16 = 0x24;
    pub const TAB: u16 = 0x30;
    pub const SPACE: u16 = 0x31;
    pub const DELETE: u16 = 0x33;
    pub const ESCAPE: u16 = 0x35;
    pub const COMMAND: u16 = 0x37;
    pub const SHIFT: u16 = 0x38;
    pub const OPTION: u16 = 0x3A;
    pub const CONTROL: u16 = 0x3B;
    pub const RIGHT_COMMAND: u16 = 0x36;
    pub const RIGHT_SHIFT: u16 = 0x3C;
    pub const RIGHT_OPTION: u16 = 0x3D;
    pub const RIGHT_CONTROL: u16 = 0x3E;
    pub const HOME: u16 = 0x73;
    pub const PAGE_UP: u16 = 0x74;
    pub const FORWARD_DELETE: u16 = 0x75;
    pub const END: u16 = 0x77;
    pub const PAGE_DOWN: u16 = 0x79;
    pub const LEFT: u16 = 0x7B;
    pub const RIGHT: u16 = 0x7C;
    pub const DOWN: u16 = 0x7D;
    pub const UP: u16 = 0x7E;
    /// F1 à F20.
    pub const F: [u16; 20] = [
        0x7A, 0x78, 0x63, 0x76, 0x60, 0x61, 0x62, 0x64, 0x65, 0x6D, 0x67, 0x6F, 0x69, 0x6B, 0x71,
        0x6A, 0x40, 0x4F, 0x50, 0x5A,
    ];
}

impl KeyName {
    /// Code de touche d'une touche nommée ; `None` pour un caractère (il
    /// dépend de la disposition) ou une touche de fonction hors F1–F20.
    pub fn named_keycode(self) -> Option<u16> {
        Some(match self {
            KeyName::Char(_) => return None,
            KeyName::Return => kvk::RETURN,
            KeyName::Tab => kvk::TAB,
            KeyName::Escape => kvk::ESCAPE,
            KeyName::Delete => kvk::DELETE,
            KeyName::ForwardDelete => kvk::FORWARD_DELETE,
            KeyName::Up => kvk::UP,
            KeyName::Down => kvk::DOWN,
            KeyName::Left => kvk::LEFT,
            KeyName::Right => kvk::RIGHT,
            KeyName::Home => kvk::HOME,
            KeyName::End => kvk::END,
            KeyName::PageUp => kvk::PAGE_UP,
            KeyName::PageDown => kvk::PAGE_DOWN,
            KeyName::Space => kvk::SPACE,
            KeyName::F(n) => return kvk::F.get(usize::from(n).checked_sub(1)?).copied(),
        })
    }
}

/// Raccourci clavier : modificateurs et une seule touche.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Shortcut {
    pub mods: Modifiers,
    pub key: KeyName,
}

fn invalid(msg: impl Into<String>) -> ScreenError {
    ScreenError::InvalidInput(msg.into())
}

/// Lit un raccourci : `cmd+shift+t`, insensible à la casse, blancs tolérés
/// autour des `+`. Alias : `command`/`⌘`, `option`/`alt`/`⌥`,
/// `control`/`ctrl`/`⌃`, `shift`/`⇧`, `enter`/`return`, `esc`/`escape`,
/// `backspace`/`delete`, `plus` (touche `+`). Exactement une touche non modificatrice.
pub fn parse_shortcut(s: &str) -> Result<Shortcut> {
    let lower = s.to_lowercase();
    let mut mods = Modifiers::default();
    let mut key = None;
    for part in lower.split('+').map(str::trim) {
        if part.is_empty() {
            return Err(invalid(format!("raccourci incomplet : « {s} »")));
        }
        match part {
            "cmd" | "command" | "⌘" | "win" | "super" => mods.cmd = true,
            "shift" | "⇧" => mods.shift = true,
            "alt" | "option" | "opt" | "⌥" => mods.alt = true,
            "ctrl" | "control" | "⌃" => mods.ctrl = true,
            _ => {
                if key.is_some() {
                    return Err(invalid(format!(
                        "un raccourci n'a qu'une seule touche : « {s} »"
                    )));
                }
                key =
                    Some(key_name(part).ok_or_else(|| {
                        invalid(format!("touche inconnue « {part} » dans « {s} »"))
                    })?);
            }
        }
    }
    let key = key.ok_or_else(|| invalid(format!("raccourci sans touche : « {s} »")))?;
    Ok(Shortcut { mods, key })
}

fn key_name(part: &str) -> Option<KeyName> {
    Some(match part {
        "return" | "enter" => KeyName::Return,
        "tab" => KeyName::Tab,
        "escape" | "esc" => KeyName::Escape,
        "delete" | "backspace" => KeyName::Delete,
        "forwarddelete" | "fwddelete" => KeyName::ForwardDelete,
        "up" => KeyName::Up,
        "down" => KeyName::Down,
        "left" => KeyName::Left,
        "right" => KeyName::Right,
        "home" => KeyName::Home,
        "end" => KeyName::End,
        "pageup" => KeyName::PageUp,
        "pagedown" => KeyName::PageDown,
        "space" => KeyName::Space,
        "plus" => KeyName::Char('+'),
        _ => {
            let mut chars = part.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => KeyName::Char(c),
                _ => {
                    let n: u8 = part.strip_prefix('f')?.parse().ok()?;
                    if !(1..=20).contains(&n) {
                        return None;
                    }
                    KeyName::F(n)
                }
            }
        }
    })
}

/// Clic simple, double ou triple : déplacement, pause, puis appui et
/// relâchement de rang 1, 2, 3 espacés de 80 ms. `count` est ramené entre
/// 1 et 3.
pub fn click_plan(p: Point, button: MouseButton, count: u8) -> Vec<InputEvent> {
    let count = count.clamp(1, 3);
    let mut plan = vec![InputEvent::MouseMove(p), InputEvent::Sleep(SETTLE_MS)];
    for n in 1..=count {
        if n > 1 {
            plan.push(InputEvent::Sleep(MULTI_CLICK_MS));
        }
        plan.push(InputEvent::MouseDown(button, p, n));
        plan.push(InputEvent::MouseUp(button, p, n));
    }
    plan
}

/// Glisser au bouton gauche : appui en `from`, 10 déplacements de 15 ms
/// jusqu'à `to`, relâchement en `to`.
pub fn drag_plan(from: Point, to: Point) -> Vec<InputEvent> {
    let mut plan = vec![
        InputEvent::MouseMove(from),
        InputEvent::Sleep(SETTLE_MS),
        InputEvent::MouseDown(MouseButton::Left, from, 1),
    ];
    for i in 1..=DRAG_STEPS {
        let t = f64::from(i) / f64::from(DRAG_STEPS);
        let p = if i == DRAG_STEPS {
            to
        } else {
            Point {
                x: from.x + (to.x - from.x) * t,
                y: from.y + (to.y - from.y) * t,
            }
        };
        plan.push(InputEvent::Sleep(DRAG_STEP_MS));
        plan.push(InputEvent::MouseMove(p));
    }
    plan.push(InputEvent::MouseUp(MouseButton::Left, to, 1));
    plan
}

/// Défilement de `dx`, `dy` lignes au-dessus de `at` (au plus
/// [`MAX_SCROLL_LINES`] par axe).
pub fn scroll_plan(at: Point, dx: i32, dy: i32) -> Result<Vec<InputEvent>> {
    let limit = MAX_SCROLL_LINES.unsigned_abs();
    if dx.unsigned_abs() > limit || dy.unsigned_abs() > limit {
        return Err(invalid(format!(
            "défilement trop grand : {MAX_SCROLL_LINES} lignes au plus par action"
        )));
    }
    Ok(vec![
        InputEvent::MouseMove(at),
        InputEvent::Sleep(SETTLE_MS),
        InputEvent::Scroll { at, dx, dy },
    ])
}

/// Rythme de frappe : pause uniforme entre deux graphèmes, en millisecondes
/// (`max_ms` au plus [`MAX_TYPING_PAUSE_MS`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TypingPace {
    pub min_ms: u32,
    pub max_ms: u32,
}

impl TypingPace {
    /// A person's typing pace, for messaging apps (step 5).
    pub const HUMAN: TypingPace = TypingPace {
        min_ms: 70,
        max_ms: 220,
    };
}

impl Default for TypingPace {
    fn default() -> Self {
        Self {
            min_ms: 15,
            max_ms: 45,
        }
    }
}

fn key_press(keycode: u16, flags: Modifiers) -> [InputEvent; 2] {
    [
        InputEvent::Key {
            keycode,
            down: true,
            flags,
        },
        InputEvent::Key {
            keycode,
            down: false,
            flags,
        },
    ]
}

/// Frappe d'un texte : un événement Unicode par graphème (accents et emojis
/// composés intacts ; un graphème de plus de 20 unités UTF-16 est découpé en
/// morceaux consécutifs), `\n` (ou `\r\n`, `\r`) par la touche Retour, `\t`
/// par Tab, et une pause tirée dans `pace` entre deux graphèmes. Refuse un
/// texte de plus de [`MAX_TYPED_CHARS`] caractères et les autres caractères
/// de contrôle. Les messages d'erreur ne recopient jamais le texte.
pub fn typing_plan(
    text: &str,
    pace: TypingPace,
    rng: &mut fastrand::Rng,
) -> Result<Vec<InputEvent>> {
    let len = text.chars().count();
    if len > MAX_TYPED_CHARS {
        return Err(invalid(format!(
            "texte trop long : {len} caractères, {MAX_TYPED_CHARS} au plus"
        )));
    }
    if pace.min_ms > pace.max_ms || pace.max_ms > MAX_TYPING_PAUSE_MS {
        return Err(invalid(format!(
            "rythme de frappe invalide : pauses croissantes de {MAX_TYPING_PAUSE_MS} ms au plus"
        )));
    }
    let none = Modifiers::default();
    let mut plan = Vec::new();
    for (i, g) in text.graphemes(true).enumerate() {
        if i > 0 {
            plan.push(InputEvent::Sleep(rng.u32(pace.min_ms..=pace.max_ms)));
        }
        match g {
            "\n" | "\r\n" | "\r" => plan.extend(key_press(kvk::RETURN, none)),
            "\t" => plan.extend(key_press(kvk::TAB, none)),
            _ if g.chars().any(char::is_control) => {
                return Err(invalid("caractère de contrôle impossible à taper"));
            }
            _ => push_unicode(&mut plan, g),
        }
    }
    Ok(plan)
}

/// Ajoute `g` en événements Unicode d'au plus [`MAX_UNICODE_UNITS`] unités,
/// coupés entre deux scalaires.
fn push_unicode(plan: &mut Vec<InputEvent>, g: &str) {
    let mut chunk = String::new();
    let mut units = 0;
    for c in g.chars() {
        if units + c.len_utf16() > MAX_UNICODE_UNITS {
            plan.push(InputEvent::Unicode(std::mem::take(&mut chunk)));
            units = 0;
        }
        chunk.push(c);
        units += c.len_utf16();
    }
    if !chunk.is_empty() {
        plan.push(InputEvent::Unicode(chunk));
    }
}

/// Modificateurs dans l'ordre d'appui (relâchés dans l'ordre inverse).
const MODIFIER_ORDER: [u16; 4] = [kvk::CONTROL, kvk::OPTION, kvk::SHIFT, kvk::COMMAND];

/// Vrai pour une touche de modification, gauche ou droite.
fn is_modifier(keycode: u16) -> bool {
    matches!(
        keycode,
        kvk::COMMAND
            | kvk::SHIFT
            | kvk::OPTION
            | kvk::CONTROL
            | kvk::RIGHT_COMMAND
            | kvk::RIGHT_SHIFT
            | kvk::RIGHT_OPTION
            | kvk::RIGHT_CONTROL
    )
}

fn modifier_flag(m: &mut Modifiers, keycode: u16) -> &mut bool {
    match keycode {
        kvk::CONTROL | kvk::RIGHT_CONTROL => &mut m.ctrl,
        kvk::OPTION | kvk::RIGHT_OPTION => &mut m.alt,
        kvk::SHIFT | kvk::RIGHT_SHIFT => &mut m.shift,
        _ => &mut m.cmd,
    }
}

/// Raccourci : appui des modificateurs, appui et relâchement de la touche
/// (code donné par la disposition pour un caractère, `kVK_*` sinon), puis
/// relâchement des modificateurs. Chaque événement porte les modificateurs
/// alors enfoncés.
pub fn shortcut_plan(s: &Shortcut, layout: &dyn KeyboardLayout) -> Result<Vec<InputEvent>> {
    let keycode = match s.key {
        KeyName::Char(c) => layout
            .keycode_for(c)
            .or_else(|| c.to_lowercase().next().and_then(|l| layout.keycode_for(l)))
            .ok_or_else(|| {
                invalid(format!(
                    "la touche « {c} » est absente de la disposition du clavier"
                ))
            })?,
        named => named
            .named_keycode()
            .ok_or_else(|| invalid("touche de fonction inconnue"))?,
    };
    let mut wanted = s.mods;
    let pressed: Vec<u16> = MODIFIER_ORDER
        .into_iter()
        .filter(|code| *modifier_flag(&mut wanted, *code))
        .collect();
    let mut plan = Vec::new();
    let mut held = Modifiers::default();
    for &code in &pressed {
        *modifier_flag(&mut held, code) = true;
        plan.push(InputEvent::Key {
            keycode: code,
            down: true,
            flags: held,
        });
    }
    plan.extend(key_press(keycode, held));
    for &code in pressed.iter().rev() {
        *modifier_flag(&mut held, code) = false;
        plan.push(InputEvent::Key {
            keycode: code,
            down: false,
            flags: held,
        });
    }
    Ok(plan)
}
