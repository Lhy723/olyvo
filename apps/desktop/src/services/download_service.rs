//! Application-owned download/open service.
//!
//! The service owns one worker per user action. It never writes to the source,
//! never overwrites a local file and never deletes downloaded content. The only
//! cleanup is bounded: on drop it removes run directories that are already
//! empty, which is safe after a cancelled or failed copy. Files remain visible
//! at the path shown in the UI until the user removes them.
//!
//! Cancellation is a request, not a claim: the worker reports `Cancelled`
//! only after the `copyto` child has been killed and reaped.

use crate::{
    infra::async_signal::{NotifySender, SignalSender},
    models::download_model::{
        DownloadFailure, DownloadPlan, DownloadResult, create_run_dir, destination_in,
        safe_local_name,
    },
    services::download_audit::{
        DownloadAudit, DownloadAuditEvent, DownloadAuditStatus, unix_ms_now,
    },
};
use olyvo_domain::CloudPath;
use olyvo_transfer::CancelToken;
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        mpsc::{self, Receiver},
    },
    time::{Duration, Instant},
};

const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// User-visible message when a durable download audit record could not be
/// written. Fixed text so no raw OS path or error is shown; the download
/// itself is never blocked by an audit write failure.
pub(crate) const DOWNLOAD_AUDIT_ERROR: &str = "无法写入本地下载历史（downloads.jsonl），下载本身不受影响。请检查数据目录权限，或确认该文件不是由更新版本创建后重试。";

pub(crate) type DownloadId = u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DownloadState {
    Copying,
    Finished { bytes: Option<u64> },
    Failed(DownloadFailure),
    Cancelled,
}

impl DownloadState {
    fn is_terminal(self) -> bool {
        !matches!(self, Self::Copying)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct DownloadSnapshot {
    pub(crate) id: DownloadId,
    pub(crate) name: String,
    pub(crate) state: DownloadState,
    /// The complete, private temporary directory for this one action.
    pub(crate) run_dir: PathBuf,
    /// The exact file path shown to the user.
    pub(crate) path: PathBuf,
    pub(crate) bytes: Option<u64>,
    /// Real bytes observed on disk only; `None` while the copy runs.
    pub(crate) copied_bytes: Option<u64>,
    /// Measured byte rate from successive `poll(now)` byte observations:
    /// `None` until two observations span a positive interval and once the
    /// download is terminal; `Some(0)` is a measured stall. Never derived from
    /// the planned size.
    pub(crate) speed_bps: Option<u64>,
    pub(crate) cancelling: bool,
    pub(crate) elapsed_secs: u64,
    pub(crate) started: Instant,
    /// Present when the durable download audit (`downloads.jsonl`) could not
    /// be written. The download itself still proceeds; the shell surfaces this
    /// failure once as a non-blocking notice.
    pub(crate) audit_error: Option<String>,
}

impl DownloadSnapshot {
    pub(crate) fn is_running(&self) -> bool {
        !self.state.is_terminal()
    }

    /// Percentage is available only from a real on-disk size and a finite
    /// planned size. Otherwise the UI shows indeterminate progress, never a
    /// fake 100%.
    pub(crate) fn percent(&self) -> Option<f32> {
        let total = self.bytes?;
        if total == 0 {
            return Some(100.);
        }
        let copied = self.copied_bytes?;
        Some((copied.min(total) as f32 / total as f32) * 100.)
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct DownloadPollReport {
    pub(crate) changed: bool,
    pub(crate) finished: Vec<DownloadSnapshot>,
}

/// One downloaded file paired with the remote path it came from. Only the
/// local path is ever offered to the platform drag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DragOutLocalFile {
    pub(crate) source: CloudPath,
    pub(crate) path: PathBuf,
}

/// A plan for one dragged remote file.
///
/// The name is the remote's final segment and the size is deliberately
/// unknown: a drag gesture carries no listing, so progress stays honest and
/// indeterminate instead of inventing a total. A remote root has no file name
/// and is not downloadable as a file.
pub(crate) fn drag_out_plan(source: CloudPath) -> Option<DownloadPlan> {
    let name = source
        .relative_path()
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())?
        .to_owned();
    Some(DownloadPlan {
        source,
        name,
        bytes: None,
    })
}

/// Cache hits for a drag gesture, in request order. Directories are never
/// offered, and `exists` is the caller's real on-disk check, so a stale cache
/// entry can never become a fake local file.
pub(crate) fn select_cached_drag_files(
    items: &[(CloudPath, bool)],
    cache: &HashMap<CloudPath, PathBuf>,
    exists: impl Fn(&Path) -> bool,
) -> Vec<DragOutLocalFile> {
    items
        .iter()
        .filter(|(_, is_dir)| !*is_dir)
        .filter_map(|(source, _)| {
            let path = cache.get(source)?;
            exists(path).then(|| DragOutLocalFile {
                source: source.clone(),
                path: path.clone(),
            })
        })
        .collect()
}

/// A drag is only offered when every dragged row resolved to a real local
/// file. A partial selection or a dragged directory stays a download request
/// instead of silently dragging a subset.
pub(crate) fn complete_drag_files(
    items: &[(CloudPath, bool)],
    cache: &HashMap<CloudPath, PathBuf>,
    exists: impl Fn(&Path) -> bool,
) -> Option<Vec<DragOutLocalFile>> {
    if items.is_empty() {
        return None;
    }
    let files = select_cached_drag_files(items, cache, exists);
    (files.len() == items.len()).then_some(files)
}

/// How a drag-out batch ended. Only terminal states are counted as outcomes;
/// a still-copying item contributes to `pending` and nothing else.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct DragOutSummary {
    pub(crate) finished: usize,
    pub(crate) failed: usize,
    pub(crate) cancelled: usize,
    pub(crate) pending: usize,
}

impl DragOutSummary {
    pub(crate) fn is_settled(&self) -> bool {
        self.pending == 0
    }

