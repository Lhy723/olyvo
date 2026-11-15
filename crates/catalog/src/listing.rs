//! Streaming listing source contract.
//!
//! W4B implements this trait on top of the rclone adapter's streaming
//! `lsjson -R` reader. The catalog never spawns a process, never reads rclone
//! configuration and never sees an access token. The caller passes real entries
//! in and keeps provider errors typed.

use std::{
    fmt,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use crate::{CatalogError, CatalogErrorKind, grams};

/// Default first-scan entry ceiling per account.
pub const DEFAULT_MAX_ENTRIES: u64 = 250_000;
/// Default first-scan wall-clock ceiling.
pub const DEFAULT_SCAN_DURATION: Duration = Duration::from_secs(15 * 60);
/// Default path depth ceiling (root children are depth 1).
pub const DEFAULT_MAX_DEPTH: u32 = 64;

/// Co-operative cancellation shared with a listing implementation.
#[derive(Debug, Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// One direct child returned by a listing. `path` is account-relative, uses
/// `/` separators and never starts with `/`. The display name is its basename.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedEntry {
    pub path: String,
    pub is_dir: bool,
    pub size_bytes: Option<u64>,
    pub modified_at: Option<i64>,
}

impl ListedEntry {
    pub fn file(
        path: impl Into<String>,
        size_bytes: Option<u64>,
        modified_at: Option<i64>,
    ) -> Self {
        Self {
            path: path.into(),
            is_dir: false,
            size_bytes,
            modified_at,
        }
    }

    pub fn directory(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            is_dir: true,
            size_bytes: None,
            modified_at: None,
        }
    }
}

/// Whether a visitor wants another entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryFlow {
    Continue,
    Stop,
}

/// Result of a live remote probe. `Missing` is only returned when the probe
/// succeeded and confirmed the remote no longer exists; every failure is an
/// error so disconnect cleanup can keep the rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeOutcome {
    Present,
    Missing,
}

/// First-scan limits. Reaching one produces a `partial` index, never a
/// `complete` one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScanLimits {
    pub max_entries: u64,
    pub max_duration: Duration,
    pub max_depth: u32,
}

impl Default for ScanLimits {
    fn default() -> Self {
        Self {
            max_entries: DEFAULT_MAX_ENTRIES,
            max_duration: DEFAULT_SCAN_DURATION,
            max_depth: DEFAULT_MAX_DEPTH,
        }
    }
}

/// Everything a streaming implementation needs for one recursive scan.
///
/// `Debug` deliberately omits the account and root path.
#[derive(Clone)]
pub struct ScanRequest<'a> {
    pub account: &'a str,
    /// Account-relative directory to scan; `""` means the account root.
    pub root: &'a str,
    pub limits: ScanLimits,
    pub cancel: CancelToken,
}

impl fmt::Debug for ScanRequest<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ScanRequest")
            .field("limits", &self.limits)
            .field("cancelled", &self.cancel.is_cancelled())
            .finish_non_exhaustive()
    }
}

/// A streaming source of remote-relative listings.
///
/// Implementations must:
///
/// - stream `scan_recursive` row by row, never buffer the whole tree, and check
///   [`ScanRequest::cancel`] before/after each row; on cancellation kill and
///   reap any child process and return `Ok(())` or
///   [`crate::CatalogErrorKind::Cancelled`];
/// - return direct children from `list_directory` (both files and directories),
///   with account-relative full paths;
/// - return `ProbeOutcome::Missing` only after a successful live probe, never
///   when rclone is missing or the probe failed;
/// - keep provider errors typed and free of raw stderr, filenames and paths.
pub trait ListingSource {
    fn probe_account(&mut self, account: &str) -> Result<ProbeOutcome, CatalogError>;

    fn list_directory(
        &mut self,
        account: &str,
        directory: &str,
    ) -> Result<Vec<ListedEntry>, CatalogError>;

    fn scan_recursive(
        &mut self,
        request: &ScanRequest<'_>,
        visit: &mut dyn FnMut(ListedEntry) -> EntryFlow,
    ) -> Result<(), CatalogError>;
}

