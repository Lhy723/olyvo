// Explicit imports only: parent `gpui_kit::*` glob shadows `#[test]`.
use super::charts::{QuotaWarningLevel, quota_bar_color, quota_tooltip, quota_usage};
use super::{HomePieMetric, HomeSummaryViewModel, QuotaBarDatum};
use crate::services::transfer_service::TransferHistory;
use crate::session::ActiveSheet;
use crate::session::{Command, Connection, Effect, Event, RemoteQuotaState, Route, SessionState};
use crate::theme::palette::Palette;
use crate::views::command_search::FilterChip;
use gpui_kit::SharedString;
use olyvo_catalog::FileKind;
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
