//! Composition crate: wires the rclone adapter into the catalog's
//! [`ListingSource`] trait.
//!
//! `olyvo-catalog` never depends on rclone and `olyvo-rclone` never depends on
//! the catalog; this crate is the only place that knows both. The catalog owns
//! opt-in, limits, generations and persistence; the adapter owns subprocess
//! execution, line bounds, cancellation, kill+reap and envelope validation.
//!
//! Boundaries and honest limitations:
//!
//! - No credential handling: the injected [`RcloneClient`] runs with the
//!   caller's environment. This crate never reads, stores or adds a token to
//!   argv, and the adapter discards stderr, so provider output cannot leak
//!   through an error.
//! - A recursive scan consumes the adapter's streaming `lsjson -R` reader with
//!   `--files-only` and `--no-mimetype`, so rclone omits directory rows and
//!   skips per-object MIME detection. The catalog's files-only index semantics
//!   are still enforced by a defensive directory filter: the flags are payload
//!   optimizations, not correctness requirements.
//! - Account names are addressed through [`CloudPath`], which mirrors rclone's
//!   remote grammar: spaces, `+`, `@` and non-ASCII characters are legal, while
//!   `:`/`/`/`\`, control characters, surrounding whitespace and a leading `-`
//!   are rejected. Imported remotes are therefore indexable and searchable, and
//!   `remote:path` is always passed as one argv token (no shell).
//! - A non-zero exit after rows were streamed is reported as
//!   [`CatalogErrorKind::SourcePartial`], not as a network error: one
//!   unreadable subtree (a provider-locked folder) must not discard an
//!   otherwise good generation or masquerade as a connectivity problem.
//! - Provider failures are classified from the adapter's typed failure and
//!   rclone exit code only. `auth` and `quota` cannot be distinguished without
//!   reading stderr, which the security contract forbids; they are reported as
//!   [`CatalogErrorKind::Network`]. Exit codes 3 and 4 (`directory not found`,
//!   `file not found`) are the only failures that may become
//!   [`ProbeOutcome::Missing`].
//!
//! [`CloudPath`]: olyvo_domain::CloudPath

mod time;

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

use olyvo_catalog::{
    CatalogError, CatalogErrorKind, EntryFlow, ListedEntry, ListingSource, ProbeOutcome,
    ScanRequest,
};
use olyvo_domain::{CloudEntry, CloudPath};
use olyvo_rclone::{RcloneClient, RcloneFailure, RecursiveEntry, StreamingOptions};
use time::parse_rfc3339_seconds;

/// Default timeout for one probe/listing command and for the gap between
/// streamed rows. A recursive scan is additionally bounded by
/// [`olyvo_catalog::ScanLimits`].
pub const DEFAULT_REQUEST_TIMEOUT: Duration = olyvo_rclone::DEFAULT_TIMEOUT;

const CANCEL_POLL_INTERVAL: Duration = Duration::from_millis(25);

/// Recursive scans ask rclone for file rows only and skip MIME detection.
///
/// `--no-mimetype` avoids a per-object MIME lookup on backends that fetch it
/// separately. The catalog indexes filename metadata only, so a MIME type would
/// be discarded anyway; the defensive directory filter in `scan_recursive`
/// stays in place because these flags are payload optimizations, not
/// correctness requirements.
const SCAN_STREAM_OPTIONS: StreamingOptions = StreamingOptions {
    files_only: true,
    no_mimetype: true,
};

/// A [`ListingSource`] backed by the rclone command adapter.
///
/// Cheap to clone; the underlying [`RcloneClient`] is immutable.
#[derive(Debug, Clone)]
pub struct RcloneListingSource {
    client: RcloneClient,
    request_timeout: Duration,
}

impl Default for RcloneListingSource {
    fn default() -> Self {
        Self::new()
    }
}

impl RcloneListingSource {
    /// Uses `rclone` from `PATH`.
    pub fn new() -> Self {
        Self::with_client(RcloneClient::new())
    }

