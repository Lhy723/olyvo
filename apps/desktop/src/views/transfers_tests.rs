// Explicit imports only: GPUI's `test` macro must never shadow `#[test]`.
use super::{
    ActivityProgress, ActivityRowActions, TransferDay, TransferFilter, TransferHistory,
    TransferSection, UnifiedTransferItem, active_progress_fraction, active_row_animates,
    activity_kind_presentation, activity_live_presentation, activity_progress,
    activity_row_actions, counts_label, group_transfer_sections, journal_record_retryable,
    live_speed_presentation, merge_transfer_timeline, merge_transfer_timeline_with_stored,
    paths_label, progress_segments, record_age_label, record_state_label, retry_preview_items,
    retryable_timeline_count, section_for_item, transfer_day, transfer_item_matches,
    transfer_search_text,
};
use crate::models::activity_history::{StoredActivityOutcome, StoredActivityRecord};
use crate::models::activity_model::{ActivityItem, ActivityKey, ActivityKind, ActivityState};
use crate::services::download_service::{DownloadSnapshot, DownloadState};
use crate::services::transfer_service::{
    TaskProgress, TaskSnapshot, TaskState, TransferCapabilities,
};
use crate::views::transfer_pill::activity_chip_label;
use crate::views::transfers_insights::{TransferInsights, fold_transfer_insights};
use gpui_kit::SharedString;
use gpui_kit::assets::IconName;
use olyvo_domain::{
    CloudPath, CopyItemStatus, CopyPreviewItem, CopyRecord, CopyRecordState, FailureCause,
    HashCapability, JournalEvent, ReceiptState, TransferFile, TransferManifest, TransferReceipt,
    TransferState, fold_journal,
};
use std::time::Instant;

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
        started: std::time::Instant::now(),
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
    let all = merge_transfer_timeline(&tasks, &[], &records, TransferFilter::All, "");
    assert_eq!(all.len(), 2);
    assert!(matches!(all[0], UnifiedTransferItem::Session(_)));
    assert!(matches!(all[1], UnifiedTransferItem::Journal(rec) if rec.id == "run-old-failed"));

    let failed_only = merge_transfer_timeline(
        &tasks,
        &[],
        &records,
        TransferFilter::FailedOrInterrupted,
        "",
    );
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
        started: std::time::Instant::now(),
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
fn merge_transfer_timeline_keeps_every_journal_record() {
    let records: Vec<_> = (0..70)
        .map(|index| {
            let mut record = record_with(
                TransferState::Completed,
                &[CopyItemStatus::Copied],
                Vec::new(),
            );
            record.id = format!("rec-{index}");
            record
        })
        .collect();
    let timeline = merge_transfer_timeline(&[], &[], &records, TransferFilter::All, "");
    assert_eq!(timeline.len(), records.len());
    assert!(
        timeline
            .iter()
            .all(|item| matches!(item, UnifiedTransferItem::Journal(_)))
    );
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

    let by_source = merge_transfer_timeline(&tasks, &[], &records, TransferFilter::All, "财务");
    assert_eq!(by_source.len(), 1);
    assert!(matches!(by_source[0], UnifiedTransferItem::Session(task) if task.run_id == "run-a"));

    let by_destination =
        merge_transfer_timeline(&tasks, &[], &records, TransferFilter::All, "共享盘");
    assert_eq!(by_destination.len(), 1);
    assert!(
        matches!(by_destination[0], UnifiedTransferItem::Session(task) if task.run_id == "run-b")
    );

    let by_status = merge_transfer_timeline(&tasks, &[], &records, TransferFilter::All, "已完成");
    assert_eq!(by_status.len(), 1);
    assert!(matches!(by_status[0], UnifiedTransferItem::Session(task) if task.run_id == "run-a"));

    let failed = merge_transfer_timeline(&tasks, &[], &records, TransferFilter::All, "未完成");
    assert_eq!(failed.len(), 1);
    assert!(matches!(failed[0], UnifiedTransferItem::Journal(_)));

    let verification_issue = merge_transfer_timeline(
        &tasks,
        &[],
        &records,
        TransferFilter::All,
        "docs/broken.txt",
    );
    assert_eq!(verification_issue.len(), 1);

    let none =
        merge_transfer_timeline(&tasks, &[], &records, TransferFilter::All, "不存在的关键词");
    assert!(none.is_empty());

    // Whitespace-only keywords never hide anything.
    let all = merge_transfer_timeline(&tasks, &[], &records, TransferFilter::All, "   ");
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
        let matches = merge_transfer_timeline(&tasks, &[], &[], TransferFilter::All, keyword);
        assert_eq!(
            matches.len(),
            1,
            "{keyword} should match the failure reason"
        );
    }
    // A cause that never happened is not matched.
    let no_match = merge_transfer_timeline(&tasks, &[], &[], TransferFilter::All, "目标空间不足");
    assert!(no_match.is_empty());
}

#[test]
fn keyword_filter_combines_with_the_status_filter_without_io() {
    let tasks = [
        session_task("run-a", "drive:财务", "backup:归档", TaskState::Completed),
        session_task("run-b", "drive:财务", "backup:归档", TaskState::Running),
    ];
    let keyword_all = merge_transfer_timeline(&tasks, &[], &[], TransferFilter::All, "财务");
    assert_eq!(keyword_all.len(), 2);
    let keyword_active = merge_transfer_timeline(&tasks, &[], &[], TransferFilter::Active, "财务");
    assert_eq!(keyword_active.len(), 1);
    assert!(
        matches!(keyword_active[0], UnifiedTransferItem::Session(task) if task.run_id == "run-b")
    );
    let keyword_conflict = merge_transfer_timeline(
        &tasks,
        &[],
        &[],
        TransferFilter::FailedOrInterrupted,
        "财务",
    );
    assert!(keyword_conflict.is_empty());
}

/// A session snapshot carrying observed per-item counts.
fn session_task_with_counts(
    run_id: &str,
    state: TaskState,
    (copied, skipped, failed, pending): (usize, usize, usize, usize),
) -> TaskSnapshot {
    let mut task = session_task(run_id, "drive:Projects", "backup:Projects", state);
    task.copied = copied;
    task.skipped = skipped;
    task.failed = failed;
    task.pending = pending;
    task
}

