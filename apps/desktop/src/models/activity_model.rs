//! Pure unified activity model over transfer, upload and download snapshots.
//!
//! Every field is derived from a service snapshot without I/O: display labels,
//! honest percent (an active item is capped at 99; 100 is only emitted for a
//! verified terminal completion), measured bytes/speed/ETA where present, and
//! the flags a view uses to decide whether to show a spinner or actions.
//!
//! Missing snapshot data stays `None`; a plan total or an elapsed duration is
//! never turned into a fabricated rate, ETA or percentage. Ordering uses each
//! snapshot's real start instant, so terminal rows never drift with poll time.

use crate::models::upload_model::UploadJobStatus;
use crate::services::download_service::{DownloadSnapshot, DownloadState};
use crate::services::transfer_service::{TaskProgress, TaskSnapshot, TaskState};
use crate::services::upload_service::UploadJobSnapshot;
use std::{fmt, time::Instant};

const ACTIVE_PERCENT_CAP: f32 = 99.0;
const COMPLETE_PERCENT: f32 = 100.0;

/// Where one unified activity row came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum ActivityKind {
    Transfer,
    Upload,
    Download,
}

impl ActivityKind {
    pub(crate) fn key_prefix(self) -> &'static str {
        match self {
            Self::Transfer => "transfer",
            Self::Upload => "upload",
            Self::Download => "download",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Transfer => "云间传输",
            Self::Upload => "上传",
            Self::Download => "下载",
        }
    }
}

/// Stable identity of one activity row across snapshot updates.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct ActivityKey {
    pub(crate) kind: ActivityKind,
    pub(crate) id: u64,
}

impl ActivityKey {
    pub(crate) fn new(kind: ActivityKind, id: u64) -> Self {
        Self { kind, id }
    }

    /// Element-ID-safe stable label, e.g. `transfer-7`.
    pub(crate) fn label(&self) -> String {
        format!("{}-{}", self.kind.key_prefix(), self.id)
    }
}

impl fmt::Display for ActivityKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}-{}", self.kind.key_prefix(), self.id)
    }
}

/// Unified lifecycle state. `UploadJobStatus::CompletedWithIssues` maps to
/// `Failed` because partial work is never reported as completed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ActivityState {
    Queued,
    Running,
    Completed,
    Failed,
    Cancelled,
}

impl ActivityState {
    pub(crate) fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }

    pub(crate) fn is_active(self) -> bool {
        matches!(self, Self::Queued | Self::Running)
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Queued => "排队中",
            Self::Running => "进行中",
            Self::Completed => "已完成",
            Self::Failed => "未完成",
            Self::Cancelled => "已取消",
        }
    }
}

/// One row of the unified activity surface.
#[derive(Clone, PartialEq)]
pub(crate) struct ActivityItem {
    /// Stable identity for element IDs and diffing across polls.
    pub(crate) key: ActivityKey,
    pub(crate) kind: ActivityKind,
    pub(crate) state: ActivityState,
    /// Display source: remote path for a transfer, local folder for an upload,
    /// and the remote file name for a download (its snapshot keeps no account).
    pub(crate) source: String,
    pub(crate) destination: String,
    /// Stable display title: source item name, local folder name, or download
    /// file name.
    pub(crate) title: String,
    /// `None` when no real fraction is measurable. Active values are capped at
    /// 99.0; 100.0 appears only for a verified terminal completion.
    pub(crate) percent: Option<f32>,
    pub(crate) bytes_done: Option<u64>,
    pub(crate) bytes_total: Option<u64>,
    /// Measured rate in bytes per second. `Some(0)` is a measured stall for
    /// uploads/downloads; `None` means unmeasured or terminal.
    pub(crate) speed_bps: Option<u64>,
    /// Only where the provider actually measured one; never estimated here.
    pub(crate) eta_secs: Option<u64>,
    /// Transfer bandwidth-limit label (`不限速` / `已限速 …`), absent for
    /// uploads and downloads.
    pub(crate) bandwidth_label: Option<String>,
    pub(crate) elapsed_secs: u64,
    pub(crate) cancelling: bool,
    /// True only while the item is actively transferring (`Running`).
    pub(crate) running: bool,
    pub(crate) can_cancel: bool,
    pub(crate) can_retry: bool,
    /// Ordering instant on the caller's clock: the task's real start instant
    /// for transfers, the real start for uploads/downloads.
    pub(crate) started_at: Instant,
}

