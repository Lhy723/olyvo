//! Application-owned upload service (ADR-0018).
//!
//! The service owns every approved local-to-remote upload: the queue, the
//! worker threads, per-file progress, cancellation and the durable audit. No
//! view runs an upload or holds a child process; a view plans a folder, shows
//! the approval summary and hands an [`UploadApproval`] to [`UploadService`].
//!
//! Safety rules enforced here:
//!
//! - Only `copyto --ignore-existing` (and `mkdir` for planned empty folders)
//!   reaches the adapter. A same-name destination object is detected by a
//!   read-only listing and reported as `Skipped`, never overwritten.
//! - The audit `JobStarted` record is written and fsynced before the first
//!   remote write (including `mkdir`). If it cannot be written, the job ends
//!   `Failed` with zero backend calls.
//! - A successful child exit is not completion: each uploaded file is
//!   confirmed by a fresh destination listing (and size when both sides know
//!   it). Unconfirmed files are `Failed`.
//! - Cancellation is a request; the job reports `Cancelled` only after the
//!   adapter killed and reaped the child.
//! - Retry never reuses an old approval: a new [`UploadApproval`] covering only
//!   failed/cancelled entries must be supplied.

use crate::{
    infra::async_signal::{NotifySender, SignalSender},
    models::upload_model::{
        MAX_UPLOAD_DEPTH, MAX_UPLOAD_FILES, UploadApproval, UploadApprovalSummary, UploadCounts,
        UploadDirectoryEntry, UploadFileEntry, UploadFileStatus, UploadJobId, UploadJobStatus,
        UploadManifest, is_safe_relative_path,
    },
};
use olyvo_domain::{CloudEntry, CloudPath};
use olyvo_rclone::{RcloneClient, UploadOutcome, UploadRequest};
use olyvo_transfer::CancelToken;
use std::{
    collections::{HashMap, VecDeque},
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{self, Receiver},
    },
    thread,
    time::{Duration, Instant},
};

use audit::{
    UploadAudit, UploadAuditEvent, UploadAuditFileStatus, UploadAuditJobStatus, unix_ms_now,
};

pub(crate) mod audit;

#[cfg(test)]
mod tests;

/// Per-file upload budget. Bounded, but generous enough for large files on
/// slow links; the child is killed and reaped when it expires.
pub(crate) const UPLOAD_TIMEOUT: Duration = Duration::from_secs(60 * 60);
/// Budget for one read-only destination listing.
pub(crate) const UPLOAD_LIST_TIMEOUT: Duration = Duration::from_secs(30);
/// Terminal job rows kept in memory.
const MAX_TASKS: usize = 16;
/// Approved jobs waiting behind the running one.
const MAX_QUEUED: usize = 8;

// ---------------------------------------------------------------- planning

/// Why a local folder could not be turned into an upload manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UploadPlanError {
    Missing,
    NotDirectory,
    Unreadable,
    TooManyFiles,
    TooDeep,
    /// Nothing uploadable was found (all entries were empty dirs, symlinks…).
    Empty,
}

impl UploadPlanError {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Missing => "找不到要上传的本地文件夹。请重新选择。",
            Self::NotDirectory => "选择的本地路径不是文件夹。请选择文件夹后重试。",
            Self::Unreadable => "无法读取本地文件夹。请检查磁盘权限后重试。",
            Self::TooManyFiles => {
                "文件夹中的文件太多，已停止扫描（没有上传任何文件）。请分多次上传。"
            }
            Self::TooDeep => "文件夹层级太深，已停止扫描（没有上传任何文件）。请分开上传子文件夹。",
            Self::Empty => "文件夹中没有任何可上传的文件。",
        }
    }
}

/// Walks a local folder into a manifest of regular files and empty folders.
///
/// Runs on a background thread (filesystem I/O). Symlinks, special files and
/// names that cannot be a remote path segment are counted in
/// [`UploadManifest::skipped_entries`], never followed. The walk is bounded by
/// [`MAX_UPLOAD_FILES`] and [`MAX_UPLOAD_DEPTH`]; hitting a bound aborts without
/// a partial manifest.
pub(crate) fn plan_local_upload(local_root: &Path) -> Result<UploadManifest, UploadPlanError> {
    let metadata = fs::metadata(local_root).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => UploadPlanError::Missing,
        _ => UploadPlanError::Unreadable,
    })?;
    if !metadata.is_dir() {
        return Err(UploadPlanError::NotDirectory);
    }
    let mut manifest = UploadManifest::default();
    walk_local_dir(local_root, "", 0, &mut manifest)?;
    if manifest.is_empty() {
        return Err(UploadPlanError::Empty);
    }
    Ok(manifest)
}

