//! Opening an address in the owner's default browser (trusted starts only: catalog
//! addresses and the owner's explicit `url`). The address is checked here before any OS
//! call; the model never gets this action.

use crate::privacy::{url_refusal, PrivacyRules};
use crate::{Result, ScreenError};

/// Longest address opened, in bytes.
pub const MAX_URL_BYTES: usize = 2048;
/// Longest query (`?…`, before any fragment) of an address opened, in bytes.
pub const MAX_QUERY_BYTES: usize = 512;

/// Catalog start addresses (`apps/brain/src/tasks/catalog.ts`, without a search): the only
/// ones the core opens without the owner's approval. Matched exactly, so no query or path
/// chosen by the brain can carry data out.
pub const CATALOG_START_URLS: &[&str] = &[
    "https://mail.google.com/mail/u/0/#inbox",
    "https://web.whatsapp.com/",
    "https://calendar.google.com/calendar/r/agenda",
    "https://www.youtube.com/",
];

/// `url` is a catalog start ([`CATALOG_START_URLS`]): opened without approval.
pub fn is_catalog_start(url: &str) -> bool {
    CATALOG_START_URLS.contains(&url)
}

/// Opens an address in the default browser, without any prompt.
pub trait UrlOpener: Send + Sync {
    fn open(&self, url: &str) -> Result<()>;
}

/// `url` may be opened: `https://host[:port]/…`, at most [`MAX_URL_BYTES`], no userinfo,
/// no whitespace, control character or backslash (parser differentials), a plain domain or
/// IPv4 host that is not local (private, loopback, link-local, `localhost`, `.local`), a query
/// of at most [`MAX_QUERY_BYTES`], and the page neither denied, refused by a sensitive rule nor
/// sensitive. Gives the address to open: the host in its ASCII (punycode) form, and the whole
/// address printable ASCII (`!`..`~`), so what the owner reads is exactly what opens (no
/// invisible, format or look-alike character).
pub(crate) fn check_open_url(url: &str, rules: &PrivacyRules) -> Result<String> {
    let invalid = |m: &str| Err(ScreenError::InvalidInput(m.to_string()));
    if url.is_empty() || url.len() > MAX_URL_BYTES {
        return invalid("adresse vide ou trop longue");
    }
    if url
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return invalid("caractère interdit dans l'adresse");
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return invalid("seules les adresses https sont ouvertes");
    };
    if !scheme.eq_ignore_ascii_case("https") {
        return invalid("seules les adresses https sont ouvertes");
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') {
        return invalid("adresse avec identifiants");
    }
    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    if port.is_some_and(|p| {
        !p.bytes().all(|b| b.is_ascii_digit()) || !matches!(p.parse::<u16>(), Ok(1..))
    }) {
        return invalid("port invalide");
    }
    if !valid_host(host) {
        return invalid("hôte invalide");
    }
    if is_local_host(host) {
        return invalid("adresse locale refusée");
    }
    let query = rest.split('#').next().unwrap_or("").split_once('?');
    if query.is_some_and(|(_, q)| q.len() > MAX_QUERY_BYTES) {
        return invalid("requête trop longue");
    }
    let ascii_host = idna::domain_to_ascii(host).unwrap_or_default();
    let opened = format!("{scheme}://{ascii_host}{}", &rest[host.len()..]);
    if !opened.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return invalid("caractère non ASCII dans l'adresse : encodez-le (%XX)");
    }
    match url_refusal(rules, &opened) {
        Some(reason) => Err(ScreenError::PrivacyRefused(reason)),
        None => Ok(opened),
    }
}

/// A host of the local network or the machine itself: private (RFC 1918), shared (CGNAT,
/// 100.64.0.0/10), loopback, link-local, "this network" (0.0.0.0/8), benchmarking
/// (198.18.0.0/15), multicast or broadcast IPv4, or a name under a local-only suffix
/// ([`LOCAL_SUFFIXES`]). `host` passed [`valid_host`] (no IPv6 literal, mapped ones included).
fn is_local_host(host: &str) -> bool {
    let ascii = idna::domain_to_ascii(host).unwrap_or_default();
    let ascii = ascii.trim_end_matches('.');
    if let Ok(ip) = ascii.parse::<std::net::Ipv4Addr>() {
        let [a, b, ..] = ip.octets();
        return ip.is_private()
            || ip.is_loopback()
            || ip.is_link_local()
            || ip.is_multicast()
            || ip.is_broadcast()
            || a == 0
            || (a == 100 && (64..128).contains(&b))
            || (a == 198 && (18..20).contains(&b));
    }
    LOCAL_SUFFIXES
        .iter()
        .any(|s| ascii == *s || ascii.ends_with(&format!(".{s}")))
}

/// Names that resolve only on the machine or the local network.
const LOCAL_SUFFIXES: [&str; 7] = [
    "localhost",
    "local",
    "internal",
    "lan",
    "home",
    "home.arpa",
    "localdomain",
];

/// A domain (internationalised names allowed) or a dotted-quad IPv4 address; no IPv6
/// literal, no percent-encoding, no empty label (one final dot allowed).
fn valid_host(host: &str) -> bool {
    if host.is_empty() || host.contains(['%', '[', ']']) {
        return false;
    }
    let Ok(ascii) = idna::domain_to_ascii(host) else {
        return false;
    };
    let ascii = ascii.strip_suffix('.').unwrap_or(&ascii);
    // Browsers read a host ending in a number as IPv4 (`2130706433`, `0x7f.0.0.1`,
    // `0177.0.0.1`, `127.1` are all 127.0.0.1): only the canonical form is compared to rules.
    let last = ascii.rsplit('.').next().unwrap_or("");
    let numeric =
        !last.is_empty() && last.bytes().all(|b| b.is_ascii_digit()) || last.starts_with("0x");
    if numeric {
        return ascii.parse::<std::net::Ipv4Addr>().is_ok();
    }
    !ascii.is_empty()
        && ascii.split('.').all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}
