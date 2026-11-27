// Explicit imports only: GPUI's `test` macro must never shadow `#[test]`.
// Explicit imports only: GPUI's `test` macro must never shadow `#[test]`.
use super::{
    TransferDay, TransferFilter, TransferHistory, UnifiedTransferItem, counts_label,
    merge_transfer_timeline, paths_label, progress_segments, record_age_label, record_state_label,
    retry_preview_items, transfer_day, transfer_item_matches,
};
use crate::services::transfer_service::{TaskSnapshot, TaskState, TransferCapabilities};
use gpui_kit::SharedString;
use olyvo_domain::{
    CloudPath, CopyItemStatus, CopyPreviewItem, CopyRecord, CopyRecordState, FailureCause,
    HashCapability, JournalEvent, ReceiptState, TransferFile, TransferManifest, TransferReceipt,
    TransferState, fold_journal,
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
fn a_folder_root_never_reads_as_one_pending_file() {
    let source = CloudPath::parse("drive:").unwrap();
    let destination = CloudPath::parse("backup:").unwrap();
    // The journal records the picked root only; two files were confirmed
    // before the process died.
    let roots = vec![("olyvo-bench".to_owned(), true)];
    let checkpoints: Vec<JournalEvent> = ["olyvo-bench/a.txt", "olyvo-bench/b.txt"]
        .iter()
        .enumerate()
        .map(|(index, path)| JournalEvent::ItemFinished {
            id: "run-1".to_owned(),
            at: 1_700_000_010 + index as u64,
            path: (*path).to_owned(),
            status: CopyItemStatus::Copied,
            verification: olyvo_domain::VerificationLevel::Size,
        })
        .collect();
    let mut events = vec![JournalEvent::started(
        "run-1",
        1_700_000_000,
        &source,
        &destination,
        &roots,
    )];
    events.extend(checkpoints);
    let mut records = fold_journal(events);
    let record = records.remove(0);

    let label = counts_label(&record);
    assert!(
        label.contains("已确认文件 2 个"),
        "copied files must be counted from checkpoints: {label}"
    );
    assert!(
        label.contains("文件夹根 1 个"),
        "the folder root must be named as such: {label}"
    );
    assert!(
        !label.contains("待处理 1"),
        "a folder root must never read as one pending file: {label}"
    );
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
    assert!(!record_age_label(&record).is_empty());
}

#[test]
fn transfer_day_groups_across_midnight_and_year_boundaries() {
    let now = 1_767_240_000; // 2026-01-01 12:00 Asia/Shanghai
    assert_eq!(transfer_day(1_767_196_800, now), TransferDay::Today);
    assert_eq!(transfer_day(1_767_196_799, now), TransferDay::Yesterday);
    assert_eq!(transfer_day(1_767_110_340, now), TransferDay::Earlier);
}

#[test]
fn transfer_ratio_segments_are_normalized_and_empty_without_evidence() {
    let segments = progress_segments(2, 1, 1);
    assert!((segments.iter().sum::<f32>() - 1.0).abs() < f32::EPSILON);
    assert_eq!(segments, [0.5, 0.25, 0.25]);
    assert_eq!(progress_segments(0, 0, 0), [0.0; 3]);
}

#[test]
fn merge_transfer_timeline_deduplicates_session_runs_from_journal_history() {
    let mut r1 = record_with(
        TransferState::Completed,
        &[CopyItemStatus::Copied],
        Vec::new(),
    );
    r1.id = "run-live".to_owned();
    let mut r2 = record_with(TransferState::Failed, &[CopyItemStatus::Failed], Vec::new());
    r2.id = "run-old-failed".to_owned();

    let live_task = TaskSnapshot {
        id: 1,
        run_id: "run-live".to_owned(),
        source: CloudPath::parse("drive:Projects").unwrap(),
        destination: CloudPath::parse("backup:Projects").unwrap(),
        state: TaskState::Completed,
        queue_position: None,
        phase: None,
        files_total: 1,
        dirs_total: 0,
        copied: 1,
        skipped: 0,
        failed: 0,
        pending: 0,
        bytes_total: Some(128),
        bytes_copied: Some(128),
        progress: None,
        current_item: None,
        cancelling: false,
        elapsed_secs: 1,
        issues: Vec::new(),
        journal_error: None,
        checkpoint_failures: 0,
        verification: olyvo_domain::VerificationLevel::None,
        capabilities: TransferCapabilities::default(),
        bandwidth_limit: crate::infra::settings::TransferBandwidthLimit::Unlimited,
        roots: Vec::new(),
        receipt: None,
        cancel_reap_ms: None,
    };

    let tasks = [live_task];
    let records = [r1, r2];
    let all = merge_transfer_timeline(&tasks, &records, TransferFilter::All, "");
    assert_eq!(all.len(), 2);
    assert!(matches!(all[0], UnifiedTransferItem::Session(_)));
    assert!(matches!(all[1], UnifiedTransferItem::Journal(rec) if rec.id == "run-old-failed"));

    let failed_only =
        merge_transfer_timeline(&tasks, &records, TransferFilter::FailedOrInterrupted, "");
    assert_eq!(failed_only.len(), 1);
    assert!(matches!(
        failed_only[0],
        UnifiedTransferItem::Journal(rec) if rec.id == "run-old-failed"
    ));
}

fn session_task(run_id: &str, source: &str, destination: &str, state: TaskState) -> TaskSnapshot {
    TaskSnapshot {
        id: 7,
        run_id: run_id.to_owned(),
        source: CloudPath::parse(source).unwrap(),
        destination: CloudPath::parse(destination).unwrap(),
        state,
        queue_position: None,
        phase: None,
        files_total: 1,
        dirs_total: 0,
        copied: 0,
        skipped: 0,
        failed: 0,
        pending: 0,
        bytes_total: None,
        bytes_copied: None,
        progress: None,
        current_item: None,
        cancelling: false,
        elapsed_secs: 5,
        issues: Vec::new(),
        journal_error: None,
        checkpoint_failures: 0,
        verification: olyvo_domain::VerificationLevel::None,
        capabilities: TransferCapabilities::default(),
        bandwidth_limit: crate::infra::settings::TransferBandwidthLimit::Unlimited,
        roots: Vec::new(),
        receipt: None,
        cancel_reap_ms: None,
    }
}

#[test]
fn keyword_filter_narrows_by_source_destination_and_status() {
    let tasks = [
        session_task(
            "run-a",
            "drive:财务",
            "backup:夜间归档",
            TaskState::Completed,
        ),
        session_task("run-b", "drive:设计稿", "backup:共享盘", TaskState::Running),
    ];
    let records = [record_with(
        TransferState::Failed,
        &[CopyItemStatus::Failed],
        vec!["docs/broken.txt".to_owned()],
    )];

    let by_source = merge_transfer_timeline(&tasks, &records, TransferFilter::All, "财务");
    assert_eq!(by_source.len(), 1);
    assert!(matches!(by_source[0], UnifiedTransferItem::Session(task) if task.run_id == "run-a"));

    let by_destination = merge_transfer_timeline(&tasks, &records, TransferFilter::All, "共享盘");
    assert_eq!(by_destination.len(), 1);
    assert!(
        matches!(by_destination[0], UnifiedTransferItem::Session(task) if task.run_id == "run-b")
    );

    let by_status = merge_transfer_timeline(&tasks, &records, TransferFilter::All, "已完成");
    assert_eq!(by_status.len(), 1);
    assert!(matches!(by_status[0], UnifiedTransferItem::Session(task) if task.run_id == "run-a"));

    let failed = merge_transfer_timeline(&tasks, &records, TransferFilter::All, "未完成");
    assert_eq!(failed.len(), 1);
    assert!(matches!(failed[0], UnifiedTransferItem::Journal(_)));

    let verification_issue =
        merge_transfer_timeline(&tasks, &records, TransferFilter::All, "docs/broken.txt");
    assert_eq!(verification_issue.len(), 1);

    let none = merge_transfer_timeline(&tasks, &records, TransferFilter::All, "不存在的关键词");
    assert!(none.is_empty());

    // Whitespace-only keywords never hide anything.
    let all = merge_transfer_timeline(&tasks, &records, TransferFilter::All, "   ");
    assert_eq!(all.len(), 3);

    // The row-level predicate agrees with the merged timeline.
    let session = UnifiedTransferItem::Session(&tasks[0]);
    assert!(transfer_item_matches(&session, "归档"));
    assert!(transfer_item_matches(&session, "已完成"));
    assert!(!transfer_item_matches(&session, "设计稿"));
    let journal = UnifiedTransferItem::Journal(&records[0]);
    assert!(transfer_item_matches(&journal, "docs/broken.txt"));
    assert_eq!(record_state_label(CopyRecordState::Interrupted), "已中断");
}

#[test]
fn keyword_filter_matches_the_typed_failure_cause_of_a_session_run() {
    let mut task = session_task(
        "run-a",
        "drive:Projects",
        "backup:Projects",
        TaskState::Failed,
    );
    let manifest = TransferManifest::new(
        CloudPath::parse("drive:Projects").unwrap(),
        CloudPath::parse("backup:Projects").unwrap(),
        vec![CopyPreviewItem {
            name: "docs".to_owned(),
            is_dir: true,
            bytes: None,
        }],
        vec![TransferFile {
            relative_path: "docs/report.csv".to_owned(),
            bytes: Some(10),
            status: CopyItemStatus::Failed,
            verification: olyvo_domain::VerificationLevel::None,
        }],
        Vec::new(),
    )
    .unwrap();
    let causes =
        std::collections::HashMap::from([("docs/report.csv".to_owned(), FailureCause::Network)]);
    task.receipt = Some(
        TransferReceipt::from_manifest(
            "run-a",
            ReceiptState::Failed,
            &manifest,
            HashCapability::Unavailable,
            &causes,
        )
        .unwrap(),
    );

    let tasks = [task];
    for keyword in ["网络中断", "network", "连接存储服务"] {
        let matches = merge_transfer_timeline(&tasks, &[], TransferFilter::All, keyword);
        assert_eq!(
            matches.len(),
            1,
            "{keyword} should match the failure reason"
        );
    }
    // A cause that never happened is not matched.
    let no_match = merge_transfer_timeline(&tasks, &[], TransferFilter::All, "目标空间不足");
    assert!(no_match.is_empty());
}

#[test]
fn keyword_filter_combines_with_the_status_filter_without_io() {
    let tasks = [
        session_task("run-a", "drive:财务", "backup:归档", TaskState::Completed),
        session_task("run-b", "drive:财务", "backup:归档", TaskState::Running),
    ];
    let keyword_all = merge_transfer_timeline(&tasks, &[], TransferFilter::All, "财务");
    assert_eq!(keyword_all.len(), 2);
    let keyword_active = merge_transfer_timeline(&tasks, &[], TransferFilter::Active, "财务");
    assert_eq!(keyword_active.len(), 1);
    assert!(
        matches!(keyword_active[0], UnifiedTransferItem::Session(task) if task.run_id == "run-b")
    );
    let keyword_conflict =
        merge_transfer_timeline(&tasks, &[], TransferFilter::FailedOrInterrupted, "财务");
    assert!(keyword_conflict.is_empty());
}