fn walk_local_dir(
    dir: &Path,
    relative: &str,
    depth: usize,
    manifest: &mut UploadManifest,
) -> Result<(), UploadPlanError> {
    if depth > MAX_UPLOAD_DEPTH {
        return Err(UploadPlanError::TooDeep);
    }
    let read = fs::read_dir(dir).map_err(|_| UploadPlanError::Unreadable)?;
    let mut entries: Vec<fs::DirEntry> = Vec::new();
    for entry in read {
        entries.push(entry.map_err(|_| UploadPlanError::Unreadable)?);
    }
    entries.sort_by_key(|entry| entry.file_name());
    if entries.is_empty() {
        if !relative.is_empty() {
            manifest.directories.push(UploadDirectoryEntry {
                relative_path: relative.to_owned(),
            });
        }
        return Ok(());
    }
    for entry in entries {
        let file_type = entry.file_type().map_err(|_| UploadPlanError::Unreadable)?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            manifest.skipped_entries += 1;
            continue;
        };
        let child_relative = if relative.is_empty() {
            name.to_owned()
        } else {
            format!("{relative}/{name}")
        };
        if !is_safe_relative_path(&child_relative) {
            manifest.skipped_entries += 1;
            continue;
        }
        if file_type.is_symlink() {
            manifest.skipped_entries += 1;
        } else if file_type.is_dir() {
            walk_local_dir(&entry.path(), &child_relative, depth + 1, manifest)?;
        } else if file_type.is_file() {
            if manifest.files.len() >= MAX_UPLOAD_FILES {
                return Err(UploadPlanError::TooManyFiles);
            }
            let bytes = entry
                .metadata()
                .map_err(|_| UploadPlanError::Unreadable)?
                .len();
            manifest.total_bytes = manifest.total_bytes.saturating_add(bytes);
            manifest.files.push(UploadFileEntry {
                relative_path: child_relative,
                bytes,
            });
        } else {
            manifest.skipped_entries += 1;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- backend

/// Result of one adapter upload call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UploadFileOutcome {
    Uploaded,
    Cancelled,
}

/// Backend failure with no provider text: only the category survives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UploadBackendError {
    Failed,
    InvalidResponse,
    Cancelled,
}

/// The narrow remote surface the upload worker needs.
///
/// Implemented by [`RcloneUploadBackend`] in production and by a fake in
/// tests, so the queue, audit and retry rules are tested without a subprocess.
pub(crate) trait UploadBackend: Send + Sync + 'static {
    fn upload_file(
        &self,
        local: &Path,
        destination: &CloudPath,
        cancel: &CancelToken,
        on_progress: &mut dyn FnMut(u64),
    ) -> Result<UploadFileOutcome, UploadBackendError>;

    fn create_directory(
        &self,
        destination: &CloudPath,
        cancel: &CancelToken,
    ) -> Result<(), UploadBackendError>;

    fn list_directory(
        &self,
        path: &CloudPath,
        cancel: &CancelToken,
    ) -> Result<Vec<CloudEntry>, UploadBackendError>;
}

/// Production backend: the rclone adapter with bounded, cancellable calls.
pub(crate) struct RcloneUploadBackend {
    client: RcloneClient,
    timeout: Duration,
    bandwidth_limit_kib: Option<u32>,
}

impl RcloneUploadBackend {
    pub(crate) fn new(client: RcloneClient) -> Self {
        Self {
            client,
            timeout: UPLOAD_TIMEOUT,
            bandwidth_limit_kib: None,
        }
    }

    #[allow(dead_code)]
    pub(crate) fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout.max(Duration::from_millis(1));
        self
    }

    #[allow(dead_code)]
    pub(crate) fn with_bandwidth_limit(mut self, kib: Option<u32>) -> Self {
        self.bandwidth_limit_kib = kib;
        self
    }
}

impl UploadBackend for RcloneUploadBackend {
    fn upload_file(
        &self,
        local: &Path,
        destination: &CloudPath,
        cancel: &CancelToken,
        on_progress: &mut dyn FnMut(u64),
    ) -> Result<UploadFileOutcome, UploadBackendError> {
        let request = UploadRequest {
            local_path: local.to_path_buf(),
            destination: destination.clone(),
            bandwidth_limit_kib: self.bandwidth_limit_kib,
        };
        match self.client.upload_file_reporting(
            &request,
            self.timeout,
            cancel.flag(),
            &mut |progress| on_progress(progress.bytes),
        ) {
            Ok(UploadOutcome::Uploaded { .. }) => Ok(UploadFileOutcome::Uploaded),
            Ok(UploadOutcome::Cancelled) => Ok(UploadFileOutcome::Cancelled),
            Err(_) => Err(UploadBackendError::Failed),
        }
    }

    fn create_directory(
        &self,
        destination: &CloudPath,
        cancel: &CancelToken,
    ) -> Result<(), UploadBackendError> {
        match self
            .client
            .create_directory_bounded(destination, UPLOAD_LIST_TIMEOUT, cancel.flag())
        {
            Ok(_) => Ok(()),
            Err(olyvo_rclone::RcloneFailure::Cancelled) => Err(UploadBackendError::Cancelled),
            Err(_) => Err(UploadBackendError::Failed),
        }
    }

    fn list_directory(
        &self,
        path: &CloudPath,
        cancel: &CancelToken,
    ) -> Result<Vec<CloudEntry>, UploadBackendError> {
        self.client
            .list_directory_bounded(path, UPLOAD_LIST_TIMEOUT, cancel.flag())
            .map_err(|_| UploadBackendError::Failed)
    }
}

// ---------------------------------------------------------------- snapshots

/// One file row of a job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UploadFileSnapshot {
    pub relative_path: String,
    pub bytes: u64,
    pub status: UploadFileStatus,
    /// True only after a fresh listing confirmed the object.
    pub verified: bool,
}

/// Read-only view of one job for the dock or an approval sheet.
#[derive(Debug, Clone)]
pub(crate) struct UploadJobSnapshot {
    pub id: UploadJobId,
    pub local_root: PathBuf,
    pub destination_root: CloudPath,
    pub status: UploadJobStatus,
    pub counts: UploadCounts,
    pub bytes_total: u64,
    pub bytes_uploaded: u64,
    /// Measured byte rate from successive `poll(now)` byte observations:
    /// `None` until two real observations span a positive interval and once
    /// the job is terminal; `Some(0)` is a measured stall. Never derived from
    /// the manifest total.
    pub speed_bps: Option<u64>,
    pub dirs_total: usize,
    pub dirs_created: usize,
    pub dirs_failed: usize,
    pub current: Option<String>,
    pub cancelling: bool,
    /// Present when the audit could not be written; then nothing was uploaded.
    pub audit_error: Option<String>,
    pub files: Vec<UploadFileSnapshot>,
    pub started: Instant,
    pub finished_at: Option<Instant>,
    pub elapsed_secs: u64,
}