impl fmt::Debug for ActivityItem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ActivityItem")
            .field("key", &self.key)
            .field("kind", &self.kind)
            .field("state", &self.state)
            .field("source_len", &self.source.chars().count())
            .field("destination_len", &self.destination.chars().count())
            .field("title_len", &self.title.chars().count())
            .field("percent", &self.percent)
            .field("bytes_done", &self.bytes_done)
            .field("bytes_total", &self.bytes_total)
            .field("speed_bps", &self.speed_bps)
            .field("eta_secs", &self.eta_secs)
            .field("bandwidth_label", &self.bandwidth_label)
            .field("elapsed_secs", &self.elapsed_secs)
            .field("cancelling", &self.cancelling)
            .field("running", &self.running)
            .field("can_cancel", &self.can_cancel)
            .field("can_retry", &self.can_retry)
            .finish()
    }
}

impl ActivityItem {
    pub(crate) fn is_active(&self) -> bool {
        self.state.is_active()
    }

    /// Converts one transfer service snapshot using its real start instant.
    pub(crate) fn from_task(snapshot: &TaskSnapshot) -> Self {
        let state = task_state(snapshot.state);
        let progress = snapshot.progress;
        let bytes_total = snapshot.bytes_total.or_else(|| {
            progress.and_then(|progress| (progress.bytes_total > 0).then_some(progress.bytes_total))
        });
        let bytes_done = snapshot
            .bytes_copied
            .or_else(|| progress.map(|progress| progress.bytes_done));
        let speed_bps = if state == ActivityState::Running {
            progress.and_then(|progress| (progress.speed_bps > 0).then_some(progress.speed_bps))
        } else {
            None
        };
        let eta_secs = if state == ActivityState::Running {
            progress.and_then(|progress| progress.eta_secs)
        } else {
            None
        };
        let percent = task_percent(snapshot, state, bytes_done, bytes_total, progress);
        let source = snapshot.source.to_string();
        let destination = snapshot.destination.to_string();
        let title =
            display_title(snapshot.source.relative_path()).unwrap_or_else(|| source.clone());
        let cancelling = snapshot.cancelling;
        Self {
            key: ActivityKey::new(ActivityKind::Transfer, snapshot.id),
            kind: ActivityKind::Transfer,
            state,
            source,
            destination,
            title,
            percent,
            bytes_done,
            bytes_total,
            speed_bps,
            eta_secs,
            bandwidth_label: Some(snapshot.bandwidth_label()),
            elapsed_secs: snapshot.elapsed_secs,
            cancelling,
            running: state == ActivityState::Running,
            can_cancel: state.is_active() && !cancelling,
            can_retry: snapshot.retry_affordance(),
            started_at: snapshot.started,
        }
    }

    pub(crate) fn from_upload(snapshot: &UploadJobSnapshot) -> Self {
        let state = upload_state(snapshot.status);
        let cancelling = snapshot.cancelling;
        let speed_bps = if state == ActivityState::Running {
            snapshot.speed_bps
        } else {
            None
        };
        let percent = upload_percent(snapshot, state);
        let source = snapshot.local_root.to_string_lossy().into_owned();
        let title = snapshot
            .local_root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| source.clone());
        Self {
            key: ActivityKey::new(ActivityKind::Upload, snapshot.id),
            kind: ActivityKind::Upload,
            state,
            source,
            destination: snapshot.destination_root.to_string(),
            title,
            percent,
            bytes_done: Some(snapshot.bytes_uploaded),
            bytes_total: Some(snapshot.bytes_total),
            speed_bps,
            eta_secs: None,
            bandwidth_label: None,
            elapsed_secs: snapshot.elapsed_secs,
            cancelling,
            running: state == ActivityState::Running,
            can_cancel: state.is_active() && !cancelling,
            can_retry: snapshot.can_retry(),
            started_at: snapshot.started,
        }
    }

    pub(crate) fn from_download(snapshot: &DownloadSnapshot) -> Self {
        let state = download_state(snapshot.state);
        let cancelling = snapshot.cancelling;
        let speed_bps = if state == ActivityState::Running {
            snapshot.speed_bps
        } else {
            None
        };
        let percent = download_percent(snapshot, state);
        Self {
            key: ActivityKey::new(ActivityKind::Download, snapshot.id),
            kind: ActivityKind::Download,
            state,
            // A download snapshot carries only the remote file name, not its
            // account/path; never invent a remote.
            source: snapshot.name.clone(),
            destination: snapshot.path.to_string_lossy().into_owned(),
            title: snapshot.name.clone(),
            percent,
            bytes_done: snapshot.copied_bytes,
            bytes_total: snapshot.bytes,
            speed_bps,
            eta_secs: None,
            bandwidth_label: None,
            elapsed_secs: snapshot.elapsed_secs,
            cancelling,
            running: state == ActivityState::Running,
            can_cancel: state.is_active() && !cancelling,
            can_retry: false,
            started_at: snapshot.started,
        }
    }
}

