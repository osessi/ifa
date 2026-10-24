//! Live notices from the macOS notification banners (step 5, Task 8). Pure parts: the banner
//! layout, one-time code detection and the owner's watch list. The system observer
//! ([`BannerWatch`]) is event-driven: no capture, no timer, no mouse.

use crate::calls::{BannerRead, BannerToken};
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
const CODE_WORDS: [&str; 31] = [
    "code",
    // « code » in other common languages (Code, codice, código, kod, код, κωδικός, コード, 码,
    // 코드).
    "código",
    "codigo",
    "codice",
    "kod",
    "код",
    "κωδικ",
    "コード",
    "码",
    "코드",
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

/// Characters that join digit groups of one chain (`123-456`, `482 913`, `48·29·13`).
fn is_digit_joiner(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '-' | '.'
                | '·'
                | '/'
                | '_'
                | ','
                | ':'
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

/// Currency signs and words that make a digit chain an amount (`25 000 FCFA`, `$1,250`).
const CURRENCIES: [&str; 10] = [
    "€", "$", "£", "eur", "euro", "euros", "usd", "fcfa", "cfa", "xof",
];

/// `before` ends, or `after` starts, with a currency (spaces skipped; words stand alone).
fn next_to_currency(before: &str, after: &str) -> bool {
    let (before, after) = (before.trim_end(), after.trim_start());
    CURRENCIES.iter().any(|c| {
        let alone = |rest: &str| !rest.chars().next().is_some_and(char::is_alphabetic);
        let pre = before
            .strip_suffix(c)
            .is_some_and(|r| alone(&r.chars().rev().collect::<String>()));
        let post = after.strip_prefix(c).is_some_and(alone);
        pre || post
    })
}

/// A digit chain in a benign format: a full date (`15.10.2026`, `15/10/2026`, `15-10-2026`,
/// `2026-10-15`), a time (`15:30`, `15:30:00`), a lone year 1900–2099, or an amount
/// (`12,50`, `1 234 567.50`, or thousands-grouped digits next to a currency).
fn benign_chain(groups: &[&str], seps: &[&str], currency: bool) -> bool {
    let lens: Vec<usize> = groups.iter().map(|g| g.chars().count()).collect();
    let same_sep = |set: &[&str]| seps.iter().all(|s| set.contains(s) && *s == seps[0]);
    let year =
        matches!(groups, [y] if lens[0] == 4 && (1900..=2099).contains(&y.parse().unwrap_or(0)));
    let date = groups.len() == 3
        && ((same_sep(&[".", "/", "-"])
            && (1..=2).contains(&lens[0])
            && (1..=2).contains(&lens[1])
            && lens[2] == 4)
            || (same_sep(&["-"]) && lens[0] == 4 && lens[1] == 2 && lens[2] == 2));
    let time = (2..=3).contains(&groups.len())
        && same_sep(&[":"])
        && (1..=2).contains(&lens[0])
        && lens[1..].iter().all(|l| *l == 2);
    // Integer part: one group, or 1 to 3 digits then groups of 3 joined by one separator.
    let thousands = |n: usize| {
        n == 1
            || ((1..=3).contains(&lens[0])
                && lens[1..n].iter().all(|l| *l == 3)
                && seps[..n - 1].iter().all(|s| [" ", ".", ","].contains(s)))
    };
    let n = groups.len();
    let decimal = n >= 2 && [".", ","].contains(&seps[n - 2]) && (1..=2).contains(&lens[n - 1]);
    let amount = (decimal && thousands(n - 1))
        || (currency && (thousands(n) || (decimal && thousands(n - 1))));
    year || date || time || amount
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

/// A one-time code, checked on [`fold_text`] (any Unicode digit counts, failing closed): a
/// [`CODE_WORDS`] word and 4 digits or more in total, however split; or, with no code word,
/// any chain of 4 digits or more (groups of any size joined by runs of separators) unless
/// [`benign_chain`] reads it as a date, a time, a year or an amount.
pub fn looks_like_code(s: &str) -> bool {
    let folded = fold_text(s);
    let lower = folded.to_lowercase();
    if CODE_WORDS.iter().any(|w| lower.contains(w)) {
        return folded.chars().filter(|c| c.is_numeric()).count() >= 4;
    }
    let chars: Vec<(usize, char)> = lower.char_indices().collect();
    let digit = |i: usize| chars.get(i).is_some_and(|(_, c)| c.is_numeric());
    let at = |i: usize| chars.get(i).map_or(lower.len(), |(b, _)| *b);
    let mut i = 0;
    while i < chars.len() {
        if !digit(i) {
            i += 1;
            continue;
        }
        let start = i;
        let (mut groups, mut seps) = (Vec::new(), Vec::new());
        loop {
            let g = i;
            while digit(i) {
                i += 1;
            }
            groups.push(&lower[at(g)..at(i)]);
            let mut j = i;
            while chars.get(j).is_some_and(|(_, c)| is_digit_joiner(*c)) {
                j += 1;
            }
            if j == i || !digit(j) {
                break;
            }
            seps.push(&lower[at(i)..at(j)]);
            i = j;
        }
        let total: usize = groups.iter().map(|g| g.chars().count()).sum();
        let currency = next_to_currency(&lower[..at(start)], &lower[at(i)..]);
        if total >= 4 && !benign_chain(&groups, &seps, currency) {
            return true;
        }
    }
    false
}

/// True when the banner's texts, app name included, taken together look like a one-time code.
pub fn banner_has_code(b: &Banner) -> bool {
    let text: Vec<&str> = [Some(b.app_name.as_str())]
        .into_iter()
        .chain([&b.title, &b.subtitle, &b.body].map(|t| t.as_deref()))
        .flatten()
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

/// `text` ([`fold_text`]) holds something a browser could read as an address: a scheme,
/// `www.`, `localhost`, a dot followed by two letters (`x.com`), or an IPv4 or IPv6 literal.
/// Fails closed: `ok.Merci` counts too.
fn has_host_like(text: &str) -> bool {
    let lower = fold_text(text).to_lowercase();
    if ["://", "www.", "localhost"]
        .iter()
        .any(|p| lower.contains(p))
    {
        return true;
    }
    let chars: Vec<char> = lower.chars().collect();
    let dotted_word = chars
        .windows(3)
        .any(|w| w[0] == '.' && w[1].is_alphabetic() && w[2].is_alphabetic());
    let ipv4 = lower
        .split(|c: char| !c.is_ascii_digit() && c != '.')
        .any(|p| {
            let parts: Vec<&str> = p.trim_matches('.').split('.').collect();
            parts.len() >= 4 && parts.iter().all(|n| !n.is_empty())
        });
    // `::1`, `fe80::1`, `2001:db8:0:0:0:0:0:1`; times such as `15:30:00` are not.
    let ipv6 = lower
        .split(|c: char| !c.is_ascii_hexdigit() && c != ':')
        .any(|p| {
            let colons = p.matches(':').count();
            p.contains(|c: char| c.is_ascii_digit())
                && (p.contains("::")
                    || colons >= 7
                    || (colons >= 2 && p.contains(|c: char| c.is_ascii_alphabetic())))
        });
    dotted_word || ipv4 || ipv6
}

/// Source of a watched banner. An app banner matches when its app name equals a rule name;
/// a browser banner (`from_browser`: the app resolves to a known browser) only when its
/// subtitle, the origin line the browser writes, is a rule host. Body text is never read as
/// an origin (the sender writes it), a browser with no recognised origin matches nothing, and
/// denied app names and Ifa itself never match. The origin must be a bare host (scheme, port
/// and trailing slash allowed; no userinfo, path or query). A browser banner whose title or
/// body holds anything URL- or host-like has an ambiguous origin (a page can write one): no
/// match. A banner holding a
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
    if from_browser && others.iter().any(|l| has_host_like(l) || ruled_host(l)) {
        return None;
    }
    let hit = |r: &&BannerWatchRule| {
        if !from_browser {
            return r.names.iter().any(|n| same(app, n));
        }
        let Some(origin) = b.subtitle.as_deref().map(fold_text) else {
            return false;
        };
        let origin = line_host(&origin);
        !origin.is_empty()
            && origin
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | ':'))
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

    /// As [`BannerWatch::start`], each banner with its pressable controls (incoming calls).
    /// By default a banner comes with none.
    fn start_reads(
        &self,
        on: Box<dyn Fn(BannerRead) + Send + Sync>,
        ended: Box<dyn Fn() + Send + Sync>,
    ) -> Result<WatchGuard> {
        self.start(Box::new(move |b| on(BannerRead::plain(b))), ended)
    }

    /// Presses control `control` of the read `token` (a call's accept or decline). The token
    /// lasts while the banner is on screen; after that, `StaleSnapshot`. Without Accessibility
    /// already granted, `PermissionMissing` (no prompt).
    fn press(&self, _token: BannerToken, _control: usize) -> Result<()> {
        Err(crate::ScreenError::Unsupported)
    }
}
