// Explicit imports only: parent `gpui_kit::*` glob shadows `#[test]`.
use super::charts::{QuotaWarningLevel, quota_bar_color, quota_tooltip, quota_usage};
use super::overview::{
    IndexKpiTone, index_kpi_chips, index_kpi_tone, index_status_tooltip, source_count_chips,
    transfer_count_chips,
};
use super::{
    DuplicateGroupRow, HomePieMetric, HomeSummaryViewModel, QuickContinueKind, QuotaBarDatum,
    duplicate_export_rows, quick_continue_items,
};
use crate::infra::saved_searches::SavedSearch;
use crate::infra::workspaces::Workspace;
use crate::models::index_model::IndexPhase;
use crate::services::transfer_service::TransferHistory;
use crate::session::ActiveSheet;
use crate::session::{
    Command, Connection, Effect, Event, FileCompareTarget, PaneLayout, RemoteQuotaState, Route,
    SessionState, duplicate_compare_pair,
};
use crate::theme::palette::Palette;
use crate::views::command_search::FilterChip;
use gpui_kit::SharedString;
use olyvo_catalog::{DuplicateCopy, DuplicateGroup, FileKind};
use olyvo_domain::{CloudEntry, CloudPath};
use olyvo_rclone::StorageQuota;

fn quota_bar(used: u64, total: Option<u64>) -> QuotaBarDatum {
    QuotaBarDatum {
        raw_name: "drive".to_owned(),
        label: SharedString::from("drive"),
        used_bytes: used,
        total_bytes: total,
        free_bytes: total.map(|total| total.saturating_sub(used)),
        scaled_used: 0.,
        warning_level: quota_usage(Some(used), total).level,
        color_slot: 0,
    }
}

#[test]
fn quota_warning_thresholds_use_real_used_and_total() {
    let cases = [
        (0, 10_000, QuotaWarningLevel::Normal, 0.),
        (8_499, 10_000, QuotaWarningLevel::Normal, 0.8499),
        (8_500, 10_000, QuotaWarningLevel::Elevated, 0.85),
        (9_499, 10_000, QuotaWarningLevel::Elevated, 0.9499),
        (9_500, 10_000, QuotaWarningLevel::Critical, 0.95),
        (10_000, 10_000, QuotaWarningLevel::Critical, 1.),
        (10_001, 10_000, QuotaWarningLevel::Critical, 1.),
    ];

    for (used, total, expected_level, expected_ratio) in cases {
        let usage = quota_usage(Some(used), Some(total));
        assert_eq!(usage.level, expected_level, "used={used}, total={total}");
        assert!(
            (usage.ratio.expect("valid quota has a ratio") - expected_ratio).abs() < 1e-6,
            "used={used}, total={total}"
        );
    }
}

#[test]
fn quota_without_a_positive_total_is_unknown_and_has_no_progress() {
    for (used, total) in [
        (Some(2 * 1024 * 1024), None),
        (None, Some(1000)),
        (None, None),
        (Some(10), Some(0)),
    ] {
        let usage = quota_usage(used, total);
        assert_eq!(usage.level, QuotaWarningLevel::Unknown);
        assert_eq!(usage.ratio, None);
    }

    let palette = Palette::for_mode(false);
    assert_eq!(
        QuotaWarningLevel::Unknown.color(&palette),
        palette.text_subtle
    );
    let tooltip = quota_tooltip(&quota_bar(2 * 1024 * 1024, None));
    assert!(tooltip.contains("未报告总容量"));
    assert!(tooltip.contains("无法计算使用率"));
    assert!(!tooltip.contains('%'));
    let invalid_total_tooltip = quota_tooltip(&quota_bar(10, Some(0)));
    assert!(invalid_total_tooltip.contains("总容量无效"));
    assert!(!invalid_total_tooltip.contains('%'));
}

#[test]
fn quota_warning_colors_come_from_the_active_palette() {
    for is_dark in [false, true] {
        let palette = Palette::for_mode(is_dark);
        assert_eq!(QuotaWarningLevel::Normal.color(&palette), palette.accent);
        assert_eq!(QuotaWarningLevel::Elevated.color(&palette), palette.amber);
        assert_eq!(QuotaWarningLevel::Critical.color(&palette), palette.danger);
        assert_eq!(
            QuotaWarningLevel::Unknown.color(&palette),
            palette.text_subtle
        );
    }
}

