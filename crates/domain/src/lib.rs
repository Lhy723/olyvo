//! Transport-neutral domain models and invariants.
//! This crate must not import GPUI, rclone, HTTP clients, or SQLite.

use serde::{Deserialize, Serialize};
use std::{error::Error, fmt};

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

/// A virtual path: `remote:dir/file.ext`. Never a local file path.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CloudPath {
    remote: String,
    path: String,
}

impl CloudPath {
    pub fn root(remote: &str) -> Result<Self, DomainError> {
        Self::parse(&format!("{remote}:"))
    }

    pub fn parse(input: &str) -> Result<Self, DomainError> {
        let (remote, path) = input.split_once(':').ok_or(DomainError::InvalidRemote)?;
        if remote.is_empty()
            || !remote
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric())
            || !remote
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        {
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
    pub fn relative_path(&self) -> &str {
        &self.path
    }
    pub fn is_root(&self) -> bool {
        self.path.is_empty()
    }
    pub fn as_rclone_arg(&self) -> String {
        format!("{}:{}", self.remote, self.path)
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
        write!(f, "{}", self.as_rclone_arg())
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
            CopyPlan::new(source.join(item.name.as_str())?, destination.clone())?;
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
            source: source.as_rclone_arg(),
            destination: destination.as_rclone_arg(),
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

    pub fn id(&self) -> &str {
        match self {
            Self::Started { id, .. } | Self::Finished { id, .. } => id,
        }
    }

    pub fn at(&self) -> u64 {
        match self {
            Self::Started { at, .. } | Self::Finished { at, .. } => *at,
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
}

impl CopyRecord {
    pub fn is_interrupted(&self) -> bool {
        self.state == CopyRecordState::Interrupted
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

/// Rebuilds one record per copy run from journal events, in journal order.
///
/// Defensive by design: events that do not replay into a validated run are
/// dropped instead of producing an untrustworthy record. That covers unknown
/// ids, non-terminal `Finished` states, duplicate ids, invalid paths and item
/// names that escape the source directory.
pub fn fold_journal(events: impl IntoIterator<Item = JournalEvent>) -> Vec<CopyRecord> {
    let mut records: Vec<CopyRecord> = Vec::new();
    for event in events {
        match event {
            JournalEvent::Started {
                id,
                at,
                source,
                destination,
                items,
            } => {
                if id.is_empty() || records.iter().any(|record| record.id == id) {
                    continue;
                }
                let Some(record) = validated_record(id, at, &source, &destination, items) else {
                    continue;
                };
                records.push(record);
            }
            JournalEvent::Finished {
                id,
                at,
                state,
                items,
                verification_issues,
            } => {
                let Some(record) = records.iter_mut().find(|record| record.id == id) else {
                    continue;
                };
                if record.finished_at.is_some() {
                    continue;
                }
                let Some(state) = CopyRecordState::from_terminal(state) else {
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
                    continue;
                }
                record.items = items;
                record.state = state;
                record.finished_at = Some(at);
                record.verification_issues = verification_issues;
            }
        }
    }
    records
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
            "bad remote:x",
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
}
