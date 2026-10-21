//! PKCE (RFC 7636, S256 only) and the `state` value of a sign-in.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use rand::{rngs::OsRng, RngCore};
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, Zeroizing};

fn random_b64(len: usize) -> Zeroizing<String> {
    let mut bytes = vec![0u8; len];
    OsRng.fill_bytes(&mut bytes);
    let out = Zeroizing::new(URL_SAFE_NO_PAD.encode(&bytes));
    bytes.zeroize();
    out
}

/// A code verifier: 64 random bytes, base64url (86 characters).
pub fn verifier() -> Zeroizing<String> {
    random_b64(64)
}

/// The `state` of one sign-in: 32 random bytes, base64url.
pub fn state() -> Zeroizing<String> {
    random_b64(32)
}

/// S256 challenge of a verifier: base64url(sha256(verifier)), no padding.
pub fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}