/// A journal record whose declared root is a folder, checkpointed per file.
///
/// `state: None` leaves the run without a `Finished` event, which is exactly how
/// an interrupted run looks after a crash.
fn folder_record(
    id: &str,
    state: Option<TransferState>,
    root: &str,
    checkpoints: &[(&str, CopyItemStatus)],
) -> CopyRecord {
    let source = CloudPath::parse("drive:").unwrap();
    let destination = CloudPath::parse("backup:").unwrap();
    let roots = vec![(root.to_owned(), true)];
    let mut events = vec![JournalEvent::started(
        id,
        1_700_000_000,
        &source,
        &destination,
        &roots,
    )];
    events.extend(
        checkpoints
            .iter()
            .enumerate()
            .map(|(index, (path, status))| JournalEvent::ItemFinished {
                id: id.to_owned(),
                at: 1_700_000_010 + index as u64,
                path: (*path).to_owned(),
                status: *status,
                verification: olyvo_domain::VerificationLevel::Size,
            }),
    );
    if let Some(state) = state {
        let finished: Vec<olyvo_domain::CopyJobItem> = roots
            .iter()
            .map(|(name, is_dir)| olyvo_domain::CopyJobItem {
                name: name.clone(),
                is_dir: *is_dir,
                status: CopyItemStatus::Copied,
            })
            .collect();
        events.push(JournalEvent::finished(
            id,
            1_700_000_100,
            state,
            &finished,
            Vec::new(),
        ));
    }
    fold_journal(events).remove(0)
}

#[test]
fn insights_fold_mixed_completed_interrupted_cancelled_and_failed_runs() {
    let mut completed = record_with(
        TransferState::Completed,
        &[CopyItemStatus::Copied, CopyItemStatus::Copied],
        Vec::new(),
    );
    completed.id = "run-completed".to_owned();
    let mut cancelled = record_with(
        TransferState::Cancelled,
        &[CopyItemStatus::Skipped],
        Vec::new(),
    );
    cancelled.id = "run-cancelled".to_owned();
    let mut failed = record_with(
        TransferState::Failed,
        &[CopyItemStatus::Failed, CopyItemStatus::Pending],
        Vec::new(),
    );
    failed.id = "run-failed".to_owned();
    let interrupted = folder_record(
        "run-interrupted",
        None,
        "olyvo-bench",
        &[
            ("olyvo-bench/a.txt", CopyItemStatus::Copied),
            ("olyvo-bench/b.txt", CopyItemStatus::Copied),
            ("olyvo-bench/c.txt", CopyItemStatus::Skipped),
        ],
    );

    let insights = fold_transfer_insights(&[], &[completed, cancelled, failed, interrupted]);
    assert_eq!(insights.runs, 4);
    // Two completed files plus the two files the interrupted folder run
    // confirmed; the folder root itself is not a third file.
    assert_eq!(insights.confirmed_files, 4);
    // One cancelled same-name skip plus one checkpointed same-name skip.
    assert_eq!(insights.skipped_same_name, 2);
    // One failed item plus one item the failed run never started.
    assert_eq!(insights.pending_or_failed, 2);
    assert_eq!(
        insights.summary_label(),
        "仅云间传输累计运行 4 次 · 已确认文件 4 · 跳过同名 2（不含上传/下载） · 云间传输待处理/失败 2"
    );
    assert!(insights.has_unfinished_items());
}

#[test]
fn insights_never_count_a_folder_root_as_a_file() {
    let record = folder_record(
        "run-folder",
        Some(TransferState::Completed),
        "olyvo-bench",
        &[
            ("olyvo-bench/a.txt", CopyItemStatus::Copied),
            ("olyvo-bench/b.txt", CopyItemStatus::Copied),
        ],
    );

    let insights = fold_transfer_insights(&[], std::slice::from_ref(&record));
    assert_eq!(insights.runs, 1);
    assert_eq!(
        insights.confirmed_files, 2,
        "the folder root must not be added on top of its two files"
    );
    assert_eq!(insights.skipped_same_name, 0);
    assert_eq!(insights.pending_or_failed, 0);
    // The same tally the row itself shows, so bar and row cannot disagree.
    assert!(counts_label(&record).contains("已确认文件 2 个"));
    assert!(counts_label(&record).contains("文件夹根 1 个"));
}

#[test]
fn insights_skip_the_checkpoint_of_an_empty_folder_root() {
    // An empty folder root is checkpointed as the directory itself, which is a
    // folder: it must not count as one more confirmed file.
    let record = folder_record(
        "run-empty",
        None,
        "empty-folder",
        &[
            ("empty-folder", CopyItemStatus::Copied),
            ("empty-folder/inner.txt", CopyItemStatus::Copied),
        ],
    );

    let insights = fold_transfer_insights(&[], std::slice::from_ref(&record));
    assert_eq!(insights.runs, 1);
    assert_eq!(insights.confirmed_files, 1);
}

#[test]
fn insights_do_not_invent_pending_files_for_a_folder_root() {
    // The journal only declared the folder root: nothing is known about the
    // files inside it, so no pending file may be claimed.
    let record = folder_record("run-interrupted", None, "olyvo-bench", &[]);

    let insights = fold_transfer_insights(&[], std::slice::from_ref(&record));
    assert_eq!(insights.runs, 1);
    assert_eq!(insights.confirmed_files, 0);
    assert_eq!(insights.skipped_same_name, 0);
    assert_eq!(
        insights.pending_or_failed, 0,
        "a folder root must never read as one pending file"
    );
    assert!(!insights.has_unfinished_items());
}

#[test]
fn insights_count_each_run_once_across_session_snapshots_and_journal_records() {
    let mut record = record_with(
        TransferState::Completed,
        &[CopyItemStatus::Copied],
        Vec::new(),
    );
    record.id = "run-live".to_owned();
    let live = session_task_with_counts("run-live", TaskState::Running, (3, 1, 0, 2));

    let insights = fold_transfer_insights(&[live], &[record.clone(), record]);
    assert_eq!(
        insights.runs, 1,
        "a live snapshot, its journal copy and a repeated id are one run"
    );
    assert_eq!(
        insights.confirmed_files, 3,
        "the live snapshot is the fresher evidence"
    );
    assert_eq!(insights.skipped_same_name, 1);
    assert_eq!(insights.pending_or_failed, 2);
}

#[test]
fn insights_start_empty_without_evidence() {
    let insights = fold_transfer_insights(&[], &[]);
    assert_eq!(insights, TransferInsights::default());
    assert_eq!(
        insights.headline_label(),
        "仅云间传输累计运行 0 次 · 已确认文件 0 · 跳过同名 0（不含上传/下载）"
    );
    assert_eq!(insights.problems_label(), "云间传输待处理/失败 0");
    assert_eq!(
        insights.summary_label(),
        "仅云间传输累计运行 0 次 · 已确认文件 0 · 跳过同名 0（不含上传/下载） · 云间传输待处理/失败 0"
    );
    assert!(!insights.has_unfinished_items());
}

#[test]
fn insights_problem_count_matches_the_failure_filter_it_opens() {
    let completed = session_task_with_counts("run-ok", TaskState::Completed, (2, 0, 0, 0));
    let failed = session_task_with_counts("run-bad", TaskState::Failed, (1, 0, 1, 0));
    let tasks = [completed, failed];

    let insights = fold_transfer_insights(&tasks, &[]);
    assert_eq!(insights.pending_or_failed, 1);
    assert!(insights.has_unfinished_items());

    // Clicking the problem count narrows the timeline to exactly the run that
    // still needs attention.
    let problem_rows =
        merge_transfer_timeline(&tasks, &[], &[], TransferFilter::FailedOrInterrupted, "");
    assert_eq!(problem_rows.len(), 1);
    assert!(
        matches!(problem_rows[0], UnifiedTransferItem::Session(task) if task.run_id == "run-bad")
    );
}

