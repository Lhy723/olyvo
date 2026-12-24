//! Application-level transfer service: ownership of copy tasks, progress,
//! cancellation and the durable journal.
//!
//! Views never own a running task and never call rclone or the journal through
//! this module's backends. A dialog produces an approved [`ApprovedTransfer`]
//! and hands it to [`TransferService::start`]; from then on the task lives in
//! this service, runs on its own thread and survives the dialog, route changes
//! and dock toggles.
//!
//! Honesty rules enforced here:
//!
//! - Progress is derived from engine callbacks only: per-item completion is
//!   reported when the item is resolved, live bytes/rate/ETA only when the copy
//!   child printed a stats line, and elapsed time from a monotonic clock. Byte
//!   totals are shown only when every planned size is known; unknown sizes stay
//!   unknown, and a rate that was not measured reads "计算中".
//! - A cancel request only sets the shared token. The task reports `Cancelled`
//!   after the engine returns, which happens after the adapter has killed and
//!   reaped the child.
//! - A failed journal write before the first remote write ends the task as
//!   failed with zero backend calls; nothing is copied without a local record.
//!
//! Split out of the former 2.7k-line `transfer_service.rs` without behaviour
//! changes: `worker` owns the per-run state machine and the events its thread
//! sends back, this file the queue-facing surface and the planning/history
//! helpers. Private items stay reachable because every submodule is a descendant.

use crate::{
    infra::async_signal::{NotifySender, SignalSender},
    infra::rclone_backend::{RcloneBackend, location_client, probe_location_capabilities},
    infra::settings::TransferBandwidthLimit,
};
use olyvo_domain::{
    CloudPath, CopyItemStatus, CopyPreviewItem, CopyRecord, DomainError, FailureCause,
    HashCapability, ReceiptState, TransferManifest, TransferReceipt, TransferState,
    VerificationLevel,
};
use olyvo_journal::TransferJournal;
use olyvo_rclone::RcloneClient;
use olyvo_transfer::{
    ApprovedTransfer, CancelToken, CapabilityAvailability, CaseSensitivity, HashKind, IssueReason,
    JournalFailure, PlanError, PlanOptions, RemoteBackend, TransferObserver, TransferOutcome,
    TransferPhase, TransferPlan, TransferProgress, plan,
};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    sync::{
        Arc,
        mpsc::{self, Receiver},
    },
    thread,
    time::{Duration, Instant},
};

#[cfg(test)]
use worker::journal_error_message;
use worker::{ServiceEvent, ServiceObserver, TaskEvent, TaskRecord};

mod worker;

#[cfg(test)]
mod tests;

/// Bounded timeout for destination capability probing during transfer planning.
/// `rclone backend features` measured 4.4–8.8 s for OneDrive on a cold start,
/// so the old 3 s budget timed out more often than not and reported
/// "未探测到哈希能力" for a perfectly reachable remote.
pub(crate) const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
/// Listing budget while planning a copy. A cold provider listing can take
/// 20–40 s, so planning gets more headroom than interactive browsing.
pub(crate) const PLAN_LIST_TIMEOUT: Duration = Duration::from_secs(75);

/// Task rows kept in the dock. Older terminal rows fall off first.
const MAX_TASKS: usize = 16;
/// Approved work waiting behind the single running transfer.
const MAX_QUEUED_TASKS: usize = 8;

/// UI-neutral capability snapshot consumed by preview, dock and receipt text.
/// Every field is copied only from an explicit probe result; a failed probe
/// keeps the conservative defaults and shows no capability as supported.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct TransferCapabilities {
    /// `false` when the probe was disabled, timed out or failed: `hash` is then
    /// a conservative default, not a claim about the provider.
    pub(crate) probed: bool,
    pub(crate) hash: HashCapability,
    pub(crate) server_side_copy: CapabilityAvailability,
    pub(crate) case_sensitivity: Option<CaseSensitivity>,
    pub(crate) mod_time: CapabilityAvailability,
    pub(crate) versioning: CapabilityAvailability,
}

pub(crate) type TaskId = u64;

/// One approved copy request, before planning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TransferRequest {
    pub source: CloudPath,
    pub destination: CloudPath,
    pub items: Vec<CopyPreviewItem>,
}

/// User-facing planning failure. No raw stderr or backend detail is included.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PlanFailure {
    Cancelled,
    Message(String),
}

impl PlanFailure {
    #[cfg(test)]
    pub(crate) fn message(&self) -> &str {
        match self {
            Self::Cancelled => "已取消读取，未开始复制。",
            Self::Message(message) => message,
        }
    }
}

impl From<PlanError> for PlanFailure {
    fn from(error: PlanError) -> Self {
        if matches!(error, PlanError::Cancelled) {
            return Self::Cancelled;
        }
        Self::Message(plan_error_message(&error))
    }
}

/// Most recent cancel → reaped wall time, in memory only. `u64::MAX` means
/// "no cancelled run yet". The diagnostics export reads it; nothing is ever
/// written to the journal.
static LAST_CANCEL_REAP_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(u64::MAX);

/// Latest measured cancel latency, for the diagnostics export and tests.
pub(crate) fn last_cancel_reap_ms() -> Option<u64> {
    match LAST_CANCEL_REAP_MS.load(std::sync::atomic::Ordering::Relaxed) {
        u64::MAX => None,
        value => Some(value),
    }
}

