//! Pure data contracts for local-disk upload (ADR-0018).
//!
//! This module owns no I/O: the local directory walk lives in
//! [`crate::services::upload_service`], the durable audit lives in its `audit`
//! submodule, and the adapter owns the child process. Everything here is
//! plain data plus total functions over it, so it can be unit tested without
//! touching the filesystem or rclone.
//!
//! Paths recorded here are destination-relative and `/`-separated. The local
//! root is kept only as the selected folder; no file content, credential or
//! provider output passes through these types.

use olyvo_domain::{CloudPath, DomainError};
use std::path::PathBuf;

/// Identifier of one queued or finished upload job, unique per app session.
pub(crate) type UploadJobId = u64;

/// Largest number of files one upload manifest may hold.
pub(crate) const MAX_UPLOAD_FILES: usize = 10_000;

/// Deepest directory nesting the planner follows below the selected folder.
pub(crate) const MAX_UPLOAD_DEPTH: usize = 32;

/// One regular local file, relative to the selected local root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UploadFileEntry {
    /// `/`-separated path relative to both the local root and the destination.
    pub relative_path: String,
    pub bytes: u64,
}

/// One empty local directory that must be created remotely with `mkdir`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UploadDirectoryEntry {
    pub relative_path: String,
}

/// The approved set of files and planned empty directories for one job.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct UploadManifest {
    pub files: Vec<UploadFileEntry>,
    pub directories: Vec<UploadDirectoryEntry>,
    pub total_bytes: u64,
    /// Symlinks, special files and non-UTF-8 names the walk refused to plan.
    pub skipped_entries: usize,
}

impl UploadManifest {
    pub(crate) fn is_empty(&self) -> bool {
        self.files.is_empty() && self.directories.is_empty()
    }

    pub(crate) fn counts(&self) -> UploadCounts {
        UploadCounts {
            pending: self.files.len(),
            ..UploadCounts::default()
        }
    }

    pub(crate) fn file(&self, relative_path: &str) -> Option<&UploadFileEntry> {
        self.files
            .iter()
            .find(|entry| entry.relative_path == relative_path)
    }

    pub(crate) fn directory(&self, relative_path: &str) -> Option<&UploadDirectoryEntry> {
        self.directories
            .iter()
            .find(|entry| entry.relative_path == relative_path)
    }
}

/// One approved upload: what the user confirmed and where it goes.
///
/// Rebuilt after every re-approval; the service never retries from the old
/// approval on its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UploadApproval {
    pub job_id: UploadJobId,
    pub local_root: PathBuf,
    pub destination_root: CloudPath,
    pub manifest: UploadManifest,
}

impl UploadApproval {
    pub(crate) fn summary(&self) -> UploadApprovalSummary {
        UploadApprovalSummary {
            files: self.manifest.files.len(),
            directories: self.manifest.directories.len(),
            total_bytes: self.manifest.total_bytes,
            skipped_entries: self.manifest.skipped_entries,
        }
    }

    /// Remote path of one manifest entry; `join` re-validates every segment.
    pub(crate) fn destination_for(&self, relative_path: &str) -> Result<CloudPath, DomainError> {
        let mut path = self.destination_root.clone();
        if relative_path.is_empty() {
            return Ok(path);
        }
        for segment in relative_path.split('/') {
            path = path.join(segment)?;
        }
        Ok(path)
    }

    /// Remote parent directory of one manifest entry.
    pub(crate) fn destination_parent(&self, relative_path: &str) -> Result<CloudPath, DomainError> {
        let parent = relative_path
            .rsplit_once('/')
            .map_or("", |(parent, _)| parent);
        self.destination_for(parent)
    }
}

/// Counts shown in the approval sheet before anything starts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct UploadApprovalSummary {
    pub files: usize,
    pub directories: usize,
    pub total_bytes: u64,
    pub skipped_entries: usize,
}

/// Status of one file in an upload job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UploadFileStatus {
    Pending,
    Uploading,
    /// Written and then confirmed by a fresh destination listing.
    Uploaded,
    /// A same-name object already existed at the destination; nothing was
    /// overwritten.
    Skipped,
    Failed,
    Cancelled,
}

impl UploadFileStatus {
    pub(crate) fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Uploaded | Self::Skipped | Self::Failed | Self::Cancelled
        )
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Pending => "等待中",
            Self::Uploading => "上传中",
            Self::Uploaded => "已上传并确认",
            Self::Skipped => "已跳过（目标同名）",
            Self::Failed => "失败",
            Self::Cancelled => "已取消",
        }
    }
}

/// Per-file aggregates maintained incrementally by the worker.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct UploadCounts {
    pub uploaded: usize,
    pub skipped: usize,
    pub failed: usize,
    pub cancelled: usize,
    pub pending: usize,
}

