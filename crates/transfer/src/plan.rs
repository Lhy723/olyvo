//! Folder expansion, conflict classification and the plan/approve step.
//!
//! Planning is read-only. It lists the source and the destination, expands
//! every selected folder into files, and records exact-path conflicts. Nothing
//! is written and no journal event is produced until an approved transfer is
//! executed.

use crate::backend::{BackendError, BackendErrorKind, CancelToken, RemoteBackend};
use crate::issue::{IssueReason, TransferIssue};
use crate::new_run_id;
use olyvo_domain::{
    CloudEntry, CloudPath, CopyItemStatus, CopyPreview, CopyPreviewItem, CopyRecord, DomainError,
    TransferDirectory, TransferFile, TransferManifest, VerificationLevel,
};
use std::{
    collections::{HashMap, HashSet},
    error::Error,
    fmt,
    time::SystemTime,
};

/// Bounds for a recursive folder scan. The defaults are generous for a
/// desktop transfer but still stop a pathological or looping listing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlanOptions {
    pub max_entries: usize,
    pub max_depth: usize,
}

impl Default for PlanOptions {
    fn default() -> Self {
        Self {
            max_entries: 200_000,
            max_depth: 64,
        }
    }
}

#[derive(Debug)]
pub enum PlanError {
    EmptySelection,
    DuplicateSelection,
    Domain(DomainError),
    Backend(BackendError),
    Cancelled,
    ScanLimit { max_entries: usize },
    DepthLimit { max_depth: usize },
    InvalidListing,
    SourceMissing { name: String },
    SourceKindMismatch { name: String },
    DestinationKindMismatch { name: String },
    NotRetryable,
}

impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptySelection => write!(f, "copy selection is empty"),
            Self::DuplicateSelection => write!(f, "copy selection contains duplicate items"),
            Self::Domain(error) => error.fmt(f),
            Self::Backend(error) => error.fmt(f),
            Self::Cancelled => write!(f, "transfer planning was cancelled"),
            Self::ScanLimit { max_entries } => {
                write!(f, "folder scan exceeded {max_entries} entries")
            }
            Self::DepthLimit { max_depth } => {
                write!(f, "folder scan exceeded {max_depth} levels")
            }
            Self::InvalidListing => write!(f, "backend returned an invalid entry name"),
            Self::SourceMissing { .. } => write!(f, "selected source item is missing"),
            Self::SourceKindMismatch { .. } => {
                write!(f, "selected source item changed kind since it was listed")
            }
            Self::DestinationKindMismatch { .. } => {
                write!(f, "destination has an item of a conflicting kind")
            }
            Self::NotRetryable => write!(f, "run has no unconfirmed items to retry"),
        }
    }
}

impl Error for PlanError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Domain(error) => Some(error),
            Self::Backend(error) => Some(error),
            _ => None,
        }
    }
}

impl From<DomainError> for PlanError {
    fn from(error: DomainError) -> Self {
        Self::Domain(error)
    }
}

impl From<BackendError> for PlanError {
    fn from(error: BackendError) -> Self {
        if error.kind == BackendErrorKind::Cancelled {
            Self::Cancelled
        } else {
            Self::Backend(error)
        }
    }
}

/// A read-only plan that has not been approved yet.
#[derive(Debug)]
pub struct TransferPlan {
    pub(crate) run_id: String,
    pub(crate) manifest: TransferManifest,
    pub(crate) issues: Vec<TransferIssue>,
}

impl TransferPlan {
    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    pub fn manifest(&self) -> &TransferManifest {
        &self.manifest
    }

    pub fn issues(&self) -> &[TransferIssue] {
        &self.issues
    }

    /// Destination paths that already exist and will not be written.
    pub fn conflicts(&self) -> Vec<&str> {
        self.manifest.conflicts()
    }

    /// Explicit approval step. Execution is only reachable from the returned
    /// value, so no code path can execute a plan that was never approved.
    pub fn approve(self) -> ApprovedTransfer {
        ApprovedTransfer {
            run_id: self.run_id,
            manifest: self.manifest,
            issues: self.issues,
        }
    }
}

/// A plan that the caller has explicitly approved for execution.
#[derive(Debug)]
pub struct ApprovedTransfer {
    pub(crate) run_id: String,
    pub(crate) manifest: TransferManifest,
    pub(crate) issues: Vec<TransferIssue>,
}

impl ApprovedTransfer {
    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    pub fn manifest(&self) -> &TransferManifest {
        &self.manifest
    }

    pub fn issues(&self) -> &[TransferIssue] {
        &self.issues
    }
}