fn record_cancel_reap_ms(value: u64) {
    LAST_CANCEL_REAP_MS.store(value, std::sync::atomic::Ordering::Relaxed);
}

/// Elapsed milliseconds from a cancel request to the terminal event, i.e.
/// until the child was killed and reaped. `None` when the run was not cancelled.
fn cancel_reap_ms(requested: Option<Instant>, finished_at: Instant) -> Option<u64> {
    requested.map(|requested| {
        finished_at
            .saturating_duration_since(requested)
            .as_millis()
            .try_into()
            .unwrap_or(u64::MAX)
    })
}

fn plan_error_message(error: &PlanError) -> String {
    match error {
        PlanError::EmptySelection => "没有选中要复制的项目。".to_owned(),
        PlanError::DuplicateSelection => "选择中包含重复项目，请重新选择。".to_owned(),
        PlanError::Cancelled => "已取消读取，未开始复制。".to_owned(),
        PlanError::ScanLimit { max_entries } => format!(
            "文件夹包含超过 {max_entries} 个项目，已停止扫描（没有写入任何文件）。请分多次复制。"
        ),
        PlanError::DepthLimit { max_depth } => format!(
            "文件夹层级超过 {max_depth} 层，已停止扫描（没有写入任何文件）。请分开复制子文件夹。"
        ),
        PlanError::InvalidListing => {
            "云端返回了无法识别的文件名。请重试或换一个文件夹。".to_owned()
        }
        PlanError::SourceMissing { name } => {
            format!("源位置找不到「{name}」。请刷新源文件夹后重试。")
        }
        PlanError::SourceKindMismatch { name } => {
            format!("「{name}」在列表之后改变了类型。请刷新后重试。")
        }
        PlanError::DestinationKindMismatch { name } => {
            format!("目标位置已有同名但类型不同的「{name}」，不会覆盖。请换一个目标文件夹。")
        }
        PlanError::NotRetryable => "这条记录没有可重试的项目。".to_owned(),
        PlanError::Domain(error) => match error {
            DomainError::SameSourceAndDestination => {
                "源与目标是同一个位置。请把目标栏切换到其他文件夹。".to_owned()
            }
            DomainError::RecursiveCopy => "不能把文件夹复制到它自己的子文件夹。".to_owned(),
            DomainError::InvalidRemote | DomainError::InvalidPath => {
                "路径无效。请返回上一级后重试。".to_owned()
            }
            DomainError::InvalidTransition => "当前状态不允许复制。请关闭后重试。".to_owned(),
        },
        PlanError::Backend(error) => backend_message(error.kind),
    }
}

fn backend_message(kind: olyvo_transfer::BackendErrorKind) -> String {
    use olyvo_transfer::BackendErrorKind;
    match kind {
        BackendErrorKind::NotFound => "云端找不到要复制的项目。请刷新源文件夹后重试。".to_owned(),
        BackendErrorKind::Failed => {
            "rclone 无法读取云端目录（首次连接或目录较大时可能需要更久）。请再试一次；若持续失败，请检查网络连接与账号授权。"
                .to_owned()
        }
        BackendErrorKind::InvalidResponse => {
            "rclone 返回了无法识别的数据。请确认 rclone 版本 >= 1.76.0 后重试。".to_owned()
        }
        BackendErrorKind::Io => {
            "无法启动 rclone。请确认 rclone 已正确安装（rclone version 可用）后重试。".to_owned()
        }
        BackendErrorKind::Cancelled => "已取消读取，未开始复制。".to_owned(),
    }
}

/// Runs the read-only planning pass. Call this off the UI thread.
pub(crate) fn plan_with_backend<B: RemoteBackend>(
    backend: &B,
    request: &TransferRequest,
    cancel: &CancelToken,
) -> Result<TransferPlan, PlanFailure> {
    plan(
        backend,
        request.source.clone(),
        request.destination.clone(),
        request.items.clone(),
        cancel,
        PlanOptions::default(),
    )
    .map_err(PlanFailure::from)
}

pub(crate) struct PlanOutcome {
    pub(crate) plan: TransferPlan,
    pub(crate) capabilities: TransferCapabilities,
    pub(crate) bandwidth_limit: TransferBandwidthLimit,
}

/// Controls whether pre-copy planning runs `rclone backend features`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CapabilityProbeConfig {
    pub enabled: bool,
    pub timeout: Duration,
}

impl Default for CapabilityProbeConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            timeout: PROBE_TIMEOUT,
        }
    }
}

/// Planning against the real rclone backend. The dialog only sees this
/// function, never the adapter. Capabilities are captured from the same
/// backend so the preview, the dock and the receipt use one observed snapshot.
pub(crate) fn plan_remote(
    request: &TransferRequest,
    cancel: &CancelToken,
) -> Result<PlanOutcome, PlanFailure> {
    let prefs = crate::infra::settings::load_ui_prefs();
    let cfg = CapabilityProbeConfig {
        enabled: prefs.probe_capabilities,
        timeout: Duration::from_millis(prefs.capability_timeout_ms),
    };
    let mut outcome =
        plan_remote_with_options(location_client(RcloneClient::new()), request, cfg, cancel)?;
    outcome.bandwidth_limit = prefs.transfer_bandwidth_limit;
    Ok(outcome)
}

