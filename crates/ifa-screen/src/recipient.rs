//! Who and what a standing send grant covers (step 5 Task 13), read the same way at creation
//! and on screen: a recipient (an exact email address or an exact chat name), and the exact
//! message text.

use crate::ax::AxNode;
use crate::send_to::{RecipientField, SendRecipients};

/// Longest folded identity, in chars.
pub const IDENTITY_MAX_CHARS: usize = 80;

/// Combining marks left by the decomposition (accents): dropped.
fn is_mark(c: char) -> bool {
    matches!(c as u32,
        0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F)
}

/// A display name as a plain identity: NFKD, lower case, accents, invisible, bidi and
/// zero-width characters removed, every other non-letter non-digit (emoji, symbols,
/// punctuation) a space, whitespace collapsed. `None` when empty or longer than
/// [`IDENTITY_MAX_CHARS`].
pub fn fold_identity(s: &str) -> Option<String> {
    let folded = fold(s);
    (!folded.is_empty() && folded.chars().count() <= IDENTITY_MAX_CHARS).then_some(folded)
}

fn fold(s: &str) -> String {
    let visible: String = s
        .chars()
        .filter(|c| !crate::risk::is_ignorable(*c))
        .collect();
    let decomposed = icu_normalizer::DecomposingNormalizerBorrowed::new_nfkd().normalize(&visible);
    let spaced: String = decomposed
        .chars()
        .filter(|c| !is_mark(*c))
        .flat_map(char::to_lowercase)
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect();
    spaced.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A message text as a grant compares it: NFC, trimmed.
pub fn grant_text(s: &str) -> String {
    icu_normalizer::ComposingNormalizerBorrowed::new_nfc()
        .normalize(s.trim())
        .into_owned()
}

/// An email address: the part in `<…>` when there is one, else the whole text; exactly one
/// `@`, no whitespace or control character, a dotted domain. The local part keeps its case
/// (it may matter), the domain is lower-cased. `None` when it does not parse cleanly.
pub fn email_address(text: &str) -> Option<String> {
    let t = text.trim();
    let addr = match (t.find('<'), t.rfind('>')) {
        (None, None) => t,
        (Some(open), Some(close))
            if close == t.len() - 1
                && t.matches('<').count() == 1
                && t.matches('>').count() == 1 =>
        {
            &t[open + 1..close]
        }
        _ => return None,
    };
    let (local, domain) = addr.split_once('@')?;
    let clean = |p: &str| {
        !p.is_empty()
            && !p.chars().any(|c| {
                c.is_whitespace()
                    || c.is_control()
                    || crate::risk::is_ignorable(c)
                    || "<>@,;\"\\".contains(c)
            })
    };
    let dotted = domain.split('.').count() >= 2 && domain.split('.').all(|l| !l.is_empty());
    (clean(local) && clean(domain) && dotted).then(|| format!("{local}@{}", domain.to_lowercase()))
}

/// What a standing grant binds a recipient to, from the name or address given at creation:
/// `mail:<address>` for an email address ([`email_address`]), else `chat:<name>`, the exact
/// name in NFC (trimmed), which must also fold to an identity ([`fold_identity`]). A chat's
/// shown name must match it exactly: « Maman » and « Maman. » are two recipients.
pub fn recipient_key(given: &str) -> Option<String> {
    if given.contains('@') {
        return email_address(given).map(|a| format!("mail:{a}"));
    }
    fold_identity(given)?;
    Some(format!("chat:{}", grant_text(given)))
}

/// The one recipient of a send as [`recipient_key`] reads it: a single chat name (`chat:`) or
/// a single To recipient that is an email address (`mail:`; no Cc or Bcc). Several, none, or
/// one that does not parse → `None` (fail closed).
pub fn recipient_identity(r: &SendRecipients) -> Option<String> {
    match r.recipients.as_slice() {
        [one] if one.field == RecipientField::To => {
            email_address(&one.text).map(|a| format!("mail:{a}"))
        }
        [one] if one.field == RecipientField::Chat && !one.text.contains('@') => {
            recipient_key(&one.text)
        }
        _ => None,
    }
}

/// Places on screen showing `identity` (folded) as a whole name or the start of a longer one:
/// matching nodes whose frames overlap count once (a row and its text, a header and its text).
/// More than two (the open chat's header and its own row) means another chat or contact with
/// that name is visible, and a grant must not tell them apart.
pub fn name_groups(nodes: &[AxNode], identity: &str) -> usize {
    let shows = |n: &AxNode| {
        std::iter::once(&n.label)
            .chain(&n.alt_labels)
            .chain(n.value.iter())
            // A long row label may start with the name: its start is enough.
            .map(|t| fold(&t.chars().take(4 * IDENTITY_MAX_CHARS).collect::<String>()))
            .any(|t| t == identity || t.starts_with(&format!("{identity} ")))
    };
    let frames: Vec<_> = nodes.iter().filter(|n| shows(n)).map(|n| n.frame).collect();
    // Union of overlapping frames (few matches: quadratic is fine).
    let mut group: Vec<usize> = (0..frames.len()).collect();
    fn root(group: &[usize], mut i: usize) -> usize {
        while group[i] != i {
            i = group[i];
        }
        i
    }
    for i in 0..frames.len() {
        for j in 0..i {
            if overlap(&frames[i], &frames[j]) {
                let (a, b) = (root(&group, i), root(&group, j));
                group[a] = b;
            }
        }
    }
    (0..frames.len()).filter(|&i| root(&group, i) == i).count()
}

fn overlap(a: &crate::types::Rect, b: &crate::types::Rect) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}