impl UploadJobSnapshot {
    pub(crate) fn is_running(&self) -> bool {
        matches!(
            self.status,
            UploadJobStatus::Queued | UploadJobStatus::Running
        )
    }

    pub(crate) fn is_terminal(&self) -> bool {
        self.status.is_terminal()
    }

    /// Real progress only: a running job never reports 100%.
    pub(crate) fn percent(&self) -> Option<f32> {
        if self.bytes_total == 0 {
            return None;
        }
        let ratio =
            (self.bytes_uploaded.min(self.bytes_total) as f32 / self.bytes_total as f32) * 100.;
        Some(if self.status == UploadJobStatus::Completed {
            100.
        } else {
            ratio.min(99.)
        })
    }

    /// Files that did not land (failed or cancelled), in manifest order.
    pub(crate) fn retryable_files(&self) -> Vec<UploadFileEntry> {
        self.files
            .iter()
            .filter(|file| {
                matches!(
                    file.status,
                    UploadFileStatus::Failed | UploadFileStatus::Cancelled
                )
            })
            .map(|file| UploadFileEntry {
                relative_path: file.relative_path.clone(),
                bytes: file.bytes,
            })
            .collect()
    }

    pub(crate) fn can_retry(&self) -> bool {
        self.status.can_retry() && !self.retryable_files().is_empty()
    }
}

/// One poll: whether anything changed and which jobs ended.
#[derive(Debug, Default)]
pub(crate) struct UploadPollReport {
    pub changed: bool,
    pub finished: Vec<UploadJobSnapshot>,
}

/// Why an approved upload could not be queued.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UploadStartError {
    NoAudit,
    QueueFull,
    WorkerUnavailable,
}

impl UploadStartError {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::NoAudit => {
                "无法写入本地上传记录，本次没有上传任何文件。请检查数据目录权限后重试。"
            }
            Self::QueueFull => {
                "排队的上传任务已达上限，本次没有上传任何文件。请等待或取消排队任务。"
            }
            Self::WorkerUnavailable => {
                "无法启动后台上传线程。请重启应用后重试；本次没有上传任何文件。"
            }
        }
    }
}

/// Why a retry was refused. A retry always needs a fresh approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UploadRetryError {
    UnknownJob,
    NotRetryable,
    /// The supplied approval was not a fresh, narrowed re-approval.
    NotReapproved,
    NothingToRetry,
    /// The retry was re-approved but could not be queued.
    StartFailed(UploadStartError),
}

impl UploadRetryError {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::UnknownJob => "找不到这条上传记录。",
            Self::NotRetryable => "这条记录没有可重试的项目，或任务仍在进行中。",
            Self::NotReapproved => {
                "重试需要重新确认：新的上传清单只能包含原任务中失败或已取消的项目，且目标与原任务相同。"
            }
            Self::NothingToRetry => "原任务没有失败或取消的文件。",
            Self::StartFailed(error) => error.message(),
        }
    }
}

// ---------------------------------------------------------------- service

enum UploadEvent {
    Running {
        job: UploadJobId,
    },
    FileSettled {
        job: UploadJobId,
        relative_path: String,
        status: UploadFileStatus,
        verified: bool,
    },
    Progress {
        job: UploadJobId,
        current: String,
        bytes_uploaded: u64,
    },
    Finished {
        job: UploadJobId,
        status: UploadJobStatus,
        counts: UploadCounts,
        bytes_uploaded: u64,
        dirs_created: usize,
        dirs_failed: usize,
        audit_error: Option<String>,
    },
}

struct UploadRecord {
    snapshot: UploadJobSnapshot,
    approval: UploadApproval,
    cancel: CancelToken,
    file_index: HashMap<String, usize>,
    speed: SpeedMeter,
    /// True once a real worker progress event reported bytes for this job.
    /// A queued job's initial zero is not an observation.
    progress_observed: bool,
}

/// Per-record byte-rate sampler over successive `poll(now)` observations.
///
/// Only real observed byte counts are compared; the manifest total is never a
/// sample. The first observation is a baseline, and a zero delta over a
/// positive interval is a measured zero (stalled).
#[derive(Debug, Clone, Copy, Default)]
struct SpeedMeter {
    last: Option<(Instant, u64)>,
}

impl SpeedMeter {
    fn clear(&mut self) {
        self.last = None;
    }

    fn sample(&mut self, bytes: u64, now: Instant) -> Option<u64> {
        let Some((at, previous)) = self.last else {
            self.last = Some((now, bytes));
            return None;
        };
        if now <= at {
            return None;
        }
        let elapsed_ns = now.duration_since(at).as_nanos();
        let delta = u128::from(bytes.saturating_sub(previous));
        let rate = (delta.saturating_mul(1_000_000_000) / elapsed_ns).min(u128::from(u64::MAX));
        self.last = Some((now, bytes));
        Some(rate as u64)
    }
}

struct QueuedUpload {
    job: UploadJobId,
    approval: UploadApproval,
    cancel: CancelToken,
}

/// Owns every approved upload in this app session.
pub(crate) struct UploadService {
    records: Vec<UploadRecord>,
    queue: VecDeque<QueuedUpload>,
    events: Receiver<UploadEvent>,
    sender: NotifySender<UploadEvent>,
    next_job: UploadJobId,
    audit: Option<Arc<UploadAudit>>,
    backend: Arc<dyn UploadBackend>,
    running: Option<UploadJobId>,
}