/// Expands a folder selection into a per-file manifest without writing.
pub fn plan<B: RemoteBackend>(
    backend: &B,
    source: CloudPath,
    destination: CloudPath,
    selection: Vec<CopyPreviewItem>,
    cancel: &CancelToken,
    options: PlanOptions,
) -> Result<TransferPlan, PlanError> {
    if selection.is_empty() {
        return Err(PlanError::EmptySelection);
    }
    if cancel.is_cancelled() {
        return Err(PlanError::Cancelled);
    }
    let mut names = HashSet::new();
    for item in &selection {
        if !names.insert(item.name.as_str()) {
            return Err(PlanError::DuplicateSelection);
        }
    }
    // Identical/recursive destinations and folder roots that contain the
    // destination keep the same rejection rules as the read-only preview.
    // Destination conflicts are decided per file below, not per folder.
    let _ = CopyPreview::new(source.clone(), destination.clone(), selection.clone(), &[])?;

    let mut budget = Budget::new(options);
    let mut files = Vec::new();
    let mut directories = Vec::new();
    let mut issues = Vec::new();

    for root in &selection {
        if cancel.is_cancelled() {
            return Err(PlanError::Cancelled);
        }
        let root_source = source.join_relative(&root.name)?;
        let root_destination = destination.join_relative(&root.name)?;
        let destination_state = backend.stat(&root_destination, cancel)?;

        if root.is_dir {
            if destination_state.is_some_and(|object| !object.is_dir) {
                return Err(PlanError::DestinationKindMismatch {
                    name: root.name.clone(),
                });
            }
            // A missing folder must not be mistaken for an empty listing.
            let Some(source_state) = backend.stat(&root_source, cancel)? else {
                return Err(PlanError::SourceMissing {
                    name: root.name.clone(),
                });
            };
            if !source_state.is_dir {
                return Err(PlanError::SourceKindMismatch {
                    name: root.name.clone(),
                });
            }
            let mut source_walk = Walk::default();
            walk(
                backend,
                &root_source,
                &root.name,
                0,
                cancel,
                &mut budget,
                &mut source_walk,
            )?;
            let mut destination_walk = Walk::default();
            if destination_state.is_some() {
                walk(
                    backend,
                    &root_destination,
                    &root.name,
                    0,
                    cancel,
                    &mut budget,
                    &mut destination_walk,
                )?;
            }
            merge_folder(
                &source_walk,
                &destination_walk,
                &mut files,
                &mut directories,
                &mut issues,
            );
        } else {
            let source_object = backend.stat(&root_source, cancel)?;
            let Some(source_object) = source_object else {
                return Err(PlanError::SourceMissing {
                    name: root.name.clone(),
                });
            };
            if source_object.is_dir {
                return Err(PlanError::SourceKindMismatch {
                    name: root.name.clone(),
                });
            }
            let bytes = source_object.bytes.or(root.bytes);
            let (status, verification, issue) = match destination_state {
                Some(object) if object.is_dir => (
                    CopyItemStatus::Skipped,
                    VerificationLevel::None,
                    Some(IssueReason::DestinationIsDirectory),
                ),
                Some(object) => existing_file_status(bytes, object.bytes),
                None => (CopyItemStatus::Pending, VerificationLevel::None, None),
            };
            if let Some(reason) = issue {
                issues.push(TransferIssue::new(root.name.clone(), reason));
            }
            files.push(TransferFile {
                relative_path: root.name.clone(),
                bytes,
                status,
                verification,
            });
        }
    }

    let manifest = TransferManifest::new(source, destination, selection, files, directories)?;
    Ok(TransferPlan {
        run_id: new_run_id(SystemTime::now()),
        manifest,
        issues,
    })
}

/// Re-plans a journaled run from its unconfirmed top-level items.
///
/// This is not auto-resume: the caller must ask for it after the user confirms.
/// Planning re-lists the destination, so files confirmed by name and size are
/// skipped and only unconfirmed files become copy candidates.
pub fn retry_plan<B: RemoteBackend>(
    backend: &B,
    record: &CopyRecord,
    cancel: &CancelToken,
    options: PlanOptions,
) -> Result<TransferPlan, PlanError> {
    if !record.is_resumable() {
        return Err(PlanError::NotRetryable);
    }
    let selection: Vec<CopyPreviewItem> = record
        .retry_items()
        .into_iter()
        .map(|item| CopyPreviewItem {
            name: item.name,
            is_dir: item.is_dir,
            // Sizes were never journaled; the new plan re-lists the source.
            bytes: None,
        })
        .collect();
    plan(
        backend,
        record.source.clone(),
        record.destination.clone(),
        selection,
        cancel,
        options,
    )
}

#[derive(Debug)]
struct Budget {
    remaining: usize,
    max_entries: usize,
    max_depth: usize,
}

impl Budget {
    fn new(options: PlanOptions) -> Self {
        Self {
            remaining: options.max_entries,
            max_entries: options.max_entries,
            max_depth: options.max_depth,
        }
    }

    fn spend(&mut self) -> Result<(), PlanError> {
        if self.remaining == 0 {
            return Err(PlanError::ScanLimit {
                max_entries: self.max_entries,
            });
        }
        self.remaining -= 1;
        Ok(())
    }
}

#[derive(Debug, Default)]
struct Walk {
    files: Vec<WalkFile>,
    dirs: Vec<String>,
    empty_dirs: Vec<String>,
}

#[derive(Debug)]
struct WalkFile {
    relative_path: String,
    bytes: Option<u64>,
}

