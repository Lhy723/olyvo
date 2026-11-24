//! Execution and verification of an approved transfer.

use crate::backend::{
    BackendErrorKind, CancelToken, CopyOutcome, CopyPair, DirectoryOutcome, HashKind,
    RemoteBackend, TransferProgress,
};
use crate::issue::{IssueReason, TransferIssue};
use crate::plan::ApprovedTransfer;
use crate::unix_seconds;
use olyvo_domain::{
    CopyItemStatus, JournalEvent, TransferManifest, TransferState, VerificationLevel,
};
use olyvo_journal::TransferJournal;
use std::{collections::HashMap, error::Error, fmt, io, time::SystemTime};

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

/// Journal sink used by the transfer engine.
///
/// [`TransferJournal`] implements this; the trait exists so tests can fail one
/// event kind without making the journal path unusable. Per-item checkpoint
/// failures are reported, never treated as completion.
pub trait JournalSink {
    fn append(&self, event: &JournalEvent) -> io::Result<()>;
}

impl JournalSink for TransferJournal {
    fn append(&self, event: &JournalEvent) -> io::Result<()> {
        TransferJournal::append(self, event)
    }
}

/// Final result of one executed run. Per-file detail stays available for the
/// receipt surface; the journal keeps only top-level items, issue paths and
/// per-item checkpoints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferOutcome {
    pub run_id: String,
    pub state: TransferState,
    pub manifest: TransferManifest,
    pub issues: Vec<TransferIssue>,
    /// `Some` when a journal event could not be persisted. The remote
    /// operations still happened, so the caller must surface this explicitly.
    pub journal_error: Option<JournalFailure>,
    /// Per-item checkpoint appends that failed. Checkpoints are best-effort
    /// evidence: the run continues, verification still decides the state and
    /// `started`/`finished` remain the mandatory journal gates.
    pub checkpoint_failures: usize,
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

/// Ordered stages of an executed run.
///
/// A caller can show "creating folders", "copying" and "verifying" without
/// inventing sub-stages: the engine reports a phase only when it starts one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferPhase {
    CreatingDirectories,
    Copying,
    Verifying,
}

/// Read-only progress callbacks for one running transfer.
///
/// The engine reports only facts it observed: a phase change, the item it is
/// about to work on, the status/verification of a resolved item, and the byte
/// progress a backend actually measured with
/// [`RemoteBackend::copy_file_reporting`]. There is no percentage here: a UI
/// must render unknown bytes and unknown rates as unknown rather than deriving
/// them from elapsed time.
///
/// Callbacks run on the executing thread, not the UI thread. Implementations
/// must be cheap and must not call back into the engine.
pub trait TransferObserver {
    fn phase(&self, _phase: TransferPhase) {}
    fn item_started(&self, _relative_path: &str, _is_dir: bool) {}
    fn item_finished(
        &self,
        _relative_path: &str,
        _status: CopyItemStatus,
        _verification: VerificationLevel,
    ) {
    }
    /// Byte progress of the copy running right now.
    ///
    /// Never fabricated: it is only called when a backend observed a snapshot,
    /// and one group of files may share a single child, so it describes the copy
    /// in flight rather than one file.
    fn transfer_progress(&self, _progress: TransferProgress) {}
}

/// Observer for callers that only need the final outcome.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopObserver;

impl TransferObserver for NoopObserver {}

impl ApprovedTransfer {
    /// Journals `started`, copies every pending item, verifies it, then journals
    /// the terminal state. Each resolved item also writes a checkpoint.
    ///
    /// A journal write failure before the first remote write aborts the run
    /// without touching the backend. A per-item checkpoint failure does not
    /// abort: the run continues, the outcome reports it in
    /// [`TransferOutcome::checkpoint_failures`] and `finished` stays the
    /// terminal gate. The backend is responsible for killing and reaping a
    /// cancelled child before [`CopyOutcome::Cancelled`] returns.
    pub fn execute<B: RemoteBackend, J: JournalSink + ?Sized>(
        self,
        backend: &B,
        journal: &J,
        cancel: &CancelToken,
    ) -> TransferOutcome {
        self.execute_with_observer(backend, journal, cancel, &NoopObserver)
    }