#[test]
fn file_type_drilldown_uses_the_matching_search_chip_and_opens_the_palette() {
    for (kind, chip) in [
        (FileKind::Image, FilterChip::Image),
        (FileKind::Video, FilterChip::Video),
        (FileKind::Document, FilterChip::Document),
        (FileKind::Code, FilterChip::Code),
    ] {
        assert_eq!(super::charts::kind_chip(kind), Some(chip));
        let query = chip.token().expect("kind chip has a structured token");
        let mut state = SessionState::new(Route::Home);
        state.apply(Command::OpenSearchWithQuery(query.clone()));
        assert_eq!(state.search().query(), query);
        assert_eq!(state.active_sheet(), ActiveSheet::CommandSearch);
    }
    assert_eq!(super::charts::kind_chip(FileKind::Other), None);
}

#[test]
fn home_summary_reports_honest_quotas_without_inventing_missing_totals() {
    let mut session = SessionState::new(Route::Home);
    let probe_fx = session.apply(Command::Probe);
    let Effect::Probe { request } = probe_fx[0].clone() else {
        panic!("expected probe");
    };
    session.apply_event(Event::ProbeFinished {
        request,
        connection: Connection::Ready,
        version: Some("v1.76.0".to_owned()),
        remotes: vec!["drive".to_owned(), "s3".to_owned()],
    });

    let refresh_fx = session.apply(Command::RefreshQuotas {
        only_unprobed: false,
    });
    let Effect::ProbeQuotas { generation, .. } = refresh_fx[0].clone() else {
        panic!("expected ProbeQuotas");
    };

    // `drive` reports used without total; `s3` reports Unsupported.
    session.apply_event(Event::QuotaFinished {
        generation,
        raw_name: "drive".to_owned(),
        state: RemoteQuotaState::Available(StorageQuota {
            total_bytes: None,
            used_bytes: Some(2 * 1024 * 1024),
            free_bytes: None,
            trashed_bytes: None,
            other_bytes: None,
        }),
    });
    session.apply_event(Event::QuotaFinished {
        generation,
        raw_name: "s3".to_owned(),
        state: RemoteQuotaState::Unsupported,
    });

    let vm = HomeSummaryViewModel::build(&session, 0, &TransferHistory::default(), None);
    assert_eq!(vm.total_remotes, 2);
    assert_eq!(vm.quota_reported_count, 1);
    assert_eq!(vm.quota_unsupported_count, 1);
    assert_eq!(vm.probed_used_bytes, Some(2 * 1024 * 1024));
    assert_eq!(vm.probed_total_bytes, None);
    assert_eq!(vm.quota_bars.len(), 1);
    assert_eq!(vm.quota_bars[0].warning_level, QuotaWarningLevel::Unknown);
    assert_eq!(vm.cards[0].usage_ratio, None);
    assert!(vm.cards[0].quota_summary.contains("未报告总容量"));
    assert!(vm.cards[1].quota_summary.contains("不提供容量配额"));

    let palette = Palette::for_mode(false);
    assert_eq!(
        quota_bar_color(&vm.quota_bars[0], &palette),
        palette.text_subtle
    );
}

#[test]
fn zero_used_quota_has_a_zero_ratio_and_no_invented_bar_stub() {
    let mut session = SessionState::new(Route::Home);
    let probe_fx = session.apply(Command::Probe);
    let Effect::Probe { request } = probe_fx[0].clone() else {
        panic!("expected probe");
    };
    session.apply_event(Event::ProbeFinished {
        request,
        connection: Connection::Ready,
        version: Some("v1.76.0".to_owned()),
        remotes: vec!["drive".to_owned()],
    });
    let fx = session.apply(Command::RefreshQuotas {
        only_unprobed: false,
    });
    let Effect::ProbeQuotas { generation, .. } = fx[0].clone() else {
        panic!("expected ProbeQuotas");
    };
    session.apply_event(Event::QuotaFinished {
        generation,
        raw_name: "drive".to_owned(),
        state: RemoteQuotaState::Available(StorageQuota {
            total_bytes: Some(1000),
            used_bytes: Some(0),
            free_bytes: Some(1000),
            trashed_bytes: None,
            other_bytes: None,
        }),
    });

    let vm = HomeSummaryViewModel::build(&session, 0, &TransferHistory::default(), None);
    assert_eq!(vm.cards[0].usage_ratio, Some(0.));
    assert_eq!(vm.quota_bars[0].warning_level, QuotaWarningLevel::Normal);
    assert_eq!(vm.quota_bars[0].scaled_used, 0.);
    assert_eq!(vm.quota_bar_min_length, 0.);
    assert!(vm.quota_slices.is_empty());
}