fn item_run_id(item: &UnifiedTransferItem<'_>) -> String {
    match item {
        UnifiedTransferItem::Session(task) => task.run_id.clone(),
        UnifiedTransferItem::Activity(activity) => activity.key.label(),
        UnifiedTransferItem::Journal(record) => record.id.clone(),
        UnifiedTransferItem::Stored(record) => record.key_label(),
    }
}

#[test]
fn default_sections_group_live_and_journal_rows_by_outcome() {
    let mut queued = session_task("run-queued", "drive:q", "backup:q", TaskState::Queued);
    queued.queue_position = Some(1);
    let running = session_task("run-running", "drive:r", "backup:r", TaskState::Running);
    let mut cancelling = session_task("run-cancelling", "drive:c", "backup:c", TaskState::Running);
    cancelling.cancelling = true;
    let completed_task = session_task(
        "run-live-completed",
        "drive:ok",
        "backup:ok",
        TaskState::Completed,
    );
    let failed_task = session_task(
        "run-live-failed",
        "drive:no",
        "backup:no",
        TaskState::Failed,
    );
    let cancelled_task = session_task(
        "run-live-cancelled",
        "drive:x",
        "backup:x",
        TaskState::Cancelled,
    );

    let mut completed_record = record_with(
        TransferState::Completed,
        &[CopyItemStatus::Copied],
        Vec::new(),
    );
    completed_record.id = "rec-completed".to_owned();
    let mut failed_record =
        record_with(TransferState::Failed, &[CopyItemStatus::Failed], Vec::new());
    failed_record.id = "rec-failed".to_owned();
    let mut cancelled_record = record_with(
        TransferState::Cancelled,
        &[CopyItemStatus::Skipped],
        Vec::new(),
    );
    cancelled_record.id = "rec-cancelled".to_owned();
    let interrupted_record = folder_record("rec-interrupted", None, "folder", &[]);

    let tasks = [
        queued,
        running,
        cancelling,
        completed_task,
        failed_task,
        cancelled_task,
    ];
    let records = [
        completed_record,
        failed_record,
        cancelled_record,
        interrupted_record,
    ];
    let timeline = merge_transfer_timeline(&tasks, &[], &records, TransferFilter::All, "");
    let sections = group_transfer_sections(timeline);

    assert_eq!(sections.count(TransferSection::Ongoing), 3);
    assert_eq!(sections.count(TransferSection::Completed), 2);
    assert_eq!(sections.count(TransferSection::FailedOrInterrupted), 5);
    assert_eq!(sections.total(), 10);

    let ongoing: Vec<String> = sections.ongoing.iter().map(item_run_id).collect();
    assert!(ongoing.iter().any(|id| id == "run-queued"));
    assert!(ongoing.iter().any(|id| id == "run-running"));
    assert!(ongoing.iter().any(|id| id == "run-cancelling"));
    let completed: Vec<String> = sections.completed.iter().map(item_run_id).collect();
    assert!(completed.iter().any(|id| id == "run-live-completed"));
    assert!(completed.iter().any(|id| id == "rec-completed"));
    let failed: Vec<String> = sections
        .failed_or_interrupted
        .iter()
        .map(item_run_id)
        .collect();
    assert!(failed.iter().any(|id| id == "run-live-failed"));
    assert!(failed.iter().any(|id| id == "run-live-cancelled"));
    assert!(failed.iter().any(|id| id == "rec-failed"));
    assert!(failed.iter().any(|id| id == "rec-cancelled"));
    assert!(failed.iter().any(|id| id == "rec-interrupted"));

    assert_eq!(TransferSection::Ongoing.label(), "进行中");
    assert_eq!(TransferSection::Completed.label(), "已完成");
    assert_eq!(TransferSection::FailedOrInterrupted.label(), "失败·中断");
    assert_eq!(
        TransferSection::ALL,
        [
            TransferSection::Ongoing,
            TransferSection::Completed,
            TransferSection::FailedOrInterrupted,
        ]
    );
}

#[test]
fn section_helpers_agree_with_the_merged_filtered_timeline() {
    let queued = session_task("run-q", "drive:财务", "backup:基金", TaskState::Queued);
    let running = session_task("run-r", "drive:财务", "backup:基金", TaskState::Running);
    let done = session_task("run-d", "drive:财务", "backup:归档", TaskState::Completed);
    let tasks = [queued, running, done];

    let active = merge_transfer_timeline(&tasks, &[], &[], TransferFilter::Active, "");
    assert_eq!(active.len(), 2, "queued and running both count as active");
    let active_sections = group_transfer_sections(active);
    assert_eq!(active_sections.count(TransferSection::Ongoing), 2);
    assert_eq!(active_sections.count(TransferSection::Completed), 0);

    let keyword = merge_transfer_timeline(&tasks, &[], &[], TransferFilter::All, "归档");
    let keyword_sections = group_transfer_sections(keyword);
    assert_eq!(keyword_sections.total(), 1);
    assert_eq!(keyword_sections.count(TransferSection::Completed), 1);
    assert_eq!(
        section_for_item(&keyword_sections.completed[0]),
        TransferSection::Completed
    );

    let failed = record_with(TransferState::Failed, &[CopyItemStatus::Failed], Vec::new());
    assert_eq!(
        section_for_item(&UnifiedTransferItem::Journal(&failed)),
        TransferSection::FailedOrInterrupted
    );
}

#[test]
fn live_speed_presentation_uses_only_measured_values_and_honors_reduce_motion() {
    let unmeasured = TaskProgress {
        bytes_done: 1024,
        bytes_total: 4096,
        speed_bps: 0,
        eta_secs: None,
        progress_fraction: Some(0.25),
    };
    let presentation = live_speed_presentation(&unmeasured, false);
    assert_eq!(presentation.speed, "计算中");
    assert_eq!(presentation.bytes, "1.0 KB / 4.0 KB");
    assert!(!presentation.measured);
    assert!(!presentation.animate, "no rate means no speed animation");
    assert!(presentation.eta.is_none());

    let measured = TaskProgress {
        bytes_done: 12_400_000,
        bytes_total: 50_200_000,
        speed_bps: 4_404_019,
        eta_secs: Some(9),
        progress_fraction: Some(12_400_000.0 / 50_200_000.0),
    };
    let presentation = live_speed_presentation(&measured, false);
    assert_eq!(presentation.speed, "4.2 MB/s");
    assert_eq!(presentation.bytes, "11.8 MB / 47.9 MB");
    assert_eq!(presentation.eta.as_deref(), Some("剩余约 9s"));
    assert!(presentation.measured);
    assert!(presentation.animate);

    let reduced = live_speed_presentation(&measured, true);
    assert_eq!(reduced.speed, "4.2 MB/s");
    assert_eq!(reduced.eta.as_deref(), Some("剩余约 9s"));
    assert!(reduced.measured);
    assert!(
        !reduced.animate,
        "reduce motion keeps numbers but stops motion"
    );
}

