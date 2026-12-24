//! Pure durable upload/download history model.
//!
//! [`StoredActivityRecord`] is reconstructed from the local `uploads.jsonl` and
//! `downloads.jsonl` audits by the service audit modules, never from network or
//! provider output. The histories of the two services are kept separately from
//! `transfers.jsonl` rows and from in-memory session `ActivityItem`s: a durable
//! record has no live progress, no approval binding and no raw local path, so
//! it is rendered as a read-only ledger row labeled `历史记录`.
//!
//! Records hold only remote-relative paths and outcome/count metadata. Local
//! paths, byte sizes, speeds, durations, contents and credentials are never
//! recorded here. [`boot_wall_clock_ms`] gives the process boot instant used to
//! hide current-session records from the durable list, because their in-memory
//! session rows already cover them.

use crate::models::activity_model::ActivityKind;
use std::{
    fmt,
    time::{SystemTime, UNIX_EPOCH},
};

/// Wall-clock milliseconds since the Unix epoch at process start. Durable
/// records started at or after this instant belong to the current session and
/// are excluded from the displayed durable history.
pub(crate) fn boot_wall_clock_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

/// Final outcome of one durable upload or download record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum StoredActivityOutcome {
    Completed,
    Failed,
    Cancelled,
    Interrupted,
}

impl StoredActivityOutcome {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Completed => "已完成",
            Self::Failed => "未完成",
            Self::Cancelled => "已取消",
            Self::Interrupted => "已中断",
        }
    }

    pub(crate) fn is_completed(self) -> bool {
        matches!(self, Self::Completed)
    }

    /// Failed, cancelled and interrupted records all land in the
    /// `失败·中断` section and match the `失败·中断` filter.
    pub(crate) fn is_failed_or_interrupted(self) -> bool {
        !self.is_completed()
    }
}

/// One durable upload or download record reconstructed from its audit file.
///
/// `path` is the destination root (upload, remote-relative without the remote
/// name) or the source path (download, remote-relative). No local path, byte
/// size, speed, elapsed duration or file content is kept.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct StoredActivityRecord {
    pub(crate) kind: ActivityKind,
    pub(crate) id: u64,
    pub(crate) started_at_ms: u64,
    pub(crate) path: String,
    pub(crate) outcome: StoredActivityOutcome,
    /// Files and planned empty directories declared when an upload started.
    pub(crate) planned_files: usize,
    pub(crate) planned_directories: usize,
    /// Upload file counts; always zero for downloads (never recorded).
    pub(crate) uploaded: usize,
    pub(crate) skipped: usize,
    pub(crate) failed: usize,
    pub(crate) cancelled: usize,
}

impl StoredActivityRecord {
    /// Stable element-ID-safe label. Job/download ids repeat across sessions,
    /// so the recorded start instant is part of the identity.
    pub(crate) fn key_label(&self) -> String {
        format!(
            "{}-history-{}-{}",
            self.kind.key_prefix(),
            self.id,
            self.started_at_ms
        )
    }

    pub(crate) fn is_upload(&self) -> bool {
        self.kind == ActivityKind::Upload
    }

    pub(crate) fn started_at_unix_secs(&self) -> u64 {
        self.started_at_ms / 1_000
    }

