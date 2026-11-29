//! Transport-neutral domain models and invariants.
//! This crate must not import GPUI, rclone, HTTP clients, or SQLite.

use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    error::Error,
    fmt,
};

mod diff;
mod export;
mod fmt_util;
mod receipt;

pub use diff::{
    FolderCopyPlan, FolderDiffEntry, FolderDiffSummary, HashComparison, RecursiveDiffEntry,
    RecursiveFolderDiffSummary, RelativeDiffFile, compare_directories, compare_hash_maps,
    compare_relative_files,
};
pub use export::{
    DuplicateExportRow, ExportFormat, ExportRow, ReceiptExportRow, render_csv,
    render_duplicate_csv, render_duplicate_markdown, render_markdown, render_receipt_csv,
    render_receipt_markdown,
};
pub use fmt_util::{
    civil_from_days, format_bytes_human, format_bytes_human_up_to_gb, format_bytes_iec,
    format_duration_compact, format_unix_utc, format_unix_utc_minute, format_unix_utc_signed,
    now_unix_secs, now_unix_secs_signed,
};
pub use receipt::{
    ErrorObject, ErrorTemplate, FailureCause, HashCapability, NextStep, PartialArtifacts,
    ReceiptItem, ReceiptState, ReceiptStatus, ReceiptSummary, TransferReceipt,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DomainError {
    InvalidRemote,
    InvalidPath,
    SameSourceAndDestination,
    RecursiveCopy,
    InvalidTransition,
}

impl fmt::Display for DomainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}",
            match self {
                Self::InvalidRemote => "invalid rclone remote name",
                Self::InvalidPath => "invalid cloud path",
                Self::SameSourceAndDestination => "source and destination are identical",
                Self::RecursiveCopy => "destination is inside source directory",
                Self::InvalidTransition => "invalid transfer state transition",
            }
        )
    }
}
impl Error for DomainError {}

/// User-facing name for a catalog or session account key.
pub fn account_label(key: &str) -> String {
    match key.strip_prefix("app/") {
        Some(name) => format!("{name}（应用配置）"),
        None => key.to_owned(),
    }
}

/// Remote-name grammar shared with `olyvo-rclone`'s `listremotes` parser.
///
/// rclone treats a remote name as an opaque UTF-8 string: spaces, `+`, `@` and
/// non-ASCII characters are all legal (only `:`, `/`, `\` and control
/// characters are not). `CloudPath` mirrors that grammar so imported accounts
/// stay addressable for search, reveal and copy.
///
/// On top of rclone's rule three Olyvo guards apply:
///
/// - leading/trailing whitespace is rejected, because `Display`, `join` and
///   `segments` must round-trip to the same name;
/// - a leading `-` is rejected, because the adapter passes `remote:path` as a
///   positional argv token and rclone would read `--flag:path`-shaped input as
///   an option;
/// - the empty name and a bare `app/` prefix are rejected.
fn is_valid_remote_name(name: &str) -> bool {
    !name.is_empty()
        && name == name.trim()
        && !name.starts_with('-')
        && !name
            .chars()
            .any(|c| matches!(c, ':' | '/' | '\\') || c.is_control())
}

/// A virtual path: `remote:dir/file.ext`. Never a local file path.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CloudPath {
    remote: String,
    path: String,
}

impl CloudPath {
    pub fn root(remote: &str) -> Result<Self, DomainError> {
        // Validate the raw name first: `format!("{remote}:")` would otherwise
        // split at a `:` inside the name and silently reinterpret it as a path
        // (for example `bad:name` becoming remote `bad`, path `name:`).
        let name = remote.strip_prefix("app/").unwrap_or(remote);
        if !is_valid_remote_name(name) {
            return Err(DomainError::InvalidRemote);
        }
        Self::parse(&format!("{remote}:"))
    }

    pub fn parse(input: &str) -> Result<Self, DomainError> {
        let (remote, path) = input.split_once(':').ok_or(DomainError::InvalidRemote)?;
        let name = remote.strip_prefix("app/").unwrap_or(remote);
        if !is_valid_remote_name(name) {
            return Err(DomainError::InvalidRemote);
        }
        // Local-like absolute paths and traversal never cross the adapter boundary.
        if path.starts_with('/')
            || path.starts_with('\\')
            || path.contains('\\')
            || path.contains('\0')
        {
            return Err(DomainError::InvalidPath);
        }
        if path.split('/').any(|segment| matches!(segment, "." | ".."))
            || path.chars().any(char::is_control)
        {
            return Err(DomainError::InvalidPath);
        }
        Ok(Self {
            remote: remote.to_owned(),
            path: path.trim_end_matches('/').to_owned(),
        })
    }

    pub fn remote(&self) -> &str {
        &self.remote
    }
    /// The qualified key remains distinct in the catalog, history and session.
    /// A slash cannot occur in an imported rclone remote name.
    pub fn in_app_config(mut self) -> Self {
        if !self.is_app_owned() {
            self.remote = format!("app/{}", self.remote);
        }
        self
    }

    pub fn is_app_owned(&self) -> bool {
        self.remote.starts_with("app/")
    }

    pub fn remote_name(&self) -> &str {
        self.remote.strip_prefix("app/").unwrap_or(&self.remote)
    }

    pub fn relative_path(&self) -> &str {
        &self.path
    }
    pub fn is_root(&self) -> bool {
        self.path.is_empty()
    }
    pub fn as_rclone_arg(&self) -> String {
        format!("{}:{}", self.remote_name(), self.path)
    }

    pub fn join(&self, entry_name: &str) -> Result<Self, DomainError> {
        if entry_name.is_empty()
            || entry_name.contains('/')
            || entry_name.contains('\\')
            || matches!(entry_name, "." | "..")
            || entry_name.chars().any(char::is_control)
        {
            return Err(DomainError::InvalidPath);
        }
        let path = if self.path.is_empty() {
            entry_name.to_owned()
        } else {
            format!("{}/{}", self.path, entry_name)
        };
        Self::parse(&format!("{}:{path}", self.remote))
    }

    /// Joins a validated remote-relative path one component at a time.
    /// Empty components, dot segments, backslashes and control characters are
    /// rejected by the same rules as [`Self::join`].
    pub fn join_relative(&self, relative: &str) -> Result<Self, DomainError> {
        if relative.is_empty() {
            return Err(DomainError::InvalidPath);
        }
        let mut path = self.clone();
        for component in relative.split('/') {
            path = path.join(component)?;
        }
        Ok(path)
    }

    pub fn parent(&self) -> Self {
        let path = self.path.rsplit_once('/').map_or("", |(parent, _)| parent);
        Self {
            remote: self.remote.clone(),
            path: path.to_owned(),
        }
    }

    /// Ancestor chain from the remote root down to and including this path.
    ///
    /// Empty components are skipped, so every returned path reparses to itself
    /// and yields a non-empty relative label.
    pub fn segments(&self) -> Vec<Self> {
        let mut segments = vec![Self {
            remote: self.remote.clone(),
            path: String::new(),
        }];
        let mut path = String::new();
        for component in self.path.split('/').filter(|part| !part.is_empty()) {
            if !path.is_empty() {
                path.push('/');
            }
            path.push_str(component);
            segments.push(Self {
                remote: self.remote.clone(),
                path: path.clone(),
            });
        }
        segments
    }
}

impl fmt::Display for CloudPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.remote, self.path)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudEntry {
    pub name: String,
    pub is_dir: bool,
    pub bytes: Option<u64>,
    pub mime_type: Option<String>,
    pub modified_at: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
// Journaled on disk, so the wire names are part of the format.
#[serde(rename_all = "snake_case")]
pub enum TransferState {
    Draft,
    AwaitingApproval,
    Queued,
    Running,
    Verifying,
    Completed,
    Failed,
    Cancelled,
}

impl TransferState {
    pub fn can_transition(self, next: Self) -> bool {
        use TransferState::*;
        matches!(
            (self, next),
            (Draft, AwaitingApproval | Cancelled)
                | (AwaitingApproval, Queued | Cancelled)
                | (Queued, Running | Cancelled)
                | (Running, Verifying | Failed | Cancelled)
                | (Verifying, Completed | Failed)
                | (Failed, Queued | Cancelled)
        )
    }
    pub fn transition(self, next: Self) -> Result<Self, DomainError> {
        if self.can_transition(next) {
            Ok(next)
        } else {
            Err(DomainError::InvalidTransition)
        }
    }
}

/// Immutable preview ONLY: no method in this crate performs a file mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyPlan {
    pub source: CloudPath,
    pub destination: CloudPath,
    pub overwrite: bool,
}

impl CopyPlan {
    pub fn new(source: CloudPath, destination: CloudPath) -> Result<Self, DomainError> {
        if source == destination {
            return Err(DomainError::SameSourceAndDestination);
        }
        if source.remote == destination.remote
            && !source.path.is_empty()
            && destination.path.starts_with(&format!("{}/", source.path))
        {
            return Err(DomainError::RecursiveCopy);
        }
        Ok(Self {
            source,
            destination,
            overwrite: false,
        })
    }
}

/// One entry considered by a copy preview. Names are destination-relative.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyPreviewItem {
    pub name: String,
    pub is_dir: bool,
    /// `None` when the size is unknown; never treated as zero bytes.
    pub bytes: Option<u64>,
}

/// How a copy preview resolves entries that already exist at the destination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverwritePolicy {
    Skip,
}

/// Immutable preview ONLY: no method in this crate performs a file mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyPreview {
    pub source: CloudPath,
    pub destination: CloudPath,
    pub items: Vec<CopyPreviewItem>,
    pub conflicts: Vec<String>,
    /// `None` when any item is a directory or any file size is unknown.
    pub total_bytes: Option<u64>,
    pub overwrite_policy: OverwritePolicy,
}

impl CopyPreview {
    /// Builds a preview for `items`, marking exact name matches in
    /// `existing_destination_names` as conflicts. This milestone always skips
    /// conflicting entries and never writes anything.
    pub fn new(
        source: CloudPath,
        destination: CloudPath,
        items: Vec<CopyPreviewItem>,
        existing_destination_names: &[String],
    ) -> Result<Self, DomainError> {
        CopyPlan::new(source.clone(), destination.clone())?;
        // A selected folder is itself a copy source: it must not contain the
        // destination, even when the pane directory is a remote root.
        for item in items.iter().filter(|item| item.is_dir) {
            CopyPlan::new(source.join_relative(&item.name)?, destination.clone())?;
        }
        let mut conflicts: Vec<String> = items
            .iter()
            .filter(|item| existing_destination_names.contains(&item.name))
            .map(|item| item.name.clone())
            .collect();
        conflicts.sort_unstable();
        conflicts.dedup();
        let mut total_bytes = Some(0_u64);
        for item in &items {
            if item.is_dir {
                // Recursive folder sizes are unknown until the copy actually runs.
                total_bytes = None;
                break;
            }
            let Some(bytes) = item.bytes else {
                total_bytes = None;
                break;
            };
            total_bytes = total_bytes.map(|sum| sum + bytes);
        }
        Ok(Self {
            source,
            destination,
            items,
            conflicts,
            total_bytes,
            overwrite_policy: OverwritePolicy::Skip,
        })
    }

    pub fn has_conflicts(&self) -> bool {
        !self.conflicts.is_empty()
    }

    pub fn file_count(&self) -> usize {
        self.items.iter().filter(|item| !item.is_dir).count()
    }

