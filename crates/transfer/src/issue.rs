//! Per-item issues found during planning, execution or verification.

/// One destination-relative path that could not be copied or verified.
///
/// `path` is what the approval and receipt surfaces show; it is never written
/// to logs. The journal stores only the path, never `reason`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferIssue {
    pub path: String,
    pub reason: IssueReason,
}

impl TransferIssue {
    pub fn new(path: impl Into<String>, reason: IssueReason) -> Self {
        Self {
            path: path.into(),
            reason,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IssueReason {
    /// The destination exists with a different size and will not be overwritten.
    SizeMismatch {
        expected: Option<u64>,
        actual: Option<u64>,
    },
    DestinationIsDirectory,
    DestinationIsFile,
    /// A parent path at the destination is a file, so this file cannot exist.
    BlockedByFile,
    MissingAtDestination,
    HashMismatch,
    /// A copy or directory creation call failed.
    BackendFailed {
        detail: String,
    },
    /// A verification call failed or the manifest path was invalid.
    VerificationFailed {
        detail: String,
    },
    /// The item was already failed before verification ran.
    ItemFailed,
    /// The item was still pending when verification ran.
    NotAttempted,
}
