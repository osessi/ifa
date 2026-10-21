//! Live notices from the macOS notification banners (step 5, Task 8). Pure parts: the banner
//! layout, one-time code detection and the owner's watch list. The system observer
//! ([`BannerWatch`]) is event-driven: no capture, no timer, no mouse.

use crate::interrupt::WatchGuard;
use crate::privacy::host_matches;
use crate::Result;

/// Ifa's own app name: its banners never match.
pub const IFA_APP_NAME: &str = "Ifa";
/// Most static texts read from one banner.
pub const BANNER_MAX_TEXTS: usize = 40;
/// Longest time spent reading one banner, in milliseconds.
pub const BANNER_READ_BUDGET_MS: u64 = 200;

/// One notification banner as read from the accessibility tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Banner {
    pub app_name: String,
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub body: Option<String>,
}

/// Banner from its static texts, in tree order. The layout is `[app, title, body]` or
/// `[app, title, subtitle, body…]` (body lines joined). Slots stay positional: an empty title
/// is `None`, never filled by the next text, so the origin line cannot shift. No app name, or
/// nothing after it, is not a banner.
/// shortcut: layout assumed from macOS 14/15 banners, checked in the owner session
/// (`owner_banner_watch_reads_a_banner`); this is the one place to change it.
pub fn banner_from_texts(texts: &[String]) -> Option<Banner> {
    let texts: Vec<&str> = texts.iter().map(|t| t.trim()).collect();
    let slot = |t: &str| (!t.is_empty()).then(|| t.to_string());
    let (app, title, rest) = match texts.as_slice() {
        [app, title, rest @ ..] if !app.is_empty() => (*app, slot(title), rest),
        _ => return None,
    };
    let (subtitle, body) = match rest {
        [] => (None, None),
        [body] => (None, slot(body)),
        [subtitle, body @ ..] => {
            let lines: Vec<&str> = body.iter().copied().filter(|t| !t.is_empty()).collect();
            (slot(subtitle), slot(&lines.join("\n")))
        }
    };
    if title.is_none() && subtitle.is_none() && body.is_none() {
        return None;
    }
    Some(Banner {
        app_name: app.to_string(),
        title,
        subtitle,
        body,
    })
}

/// Most static texts one notification can have; a group with more is several merged.
pub const BANNER_MAX_GROUP_TEXTS: usize = 6;

/// Banners of one Notification Center window. `groups` holds the texts of each notification
/// element (one per notification); when there is any, texts outside them (`loose`) belong to
/// no notification and are dropped. With no group, the whole window is one banner. A group
/// with more than [`BANNER_MAX_GROUP_TEXTS`] texts cannot be one notification: dropped, never
/// merged into another app's body.
pub fn banners_from_window(loose: &[String], groups: &[Vec<String>]) -> Vec<Banner> {
    let one = |t: &[String]| {
        (t.len() <= BANNER_MAX_GROUP_TEXTS)
            .then(|| banner_from_texts(t))
            .flatten()
    };
    if groups.is_empty() {
        return one(loose).into_iter().collect();
    }
    groups.iter().filter_map(|g| one(g)).collect()
}

/// Words that mark a one-time code, matched on [`fold_text`] lowercase (`verif` covers
/// verification and verify; extending the list fails closed).
const CODE_WORDS: [&str; 22] = [
    "code",
    "otp",
    "pin",
    "passcode",
    "password",
    "mot de passe",
    "verif",
    "vérif",
    "connexion",
    "login",
    "log in",
    "sign-in",
    "sign in",
    "signin",
    "authenti",
    "2fa",
    "confirm",
    "sécurité",
    "securite",
    "security",
    "token",
    "jeton",
];

/// Characters that join digit groups of one code (`123-456`, `482 913`, `48·29·13`).
fn is_digit_joiner(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '-' | '.'
                | '·'
                | '/'
                | '_'
                | ','
                | '‐'
                | '‑'
                | '‒'
                | '–'
                | '—'
                | '−'
                | '•'
                | '∙'
                | '・'
        )
}

/// Text as the check sees it: invisible and format characters dropped, control characters
/// (line breaks) turned into spaces, then NFKC (fullwidth and styled letters and digits
/// become ASCII).
pub fn fold_text(s: &str) -> String {
    let visible: String = s
        .chars()
        .filter(|c| !crate::risk::is_ignorable(*c))
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    icu_normalizer::ComposingNormalizerBorrowed::new_nfkc()
        .normalize(&visible)
        .into_owned()
}