/// Planning against a specific rclone client, allowing probe injection and
/// testing without subprocess side effects.
#[allow(dead_code)]
pub(crate) fn plan_remote_with_client(
    client: RcloneClient,
    request: &TransferRequest,
    cancel: &CancelToken,
) -> Result<PlanOutcome, PlanFailure> {
    plan_remote_with_options(client, request, CapabilityProbeConfig::default(), cancel)
}

/// Planning against a specific rclone client with explicit capability probe
/// enablement and timeout settings.
pub(crate) fn plan_remote_with_options(
    client: RcloneClient,
    request: &TransferRequest,
    probe: CapabilityProbeConfig,
    cancel: &CancelToken,
) -> Result<PlanOutcome, PlanFailure> {
    if cancel.is_cancelled() {
        return Err(PlanFailure::Cancelled);
    }
    if request.source.is_app_owned() != request.destination.is_app_owned() {
        return Err(PlanFailure::Message(
            "这两个账号使用不同的配置，尚未复制任何文件。请选择同一配置来源中的目标账号。".into(),
        ));
    }
    // M35: Probe destination backend capabilities when enabled in Settings.
    // Disabled probes or failures keep conservative defaults without blocking.
    let probed = if probe.enabled {
        probe_location_capabilities(&client, &request.destination, probe.timeout, cancel)
    } else {
        None
    };
    if cancel.is_cancelled() {
        return Err(PlanFailure::Cancelled);
    }
    let backend = RcloneBackend::with_client_and_capabilities(client, probed)
        .with_list_timeout(PLAN_LIST_TIMEOUT);
    let plan = plan_with_backend(&backend, request, cancel)?;
    Ok(PlanOutcome {
        plan,
        capabilities: capability_snapshot(backend.capabilities(), probed.is_some()),
        bandwidth_limit: TransferBandwidthLimit::Unlimited,
    })
}

/// Journal history shown by the transfer dialog and the dock counters.
#[derive(Debug, Clone, Default)]
pub(crate) struct TransferHistory {
    pub(crate) records: Vec<CopyRecord>,
    pub(crate) load_error: Option<String>,
    pub(crate) skipped_lines: usize,
    /// Parsed events that could not be folded into a trustworthy record.
    pub(crate) ignored_events: usize,
    pub(crate) journal_path: Option<String>,
}

impl TransferHistory {
    pub(crate) fn load(journal: Option<&TransferJournal>) -> Self {
        let Some(journal) = journal else {
            return Self {
                load_error: Some(
                    "无法定位本地数据目录，复制记录暂不可用。请检查 HOME 环境变量。".to_owned(),
                ),
                ..Self::default()
            };
        };
        let journal_path = journal.path().display().to_string();
        match journal.load() {
            Ok(loaded) => Self {
                skipped_lines: loaded.stats.skipped_lines,
                ignored_events: loaded.ignored_events(),
                records: loaded.records(),
                load_error: None,
                journal_path: Some(journal_path),
            },
            Err(error) => Self {
                load_error: Some(format!(
                    "无法读取本地传输记录（{error}）。请检查磁盘权限后重试。"
                )),
                journal_path: Some(journal_path),
                ..Self::default()
            },
        }
    }

    pub(crate) fn interrupted_count(&self) -> usize {
        self.records
            .iter()
            .filter(|record| record.is_interrupted())
            .count()
    }

    pub(crate) fn resumable_count(&self) -> usize {
        self.records
            .iter()
            .filter(|record| record.is_resumable())
            .count()
    }
}

/// Loads history from a journal handle, for a background executor.
pub(crate) fn load_history(journal: Option<Arc<TransferJournal>>) -> TransferHistory {
    TransferHistory::load(journal.as_deref())
}

/// Lifecycle of one owned task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TaskState {
    Queued,
    Running,
    Completed,
    Failed,
    Cancelled,
}

impl TaskState {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Queued => "排队中",
            Self::Running => "进行中",
            Self::Completed => "已完成",
            Self::Failed => "未完成",
            Self::Cancelled => "已取消",
        }
    }

    pub(crate) fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
}

impl From<TransferState> for TaskState {
    fn from(state: TransferState) -> Self {
        match state {
            TransferState::Completed => Self::Completed,
            TransferState::Failed => Self::Failed,
            TransferState::Cancelled => Self::Cancelled,
            // Draft/AwaitingApproval/Queued/Running/Verifying never reach the
            // service as a terminal outcome.
            _ => Self::Running,
        }
    }
}

/// One issue with a short, user-facing explanation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TaskIssue {
    pub(crate) path: String,
    pub(crate) message: String,
}

/// Live byte progress of the copy running right now.
///
/// Every field is copied from a numeric stats snapshot the rclone child actually
/// printed: a rate or ETA it did not measure stays `0`/`None` and is rendered as
/// "计算中", never estimated from elapsed time.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct TaskProgress {
    /// Bytes the running copy child has transferred.
    pub(crate) bytes_done: u64,
    /// Bytes that child planned; `0` when it reported no total.
    pub(crate) bytes_total: u64,
    /// Instantaneous rate in bytes per second; `0` until it is measured.
    pub(crate) speed_bps: u64,
    /// Remaining seconds as rclone estimated them.
    pub(crate) eta_secs: Option<u64>,
    /// Completed fraction, `None` unless `bytes_total > 0`, never `1.0` while
    /// the task is still running: only verification may claim completion.
    pub(crate) progress_fraction: Option<f64>,
}