#[test]
fn invalid_total_quota_stays_gray_and_does_not_create_progress() {
    let mut session = SessionState::new(Route::Home);
    let probe_fx = session.apply(Command::Probe);
    let Effect::Probe { request } = probe_fx[0].clone() else {
        panic!("expected probe");
    };
    session.apply_event(Event::ProbeFinished {
        request,
        connection: Connection::Ready,
        version: Some("v1.76.0".to_owned()),
        remotes: vec!["drive".to_owned()],
    });
    let fx = session.apply(Command::RefreshQuotas {
        only_unprobed: false,
    });
    let Effect::ProbeQuotas { generation, .. } = fx[0].clone() else {
        panic!("expected ProbeQuotas");
    };
    session.apply_event(Event::QuotaFinished {
        generation,
        raw_name: "drive".to_owned(),
        state: RemoteQuotaState::Available(StorageQuota {
            total_bytes: Some(0),
            used_bytes: Some(10),
            free_bytes: None,
            trashed_bytes: None,
            other_bytes: None,
        }),
    });

    let vm = HomeSummaryViewModel::build(&session, 0, &TransferHistory::default(), None);
    assert_eq!(vm.cards[0].usage_ratio, None);
    assert_eq!(vm.probed_total_bytes, None);
    assert_eq!(vm.quota_bars[0].warning_level, QuotaWarningLevel::Unknown);
    assert!(vm.cards[0].quota_summary.contains("总容量无效"));
    let palette = Palette::for_mode(false);
    assert_eq!(
        quota_bar_color(&vm.quota_bars[0], &palette),
        palette.text_subtle
    );
}

#[test]
fn pie_metric_smart_fallback_prefers_populated_data_dimension() {
    let mut session = SessionState::new(Route::Home);
    let probe_fx = session.apply(Command::Probe);
    let Effect::Probe { request } = probe_fx[0].clone() else {
        panic!("expected probe");
    };
    session.apply_event(Event::ProbeFinished {
        request,
        connection: Connection::Ready,
        version: Some("v1.76.0".to_owned()),
        remotes: vec!["drive".to_owned()],
    });

    let vm_unprobed = HomeSummaryViewModel::build(&session, 0, &TransferHistory::default(), None);
    assert_eq!(
        vm_unprobed.effective_pie_metric(None),
        HomePieMetric::Connectivity
    );

    let fx = session.apply(Command::RefreshQuotas {
        only_unprobed: false,
    });
    let Effect::ProbeQuotas { generation, .. } = fx[0].clone() else {
        panic!("expected ProbeQuotas");
    };
    session.apply_event(Event::QuotaFinished {
        generation,
        raw_name: "drive".to_owned(),
        state: RemoteQuotaState::Available(StorageQuota {
            total_bytes: Some(1000),
            used_bytes: Some(500),
            free_bytes: Some(500),
            trashed_bytes: None,
            other_bytes: None,
        }),
    });
    let vm_with_quota = HomeSummaryViewModel::build(&session, 0, &TransferHistory::default(), None);
    assert_eq!(
        vm_with_quota.effective_pie_metric(None),
        HomePieMetric::QuotaUsed
    );
    // Explicit override wins even if empty
    assert_eq!(
        vm_with_quota.effective_pie_metric(Some(HomePieMetric::IndexedFiles)),
        HomePieMetric::IndexedFiles
    );
}

fn quick_workspace(id: &str, name: &str) -> Workspace {
    Workspace {
        id: id.to_owned(),
        name: name.to_owned(),
        pane_layout: PaneLayout::Single,
        tabs: Vec::new(),
        active_index: 0,
    }
}

fn quick_saved_search(id: &str, title: &str, query: &str) -> SavedSearch {
    SavedSearch {
        id: id.to_owned(),
        title: title.to_owned(),
        query_string: query.to_owned(),
    }
}

