//! Opening an address in the owner's default browser (trusted starts only: catalog
//! addresses and the owner's explicit `url`). The address is checked here before any OS
//! call; the model never gets this action.

use crate::privacy::{url_refusal, PrivacyRules};
use crate::{Result, ScreenError};

/// Longest address opened, in bytes.
pub const MAX_URL_BYTES: usize = 2048;

/// Opens an address in the default browser, without any prompt.
pub trait UrlOpener: Send + Sync {
    fn open(&self, url: &str) -> Result<()>;
}

/// `url` may be opened: `https://host[:port]/…`, at most [`MAX_URL_BYTES`], no userinfo,
/// no whitespace, control character or backslash (parser differentials), a plain domain or
/// IPv4 host, and the page neither denied, refused by a sensitive rule nor sensitive.
pub(crate) fn check_open_url(url: &str, rules: &PrivacyRules) -> Result<()> {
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
    if port.is_some_and(|p| p.is_empty() || p.len() > 5 || !p.bytes().all(|b| b.is_ascii_digit())) {
        return invalid("port invalide");
    }
    if !valid_host(host) {
        return invalid("hôte invalide");
    }
    match url_refusal(rules, url) {
        Some(reason) => Err(ScreenError::PrivacyRefused(reason)),
        None => Ok(()),
    }
}

/// A domain (internationalised names allowed) or an IPv4 address; no IPv6 literal, no
/// percent-encoding, no empty label (one final dot allowed).
fn valid_host(host: &str) -> bool {
    if host.is_empty() || host.contains(['%', '[', ']']) {
        return false;
    }
    let Ok(ascii) = idna::domain_to_ascii(host) else {
        return false;
    };
    let ascii = ascii.strip_suffix('.').unwrap_or(&ascii);
    !ascii.is_empty()
        && ascii.split('.').all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}