// `f64` is not `Eq`, but every fraction stored here is finite and clamped to
// `[0.0, 0.99]`, so reflexivity holds and `TaskSnapshot` can stay `Eq` for the
// rest of the UI.
impl Eq for TaskProgress {}

impl TaskProgress {
    /// Copies a backend snapshot, deriving the fraction from its own numbers.
    fn from_backend(progress: olyvo_transfer::TransferProgress) -> Self {
        Self {
            bytes_done: progress.bytes,
            bytes_total: progress.total_bytes,
            speed_bps: progress.speed_bps,
            eta_secs: progress.eta_secs,
            progress_fraction: progress.progress_fraction(),
        }
    }
}

/// Lightweight per-item evidence for one task, safe to render.
///
/// Mirrors the planned manifest entries and the live `ItemFinished` updates
/// the worker already tracks, without exposing the worker's internal map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TaskItemSnapshot {
    pub(crate) relative_path: String,
    pub(crate) is_dir: bool,
    pub(crate) status: CopyItemStatus,
}

/// Versioned per-task item snapshot reused across polls until item state moves.
///
/// `items` is an immutable shared list built only when the worker's item
/// generation changes, so a 1 Hz poll no longer clones every path on the UI
/// thread for unchanged tasks.
#[derive(Debug, Clone)]
pub(crate) struct TaskItemsSnapshot {
    pub(crate) generation: u64,
    pub(crate) items: Arc<Vec<TaskItemSnapshot>>,
}

/// Read-only view of one task, safe to render.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TaskSnapshot {
    pub(crate) id: TaskId,
    pub(crate) run_id: String,
    pub(crate) source: CloudPath,
    pub(crate) destination: CloudPath,
    pub(crate) state: TaskState,
    /// One-based number of approved tasks ahead while queued.
    pub(crate) queue_position: Option<usize>,
    pub(crate) phase: Option<TransferPhase>,
    pub(crate) files_total: usize,
    pub(crate) dirs_total: usize,
    pub(crate) copied: usize,
    pub(crate) skipped: usize,
    pub(crate) failed: usize,
    pub(crate) pending: usize,
    /// `None` when any planned file size is unknown.
    pub(crate) bytes_total: Option<u64>,
    /// Known bytes of files reported copied; a lower bound while running.
    pub(crate) bytes_copied: Option<u64>,
    /// Live byte progress of the copy child running right now, as that child
    /// reported it. `None` whenever no stats snapshot has arrived - including
    /// after the run ends, where a rate would be stale, not live.
    pub(crate) progress: Option<TaskProgress>,
    pub(crate) current_item: Option<String>,
    pub(crate) cancelling: bool,
    pub(crate) elapsed_secs: u64,
    /// Real wall-clock start of this task, set when its record begins and
    /// reset when a queued task actually starts. Frozen for terminal rows so
    /// ordering and age never drift with poll time.
    pub(crate) started: Instant,
    pub(crate) issues: Vec<TaskIssue>,
    pub(crate) journal_error: Option<String>,
    pub(crate) checkpoint_failures: usize,
    pub(crate) verification: VerificationLevel,
    /// Capabilities the destination backend actually reported before this run.
    /// All fields are conservative defaults when the probe failed.
    pub(crate) capabilities: TransferCapabilities,
    /// Bandwidth policy captured for this approved task and applied only when
    /// its first copy child starts.
    pub(crate) bandwidth_limit: TransferBandwidthLimit,
    /// The roots the user approved; a retry re-lists and re-expands them, so a
    /// whole folder is never the retry unit.
    pub(crate) roots: Vec<CopyPreviewItem>,
    /// Capability-aware per-item evidence, built once at the terminal event.
    /// `None` while the run is live: a receipt is evidence, not a progress bar.
    pub(crate) receipt: Option<TransferReceipt>,
    /// Wall time from the cancel request to the terminal event, i.e. until the
    /// child was killed and reaped. Runtime metric only: never journaled.
    pub(crate) cancel_reap_ms: Option<u64>,
}

impl TaskSnapshot {
    pub(crate) fn is_running(&self) -> bool {
        self.state == TaskState::Running
    }

    pub(crate) fn is_queued(&self) -> bool {
        self.state == TaskState::Queued
    }

    /// Whether this task can be moved ahead of other waiting tasks. The
    /// running task is not part of the waiting queue, so position 1 is next.
    pub(crate) fn can_prioritize(&self) -> bool {
        self.is_queued() && self.queue_position.is_some_and(|position| position > 1)
    }

    pub(crate) fn is_terminal(&self) -> bool {
        self.state.is_terminal()
    }

    pub(crate) fn total(&self) -> usize {
        self.files_total + self.dirs_total
    }

    pub(crate) fn done(&self) -> usize {
        self.copied + self.skipped + self.failed
    }

    pub(crate) fn progress_label(&self) -> String {
        format!("已处理 {}/{}", self.done(), self.total())
    }

