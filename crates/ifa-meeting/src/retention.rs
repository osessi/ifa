//! How long a meeting's audio stays on disk. Each meeting has its own folder
//! `<app_data>/meetings/<id>/` holding only its two WAV files.

use std::io;
use std::path::Path;
use std::time::{Duration, SystemTime};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Retention {
    /// The audio is deleted once the transcript is written (owner's choice, Q4-A).
    #[default]
    DeleteAfterTranscript,
    Days(u32),
    Keep,
}

/// Removes the meeting folders under `root` the policy no longer keeps; returns how many.
/// Folders named in `pending` (recording now, or waiting for their transcript) are always kept.
/// Files (such as `pending.json`) and symbolic links are left alone, never followed.
/// One folder that cannot be read or removed does not stop the others: the sweep goes on and
/// returns the first error at the end (what it could remove is gone).
pub fn sweep(root: &Path, r: Retention, now: SystemTime, pending: &[String]) -> io::Result<u32> {
    let max_age = match r {
        Retention::Keep => return Ok(0),
        Retention::DeleteAfterTranscript => Duration::ZERO,
        Retention::Days(d) => Duration::from_secs(u64::from(d) * 86_400),
    };
    let entries = match std::fs::read_dir(root) {
        Ok(e) => e,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    let mut removed = 0;
    let mut first_error = None;
    for entry in entries {
        let r = (|| -> io::Result<bool> {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                return Ok(false);
            }
            let name = entry.file_name();
            if pending.iter().any(|p| name.to_str() == Some(p)) {
                return Ok(false);
            }
            let modified = entry.metadata()?.modified()?;
            if now.duration_since(modified).unwrap_or_default() < max_age {
                return Ok(false);
            }
            std::fs::remove_dir_all(entry.path())?;
            Ok(true)
        })();
        match r {
            Ok(true) => removed += 1,
            Ok(false) => {}
            Err(e) => {
                first_error.get_or_insert(e);
            }
        }
    }
    match first_error {
        Some(e) => Err(e),
        None => Ok(removed),
    }
}