/// A one-time code: 4 to 8 digits in up to 3 groups joined by one separator (`482913`,
/// `123-456`, `482 913`), or `G-` and digits, in a text that also has a [`CODE_WORDS`] word.
/// Checked on [`fold_text`]; any Unicode digit counts (Arabic-Indic too), failing closed.
pub fn looks_like_code(s: &str) -> bool {
    let folded = fold_text(s);
    let lower = folded.to_lowercase();
    if !CODE_WORDS.iter().any(|w| lower.contains(w)) {
        return false;
    }
    let chars: Vec<char> = folded.chars().collect();
    let digit = |i: usize| chars.get(i).is_some_and(|c| c.is_numeric());
    let mut i = 0;
    while i < chars.len() {
        if !digit(i) {
            i += 1;
            continue;
        }
        if i >= 2 && chars[i - 1] == '-' && chars[i - 2].eq_ignore_ascii_case(&'g') {
            return true;
        }
        // Lengths of the digit groups of one chain.
        let mut groups = Vec::new();
        loop {
            let start = i;
            while digit(i) {
                i += 1;
            }
            groups.push(i - start);
            if chars.get(i).is_some_and(|c| is_digit_joiner(*c)) && digit(i + 1) {
                i += 1;
            } else {
                break;
            }
        }
        let code = (0..groups.len()).any(|a| {
            (a + 1..=(a + 3).min(groups.len()))
                .any(|b| (4..=8).contains(&groups[a..b].iter().sum::<usize>()))
        });
        if code {
            return true;
        }
    }
    false
}

/// True when the banner's texts, taken together, look like a one-time code.
pub fn banner_has_code(b: &Banner) -> bool {
    let text: Vec<&str> = [&b.title, &b.subtitle, &b.body]
        .iter()
        .filter_map(|t| t.as_deref())
        .collect();
    looks_like_code(&text.join("\n"))
}

/// A source the owner watches: banners from an app named `names`, or a browser banner from
/// one of `hosts` (subdomains too).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BannerWatchRule {
    pub source: String,
    pub names: Vec<String>,
    pub hosts: Vec<String>,
}

/// Host written in a banner line (`mail.google.com`, `https://mail.google.com/`).
fn line_host(line: &str) -> &str {
    let line = line.trim();
    let line = line
        .strip_prefix("https://")
        .or_else(|| line.strip_prefix("http://"))
        .unwrap_or(line);
    line.trim_end_matches('/')
}

/// `line` reads as a bare host (`evil.example`, `https://mail.google.com/`): two labels or
/// more of letters, digits or `-`, the last one letters only.
fn is_bare_host(line: &str) -> bool {
    let host = line_host(line);
    let labels: Vec<&str> = host.split('.').collect();
    labels.len() >= 2
        && labels
            .iter()
            .all(|l| !l.is_empty() && l.chars().all(|c| c.is_alphanumeric() || c == '-'))
        && labels
            .last()
            .is_some_and(|l| l.chars().count() >= 2 && l.chars().all(char::is_alphabetic))
}

/// Source of a watched banner. An app banner matches when its app name equals a rule name;
/// a browser banner (`from_browser`: the app resolves to a known browser) only when its
/// subtitle, the origin line the browser writes, is a rule host. Body text is never read as
/// an origin (the sender writes it), a browser with no recognised origin matches nothing, and
/// denied app names and Ifa itself never match. A browser banner whose title or a body line is
/// also a host has an ambiguous origin (a page can write one): no match. A banner holding a
/// rule's app name besides its own may hold another app's notification: no match. When several
/// rules match, the first wins: the brain sends them strictest first (refuse > local > online).
pub fn match_banner(
    b: &Banner,
    rules: &[BannerWatchRule],
    denied_names: &[String],
    from_browser: bool,
) -> Option<String> {
    let app = b.app_name.trim();
    let same = |a: &str, n: &str| a.to_lowercase() == n.trim().to_lowercase();
    if app.is_empty() || same(app, IFA_APP_NAME) || denied_names.iter().any(|d| same(app, d)) {
        return None;
    }
    let others: Vec<&str> = [&b.title, &b.body]
        .into_iter()
        .chain((!from_browser).then_some(&b.subtitle))
        .filter_map(|t| t.as_deref())
        .flat_map(str::lines)
        .map(str::trim)
        .collect();
    let named =
        |l: &str| same(l, IFA_APP_NAME) || rules.iter().flat_map(|r| &r.names).any(|n| same(l, n));
    if others.iter().any(|l| named(l)) {
        return None;
    }
    let ruled_host = |l: &str| {
        rules
            .iter()
            .flat_map(|r| &r.hosts)
            .any(|h| host_matches(line_host(l), h))
    };
    if from_browser && others.iter().any(|l| is_bare_host(l) || ruled_host(l)) {
        return None;
    }
    let hit = |r: &&BannerWatchRule| {
        if !from_browser {
            return r.names.iter().any(|n| same(app, n));
        }
        let Some(origin) = b.subtitle.as_deref().map(line_host) else {
            return false;
        };
        !origin.is_empty()
            && !origin.contains(char::is_whitespace)
            && r.hosts.iter().any(|h| host_matches(origin, h))
    };
    rules.iter().find(hit).map(|r| r.source.clone())
}

/// Observer of the notification banners. `on` is called on the observer's own thread for
/// each new banner; it must be quick. Nothing observes outside `start` .. guard drop; without
/// Accessibility already granted, `PermissionMissing` and nothing is created (no prompt).
/// `ended` is called once, on that thread, when the observer stops on its own (Notification
/// Center ended or its observation was lost); never after the guard drop.
pub trait BannerWatch: Send + Sync {
    fn start(
        &self,
        on: Box<dyn Fn(Banner) + Send + Sync>,
        ended: Box<dyn Fn() + Send + Sync>,
    ) -> Result<WatchGuard>;
}
