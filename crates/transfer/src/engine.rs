//! Execution and verification of an approved transfer.

use crate::backend::{
    BackendErrorKind, CancelToken, CopyOutcome, DirectoryOutcome, HashKind, RemoteBackend,
};
use crate::issue::{IssueReason, TransferIssue};
use crate::plan::ApprovedTransfer;
use crate::unix_seconds;
use olyvo_domain::{
    CopyItemStatus, JournalEvent, TransferManifest, TransferState, VerificationLevel,
};
use olyvo_journal::TransferJournal;
use std::{error::Error, fmt, io, time::SystemTime};

/// A journal append that failed after planning stopped being read-only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalFailure {
    pub kind: io::ErrorKind,
    pub detail: String,
}

impl JournalFailure {
    fn from_io(error: io::Error) -> Self {
        Self {
            kind: error.kind(),
            detail: error.to_string(),
        }
    }
}

impl fmt::Display for JournalFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The detail may contain the local journal path; keep it out of logs.
        write!(f, "journal write failed ({:?})", self.kind)
    }
}

impl Error for JournalFailure {}

/// Final result of one executed run. Per-file detail stays available for the
/// receipt surface; the journal keeps only top-level items and issue paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferOutcome {
    pub run_id: String,
    pub state: TransferState,
    pub manifest: TransferManifest,
    pub issues: Vec<TransferIssue>,
    /// `Some` when a journal event could not be persisted. The remote
    /// operations still happened, so the caller must surface this explicitly.
    pub journal_error: Option<JournalFailure>,
}

impl TransferOutcome {
    pub fn cancelled(&self) -> bool {
        self.state == TransferState::Cancelled
    }

    pub fn is_complete(&self) -> bool {
        self.state == TransferState::Completed
    }

    /// Counts as `(copied, skipped, failed, pending)` files.
    pub fn file_counts(&self) -> (usize, usize, usize, usize) {
        self.manifest.file_counts()
    }

    pub fn copied_files(&self) -> usize {
        self.file_counts().0
    }

    pub fn skipped_files(&self) -> usize {
        self.file_counts().1
    }

    pub fn failed_files(&self) -> usize {
        self.file_counts().2
    }

    pub fn pending_files(&self) -> usize {
        self.file_counts().3
    }

    pub fn copied_directories(&self) -> usize {
        self.manifest
            .empty_directories
            .iter()
            .filter(|directory| directory.status == CopyItemStatus::Copied)
            .count()
    }

    /// Weakest verification level across resolved files and directories.
    pub fn verification_level(&self) -> VerificationLevel {
        self.manifest.verification_level()
    }

    pub fn issue_paths(&self) -> Vec<&str> {
        self.issues
            .iter()
            .map(|issue| issue.path.as_str())
            .collect()
    }
}

/// Result of a verification pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerificationReport {
    pub issues: Vec<TransferIssue>,
    pub cancelled: bool,
}

impl ApprovedTransfer {
    /// Journals `started`, copies every pending item, verifies it, then journals
    /// the terminal state.
    ///
    /// A journal write failure before the first remote write aborts the run
    /// without touching the backend. The backend is responsible for killing and
    /// reaping a cancelled child before [`CopyOutcome::Cancelled`] returns.
    pub fn execute<B: RemoteBackend>(
        self,
        backend: &B,
        journal: &TransferJournal,
        cancel: &CancelToken,
    ) -> TransferOutcome {
        execute_approved(self, backend, journal, cancel)
    }
}