    pub fn folder_count(&self) -> usize {
        self.items.iter().filter(|item| item.is_dir).count()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CopyItemStatus {
    #[default]
    Pending,
    Copied,
    Skipped,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyJobItem {
    pub name: String,
    pub is_dir: bool,
    pub status: CopyItemStatus,
}

/// A validated copy job. This crate models progress only; it never performs I/O.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyJob {
    pub source: CloudPath,
    pub destination: CloudPath,
    pub items: Vec<CopyJobItem>,
    pub state: TransferState,
}

impl CopyJob {
    /// Rejects identical and recursive destinations through the same preview
    /// validation used by the read-only flow. Item statuses are preserved.
    pub fn new(
        source: CloudPath,
        destination: CloudPath,
        items: Vec<CopyJobItem>,
    ) -> Result<Self, DomainError> {
        CopyPreview::new(
            source.clone(),
            destination.clone(),
            items
                .iter()
                .map(|item| CopyPreviewItem {
                    name: item.name.clone(),
                    is_dir: item.is_dir,
                    bytes: None,
                })
                .collect(),
            &[],
        )?;
        Ok(Self {
            source,
            destination,
            items,
            state: TransferState::Draft,
        })
    }

    /// A preview is already validated, so this conversion cannot fail.
    pub fn from_preview(preview: &CopyPreview) -> Self {
        Self {
            source: preview.source.clone(),
            destination: preview.destination.clone(),
            items: preview
                .items
                .iter()
                .map(|item| CopyJobItem {
                    name: item.name.clone(),
                    is_dir: item.is_dir,
                    status: CopyItemStatus::Pending,
                })
                .collect(),
            state: TransferState::Draft,
        }
    }

    fn transition(&mut self, next: TransferState) -> Result<(), DomainError> {
        self.state = self.state.transition(next)?;
        Ok(())
    }

    pub fn approve(&mut self) -> Result<(), DomainError> {
        self.transition(TransferState::AwaitingApproval)
    }

    pub fn queue(&mut self) -> Result<(), DomainError> {
        self.transition(TransferState::Queued)
    }

    pub fn start(&mut self) -> Result<(), DomainError> {
        self.transition(TransferState::Running)
    }

    /// Items may only be resolved while the job is running.
    fn mark(&mut self, index: usize, status: CopyItemStatus) -> Result<(), DomainError> {
        if self.state != TransferState::Running {
            return Err(DomainError::InvalidTransition);
        }
        let item = self
            .items
            .get_mut(index)
            .ok_or(DomainError::InvalidTransition)?;
        item.status = status;
        Ok(())
    }

    pub fn mark_copied(&mut self, index: usize) -> Result<(), DomainError> {
        self.mark(index, CopyItemStatus::Copied)
    }

    pub fn mark_skipped(&mut self, index: usize) -> Result<(), DomainError> {
        self.mark(index, CopyItemStatus::Skipped)
    }

    pub fn mark_failed(&mut self, index: usize) -> Result<(), DomainError> {
        self.mark(index, CopyItemStatus::Failed)
    }

    pub fn begin_verifying(&mut self) -> Result<(), DomainError> {
        self.transition(TransferState::Verifying)
    }

    pub fn finish(&mut self) -> Result<(), DomainError> {
        self.transition(TransferState::Completed)
    }

    /// `Running` and `Verifying` may both fail; no other state may.
    pub fn fail(&mut self) -> Result<(), DomainError> {
        self.transition(TransferState::Failed)
    }

    /// Any non-terminal state can be cancelled. `Verifying` is cancellable at
    /// the job level even though the shared transition table only carries
    /// `Verifying -> Completed | Failed`.
    pub fn cancel(&mut self) -> Result<(), DomainError> {
        match self.state {
            TransferState::Draft
            | TransferState::AwaitingApproval
            | TransferState::Queued
            | TransferState::Running
            | TransferState::Verifying => {
                self.state = TransferState::Cancelled;
                Ok(())
            }
            TransferState::Completed | TransferState::Failed | TransferState::Cancelled => {
                Err(DomainError::InvalidTransition)
            }
        }
    }

    /// Resolved items (copied, skipped, or failed) out of total items.
    pub fn progress(&self) -> (usize, usize) {
        (
            self.items
                .iter()
                .filter(|item| item.status != CopyItemStatus::Pending)
                .count(),
            self.items.len(),
        )
    }

    pub fn has_failures(&self) -> bool {
        self.items
            .iter()
            .any(|item| item.status == CopyItemStatus::Failed)
    }
}

/// How strongly one item was verified at the destination.
///
/// The levels are ordered from weakest to strongest, so a caller can require a
/// minimum level (for example "at least size") without matching every variant.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationLevel {
    /// No destination check was possible.
    #[default]
    None,
    /// The object exists with the expected kind.
    Presence,
    /// The object exists and its size matches.
    Size,
    /// The object exists and its content hash matches.
    Hash,
}

impl VerificationLevel {
    pub fn is_verified(self) -> bool {
        self != Self::None
    }

    /// True when this level is at least as strong as `required`.
    pub fn meets(self, required: Self) -> bool {
        self >= required
    }
}

/// One file in a per-file copy manifest.
///
/// `relative_path` is destination-relative and slash separated. It is validated
/// against the selected root and against traversal before a manifest exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferFile {
    pub relative_path: String,
    /// `None` when the source size is unknown; never treated as zero bytes.
    pub bytes: Option<u64>,
    pub status: CopyItemStatus,
    pub verification: VerificationLevel,
}

impl TransferFile {
    pub fn pending(relative_path: impl Into<String>, bytes: Option<u64>) -> Self {
        Self {
            relative_path: relative_path.into(),
            bytes,
            status: CopyItemStatus::Pending,
            verification: VerificationLevel::None,
        }
    }
}

/// An empty directory that a file copy cannot create implicitly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferDirectory {
    pub relative_path: String,
    pub status: CopyItemStatus,
    pub verification: VerificationLevel,
}

impl TransferDirectory {
    pub fn pending(relative_path: impl Into<String>) -> Self {
        Self {
            relative_path: relative_path.into(),
            status: CopyItemStatus::Pending,
            verification: VerificationLevel::None,
        }
    }
}

/// Validated per-file copy manifest.
///
/// Folders are expanded to files so a partially copied folder can be retried
/// file by file. Conflicts are exact destination paths, never whole folders:
/// an existing path is skipped (or reported) and never overwritten, while a
/// missing file inside an existing folder may still be copied additively.
///
/// The constructor reuses [`CopyPreview`] for the selected roots, so identical
/// and recursive destinations keep the same rejection rules as the read-only
/// preview flow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferManifest {
    pub source: CloudPath,
    pub destination: CloudPath,
    pub roots: Vec<CopyPreviewItem>,
    pub files: Vec<TransferFile>,
    pub empty_directories: Vec<TransferDirectory>,
    pub overwrite_policy: OverwritePolicy,
}

impl TransferManifest {
    /// Builds a manifest after validating every path against the selected roots.
    ///
    /// Every folder root must be represented by at least one file or by an
    /// explicit empty-directory record; this keeps empty folders copyable
    /// instead of silently dropping them.
    pub fn new(
        source: CloudPath,
        destination: CloudPath,
        roots: Vec<CopyPreviewItem>,
        files: Vec<TransferFile>,
        empty_directories: Vec<TransferDirectory>,
    ) -> Result<Self, DomainError> {
        // Path, recursion and folder-root invariants are the same as preview.
        CopyPreview::new(source.clone(), destination.clone(), roots.clone(), &[])?;

        let mut root_names = HashSet::new();
        for root in &roots {
            source.join(&root.name)?;
            if !root_names.insert(root.name.as_str()) {
                return Err(DomainError::InvalidPath);
            }
        }

        let mut file_paths = HashSet::new();
        for file in &files {
            manifest_path(&source, &file.relative_path)?;
            let root =
                manifest_root(&roots, &file.relative_path).ok_or(DomainError::InvalidPath)?;
            if root.is_dir {
                if !file.relative_path.starts_with(&format!("{}/", root.name)) {
                    return Err(DomainError::InvalidPath);
                }
            } else if file.relative_path != root.name {
                return Err(DomainError::InvalidPath);
            }
            if !file_paths.insert(file.relative_path.as_str()) {
                return Err(DomainError::InvalidPath);
            }
        }

        let mut directory_paths = HashSet::new();
        for directory in &empty_directories {
            manifest_path(&source, &directory.relative_path)?;
            let root =
                manifest_root(&roots, &directory.relative_path).ok_or(DomainError::InvalidPath)?;
            if !root.is_dir {
                return Err(DomainError::InvalidPath);
            }
            let is_root_itself = directory.relative_path == root.name;
            if !is_root_itself
                && !directory
                    .relative_path
                    .starts_with(&format!("{}/", root.name))
            {
                return Err(DomainError::InvalidPath);
            }
            if file_paths.contains(directory.relative_path.as_str())
                || !directory_paths.insert(directory.relative_path.as_str())
            {
                return Err(DomainError::InvalidPath);
            }
            // An explicitly created directory is empty by definition: no file
            // or other explicit directory may live below it, and it cannot be
            // nested inside a file or another explicit directory.
            if file_paths.iter().copied().any(|path| {
                is_below(path, &directory.relative_path) || is_below(&directory.relative_path, path)
            }) || directory_paths.iter().copied().any(|path| {
                is_below(path, &directory.relative_path) || is_below(&directory.relative_path, path)
            }) {
                return Err(DomainError::InvalidPath);
            }
        }

        for root in &roots {
            let has_file = file_paths
                .iter()
                .any(|path| first_component(path) == root.name);
            let has_directory = directory_paths
                .iter()
                .any(|path| first_component(path) == root.name);
            if root.is_dir {
                if !has_file && !has_directory {
                    return Err(DomainError::InvalidPath);
                }
            } else if !has_file {
                return Err(DomainError::InvalidPath);
            }
        }

        Ok(Self {
            source,
            destination,
            roots,
            files,
            empty_directories,
            overwrite_policy: OverwritePolicy::Skip,
        })
    }

    /// Resolves a validated destination-relative path against the source.
    pub fn source_path(&self, relative_path: &str) -> Result<CloudPath, DomainError> {
        manifest_path(&self.source, relative_path)
    }

    /// Resolves a validated destination-relative path against the destination.
    pub fn destination_path(&self, relative_path: &str) -> Result<CloudPath, DomainError> {
        manifest_path(&self.destination, relative_path)
    }

    /// Top-level items in the shape the journal and the approval UI use.
    pub fn root_items(&self) -> Vec<(String, bool)> {
        self.roots
            .iter()
            .map(|root| (root.name.clone(), root.is_dir))
            .collect()
    }

    /// Aggregates file and directory statuses back into top-level journal items.
    ///
    /// Pending wins over copied and failed wins over pending, so a partially
    /// copied folder is never reported as a completed top-level item.
    pub fn root_statuses(&self) -> Vec<CopyJobItem> {
        self.roots
            .iter()
            .map(|root| {
                let status = if root.is_dir {
                    let statuses = self
                        .files
                        .iter()
                        .filter(|file| first_component(&file.relative_path) == root.name)
                        .map(|file| file.status)
                        .chain(
                            self.empty_directories
                                .iter()
                                .filter(|directory| {
                                    first_component(&directory.relative_path) == root.name
                                })
                                .map(|directory| directory.status),
                        );
                    aggregate_status(statuses)
                } else {
                    self.files
                        .iter()
                        .find(|file| file.relative_path == root.name)
                        .map_or(CopyItemStatus::Pending, |file| file.status)
                };
                CopyJobItem {
                    name: root.name.clone(),
                    is_dir: root.is_dir,
                    status,
                }
            })
            .collect()
    }

    /// Destination paths that already existed and were therefore not written.
    pub fn conflicts(&self) -> Vec<&str> {
        let mut paths: Vec<&str> = self
            .files
            .iter()
            .filter(|file| file.status == CopyItemStatus::Skipped)
            .map(|file| file.relative_path.as_str())
            .chain(
                self.empty_directories
                    .iter()
                    .filter(|directory| directory.status == CopyItemStatus::Skipped)
                    .map(|directory| directory.relative_path.as_str()),
            )
            .collect();
        paths.sort_unstable();
        paths.dedup();
        paths
    }

    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    pub fn directory_count(&self) -> usize {
        self.empty_directories.len()
    }

    /// Sum of known file sizes, or `None` when any file size is unknown.
    pub fn total_bytes(&self) -> Option<u64> {
        let mut total = 0_u64;
        for file in &self.files {
            total = total.checked_add(file.bytes?)?;
        }
        Some(total)
    }

