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
//!   reported when the item is resolved, and elapsed time is derived from a
//!   monotonic clock. Byte totals are shown only when every planned size is
//!   known; unknown sizes stay unknown.
//! - A cancel request only sets the shared token. The task reports `Cancelled`
//!   after the engine returns, which happens after the adapter has killed and
//!   reaped the child.
//! - A failed journal write before the first remote write ends the task as
//!   failed with zero backend calls; nothing is copied without a local record.

use crate::{
    async_signal::{NotifySender, SignalSender},
    rclone_backend::{RcloneBackend, location_client, probe_location_capabilities},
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
    TransferPhase, TransferPlan, plan,
};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{
        Arc,
        mpsc::{self, Receiver},
    },
    thread,
    time::{Duration, Instant},
};

/// Bounded timeout for destination capability probing during transfer planning.
pub(crate) const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
/// Listing budget while planning a copy. A cold provider listing can take
/// 20–40 s, so planning gets more headroom than interactive browsing.
pub(crate) const PLAN_LIST_TIMEOUT: Duration = Duration::from_secs(75);

/// Task rows kept in the dock. Older terminal rows fall off first.
const MAX_TASKS: usize = 16;

/// UI-neutral capability snapshot consumed by preview, dock and receipt text.
/// Every field is copied only from an explicit probe result; a failed probe
/// keeps the conservative defaults and shows no capability as supported.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct TransferCapabilities {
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
    let prefs = crate::settings::load_ui_prefs();
    let cfg = CapabilityProbeConfig {
        enabled: prefs.probe_capabilities,
        timeout: Duration::from_millis(prefs.capability_timeout_ms),
    };
    plan_remote_with_options(location_client(RcloneClient::new()), request, cfg, cancel)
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
        capabilities: capability_snapshot(backend.capabilities()),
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
    Running,
    Completed,
    Failed,
    Cancelled,
}

