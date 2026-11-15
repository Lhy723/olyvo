mod support;

use olyvo_domain::{
    CloudPath, CopyItemStatus, CopyPreviewItem, CopyRecordState, TransferState, VerificationLevel,
};
use olyvo_journal::TransferJournal;
use olyvo_transfer::{
    BackendCapabilities, CancelToken, HashKind, IssueReason, PlanOptions, plan, retry_plan,
};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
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

    let records = journal.load().unwrap().records();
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