#[test]
fn active_progress_fraction_is_measured_and_never_claims_completion() {
    let mut queued = session_task("run-q", "drive:a", "backup:a", TaskState::Queued);
    queued.files_total = 4;
    queued.copied = 2;
    queued.progress = Some(TaskProgress {
        bytes_done: 5,
        bytes_total: 10,
        speed_bps: 100,
        eta_secs: Some(1),
        progress_fraction: Some(0.5),
    });
    assert_eq!(active_progress_fraction(&queued), None);

    let mut running = session_task("run-r", "drive:a", "backup:a", TaskState::Running);
    running.files_total = 4;
    running.copied = 1;
    running.pending = 3;
    assert_eq!(active_progress_fraction(&running), Some(0.25));
    running.copied = 4;
    running.pending = 0;
    assert_eq!(
        active_progress_fraction(&running),
        Some(0.99),
        "a running task never shows 100% before verification settles"
    );
    running.progress = Some(TaskProgress {
        bytes_done: 5,
        bytes_total: 10,
        speed_bps: 100,
        eta_secs: Some(1),
        progress_fraction: Some(0.5),
    });
    assert_eq!(active_progress_fraction(&running), Some(0.5));
    running.progress = Some(TaskProgress {
        bytes_done: 10,
        bytes_total: 10,
        speed_bps: 100,
        eta_secs: Some(0),
        progress_fraction: Some(1.0),
    });
    assert_eq!(active_progress_fraction(&running), Some(0.99));

    let mut unknown_total = session_task("run-u", "drive:a", "backup:a", TaskState::Running);
    unknown_total.files_total = 0;
    unknown_total.dirs_total = 0;
    assert_eq!(active_progress_fraction(&unknown_total), None);

    let mut completed = session_task("run-d", "drive:a", "backup:a", TaskState::Completed);
    completed.files_total = 1;
    completed.copied = 1;
    assert_eq!(active_progress_fraction(&completed), None);
}

#[test]
fn active_rows_animate_only_while_active_and_motion_is_allowed() {
    let running = session_task("run-r", "drive:a", "backup:a", TaskState::Running);
    let queued = session_task("run-q", "drive:a", "backup:a", TaskState::Queued);
    let completed = session_task("run-d", "drive:a", "backup:a", TaskState::Completed);
    let failed = session_task("run-f", "drive:a", "backup:a", TaskState::Failed);

    assert!(active_row_animates(&running, false));
    assert!(active_row_animates(&queued, false));
    assert!(!active_row_animates(&completed, false));
    assert!(!active_row_animates(&failed, false));
    assert!(!active_row_animates(&running, true));
    assert!(!active_row_animates(&queued, true));
}

fn activity_item(
    kind: ActivityKind,
    id: u64,
    state: ActivityState,
    source: &str,
    destination: &str,
) -> ActivityItem {
    let title = destination
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(source)
        .to_owned();
    ActivityItem {
        key: ActivityKey::new(kind, id),
        kind,
        state,
        source: source.to_owned(),
        destination: destination.to_owned(),
        title,
        percent: match state {
            ActivityState::Queued => Some(0.0),
            ActivityState::Running => Some(42.0),
            ActivityState::Completed => Some(100.0),
            ActivityState::Failed | ActivityState::Cancelled => Some(99.0),
        },
        bytes_done: Some(1_024),
        bytes_total: Some(2_048),
        speed_bps: match state {
            ActivityState::Running => Some(1_048_576),
            _ => None,
        },
        eta_secs: None,
        bandwidth_label: None,
        elapsed_secs: 3,
        cancelling: false,
        running: state == ActivityState::Running,
        can_cancel: matches!(state, ActivityState::Queued | ActivityState::Running),
        can_retry: matches!(state, ActivityState::Failed | ActivityState::Cancelled)
            && kind == ActivityKind::Upload,
        started_at: Instant::now(),
    }
}

fn item_key_label(item: &UnifiedTransferItem<'_>) -> String {
    match item {
        UnifiedTransferItem::Session(task) => format!("transfer-{}", task.id),
        UnifiedTransferItem::Activity(activity) => activity.key.label(),
        UnifiedTransferItem::Journal(record) => format!("journal-{}", record.id),
        UnifiedTransferItem::Stored(record) => record.key_label(),
    }
}

#[test]
fn upload_and_download_activities_group_into_default_sections() {
    let activities = [
        activity_item(
            ActivityKind::Upload,
            1,
            ActivityState::Queued,
            "/Users/me/docs",
            "one:backup/docs",
        ),
        activity_item(
            ActivityKind::Upload,
            2,
            ActivityState::Running,
            "/Users/me/photos",
            "one:backup/photos",
        ),
        activity_item(
            ActivityKind::Upload,
            3,
            ActivityState::Completed,
            "/Users/me/a",
            "one:backup/a",
        ),
        activity_item(
            ActivityKind::Upload,
            4,
            ActivityState::Failed,
            "/Users/me/b",
            "one:backup/b",
        ),
        activity_item(
            ActivityKind::Upload,
            5,
            ActivityState::Cancelled,
            "/Users/me/c",
            "one:backup/c",
        ),
        activity_item(
            ActivityKind::Download,
            6,
            ActivityState::Running,
            "report.pdf",
            "/tmp/olyvo-download/report.pdf",
        ),
        activity_item(
            ActivityKind::Download,
            7,
            ActivityState::Completed,
            "sheet.xlsx",
            "/tmp/olyvo-download/sheet.xlsx",
        ),
        activity_item(
            ActivityKind::Download,
            8,
            ActivityState::Failed,
            "bad.bin",
            "/tmp/olyvo-download/bad.bin",
        ),
        activity_item(
            ActivityKind::Download,
            9,
            ActivityState::Cancelled,
            "stop.bin",
            "/tmp/olyvo-download/stop.bin",
        ),
    ];
    let transfer = session_task("run-live", "drive:docs", "backup:docs", TaskState::Running);
    let mut failed_record =
        record_with(TransferState::Failed, &[CopyItemStatus::Failed], Vec::new());
    failed_record.id = "rec-failed".to_owned();
    let tasks = [transfer];
    let records = [failed_record];

    let timeline = merge_transfer_timeline(&tasks, &activities, &records, TransferFilter::All, "");
    assert_eq!(timeline.len(), 11);
    let sections = group_transfer_sections(timeline);
    assert_eq!(sections.count(TransferSection::Ongoing), 4);
    assert_eq!(sections.count(TransferSection::Completed), 2);
    assert_eq!(sections.count(TransferSection::FailedOrInterrupted), 5);
    assert_eq!(sections.total(), 11);

    let ongoing: Vec<String> = sections.ongoing.iter().map(item_key_label).collect();
    for key in ["upload-1", "upload-2", "download-6", "transfer-7"] {
        assert!(
            ongoing.contains(&key.to_owned()),
            "{key} missing from {ongoing:?}"
        );
    }
    let completed: Vec<String> = sections.completed.iter().map(item_key_label).collect();
    for key in ["upload-3", "download-7"] {
        assert!(
            completed.contains(&key.to_owned()),
            "{key} missing from {completed:?}"
        );
    }
    let failed: Vec<String> = sections
        .failed_or_interrupted
        .iter()
        .map(item_key_label)
        .collect();
    for key in [
        "upload-4",
        "upload-5",
        "download-8",
        "download-9",
        "journal-rec-failed",
    ] {
        assert!(
            failed.contains(&key.to_owned()),
            "{key} missing from {failed:?}"
        );
    }

    assert_eq!(
        activity_kind_presentation(ActivityKind::Upload),
        (IconName::Upload, "上传")
    );
    assert_eq!(
        activity_kind_presentation(ActivityKind::Download),
        (IconName::Download, "下载")
    );
    assert_eq!(
        activity_kind_presentation(ActivityKind::Transfer),
        (IconName::ArrowLeftRight, "云间传输")
    );

    assert_eq!(TransferFilter::All.label(), "全部");
    assert_eq!(TransferFilter::Active.label(), "进行中");
    assert_eq!(TransferFilter::FailedOrInterrupted.label(), "失败·中断");
    assert!(TransferSection::Ongoing.empty_label().contains("上传"));
    assert!(TransferSection::Ongoing.empty_label().contains("下载"));
    assert!(TransferSection::Completed.empty_label().contains("上传"));
    assert!(
        TransferSection::FailedOrInterrupted
            .empty_label()
            .contains("取消")
    );
}