#[test]
fn quick_continue_collapses_when_both_stores_are_empty() {
    assert!(quick_continue_items(&[], &[]).is_empty());
}

#[test]
fn quick_continue_takes_the_three_newest_saves_across_both_kinds() {
    let workspaces = [
        quick_workspace("workspace-100-1-0", "旧工作区"),
        quick_workspace("workspace-400-1-1", "新工作区"),
    ];
    let saved_searches = [
        quick_saved_search("saved-500-1-2", "最新智能视图", "type:pdf"),
        quick_saved_search("saved-200-1-3", "中间智能视图", "近 7 天"),
    ];

    let items = quick_continue_items(&workspaces, &saved_searches);
    let labels: Vec<&str> = items.iter().map(|item| item.label.as_str()).collect();
    assert_eq!(labels, ["最新智能视图", "新工作区", "中间智能视图"]);
    assert_eq!(items[0].kind, QuickContinueKind::SavedSearch);
    assert_eq!(items[1].kind, QuickContinueKind::Workspace);
    assert_eq!(items[2].kind, QuickContinueKind::SavedSearch);
}

#[test]
fn quick_continue_preserves_exact_reopen_values_and_caps_at_three() {
    let workspaces = [
        quick_workspace("workspace-900-1-0", "a"),
        quick_workspace("workspace-500-1-1", "b"),
        quick_workspace("workspace-100-1-2", "c"),
    ];
    let saved_searches = [quick_saved_search(
        "saved-700-1-3",
        "带空格的查询",
        "type:image 合同",
    )];

    let items = quick_continue_items(&workspaces, &saved_searches);
    assert_eq!(items.len(), 3);
    assert_eq!(items[0].kind, QuickContinueKind::Workspace);
    assert_eq!(items[0].value, "workspace-900-1-0");
    assert_eq!(items[1].kind, QuickContinueKind::SavedSearch);
    assert_eq!(items[1].value, "type:image 合同");
    assert_eq!(items[2].value, "workspace-500-1-1");
}

#[test]
fn quick_continue_without_timestamps_keeps_store_order_and_still_caps() {
    let workspaces = [
        quick_workspace("legacy-workspace", "旧格式工作区"),
        quick_workspace("another-legacy", "再来一个"),
    ];
    let saved_searches = [
        quick_saved_search("legacy-saved", "旧格式视图", "q1"),
        quick_saved_search("legacy-saved-2", "第二个视图", "q2"),
    ];

    let items = quick_continue_items(&workspaces, &saved_searches);
    let labels: Vec<&str> = items.iter().map(|item| item.label.as_str()).collect();
    assert_eq!(labels, ["旧格式工作区", "再来一个", "旧格式视图"]);
}

fn duplicate_copy(
    account: &str,
    path: &str,
    name: &str,
    modified_at: Option<i64>,
) -> DuplicateCopy {
    DuplicateCopy {
        account: account.to_owned(),
        path: path.to_owned(),
        name: name.to_owned(),
        modified_at,
        indexed_at: 0,
    }
}

fn duplicate_group(name: &str, size_bytes: u64, copies: Vec<DuplicateCopy>) -> DuplicateGroup {
    DuplicateGroup {
        normalized_name: name.to_owned(),
        size_bytes,
        copies,
        truncated: false,
    }
}

fn compare_target(parent: &str, entry: CloudEntry) -> FileCompareTarget {
    FileCompareTarget {
        parent: CloudPath::parse(parent).unwrap(),
        entry,
    }
}

fn compare_file(name: &str) -> CloudEntry {
    CloudEntry {
        name: name.to_owned(),
        is_dir: false,
        bytes: Some(4_096),
        mime_type: None,
        modified_at: None,
    }
}

