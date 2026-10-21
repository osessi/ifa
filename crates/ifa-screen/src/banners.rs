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
/// `[app, title, subtitle, body…]` (body lines joined); fewer than two texts is not a banner.
/// shortcut: layout assumed from macOS 14/15 banners, checked in the owner session
/// (`owner_banner_watch_reads_a_banner`); this is the one place to change it.
pub fn banner_from_texts(texts: &[String]) -> Option<Banner> {
    let texts: Vec<&str> = texts
        .iter()
        .map(|t| t.trim())
        .filter(|t| !t.is_empty())
        .collect();
    let (app, title, rest) = match texts.as_slice() {
        [app, title, rest @ ..] => (*app, *title, rest),
        _ => return None,
    };
    let (subtitle, body) = match rest {
        [] => (None, None),
        [body] => (None, Some(body.to_string())),
        [subtitle, body @ ..] => (Some(subtitle.to_string()), Some(body.join("\n"))),
    };
    Some(Banner {
        app_name: app.to_string(),
        title: Some(title.to_string()),
        subtitle,
        body,
    })
}

/// Words that mark a one-time code (case ignored).
const CODE_WORDS: [&str; 6] = [
    "code",
    "otp",
    "vérification",
    "verification",
    "mot de passe",
    "password",
];

/// A one-time code: a run of 4 to 8 digits, or `G-` and digits, in a text that also says
/// « code », « OTP », « vérification », « verification », « mot de passe » or « password ».
pub fn looks_like_code(s: &str) -> bool {
    let lower = s.to_lowercase();
    if !CODE_WORDS.iter().any(|w| lower.contains(w)) {
        return false;
    }
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if !chars[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && chars[i].is_ascii_digit() {
            i += 1;
        }
        let google = start >= 2 && chars[start - 1] == '-' && chars[start - 2] == 'G';
        if google || (4..=8).contains(&(i - start)) {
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

/// Source of a watched banner. An app banner matches when its app name equals a rule name;
/// a browser banner (`from_browser`: the app resolves to a known browser) only when its
/// subtitle, the origin line the browser writes, is a rule host. Body text is never read as
/// an origin (the sender writes it), a browser with no recognised origin matches nothing, and
/// denied app names and Ifa itself never match. When several rules match, the first wins: the
/// brain sends them strictest first (refuse > local > online).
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
pub trait BannerWatch: Send + Sync {
    fn start(&self, on: Box<dyn Fn(Banner) + Send + Sync>) -> Result<WatchGuard>;
}