    /// Counts as `(copied, skipped, failed, pending)` files.
    pub fn file_counts(&self) -> (usize, usize, usize, usize) {
        let count = |status: CopyItemStatus| {
            self.files
                .iter()
                .filter(|file| file.status == status)
                .count()
        };
        (
            count(CopyItemStatus::Copied),
            count(CopyItemStatus::Skipped),
            count(CopyItemStatus::Failed),
            count(CopyItemStatus::Pending),
        )
    }

    pub fn has_failures(&self) -> bool {
        self.files
            .iter()
            .any(|file| file.status == CopyItemStatus::Failed)
            || self
                .empty_directories
                .iter()
                .any(|directory| directory.status == CopyItemStatus::Failed)
    }

    /// Weakest verification level across resolved items.
    ///
    /// Returns `None` when any item is still pending or when the manifest is
    /// empty: an incomplete run must never claim a verified level.
    pub fn verification_level(&self) -> VerificationLevel {
        let mut level = VerificationLevel::Hash;
        let mut any = false;
        for (status, verification) in self
            .files
            .iter()
            .map(|file| (file.status, file.verification))
            .chain(
                self.empty_directories
                    .iter()
                    .map(|directory| (directory.status, directory.verification)),
            )
        {
            any = true;
            if status == CopyItemStatus::Pending {
                return VerificationLevel::None;
            }
            level = level.min(verification);
        }
        if any { level } else { VerificationLevel::None }
    }
}

/// Honest copy/skip aggregates for approval UI. Known byte totals never hide
/// unknown-size files; callers can label them as partial rather than inventing
/// a complete transfer size.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CopyPlanSummary {
    pub pending_files: usize,
    pub pending_known_bytes: u64,
    pub pending_unknown_files: usize,
    pub skipped_items: usize,
    pub skipped_known_bytes: u64,
    pub skipped_unknown_files: usize,
}

impl CopyPlanSummary {
    pub fn from_manifest(manifest: &TransferManifest) -> Self {
        let mut summary = Self {
            skipped_items: manifest.conflicts().len(),
            ..Self::default()
        };
        for file in &manifest.files {
            match file.status {
                CopyItemStatus::Pending => {
                    summary.pending_files += 1;
                    match file.bytes {
                        Some(bytes) => {
                            summary.pending_known_bytes =
                                summary.pending_known_bytes.saturating_add(bytes)
                        }
                        None => summary.pending_unknown_files += 1,
                    }
                }
                CopyItemStatus::Skipped => match file.bytes {
                    Some(bytes) => {
                        summary.skipped_known_bytes =
                            summary.skipped_known_bytes.saturating_add(bytes)
                    }
                    None => summary.skipped_unknown_files += 1,
                },
                CopyItemStatus::Copied | CopyItemStatus::Failed => {}
            }
        }
        summary
    }

    /// Theoretical lower bound under an explicit KiB/s ceiling. Unknown sizes
    /// and an absent limit both return `None`; this is not a network estimate.
    pub fn minimum_duration_seconds(&self, limit_kibps: Option<u32>) -> Option<u64> {
        let limit = limit_kibps.filter(|limit| *limit > 0)?;
        if self.pending_unknown_files > 0 {
            return None;
        }
        Some(
            self.pending_known_bytes
                .saturating_add(u64::from(limit).saturating_mul(1024).saturating_sub(1))
                / u64::from(limit).saturating_mul(1024).max(1),
        )
    }
}

fn manifest_root<'a>(
    roots: &'a [CopyPreviewItem],
    relative_path: &str,
) -> Option<&'a CopyPreviewItem> {
    let name = first_component(relative_path);
    roots.iter().find(|root| root.name == name)
}

fn first_component(relative_path: &str) -> &str {
    relative_path.split('/').next().unwrap_or("")
}

fn is_below(path: &str, parent: &str) -> bool {
    !parent.is_empty()
        && path.len() > parent.len()
        && path.starts_with(parent)
        && path.as_bytes().get(parent.len()) == Some(&b'/')
}

fn manifest_path(base: &CloudPath, relative_path: &str) -> Result<CloudPath, DomainError> {
    if relative_path.is_empty()
        || relative_path.starts_with('/')
        || relative_path.ends_with('/')
        || relative_path.contains('\\')
        || relative_path.chars().any(char::is_control)
    {
        return Err(DomainError::InvalidPath);
    }
    let mut path = base.clone();
    for component in relative_path.split('/') {
        if component.is_empty() || matches!(component, "." | "..") {
            return Err(DomainError::InvalidPath);
        }
        path = path.join(component)?;
    }
    Ok(path)
}

fn aggregate_status(statuses: impl Iterator<Item = CopyItemStatus>) -> CopyItemStatus {
    let mut any = false;
    let mut pending = false;
    let mut failed = false;
    let mut copied = false;
    for status in statuses {
        any = true;
        match status {
            CopyItemStatus::Pending => pending = true,
            CopyItemStatus::Copied => copied = true,
            CopyItemStatus::Skipped => {}
            CopyItemStatus::Failed => failed = true,
        }
    }
    if failed {
        CopyItemStatus::Failed
    } else if pending {
        CopyItemStatus::Pending
    } else if copied {
        CopyItemStatus::Copied
    } else if any {
        CopyItemStatus::Skipped
    } else {
        CopyItemStatus::Pending
    }
}

/// One line of the local transfer journal.
///
/// The journal is an append-only event log: a `Started` event is persisted
/// *before* the first remote write, and a `Finished` event when the job reaches
/// a terminal state. Folding the log tells a restarted app which runs were
/// interrupted and what is safe to retry. Journal events never carry file
/// contents, credentials or rclone output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum JournalEvent {
    Started {
        id: String,
        at: u64,
        source: String,
        destination: String,
        items: Vec<JournalItem>,
    },
    Finished {
        id: String,
        at: u64,
        state: TransferState,
        items: Vec<JournalItem>,
        #[serde(default)]
        verification_issues: Vec<String>,
    },
    /// Additive per-item checkpoint. Older builds drop this event as unknown;
    /// it can never complete a run on its own.
    ItemFinished {
        id: String,
        at: u64,
        /// Destination-relative, slash-separated path inside a selected root.
        path: String,
        status: CopyItemStatus,
        #[serde(default)]
        verification: VerificationLevel,
    },
}

impl JournalEvent {
    /// `items` are `(name, is_dir)` pairs; every item starts `Pending`.
    pub fn started(
        id: impl Into<String>,
        at: u64,
        source: &CloudPath,
        destination: &CloudPath,
        items: &[(String, bool)],
    ) -> Self {
        Self::Started {
            id: id.into(),
            at,
            source: source.to_string(),
            destination: destination.to_string(),
            items: items
                .iter()
                .map(|(name, is_dir)| JournalItem {
                    name: name.clone(),
                    is_dir: *is_dir,
                    status: CopyItemStatus::Pending,
                })
                .collect(),
        }
    }

    pub fn finished(
        id: impl Into<String>,
        at: u64,
        state: TransferState,
        items: &[CopyJobItem],
        verification_issues: Vec<String>,
    ) -> Self {
        Self::Finished {
            id: id.into(),
            at,
            state,
            items: items
                .iter()
                .map(|item| JournalItem {
                    name: item.name.clone(),
                    is_dir: item.is_dir,
                    status: item.status,
                })
                .collect(),
            verification_issues,
        }
    }

    /// One per-item checkpoint. `path` is destination-relative and must stay
    /// inside the run's selected roots; the fold rejects anything else.
    pub fn item_finished(
        id: impl Into<String>,
        at: u64,
        path: impl Into<String>,
        status: CopyItemStatus,
        verification: VerificationLevel,
    ) -> Self {
        Self::ItemFinished {
            id: id.into(),
            at,
            path: path.into(),
            status,
            verification,
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Started { id, .. }
            | Self::Finished { id, .. }
            | Self::ItemFinished { id, .. } => id,
        }
    }

    pub fn at(&self) -> u64 {
        match self {
            Self::Started { at, .. }
            | Self::Finished { at, .. }
            | Self::ItemFinished { at, .. } => *at,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalItem {
    pub name: String,
    pub is_dir: bool,
    #[serde(default)]
    pub status: CopyItemStatus,
}

/// Last known outcome of a journaled copy run.
///
/// `Interrupted` means a `Started` event has no `Finished` event: the app
/// stopped (crash, force quit, power loss) while the copy was running.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CopyRecordState {
    Interrupted,
    Completed,
    Failed,
    Cancelled,
}

impl CopyRecordState {
    fn from_terminal(state: TransferState) -> Option<Self> {
        match state {
            TransferState::Completed => Some(Self::Completed),
            TransferState::Failed => Some(Self::Failed),
            TransferState::Cancelled => Some(Self::Cancelled),
            TransferState::Draft
            | TransferState::AwaitingApproval
            | TransferState::Queued
            | TransferState::Running
            | TransferState::Verifying => None,
        }
    }

    pub fn is_success(self) -> bool {
        matches!(self, Self::Completed)
    }
}

/// One per-item completion checkpoint folded from an additive journal event.
///
/// Checkpoints are evidence, not a terminal outcome: only a `Finished` event
/// can complete a run. The journal stores the destination-relative path, the
/// item status, the verification level and a timestamp; never sizes, contents,
/// credentials or provider output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemCheckpoint {
    pub relative_path: String,
    pub status: CopyItemStatus,
    pub verification: VerificationLevel,
    pub at: u64,
}

/// Folded view of one copy run reconstructed from journal events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyRecord {
    pub id: String,
    pub started_at: u64,
    pub finished_at: Option<u64>,
    pub source: CloudPath,
    pub destination: CloudPath,
    pub items: Vec<JournalItem>,
    pub state: CopyRecordState,
    pub verification_issues: Vec<String>,
    /// Per-item checkpoints in journal order, one per path after merging
    /// repeated events. A missing checkpoint is absence of evidence, never a
    /// completion claim.
    pub item_checkpoints: Vec<ItemCheckpoint>,
}

impl CopyRecord {
    pub fn is_interrupted(&self) -> bool {
        self.state == CopyRecordState::Interrupted
    }

    /// The folded checkpoint for one destination-relative path.
    pub fn checkpoint(&self, relative_path: &str) -> Option<&ItemCheckpoint> {
        self.item_checkpoints
            .iter()
            .find(|checkpoint| checkpoint.relative_path == relative_path)
    }

    /// Paths whose last checkpoint reported `copied` or `skipped`.
    ///
    /// This is journal evidence only; a retry still re-lists and verifies the
    /// destination before treating a file as present.
    pub fn confirmed_paths(&self) -> Vec<&str> {
        self.item_checkpoints
            .iter()
            .filter(|checkpoint| {
                matches!(
                    checkpoint.status,
                    CopyItemStatus::Copied | CopyItemStatus::Skipped
                )
            })
            .map(|checkpoint| checkpoint.relative_path.as_str())
            .collect()
    }

    /// Counts as `(copied, skipped, failed, pending)`.
    pub fn counts(&self) -> (usize, usize, usize, usize) {
        let count = |status: CopyItemStatus| {
            self.items
                .iter()
                .filter(|item| item.status == status)
                .count()
        };
        (
            count(CopyItemStatus::Copied),
            count(CopyItemStatus::Skipped),
            count(CopyItemStatus::Failed),
            count(CopyItemStatus::Pending),
        )
    }

    /// Items a retry would attempt: everything that is not already copied.
    ///
    /// Retrying is safe by construction — the copy path never overwrites
    /// (`--ignore-existing`), so re-attempting an item either copies it or is
    /// skipped as a same-name conflict.
    pub fn retry_items(&self) -> Vec<JournalItem> {
        self.items
            .iter()
            .filter(|item| item.status != CopyItemStatus::Copied)
            .cloned()
            .collect()
    }

    /// A run the user can safely re-attempt: it did not complete and still has
    /// at least one item that is not confirmed copied.
    pub fn is_resumable(&self) -> bool {
        !self.state.is_success() && !self.retry_items().is_empty()
    }
}

