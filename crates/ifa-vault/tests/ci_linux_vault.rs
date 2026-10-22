//! Linux CI: the Secret Service probe and a round trip through a real keyring. Runs only where
//! the job started an unlocked gnome-keyring with a throwaway password (`IFA_CI_KEYRING=1`).
#![cfg(target_os = "linux")]

use ifa_vault::{os_vault, vault_available, Vault};

#[test]
fn keyring_available_and_round_trips() {
    if std::env::var_os("IFA_CI_KEYRING").is_none() {
        return;
    }
    assert_eq!(vault_available(), Ok(()));
    let v = os_vault("ifa-ci");
    let value: Vec<u8> = (0..6_000).map(|i| (i % 251) as u8).collect();
    v.set("ci-token", &value).unwrap();
    let back = v.get("ci-token");
    v.delete("ci-token").unwrap();
    assert_eq!(back.unwrap(), Some(value));
}