/// Rejects paths that could escape the account root or break prefix logic.
pub(crate) fn validate_entry_path(path: &str) -> Result<(), CatalogErrorKind> {
    if path.is_empty()
        || path.starts_with('/')
        || path.ends_with('/')
        || path.contains('\0')
        || path.chars().any(char::is_control)
    {
        return Err(CatalogErrorKind::InvalidEntry);
    }
    for segment in path.split('/') {
        if segment.is_empty() || matches!(segment, "." | "..") {
            return Err(CatalogErrorKind::InvalidEntry);
        }
    }
    Ok(())
}

pub(crate) fn depth(path: &str) -> u32 {
    path.split('/').count() as u32
}

/// Directory ancestor prefixes for `path`, including the account root.
///
/// `"a/b/c.txt"` yields `["", "a", "a/b"]`. The path itself is not included, so
/// callers pass a directory separately when the entry is a directory.
pub(crate) fn ancestor_dirs(path: &str) -> Vec<&str> {
    let mut directories = vec![""];
    for (offset, _) in path.match_indices('/') {
        directories.push(&path[..offset]);
    }
    directories
}

/// Returns the direct child name when `path` is a direct child of `directory`.
pub(crate) fn direct_child_name<'a>(path: &'a str, directory: &str) -> Option<&'a str> {
    if directory.is_empty() {
        (!path.contains('/')).then_some(path)
    } else {
        let remainder = path.strip_prefix(directory)?.strip_prefix('/')?;
        (!remainder.is_empty() && !remainder.contains('/')).then_some(remainder)
    }
}

/// Validates a direct-child listing and rejects entries outside `directory`.
pub(crate) fn validated_child(
    entry: &ListedEntry,
    directory: &str,
) -> Result<(), CatalogErrorKind> {
    validate_entry_path(&entry.path)?;
    if direct_child_name(&entry.path, directory).is_none() {
        return Err(CatalogErrorKind::InvalidEntry);
    }
    Ok(())
}

/// The basename of a remote-relative path, used by the FTS gram writer.
pub(crate) fn entry_name(path: &str) -> &str {
    grams::basename(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_validation_rejects_escapes_and_control_characters() {
        for bad in [
            "",
            "/etc/passwd",
            "a/",
            "a//b",
            "a/./b",
            "a/../b",
            "../b",
            "a/\u{0007}b",
            "a\0b",
        ] {
            assert!(
                validate_entry_path(bad).is_err(),
                "expected {bad:?} to be rejected"
            );
        }
        for good in ["a", "a/b", "会议/纪要.pdf", "a b/c+d@e"] {
            assert!(
                validate_entry_path(good).is_ok(),
                "expected {good:?} to pass"
            );
        }
    }

    #[test]
    fn ancestor_and_child_helpers() {
        assert_eq!(ancestor_dirs("a/b/c.txt"), ["", "a", "a/b"]);
        assert_eq!(ancestor_dirs("c.txt"), [""]);
        assert_eq!(ancestor_dirs("a/b"), ["", "a"]);

        assert_eq!(direct_child_name("a/b", "a"), Some("b"));
        assert_eq!(direct_child_name("a/b/c", "a"), None);
        assert_eq!(direct_child_name("b", ""), Some("b"));
        assert_eq!(direct_child_name("a/b", ""), None);
        assert_eq!(direct_child_name("a", "a"), None);
    }

    #[test]
    fn direct_child_validation_rejects_nested_entries() {
        let nested = ListedEntry::file("a/b/c.txt", None, None);
        assert_eq!(
            validated_child(&nested, "a"),
            Err(CatalogErrorKind::InvalidEntry)
        );
        let child = ListedEntry::file("a/c.txt", None, None);
        assert!(validated_child(&child, "a").is_ok());
    }

    #[test]
    fn scan_request_debug_omits_account_and_root() {
        let cancel = CancelToken::new();
        let request = ScanRequest {
            account: "Secret Account",
            root: "Private/Project",
            limits: ScanLimits::default(),
            cancel,
        };
        let debug = format!("{request:?}");
        assert!(!debug.contains("Secret Account"));
        assert!(!debug.contains("Private/Project"));
    }

    #[test]
    fn cancel_token_is_shared_and_sticky() {
        let first = CancelToken::new();
        let second = first.clone();
        assert!(!second.is_cancelled());
        first.cancel();
        assert!(second.is_cancelled());
    }
}