    /// Same run as [`Self::execute`], with read-only progress callbacks.
    ///
    /// The journal order and wire tokens are unchanged: `started` is still the
    /// first append and no observer callback can precede it.
    pub fn execute_with_observer<
        B: RemoteBackend,
        J: JournalSink + ?Sized,
        O: TransferObserver + ?Sized,
    >(
        self,
        backend: &B,
        journal: &J,
        cancel: &CancelToken,
        observer: &O,
    ) -> TransferOutcome {
        execute_approved(self, backend, journal, cancel, observer)
    }
}

/// Writes per-item checkpoints immediately and remembers the last evidence per
/// path, so a routine copy→verify pair does not append an identical line (and
/// its fsync) twice.
///
/// A checkpoint is never allowed to turn into a completion claim: a failed
/// append leaves the item without a checkpoint, and the in-memory outcome still
/// comes from the copy/verify results. The last-evidence map is only updated
/// after a successful append, so a later verification can retry a failed copy
/// checkpoint with stronger evidence.
struct CheckpointWriter<'a, J: JournalSink + ?Sized> {
    journal: &'a J,
    run_id: &'a str,
    failures: usize,
    first_error: Option<JournalFailure>,
    last_by_path: HashMap<String, (CopyItemStatus, VerificationLevel)>,
}

impl<'a, J: JournalSink + ?Sized> CheckpointWriter<'a, J> {
    fn new(journal: &'a J, run_id: &'a str) -> Self {
        Self {
            journal,
            run_id,
            failures: 0,
            first_error: None,
            last_by_path: HashMap::new(),
        }
    }

    fn record(
        &mut self,
        relative_path: &str,
        status: CopyItemStatus,
        verification: VerificationLevel,
    ) {
        if let Some(&(last_status, last_verification)) = self.last_by_path.get(relative_path)
            && last_status == status
            && verification <= last_verification
        {
            return;
        }
        let event = JournalEvent::item_finished(
            self.run_id,
            unix_seconds(SystemTime::now()),
            relative_path,
            status,
            verification,
        );
        match self.journal.append(&event) {
            Ok(()) => {
                self.last_by_path
                    .insert(relative_path.to_owned(), (status, verification));
            }
            Err(error) => {
                self.failures += 1;
                if self.first_error.is_none() {
                    self.first_error = Some(JournalFailure::from_io(error));
                }
            }
        }
    }
}

fn execute_approved<B: RemoteBackend, J: JournalSink + ?Sized, O: TransferObserver + ?Sized>(
    approved: ApprovedTransfer,
    backend: &B,
    journal: &J,
    cancel: &CancelToken,
    observer: &O,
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
            checkpoint_failures: 0,
        };
    }

    let mut checkpoints = CheckpointWriter::new(journal, &run_id);
    let mut cancelled = cancel.is_cancelled();
    if !cancelled {
        observer.phase(TransferPhase::CreatingDirectories);
        cancelled = create_directories(
            backend,
            &mut manifest,
            &mut issues,
            cancel,
            observer,
            &mut |path, status, verification| {
                checkpoints.record(path, status, verification);
                observer.item_finished(path, status, verification);
            },
        );
    }
    if !cancelled {
        observer.phase(TransferPhase::Copying);
        cancelled = copy_files(
            backend,
            &mut manifest,
            &mut issues,
            cancel,
            observer,
            &mut |path, status, verification| {
                checkpoints.record(path, status, verification);
                observer.item_finished(path, status, verification);
            },
        );
    }
    if !cancelled {
        observer.phase(TransferPhase::Verifying);
        let report = verify_manifest_inner(
            backend,
            &mut manifest,
            cancel,
            observer,
            &mut |path, status, verification| {
                checkpoints.record(path, status, verification);
                observer.item_finished(path, status, verification);
            },
        );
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
    let checkpoint_failures = checkpoints.failures;
    let mut journal_error = checkpoints.first_error.take();
    if let Err(error) = journal.append(&finished)
        && journal_error.is_none()
    {
        journal_error = Some(JournalFailure::from_io(error));
    }

    TransferOutcome {
        run_id,
        state,
        manifest,
        issues,
        journal_error,
        checkpoint_failures,
    }
}