fn execute_approved<B: RemoteBackend>(
    approved: ApprovedTransfer,
    backend: &B,
    journal: &TransferJournal,
    cancel: &CancelToken,
) -> TransferOutcome {
    let ApprovedTransfer {
        run_id,
        mut manifest,
        mut issues,
    } = approved;

    let started = JournalEvent::started(
        &run_id,
        unix_seconds(SystemTime::now()),
        &manifest.source,
        &manifest.destination,
        &manifest.root_items(),
    );
    if let Err(error) = journal.append(&started) {
        return TransferOutcome {
            run_id,
            state: TransferState::Failed,
            manifest,
            issues,
            journal_error: Some(JournalFailure::from_io(error)),
        };
    }

    let mut cancelled = cancel.is_cancelled();
    if !cancelled {
        cancelled = create_directories(backend, &mut manifest, &mut issues, cancel);
    }
    if !cancelled {
        cancelled = copy_files(backend, &mut manifest, &mut issues, cancel);
    }
    if !cancelled {
        let report = verify_manifest(backend, &mut manifest, cancel);
        merge_issues(&mut issues, report.issues);
        cancelled = report.cancelled;
    }

    let state = if cancelled {
        TransferState::Cancelled
    } else if manifest.has_failures() || !issues.is_empty() {
        TransferState::Failed
    } else {
        TransferState::Completed
    };

    let finished = JournalEvent::finished(
        &run_id,
        unix_seconds(SystemTime::now()),
        state,
        &manifest.root_statuses(),
        issue_paths(&issues),
    );
    let journal_error = journal.append(&finished).err().map(JournalFailure::from_io);

    TransferOutcome {
        run_id,
        state,
        manifest,
        issues,
        journal_error,
    }
}

fn create_directories<B: RemoteBackend>(
    backend: &B,
    manifest: &mut TransferManifest,
    issues: &mut Vec<TransferIssue>,
    cancel: &CancelToken,
) -> bool {
    for index in 0..manifest.empty_directories.len() {
        if cancel.is_cancelled() {
            return true;
        }
        if manifest.empty_directories[index].status != CopyItemStatus::Pending {
            continue;
        }
        let relative_path = manifest.empty_directories[index].relative_path.clone();
        let destination = match manifest.destination_path(&relative_path) {
            Ok(destination) => destination,
            Err(_) => {
                manifest.empty_directories[index].status = CopyItemStatus::Failed;
                issues.push(TransferIssue::new(
                    relative_path,
                    IssueReason::VerificationFailed {
                        detail: "invalid manifest path".to_owned(),
                    },
                ));
                continue;
            }
        };
        match backend.ensure_directory(&destination, cancel) {
            Ok(DirectoryOutcome::Created) => {
                manifest.empty_directories[index].status = CopyItemStatus::Copied;
                manifest.empty_directories[index].verification = VerificationLevel::Presence;
            }
            Ok(DirectoryOutcome::Existing) => {
                manifest.empty_directories[index].status = CopyItemStatus::Skipped;
                manifest.empty_directories[index].verification = VerificationLevel::Presence;
            }
            Ok(DirectoryOutcome::Cancelled) => return true,
            Err(error) if error.kind == BackendErrorKind::Cancelled => return true,
            Err(error) => {
                manifest.empty_directories[index].status = CopyItemStatus::Failed;
                issues.push(TransferIssue::new(
                    relative_path,
                    IssueReason::BackendFailed {
                        detail: error.detail,
                    },
                ));
            }
        }
    }
    false
}

fn copy_files<B: RemoteBackend>(
    backend: &B,
    manifest: &mut TransferManifest,
    issues: &mut Vec<TransferIssue>,
    cancel: &CancelToken,
) -> bool {
    for index in 0..manifest.files.len() {
        if cancel.is_cancelled() {
            return true;
        }
        if manifest.files[index].status != CopyItemStatus::Pending {
            continue;
        }
        let relative_path = manifest.files[index].relative_path.clone();
        let source = match manifest.source_path(&relative_path) {
            Ok(source) => source,
            Err(_) => {
                manifest.files[index].status = CopyItemStatus::Failed;
                issues.push(TransferIssue::new(
                    relative_path,
                    IssueReason::VerificationFailed {
                        detail: "invalid manifest path".to_owned(),
                    },
                ));
                continue;
            }
        };
        let destination = match manifest.destination_path(&relative_path) {
            Ok(destination) => destination,
            Err(_) => {
                manifest.files[index].status = CopyItemStatus::Failed;
                issues.push(TransferIssue::new(
                    relative_path,
                    IssueReason::VerificationFailed {
                        detail: "invalid manifest path".to_owned(),
                    },
                ));
                continue;
            }
        };
        match backend.copy_file(&source, &destination, cancel) {
            Ok(CopyOutcome::Copied) => {
                manifest.files[index].status = CopyItemStatus::Copied;
            }
            Ok(CopyOutcome::SkippedExisting) => {
                manifest.files[index].status = CopyItemStatus::Skipped;
            }
            Ok(CopyOutcome::Cancelled) => return true,
            Err(error) if error.kind == BackendErrorKind::Cancelled => return true,
            Err(error) => {
                manifest.files[index].status = CopyItemStatus::Failed;
                issues.push(TransferIssue::new(
                    relative_path,
                    IssueReason::BackendFailed {
                        detail: error.detail,
                    },
                ));
            }
        }
    }
    false
}

