//! Secrets larger than one vault entry holds (Windows Credential Manager: 2 560 bytes), split
//! over several entries with an integrity check: a value is read whole or not at all.

use sha2::{Digest, Sha256};

use crate::{Vault, VaultError};

/// Largest value stored in one Windows Credential Manager entry (limit 2 560, with margin).
pub const WINDOWS_MAX_SECRET: usize = 2_400;

const MAGIC: &[u8] = b"IFACHUNK1";
const HEADER_LEN: usize = MAGIC.len() + 2 + 32;

fn corrupt() -> VaultError {
    VaultError::Backend("corrupt chunked secret".into())
}

/// A vault whose entries may exceed `max` bytes. A value of at most `max` bytes is stored as is
/// under its name; a larger one stores its parts under `name#1`…`name#n` and, under `name`, a
/// header: `IFACHUNK1`, the part count (`u16`, big-endian) and the SHA-256 of the whole value.
/// Names containing `#` are refused, so no entry can pose as a part.
pub struct ChunkedVault<V: Vault> {
    inner: V,
    max: usize,
}

impl<V: Vault> ChunkedVault<V> {
    /// `max` must hold a header (45 bytes).
    pub fn new(inner: V, max: usize) -> Self {
        assert!(max >= HEADER_LEN, "a chunk must hold the header");
        Self { inner, max }
    }

    fn part(name: &str, i: usize) -> String {
        format!("{name}#{i}")
    }

    /// The header stored under `name`: part count and hash. `None`: a plain value or nothing.
    fn header(&self, name: &str) -> Result<Option<(usize, Vec<u8>)>, VaultError> {
        Ok(self.inner.get(name)?.and_then(|h| parse_header(&h)))
    }

    /// Deletes the parts after the first `keep` of an earlier header's `old` parts.
    fn delete_parts(&self, name: &str, keep: usize, old: usize) -> Result<(), VaultError> {
        for i in keep + 1..=old {
            self.inner.delete(&Self::part(name, i))?;
        }
        Ok(())
    }
}

fn parse_header(h: &[u8]) -> Option<(usize, Vec<u8>)> {
    let rest = h.strip_prefix(MAGIC).filter(|_| h.len() == HEADER_LEN)?;
    let count = u16::from_be_bytes([rest[0], rest[1]]) as usize;
    Some((count, rest[2..].to_vec()))
}

fn checked_name(name: &str) -> Result<(), VaultError> {
    if name.contains('#') {
        return Err(VaultError::Backend("entry name contains '#'".into()));
    }
    Ok(())
}

impl<V: Vault> Vault for ChunkedVault<V> {
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>, VaultError> {
        checked_name(name)?;
        let Some(stored) = self.inner.get(name)? else {
            return Ok(None);
        };
        let Some((count, hash)) = parse_header(&stored) else {
            return Ok(Some(stored));
        };
        let mut value = Vec::new();
        for i in 1..=count {
            value.extend(self.inner.get(&Self::part(name, i))?.ok_or_else(corrupt)?);
        }
        if Sha256::digest(&value).as_slice() != hash.as_slice() {
            return Err(corrupt());
        }
        Ok(Some(value))
    }

    /// Parts first, header last, then the parts an earlier, longer value left behind.
    fn set(&self, name: &str, value: &[u8]) -> Result<(), VaultError> {
        checked_name(name)?;
        let old = self.header(name)?.map_or(0, |(n, _)| n);
        // A short value that looks like a header is chunked too, so it reads back as itself.
        if value.len() <= self.max && !value.starts_with(MAGIC) {
            self.inner.set(name, value)?;
            return self.delete_parts(name, 0, old);
        }
        let parts: Vec<&[u8]> = value.chunks(self.max).collect();
        let count = u16::try_from(parts.len())
            .map_err(|_| VaultError::Backend("secret too large".into()))?;
        for (i, p) in parts.iter().enumerate() {
            self.inner.set(&Self::part(name, i + 1), p)?;
        }
        let mut header = MAGIC.to_vec();
        header.extend(count.to_be_bytes());
        header.extend(Sha256::digest(value));
        self.inner.set(name, &header)?;
        self.delete_parts(name, parts.len(), old)
    }

    /// Parts first, so an interrupted delete is finished by the next one.
    fn delete(&self, name: &str) -> Result<(), VaultError> {
        checked_name(name)?;
        if let Some((count, _)) = self.header(name)? {
            self.delete_parts(name, 0, count)?;
        }
        self.inner.delete(name)
    }
}