    /// True only when the gesture produced files and lost none: a partial
    /// batch is never reported as a successful drag.
    pub(crate) fn is_complete(&self) -> bool {
        self.pending == 0 && self.failed == 0 && self.cancelled == 0 && self.finished > 0
    }
}

pub(crate) fn summarize_drag_out(
    states: impl IntoIterator<Item = DownloadState>,
) -> DragOutSummary {
    let mut summary = DragOutSummary::default();
    for state in states {
        match state {
            DownloadState::Copying => summary.pending += 1,
            DownloadState::Finished { .. } => summary.finished += 1,
            DownloadState::Failed(_) => summary.failed += 1,
            DownloadState::Cancelled => summary.cancelled += 1,
        }
    }
    summary
}

/// One drag-out gesture's downloads: a shared private run directory, the
/// copies that started (id + source) and the ones that could not start.
pub(crate) struct DragOutBatch {
    pub(crate) run_dir: PathBuf,
    pub(crate) started: Vec<(DownloadId, CloudPath)>,
    pub(crate) failed: Vec<(CloudPath, DownloadFailure)>,
}

/// Per-gesture drag-out state machine: which started downloads are still
/// pending, what each ended as, and the one settlement report.
#[derive(Debug)]
pub(crate) struct DragOutRun {
    run_dir: PathBuf,
    items: Vec<DragOutItem>,
    pending: usize,
}

#[derive(Debug)]
struct DragOutItem {
    id: DownloadId,
    source: CloudPath,
    state: Option<DownloadState>,
    /// The verified local path, set only for a `Finished` item.
    path: Option<PathBuf>,
}

/// What one snapshot changed: the cache entry it proved, and the settlement
/// report that is produced exactly once.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct DragOutUpdate {
    pub(crate) cached: Option<(CloudPath, PathBuf)>,
    pub(crate) settled: Option<SettledDragOut>,
}

/// The one settlement of a gesture: honest counts and the real local files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SettledDragOut {
    pub(crate) run_dir: PathBuf,
    pub(crate) summary: DragOutSummary,
    pub(crate) files: Vec<PathBuf>,
}

impl DragOutRun {
    pub(crate) fn new(run_dir: PathBuf, started: Vec<(DownloadId, CloudPath)>) -> Self {
        Self {
            run_dir,
            pending: started.len(),
            items: started
                .into_iter()
                .map(|(id, source)| DragOutItem {
                    id,
                    source,
                    state: None,
                    path: None,
                })
                .collect(),
        }
    }

    pub(crate) fn contains(&self, id: DownloadId) -> bool {
        self.items.iter().any(|item| item.id == id)
    }

    pub(crate) fn ids(&self) -> impl Iterator<Item = DownloadId> + '_ {
        self.items.iter().map(|item| item.id)
    }

    /// Applies one terminal snapshot. Unknown ids and duplicate terminal
    /// events change nothing; only a `Finished` item is cached; the settlement
    /// report is returned exactly once, when the last item settles.
    pub(crate) fn apply(
        &mut self,
        id: DownloadId,
        state: DownloadState,
        path: &Path,
    ) -> DragOutUpdate {
        let mut update = DragOutUpdate::default();
        let Some(item) = self.items.iter_mut().find(|item| item.id == id) else {
            return update;
        };
        if item.state.is_some() {
            return update;
        }
        if matches!(state, DownloadState::Finished { .. }) {
            item.path = Some(path.to_path_buf());
            update.cached = Some((item.source.clone(), path.to_path_buf()));
        }
        item.state = Some(state);
        self.pending = self.pending.saturating_sub(1);
        if self.pending == 0 {
            update.settled = Some(SettledDragOut {
                run_dir: self.run_dir.clone(),
                summary: summarize_drag_out(self.items.iter().filter_map(|item| item.state)),
                files: self
                    .items
                    .iter()
                    .filter_map(|item| item.path.clone())
                    .collect(),
            });
        }
        update
    }
}

/// The path to reveal for a settled batch: the single file itself, or the
/// shared run directory when several landed together.
pub(crate) fn reveal_target(run_dir: &Path, files: &[PathBuf]) -> PathBuf {
    match files {
        [one] => one.clone(),
        _ => run_dir.to_path_buf(),
    }
}

/// A unique local name inside one shared run directory: two remote files with
/// the same basename become `report.pdf` and `report (2).pdf` instead of one
/// overwriting the other.
///
/// `taken` is keyed by the FINAL name: `destination_in` sanitizes and truncates
/// once more, so a suffix appended after that cap could vanish and turn two
/// "distinct" names back into the same path. The stem is shortened until the
/// suffix survives the final truncation.
pub(crate) fn unique_local_name(name: &str, taken: &mut HashSet<String>) -> String {
    let safe = safe_local_name(name);
    let (stem, extension) = match safe.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() && !extension.is_empty() => {
            (stem.to_owned(), format!(".{extension}"))
        }
        _ => (safe, String::new()),
    };
    let mut stem: Vec<char> = stem.chars().collect();
    let mut index = 1;
    loop {
        let suffix = if index == 1 {
            String::new()
        } else {
            format!(" ({index})")
        };
        loop {
            let candidate = format!("{}{suffix}{extension}", stem.iter().collect::<String>());
            if safe_local_name(&candidate) == candidate || stem.pop().is_none() {
                break;
            }
        }
        let candidate = format!("{}{suffix}{extension}", stem.iter().collect::<String>());
        let final_name = safe_local_name(&candidate);
        if taken.insert(final_name.clone()) {
            return final_name;
        }
        index += 1;
    }
}

struct DownloadRecord {
    snapshot: DownloadSnapshot,
    cancel: CancelToken,
    finished_at: Option<Instant>,
    speed: SpeedMeter,
}

/// Per-record byte-rate sampler over successive `poll(now)` observations.
///
/// Only real observed byte counts are compared; a plan total is never a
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

enum DownloadEvent {
    State {
        id: DownloadId,
        state: DownloadState,
        audit_error: Option<String>,
    },
    Progress {
        id: DownloadId,
        bytes: u64,
    },
}

/// The only read-only remote command this service may run. Each action gets a
/// new private run directory and the destination is checked absent before
/// spawn, so `--ignore-existing` means "never replace an existing destination";
/// the worker verifies real content afterwards.
#[derive(Debug, Clone)]
struct DownloadCommand {
    executable: PathBuf,
    source: olyvo_domain::CloudPath,
    destination: PathBuf,
}

impl DownloadCommand {
    /// Runs `rclone copyto <remote:path> <local path> --ignore-existing --stats=0`
    /// with no shell and null stdio. Cancellation kills and reaps the child
    /// before returning; no stdout/stderr text is retained.
    fn run(
        &self,
        cancel: &CancelToken,
        on_progress: impl Fn(u64),
    ) -> Result<CopyStatus, DownloadFailure> {
        let client = crate::infra::rclone_backend::location_client(
            olyvo_rclone::RcloneClient::with_executable(self.executable.clone()),
        );
        let mut child = client
            .start_download(&self.source, &self.destination)
            .map_err(|_| DownloadFailure::CopyFailed)?;
        loop {
            if cancel.is_cancelled() {
                kill_and_reap(&mut child);
                return Ok(CopyStatus::Cancelled);
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    return if status.success() {
                        // A successful exit must still have produced content.
                        match fs::metadata(&self.destination) {
                            Ok(metadata) if metadata.len() > 0 => Ok(CopyStatus::Copied),
                            _ => Err(DownloadFailure::CopyFailed),
                        }
                    } else {
                        Err(DownloadFailure::CopyFailed)
                    };
                }
                Ok(None) => {
                    // Poll the real local file size. This is local byte
                    // progress, not a provider byte feed; the UI labels it
                    // accordingly and never invents a percentage.
                    if let Ok(metadata) = fs::metadata(&self.destination) {
                        on_progress(metadata.len());
                    }
                    std::thread::sleep(POLL_INTERVAL);
                }
                Err(_) => {
                    kill_and_reap(&mut child);
                    return Err(DownloadFailure::CopyFailed);
                }
            }
        }
    }
}