/// Verifies every resolved file and empty directory against the destination.
///
/// Pending items are marked failed unless cancellation stops the pass first.
/// The function only reads; it never repairs or overwrites a destination.
pub fn verify_manifest<B: RemoteBackend>(
    backend: &B,
    manifest: &mut TransferManifest,
    cancel: &CancelToken,
) -> VerificationReport {
    let capabilities = backend.capabilities();
    let mut issues = Vec::new();

    for index in 0..manifest.files.len() {
        if cancel.is_cancelled() {
            return VerificationReport {
                issues,
                cancelled: true,
            };
        }
        match manifest.files[index].status {
            CopyItemStatus::Pending => {
                manifest.files[index].status = CopyItemStatus::Failed;
                issues.push(TransferIssue::new(
                    manifest.files[index].relative_path.clone(),
                    IssueReason::NotAttempted,
                ));
                continue;
            }
            CopyItemStatus::Failed => {
                issues.push(TransferIssue::new(
                    manifest.files[index].relative_path.clone(),
                    IssueReason::ItemFailed,
                ));
                continue;
            }
            CopyItemStatus::Copied | CopyItemStatus::Skipped => {}
        }

        // Recompute the level from this pass; a stale plan-time level must not
        // survive if the object has disappeared or changed since then.
        manifest.files[index].verification = VerificationLevel::None;
        let relative_path = manifest.files[index].relative_path.clone();
        let Ok(source) = manifest.source_path(&relative_path) else {
            manifest.files[index].status = CopyItemStatus::Failed;
            issues.push(TransferIssue::new(
                relative_path,
                IssueReason::VerificationFailed {
                    detail: "invalid manifest path".to_owned(),
                },
            ));
            continue;
        };
        let Ok(destination) = manifest.destination_path(&relative_path) else {
            manifest.files[index].status = CopyItemStatus::Failed;
            issues.push(TransferIssue::new(
                relative_path,
                IssueReason::VerificationFailed {
                    detail: "invalid manifest path".to_owned(),
                },
            ));
            continue;
        };

        let object = match backend.stat(&destination, cancel) {
            Ok(object) => object,
            Err(error) if error.kind == BackendErrorKind::Cancelled => {
                return VerificationReport {
                    issues,
                    cancelled: true,
                };
            }
            Err(error) => {
                manifest.files[index].status = CopyItemStatus::Failed;
                issues.push(TransferIssue::new(
                    relative_path,
                    IssueReason::VerificationFailed {
                        detail: error.detail,
                    },
                ));
                continue;
            }
        };
        let Some(object) = object else {
            manifest.files[index].status = CopyItemStatus::Failed;
            issues.push(TransferIssue::new(
                relative_path,
                IssueReason::MissingAtDestination,
            ));
            continue;
        };
        if object.is_dir {
            manifest.files[index].status = CopyItemStatus::Failed;
            issues.push(TransferIssue::new(
                relative_path,
                IssueReason::DestinationIsDirectory,
            ));
            continue;
        }
        // Existence as a file is confirmed even if a later check fails, so the
        // receipt can report "presence only" instead of claiming nothing.
        manifest.files[index].verification = VerificationLevel::Presence;

        let mut level = VerificationLevel::Presence;
        if let (Some(expected), Some(actual)) = (manifest.files[index].bytes, object.bytes) {
            if expected != actual {
                manifest.files[index].status = CopyItemStatus::Failed;
                issues.push(TransferIssue::new(
                    relative_path,
                    IssueReason::SizeMismatch {
                        expected: Some(expected),
                        actual: Some(actual),
                    },
                ));
                continue;
            }
            level = VerificationLevel::Size;
        }

        if capabilities.hash != HashKind::None {
            match (
                backend.hash(&source, cancel),
                backend.hash(&destination, cancel),
            ) {
                (Ok(Some(source_hash)), Ok(Some(destination_hash))) => {
                    if source_hash != destination_hash {
                        manifest.files[index].status = CopyItemStatus::Failed;
                        manifest.files[index].verification = level;
                        issues.push(TransferIssue::new(relative_path, IssueReason::HashMismatch));
                        continue;
                    }
                    level = VerificationLevel::Hash;
                }
                (Err(error), _) | (_, Err(error)) if error.kind == BackendErrorKind::Cancelled => {
                    return VerificationReport {
                        issues,
                        cancelled: true,
                    };
                }
                // A missing or failed hash is a degraded verification, not a
                // write failure: keep the size result instead.
                _ => {}
            }
        }

        manifest.files[index].verification = level;
    }

    for index in 0..manifest.empty_directories.len() {
        if cancel.is_cancelled() {
            return VerificationReport {
                issues,
                cancelled: true,
            };
        }
        match manifest.empty_directories[index].status {
            CopyItemStatus::Pending => {
                manifest.empty_directories[index].status = CopyItemStatus::Failed;
                issues.push(TransferIssue::new(
                    manifest.empty_directories[index].relative_path.clone(),
                    IssueReason::NotAttempted,
                ));
                continue;
            }
            CopyItemStatus::Failed => {
                issues.push(TransferIssue::new(
                    manifest.empty_directories[index].relative_path.clone(),
                    IssueReason::ItemFailed,
                ));
                continue;
            }
            CopyItemStatus::Copied | CopyItemStatus::Skipped => {}
        }

        manifest.empty_directories[index].verification = VerificationLevel::None;
        let relative_path = manifest.empty_directories[index].relative_path.clone();
        let Ok(destination) = manifest.destination_path(&relative_path) else {
            manifest.empty_directories[index].status = CopyItemStatus::Failed;
            issues.push(TransferIssue::new(
                relative_path,
                IssueReason::VerificationFailed {
                    detail: "invalid manifest path".to_owned(),
                },
            ));
            continue;
        };
        match backend.stat(&destination, cancel) {
            Ok(Some(object)) if object.is_dir => {
                manifest.empty_directories[index].verification = VerificationLevel::Presence;
            }
            Ok(Some(_)) => {
                manifest.empty_directories[index].status = CopyItemStatus::Failed;
                issues.push(TransferIssue::new(
                    relative_path,
                    IssueReason::DestinationIsFile,
                ));
            }
            Ok(None) => {
                manifest.empty_directories[index].status = CopyItemStatus::Failed;
                issues.push(TransferIssue::new(
                    relative_path,
                    IssueReason::MissingAtDestination,
                ));
            }
            Err(error) if error.kind == BackendErrorKind::Cancelled => {
                return VerificationReport {
                    issues,
                    cancelled: true,
                };
            }
            Err(error) => {
                manifest.empty_directories[index].status = CopyItemStatus::Failed;
                issues.push(TransferIssue::new(
                    relative_path,
                    IssueReason::VerificationFailed {
                        detail: error.detail,
                    },
                ));
            }
        }
    }

    VerificationReport {
        issues,
        cancelled: false,
    }
}

fn merge_issues(target: &mut Vec<TransferIssue>, new: Vec<TransferIssue>) {
    target.extend(new);
    target.sort_by(|left, right| left.path.cmp(&right.path));
    target.dedup_by(|left, right| left.path.as_str() == right.path.as_str());
}

fn issue_paths(issues: &[TransferIssue]) -> Vec<String> {
    let mut paths: Vec<String> = issues.iter().map(|issue| issue.path.clone()).collect();
    paths.sort();
    paths.dedup();
    paths
}