impl UploadService {
    /// Service over the real rclone backend and the default data directory.
    #[allow(dead_code)]
    pub(crate) fn open_default() -> Self {
        Self::new(
            Arc::new(RcloneUploadBackend::new(
                crate::infra::rclone_backend::location_client(RcloneClient::new()),
            )),
            UploadAudit::open_default().map(Arc::new),
        )
    }

    pub(crate) fn new(backend: Arc<dyn UploadBackend>, audit: Option<Arc<UploadAudit>>) -> Self {
        let (sender, events) = mpsc::channel();
        Self {
            records: Vec::new(),
            queue: VecDeque::new(),
            events,
            sender: NotifySender::new(sender),
            next_job: 1,
            audit,
            backend,
            running: None,
        }
    }

    #[allow(dead_code)]
    pub(crate) fn set_notifier(&self, signal: SignalSender) {
        self.sender.set_notifier(signal);
    }

    pub(crate) fn audit_available(&self) -> bool {
        self.audit.is_some()
    }

    /// Queues one approved upload. The service owns it from now on.
    pub(crate) fn start(
        &mut self,
        approval: UploadApproval,
        now: Instant,
    ) -> Result<UploadJobId, UploadStartError> {
        let Some(audit) = self.audit.clone() else {
            return Err(UploadStartError::NoAudit);
        };
        if self.queue.len() >= MAX_QUEUED {
            return Err(UploadStartError::QueueFull);
        }
        let id = self.next_job;
        self.next_job = self.next_job.wrapping_add(1);
        let approval = UploadApproval {
            job_id: id,
            ..approval
        };
        let cancel = CancelToken::new();
        let record = UploadRecord {
            snapshot: snapshot_for(&approval, now),
            file_index: approval
                .manifest
                .files
                .iter()
                .enumerate()
                .map(|(index, file)| (file.relative_path.clone(), index))
                .collect(),
            approval: approval.clone(),
            cancel: cancel.clone(),
            speed: SpeedMeter::default(),
            progress_observed: false,
        };
        self.records.push(record);
        self.queue.push_back(QueuedUpload {
            job: id,
            approval,
            cancel,
        });
        self.start_next(now, audit)?;
        Ok(id)
    }

    /// Requests cancellation. The job reports `Cancelled` only after its
    /// worker stopped (and the adapter reaped any child).
    pub(crate) fn cancel(&mut self, id: UploadJobId, now: Instant) -> bool {
        let Some(record) = self
            .records
            .iter_mut()
            .find(|record| record.snapshot.id == id)
        else {
            return false;
        };
        if record.snapshot.status == UploadJobStatus::Queued {
            record.cancel.cancel();
            record.snapshot.status = UploadJobStatus::Cancelled;
            record.snapshot.finished_at = Some(now);
            record.snapshot.cancelling = false;
            record.snapshot.current = None;
            record.snapshot.speed_bps = None;
            record.speed.clear();
            record.progress_observed = false;
            // Nothing ran, so every file is untouched: settle the rows instead
            // of leaving `Pending` under a cancelled job. The rows stay
            // retryable through a fresh approval.
            let untouched = record.snapshot.counts.pending;
            record.snapshot.counts.pending = 0;
            record.snapshot.counts.cancelled += untouched;
            for file in &mut record.snapshot.files {
                if !file.status.is_terminal() {
                    file.status = UploadFileStatus::Cancelled;
                }
            }
            self.queue.retain(|queued| queued.job != id);
            return true;
        }
        if !record.snapshot.is_running() || record.snapshot.cancelling {
            return false;
        }
        record.cancel.cancel();
        record.snapshot.cancelling = true;
        true
    }

    /// Queues a retry, but only from a fresh approval that covers just the
    /// failed/cancelled entries of a terminal job with the same roots.
    pub(crate) fn retry(
        &mut self,
        id: UploadJobId,
        reapproved: UploadApproval,
        now: Instant,
    ) -> Result<UploadJobId, UploadRetryError> {
        let Some(record) = self.records.iter().find(|record| record.snapshot.id == id) else {
            return Err(UploadRetryError::UnknownJob);
        };
        if !record.snapshot.status.can_retry() {
            return Err(UploadRetryError::NotRetryable);
        }
        let retryable = record.snapshot.retryable_files();
        if retryable.is_empty() {
            return Err(UploadRetryError::NothingToRetry);
        }
        if reapproved.local_root != record.approval.local_root
            || reapproved.destination_root != record.approval.destination_root
            || reapproved.manifest.is_empty()
        {
            return Err(UploadRetryError::NotReapproved);
        }
        let allowed: HashMap<&str, u64> = retryable
            .iter()
            .map(|file| (file.relative_path.as_str(), file.bytes))
            .collect();
        if reapproved
            .manifest
            .files
            .iter()
            .any(|file| allowed.get(file.relative_path.as_str()) != Some(&file.bytes))
        {
            return Err(UploadRetryError::NotReapproved);
        }
        if reapproved.manifest.directories.iter().any(|dir| {
            record
                .approval
                .manifest
                .directory(&dir.relative_path)
                .is_none()
        }) {
            return Err(UploadRetryError::NotReapproved);
        }
        self.start(reapproved, now)
            .map_err(UploadRetryError::StartFailed)
    }