    pub(crate) fn phase_label(&self) -> String {
        match self.phase {
            Some(TransferPhase::CreatingDirectories) => "正在创建文件夹".to_owned(),
            Some(TransferPhase::Copying) => "正在复制".to_owned(),
            Some(TransferPhase::Verifying) => "正在校验".to_owned(),
            None if self.is_queued() => match self.queue_position {
                Some(1) => "排队中 · 前方 1 个任务".to_owned(),
                Some(position) => format!("排队中 · 前方 {position} 个任务"),
                None => "排队中".to_owned(),
            },
            None if self.is_running() => "正在准备".to_owned(),
            None => "已结束".to_owned(),
        }
    }

    pub(crate) fn bytes_label(&self) -> String {
        match (self.bytes_copied, self.bytes_total) {
            (Some(copied), Some(total)) => {
                format!(
                    "{} / {}",
                    crate::views::format::human_bytes(copied),
                    crate::views::format::human_bytes(total)
                )
            }
            _ => "大小未知".to_owned(),
        }
    }

    /// Effective verification for display. `VerificationLevel::Hash` is the
    /// engine's observed level, but only a receipt whose backend advertised
    /// SHA-256 may call it content verification; MD5-only and hash-less
    /// backends are shown as size verification, matching the receipt rows.
    fn effective_verification(&self) -> VerificationLevel {
        match self.verification {
            VerificationLevel::Hash => self
                .receipt()
                .map(|receipt| receipt.hash_capability().strongest_verification())
                // Without a receipt there is no capability evidence; never
                // upgrade an unbacked Hash level into a content-hash claim.
                .unwrap_or(VerificationLevel::Size),
            level => level,
        }
    }

