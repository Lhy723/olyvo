//! The only boundary through which the engine touches remote storage.

use olyvo_domain::{CloudEntry, CloudPath};
use std::{
    error::Error,
    fmt,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

/// Cooperative cancellation shared by the caller and a backend operation.
#[derive(Debug, Clone, Default)]
pub struct CancelToken {
    cancelled: Arc<AtomicBool>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks the operation as cancelled. Safe to call from another thread.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// The shared flag, for adapters whose process loop polls an `AtomicBool`.
    ///
    /// A backend must still kill and reap any child before reporting
    /// [`crate::CopyOutcome::Cancelled`]; the flag only requests it.
    pub fn flag(&self) -> &AtomicBool {
        &self.cancelled
    }
}

/// The kind of object found at a destination path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoteObject {
    pub is_dir: bool,
    /// `None` when the backend cannot report a size.
    pub bytes: Option<u64>,
}

/// Highest completed fraction a still-running copy may report.
///
/// A provider's own accounting can reach 100% before the destination is
/// verified, and only verification may claim completion.
const RUNNING_FRACTION_CAP: f64 = 0.99;

/// Live byte progress one backend observed while its copy ran.
///
/// The numbers are what the provider's transfer process measured, passed
/// through unchanged. A field it could not measure stays `0`/`None`: callers
/// must render those as unknown instead of estimating from elapsed time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TransferProgress {
    /// Bytes transferred so far by the running copy.
    pub bytes: u64,
    /// Bytes that copy planned; `0` when the provider reported no total.
    pub total_bytes: u64,
    /// Instantaneous rate in bytes per second; `0` when not measured yet.
    pub speed_bps: u64,
    /// Remaining seconds as the provider estimated them; `None` when unknown.
    pub eta_secs: Option<u64>,
}

impl TransferProgress {
    /// Completed fraction, or `None` when no total was reported.
    ///
    /// Clamped to at most `0.99`: `bytes == total_bytes` merely means the copy
    /// child finished writing, which is not the same as a verified transfer.
    pub fn progress_fraction(&self) -> Option<f64> {
        if self.total_bytes == 0 {
            return None;
        }
        let done = self.bytes.min(self.total_bytes) as f64;
        Some((done / self.total_bytes as f64).min(RUNNING_FRACTION_CAP))
    }
}

/// Outcome of one file copy. The trait intentionally has no overwrite variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyOutcome {
    Copied,
    /// The destination already exists and was left untouched.
    SkippedExisting,
    /// Cancellation, returned only after any child process was killed and reaped.
    Cancelled,
}

/// One planned file: source and destination are fully qualified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyPair {
    pub source: CloudPath,
    pub destination: CloudPath,
}

/// Per-file result of a batch, in the same order as the input.
pub type BatchCopyResults = Vec<Result<CopyOutcome, BackendError>>;

/// Outcome of creating one directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectoryOutcome {
    Created,
    /// The directory already existed; nothing was written.
    Existing,
    /// Cancellation, returned only after any child process was killed and reaped.
    Cancelled,
}

/// Explicitness of a backend feature, independent of any provider SDK.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CapabilityAvailability {
    #[default]
    Unknown,
    Supported,
    Unsupported,
}

/// Case behavior explicitly reported by a backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseSensitivity {
    Sensitive,
    Insensitive,
}

/// Content hash a backend can expose for verification.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum HashKind {
    #[default]
    None,
    Md5,
    Sha256,
}

/// Conservative capabilities a backend has actually observed.
///
/// Unknown is never upgraded to supported, and these hints never authorize a
/// destructive operation or a verification level by themselves.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BackendCapabilities {
    pub hash: HashKind,
    pub server_side_copy: CapabilityAvailability,
    pub case_sensitivity: Option<CaseSensitivity>,
    pub mod_time: CapabilityAvailability,
    pub versioning: CapabilityAvailability,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendErrorKind {
    NotFound,
    Failed,
    InvalidResponse,
    Io,
    Cancelled,
}

/// A typed backend failure.
///
/// `detail` is optional display text supplied by the implementation. It must
/// never contain raw stderr, credentials or tokens; the engine only uses it in
/// the in-memory outcome and never writes it to the journal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendError {
    pub kind: BackendErrorKind,
    pub detail: String,
}

impl BackendError {
    pub fn new(kind: BackendErrorKind, detail: impl Into<String>) -> Self {
        Self {
            kind,
            detail: detail.into(),
        }
    }

    pub fn failed(detail: impl Into<String>) -> Self {
        Self::new(BackendErrorKind::Failed, detail)
    }

    pub fn cancelled() -> Self {
        Self::new(BackendErrorKind::Cancelled, "cancelled")
    }
}