#[test]
fn filters_include_upload_and_download_activities() {
    let activities = [
        activity_item(
            ActivityKind::Upload,
            10,
            ActivityState::Running,
            "/Users/me/live",
            "one:backup/live",
        ),
        activity_item(
            ActivityKind::Download,
            11,
            ActivityState::Running,
            "live.pdf",
            "/tmp/live.pdf",
        ),
        activity_item(
            ActivityKind::Upload,
            12,
            ActivityState::Failed,
            "/Users/me/fail",
            "one:backup/fail",
        ),
        activity_item(
            ActivityKind::Download,
            13,
            ActivityState::Completed,
            "done.pdf",
            "/tmp/done.pdf",
        ),
        activity_item(
            ActivityKind::Upload,
            14,
            ActivityState::Queued,
            "/Users/me/queue",
            "one:backup/queue",
        ),
    ];
    let running = session_task("run-running", "drive:a", "backup:a", TaskState::Running);
    let done = session_task("run-done", "drive:b", "backup:b", TaskState::Completed);
    let tasks = [running, done];
    let mut failed_record =
        record_with(TransferState::Failed, &[CopyItemStatus::Failed], Vec::new());
    failed_record.id = "rec-failed".to_owned();
    let records = [failed_record];

    let all = merge_transfer_timeline(&tasks, &activities, &records, TransferFilter::All, "");
    assert_eq!(all.len(), 8);

    let active = merge_transfer_timeline(&tasks, &activities, &records, TransferFilter::Active, "");
    let active_keys: Vec<String> = active.iter().map(item_key_label).collect();
    for key in ["upload-10", "upload-14", "download-11", "transfer-7"] {
        assert!(
            active_keys.contains(&key.to_owned()),
            "{key} missing from {active_keys:?}"
        );
    }
    assert!(!active_keys.iter().any(|key| {
        matches!(
            key.as_str(),
            "upload-12" | "download-13" | "journal-rec-failed"
        )
    }));

    let failed = merge_transfer_timeline(
        &tasks,
        &activities,
        &records,
        TransferFilter::FailedOrInterrupted,
        "",
    );
    let failed_keys: Vec<String> = failed.iter().map(item_key_label).collect();
    for key in ["upload-12", "journal-rec-failed"] {
        assert!(
            failed_keys.contains(&key.to_owned()),
            "{key} missing from {failed_keys:?}"
        );
    }
    assert!(!failed_keys.contains(&"download-13".to_owned()));
    assert!(!failed_keys.contains(&"upload-10".to_owned()));
}

#[test]
fn keyword_search_matches_upload_and_download_activities_without_volatile_fields() {
    let mut cancelling_upload = activity_item(
        ActivityKind::Upload,
        20,
        ActivityState::Running,
        "/Users/me/财务",
        "one:归档/财务",
    );
    cancelling_upload.cancelling = true;
    let download = activity_item(
        ActivityKind::Download,
        21,
        ActivityState::Running,
        "报告.pdf",
        "/tmp/olyvo-download/报告.pdf",
    );
    let transfer = session_task(
        "run-live",
        "drive:设计稿",
        "backup:设计稿",
        TaskState::Running,
    );
    let tasks = [transfer];
    let activities = [cancelling_upload, download];

    let all = merge_transfer_timeline(&tasks, &activities, &[], TransferFilter::All, "");
    assert_eq!(all.len(), 3);

    let by_kind = merge_transfer_timeline(&tasks, &activities, &[], TransferFilter::All, "上传");
    assert_eq!(by_kind.len(), 1);
    assert!(matches!(
        by_kind[0],
        UnifiedTransferItem::Activity(item)
            if item.key == ActivityKey::new(ActivityKind::Upload, 20)
    ));

    let by_download =
        merge_transfer_timeline(&tasks, &activities, &[], TransferFilter::All, "下载");
    assert_eq!(by_download.len(), 1);
    assert!(matches!(
        by_download[0],
        UnifiedTransferItem::Activity(item)
            if item.key == ActivityKey::new(ActivityKind::Download, 21)
    ));

    let by_title =
        merge_transfer_timeline(&tasks, &activities, &[], TransferFilter::All, "报告.pdf");
    assert_eq!(by_title.len(), 1);
    let by_source = merge_transfer_timeline(&tasks, &activities, &[], TransferFilter::All, "财务");
    assert_eq!(by_source.len(), 1);
    let by_cancelling =
        merge_transfer_timeline(&tasks, &activities, &[], TransferFilter::All, "正在取消");
    assert_eq!(by_cancelling.len(), 1);
    assert!(matches!(
        by_cancelling[0],
        UnifiedTransferItem::Activity(item) if item.cancelling
    ));
    let by_transfer =
        merge_transfer_timeline(&tasks, &activities, &[], TransferFilter::All, "设计稿");
    assert_eq!(by_transfer.len(), 1);
    assert!(matches!(by_transfer[0], UnifiedTransferItem::Session(_)));
    let by_transfer_kind =
        merge_transfer_timeline(&tasks, &activities, &[], TransferFilter::All, "云间传输");
    assert_eq!(by_transfer_kind.len(), 1);

    let combined =
        merge_transfer_timeline(&tasks, &activities, &[], TransferFilter::Active, "报告");
    assert_eq!(combined.len(), 1);
    let conflict = merge_transfer_timeline(
        &tasks,
        &activities,
        &[],
        TransferFilter::FailedOrInterrupted,
        "报告",
    );
    assert!(conflict.is_empty());

    // Search is pure snapshot text: live speed and elapsed time never leak in.
    let activity_text = transfer_search_text(&UnifiedTransferItem::Activity(&activities[1]));
    assert!(!activity_text.contains("mb/s"), "{activity_text}");
    assert!(!activity_text.contains("已用"), "{activity_text}");
    assert!(activity_text.contains("下载"));
    assert!(activity_text.contains("进行中"));
}