fn task_state(state: TaskState) -> ActivityState {
    match state {
        TaskState::Queued => ActivityState::Queued,
        TaskState::Running => ActivityState::Running,
        TaskState::Completed => ActivityState::Completed,
        TaskState::Failed => ActivityState::Failed,
        TaskState::Cancelled => ActivityState::Cancelled,
    }
}

fn upload_state(status: UploadJobStatus) -> ActivityState {
    match status {
        UploadJobStatus::Queued => ActivityState::Queued,
        UploadJobStatus::Running => ActivityState::Running,
        UploadJobStatus::Completed => ActivityState::Completed,
        // A partial run is never reported as completed.
        UploadJobStatus::CompletedWithIssues | UploadJobStatus::Failed => ActivityState::Failed,
        UploadJobStatus::Cancelled => ActivityState::Cancelled,
    }
}

fn download_state(state: DownloadState) -> ActivityState {
    match state {
        DownloadState::Copying => ActivityState::Running,
        DownloadState::Finished { .. } => ActivityState::Completed,
        DownloadState::Failed(_) => ActivityState::Failed,
        DownloadState::Cancelled => ActivityState::Cancelled,
    }
}

fn display_title(relative_path: &str) -> Option<String> {
    relative_path
        .rsplit('/')
        .find(|segment| !segment.is_empty())
        .map(str::to_owned)
}

fn task_percent(
    snapshot: &TaskSnapshot,
    state: ActivityState,
    bytes_done: Option<u64>,
    bytes_total: Option<u64>,
    progress: Option<TaskProgress>,
) -> Option<f32> {
    if state == ActivityState::Completed {
        let clean = snapshot.failed == 0
            && snapshot.pending == 0
            && snapshot
                .receipt()
                .is_none_or(|receipt| receipt.is_complete());
        if clean {
            return Some(COMPLETE_PERCENT);
        }
    }
    if state == ActivityState::Running
        && let Some(fraction) = progress.and_then(|progress| progress.progress_fraction)
        && fraction.is_finite()
    {
        return Some((fraction.clamp(0.0, 0.99) * 100.0) as f32);
    }
    if state == ActivityState::Queued {
        let has_total = bytes_total.is_some_and(|total| total > 0) || snapshot.total() > 0;
        return has_total.then_some(0.0);
    }
    let ratio = if let (Some(done), Some(total)) = (bytes_done, bytes_total)
        && total > 0
    {
        Some(done as f64 / total as f64 * 100.0)
    } else {
        let total = snapshot.total();
        (total > 0).then(|| snapshot.done() as f64 / total as f64 * 100.0)
    };
    ratio.map(|percent| percent.clamp(0.0, f64::from(ACTIVE_PERCENT_CAP)) as f32)
}

fn upload_percent(snapshot: &UploadJobSnapshot, state: ActivityState) -> Option<f32> {
    if state == ActivityState::Completed {
        return Some(COMPLETE_PERCENT);
    }
    if snapshot.bytes_total == 0 {
        return None;
    }
    let ratio = snapshot.bytes_uploaded.min(snapshot.bytes_total) as f64
        / snapshot.bytes_total as f64
        * 100.0;
    Some(ratio.clamp(0.0, f64::from(ACTIVE_PERCENT_CAP)) as f32)
}

fn download_percent(snapshot: &DownloadSnapshot, state: ActivityState) -> Option<f32> {
    if state == ActivityState::Completed {
        return Some(COMPLETE_PERCENT);
    }
    let total = snapshot.bytes?;
    if total == 0 {
        return None;
    }
    let copied = snapshot.copied_bytes?;
    let ratio = copied.min(total) as f64 / total as f64 * 100.0;
    Some(ratio.clamp(0.0, f64::from(ACTIVE_PERCENT_CAP)) as f32)
}

