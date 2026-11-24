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
