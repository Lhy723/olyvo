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
            // Sleep in larger chunks: 1 ms wakeups overshoot under CI load,
            // making a 1.2 s copy take several seconds of wall clock.
            let step = remaining.min(Duration::from_millis(5));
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

    fn hash(&self, path: &CloudPath, cancel: &CancelToken) -> Result<Option<String>, BackendError> {
        if cancel.is_cancelled() {
            return Err(BackendError::cancelled());
        }
        let state = self.state.lock().unwrap();
        let unavailable = state.hash_unavailable.contains(&path.as_rclone_arg());
        Ok((state.hash != HashKind::None && !unavailable).then(|| "fake-content-hash".to_owned()))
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
fn approved_tasks_run_fifo_and_queued_cancel_costs_no_child() {
    let dir = temp_dir("fifo-cancel");
    let mut service = service_with_journal(&dir);
    let backend = FakeBackend::default();
    backend.file("drive:a.txt", 5);
    backend.file("drive:b.txt", 7);
    backend.set_delay(Duration::from_millis(40));
    let approve = |name: &str, bytes: u64| {
        let request = TransferRequest {
            source: cloud("drive:"),
            destination: cloud("backup:"),
            items: vec![file_root(name, Some(bytes))],
        };
        plan_with_backend(&backend, &request, &CancelToken::new())
            .unwrap()
            .approve()
    };
    let first = service.start(approve("a.txt", 5), backend.clone()).unwrap();
    let second = service.start(approve("b.txt", 7), backend.clone()).unwrap();
    assert_eq!(service.task(first).unwrap().state, TaskState::Running);
    assert_eq!(service.task(second).unwrap().state, TaskState::Queued);
    assert_eq!(service.task(second).unwrap().queue_position, Some(1));
    let started_before_cancel = backend.started();

    assert!(service.cancel(second));
    assert_eq!(service.task(second).unwrap().state, TaskState::Cancelled);
    assert!(
        !service.prioritize(second),
        "a cancelled task is no longer in the waiting queue"
    );
    assert_eq!(service.active_count(), 1);
    assert_eq!(
        backend.started(),
        started_before_cancel,
        "queued cancel must not spawn a child"
    );
    let finished = run_until_terminal(&mut service, Duration::from_secs(5));
    assert_eq!(finished.id, first);
    assert_eq!(finished.state, TaskState::Completed);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn more_than_old_queue_and_task_limits_are_all_accepted_and_retained() {
    let dir = temp_dir("many-tasks");
    let mut service = service_with_journal(&dir);
    let backend = FakeBackend::default();
    backend.set_delay(Duration::from_millis(10));
    let approve = |name: &str| {
        backend.file(&format!("drive:{name}"), 5);
        let request = TransferRequest {
            source: cloud("drive:"),
            destination: cloud("backup:"),
            items: vec![file_root(name, Some(5))],
        };
        plan_with_backend(&backend, &request, &CancelToken::new())
            .unwrap()
            .approve()
    };
    let ids: Vec<TaskId> = (0..20)
        .map(|index| {
            let name = format!("f{index}.txt");
            service.start(approve(&name), backend.clone()).unwrap()
        })
        .collect();
    assert_eq!(service.tasks().count(), 20);
    assert_eq!(service.task(ids[0]).unwrap().state, TaskState::Running);
    let last = ids.last().copied().unwrap();
    assert_eq!(service.task(last).unwrap().state, TaskState::Queued);
    assert_eq!(
        service.task(last).unwrap().queue_position,
        Some(19),
        "every approved transfer waits in FIFO order"
    );

    for expected in ids {
        let finished = run_until_terminal(&mut service, Duration::from_secs(10));
        assert_eq!(finished.id, expected);
        assert_eq!(finished.state, TaskState::Completed);
    }
    assert_eq!(
        service.tasks().count(),
        20,
        "all session tasks stay visible after they finish"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn next_approved_task_starts_only_after_the_running_task_finishes() {
    let dir = temp_dir("fifo-order");
    let mut service = service_with_journal(&dir);
    let backend = FakeBackend::default();
    backend.file("drive:a.txt", 5);
    backend.file("drive:b.txt", 7);
    backend.set_delay(Duration::from_millis(40));
    let approve = |name: &str, bytes: u64| {
        let request = TransferRequest {
            source: cloud("drive:"),
            destination: cloud("backup:"),
            items: vec![file_root(name, Some(bytes))],
        };
        plan_with_backend(&backend, &request, &CancelToken::new())
            .unwrap()
            .approve()
    };
    let first = service.start(approve("a.txt", 5), backend.clone()).unwrap();
    let second = service.start(approve("b.txt", 7), backend.clone()).unwrap();
    let first_done = run_until_terminal(&mut service, Duration::from_secs(5));
    assert_eq!(first_done.id, first);
    assert_eq!(service.task(second).unwrap().state, TaskState::Running);
    let second_done = run_until_terminal(&mut service, Duration::from_secs(5));
    assert_eq!(second_done.id, second);
    assert_eq!(
        backend.copy_calls(),
        vec!["backup:a.txt".to_owned(), "backup:b.txt".to_owned()]
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn prioritizing_the_third_task_runs_one_three_two_without_interrupting_one() {
    let dir = temp_dir("prioritize-order");
    let mut service = service_with_journal(&dir);
    let backend = FakeBackend::default();
    backend.file("drive:a.txt", 5);
    backend.file("drive:b.txt", 7);
    backend.file("drive:c.txt", 9);
    backend.set_delay(Duration::from_millis(250));
    let approve = |name: &str, bytes: u64| {
        let request = TransferRequest {
            source: cloud("drive:"),
            destination: cloud("backup:"),
            items: vec![file_root(name, Some(bytes))],
        };
        plan_with_backend(&backend, &request, &CancelToken::new())
            .unwrap()
            .approve()
    };
    let first = service.start(approve("a.txt", 5), backend.clone()).unwrap();
    let second = service.start(approve("b.txt", 7), backend.clone()).unwrap();
    let third = service.start(approve("c.txt", 9), backend.clone()).unwrap();

    assert_eq!(service.task(first).unwrap().state, TaskState::Running);
    assert_eq!(service.task(second).unwrap().state, TaskState::Queued);
    assert_eq!(service.task(third).unwrap().state, TaskState::Queued);
    assert_eq!(service.task(second).unwrap().queue_position, Some(1));
    assert_eq!(service.task(third).unwrap().queue_position, Some(2));
    assert!(!service.task(first).unwrap().can_prioritize());
    assert!(!service.task(second).unwrap().can_prioritize());
    assert!(service.task(third).unwrap().can_prioritize());

    assert!(
        !service.prioritize(first),
        "running tasks cannot be reordered"
    );
    assert!(
        !service.prioritize(second),
        "the waiting-queue head is a no-op"
    );
    assert!(!service.prioritize(999), "unknown tasks are rejected");
    let started_before = backend.started();
    assert!(service.prioritize(third));
    assert!(!service.prioritize(third), "prioritizing twice is a no-op");
    assert_eq!(service.task(third).unwrap().queue_position, Some(1));
    assert_eq!(service.task(second).unwrap().queue_position, Some(2));
    assert!(!service.task(third).unwrap().can_prioritize());
    assert!(service.task(second).unwrap().can_prioritize());
    assert_eq!(service.task(first).unwrap().state, TaskState::Running);
    assert!(!service.task(first).unwrap().cancelling);
    assert_eq!(
        backend.started(),
        started_before,
        "reorder must not spawn work"
    );
    assert_eq!(
        backend.reaped(),
        0,
        "reorder must not interrupt the running task"
    );

    let first_done = run_until_terminal(&mut service, Duration::from_secs(5));
    assert_eq!(first_done.id, first);
    assert_eq!(first_done.state, TaskState::Completed);
    assert!(
        !service.prioritize(first),
        "terminal tasks cannot be reordered"
    );
    let prioritized_done = run_until_terminal(&mut service, Duration::from_secs(5));
    assert_eq!(prioritized_done.id, third);
    assert_eq!(prioritized_done.state, TaskState::Completed);
    let last_done = run_until_terminal(&mut service, Duration::from_secs(5));
    assert_eq!(last_done.id, second);
    assert_eq!(last_done.state, TaskState::Completed);
    assert_eq!(
        backend.copy_calls(),
        vec![
            "backup:a.txt".to_owned(),
            "backup:c.txt".to_owned(),
            "backup:b.txt".to_owned()
        ],
        "execution order must be 1 -> 3 -> 2"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn failed_retry_items_exclude_copied_and_skipped_rows() {
    let dir = temp_dir("failed-retry-items");
    let mut service = service_with_journal(&dir);
    let backend = FakeBackend::default();
    backend.file("drive:a.txt", 5);
    backend.file("drive:b.txt", 7);
    backend
        .state
        .lock()
        .unwrap()
        .fail_copy
        .push("backup:b.txt".to_owned());
    let request = TransferRequest {
        source: cloud("drive:"),
        destination: cloud("backup:"),
        items: vec![file_root("a.txt", Some(5)), file_root("b.txt", Some(7))],
    };
    let approved = plan_with_backend(&backend, &request, &CancelToken::new())
        .unwrap()
        .approve();
    service.start(approved, backend).unwrap();
    let finished = run_until_terminal(&mut service, Duration::from_secs(5));
    assert_eq!(finished.copied, 1);
    assert_eq!(finished.failed, 1);
    let retry = finished.failed_retry_items();
    assert_eq!(retry.len(), 1);
    assert_eq!(retry[0].name, "b.txt");
    assert_eq!(retry[0].bytes, None, "retry must re-list live size");
    let _ = fs::remove_dir_all(&dir);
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
    let mut observed_started = None;
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(1_150) {
        let report = service.poll(Instant::now());
        let snapshot = service.tasks().next().unwrap();
        assert_eq!(snapshot.state, TaskState::Running);
        assert_eq!(snapshot.done(), 0, "no item finished yet");
        observed_started = Some(snapshot.started);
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

    // The copy itself is wall-clock delayed; CI runners can stall it well
    // past the nominal 1.2 s.
    let finished = run_until_terminal(&mut service, Duration::from_secs(15));
    assert_eq!(finished.state, TaskState::Completed);
    assert_eq!(
        finished.started,
        observed_started.expect("a running snapshot was observed"),
        "the real start instant stays frozen on the terminal snapshot"
    );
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
    let record = TaskRecord::begin(
        1,
        &approved,
        TransferCapabilities::default(),
        crate::infra::settings::TransferBandwidthLimit::Unlimited,
    );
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
    let mut record = TaskRecord::begin(
        1,
        &approved,
        TransferCapabilities::default(),
        crate::infra::settings::TransferBandwidthLimit::Unlimited,
    );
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
    // A disabled or failed probe is not a claim about the provider.
    let default = capability_snapshot(olyvo_transfer::BackendCapabilities::default(), false);
    assert!(!default.probed);
    assert!(capability_note(&default).contains("能力探测未完成"));

    // A completed probe that advertised no usable hash is a different message.
    let completed = capability_snapshot(olyvo_transfer::BackendCapabilities::default(), true);
    assert!(completed.probed);
    assert_eq!(completed.hash, HashCapability::Unavailable);
    assert!(capability_note(&completed).contains("QuickXor"));
    assert_eq!(default.server_side_copy, CapabilityAvailability::Unknown);
    assert_eq!(default.case_sensitivity, None);
    assert_eq!(default.mod_time, CapabilityAvailability::Unknown);
    assert_eq!(default.versioning, CapabilityAvailability::Unknown);

    let probed = capability_snapshot(
        olyvo_transfer::BackendCapabilities {
            hash: HashKind::Md5,
            server_side_copy: CapabilityAvailability::Supported,
            case_sensitivity: Some(CaseSensitivity::Sensitive),
            mod_time: CapabilityAvailability::Unsupported,
            versioning: CapabilityAvailability::Supported,
        },
        true,
    );
    assert!(probed.probed);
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
    let record = TaskRecord::begin(
        1,
        &approved,
        probed,
        crate::infra::settings::TransferBandwidthLimit::Unlimited,
    );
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
        Some(r#"{"Hashes":["sha256"],"Precision":1,"Features":{"Copy":true,"Versioning":true}}"#),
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
    let outcome_fallback = plan_remote_with_client(fallback_client, &request, &CancelToken::new())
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

#[test]
fn item_snapshots_expose_planned_and_finished_items_in_path_order() {
    let backend = FakeBackend::default();
    backend.dir("drive:folder");
    backend.file("drive:folder/b.txt", 2);
    backend.file("drive:folder/sub/a.txt", 3);
    let request = TransferRequest {
        source: cloud("drive:"),
        destination: cloud("backup:"),
        items: vec![folder_root("folder")],
    };
    let approved = plan_with_backend(&backend, &request, &CancelToken::new())
        .unwrap()
        .approve();
    let mut record = TaskRecord::begin(
        1,
        &approved,
        TransferCapabilities::default(),
        crate::infra::settings::TransferBandwidthLimit::Unlimited,
    );

    let planned = record.item_snapshots();
    assert_eq!(planned.len(), 2);
    assert!(
        planned
            .iter()
            .all(|item| item.status == CopyItemStatus::Pending)
    );
    assert_eq!(planned[0].relative_path, "folder/b.txt");
    assert_eq!(planned[1].relative_path, "folder/sub/a.txt");
    assert!(planned.iter().all(|item| !item.is_dir));
    let generation_before = record.items_generation();

    record.apply(
        TaskEvent::ItemFinished {
            path: "folder/sub/a.txt".to_owned(),
            status: CopyItemStatus::Copied,
        },
        Instant::now(),
    );
    assert!(
        record.items_generation() > generation_before,
        "a real item status change bumps the item generation"
    );
    let updated = record.item_snapshots();
    let finished = updated
        .iter()
        .find(|item| item.relative_path == "folder/sub/a.txt")
        .unwrap();
    assert_eq!(finished.status, CopyItemStatus::Copied);
    let pending = updated
        .iter()
        .find(|item| item.relative_path == "folder/b.txt")
        .unwrap();
    assert_eq!(pending.status, CopyItemStatus::Pending);
}

#[test]
fn service_item_snapshots_are_keyed_by_task_id() {
    let dir = temp_dir("item-snapshots");
    let mut service = service_with_journal(&dir);
    let backend = FakeBackend::default();
    backend.dir("drive:folder");
    backend.file("drive:folder/a.txt", 5);
    backend.set_delay(Duration::from_millis(200));
    let request = TransferRequest {
        source: cloud("drive:"),
        destination: cloud("backup:"),
        items: vec![folder_root("folder")],
    };
    let approved = plan_with_backend(&backend, &request, &CancelToken::new())
        .unwrap()
        .approve();
    let id = service.start(approved, backend).unwrap();
    let snapshots = service.item_snapshots();
    let cached = snapshots
        .get(&id)
        .expect("task evidence is keyed by its id");
    assert_eq!(cached.items.len(), 1);
    assert_eq!(cached.items[0].relative_path, "folder/a.txt");
    assert_eq!(cached.items[0].status, CopyItemStatus::Pending);
    let again = service.item_snapshots();
    assert!(
        Arc::ptr_eq(&cached.items, &again.get(&id).unwrap().items),
        "unchanged items reuse the shared snapshot instead of re-cloning paths"
    );
    assert_eq!(
        cached.generation,
        again.get(&id).unwrap().generation,
        "generation stays stable while no item status changes"
    );
    let _ = service.cancel(id);
    let _ = fs::remove_dir_all(&dir);
}
