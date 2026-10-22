//! Linux CI: the Secret Service probe and a round trip through a real keyring. Run by the job
//! that starts an unlocked gnome-keyring with a throwaway password:
//! `IFA_CI_KEYRING=1 cargo test -p ifa-vault -- --ignored` (a missing keyring then fails).
#![cfg(target_os = "linux")]

use ifa_vault::{os_vault, vault_available, Vault};

#[test]
#[ignore = "writes to the real keyring: CI only (IFA_CI_KEYRING=1, --ignored)"]
fn keyring_available_and_round_trips() {
    assert_eq!(
        std::env::var("IFA_CI_KEYRING").as_deref(),
        Ok("1"),
        "CI only"
    );
    assert_eq!(vault_available(), Ok(()));
    let v = os_vault("ifa-ci");
    let value: Vec<u8> = (0..6_000).map(|i| (i % 251) as u8).collect();
    v.set("ci-token", &value).unwrap();
    let back = v.get("ci-token");
    v.delete("ci-token").unwrap();
    assert_eq!(back.unwrap(), Some(value));
}
