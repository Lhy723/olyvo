//! Fault injection (V2-A2, G5 #3/#4).
//!
//! Three failure shapes, each asserting the same invariant set: **no silent
//! overwrite, no delete, and no remote write without a local record**. All of
//! this runs against the in-memory backend, so the suite needs no network.

mod support;

use olyvo_domain::{CloudPath, CopyPreviewItem, JournalEvent, TransferState};
use olyvo_transfer::{CancelToken, JournalSink, PlanError, PlanOptions, plan};
use std::io;
use support::FakeBackend;

fn cloud(input: &str) -> CloudPath {
    CloudPath::parse(input).expect("valid cloud path")
}

fn folder(name: &str) -> CopyPreviewItem {
    CopyPreviewItem {
        name: name.to_owned(),
        is_dir: true,
        bytes: None,
    }
}

/// A sink that refuses everything, standing in for a journal that cannot be
/// written at all (read-only data directory, full disk, revoked permission).
struct RefusingJournal;

impl JournalSink for RefusingJournal {
    fn append(&self, _event: &JournalEvent) -> io::Result<()> {
        Err(io::Error::other("simulated unwritable journal"))
    }
}

#[test]
fn network_drop_mid_copy_overwrites_nothing_and_leaves_no_ghost() {
    let backend = FakeBackend::new();
    backend.add_file("drive:docs/a.txt", 5, "a");
    backend.add_file("drive:docs/b.txt", 7, "b");
    backend.add_file("drive:docs/c.txt", 3, "c");
    // The destination already has `a.txt` with different content.
    backend.add_file("backup:docs/a.txt", 9, "old");
    // ...and `b.txt` fails mid-transfer, like a dropped connection.
    backend.fail_copy("backup:docs/b.txt");
    let journal = olyvo_journal::TransferJournal::new(
        std::env::temp_dir().join(format!("olyvo-fault-{}.jsonl", std::process::id())),
    );

    let outcome = plan(
        &backend,
        cloud("drive:"),
        cloud("backup:"),
        vec![folder("docs")],
        &CancelToken::new(),
        PlanOptions::default(),
    )
    .unwrap()
    .approve()
    .execute(&backend, &journal, &CancelToken::new());

    assert_eq!(outcome.state, TransferState::Failed);

    // No overwrite: the pre-existing destination file keeps its original bytes.
    assert_eq!(
        backend.object_bytes("backup:docs/a.txt"),
        Some(Some(9)),
        "an existing destination file must never be replaced"
    );
    // No ghost: a failed copy leaves nothing behind.
    assert_eq!(
        backend.object_bytes("backup:docs/b.txt"),
        None,
        "a failed copy must not create a partial destination object"
    );
    // And no destination is ever written twice, which is what an overwrite
    // retry looks like at this layer.
    let calls = backend.copy_calls();
    let mut unique = calls.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(calls.len(), unique.len(), "no destination is copied twice");
}

#[test]
fn destination_kind_conflict_is_refused_before_any_copy() {
    let backend = FakeBackend::new();
    backend.add_file("drive:docs/a.txt", 5, "a");
    // Same name, other kind: destination `docs` is a file, source is a folder.
    backend.add_file("backup:docs", 11, "file-not-folder");

    let error = plan(
        &backend,
        cloud("drive:"),
        cloud("backup:"),
        vec![folder("docs")],
        &CancelToken::new(),
        PlanOptions::default(),
    )
    .expect_err("a kind conflict must fail planning, not execution");

    match error {
        PlanError::DestinationKindMismatch { name } => assert_eq!(name, "docs"),
        other => panic!("unexpected plan error: {other:?}"),
    }
    assert!(
        backend.copy_calls().is_empty(),
        "planning must refuse before a single byte is written"
    );
    assert_eq!(backend.object_bytes("backup:docs"), Some(Some(11)));
}

#[test]
fn unwritable_journal_blocks_every_remote_write() {
    let backend = FakeBackend::new();
    backend.add_file("drive:docs/a.txt", 5, "a");
    backend.add_file("drive:docs/b.txt", 7, "b");

    let outcome = plan(
        &backend,
        cloud("drive:"),
        cloud("backup:"),
        vec![folder("docs")],
        &CancelToken::new(),
        PlanOptions::default(),
    )
    .unwrap()
    .approve()
    .execute(&backend, &RefusingJournal, &CancelToken::new());

    // The run cannot be recorded, so it must not claim success...
    assert_ne!(outcome.state, TransferState::Completed);
    assert!(outcome.journal_error.is_some());
    // ...and nothing may have reached the remote.
    assert!(
        backend.copy_calls().is_empty(),
        "no remote write may happen without a local record: {:?}",
        backend.copy_calls()
    );
    assert_eq!(backend.object_bytes("backup:docs/a.txt"), None);
    assert_eq!(backend.object_bytes("backup:docs/b.txt"), None);
}
