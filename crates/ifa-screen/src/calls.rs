//! Incoming calls from notification banners (step 12, Task D3). There is no public call API on
//! macOS or Windows: a call is a banner (Notification Center through Accessibility, toasts
//! through UI Automation) with an accept and a decline control. Pure parts: the generic banner
//! tree read (texts and pressable controls, per notification element) and the call classifier.
//! The banner text is untrusted: the caller is cleaned and bounded here, never logged.

use crate::banners::{
    banner_from_texts, fold_text, Banner, BANNER_MAX_GROUP_TEXTS, BANNER_MAX_TEXTS,
};

/// Longest caller kept, in characters.
pub const CALLER_MAX_CHARS: usize = 80;
/// Longest control label kept, in characters.
pub const CONTROL_LABEL_MAX_CHARS: usize = 40;
/// Most controls kept per notification.
pub const BANNER_MAX_CONTROLS: usize = 8;
/// Deepest level of a banner tree read.
pub const BANNER_MAX_DEPTH: usize = 8;

/// Handle to the pressable controls of one banner read, valid while the banner is on screen and
/// the observer keeps it (a press after that fails with `StaleSnapshot`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BannerToken(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlKind {
    /// A button (`AXButton`, a UI Automation button), pressed by its default action.
    Button,
    /// A custom action of the notification element (macOS `AXActionNames` entry `Name:…`).
    CustomAction,
}

/// One pressable control of a banner: its label (plain, bounded) and kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BannerControl {
    pub label: String,
    pub kind: ControlKind,
}

/// A banner with its controls, as the observer delivers it. `token` is `None` when nothing of it
/// can be pressed (no control, or an observer that cannot press).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BannerRead {
    pub banner: Banner,
    pub controls: Vec<BannerControl>,
    pub token: Option<BannerToken>,
}

impl BannerRead {
    /// A banner with no control.
    pub fn plain(banner: Banner) -> Self {
        Self {
            banner,
            controls: Vec::new(),
            token: None,
        }
    }
}

/// An incoming call: the app, who calls (`None`: not readable, Ifa then says « un appel »), and
/// the indexes of the accept and decline controls in the read's `controls`.
#[derive(Clone, PartialEq, Eq)]
pub struct CallBanner {
    pub app: String,
    pub caller: Option<String>,
    pub accept: Option<usize>,
    pub decline: Option<usize>,
    pub token: Option<BannerToken>,
}

// Hand-written: the caller's name never reaches a Debug dump (logs, panics).
impl std::fmt::Debug for CallBanner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallBanner")
            .field("caller_known", &self.caller.is_some())
            .field("accept", &self.accept)
            .field("decline", &self.decline)
            .field("token", &self.token)
            .finish()
    }
}

/// Labels that answer a call. « Répondre » also means « reply » on message banners, so it only
/// counts with a [`DECLINE_STRONG`] label beside it.
const ACCEPT_STRONG: [&str; 8] = [
    "accepter",
    "accepte",
    "décrocher",
    "decrocher",
    "accept",
    "answer",
    "pick up",
    "join",
];
const ACCEPT_WEAK: [&str; 2] = ["répondre", "repondre"];
/// Labels that decline a call. « Ignorer » also closes plain notifications, so it only counts
/// with an [`ACCEPT_STRONG`] label beside it.
const DECLINE_STRONG: [&str; 7] = [
    "refuser",
    "refuse",
    "raccrocher",
    "rejeter",
    "decline",
    "reject",
    "hang up",
];
const DECLINE_WEAK: [&str; 2] = ["ignorer", "ignore"];

/// `label` ([`fold_text`], lowercase) is `word` or starts with it as a whole word (« Accepter
/// l'appel », « Answer call »).
fn label_is(label: &str, words: &[&str]) -> bool {
    let l = fold_text(label).to_lowercase();
    let l = l.trim();
    words.iter().any(|w| {
        l.strip_prefix(w)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '\'', '’']))
    })
}

/// Caller as shown and spoken: [`fold_text`] (no bidi or invisible character, lines joined),
/// spaces collapsed, at most [`CALLER_MAX_CHARS`]; `None` when empty or just the app's name.
fn clean_caller(title: Option<&str>, app: &str) -> Option<String> {
    let t = fold_text(title?);
    let t: String = t
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(CALLER_MAX_CHARS)
        .collect();
    let t = t.trim().to_string();
    (!t.is_empty() && t.to_lowercase() != app.trim().to_lowercase()).then_some(t)
}

/// A call when the read has an accept and a decline control (generic, any app, fr/en labels);
/// the caller is the banner title (FaceTime and Continuity put the name or number there; owner
/// session to confirm per app).
pub fn classify_call(r: &BannerRead) -> Option<CallBanner> {
    let find = |words: &[&str]| r.controls.iter().position(|c| label_is(&c.label, words));
    let accept_strong = find(&ACCEPT_STRONG);
    let decline_strong = find(&DECLINE_STRONG);
    let accept = accept_strong.or_else(|| decline_strong.and(find(&ACCEPT_WEAK)))?;
    let decline = decline_strong.or_else(|| accept_strong.and(find(&DECLINE_WEAK)))?;
    if accept == decline {
        return None;
    }
    let app = r.banner.app_name.trim().to_string();
    Some(CallBanner {
        caller: clean_caller(r.banner.title.as_deref(), &app),
        app,
        accept: Some(accept),
        decline: Some(decline),
        token: r.token,
    })
}

