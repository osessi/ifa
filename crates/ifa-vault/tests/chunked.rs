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

/// The part entries of `name` present in `raw`, in either generation or the first format.
fn parts(raw: &Shared, name: &str) -> Vec<String> {
    ["", "a", "b"]
        .iter()
        .flat_map(|g| (1..=10).map(move |i| format!("{name}#{g}{i}")))
        .filter(|n| raw.get(n).unwrap().is_some())
        .collect()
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
    assert!(parts(&raw, "token").is_empty());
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
    let names = parts(&raw, VOICEPRINT_ENTRY);
    assert_eq!(names.len(), 3, "{names:?}");
    for n in names {
        assert!(raw.get(&n).unwrap().unwrap().len() <= WINDOWS_MAX_SECRET);
    }
    assert!(raw.get(VOICEPRINT_ENTRY).unwrap().unwrap().len() <= WINDOWS_MAX_SECRET);
}

#[test]
fn chunk_missing_is_error_not_partial() {
    let (v, raw) = vault();
    v.set("token", &bytes(6_000)).unwrap();
    raw.delete(&parts(&raw, "token")[1]).unwrap();
    assert_eq!(v.get("token"), corrupt());
}

#[test]
fn hash_mismatch_is_error() {
    let (v, raw) = vault();
    v.set("token", &bytes(6_000)).unwrap();
    let third = parts(&raw, "token")[2].clone();
    let mut part = raw.get(&third).unwrap().unwrap();
    part[0] ^= 1;
    raw.set(&third, &part).unwrap();
    assert_eq!(v.get("token"), corrupt());
    // A truncated part too.
    raw.set(&third, &part[1..]).unwrap();
    assert_eq!(v.get("token"), corrupt());
}

#[test]
fn rewrite_shorter_deletes_stale_chunks() {
    let (v, raw) = vault();
    v.set("token", &bytes(9_000)).unwrap();
    assert_eq!(parts(&raw, "token").len(), 4);
    v.set("token", &bytes(5_000)).unwrap();
    assert_eq!(v.get("token").unwrap(), Some(bytes(5_000)));
    assert_eq!(parts(&raw, "token").len(), 3);
    v.set("token", b"short").unwrap();
    assert_eq!(v.get("token").unwrap(), Some(b"short".to_vec()));
    assert!(parts(&raw, "token").is_empty());
}

#[test]
fn delete_removes_all_parts() {
    let (v, raw) = vault();
    v.set("token", &bytes(7_000)).unwrap();
    v.delete("token").unwrap();
    assert_eq!(raw.get("token").unwrap(), None);
    assert!(parts(&raw, "token").is_empty());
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

/// Fails every `set` after the first `ok` ones (a Credential Manager error, or a crash).
struct FailAfter {
    raw: Shared,
    ok: std::sync::atomic::AtomicUsize,
}

impl Vault for FailAfter {
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>, VaultError> {
        self.raw.get(name)
    }
    fn set(&self, name: &str, value: &[u8]) -> Result<(), VaultError> {
        use std::sync::atomic::Ordering;
        let left = self.ok.load(Ordering::SeqCst);
        if left == 0 {
            return Err(VaultError::Backend("injected failure".into()));
        }
        self.ok.store(left - 1, Ordering::SeqCst);
        self.raw.set(name, value)
    }
    fn delete(&self, name: &str) -> Result<(), VaultError> {
        self.raw.delete(name)
    }
}

fn failing_after(raw: &Shared, ok: usize) -> ChunkedVault<FailAfter> {
    ChunkedVault::new(
        FailAfter {
            raw: raw.clone(),
            ok: ok.into(),
        },
        WINDOWS_MAX_SECRET,
    )
}

#[test]
fn interrupted_rewrite_keeps_old_value() {
    for old in [bytes(7_000), b"short old".to_vec()] {
        for fail_at in 0..4 {
            let (v, raw) = vault();
            v.set("token", &old).unwrap();
            // The new value needs 3 parts and a header: fail before the header is written.
            let w = failing_after(&raw, fail_at);
            assert!(w.set("token", &bytes(6_500)).is_err(), "fail at {fail_at}");
            assert_eq!(
                v.get("token").unwrap(),
                Some(old.clone()),
                "fail at {fail_at}"
            );
            // A later full write succeeds and leaves no part of the failed attempt behind.
            v.set("token", b"new").unwrap();
            assert_eq!(v.get("token").unwrap(), Some(b"new".to_vec()));
            let left = parts(&raw, "token");
            assert!(left.is_empty(), "fail at {fail_at}: {left:?}");
        }
    }
}

#[test]
fn rewrites_alternate_and_legacy_header_still_reads() {
    let (v, raw) = vault();
    for n in [6_000, 9_000, 3_000, 7_000] {
        v.set("token", &bytes(n)).unwrap();
        assert_eq!(v.get("token").unwrap(), Some(bytes(n)));
    }
    v.delete("token").unwrap();
    // The first format: `IFACHUNK1`, parts `name#1…`.
    let value = bytes(5_000);
    let parts: Vec<&[u8]> = value.chunks(WINDOWS_MAX_SECRET).collect();
    for (i, p) in parts.iter().enumerate() {
        raw.set(&format!("old#{}", i + 1), p).unwrap();
    }
    use sha2::Digest;
    let mut header = b"IFACHUNK1".to_vec();
    header.extend((parts.len() as u16).to_be_bytes());
    header.extend(sha2::Sha256::digest(&value));
    raw.set("old", &header).unwrap();
    assert_eq!(v.get("old").unwrap(), Some(value));
    v.set("old", &bytes(6_000)).unwrap();
    assert_eq!(v.get("old").unwrap(), Some(bytes(6_000)));
    assert_eq!(raw.get("old#1").unwrap(), None, "legacy parts cleaned");
    v.delete("old").unwrap();
    for s in ["", "#1", "#a1", "#b1"] {
        assert_eq!(raw.get(&format!("old{s}")).unwrap(), None, "{s}");
    }
}

#[test]
fn malformed_header_is_corrupt_not_a_secret() {
    let (v, raw) = vault();
    for stored in [&b"IFACHUNK2a"[..], b"IFACHUNK3 future format", b"IFACHUNK"] {
        raw.set("token", stored).unwrap();
        assert_eq!(v.get("token"), corrupt(), "{stored:?}");
    }
}

/// Fails every `delete`: the sweep after a switch cannot run.
struct NoDelete(Shared);

impl Vault for NoDelete {
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>, VaultError> {
        self.0.get(name)
    }
    fn set(&self, name: &str, value: &[u8]) -> Result<(), VaultError> {
        self.0.set(name, value)
    }
    fn delete(&self, _name: &str) -> Result<(), VaultError> {
        Err(VaultError::Backend("injected failure".into()))
    }
}

#[test]
fn committed_write_is_ok_even_if_cleanup_fails() {
    let (v, raw) = vault();
    v.set("token", &bytes(7_000)).unwrap();
    let w = ChunkedVault::new(NoDelete(raw.clone()), WINDOWS_MAX_SECRET);
    // The new value is live once its header is written: the stale parts wait for the next write.
    assert_eq!(w.set("token", &bytes(6_000)), Ok(()));
    assert_eq!(v.get("token").unwrap(), Some(bytes(6_000)));
    assert_eq!(w.set("token", b"plain"), Ok(()));
    assert_eq!(v.get("token").unwrap(), Some(b"plain".to_vec()));
    v.set("token", b"x").unwrap();
    assert!(parts(&raw, "token").is_empty());
}
