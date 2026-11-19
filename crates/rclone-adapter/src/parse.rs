//! Pure parsing helpers: remote names, rclone versions and lsjson rows.
//!
//! Remote-name parsing deliberately does not go through [`CloudPath`], whose
//! grammar is stricter than rclone's. See [`parse_remote_listing`] for the
//! documented Unicode policy.
//!
//! [`CloudPath`]: olyvo_domain::CloudPath

use crate::{RcloneFailure, RecursiveEntry};
use olyvo_domain::CloudEntry;
use serde::Deserialize;
use std::fmt;

/// Result of parsing `rclone listremotes`: accepted names plus a count of
/// malformed rows that were skipped instead of failing the whole listing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RemoteListing {
    pub remotes: Vec<String>,
    pub skipped: usize,
}

/// Parse `rclone listremotes` output.
///
/// Each non-empty line must be `<name>:`. A name is an opaque UTF-8 string:
///
/// - spaces (including interior runs), `+`, `@` and non-ASCII characters are
///   preserved exactly; no Unicode normalization or case folding is applied;
/// - `:` and Unicode control characters (`char::is_control`) are rejected;
/// - a name made only of whitespace is rejected.
///
/// Malformed rows are counted in [`RemoteListing::skipped`] and skipped; they
/// never fail an otherwise usable listing. CRLF line endings are accepted.
pub fn parse_remote_listing(raw: &str) -> RemoteListing {
    let mut listing = RemoteListing::default();
    for line in raw.lines() {
        if line.is_empty() {
            continue;
        }
        let Some(name) = line.strip_suffix(':') else {
            listing.skipped += 1;
            continue;
        };
        if !is_valid_remote_name(name) {
            listing.skipped += 1;
            continue;
        }
        listing.remotes.push(name.to_owned());
    }
    listing
}

pub(crate) fn is_valid_remote_name(name: &str) -> bool {
    !name.trim().is_empty()
        && !name
            .chars()
            .any(|c| matches!(c, ':' | '/' | '\\') || c.is_control())
}

/// rclone's version as printed by `rclone version` (for example `v1.76.0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct RcloneVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl RcloneVersion {
    pub const fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }
}

impl fmt::Display for RcloneVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "v{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Oldest rclone release this adapter promises to work with.
pub const MINIMUM_RCLONE_VERSION: RcloneVersion = RcloneVersion::new(1, 76, 0);

/// Extract `vMAJOR.MINOR[.PATCH]` from the first line of `rclone version`.
///
/// Suffixes such as `-DEV` are ignored; extra components after the patch are
/// ignored too.
pub(crate) fn parse_rclone_version(raw: &str) -> Option<RcloneVersion> {
    let token = raw.lines().next()?.split_whitespace().find_map(|token| {
        let rest = token.strip_prefix('v')?;
        rest.chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit())
            .then_some(rest)
    })?;
    let core: String = token
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = match parts.next() {
        Some(part) => part.parse().ok()?,
        None => 0,
    };
    Some(RcloneVersion::new(major, minor, patch))
}

#[derive(Debug, Deserialize)]
pub(crate) struct RcloneJsonEntry {
    #[serde(rename = "Path")]
    path: Option<String>,
    #[serde(rename = "Name")]
    name: String,
    #[serde(rename = "IsDir")]
    is_dir: bool,
    #[serde(rename = "Size")]
    size: Option<i64>,
    #[serde(rename = "MimeType")]
    mime_type: Option<String>,
    #[serde(rename = "ModTime")]
    modified_at: Option<String>,
}

impl RcloneJsonEntry {
    /// Byte count for files only.
    ///
    /// Some rclone backends (the local backend, for example) report a
    /// non-negative `Size` for directories, so `IsDir` always wins: a directory
    /// never carries bytes.
    fn bytes(&self) -> Option<u64> {
        if self.is_dir {
            return None;
        }
        self.size.and_then(|size| u64::try_from(size).ok())
    }
}

/// Parse the JSON array emitted by `rclone lsjson`.
pub(crate) fn parse_entries(raw: &str) -> Result<Vec<CloudEntry>, RcloneFailure> {
    let entries: Vec<RcloneJsonEntry> =
        serde_json::from_str(raw).map_err(|_| RcloneFailure::InvalidResponse)?;
    Ok(entries
        .into_iter()
        .map(|entry| {
            let bytes = entry.bytes();
            CloudEntry {
                name: entry.name,
                is_dir: entry.is_dir,
                bytes,
                mime_type: entry.mime_type,
                modified_at: entry.modified_at,
            }
        })
        .collect())
}

/// Parse one physical line of `rclone lsjson -R` output.
///
/// rclone prints one JSON object per line inside a `[` … `]` envelope. A single
/// trailing comma is tolerated. Lines without a non-empty `Path`/`Name` are
/// treated as malformed by the caller.
pub(crate) fn parse_recursive_entry(line: &str) -> Option<RecursiveEntry> {
    let entry: RcloneJsonEntry = serde_json::from_str(line).ok()?;
    let bytes = entry.bytes();
    let path = entry.path?;
    if path.is_empty() || entry.name.is_empty() {
        return None;
    }
    Some(RecursiveEntry {
        path,
        name: entry.name,
        is_dir: entry.is_dir,
        bytes,
        mime_type: entry.mime_type,
        modified_at: entry.modified_at,
    })
}
