//! Windows CI: large secrets round-trip through the real Credential Manager (runner user,
//! service `ifa-ci`; entries deleted after). No prompt: Credential Manager never asks. Run by
//! the Windows CI job only: `IFA_CI_VAULT=1 cargo test -p ifa-vault -- --ignored`.
#![cfg(windows)]

use ifa_vault::{ChunkedVault, KeyringVault, Vault, WINDOWS_MAX_SECRET};

#[test]
#[ignore = "writes to the real Credential Manager: CI only (IFA_CI_VAULT=1, --ignored)"]
fn large_secrets_round_trip_in_credential_manager() {
    // An accidental `--ignored` run on a developer's machine stops here, before any write.
    assert_eq!(std::env::var("IFA_CI_VAULT").as_deref(), Ok("1"), "CI only");
    let v = ChunkedVault::new(KeyringVault::with_service("ifa-ci"), WINDOWS_MAX_SECRET);
    // A voice profile (~7 KB) and a 6 KB token.
    for (name, len) in [
        ("ci-voiceprint", 7_000),
        ("ci-token", 6_000),
        ("ci-small", 100),
    ] {
        let value: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
        v.set(name, &value).unwrap();
        let back = v.get(name);
        v.delete(name).unwrap();
        assert_eq!(back.unwrap(), Some(value), "{name}");
        assert_eq!(v.get(name).unwrap(), None, "{name} deleted");
    }
}