impl UploadCounts {
    pub(crate) fn record(&mut self, status: UploadFileStatus) {
        match status {
            UploadFileStatus::Uploaded => self.uploaded += 1,
            UploadFileStatus::Skipped => self.skipped += 1,
            UploadFileStatus::Failed => self.failed += 1,
            UploadFileStatus::Cancelled => self.cancelled += 1,
            UploadFileStatus::Pending | UploadFileStatus::Uploading => {}
        }
    }

    pub(crate) fn total(&self) -> usize {
        self.uploaded + self.skipped + self.failed + self.cancelled + self.pending
    }

    pub(crate) fn settled(&self) -> usize {
        self.total() - self.pending
    }

    /// True when at least one file did not land and was not an honest skip.
    pub(crate) fn is_partial(&self) -> bool {
        self.failed + self.cancelled > 0
    }
}

/// Lifecycle of one upload job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UploadJobStatus {
    Queued,
    Running,
    /// Every file was uploaded-and-verified or skipped.
    Completed,
    /// Some files failed or were cancelled; a retry needs re-approval.
    CompletedWithIssues,
    /// Nothing ran: no audit record, unreadable source, or worker failure.
    Failed,
    Cancelled,
}

impl UploadJobStatus {
    pub(crate) fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::CompletedWithIssues | Self::Failed | Self::Cancelled
        )
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Queued => "排队中",
            Self::Running => "上传中",
            Self::Completed => "已完成",
            Self::CompletedWithIssues => "部分完成",
            Self::Failed => "未完成",
            Self::Cancelled => "已取消",
        }
    }

    /// Terminal status derived from honest counts; never claims completion
    /// while anything is pending or failed.
    pub(crate) fn from_counts(counts: &UploadCounts, cancelled: bool, dirs_failed: usize) -> Self {
        if cancelled {
            return Self::Cancelled;
        }
        if counts.pending > 0 {
            return Self::Running;
        }
        if counts.failed > 0 || counts.cancelled > 0 || dirs_failed > 0 {
            Self::CompletedWithIssues
        } else {
            Self::Completed
        }
    }

    pub(crate) fn can_retry(self) -> bool {
        matches!(
            self,
            Self::CompletedWithIssues | Self::Cancelled | Self::Failed
        )
    }
}

/// A relative, `/`-separated path that is safe to join onto a destination.
///
/// Mirrors the adapter's `--files-from` guard: no empty path, no absolute or
/// backslash form, no `.`/`..` segment and no control character.
pub(crate) fn is_safe_relative_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.chars().any(char::is_control)
        && !path
            .split('/')
            .any(|segment| segment.is_empty() || matches!(segment, "." | ".."))
}

/// A single dropped name usable as both a remote path segment and a one-file
/// manifest entry. Separate from [`is_safe_relative_path`] because a dropped
/// file contributes exactly one component, never a path.
pub(crate) fn is_safe_upload_name(name: &str) -> bool {
    is_safe_relative_path(name) && !name.contains('/')
}

/// Manifest for one dropped regular file: a single entry with its byte size.
/// Returns `None` when the name cannot be mapped safely to a remote path.
pub(crate) fn single_file_manifest(name: &str, bytes: u64) -> Option<UploadManifest> {
    is_safe_upload_name(name).then(|| UploadManifest {
        files: vec![UploadFileEntry {
            relative_path: name.to_owned(),
            bytes,
        }],
        directories: Vec::new(),
        total_bytes: bytes,
        skipped_entries: 0,
    })
}

/// One dropped local root planned into a reviewable approval draft.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UploadDraft {
    /// Final path component shown in the approval sheet.
    pub display_name: String,
    /// True for a dropped folder; false for a single regular file.
    pub is_dir: bool,
    pub approval: UploadApproval,
}

impl UploadDraft {
    pub(crate) fn summary(&self) -> UploadApprovalSummary {
        self.approval.summary()
    }
}

/// Totals across every planned draft of one drop or retry.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct UploadDraftTotals {
    pub items: usize,
    pub files: usize,
    pub directories: usize,
    pub total_bytes: u64,
    pub skipped_entries: usize,
}

impl UploadDraftTotals {
    pub(crate) fn from_drafts(drafts: &[UploadDraft]) -> Self {
        let mut totals = Self::default();
        for draft in drafts {
            let summary = draft.approval.summary();
            totals.items += 1;
            totals.files += summary.files;
            totals.directories += summary.directories;
            totals.total_bytes = totals.total_bytes.saturating_add(summary.total_bytes);
            totals.skipped_entries += summary.skipped_entries;
        }
        totals
    }
}