/// Sorts unified rows newest-first by their ordering instant, then by stable
/// key so equal instants never depend on input order.
pub(crate) fn sort_newest_first(items: &mut [ActivityItem]) {
    items.sort_by(|left, right| {
        right
            .started_at
            .cmp(&left.started_at)
            .then_with(|| left.key.cmp(&right.key))
    });
}

/// Converts every snapshot kind into one newest-first list using each
/// snapshot's real start instant.
pub(crate) fn unified_activity(
    tasks: &[TaskSnapshot],
    uploads: &[UploadJobSnapshot],
    downloads: &[DownloadSnapshot],
) -> Vec<ActivityItem> {
    let mut items = Vec::with_capacity(tasks.len() + uploads.len() + downloads.len());
    items.extend(tasks.iter().map(ActivityItem::from_task));
    items.extend(uploads.iter().map(ActivityItem::from_upload));
    items.extend(downloads.iter().map(ActivityItem::from_download));
    sort_newest_first(&mut items);
    items
}

/// True when any visible item is actively transferring (for the spinner).
#[allow(dead_code)]
pub(crate) fn any_running(items: &[ActivityItem]) -> bool {
    items.iter().any(|item| item.running)
}

/// True when any visible item is active — running or queued. This is the
/// unified trigger condition: the status-bar spinner shows for every active
/// upload, download or transfer.
pub(crate) fn any_active(items: &[ActivityItem]) -> bool {
    items.iter().any(ActivityItem::is_active)
}

#[cfg(test)]
mod tests {
    use super::{
        ActivityItem, ActivityKey, ActivityKind, ActivityState, any_active, any_running,
        sort_newest_first, unified_activity,
    };
    use crate::infra::settings::TransferBandwidthLimit;
    use crate::models::download_model::DownloadFailure;
    use crate::models::upload_model::{UploadCounts, UploadFileStatus, UploadJobStatus};
    use crate::services::download_service::{DownloadSnapshot, DownloadState};
    use crate::services::transfer_service::{
        TaskProgress, TaskSnapshot, TaskState, TransferCapabilities,
    };
    use crate::services::upload_service::{UploadFileSnapshot, UploadJobSnapshot};
    use olyvo_domain::{CloudPath, CopyPreviewItem, VerificationLevel};
    use std::{
        path::PathBuf,
        time::{Duration, Instant},
    };

    fn task(id: u64, state: TaskState) -> TaskSnapshot {
        TaskSnapshot {
            id,
            run_id: format!("run-{id}"),
            source: CloudPath::parse("drive:docs/report.pdf").unwrap(),
            destination: CloudPath::parse("backup:docs/report.pdf").unwrap(),
            state,
            queue_position: None,
            phase: None,
            files_total: 0,
            dirs_total: 0,
            copied: 0,
            skipped: 0,
            failed: 0,
            pending: 0,
            bytes_total: None,
            bytes_copied: None,
            progress: None,
            current_item: None,
            cancelling: false,
            elapsed_secs: 0,
            started: Instant::now(),
            issues: Vec::new(),
            journal_error: None,
            checkpoint_failures: 0,
            verification: VerificationLevel::None,
            capabilities: TransferCapabilities::default(),
            bandwidth_limit: TransferBandwidthLimit::Unlimited,
            roots: Vec::new(),
            receipt: None,
            cancel_reap_ms: None,
        }
    }

    fn upload(id: u64, status: UploadJobStatus) -> UploadJobSnapshot {
        UploadJobSnapshot {
            id,
            local_root: PathBuf::from("/tmp/local/docs"),
            destination_root: CloudPath::parse("one:backup/docs").unwrap(),
            status,
            counts: UploadCounts::default(),
            bytes_total: 400,
            bytes_uploaded: 0,
            speed_bps: None,
            dirs_total: 0,
            dirs_created: 0,
            dirs_failed: 0,
            current: None,
            cancelling: false,
            audit_error: None,
            files: Vec::new(),
            started: Instant::now(),
            finished_at: None,
            elapsed_secs: 0,
        }
    }

    fn download(id: u64, state: DownloadState) -> DownloadSnapshot {
        DownloadSnapshot {
            id,
            name: "report.pdf".to_owned(),
            state,
            run_dir: PathBuf::from("/tmp/olyvo-download"),
            path: PathBuf::from("/tmp/olyvo-download/report.pdf"),
            bytes: Some(400),
            copied_bytes: None,
            speed_bps: None,
            cancelling: false,
            elapsed_secs: 0,
            started: Instant::now(),
            audit_error: None,
        }
    }