#[test]
fn duplicate_group_builds_a_pair_from_its_first_two_distinct_copies() {
    let row = DuplicateGroupRow::from_group(&duplicate_group(
        "report.pdf",
        4_096,
        vec![
            duplicate_copy("drive", "docs/report.pdf", "report.pdf", Some(100)),
            duplicate_copy("s3", "backup/report.pdf", "report.pdf", Some(200)),
            duplicate_copy("onedrive", "archive/report.pdf", "report.pdf", None),
        ],
    ));

    let pair = row.compare_pair().expect("two distinct copies compare");
    // Exactly the first two copies, in group order, and both stay files.
    assert_eq!(pair.left.entry.name, "report.pdf");
    assert_eq!(pair.right.entry.name, "report.pdf");
    assert_eq!(pair.left.entry.bytes, Some(4_096));
    assert_eq!(
        pair.left.path().unwrap().to_string(),
        "drive:docs/report.pdf"
    );
    assert_eq!(
        pair.right.path().unwrap().to_string(),
        "s3:backup/report.pdf"
    );
}

#[test]
fn duplicate_group_without_two_distinct_files_has_no_compare_pair() {
    // A one-copy group has nothing to compare.
    let single = DuplicateGroupRow::from_group(&duplicate_group(
        "single.pdf",
        10,
        vec![duplicate_copy("drive", "single.pdf", "single.pdf", None)],
    ));
    assert_eq!(single.compare_pair(), None);

    // The same account and path twice is one file, not two copies.
    let same_location = duplicate_group(
        "same.pdf",
        20,
        vec![
            duplicate_copy("drive", "docs/same.pdf", "same.pdf", None),
            duplicate_copy("drive", "docs/same.pdf", "same.pdf", None),
        ],
    );
    assert_eq!(
        DuplicateGroupRow::from_group(&same_location).compare_pair(),
        None
    );

    // An account that cannot form a legal CloudPath never reaches the card.
    let invalid_account = duplicate_group(
        "bad.pdf",
        30,
        vec![
            duplicate_copy("bad:name", "docs/bad.pdf", "bad.pdf", None),
            duplicate_copy("s3", "docs/bad.pdf", "bad.pdf", None),
        ],
    );
    assert_eq!(
        DuplicateGroupRow::from_group(&invalid_account).compare_pair(),
        None
    );
}

#[test]
fn duplicate_compare_gate_rejects_folders_and_same_locations() {
    let left = compare_target("drive:v1", compare_file("a.pdf"));
    let right = compare_target("s3:v2", compare_file("a.pdf"));
    assert!(duplicate_compare_pair(Some(left.clone()), Some(right.clone())).is_some());

    let folder = CloudEntry {
        name: "v1".to_owned(),
        is_dir: true,
        bytes: None,
        mime_type: None,
        modified_at: None,
    };
    assert_eq!(
        duplicate_compare_pair(
            Some(compare_target("drive:v1", folder)),
            Some(right.clone())
        ),
        None
    );
    assert_eq!(
        duplicate_compare_pair(Some(left.clone()), Some(left.clone())),
        None,
        "the same cloud location is one file"
    );
    assert_eq!(duplicate_compare_pair(Some(left), None), None);
}

#[test]
fn duplicate_export_rows_keep_group_order_and_never_carry_the_account() {
    let groups = [
        DuplicateGroupRow::from_group(&duplicate_group(
            "report.pdf",
            4_096,
            vec![
                duplicate_copy("PRIVATE-ACCOUNT", "docs/report.pdf", "report.pdf", Some(0)),
                duplicate_copy("PRIVATE-ACCOUNT", "backup/report.pdf", "report.pdf", None),
            ],
        )),
        DuplicateGroupRow::from_group(&duplicate_group(
            "notes.txt",
            12,
            vec![
                duplicate_copy("PRIVATE-ACCOUNT", "notes.txt", "notes.txt", None),
                duplicate_copy("PRIVATE-ACCOUNT", "old/notes.txt", "notes.txt", None),
            ],
        )),
    ];

    let rows = duplicate_export_rows(&groups);
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0].group_index, 1);
    assert_eq!(rows[0].copy_index, 1);
    assert_eq!(rows[0].copy_count, 2);
    assert_eq!(rows[0].name, "report.pdf");
    assert_eq!(rows[0].relative_path, "docs/report.pdf");
    assert_eq!(rows[1].copy_index, 2);
    assert_eq!(rows[1].relative_path, "backup/report.pdf");
    assert_eq!(rows[2].group_index, 2);
    assert_eq!(rows[2].relative_path, "notes.txt");
    assert_eq!(rows[3].relative_path, "old/notes.txt");
    assert_eq!(rows[0].size_bytes, 4_096);

    // The report is built from remote-relative paths only: no account name can
    // reach a cell, and no local filesystem path exists in the rows.
    let exported = rows
        .iter()
        .map(|row| format!("{}:{}", row.name, row.relative_path))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!exported.contains("PRIVATE-ACCOUNT"), "{exported}");
    assert!(
        rows.iter()
            .all(|row| !row.relative_path.starts_with('/') && !row.relative_path.contains(':')),
        "relative paths never carry a local root or a remote qualifier"
    );
}