#[test]
fn activity_live_speed_and_progress_stay_honest_and_respect_reduce_motion() {
    let mut running = activity_item(
        ActivityKind::Upload,
        30,
        ActivityState::Running,
        "/Users/me/docs",
        "one:backup/docs",
    );
    running.speed_bps = None;
    running.percent = Some(42.0);
    let unmeasured = activity_live_presentation(&running, false);
    assert_eq!(unmeasured.bytes.as_deref(), Some("1.0 KB / 2.0 KB"));
    assert_eq!(unmeasured.speed.as_deref(), Some("计算中"));
    assert_eq!(unmeasured.eta, None);
    assert!(!unmeasured.measured_speed);
    assert!(!unmeasured.animate_speed);
    assert!(unmeasured.animate_row);
    assert_eq!(
        activity_progress(&running),
        ActivityProgress::Determinate(0.42)
    );

    running.speed_bps = Some(0);
    let stall = activity_live_presentation(&running, false);
    assert_eq!(stall.speed.as_deref(), Some("0 B/s"));
    assert!(stall.measured_speed);
    assert!(
        !stall.animate_speed,
        "a measured stall is not animated as throughput"
    );
    assert!(stall.animate_row);

    running.speed_bps = Some(1_048_576);
    let measured = activity_live_presentation(&running, false);
    assert_eq!(measured.speed.as_deref(), Some("1.0 MB/s"));
    assert!(measured.measured_speed);
    assert!(measured.animate_speed);
    assert!(measured.animate_row);

    let reduced = activity_live_presentation(&running, true);
    assert_eq!(reduced.bytes.as_deref(), Some("1.0 KB / 2.0 KB"));
    assert_eq!(reduced.speed.as_deref(), Some("1.0 MB/s"));
    assert!(reduced.measured_speed);
    assert!(!reduced.animate_speed);
    assert!(!reduced.animate_row);

    let mut with_eta = running.clone();
    with_eta.eta_secs = Some(9);
    assert_eq!(
        activity_live_presentation(&with_eta, false).eta.as_deref(),
        Some("剩余约 9s")
    );
    with_eta.eta_secs = None;
    assert_eq!(activity_live_presentation(&with_eta, false).eta, None);

    let completed = activity_item(
        ActivityKind::Upload,
        31,
        ActivityState::Completed,
        "/Users/me/docs",
        "one:backup/docs",
    );
    let terminal = activity_live_presentation(&completed, false);
    assert_eq!(terminal.speed, None);
    assert_eq!(terminal.bytes.as_deref(), Some("1.0 KB / 2.0 KB"));
    assert!(!terminal.animate_row);
    assert_eq!(
        activity_progress(&completed),
        ActivityProgress::Determinate(1.0)
    );
    // Even a stale rate on a terminal row never reads as live speed.
    let mut stale_terminal = completed.clone();
    stale_terminal.speed_bps = Some(999);
    let stale = activity_live_presentation(&stale_terminal, false);
    assert_eq!(stale.speed, None);
    assert!(!stale.measured_speed);
    assert!(!stale.animate_speed);

    // Unknown progress stays indeterminate while active and paints no bar once
    // terminal; overflow clamps instead of exceeding a full bar.
    let mut indeterminate = running.clone();
    indeterminate.percent = None;
    assert_eq!(
        activity_progress(&indeterminate),
        ActivityProgress::Indeterminate
    );
    let mut queued = activity_item(
        ActivityKind::Upload,
        32,
        ActivityState::Queued,
        "/Users/me/q",
        "one:backup/q",
    );
    queued.percent = None;
    assert_eq!(activity_progress(&queued), ActivityProgress::Indeterminate);
    let mut terminal_unknown = completed.clone();
    terminal_unknown.percent = None;
    assert_eq!(activity_progress(&terminal_unknown), ActivityProgress::None);
    let mut nan = running.clone();
    nan.percent = Some(f32::NAN);
    assert_eq!(activity_progress(&nan), ActivityProgress::Indeterminate);
    let mut over = running.clone();
    over.percent = Some(150.0);
    assert_eq!(activity_progress(&over), ActivityProgress::Determinate(1.0));
}

#[test]
fn download_session_percent_is_capped_while_active_and_indeterminate_without_total() {
    let snapshot = DownloadSnapshot {
        id: 40,
        name: "report.pdf".to_owned(),
        state: DownloadState::Copying,
        run_dir: std::path::PathBuf::from("/tmp/olyvo-download"),
        path: std::path::PathBuf::from("/tmp/olyvo-download/report.pdf"),
        bytes: Some(2_048),
        copied_bytes: Some(2_048),
        speed_bps: Some(0),
        cancelling: false,
        elapsed_secs: 4,
        started: Instant::now(),
        audit_error: None,
    };
    let item = ActivityItem::from_download(&snapshot);
    assert_eq!(item.percent, Some(99.0), "active copy never claims 100%");
    assert_eq!(
        activity_progress(&item),
        ActivityProgress::Determinate(0.99)
    );
    let live = activity_live_presentation(&item, false);
    assert_eq!(live.speed.as_deref(), Some("0 B/s"));
    assert!(live.measured_speed);
    assert!(live.animate_row);

    let mut unknown = snapshot.clone();
    unknown.bytes = Some(0);
    let unknown_item = ActivityItem::from_download(&unknown);
    assert_eq!(unknown_item.percent, None);
    assert_eq!(
        activity_progress(&unknown_item),
        ActivityProgress::Indeterminate
    );
    assert_eq!(
        activity_live_presentation(&unknown_item, false)
            .bytes
            .as_deref(),
        Some("2.0 KB"),
        "an unknown total omits the denominator but keeps the observed bytes"
    );
}