    pub(crate) fn verification_label(&self) -> &'static str {
        match self.effective_verification() {
            VerificationLevel::None => "未校验",
            VerificationLevel::Presence => "已确认存在",
            VerificationLevel::Size => "已校验大小",
            VerificationLevel::Hash => "已校验内容哈希",
        }
    }

    /// Informational probe summary. It never changes the copy path or a
    /// verification claim; it only says what the destination reported.
    pub(crate) fn capability_note(&self) -> String {
        capability_note(&self.capabilities)
    }

    pub(crate) fn bandwidth_label(&self) -> String {
        self.bandwidth_limit.label()
    }

    /// True when a local journal failure is the only terminal explanation: the
    /// receipt has no failed items, so its `Unknown` provider fallback would
    /// misattribute the cause. The journal message itself states whether any
    /// file was written.
    pub(crate) fn journal_failure_is_primary(&self) -> bool {
        self.journal_error.is_some()
            && self
                .receipt()
                .is_some_and(|receipt| receipt.summary().failed == 0)
    }

    /// Whether a retry may be offered. A completed run has nothing to retry;
    /// failed, cancelled and interrupted runs always re-open the approval
    /// dialog and re-list the destination, so nothing is retried without
    /// consent.
    pub(crate) fn retryable(&self) -> bool {
        self.is_terminal() && self.state != TaskState::Completed && !self.roots.is_empty()
    }

    /// Failed receipt rows only. Sizes stay unknown so the approval dialog
    /// re-lists the live source instead of trusting stale index metadata.
    pub(crate) fn failed_retry_items(&self) -> Vec<CopyPreviewItem> {
        self.receipt()
            .map(|receipt| {
                receipt
                    .failed_items()
                    .map(|item| CopyPreviewItem {
                        name: item.relative_path().to_owned(),
                        is_dir: item.is_dir(),
                        bytes: None,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Retry affordance driven by the receipt's error template: when the
    /// primary next step is re-authorize, refresh or choose another
    /// destination, repeating the same copy is not the useful action. Runs
    /// without an error template (cancel/partial) or with an unknown/network
    /// failure still offer retry.
    pub(crate) fn retry_affordance(&self) -> bool {
        self.retryable()
            && self
                .receipt()
                .and_then(TransferReceipt::error_template)
                .is_none_or(|template| {
                    template.next_step == olyvo_domain::NextStep::RetryUnfinished
                })
    }

    /// Per-item receipt evidence, only after the run reached a terminal state.
    pub(crate) fn receipt(&self) -> Option<&TransferReceipt> {
        self.receipt.as_ref()
    }
}

/// Why a task could not be started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StartFailure {
    NoJournal,
    QueueFull,
    WorkerUnavailable,
}

impl StartFailure {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::NoJournal => {
                "无法定位本地数据目录，复制不可用：没有本地记录就不会写入云端。请检查 HOME 环境变量后重启应用。"
            }
            Self::QueueFull => {
                "排队任务已达到 8 个上限，本次没有写入任何云端文件。请等待现有任务完成或取消排队任务。"
            }
            Self::WorkerUnavailable => {
                "无法启动后台复制线程。请重启应用后重试；本次没有写入任何云端文件。"
            }
        }
    }
}

/// Result of one poll: whether anything repainted and which tasks ended.
#[derive(Debug, Default)]
pub(crate) struct PollReport {
    pub(crate) changed: bool,
    pub(crate) finished: Vec<TaskSnapshot>,
}

type QueuedRun =
    Box<dyn FnOnce(Arc<TransferJournal>, CancelToken, NotifySender<ServiceEvent>) + Send>;

struct QueuedTransfer {
    id: TaskId,
    run: QueuedRun,
}

/// Owns every copy task that was approved in this app session.
pub(crate) struct TransferService {
    journal: Option<Arc<TransferJournal>>,
    tasks: Vec<TaskRecord>,
    queue: VecDeque<QueuedTransfer>,
    events: Receiver<ServiceEvent>,
    sender: NotifySender<ServiceEvent>,
    next_task: TaskId,
    /// Cached per-task item lists keyed by the worker's item generation.
    item_cache: HashMap<TaskId, TaskItemsSnapshot>,
}

fn spawn_queued_run(
    id: TaskId,
    run: QueuedRun,
    journal: Arc<TransferJournal>,
    cancel: CancelToken,
    sender: NotifySender<ServiceEvent>,
) -> Result<(), String> {
    thread::Builder::new()
        .name(format!("olyvo-transfer-{id}"))
        .spawn(move || run(journal, cancel, sender))
        .map(|_| ())
        .map_err(|error| error.to_string())
}

impl TransferService {
    pub(crate) fn open_default() -> Self {
        Self::with_journal(TransferJournal::open_default().map(Arc::new))
    }

    #[allow(dead_code)]
    pub(crate) fn open_default_with_signal(signal: SignalSender) -> Self {
        Self::open_default().with_notifier(signal)
    }

    /// Journal-backed service. `None` makes `start` refuse to run: no copy is
    /// ever written without a local record.
    pub(crate) fn with_journal(journal: Option<Arc<TransferJournal>>) -> Self {
        let (sender, events) = mpsc::channel();
        Self {
            journal,
            tasks: Vec::new(),
            queue: VecDeque::new(),
            events,
            sender: NotifySender::new(sender),
            next_task: 1,
            item_cache: HashMap::new(),
        }
    }

    /// Attaches an async wakeup notifier fired whenever a transfer worker
    /// emits a [`ServiceEvent`].
    #[allow(dead_code)]
    pub(crate) fn set_notifier(&self, signal: SignalSender) {
        self.sender.set_notifier(signal);
    }

    /// Builder helper attaching an async wakeup notifier.
    #[allow(dead_code)]
    pub(crate) fn with_notifier(self, signal: SignalSender) -> Self {
        self.set_notifier(signal);
        self
    }

    pub(crate) fn journal_available(&self) -> bool {
        self.journal.is_some()
    }

    pub(crate) fn journal_handle(&self) -> Option<Arc<TransferJournal>> {
        self.journal.clone()
    }

    /// Starts an approved transfer. The task is owned here from now on; the
    /// caller may drop every view that produced it.
    #[cfg(test)]
    pub(crate) fn start<B: RemoteBackend + Send + 'static>(
        &mut self,
        approved: ApprovedTransfer,
        backend: B,
    ) -> Result<TaskId, StartFailure> {
        self.start_with_capabilities(approved, backend, None)
    }

    /// Starts with a capability snapshot captured by the approval preview. The
    /// backend's own capabilities are a fallback for callers without a preview.
    #[cfg(test)]
    pub(crate) fn start_with_capabilities<B: RemoteBackend + Send + 'static>(
        &mut self,
        approved: ApprovedTransfer,
        backend: B,
        capabilities: Option<TransferCapabilities>,
    ) -> Result<TaskId, StartFailure> {
        self.start_with_capabilities_and_bandwidth(
            approved,
            backend,
            capabilities,
            TransferBandwidthLimit::Unlimited,
        )
    }

    /// Starts an approved task with the bandwidth snapshot shown in its
    /// preview. The backend is configured inside the worker closure, so a
    /// queued task never changes the running task's limit.
    pub(crate) fn start_with_capabilities_and_bandwidth<B: RemoteBackend + Send + 'static>(
        &mut self,
        approved: ApprovedTransfer,
        backend: B,
        capabilities: Option<TransferCapabilities>,
        bandwidth_limit: TransferBandwidthLimit,
    ) -> Result<TaskId, StartFailure> {
        let Some(journal) = self.journal.clone() else {
            return Err(StartFailure::NoJournal);
        };
        self.start_next_queued(Instant::now());
        if self.queue.len() >= MAX_QUEUED_TASKS {
            return Err(StartFailure::QueueFull);
        }
        let id = self.next_task;
        self.next_task = self.next_task.wrapping_add(1);
        // Read the probed capability before the backend moves to the worker
        // thread. Only an explicitly observed SHA-256 can support that receipt.
        let capabilities =
            capabilities.unwrap_or_else(|| capability_snapshot(backend.capabilities(), false));
        let mut record = TaskRecord::begin(id, &approved, capabilities, bandwidth_limit);
        let cancel = record.cancel.clone();
        let queued = self.active_count() > 0;
        if queued {
            record.snapshot.state = TaskState::Queued;
            record.snapshot.queue_position = Some(self.queue.len() + 1);
        }
        self.tasks.push(record);
        let run: QueuedRun = Box::new(move |journal, cancel, sender| {
            backend.set_transfer_bandwidth_limit(bandwidth_limit.kibps());
            let observer = ServiceObserver {
                task: id,
                sender: sender.clone(),
            };
            let outcome =
                approved.execute_with_observer(&backend, journal.as_ref(), &cancel, &observer);
            let _ = sender.send(ServiceEvent {
                task: id,
                event: TaskEvent::Finished(Box::new(outcome)),
            });
        });
        if queued {
            self.queue.push_back(QueuedTransfer { id, run });
            return Ok(id);
        }
        let sender = self.sender.clone();
        if let Err(error) = spawn_queued_run(id, run, journal, cancel, sender) {
            self.mark_worker_failure(id, error);
            self.start_next_queued(Instant::now());
            return Err(StartFailure::WorkerUnavailable);
        }
        Ok(id)
    }

    /// Moves a still-queued task to the front of the waiting queue.
    ///
    /// This is a pure in-memory reorder: it never cancels a running task,
    /// touches a cancel token, writes the journal or starts a worker. Returns
    /// `false` for unknown, running, terminal, cancelled or already-first tasks.
    pub(crate) fn prioritize(&mut self, id: TaskId) -> bool {
        let Some(index) = self.queue.iter().position(|task| task.id == id) else {
            return false;
        };
        if index == 0
            || !self
                .tasks
                .iter()
                .any(|record| record.snapshot.id == id && record.snapshot.is_queued())
        {
            return false;
        }
        let Some(task) = self.queue.remove(index) else {
            return false;
        };
        self.queue.push_front(task);
        self.refresh_queue_positions();
        true
    }

    /// Requests cancellation. The task reports `Cancelled` only after the
    /// engine returns, which is after the child process was killed and reaped.
    pub(crate) fn cancel(&mut self, id: TaskId) -> bool {
        let Some(record) = self
            .tasks
            .iter_mut()
            .find(|record| record.snapshot.id == id)
        else {
            return false;
        };
        if record.snapshot.is_queued() {
            record.cancel.cancel();
            record.snapshot.state = TaskState::Cancelled;
            record.snapshot.queue_position = None;
            record.snapshot.cancelling = false;
            record.finished_at = Some(Instant::now());
            self.queue.retain(|task| task.id != id);
            self.refresh_queue_positions();
            return true;
        }
        if !record.snapshot.is_running() || record.snapshot.cancelling {
            return false;
        }
        record.cancel.cancel();
        record.snapshot.cancelling = true;
        record.cancel_requested_at = Some(Instant::now());
        true
    }

    /// Cancel → reaped wall time of the most recent cancelled run, if any.
    /// Runtime metric only (never journaled); used by tests and diagnostics.
    #[allow(dead_code)]
    pub(crate) fn last_cancel_reap_ms(&self) -> Option<u64> {
        self.tasks
            .iter()
            .rev()
            .find_map(|record| record.snapshot.cancel_reap_ms)
    }

    /// Drains worker events and refreshes elapsed time. Call at ~2 Hz; the
    /// elapsed second changes at 1 Hz, so the dock repaints at least that often
    /// while a task runs.
    pub(crate) fn poll(&mut self, now: Instant) -> PollReport {
        let mut report = PollReport::default();
        while let Ok(event) = self.events.try_recv() {
            report.changed = true;
            if let Some(record) = self
                .tasks
                .iter_mut()
                .find(|record| record.snapshot.id == event.task)
            {
                record.snapshot.started = record.started;
                if let Some(snapshot) = record.apply(event.event, now) {
                    report.finished.push(snapshot);
                }
            }
        }
        self.start_next_queued(now);
        for record in &mut self.tasks {
            if record.snapshot.started != record.started {
                record.snapshot.started = record.started;
                report.changed = true;
            }
            // A terminal task froze its elapsed time at the terminal event; a
            // running task advances once per second on every poll.
            let end = record.finished_at.unwrap_or(now);
            let elapsed = end.saturating_duration_since(record.started).as_secs();
            if record.snapshot.elapsed_secs != elapsed {
                record.snapshot.elapsed_secs = elapsed;
                report.changed = true;
            }
        }
        self.prune();
        report
    }

    pub(crate) fn tasks(&self) -> impl Iterator<Item = &TaskSnapshot> {
        self.tasks.iter().map(|record| &record.snapshot)
    }

    /// Versioned per-item evidence for every task in memory, keyed by task id.
    ///
    /// Each task's list is rebuilt and sorted only when its item generation
    /// changes; unchanged tasks return the same shared `Arc` so the 1 Hz poll
    /// does not re-clone every planned path on the UI thread.
    pub(crate) fn item_snapshots(&mut self) -> HashMap<TaskId, TaskItemsSnapshot> {
        let mut snapshots = HashMap::with_capacity(self.tasks.len());
        for record in &self.tasks {
            let id = record.snapshot.id;
            let generation = record.items_generation();
            let entry = match self.item_cache.get(&id) {
                Some(cached) if cached.generation == generation => cached.clone(),
                _ => {
                    let entry = TaskItemsSnapshot {
                        generation,
                        items: Arc::new(record.item_snapshots()),
                    };
                    self.item_cache.insert(id, entry.clone());
                    entry
                }
            };
            snapshots.insert(id, entry);
        }
        self.item_cache.retain(|id, _| snapshots.contains_key(id));
        snapshots
    }

    #[cfg(test)]
    pub(crate) fn task(&self, id: TaskId) -> Option<&TaskSnapshot> {
        self.tasks
            .iter()
            .find(|record| record.snapshot.id == id)
            .map(|record| &record.snapshot)
    }

    pub(crate) fn active_count(&self) -> usize {
        self.tasks
            .iter()
            .filter(|record| record.snapshot.is_running())
            .count()
    }

    #[cfg(test)]
    pub(crate) fn history(&self) -> TransferHistory {
        TransferHistory::load(self.journal.as_deref())
    }

    fn refresh_queue_positions(&mut self) {
        for (index, task) in self.queue.iter().enumerate() {
            if let Some(record) = self
                .tasks
                .iter_mut()
                .find(|record| record.snapshot.id == task.id)
            {
                record.snapshot.queue_position = Some(index + 1);
            }
        }
    }

    fn mark_worker_failure(&mut self, id: TaskId, error: String) {
        if let Some(record) = self
            .tasks
            .iter_mut()
            .find(|record| record.snapshot.id == id)
        {
            record.snapshot.state = TaskState::Failed;
            record.snapshot.queue_position = None;
            record.snapshot.journal_error = Some(format!(
                "{}（{error}）",
                StartFailure::WorkerUnavailable.message()
            ));
            record.finished_at = Some(Instant::now());
        }
    }

    fn start_next_queued(&mut self, now: Instant) {
        if self.active_count() > 0 {
            self.refresh_queue_positions();
            return;
        }
        let Some(journal) = self.journal.clone() else {
            return;
        };
        while let Some(task) = self.queue.pop_front() {
            let Some(record) = self
                .tasks
                .iter_mut()
                .find(|record| record.snapshot.id == task.id)
            else {
                continue;
            };
            record.snapshot.state = TaskState::Running;
            record.snapshot.queue_position = None;
            record.snapshot.phase = None;
            record.snapshot.cancelling = false;
            record.cancel_requested_at = None;
            record.started = now;
            record.snapshot.started = now;
            record.finished_at = None;
            let cancel = record.cancel.clone();
            let sender = self.sender.clone();
            if let Err(error) = spawn_queued_run(task.id, task.run, journal.clone(), cancel, sender)
            {
                self.mark_worker_failure(task.id, error);
                continue;
            }
            self.refresh_queue_positions();
            return;
        }
    }

    fn prune(&mut self) {
        while self.tasks.len() > MAX_TASKS {
            let Some(index) = self
                .tasks
                .iter()
                .position(|record| record.snapshot.state.is_terminal())
            else {
                break;
            };
            self.tasks.remove(index);
        }
    }
}

