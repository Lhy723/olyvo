//! Per-directory batching (finding F-A from `docs/BENCHMARK_MIXED_COPY.md`).
//!
//! The engine may group consecutive pending files that share both parents into
//! one [`RemoteBackend::copy_batch`] call. These tests pin the grouping and
//! prove the per-file outcome, checkpoint and issue evidence is unchanged
//! against a backend that is forced back to one call per file.

mod support;

use olyvo_domain::{
    CloudEntry, CloudPath, CopyItemStatus, CopyPreviewItem, CopyRecordState, TransferState,
    VerificationLevel,
};
use olyvo_journal::TransferJournal;
use olyvo_transfer::{
    BackendCapabilities, BackendError, CancelToken, CopyOutcome, CopyPair, DirectoryOutcome,
    PlanOptions, RemoteBackend, RemoteObject, plan,
};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
};
use support::FakeBackend;

static COUNTER: AtomicU32 = AtomicU32::new(0);

fn temp_dir(name: &str) -> PathBuf {
    let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "olyvo-transfer-batch-{}-{name}-{unique}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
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

/// How a test backend answers one batch call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// One call for the whole group, like the real rclone backend.
    Batched,
    /// The historical one-call-per-file shape, used as the baseline.
    PerFile,
    /// Copies the group but reports only the first file, as a backend that
    /// loses results would.
    Truncated,
}

/// A [`FakeBackend`] that records batch groups and can refuse to batch.
struct BatchBackend {
    inner: FakeBackend,
    mode: Mode,
}

impl BatchBackend {
    fn new(mode: Mode) -> Self {
        Self {
            inner: FakeBackend::new(),
            mode,
        }
    }

    fn fake(&self) -> &FakeBackend {
        &self.inner
    }
}

impl RemoteBackend for BatchBackend {
    fn capabilities(&self) -> BackendCapabilities {
        self.inner.capabilities()
    }

    fn list(
        &self,
        path: &CloudPath,
        cancel: &CancelToken,
    ) -> Result<Vec<CloudEntry>, BackendError> {
        self.inner.list(path, cancel)
    }

    fn stat(
        &self,
        path: &CloudPath,
        cancel: &CancelToken,
    ) -> Result<Option<RemoteObject>, BackendError> {
        self.inner.stat(path, cancel)
    }

    fn copy_file(
        &self,
        source: &CloudPath,
        destination: &CloudPath,
        cancel: &CancelToken,
    ) -> Result<CopyOutcome, BackendError> {
        self.inner.copy_file(source, destination, cancel)
    }

    fn copy_batch(
        &self,
        pairs: &[CopyPair],
        cancel: &CancelToken,
    ) -> Vec<Result<CopyOutcome, BackendError>> {
        match self.mode {
            Mode::Batched => self.inner.copy_batch(pairs, cancel),
            Mode::PerFile => {
                let mut results = Vec::with_capacity(pairs.len());
                for pair in pairs {
                    results.extend(self.inner.copy_batch(std::slice::from_ref(pair), cancel));
                }
                results
            }
            Mode::Truncated => self
                .inner
                .copy_batch(pairs, cancel)
                .into_iter()
                .take(1)
                .collect(),
        }
    }

    fn ensure_directory(
        &self,
        path: &CloudPath,
        cancel: &CancelToken,
    ) -> Result<DirectoryOutcome, BackendError> {
        self.inner.ensure_directory(path, cancel)
    }

    fn hash(&self, path: &CloudPath, cancel: &CancelToken) -> Result<Option<String>, BackendError> {
        self.inner.hash(path, cancel)
    }
}

fn journal_in(dir: &Path) -> TransferJournal {
    TransferJournal::new(dir.join("transfers.jsonl"))
}

/// Per-path evidence, with the checkpoint timestamp dropped.
fn checkpoint_map(
    journal: &TransferJournal,
) -> HashMap<String, (CopyItemStatus, VerificationLevel)> {
    let loaded = journal.load().unwrap();
    let records = loaded.records();
    assert_eq!(records.len(), 1);
    records[0]
        .item_checkpoints
        .iter()
        .map(|checkpoint| {
            (
                checkpoint.relative_path.clone(),
                (checkpoint.status, checkpoint.verification),
            )
        })
        .collect()
}