fn kill_and_reap(child: &mut std::process::Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CopyStatus {
    Copied,
    Cancelled,
}

pub(crate) struct DownloadService {
    records: Vec<DownloadRecord>,
    events: Receiver<DownloadEvent>,
    sender: NotifySender<DownloadEvent>,
    next_id: DownloadId,
    base_dir: PathBuf,
    executable: PathBuf,
    audit: Option<Arc<DownloadAudit>>,
}

impl DownloadService {
    pub(crate) fn new() -> Self {
        Self::with_base(std::env::temp_dir(), PathBuf::from("rclone"))
    }

    #[allow(dead_code)]
    pub(crate) fn new_with_signal(signal: SignalSender) -> Self {
        Self::new().with_notifier(signal)
    }

    /// Explicit audited constructor used by the shell: the service receives a
    /// durable audit handle instead of opening one implicitly. Tests keep the
    /// no-audit constructors above.
    pub(crate) fn new_audited_with_signal(signal: SignalSender, audit: Arc<DownloadAudit>) -> Self {
        Self::new_with_signal(signal).with_audit(audit)
    }

    /// Attaches the durable download audit explicitly.
    #[must_use]
    pub(crate) fn with_audit(mut self, audit: Arc<DownloadAudit>) -> Self {
        self.audit = Some(audit);
        self
    }

    /// The shared durable download audit handle, if attached.
    pub(crate) fn audit(&self) -> Option<&Arc<DownloadAudit>> {
        self.audit.as_ref()
    }

    /// Attaches an async wakeup notifier fired whenever a download worker
    /// emits a [`DownloadEvent`].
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

    fn with_base(base_dir: PathBuf, executable: PathBuf) -> Self {
        let (sender, events) = mpsc::channel();
        Self {
            records: Vec::new(),
            events,
            sender: NotifySender::new(sender),
            next_id: 1,
            base_dir,
            executable,
            audit: None,
        }
    }

    /// Reserves a private run directory and starts one background copy. The
    /// run directory is created before the worker starts so a filesystem
    /// failure can never be reported as a download.
    pub(crate) fn start(&mut self, plan: DownloadPlan) -> Result<DownloadId, DownloadFailure> {
        let run_dir = create_run_dir(&self.base_dir)?;
        self.start_in_run(&run_dir, plan)
    }

    /// Starts one drag-out gesture's downloads in a single private run
    /// directory, so one revealable folder holds everything the gesture
    /// produced. Names are de-conflicted and every requested plan starts; a
    /// per-item start failure is reported, never counted as a download.
    pub(crate) fn start_batch(
        &mut self,
        plans: Vec<DownloadPlan>,
    ) -> Result<DragOutBatch, DownloadFailure> {
        let run_dir = create_run_dir(&self.base_dir)?;
        let mut taken = HashSet::new();
        let mut batch = DragOutBatch {
            run_dir: run_dir.clone(),
            started: Vec::new(),
            failed: Vec::new(),
        };
        for mut plan in plans {
            plan.name = unique_local_name(&plan.name, &mut taken);
            let source = plan.source.clone();
            match self.start_in_run(&run_dir, plan) {
                Ok(id) => batch.started.push((id, source)),
                Err(failure) => batch.failed.push((source, failure)),
            }
        }
        Ok(batch)
    }

    fn start_in_run(
        &mut self,
        run_dir: &Path,
        plan: DownloadPlan,
    ) -> Result<DownloadId, DownloadFailure> {
        let path = destination_in(run_dir, &plan.name);
        // The run directory was just created. If the destination somehow
        // exists, refuse it: `copyto --ignore-existing` would skip it and the
        // size check could otherwise mistake stale content for this download.
        if path.exists() || path.symlink_metadata().is_ok() {
            return Err(DownloadFailure::TempDir);
        }

        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        // Durable evidence before the copy worker starts; source is
        // remote-relative only and never includes the local destination. A
        // write failure is recorded on the snapshot and never blocks the
        // download itself.
        let started_audit_error = match &self.audit {
            Some(audit) => audit
                .append(&DownloadAuditEvent::DownloadStarted {
                    id,
                    at_unix_ms: unix_ms_now(),
                    source: plan.source.relative_path().to_owned(),
                })
                .err()
                .map(|_| DOWNLOAD_AUDIT_ERROR.to_owned()),
            None => None,
        };
        let cancel = CancelToken::new();
        let snapshot = DownloadSnapshot {
            id,
            name: plan.name.clone(),
            state: DownloadState::Copying,
            run_dir: run_dir.to_path_buf(),
            path: path.clone(),
            bytes: plan.bytes,
            copied_bytes: None,
            speed_bps: None,
            cancelling: false,
            elapsed_secs: 0,
            started: Instant::now(),
            audit_error: started_audit_error,
        };
        self.records.push(DownloadRecord {
            snapshot,
            cancel: cancel.clone(),
            finished_at: None,
            speed: SpeedMeter::default(),
        });

        let command = DownloadCommand {
            executable: self.executable.clone(),
            source: plan.source,
            destination: path,
        };
        let sender = self.sender.clone();
        let audit = self.audit.clone();
        let spawned = std::thread::Builder::new()
            .name(format!("olyvo-download-{id}"))
            .spawn(move || {
                let state = match command.run(&cancel, |bytes| {
                    let _ = sender.send(DownloadEvent::Progress { id, bytes });
                }) {
                    Ok(CopyStatus::Cancelled) => DownloadState::Cancelled,
                    Ok(CopyStatus::Copied) => DownloadState::Finished {
                        bytes: fs::metadata(&command.destination).ok().map(|m| m.len()),
                    },
                    Err(failure) => DownloadState::Failed(failure),
                };
                let audit_status = match &state {
                    DownloadState::Finished { .. } => Some(DownloadAuditStatus::Completed),
                    DownloadState::Failed(_) => Some(DownloadAuditStatus::Failed),
                    DownloadState::Cancelled => Some(DownloadAuditStatus::Cancelled),
                    DownloadState::Copying => None,
                };
                let mut audit_error = None;
                if let (Some(audit), Some(status)) = (&audit, audit_status)
                    && audit
                        .append(&DownloadAuditEvent::DownloadFinished {
                            id,
                            at_unix_ms: unix_ms_now(),
                            status,
                        })
                        .is_err()
                {
                    audit_error = Some(DOWNLOAD_AUDIT_ERROR.to_owned());
                }
                let _ = sender.send(DownloadEvent::State {
                    id,
                    state,
                    audit_error,
                });
            });
        if spawned.is_err() {
            let mut audit_error = None;
            if let Some(audit) = &self.audit
                && audit
                    .append(&DownloadAuditEvent::DownloadFinished {
                        id,
                        at_unix_ms: unix_ms_now(),
                        status: DownloadAuditStatus::Failed,
                    })
                    .is_err()
            {
                audit_error = Some(DOWNLOAD_AUDIT_ERROR.to_owned());
            }
            if let Some(record) = self
                .records
                .iter_mut()
                .find(|record| record.snapshot.id == id)
            {
                record.snapshot.state = DownloadState::Failed(DownloadFailure::TempDir);
                if let Some(error) = audit_error {
                    record.snapshot.audit_error = Some(error);
                }
                record.finished_at = Some(Instant::now());
            }
            return Err(DownloadFailure::TempDir);
        }
        Ok(id)
    }

    pub(crate) fn cancel(&mut self, id: DownloadId) -> bool {
        let Some(record) = self
            .records
            .iter_mut()
            .find(|record| record.snapshot.id == id)
        else {
            return false;
        };
        if !record.snapshot.is_running() || record.snapshot.cancelling {
            return false;
        }
        record.snapshot.cancelling = true;
        record.cancel.cancel();
        true
    }

    /// Records a post-copy UI failure (currently only `open`) in the service
    /// snapshot so later polls cannot overwrite it with the old `Finished`
    /// state. Terminal states are never replaced by fresh events.
    pub(crate) fn record_failure(&mut self, id: DownloadId, failure: DownloadFailure) -> bool {
        let Some(record) = self
            .records
            .iter_mut()
            .find(|record| record.snapshot.id == id)
        else {
            return false;
        };
        if !matches!(record.snapshot.state, DownloadState::Finished { .. }) {
            return false;
        }
        record.snapshot.state = DownloadState::Failed(failure);
        record.snapshot.speed_bps = None;
        record.speed.clear();
        true
    }

    /// Drains worker events and refreshes elapsed time. Call from the UI timer.
    pub(crate) fn poll(&mut self, now: Instant) -> DownloadPollReport {
        let mut report = DownloadPollReport::default();
        while let Ok(event) = self.events.try_recv() {
            report.changed = true;
            let (event_id, state, audit_error) = match event {
                DownloadEvent::Progress { id, bytes } => {
                    if let Some(record) = self
                        .records
                        .iter_mut()
                        .find(|record| record.snapshot.id == id)
                        && matches!(record.snapshot.state, DownloadState::Copying)
                    {
                        record.snapshot.copied_bytes = Some(bytes);
                    }
                    continue;
                }
                DownloadEvent::State {
                    id,
                    state,
                    audit_error,
                } => (id, state, audit_error),
            };
            let Some(record) = self
                .records
                .iter_mut()
                .find(|record| record.snapshot.id == event_id)
            else {
                continue;
            };
            if let Some(error) = audit_error {
                record.snapshot.audit_error = Some(error);
            }
            // A cancel request can race a completed child. Report the user's
            // action: the file exists, but was not opened.
            record.snapshot.state = if record.snapshot.state.is_terminal() {
                // A terminal snapshot (e.g. a recorded open failure) wins over
                // a late worker event.
                record.snapshot.state
            } else if record.snapshot.cancelling && matches!(state, DownloadState::Finished { .. })
            {
                DownloadState::Cancelled
            } else {
                state
            };
            if let DownloadState::Finished { bytes } = record.snapshot.state {
                record.snapshot.copied_bytes = bytes;
            }
            if record.snapshot.state.is_terminal() {
                record.finished_at = Some(now);
                record.snapshot.speed_bps = None;
                record.speed.clear();
            }
            report.finished.push(record.snapshot.clone());
        }
        for record in &mut self.records {
            let end = record.finished_at.unwrap_or(now);
            let elapsed = end
                .saturating_duration_since(record.snapshot.started)
                .as_secs();
            if record.snapshot.elapsed_secs != elapsed {
                record.snapshot.elapsed_secs = elapsed;
                report.changed = true;
            }
            if record.snapshot.state.is_terminal() {
                record.speed.clear();
                if record.snapshot.speed_bps.take().is_some() {
                    report.changed = true;
                }
                continue;
            }
            if let Some(bytes) = record.snapshot.copied_bytes
                && let Some(rate) = record.speed.sample(bytes, now)
                && record.snapshot.speed_bps != Some(rate)
            {
                record.snapshot.speed_bps = Some(rate);
                report.changed = true;
            }
        }
        report
    }

    pub(crate) fn tasks(&self) -> impl Iterator<Item = &DownloadSnapshot> {
        self.records.iter().map(|record| &record.snapshot)
    }

    #[cfg(test)]
    pub(crate) fn task(&self, id: DownloadId) -> Option<&DownloadSnapshot> {
        self.records
            .iter()
            .find(|record| record.snapshot.id == id)
            .map(|record| &record.snapshot)
    }
}

impl Drop for DownloadService {
    fn drop(&mut self) {
        // Ask running children to stop. The worker kills and reaps before it
        // returns, so a cancelled copy never reports an unowned child.
        for record in &self.records {
            if record.snapshot.is_running() {
                record.cancel.cancel();
            }
        }
        // Bounded cleanup: only directories with no files are removed. This
        // cannot destroy a downloaded item.
        for record in &self.records {
            cleanup_empty_dir(&record.snapshot.run_dir);
        }
    }
}

fn cleanup_empty_dir(path: &Path) {
    if let Ok(mut entries) = fs::read_dir(path)
        && entries.next().is_none()
    {
        let _ = fs::remove_dir(path);
    }
}

/// Opens the downloaded file with the system default application. This is the
/// only place that launches a non-rclone process. No path, stdout or stderr is
/// logged; a failure is reduced to a typed value for the failure panel.
pub(crate) fn open_with_default_app(result: &DownloadResult) -> Result<(), DownloadFailure> {
    #[cfg(target_os = "macos")]
    {
        open_with_command(result, "open")
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = result;
        Err(DownloadFailure::OpenFailed)
    }
}

/// Opens a downloaded local file in macOS Quick Look (`qlmanage -p`), falling
/// back to the system default opener if Quick Look fails or on non-macOS hosts.
pub(crate) fn open_quick_look(result: &DownloadResult) -> Result<(), DownloadFailure> {
    #[cfg(target_os = "macos")]
    {
        if !result.path.is_file() {
            return Err(DownloadFailure::OpenFailed);
        }
        let spawned = Command::new("qlmanage")
            .arg("-p")
            .arg(&result.path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        if spawned.is_ok() {
            return Ok(());
        }
        open_with_default_app(result)
    }
    #[cfg(not(target_os = "macos"))]
    {
        open_with_default_app(result)
    }
}

/// Reveals an already-downloaded local file (or opens its folder) in Finder.
/// Like the other launchers here it runs off the UI thread; no path is logged.
pub(crate) fn reveal_in_finder(path: &Path) -> Result<(), DownloadFailure> {
    #[cfg(target_os = "macos")]
    {
        reveal_with_command(path, "open")
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        Err(DownloadFailure::OpenFailed)
    }
}

fn reveal_with_command(path: &Path, command: &str) -> Result<(), DownloadFailure> {
    if !path.exists() {
        return Err(DownloadFailure::OpenFailed);
    }
    let mut process = Command::new(command);
    if path.is_dir() {
        process.arg(path);
    } else {
        process.arg("-R").arg(path);
    }
    match process
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
    {
        Ok(status) if status.success() => Ok(()),
        _ => Err(DownloadFailure::OpenFailed),
    }
}

fn open_with_command(result: &DownloadResult, command: &str) -> Result<(), DownloadFailure> {
    if !result.path.is_file() {
        return Err(DownloadFailure::OpenFailed);
    }
    let status = Command::new(command)
        .arg(&result.path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    match status {
        Ok(status) if status.success() => Ok(()),
        _ => Err(DownloadFailure::OpenFailed),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DownloadService, DownloadState, DragOutRun, DragOutUpdate, complete_drag_files,
        drag_out_plan, reveal_target, reveal_with_command, select_cached_drag_files,
        summarize_drag_out, unique_local_name,
    };
    use crate::models::download_model::{
        DownloadFailure, DownloadPlan, destination_in, safe_local_name,
    };
    use olyvo_domain::CloudPath;
    use std::{
        collections::{HashMap, HashSet},
        fs,
        path::{Path, PathBuf},
        time::Duration,
    };

    static INSTANCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

    fn service(executable: &str) -> (DownloadService, PathBuf) {
        let base = std::env::temp_dir().join(format!(
            "olyvo-download-service-test-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
            INSTANCE.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        ));
        fs::create_dir_all(&base).unwrap();
        (
            DownloadService::with_base(base.clone(), PathBuf::from(executable)),
            base,
        )
    }

    fn shim(name: &str, body: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "olyvo-shim-{}-{}-{}",
            std::process::id(),
            name,
            INSTANCE.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        ));
        fs::create_dir_all(&dir).unwrap();
        let script = dir.join("rclone.sh");
        fs::write(&script, format!("#!/bin/sh\n{body}\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = fs::metadata(&script).unwrap().permissions();
            permissions.set_mode(0o700);
            fs::set_permissions(&script, permissions).unwrap();
        }
        (script, dir)
    }

    fn plan(name: &str) -> DownloadPlan {
        DownloadPlan {
            source: CloudPath::parse("drive:docs/report.pdf").unwrap(),
            name: name.to_owned(),
            bytes: Some(4),
        }
    }

    #[test]
    fn a_reserved_destination_does_not_exist_before_the_copy() {
        let (mut service, base) = service("/bin/false");
        let id = service.start(plan("report.pdf")).unwrap();
        let snapshot = service.task(id).unwrap();
        let path = snapshot.path.clone();
        assert!(!path.exists());
        assert!(path.starts_with(&base));
        assert!(snapshot.run_dir.is_dir());
        // Another action never reuses the path: every action has its own run.
        let sibling = service.start(plan("report.pdf")).unwrap();
        let sibling_path = service.task(sibling).unwrap().path.clone();
        assert_ne!(sibling_path, path);
        drop(service);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_failed_copy_reports_copy_failed_without_opening() {
        let (script, shim_dir) = shim("nonzero", "exit 7");
        let (mut service, base) = service(script.to_string_lossy().as_ref());
        let id = service.start(plan("report.pdf")).unwrap();
        let mut state = None;
        for _ in 0..120 {
            let report = service.poll(std::time::Instant::now());
            if let Some(finished) = report.finished.last() {
                state = Some(finished.state);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            state,
            Some(DownloadState::Failed(DownloadFailure::CopyFailed))
        );
        assert!(!service.task(id).unwrap().path.exists());
        drop(service);
        let _ = fs::remove_dir_all(&base);
        let _ = fs::remove_dir_all(&shim_dir);
    }

    #[test]
    fn cancellation_is_reported_only_after_the_worker_finishes() {
        let (mut service, base) = service("/bin/sleep");
        let id = service.start(plan("slow.pdf")).unwrap();
        assert!(service.cancel(id));
        assert!(service.task(id).unwrap().cancelling);
        assert!(!service.cancel(id));
        let mut state = None;
        for _ in 0..120 {
            let report = service.poll(std::time::Instant::now());
            if let Some(finished) = report.finished.last() {
                state = Some(finished.state);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(state, Some(DownloadState::Cancelled));
        drop(service);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_zero_byte_destination_is_not_reported_as_downloaded() {
        let (script, shim_dir) = shim("success-no-write", "exit 0");
        let (mut service, base) = service(script.to_string_lossy().as_ref());
        let _id = service.start(plan("empty.pdf")).unwrap();
        let mut state = None;
        for _ in 0..120 {
            let report = service.poll(std::time::Instant::now());
            if let Some(finished) = report.finished.last() {
                state = Some(finished.state);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            state,
            Some(DownloadState::Failed(DownloadFailure::CopyFailed))
        );
        drop(service);
        let _ = fs::remove_dir_all(&base);
        let _ = fs::remove_dir_all(&shim_dir);
    }

    #[test]
    fn copyto_argv_is_readonly_and_has_null_stdio() {
        let dir = std::env::temp_dir().join(format!(
            "olyvo-argv-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let script = dir.join("argv.sh");
        let log = dir.join("argv.log");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nprintf 'data' > \"$3\"\n",
                log.display()
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = fs::metadata(&script).unwrap().permissions();
            permissions.set_mode(0o700);
            fs::set_permissions(&script, permissions).unwrap();
        }
        let (mut service, base) = service(script.to_string_lossy().as_ref());
        let id = service.start(plan("argv.pdf")).unwrap();
        let path = service.task(id).unwrap().path.clone();
        let mut state = None;
        for _ in 0..120 {
            let report = service.poll(std::time::Instant::now());
            if let Some(finished) = report.finished.last() {
                state = Some(finished.state);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(matches!(state, Some(DownloadState::Finished { .. })));
        let argv = fs::read_to_string(&log).unwrap();
        let lines: Vec<&str> = argv.lines().collect();
        assert_eq!(lines[0], "copyto");
        assert_eq!(lines[1], "drive:docs/report.pdf");
        assert_eq!(lines[2], path.to_string_lossy().as_ref());
        assert_eq!(lines[3], "--ignore-existing");
        assert_eq!(lines[4], "--stats=0");
        assert_eq!(fs::read(&path).unwrap(), b"data");
        drop(service);
        let _ = fs::remove_dir_all(&base);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_open_executable_is_a_typed_failure() {
        let (mut service, base) = service("/bin/false");
        let id = service.start(plan("report.pdf")).unwrap();
        let path = service.task(id).unwrap().path.clone();
        fs::write(&path, b"data").unwrap();
        let result = crate::models::download_model::DownloadResult {
            name: "report.pdf".to_owned(),
            path: path.clone(),
            bytes: Some(4),
        };
        assert_eq!(
            super::open_with_command(&result, "/olyvo-missing-open").unwrap_err(),
            DownloadFailure::OpenFailed
        );
        drop(service);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_recorded_open_failure_survives_later_polls() {
        let (script, shim_dir) = shim("finish", "printf 'data' > \"$3\"\nexit 0");
        let (mut service, base) = service(script.to_string_lossy().as_ref());
        let id = service.start(plan("report.pdf")).unwrap();
        let mut state = None;
        for _ in 0..120 {
            let report = service.poll(std::time::Instant::now());
            if let Some(finished) = report.finished.last() {
                state = Some(finished.state);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(matches!(state, Some(DownloadState::Finished { .. })));
        assert!(service.record_failure(id, DownloadFailure::OpenFailed));
        for _ in 0..5 {
            let report = service.poll(std::time::Instant::now());
            assert!(report.finished.is_empty());
            assert_eq!(
                service.task(id).unwrap().state,
                DownloadState::Failed(DownloadFailure::OpenFailed)
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(service);
        let _ = fs::remove_dir_all(&base);
        let _ = fs::remove_dir_all(&shim_dir);
    }

    #[test]
    fn notifier_signal_wakes_on_download_worker_events() {
        use crate::infra::async_signal::AsyncSignal;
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

        let (script, shim_dir) = shim("notify-finish", "printf 'data' > \"$3\"\nexit 0");
        let (mut service, base) = service(script.to_string_lossy().as_ref());
        let (sig_tx, mut sig_rx) = AsyncSignal::pair();
        service.set_notifier(sig_tx);

        let waker = noop_waker();
        let mut cx = Context::from_waker(&waker);
        {
            let mut fut = sig_rx.notified();
            assert_eq!(Pin::new(&mut fut).poll(&mut cx), Poll::Pending);
        }

        let _id = service.start(plan("report.pdf")).unwrap();
        let mut finished = false;
        for _ in 0..120 {
            let report = service.poll(std::time::Instant::now());
            if !report.finished.is_empty() {
                finished = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(finished);

        let mut fut = sig_rx.notified();
        assert_eq!(Pin::new(&mut fut).poll(&mut cx), Poll::Ready(()));
        drop(service);
        let _ = fs::remove_dir_all(&base);
        let _ = fs::remove_dir_all(&shim_dir);
    }

    #[test]
    fn drag_out_plans_name_the_remote_file_and_keep_size_unknown() {
        let path = CloudPath::parse("drive:docs/2026/report.pdf").unwrap();
        let planned = drag_out_plan(path.clone()).unwrap();
        assert_eq!(planned.source, path);
        assert_eq!(planned.name, "report.pdf");
        assert_eq!(planned.bytes, None);
        assert!(drag_out_plan(CloudPath::root("drive").unwrap()).is_none());
    }

    #[test]
    fn cached_drag_files_skip_directories_and_missing_paths_in_request_order() {
        let a = CloudPath::parse("drive:a.txt").unwrap();
        let b = CloudPath::parse("drive:b.txt").unwrap();
        let dir = CloudPath::parse("drive:folder").unwrap();
        let missing = CloudPath::parse("drive:c.txt").unwrap();
        let mut cache = HashMap::new();
        cache.insert(a.clone(), PathBuf::from("/tmp/run/a.txt"));
        cache.insert(b.clone(), PathBuf::from("/tmp/run/b.txt"));
        cache.insert(dir.clone(), PathBuf::from("/tmp/run/folder"));
        let items = vec![
            (b.clone(), false),
            (dir, true),
            (a.clone(), false),
            (missing, false),
        ];
        assert_eq!(
            select_cached_drag_files(&items, &cache, |path| path.ends_with("a.txt")
                || path.ends_with("b.txt")),
            vec![
                super::DragOutLocalFile {
                    source: b,
                    path: PathBuf::from("/tmp/run/b.txt"),
                },
                super::DragOutLocalFile {
                    source: a,
                    path: PathBuf::from("/tmp/run/a.txt"),
                },
            ]
        );
        // A stale cache entry whose file vanished is never offered.
        assert!(select_cached_drag_files(&items, &cache, |_| false).is_empty());
    }

    #[test]
    fn a_drag_is_complete_only_when_every_row_is_a_local_file() {
        let a = CloudPath::parse("drive:a.txt").unwrap();
        let b = CloudPath::parse("drive:b.txt").unwrap();
        let dir = CloudPath::parse("drive:folder").unwrap();
        let mut cache = HashMap::new();
        cache.insert(a.clone(), PathBuf::from("/tmp/run/a.txt"));
        assert!(
            complete_drag_files(&[(a.clone(), false), (b.clone(), false)], &cache, |_| true)
                .is_none()
        );
        // A directory can never be satisfied by this file drag-out.
        assert!(complete_drag_files(&[(dir, true)], &cache, |_| true).is_none());
        assert!(complete_drag_files(&[], &cache, |_| true).is_none());
        cache.insert(b.clone(), PathBuf::from("/tmp/run/b.txt"));
        assert_eq!(
            complete_drag_files(&[(a.clone(), false), (b.clone(), false)], &cache, |_| true)
                .map(|files| files.len()),
            Some(2)
        );
    }

    #[test]
    fn drag_out_summary_counts_only_terminal_outcomes() {
        let summary = summarize_drag_out([
            DownloadState::Finished { bytes: Some(1) },
            DownloadState::Failed(DownloadFailure::CopyFailed),
            DownloadState::Cancelled,
            DownloadState::Copying,
        ]);
        assert_eq!(
            summary,
            super::DragOutSummary {
                finished: 1,
                failed: 1,
                cancelled: 1,
                pending: 1,
            }
        );
        assert!(!summary.is_settled());
        assert!(summarize_drag_out([]).is_settled());
    }

    #[test]
    fn one_file_is_revealed_directly_and_many_reveal_their_run_folder() {
        let run = PathBuf::from("/tmp/run");
        assert_eq!(reveal_target(&run, &[]), run);
        assert_eq!(
            reveal_target(&run, &[PathBuf::from("/tmp/run/a")]),
            PathBuf::from("/tmp/run/a")
        );
        assert_eq!(
            reveal_target(
                &run,
                &[PathBuf::from("/tmp/run/a"), PathBuf::from("/tmp/run/b")]
            ),
            run
        );
    }

    #[test]
    fn duplicate_drag_out_names_never_collide() {
        let mut taken = HashSet::new();
        assert_eq!(unique_local_name("report.pdf", &mut taken), "report.pdf");
        assert_eq!(
            unique_local_name("report.pdf", &mut taken),
            "report (2).pdf"
        );
        assert_eq!(
            unique_local_name("report.pdf", &mut taken),
            "report (3).pdf"
        );
        assert_eq!(unique_local_name("README", &mut taken), "README");
        assert_eq!(unique_local_name("README", &mut taken), "README (2)");
    }

    #[test]
    fn a_batch_shares_one_run_directory_and_deconflicts_names() {
        let (mut service, base) = service("/bin/false");
        let batch = service
            .start_batch(vec![plan("same.pdf"), plan("same.pdf")])
            .unwrap();
        assert_eq!(batch.started.len(), 2);
        assert!(batch.failed.is_empty());
        let paths: Vec<PathBuf> = batch
            .started
            .iter()
            .map(|(id, _)| service.task(*id).unwrap().path.clone())
            .collect();
        assert!(paths.iter().all(|path| path.starts_with(&batch.run_dir)));
        assert_ne!(paths[0], paths[1]);
        assert!(batch.run_dir.starts_with(&base));
        drop(service);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_batch_starts_every_requested_file() {
        let (mut service, base) = service("/bin/false");
        let plans = (0..21)
            .map(|index| plan(&format!("f{index}.pdf")))
            .collect();
        let batch = service.start_batch(plans).unwrap();
        assert_eq!(batch.started.len(), 21);
        assert!(batch.failed.is_empty());
        assert_eq!(service.tasks().count(), 21);
        drop(service);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn download_records_are_kept_for_the_whole_session() {
        let (mut service, base) = service("/bin/false");
        for index in 0..12 {
            service.start(plan(&format!("f{index}.pdf"))).unwrap();
        }
        assert_eq!(service.tasks().count(), 12);
        drop(service);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn long_duplicate_names_stay_distinct_after_the_final_truncation() {
        let mut taken = HashSet::new();
        let first = unique_local_name(&"a".repeat(130), &mut taken);
        let second = unique_local_name(&"a".repeat(131), &mut taken);
        assert_ne!(first, second);
        // Both are already final: a second sanitize must not change them.
        assert_eq!(safe_local_name(&first), first);
        assert_eq!(safe_local_name(&second), second);
        let run = PathBuf::from("/tmp/run");
        assert_ne!(destination_in(&run, &first), destination_in(&run, &second));
        assert!(second.contains("(2)"), "{second}");
    }

    #[test]
    fn a_drag_out_run_settles_once_and_caches_only_finished_items() {
        let a = CloudPath::parse("drive:a.txt").unwrap();
        let b = CloudPath::parse("drive:b.txt").unwrap();
        let mut run = DragOutRun::new(PathBuf::from("/tmp/run"), vec![(1, a.clone()), (2, b)]);

        let first = run.apply(
            1,
            DownloadState::Finished { bytes: Some(4) },
            Path::new("/tmp/run/a.txt"),
        );
        assert_eq!(first.cached, Some((a, PathBuf::from("/tmp/run/a.txt"))));
        assert!(first.settled.is_none());

        // A duplicate terminal event changes nothing.
        assert_eq!(
            run.apply(
                1,
                DownloadState::Finished { bytes: Some(4) },
                Path::new("/tmp/run/a.txt")
            ),
            DragOutUpdate::default()
        );
        // Unknown ids change nothing either.
        assert_eq!(
            run.apply(99, DownloadState::Cancelled, Path::new("/tmp/run/x")),
            DragOutUpdate::default()
        );

        // The last item settles the run exactly once; a failure is not cached
        // and the batch is not reported as complete.
        let last = run.apply(
            2,
            DownloadState::Failed(DownloadFailure::CopyFailed),
            Path::new("/tmp/run/b.txt"),
        );
        assert!(last.cached.is_none());
        let settled = last.settled.expect("the last item settles the run");
        assert_eq!(settled.summary.finished, 1);
        assert_eq!(settled.summary.failed, 1);
        assert!(!settled.summary.is_complete());
        assert_eq!(settled.files, vec![PathBuf::from("/tmp/run/a.txt")]);
        assert!(
            run.apply(2, DownloadState::Cancelled, Path::new("/tmp/run/b.txt"))
                .settled
                .is_none()
        );
    }

    #[test]
    fn a_partial_drag_out_summary_is_never_complete() {
        let partial = summarize_drag_out([
            DownloadState::Finished { bytes: None },
            DownloadState::Cancelled,
        ]);
        assert!(partial.is_settled());
        assert!(!partial.is_complete());
        let complete = summarize_drag_out([DownloadState::Finished { bytes: None }]);
        assert!(complete.is_complete());
        assert!(!summarize_drag_out([]).is_complete());
    }

    #[test]
    fn reveal_refuses_missing_paths_and_failed_openers() {
        assert_eq!(
            reveal_with_command(std::path::Path::new("/definitely/missing/olyvo"), "open"),
            Err(DownloadFailure::OpenFailed)
        );
        let file = std::env::temp_dir().join(format!(
            "olyvo-reveal-test-{}-{}",
            std::process::id(),
            INSTANCE.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        ));
        fs::write(&file, b"x").unwrap();
        assert_eq!(
            reveal_with_command(&file, "/bin/false"),
            Err(DownloadFailure::OpenFailed)
        );
        let _ = fs::remove_file(&file);
    }

    #[test]
    fn speed_bps_is_sampled_from_successive_poll_observations_only() {
        use super::{DownloadEvent, DownloadRecord, SpeedMeter};
        use olyvo_transfer::CancelToken;

        let (mut service, base) = service("/bin/false");
        let t0 = std::time::Instant::now();
        let id = 7;
        service.records.push(DownloadRecord {
            snapshot: super::DownloadSnapshot {
                id,
                name: "report.pdf".to_owned(),
                state: DownloadState::Copying,
                run_dir: base.clone(),
                path: base.join("report.pdf"),
                bytes: Some(400),
                copied_bytes: None,
                speed_bps: None,
                cancelling: false,
                elapsed_secs: 0,
                started: t0,
                audit_error: None,
            },
            cancel: CancelToken::new(),
            finished_at: None,
            speed: SpeedMeter::default(),
        });

        // The plan total is not an observation: no rate before real bytes.
        service.poll(t0 + Duration::from_secs(3));
        assert_eq!(service.task(id).unwrap().speed_bps, None);

        // The first real observation is only a baseline, never a rate.
        service
            .sender
            .send(DownloadEvent::Progress { id, bytes: 100 })
            .unwrap();
        service.poll(t0 + Duration::from_secs(4));
        assert_eq!(service.task(id).unwrap().copied_bytes, Some(100));
        assert_eq!(service.task(id).unwrap().speed_bps, None);

        // 300 new bytes over 1.5s = 200 B/s.
        service
            .sender
            .send(DownloadEvent::Progress { id, bytes: 400 })
            .unwrap();
        let report = service.poll(t0 + Duration::from_millis(5_500));
        assert_eq!(service.task(id).unwrap().speed_bps, Some(200));
        assert!(report.changed);

        // No new bytes over the next 2s is a measured zero, not unknown.
        service.poll(t0 + Duration::from_millis(7_500));
        assert_eq!(service.task(id).unwrap().speed_bps, Some(0));

        // Terminal completion clears the live rate.
        service
            .sender
            .send(DownloadEvent::State {
                id,
                state: DownloadState::Finished { bytes: Some(400) },
                audit_error: None,
            })
            .unwrap();
        let report = service.poll(t0 + Duration::from_secs(8));
        let settled = report.finished.last().unwrap();
        assert_eq!(settled.state, DownloadState::Finished { bytes: Some(400) });
        assert_eq!(settled.speed_bps, None);
        assert_eq!(service.task(id).unwrap().speed_bps, None);
        drop(service);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn download_service_writes_private_audit_with_relative_source_only() {
        use crate::models::activity_history::StoredActivityOutcome;
        use crate::services::download_audit::{DownloadAudit, DownloadAuditStatus};
        use std::sync::Arc;

        let (script, shim_dir) = shim("audit-finish", "printf 'data' > \"$3\"\nexit 0");
        let (base_service, base) = service(script.to_string_lossy().as_ref());
        let audit = Arc::new(DownloadAudit::new(base.join("downloads.jsonl")));
        let mut audited = base_service.with_audit(audit.clone());
        let _id = audited.start(plan("report.pdf")).unwrap();
        let mut finished = None;
        for _ in 0..240 {
            let report = audited.poll(std::time::Instant::now());
            if let Some(snapshot) = report.finished.last() {
                finished = Some(snapshot.state);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(matches!(finished, Some(DownloadState::Finished { .. })));
        drop(audited);

        let text = fs::read_to_string(audit.path()).unwrap();
        assert!(text.starts_with("{\"olyvo_downloads\":1}"));
        assert!(text.find("download_started").unwrap() < text.find("download_finished").unwrap());
        assert!(text.contains("\"source\":\"docs/report.pdf\""));
        assert!(!text.contains("drive:"), "the remote name is not recorded");
        assert!(
            !text.contains(base.to_str().unwrap()),
            "no local path is recorded"
        );
        assert!(!text.contains("bytes"), "no size is recorded");
        let history = audit.load().unwrap();
        assert!(history.download_started(1));
        assert_eq!(
            history.download_finished(1),
            Some(DownloadAuditStatus::Completed)
        );
        let records = history.activity_records();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].outcome, StoredActivityOutcome::Completed);
        assert_eq!(records[0].path, "docs/report.pdf");

        let (fail_script, fail_dir) = shim("audit-fail", "exit 7");
        let (fail_service, fail_base) = service(fail_script.to_string_lossy().as_ref());
        let fail_audit = Arc::new(DownloadAudit::new(fail_base.join("downloads.jsonl")));
        let mut failed_service = fail_service.with_audit(fail_audit.clone());
        failed_service.start(plan("broken.pdf")).unwrap();
        let mut failed = false;
        for _ in 0..240 {
            let report = failed_service.poll(std::time::Instant::now());
            if let Some(snapshot) = report.finished.last() {
                failed = matches!(snapshot.state, DownloadState::Failed(_));
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(failed);
        drop(failed_service);
        assert_eq!(
            fail_audit.load().unwrap().download_finished(1),
            Some(DownloadAuditStatus::Failed)
        );

        let _ = fs::remove_dir_all(&base);
        let _ = fs::remove_dir_all(&fail_base);
        let _ = fs::remove_dir_all(&shim_dir);
        let _ = fs::remove_dir_all(&fail_dir);
    }

    #[test]
    fn a_failing_download_audit_is_retained_without_blocking_the_download() {
        use crate::services::download_audit::DownloadAudit;
        use std::sync::Arc;

        let (script, shim_dir) = shim("audit-broken", "printf 'data' > \"$3\"\nexit 0");
        let (base_service, base) = service(script.to_string_lossy().as_ref());
        let audit_path = base.join("downloads.jsonl");
        // A newer-format header makes every append refuse instead of mixing.
        fs::write(&audit_path, "{\"olyvo_downloads\":2}\n").unwrap();
        let audit = Arc::new(DownloadAudit::new(&audit_path));
        let mut audited = base_service.with_audit(audit);
        let id = audited.start(plan("report.pdf")).unwrap();

        // The failed Started write is attached to the snapshot immediately and
        // does not prevent the download from running.
        let snapshot = audited.task(id).unwrap();
        assert_eq!(snapshot.state, DownloadState::Copying);
        assert_eq!(
            snapshot.audit_error.as_deref(),
            Some(super::DOWNLOAD_AUDIT_ERROR)
        );

        let mut finished = None;
        for _ in 0..240 {
            let report = audited.poll(std::time::Instant::now());
            if let Some(snapshot) = report.finished.last() {
                finished = Some(snapshot.clone());
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let finished = finished.expect("download settles despite audit failure");
        assert!(matches!(finished.state, DownloadState::Finished { .. }));
        assert_eq!(
            finished.audit_error.as_deref(),
            Some(super::DOWNLOAD_AUDIT_ERROR)
        );
        assert_eq!(
            audited.task(id).unwrap().audit_error.as_deref(),
            Some(super::DOWNLOAD_AUDIT_ERROR)
        );
        // The incompatible audit file was never modified by the failed writes.
        assert_eq!(
            fs::read_to_string(&audit_path).unwrap(),
            "{\"olyvo_downloads\":2}\n"
        );
        drop(audited);
        let _ = fs::remove_dir_all(&base);
        let _ = fs::remove_dir_all(&shim_dir);
    }
}