    #[test]
    fn running_transfer_carries_measured_progress_and_caps_at_ninety_nine() {
        let mut snapshot = task(7, TaskState::Running);
        snapshot.files_total = 2;
        snapshot.copied = 1;
        snapshot.pending = 1;
        snapshot.bytes_total = Some(200);
        snapshot.bytes_copied = Some(100);
        snapshot.elapsed_secs = 12;
        snapshot.progress = Some(TaskProgress {
            bytes_done: 150,
            bytes_total: 200,
            speed_bps: 50,
            eta_secs: Some(4),
            progress_fraction: Some(0.75),
        });
        let item = ActivityItem::from_task(&snapshot);
        assert_eq!(item.key, ActivityKey::new(ActivityKind::Transfer, 7));
        assert_eq!(item.key.label(), "transfer-7");
        assert_eq!(item.kind, ActivityKind::Transfer);
        assert_eq!(item.state, ActivityState::Running);
        assert_eq!(item.source, "drive:docs/report.pdf");
        assert_eq!(item.destination, "backup:docs/report.pdf");
        assert_eq!(item.title, "report.pdf");
        assert_eq!(item.percent, Some(75.0));
        assert_eq!(item.bytes_done, Some(100));
        assert_eq!(item.bytes_total, Some(200));
        assert_eq!(item.speed_bps, Some(50));
        assert_eq!(item.eta_secs, Some(4));
        assert_eq!(item.elapsed_secs, 12);
        assert!(!item.cancelling);
        assert!(item.running);
        assert!(item.can_cancel);
        assert!(!item.can_retry);
        assert_eq!(item.started_at, snapshot.started);

        // A full ratio mid-flight is still capped at 99, and an unmeasured
        // speed/ETA stays absent instead of being invented.
        snapshot.progress = None;
        snapshot.bytes_copied = Some(200);
        let capped = ActivityItem::from_task(&snapshot);
        assert_eq!(capped.percent, Some(99.0));
        assert_eq!(capped.speed_bps, None);
        assert_eq!(capped.eta_secs, None);

        // Cancellation is a request, not a terminal claim: still running.
        snapshot.cancelling = true;
        let cancelling = ActivityItem::from_task(&snapshot);
        assert!(cancelling.running);
        assert!(cancelling.cancelling);
        assert!(!cancelling.can_cancel);
        assert_eq!(cancelling.state, ActivityState::Running);
    }

    #[test]
    fn transfer_terminal_states_only_report_full_percent_when_cleanly_completed() {
        let mut completed = task(1, TaskState::Completed);
        completed.files_total = 2;
        completed.copied = 2;
        let item = ActivityItem::from_task(&completed);
        assert_eq!(item.state, ActivityState::Completed);
        assert_eq!(item.percent, Some(100.0));
        assert!(!item.running);
        assert!(!item.can_cancel);
        assert!(!item.can_retry);

        // Failed work never rounds up to 100 even with every item resolved.
        let mut failed = task(2, TaskState::Failed);
        failed.files_total = 2;
        failed.copied = 2;
        let item = ActivityItem::from_task(&failed);
        assert_eq!(item.state, ActivityState::Failed);
        assert_eq!(item.percent, Some(99.0));
        assert!(!item.running);
        assert!(!item.can_cancel);
        assert!(!item.can_retry, "no roots means nothing to retry");

        failed.roots = vec![CopyPreviewItem {
            name: "docs".to_owned(),
            is_dir: true,
            bytes: None,
        }];
        let retryable = ActivityItem::from_task(&failed);
        assert!(retryable.can_retry);
        assert_eq!(retryable.percent, Some(99.0));

        let mut cancelled = task(3, TaskState::Cancelled);
        cancelled.files_total = 2;
        cancelled.copied = 1;
        cancelled.pending = 1;
        cancelled.bytes_total = Some(200);
        cancelled.bytes_copied = Some(100);
        let item = ActivityItem::from_task(&cancelled);
        assert_eq!(item.state, ActivityState::Cancelled);
        assert_eq!(item.percent, Some(50.0));
        assert!(!item.running);
        assert!(!item.can_cancel);
    }

