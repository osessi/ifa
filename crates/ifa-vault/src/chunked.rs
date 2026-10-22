//! Secrets larger than one vault entry holds (Windows Credential Manager: 2 560 bytes), split
//! over several entries with an integrity check: a value is read whole or not at all, and a
//! failed or interrupted rewrite leaves the previous value readable.

use sha2::{Digest, Sha256};

use crate::{Vault, VaultError};

/// Largest value stored in one Windows Credential Manager entry (limit 2 560, with margin).
pub const WINDOWS_MAX_SECRET: usize = 2_400;

/// Every header starts with this; a short value that does too is chunked, never stored plain.
const MAGIC_PREFIX: &[u8] = b"IFACHUNK";
/// First format: parts `name#1…`.
const MAGIC_V1: &[u8] = b"IFACHUNK1";
/// Current format: a generation byte (`a` or `b`) picks the parts `name#a1…` or `name#b1…`.
const MAGIC_V2: &[u8] = b"IFACHUNK2";
const HASH_LEN: usize = 32;
const HEADER_V1_LEN: usize = MAGIC_V1.len() + 2 + HASH_LEN;
const HEADER_V2_LEN: usize = MAGIC_V2.len() + 1 + 2 + HASH_LEN;
/// Part-name prefixes after `#`: the first format's, then both generations.
const PREFIXES: [&str; 3] = ["", "a", "b"];

fn corrupt() -> VaultError {
    VaultError::Backend("corrupt chunked secret".into())
}

/// A parsed header: part-name prefix, part count, hash of the whole value.
struct Header {
    prefix: &'static str,
    count: usize,
    hash: Vec<u8>,
}

fn parse_header(h: &[u8]) -> Option<Header> {
    let (prefix, rest) = if h.len() == HEADER_V1_LEN && h.starts_with(MAGIC_V1) {
        ("", &h[MAGIC_V1.len()..])
    } else if h.len() == HEADER_V2_LEN && h.starts_with(MAGIC_V2) {
        let prefix = match h[MAGIC_V2.len()] {
            b'a' => "a",
            b'b' => "b",
            _ => return None,
        };
        (prefix, &h[MAGIC_V2.len() + 1..])
    } else {
        return None;
    };
    Some(Header {
        prefix,
        count: u16::from_be_bytes([rest[0], rest[1]]) as usize,
        hash: rest[2..].to_vec(),
    })
}

fn checked_name(name: &str) -> Result<(), VaultError> {
    if name.contains('#') {
        return Err(VaultError::Backend("entry name contains '#'".into()));
    }
    Ok(())
}

/// A vault whose entries may exceed `max` bytes. A value of at most `max` bytes is stored as is
/// under its name; a larger one stores its parts under `name#a1…name#an` (or `#b…`, the other
/// generation) and, under `name`, a header: `IFACHUNK2`, the generation byte, the part count
/// (`u16`, big-endian) and the SHA-256 of the whole value. A rewrite fills the generation the
/// current header does not use, then writes the header (the switch), then removes the other
/// generation. Headers of the first format (`IFACHUNK1`, parts `name#1…`) are still read.
/// Names containing `#` are refused, so no entry can pose as a part.
/// shortcut: concurrent `set`s of one name are not serialized (a reader may then see
/// « corrupt », never a wrong value); add a per-name lock if two writers ever share a name.
pub struct ChunkedVault<V: Vault> {
    inner: V,
    max: usize,
}

impl<V: Vault> ChunkedVault<V> {
    /// `max` must hold a header (46 bytes).
    pub fn new(inner: V, max: usize) -> Self {
        assert!(max >= HEADER_V2_LEN, "a chunk must hold the header");
        Self { inner, max }
    }

    fn part(name: &str, prefix: &str, i: usize) -> String {
        format!("{name}#{prefix}{i}")
    }

    /// Deletes the parts `from`, `from + 1`… of `prefix` while they exist (parts are always
    /// written in order, so a failed write leaves no gap).
    fn sweep(&self, name: &str, prefix: &str, from: usize) -> Result<(), VaultError> {
        let mut i = from;
        while self.inner.get(&Self::part(name, prefix, i))?.is_some() {
            self.inner.delete(&Self::part(name, prefix, i))?;
            i += 1;
        }
        Ok(())
    }

    /// Once the new value is live, `set` reports success whatever the cleanup does: stale parts
    /// are never read, and the next write or delete removes them.
    fn sweep_after_switch(&self, name: &str, live: Option<(&str, usize)>) {
        if let Err(e) = self.sweep_all_but(name, live) {
            log::warn!("vault: stale parts of a secret left for the next write: {e}");
        }
    }

    /// Removes every part except the `keep` first of generation `live`.
    fn sweep_all_but(&self, name: &str, live: Option<(&str, usize)>) -> Result<(), VaultError> {
        for prefix in PREFIXES {
            let from = match live {
                Some((p, keep)) if p == prefix => keep + 1,
                _ => 1,
            };
            self.sweep(name, prefix, from)?;
        }
        Ok(())
    }
}

impl<V: Vault> Vault for ChunkedVault<V> {
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>, VaultError> {
        checked_name(name)?;
        let Some(stored) = self.inner.get(name)? else {
            return Ok(None);
        };
        let Some(h) = parse_header(&stored) else {
            // `set` never stores a plain value with the prefix: a truncated or unknown header.
            if stored.starts_with(MAGIC_PREFIX) {
                return Err(corrupt());
            }
            return Ok(Some(stored));
        };
        let mut value = Vec::new();
        for i in 1..=h.count {
            let part = self.inner.get(&Self::part(name, h.prefix, i))?;
            value.extend(part.ok_or_else(corrupt)?);
        }
        if Sha256::digest(&value).as_slice() != h.hash.as_slice() {
            return Err(corrupt());
        }
        Ok(Some(value))
    }

    fn set(&self, name: &str, value: &[u8]) -> Result<(), VaultError> {
        checked_name(name)?;
        if value.len() <= self.max && !value.starts_with(MAGIC_PREFIX) {
            // The plain value replaces the header in one write; the parts go after.
            self.inner.set(name, value)?;
            self.sweep_after_switch(name, None);
            return Ok(());
        }
        let parts: Vec<&[u8]> = value.chunks(self.max).collect();
        let count = u16::try_from(parts.len())
            .map_err(|_| VaultError::Backend("secret too large".into()))?;
        let current = self.inner.get(name)?.and_then(|h| parse_header(&h));
        let (prefix, generation) = match current {
            Some(Header { prefix: "a", .. }) => ("b", b'b'),
            _ => ("a", b'a'),
        };
        for (i, p) in parts.iter().enumerate() {
            self.inner.set(&Self::part(name, prefix, i + 1), p)?;
        }
        let mut header = MAGIC_V2.to_vec();
        header.push(generation);
        header.extend(count.to_be_bytes());
        header.extend(Sha256::digest(value));
        self.inner.set(name, &header)?;
        self.sweep_after_switch(name, Some((prefix, parts.len())));
        Ok(())
    }

    /// Parts first, so an interrupted delete is finished by the next one.
    fn delete(&self, name: &str) -> Result<(), VaultError> {
        checked_name(name)?;
        if let Some(h) = self.inner.get(name)?.and_then(|h| parse_header(&h)) {
            for i in 1..=h.count {
                self.inner.delete(&Self::part(name, h.prefix, i))?;
            }
        }
        self.sweep_all_but(name, None)?;
        self.inner.delete(name)
    }
}