/// What an element of a banner window is, for the reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    Text,
    Button,
    /// One notification (macOS subrole `AXNotificationCenter…`); a Windows toast window has
    /// none, the whole window is then one banner.
    Notification,
    Other,
}

/// One element of a banner window's tree: Accessibility on macOS, UI Automation on Windows,
/// fake in tests. A failed read is `None` / empty, never an error.
pub trait BannerNode: Sized {
    fn kind(&self) -> NodeKind;
    /// Value of a static text.
    fn text(&self) -> Option<String>;
    /// Title, else description, of a button.
    fn label(&self) -> Option<String>;
    /// Raw custom action names of a notification element.
    fn custom_actions(&self) -> Vec<String>;
    fn children(&self) -> Vec<Self>;
}

/// How a control is pressed: the node's default action, or one of its custom actions (raw name).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Press<N> {
    Default(N),
    Action(N, String),
}

/// A banner read from a window with the press of each of its controls (same order).
#[derive(Debug)]
pub struct BannerPart<N> {
    pub banner: Banner,
    pub controls: Vec<(BannerControl, Press<N>)>,
}

fn bounded_label(s: &str) -> Option<String> {
    let s: String = fold_text(s)
        .trim()
        .chars()
        .take(CONTROL_LABEL_MAX_CHARS)
        .collect();
    (!s.trim().is_empty()).then(|| s.trim().to_string())
}

/// Label of a custom action entry (`Name:Accepter\nTarget:…\nSelector:…`); standard actions
/// (`AXPress`, `AXShowMenu`) have none.
fn action_label(raw: &str) -> Option<String> {
    let name = raw.strip_prefix("Name:")?;
    bounded_label(name.split('\n').next().unwrap_or_default())
}

struct Group<N> {
    texts: Vec<String>,
    controls: Vec<(BannerControl, Press<N>)>,
}

impl<N> Group<N> {
    fn new() -> Self {
        Self {
            texts: Vec::new(),
            controls: Vec::new(),
        }
    }

    fn add(&mut self, control: BannerControl, press: Press<N>) {
        if self.controls.len() < BANNER_MAX_CONTROLS {
            self.controls.push((control, press));
        }
    }
}

fn slot<'a, N>(
    groups: &'a mut [Group<N>],
    loose: &'a mut Group<N>,
    g: Option<usize>,
) -> &'a mut Group<N> {
    match g {
        Some(i) => &mut groups[i],
        None => loose,
    }
}

/// Banners of one window, breadth first: the static texts and controls of each notification
/// element (the innermost one wins); with none, the whole window is one banner. Same layout
/// rules as [`crate::banners_from_window`]. `None` when the read was cut ([`BANNER_MAX_TEXTS`],
/// or `cut()` true, checked before each element): a cut read may split a code from its
/// wording, so nothing of it is used.
pub fn read_banner_window<N: BannerNode + Clone>(
    root: N,
    cut: &dyn Fn() -> bool,
) -> Option<Vec<BannerPart<N>>> {
    let mut loose: Group<N> = Group::new();
    let mut groups: Vec<Group<N>> = Vec::new();
    let mut count = 0;
    let mut queue = std::collections::VecDeque::from([(root, 0usize, None::<usize>)]);
    while let Some((node, depth, mut group)) = queue.pop_front() {
        if cut() {
            return None;
        }
        match node.kind() {
            NodeKind::Text => {
                if let Some(text) = node.text() {
                    count += 1;
                    if count > BANNER_MAX_TEXTS {
                        return None;
                    }
                    slot(&mut groups, &mut loose, group).texts.push(text);
                }
                continue;
            }
            NodeKind::Button => {
                if let Some(label) = node.label().as_deref().and_then(bounded_label) {
                    let control = BannerControl {
                        label,
                        kind: ControlKind::Button,
                    };
                    slot(&mut groups, &mut loose, group).add(control, Press::Default(node.clone()));
                }
            }
            NodeKind::Notification => {
                groups.push(Group::new());
                group = Some(groups.len() - 1);
                let g = groups.last_mut().expect("just pushed");
                for raw in node.custom_actions() {
                    if let Some(label) = action_label(&raw) {
                        let control = BannerControl {
                            label,
                            kind: ControlKind::CustomAction,
                        };
                        g.add(control, Press::Action(node.clone(), raw));
                    }
                }
            }
            NodeKind::Other => {}
        }
        if depth >= BANNER_MAX_DEPTH {
            continue;
        }
        if cut() {
            return None;
        }
        for child in node.children() {
            queue.push_back((child, depth + 1, group));
        }
    }
    let part = |g: Group<N>| {
        (g.texts.len() <= BANNER_MAX_GROUP_TEXTS)
            .then(|| banner_from_texts(&g.texts))
            .flatten()
            .map(|banner| BannerPart {
                banner,
                controls: g.controls,
            })
    };
    // Empty notification elements (a stack holding others) are not notifications.
    groups.retain(|g| !g.texts.is_empty());
    if groups.is_empty() {
        return Some(part(loose).into_iter().collect());
    }
    Some(groups.into_iter().filter_map(part).collect())
}