/// Counts produced while folding a journal.
///
/// Unknown event types are counted by the journal loader before folding; this
/// struct counts recognised events that were deliberately not applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct JournalFoldStats {
    /// Events applied to a record (one start, one terminal finish, and each
    /// checkpoint that updated or added a path).
    pub consumed_events: usize,
    /// Recognised events that could not be trusted: events for unknown or
    /// already finished runs, invalid starts/finishes, invalid paths, pending
    /// status and post-terminal checkpoints. Consistent repeats are not
    /// untrustworthy and are excluded.
    pub ignored_events: usize,
    /// Repeated starts, repeated terminal finishes and checkpoints that repeat
    /// or weakly re-report existing evidence. Counted once, never applied twice
    /// and never treated as untrustworthy on their own.
    pub duplicate_events: usize,
}

/// Rebuilds one record per copy run from journal events, in journal order.
///
/// Defensive by design: events that do not replay into a validated run are
/// dropped instead of producing an untrustworthy record. That covers unknown
/// ids, non-terminal `Finished` states, duplicate ids, invalid paths and item
/// names that escape the source directory.
pub fn fold_journal(events: impl IntoIterator<Item = JournalEvent>) -> Vec<CopyRecord> {
    fold_journal_with_stats(events).0
}

/// Folds a journal and reports how many events were applied, ignored or
/// duplicated. Per-item checkpoints never change the run state: only a
/// terminal `Finished` event can complete a record.
pub fn fold_journal_with_stats(
    events: impl IntoIterator<Item = JournalEvent>,
) -> (Vec<CopyRecord>, JournalFoldStats) {
    let mut records: Vec<CopyRecord> = Vec::new();
    // Indexes keep the fold linear at the supported 200k-entry manifest size:
    // one run-id -> record slot and one path -> checkpoint slot per record.
    let mut run_index: HashMap<String, usize> = HashMap::new();
    let mut checkpoint_index: Vec<HashMap<String, usize>> = Vec::new();
    let mut stats = JournalFoldStats::default();
    for event in events {
        match event {
            JournalEvent::Started {
                id,
                at,
                source,
                destination,
                items,
            } => {
                if run_index.contains_key(&id) {
                    stats.duplicate_events += 1;
                    stats.ignored_events += 1;
                    continue;
                }
                if id.is_empty() {
                    stats.ignored_events += 1;
                    continue;
                }
                let Some(record) = validated_record(id.clone(), at, &source, &destination, items)
                else {
                    stats.ignored_events += 1;
                    continue;
                };
                run_index.insert(id, records.len());
                checkpoint_index.push(HashMap::new());
                records.push(record);
                stats.consumed_events += 1;
            }
            JournalEvent::Finished {
                id,
                at,
                state,
                items,
                verification_issues,
            } => {
                let Some(&record_index) = run_index.get(&id) else {
                    stats.ignored_events += 1;
                    continue;
                };
                let record = &mut records[record_index];
                if record.finished_at.is_some() {
                    stats.duplicate_events += 1;
                    stats.ignored_events += 1;
                    continue;
                }
                let Some(state) = CopyRecordState::from_terminal(state) else {
                    stats.ignored_events += 1;
                    continue;
                };
                // A finish must describe the same items that the start declared.
                if items.len() != record.items.len()
                    || items
                        .iter()
                        .zip(record.items.iter())
                        .any(|(finished, started)| {
                            finished.name != started.name || finished.is_dir != started.is_dir
                        })
                {
                    stats.ignored_events += 1;
                    continue;
                }
                record.items = items;
                record.state = state;
                record.finished_at = Some(at);
                record.verification_issues = verification_issues;
                stats.consumed_events += 1;
            }
            JournalEvent::ItemFinished {
                id,
                at,
                path,
                status,
                verification,
            } => {
                let Some(&record_index) = run_index.get(&id) else {
                    stats.ignored_events += 1;
                    continue;
                };
                let record = &mut records[record_index];
                // A terminal record is final; a later checkpoint cannot revise
                // it, so it is counted instead of trusted.
                if record.finished_at.is_some() || status == CopyItemStatus::Pending {
                    stats.ignored_events += 1;
                    continue;
                }
                if !checkpoint_path_allowed(record, &path) {
                    stats.ignored_events += 1;
                    continue;
                }
                let checkpoints = &mut checkpoint_index[record_index];
                match checkpoints.get(&path).copied() {
                    None => {
                        let index = record.item_checkpoints.len();
                        record.item_checkpoints.push(ItemCheckpoint {
                            relative_path: path.clone(),
                            status,
                            verification,
                            at,
                        });
                        checkpoints.insert(path, index);
                        stats.consumed_events += 1;
                    }
                    Some(index) => {
                        let existing = &mut record.item_checkpoints[index];
                        if existing.status == status {
                            if verification <= existing.verification {
                                // A consistent or weaker re-report adds no
                                // evidence: counted, but not untrustworthy and
                                // never allowed to downgrade the record.
                                stats.duplicate_events += 1;
                            } else {
                                existing.verification = verification;
                                existing.at = at;
                                stats.consumed_events += 1;
                            }
                        } else {
                            // A copy checkpoint followed by its verification, or
                            // a verification that downgrades a copy to failed,
                            // is a revision: the latest known outcome wins.
                            *existing = ItemCheckpoint {
                                relative_path: path,
                                status,
                                verification,
                                at,
                            };
                            stats.consumed_events += 1;
                        }
                    }
                }
            }
        }
    }
    (records, stats)
}

/// Rejects a checkpoint path that is not inside one of the run's selected
/// roots. The journal is untrusted local data, so traversal and unknown roots
/// are counted as ignored instead of entering a record.
fn checkpoint_path_allowed(record: &CopyRecord, path: &str) -> bool {
    if manifest_path(&record.source, path).is_err() {
        return false;
    }
    let root_name = path.split('/').next().unwrap_or("");
    let Some(root) = record.items.iter().find(|item| item.name == root_name) else {
        return false;
    };
    root.is_dir || path == root.name
}