#[test]
fn activity_row_actions_cancel_and_retry_are_honest_per_kind() {
    let mut running_upload = activity_item(
        ActivityKind::Upload,
        50,
        ActivityState::Running,
        "/Users/me/docs",
        "one:backup/docs",
    );
    assert_eq!(
        activity_row_actions(&running_upload),
        ActivityRowActions {
            show_cancel: true,
            cancel_enabled: true,
            retry: false,
            receipt: false,
            tree: false,
        }
    );
    assert_eq!(activity_chip_label(&running_upload), "进行中");

    running_upload.cancelling = true;
    running_upload.can_cancel = false;
    let cancelling_actions = activity_row_actions(&running_upload);
    assert!(cancelling_actions.show_cancel);
    assert!(!cancelling_actions.cancel_enabled);
    assert!(!cancelling_actions.retry);
    assert_eq!(activity_chip_label(&running_upload), "正在取消…");
    assert_ne!(
        activity_chip_label(&running_upload),
        ActivityState::Cancelled.label(),
        "cancelling is a request, never a terminal claim"
    );

    let running_download = activity_item(
        ActivityKind::Download,
        51,
        ActivityState::Running,
        "report.pdf",
        "/tmp/olyvo-download/report.pdf",
    );
    let download_actions = activity_row_actions(&running_download);
    assert!(download_actions.show_cancel);
    assert!(download_actions.cancel_enabled);
    assert!(!download_actions.retry);
    assert!(!download_actions.receipt);
    assert!(!download_actions.tree);

    let failed_upload = activity_item(
        ActivityKind::Upload,
        52,
        ActivityState::Failed,
        "/Users/me/fail",
        "one:backup/fail",
    );
    assert!(failed_upload.can_retry);
    let retry_upload = activity_row_actions(&failed_upload);
    assert!(!retry_upload.show_cancel);
    assert!(retry_upload.retry);
    assert!(!retry_upload.receipt);
    assert!(!retry_upload.tree);

    let mut non_retryable_upload = failed_upload.clone();
    non_retryable_upload.can_retry = false;
    assert!(!activity_row_actions(&non_retryable_upload).retry);

    let cancelled_upload = activity_item(
        ActivityKind::Upload,
        53,
        ActivityState::Cancelled,
        "/Users/me/stop",
        "one:backup/stop",
    );
    assert!(cancelled_upload.can_retry);
    assert_eq!(activity_chip_label(&cancelled_upload), "已取消");
    assert!(activity_row_actions(&cancelled_upload).retry);

    let mut failed_download = activity_item(
        ActivityKind::Download,
        54,
        ActivityState::Failed,
        "bad.bin",
        "/tmp/bad.bin",
    );
    // Even if a stale flag were set, downloads never retry.
    failed_download.can_retry = true;
    let download_terminal = activity_row_actions(&failed_download);
    assert!(!download_terminal.show_cancel);
    assert!(!download_terminal.retry);
    assert!(!download_terminal.receipt);
    assert!(!download_terminal.tree);
    assert_eq!(activity_chip_label(&failed_download), "未完成");

    let completed_download = activity_item(
        ActivityKind::Download,
        55,
        ActivityState::Completed,
        "ok.bin",
        "/tmp/ok.bin",
    );
    let done_actions = activity_row_actions(&completed_download);
    assert!(!done_actions.show_cancel);
    assert!(!done_actions.retry);
    assert!(!done_actions.receipt);
    assert!(!done_actions.tree);
}

