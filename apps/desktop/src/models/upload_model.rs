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

#[cfg(test)]
mod tests {
    use super::{
        MAX_UPLOAD_FILES, UploadApproval, UploadCounts, UploadDirectoryEntry, UploadFileEntry,
        UploadFileStatus, UploadJobStatus, UploadManifest, is_safe_relative_path,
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
}