#[allow(clippy::too_many_arguments)]
fn walk<B: RemoteBackend>(
    backend: &B,
    path: &CloudPath,
    relative_path: &str,
    depth: usize,
    cancel: &CancelToken,
    budget: &mut Budget,
    walked: &mut Walk,
) -> Result<(), PlanError> {
    if depth > budget.max_depth {
        return Err(PlanError::DepthLimit {
            max_depth: budget.max_depth,
        });
    }
    if cancel.is_cancelled() {
        return Err(PlanError::Cancelled);
    }
    let entries: Vec<CloudEntry> = backend.list(path, cancel)?;
    let mut had_entries = false;
    for entry in entries {
        if cancel.is_cancelled() {
            return Err(PlanError::Cancelled);
        }
        budget.spend()?;
        let child = path
            .join(&entry.name)
            .map_err(|_| PlanError::InvalidListing)?;
        let child_relative = format!("{relative_path}/{}", entry.name);
        had_entries = true;
        if entry.is_dir {
            walked.dirs.push(child_relative.clone());
            walk(
                backend,
                &child,
                &child_relative,
                depth + 1,
                cancel,
                budget,
                walked,
            )?;
        } else {
            walked.files.push(WalkFile {
                relative_path: child_relative,
                bytes: entry.bytes,
            });
        }
    }
    // A directory with no entries must be created explicitly; a directory with
    // only empty subdirectories is created implicitly by those subdirectories.
    if !had_entries {
        walked.empty_dirs.push(relative_path.to_owned());
    }
    Ok(())
}

fn merge_folder(
    source: &Walk,
    destination: &Walk,
    files: &mut Vec<TransferFile>,
    directories: &mut Vec<TransferDirectory>,
    issues: &mut Vec<TransferIssue>,
) {
    let destination_files: HashMap<&str, Option<u64>> = destination
        .files
        .iter()
        .map(|file| (file.relative_path.as_str(), file.bytes))
        .collect();
    let destination_dirs: HashSet<&str> = destination.dirs.iter().map(String::as_str).collect();

    for source_file in &source.files {
        let path = source_file.relative_path.as_str();
        let (status, verification, issue) =
            if let Some(actual_bytes) = destination_files.get(path).copied() {
                existing_file_status(source_file.bytes, actual_bytes)
            } else if destination_dirs.contains(path) {
                (
                    CopyItemStatus::Skipped,
                    VerificationLevel::None,
                    Some(IssueReason::DestinationIsDirectory),
                )
            } else if blocked_by_file(path, &destination_files) {
                (
                    CopyItemStatus::Skipped,
                    VerificationLevel::None,
                    Some(IssueReason::BlockedByFile),
                )
            } else {
                (CopyItemStatus::Pending, VerificationLevel::None, None)
            };
        if let Some(reason) = issue {
            issues.push(TransferIssue::new(path.to_owned(), reason));
        }
        files.push(TransferFile {
            relative_path: path.to_owned(),
            bytes: source_file.bytes,
            status,
            verification,
        });
    }

    for source_dir in &source.empty_dirs {
        let path = source_dir.as_str();
        let (status, verification, issue) = if destination_dirs.contains(path) {
            (CopyItemStatus::Skipped, VerificationLevel::Presence, None)
        } else if destination_files.contains_key(path) {
            (
                CopyItemStatus::Failed,
                VerificationLevel::None,
                Some(IssueReason::DestinationIsFile),
            )
        } else if blocked_by_file(path, &destination_files) {
            (
                CopyItemStatus::Failed,
                VerificationLevel::None,
                Some(IssueReason::BlockedByFile),
            )
        } else {
            (CopyItemStatus::Pending, VerificationLevel::None, None)
        };
        if let Some(reason) = issue {
            issues.push(TransferIssue::new(path.to_owned(), reason));
        }
        directories.push(TransferDirectory {
            relative_path: path.to_owned(),
            status,
            verification,
        });
    }
}

fn existing_file_status(
    expected: Option<u64>,
    actual: Option<u64>,
) -> (CopyItemStatus, VerificationLevel, Option<IssueReason>) {
    match (expected, actual) {
        (Some(expected), Some(actual)) if expected == actual => {
            (CopyItemStatus::Skipped, VerificationLevel::Size, None)
        }
        (Some(expected), Some(actual)) => (
            CopyItemStatus::Skipped,
            VerificationLevel::Presence,
            Some(IssueReason::SizeMismatch {
                expected: Some(expected),
                actual: Some(actual),
            }),
        ),
        // The exact name exists but its size cannot confirm it. Attempting the
        // copy is safe because the backend never overwrites, so an existing
        // file ends as an explicit skip instead of a silent merge.
        _ => (CopyItemStatus::Pending, VerificationLevel::None, None),
    }
}

fn blocked_by_file(path: &str, destination_files: &HashMap<&str, Option<u64>>) -> bool {
    let mut ancestor = String::new();
    let mut components = path.split('/').peekable();
    while let Some(component) = components.next() {
        if components.peek().is_none() {
            break;
        }
        if !ancestor.is_empty() {
            ancestor.push('/');
        }
        ancestor.push_str(component);
        if destination_files.contains_key(ancestor.as_str()) {
            return true;
        }
    }
    false
}