impl fmt::Display for BackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Deliberately does not repeat `detail`: raw backend output is not
        // safe to surface by default.
        match self.kind {
            BackendErrorKind::NotFound => write!(f, "backend object is missing"),
            BackendErrorKind::Failed => write!(f, "backend operation failed"),
            BackendErrorKind::InvalidResponse => write!(f, "backend returned an invalid response"),
            BackendErrorKind::Io => write!(f, "backend I/O failed"),
            BackendErrorKind::Cancelled => write!(f, "backend operation was cancelled"),
        }
    }
}

impl Error for BackendError {}

/// Remote operations the transfer engine is allowed to perform.
///
/// There is deliberately no overwrite, delete, move or sync method. A file
/// copy is file-to-file only, so a folder cannot be merged as a single unit.
pub trait RemoteBackend {
    fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities::default()
    }

    /// Applies the approved task's bandwidth policy immediately before its
    /// first copy child starts. Backends without bandwidth control ignore it.
    fn set_transfer_bandwidth_limit(&self, _kibps: Option<u32>) {}

    /// Lists one directory, non-recursively.
    fn list(&self, path: &CloudPath, cancel: &CancelToken)
    -> Result<Vec<CloudEntry>, BackendError>;

    /// Returns `None` only when the path does not exist.
    fn stat(
        &self,
        path: &CloudPath,
        cancel: &CancelToken,
    ) -> Result<Option<RemoteObject>, BackendError>;

    /// Copies one file without overwriting.
    ///
    /// If the destination already exists, return [`CopyOutcome::SkippedExisting`]
    /// instead of writing. A cancellation must kill and reap any child process
    /// before [`CopyOutcome::Cancelled`] is returned, so callers can safely
    /// journal the terminal state afterwards.
    fn copy_file(
        &self,
        source: &CloudPath,
        destination: &CloudPath,
        cancel: &CancelToken,
    ) -> Result<CopyOutcome, BackendError>;

    /// Copies files that share one destination directory.
    ///
    /// The default is the per-file loop; backends may amortise provider setup
    /// across the group. Implementations must never overwrite and must return
    /// one result per input, in order; cancellation must kill and reap any
    /// child before a [`CopyOutcome::Cancelled`] result is returned.
    ///
    /// A short batch is not an error: a backend that stops early (for example
    /// on cancellation) simply reports fewer results, and the engine treats an
    /// unreported file as failed rather than as copied.
    fn copy_batch(&self, pairs: &[CopyPair], cancel: &CancelToken) -> BatchCopyResults {
        pairs
            .iter()
            .map(|pair| self.copy_file(&pair.source, &pair.destination, cancel))
            .collect()
    }

    /// [`Self::copy_file`] that also reports live byte progress.
    ///
    /// `on_progress` is called with each snapshot the backend observes while the
    /// copy runs, so a caller can show a rate and an ETA instead of only elapsed
    /// time. Progress is advisory: it never changes the outcome, and a backend
    /// that cannot measure bytes simply never calls it.
    fn copy_file_reporting(
        &self,
        source: &CloudPath,
        destination: &CloudPath,
        cancel: &CancelToken,
        on_progress: &mut dyn FnMut(TransferProgress),
    ) -> Result<CopyOutcome, BackendError> {
        let _ = on_progress;
        self.copy_file(source, destination, cancel)
    }

    /// [`Self::copy_batch`] that also reports live byte progress.
    ///
    /// One group may run as a single provider child, so a snapshot can cover the
    /// whole group: it is a throughput reading and never a per-file result.
    fn copy_batch_reporting(
        &self,
        pairs: &[CopyPair],
        cancel: &CancelToken,
        on_progress: &mut dyn FnMut(TransferProgress),
    ) -> BatchCopyResults {
        let _ = on_progress;
        self.copy_batch(pairs, cancel)
    }

    /// Creates one directory without replacing anything.
    ///
    /// Returns [`DirectoryOutcome::Existing`] when the path is already a
    /// directory, and an error when a non-directory object occupies it.
    fn ensure_directory(
        &self,
        path: &CloudPath,
        cancel: &CancelToken,
    ) -> Result<DirectoryOutcome, BackendError>;

    /// Content hash used only when [`Self::capabilities`] advertises one.
    fn hash(&self, path: &CloudPath, cancel: &CancelToken) -> Result<Option<String>, BackendError> {
        let _ = (path, cancel);
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::TransferProgress;

    fn progress(bytes: u64, total_bytes: u64) -> TransferProgress {
        TransferProgress {
            bytes,
            total_bytes,
            speed_bps: 1_000,
            eta_secs: Some(3),
        }
    }

    #[test]
    fn a_missing_total_never_yields_a_fraction() {
        assert_eq!(progress(5, 0).progress_fraction(), None);
    }

    #[test]
    fn a_running_copy_never_reports_completion() {
        assert_eq!(progress(50, 100).progress_fraction(), Some(0.5));
        // The child can report `bytes == total` while it is still writing, and a
        // retry can even overshoot; only verification may claim completion.
        assert_eq!(progress(100, 100).progress_fraction(), Some(0.99));
        assert_eq!(progress(200, 100).progress_fraction(), Some(0.99));
    }
}
