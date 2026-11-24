mod support;

use olyvo_domain::{
    CloudPath, CopyItemStatus, CopyPreviewItem, CopyRecordState, JournalEvent, TransferState,
    VerificationLevel,
};
use olyvo_journal::TransferJournal;
use olyvo_transfer::{
    BackendCapabilities, CancelToken, HashKind, IssueReason, JournalSink, PlanOptions,
    TransferObserver, TransferPhase, plan, retry_plan,
};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};
use support::FakeBackend;

static COUNTER: AtomicU32 = AtomicU32::new(0);

fn temp_dir(name: &str) -> PathBuf {
    let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "olyvo-transfer-{}-{name}-{unique}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn journal_in(dir: &Path) -> TransferJournal {
    TransferJournal::new(dir.join("transfers.jsonl"))
}

fn cloud(input: &str) -> CloudPath {
    CloudPath::parse(input).unwrap()
}

fn folder_root(name: &str) -> CopyPreviewItem {
    CopyPreviewItem {
        name: name.to_owned(),
        is_dir: true,
        bytes: None,
    }
}

fn file_root(name: &str, bytes: Option<u64>) -> CopyPreviewItem {
    CopyPreviewItem {
        name: name.to_owned(),
        is_dir: false,
        bytes,
    }
}

/// Wraps a real journal and fails selected event kinds, so tests can prove the
/// partial-write policy without making the whole journal path unusable.
struct FailingJournal {
    journal: TransferJournal,
    fail_items: bool,
    fail_path: Option<String>,
    fail_finished: bool,
    item_attempts: AtomicUsize,
    cancel_on_first_item: Option<CancelToken>,
    cancelled: AtomicBool,
}

impl FailingJournal {
    fn failing_items(journal: TransferJournal) -> Self {
        Self {
            journal,
            fail_items: true,
            fail_path: None,
            fail_finished: false,
            item_attempts: AtomicUsize::new(0),
            cancel_on_first_item: None,
            cancelled: AtomicBool::new(false),
        }
    }

    fn failing_checkpoint_for(journal: TransferJournal, path: &str) -> Self {
        Self {
            journal,
            fail_items: false,
            fail_path: Some(path.to_owned()),
            fail_finished: false,
            item_attempts: AtomicUsize::new(0),
            cancel_on_first_item: None,
            cancelled: AtomicBool::new(false),
        }
    }

    fn failing_finished(journal: TransferJournal) -> Self {
        Self {
            journal,
            fail_items: false,
            fail_path: None,
            fail_finished: true,
            item_attempts: AtomicUsize::new(0),
            cancel_on_first_item: None,
            cancelled: AtomicBool::new(false),
        }
    }

    fn cancel_on_first_item(journal: TransferJournal, cancel: CancelToken) -> Self {
        Self {
            journal,
            fail_items: false,
            fail_path: None,
            fail_finished: false,
            item_attempts: AtomicUsize::new(0),
            cancel_on_first_item: Some(cancel),
            cancelled: AtomicBool::new(false),
        }
    }

    fn item_attempts(&self) -> usize {
        self.item_attempts.load(Ordering::Relaxed)
    }
}

impl JournalSink for FailingJournal {
    fn append(&self, event: &JournalEvent) -> io::Result<()> {
        match event {
            JournalEvent::ItemFinished { path, .. } => {
                self.item_attempts.fetch_add(1, Ordering::Relaxed);
                if let Some(cancel) = &self.cancel_on_first_item
                    && !self.cancelled.swap(true, Ordering::SeqCst)
                {
                    cancel.cancel();
                }
                if self.fail_items || self.fail_path.as_deref() == Some(path.as_str()) {
                    return Err(io::Error::other("simulated checkpoint failure"));
                }
            }
            JournalEvent::Finished { .. } if self.fail_finished => {
                return Err(io::Error::other("simulated terminal journal failure"));
            }
            _ => {}
        }
        self.journal.append(event)
    }
}