    /// Injects a configured client (for a managed install or a test shim).
    pub fn with_client(client: RcloneClient) -> Self {
        Self {
            client,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
        }
    }

    /// Primarily for tests and managed installs. Never accept an untrusted
    /// binary path.
    pub fn with_executable(executable: impl Into<PathBuf>) -> Self {
        Self::with_client(RcloneClient::with_executable(executable.into()))
    }

    /// Overrides the probe/listing/stall timeout. Zero is clamped to 1 ms.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout.max(Duration::from_millis(1));
        self
    }

    pub fn client(&self) -> &RcloneClient {
        &self.client
    }

    pub fn timeout(&self) -> Duration {
        self.request_timeout
    }
}

impl ListingSource for RcloneListingSource {
    /// Runs a live `lsjson --max-depth 1` of the account root.
    ///
    /// `Missing` is returned only when that probe completed with rclone exit
    /// code 3 or 4 (directory/file not found). Every other failure — including
    /// a missing rclone executable, authentication, network and malformed
    /// output — is an error, so `prune_disconnected` keeps the indexed rows.
    fn probe_account(&mut self, account: &str) -> Result<ProbeOutcome, CatalogError> {
        let path = account_path(account, "")?;
        match self.client.list_directory_bounded(
            &path,
            self.request_timeout,
            &AtomicBool::new(false),
        ) {
            Ok(_) => Ok(ProbeOutcome::Present),
            Err(failure) if is_remote_missing(&failure) => Ok(ProbeOutcome::Missing),
            Err(failure) => Err(error_from_failure(failure)),
        }
    }

    /// Lists direct children of `directory` (both files and directories) with
    /// account-relative `/` paths. Only `lsjson --max-depth 1` rows are
    /// returned; the adapter rejects a malformed response as a whole.
    fn list_directory(
        &mut self,
        account: &str,
        directory: &str,
    ) -> Result<Vec<ListedEntry>, CatalogError> {
        let path = account_path(account, directory)?;
        let entries = self
            .client
            .list_directory_bounded(&path, self.request_timeout, &AtomicBool::new(false))
            .map_err(error_from_failure)?;
        entries
            .into_iter()
            .map(|entry| listed_child(directory, entry))
            .collect()
    }