#[test]
fn files_in_one_directory_are_one_batch_call() {
    let dir = temp_dir("one-dir");
    let journal = journal_in(&dir);
    let backend = BatchBackend::new(Mode::Batched);
    for name in ["a.txt", "b.txt", "c.txt"] {
        backend
            .fake()
            .add_file(&format!("drive:one/{name}"), 5, name);
    }

    let outcome = plan(
        &backend,
        cloud("drive:"),
        cloud("backup:"),
        vec![folder_root("one")],
        &CancelToken::new(),
        PlanOptions::default(),
    )
    .unwrap()
    .approve()
    .execute(&backend, &journal, &CancelToken::new());

    assert_eq!(outcome.state, TransferState::Completed);
    assert_eq!(outcome.copied_files(), 3);
    assert!(outcome.issues.is_empty(), "{:?}", outcome.issues);
    assert_eq!(
        backend.fake().batch_calls(),
        vec![vec![
            "backup:one/a.txt".to_owned(),
            "backup:one/b.txt".to_owned(),
            "backup:one/c.txt".to_owned(),
        ]],
        "one directory must cost exactly one batch call"
    );
    assert_eq!(
        backend.fake().copy_calls().len(),
        3,
        "every approved file is still copied"
    );

    let _ = fs::remove_dir_all(&dir);
}