fn chip_labels(chips: &[super::overview::KpiChip]) -> Vec<&str> {
    chips.iter().map(|chip| chip.label.as_str()).collect()
}

#[test]
fn source_count_chips_hide_zero_counts_and_keep_nonzero() {
    let app_owned_only = source_count_chips(0, 2, 0);
    assert_eq!(chip_labels(&app_owned_only), ["独占 2"]);
    assert_eq!(
        app_owned_only[0].tone,
        crate::views::components::BadgeTone::Accent
    );

    let mixed = source_count_chips(1, 0, 3);
    assert_eq!(chip_labels(&mixed), ["OAuth 1", "导入 3"]);

    assert!(source_count_chips(0, 0, 0).is_empty());
}

#[test]
fn transfer_count_chips_hide_zero_counts_and_keep_nonzero() {
    let mixed = transfer_count_chips(6, 6, 0);
    assert_eq!(chip_labels(&mixed), ["完成 6", "待重试 6"]);
    assert!(
        mixed.iter().all(|chip| !chip.label.contains("异常")),
        "zero failed count is hidden"
    );

    let partial_zero = transfer_count_chips(0, 0, 2);
    assert_eq!(chip_labels(&partial_zero), ["异常 2"]);

    assert!(transfer_count_chips(0, 0, 0).is_empty());
}

#[test]
fn index_kpi_chips_keep_only_enabled_accounts_and_drop_warning_chips() {
    let enabled = index_kpi_chips(true, 2);
    assert_eq!(chip_labels(&enabled), ["2 个盘启用"]);
    for chip in &enabled {
        for noisy in ["部分完成", "含过期", "过期"] {
            assert!(!chip.label.contains(noisy), "{}", chip.label);
        }
    }

    assert!(index_kpi_chips(false, 2).is_empty());
}

#[test]
fn index_status_tooltip_explains_partial_and_stale_in_plain_chinese() {
    let partial = index_status_tooltip(true, IndexPhase::Partial, false)
        .expect("partial index has a tooltip");
    assert!(partial.contains("部分完成"), "{partial}");
    assert!(partial.contains("设置 → 索引"), "{partial}");

    let partial_stale = index_status_tooltip(true, IndexPhase::Partial, true)
        .expect("partial stale index has a tooltip");
    assert!(partial_stale.contains("部分完成"), "{partial_stale}");
    assert!(partial_stale.contains("过期"), "{partial_stale}");
    assert!(partial_stale.contains("设置 → 索引"), "{partial_stale}");

    let stale_only =
        index_status_tooltip(true, IndexPhase::Complete, true).expect("stale index has a tooltip");
    assert!(stale_only.contains("过期"), "{stale_only}");
    assert!(!stale_only.contains("部分完成"), "{stale_only}");

    let error =
        index_status_tooltip(true, IndexPhase::Error, false).expect("errored index has a tooltip");
    assert!(error.contains("出错"), "{error}");

    assert!(index_status_tooltip(true, IndexPhase::Complete, false).is_none());
    assert!(index_status_tooltip(false, IndexPhase::Partial, true).is_none());
}

#[test]
fn index_kpi_tone_warns_for_partial_or_stale_and_keeps_success_when_healthy() {
    assert_eq!(
        index_kpi_tone(true, IndexPhase::Complete, false),
        IndexKpiTone::Success
    );
    assert_eq!(
        index_kpi_tone(true, IndexPhase::Partial, false),
        IndexKpiTone::Warning
    );
    assert_eq!(
        index_kpi_tone(true, IndexPhase::Complete, true),
        IndexKpiTone::Warning
    );
    assert_eq!(
        index_kpi_tone(true, IndexPhase::Error, false),
        IndexKpiTone::Danger
    );
    assert_eq!(
        index_kpi_tone(false, IndexPhase::Partial, true),
        IndexKpiTone::Neutral
    );
}