    /// Streams the adapter's recursive `lsjson -R` reader with
    /// [`SCAN_STREAM_OPTIONS`] (`--files-only --no-mimetype`).
    ///
    /// Directory rows are filtered out defensively; only file rows reach
    /// `visit`. The catalog's visitor enforces entry/duration/depth limits and returns
    /// [`EntryFlow::Stop`]; this implementation then cancels the adapter so the
    /// child is killed and reaped, and returns `Ok(())` so the catalog can
    /// record `partial` (or its own error/cancel verdict) rather than treating
    /// the early stop as a source failure.
    ///
    /// Any malformed or oversized row makes the adapter count a skipped line;
    /// a scan with skipped lines is rejected with `InvalidResponse` because a
    /// completed generation must never look complete while rows were dropped.
    /// External cancellation is bridged to the adapter's flag so a stalled
    /// child is also killed and reaped.
    fn scan_recursive(
        &mut self,
        request: &ScanRequest<'_>,
        visit: &mut dyn FnMut(ListedEntry) -> EntryFlow,
    ) -> Result<(), CatalogError> {
        if request.cancel.is_cancelled() {
            return Err(CatalogError::new(CatalogErrorKind::Cancelled));
        }
        let path = account_path(request.account, request.root)?;

        let mut visited_rows = 0_u64;
        let adapter_cancel = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let watcher = {
            let adapter_cancel = Arc::clone(&adapter_cancel);
            let finished = Arc::clone(&finished);
            let cancel = request.cancel.clone();
            thread::spawn(move || {
                while !finished.load(Ordering::Relaxed) {
                    if cancel.is_cancelled() {
                        adapter_cancel.store(true, Ordering::Relaxed);
                        return;
                    }
                    thread::sleep(CANCEL_POLL_INTERVAL);
                }
            })
        };

        let mut stopped_by_visitor = false;
        let result = self.client.stream_recursive_listing_with_options(
            &path,
            SCAN_STREAM_OPTIONS,
            self.request_timeout,
            &adapter_cancel,
            |entry| {
                if request.cancel.is_cancelled() {
                    adapter_cancel.store(true, Ordering::Relaxed);
                    return;
                }
                let RecursiveEntry {
                    path,
                    is_dir,
                    bytes,
                    modified_at,
                    ..
                } = entry;
                if is_dir {
                    return;
                }
                let listed = ListedEntry {
                    path: join_relative(request.root, &path),
                    is_dir: false,
                    size_bytes: bytes,
                    modified_at: modified_at.as_deref().and_then(parse_rfc3339_seconds),
                };
                visited_rows = visited_rows.saturating_add(1);
                if visit(listed) == EntryFlow::Stop {
                    stopped_by_visitor = true;
                    adapter_cancel.store(true, Ordering::Relaxed);
                }
            },
        );

        finished.store(true, Ordering::Relaxed);
        let _ = watcher.join();

        if request.cancel.is_cancelled() {
            return Err(CatalogError::new(CatalogErrorKind::Cancelled));
        }
        match result {
            Ok(_) if stopped_by_visitor => Ok(()),
            Ok(summary) if summary.skipped_lines > 0 => {
                Err(CatalogError::new(CatalogErrorKind::InvalidResponse))
            }
            Ok(_) => Ok(()),
            // The visitor's Stop is authoritative: it means cancel, a catalog
            // limit, an invalid-row threshold or a database error. The adapter
            // error that follows may just be the result of killing the child,
            // so it must not turn a `partial` verdict into `error`. Cancellation
            // was already handled above.
            Err(_) if stopped_by_visitor => Ok(()),
            // A provider can refuse one subtree (OneDrive's Personal Vault
            // answers `invalidResourceId`) and still stream every other row,
            // but rclone then exits non-zero for the whole command. With rows
            // already committed this is a partial generation, not a network
            // failure: keep the rows and let the catalog record `partial`.
            // Malformed responses stay `InvalidResponse` — data loss is never
            // downgraded to "partial".
            Err(failure) => {
                let error = error_from_failure(failure);
                if visited_rows > 0 && error.kind() == CatalogErrorKind::Network {
                    Err(CatalogError::new(CatalogErrorKind::SourcePartial))
                } else {
                    Err(error)
                }
            }
        }
    }
}

fn account_path(account: &str, directory: &str) -> Result<CloudPath, CatalogError> {
    validate_account(account)?;
    validate_directory(directory)?;
    let mut path = CloudPath::root(account)
        .map_err(|_| CatalogError::new(CatalogErrorKind::InvalidAccount))?;
    for segment in directory.split('/').filter(|segment| !segment.is_empty()) {
        path = path
            .join(segment)
            .map_err(|_| CatalogError::new(CatalogErrorKind::InvalidEntry))?;
    }
    Ok(path)
}

fn validate_account(account: &str) -> Result<(), CatalogError> {
    let account = account.strip_prefix("app/").unwrap_or(account);
    if account.is_empty()
        || account.chars().any(char::is_control)
        || account.contains(':')
        || account.contains('/')
        || account.contains('\\')
    {
        Err(CatalogError::new(CatalogErrorKind::InvalidAccount))
    } else {
        Ok(())
    }
}

fn validate_directory(directory: &str) -> Result<(), CatalogError> {
    if directory.is_empty() {
        return Ok(());
    }
    if directory.starts_with('/')
        || directory.ends_with('/')
        || directory.contains('\\')
        || directory.chars().any(char::is_control)
        || directory
            .split('/')
            .any(|segment| segment.is_empty() || matches!(segment, "." | ".."))
    {
        Err(CatalogError::new(CatalogErrorKind::InvalidEntry))
    } else {
        Ok(())
    }
}

