//! Unit tests for the transfer history dialog's rendering helpers.
//!
//! Kept in a separate file so the Kit's glob import in `transfers.rs` cannot
//! shadow the standard `#[test]` attribute (GPUI re-exports its own `test`
//! macro through the glob).

// Deliberately no `use super::*` and no Kit glob: GPUI re-exports its own
// `test` macro, which would shadow the standard `#[test]` attribute.
use crate::views::transfers::{
    TransferHistory, counts_label, paths_label, record_age_label, retry_preview_items,
};
use gpui_kit::SharedString;
use olyvo_domain::{
    CloudPath, CopyItemStatus, CopyRecord, JournalEvent, TransferState, fold_journal,
};

fn record_with(
    state: TransferState,
    statuses: &[CopyItemStatus],
    verification_issues: Vec<String>,
) -> CopyRecord {
    let source = CloudPath::parse("drive:Projects").unwrap();
    let destination = CloudPath::parse("backup:Projects").unwrap();
    let items: Vec<(String, bool)> = statuses
        .iter()
        .enumerate()
        .map(|(index, _)| (format!("item-{index}.txt"), false))
        .collect();
    let finished_items: Vec<olyvo_domain::CopyJobItem> = items
        .iter()
        .zip(statuses.iter())
        .map(|((name, is_dir), status)| olyvo_domain::CopyJobItem {
            name: name.clone(),
            is_dir: *is_dir,
            status: *status,
        })
        .collect();
    fold_journal([
        JournalEvent::started("run-1", 1_700_000_000, &source, &destination, &items),
        JournalEvent::finished(
            "run-1",
            1_700_000_100,
            state,
            &finished_items,
            verification_issues,
        ),
    ])
    .remove(0)
}

#[test]
fn counts_label_omits_defaults_and_reports_pending() {
    let done = record_with(
        TransferState::Completed,
        &[CopyItemStatus::Copied],
        Vec::new(),
    );
    assert_eq!(counts_label(&done), "已复制 1 · 跳过 0");

    let interrupted = record_with(TransferState::Failed, &[CopyItemStatus::Copied], Vec::new());
    // A Failed record built through fold_journal never keeps Copied-only
    // items silently pending; the label reflects what the journal says.
    assert_eq!(counts_label(&interrupted), "已复制 1 · 跳过 0");

    let mixed = record_with(
        TransferState::Cancelled,
        &[CopyItemStatus::Copied, CopyItemStatus::Pending],
        Vec::new(),
    );
    assert_eq!(counts_label(&mixed), "已复制 1 · 跳过 0 · 待处理 1");
}

#[test]
fn retry_items_are_previewed_without_invented_sizes() {
    let record = record_with(
        TransferState::Failed,
        &[
            CopyItemStatus::Copied,
            CopyItemStatus::Failed,
            CopyItemStatus::Pending,
        ],
        Vec::new(),
    );
    let items = retry_preview_items(&record);
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].name, "item-1.txt");
    assert_eq!(items[1].name, "item-2.txt");
    assert!(items.iter().all(|item| item.bytes.is_none()));
    assert!(items.iter().all(|item| !item.is_dir));
}

#[test]
fn history_counts_interrupted_and_resumable_runs() {
    let completed = record_with(
        TransferState::Completed,
        &[CopyItemStatus::Copied],
        Vec::new(),
    );
    let failed = record_with(TransferState::Failed, &[CopyItemStatus::Failed], Vec::new());
    let interrupted = fold_journal([JournalEvent::started(
        "run-2",
        1_700_000_200,
        &CloudPath::parse("drive:docs").unwrap(),
        &CloudPath::parse("backup:docs").unwrap(),
        &[("a.txt".to_owned(), false)],
    )])
    .remove(0);

    let history = TransferHistory {
        records: vec![completed, failed, interrupted],
        load_error: None,
        skipped_lines: 0,
        ignored_events: 0,
        journal_path: None,
    };
    assert_eq!(history.interrupted_count(), 1);
    // Both the failed and the interrupted run can be re-attempted.
    assert_eq!(history.resumable_count(), 2);
}

#[test]
fn paths_and_age_labels_are_stable() {
    let record = record_with(
        TransferState::Completed,
        &[CopyItemStatus::Copied],
        Vec::new(),
    );
    assert_eq!(
        paths_label(&record),
        SharedString::from("drive:Projects → backup:Projects")
    );
    // The journal timestamp is far in the past; the label must not be empty
    // and must never claim a future time.
    assert!(!record_age_label(&record).is_empty());
}