    #[test]
    fn queued_and_missing_transfer_data_stay_honest() {
        let mut queued = task(4, TaskState::Queued);
        queued.bytes_total = Some(200);
        let item = ActivityItem::from_task(&queued);
        assert_eq!(item.state, ActivityState::Queued);
        assert_eq!(item.percent, Some(0.0));
        assert!(!item.running);
        assert!(item.can_cancel);
        assert_eq!(item.speed_bps, None);
        assert_eq!(item.eta_secs, None);

        // No total, no bytes and no progress: every optional value is absent.
        let empty = ActivityItem::from_task(&task(5, TaskState::Running));
        assert_eq!(empty.percent, None);
        assert_eq!(empty.bytes_done, None);
        assert_eq!(empty.bytes_total, None);
        assert_eq!(empty.speed_bps, None);
        assert_eq!(empty.eta_secs, None);
    }

    #[test]
    fn upload_items_preserve_measured_stall_and_never_claim_partial_completion() {
        let mut running = upload(3, UploadJobStatus::Running);
        running.bytes_uploaded = 200;
        running.speed_bps = Some(0);
        running.elapsed_secs = 7;
        let item = ActivityItem::from_upload(&running);
        assert_eq!(item.key.label(), "upload-3");
        assert_eq!(item.kind, ActivityKind::Upload);
        assert_eq!(item.state, ActivityState::Running);
        assert_eq!(item.source, "/tmp/local/docs");
        assert_eq!(item.destination, "one:backup/docs");
        assert_eq!(item.title, "docs");
        assert_eq!(item.percent, Some(50.0));
        assert_eq!(item.bytes_done, Some(200));
        assert_eq!(item.bytes_total, Some(400));
        assert_eq!(item.speed_bps, Some(0));
        assert_eq!(item.eta_secs, None);
        assert_eq!(item.elapsed_secs, 7);
        assert!(item.running);
        assert!(item.can_cancel);
        assert!(!item.can_retry);

        let mut cancelling = running.clone();
        cancelling.cancelling = true;
        let item = ActivityItem::from_upload(&cancelling);
        assert!(item.running);
        assert!(item.cancelling);
        assert!(!item.can_cancel);

        let queued = ActivityItem::from_upload(&upload(4, UploadJobStatus::Queued));
        assert_eq!(queued.state, ActivityState::Queued);
        assert_eq!(queued.percent, Some(0.0));
        assert!(!queued.running);
        assert!(queued.can_cancel);

        let mut completed = upload(5, UploadJobStatus::Completed);
        completed.bytes_uploaded = 400;
        completed.speed_bps = Some(999);
        let item = ActivityItem::from_upload(&completed);
        assert_eq!(item.state, ActivityState::Completed);
        assert_eq!(item.percent, Some(100.0));
        assert_eq!(
            item.speed_bps, None,
            "terminal snapshots drop the live rate"
        );
        assert!(!item.running);
        assert!(!item.can_cancel);
        assert!(!item.can_retry);

        let mut partial = upload(6, UploadJobStatus::CompletedWithIssues);
        partial.bytes_uploaded = 400;
        partial.files = vec![UploadFileSnapshot {
            relative_path: "a.txt".to_owned(),
            bytes: 400,
            status: UploadFileStatus::Failed,
            verified: false,
        }];
        let item = ActivityItem::from_upload(&partial);
        assert_eq!(item.state, ActivityState::Failed);
        assert_eq!(item.percent, Some(99.0));
        assert!(!item.running);
        assert!(item.can_retry);

        let mut cancelled = upload(7, UploadJobStatus::Cancelled);
        cancelled.bytes_uploaded = 100;
        cancelled.speed_bps = Some(42);
        let item = ActivityItem::from_upload(&cancelled);
        assert_eq!(item.state, ActivityState::Cancelled);
        assert_eq!(item.percent, Some(25.0));
        assert_eq!(item.speed_bps, None);
        assert!(!item.can_cancel);
        assert!(!item.can_retry);
    }