/// Re-validates a `Started` event against the same invariants a fresh job must
/// satisfy; returns `None` when the persisted data cannot be trusted.
fn validated_record(
    id: String,
    at: u64,
    source: &str,
    destination: &str,
    items: Vec<JournalItem>,
) -> Option<CopyRecord> {
    let source = CloudPath::parse(source).ok()?;
    let destination = CloudPath::parse(destination).ok()?;
    // Identical and recursive destinations must never be journaled as runnable.
    CopyPlan::new(source.clone(), destination.clone()).ok()?;
    // Every item name must be a single path component inside the source. The
    // preview only needs this for directories; a journal is untrusted input, so
    // files are validated too.
    if items
        .iter()
        .any(|item| source.join(item.name.as_str()).is_err())
    {
        return None;
    }
    let preview_items: Vec<CopyPreviewItem> = items
        .iter()
        .map(|item| CopyPreviewItem {
            name: item.name.clone(),
            is_dir: item.is_dir,
            bytes: None,
        })
        .collect();
    CopyPreview::new(source.clone(), destination.clone(), preview_items, &[]).ok()?;
    Some(CopyRecord {
        id,
        started_at: at,
        finished_at: None,
        source,
        destination,
        items,
        state: CopyRecordState::Interrupted,
        verification_issues: Vec::new(),
        item_checkpoints: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_cloud_path() {
        let path = CloudPath::parse("drive:Projects/2026").unwrap();
        assert_eq!(path.remote(), "drive");
        assert_eq!(path.relative_path(), "Projects/2026");
        assert_eq!(path.parent().to_string(), "drive:Projects");
        assert_eq!(path.parent().parent().to_string(), "drive:");
    }
    #[test]
    fn rejects_traversal_and_local_path() {
        for input in [
            "x:/etc",
            "x:../secret",
            "x:a/../b",
            "x:a\\b",
            "x:a\0b",
            "no-remote",
        ] {
            assert!(CloudPath::parse(input).is_err(), "{input:?}");
        }
    }
    #[test]
    fn accepts_imported_remote_names_with_spaces_plus_at_and_unicode() {
        for (input, remote, path) in [
            ("my drive:docs/a.txt", "my drive", "docs/a.txt"),
            (
                "user+work@corp:报告/2026.pdf",
                "user+work@corp",
                "报告/2026.pdf",
            ),
            ("app/家庭网盘:照片", "app/家庭网盘", "照片"),
        ] {
            let parsed =
                CloudPath::parse(input).unwrap_or_else(|error| panic!("{input:?}: {error}"));
            assert_eq!(parsed.remote(), remote, "{input:?}");
            assert_eq!(parsed.relative_path(), path, "{input:?}");
            assert_eq!(parsed.to_string(), input, "{input:?}");
            assert_eq!(
                CloudPath::parse(&parsed.to_string()).unwrap(),
                parsed,
                "{input:?}"
            );
            assert_eq!(
                parsed.as_rclone_arg(),
                format!("{}:{path}", parsed.remote_name()),
                "{input:?}"
            );
        }

        let path = CloudPath::parse("my drive:docs/a.txt").unwrap();
        assert_eq!(path.parent().to_string(), "my drive:docs");
        assert_eq!(
            path.parent().join("b.txt").unwrap().to_string(),
            "my drive:docs/b.txt"
        );
        assert_eq!(
            path.segments()
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            vec![
                "my drive:".to_owned(),
                "my drive:docs".to_owned(),
                "my drive:docs/a.txt".to_owned(),
            ]
        );

        let unicode = CloudPath::parse("user+work@corp:报告/2026.pdf").unwrap();
        assert_eq!(unicode.parent().to_string(), "user+work@corp:报告");
        assert_eq!(
            unicode.parent().join("q1.pdf").unwrap().to_string(),
            "user+work@corp:报告/q1.pdf"
        );

        // The `app/` scope prefix stays virtual: it never reaches rclone argv.
        let app = CloudPath::parse("app/家庭网盘:照片").unwrap();
        assert!(app.is_app_owned());
        assert_eq!(app.remote_name(), "家庭网盘");
        assert_eq!(app.as_rclone_arg(), "家庭网盘:照片");
        assert_eq!(app.parent().to_string(), "app/家庭网盘:");
        assert_eq!(
            CloudPath::parse("家庭网盘:照片").unwrap().in_app_config(),
            app
        );
        assert_eq!(
            app.join("2026").unwrap().to_string(),
            "app/家庭网盘:照片/2026"
        );
    }
    #[test]
    fn root_rejects_names_that_would_be_reinterpreted_as_a_path() {
        // `root` must not let a `:` inside the name turn into a path part.
        for name in ["bad:name", "", "app/", "-flag", " lead", "trail "] {
            assert!(CloudPath::root(name).is_err(), "{name:?}");
        }
        assert_eq!(
            CloudPath::root("app/my_drive").unwrap().to_string(),
            "app/my_drive:"
        );
        assert_eq!(
            CloudPath::root("my drive").unwrap().to_string(),
            "my drive:"
        );
    }
    #[test]
    fn rejects_illegal_remote_names() {
        for input in [
            ":a",
            "a/b:c",
            "bad\nname:x",
            "-flag:path",
            " my drive:x",
            "my drive :x",
            "app/:x",
            "x\\y:z",
            "x:\u{0}y",
        ] {
            assert!(CloudPath::parse(input).is_err(), "{input:?}");
        }
    }
    #[test]
    fn segments_chain_includes_root_and_self() {
        let path = CloudPath::parse("drive:Projects/2026/q4").unwrap();
        let expected = vec![
            CloudPath::parse("drive:").unwrap(),
            CloudPath::parse("drive:Projects").unwrap(),
            CloudPath::parse("drive:Projects/2026").unwrap(),
            CloudPath::parse("drive:Projects/2026/q4").unwrap(),
        ];
        assert_eq!(path.segments(), expected);
    }
    #[test]
    fn segments_of_root_is_itself() {
        let root = CloudPath::root("drive").unwrap();
        assert_eq!(root.segments(), vec![root.clone()]);
    }
    #[test]
    fn segments_of_single_level_include_root() {
        let path = CloudPath::parse("drive:a").unwrap();
        assert_eq!(
            path.segments(),
            vec![CloudPath::root("drive").unwrap(), path.clone()]
        );
    }
    #[test]
    fn segments_skip_empty_components() {
        let path = CloudPath::parse("drive:a//b").unwrap();
        assert_eq!(
            path.segments(),
            vec![
                CloudPath::root("drive").unwrap(),
                CloudPath::parse("drive:a").unwrap(),
                CloudPath::parse("drive:a/b").unwrap(),
            ]
        );
    }
    #[test]
    fn segments_have_no_empty_labels() {
        let path = CloudPath::parse("s3:照片//2026//q4").unwrap();
        let segments = path.segments();
        assert_eq!(
            segments,
            vec![
                CloudPath::root("s3").unwrap(),
                CloudPath::parse("s3:照片").unwrap(),
                CloudPath::parse("s3:照片/2026").unwrap(),
                CloudPath::parse("s3:照片/2026/q4").unwrap(),
            ]
        );
        for segment in segments {
            let round_tripped = CloudPath::parse(&segment.to_string()).unwrap();
            assert_eq!(round_tripped, segment);
            if segment.is_root() {
                continue;
            }
            // Every component is a breadcrumb label; none may be blank.
            for component in segment.relative_path().split('/') {
                assert!(!component.is_empty(), "{segment}");
            }
            let label = segment
                .relative_path()
                .rsplit('/')
                .next()
                .unwrap_or_default();
            assert!(!label.is_empty(), "{segment}");
        }
    }
    #[test]
    fn segments_round_trip_and_stay_virtual() {
        for input in [
            "drive:Projects/2026/plans/q4.md",
            "s3:照片/2026",
            "remote:a",
            "remote:",
        ] {
            let path = CloudPath::parse(input).unwrap();
            for segment in path.segments() {
                let round_tripped = CloudPath::parse(&segment.to_string()).unwrap();
                assert_eq!(round_tripped, segment);
                let relative = segment.relative_path();
                assert!(!relative.starts_with('/'));
                assert!(!relative.starts_with('\\'));
                assert!(!relative.contains('\\'));
                assert!(!relative.chars().any(char::is_control));
                assert!(!relative.split('/').any(|part| matches!(part, "." | "..")));
            }
        }
    }
    #[test]
    fn join_single_entry_only() {
        let root = CloudPath::root("s3").unwrap();
        assert_eq!(
            root.join("a file.txt").unwrap().to_string(),
            "s3:a file.txt"
        );
        assert!(root.join("../../etc").is_err());
    }
    #[test]
    fn join_relative_validates_every_component() {
        let root = CloudPath::root("s3").unwrap();
        assert_eq!(
            root.join_relative("a file/sub.txt").unwrap().to_string(),
            "s3:a file/sub.txt"
        );
        for invalid in ["", "/a", "a/", "a//b", "../a", "a/./b", "a\\b", "a\nb"] {
            assert!(root.join_relative(invalid).is_err(), "accepted {invalid:?}");
        }
    }

    #[test]
    fn copy_plan_requires_distinct_non_recursive_paths() {
        let a = CloudPath::parse("a:docs").unwrap();
        assert!(CopyPlan::new(a.clone(), a.clone()).is_err());
        assert!(CopyPlan::new(a.clone(), CloudPath::parse("a:docs/nested").unwrap()).is_err());
        assert!(
            !CopyPlan::new(a, CloudPath::parse("b:docs").unwrap())
                .unwrap()
                .overwrite
        );
    }
    #[test]
    fn transfer_states_require_approval() {
        assert!(
            TransferState::Draft
                .transition(TransferState::Running)
                .is_err()
        );
        assert!(
            TransferState::Draft
                .transition(TransferState::AwaitingApproval)
                .is_ok()
        );
        assert!(
            TransferState::AwaitingApproval
                .transition(TransferState::Queued)
                .is_ok()
        );
        assert!(
            TransferState::Completed
                .transition(TransferState::Running)
                .is_err()
        );
    }
    fn build_preview(
        items: Vec<CopyPreviewItem>,
        existing_destination_names: &[String],
    ) -> Result<CopyPreview, DomainError> {
        CopyPreview::new(
            CloudPath::parse("drive:Projects").unwrap(),
            CloudPath::parse("backup:Projects").unwrap(),
            items,
            existing_destination_names,
        )
    }
    #[test]
    fn copy_preview_conflicts_are_exact_sorted_and_unique() {
        let items = vec![
            CopyPreviewItem {
                name: "zeta.bin".to_owned(),
                is_dir: false,
                bytes: Some(5),
            },
            CopyPreviewItem {
                name: "notes.md".to_owned(),
                is_dir: false,
                bytes: Some(10),
            },
            CopyPreviewItem {
                name: "App".to_owned(),
                is_dir: true,
                bytes: None,
            },
            CopyPreviewItem {
                name: "fresh.txt".to_owned(),
                is_dir: false,
                bytes: Some(1),
            },
            CopyPreviewItem {
                name: "notes.md".to_owned(),
                is_dir: false,
                bytes: Some(7),
            },
        ];
        let existing = vec![
            "notes.md".to_owned(),
            "App".to_owned(),
            "zeta.bin".to_owned(),
        ];
        let preview = build_preview(items, &existing).unwrap();
        assert_eq!(
            preview.conflicts,
            vec![
                "App".to_owned(),
                "notes.md".to_owned(),
                "zeta.bin".to_owned(),
            ]
        );
        assert!(preview.has_conflicts());
        assert_eq!(preview.overwrite_policy, OverwritePolicy::Skip);
        assert!(
            !preview
                .conflicts
                .iter()
                .any(|name| name.as_str() == "fresh.txt")
        );
    }
    #[test]
    fn copy_preview_matches_conflicts_by_exact_name_only() {
        let existing = vec!["notes.md".to_owned(), "照片".to_owned()];
        let preview = build_preview(
            vec![
                CopyPreviewItem {
                    name: "Notes.md".to_owned(),
                    is_dir: false,
                    bytes: Some(1),
                },
                CopyPreviewItem {
                    name: "notes".to_owned(),
                    is_dir: false,
                    bytes: Some(1),
                },
            ],
            &existing,
        )
        .unwrap();
        assert!(preview.conflicts.is_empty());
        assert!(!preview.has_conflicts());
    }
    #[test]
    fn copy_preview_total_sums_known_file_bytes() {
        let preview = build_preview(
            vec![
                CopyPreviewItem {
                    name: "a.txt".to_owned(),
                    is_dir: false,
                    bytes: Some(100),
                },
                CopyPreviewItem {
                    name: "b.txt".to_owned(),
                    is_dir: false,
                    bytes: Some(24),
                },
            ],
            &[],
        )
        .unwrap();
        assert_eq!(preview.total_bytes, Some(124));
        assert_eq!(preview.file_count(), 2);
        assert_eq!(preview.folder_count(), 0);
        assert!(preview.conflicts.is_empty());
        assert_eq!(preview.overwrite_policy, OverwritePolicy::Skip);
    }
    #[test]
    fn copy_preview_total_is_unknown_with_a_directory() {
        let preview = build_preview(
            vec![
                CopyPreviewItem {
                    name: "a.txt".to_owned(),
                    is_dir: false,
                    bytes: Some(100),
                },
                CopyPreviewItem {
                    name: "folder".to_owned(),
                    is_dir: true,
                    bytes: None,
                },
            ],
            &[],
        )
        .unwrap();
        // A recursive folder size is unknown, never zero.
        assert_eq!(preview.total_bytes, None);
        assert_eq!(preview.file_count(), 1);
        assert_eq!(preview.folder_count(), 1);
    }
    #[test]
    fn copy_preview_total_is_unknown_with_a_missing_file_size() {
        let preview = build_preview(
            vec![
                CopyPreviewItem {
                    name: "a.txt".to_owned(),
                    is_dir: false,
                    bytes: Some(5),
                },
                CopyPreviewItem {
                    name: "b.bin".to_owned(),
                    is_dir: false,
                    bytes: None,
                },
            ],
            &[],
        )
        .unwrap();
        assert_eq!(preview.total_bytes, None);
    }
    #[test]
    fn copy_preview_rejects_identical_and_recursive_destinations() {
        let source = CloudPath::parse("drive:docs").unwrap();
        assert_eq!(
            CopyPreview::new(source.clone(), source.clone(), Vec::new(), &[]).unwrap_err(),
            DomainError::SameSourceAndDestination
        );
        assert_eq!(
            CopyPreview::new(
                source.clone(),
                CloudPath::parse("drive:docs/nested").unwrap(),
                Vec::new(),
                &[],
            )
            .unwrap_err(),
            DomainError::RecursiveCopy
        );
    }
    #[test]
    fn copy_preview_rejects_root_folder_into_its_own_subfolder() {
        let source = CloudPath::root("drive").unwrap();
        let folder = CopyPreviewItem {
            name: "docs".to_owned(),
            is_dir: true,
            bytes: None,
        };
        assert_eq!(
            CopyPreview::new(
                source.clone(),
                CloudPath::parse("drive:docs/sub").unwrap(),
                vec![folder.clone()],
                &[],
            )
            .unwrap_err(),
            DomainError::RecursiveCopy
        );
        assert!(
            CopyPreview::new(
                source,
                CloudPath::parse("drive:other").unwrap(),
                vec![folder],
                &[],
            )
            .is_ok()
        );
    }
    #[test]
    fn copy_preview_accepts_empty_item_list() {
        let preview = build_preview(Vec::new(), &[]).unwrap();
        assert!(preview.items.is_empty());
        assert!(preview.conflicts.is_empty());
        assert!(!preview.has_conflicts());
        assert_eq!(preview.total_bytes, Some(0));
        assert_eq!(preview.file_count(), 0);
        assert_eq!(preview.folder_count(), 0);
        assert_eq!(preview.overwrite_policy, OverwritePolicy::Skip);
        assert_eq!(preview.source, CloudPath::parse("drive:Projects").unwrap());
        assert_eq!(
            preview.destination,
            CloudPath::parse("backup:Projects").unwrap()
        );
    }

    /// Deterministic property-style sweep over enumerated path/name
    /// combinations. No proptest dependency: every case is explicit and the
    /// assertions are invariants that must hold for all of them.
    fn is_within(candidate: &CloudPath, parent: &CloudPath) -> bool {
        candidate.remote() == parent.remote()
            && !parent.relative_path().is_empty()
            && candidate
                .relative_path()
                .starts_with(&format!("{}/", parent.relative_path()))
    }

    #[test]
    fn copy_preview_property_sweep_invariants() {
        let sources = ["drive:", "drive:Projects", "drive:Projects/2026", "s3:照片"];
        let item_sets: [&[(&str, bool, Option<u64>)]; 4] = [
            &[("a.txt", false, Some(10))],
            &[("a.txt", false, Some(10)), ("b.bin", false, None)],
            &[("docs", true, None)],
            &[("docs", true, None), ("a.txt", false, Some(7))],
        ];
        let destinations = [
            "backup:",
            "backup:Projects",
            "backup:Projects/2026",
            "drive:Projects/sub",
            "drive:docs/sub",
        ];

        for source in sources {
            for items in item_sets {
                for destination in destinations {
                    let source = CloudPath::parse(source).unwrap();
                    let destination = CloudPath::parse(destination).unwrap();
                    let items: Vec<CopyPreviewItem> = items
                        .iter()
                        .map(|(name, is_dir, bytes)| CopyPreviewItem {
                            name: (*name).to_owned(),
                            is_dir: *is_dir,
                            bytes: *bytes,
                        })
                        .collect();

                    // Every directory item must be validated against the
                    // destination: a destination inside that item is recursive.
                    // The pane directory itself is also guarded by CopyPlan.
                    let pane_recursive = is_within(&destination, &source);
                    let item_recursive = items.iter().filter(|item| item.is_dir).any(|item| {
                        source
                            .join(&item.name)
                            .ok()
                            .is_some_and(|item_source| is_within(&destination, &item_source))
                    });
                    let recursive = pane_recursive || item_recursive;

                    let existing = ["a.txt".to_owned(), "docs".to_owned()];
                    match CopyPreview::new(
                        source.clone(),
                        destination.clone(),
                        items.clone(),
                        &existing,
                    ) {
                        Err(err) => {
                            assert_eq!(
                                err,
                                DomainError::RecursiveCopy,
                                "only recursive destinations may fail: {source} -> {destination}"
                            );
                            assert!(
                                recursive,
                                "unexpected rejection for {source} -> {destination}"
                            );
                        }
                        Ok(preview) => {
                            assert!(
                                !recursive,
                                "recursive case accepted: {source} -> {destination}"
                            );
                            assert_eq!(preview.overwrite_policy, OverwritePolicy::Skip);
                            // Conflicts are exactly the items present in the
                            // destination listing (subset of items, no extras).
                            for conflict in &preview.conflicts {
                                assert!(
                                    items.iter().any(|item| &item.name == conflict),
                                    "conflict {conflict} not among items"
                                );
                                assert!(existing.contains(conflict));
                            }
                            for item in &items {
                                if existing.contains(&item.name) {
                                    assert!(
                                        preview.conflicts.contains(&item.name),
                                        "missing conflict for {}",
                                        item.name
                                    );
                                }
                            }
                            // Totals are known iff no folder and every file
                            // size is known.
                            let unknown =
                                items.iter().any(|item| item.is_dir || item.bytes.is_none());
                            let expected_total = if unknown {
                                None
                            } else {
                                Some(items.iter().map(|item| item.bytes.unwrap_or(0)).sum())
                            };
                            assert_eq!(preview.total_bytes, expected_total);
                            assert_eq!(
                                preview.file_count(),
                                items.iter().filter(|item| !item.is_dir).count()
                            );
                            assert_eq!(
                                preview.folder_count(),
                                items.iter().filter(|item| item.is_dir).count()
                            );
                        }
                    }
                }
            }
        }
    }

    fn copy_job_items() -> Vec<CopyJobItem> {
        vec![
            CopyJobItem {
                name: "a.txt".to_owned(),
                is_dir: false,
                status: CopyItemStatus::Pending,
            },
            CopyJobItem {
                name: "docs".to_owned(),
                is_dir: true,
                status: CopyItemStatus::Pending,
            },
        ]
    }

    fn build_job() -> CopyJob {
        CopyJob::new(
            CloudPath::parse("drive:Projects").unwrap(),
            CloudPath::parse("backup:Projects").unwrap(),
            copy_job_items(),
        )
        .unwrap()
    }

    fn running_job() -> CopyJob {
        let mut job = build_job();
        job.approve().unwrap();
        job.queue().unwrap();
        job.start().unwrap();
        job
    }

    #[test]
    fn copy_job_happy_path_completes() {
        let mut job = build_job();
        assert_eq!(job.state, TransferState::Draft);
        assert_eq!(job.progress(), (0, 2));

        job.approve().unwrap();
        assert_eq!(job.state, TransferState::AwaitingApproval);
        job.queue().unwrap();
        assert_eq!(job.state, TransferState::Queued);
        job.start().unwrap();
        assert_eq!(job.state, TransferState::Running);

        job.mark_copied(0).unwrap();
        job.mark_skipped(1).unwrap();
        assert_eq!(job.items[0].status, CopyItemStatus::Copied);
        assert_eq!(job.items[1].status, CopyItemStatus::Skipped);
        assert_eq!(job.progress(), (2, 2));
        assert!(!job.has_failures());

        job.begin_verifying().unwrap();
        assert_eq!(job.state, TransferState::Verifying);
        job.finish().unwrap();
        assert_eq!(job.state, TransferState::Completed);
        assert_eq!(job.progress(), (2, 2));
        assert!(!job.has_failures());
    }

    #[test]
    fn copy_job_rejects_out_of_order_transitions() {
        let mut job = build_job();
        assert_eq!(job.start().unwrap_err(), DomainError::InvalidTransition);
        assert_eq!(job.finish().unwrap_err(), DomainError::InvalidTransition);
        assert_eq!(
            job.mark_copied(0).unwrap_err(),
            DomainError::InvalidTransition
        );
        assert_eq!(job.state, TransferState::Draft);

        job.approve().unwrap();
        job.queue().unwrap();
        job.start().unwrap();
        assert_eq!(job.finish().unwrap_err(), DomainError::InvalidTransition);
        let out_of_range = job.items.len();
        assert_eq!(
            job.mark_copied(out_of_range).unwrap_err(),
            DomainError::InvalidTransition
        );
        assert_eq!(job.state, TransferState::Running);
        assert_eq!(job.progress(), (0, 2));
    }

    #[test]
    fn copy_job_tracks_failures_in_progress() {
        let mut job = running_job();
        job.mark_failed(1).unwrap();
        assert_eq!(job.items[1].status, CopyItemStatus::Failed);
        assert!(job.has_failures());
        assert_eq!(job.progress(), (1, 2));

        job.mark_copied(0).unwrap();
        assert_eq!(job.progress(), (2, 2));
        assert!(job.has_failures());
    }

    #[test]
    fn copy_job_cancel_only_from_non_terminal_states() {
        let mut job = build_job();
        job.cancel().unwrap();
        assert_eq!(job.state, TransferState::Cancelled);
        assert_eq!(job.cancel().unwrap_err(), DomainError::InvalidTransition);

        let mut job = running_job();
        job.cancel().unwrap();
        assert_eq!(job.state, TransferState::Cancelled);

        let mut job = running_job();
        job.begin_verifying().unwrap();
        job.cancel().unwrap();
        assert_eq!(job.state, TransferState::Cancelled);

        let mut job = running_job();
        job.begin_verifying().unwrap();
        job.finish().unwrap();
        assert_eq!(job.cancel().unwrap_err(), DomainError::InvalidTransition);
        assert_eq!(job.state, TransferState::Completed);
    }

    #[test]
    fn copy_job_new_rejects_identical_and_recursive_destinations() {
        let source = CloudPath::parse("drive:docs").unwrap();
        assert_eq!(
            CopyJob::new(source.clone(), source.clone(), Vec::new()).unwrap_err(),
            DomainError::SameSourceAndDestination
        );
        assert_eq!(
            CopyJob::new(
                source.clone(),
                CloudPath::parse("drive:docs/nested").unwrap(),
                copy_job_items(),
            )
            .unwrap_err(),
            DomainError::RecursiveCopy
        );
        // A root pane is not itself recursive, but its selected folder is.
        assert_eq!(
            CopyJob::new(
                CloudPath::root("drive").unwrap(),
                CloudPath::parse("drive:docs/sub").unwrap(),
                copy_job_items(),
            )
            .unwrap_err(),
            DomainError::RecursiveCopy
        );

        let job = build_job();
        assert_eq!(job.source, CloudPath::parse("drive:Projects").unwrap());
        assert_eq!(
            job.destination,
            CloudPath::parse("backup:Projects").unwrap()
        );
        assert_eq!(job.state, TransferState::Draft);
        assert_eq!(job.progress(), (0, 2));
    }

    #[test]
    fn copy_job_from_preview_starts_pending_and_draft() {
        let preview = build_preview(
            vec![
                CopyPreviewItem {
                    name: "a.txt".to_owned(),
                    is_dir: false,
                    bytes: Some(3),
                },
                CopyPreviewItem {
                    name: "docs".to_owned(),
                    is_dir: true,
                    bytes: None,
                },
            ],
            &["a.txt".to_owned()],
        )
        .unwrap();

        let job = CopyJob::from_preview(&preview);
        assert_eq!(job.source, preview.source);
        assert_eq!(job.destination, preview.destination);
        assert_eq!(job.state, TransferState::Draft);
        assert_eq!(job.items, copy_job_items());
        assert_eq!(job.progress(), (0, 2));
        assert!(!job.has_failures());
    }

    fn journal_started(id: &str, at: u64) -> JournalEvent {
        JournalEvent::started(
            id,
            at,
            &CloudPath::parse("drive:Projects").unwrap(),
            &CloudPath::parse("backup:Projects").unwrap(),
            &[("a.txt".to_owned(), false), ("docs".to_owned(), true)],
        )
    }

    fn job_items_with(statuses: &[CopyItemStatus]) -> Vec<CopyJobItem> {
        copy_job_items()
            .into_iter()
            .zip(statuses.iter().copied())
            .map(|(item, status)| CopyJobItem { status, ..item })
            .collect()
    }

    #[test]
    fn journal_started_without_finish_is_interrupted() {
        let records = fold_journal([journal_started("run-1", 100)]);
        assert_eq!(records.len(), 1);
        let record = &records[0];
        assert_eq!(record.id, "run-1");
        assert_eq!(record.started_at, 100);
        assert_eq!(record.finished_at, None);
        assert_eq!(record.state, CopyRecordState::Interrupted);
        assert!(record.is_interrupted());
        assert!(record.is_resumable());
        assert_eq!(record.source, CloudPath::parse("drive:Projects").unwrap());
        assert_eq!(
            record.destination,
            CloudPath::parse("backup:Projects").unwrap()
        );
        assert_eq!(record.items.len(), 2);
        assert!(
            record
                .items
                .iter()
                .all(|item| item.status == CopyItemStatus::Pending)
        );
        assert_eq!(record.counts(), (0, 0, 0, 2));
        assert_eq!(record.retry_items().len(), 2);
        assert!(record.verification_issues.is_empty());
    }

    #[test]
    fn journal_finished_records_terminal_state_and_item_statuses() {
        let records = fold_journal([
            journal_started("run-1", 100),
            JournalEvent::finished(
                "run-1",
                140,
                TransferState::Failed,
                &job_items_with(&[CopyItemStatus::Copied, CopyItemStatus::Failed]),
                vec!["a.txt".to_owned()],
            ),
        ]);
        assert_eq!(records.len(), 1);
        let record = &records[0];
        assert_eq!(record.state, CopyRecordState::Failed);
        assert_eq!(record.finished_at, Some(140));
        assert_eq!(record.counts(), (1, 0, 1, 0));
        assert_eq!(record.verification_issues, vec!["a.txt".to_owned()]);
        assert!(record.is_resumable());
        // Only the non-copied item is retried; retrying never re-copies.
        let retry = record.retry_items();
        assert_eq!(retry.len(), 1);
        assert_eq!(retry[0].name, "docs");
        assert!(retry[0].is_dir);

        let completed = fold_journal([
            journal_started("run-2", 200),
            JournalEvent::finished(
                "run-2",
                220,
                TransferState::Completed,
                &job_items_with(&[CopyItemStatus::Copied, CopyItemStatus::Skipped]),
                Vec::new(),
            ),
        ]);
        assert_eq!(completed[0].state, CopyRecordState::Completed);
        assert!(completed[0].state.is_success());
        assert_eq!(completed[0].counts(), (1, 1, 0, 0));
        assert!(!completed[0].is_resumable());
        assert_eq!(completed[0].retry_items().len(), 1);
    }

    #[test]
    fn journal_drops_events_that_cannot_be_trusted() {
        // Journal lines are untrusted local data: a persisted path must re-parse
        // through `CloudPath`, so a local filesystem path can never replay.
        let local_path: JournalEvent = serde_json::from_value(serde_json::json!({
            "event": "started",
            "id": "run-local",
            "at": 108,
            "source": "/etc/passwd",
            "destination": "backup:Projects",
            "items": [{"name": "passwd", "is_dir": false}],
        }))
        .unwrap();
        let valid = journal_started("run-1", 100);
        let records = fold_journal([
            // Unknown run ids cannot be folded into anything.
            JournalEvent::finished(
                "ghost",
                101,
                TransferState::Completed,
                &job_items_with(&[CopyItemStatus::Copied, CopyItemStatus::Copied]),
                Vec::new(),
            ),
            valid.clone(),
            // A duplicate start for the same id is ambiguous, so it is ignored.
            journal_started("run-1", 102),
            // A non-terminal finish is not a durable outcome.
            JournalEvent::finished(
                "run-1",
                103,
                TransferState::Running,
                &job_items_with(&[CopyItemStatus::Copied, CopyItemStatus::Copied]),
                Vec::new(),
            ),
            // A finish for a different item set does not describe this run.
            JournalEvent::finished(
                "run-1",
                104,
                TransferState::Completed,
                &job_items_with(&[CopyItemStatus::Copied]),
                Vec::new(),
            ),
            // Identical source and destination can never be a valid run.
            JournalEvent::started(
                "run-bad-path",
                105,
                &CloudPath::parse("drive:Projects").unwrap(),
                &CloudPath::parse("drive:Projects").unwrap(),
                &[("a.txt".to_owned(), false)],
            ),
            // A recursive destination must be rejected on replay as well.
            JournalEvent::started(
                "run-recursive",
                106,
                &CloudPath::parse("drive:docs").unwrap(),
                &CloudPath::parse("drive:docs/sub").unwrap(),
                &[("a.txt".to_owned(), false)],
            ),
            // Item names are single path components; traversal cannot replay.
            JournalEvent::started(
                "run-traversal",
                107,
                &CloudPath::parse("drive:Projects").unwrap(),
                &CloudPath::parse("backup:Projects").unwrap(),
                &[("../escape.txt".to_owned(), false)],
            ),
            local_path,
        ]);

        assert_eq!(records.len(), 1, "only the trustworthy run is folded");
        assert_eq!(records[0].id, "run-1");
        assert_eq!(records[0].state, CopyRecordState::Interrupted);
        assert_eq!(records[0].finished_at, None);
        assert_eq!(records[0].started_at, 100);
    }

    #[test]
    fn journal_finish_after_finish_keeps_the_first_outcome() {
        let records = fold_journal([
            journal_started("run-1", 100),
            JournalEvent::finished(
                "run-1",
                110,
                TransferState::Completed,
                &job_items_with(&[CopyItemStatus::Copied, CopyItemStatus::Copied]),
                Vec::new(),
            ),
            JournalEvent::finished(
                "run-1",
                120,
                TransferState::Failed,
                &job_items_with(&[CopyItemStatus::Failed, CopyItemStatus::Failed]),
                Vec::new(),
            ),
        ]);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].state, CopyRecordState::Completed);
        assert_eq!(records[0].finished_at, Some(110));
        assert_eq!(records[0].counts(), (2, 0, 0, 0));
    }

    #[test]
    fn journal_wire_format_uses_snake_case_tokens() {
        // The on-disk journal is a compatibility surface; changing these
        // tokens would silently orphan existing records.
        let cases = [
            (TransferState::Completed, "\"completed\""),
            (TransferState::Failed, "\"failed\""),
            (TransferState::Cancelled, "\"cancelled\""),
            (TransferState::Running, "\"running\""),
            (TransferState::Verifying, "\"verifying\""),
        ];
        for (state, expected) in cases {
            assert_eq!(serde_json::to_string(&state).unwrap(), expected);
        }
        assert_eq!(
            serde_json::to_string(&CopyItemStatus::Copied).unwrap(),
            "\"copied\""
        );
        let item = JournalItem {
            name: "a.txt".to_owned(),
            is_dir: false,
            status: CopyItemStatus::Skipped,
        };
        assert_eq!(
            serde_json::to_string(&item).unwrap(),
            "{\"name\":\"a.txt\",\"is_dir\":false,\"status\":\"skipped\"}"
        );
    }

    #[test]
    fn journal_events_round_trip_through_json_lines() {
        let events = [
            journal_started("run-1", 100),
            JournalEvent::finished(
                "run-1",
                140,
                TransferState::Cancelled,
                &job_items_with(&[CopyItemStatus::Copied, CopyItemStatus::Pending]),
                Vec::new(),
            ),
        ];
        let encoded: Vec<String> = events
            .iter()
            .map(|event| serde_json::to_string(event).unwrap())
            .collect();
        assert!(encoded[0].contains("\"event\":\"started\""));
        assert!(encoded[1].contains("\"event\":\"finished\""));

        let decoded: Vec<JournalEvent> = encoded
            .iter()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(decoded, events);

        let records = fold_journal(decoded);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].state, CopyRecordState::Cancelled);
        assert_eq!(records[0].counts(), (1, 0, 0, 1));
        assert!(records[0].is_resumable());
    }

    #[test]
    fn journal_item_checkpoints_fold_and_refine_verification() {
        let records = fold_journal([
            journal_started("run-1", 100),
            JournalEvent::item_finished(
                "run-1",
                110,
                "a.txt",
                CopyItemStatus::Copied,
                VerificationLevel::None,
            ),
            JournalEvent::item_finished(
                "run-1",
                111,
                "a.txt",
                CopyItemStatus::Copied,
                VerificationLevel::Size,
            ),
            JournalEvent::item_finished(
                "run-1",
                112,
                "docs/nested.txt",
                CopyItemStatus::Skipped,
                VerificationLevel::Size,
            ),
        ]);
        assert_eq!(records.len(), 1);
        let record = &records[0];
        assert_eq!(record.item_checkpoints.len(), 2);
        let file = record.checkpoint("a.txt").unwrap();
        assert_eq!(file.status, CopyItemStatus::Copied);
        assert_eq!(file.verification, VerificationLevel::Size);
        assert_eq!(file.at, 111);
        assert_eq!(record.confirmed_paths(), vec!["a.txt", "docs/nested.txt"]);
        // Checkpoints are evidence only: without a finished event the run stays
        // interrupted and retryable.
        assert_eq!(record.state, CopyRecordState::Interrupted);
        assert!(record.is_resumable());
    }

    #[test]
    fn journal_ignores_and_counts_untrusted_item_events() {
        let (records, stats) = fold_journal_with_stats([
            journal_started("run-1", 100),
            // Unknown run id.
            JournalEvent::item_finished(
                "ghost",
                101,
                "a.txt",
                CopyItemStatus::Copied,
                VerificationLevel::None,
            ),
            // Path outside every selected root.
            JournalEvent::item_finished(
                "run-1",
                102,
                "../escape.txt",
                CopyItemStatus::Copied,
                VerificationLevel::Size,
            ),
            // A file root may not report a child path.
            JournalEvent::item_finished(
                "run-1",
                103,
                "a.txt/child",
                CopyItemStatus::Copied,
                VerificationLevel::Size,
            ),
            // Pending is not a completion outcome.
            JournalEvent::item_finished(
                "run-1",
                104,
                "a.txt",
                CopyItemStatus::Pending,
                VerificationLevel::None,
            ),
            // Valid evidence, then an exact repeat that is counted once.
            JournalEvent::item_finished(
                "run-1",
                105,
                "a.txt",
                CopyItemStatus::Copied,
                VerificationLevel::Size,
            ),
            JournalEvent::item_finished(
                "run-1",
                106,
                "a.txt",
                CopyItemStatus::Copied,
                VerificationLevel::Size,
            ),
            JournalEvent::finished(
                "run-1",
                120,
                TransferState::Completed,
                &job_items_with(&[CopyItemStatus::Copied, CopyItemStatus::Skipped]),
                Vec::new(),
            ),
            // A terminal record cannot be revised by a later checkpoint.
            JournalEvent::item_finished(
                "run-1",
                130,
                "docs/late.txt",
                CopyItemStatus::Failed,
                VerificationLevel::None,
            ),
        ]);

        assert_eq!(records.len(), 1);
        assert_eq!(records[0].state, CopyRecordState::Completed);
        assert_eq!(records[0].item_checkpoints.len(), 1);
        assert_eq!(
            records[0].checkpoint("a.txt").unwrap().verification,
            VerificationLevel::Size
        );
        // The exact repeat is counted, but it is consistent evidence and must
        // not be reported as untrustworthy.
        assert_eq!(stats.duplicate_events, 1);
        // ghost, traversal, child-of-file, pending and late checkpoints.
        assert_eq!(stats.ignored_events, 5);
        assert_eq!(stats.consumed_events, 3);
    }

    #[test]
    fn journal_weaker_verification_does_not_downgrade_a_checkpoint() {
        let (records, stats) = fold_journal_with_stats([
            journal_started("run-1", 100),
            JournalEvent::item_finished(
                "run-1",
                110,
                "a.txt",
                CopyItemStatus::Copied,
                VerificationLevel::Hash,
            ),
            // A later, weaker report is redundant and must not weaken evidence.
            JournalEvent::item_finished(
                "run-1",
                111,
                "a.txt",
                CopyItemStatus::Copied,
                VerificationLevel::Size,
            ),
        ]);
        assert_eq!(records.len(), 1);
        let checkpoint = records[0].checkpoint("a.txt").unwrap();
        assert_eq!(checkpoint.verification, VerificationLevel::Hash);
        assert_eq!(checkpoint.at, 110);
        assert_eq!(stats.duplicate_events, 1);
        assert_eq!(stats.ignored_events, 0);
        assert_eq!(stats.consumed_events, 2);
    }

    #[test]
    fn folding_twenty_thousand_checkpoints_stays_fast() {
        let mut events = vec![journal_started("run-1", 100)];
        events.extend((0..20_000).map(|index| {
            JournalEvent::item_finished(
                "run-1",
                101,
                format!("docs/file-{index:05}.txt"),
                CopyItemStatus::Copied,
                VerificationLevel::Size,
            )
        }));

        let started = std::time::Instant::now();
        let (records, stats) = fold_journal_with_stats(events);
        let elapsed = started.elapsed();

        assert_eq!(records.len(), 1);
        assert_eq!(records[0].item_checkpoints.len(), 20_000);
        assert_eq!(stats.consumed_events, 20_001);
        assert_eq!(stats.ignored_events, 0);
        assert_eq!(stats.duplicate_events, 0);
        // A linear index is milliseconds here; the previous per-checkpoint
        // linear scan measured ~1.9 s at this size.
        assert!(
            elapsed < std::time::Duration::from_secs(1),
            "20k-checkpoint fold took {elapsed:?}; expected indexed folding"
        );
    }

    #[test]
    fn journal_item_event_wire_format_is_additive() {
        let event = JournalEvent::item_finished(
            "run-1",
            100,
            "docs/a.txt",
            CopyItemStatus::Copied,
            VerificationLevel::Size,
        );
        let line = serde_json::to_string(&event).unwrap();
        assert_eq!(
            line,
            concat!(
                "{\"event\":\"item_finished\",\"id\":\"run-1\",\"at\":100,",
                "\"path\":\"docs/a.txt\",\"status\":\"copied\",\"verification\":\"size\"}"
            )
        );
        // The checkpoint carries only path/status/verification/time.
        for forbidden in ["content", "credential", "token", "bytes"] {
            assert!(!line.contains(forbidden), "{line}");
        }
        let decoded: JournalEvent = serde_json::from_str(&line).unwrap();
        assert_eq!(decoded, event);

        // Existing wire tokens are unchanged by the additive event.
        assert!(
            serde_json::to_string(&journal_started("run-2", 200))
                .unwrap()
                .contains("\"event\":\"started\"")
        );
        assert!(
            serde_json::to_string(&JournalEvent::finished(
                "run-2",
                220,
                TransferState::Completed,
                &job_items_with(&[CopyItemStatus::Copied, CopyItemStatus::Copied]),
                Vec::new(),
            ))
            .unwrap()
            .contains("\"event\":\"finished\"")
        );
    }

    #[test]
    fn journal_json_tolerates_unknown_fields_and_rejects_unknown_events() {
        // Forward compatibility: a newer writer may add fields we ignore.
        let started = serde_json::json!({
            "event": "started",
            "id": "run-1",
            "at": 100,
            "source": "drive:Projects",
            "destination": "backup:Projects",
            "items": [{"name": "a.txt", "is_dir": false}],
            "future_field": {"anything": true},
        });
        let event: JournalEvent = serde_json::from_value(started).unwrap();
        assert_eq!(event.id(), "run-1");

        // An unknown event kind is a malformed line, not a silent success.
        let unknown = serde_json::json!({"event": "moved", "id": "run-1"});
        assert!(serde_json::from_value::<JournalEvent>(unknown).is_err());
    }

    #[test]
    fn journal_retry_items_exclude_copied_items_only() {
        let records = fold_journal([
            journal_started("run-1", 100),
            JournalEvent::finished(
                "run-1",
                110,
                TransferState::Cancelled,
                &job_items_with(&[CopyItemStatus::Copied, CopyItemStatus::Skipped]),
                Vec::new(),
            ),
        ]);
        let record = &records[0];
        let retry = record.retry_items();
        assert_eq!(retry.len(), 1);
        assert_eq!(retry[0].name, "docs");
        assert_eq!(retry[0].status, CopyItemStatus::Skipped);
    }

    fn manifest_source() -> CloudPath {
        CloudPath::parse("drive:Projects").unwrap()
    }

    fn manifest_destination() -> CloudPath {
        CloudPath::parse("backup:Projects").unwrap()
    }

    fn folder_root(name: &str) -> CopyPreviewItem {
        CopyPreviewItem {
            name: name.to_owned(),
            is_dir: true,
            bytes: None,
        }
    }

    fn file_root(name: &str, bytes: Option<u64>) -> CopyPreviewItem {
        CopyPreviewItem {
            name: name.to_owned(),
            is_dir: false,
            bytes,
        }
    }

    fn default_manifest_roots() -> Vec<CopyPreviewItem> {
        vec![folder_root("docs"), file_root("notes.md", Some(3))]
    }

    fn build_manifest(
        roots: Vec<CopyPreviewItem>,
        files: Vec<TransferFile>,
        directories: Vec<TransferDirectory>,
    ) -> Result<TransferManifest, DomainError> {
        TransferManifest::new(
            manifest_source(),
            manifest_destination(),
            roots,
            files,
            directories,
        )
    }

    fn try_default_manifest(
        files: Vec<TransferFile>,
        directories: Vec<TransferDirectory>,
    ) -> Result<TransferManifest, DomainError> {
        build_manifest(default_manifest_roots(), files, directories)
    }

    fn marked_file(
        relative_path: &str,
        bytes: Option<u64>,
        status: CopyItemStatus,
        verification: VerificationLevel,
    ) -> TransferFile {
        TransferFile {
            relative_path: relative_path.to_owned(),
            bytes,
            status,
            verification,
        }
    }

    #[test]
    fn copy_plan_summary_separates_pending_and_skipped_known_and_unknown_sizes() {
        let manifest = build_manifest(
            vec![folder_root("docs")],
            vec![
                marked_file(
                    "docs/pending.bin",
                    Some(2048),
                    CopyItemStatus::Pending,
                    VerificationLevel::None,
                ),
                marked_file(
                    "docs/unknown.bin",
                    None,
                    CopyItemStatus::Pending,
                    VerificationLevel::None,
                ),
                marked_file(
                    "docs/skip.bin",
                    Some(1024),
                    CopyItemStatus::Skipped,
                    VerificationLevel::None,
                ),
                marked_file(
                    "docs/skip-unknown.bin",
                    None,
                    CopyItemStatus::Skipped,
                    VerificationLevel::None,
                ),
            ],
            Vec::new(),
        )
        .unwrap();
        let summary = CopyPlanSummary::from_manifest(&manifest);
        assert_eq!(summary.pending_files, 2);
        assert_eq!(summary.pending_known_bytes, 2048);
        assert_eq!(summary.pending_unknown_files, 1);
        assert_eq!(summary.skipped_items, 2);
        assert_eq!(summary.skipped_known_bytes, 1024);
        assert_eq!(summary.skipped_unknown_files, 1);
        assert_eq!(summary.minimum_duration_seconds(None), None);
        assert_eq!(summary.minimum_duration_seconds(Some(2048)), None);
    }

    #[test]
    fn copy_plan_duration_lower_bound_requires_a_limit_and_all_known_sizes() {
        let manifest = build_manifest(
            vec![folder_root("docs")],
            vec![
                marked_file(
                    "docs/a.bin",
                    Some(3 * 1024 * 1024),
                    CopyItemStatus::Pending,
                    VerificationLevel::None,
                ),
                marked_file(
                    "docs/b.bin",
                    Some(1024 * 1024),
                    CopyItemStatus::Pending,
                    VerificationLevel::None,
                ),
            ],
            Vec::new(),
        )
        .unwrap();
        let summary = CopyPlanSummary::from_manifest(&manifest);
        assert_eq!(summary.minimum_duration_seconds(None), None);
        assert_eq!(summary.minimum_duration_seconds(Some(2048)), Some(2));
    }

    #[test]
    fn verification_levels_are_ordered_and_require_a_minimum() {
        assert!(VerificationLevel::None < VerificationLevel::Presence);
        assert!(VerificationLevel::Presence < VerificationLevel::Size);
        assert!(VerificationLevel::Size < VerificationLevel::Hash);
        assert!(!VerificationLevel::None.is_verified());
        assert!(VerificationLevel::Presence.is_verified());
        assert!(VerificationLevel::Hash.meets(VerificationLevel::Size));
        assert!(!VerificationLevel::Presence.meets(VerificationLevel::Size));
    }

    #[test]
    fn transfer_manifest_validates_and_aggregates_roots() {
        let manifest = try_default_manifest(
            vec![
                marked_file(
                    "docs/a.txt",
                    Some(5),
                    CopyItemStatus::Copied,
                    VerificationLevel::Size,
                ),
                marked_file(
                    "docs/b.txt",
                    Some(7),
                    CopyItemStatus::Skipped,
                    VerificationLevel::Size,
                ),
                marked_file(
                    "notes.md",
                    Some(3),
                    CopyItemStatus::Copied,
                    VerificationLevel::Hash,
                ),
            ],
            vec![TransferDirectory {
                relative_path: "docs/empty".to_owned(),
                status: CopyItemStatus::Copied,
                verification: VerificationLevel::Presence,
            }],
        )
        .unwrap();

        assert_eq!(manifest.file_count(), 3);
        assert_eq!(manifest.directory_count(), 1);
        assert_eq!(manifest.total_bytes(), Some(15));
        assert_eq!(manifest.file_counts(), (2, 1, 0, 0));
        assert_eq!(manifest.conflicts(), vec!["docs/b.txt"]);
        assert_eq!(
            manifest.root_items(),
            vec![("docs".to_owned(), true), ("notes.md".to_owned(), false)]
        );
        assert_eq!(
            manifest.root_statuses(),
            vec![
                CopyJobItem {
                    name: "docs".to_owned(),
                    is_dir: true,
                    status: CopyItemStatus::Copied,
                },
                CopyJobItem {
                    name: "notes.md".to_owned(),
                    is_dir: false,
                    status: CopyItemStatus::Copied,
                },
            ]
        );
        // The weakest resolved item is an explicitly created directory.
        assert_eq!(manifest.verification_level(), VerificationLevel::Presence);
        assert_eq!(
            manifest.source_path("docs/a.txt").unwrap(),
            CloudPath::parse("drive:Projects/docs/a.txt").unwrap()
        );
        assert_eq!(
            manifest.destination_path("docs/a.txt").unwrap(),
            CloudPath::parse("backup:Projects/docs/a.txt").unwrap()
        );

        // A pending item makes the run unverified and its folder pending.
        let mut pending = manifest.clone();
        pending.files[0].status = CopyItemStatus::Pending;
        pending.files[0].verification = VerificationLevel::None;
        assert_eq!(pending.root_statuses()[0].status, CopyItemStatus::Pending);
        assert_eq!(pending.verification_level(), VerificationLevel::None);

        // A single failed file fails the whole folder even if it also has
        // copied files.
        let mut failed = manifest.clone();
        failed.files[1].status = CopyItemStatus::Failed;
        assert_eq!(failed.root_statuses()[0].status, CopyItemStatus::Failed);
        assert!(failed.has_failures());
    }

    #[test]
    fn transfer_manifest_rejects_unsafe_or_unrooted_paths() {
        let valid = try_default_manifest(
            vec![
                TransferFile::pending("docs/a.txt", Some(5)),
                TransferFile::pending("notes.md", Some(3)),
            ],
            vec![TransferDirectory::pending("docs/empty")],
        );
        assert!(valid.is_ok(), "{valid:?}");

        let invalid_files = [
            vec![TransferFile::pending("../escape.txt", Some(1))],
            vec![TransferFile::pending("docs/../../escape.txt", Some(1))],
            vec![TransferFile::pending("/docs/a.txt", Some(1))],
            vec![TransferFile::pending("other/a.txt", Some(1))],
            // A file cannot represent a folder root itself.
            vec![TransferFile::pending("docs", Some(1))],
            // A selected file root is exactly one file.
            vec![TransferFile::pending("notes.md/nested.txt", Some(1))],
            vec![
                TransferFile::pending("docs/a.txt", Some(1)),
                TransferFile::pending("docs/a.txt", Some(1)),
            ],
        ];
        for files in invalid_files {
            let result = try_default_manifest(files.clone(), Vec::new());
            assert_eq!(
                result.unwrap_err(),
                DomainError::InvalidPath,
                "files: {files:?}"
            );
        }

        let invalid_directories = [
            vec![TransferDirectory::pending("docs/a.txt")],
            vec![TransferDirectory::pending("notes.md")],
            vec![
                TransferDirectory::pending("docs/empty"),
                TransferDirectory::pending("docs/empty/deep"),
            ],
            vec![
                TransferDirectory::pending("docs/empty"),
                TransferDirectory::pending("docs/empty"),
            ],
        ];
        for directories in invalid_directories {
            let result = try_default_manifest(
                vec![
                    TransferFile::pending("docs/a.txt", Some(5)),
                    TransferFile::pending("notes.md", Some(3)),
                ],
                directories.clone(),
            );
            assert_eq!(
                result.unwrap_err(),
                DomainError::InvalidPath,
                "directories: {directories:?}"
            );
        }
    }

    #[test]
    fn transfer_manifest_requires_roots_to_be_represented() {
        // An empty folder root is represented by its own explicit directory.
        let manifest = build_manifest(
            vec![folder_root("empty")],
            Vec::new(),
            vec![TransferDirectory::pending("empty")],
        )
        .unwrap();
        assert_eq!(manifest.directory_count(), 1);
        assert_eq!(manifest.file_count(), 0);

        assert_eq!(
            build_manifest(vec![folder_root("empty")], Vec::new(), Vec::new()).unwrap_err(),
            DomainError::InvalidPath
        );
        assert_eq!(
            build_manifest(vec![file_root("notes.md", Some(3))], Vec::new(), Vec::new(),)
                .unwrap_err(),
            DomainError::InvalidPath
        );
        // A selected folder with nothing below it cannot be silently dropped.
        assert_eq!(
            build_manifest(
                vec![folder_root("docs"), file_root("notes.md", Some(3))],
                vec![TransferFile::pending("notes.md", Some(3))],
                Vec::new(),
            )
            .unwrap_err(),
            DomainError::InvalidPath
        );
    }

    #[test]
    fn transfer_manifest_keeps_recursive_destination_invariants() {
        assert_eq!(
            TransferManifest::new(
                manifest_source(),
                manifest_source(),
                default_manifest_roots(),
                vec![
                    TransferFile::pending("docs/a.txt", Some(1)),
                    TransferFile::pending("notes.md", Some(1)),
                ],
                Vec::new(),
            )
            .unwrap_err(),
            DomainError::SameSourceAndDestination
        );
        assert!(
            build_manifest(
                vec![folder_root("docs"), file_root("notes.md", Some(3))],
                vec![
                    TransferFile::pending("docs/a.txt", Some(1)),
                    TransferFile::pending("notes.md", Some(1)),
                ],
                Vec::new(),
            )
            .is_ok()
        );
        assert_eq!(
            TransferManifest::new(
                manifest_source(),
                CloudPath::parse("drive:Projects/sub").unwrap(),
                default_manifest_roots(),
                vec![
                    TransferFile::pending("docs/a.txt", Some(1)),
                    TransferFile::pending("notes.md", Some(1)),
                ],
                Vec::new(),
            )
            .unwrap_err(),
            DomainError::RecursiveCopy
        );
    }
}