    /// Drains worker events, advances elapsed time and starts the next queued
    /// job. Call from the UI tick; it never runs rclone itself.
    pub(crate) fn poll(&mut self, now: Instant) -> UploadPollReport {
        let mut report = UploadPollReport::default();
        while let Ok(event) = self.events.try_recv() {
            report.changed = true;
            match event {
                UploadEvent::Running { job } => {
                    if let Some(record) = self.record_mut(job) {
                        record.snapshot.status = UploadJobStatus::Running;
                    }
                }
                UploadEvent::FileSettled {
                    job,
                    relative_path,
                    status,
                    verified,
                } => {
                    if let Some(record) = self.record_mut(job)
                        && let Some(index) = record.file_index.get(&relative_path).copied()
                    {
                        let file = &mut record.snapshot.files[index];
                        file.status = status;
                        file.verified = verified;
                    }
                }
                UploadEvent::Progress {
                    job,
                    current,
                    bytes_uploaded,
                } => {
                    if let Some(record) = self.record_mut(job) {
                        record.snapshot.current = Some(current);
                        record.snapshot.bytes_uploaded = bytes_uploaded;
                        record.progress_observed = true;
                    }
                }
                UploadEvent::Finished {
                    job,
                    status,
                    counts,
                    bytes_uploaded,
                    dirs_created,
                    dirs_failed,
                    audit_error,
                } => {
                    if let Some(record) = self.record_mut(job) {
                        record.snapshot.status = status;
                        record.snapshot.counts = counts;
                        record.snapshot.bytes_uploaded = bytes_uploaded;
                        record.snapshot.dirs_created = dirs_created;
                        record.snapshot.dirs_failed = dirs_failed;
                        record.snapshot.audit_error = audit_error;
                        record.snapshot.current = None;
                        record.snapshot.cancelling = false;
                        record.snapshot.finished_at = Some(now);
                        record.snapshot.speed_bps = None;
                        record.speed.clear();
                        record.progress_observed = false;
                        report.finished.push(record.snapshot.clone());
                    }
                    if self.running == Some(job) {
                        self.running = None;
                    }
                }
            }
        }
        for record in &mut self.records {
            let end = record.snapshot.finished_at.unwrap_or(now);
            let elapsed = end
                .saturating_duration_since(record.snapshot.started)
                .as_secs();
            if record.snapshot.elapsed_secs != elapsed {
                record.snapshot.elapsed_secs = elapsed;
                report.changed = true;
            }
            if record.snapshot.is_terminal() {
                record.speed.clear();
                record.progress_observed = false;
                if record.snapshot.speed_bps.take().is_some() {
                    report.changed = true;
                }
                continue;
            }
            if record.snapshot.status == UploadJobStatus::Running
                && record.progress_observed
                && let Some(rate) = record.speed.sample(record.snapshot.bytes_uploaded, now)
                && record.snapshot.speed_bps != Some(rate)
            {
                record.snapshot.speed_bps = Some(rate);
                report.changed = true;
            }
        }
        if let Some(audit) = self.audit.clone() {
            // A spawn failure marks the job Failed; the next poll continues
            // with the rest of the queue.
            let _ = self.start_next(now, audit);
        }
        self.prune();
        report
    }

    pub(crate) fn jobs(&self) -> impl Iterator<Item = &UploadJobSnapshot> {
        self.records.iter().map(|record| &record.snapshot)
    }

    pub(crate) fn job(&self, id: UploadJobId) -> Option<&UploadJobSnapshot> {
        self.records
            .iter()
            .find(|record| record.snapshot.id == id)
            .map(|record| &record.snapshot)
    }

    pub(crate) fn active_count(&self) -> usize {
        self.records
            .iter()
            .filter(|record| record.snapshot.is_running())
            .count()
    }

    fn record_mut(&mut self, id: UploadJobId) -> Option<&mut UploadRecord> {
        self.records
            .iter_mut()
            .find(|record| record.snapshot.id == id)
    }

    fn start_next(
        &mut self,
        now: Instant,
        audit: Arc<UploadAudit>,
    ) -> Result<(), UploadStartError> {
        if self.running.is_some() {
            return Ok(());
        }
        while let Some(queued) = self.queue.pop_front() {
            let cancelled = self
                .record_mut(queued.job)
                .is_none_or(|record| record.snapshot.status == UploadJobStatus::Cancelled);
            if cancelled {
                continue;
            }
            let backend = Arc::clone(&self.backend);
            let sender = self.sender.clone();
            let approval = queued.approval;
            let cancel = queued.cancel;
            let job = queued.job;
            let spawned = thread::Builder::new()
                .name(format!("olyvo-upload-{job}"))
                .spawn(move || run_job(backend, audit, approval, cancel, sender));
            match spawned {
                Ok(_) => {
                    if let Some(record) = self.record_mut(job) {
                        record.snapshot.status = UploadJobStatus::Running;
                        record.snapshot.started = now;
                    }
                    self.running = Some(job);
                    return Ok(());
                }
                Err(_) => {
                    if let Some(record) = self.record_mut(job) {
                        record.snapshot.status = UploadJobStatus::Failed;
                        record.snapshot.audit_error =
                            Some(UploadStartError::WorkerUnavailable.message().to_owned());
                        record.snapshot.finished_at = Some(now);
                        record.snapshot.speed_bps = None;
                        record.speed.clear();
                        record.progress_observed = false;
                    }
                    return Err(UploadStartError::WorkerUnavailable);
                }
            }
        }
        Ok(())
    }

    fn prune(&mut self) {
        let excess = self
            .records
            .iter()
            .filter(|record| record.snapshot.is_terminal())
            .count()
            .saturating_sub(MAX_TASKS);
        if excess == 0 {
            return;
        }
        let mut removed = 0;
        self.records.retain(|record| {
            if removed < excess && record.snapshot.is_terminal() {
                removed += 1;
                false
            } else {
                true
            }
        });
    }
}