    #[test]
    fn download_items_cap_active_percent_and_complete_only_on_finished() {
        let mut copying = download(5, DownloadState::Copying);
        copying.copied_bytes = Some(200);
        copying.speed_bps = Some(50);
        copying.elapsed_secs = 3;
        let item = ActivityItem::from_download(&copying);
        assert_eq!(item.key.label(), "download-5");
        assert_eq!(item.kind, ActivityKind::Download);
        assert_eq!(item.state, ActivityState::Running);
        assert_eq!(item.source, "report.pdf");
        assert_eq!(item.destination, "/tmp/olyvo-download/report.pdf");
        assert_eq!(item.title, "report.pdf");
        assert_eq!(item.percent, Some(50.0));
        assert_eq!(item.bytes_done, Some(200));
        assert_eq!(item.bytes_total, Some(400));
        assert_eq!(item.speed_bps, Some(50));
        assert_eq!(item.eta_secs, None);
        assert!(item.running);
        assert!(item.can_cancel);
        assert!(!item.can_retry);

        // Even observed bytes equal to the plan total stay capped while active.
        copying.copied_bytes = Some(400);
        let capped = ActivityItem::from_download(&copying);
        assert_eq!(capped.percent, Some(99.0));

        // A zero/allocation-free total never divides or invents 100 mid-flight.
        let mut unknown = download(6, DownloadState::Copying);
        unknown.bytes = Some(0);
        let item = ActivityItem::from_download(&unknown);
        assert_eq!(item.percent, None);
        assert_eq!(item.bytes_done, None);

        copying.cancelling = true;
        assert!(!ActivityItem::from_download(&copying).can_cancel);

        let mut finished = download(7, DownloadState::Finished { bytes: Some(400) });
        finished.copied_bytes = Some(400);
        finished.speed_bps = Some(999);
        let item = ActivityItem::from_download(&finished);
        assert_eq!(item.state, ActivityState::Completed);
        assert_eq!(item.percent, Some(100.0));
        assert_eq!(item.speed_bps, None);
        assert!(!item.running);
        assert!(!item.can_cancel);
        assert!(!item.can_retry);

        let mut failed = download(8, DownloadState::Failed(DownloadFailure::CopyFailed));
        failed.copied_bytes = Some(400);
        let item = ActivityItem::from_download(&failed);
        assert_eq!(item.state, ActivityState::Failed);
        assert_eq!(item.percent, Some(99.0));
        assert!(!item.can_retry);

        let mut cancelled = download(9, DownloadState::Cancelled);
        cancelled.copied_bytes = Some(100);
        let item = ActivityItem::from_download(&cancelled);
        assert_eq!(item.state, ActivityState::Cancelled);
        assert_eq!(item.percent, Some(25.0));
        assert!(!item.can_cancel);
        assert!(!item.can_retry);
    }

    #[test]
    fn unified_activity_orders_newest_first_across_kinds_with_stable_ties() {
        let base = Instant::now();
        let now = base + Duration::from_secs(100);

        let mut oldest = task(1, TaskState::Running);
        oldest.started = now - Duration::from_secs(30);
        oldest.elapsed_secs = 30;
        let mut newer_task = task(2, TaskState::Running);
        newer_task.started = now - Duration::from_secs(5);
        newer_task.elapsed_secs = 5;

        let mut an_upload = upload(1, UploadJobStatus::Running);
        an_upload.started = now - Duration::from_secs(10);

        let mut a_download = download(1, DownloadState::Copying);
        a_download.started = now - Duration::from_secs(1);

        let items = unified_activity(&[oldest, newer_task], &[an_upload], &[a_download]);
        let keys: Vec<String> = items.iter().map(|item| item.key.label()).collect();
        assert_eq!(
            keys,
            vec!["download-1", "transfer-2", "upload-1", "transfer-1"]
        );
        assert!(any_running(&items));

        // Equal ordering instants fall back to the stable key order.
        let mut tied_task = task(3, TaskState::Running);
        tied_task.started = now - Duration::from_secs(2);
        let mut tied_download = download(9, DownloadState::Copying);
        tied_download.started = now - Duration::from_secs(2);
        let mut items = unified_activity(&[tied_task], &[], &[tied_download]);
        assert_eq!(
            items
                .iter()
                .map(|item| item.key.label())
                .collect::<Vec<_>>(),
            vec!["transfer-3", "download-9"]
        );
        // Sorting the reversed input yields the same deterministic order.
        items.reverse();
        sort_newest_first(&mut items);
        assert_eq!(
            items
                .iter()
                .map(|item| item.key.label())
                .collect::<Vec<_>>(),
            vec!["transfer-3", "download-9"]
        );

        // Terminal-only lists do not request a spinner.
        let mut idle = unified_activity(
            &[task(4, TaskState::Completed)],
            &[upload(2, UploadJobStatus::Completed)],
            &[],
        );
        assert!(!any_running(&idle));
        idle.clear();
        assert!(!any_running(&idle));
    }

