// Explicit imports only: parent `gpui_kit::*` glob shadows `#[test]`.
use super::{HomePieMetric, HomeSummaryViewModel};
use crate::services::transfer_service::TransferHistory;
use crate::session::ActiveSheet;
use crate::session::{Command, Connection, Effect, Event, RemoteQuotaState, Route, SessionState};
use crate::views::command_search::FilterChip;
use olyvo_catalog::FileKind;
use olyvo_rclone::StorageQuota;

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
    assert_eq!(vm.cards[0].usage_ratio, None);
    assert!(vm.cards[0].quota_summary.contains("未报告总容量"));
    assert!(vm.cards[1].quota_summary.contains("不提供容量配额"));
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