#[test]
fn execute_journals_before_the_first_write_and_records_terminal_state() {
    let dir = temp_dir("execute");
    let journal = journal_in(&dir);
    let backend = FakeBackend::new();
    backend.add_file("drive:a.txt", 5, "a");
    backend.add_file("drive:b.txt", 9, "b");
    backend.probe_journal(journal.path());

    let plan = plan(
        &backend,
        cloud("drive:"),
        cloud("backup:"),
        vec![file_root("a.txt", Some(5)), file_root("b.txt", Some(9))],
        &CancelToken::new(),
        PlanOptions::default(),
    )
    .unwrap();
    assert!(
        !journal.path().exists(),
        "planning must not create a journal"
    );
    let run_id = plan.run_id().to_owned();

    let outcome = plan
        .approve()
        .execute(&backend, &journal, &CancelToken::new());

    assert_eq!(outcome.state, TransferState::Completed);
    assert_eq!(outcome.copied_files(), 2);
    assert_eq!(outcome.skipped_files(), 0);
    assert_eq!(outcome.failed_files(), 0);
    assert_eq!(outcome.pending_files(), 0);
    assert_eq!(outcome.verification_level(), VerificationLevel::Size);
    assert!(outcome.journal_error.is_none());
    assert!(outcome.issues.is_empty(), "{:?}", outcome.issues);

    let snapshot = backend
        .journal_snapshot()
        .expect("journal is readable at the first copy");
    assert!(snapshot.contains("\"event\":\"started\""), "{snapshot}");
    assert!(snapshot.contains(&run_id), "{snapshot}");
    assert!(
        !snapshot.contains("\"event\":\"finished\""),
        "the run must still be open at the first write"
    );

    let loaded = journal.load().unwrap();
    assert_eq!(loaded.stats.skipped_lines, 0);
    assert_eq!(
        loaded.ignored_events(),
        0,
        "a healthy copy→verify run must not look untrustworthy"
    );
    let records = loaded.records();
    assert_eq!(records.len(), 1);
    let record = &records[0];
    assert_eq!(record.id, run_id);
    assert_eq!(record.state, CopyRecordState::Completed);
    assert_eq!(record.source, cloud("drive:"));
    assert_eq!(record.destination, cloud("backup:"));
    assert_eq!(record.items.len(), 2);
    assert!(
        record
            .items
            .iter()
            .all(|item| item.status == CopyItemStatus::Copied)
    );
    assert!(record.verification_issues.is_empty());
    assert!(!record.is_resumable());
    assert_eq!(record.item_checkpoints.len(), 2);
    for path in ["a.txt", "b.txt"] {
        let checkpoint = record.checkpoint(path).unwrap();
        assert_eq!(checkpoint.status, CopyItemStatus::Copied);
        assert_eq!(checkpoint.verification, VerificationLevel::Size);
    }
    assert_eq!(outcome.checkpoint_failures, 0);
    let raw = fs::read_to_string(journal.path()).unwrap();
    assert_eq!(
        raw.matches("\"event\":\"item_finished\"").count(),
        4,
        "two files x copy checkpoint + stronger verify checkpoint"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn per_item_checkpoint_failure_is_reported_and_never_faked() {
    let dir = temp_dir("checkpoint-failure");
    let inner = journal_in(&dir);
    let journal = FailingJournal::failing_items(inner.clone());
    let backend = FakeBackend::new();
    backend.add_file("drive:a.txt", 5, "a");

    let outcome = plan(
        &backend,
        cloud("drive:"),
        cloud("backup:"),
        vec![file_root("a.txt", Some(5))],
        &CancelToken::new(),
        PlanOptions::default(),
    )
    .unwrap()
    .approve()
    .execute(&backend, &journal, &CancelToken::new());

    // The copy and verification still happen; only the checkpoint evidence is
    // missing, and that is reported instead of being presented as completion.
    assert_eq!(outcome.state, TransferState::Completed);
    assert_eq!(outcome.copied_files(), 1);
    assert_eq!(outcome.verification_level(), VerificationLevel::Size);
    assert_eq!(
        outcome.checkpoint_failures, 2,
        "copy and verify checkpoints both failed"
    );
    assert!(outcome.journal_error.is_some());
    assert_eq!(journal.item_attempts(), 2);

    let loaded = inner.load().unwrap();
    assert_eq!(loaded.stats.skipped_lines, 0);
    let records = loaded.records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].state, CopyRecordState::Completed);
    assert!(
        records[0].item_checkpoints.is_empty(),
        "a failed checkpoint must not claim an item"
    );
    let raw = fs::read_to_string(inner.path()).unwrap();
    assert!(raw.contains("\"event\":\"started\""));
    assert!(raw.contains("\"event\":\"finished\""));
    assert!(!raw.contains("\"event\":\"item_finished\""));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn one_failed_checkpoint_does_not_block_other_items_or_fake_evidence() {
    let dir = temp_dir("checkpoint-failure-one");
    let inner = journal_in(&dir);
    let journal = FailingJournal::failing_checkpoint_for(inner.clone(), "a.txt");
    let backend = FakeBackend::new();
    backend.add_file("drive:a.txt", 5, "a");
    backend.add_file("drive:b.txt", 7, "b");

    let outcome = plan(
        &backend,
        cloud("drive:"),
        cloud("backup:"),
        vec![file_root("a.txt", Some(5)), file_root("b.txt", Some(7))],
        &CancelToken::new(),
        PlanOptions::default(),
    )
    .unwrap()
    .approve()
    .execute(&backend, &journal, &CancelToken::new());

    assert_eq!(outcome.state, TransferState::Completed);
    assert_eq!(
        outcome.checkpoint_failures, 2,
        "only a.txt's copy and verify checkpoints failed"
    );
    assert!(outcome.journal_error.is_some());

    let loaded = inner.load().unwrap();
    let records = loaded.records();
    assert_eq!(records.len(), 1);
    let record = &records[0];
    assert_eq!(record.state, CopyRecordState::Completed);
    assert!(
        record.checkpoint("a.txt").is_none(),
        "a checkpoint that was never persisted must not appear"
    );
    assert_eq!(
        record.checkpoint("b.txt").unwrap().verification,
        VerificationLevel::Size
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn crash_after_checkpoints_retries_only_unconfirmed_files() {
    let dir = temp_dir("crash-checkpoints");
    let inner = journal_in(&dir);
    // The terminal append fails, simulating a crash after the copy finished.
    let journal = FailingJournal::failing_finished(inner.clone());
    let backend = FakeBackend::new();
    backend.add_file("drive:docs/a.txt", 5, "a");
    backend.add_file("drive:docs/b.txt", 7, "b");
    backend.add_file("drive:docs/c.txt", 3, "c");
    backend.add_file("backup:docs/a.txt", 5, "a");
    backend.fail_copy("backup:docs/b.txt");

    let outcome = plan(
        &backend,
        cloud("drive:"),
        cloud("backup:"),
        vec![folder_root("docs")],
        &CancelToken::new(),
        PlanOptions::default(),
    )
    .unwrap()
    .approve()
    .execute(&backend, &journal, &CancelToken::new());
    assert_eq!(outcome.state, TransferState::Failed);
    assert!(outcome.journal_error.is_some());

    let loaded = inner.load().unwrap();
    assert_eq!(loaded.stats.skipped_lines, 0);
    let (mut records, fold_stats) = loaded.folded();
    assert_eq!(
        fold_stats.duplicate_events, 0,
        "the engine must not write a checkpoint that adds no evidence"
    );
    assert_eq!(loaded.ignored_events(), 0);
    let raw = fs::read_to_string(inner.path()).unwrap();
    assert_eq!(
        raw.matches("\"event\":\"item_finished\"").count(),
        4,
        "a (skipped), b (failed) and c (copied) with no redundant pair"
    );
    assert_eq!(records.len(), 1);
    let record = records.remove(0);
    // No finished event reached disk: the run is interrupted even though its
    // per-item checkpoints survived.
    assert_eq!(record.state, CopyRecordState::Interrupted);
    assert!(record.is_resumable());
    assert_eq!(
        record.checkpoint("docs/a.txt").unwrap().status,
        CopyItemStatus::Skipped
    );
    assert_eq!(
        record.checkpoint("docs/b.txt").unwrap().status,
        CopyItemStatus::Failed
    );
    assert_eq!(
        record.checkpoint("docs/c.txt").unwrap().status,
        CopyItemStatus::Copied
    );
    let mut confirmed = record.confirmed_paths();
    confirmed.sort_unstable();
    assert_eq!(confirmed, vec!["docs/a.txt", "docs/c.txt"]);

    // Retry still re-lists and verifies the destination; only the unconfirmed
    // file is copied.
    backend.clear_failures();
    let calls_before = backend.copy_calls().len();
    let retry = retry_plan(
        &backend,
        &record,
        &CancelToken::new(),
        PlanOptions::default(),
    )
    .unwrap();
    assert_eq!(retry.conflicts(), vec!["docs/a.txt", "docs/c.txt"]);
    let retry_outcome = retry
        .approve()
        .execute(&backend, &inner, &CancelToken::new());
    assert_eq!(retry_outcome.state, TransferState::Completed);
    assert_eq!(
        backend.copy_calls()[calls_before..].to_vec(),
        vec!["backup:docs/b.txt".to_owned()]
    );

    let loaded = inner.load().unwrap();
    let records = loaded.records();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].state, CopyRecordState::Interrupted);
    assert_eq!(records[1].state, CopyRecordState::Completed);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cancellation_checkpoints_only_resolved_items() {
    let dir = temp_dir("cancel-checkpoints");
    let journal = journal_in(&dir);
    let backend = FakeBackend::new();
    // One file per directory: each is its own batch group, so the cancelled
    // group cannot have copied the second file before the first checkpoint.
    backend.add_file("drive:one/a.txt", 5, "a");
    backend.add_file("drive:two/b.txt", 5, "b");
    let cancel = CancelToken::new();
    // Cancels as soon as the first per-item checkpoint is durable: a.txt is
    // resolved, the loop stops before b.txt is attempted.
    let sink = FailingJournal::cancel_on_first_item(journal.clone(), cancel.clone());

    let outcome = plan(
        &backend,
        cloud("drive:"),
        cloud("backup:"),
        vec![folder_root("one"), folder_root("two")],
        &CancelToken::new(),
        PlanOptions::default(),
    )
    .unwrap()
    .approve()
    .execute(&backend, &sink, &cancel);

    assert_eq!(outcome.state, TransferState::Cancelled);
    assert_eq!(outcome.copied_files(), 1);
    assert_eq!(outcome.pending_files(), 1);
    assert_eq!(backend.copy_calls(), vec!["backup:one/a.txt".to_owned()]);

    let loaded = journal.load().unwrap();
    let records = loaded.records();
    assert_eq!(records.len(), 1);
    let record = &records[0];
    assert_eq!(record.state, CopyRecordState::Cancelled);
    assert_eq!(record.item_checkpoints.len(), 1);
    assert_eq!(
        record.checkpoint("one/a.txt").unwrap().status,
        CopyItemStatus::Copied
    );
    assert!(
        record.checkpoint("two/b.txt").is_none(),
        "an unattempted file must not be checkpointed"
    );
    assert!(record.is_resumable());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn journal_failure_blocks_every_remote_write() {
    let dir = temp_dir("journal-start-failure");
    let journal_path = dir.join("transfers.jsonl");
    // A directory at the journal path makes the append fail before any write.
    fs::create_dir(&journal_path).unwrap();
    let journal = TransferJournal::new(&journal_path);
    let backend = FakeBackend::new();
    backend.add_file("drive:a.txt", 5, "a");

    let outcome = plan(
        &backend,
        cloud("drive:"),
        cloud("backup:"),
        vec![file_root("a.txt", Some(5))],
        &CancelToken::new(),
        PlanOptions::default(),
    )
    .unwrap()
    .approve()
    .execute(&backend, &journal, &CancelToken::new());

    assert_eq!(outcome.state, TransferState::Failed);
    assert!(outcome.journal_error.is_some());
    assert_eq!(outcome.pending_files(), 1);
    assert!(
        backend.copy_calls().is_empty(),
        "an unjournaled run must not write"
    );
    assert!(backend.created_dirs().is_empty());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn terminal_journal_failure_is_reported_without_losing_the_result() {
    let dir = temp_dir("journal-finish-failure");
    let journal = journal_in(&dir);
    let backend = FakeBackend::new();
    backend.add_file("drive:a.txt", 5, "a");
    backend.probe_journal(journal.path());
    backend.break_journal_on_first_copy(journal.path());

    let outcome = plan(
        &backend,
        cloud("drive:"),
        cloud("backup:"),
        vec![file_root("a.txt", Some(5))],
        &CancelToken::new(),
        PlanOptions::default(),
    )
    .unwrap()
    .approve()
    .execute(&backend, &journal, &CancelToken::new());

    assert_eq!(outcome.state, TransferState::Completed);
    assert_eq!(outcome.copied_files(), 1);
    assert!(
        outcome.journal_error.is_some(),
        "a failed terminal append must be visible"
    );
    let snapshot = backend.journal_snapshot().unwrap();
    assert!(snapshot.contains("\"event\":\"started\""));
    assert!(!snapshot.contains("\"event\":\"finished\""));
    assert!(journal.load().is_err());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cancellation_kills_and_reaps_and_stops_writes() {
    let dir = temp_dir("cancel");
    let journal = journal_in(&dir);
    let backend = FakeBackend::new();
    backend.add_file("drive:a.txt", 5, "a");
    backend.add_file("drive:b.txt", 5, "b");
    backend.add_file("drive:c.txt", 5, "c");
    backend.set_copy_delay(Duration::from_millis(200));

    let plan = plan(
        &backend,
        cloud("drive:"),
        cloud("backup:"),
        vec![
            file_root("a.txt", Some(5)),
            file_root("b.txt", Some(5)),
            file_root("c.txt", Some(5)),
        ],
        &CancelToken::new(),
        PlanOptions::default(),
    )
    .unwrap();

    let cancel = CancelToken::new();
    let worker_cancel = cancel.clone();
    let worker_backend = backend.clone();
    let worker_journal = journal.clone();
    let handle = thread::spawn(move || {
        plan.approve()
            .execute(&worker_backend, &worker_journal, &worker_cancel)
    });

    let mut spins = 0;
    while backend.started_copies() == 0 {
        thread::sleep(Duration::from_millis(1));
        spins += 1;
        assert!(spins < 5_000, "copy never started");
    }
    cancel.cancel();

    let outcome = handle.join().unwrap();
    assert_eq!(outcome.state, TransferState::Cancelled);
    assert!(outcome.cancelled());
    assert_eq!(
        backend.reaped_children(),
        1,
        "a cancelled copy must kill and reap its child"
    );
    assert_eq!(backend.active_children(), 0);
    assert!(
        backend.copy_calls().len() <= 2,
        "copying continued after cancellation: {:?}",
        backend.copy_calls()
    );
    assert!(outcome.pending_files() >= 1);

    let records = journal.load().unwrap().records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].state, CopyRecordState::Cancelled);
    assert!(records[0].is_resumable());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn pre_cancelled_run_journals_but_writes_nothing() {
    let dir = temp_dir("pre-cancelled");
    let journal = journal_in(&dir);
    let backend = FakeBackend::new();
    backend.add_file("drive:a.txt", 5, "a");

    let plan = plan(
        &backend,
        cloud("drive:"),
        cloud("backup:"),
        vec![file_root("a.txt", Some(5))],
        &CancelToken::new(),
        PlanOptions::default(),
    )
    .unwrap();
    let cancel = CancelToken::new();
    cancel.cancel();

    let outcome = plan.approve().execute(&backend, &journal, &cancel);
    assert_eq!(outcome.state, TransferState::Cancelled);
    assert_eq!(outcome.copied_files(), 0);
    assert_eq!(outcome.pending_files(), 1);
    assert!(backend.copy_calls().is_empty());

    let records = journal.load().unwrap().records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].state, CopyRecordState::Cancelled);
    assert_eq!(records[0].items[0].status, CopyItemStatus::Pending);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn retry_of_a_half_copied_folder_copies_only_unconfirmed_files() {
    let dir = temp_dir("retry");
    let journal = journal_in(&dir);
    let backend = FakeBackend::new();
    backend.add_file("drive:docs/a.txt", 5, "a");
    backend.add_file("drive:docs/b.txt", 7, "b");
    backend.add_file("drive:docs/c.txt", 3, "c");
    backend.add_file("backup:docs/a.txt", 5, "a");
    backend.fail_copy("backup:docs/b.txt");

    let first = plan(
        &backend,
        cloud("drive:"),
        cloud("backup:"),
        vec![folder_root("docs")],
        &CancelToken::new(),
        PlanOptions::default(),
    )
    .unwrap();
    assert_eq!(first.conflicts(), vec!["docs/a.txt"]);

    let first_outcome = first
        .approve()
        .execute(&backend, &journal, &CancelToken::new());
    assert_eq!(first_outcome.state, TransferState::Failed);
    assert_eq!(first_outcome.copied_files(), 1);
    assert_eq!(first_outcome.skipped_files(), 1);
    assert_eq!(first_outcome.failed_files(), 1);
    assert_eq!(
        backend.copy_calls(),
        vec!["backup:docs/b.txt", "backup:docs/c.txt"]
    );
    assert!(
        !backend
            .copy_calls()
            .iter()
            .any(|call| call == "backup:docs/a.txt"),
        "a confirmed file must not be copied again"
    );

    let mut records = journal.load().unwrap().records();
    assert_eq!(records.len(), 1);
    let record = records.remove(0);
    assert_eq!(record.state, CopyRecordState::Failed);
    assert_eq!(record.items[0].status, CopyItemStatus::Failed);
    assert!(record.is_resumable());

    backend.clear_failures();
    let calls_before = backend.copy_calls().len();
    let retry = retry_plan(
        &backend,
        &record,
        &CancelToken::new(),
        PlanOptions::default(),
    )
    .unwrap();
    assert_eq!(retry.conflicts(), vec!["docs/a.txt", "docs/c.txt"]);

    let retry_outcome = retry
        .approve()
        .execute(&backend, &journal, &CancelToken::new());
    assert_eq!(retry_outcome.state, TransferState::Completed);
    assert_eq!(retry_outcome.copied_files(), 1);
    assert_eq!(retry_outcome.skipped_files(), 2);
    assert_eq!(
        backend.copy_calls()[calls_before..].to_vec(),
        vec!["backup:docs/b.txt".to_owned()]
    );

    let records = journal.load().unwrap().records();
    assert_eq!(records.len(), 2);
    assert_eq!(records[1].state, CopyRecordState::Completed);
    assert!(!records[1].is_resumable());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_different_size_destination_is_reported_and_never_overwritten() {
    let dir = temp_dir("conflict");
    let journal = journal_in(&dir);
    let backend = FakeBackend::new();
    backend.add_file("drive:x.txt", 5, "source");
    backend.add_file("backup:x.txt", 4, "destination");

    let plan = plan(
        &backend,
        cloud("drive:"),
        cloud("backup:"),
        vec![file_root("x.txt", Some(5))],
        &CancelToken::new(),
        PlanOptions::default(),
    )
    .unwrap();
    assert_eq!(plan.conflicts(), vec!["x.txt"]);
    assert_eq!(plan.issues().len(), 1);

    let outcome = plan
        .approve()
        .execute(&backend, &journal, &CancelToken::new());
    assert_eq!(outcome.state, TransferState::Failed);
    assert_eq!(outcome.copied_files(), 0);
    assert_eq!(outcome.failed_files(), 1);
    assert!(backend.copy_calls().is_empty());
    assert_eq!(backend.object_bytes("backup:x.txt"), Some(Some(4)));
    assert!(
        outcome
            .issues
            .iter()
            .any(|issue| matches!(issue.reason, IssueReason::SizeMismatch { .. }))
    );

    let records = journal.load().unwrap().records();
    assert_eq!(records[0].state, CopyRecordState::Failed);
    assert_eq!(records[0].verification_issues, vec!["x.txt".to_owned()]);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn corrupt_journal_is_counted_and_never_auto_resumes() {
    let dir = temp_dir("corrupt-journal");
    let path = dir.join("transfers.jsonl");
    fs::write(
        &path,
        concat!(
            "{\"event\":\"started\",\"id\":\"run-1\",\"at\":100,",
            "\"source\":\"drive:Projects\",\"destination\":\"backup:Projects\",",
            "\"items\":[{\"name\":\"a.txt\",\"is_dir\":false}]}\n",
            "not json at all\n",
            "{\"event\":\"started\"",
        ),
    )
    .unwrap();
    let journal = TransferJournal::new(&path);
    let backend = FakeBackend::new();
    backend.add_file("drive:Projects/a.txt", 5, "a");

    let loaded = journal.load().unwrap();
    assert_eq!(loaded.stats.events, 1);
    assert_eq!(loaded.stats.skipped_lines, 2);
    let records = loaded.records();
    assert_eq!(records.len(), 1);
    assert!(records[0].is_interrupted());
    assert!(backend.copy_calls().is_empty(), "loading must not copy");

    // Only an explicit retry plans a re-list; it still performs no write.
    let retry = retry_plan(
        &backend,
        &records[0],
        &CancelToken::new(),
        PlanOptions::default(),
    )
    .unwrap();
    assert_eq!(retry.manifest().file_count(), 1);
    assert!(backend.copy_calls().is_empty());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn hash_verification_is_capability_aware() {
    let dir = temp_dir("hash-ok");
    let journal = journal_in(&dir);
    let backend = FakeBackend::new();
    backend.set_capabilities(BackendCapabilities {
        hash: HashKind::Sha256,
        ..BackendCapabilities::default()
    });
    backend.add_file("drive:a.txt", 5, "good");

    let outcome = plan(
        &backend,
        cloud("drive:"),
        cloud("backup:"),
        vec![file_root("a.txt", Some(5))],
        &CancelToken::new(),
        PlanOptions::default(),
    )
    .unwrap()
    .approve()
    .execute(&backend, &journal, &CancelToken::new());
    assert_eq!(outcome.state, TransferState::Completed);
    assert_eq!(outcome.verification_level(), VerificationLevel::Hash);
    let _ = fs::remove_dir_all(&dir);

    let dir = temp_dir("hash-bad");
    let journal = journal_in(&dir);
    let backend = FakeBackend::new();
    backend.set_capabilities(BackendCapabilities {
        hash: HashKind::Sha256,
        ..BackendCapabilities::default()
    });
    backend.add_file("drive:b.txt", 5, "good");
    backend.corrupt_digest("backup:b.txt");

    let outcome = plan(
        &backend,
        cloud("drive:"),
        cloud("backup:"),
        vec![file_root("b.txt", Some(5))],
        &CancelToken::new(),
        PlanOptions::default(),
    )
    .unwrap()
    .approve()
    .execute(&backend, &journal, &CancelToken::new());
    assert_eq!(outcome.state, TransferState::Failed);
    assert_eq!(outcome.verification_level(), VerificationLevel::Size);
    assert!(
        outcome
            .issues
            .iter()
            .any(|issue| matches!(issue.reason, IssueReason::HashMismatch))
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn empty_directories_are_created_and_verified() {
    let dir = temp_dir("empty-dir");
    let journal = journal_in(&dir);
    let backend = FakeBackend::new();
    backend.add_dir("drive:docs/empty");

    let plan = plan(
        &backend,
        cloud("drive:"),
        cloud("backup:"),
        vec![folder_root("docs")],
        &CancelToken::new(),
        PlanOptions::default(),
    )
    .unwrap();
    assert_eq!(plan.manifest().file_count(), 0);
    assert_eq!(plan.manifest().directory_count(), 1);

    let outcome = plan
        .approve()
        .execute(&backend, &journal, &CancelToken::new());
    assert_eq!(outcome.state, TransferState::Completed);
    assert_eq!(outcome.copied_directories(), 1);
    assert_eq!(outcome.verification_level(), VerificationLevel::Presence);
    assert_eq!(backend.created_dirs(), vec!["backup:docs/empty".to_owned()]);
    assert_eq!(
        outcome.manifest.empty_directories[0].relative_path,
        "docs/empty"
    );
    let raw = fs::read_to_string(journal.path()).unwrap();
    assert_eq!(
        raw.matches("\"event\":\"item_finished\"").count(),
        1,
        "the verify pass must not repeat the created directory's checkpoint"
    );

    let loaded = journal.load().unwrap();
    assert_eq!(
        loaded.ignored_events(),
        0,
        "an empty directory's single checkpoint is not untrustworthy"
    );
    let records = loaded.records();
    assert_eq!(records[0].state, CopyRecordState::Completed);
    assert_eq!(records[0].items[0].status, CopyItemStatus::Copied);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_destination_that_disappears_before_verification_is_not_claimed_verified() {
    let dir = temp_dir("disappear");
    let journal = journal_in(&dir);
    let backend = FakeBackend::new();
    backend.add_file("drive:x.txt", 5, "x");
    backend.add_file("backup:x.txt", 5, "x");

    let plan = plan(
        &backend,
        cloud("drive:"),
        cloud("backup:"),
        vec![file_root("x.txt", Some(5))],
        &CancelToken::new(),
        PlanOptions::default(),
    )
    .unwrap();
    assert_eq!(plan.conflicts(), vec!["x.txt"]);

    // The plan-time size check is stale once the object disappears.
    backend.remove("backup:x.txt");
    let outcome = plan
        .approve()
        .execute(&backend, &journal, &CancelToken::new());
    assert_eq!(outcome.state, TransferState::Failed);
    assert_eq!(outcome.copied_files(), 0);
    assert_eq!(outcome.failed_files(), 1);
    assert_eq!(outcome.verification_level(), VerificationLevel::None);
    assert!(backend.copy_calls().is_empty());
    assert!(
        outcome
            .issues
            .iter()
            .any(|issue| matches!(issue.reason, IssueReason::MissingAtDestination))
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_file_that_appears_after_planning_is_skipped_not_overwritten() {
    let dir = temp_dir("appears");
    let journal = journal_in(&dir);
    let backend = FakeBackend::new();
    backend.add_file("drive:x.txt", 5, "source");

    let plan = plan(
        &backend,
        cloud("drive:"),
        cloud("backup:"),
        vec![file_root("x.txt", Some(5))],
        &CancelToken::new(),
        PlanOptions::default(),
    )
    .unwrap();
    assert!(plan.conflicts().is_empty());

    // Another writer wins the race after planning. The backend must refuse to
    // overwrite; verification reports the different size.
    backend.add_file("backup:x.txt", 4, "race");
    let outcome = plan
        .approve()
        .execute(&backend, &journal, &CancelToken::new());
    assert_eq!(outcome.state, TransferState::Failed);
    assert_eq!(outcome.copied_files(), 0);
    assert_eq!(outcome.failed_files(), 1);
    assert_eq!(backend.object_bytes("backup:x.txt"), Some(Some(4)));
    assert_eq!(backend.copy_calls(), vec!["backup:x.txt".to_owned()]);
    assert!(
        outcome
            .issues
            .iter()
            .any(|issue| matches!(issue.reason, IssueReason::SizeMismatch { .. }))
    );

    let records = journal.load().unwrap().records();
    assert_eq!(records[0].state, CopyRecordState::Failed);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn crate_manifest_declares_no_forbidden_dependency() {
    let manifest = include_str!("../Cargo.toml");
    assert!(!manifest.contains("olyvo-rclone"));
    assert!(!manifest.contains("gpui"));
    assert!(!manifest.contains("olyvo-desktop"));
}

/// One callback observed during a run, in arrival order.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Observed {
    Phase(TransferPhase),
    Started(String, bool),
    Finished(String, CopyItemStatus, VerificationLevel),
}

/// Records callbacks and, at the first item start, a snapshot of the journal.
#[derive(Default)]
struct RecordingObserver {
    events: Mutex<Vec<Observed>>,
    journal_path: Option<PathBuf>,
    journal_at_first_start: Mutex<Option<String>>,
}

impl TransferObserver for RecordingObserver {
    fn phase(&self, phase: TransferPhase) {
        self.events.lock().unwrap().push(Observed::Phase(phase));
    }

    fn item_started(&self, relative_path: &str, is_dir: bool) {
        if let Some(path) = &self.journal_path {
            let mut snapshot = self.journal_at_first_start.lock().unwrap();
            if snapshot.is_none() {
                *snapshot = Some(fs::read_to_string(path).unwrap_or_default());
            }
        }
        self.events
            .lock()
            .unwrap()
            .push(Observed::Started(relative_path.to_owned(), is_dir));
    }

    fn item_finished(
        &self,
        relative_path: &str,
        status: CopyItemStatus,
        verification: VerificationLevel,
    ) {
        self.events.lock().unwrap().push(Observed::Finished(
            relative_path.to_owned(),
            status,
            verification,
        ));
    }
}

#[test]
fn observer_sees_phases_and_each_item_after_started_is_durable() {
    let dir = temp_dir("observer");
    let journal = journal_in(&dir);
    let backend = FakeBackend::new();
    backend.add_file("drive:a.txt", 5, "a");
    backend.add_file("drive:b.txt", 9, "b");
    backend.add_dir("drive:empty");
    backend.fail_copy("backup:b.txt");
    let observer = RecordingObserver {
        journal_path: Some(journal.path().to_path_buf()),
        ..RecordingObserver::default()
    };

    let outcome = plan(
        &backend,
        cloud("drive:"),
        cloud("backup:"),
        vec![
            file_root("a.txt", Some(5)),
            file_root("b.txt", Some(9)),
            folder_root("empty"),
        ],
        &CancelToken::new(),
        PlanOptions::default(),
    )
    .unwrap()
    .approve()
    .execute_with_observer(&backend, &journal, &CancelToken::new(), &observer);

    assert_eq!(outcome.state, TransferState::Failed);
    let events = observer.events.lock().unwrap().clone();

    // The run reports the phase it is actually in, in order.
    let phases: Vec<TransferPhase> = events
        .iter()
        .filter_map(|event| match event {
            Observed::Phase(phase) => Some(*phase),
            _ => None,
        })
        .collect();
    assert_eq!(
        phases,
        vec![
            TransferPhase::CreatingDirectories,
            TransferPhase::Copying,
            TransferPhase::Verifying
        ]
    );

    // Every root started; the folder is flagged as a directory.
    for (path, is_dir) in [("a.txt", false), ("b.txt", false), ("empty", true)] {
        assert!(
            events.contains(&Observed::Started(path.to_owned(), is_dir)),
            "{path} must be announced before work starts"
        );
    }

    // The copied file is reported at copy time and again when verification
    // strengthens the evidence; the failed file never claims Copied.
    assert!(events.contains(&Observed::Finished(
        "a.txt".to_owned(),
        CopyItemStatus::Copied,
        VerificationLevel::None
    )));
    assert!(events.contains(&Observed::Finished(
        "a.txt".to_owned(),
        CopyItemStatus::Copied,
        VerificationLevel::Size
    )));
    assert!(events.contains(&Observed::Finished(
        "b.txt".to_owned(),
        CopyItemStatus::Failed,
        VerificationLevel::None
    )));
    assert!(!events.iter().any(|event| matches!(
        event,
        Observed::Finished(path, CopyItemStatus::Copied, _) if path == "b.txt"
    )));

    // No callback can precede the durable `started` event.
    let snapshot = observer
        .journal_at_first_start
        .lock()
        .unwrap()
        .clone()
        .expect("the first item start is observed");
    assert!(snapshot.contains("\"event\":\"started\""), "{snapshot}");
    assert!(!snapshot.contains("\"event\":\"finished\""), "{snapshot}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn pre_cancelled_run_reports_no_progress_callbacks() {
    let dir = temp_dir("observer-cancelled");
    let journal = journal_in(&dir);
    let backend = FakeBackend::new();
    backend.add_file("drive:a.txt", 5, "a");
    let observer = RecordingObserver::default();
    let cancel = CancelToken::new();
    cancel.cancel();

    let outcome = plan(
        &backend,
        cloud("drive:"),
        cloud("backup:"),
        vec![file_root("a.txt", Some(5))],
        &CancelToken::new(),
        PlanOptions::default(),
    )
    .unwrap()
    .approve()
    .execute_with_observer(&backend, &journal, &cancel, &observer);

    assert_eq!(outcome.state, TransferState::Cancelled);
    assert!(backend.copy_calls().is_empty());
    assert!(
        observer.events.lock().unwrap().is_empty(),
        "a run that never started must not report fake progress"
    );

    let _ = fs::remove_dir_all(&dir);
}