fn listed_child(directory: &str, entry: CloudEntry) -> Result<ListedEntry, CatalogError> {
    let CloudEntry {
        name,
        is_dir,
        bytes,
        modified_at,
        ..
    } = entry;
    if name.is_empty()
        || name.contains('/')
        || name.chars().any(char::is_control)
        || matches!(name.as_str(), "." | "..")
    {
        return Err(CatalogError::new(CatalogErrorKind::InvalidResponse));
    }
    Ok(ListedEntry {
        path: join_relative(directory, &name),
        is_dir,
        size_bytes: if is_dir { None } else { bytes },
        modified_at: modified_at.as_deref().and_then(parse_rfc3339_seconds),
    })
}

/// Converts a **live Browse listing** into the catalog's direct-child entries.
///
/// The desktop already holds the rows it rendered, so it does not re-list to
/// keep the index fresh (G5 #2); this is the one place that turns them back
/// into catalog entries with account-relative paths and Unix-second
/// modification times, matching [`ListingSource::list_directory`].
///
/// Rows with an unusable name (a separator, a control character, `.`/`..`) are
/// **dropped** rather than failing the call: this feeds a best-effort freshness
/// write, and one unusable row must not discard the whole directory's update.
/// A caller that ends up with an empty vector after a non-empty input must
/// treat the conversion as failed instead of writing "this directory is now
/// empty".
pub fn listed_children(
    directory: &str,
    entries: impl IntoIterator<Item = CloudEntry>,
) -> Vec<ListedEntry> {
    entries
        .into_iter()
        .filter_map(|entry| listed_child(directory, entry).ok())
        .collect()
}

fn join_relative(directory: &str, name: &str) -> String {
    if directory.is_empty() {
        name.to_owned()
    } else {
        format!("{directory}/{name}")
    }
}

fn is_remote_missing(failure: &RcloneFailure) -> bool {
    matches!(failure, RcloneFailure::CommandFailed(Some(3 | 4)))
}