fn snapshot_for(approval: &UploadApproval, now: Instant) -> UploadJobSnapshot {
    UploadJobSnapshot {
        id: approval.job_id,
        local_root: approval.local_root.clone(),
        destination_root: approval.destination_root.clone(),
        status: UploadJobStatus::Queued,
        counts: approval.manifest.counts(),
        bytes_total: approval.manifest.total_bytes,
        bytes_uploaded: 0,
        speed_bps: None,
        dirs_total: approval.manifest.directories.len(),
        dirs_created: 0,
        dirs_failed: 0,
        current: None,
        cancelling: false,
        audit_error: None,
        files: approval
            .manifest
            .files
            .iter()
            .map(|file| UploadFileSnapshot {
                relative_path: file.relative_path.clone(),
                bytes: file.bytes,
                status: UploadFileStatus::Pending,
                verified: false,
            })
            .collect(),
        started: now,
        finished_at: None,
        elapsed_secs: 0,
    }
}

/// Approval summary for the confirmation sheet.
pub(crate) fn approval_summary(approval: &UploadApproval) -> UploadApprovalSummary {
    approval.summary()
}

// ---------------------------------------------------------------- worker

struct JobRun {
    counts: UploadCounts,
    bytes_uploaded: u64,
    dirs_created: usize,
    dirs_failed: usize,
    cancelled: bool,
    /// Files settled in manifest order; everything after this is untouched.
    handled: usize,
}

impl JobRun {
    fn settle(&mut self, status: UploadFileStatus) {
        self.counts.pending = self.counts.pending.saturating_sub(1);
        self.counts.record(status);
        self.handled += 1;
    }
}