/// F-A's headline number: a 60-file directory is one batch call, so the real
/// backend spawns one `rclone copy` child instead of sixty `copyto` children.
#[test]
fn sixty_files_in_one_directory_are_bounded_batches() {
    let dir = temp_dir("sixty");
    let journal = journal_in(&dir);
    let backend = BatchBackend::new(Mode::Batched);
    for index in 0..60 {
        backend
            .fake()
            .add_file(&format!("drive:bulk/file{index:02}.txt"), 1, "text");
    }

    let outcome = plan(
        &backend,
        cloud("drive:"),
        cloud("backup:"),
        vec![folder_root("bulk")],
        &CancelToken::new(),
        PlanOptions::default(),
    )
    .unwrap()
    .approve()
    .execute(&backend, &journal, &CancelToken::new());

    assert_eq!(outcome.state, TransferState::Completed);
    assert_eq!(outcome.copied_files(), 60);
    // 60 files share one directory, but a batch is capped at 32 so the UI can
    // refresh between pieces instead of waiting for the whole folder.
    let batches = backend.fake().batch_calls();
    assert_eq!(batches.len(), 2, "one directory, two bounded batches");
    assert_eq!(batches[0].len(), 32);
    assert_eq!(batches[1].len(), 28);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn files_in_three_directories_are_three_batch_calls() {
    let dir = temp_dir("three-dirs");
    let journal = journal_in(&dir);
    let backend = BatchBackend::new(Mode::Batched);
    for (index, name) in ["a.txt", "b.txt", "c.txt"].iter().enumerate() {
        backend.fake().add_file(
            &format!("drive:dir{index}/{name}"),
            5,
            &format!("{index}{name}"),
        );
    }

    let outcome = plan(
        &backend,
        cloud("drive:"),
        cloud("backup:"),
        vec![
            folder_root("dir0"),
            folder_root("dir1"),
            folder_root("dir2"),
        ],
        &CancelToken::new(),
        PlanOptions::default(),
    )
    .unwrap()
    .approve()
    .execute(&backend, &journal, &CancelToken::new());

    assert_eq!(outcome.state, TransferState::Completed);
    assert_eq!(outcome.copied_files(), 3);
    assert_eq!(
        backend.fake().batch_calls(),
        vec![
            vec!["backup:dir0/a.txt".to_owned()],
            vec!["backup:dir1/b.txt".to_owned()],
            vec!["backup:dir2/c.txt".to_owned()],
        ],
        "a directory boundary must end the batch"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_directory_with_one_file_still_copies() {
    let dir = temp_dir("single");
    let journal = journal_in(&dir);
    let backend = BatchBackend::new(Mode::Batched);
    backend.fake().add_file("drive:solo/only.txt", 5, "only");

    let outcome = plan(
        &backend,
        cloud("drive:"),
        cloud("backup:"),
        vec![folder_root("solo")],
        &CancelToken::new(),
        PlanOptions::default(),
    )
    .unwrap()
    .approve()
    .execute(&backend, &journal, &CancelToken::new());

    assert_eq!(outcome.state, TransferState::Completed);
    assert_eq!(outcome.copied_files(), 1);
    assert_eq!(outcome.verification_level(), VerificationLevel::Size);
    assert_eq!(
        backend.fake().batch_calls(),
        vec![vec!["backup:solo/only.txt".to_owned()]]
    );
    assert_eq!(
        checkpoint_map(&journal)
            .get("solo/only.txt")
            .map(|(status, level)| (*status, *level)),
        Some((CopyItemStatus::Copied, VerificationLevel::Size))
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn batching_does_not_change_per_file_outcomes_or_evidence() {
    let dir = temp_dir("same-outcomes");
    let batched_journal = journal_in(&dir);

    // One failing file in the middle of the group, so the comparison covers
    // success, failure and the issue list, not just the happy path.
    let batched = BatchBackend::new(Mode::Batched);
    for name in ["a.txt", "b.txt", "c.txt"] {
        batched
            .fake()
            .add_file(&format!("drive:one/{name}"), 5, name);
    }
    batched.fake().fail_copy("backup:one/b.txt");

    let batched_outcome = plan(
        &batched,
        cloud("drive:"),
        cloud("backup:"),
        vec![folder_root("one")],
        &CancelToken::new(),
        PlanOptions::default(),
    )
    .unwrap()
    .approve()
    .execute(&batched, &batched_journal, &CancelToken::new());

    let per_file = BatchBackend::new(Mode::PerFile);
    for name in ["a.txt", "b.txt", "c.txt"] {
        per_file
            .fake()
            .add_file(&format!("drive:one/{name}"), 5, name);
    }
    per_file.fake().fail_copy("backup:one/b.txt");

    let per_file_outcome = plan(
        &per_file,
        cloud("drive:"),
        cloud("backup:"),
        vec![folder_root("one")],
        &CancelToken::new(),
        PlanOptions::default(),
    )
    .unwrap()
    .approve()
    .execute(&per_file, &per_file_journal(&dir), &CancelToken::new());

    // The grouping really differs; everything else must not.
    assert_eq!(batched.fake().batch_calls().len(), 1);
    assert_eq!(per_file.fake().batch_calls().len(), 3);

    assert_eq!(batched_outcome.state, per_file_outcome.state);
    assert_eq!(batched_outcome.state, TransferState::Failed);
    assert_eq!(batched_outcome.copied_files(), 2);
    assert_eq!(batched_outcome.failed_files(), 1);
    assert_eq!(batched_outcome.issues, per_file_outcome.issues);
    assert_eq!(
        batched_outcome.checkpoint_failures,
        per_file_outcome.checkpoint_failures
    );
    let statuses = |outcome: &olyvo_transfer::TransferOutcome| {
        outcome
            .manifest
            .files
            .iter()
            .map(|file| (file.relative_path.clone(), file.status, file.verification))
            .collect::<Vec<_>>()
    };
    assert_eq!(statuses(&batched_outcome), statuses(&per_file_outcome));
    assert_eq!(
        batched_outcome.manifest.files.last().unwrap().status,
        CopyItemStatus::Copied,
        "a failed file must not end the batch group"
    );

    let per_file_checkpoints = checkpoint_map(&per_file_journal(&dir));
    assert_eq!(checkpoint_map(&batched_journal), per_file_checkpoints);
    assert_eq!(per_file_checkpoints.len(), 3);

    let _ = fs::remove_dir_all(&dir);
}

fn per_file_journal(dir: &Path) -> TransferJournal {
    TransferJournal::new(dir.join("transfers-per-file.jsonl"))
}

#[test]
fn a_batch_that_reports_fewer_files_fails_the_unreported_ones() {
    let dir = temp_dir("short-batch");
    let journal = journal_in(&dir);
    let backend = BatchBackend::new(Mode::Truncated);
    for name in ["a.txt", "b.txt", "c.txt"] {
        backend
            .fake()
            .add_file(&format!("drive:one/{name}"), 5, name);
    }

    let outcome = plan(
        &backend,
        cloud("drive:"),
        cloud("backup:"),
        vec![folder_root("one")],
        &CancelToken::new(),
        PlanOptions::default(),
    )
    .unwrap()
    .approve()
    .execute(&backend, &journal, &CancelToken::new());

    assert_eq!(outcome.state, TransferState::Failed);
    assert_eq!(outcome.copied_files(), 1);
    assert_eq!(outcome.failed_files(), 2);
    assert_eq!(
        outcome.issue_paths(),
        vec!["one/b.txt".to_owned(), "one/c.txt".to_owned()],
        "an unreported file is a failure, never a silent success"
    );
    for issue in &outcome.issues {
        assert!(
            matches!(
                &issue.reason,
                olyvo_transfer::IssueReason::BackendFailed { detail }
                    if detail == "backend returned no result for this file"
            ),
            "{issue:?}"
        );
    }

    // The copies really happened, so the journal must not claim they did not:
    // only the reported file is checkpointed as copied.
    let checkpoints = checkpoint_map(&journal);
    assert_eq!(
        checkpoints.get("one/a.txt").map(|(status, _)| *status),
        Some(CopyItemStatus::Copied)
    );
    assert_eq!(
        checkpoints.get("one/b.txt").map(|(status, _)| *status),
        Some(CopyItemStatus::Failed)
    );
    let loaded = journal.load().unwrap();
    assert_eq!(loaded.records()[0].state, CopyRecordState::Failed);
    assert!(loaded.records()[0].is_resumable());

    let _ = fs::remove_dir_all(&dir);
}