fn error_from_failure(failure: RcloneFailure) -> CatalogError {
    let kind = match &failure {
        RcloneFailure::Cancelled => CatalogErrorKind::Cancelled,
        RcloneFailure::InvalidResponse | RcloneFailure::OutputTooLarge { .. } => {
            CatalogErrorKind::InvalidResponse
        }
        RcloneFailure::CommandFailed(Some(3 | 4)) => CatalogErrorKind::NotFound,
        RcloneFailure::CommandFailed(_)
        | RcloneFailure::NotFound
        | RcloneFailure::Io(_)
        | RcloneFailure::TimedOut { .. }
        | RcloneFailure::UnsupportedVersion { .. }
        | RcloneFailure::ProxyPolicyConflict => CatalogErrorKind::Network,
    };
    CatalogError::with_source(kind, failure)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_paths_are_account_relative() {
        assert_eq!(account_path("drive", "").unwrap().as_rclone_arg(), "drive:");
        assert_eq!(
            account_path("drive", "docs/reports")
                .unwrap()
                .as_rclone_arg(),
            "drive:docs/reports"
        );
        assert_eq!(
            account_path("drive", "会议 2024").unwrap().as_rclone_arg(),
            "drive:会议 2024"
        );
    }

    #[test]
    fn account_paths_reject_invalid_segments() {
        for directory in ["/root", "a/", "a//b", "a/./b", "a/../b", "a\\b"] {
            assert_eq!(
                account_path("drive", directory).unwrap_err().kind(),
                CatalogErrorKind::InvalidEntry,
                "{directory:?}"
            );
        }
        for account in ["", "a:b", "a/b", "a\\b", "a\nb"] {
            assert_eq!(
                account_path(account, "").unwrap_err().kind(),
                CatalogErrorKind::InvalidAccount,
                "{account:?}"
            );
        }
    }

    #[test]
    fn imported_remote_names_are_addressable_accounts() {
        // rclone accepts these names and `CloudPath` mirrors that grammar, so
        // the composition crate must address them instead of rejecting them.
        for account in ["my drive", "work+backup", "me@home", "远程"] {
            assert_eq!(
                account_path(account, "").unwrap().as_rclone_arg(),
                format!("{account}:"),
                "{account:?}"
            );
        }
    }

    #[test]
    fn flag_like_whitespace_and_control_names_stay_invalid_accounts() {
        // A leading `-` would reach rclone as an option, and surrounding
        // whitespace would not round-trip through `Display`.
        for account in ["-drive", " drive", "drive ", "a\u{0}b"] {
            assert_eq!(
                account_path(account, "").unwrap_err().kind(),
                CatalogErrorKind::InvalidAccount,
                "{account:?}"
            );
        }
    }

    #[test]
    fn names_and_paths_join_without_double_separators() {
        assert_eq!(join_relative("", "a.txt"), "a.txt");
        assert_eq!(join_relative("docs", "a.txt"), "docs/a.txt");
        assert_eq!(join_relative("docs/2024", "a b.txt"), "docs/2024/a b.txt");
    }

    #[test]
    fn browse_listings_convert_to_direct_child_entries_and_drop_bad_names() {
        let listed = listed_children(
            "docs",
            vec![
                CloudEntry {
                    name: "report.pdf".to_owned(),
                    is_dir: false,
                    bytes: Some(2_048),
                    mime_type: None,
                    modified_at: Some("2023-11-14T22:13:20Z".to_owned()),
                },
                CloudEntry {
                    name: "2026".to_owned(),
                    is_dir: true,
                    bytes: Some(0),
                    mime_type: Some("inode/directory".to_owned()),
                    modified_at: None,
                },
                // Unusable names are dropped, not fatal: one bad row must not
                // discard the rest of the directory's freshness write.
                CloudEntry {
                    name: "nested/child.txt".to_owned(),
                    is_dir: false,
                    bytes: None,
                    mime_type: None,
                    modified_at: None,
                },
                CloudEntry {
                    name: "..".to_owned(),
                    is_dir: true,
                    bytes: None,
                    mime_type: None,
                    modified_at: None,
                },
            ],
        );

        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].path, "docs/report.pdf");
        assert!(!listed[0].is_dir);
        assert_eq!(listed[0].size_bytes, Some(2_048));
        assert_eq!(listed[0].modified_at, Some(1_700_000_000));
        // A directory never carries a size, whatever the provider sent.
        assert_eq!(listed[1].path, "docs/2026");
        assert!(listed[1].is_dir);
        assert_eq!(listed[1].size_bytes, None);
        assert_eq!(listed[1].modified_at, None);

        assert_eq!(
            listed_children(
                "",
                vec![CloudEntry {
                    name: "top.txt".to_owned(),
                    is_dir: false,
                    bytes: None,
                    mime_type: None,
                    modified_at: None,
                }]
            )
            .remove(0)
            .path,
            "top.txt"
        );
    }

    #[test]
    fn failure_mapping_is_typed_and_never_claims_missing() {
        for (failure, expected) in [
            (RcloneFailure::NotFound, CatalogErrorKind::Network),
            (
                RcloneFailure::CommandFailed(Some(1)),
                CatalogErrorKind::Network,
            ),
            (
                RcloneFailure::CommandFailed(Some(2)),
                CatalogErrorKind::Network,
            ),
            (
                RcloneFailure::CommandFailed(Some(3)),
                CatalogErrorKind::NotFound,
            ),
            (
                RcloneFailure::CommandFailed(Some(4)),
                CatalogErrorKind::NotFound,
            ),
            (
                RcloneFailure::CommandFailed(Some(5)),
                CatalogErrorKind::Network,
            ),
            (
                RcloneFailure::CommandFailed(None),
                CatalogErrorKind::Network,
            ),
            (
                RcloneFailure::InvalidResponse,
                CatalogErrorKind::InvalidResponse,
            ),
            (RcloneFailure::Cancelled, CatalogErrorKind::Cancelled),
            (
                RcloneFailure::TimedOut {
                    after: Duration::from_secs(1),
                },
                CatalogErrorKind::Network,
            ),
            (
                RcloneFailure::OutputTooLarge { limit: 1 },
                CatalogErrorKind::InvalidResponse,
            ),
        ] {
            assert_eq!(error_from_failure(failure).kind(), expected);
        }
    }
}