impl Drop for TransferService {
    fn drop(&mut self) {
        // Best effort only: ask every running child to stop, but do not join.
        // The adapter polls cancellation every 100 ms and kills+reaps the
        // child; a process that exits first can leave rclone running. The
        // journal already has `started`, so such a run is reported as
        // interrupted on the next launch and is never presented as completed.
        // The UI cancel path is unaffected: it waits for the engine outcome.
        for record in &self.tasks {
            if record.snapshot.is_running() {
                record.cancel.cancel();
            }
        }
    }
}

/// Maps a backend's explicitly observed capabilities into UI-safe evidence.
///
/// MD5 is a capability flag, never a receipt level; only SHA-256 can upgrade an
/// item beyond `verified — size`. Unknown values stay unsupported/hidden.
fn capability_snapshot(
    capabilities: olyvo_transfer::BackendCapabilities,
    probed: bool,
) -> TransferCapabilities {
    let hash = match capabilities.hash {
        HashKind::None => HashCapability::Unavailable,
        HashKind::Md5 => HashCapability::Md5Only,
        HashKind::Sha256 => HashCapability::Sha256,
    };
    TransferCapabilities {
        probed,
        hash,
        server_side_copy: capabilities.server_side_copy,
        case_sensitivity: capabilities.case_sensitivity,
        mod_time: capabilities.mod_time,
        versioning: capabilities.versioning,
    }
}

