//! Chunked secrets (Windows Credential Manager's size limit) and the keyring availability
//! verdict, on an in-memory vault: no OS vault is touched.

use std::sync::Arc;

use ifa_vault::{
    credential_entry, custom_provider_key_entry, module_secret_entry, provider_key_entry,
    send_grant_entry, service_verdict, ChunkedVault, MemoryVault, ServiceState, Vault, VaultError,
    PROVIDERS, VOICEPRINT_ENTRY, WINDOWS_MAX_SECRET,
};

/// A shared in-memory vault, so a test sees the raw entries under the chunked one.
#[derive(Clone, Default)]
struct Shared(Arc<MemoryVault>);

impl Vault for Shared {
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>, VaultError> {
        self.0.get(name)
    }
    fn set(&self, name: &str, value: &[u8]) -> Result<(), VaultError> {
        self.0.set(name, value)
    }
    fn delete(&self, name: &str) -> Result<(), VaultError> {
        self.0.delete(name)
    }
}

fn vault() -> (ChunkedVault<Shared>, Shared) {
    let raw = Shared::default();
    (ChunkedVault::new(raw.clone(), WINDOWS_MAX_SECRET), raw)
}

fn bytes(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i * 31 % 251) as u8).collect()
}

fn corrupt() -> Result<Option<Vec<u8>>, VaultError> {
    Err(VaultError::Backend("corrupt chunked secret".into()))
}

#[test]
fn small_value_stored_plain() {
    let (v, raw) = vault();
    let value = bytes(WINDOWS_MAX_SECRET);
    v.set("token", &value).unwrap();
    assert_eq!(raw.get("token").unwrap(), Some(value.clone()));
    assert_eq!(raw.get("token#1").unwrap(), None);
    assert_eq!(v.get("token").unwrap(), Some(value));
    assert_eq!(v.get("absent").unwrap(), None);
    // A short value that looks like a header still reads back as itself.
    let tricky = [b"IFACHUNK1".as_slice(), &[0, 1], &[0u8; 32]].concat();
    v.set("tricky", &tricky).unwrap();
    assert_eq!(v.get("tricky").unwrap(), Some(tricky));
    v.set("empty", b"").unwrap();
    assert_eq!(v.get("empty").unwrap(), Some(Vec::new()));
}

#[test]
fn chunked_round_trip_over_limit() {
    let (v, raw) = vault();
    let value = bytes(7_000);
    v.set(VOICEPRINT_ENTRY, &value).unwrap();
    assert_eq!(v.get(VOICEPRINT_ENTRY).unwrap(), Some(value));
    for i in 1..=3 {
        let part = raw
            .get(&format!("{VOICEPRINT_ENTRY}#{i}"))
            .unwrap()
            .unwrap();
        assert!(part.len() <= WINDOWS_MAX_SECRET);
    }
    assert_eq!(raw.get(&format!("{VOICEPRINT_ENTRY}#4")).unwrap(), None);
    assert!(raw.get(VOICEPRINT_ENTRY).unwrap().unwrap().len() <= WINDOWS_MAX_SECRET);
}

#[test]
fn chunk_missing_is_error_not_partial() {
    let (v, raw) = vault();
    v.set("token", &bytes(6_000)).unwrap();
    raw.delete("token#2").unwrap();
    assert_eq!(v.get("token"), corrupt());
}

#[test]
fn hash_mismatch_is_error() {
    let (v, raw) = vault();
    v.set("token", &bytes(6_000)).unwrap();
    let mut part = raw.get("token#3").unwrap().unwrap();
    part[0] ^= 1;
    raw.set("token#3", &part).unwrap();
    assert_eq!(v.get("token"), corrupt());
    // A truncated part too.
    raw.set("token#3", &part[1..]).unwrap();
    assert_eq!(v.get("token"), corrupt());
}

#[test]
fn rewrite_shorter_deletes_stale_chunks() {
    let (v, raw) = vault();
    v.set("token", &bytes(9_000)).unwrap();
    assert!(raw.get("token#4").unwrap().is_some());
    v.set("token", &bytes(5_000)).unwrap();
    assert_eq!(v.get("token").unwrap(), Some(bytes(5_000)));
    assert!(raw.get("token#3").unwrap().is_some());
    assert_eq!(raw.get("token#4").unwrap(), None);
    v.set("token", b"short").unwrap();
    assert_eq!(v.get("token").unwrap(), Some(b"short".to_vec()));
    for i in 1..=4 {
        assert_eq!(raw.get(&format!("token#{i}")).unwrap(), None, "part {i}");
    }
}

#[test]
fn delete_removes_all_parts() {
    let (v, raw) = vault();
    v.set("token", &bytes(7_000)).unwrap();
    v.delete("token").unwrap();
    for name in ["token", "token#1", "token#2", "token#3"] {
        assert_eq!(raw.get(name).unwrap(), None, "{name}");
    }
    assert_eq!(v.delete("token"), Ok(()), "absent = Ok");
    v.set("plain", b"x").unwrap();
    v.delete("plain").unwrap();
    assert_eq!(raw.get("plain").unwrap(), None);
}

#[test]
fn name_with_hash_suffix_cannot_collide() {
    let (v, _) = vault();
    for name in ["x#1", "token#", "#"] {
        assert!(v.set(name, b"1").is_err(), "{name}");
        assert!(v.get(name).is_err(), "{name}");
        assert!(v.delete(name).is_err(), "{name}");
    }
    // No entry the core builds can contain '#'.
    let mut names: Vec<String> = PROVIDERS
        .iter()
        .filter_map(|p| provider_key_entry(p))
        .collect();
    names.push(VOICEPRINT_ENTRY.to_string());
    names.push("db-key".to_string());
    assert!(names.iter().all(|n| !n.contains('#')), "{names:?}");
    assert_eq!(provider_key_entry("x#1"), None);
    assert_eq!(custom_provider_key_entry("x#1"), None);
    assert_eq!(module_secret_entry("mail", "X#1"), None);
    assert_eq!(module_secret_entry("ma#l", "X"), None);
    assert_eq!(send_grant_entry("x#1"), None);
    assert_eq!(credential_entry("site#1.fr", "a"), None);
    // The account is hashed: a '#' in it never reaches the name.
    assert!(!credential_entry("site.fr", "a#1").unwrap().contains('#'));
}

#[test]
fn no_secret_service_explains() {
    let err = service_verdict(ServiceState::Missing).unwrap_err();
    assert_eq!(err, VaultError::Unavailable);
    let text = err.to_string();
    assert!(
        text.contains("Trousseau GNOME") && text.contains("KWallet"),
        "{text}"
    );
    assert!(text.contains("redémarrez Ifa"), "{text}");
    assert_eq!(
        service_verdict(ServiceState::Locked),
        Err(VaultError::Locked)
    );
    assert_eq!(service_verdict(ServiceState::Unlocked), Ok(()));
    // Off Linux the OS vault is always there; the Linux CI job checks a real bus.
    #[cfg(not(target_os = "linux"))]
    assert_eq!(ifa_vault::vault_available(), Ok(()));
}