fn run_job(
    backend: Arc<dyn UploadBackend>,
    audit: Arc<UploadAudit>,
    approval: UploadApproval,
    cancel: CancelToken,
    sender: NotifySender<UploadEvent>,
) {
    let job = approval.job_id;
    let _ = sender.send(UploadEvent::Running { job });
    let mut run = JobRun {
        counts: approval.manifest.counts(),
        bytes_uploaded: 0,
        dirs_created: 0,
        dirs_failed: 0,
        cancelled: false,
        handled: 0,
    };
    let finish = |run: &JobRun,
                  status: UploadJobStatus,
                  audit_error: Option<String>,
                  sender: &NotifySender<UploadEvent>| {
        let _ = sender.send(UploadEvent::Finished {
            job,
            status,
            counts: run.counts,
            bytes_uploaded: run.bytes_uploaded,
            dirs_created: run.dirs_created,
            dirs_failed: run.dirs_failed,
            audit_error,
        });
    };

    // Durable record before the first remote write (mkdir included).
    let started = UploadAuditEvent::JobStarted {
        job_id: job,
        at_unix_ms: unix_ms_now(),
        files: approval.manifest.files.len(),
        directories: approval.manifest.directories.len(),
        destination_root: approval.destination_root.relative_path().to_owned(),
    };
    if audit.append(&started).is_err() {
        finish(
            &run,
            UploadJobStatus::Failed,
            Some("无法写入本地上传记录，未上传任何文件。请检查数据目录权限后重试。".to_owned()),
            &sender,
        );
        return;
    }

    let mut audit_failed = false;
    let mut audit_error: Option<String> = None;
    let settle = |run: &mut JobRun,
                  audit: &UploadAudit,
                  audit_failed: &mut bool,
                  audit_error: &mut Option<String>,
                  sender: &NotifySender<UploadEvent>,
                  path: &str,
                  status: UploadFileStatus,
                  verified: bool| {
        run.settle(status);
        let _ = sender.send(UploadEvent::FileSettled {
            job,
            relative_path: path.to_owned(),
            status,
            verified,
        });
        let audit_status = match status {
            UploadFileStatus::Uploaded => UploadAuditFileStatus::Uploaded,
            UploadFileStatus::Skipped => UploadAuditFileStatus::Skipped,
            UploadFileStatus::Failed => UploadAuditFileStatus::Failed,
            UploadFileStatus::Cancelled => UploadAuditFileStatus::Cancelled,
            UploadFileStatus::Pending | UploadFileStatus::Uploading => return,
        };
        let event = UploadAuditEvent::FileFinished {
            job_id: job,
            at_unix_ms: unix_ms_now(),
            relative_path: path.to_owned(),
            status: audit_status,
            verified,
        };
        if audit.append(&event).is_err() && !*audit_failed {
            *audit_failed = true;
            *audit_error = Some(
                "无法继续写入本地上传记录，已停止本次上传。请检查数据目录权限后重试。".to_owned(),
            );
        }
    };

    // Planned empty directories first (non-destructive, idempotent mkdir).
    for dir in &approval.manifest.directories {
        if cancel.is_cancelled() {
            run.cancelled = true;
            break;
        }
        if audit_failed {
            break;
        }
        let created = approval
            .destination_for(&dir.relative_path)
            .map_err(|_| UploadBackendError::InvalidResponse)
            .and_then(|destination| backend.create_directory(&destination, &cancel));
        match created {
            Ok(()) => run.dirs_created += 1,
            Err(UploadBackendError::Cancelled) => {
                run.cancelled = true;
                break;
            }
            Err(_) => run.dirs_failed += 1,
        }
    }

    let mut listings: HashMap<String, Vec<CloudEntry>> = HashMap::new();
    if !run.cancelled && !audit_failed {
        for entry in &approval.manifest.files {
            if cancel.is_cancelled() {
                run.cancelled = true;
                break;
            }
            if audit_failed {
                break;
            }
            let Ok(destination) = approval.destination_for(&entry.relative_path) else {
                settle(
                    &mut run,
                    &audit,
                    &mut audit_failed,
                    &mut audit_error,
                    &sender,
                    &entry.relative_path,
                    UploadFileStatus::Failed,
                    false,
                );
                continue;
            };
            let Ok(parent) = approval.destination_parent(&entry.relative_path) else {
                settle(
                    &mut run,
                    &audit,
                    &mut audit_failed,
                    &mut audit_error,
                    &sender,
                    &entry.relative_path,
                    UploadFileStatus::Failed,
                    false,
                );
                continue;
            };
            let name = entry
                .relative_path
                .rsplit('/')
                .next()
                .unwrap_or(&entry.relative_path);
            let parent_key = parent.as_rclone_arg();
            let listing = match listings.get(&parent_key) {
                Some(entries) => entries.clone(),
                None => match backend.list_directory(&parent, &cancel) {
                    Ok(entries) => {
                        listings.insert(parent_key.clone(), entries.clone());
                        entries
                    }
                    Err(UploadBackendError::Cancelled) => {
                        run.cancelled = true;
                        break;
                    }
                    // The folder may not exist yet; `--ignore-existing`
                    // still protects the destination, and verification
                    // happens after the upload.
                    Err(_) => Vec::new(),
                },
            };
            if listing.iter().any(|object| object.name == name) {
                settle(
                    &mut run,
                    &audit,
                    &mut audit_failed,
                    &mut audit_error,
                    &sender,
                    &entry.relative_path,
                    UploadFileStatus::Skipped,
                    false,
                );
                continue;
            }

            // Defense in depth: planner-built manifests are already
            // validated, but a future UI-built approval must not escape the
            // selected local root either.
            if !is_safe_relative_path(&entry.relative_path) {
                settle(
                    &mut run,
                    &audit,
                    &mut audit_failed,
                    &mut audit_error,
                    &sender,
                    &entry.relative_path,
                    UploadFileStatus::Failed,
                    false,
                );
                continue;
            }
            let local = approval.local_root.join(&entry.relative_path);
            let _ = sender.send(UploadEvent::Progress {
                job,
                current: entry.relative_path.clone(),
                bytes_uploaded: run.bytes_uploaded,
            });
            let base = run.bytes_uploaded;
            let outcome = backend.upload_file(&local, &destination, &cancel, &mut |bytes| {
                let _ = sender.send(UploadEvent::Progress {
                    job,
                    current: entry.relative_path.clone(),
                    bytes_uploaded: base.saturating_add(bytes),
                });
            });
            match outcome {
                Ok(UploadFileOutcome::Uploaded) => {
                    // A successful exit is not completion: confirm by a
                    // fresh listing (size checked when both sides know it).
                    let verified = match backend.list_directory(&parent, &cancel) {
                        Ok(entries) => {
                            let confirmed = entries.iter().find(|object| {
                                object.name == name
                                    && !object.is_dir
                                    && object.bytes.is_none_or(|bytes| bytes == entry.bytes)
                            });
                            let ok = confirmed.is_some();
                            listings.insert(parent_key, entries);
                            ok
                        }
                        Err(_) => false,
                    };
                    if verified {
                        run.bytes_uploaded = run.bytes_uploaded.saturating_add(entry.bytes);
                        settle(
                            &mut run,
                            &audit,
                            &mut audit_failed,
                            &mut audit_error,
                            &sender,
                            &entry.relative_path,
                            UploadFileStatus::Uploaded,
                            true,
                        );
                    } else {
                        settle(
                            &mut run,
                            &audit,
                            &mut audit_failed,
                            &mut audit_error,
                            &sender,
                            &entry.relative_path,
                            UploadFileStatus::Failed,
                            false,
                        );
                    }
                }
                Ok(UploadFileOutcome::Cancelled) => {
                    run.cancelled = true;
                    break;
                }
                Err(_) => settle(
                    &mut run,
                    &audit,
                    &mut audit_failed,
                    &mut audit_error,
                    &sender,
                    &entry.relative_path,
                    UploadFileStatus::Failed,
                    false,
                ),
            }
        }
    }

    // Anything not attempted ends as Cancelled when we stopped early, so the
    // counts and the per-file rows never claim a pending file after the job
    // is over. The final audit record carries these counts.
    if run.cancelled || audit_failed {
        for entry in &approval.manifest.files[run.handled..] {
            run.settle(UploadFileStatus::Cancelled);
            let _ = sender.send(UploadEvent::FileSettled {
                job,
                relative_path: entry.relative_path.clone(),
                status: UploadFileStatus::Cancelled,
                verified: false,
            });
        }
    }
    let status = if audit_failed {
        UploadJobStatus::Failed
    } else {
        UploadJobStatus::from_counts(&run.counts, run.cancelled, run.dirs_failed)
    };
    let audit_status = match status {
        UploadJobStatus::Completed => UploadAuditJobStatus::Completed,
        UploadJobStatus::CompletedWithIssues => UploadAuditJobStatus::CompletedWithIssues,
        UploadJobStatus::Cancelled => UploadAuditJobStatus::Cancelled,
        UploadJobStatus::Queued | UploadJobStatus::Running | UploadJobStatus::Failed => {
            UploadAuditJobStatus::Failed
        }
    };
    let finished = UploadAuditEvent::JobFinished {
        job_id: job,
        at_unix_ms: unix_ms_now(),
        status: audit_status,
        uploaded: run.counts.uploaded,
        skipped: run.counts.skipped,
        failed: run.counts.failed,
        cancelled: run.counts.cancelled,
    };
    if audit.append(&finished).is_err() && audit_error.is_none() {
        audit_error = Some(
            "上传已结束，但最终上传记录没有写入。请检查数据目录权限；历史记录可能不完整。"
                .to_owned(),
        );
    }
    finish(&run, status, audit_error, &sender);
}