/// One shared wording for preview, dock and receipt capability hints.
/// SHA-256 is described as a capability only; an actual content-hash claim is
/// made from manifest evidence in the receipt, never from this string.
pub(crate) fn capability_note(capabilities: &TransferCapabilities) -> String {
    let hash = match capabilities.hash {
        _ if !capabilities.probed => "能力探测未完成（可能超时）：仅按大小或存在性校验，可重试",
        HashCapability::Unavailable => {
            "该云盘公布的哈希（如 QuickXor）不用于校验：仅按大小或存在性校验"
        }
        HashCapability::Md5Only => "仅探测到 MD5：不是回执校验级别，仍按大小校验",
        HashCapability::Sha256 => "探测到 SHA-256：仅实际哈希校验成功的项目显示内容哈希",
    };
    let server_copy = match capabilities.server_side_copy {
        CapabilityAvailability::Supported => "支持服务端复制（仅提示，复制方式不变）",
        CapabilityAvailability::Unsupported => "不支持服务端复制（复制方式不变）",
        CapabilityAvailability::Unknown => "服务端复制能力未知（复制方式不变）",
    };
    let case = match capabilities.case_sensitivity {
        Some(CaseSensitivity::Sensitive) => "区分大小写",
        Some(CaseSensitivity::Insensitive) => "不区分大小写",
        None => "大小写规则未知",
    };
    let mod_time = match capabilities.mod_time {
        CapabilityAvailability::Supported => "支持修改时间",
        CapabilityAvailability::Unsupported => "不支持修改时间",
        CapabilityAvailability::Unknown => "修改时间能力未知",
    };
    let versioning = match capabilities.versioning {
        CapabilityAvailability::Supported => "支持版本历史",
        CapabilityAvailability::Unsupported => "不支持版本历史",
        CapabilityAvailability::Unknown => "版本历史能力未知",
    };
    format!("已探测能力：{hash}；{server_copy}；{case}；{mod_time}；{versioning}。")
}