fn create_directories<B: RemoteBackend, O: TransferObserver + ?Sized>(
    backend: &B,
    manifest: &mut TransferManifest,
    issues: &mut Vec<TransferIssue>,
    cancel: &CancelToken,
    observer: &O,
    checkpoint: &mut dyn FnMut(&str, CopyItemStatus, VerificationLevel),
) -> bool {
    for index in 0..manifest.empty_directories.len() {
        if cancel.is_cancelled() {
            return true;
        }
        if manifest.empty_directories[index].status != CopyItemStatus::Pending {
            continue;
        }
        let relative_path = manifest.empty_directories[index].relative_path.clone();
        observer.item_started(&relative_path, true);
        let destination = match manifest.destination_path(&relative_path) {
            Ok(destination) => destination,
            Err(_) => {
                manifest.empty_directories[index].status = CopyItemStatus::Failed;
                issues.push(TransferIssue::new(
                    relative_path.clone(),
                    IssueReason::VerificationFailed {
                        detail: "invalid manifest path".to_owned(),
                    },
                ));
                checkpoint(
                    &relative_path,
                    CopyItemStatus::Failed,
                    VerificationLevel::None,
                );
                continue;
            }
        };
        match backend.ensure_directory(&destination, cancel) {
            Ok(DirectoryOutcome::Created) => {
                manifest.empty_directories[index].status = CopyItemStatus::Copied;
                manifest.empty_directories[index].verification = VerificationLevel::Presence;
                checkpoint(
                    &relative_path,
                    CopyItemStatus::Copied,
                    VerificationLevel::Presence,
                );
            }
            Ok(DirectoryOutcome::Existing) => {
                manifest.empty_directories[index].status = CopyItemStatus::Skipped;
                manifest.empty_directories[index].verification = VerificationLevel::Presence;
                checkpoint(
                    &relative_path,
                    CopyItemStatus::Skipped,
                    VerificationLevel::Presence,
                );
            }
            Ok(DirectoryOutcome::Cancelled) => return true,
            Err(error) if error.kind == BackendErrorKind::Cancelled => return true,
            Err(error) => {
                manifest.empty_directories[index].status = CopyItemStatus::Failed;
                issues.push(TransferIssue::new(
                    relative_path.clone(),
                    IssueReason::BackendFailed {
                        detail: error.detail,
                    },
                ));
                checkpoint(
                    &relative_path,
                    CopyItemStatus::Failed,
                    VerificationLevel::None,
                );
            }
        }
    }
    false
}

/// Resolves one manifest path against both roots.
fn copy_pair(manifest: &TransferManifest, relative_path: &str) -> Option<CopyPair> {
    let source = manifest.source_path(relative_path).ok()?;
    let destination = manifest.destination_path(relative_path).ok()?;
    Some(CopyPair {
        source,
        destination,
    })
}

/// How many files one batch may carry. Chosen so a stalled batch can never
/// freeze the progress counter for long: with the measured ~6 s per small file
/// a full piece still finishes in a couple of minutes, and it stays far below
/// any provider's `--files-from` comfort zone.
const MAX_BATCH_FILES: usize = 32;

