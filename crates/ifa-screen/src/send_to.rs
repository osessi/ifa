//! Who a send goes to, read live from the accessibility tree: the recipient fields (To, Cc,
//! Bcc) and Subject of a mail compose region, or the header name of a chat conversation. Only
//! the region holding both the focused text field and the send target counts — never the whole
//! window or page — so a second compose or another conversation is never read by mistake.

use crate::ax::{is_secure, normalize_label, AxAttrs, AxRef, AxSource, TEXT_INPUT_ROLES};
use crate::types::Rect;

/// Field a recipient was read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecipientField {
    To,
    Cc,
    Bcc,
    /// Name of the open conversation (chat header).
    Chat,
}

impl RecipientField {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::To => "to",
            Self::Cc => "cc",
            Self::Bcc => "bcc",
            Self::Chat => "chat",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recipient {
    pub field: RecipientField,
    /// One line, whitespace collapsed (the card sanitises it again).
    pub text: String,
}

/// Recipients of a send: never empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendRecipients {
    pub recipients: Vec<Recipient>,
    pub subject: Option<String>,
}

/// Elements read at most to find the region (a large page fails closed).
pub const SEND_REGION_MAX_NODES: usize = 3000;
/// Ancestors walked at most from the focused field to its window.
pub const SEND_REGION_MAX_DEPTH: usize = 64;

/// Labels (normalized: no case, accents or punctuation) of recipient fields, FR and EN.
const TO_LABELS: [&str; 7] = [
    "to",
    "a",
    "to recipients",
    "recipients",
    "destinataire",
    "destinataires",
    "a destinataires",
];
const CC_LABELS: [&str; 4] = ["cc", "cc recipients", "copie", "destinataires en copie"];
const BCC_LABELS: [&str; 6] = [
    "bcc",
    "cci",
    "bcc recipients",
    "copie cachee",
    "destinataires en copie cachee",
    "cci destinataires",
];
const SUBJECT_LABELS: [&str; 3] = ["objet", "subject", "sujet"];
/// Roles a recipient chip (token) may have.
const CHIP_ROLES: [&str; 6] = [
    "AXStaticText",
    "AXButton",
    "AXGroup",
    "AXMenuItem",
    "AXLink",
    "AXCell",
];

fn labels(a: &AxAttrs) -> impl Iterator<Item = String> + '_ {
    [&a.title, &a.description, &a.placeholder, &a.labelled_by]
        .into_iter()
        .flatten()
        .map(|l| normalize_label(l))
}

fn is_text_input(a: &AxAttrs) -> bool {
    TEXT_INPUT_ROLES.contains(&a.role.as_str())
}

/// The recipient field `a` is, by its label.
pub fn recipient_field(a: &AxAttrs) -> Option<RecipientField> {
    if !is_text_input(a) {
        return None;
    }
    labels(a).find_map(|l| {
        let l = l.as_str();
        if TO_LABELS.contains(&l) {
            Some(RecipientField::To)
        } else if CC_LABELS.contains(&l) {
            Some(RecipientField::Cc)
        } else if BCC_LABELS.contains(&l) {
            Some(RecipientField::Bcc)
        } else {
            None
        }
    })
}

pub fn is_subject_field(a: &AxAttrs) -> bool {
    is_text_input(a) && labels(a).any(|l| SUBJECT_LABELS.contains(&l.as_str()))
}

fn one_line(text: &str) -> Option<String> {
    let t = text.split_whitespace().collect::<Vec<_>>().join(" ");
    (!t.is_empty()).then_some(t)
}

/// A node of a region, read once (no value).
struct Node {
    r: AxRef,
    parent: Option<usize>,
    attrs: AxAttrs,
}

/// Every element under `root` (itself excluded), depth first; `None` past the budget or on a
/// read error (fail closed).
fn scan(ax: &dyn AxSource, root: AxRef, budget: &mut usize) -> Option<Vec<Node>> {
    let mut nodes = Vec::new();
    let mut stack: Vec<(AxRef, Option<usize>)> = ax
        .children(root)
        .ok()?
        .into_iter()
        .rev()
        .map(|r| (r, None))
        .collect();
    while let Some((r, parent)) = stack.pop() {
        *budget = budget.checked_sub(1)?;
        let attrs = ax.attrs(r, false).ok()?;
        nodes.push(Node { r, parent, attrs });
        let i = nodes.len() - 1;
        let kids = ax.children(r).ok()?;
        stack.extend(kids.into_iter().rev().map(|k| (k, Some(i))));
    }
    Some(nodes)
}

/// A chip's remove button: a pressable button inside chip `chip` (never the chip itself)
/// with no element below it.
fn is_remove(nodes: &[Node], k: usize, chip: usize) -> bool {
    k != chip
        && within(nodes, k, chip)
        && nodes[k].attrs.role == "AXButton"
        && nodes[k].attrs.actions.iter().any(|a| a == "AXPress")
        && !nodes.iter().any(|n| n.parent == Some(k))
}

fn within(nodes: &[Node], mut i: usize, ancestor: usize) -> bool {
    loop {
        if i == ancestor {
            return true;
        }
        match nodes[i].parent {
            Some(p) => i = p,
            None => return false,
        }
    }
}

/// Text of a chip or header element: its title or description, else (static text only) its
/// value.
fn element_text(ax: &dyn AxSource, n: &Node) -> Option<String> {
    if let Some(t) = [&n.attrs.title, &n.attrs.description]
        .into_iter()
        .flatten()
        .find_map(|t| one_line(t))
    {
        return Some(t);
    }
    if n.attrs.role != "AXStaticText" {
        return None;
    }
    let a = ax.attrs(n.r, true).ok()?;
    if is_secure(&a) {
        return None;
    }
    a.value.as_deref().and_then(one_line)
}