    pub(crate) fn outcome_label(&self) -> &'static str {
        self.outcome.label()
    }

    /// Honest route text: an upload has only its recorded destination root,
    /// a download only its recorded remote source.
    pub(crate) fn route_label(&self) -> String {
        match self.kind {
            ActivityKind::Upload => format!("目标：{}", self.path),
            ActivityKind::Download => format!("来源：{}", self.path),
            ActivityKind::Transfer => self.path.clone(),
        }
    }

    /// Upload counts summary, present only for uploads. Downloads never stored
    /// counts.
    pub(crate) fn upload_counts_label(&self) -> Option<String> {
        if !self.is_upload() {
            return None;
        }
        let mut label = format!(
            "已上传 {} · 跳过 {} · 失败 {} · 取消 {} · 计划文件 {}",
            self.uploaded, self.skipped, self.failed, self.cancelled, self.planned_files
        );
        if self.planned_directories > 0 {
            label.push_str(&format!(" · 空文件夹 {}", self.planned_directories));
        }
        Some(label)
    }

    /// What this durable record does and does not contain, plus why no
    /// cancel/retry/receipt action is offered.
    pub(crate) fn history_note(&self) -> &'static str {
        match self.kind {
            ActivityKind::Upload => {
                "历史记录：仅保存目标相对路径与文件计数，不含本地路径、大小或耗时；不可重试或取消。"
            }
            ActivityKind::Download => {
                "历史记录：仅保存远端相对路径与结果，不含本地路径、大小或耗时；不可重试或取消。"
            }
            ActivityKind::Transfer => "历史记录：仅保存相对路径与结果；不可重试或取消。",
        }
    }

    /// Lowercased search text built only from stored fields, so keyword
    /// filtering needs no I/O and cannot flicker on volatile values.
    pub(crate) fn search_text(&self) -> String {
        let mut haystack = String::new();
        haystack.push_str(self.kind.label());
        haystack.push(' ');
        haystack.push_str(&self.path);
        haystack.push(' ');
        haystack.push_str(&self.route_label());
        haystack.push(' ');
        haystack.push_str(self.outcome_label());
        haystack.push(' ');
        haystack.push_str("历史记录");
        if let Some(counts) = self.upload_counts_label() {
            haystack.push(' ');
            haystack.push_str(&counts);
        }
        haystack.to_lowercase()
    }
}

impl fmt::Debug for StoredActivityRecord {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("StoredActivityRecord")
            .field("kind", &self.kind)
            .field("id", &self.id)
            .field("started_at_ms", &self.started_at_ms)
            .field("path_len", &self.path.chars().count())
            .field("outcome", &self.outcome)
            .field("planned_files", &self.planned_files)
            .field("planned_directories", &self.planned_directories)
            .field("uploaded", &self.uploaded)
            .field("skipped", &self.skipped)
            .field("failed", &self.failed)
            .field("cancelled", &self.cancelled)
            .finish()
    }
}

/// Combined durable upload/download history shown alongside the transfer
/// journal. Both audits are best-effort: a corrupt or newer-format audit is
/// reported as a load error instead of hiding the other source.
#[derive(Debug, Clone, Default)]
pub(crate) struct StoredActivityHistory {
    /// Oldest first. Records started at or after boot are filtered out.
    pub(crate) records: Vec<StoredActivityRecord>,
    pub(crate) load_error: Option<String>,
    pub(crate) skipped_lines: usize,
    pub(crate) unknown_events: usize,
}

impl StoredActivityHistory {
    /// Keeps only records started strictly before this process started, so a
    /// mid-session refresh never duplicates the in-memory session rows.
    pub(crate) fn retain_started_before(&mut self, boot_unix_ms: u64) {
        self.records
            .retain(|record| record.started_at_ms < boot_unix_ms);
    }

    pub(crate) fn interrupted_count(&self) -> usize {
        self.records
            .iter()
            .filter(|record| record.outcome == StoredActivityOutcome::Interrupted)
            .count()
    }