/// Copies every pending file, batching consecutive files that share both
/// parents into one [`RemoteBackend::copy_batch`] call.
///
/// Status, checkpoint and issue handling are per file and identical to the
/// one-call-per-file path; only the number of backend calls changes, so a
/// backend can amortise provider setup across one directory. A run of one
/// file is exactly the historical behaviour.
fn copy_files<B: RemoteBackend, O: TransferObserver + ?Sized>(
    backend: &B,
    manifest: &mut TransferManifest,
    issues: &mut Vec<TransferIssue>,
    cancel: &CancelToken,
    observer: &O,
    checkpoint: &mut dyn FnMut(&str, CopyItemStatus, VerificationLevel),
) -> bool {
    let mut index = 0;
    while index < manifest.files.len() {
        if cancel.is_cancelled() {
            return true;
        }
        if manifest.files[index].status != CopyItemStatus::Pending {
            index += 1;
            continue;
        }
        let relative_path = manifest.files[index].relative_path.clone();
        let Some(first) = copy_pair(manifest, &relative_path) else {
            manifest.files[index].status = CopyItemStatus::Failed;
            issues.push(TransferIssue::new(
                relative_path.clone(),
                IssueReason::VerificationFailed {
                    detail: "invalid manifest path".to_owned(),
                },
            ));
            checkpoint(
                &relative_path,
                CopyItemStatus::Failed,
                VerificationLevel::None,
            );
            index += 1;
            continue;
        };

        // Grow the run while the next pending file keeps both parents, so one
        // batch never spans two directories on either side. The cap bounds how
        // long the UI can sit on an unchanged counter: a whole-folder batch
        // reports nothing until its child exits, so a large directory is split
        // into pieces that each refresh progress when they finish.
        let source_parent = first.source.parent();
        let destination_parent = first.destination.parent();
        let mut pairs = vec![first];
        let mut indices = vec![index];
        let mut next = index + 1;
        while indices.len() < MAX_BATCH_FILES
            && next < manifest.files.len()
            && manifest.files[next].status == CopyItemStatus::Pending
        {
            let candidate = manifest.files[next].relative_path.clone();
            let Some(pair) = copy_pair(manifest, &candidate) else {
                // Handled per file by the next pass of the outer loop.
                break;
            };
            if pair.source.parent() != source_parent
                || pair.destination.parent() != destination_parent
            {
                break;
            }
            pairs.push(pair);
            indices.push(next);
            next += 1;
        }

        for &index in &indices {
            let relative_path = manifest.files[index].relative_path.clone();
            observer.item_started(&relative_path, false);
        }
        // Only the backend can measure bytes; a backend that cannot simply never
        // calls this, so the UI keeps its item-count text instead of a rate.
        let mut on_progress = |progress: TransferProgress| observer.transfer_progress(progress);
        let results = backend.copy_batch_reporting(&pairs, cancel, &mut on_progress);
        for (position, &index) in indices.iter().enumerate() {
            let relative_path = manifest.files[index].relative_path.clone();
            match results.get(position) {
                Some(Ok(CopyOutcome::Copied)) => {
                    manifest.files[index].status = CopyItemStatus::Copied;
                    // Verification follows and refines this checkpoint.
                    checkpoint(
                        &relative_path,
                        CopyItemStatus::Copied,
                        VerificationLevel::None,
                    );
                }
                Some(Ok(CopyOutcome::SkippedExisting)) => {
                    manifest.files[index].status = CopyItemStatus::Skipped;
                    checkpoint(
                        &relative_path,
                        CopyItemStatus::Skipped,
                        VerificationLevel::None,
                    );
                }
                Some(Ok(CopyOutcome::Cancelled)) => return true,
                Some(Err(error)) if error.kind == BackendErrorKind::Cancelled => return true,
                Some(Err(error)) => {
                    manifest.files[index].status = CopyItemStatus::Failed;
                    issues.push(TransferIssue::new(
                        relative_path.clone(),
                        IssueReason::BackendFailed {
                            detail: error.detail.clone(),
                        },
                    ));
                    checkpoint(
                        &relative_path,
                        CopyItemStatus::Failed,
                        VerificationLevel::None,
                    );
                }
                // A backend reported fewer results than inputs. Nothing
                // observed this file, so it is a failure, never a success.
                None => {
                    manifest.files[index].status = CopyItemStatus::Failed;
                    issues.push(TransferIssue::new(
                        relative_path.clone(),
                        IssueReason::BackendFailed {
                            detail: "backend returned no result for this file".to_owned(),
                        },
                    ));
                    checkpoint(
                        &relative_path,
                        CopyItemStatus::Failed,
                        VerificationLevel::None,
                    );
                }
            }
        }
        index = next;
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
    verify_manifest_inner(backend, manifest, cancel, &NoopObserver, &mut |_, _, _| {})
}

fn verify_manifest_inner<B: RemoteBackend, O: TransferObserver + ?Sized>(
    backend: &B,
    manifest: &mut TransferManifest,
    cancel: &CancelToken,
    observer: &O,
    checkpoint: &mut dyn FnMut(&str, CopyItemStatus, VerificationLevel),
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
        let relative_path = manifest.files[index].relative_path.clone();
        observer.item_started(&relative_path, false);
        match manifest.files[index].status {
            CopyItemStatus::Pending => {
                manifest.files[index].status = CopyItemStatus::Failed;
                issues.push(TransferIssue::new(
                    relative_path.clone(),
                    IssueReason::NotAttempted,
                ));
                checkpoint(
                    &relative_path,
                    CopyItemStatus::Failed,
                    manifest.files[index].verification,
                );
                continue;
            }
            CopyItemStatus::Failed => {
                issues.push(TransferIssue::new(
                    relative_path.clone(),
                    IssueReason::ItemFailed,
                ));
                checkpoint(
                    &relative_path,
                    CopyItemStatus::Failed,
                    manifest.files[index].verification,
                );
                continue;
            }
            CopyItemStatus::Copied | CopyItemStatus::Skipped => {}
        }

        // Recompute the level from this pass; a stale plan-time level must not
        // survive if the object has disappeared or changed since then.
        manifest.files[index].verification = VerificationLevel::None;
        let Ok(source) = manifest.source_path(&relative_path) else {
            manifest.files[index].status = CopyItemStatus::Failed;
            issues.push(TransferIssue::new(
                relative_path.clone(),
                IssueReason::VerificationFailed {
                    detail: "invalid manifest path".to_owned(),
                },
            ));
            checkpoint(
                &relative_path,
                CopyItemStatus::Failed,
                VerificationLevel::None,
            );
            continue;
        };
        let Ok(destination) = manifest.destination_path(&relative_path) else {
            manifest.files[index].status = CopyItemStatus::Failed;
            issues.push(TransferIssue::new(
                relative_path.clone(),
                IssueReason::VerificationFailed {
                    detail: "invalid manifest path".to_owned(),
                },
            ));
            checkpoint(
                &relative_path,
                CopyItemStatus::Failed,
                VerificationLevel::None,
            );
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
                    relative_path.clone(),
                    IssueReason::VerificationFailed {
                        detail: error.detail,
                    },
                ));
                checkpoint(
                    &relative_path,
                    CopyItemStatus::Failed,
                    VerificationLevel::None,
                );
                continue;
            }
        };
        let Some(object) = object else {
            manifest.files[index].status = CopyItemStatus::Failed;
            issues.push(TransferIssue::new(
                relative_path.clone(),
                IssueReason::MissingAtDestination,
            ));
            checkpoint(
                &relative_path,
                CopyItemStatus::Failed,
                VerificationLevel::None,
            );
            continue;
        };
        if object.is_dir {
            manifest.files[index].status = CopyItemStatus::Failed;
            issues.push(TransferIssue::new(
                relative_path.clone(),
                IssueReason::DestinationIsDirectory,
            ));
            checkpoint(
                &relative_path,
                CopyItemStatus::Failed,
                VerificationLevel::None,
            );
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
                    relative_path.clone(),
                    IssueReason::SizeMismatch {
                        expected: Some(expected),
                        actual: Some(actual),
                    },
                ));
                checkpoint(&relative_path, CopyItemStatus::Failed, level);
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
                        issues.push(TransferIssue::new(
                            relative_path.clone(),
                            IssueReason::HashMismatch,
                        ));
                        checkpoint(&relative_path, CopyItemStatus::Failed, level);
                        continue;
                    }
                    level = VerificationLevel::Hash;
                }
                (Err(error), _) | (_, Err(error)) if error.kind == BackendErrorKind::Cancelled => {
                    // Presence (and possibly size) was confirmed before the
                    // cancellation; record that evidence, never more.
                    checkpoint(&relative_path, manifest.files[index].status, level);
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
        checkpoint(&relative_path, manifest.files[index].status, level);
    }

    for index in 0..manifest.empty_directories.len() {
        if cancel.is_cancelled() {
            return VerificationReport {
                issues,
                cancelled: true,
            };
        }
        let relative_path = manifest.empty_directories[index].relative_path.clone();
        observer.item_started(&relative_path, true);
        match manifest.empty_directories[index].status {
            CopyItemStatus::Pending => {
                manifest.empty_directories[index].status = CopyItemStatus::Failed;
                issues.push(TransferIssue::new(
                    relative_path.clone(),
                    IssueReason::NotAttempted,
                ));
                checkpoint(
                    &relative_path,
                    CopyItemStatus::Failed,
                    manifest.empty_directories[index].verification,
                );
                continue;
            }
            CopyItemStatus::Failed => {
                issues.push(TransferIssue::new(
                    relative_path.clone(),
                    IssueReason::ItemFailed,
                ));
                checkpoint(
                    &relative_path,
                    CopyItemStatus::Failed,
                    manifest.empty_directories[index].verification,
                );
                continue;
            }
            CopyItemStatus::Copied | CopyItemStatus::Skipped => {}
        }

        manifest.empty_directories[index].verification = VerificationLevel::None;
        let Ok(destination) = manifest.destination_path(&relative_path) else {
            manifest.empty_directories[index].status = CopyItemStatus::Failed;
            issues.push(TransferIssue::new(
                relative_path.clone(),
                IssueReason::VerificationFailed {
                    detail: "invalid manifest path".to_owned(),
                },
            ));
            checkpoint(
                &relative_path,
                CopyItemStatus::Failed,
                VerificationLevel::None,
            );
            continue;
        };
        match backend.stat(&destination, cancel) {
            Ok(Some(object)) if object.is_dir => {
                manifest.empty_directories[index].verification = VerificationLevel::Presence;
                checkpoint(
                    &relative_path,
                    manifest.empty_directories[index].status,
                    VerificationLevel::Presence,
                );
            }
            Ok(Some(_)) => {
                manifest.empty_directories[index].status = CopyItemStatus::Failed;
                issues.push(TransferIssue::new(
                    relative_path.clone(),
                    IssueReason::DestinationIsFile,
                ));
                checkpoint(
                    &relative_path,
                    CopyItemStatus::Failed,
                    VerificationLevel::None,
                );
            }
            Ok(None) => {
                manifest.empty_directories[index].status = CopyItemStatus::Failed;
                issues.push(TransferIssue::new(
                    relative_path.clone(),
                    IssueReason::MissingAtDestination,
                ));
                checkpoint(
                    &relative_path,
                    CopyItemStatus::Failed,
                    VerificationLevel::None,
                );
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
                    relative_path.clone(),
                    IssueReason::VerificationFailed {
                        detail: error.detail,
                    },
                ));
                checkpoint(
                    &relative_path,
                    CopyItemStatus::Failed,
                    VerificationLevel::None,
                );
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