/// Builds the narrowed re-approval a retry requires.
///
/// The new manifest covers only the failed/cancelled files of the earlier job
/// and keeps the original roots. Planned empty directories are re-included
/// whenever the earlier attempt did not create all of them (failed, or
/// cancelled before/during `mkdir`); `mkdir` is idempotent, so re-including
/// already-created folders is harmless. Returns `None` when there is nothing
/// to retry.
pub(crate) fn retry_approval(
    original: &UploadApproval,
    retryable_files: Vec<UploadFileEntry>,
    include_directories: bool,
) -> Option<UploadApproval> {
    if retryable_files.is_empty() {
        return None;
    }
    let total_bytes = retryable_files
        .iter()
        .fold(0_u64, |acc, file| acc.saturating_add(file.bytes));
    let directories = if include_directories {
        original.manifest.directories.clone()
    } else {
        Vec::new()
    };
    Some(UploadApproval {
        job_id: original.job_id,
        local_root: original.local_root.clone(),
        destination_root: original.destination_root.clone(),
        manifest: UploadManifest {
            files: retryable_files,
            directories,
            total_bytes,
            skipped_entries: 0,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_UPLOAD_FILES, UploadApproval, UploadCounts, UploadDirectoryEntry, UploadDraft,
        UploadDraftTotals, UploadFileEntry, UploadFileStatus, UploadJobStatus, UploadManifest,
        is_safe_relative_path, is_safe_upload_name, retry_approval, single_file_manifest,
    };
    use olyvo_domain::CloudPath;
    use std::path::PathBuf;

    fn manifest() -> UploadManifest {
        UploadManifest {
            files: vec![
                UploadFileEntry {
                    relative_path: "a.txt".to_owned(),
                    bytes: 3,
                },
                UploadFileEntry {
                    relative_path: "sub/b.txt".to_owned(),
                    bytes: 4,
                },
            ],
            directories: vec![UploadDirectoryEntry {
                relative_path: "empty".to_owned(),
            }],
            total_bytes: 7,
            skipped_entries: 1,
        }
    }

    fn approval() -> UploadApproval {
        UploadApproval {
            job_id: 9,
            local_root: PathBuf::from("/tmp/local"),
            destination_root: CloudPath::parse("one:backup/docs").unwrap(),
            manifest: manifest(),
        }
    }

    #[test]
    fn relative_paths_refuse_escapes_and_ambiguity() {
        for accepted in ["a.txt", "sub/b.txt", "空 格/文件.md", "a+b@c"] {
            assert!(is_safe_relative_path(accepted), "{accepted}");
        }
        for refused in ["", "/abs", "a\\b", "a//b", "./a", "a/../b", "a/\u{7}b"] {
            assert!(!is_safe_relative_path(refused), "{refused:?}");
        }
    }

    #[test]
    fn counts_track_terminal_statuses_and_partiality() {
        let mut counts = manifest().counts();
        assert_eq!(counts.pending, 2);
        assert_eq!(counts.total(), 2);
        assert!(!counts.is_partial());
        counts.record(UploadFileStatus::Uploaded);
        counts.pending -= 1;
        counts.record(UploadFileStatus::Skipped);
        counts.pending -= 1;
        assert_eq!(counts.settled(), 2);
        assert_eq!(counts.pending, 0);
        assert!(!counts.is_partial());
        assert_eq!(
            UploadJobStatus::from_counts(&counts, false, 0),
            UploadJobStatus::Completed
        );

        counts.record(UploadFileStatus::Failed);
        assert!(counts.is_partial());
        assert_eq!(
            UploadJobStatus::from_counts(&counts, false, 0),
            UploadJobStatus::CompletedWithIssues
        );
        assert!(UploadJobStatus::CompletedWithIssues.can_retry());
        assert_eq!(
            UploadJobStatus::from_counts(&counts, true, 0),
            UploadJobStatus::Cancelled
        );
        assert_eq!(
            UploadJobStatus::from_counts(&UploadCounts::default(), false, 1),
            UploadJobStatus::CompletedWithIssues
        );
    }

    #[test]
    fn pending_files_never_report_completion() {
        let counts = manifest().counts();
        assert_eq!(
            UploadJobStatus::from_counts(&counts, false, 0),
            UploadJobStatus::Running
        );
        assert!(!UploadJobStatus::Running.is_terminal());
    }

    #[test]
    fn manifest_lookup_and_cap_are_consistent() {
        let manifest = manifest();
        assert!(manifest.file("sub/b.txt").is_some());
        assert!(manifest.directory("empty").is_some());
        assert!(manifest.file("missing").is_none());
        assert!(!manifest.is_empty());
        assert!(UploadManifest::default().is_empty());
        assert!(MAX_UPLOAD_FILES >= manifest.files.len());
    }

    #[test]
    fn approval_joins_destination_without_escaping_the_root() {
        let approval = approval();
        assert_eq!(
            approval
                .destination_for("sub/b.txt")
                .unwrap()
                .as_rclone_arg(),
            "one:backup/docs/sub/b.txt"
        );
        assert_eq!(
            approval
                .destination_parent("sub/b.txt")
                .unwrap()
                .as_rclone_arg(),
            "one:backup/docs/sub"
        );
        assert_eq!(
            approval
                .destination_parent("a.txt")
                .unwrap()
                .as_rclone_arg(),
            "one:backup/docs"
        );
        assert!(approval.destination_for("../escape").is_err());
        let summary = approval.summary();
        assert_eq!(summary.files, 2);
        assert_eq!(summary.directories, 1);
        assert_eq!(summary.total_bytes, 7);
        assert_eq!(summary.skipped_entries, 1);
    }

    #[test]
    fn single_file_manifest_accepts_one_safe_component_only() {
        let manifest = single_file_manifest("report 2026.pdf", 42).unwrap();
        assert_eq!(manifest.files.len(), 1);
        assert_eq!(manifest.files[0].relative_path, "report 2026.pdf");
        assert_eq!(manifest.files[0].bytes, 42);
        assert_eq!(manifest.total_bytes, 42);
        assert!(manifest.directories.is_empty());
        assert_eq!(manifest.skipped_entries, 0);

        for name in ["", "a/b", ".", "..", "a\\b", "bad\nname", "./a"] {
            assert!(!is_safe_upload_name(name), "{name:?}");
            assert!(single_file_manifest(name, 1).is_none(), "{name:?}");
        }
        assert!(is_safe_upload_name("空 格.txt"));
        assert!(is_safe_upload_name("a+b@c"));
    }

    #[test]
    fn draft_totals_aggregate_files_directories_bytes_and_skips() {
        let folder = UploadDraft {
            display_name: "photos".to_owned(),
            is_dir: true,
            approval: approval(),
        };
        let mut single = approval();
        single.destination_root = CloudPath::parse("one:backup/docs").unwrap();
        single.manifest = single_file_manifest("note.txt", 11).unwrap();
        let file = UploadDraft {
            display_name: "note.txt".to_owned(),
            is_dir: false,
            approval: single,
        };
        let totals = UploadDraftTotals::from_drafts(&[folder, file]);
        assert_eq!(
            totals,
            UploadDraftTotals {
                items: 2,
                files: 3,
                directories: 1,
                total_bytes: 18,
                skipped_entries: 1,
            }
        );
        assert_eq!(
            UploadDraftTotals::from_drafts(&[]),
            UploadDraftTotals::default()
        );
    }

    #[test]
    fn retry_approval_keeps_only_retryable_files_and_original_roots() {
        let original = approval();
        let files = vec![
            UploadFileEntry {
                relative_path: "a.txt".to_owned(),
                bytes: 3,
            },
            UploadFileEntry {
                relative_path: "sub/b.txt".to_owned(),
                bytes: 4,
            },
        ];
        let narrowed = retry_approval(&original, files.clone(), false).unwrap();
        assert_eq!(narrowed.job_id, original.job_id);
        assert_eq!(narrowed.local_root, original.local_root);
        assert_eq!(narrowed.destination_root, original.destination_root);
        assert_eq!(narrowed.manifest.files, files);
        assert_eq!(narrowed.manifest.total_bytes, 7);
        assert!(narrowed.manifest.directories.is_empty());
        assert_eq!(narrowed.manifest.skipped_entries, 0);

        let with_dirs = retry_approval(&original, files.clone(), true).unwrap();
        assert_eq!(
            with_dirs.manifest.directories,
            original.manifest.directories
        );

        // A job cancelled before or during `mkdir` has `dirs_failed == 0` and
        // `dirs_created < dirs_total`; the caller still passes
        // `include_directories = true` so no planned empty folder is dropped.
        let cancelled_before_mkdir = retry_approval(&original, files.clone(), true).unwrap();
        assert_eq!(
            cancelled_before_mkdir.manifest.directories,
            original.manifest.directories
        );
        assert_eq!(
            cancelled_before_mkdir.manifest.directories[0].relative_path,
            "empty"
        );
        assert_eq!(cancelled_before_mkdir.manifest.directories.len(), 1);
        assert_eq!(cancelled_before_mkdir.manifest.files, files);
        assert_eq!(cancelled_before_mkdir.manifest.total_bytes, 7);

        assert!(retry_approval(&original, Vec::new(), true).is_none());
    }
}