#[test]
fn session_activities_never_merge_into_journal_records_and_count_retries() {
    let mut resumable = record_with(TransferState::Failed, &[CopyItemStatus::Failed], Vec::new());
    resumable.id = "rec-resumable".to_owned();
    let mut rename = resumable.clone();
    rename.id = "rename-1".to_owned();
    let mut edit = resumable.clone();
    edit.id = "edit-1".to_owned();
    let mut completed = record_with(
        TransferState::Completed,
        &[CopyItemStatus::Copied],
        Vec::new(),
    );
    completed.id = "rec-completed".to_owned();
    let records = [resumable, rename, edit, completed];

    let retry_upload = activity_item(
        ActivityKind::Upload,
        60,
        ActivityState::Failed,
        "/Users/me/a",
        "one:backup/a",
    );
    let cancelled_upload = activity_item(
        ActivityKind::Upload,
        61,
        ActivityState::Cancelled,
        "/Users/me/b",
        "one:backup/b",
    );
    let mut retryable_download = activity_item(
        ActivityKind::Download,
        62,
        ActivityState::Failed,
        "c.bin",
        "/tmp/c.bin",
    );
    retryable_download.can_retry = true;
    let running_upload = activity_item(
        ActivityKind::Upload,
        63,
        ActivityState::Running,
        "/Users/me/d",
        "one:backup/d",
    );
    let activities = [
        retry_upload,
        cancelled_upload,
        retryable_download,
        running_upload,
    ];
    let tasks = [session_task(
        "run-live",
        "drive:x",
        "backup:x",
        TaskState::Running,
    )];

    let timeline = merge_transfer_timeline(&tasks, &activities, &records, TransferFilter::All, "");
    assert_eq!(timeline.len(), 9);

    let journal_ids: Vec<&str> = timeline
        .iter()
        .filter_map(|item| match item {
            UnifiedTransferItem::Journal(record) => Some(record.id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        journal_ids.len(),
        records.len(),
        "every journal record stays a journal row"
    );
    assert!(
        journal_ids
            .iter()
            .all(|id| !id.starts_with("upload-") && !id.starts_with("download-"))
    );

    let activity_keys: Vec<String> = timeline
        .iter()
        .filter_map(|item| match item {
            UnifiedTransferItem::Activity(activity) => Some(activity.key.label()),
            _ => None,
        })
        .collect();
    assert_eq!(activity_keys.len(), activities.len());
    assert!(
        journal_ids
            .iter()
            .all(|id| !activity_keys.iter().any(|key| key == id))
    );
    assert_eq!(
        timeline
            .iter()
            .filter(|item| matches!(item, UnifiedTransferItem::Session(_)))
            .count(),
        1,
        "live transfers stay Session rows and are not duplicated as activities"
    );

    assert!(journal_record_retryable(&records[0]));
    assert!(!journal_record_retryable(&records[1]));
    assert!(!journal_record_retryable(&records[2]));
    assert!(!journal_record_retryable(&records[3]));
    // Two re-approvable uploads + one resumable journal record; the download
    // flag and running upload never count.
    assert_eq!(retryable_timeline_count(&timeline), 3);
}

fn stored(
    kind: ActivityKind,
    id: u64,
    started_at_ms: u64,
    path: &str,
    outcome: StoredActivityOutcome,
) -> StoredActivityRecord {
    let (planned_files, planned_directories, uploaded, skipped, failed, cancelled) = match kind {
        ActivityKind::Upload => match outcome {
            StoredActivityOutcome::Completed => (2, 0, 2, 0, 0, 0),
            StoredActivityOutcome::Failed => (3, 1, 1, 0, 1, 1),
            StoredActivityOutcome::Cancelled => (2, 0, 1, 0, 0, 1),
            StoredActivityOutcome::Interrupted => (4, 0, 1, 0, 0, 1),
        },
        ActivityKind::Download | ActivityKind::Transfer => (0, 0, 0, 0, 0, 0),
    };
    StoredActivityRecord {
        kind,
        id,
        started_at_ms,
        path: path.to_owned(),
        outcome,
        planned_files,
        planned_directories,
        uploaded,
        skipped,
        failed,
        cancelled,
    }
}

#[test]
fn stored_upload_and_download_records_group_filter_search_and_count() {
    let base = 1_700_000_000_000u64;
    let records = vec![
        stored(
            ActivityKind::Download,
            1,
            base,
            "docs/report.pdf",
            StoredActivityOutcome::Completed,
        ),
        stored(
            ActivityKind::Upload,
            1,
            base + 1_000,
            "backup/docs",
            StoredActivityOutcome::Failed,
        ),
        stored(
            ActivityKind::Download,
            2,
            base + 2_000,
            "docs/open.pdf",
            StoredActivityOutcome::Interrupted,
        ),
        stored(
            ActivityKind::Upload,
            2,
            base + 3_000,
            "backup/notes",
            StoredActivityOutcome::Completed,
        ),
    ];

    let all = merge_transfer_timeline_with_stored(&[], &[], &[], &records, TransferFilter::All, "");
    let keys: Vec<String> = all.iter().map(item_key_label).collect();
    assert_eq!(
        keys,
        vec![
            "upload-history-2-1700000003000",
            "download-history-2-1700000002000",
            "upload-history-1-1700000001000",
            "download-history-1-1700000000000",
        ]
    );
    assert_eq!(retryable_timeline_count(&all), 0);
    assert!(
        matches!(all[0], UnifiedTransferItem::Stored(record) if record.kind == ActivityKind::Upload)
    );

    let sections = group_transfer_sections(all);
    assert_eq!(sections.count(TransferSection::Ongoing), 0);
    assert_eq!(sections.count(TransferSection::Completed), 2);
    assert_eq!(sections.count(TransferSection::FailedOrInterrupted), 2);
    let completed: Vec<String> = sections.completed.iter().map(item_key_label).collect();
    assert_eq!(
        completed,
        vec![
            "upload-history-2-1700000003000",
            "download-history-1-1700000000000",
        ]
    );
    let failed: Vec<String> = sections
        .failed_or_interrupted
        .iter()
        .map(item_key_label)
        .collect();
    assert_eq!(
        failed,
        vec![
            "download-history-2-1700000002000",
            "upload-history-1-1700000001000",
        ]
    );

    assert_eq!(
        section_for_item(&UnifiedTransferItem::Stored(&records[1])),
        TransferSection::FailedOrInterrupted
    );
    assert_eq!(
        section_for_item(&UnifiedTransferItem::Stored(&records[3])),
        TransferSection::Completed
    );

    let active =
        merge_transfer_timeline_with_stored(&[], &[], &[], &records, TransferFilter::Active, "");
    assert!(active.is_empty(), "durable ledger rows are never active");

    let failed_only = merge_transfer_timeline_with_stored(
        &[],
        &[],
        &[],
        &records,
        TransferFilter::FailedOrInterrupted,
        "",
    );
    let failed_keys: Vec<String> = failed_only.iter().map(item_key_label).collect();
    assert_eq!(
        failed_keys,
        vec![
            "download-history-2-1700000002000",
            "upload-history-1-1700000001000",
        ]
    );

    // Keyword search covers kind, stored path, status and the 历史记录 marker.
    let search = |keyword: &str| -> Vec<String> {
        merge_transfer_timeline_with_stored(&[], &[], &[], &records, TransferFilter::All, keyword)
            .iter()
            .map(item_key_label)
            .collect()
    };
    assert_eq!(search("report"), vec!["download-history-1-1700000000000"]);
    assert_eq!(
        search("backup/docs"),
        vec!["upload-history-1-1700000001000"]
    );
    assert_eq!(search("历史记录").len(), 4);
    assert_eq!(search("已中断"), vec!["download-history-2-1700000002000"]);
    assert_eq!(
        search("下载"),
        vec![
            "download-history-2-1700000002000",
            "download-history-1-1700000000000",
        ]
    );
    assert_eq!(
        search("上传"),
        vec![
            "upload-history-2-1700000003000",
            "upload-history-1-1700000001000",
        ]
    );
    assert_eq!(search("已上传 2"), vec!["upload-history-2-1700000003000"]);
    assert!(search("不存在的关键词").is_empty());

    let upload_text = transfer_search_text(&UnifiedTransferItem::Stored(&records[1]));
    assert!(upload_text.contains("backup/docs"), "{upload_text}");
    assert!(upload_text.contains("未完成"), "{upload_text}");
    assert!(upload_text.contains("历史记录"), "{upload_text}");
    assert!(upload_text.contains("已上传 1"), "{upload_text}");
    let download_text = transfer_search_text(&UnifiedTransferItem::Stored(&records[2]));
    assert!(download_text.contains("docs/open.pdf"), "{download_text}");
    assert!(download_text.contains("已中断"), "{download_text}");
    assert!(
        transfer_item_matches(&UnifiedTransferItem::Stored(&records[0]), "REPORT"),
        "keyword search is case-insensitive"
    );

    // Durable rows keep millisecond start instants for day grouping.
    let record = &records[0];
    let started_at = record.started_at_unix_secs();
    assert_eq!(started_at, base / 1_000);
    assert_eq!(transfer_day(started_at, started_at), TransferDay::Today);
    assert_eq!(
        transfer_day(started_at - 86_400, started_at),
        TransferDay::Yesterday
    );
    assert_eq!(
        transfer_day(started_at - 3 * 86_400, started_at),
        TransferDay::Earlier
    );
}

#[test]
fn stored_rows_stay_distinct_from_session_activity_and_journal_rows() {
    let mut journal = record_with(
        TransferState::Completed,
        &[CopyItemStatus::Copied],
        Vec::new(),
    );
    journal.id = "rec-7".to_owned();
    let tasks = [session_task(
        "run-7",
        "drive:x",
        "backup:x",
        TaskState::Completed,
    )];
    let activities = [activity_item(
        ActivityKind::Upload,
        7,
        ActivityState::Completed,
        "/Users/me/a",
        "one:backup/a",
    )];
    let records = [journal];
    let stored_records = [stored(
        ActivityKind::Upload,
        7,
        1_700_000_000_000,
        "backup/docs",
        StoredActivityOutcome::Completed,
    )];

    let timeline = merge_transfer_timeline_with_stored(
        &tasks,
        &activities,
        &records,
        &stored_records,
        TransferFilter::All,
        "",
    );
    assert_eq!(timeline.len(), 4);
    assert!(
        timeline
            .iter()
            .any(|item| matches!(item, UnifiedTransferItem::Session(_)))
    );
    assert!(
        timeline
            .iter()
            .any(|item| matches!(item, UnifiedTransferItem::Activity(_)))
    );
    assert!(
        timeline
            .iter()
            .any(|item| matches!(item, UnifiedTransferItem::Journal(_)))
    );
    let stored_row = timeline
        .iter()
        .find_map(|item| match item {
            UnifiedTransferItem::Stored(record) => Some(record),
            _ => None,
        })
        .expect("stored row is present");
    assert_eq!(stored_row.path, "backup/docs");
    assert_eq!(stored_row.outcome, StoredActivityOutcome::Completed);
    let keys: Vec<String> = timeline.iter().map(item_key_label).collect();
    assert_eq!(
        keys,
        vec![
            "upload-7",
            "transfer-7",
            "journal-rec-7",
            "upload-history-7-1700000000000",
        ]
    );
}