    pub(crate) fn sort_oldest_first(&mut self) {
        self.records.sort_by(|left, right| {
            left.started_at_ms
                .cmp(&right.started_at_ms)
                .then_with(|| left.kind.cmp(&right.kind))
                .then_with(|| left.id.cmp(&right.id))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{
        StoredActivityHistory, StoredActivityOutcome, StoredActivityRecord, boot_wall_clock_ms,
    };
    use crate::models::activity_model::ActivityKind;

    fn upload(id: u64, started_at_ms: u64) -> StoredActivityRecord {
        StoredActivityRecord {
            kind: ActivityKind::Upload,
            id,
            started_at_ms,
            path: "backup/docs".to_owned(),
            outcome: StoredActivityOutcome::Completed,
            planned_files: 2,
            planned_directories: 1,
            uploaded: 2,
            skipped: 0,
            failed: 0,
            cancelled: 0,
        }
    }

    fn download(id: u64, started_at_ms: u64) -> StoredActivityRecord {
        StoredActivityRecord {
            kind: ActivityKind::Download,
            id,
            started_at_ms,
            path: "docs/report.pdf".to_owned(),
            outcome: StoredActivityOutcome::Interrupted,
            planned_files: 0,
            planned_directories: 0,
            uploaded: 0,
            skipped: 0,
            failed: 0,
            cancelled: 0,
        }
    }

    #[test]
    fn boot_filter_keeps_only_records_started_before_the_process() {
        let boot = 1_700_000_000_000;
        let mut history = StoredActivityHistory {
            records: vec![
                download(2, boot - 1),
                upload(1, boot),
                upload(2, boot + 500),
            ],
            ..StoredActivityHistory::default()
        };
        history.retain_started_before(boot);
        assert_eq!(history.records.len(), 1);
        assert_eq!(history.records[0].kind, ActivityKind::Download);
        assert_eq!(history.records[0].id, 2);
        assert_eq!(history.interrupted_count(), 1);
    }

    #[test]
    fn a_record_boot_filter_then_sort_is_deterministic() {
        let mut history = StoredActivityHistory {
            records: vec![upload(2, 300), download(1, 100), upload(1, 100)],
            ..StoredActivityHistory::default()
        };
        history.sort_oldest_first();
        let keys: Vec<String> = history.records.iter().map(|r| r.key_label()).collect();
        assert_eq!(
            keys,
            vec![
                "upload-history-1-100",
                "download-history-1-100",
                "upload-history-2-300",
            ]
        );
    }

    #[test]
    fn route_counts_search_and_debug_stay_bounded_and_redacted() {
        let mut record = upload(7, 1_000);
        record.outcome = StoredActivityOutcome::Interrupted;
        record.uploaded = 1;
        record.skipped = 2;
        record.failed = 1;
        record.cancelled = 1;
        assert_eq!(record.key_label(), "upload-history-7-1000");
        assert_eq!(record.route_label(), "目标：backup/docs");
        assert_eq!(
            record.upload_counts_label().as_deref(),
            Some("已上传 1 · 跳过 2 · 失败 1 · 取消 1 · 计划文件 2 · 空文件夹 1")
        );
        assert!(record.search_text().contains("上传"));
        assert!(record.search_text().contains("backup/docs"));
        assert!(record.search_text().contains("已中断"));
        assert!(record.search_text().contains("历史记录"));

        let download = download(9, 2_000);
        assert_eq!(download.route_label(), "来源：docs/report.pdf");
        assert_eq!(download.upload_counts_label(), None);
        assert!(download.history_note().contains("不含本地路径"));
        assert_eq!(download.outcome_label(), "已中断");

        let debug = format!("{:?}", upload(1, 1_000));
        assert!(debug.contains("StoredActivityRecord"));
        assert!(debug.contains("path_len"), "{debug}");
        assert!(!debug.contains("backup/docs"), "{debug}");
        assert!(!debug.contains("report.pdf"), "{debug}");
    }

    #[test]
    fn outcome_labels_match_the_default_sections() {
        assert_eq!(StoredActivityOutcome::Completed.label(), "已完成");
        assert_eq!(StoredActivityOutcome::Failed.label(), "未完成");
        assert_eq!(StoredActivityOutcome::Cancelled.label(), "已取消");
        assert_eq!(StoredActivityOutcome::Interrupted.label(), "已中断");
        assert!(StoredActivityOutcome::Completed.is_completed());
        assert!(!StoredActivityOutcome::Completed.is_failed_or_interrupted());
        for outcome in [
            StoredActivityOutcome::Failed,
            StoredActivityOutcome::Cancelled,
            StoredActivityOutcome::Interrupted,
        ] {
            assert!(outcome.is_failed_or_interrupted());
        }
    }

    #[test]
    fn boot_wall_clock_is_a_real_epoch_reading() {
        assert!(boot_wall_clock_ms() > 1_700_000_000_000);
    }
}