    #[test]
    fn any_active_counts_queued_and_running_across_all_kinds() {
        let queued_upload = unified_activity(&[], &[upload(30, UploadJobStatus::Queued)], &[]);
        assert!(any_active(&queued_upload));
        assert!(
            !any_running(&queued_upload),
            "a queued upload is active for the spinner but not running"
        );

        let mixed = unified_activity(
            &[],
            &[upload(31, UploadJobStatus::Queued)],
            &[download(32, DownloadState::Copying)],
        );
        assert!(any_active(&mixed));
        assert!(any_running(&mixed));

        let terminal = unified_activity(&[], &[upload(33, UploadJobStatus::Completed)], &[]);
        assert!(!any_active(&terminal));
    }

    #[test]
    fn terminal_transfer_started_at_and_order_do_not_drift_as_now_advances() {
        let first_poll = Instant::now();
        let later_poll = first_poll + Duration::from_secs(3_600);

        // A terminal transfer started 60s before the first poll; its run lasted
        // 5s, so `elapsed_secs` is frozen at 5, not an age.
        let mut terminal = task(21, TaskState::Failed);
        terminal.started = first_poll - Duration::from_secs(60);
        terminal.elapsed_secs = 5;
        terminal.files_total = 1;
        terminal.copied = 1;
        // Active rows started closer to the first poll than the terminal row.
        let mut upload_active = upload(22, UploadJobStatus::Running);
        upload_active.started = first_poll - Duration::from_secs(30);
        upload_active.bytes_uploaded = 200;
        let mut download_active = download(23, DownloadState::Copying);
        download_active.started = first_poll - Duration::from_secs(1);
        download_active.copied_bytes = Some(200);

        let first = unified_activity(
            &[terminal.clone()],
            &[upload_active.clone()],
            &[download_active.clone()],
        );
        let first_keys: Vec<String> = first.iter().map(|item| item.key.label()).collect();
        assert_eq!(first_keys, vec!["download-23", "upload-22", "transfer-21"]);
        let first_terminal = first
            .iter()
            .find(|item| item.key.kind == ActivityKind::Transfer)
            .unwrap();
        assert_eq!(first_terminal.started_at, terminal.started);

        // A later poll: now moved one hour, active rows' elapsed grew with it,
        // and the terminal row keeps its frozen duration. Nothing may reorder
        // and the terminal row's started_at must not move.
        let mut upload_later = upload_active.clone();
        upload_later.elapsed_secs = later_poll
            .saturating_duration_since(upload_later.started)
            .as_secs();
        let mut download_later = download_active.clone();
        download_later.elapsed_secs = later_poll
            .saturating_duration_since(download_later.started)
            .as_secs();
        let later = unified_activity(&[terminal.clone()], &[upload_later], &[download_later]);
        let later_keys: Vec<String> = later.iter().map(|item| item.key.label()).collect();
        let later_terminal = later
            .iter()
            .find(|item| item.key.kind == ActivityKind::Transfer)
            .unwrap();
        assert_eq!(
            later_keys, first_keys,
            "advancing now must not reorder rows"
        );
        assert_eq!(later_terminal.started_at, first_terminal.started_at);
        assert_eq!(later_terminal.started_at, terminal.started);

        // Changing elapsed_secs alone cannot shift the start instant either.
        let mut shifted_elapsed = terminal.clone();
        shifted_elapsed.elapsed_secs = 600;
        assert_eq!(
            ActivityItem::from_task(&shifted_elapsed).started_at,
            terminal.started
        );
    }

    #[test]
    fn keys_stay_stable_and_distinct_across_kinds_and_debug_is_redacted() {
        let transfer = ActivityItem::from_task(&task(1, TaskState::Running));
        let upload = ActivityItem::from_upload(&upload(1, UploadJobStatus::Running));
        let download = ActivityItem::from_download(&download(1, DownloadState::Copying));
        assert_ne!(transfer.key, upload.key);
        assert_ne!(upload.key, download.key);
        assert_eq!(
            transfer.key,
            ActivityItem::from_task(&task(1, TaskState::Completed)).key
        );
        assert_eq!(transfer.key.label(), transfer.key.to_string());
        assert_eq!(transfer.kind.label(), "云间传输");
        assert_eq!(upload.kind.label(), "上传");
        assert_eq!(download.kind.label(), "下载");
        assert_eq!(ActivityState::Completed.label(), "已完成");

        let debug = format!(
            "{:?}",
            ActivityItem::from_task(&task(1, TaskState::Running))
        );
        assert!(debug.contains("ActivityItem"), "{debug}");
        assert!(!debug.contains("report.pdf"), "{debug}");
        assert!(!debug.contains("drive:docs"), "{debug}");
    }
}