#[cfg(test)]
mod speed_tests {
    use super::{
        SpeedMeter, UploadBackend, UploadBackendError, UploadEvent, UploadFileOutcome,
        UploadRecord, UploadService, snapshot_for,
    };
    use crate::models::upload_model::{
        UploadApproval, UploadCounts, UploadFileEntry, UploadJobStatus, UploadManifest,
    };
    use olyvo_domain::{CloudEntry, CloudPath};
    use olyvo_transfer::CancelToken;
    use std::{
        collections::HashMap,
        path::{Path, PathBuf},
        sync::Arc,
        time::{Duration, Instant},
    };

    struct NoopBackend;

    impl UploadBackend for NoopBackend {
        fn upload_file(
            &self,
            _local: &Path,
            _destination: &CloudPath,
            _cancel: &CancelToken,
            _on_progress: &mut dyn FnMut(u64),
        ) -> Result<UploadFileOutcome, UploadBackendError> {
            Err(UploadBackendError::Failed)
        }

        fn create_directory(
            &self,
            _destination: &CloudPath,
            _cancel: &CancelToken,
        ) -> Result<(), UploadBackendError> {
            Err(UploadBackendError::Failed)
        }

        fn list_directory(
            &self,
            _path: &CloudPath,
            _cancel: &CancelToken,
        ) -> Result<Vec<CloudEntry>, UploadBackendError> {
            Err(UploadBackendError::Failed)
        }
    }

    fn approval() -> UploadApproval {
        UploadApproval {
            job_id: 11,
            local_root: PathBuf::from("/tmp/olyvo-upload-speed"),
            destination_root: CloudPath::parse("one:backup").unwrap(),
            manifest: UploadManifest {
                files: vec![UploadFileEntry {
                    relative_path: "a.txt".to_owned(),
                    bytes: 400,
                }],
                directories: Vec::new(),
                total_bytes: 400,
                skipped_entries: 0,
            },
        }
    }

    #[test]
    fn upload_speed_bps_is_sampled_from_successive_poll_observations_only() {
        let mut service = UploadService::new(Arc::new(NoopBackend), None);
        let approval = approval();
        let t0 = Instant::now();
        let mut snapshot = snapshot_for(&approval, t0);
        snapshot.status = UploadJobStatus::Running;
        let id = snapshot.id;
        service.records.push(UploadRecord {
            snapshot,
            approval,
            cancel: CancelToken::new(),
            file_index: HashMap::from([("a.txt".to_owned(), 0)]),
            speed: SpeedMeter::default(),
            progress_observed: false,
        });

        // The manifest total is not an observation: no rate before progress.
        service.poll(t0 + Duration::from_secs(3));
        assert_eq!(service.job(id).unwrap().speed_bps, None);

        // The first real progress event is only a baseline.
        service
            .sender
            .send(UploadEvent::Progress {
                job: id,
                current: "a.txt".to_owned(),
                bytes_uploaded: 100,
            })
            .unwrap();
        let report = service.poll(t0 + Duration::from_secs(4));
        assert_eq!(service.job(id).unwrap().speed_bps, None);
        assert!(report.changed);

        // 300 new bytes over 1.5s = 200 B/s.
        service
            .sender
            .send(UploadEvent::Progress {
                job: id,
                current: "a.txt".to_owned(),
                bytes_uploaded: 400,
            })
            .unwrap();
        service.poll(t0 + Duration::from_millis(5_500));
        assert_eq!(service.job(id).unwrap().speed_bps, Some(200));

        // No new bytes over the next 2s is a measured zero, not unknown.
        service.poll(t0 + Duration::from_millis(7_500));
        assert_eq!(service.job(id).unwrap().speed_bps, Some(0));

        // Terminal completion clears the live rate in the finished snapshot.
        service
            .sender
            .send(UploadEvent::Finished {
                job: id,
                status: UploadJobStatus::Completed,
                counts: UploadCounts {
                    uploaded: 1,
                    ..UploadCounts::default()
                },
                bytes_uploaded: 400,
                dirs_created: 0,
                dirs_failed: 0,
                audit_error: None,
            })
            .unwrap();
        let report = service.poll(t0 + Duration::from_secs(8));
        let settled = report.finished.last().unwrap();
        assert_eq!(settled.status, UploadJobStatus::Completed);
        assert_eq!(settled.speed_bps, None);
        assert_eq!(service.job(id).unwrap().speed_bps, None);
    }

    #[test]
    fn queued_upload_never_samples_a_rate() {
        let mut service = UploadService::new(Arc::new(NoopBackend), None);
        let approval = approval();
        let t0 = Instant::now();
        let snapshot = snapshot_for(&approval, t0);
        let id = snapshot.id;
        assert_eq!(snapshot.status, UploadJobStatus::Queued);
        assert_eq!(snapshot.speed_bps, None);
        service.records.push(UploadRecord {
            snapshot,
            approval,
            cancel: CancelToken::new(),
            file_index: HashMap::from([("a.txt".to_owned(), 0)]),
            speed: SpeedMeter::default(),
            progress_observed: false,
        });
        service.poll(t0 + Duration::from_secs(5));
        assert_eq!(service.job(id).unwrap().speed_bps, None);
    }
}
