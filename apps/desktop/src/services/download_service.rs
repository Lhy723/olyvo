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
    },
};
use olyvo_transfer::CancelToken;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};

const MAX_TASKS: usize = 8;
const POLL_INTERVAL: Duration = Duration::from_millis(100);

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
    pub(crate) cancelling: bool,
    pub(crate) elapsed_secs: u64,
    pub(crate) started: Instant,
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

struct DownloadRecord {
    snapshot: DownloadSnapshot,
    cancel: CancelToken,
    finished_at: Option<Instant>,
}

enum DownloadEvent {
    State {
        id: DownloadId,
        state: DownloadState,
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
}

impl DownloadService {
    pub(crate) fn new() -> Self {
        Self::with_base(std::env::temp_dir(), PathBuf::from("rclone"))
    }

    #[allow(dead_code)]
    pub(crate) fn new_with_signal(signal: SignalSender) -> Self {
        Self::new().with_notifier(signal)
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
        }
    }

    /// Reserves a private run directory and starts one background copy. The
    /// run directory is created before the worker starts so a filesystem
    /// failure can never be reported as a download.
    pub(crate) fn start(&mut self, plan: DownloadPlan) -> Result<DownloadId, DownloadFailure> {
        let run_dir = create_run_dir(&self.base_dir)?;
        let path = destination_in(&run_dir, &plan.name);
        // The run directory was just created. If the destination somehow
        // exists, refuse it: `copyto --ignore-existing` would skip it and the
        // size check could otherwise mistake stale content for this download.
        if path.exists() || path.symlink_metadata().is_ok() {
            return Err(DownloadFailure::TempDir);
        }

        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        let cancel = CancelToken::new();
        let snapshot = DownloadSnapshot {
            id,
            name: plan.name.clone(),
            state: DownloadState::Copying,
            run_dir: run_dir.clone(),
            path: path.clone(),
            bytes: plan.bytes,
            copied_bytes: None,
            cancelling: false,
            elapsed_secs: 0,
            started: Instant::now(),
        };
        self.records.push(DownloadRecord {
            snapshot,
            cancel: cancel.clone(),
            finished_at: None,
        });
        self.prune();

        let command = DownloadCommand {
            executable: self.executable.clone(),
            source: plan.source,
            destination: path,
        };
        let sender = self.sender.clone();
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
                let _ = sender.send(DownloadEvent::State { id, state });
            });
        if spawned.is_err() {
            if let Some(record) = self
                .records
                .iter_mut()
                .find(|record| record.snapshot.id == id)
            {
                record.snapshot.state = DownloadState::Failed(DownloadFailure::TempDir);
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
        true
    }

    /// Drains worker events and refreshes elapsed time. Call from the UI timer.
    pub(crate) fn poll(&mut self, now: Instant) -> DownloadPollReport {
        let mut report = DownloadPollReport::default();
        while let Ok(event) = self.events.try_recv() {
            report.changed = true;
            let (event_id, state) = match event {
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
                DownloadEvent::State { id, state } => (id, state),
            };
            let Some(record) = self
                .records
                .iter_mut()
                .find(|record| record.snapshot.id == event_id)
            else {
                continue;
            };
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
        }
        self.prune();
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

    fn prune(&mut self) {
        while self.records.len() > MAX_TASKS
            && let Some(index) = self
                .records
                .iter()
                .position(|record| record.snapshot.state.is_terminal())
        {
            let removed = self.records.remove(index);
            cleanup_empty_dir(&removed.snapshot.run_dir);
        }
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
    use super::{DownloadService, DownloadState};
    use crate::models::download_model::{DownloadFailure, DownloadPlan};
    use olyvo_domain::CloudPath;
    use std::{fs, path::PathBuf, time::Duration};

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
}