impl TaskState {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Running => "进行中",
            Self::Completed => "已完成",
            Self::Failed => "未完成",
            Self::Cancelled => "已取消",
        }
    }

    pub(crate) fn is_terminal(self) -> bool {
        !matches!(self, Self::Running)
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

/// Read-only view of one task, safe to render.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TaskSnapshot {
    pub(crate) id: TaskId,
    pub(crate) run_id: String,
    pub(crate) source: CloudPath,
    pub(crate) destination: CloudPath,
    pub(crate) state: TaskState,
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
    pub(crate) current_item: Option<String>,
    pub(crate) cancelling: bool,
    pub(crate) elapsed_secs: u64,
    pub(crate) issues: Vec<TaskIssue>,
    pub(crate) journal_error: Option<String>,
    pub(crate) checkpoint_failures: usize,
    pub(crate) verification: VerificationLevel,
    /// Capabilities the destination backend actually reported before this run.
    /// All fields are conservative defaults when the probe failed.
    pub(crate) capabilities: TransferCapabilities,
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

    pub(crate) fn phase_label(&self) -> &'static str {
        match self.phase {
            Some(TransferPhase::CreatingDirectories) => "正在创建文件夹",
            Some(TransferPhase::Copying) => "正在复制",
            Some(TransferPhase::Verifying) => "正在校验",
            None if self.is_running() => "正在准备",
            None => "已结束",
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
        !self.is_running() && self.state != TaskState::Completed && !self.roots.is_empty()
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
    WorkerUnavailable,
}

impl StartFailure {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::NoJournal => {
                "无法定位本地数据目录，复制不可用：没有本地记录就不会写入云端。请检查 HOME 环境变量后重启应用。"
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

struct ItemState {
    is_dir: bool,
    bytes: Option<u64>,
    status: CopyItemStatus,
}

struct TaskRecord {
    snapshot: TaskSnapshot,
    items: BTreeMap<String, ItemState>,
    /// Capabilities observed before the task started. Only `hash` can affect
    /// verification labels; a successful copy never implies a capability.
    capabilities: TransferCapabilities,
    /// Per-item aggregates maintained incrementally, so item events are O(1)
    /// and a large manifest is never rescanned on the UI thread. The full sum
    /// is rebuilt only at start and once at the terminal outcome.
    known_total_bytes: u64,
    unknown_size_files: usize,
    copied_known_bytes: u64,
    copied_unknown_size_files: usize,
    started: Instant,
    finished_at: Option<Instant>,
    cancel: CancelToken,
    /// Set when the user cancels; the terminal event turns it into
    /// `snapshot.cancel_reap_ms`.
    cancel_requested_at: Option<Instant>,
    #[cfg(test)]
    aggregate_recomputations: usize,
}

impl TaskRecord {
    fn begin(id: TaskId, approved: &ApprovedTransfer, capabilities: TransferCapabilities) -> Self {
        let snapshot = TaskSnapshot {
            id,
            run_id: approved.run_id().to_owned(),
            source: approved.manifest().source.clone(),
            destination: approved.manifest().destination.clone(),
            state: TaskState::Running,
            phase: None,
            files_total: approved.manifest().files.len(),
            dirs_total: approved.manifest().empty_directories.len(),
            copied: 0,
            skipped: 0,
            failed: 0,
            pending: 0,
            bytes_total: None,
            bytes_copied: None,
            current_item: None,
            cancelling: false,
            elapsed_secs: 0,
            issues: approved
                .issues()
                .iter()
                .map(|issue| TaskIssue {
                    path: issue.path.clone(),
                    message: issue_message(&issue.reason).to_owned(),
                })
                .collect(),
            journal_error: None,
            checkpoint_failures: 0,
            verification: approved.manifest().verification_level(),
            capabilities,
            roots: approved.manifest().roots.clone(),
            receipt: None,
            cancel_reap_ms: None,
        };
        let mut record = Self {
            snapshot,
            items: BTreeMap::new(),
            capabilities,
            known_total_bytes: 0,
            unknown_size_files: 0,
            copied_known_bytes: 0,
            copied_unknown_size_files: 0,
            started: Instant::now(),
            finished_at: None,
            cancel: CancelToken::new(),
            cancel_requested_at: None,
            #[cfg(test)]
            aggregate_recomputations: 0,
        };
        record.rebuild_items(approved.manifest());
        record
    }

    fn rebuild_items(&mut self, manifest: &TransferManifest) {
        self.items.clear();
        for file in &manifest.files {
            self.items.insert(
                file.relative_path.clone(),
                ItemState {
                    is_dir: false,
                    bytes: file.bytes,
                    status: file.status,
                },
            );
        }
        for directory in &manifest.empty_directories {
            self.items.insert(
                directory.relative_path.clone(),
                ItemState {
                    is_dir: true,
                    bytes: None,
                    status: directory.status,
                },
            );
        }
        self.recompute_aggregates();
    }

    /// Full scan, used only when the item set is (re)built.
    fn recompute_aggregates(&mut self) {
        #[cfg(test)]
        {
            self.aggregate_recomputations += 1;
        }
        let mut copied = 0;
        let mut skipped = 0;
        let mut failed = 0;
        let mut pending = 0;
        let mut known_total_bytes = 0_u64;
        let mut unknown_size_files = 0;
        let mut copied_known_bytes = 0_u64;
        let mut copied_unknown_size_files = 0;
        for item in self.items.values() {
            match item.status {
                CopyItemStatus::Copied => copied += 1,
                CopyItemStatus::Skipped => skipped += 1,
                CopyItemStatus::Failed => failed += 1,
                CopyItemStatus::Pending => pending += 1,
            }
            if item.is_dir {
                continue;
            }
            match item.bytes {
                Some(bytes) => {
                    known_total_bytes = known_total_bytes.saturating_add(bytes);
                    if item.status == CopyItemStatus::Copied {
                        copied_known_bytes = copied_known_bytes.saturating_add(bytes);
                    }
                }
                None => {
                    unknown_size_files += 1;
                    if item.status == CopyItemStatus::Copied {
                        copied_unknown_size_files += 1;
                    }
                }
            }
        }
        self.known_total_bytes = known_total_bytes;
        self.unknown_size_files = unknown_size_files;
        self.copied_known_bytes = copied_known_bytes;
        self.copied_unknown_size_files = copied_unknown_size_files;
        self.snapshot.copied = copied;
        self.snapshot.skipped = skipped;
        self.snapshot.failed = failed;
        self.snapshot.pending = pending;
        self.snapshot.bytes_total = (unknown_size_files == 0).then_some(known_total_bytes);
        self.snapshot.bytes_copied = (copied_unknown_size_files == 0).then_some(copied_known_bytes);
    }

    /// O(1) status update: counts and byte sums move with the one item, so a
    /// copy→verify pair on a 200k-file manifest does not rescan the manifest.
    fn update_item_status(&mut self, path: &str, status: CopyItemStatus) {
        let Some(item) = self.items.get(path) else {
            return;
        };
        let old = item.status;
        if old == status {
            return;
        }
        let (is_dir, bytes) = (item.is_dir, item.bytes);
        bump_status(&mut self.snapshot, old, false);
        bump_status(&mut self.snapshot, status, true);
        if !is_dir {
            match bytes {
                Some(bytes) => {
                    if old == CopyItemStatus::Copied {
                        self.copied_known_bytes = self.copied_known_bytes.saturating_sub(bytes);
                    }
                    if status == CopyItemStatus::Copied {
                        self.copied_known_bytes = self.copied_known_bytes.saturating_add(bytes);
                    }
                }
                None => {
                    if old == CopyItemStatus::Copied {
                        self.copied_unknown_size_files =
                            self.copied_unknown_size_files.saturating_sub(1);
                    }
                    if status == CopyItemStatus::Copied {
                        self.copied_unknown_size_files += 1;
                    }
                }
            }
        }
        if let Some(item) = self.items.get_mut(path) {
            item.status = status;
        }
        self.snapshot.bytes_total =
            (self.unknown_size_files == 0).then_some(self.known_total_bytes);
        self.snapshot.bytes_copied =
            (self.copied_unknown_size_files == 0).then_some(self.copied_known_bytes);
    }

    /// Applies one event; returns the final snapshot once the run is terminal.
    fn apply(&mut self, event: TaskEvent, now: Instant) -> Option<TaskSnapshot> {
        match event {
            TaskEvent::Phase(phase) => {
                self.snapshot.phase = Some(phase);
                self.snapshot.current_item = None;
            }
            TaskEvent::ItemStarted { path } => {
                self.snapshot.current_item = Some(path);
            }
            TaskEvent::ItemFinished { path, status } => {
                self.update_item_status(&path, status);
                if self.snapshot.current_item.as_deref() == Some(path.as_str()) {
                    self.snapshot.current_item = None;
                }
            }
            TaskEvent::Finished(outcome) => {
                let outcome = *outcome;
                self.finished_at = Some(now);
                self.snapshot.elapsed_secs = now.saturating_duration_since(self.started).as_secs();
                self.snapshot.state = TaskState::from(outcome.state);
                self.snapshot.phase = None;
                self.snapshot.current_item = None;
                self.snapshot.cancelling = false;
                self.snapshot.cancel_reap_ms = cancel_reap_ms(self.cancel_requested_at, now);
                self.snapshot.verification = outcome.verification_level();
                self.snapshot.checkpoint_failures = outcome.checkpoint_failures;
                // A `started` append fails before any remote call, so no item
                // is copied or failed. A terminal append fails after the run,
                // where copied/failed items are evidence that it did run.
                let any_remote_attempt =
                    outcome.manifest.files.iter().any(|file| {
                        matches!(file.status, CopyItemStatus::Copied | CopyItemStatus::Failed)
                    }) || outcome.manifest.empty_directories.iter().any(|directory| {
                        matches!(
                            directory.status,
                            CopyItemStatus::Copied | CopyItemStatus::Failed
                        )
                    });
                self.snapshot.journal_error = outcome
                    .journal_error
                    .as_ref()
                    .map(|failure| journal_error_message(failure, any_remote_attempt));
                self.snapshot.issues = outcome
                    .issues
                    .iter()
                    .map(|issue| TaskIssue {
                        path: issue.path.clone(),
                        message: issue_message(&issue.reason).to_owned(),
                    })
                    .collect();
                // The receipt is derived from the final manifest only. An
                // inconsistent manifest (for example completion with pending
                // items) yields no receipt instead of a stronger claim.
                let causes = failure_causes(&outcome.issues);
                self.snapshot.receipt = TransferReceipt::from_manifest(
                    outcome.run_id.clone(),
                    ReceiptState::from_transfer_state(outcome.state),
                    &outcome.manifest,
                    self.capabilities.hash,
                    &causes,
                )
                .ok();
                self.rebuild_items(&outcome.manifest);
                return Some(self.snapshot.clone());
            }
        }
        None
    }
}

fn bump_status(snapshot: &mut TaskSnapshot, status: CopyItemStatus, add: bool) {
    let counter = match status {
        CopyItemStatus::Copied => &mut snapshot.copied,
        CopyItemStatus::Skipped => &mut snapshot.skipped,
        CopyItemStatus::Failed => &mut snapshot.failed,
        CopyItemStatus::Pending => &mut snapshot.pending,
    };
    if add {
        *counter += 1;
    } else {
        *counter = counter.saturating_sub(1);
    }
}

enum TaskEvent {
    Phase(TransferPhase),
    ItemStarted {
        path: String,
    },
    ItemFinished {
        path: String,
        status: CopyItemStatus,
    },
    Finished(Box<TransferOutcome>),
}

struct ServiceEvent {
    task: TaskId,
    event: TaskEvent,
}

struct ServiceObserver {
    task: TaskId,
    sender: NotifySender<ServiceEvent>,
}

impl TransferObserver for ServiceObserver {
    fn phase(&self, phase: TransferPhase) {
        let _ = self.sender.send(ServiceEvent {
            task: self.task,
            event: TaskEvent::Phase(phase),
        });
    }

    fn item_started(&self, relative_path: &str, _is_dir: bool) {
        let _ = self.sender.send(ServiceEvent {
            task: self.task,
            event: TaskEvent::ItemStarted {
                path: relative_path.to_owned(),
            },
        });
    }

    fn item_finished(
        &self,
        relative_path: &str,
        status: CopyItemStatus,
        _verification: VerificationLevel,
    ) {
        let _ = self.sender.send(ServiceEvent {
            task: self.task,
            event: TaskEvent::ItemFinished {
                path: relative_path.to_owned(),
                status,
            },
        });
    }
}

/// Owns every copy task that was approved in this app session.
pub(crate) struct TransferService {
    journal: Option<Arc<TransferJournal>>,
    tasks: Vec<TaskRecord>,
    events: Receiver<ServiceEvent>,
    sender: NotifySender<ServiceEvent>,
    next_task: TaskId,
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
            events,
            sender: NotifySender::new(sender),
            next_task: 1,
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
    pub(crate) fn start_with_capabilities<B: RemoteBackend + Send + 'static>(
        &mut self,
        approved: ApprovedTransfer,
        backend: B,
        capabilities: Option<TransferCapabilities>,
    ) -> Result<TaskId, StartFailure> {
        let Some(journal) = self.journal.clone() else {
            return Err(StartFailure::NoJournal);
        };
        let id = self.next_task;
        self.next_task = self.next_task.wrapping_add(1);
        // Read the probed capability before the backend moves to the worker
        // thread. Only an explicitly observed SHA-256 can support that receipt.
        let capabilities =
            capabilities.unwrap_or_else(|| capability_snapshot(backend.capabilities()));
        let record = TaskRecord::begin(id, &approved, capabilities);
        let cancel = record.cancel.clone();
        self.tasks.push(record);
        let sender = self.sender.clone();
        let spawned = thread::Builder::new()
            .name(format!("olyvo-transfer-{id}"))
            .spawn(move || {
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
        if let Err(error) = spawned {
            if let Some(record) = self
                .tasks
                .iter_mut()
                .find(|record| record.snapshot.id == id)
            {
                record.snapshot.state = TaskState::Failed;
                record.snapshot.journal_error = Some(format!(
                    "{}（{error}）",
                    StartFailure::WorkerUnavailable.message()
                ));
            }
            return Err(StartFailure::WorkerUnavailable);
        }
        Ok(id)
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
                && let Some(snapshot) = record.apply(event.event, now)
            {
                report.finished.push(snapshot);
            }
        }
        for record in &mut self.tasks {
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

fn journal_error_message(failure: &JournalFailure, any_remote_attempt: bool) -> String {
    let hint = match failure.kind {
        std::io::ErrorKind::PermissionDenied => "请检查数据目录权限",
        _ => "请检查磁盘空间与数据目录权限",
    };
    if any_remote_attempt {
        format!(
            "本地传输记录写入失败。复制已经执行，已确认写入的文件保留在目标位置；重启后这条记录可能显示为中断。请核对目标位置（{hint}）。"
        )
    } else {
        format!(
            "本地传输记录写入失败，复制没有开始：没有向云端写入任何文件。请处理本地记录问题后重试（{hint}）。"
        )
    }
}

/// Maps a backend's explicitly observed capabilities into UI-safe evidence.
///
/// MD5 is a capability flag, never a receipt level; only SHA-256 can upgrade an
/// item beyond `verified — size`. Unknown values stay unsupported/hidden.
fn capability_snapshot(capabilities: olyvo_transfer::BackendCapabilities) -> TransferCapabilities {
    let hash = match capabilities.hash {
        HashKind::None => HashCapability::Unavailable,
        HashKind::Md5 => HashCapability::Md5Only,
        HashKind::Sha256 => HashCapability::Sha256,
    };
    TransferCapabilities {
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
        HashCapability::Unavailable => "未探测到哈希能力：仅按大小或存在性校验",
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

/// Typed causes for the items a receipt would show as failed.
///
/// `IssueReason` is what the engine observed; it never carries raw stderr. A
/// backend failure without a classifiable kind stays [`FailureCause::Unknown`]
/// rather than being guessed from detail text.
fn failure_causes(issues: &[olyvo_transfer::TransferIssue]) -> HashMap<String, FailureCause> {
    let mut causes = HashMap::new();
    for issue in issues {
        let cause = match &issue.reason {
            IssueReason::SizeMismatch { .. }
            | IssueReason::DestinationIsDirectory
            | IssueReason::DestinationIsFile
            | IssueReason::BlockedByFile => FailureCause::DestinationConflict,
            IssueReason::MissingAtDestination => FailureCause::NotFound,
            IssueReason::HashMismatch => FailureCause::Verification,
            IssueReason::BackendFailed { .. }
            | IssueReason::VerificationFailed { .. }
            | IssueReason::ItemFailed
            | IssueReason::NotAttempted => FailureCause::Unknown,
        };
        causes.insert(issue.path.clone(), cause);
    }
    causes
}

fn issue_message(reason: &IssueReason) -> &'static str {
    match reason {
        IssueReason::SizeMismatch { .. } => "目标已有同名但大小不同的项，未覆盖",
        IssueReason::DestinationIsDirectory => "目标位置已有同名文件夹",
        IssueReason::DestinationIsFile => "目标位置已有同名文件",
        IssueReason::BlockedByFile => "上级路径是文件，无法创建",
        IssueReason::MissingAtDestination => "复制后目标位置找不到该项",
        IssueReason::HashMismatch => "内容哈希不一致",
        IssueReason::BackendFailed { .. } => "rclone 未能完成该项",
        IssueReason::VerificationFailed { .. } => "校验未能完成",
        IssueReason::ItemFailed => "该项失败",
        IssueReason::NotAttempted => "未尝试（复制已取消或失败）",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_reap_time_is_measured_only_for_cancelled_runs() {
        let start = Instant::now();
        assert_eq!(
            cancel_reap_ms(None, start + Duration::from_millis(40)),
            None
        );
        assert_eq!(
            cancel_reap_ms(Some(start), start + Duration::from_millis(250)),
            Some(250)
        );
        // A terminal event that somehow precedes the request must not wrap.
        assert_eq!(
            cancel_reap_ms(Some(start + Duration::from_millis(10)), start),
            Some(0)
        );
    }
    use olyvo_domain::CloudEntry;
    use olyvo_transfer::{
        BackendCapabilities, BackendError, BackendErrorKind, CopyOutcome, DirectoryOutcome,
        RemoteObject,
    };
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::{
            Mutex,
            atomic::{AtomicU32, Ordering},
        },
        time::Duration,
    };

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "olyvo-transfer-service-{}-{name}-{unique}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn cloud(input: &str) -> CloudPath {
        CloudPath::parse(input).unwrap()
    }

    fn file_root(name: &str, bytes: Option<u64>) -> CopyPreviewItem {
        CopyPreviewItem {
            name: name.to_owned(),
            is_dir: false,
            bytes,
        }
    }

    fn folder_root(name: &str) -> CopyPreviewItem {
        CopyPreviewItem {
            name: name.to_owned(),
            is_dir: true,
            bytes: None,
        }
    }

    #[derive(Debug, Clone)]
    struct FakeObject {
        is_dir: bool,
        bytes: Option<u64>,
    }

    #[derive(Default)]
    struct FakeState {
        objects: BTreeMap<String, FakeObject>,
        copy_calls: Vec<String>,
        started: usize,
        reaped: usize,
        delay: Duration,
        fail_copy: Vec<String>,
        /// Paths whose copy call reports success but leaves no destination
        /// object, so verification reports the item missing.
        lost_copy: Vec<String>,
        hash: HashKind,
        hash_unavailable: Vec<String>,
    }

    /// A remote whose only mutation is a non-overwriting file copy.
    #[derive(Clone, Default)]
    struct FakeBackend {
        state: Arc<Mutex<FakeState>>,
    }

    impl FakeBackend {
        fn file(&self, path: &str, bytes: u64) {
            self.state.lock().unwrap().objects.insert(
                cloud(path).as_rclone_arg(),
                FakeObject {
                    is_dir: false,
                    bytes: Some(bytes),
                },
            );
        }

        /// A file whose size the backend cannot report.
        fn file_unknown_size(&self, path: &str) {
            self.state.lock().unwrap().objects.insert(
                cloud(path).as_rclone_arg(),
                FakeObject {
                    is_dir: false,
                    bytes: None,
                },
            );
        }

        fn dir(&self, path: &str) {
            self.state.lock().unwrap().objects.insert(
                cloud(path).as_rclone_arg(),
                FakeObject {
                    is_dir: true,
                    bytes: None,
                },
            );
        }

        fn set_delay(&self, delay: Duration) {
            self.state.lock().unwrap().delay = delay;
        }

        fn set_hash(&self, hash: HashKind) {
            self.state.lock().unwrap().hash = hash;
        }

        fn set_hash_unavailable(&self, path: &str) {
            self.state
                .lock()
                .unwrap()
                .hash_unavailable
                .push(cloud(path).as_rclone_arg());
        }

        fn lose_copy(&self, path: &str) {
            self.state
                .lock()
                .unwrap()
                .lost_copy
                .push(cloud(path).as_rclone_arg());
        }

        fn copy_calls(&self) -> Vec<String> {
            self.state.lock().unwrap().copy_calls.clone()
        }

        fn reaped(&self) -> usize {
            self.state.lock().unwrap().reaped
        }

        fn started(&self) -> usize {
            self.state.lock().unwrap().started
        }
    }

    impl RemoteBackend for FakeBackend {
        fn capabilities(&self) -> olyvo_transfer::BackendCapabilities {
            olyvo_transfer::BackendCapabilities {
                hash: self.state.lock().unwrap().hash,
                ..BackendCapabilities::default()
            }
        }

        fn list(
            &self,
            path: &CloudPath,
            cancel: &CancelToken,
        ) -> Result<Vec<CloudEntry>, BackendError> {
            if cancel.is_cancelled() {
                return Err(BackendError::cancelled());
            }
            let state = self.state.lock().unwrap();
            let base = path.as_rclone_arg();
            let prefix = if path.is_root() {
                format!("{}:", path.remote())
            } else {
                format!("{base}/")
            };
            let mut entries: BTreeMap<String, CloudEntry> = BTreeMap::new();
            for (key, object) in &state.objects {
                let Some(rest) = key.strip_prefix(&prefix) else {
                    continue;
                };
                if rest.is_empty() {
                    continue;
                }
                let (name, nested) = match rest.split_once('/') {
                    Some((name, _)) => (name, true),
                    None => (rest, false),
                };
                let is_dir = nested || object.is_dir;
                let entry = entries.entry(name.to_owned()).or_insert(CloudEntry {
                    name: name.to_owned(),
                    is_dir,
                    bytes: if is_dir { None } else { object.bytes },
                    mime_type: None,
                    modified_at: None,
                });
                if is_dir {
                    entry.is_dir = true;
                    entry.bytes = None;
                }
            }
            Ok(entries.into_values().collect())
        }

        fn stat(
            &self,
            path: &CloudPath,
            cancel: &CancelToken,
        ) -> Result<Option<RemoteObject>, BackendError> {
            if cancel.is_cancelled() {
                return Err(BackendError::cancelled());
            }
            Ok(self
                .state
                .lock()
                .unwrap()
                .objects
                .get(&path.as_rclone_arg())
                .map(|object| RemoteObject {
                    is_dir: object.is_dir,
                    bytes: object.bytes,
                }))
        }

        fn copy_file(
            &self,
            source: &CloudPath,
            destination: &CloudPath,
            cancel: &CancelToken,
        ) -> Result<CopyOutcome, BackendError> {
            let key = destination.as_rclone_arg();
            let (delay, fail) = {
                let mut state = self.state.lock().unwrap();
                state.started += 1;
                state.copy_calls.push(key.clone());
                (state.delay, state.fail_copy.contains(&key))
            };
            if fail {
                return Err(BackendError::failed("simulated failure"));
            }
            if self.state.lock().unwrap().lost_copy.contains(&key) {
                // Report a successful copy without leaving an object; the
                // verification pass must catch it.
                return Ok(CopyOutcome::Copied);
            }
            let mut remaining = delay;
            while remaining > Duration::ZERO {
                if cancel.is_cancelled() {
                    // Mirrors the adapter: the child is killed and reaped
                    // before the cancellation outcome is returned.
                    self.state.lock().unwrap().reaped += 1;
                    return Ok(CopyOutcome::Cancelled);
                }
                let step = remaining.min(Duration::from_millis(1));
                thread::sleep(step);
                remaining = remaining.saturating_sub(step);
            }
            if cancel.is_cancelled() {
                self.state.lock().unwrap().reaped += 1;
                return Ok(CopyOutcome::Cancelled);
            }
            let mut state = self.state.lock().unwrap();
            if state.objects.contains_key(&key) {
                return Ok(CopyOutcome::SkippedExisting);
            }
            let Some(source_object) = state.objects.get(&source.as_rclone_arg()).cloned() else {
                return Err(BackendError::new(
                    BackendErrorKind::NotFound,
                    "source missing",
                ));
            };
            state.objects.insert(
                key,
                FakeObject {
                    is_dir: false,
                    bytes: source_object.bytes,
                },
            );
            Ok(CopyOutcome::Copied)
        }

        fn ensure_directory(
            &self,
            path: &CloudPath,
            cancel: &CancelToken,
        ) -> Result<DirectoryOutcome, BackendError> {
            if cancel.is_cancelled() {
                return Ok(DirectoryOutcome::Cancelled);
            }
            let mut state = self.state.lock().unwrap();
            if let Some(object) = state.objects.get(&path.as_rclone_arg()) {
                return if object.is_dir {
                    Ok(DirectoryOutcome::Existing)
                } else {
                    Err(BackendError::failed("destination is a file"))
                };
            }
            state.objects.insert(
                path.as_rclone_arg(),
                FakeObject {
                    is_dir: true,
                    bytes: None,
                },
            );
            Ok(DirectoryOutcome::Created)
        }

        fn hash(
            &self,
            path: &CloudPath,
            cancel: &CancelToken,
        ) -> Result<Option<String>, BackendError> {
            if cancel.is_cancelled() {
                return Err(BackendError::cancelled());
            }
            let state = self.state.lock().unwrap();
            let unavailable = state.hash_unavailable.contains(&path.as_rclone_arg());
            Ok((state.hash != HashKind::None && !unavailable)
                .then(|| "fake-content-hash".to_owned()))
        }
    }

    fn service_with_journal(dir: &Path) -> TransferService {
        TransferService::with_journal(Some(Arc::new(TransferJournal::new(
            dir.join("transfers.jsonl"),
        ))))
    }

    fn run_until_terminal(service: &mut TransferService, timeout: Duration) -> TaskSnapshot {
        let deadline = Instant::now() + timeout;
        loop {
            let report = service.poll(Instant::now());
            if let Some(snapshot) = report.finished.into_iter().next() {
                return snapshot;
            }
            assert!(Instant::now() < deadline, "task did not finish in time");
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn approved_half_copied_folder(backend: &FakeBackend) -> ApprovedTransfer {
        // Source folder has two files; the destination already contains one of
        // them, so a retry must copy only the missing file.
        backend.dir("drive:folder");
        backend.file("drive:folder/a.txt", 5);
        backend.file("drive:folder/b.txt", 7);
        backend.dir("backup:folder");
        backend.file("backup:folder/a.txt", 5);
        let request = TransferRequest {
            source: cloud("drive:"),
            destination: cloud("backup:"),
            items: vec![folder_root("folder")],
        };
        plan_with_backend(backend, &request, &CancelToken::new())
            .unwrap()
            .approve()
    }

    /// Stand-in for the approval dialog: it owns only the unapproved plan and
    /// has no handle to a running task.
    struct ApprovalSurface {
        plan: Option<TransferPlan>,
    }

    impl ApprovalSurface {
        fn new(plan: TransferPlan) -> Self {
            Self { plan: Some(plan) }
        }

        fn approve(&mut self) -> ApprovedTransfer {
            self.plan
                .take()
                .expect("approval is offered once")
                .approve()
        }
    }

    #[test]
    fn a_running_task_finishes_after_its_approval_surface_is_dropped() {
        let dir = temp_dir("ownership");
        let mut service = service_with_journal(&dir);
        let backend = FakeBackend::default();
        backend.file("drive:a.txt", 5);
        backend.set_delay(Duration::from_millis(40));
        let request = TransferRequest {
            source: cloud("drive:"),
            destination: cloud("backup:"),
            items: vec![file_root("a.txt", Some(5))],
        };
        let plan = plan_with_backend(&backend, &request, &CancelToken::new()).unwrap();
        let run_id = plan.run_id().to_owned();

        // The dialog approves and is destroyed; the service keeps the task.
        let mut surface = ApprovalSurface::new(plan);
        let approved = surface.approve();
        let id = service.start(approved, backend.clone()).unwrap();
        drop(surface);
        assert_eq!(service.active_count(), 1);
        assert_eq!(service.task(id).unwrap().state, TaskState::Running);

        let snapshot = run_until_terminal(&mut service, Duration::from_secs(5));
        assert_eq!(snapshot.state, TaskState::Completed);
        assert_eq!(snapshot.copied, 1);
        assert_eq!(snapshot.done(), 1);
        assert_eq!(snapshot.total(), 1);
        assert_eq!(snapshot.bytes_copied, Some(5));
        assert_eq!(snapshot.verification, VerificationLevel::Size);
        assert_eq!(service.active_count(), 0);

        let loaded = service.history();
        assert_eq!(loaded.records.len(), 1);
        assert_eq!(loaded.records[0].id, run_id);
        assert_eq!(
            loaded.records[0].state,
            olyvo_domain::CopyRecordState::Completed
        );
        assert!(loaded.load_error.is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn progress_counts_each_resolved_item_once() {
        let dir = temp_dir("progress");
        let mut service = service_with_journal(&dir);
        let backend = FakeBackend::default();
        backend.file("drive:a.txt", 5);
        backend.file("drive:b.txt", 9);
        backend.set_delay(Duration::from_millis(20));
        let request = TransferRequest {
            source: cloud("drive:"),
            destination: cloud("backup:"),
            items: vec![file_root("a.txt", Some(5)), file_root("b.txt", Some(9))],
        };
        let approved = plan_with_backend(&backend, &request, &CancelToken::new())
            .unwrap()
            .approve();
        service.start(approved, backend.clone()).unwrap();

        // While the run is live the counts are monotonic and never exceed the
        // planned total; the copy→verify pair does not double-count.
        let mut seen = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let report = service.poll(Instant::now());
            let snapshot = service.tasks().next().unwrap().clone();
            seen.push((snapshot.done(), snapshot.total()));
            assert!(snapshot.done() <= snapshot.total());
            if let Some(finished) = report.finished.into_iter().next() {
                assert_eq!(finished.state, TaskState::Completed);
                assert_eq!(finished.done(), 2);
                assert_eq!(finished.copied, 2);
                assert_eq!(finished.bytes_copied, Some(14));
                break;
            }
            assert!(Instant::now() < deadline, "task did not finish in time");
            thread::sleep(Duration::from_millis(1));
        }
        let max_done = seen.iter().map(|(done, _)| *done).max().unwrap();
        assert_eq!(max_done, 2);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancel_is_reported_only_after_the_child_is_reaped() {
        let dir = temp_dir("cancel");
        let mut service = service_with_journal(&dir);
        let backend = FakeBackend::default();
        backend.file("drive:a.txt", 5);
        backend.set_delay(Duration::from_millis(50));
        let request = TransferRequest {
            source: cloud("drive:"),
            destination: cloud("backup:"),
            items: vec![file_root("a.txt", Some(5))],
        };
        let approved = plan_with_backend(&backend, &request, &CancelToken::new())
            .unwrap()
            .approve();
        let id = service.start(approved, backend.clone()).unwrap();

        // Wait until the copy is actually in flight.
        let deadline = Instant::now() + Duration::from_secs(5);
        while backend.started() == 0 {
            assert!(Instant::now() < deadline, "copy never started");
            service.poll(Instant::now());
            thread::sleep(Duration::from_millis(1));
        }
        assert!(service.cancel(id));
        assert!(service.task(id).unwrap().cancelling);
        assert_eq!(service.task(id).unwrap().state, TaskState::Running);

        let finished = run_until_terminal(&mut service, Duration::from_secs(5));
        // The fake only returns Cancelled after recording the reap.
        assert!(backend.reaped() >= 1);
        assert_eq!(finished.state, TaskState::Cancelled);
        assert_eq!(finished.copied, 0);
        assert_eq!(finished.pending, 1);
        assert!(!finished.cancelling);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn journal_failure_blocks_every_remote_write() {
        let dir = temp_dir("journal-blocked");
        // A file where the journal's parent must be makes the append fail.
        let blocker = dir.join("blocked");
        fs::write(&blocker, b"not a directory").unwrap();
        let mut service = TransferService::with_journal(Some(Arc::new(TransferJournal::new(
            blocker.join("transfers.jsonl"),
        ))));
        let backend = FakeBackend::default();
        backend.file("drive:a.txt", 5);
        let request = TransferRequest {
            source: cloud("drive:"),
            destination: cloud("backup:"),
            items: vec![file_root("a.txt", Some(5))],
        };
        let approved = plan_with_backend(&backend, &request, &CancelToken::new())
            .unwrap()
            .approve();
        service.start(approved, backend.clone()).unwrap();

        let finished = run_until_terminal(&mut service, Duration::from_secs(5));
        assert_eq!(finished.state, TaskState::Failed);
        let error = finished
            .journal_error
            .as_deref()
            .expect("journal error is surfaced");
        assert!(error.contains("复制没有开始"), "{error}");
        assert!(error.contains("没有向云端写入任何文件"), "{error}");
        assert!(!error.contains("复制已经执行"), "{error}");
        // The terminal snapshot carries both the receipt and the local failure.
        let receipt = finished.receipt().expect("terminal receipt");
        assert_eq!(receipt.summary().failed, 0);
        assert_eq!(receipt.summary().not_started, 1);
        assert!(
            finished.journal_failure_is_primary(),
            "a pre-write journal failure must suppress the provider-unknown fallback"
        );
        assert!(
            finished.retry_affordance(),
            "a pre-write journal failure can be retried after fixing local storage"
        );
        assert_eq!(finished.copied, 0);
        assert!(
            backend.copy_calls().is_empty(),
            "no remote write may happen without a local record"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn journal_failure_messages_distinguish_pre_write_and_terminal_failures() {
        let failure = JournalFailure {
            kind: std::io::ErrorKind::PermissionDenied,
            detail: "denied".to_owned(),
        };
        let before = journal_error_message(&failure, false);
        assert!(before.contains("复制没有开始"), "{before}");
        assert!(before.contains("没有向云端写入任何文件"), "{before}");
        assert!(before.contains("数据目录权限"), "{before}");
        assert!(!before.contains("复制已经执行"), "{before}");

        let after = journal_error_message(&failure, true);
        assert!(after.contains("复制已经执行"), "{after}");
        assert!(after.contains("已确认写入"), "{after}");
        assert!(after.contains("核对目标位置"), "{after}");
        assert!(!after.contains("复制没有开始"), "{after}");
    }

    #[test]
    fn missing_journal_refuses_to_start() {
        let mut service = TransferService::with_journal(None);
        let backend = FakeBackend::default();
        backend.file("drive:a.txt", 5);
        let request = TransferRequest {
            source: cloud("drive:"),
            destination: cloud("backup:"),
            items: vec![file_root("a.txt", Some(5))],
        };
        let approved = plan_with_backend(&backend, &request, &CancelToken::new())
            .unwrap()
            .approve();
        assert_eq!(
            service.start(approved, backend.clone()),
            Err(StartFailure::NoJournal)
        );
        assert_eq!(service.active_count(), 0);
        assert!(backend.copy_calls().is_empty());
    }

    #[test]
    fn a_half_copied_folder_retries_only_the_missing_file() {
        let backend = FakeBackend::default();
        let approved = approved_half_copied_folder(&backend);
        let manifest = approved.manifest();
        assert_eq!(manifest.files.len(), 2);
        let skipped: Vec<&str> = manifest.conflicts();
        assert_eq!(skipped, vec!["folder/a.txt"]);
        let pending: Vec<&str> = manifest
            .files
            .iter()
            .filter(|file| file.status == CopyItemStatus::Pending)
            .map(|file| file.relative_path.as_str())
            .collect();
        assert_eq!(pending, vec!["folder/b.txt"]);

        let dir = temp_dir("retry");
        let mut service = service_with_journal(&dir);
        service.start(approved, backend.clone()).unwrap();
        let finished = run_until_terminal(&mut service, Duration::from_secs(5));
        assert_eq!(finished.state, TaskState::Completed);
        assert_eq!(finished.skipped, 1);
        assert_eq!(finished.copied, 1);
        assert_eq!(backend.copy_calls(), vec!["backup:folder/b.txt".to_owned()]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn elapsed_updates_at_least_once_per_second_without_faking_progress() {
        let dir = temp_dir("heartbeat");
        let mut service = service_with_journal(&dir);
        let backend = FakeBackend::default();
        backend.file("drive:a.txt", 5);
        backend.set_delay(Duration::from_millis(1_200));
        let request = TransferRequest {
            source: cloud("drive:"),
            destination: cloud("backup:"),
            items: vec![file_root("a.txt", Some(5))],
        };
        let approved = plan_with_backend(&backend, &request, &CancelToken::new())
            .unwrap()
            .approve();
        service.start(approved, backend.clone()).unwrap();

        let mut observed_elapsed = 0;
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(1_150) {
            let report = service.poll(Instant::now());
            let snapshot = service.tasks().next().unwrap();
            assert_eq!(snapshot.state, TaskState::Running);
            assert_eq!(snapshot.done(), 0, "no item finished yet");
            if snapshot.elapsed_secs >= 1 {
                observed_elapsed = snapshot.elapsed_secs;
                assert!(report.changed);
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(
            observed_elapsed >= 1,
            "elapsed time must advance while a large item copies"
        );

        let finished = run_until_terminal(&mut service, Duration::from_secs(5));
        assert_eq!(finished.state, TaskState::Completed);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_sizes_stay_unknown_before_and_after_the_copy() {
        let dir = temp_dir("unknown-size");
        let mut service = service_with_journal(&dir);
        let backend = FakeBackend::default();
        // The backend genuinely cannot report this file's size.
        backend.file_unknown_size("drive:a.txt");
        let request = TransferRequest {
            source: cloud("drive:"),
            destination: cloud("backup:"),
            items: vec![file_root("a.txt", None)],
        };
        let approved = plan_with_backend(&backend, &request, &CancelToken::new())
            .unwrap()
            .approve();
        let record = TaskRecord::begin(1, &approved, TransferCapabilities::default());
        assert_eq!(record.snapshot.bytes_total, None);
        assert_eq!(record.snapshot.bytes_copied, Some(0));
        assert_eq!(record.snapshot.bytes_label(), "大小未知");

        service.start(approved, backend.clone()).unwrap();
        let finished = run_until_terminal(&mut service, Duration::from_secs(5));
        assert_eq!(finished.state, TaskState::Completed);
        assert_eq!(finished.copied, 1);
        assert_eq!(finished.bytes_total, None);
        assert_eq!(finished.bytes_copied, None);
        assert_eq!(finished.bytes_label(), "大小未知");
        assert_eq!(finished.verification, VerificationLevel::Presence);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn large_manifest_item_events_do_not_rescan_the_manifest() {
        let backend = FakeBackend::default();
        backend.dir("drive:folder");
        const FILES: usize = 2_000;
        let mut total = 0_u64;
        for index in 0..FILES {
            let bytes = (index as u64) + 1;
            total += bytes;
            backend.file(&format!("drive:folder/f{index:05}.txt"), bytes);
        }
        let request = TransferRequest {
            source: cloud("drive:"),
            destination: cloud("backup:"),
            items: vec![folder_root("folder")],
        };
        let approved = plan_with_backend(&backend, &request, &CancelToken::new())
            .unwrap()
            .approve();
        let mut record = TaskRecord::begin(1, &approved, TransferCapabilities::default());
        assert_eq!(record.snapshot.pending, FILES);
        let recomputations = record.aggregate_recomputations;

        for index in 0..FILES {
            let path = format!("folder/f{index:05}.txt");
            record.apply(
                TaskEvent::ItemFinished {
                    path,
                    status: CopyItemStatus::Copied,
                },
                Instant::now(),
            );
        }
        // The verify pass reports the same items again: counts must not move
        // and the manifest must not be scanned again.
        for index in 0..FILES {
            let path = format!("folder/f{index:05}.txt");
            record.apply(
                TaskEvent::ItemFinished {
                    path,
                    status: CopyItemStatus::Copied,
                },
                Instant::now(),
            );
        }
        assert_eq!(
            record.aggregate_recomputations, recomputations,
            "item events must update aggregates in O(1), never rescan the manifest"
        );
        assert_eq!(record.snapshot.copied, FILES);
        assert_eq!(record.snapshot.pending, 0);
        assert_eq!(record.snapshot.bytes_total, Some(total));
        assert_eq!(record.snapshot.bytes_copied, Some(total));
    }

    #[test]
    fn dropping_the_service_requests_cancellation_and_reaps_best_effort() {
        let dir = temp_dir("drop");
        let journal_path = dir.join("transfers.jsonl");
        let mut service = service_with_journal(&dir);
        let backend = FakeBackend::default();
        backend.file("drive:a.txt", 5);
        backend.set_delay(Duration::from_millis(1_500));
        let request = TransferRequest {
            source: cloud("drive:"),
            destination: cloud("backup:"),
            items: vec![file_root("a.txt", Some(5))],
        };
        let approved = plan_with_backend(&backend, &request, &CancelToken::new())
            .unwrap()
            .approve();
        service.start(approved, backend.clone()).unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        while backend.started() == 0 {
            assert!(Instant::now() < deadline, "copy never started");
            service.poll(Instant::now());
            thread::sleep(Duration::from_millis(1));
        }

        // Drop is best effort: it sets the token; the worker still observes it,
        // kills/reaps and journals the cancelled outcome on its own thread.
        drop(service);
        let deadline = Instant::now() + Duration::from_secs(3);
        while backend.reaped() == 0 {
            assert!(
                Instant::now() < deadline,
                "the worker did not observe the drop-time cancellation"
            );
            thread::sleep(Duration::from_millis(5));
        }
        thread::sleep(Duration::from_millis(100));
        let records = TransferJournal::new(&journal_path)
            .load()
            .unwrap()
            .records();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].state, olyvo_domain::CopyRecordState::Cancelled);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan_failures_are_actionable_and_never_include_backend_detail() {
        let failure = PlanFailure::from(PlanError::Domain(DomainError::SameSourceAndDestination));
        assert!(failure.message().contains("同一个位置"));
        let failure = PlanFailure::from(PlanError::Backend(BackendError::failed(
            "raw stderr with a token",
        )));
        assert!(!failure.message().contains("raw stderr"));
        assert!(failure.message().contains("rclone"));
        assert_eq!(PlanFailure::Cancelled.message(), "已取消读取，未开始复制。");
    }

    #[test]
    fn history_reports_missing_journal_instead_of_empty_success() {
        let history = TransferHistory::load(None);
        assert!(history.load_error.is_some());
        assert!(history.records.is_empty());
    }

    #[test]
    fn capability_snapshot_maps_explicit_values_and_conservative_defaults() {
        let default = capability_snapshot(olyvo_transfer::BackendCapabilities::default());
        assert_eq!(default.hash, HashCapability::Unavailable);
        assert_eq!(default.server_side_copy, CapabilityAvailability::Unknown);
        assert_eq!(default.case_sensitivity, None);
        assert_eq!(default.mod_time, CapabilityAvailability::Unknown);
        assert_eq!(default.versioning, CapabilityAvailability::Unknown);

        let probed = capability_snapshot(olyvo_transfer::BackendCapabilities {
            hash: HashKind::Md5,
            server_side_copy: CapabilityAvailability::Supported,
            case_sensitivity: Some(CaseSensitivity::Sensitive),
            mod_time: CapabilityAvailability::Unsupported,
            versioning: CapabilityAvailability::Supported,
        });
        assert_eq!(probed.hash, HashCapability::Md5Only);
        assert_eq!(probed.server_side_copy, CapabilityAvailability::Supported);
        assert_eq!(probed.case_sensitivity, Some(CaseSensitivity::Sensitive));
        assert_eq!(probed.mod_time, CapabilityAvailability::Unsupported);
        assert_eq!(probed.versioning, CapabilityAvailability::Supported);

        let backend = FakeBackend::default();
        backend.file("drive:a.txt", 5);
        let request = TransferRequest {
            source: cloud("drive:"),
            destination: cloud("backup:"),
            items: vec![file_root("a.txt", Some(5))],
        };
        let approved = plan_with_backend(&backend, &request, &CancelToken::new())
            .unwrap()
            .approve();
        let record = TaskRecord::begin(1, &approved, probed);
        let note = record.snapshot.capability_note();
        assert!(note.contains("MD5"), "{note}");
        assert!(!note.contains("已校验内容哈希"), "{note}");
        assert!(!note.contains("已探测 SHA-256"), "{note}");
        assert!(note.contains("支持服务端复制（仅提示"), "{note}");
        assert!(note.contains("区分大小写"), "{note}");
        assert!(note.contains("不支持修改时间"), "{note}");
        assert!(note.contains("支持版本历史"), "{note}");
    }

    #[test]
    fn status_labels_are_stable() {
        assert_eq!(TaskState::Running.label(), "进行中");
        assert_eq!(TaskState::Completed.label(), "已完成");
        assert_eq!(TaskState::Failed.label(), "未完成");
        assert_eq!(TaskState::Cancelled.label(), "已取消");
        assert!(TaskState::Completed.is_terminal());
        assert!(!TaskState::Running.is_terminal());
    }

    #[test]
    fn sha256_receipts_require_an_advertised_capability() {
        let dir = temp_dir("receipt-sha");
        let mut service = service_with_journal(&dir);
        let backend = FakeBackend::default();
        backend.set_hash(HashKind::Sha256);
        backend.file("drive:a.txt", 5);
        let request = TransferRequest {
            source: cloud("drive:"),
            destination: cloud("backup:"),
            items: vec![file_root("a.txt", Some(5))],
        };
        let approved = plan_with_backend(&backend, &request, &CancelToken::new())
            .unwrap()
            .approve();
        service.start(approved, backend.clone()).unwrap();
        let finished = run_until_terminal(&mut service, Duration::from_secs(5));

        assert_eq!(finished.verification, VerificationLevel::Hash);
        assert_eq!(finished.verification_label(), "已校验内容哈希");
        let receipt = finished.receipt().expect("terminal receipt");
        assert_eq!(receipt.hash_capability(), HashCapability::Sha256);
        assert_eq!(
            receipt.items()[0].status(),
            olyvo_domain::ReceiptStatus::VerifiedSha256
        );
        assert_eq!(receipt.items()[0].status().label(), "verified — SHA-256");
        assert!(receipt.is_complete());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_sha256_capability_alone_never_produces_a_hash_receipt() {
        let dir = temp_dir("receipt-sha-unavailable");
        let mut service = service_with_journal(&dir);
        let backend = FakeBackend::default();
        backend.set_hash(HashKind::Sha256);
        backend.file("drive:a.txt", 5);
        // The destination provider still advertises SHA-256, but this item's
        // actual hash read failed, so only size evidence may appear.
        backend.set_hash_unavailable("backup:a.txt");
        let request = TransferRequest {
            source: cloud("drive:"),
            destination: cloud("backup:"),
            items: vec![file_root("a.txt", Some(5))],
        };
        let approved = plan_with_backend(&backend, &request, &CancelToken::new())
            .unwrap()
            .approve();
        service.start(approved, backend.clone()).unwrap();
        let finished = run_until_terminal(&mut service, Duration::from_secs(5));

        let receipt = finished.receipt().expect("terminal receipt");
        assert_eq!(receipt.hash_capability(), HashCapability::Sha256);
        assert_eq!(finished.verification, VerificationLevel::Size);
        assert_eq!(finished.verification_label(), "已校验大小");
        assert_eq!(
            receipt.items()[0].status(),
            olyvo_domain::ReceiptStatus::VerifiedSize
        );
        assert!(
            receipt
                .items()
                .iter()
                .all(|item| item.status() != olyvo_domain::ReceiptStatus::VerifiedSha256)
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_size_only_backend_never_claims_a_hash_receipt() {
        let dir = temp_dir("receipt-size");
        let mut service = service_with_journal(&dir);
        let backend = FakeBackend::default();
        // Deliberately no hash capability: MD5-only and hash-less backends
        // must not produce a SHA-256 claim.
        backend.set_hash(HashKind::Md5);
        backend.file("drive:a.txt", 5);
        let request = TransferRequest {
            source: cloud("drive:"),
            destination: cloud("backup:"),
            items: vec![file_root("a.txt", Some(5))],
        };
        let approved = plan_with_backend(&backend, &request, &CancelToken::new())
            .unwrap()
            .approve();
        service.start(approved, backend.clone()).unwrap();
        let finished = run_until_terminal(&mut service, Duration::from_secs(5));

        let receipt = finished.receipt().expect("terminal receipt");
        assert_eq!(receipt.hash_capability(), HashCapability::Md5Only);
        // The engine observed `Hash` because MD5 is a non-None hash kind, but
        // the task-level label must follow the receipt capability: MD5 is not
        // a content-verification level, so it reads size verification.
        assert_eq!(finished.verification, VerificationLevel::Hash);
        assert_eq!(finished.verification_label(), "已校验大小");
        assert!(!finished.verification_label().contains("内容哈希"));
        assert_eq!(
            receipt.items()[0].status(),
            olyvo_domain::ReceiptStatus::VerifiedSize
        );
        assert!(receipt.items()[0].status().is_verified());
        assert!(
            receipt
                .items()
                .iter()
                .all(|item| { item.status() != olyvo_domain::ReceiptStatus::VerifiedSha256 })
        );
        assert!(receipt.is_complete());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn terminal_receipt_separates_copied_skipped_and_failed_items() {
        let dir = temp_dir("receipt-mixed");
        let mut service = service_with_journal(&dir);
        let backend = FakeBackend::default();
        backend.dir("drive:folder");
        backend.file("drive:folder/a.txt", 5);
        backend.file("drive:folder/b.txt", 7);
        backend.file("drive:folder/c.txt", 9);
        backend.dir("backup:folder");
        // a.txt already exists at the destination and is skipped, never
        // overwritten; b.txt reports success but leaves no object, so
        // verification must fail it; c.txt copies and verifies by size.
        backend.file("backup:folder/a.txt", 5);
        backend.lose_copy("backup:folder/b.txt");
        let request = TransferRequest {
            source: cloud("drive:"),
            destination: cloud("backup:"),
            items: vec![folder_root("folder")],
        };
        let approved = plan_with_backend(&backend, &request, &CancelToken::new())
            .unwrap()
            .approve();
        service.start(approved, backend.clone()).unwrap();
        let finished = run_until_terminal(&mut service, Duration::from_secs(5));

        assert_eq!(finished.state, TaskState::Failed);
        let receipt = finished.receipt().expect("terminal receipt");
        assert_eq!(receipt.state(), ReceiptState::Failed);
        assert_eq!(
            receipt.items()[0].status(),
            olyvo_domain::ReceiptStatus::SkippedSameName
        );
        let failed = receipt.failed_items().next().unwrap();
        assert_eq!(failed.relative_path(), "folder/b.txt");
        assert_eq!(failed.cause(), Some(FailureCause::NotFound));
        assert_eq!(
            receipt
                .items()
                .iter()
                .find(|item| item.relative_path() == "folder/c.txt")
                .unwrap()
                .status(),
            olyvo_domain::ReceiptStatus::VerifiedSize
        );
        assert!(!receipt.is_complete());
        // Partial artifacts are the confirmed writes only: the skipped and
        // failed items are not artifacts of this run.
        let artifacts: Vec<&str> = receipt
            .partial_artifacts()
            .files()
            .map(|item| item.relative_path())
            .collect();
        assert_eq!(artifacts, vec!["folder/c.txt"]);
        let template = receipt.error_template().expect("failed run template");
        assert!(
            !finished.retry_affordance(),
            "NotFound maps to Refresh, so retry is not the primary action"
        );
        assert_eq!(template.cause, FailureCause::NotFound);
        assert_eq!(template.preserved.failed, 1);
        assert_eq!(template.preserved.skipped, 1);
        assert_eq!(template.preserved.verified_size, 1);
        assert!(
            finished
                .issues
                .iter()
                .any(|issue| issue.path == "folder/b.txt")
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_directories_are_created_and_receipted_as_unverified() {
        let dir = temp_dir("receipt-empty-dir");
        let mut service = service_with_journal(&dir);
        let backend = FakeBackend::default();
        backend.dir("drive:empty");
        let request = TransferRequest {
            source: cloud("drive:"),
            destination: cloud("backup:"),
            items: vec![folder_root("empty")],
        };
        let approved = plan_with_backend(&backend, &request, &CancelToken::new())
            .unwrap()
            .approve();
        assert_eq!(approved.manifest().empty_directories.len(), 1);
        service.start(approved, backend.clone()).unwrap();
        let finished = run_until_terminal(&mut service, Duration::from_secs(5));

        assert_eq!(finished.state, TaskState::Completed);
        let receipt = finished.receipt().expect("terminal receipt");
        let directory = receipt.items().iter().find(|item| item.is_dir()).unwrap();
        assert_eq!(
            directory.status(),
            olyvo_domain::ReceiptStatus::CopiedUnverified
        );
        // A directory has no content to verify; it must never be shown as a
        // size or hash verification.
        assert!(!directory.status().is_verified());
        assert!(!finished.retryable());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_sizes_never_claim_size_verification_in_the_receipt() {
        let dir = temp_dir("receipt-unknown-size");
        let mut service = service_with_journal(&dir);
        let backend = FakeBackend::default();
        backend.file_unknown_size("drive:a.txt");
        let request = TransferRequest {
            source: cloud("drive:"),
            destination: cloud("backup:"),
            items: vec![file_root("a.txt", None)],
        };
        let approved = plan_with_backend(&backend, &request, &CancelToken::new())
            .unwrap()
            .approve();
        service.start(approved, backend.clone()).unwrap();
        let finished = run_until_terminal(&mut service, Duration::from_secs(5));

        let receipt = finished.receipt().expect("terminal receipt");
        assert_eq!(
            receipt.items()[0].status(),
            olyvo_domain::ReceiptStatus::CopiedUnverified
        );
        assert_eq!(receipt.summary().verified(), 0);
        assert_eq!(receipt.summary().copied_unverified, 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    fn mock_plan_rclone_script(
        name: &str,
        probe_features_json: Option<&str>,
    ) -> (RcloneClient, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir(name);
        let path = dir.join("rclone");
        let script = match probe_features_json {
            Some(features) => format!(
                r#"#!/bin/sh
case "$*" in
    *"backend features"*)
        cat <<'OLYVO_JSON'
{features}
OLYVO_JSON
        exit 0
        ;;
    *"lsjson"*drive:*)
        cat <<'OLYVO_JSON'
[{{"Path":"a.txt","Name":"a.txt","Size":5,"IsDir":false,"ModTime":"2026-11-16T12:00:00Z"}}]
OLYVO_JSON
        exit 0
        ;;
    *"lsjson"*backup:*)
        echo '[]'
        exit 0
        ;;
    *)
        exit 1
        ;;
esac
"#
            ),
            None => r#"#!/bin/sh
case "$*" in
    *"backend features"*)
        echo "simulated probe failure" >&2
        exit 1
        ;;
    *"lsjson"*drive:*)
        cat <<'OLYVO_JSON'
[{"Path":"a.txt","Name":"a.txt","Size":5,"IsDir":false,"ModTime":"2026-11-16T12:00:00Z"}]
OLYVO_JSON
        exit 0
        ;;
    *"lsjson"*backup:*)
        echo '[]'
        exit 0
        ;;
    *)
        exit 1
        ;;
esac
"#
            .to_string(),
        };
        fs::write(&path, script).unwrap();
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&path, permissions).unwrap();
        (RcloneClient::with_executable(path), dir)
    }

    #[cfg(unix)]
    #[test]
    fn successful_capability_probe_feeds_through_to_plan_outcome() {
        let (client, dir) = mock_plan_rclone_script(
            "probe-success",
            Some(
                r#"{"Hashes":["md5","sha256"],"Precision":1,"Features":{"Copy":true,"CaseInsensitive":false,"Versioning":true}}"#,
            ),
        );
        let request = TransferRequest {
            source: cloud("drive:"),
            destination: cloud("backup:"),
            items: vec![file_root("a.txt", Some(5))],
        };
        let outcome = plan_remote_with_client(client, &request, &CancelToken::new())
            .expect("plan should succeed");

        assert_eq!(outcome.capabilities.hash, HashCapability::Sha256);
        assert_eq!(
            outcome.capabilities.server_side_copy,
            CapabilityAvailability::Supported
        );
        assert_eq!(
            outcome.capabilities.case_sensitivity,
            Some(CaseSensitivity::Sensitive)
        );
        assert_eq!(
            outcome.capabilities.mod_time,
            CapabilityAvailability::Supported
        );
        assert_eq!(
            outcome.capabilities.versioning,
            CapabilityAvailability::Supported
        );
        assert_eq!(outcome.plan.manifest().file_count(), 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn failed_capability_probe_falls_back_safely_to_conservative_defaults() {
        let (client, dir) = mock_plan_rclone_script("probe-failed", None);
        let request = TransferRequest {
            source: cloud("drive:"),
            destination: cloud("backup:"),
            items: vec![file_root("a.txt", Some(5))],
        };
        let outcome = plan_remote_with_client(client, &request, &CancelToken::new())
            .expect("plan should succeed despite probe failure");

        assert_eq!(outcome.capabilities.hash, HashCapability::Unavailable);
        assert_eq!(
            outcome.capabilities.server_side_copy,
            CapabilityAvailability::Unknown
        );
        assert_eq!(outcome.capabilities.case_sensitivity, None);
        assert_eq!(
            outcome.capabilities.mod_time,
            CapabilityAvailability::Unknown
        );
        assert_eq!(
            outcome.capabilities.versioning,
            CapabilityAvailability::Unknown
        );
        assert_eq!(outcome.plan.manifest().file_count(), 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn pre_cancelled_plan_remote_returns_cancelled_without_probing() {
        let (client, dir) = mock_plan_rclone_script("probe-cancelled", None);
        let request = TransferRequest {
            source: cloud("drive:"),
            destination: cloud("backup:"),
            items: vec![file_root("a.txt", Some(5))],
        };
        let cancel = CancelToken::new();
        cancel.cancel();
        let result = plan_remote_with_client(client, &request, &cancel);
        assert_eq!(result.err(), Some(PlanFailure::Cancelled));

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn disabled_capability_probe_keeps_conservative_defaults() {
        let (client, dir) = mock_plan_rclone_script(
            "probe-disabled",
            Some(
                r#"{"Hashes":["sha256"],"Precision":1,"Features":{"Copy":true,"Versioning":true}}"#,
            ),
        );
        let request = TransferRequest {
            source: cloud("drive:"),
            destination: cloud("backup:"),
            items: vec![file_root("a.txt", Some(5))],
        };
        let outcome = plan_remote_with_options(
            client,
            &request,
            CapabilityProbeConfig {
                enabled: false,
                timeout: Duration::from_secs(2),
            },
            &CancelToken::new(),
        )
        .expect("plan remote should succeed with disabled probe");
        assert_eq!(outcome.capabilities.hash, HashCapability::Unavailable);
        assert_eq!(
            outcome.capabilities.server_side_copy,
            CapabilityAvailability::Unknown
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn receipts_generated_from_planned_outcomes_reflect_capabilities() {
        let dir = temp_dir("receipt-planned-probed");
        let mut service = service_with_journal(&dir);

        // 1. Probed SHA-256 capability from plan outcome yields SHA-256 verified receipt
        let (probed_client, probed_script_dir) = mock_plan_rclone_script(
            "receipt-plan-sha",
            Some(
                r#"{"Hashes":["sha256"],"Precision":1,"Features":{"Copy":true,"CaseInsensitive":true,"Versioning":true}}"#,
            ),
        );
        let request = TransferRequest {
            source: cloud("drive:"),
            destination: cloud("backup:"),
            items: vec![file_root("a.txt", Some(5))],
        };
        let outcome_probed = plan_remote_with_client(probed_client, &request, &CancelToken::new())
            .expect("plan remote should succeed");
        assert_eq!(outcome_probed.capabilities.hash, HashCapability::Sha256);

        let backend = FakeBackend::default();
        backend.set_hash(HashKind::Sha256);
        backend.file("drive:a.txt", 5);

        let approved_probed = outcome_probed.plan.approve();
        service
            .start_with_capabilities(
                approved_probed,
                backend.clone(),
                Some(outcome_probed.capabilities),
            )
            .unwrap();
        let finished_probed = run_until_terminal(&mut service, Duration::from_secs(5));

        assert_eq!(finished_probed.state, TaskState::Completed);
        assert_eq!(finished_probed.verification, VerificationLevel::Hash);
        assert_eq!(finished_probed.verification_label(), "已校验内容哈希");
        let receipt_probed = finished_probed.receipt().expect("probed terminal receipt");
        assert_eq!(receipt_probed.hash_capability(), HashCapability::Sha256);
        assert_eq!(
            receipt_probed.items()[0].status(),
            olyvo_domain::ReceiptStatus::VerifiedSha256
        );
        assert!(receipt_probed.is_complete());

        // 2. Fallback outcome (probed failed) yields Size-only verified receipt
        let (fallback_client, fallback_script_dir) =
            mock_plan_rclone_script("receipt-plan-fallback", None);
        let outcome_fallback =
            plan_remote_with_client(fallback_client, &request, &CancelToken::new())
                .expect("plan remote fallback should succeed");
        assert_eq!(
            outcome_fallback.capabilities.hash,
            HashCapability::Unavailable
        );

        let fallback_backend = FakeBackend::default();
        fallback_backend.file("drive:a.txt", 5);

        let approved_fallback = outcome_fallback.plan.approve();
        service
            .start_with_capabilities(
                approved_fallback,
                fallback_backend,
                Some(outcome_fallback.capabilities),
            )
            .unwrap();
        let finished_fallback = run_until_terminal(&mut service, Duration::from_secs(5));

        assert_eq!(finished_fallback.state, TaskState::Completed);
        assert_eq!(finished_fallback.verification, VerificationLevel::Size);
        assert_eq!(finished_fallback.verification_label(), "已校验大小");
        let receipt_fallback = finished_fallback
            .receipt()
            .expect("fallback terminal receipt");
        assert_eq!(
            receipt_fallback.hash_capability(),
            HashCapability::Unavailable
        );
        assert_eq!(
            receipt_fallback.items()[0].status(),
            olyvo_domain::ReceiptStatus::VerifiedSize
        );
        assert!(receipt_fallback.is_complete());

        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&probed_script_dir);
        let _ = fs::remove_dir_all(&fallback_script_dir);
    }

    #[test]
    fn notifier_signal_wakes_on_transfer_worker_events() {
        use crate::async_signal::AsyncSignal;
        use std::{
            future::Future,
            pin::Pin,
            task::{Context, Poll, RawWaker, RawWakerVTable, Waker},
        };

        fn noop_waker() -> Waker {
            unsafe fn clone(data: *const ()) -> RawWaker {
                RawWaker::new(data, &VTABLE)
            }
            unsafe fn wake(_data: *const ()) {}
            static VTABLE: RawWakerVTable = RawWakerVTable::new(clone, wake, wake, wake);
            unsafe { Waker::from_raw(RawWaker::new(std::ptr::null(), &VTABLE)) }
        }

        let dir = temp_dir("notifier-signal");
        let journal = Arc::new(TransferJournal::new(dir.join("transfers.jsonl")));
        let mut service = TransferService::with_journal(Some(journal));
        let (sig_tx, mut sig_rx) = AsyncSignal::pair();
        service.set_notifier(sig_tx);

        let waker = noop_waker();
        let mut cx = Context::from_waker(&waker);
        {
            let mut fut = sig_rx.notified();
            assert_eq!(Pin::new(&mut fut).poll(&mut cx), Poll::Pending);
        }

        let backend = FakeBackend::default();
        backend.file("drive:a.txt", 4);
        let plan = plan_with_backend(
            &backend,
            &TransferRequest {
                source: cloud("drive:"),
                destination: cloud("backup:"),
                items: vec![file_root("a.txt", Some(4))],
            },
            &CancelToken::new(),
        )
        .unwrap();

        service.start(plan.approve(), backend).unwrap();
        let finished = run_until_terminal(&mut service, Duration::from_secs(5));
        assert_eq!(finished.state, TaskState::Completed);

        let mut fut = sig_rx.notified();
        assert_eq!(Pin::new(&mut fut).poll(&mut cx), Poll::Ready(()));
        let _ = fs::remove_dir_all(&dir);
    }
}
