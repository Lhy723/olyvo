//! Pure parsing helpers: remote names, rclone versions, lsjson rows and the
//! numeric fields of an rclone stats line.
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

/// Maximum bytes kept from one stats line, excluding the newline.
///
/// rclone's one-line stats object measured ~900 bytes for a single transfer
/// (rclone 1.76.0, `--use-json-log --stats-one-line`); anything an order of
/// magnitude larger is not a stats line this adapter is willing to read.
pub const MAX_STATS_LINE_BYTES: usize = 4 * 1024;

/// Highest completed fraction a still-running copy may report.
///
/// rclone's own accounting reaches 100% before the destination is verified, and
/// only verification may claim completion, so a live snapshot never says `1.0`.
const RUNNING_FRACTION_CAP: f64 = 0.99;

/// One numeric snapshot from an rclone stats line.
///
/// Only these four numbers survive parsing. The rest of the JSON log object -
/// message text, `transferring` file names, error strings - is discarded while
/// the line is read, so nothing derived from rclone's human output can reach a
/// caller, a log line or a screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TransferProgress {
    /// Bytes the child has transferred so far.
    pub bytes: u64,
    /// Bytes the child planned to transfer; `0` when it reported no total.
    pub total_bytes: u64,
    /// Instantaneous rate in bytes per second; `0` when not measured yet.
    pub speed_bps: u64,
    /// Remaining seconds as rclone estimated them; `None` when it had no ETA.
    pub eta_secs: Option<u64>,
}

impl TransferProgress {
    /// Completed fraction, or `None` when no total was reported.
    ///
    /// A total of `0` means rclone measured nothing, so no fraction is invented.
    /// Otherwise the result is clamped to at most [`RUNNING_FRACTION_CAP`]:
    /// rclone can report `bytes == totalBytes` while the copy is still running.
    pub fn progress_fraction(&self) -> Option<f64> {
        if self.total_bytes == 0 {
            return None;
        }
        let done = self.bytes.min(self.total_bytes) as f64;
        Some((done / self.total_bytes as f64).min(RUNNING_FRACTION_CAP))
    }
}

/// Parse one `--use-json-log` line into numeric stats, dropping everything else.
///
/// A stats object is kept only when its `msg` looks like a one-line stats
/// message and it carries both byte counts. Any other line - a path, a token, a
/// human notice, a truncated object - returns `None` and is never stored.
pub fn parse_stats_line(raw: &str) -> Option<TransferProgress> {
    if raw.len() > MAX_STATS_LINE_BYTES || !may_carry_stats(raw) {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(raw).ok()?;
    let object = value.as_object()?;
    let message = object.get("msg")?.as_str()?;
    if !looks_like_stats_message(message) {
        return None;
    }
    // rclone 1.76.0 nests the counters under `stats` next to the rendered
    // `msg`; a flat object is accepted too so a future layout change degrades
    // into "no numbers" instead of a parse failure.
    let stats = object.get("stats").and_then(|value| value.as_object());
    let field = |name: &str| {
        stats
            .and_then(|map| map.get(name))
            .or_else(|| object.get(name))
    };
    Some(TransferProgress {
        bytes: positive_number(field("bytes"))?,
        total_bytes: positive_number(field("totalBytes"))?,
        speed_bps: positive_number(field("speed")).unwrap_or(0),
        eta_secs: positive_number(field("eta")),
    })
}

/// Parse one raw stderr line, requiring both valid UTF-8 and the size cap.
pub(crate) fn parse_stats_line_bytes(line: &[u8]) -> Option<TransferProgress> {
    if line.len() > MAX_STATS_LINE_BYTES {
        return None;
    }
    parse_stats_line(std::str::from_utf8(line).ok()?)
}

/// Cheap pre-filter so ordinary log lines are never deserialised at all.
///
/// One-line stats are the only rclone message that names a byte pair and an ETA
/// (`12.4 MiB / 50.2 MiB, 25%, 5 MiB/s, ETA 6s`).
fn may_carry_stats(raw: &str) -> bool {
    raw.contains("ETA") && raw.contains('/')
}

fn looks_like_stats_message(message: &str) -> bool {
    let message = message.trim();
    !message.is_empty() && message.contains("ETA") && message.contains('/')
}

/// A non-negative number, accepting rclone's float `speed` as well as integers.
fn positive_number(value: Option<&serde_json::Value>) -> Option<u64> {
    let value = value?;
    if let Some(int) = value.as_u64() {
        return Some(int);
    }
    let float = value.as_f64()?;
    if !float.is_finite() || float < 0.0 {
        return None;
    }
    Some(float as u64)
}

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