/// What the region tells about the send.
pub(crate) enum Region {
    /// No recipient field and no header here: look further up.
    Nothing,
    /// A compose or chat region: `target_inside` when an element matches the send target;
    /// `recipients` `None` when none could be read.
    Found {
        target_inside: bool,
        recipients: Option<SendRecipients>,
    },
}

/// Reads the region under `root`. `target`: role and visible frame of the send target (a
/// button), `None` when the focused field itself sends (Enter); `visible` clips a live frame to
/// the window. `None`: unreadable (fail closed).
pub(crate) fn read_region(
    ax: &dyn AxSource,
    root: AxRef,
    target: Option<(&str, &Rect)>,
    visible: &dyn Fn(&Rect) -> Option<Rect>,
    same: &dyn Fn(&Rect, &Rect) -> bool,
    budget: &mut usize,
) -> Option<Region> {
    let nodes = scan(ax, root, budget)?;
    let fields: Vec<(usize, RecipientField)> = nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| !is_secure(&n.attrs))
        .filter_map(|(i, n)| recipient_field(&n.attrs).map(|f| (i, f)))
        .collect();
    let heading = nodes.iter().position(|n| n.attrs.role == "AXHeading");
    if fields.is_empty() && heading.is_none() {
        return Some(Region::Nothing);
    }
    let target_inside = target.is_none_or(|(role, frame)| {
        nodes.iter().any(|n| {
            n.attrs.role == role
                && n.attrs
                    .frame
                    .as_ref()
                    .and_then(visible)
                    .is_some_and(|v| same(&v, frame))
        })
    });
    Some(Region::Found {
        target_inside,
        recipients: recipients_of(ax, &nodes, &fields, heading),
    })
}

/// Recipients of a region: the chat header's name, else every chip and typed address of each
/// recipient field, and the subject. `None` when anything is unreadable or would be skipped.
fn recipients_of(
    ax: &dyn AxSource,
    nodes: &[Node],
    fields: &[(usize, RecipientField)],
    heading: Option<usize>,
) -> Option<SendRecipients> {
    let mut recipients = Vec::new();
    let mut push = |field, text: String| {
        if !recipients
            .iter()
            .any(|r: &Recipient| r.field == field && r.text == text)
        {
            recipients.push(Recipient { field, text });
        }
    };
    let mut subject = None;
    if fields.is_empty() {
        // Chat: the conversation's header name.
        let h = heading?;
        let text = element_text(ax, &nodes[h]).or_else(|| {
            (h + 1..nodes.len())
                .filter(|&i| within(nodes, i, h))
                .find_map(|i| element_text(ax, &nodes[i]))
        });
        if let Some(t) = text {
            push(RecipientField::Chat, t);
        }
    } else {
        for &(i, field) in fields {
            // Chips: the other direct children of the field's own row. Anything skipped or
            // unreadable makes the whole list unverifiable: a recipient never goes unseen.
            let row = nodes[i].parent?;
            let in_row = |j: usize| j != row && within(nodes, j, row);
            if (0..nodes.len()).any(|j| j != i && in_row(j) && is_text_input(&nodes[j].attrs)) {
                return None;
            }
            // The field's own label (its `AXTitleUIElement` text), shown once as static text.
            let label = nodes[i].attrs.labelled_by.as_deref().and_then(one_line);
            let mut label_seen = false;
            for j in (0..nodes.len()).filter(|&j| j != i && nodes[j].parent == Some(row)) {
                let chip = &nodes[j];
                if !CHIP_ROLES.contains(&chip.attrs.role.as_str()) {
                    return None;
                }
                let text = match element_text(ax, chip) {
                    Some(t) => t,
                    // A chip without its own text: its texts, without its remove button.
                    None => {
                        let mut parts = Vec::new();
                        for k in (j + 1..nodes.len()).filter(|&k| within(nodes, k, j)) {
                            let n = &nodes[k];
                            if is_remove(nodes, k, j) {
                                continue;
                            }
                            match n.attrs.role.as_str() {
                                "AXStaticText" => parts.push(element_text(ax, n)?),
                                // Layout or an avatar, with no text of its own.
                                "AXGroup" | "AXImage" if element_text(ax, n).is_none() => {}
                                _ => return None,
                            }
                        }
                        one_line(&parts.join(" "))?
                    }
                };
                if chip.attrs.role == "AXStaticText" && label.as_deref() == Some(text.as_str()) {
                    // Twice the label's text: which one is a contact cannot be told.
                    if label_seen {
                        return None;
                    }
                    label_seen = true;
                    continue;
                }
                push(field, text);
            }
            // Text typed in the field and not yet turned into a chip.
            let a = ax.attrs(nodes[i].r, true).ok()?;
            if is_secure(&a) || recipient_field(&a) != Some(field) {
                return None;
            }
            for part in a.value.as_deref().unwrap_or_default().split([',', ';']) {
                if let Some(t) = one_line(part) {
                    push(field, t);
                }
            }
        }
        if let Some(n) = nodes
            .iter()
            .find(|n| !is_secure(&n.attrs) && is_subject_field(&n.attrs))
        {
            let a = ax.attrs(n.r, true).ok()?;
            if !is_secure(&a) {
                subject = a.value.as_deref().and_then(one_line);
            }
        }
    }
    (!recipients.is_empty()).then_some(SendRecipients {
        recipients,
        subject,
    })
}
