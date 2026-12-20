//! Session reducer regression tests.

use super::*;

use crate::infra::app_owned_meta::RemoteMeta;
use crate::infra::settings::UiPrefs;
use crate::models::accounts_model::{AccountsCommand, AccountsEffect};
use crate::models::index_model::{
    IndexAction, IndexFailure, IndexPhase, IndexSnapshot, ScanOutcome,
};
use crate::models::recent_model::{RECENT_UI_LIMIT, RecentResults, group_recent_files};
use crate::models::search_model::{SearchRequestId, SearchResults, SearchStatus};
use olyvo_catalog::SearchHit;
use olyvo_domain::{CloudEntry, CloudPath};
use std::collections::BTreeMap;

use crate::models::index_model::IndexAccount;
use crate::store::SessionStore;
use olyvo_catalog::{AccountStatus, RankTier, RecentFilesResponse, ScanStatus};

fn entry(name: &str, is_dir: bool, bytes: Option<u64>) -> CloudEntry {
    CloudEntry {
        name: name.to_owned(),
        is_dir,
        bytes,
        mime_type: None,
        modified_at: None,
    }
}

fn synthetic_entries(count: usize) -> Vec<CloudEntry> {
    (0..count)
        .map(|index| {
            let is_dir = index % 10 == 0;
            let name = match index % 3 {
                0 => format!("Alpha_{index:05}"),
                1 => format!("beta_{index:05}"),
                _ => format!("Gamma_{index:05}"),
            };
            entry(
                &name,
                is_dir,
                (!is_dir).then_some(((index as u64) * 37) % 1_000_003),
            )
        })
        .collect()
}

fn loaded_session(entries: Vec<CloudEntry>) -> (SessionState, RequestId) {
    let mut session = SessionState::new(Route::Browse);
    let effects = session.apply(Command::Navigate {
        pane: PaneId::Primary,
        path: CloudPath::parse("drive:Projects").unwrap(),
    });
    let Effect::List { request, .. } = effects[0].clone() else {
        panic!("navigate must request a listing");
    };
    session.apply_event(Event::ListingFinished {
        request,
        result: Ok(entries),
    });
    (session, request)
}

fn names(session: &SessionState, pane: PaneId) -> Vec<String> {
    session.pane(pane).visible_names()
}

fn store_with_routes(routes: &[Route]) -> SessionStore {
    assert!(!routes.is_empty(), "a store always keeps at least one tab");
    SessionStore::from_prefs(&UiPrefs {
        tabs: routes
            .iter()
            .copied()
            .map(crate::infra::settings::TabSnapshot::from_route)
            .collect(),
        active_tab: routes.len() - 1,
        ..UiPrefs::default()
    })
}

#[test]
fn routes_have_stable_persisted_keys() {
    for route in [
        Route::Home,
        Route::Search,
        Route::Accounts,
        Route::Recent,
        Route::Transfers,
        Route::Settings,
        Route::Browse,
    ] {
        assert_eq!(Route::from_key(route.key()), Some(route));
    }
    assert_eq!(Route::from_key("nope"), None);
}

#[test]
fn same_path_refresh_does_not_add_history() {
    let mut session = SessionState::new(Route::Browse);
    let effects = session.apply(Command::Navigate {
        pane: PaneId::Primary,
        path: CloudPath::parse("drive:A").unwrap(),
    });
    let Effect::List { request, .. } = effects[0].clone() else {
        panic!("navigate must request a listing");
    };
    session.apply_event(Event::ListingFinished {
        request,
        result: Ok(vec![]),
    });
    session.apply(Command::Refresh {
        pane: PaneId::Primary,
    });
    assert!(!session.pane(PaneId::Primary).can_go_back());
    assert!(!session.pane(PaneId::Primary).can_go_forward());
}

#[test]
fn history_back_and_forward_restore_paths() {
    let mut session = SessionState::new(Route::Browse);
    for path in ["drive:A", "drive:A/B", "drive:A/B/C"] {
        session.apply(Command::Navigate {
            pane: PaneId::Primary,
            path: CloudPath::parse(path).unwrap(),
        });
    }
    assert!(session.pane(PaneId::Primary).can_go_back());

    let effects = session.apply(Command::GoBack {
        pane: PaneId::Primary,
    });
    let Effect::List { path, .. } = effects[0].clone() else {
        panic!("back must list the previous path");
    };
    assert_eq!(path.to_string(), "drive:A/B");
    assert_eq!(
        session
            .pane(PaneId::Primary)
            .location()
            .unwrap()
            .to_string(),
        "drive:A/B"
    );

    let effects = session.apply(Command::GoForward {
        pane: PaneId::Primary,
    });
    let Effect::List { path, .. } = effects[0].clone() else {
        panic!("forward must list the next path");
    };
    assert_eq!(path.to_string(), "drive:A/B/C");
}

#[test]
fn navigate_up_uses_the_parent_path() {
    let mut session = SessionState::new(Route::Browse);
    session.apply(Command::Navigate {
        pane: PaneId::Primary,
        path: CloudPath::parse("drive:A/B").unwrap(),
    });
    let effects = session.apply(Command::NavigateUp {
        pane: PaneId::Primary,
    });
    let Effect::List { path, .. } = effects[0].clone() else {
        panic!("up must list the parent");
    };
    assert_eq!(path.to_string(), "drive:A");
}

#[test]
fn stale_listing_results_are_ignored() {
    let mut session = SessionState::new(Route::Browse);
    let first = session.apply(Command::Navigate {
        pane: PaneId::Primary,
        path: CloudPath::parse("drive:A").unwrap(),
    });
    let second = session.apply(Command::Navigate {
        pane: PaneId::Primary,
        path: CloudPath::parse("drive:B").unwrap(),
    });
    let Effect::List { request: stale, .. } = first[0].clone() else {
        panic!("navigate must request a listing");
    };
    let Effect::List {
        request: current, ..
    } = second[0].clone()
    else {
        panic!("navigate must request a listing");
    };
    session.apply_event(Event::ListingFinished {
        request: stale,
        result: Ok(vec![entry("old.txt", false, Some(1))]),
    });
    assert_eq!(session.pane(PaneId::Primary).total_count(), 0);
    assert!(session.pane(PaneId::Primary).is_loading());

    session.apply_event(Event::ListingFinished {
        request: current,
        result: Ok(vec![entry("new.txt", false, Some(1))]),
    });
    assert_eq!(session.pane(PaneId::Primary).total_count(), 1);
    assert!(!session.pane(PaneId::Primary).is_loading());
}

#[test]
fn click_shift_and_command_build_multi_selection() {
    let (mut session, _) = loaded_session(synthetic_entries(10));
    let visible = names(&session, PaneId::Primary);

    session.apply(Command::ClickRow {
        pane: PaneId::Primary,
        row: 2,
        modifiers: ClickModifiers {
            command: false,
            shift: false,
        },
    });
    session.apply(Command::ClickRow {
        pane: PaneId::Primary,
        row: 5,
        modifiers: ClickModifiers {
            command: false,
            shift: true,
        },
    });
    assert_eq!(session.pane(PaneId::Primary).selection().len(), 4);
    assert_eq!(
        session.pane(PaneId::Primary).selection().focus(),
        Some(visible[5].as_str())
    );

    session.apply(Command::ClickRow {
        pane: PaneId::Primary,
        row: 0,
        modifiers: ClickModifiers {
            command: true,
            shift: false,
        },
    });
    assert_eq!(session.pane(PaneId::Primary).selection().len(), 5);

    // Command-clicking a selected row removes it again.
    session.apply(Command::ClickRow {
        pane: PaneId::Primary,
        row: 0,
        modifiers: ClickModifiers {
            command: true,
            shift: false,
        },
    });
    assert_eq!(session.pane(PaneId::Primary).selection().len(), 4);
}

#[test]
fn deselecting_the_last_row_reports_an_empty_selection() {
    let (mut session, _) = loaded_session(synthetic_entries(4));
    session.apply(Command::ClickRow {
        pane: PaneId::Primary,
        row: 1,
        modifiers: ClickModifiers {
            command: false,
            shift: false,
        },
    });
    assert_eq!(session.pane(PaneId::Primary).selection().len(), 1);

    session.apply(Command::ClickRow {
        pane: PaneId::Primary,
        row: 1,
        modifiers: ClickModifiers {
            command: true,
            shift: false,
        },
    });
    assert_eq!(session.pane(PaneId::Primary).selection().len(), 0);
    assert_eq!(session.pane(PaneId::Primary).status(), "未选择项目");

    // One remaining row is named explicitly, even when the toggled row is
    // not the one left selected.
    session.apply(Command::ClickRow {
        pane: PaneId::Primary,
        row: 0,
        modifiers: ClickModifiers {
            command: false,
            shift: false,
        },
    });
    session.apply(Command::ClickRow {
        pane: PaneId::Primary,
        row: 2,
        modifiers: ClickModifiers {
            command: true,
            shift: false,
        },
    });
    assert_eq!(session.pane(PaneId::Primary).selection().len(), 2);
    // Removing the second row leaves the first one selected and named.
    session.apply(Command::ClickRow {
        pane: PaneId::Primary,
        row: 2,
        modifiers: ClickModifiers {
            command: true,
            shift: false,
        },
    });
    let remaining = session
        .pane(PaneId::Primary)
        .selection()
        .rows()
        .iter()
        .next()
        .unwrap()
        .clone();
    assert_eq!(
        session.pane(PaneId::Primary).status(),
        format!("已选中：{remaining}")
    );
}

#[test]
fn selection_survives_sorting_but_not_filtering_out() {
    let (mut session, _) = loaded_session(synthetic_entries(30));
    session.apply(Command::ClickRow {
        pane: PaneId::Primary,
        row: 0,
        modifiers: ClickModifiers {
            command: false,
            shift: false,
        },
    });
    let before = names(&session, PaneId::Primary);
    let selected_name = before[0].clone();

    session.apply(Command::SortBy {
        pane: PaneId::Primary,
        column: SortColumn::Size,
    });
    let sorted = names(&session, PaneId::Primary);
    assert_ne!(before, sorted);
    assert!(
        session
            .pane(PaneId::Primary)
            .selection()
            .contains(&selected_name)
    );
    assert_eq!(
        session.pane(PaneId::Primary).focus_position(),
        sorted.iter().position(|name| name == &selected_name)
    );

    session.apply(Command::SetFilter {
        pane: PaneId::Primary,
        filter: "beta".to_owned(),
    });
    assert_eq!(session.pane(PaneId::Primary).selection().len(), 0);
    assert!(session.pane(PaneId::Primary).focus_position().is_none());
}

#[test]
fn folders_sort_first_for_name_size_and_modified() {
    let (mut session, _) = loaded_session(vec![
        entry("b.txt", false, Some(20)),
        entry("zeta", true, None),
        entry("a.txt", false, Some(10)),
        entry("alpha", true, None),
    ]);
    assert_eq!(
        names(&session, PaneId::Primary),
        vec!["alpha", "zeta", "a.txt", "b.txt"]
    );

    session.apply(Command::SortBy {
        pane: PaneId::Primary,
        column: SortColumn::Size,
    });
    assert_eq!(
        names(&session, PaneId::Primary),
        vec!["alpha", "zeta", "a.txt", "b.txt"]
    );

    session.apply(Command::SortBy {
        pane: PaneId::Primary,
        column: SortColumn::Modified,
    });
    assert_eq!(
        names(&session, PaneId::Primary),
        vec!["alpha", "zeta", "a.txt", "b.txt"]
    );
}

#[test]
fn keyboard_navigation_moves_and_extends_the_selection() {
    let (mut session, _) = loaded_session(synthetic_entries(30));
    session.apply(Command::SortBy {
        pane: PaneId::Primary,
        column: SortColumn::Name,
    });
    let visible = names(&session, PaneId::Primary);

    session.apply(Command::MoveFocus {
        pane: PaneId::Primary,
        movement: FocusMovement::Down,
        extend: false,
    });
    assert_eq!(session.pane(PaneId::Primary).focus_position(), Some(0));

    session.apply(Command::MoveFocus {
        pane: PaneId::Primary,
        movement: FocusMovement::Down,
        extend: true,
    });
    assert_eq!(session.pane(PaneId::Primary).selection().len(), 2);

    session.apply(Command::MoveFocus {
        pane: PaneId::Primary,
        movement: FocusMovement::End,
        extend: false,
    });
    assert_eq!(
        session.pane(PaneId::Primary).selection().focus(),
        Some(visible.last().unwrap().as_str())
    );
    session.apply(Command::MoveFocus {
        pane: PaneId::Primary,
        movement: FocusMovement::Home,
        extend: false,
    });
    assert_eq!(
        session.pane(PaneId::Primary).selection().focus(),
        Some(visible.first().unwrap().as_str())
    );
    session.apply(Command::MoveFocus {
        pane: PaneId::Primary,
        movement: FocusMovement::PageDown,
        extend: false,
    });
    assert_eq!(
        session.pane(PaneId::Primary).focus_position(),
        Some(PAGE_ROWS)
    );
}

#[test]
fn request_preview_emits_shell_effect_only_for_files() {
    let mut state = SessionState::new(Route::Browse);
    let parent = CloudPath::parse("drive:docs").unwrap();
    let file = entry("report.pdf", false, Some(10));
    let effects = state.apply(Command::RequestPreview {
        parent: parent.clone(),
        entry: file.clone(),
    });
    assert_eq!(
        effects,
        vec![Effect::OpenPreview {
            parent,
            entry: file
        }]
    );
    assert!(
        state
            .apply(Command::RequestPreview {
                parent: CloudPath::parse("drive:docs").unwrap(),
                entry: entry("folder", true, None),
            })
            .is_empty()
    );
}

#[test]
fn select_all_covers_every_visible_row() {
    let (mut session, _) = loaded_session(synthetic_entries(10_000));
    session.apply(Command::SelectAll {
        pane: PaneId::Primary,
    });
    assert_eq!(session.pane(PaneId::Primary).selection().len(), 10_000);
    session.apply(Command::SetFilter {
        pane: PaneId::Primary,
        filter: "alpha".to_owned(),
    });
    assert_eq!(session.pane(PaneId::Primary).rows_count(), 3_334);
    assert_eq!(session.pane(PaneId::Primary).selection().len(), 3_334);
    session.apply(Command::ClearSelection {
        pane: PaneId::Primary,
    });
    assert_eq!(session.pane(PaneId::Primary).selection().len(), 0);
}

#[test]
fn ten_thousand_rows_filter_sort_and_navigate_without_losing_counts() {
    let (mut session, _) = loaded_session(synthetic_entries(10_000));
    assert_eq!(session.pane(PaneId::Primary).total_count(), 10_000);
    assert_eq!(session.pane(PaneId::Primary).rows_count(), 10_000);

    session.apply(Command::SetFilter {
        pane: PaneId::Primary,
        filter: "GAMMA".to_owned(),
    });
    assert_eq!(session.pane(PaneId::Primary).rows_count(), 3_333);

    session.apply(Command::SortBy {
        pane: PaneId::Primary,
        column: SortColumn::Size,
    });
    let sizes: Vec<u64> = (0..session.pane(PaneId::Primary).rows_count())
        .map(|row| {
            session
                .pane(PaneId::Primary)
                .visible_row(row)
                .unwrap()
                .bytes
                .unwrap_or(0)
        })
        .collect();
    assert!(sizes.windows(2).all(|pair| pair[0] <= pair[1]));

    session.apply(Command::MoveFocus {
        pane: PaneId::Primary,
        movement: FocusMovement::Home,
        extend: false,
    });
    session.apply(Command::MoveFocus {
        pane: PaneId::Primary,
        movement: FocusMovement::End,
        extend: true,
    });
    assert_eq!(session.pane(PaneId::Primary).selection().len(), 3_333);
}

#[test]
fn layout_and_inspector_state_stay_explicit() {
    let mut session = SessionState::new(Route::Browse);
    assert_eq!(session.pane_layout(), PaneLayout::Single);
    assert!(!session.inspector_open());
    assert!(!session.dock_expanded());

    session.apply(Command::ToggleInspector);
    session.apply(Command::ToggleDock);
    session.apply(Command::SetPaneLayout(PaneLayout::TwoPane));
    session.apply(Command::SetActivePane(PaneId::Secondary));
    assert!(session.inspector_open());
    assert!(session.dock_expanded());
    // The dock is shell state, not route state: navigating while it is
    // expanded must neither collapse nor reset it.
    for route in [Route::Home, Route::Search, Route::Accounts, Route::Browse] {
        session.apply(Command::SetRoute(route));
        assert!(session.dock_expanded(), "dock collapsed on {route:?}");
    }
    session.apply(Command::ToggleDock);
    assert!(
        !session.dock_expanded(),
        "a second toggle must collapse the dock"
    );
    session.apply(Command::ToggleDock);
    assert!(
        session.dock_expanded(),
        "a third toggle must expand the dock again"
    );
    assert_eq!(session.active_pane(), PaneId::Secondary);

    session.apply(Command::SetPaneLayout(PaneLayout::Single));
    assert_eq!(session.active_pane(), PaneId::Primary);

    let (mut session, _) = loaded_session(synthetic_entries(3));
    let selected = session
        .pane(PaneId::Primary)
        .visible_row(1)
        .unwrap()
        .name
        .clone();
    session.apply(Command::ClickRow {
        pane: PaneId::Primary,
        row: 1,
        modifiers: ClickModifiers {
            command: false,
            shift: false,
        },
    });
    session.apply(Command::SetPaneLayout(PaneLayout::TwoPane));
    assert!(
        session
            .pane(PaneId::Primary)
            .selection()
            .contains(&selected)
    );
}

#[test]
fn copy_selection_is_independent_of_destination_layout() {
    let (mut session, _) = loaded_session(vec![
        entry("a.txt", false, Some(10)),
        entry("docs", true, None),
    ]);
    assert_eq!(session.copy_selection(), Err(CopyUnavailable::NoSelection));

    session.apply(Command::SetPaneLayout(PaneLayout::TwoPane));
    let destination_effects = session.apply(Command::Navigate {
        pane: PaneId::Secondary,
        path: CloudPath::parse("backup:Projects").unwrap(),
    });
    assert!(matches!(destination_effects[0], Effect::List { .. }));
    assert_eq!(session.copy_selection(), Err(CopyUnavailable::NoSelection));

    session.apply(Command::ClickRow {
        pane: PaneId::Primary,
        row: 0,
        modifiers: ClickModifiers {
            command: false,
            shift: false,
        },
    });
    session.apply(Command::ClickRow {
        pane: PaneId::Primary,
        row: 1,
        modifiers: ClickModifiers {
            command: false,
            shift: true,
        },
    });
    let selection = session.copy_selection().expect("copy selection");
    assert_eq!(selection.source.to_string(), "drive:Projects");
    assert_eq!(
        session.copy_destination().unwrap().to_string(),
        "backup:Projects"
    );
    assert_eq!(selection.items.len(), 2);
    assert_eq!(selection.items[0].name, "docs");
    assert!(selection.items[0].is_dir);
    assert_eq!(selection.items[1].name, "a.txt");
    assert!(!selection.items[1].is_dir);

    // Navigating the destination pane does not clear the source
    // selection, but it does move the active pane; refocus the source to
    // verify the selection survives a destination-layout change.
    session.apply(Command::Navigate {
        pane: PaneId::Secondary,
        path: CloudPath::parse("drive:Projects").unwrap(),
    });
    session.apply(Command::SetActivePane(PaneId::Primary));
    assert!(session.copy_selection().is_ok());
    session.apply(Command::SetPaneLayout(PaneLayout::Single));
    assert_eq!(session.copy_selection().unwrap(), selection);
}

#[test]
fn probe_ready_prunes_remotes_that_disappeared() {
    let mut session = SessionState::new(Route::Browse);
    session.apply(Command::Navigate {
        pane: PaneId::Primary,
        path: CloudPath::parse("drive:A").unwrap(),
    });
    let probe_effects = session.apply(Command::Probe);
    let Effect::Probe { request } = probe_effects[0] else {
        panic!("probe must request a probe");
    };
    session.apply_event(Event::ProbeFinished {
        request,
        connection: Connection::Ready,
        version: Some("v1.76.0".to_owned()),
        remotes: vec!["other".to_owned()],
    });
    assert!(session.pane(PaneId::Primary).location().is_none());
    assert_eq!(session.connection(), &Connection::Ready);
    assert_eq!(session.rclone_version(), Some("v1.76.0"));
}

#[test]
fn stale_probe_results_are_ignored() {
    let mut session = SessionState::new(Route::Browse);
    let first = session.apply(Command::Probe);
    let second = session.apply(Command::Probe);
    let (Effect::Probe { request: stale }, Effect::Probe { request: current }) =
        (first[0].clone(), second[0].clone())
    else {
        panic!("probe must request a probe");
    };
    session.apply_event(Event::ProbeFinished {
        request: stale,
        connection: Connection::NoRemotes,
        version: None,
        remotes: vec![],
    });
    assert_eq!(session.connection(), &Connection::Probing);
    session.apply_event(Event::ProbeFinished {
        request: current,
        connection: Connection::MissingRclone,
        version: None,
        remotes: vec![],
    });
    assert_eq!(session.connection(), &Connection::MissingRclone);
}

#[test]
fn interrupted_banner_respects_dismissal_and_new_runs() {
    let mut session = SessionState::new(Route::Browse);
    session.apply(Command::SetTransferSnapshot(TransferSnapshot {
        total: 2,
        interrupted: 1,
        resumable: 1,
        ..TransferSnapshot::default()
    }));
    assert!(session.interrupted_banner().is_some());
    session.apply(Command::DismissInterruptedBanner);
    assert!(session.interrupted_banner().is_none());

    // Still interrupted: dismissal persists for this snapshot.
    session.apply(Command::SetTransferSnapshot(TransferSnapshot {
        total: 2,
        interrupted: 1,
        resumable: 1,
        ..TransferSnapshot::default()
    }));
    assert!(session.interrupted_banner().is_none());

    // A clean journal re-arms the banner for a future interruption.
    session.apply(Command::SetTransferSnapshot(TransferSnapshot::default()));
    session.apply(Command::SetTransferSnapshot(TransferSnapshot {
        total: 1,
        interrupted: 1,
        ..TransferSnapshot::default()
    }));
    assert!(session.interrupted_banner().is_some());
}

#[test]
fn listing_not_found_reports_missing_rclone() {
    let mut session = SessionState::new(Route::Browse);
    let effects = session.apply(Command::Navigate {
        pane: PaneId::Primary,
        path: CloudPath::parse("drive:A").unwrap(),
    });
    let Effect::List { request, .. } = effects[0].clone() else {
        panic!("navigate must request a listing");
    };
    session.apply_event(Event::ListingFinished {
        request,
        result: Err(ListError::NotFound),
    });
    assert_eq!(session.connection(), &Connection::MissingRclone);
    assert!(session.pane(PaneId::Primary).error().is_some());
}

fn index_account(
    remote: &str,
    enabled: bool,
    status: AccountStatus,
    entry_count: u64,
) -> IndexAccount {
    IndexAccount {
        remote: remote.to_owned(),
        enabled,
        status,
        entry_count,
        stale: false,
        last_scan_finished_at: None,
        scan_error: None,
    }
}

fn index_snapshot(enabled: bool, accounts: Vec<IndexAccount>) -> IndexSnapshot {
    IndexSnapshot {
        available: true,
        enabled,
        entries: accounts.iter().map(|account| account.entry_count).sum(),
        accounts,
    }
}

fn enabled_session() -> SessionState {
    let mut session = SessionState::new(Route::Search);
    session.apply_event(Event::IndexSnapshot(index_snapshot(
        true,
        vec![index_account("drive", true, AccountStatus::Complete, 10)],
    )));
    session
}

fn search_hit(account: &str, path: &str) -> SearchHit {
    SearchHit {
        entry_id: 1,
        account_id: 1,
        account: account.to_owned(),
        path: path.to_owned(),
        name: path.rsplit('/').next().unwrap_or(path).to_owned(),
        is_dir: false,
        size_bytes: Some(10),
        modified_at: Some(100),
        indexed_at: 100,
        tier: RankTier::Prefix,
    }
}

fn search_results(hits: Vec<SearchHit>) -> SearchResults {
    crate::models::search_model::group_search_hits(olyvo_catalog::SearchResponse {
        hits,
        truncated: false,
        fallback_used: false,
        cancelled: false,
        partial: false,
        stale: false,
    })
}

#[test]
fn search_is_not_sent_before_the_index_is_enabled() {
    let mut session = SessionState::new(Route::Search);
    assert!(
        session
            .apply(Command::SetSearchQuery("report".to_owned()))
            .is_empty()
    );
    let request = session.pending_search().expect("a query is pending");
    assert!(session.apply(Command::BeginSearch { request }).is_empty());
    // Index off: the query is kept for the CTA, but nothing is searched.
    assert_eq!(session.search().query(), "report");
    assert_eq!(session.search().status(), SearchStatus::Idle);
    assert_eq!(session.search().request(), None);
}

#[test]
fn search_debounces_then_requests_exactly_once() {
    let mut session = enabled_session();
    session.apply(Command::SetSearchQuery("report".to_owned()));
    let request = session.pending_search().expect("a query is pending");
    assert_eq!(session.search().status(), SearchStatus::Debouncing);

    let effects = session.apply(Command::BeginSearch { request });
    assert_eq!(
        effects,
        vec![Effect::Search {
            request,
            query: "report".to_owned(),
        }]
    );
    assert_eq!(session.search().status(), SearchStatus::Loading);
    // A duplicate timer for the same generation must not send again.
    assert!(session.apply(Command::BeginSearch { request }).is_empty());
}

#[test]
fn a_new_query_cancels_the_in_flight_search() {
    let mut session = enabled_session();
    session.apply(Command::SetSearchQuery("report".to_owned()));
    let first = session.pending_search().unwrap();
    session.apply(Command::BeginSearch { request: first });

    let effects = session.apply(Command::SetSearchQuery("report 2".to_owned()));
    assert_eq!(effects, vec![Effect::CancelSearch { request: first }]);
    assert_eq!(session.search().status(), SearchStatus::Debouncing);
    let second = session.pending_search().unwrap();
    assert_ne!(first, second);

    // Late results for the cancelled generation are dropped.
    session.apply_event(Event::SearchFinished {
        request: first,
        result: Ok(search_results(vec![search_hit("drive", "a.txt")])),
    });
    assert_eq!(session.search().status(), SearchStatus::Debouncing);
    assert!(session.search().results().is_none());
}

#[test]
fn search_results_apply_only_to_the_current_request() {
    let mut session = enabled_session();
    session.apply(Command::SetSearchQuery("report".to_owned()));
    let request = session.pending_search().unwrap();
    session.apply(Command::BeginSearch { request });

    let stale = SearchRequestId(request.0 + 10);
    session.apply_event(Event::SearchFinished {
        request: stale,
        result: Ok(search_results(vec![search_hit("drive", "a.txt")])),
    });
    assert_eq!(session.search().status(), SearchStatus::Loading);

    session.apply_event(Event::SearchFinished {
        request,
        result: Ok(search_results(vec![search_hit("drive", "a.txt")])),
    });
    assert_eq!(session.search().status(), SearchStatus::Ready);
    let results = session.search().results().unwrap();
    assert_eq!(results.groups.len(), 1);
    assert_eq!(results.groups[0].account, "drive");
}

#[test]
fn a_failed_search_is_reported_without_results() {
    let mut session = enabled_session();
    session.apply(Command::SetSearchQuery("report".to_owned()));
    let request = session.pending_search().unwrap();
    session.apply(Command::BeginSearch { request });
    session.apply_event(Event::SearchFinished {
        request,
        result: Err(IndexFailure::Network),
    });
    assert_eq!(session.search().status(), SearchStatus::Error);
    assert_eq!(session.search().error(), Some(IndexFailure::Network));
    assert!(session.search().results().is_none());
}

#[test]
fn enabling_the_index_rearms_a_query_typed_while_off() {
    let mut session = SessionState::new(Route::Search);
    session.apply(Command::SetSearchQuery("report".to_owned()));
    let request = session.pending_search().unwrap();
    session.apply(Command::BeginSearch { request });
    assert_eq!(session.search().status(), SearchStatus::Idle);

    session.apply_event(Event::IndexSnapshot(index_snapshot(
        true,
        vec![index_account("drive", true, AccountStatus::Complete, 10)],
    )));
    assert_eq!(session.search().status(), SearchStatus::Debouncing);
    assert!(session.pending_search().is_some());
}

#[test]
fn reveal_waits_for_the_live_listing_before_selecting() {
    let mut session = SessionState::new(Route::Search);
    let effects = session.apply(Command::RevealHit {
        pane: PaneId::Primary,
        hit: search_hit("drive", "docs/report.pdf"),
    });
    let Effect::List { request, path, .. } = effects[0].clone() else {
        panic!("reveal must request a live listing");
    };
    assert_eq!(path.to_string(), "drive:docs");
    // The index is not a selection source: nothing is selected yet.
    assert_eq!(session.pane(PaneId::Primary).selection().len(), 0);

    session.apply_event(Event::ListingFinished {
        request,
        result: Ok(vec![entry("report.pdf", false, Some(1))]),
    });
    assert!(
        session
            .pane(PaneId::Primary)
            .selection()
            .contains("report.pdf")
    );
    assert!(session.pane(PaneId::Primary).status().contains("已定位"));
}

#[test]
fn reveal_reports_an_item_missing_from_the_live_listing() {
    let mut session = SessionState::new(Route::Search);
    let effects = session.apply(Command::RevealHit {
        pane: PaneId::Primary,
        hit: search_hit("drive", "docs/report.pdf"),
    });
    let Effect::List { request, .. } = effects[0].clone() else {
        panic!("reveal must request a live listing");
    };
    session.apply_event(Event::ListingFinished {
        request,
        result: Ok(vec![entry("other.txt", false, Some(1))]),
    });
    assert_eq!(session.pane(PaneId::Primary).selection().len(), 0);
    assert!(session.pane(PaneId::Primary).status().contains("已不存在"));
    assert!(session.pending_reveal.is_none());
}

#[test]
fn reveal_is_dropped_when_another_navigation_supersedes_it() {
    let mut session = SessionState::new(Route::Search);
    let effects = session.apply(Command::RevealHit {
        pane: PaneId::Primary,
        hit: search_hit("drive", "docs/report.pdf"),
    });
    let Effect::List {
        request: reveal_request,
        ..
    } = effects[0].clone()
    else {
        panic!("reveal must request a live listing");
    };
    // The user navigates elsewhere before the reveal listing returns.
    session.apply(Command::Navigate {
        pane: PaneId::Primary,
        path: CloudPath::parse("drive:other").unwrap(),
    });
    session.apply_event(Event::ListingFinished {
        request: reveal_request,
        result: Ok(vec![entry("report.pdf", false, Some(1))]),
    });
    assert_eq!(session.pane(PaneId::Primary).selection().len(), 0);
    assert!(session.pending_reveal.is_none());
}

#[test]
fn index_snapshot_and_scan_events_drive_the_phase() {
    let mut session = SessionState::new(Route::Home);
    assert_eq!(session.index_phase(), IndexPhase::Never);

    session.apply_event(Event::IndexSnapshot(index_snapshot(
        true,
        vec![index_account("drive", true, AccountStatus::Complete, 10)],
    )));
    assert_eq!(session.index_phase(), IndexPhase::Complete);

    session.apply_event(Event::ScanStarted {
        remote: "drive".to_owned(),
    });
    assert_eq!(session.index_phase(), IndexPhase::Running);
    session.apply_event(Event::ScanProgress { entries: 42 });
    assert_eq!(session.scanning().unwrap().entries, 42);

    session.apply_event(Event::ScanFinished {
        remote: "drive".to_owned(),
        outcome: ScanOutcome {
            status: ScanStatus::Partial,
            entries: 42,
            limit_hit: true,
            failure: None,
        },
    });
    assert!(session.scanning().is_none());
    assert_eq!(session.last_scan().unwrap().0, "drive");
    assert!(!session.last_scan().unwrap().1.is_complete());

    session.apply_event(Event::IndexSnapshot(index_snapshot(
        true,
        vec![index_account("drive", true, AccountStatus::Partial, 42)],
    )));
    assert_eq!(session.index_phase(), IndexPhase::Partial);
}

#[test]
fn a_browse_upsert_needs_both_opt_ins_and_no_running_scan() {
    // Nothing opted in: a listing must never be written back.
    let mut session = SessionState::new(Route::Browse);
    assert!(!session.accepts_browse_upsert("drive"));

    // Global switch off, this account enabled.
    session.apply_event(Event::IndexSnapshot(index_snapshot(
        false,
        vec![index_account("drive", true, AccountStatus::Complete, 10)],
    )));
    assert!(!session.accepts_browse_upsert("drive"));

    // Global on, this account enabled, another account disabled.
    session.apply_event(Event::IndexSnapshot(index_snapshot(
        true,
        vec![
            index_account("drive", true, AccountStatus::Complete, 10),
            index_account("archive", false, AccountStatus::Complete, 5),
        ],
    )));
    assert!(session.accepts_browse_upsert("drive"));
    assert!(!session.accepts_browse_upsert("archive"));
    assert!(
        !session.accepts_browse_upsert("unknown"),
        "an account the index never heard of has not opted in"
    );

    // A scan in flight for this account blocks the write, even before the
    // persisted status catches up.
    session.apply_event(Event::ScanStarted {
        remote: "drive".to_owned(),
    });
    assert!(!session.accepts_browse_upsert("drive"));

    // A scan for a different account does not block this one.
    session.apply_event(Event::ScanFinished {
        remote: "drive".to_owned(),
        outcome: ScanOutcome {
            status: ScanStatus::Complete,
            entries: 10,
            limit_hit: false,
            failure: None,
        },
    });
    session.apply_event(Event::ScanStarted {
        remote: "archive".to_owned(),
    });
    assert!(session.accepts_browse_upsert("drive"));

    // A persisted `running` status is honoured too, because a browse write
    // must not race a scan it cannot see.
    session.apply_event(Event::ScanFinished {
        remote: "archive".to_owned(),
        outcome: ScanOutcome {
            status: ScanStatus::Cancelled,
            entries: 0,
            limit_hit: false,
            failure: None,
        },
    });
    session.apply_event(Event::IndexSnapshot(index_snapshot(
        true,
        vec![index_account("drive", true, AccountStatus::Running, 10)],
    )));
    assert!(!session.accepts_browse_upsert("drive"));
}

#[test]
fn clear_resets_the_index_and_search_state() {
    let mut session = enabled_session();
    session.apply(Command::SetSearchQuery("report".to_owned()));
    let request = session.pending_search().unwrap();
    session.apply(Command::BeginSearch { request });
    session.apply_event(Event::SearchFinished {
        request,
        result: Ok(search_results(vec![search_hit("drive", "a.txt")])),
    });
    assert_eq!(session.search().status(), SearchStatus::Ready);

    session.apply_event(Event::IndexCleared);
    assert_eq!(session.index_phase(), IndexPhase::Never);
    assert_eq!(session.search().status(), SearchStatus::Idle);
    assert!(session.search().results().is_none());
    assert!(session.last_scan().is_none());
}

#[test]
fn index_failures_are_actionable_and_dismissible() {
    let mut session = SessionState::new(Route::Home);
    session.apply_event(Event::IndexFailure {
        action: IndexAction::Scan,
        failure: IndexFailure::Network,
    });
    let (action, failure) = session.index_failure().unwrap();
    assert_eq!(action, IndexAction::Scan);
    assert!(action.message(failure).contains("无法继续建立索引"));
    session.apply(Command::DismissIndexFailure);
    assert!(session.index_failure().is_none());
}

#[test]
fn a_snapshot_never_clears_a_recorded_index_failure() {
    let mut session = SessionState::new(Route::Home);
    session.apply_event(Event::IndexFailure {
        action: IndexAction::Clear,
        failure: IndexFailure::ClearFailed,
    });
    assert!(session.index_failure().is_some());
    // A snapshot in the same poll batch must not erase the "data may still
    // exist" message.
    session.apply_event(Event::IndexSnapshot(index_snapshot(
        true,
        vec![index_account("drive", true, AccountStatus::Complete, 10)],
    )));
    assert_eq!(
        session.index_failure(),
        Some((IndexAction::Clear, IndexFailure::ClearFailed))
    );
}

#[test]
fn retry_search_arms_the_same_query_after_a_failure() {
    let mut session = enabled_session();
    session.apply(Command::SetSearchQuery("report".to_owned()));
    let request = session.pending_search().unwrap();
    session.apply(Command::BeginSearch { request });
    session.apply_event(Event::SearchFinished {
        request,
        result: Err(IndexFailure::Network),
    });
    assert_eq!(session.search().status(), SearchStatus::Error);

    assert!(session.apply(Command::RetrySearch).is_empty());
    assert_eq!(session.search().status(), SearchStatus::Debouncing);
    assert!(session.search().error().is_none());
    let retry = session.pending_search().unwrap();
    assert_ne!(retry, request);
    let effects = session.apply(Command::BeginSearch { request: retry });
    assert_eq!(
        effects,
        vec![Effect::Search {
            request: retry,
            query: "report".to_owned(),
        }]
    );
}

#[test]
fn managed_remote_seeds_are_unverified_until_probe_succeeds() {
    let mut session = SessionState::new(Route::Accounts);
    let effects = session.seed_account_shell("olyvo_dropbox_acct-1");
    assert_eq!(
        effects,
        vec![Effect::Accounts(AccountsEffect::ProbeLive {
            remote: "olyvo_dropbox_acct-1".to_owned()
        })]
    );
    let account = &session.accounts().accounts[0];
    assert!(!account.is_connected());
    assert_eq!(account.remote, "olyvo_dropbox_acct-1");
    assert_eq!(account.probe_label(), "未验证：尚无 live probe");

    session.apply(Command::Accounts(AccountsCommand::ProbeSucceeded {
        remote: "olyvo_dropbox_acct-1".to_owned(),
        at_unix: 123,
    }));
    assert!(session.accounts().accounts[0].is_connected());
    assert_eq!(
        session.accounts().accounts[0].probe_label(),
        "已通过 live probe"
    );

    // Seeding an existing shell again must not relaunch a probe or
    // overwrite a successful live result with an unverified state.
    assert!(
        session
            .seed_account_shell("olyvo_dropbox_acct-1")
            .is_empty()
    );
    assert!(session.accounts().accounts[0].is_connected());
}

fn recent_response(paths: &[(&str, &str, Option<i64>, i64)]) -> RecentFilesResponse {
    RecentFilesResponse {
        files: paths
            .iter()
            .map(
                |(account, path, modified_at, indexed_at)| olyvo_catalog::RecentFile {
                    account: (*account).to_owned(),
                    path: (*path).to_owned(),
                    is_dir: false,
                    size_bytes: Some(10),
                    modified_at: *modified_at,
                    indexed_at: *indexed_at,
                },
            )
            .collect(),
        truncated: false,
        partial: false,
        stale: false,
    }
}

#[test]
fn recent_is_not_requested_before_the_index_is_enabled() {
    let mut session = SessionState::new(Route::Home);
    assert!(session.apply(Command::LoadRecent).is_empty());
    assert_eq!(
        session.recent().status(),
        crate::session::RecentStatus::Idle
    );
    assert!(session.recent().results().is_none());
}

#[test]
fn an_enabled_index_reloads_recent_and_drops_stale_responses() {
    let mut session = SessionState::new(Route::Home);
    session.apply_event(Event::IndexSnapshot(index_snapshot(
        true,
        vec![index_account("drive", true, AccountStatus::Complete, 2)],
    )));
    let results = session.recent().results().cloned();
    assert!(results.is_none());
    let effects = session.apply(Command::LoadRecent);
    let Effect::Recent { request } = effects[0].clone() else {
        panic!("recent must issue a bounded read");
    };
    assert_eq!(
        session.recent().status(),
        crate::session::RecentStatus::Loading
    );

    let stale = RecentRequestId(request.0 + 1);
    session.apply_event(Event::RecentFinished {
        request: stale,
        result: Ok(recent_response(&[("drive", "stale.txt", Some(1), 1)])),
    });
    assert_eq!(
        session.recent().status(),
        crate::session::RecentStatus::Loading
    );
    assert!(session.recent().results().is_none());

    let mut response = recent_response(&[
        (
            "drive",
            "docs/2024/report.txt",
            Some(1_700_000_000),
            1_700_000_001,
        ),
        ("backup", "notes.txt", None, 1_699_913_600),
    ]);
    response.partial = true;
    response.stale = true;
    response.truncated = true;
    session.apply_event(Event::RecentFinished {
        request,
        result: Ok(response),
    });
    assert_eq!(
        session.recent().status(),
        crate::session::RecentStatus::Ready
    );
    let results = session.recent().results().expect("recent results");
    assert_eq!(results.days.len(), 2);
    assert_eq!(results.days[0].rows[0].account, "drive");
    assert_eq!(results.days[0].rows[0].name, "report.txt");
    assert_eq!(results.days[1].rows[0].account, "backup");
    assert_eq!(results.days[1].rows[0].effective_at(), 1_699_913_600);
    assert!(results.days[1].rows[0].used_indexed_fallback());
    assert!(results.partial && results.stale && results.truncated);
}

#[test]
fn disabling_or_clearing_the_index_drops_the_recent_snapshot() {
    let mut session = enabled_session();
    session.apply_event(Event::IndexSnapshot(index_snapshot(
        true,
        vec![index_account("drive", true, AccountStatus::Complete, 1)],
    )));
    let effects = session.apply(Command::LoadRecent);
    let Effect::Recent { request } = effects[0].clone() else {
        panic!("recent read expected");
    };
    session.apply_event(Event::RecentFinished {
        request,
        result: Ok(recent_response(&[("drive", "docs/a.txt", Some(1), 1)])),
    });
    assert!(session.recent().results().is_some());

    session.apply_event(Event::IndexSnapshot(index_snapshot(
        false,
        vec![index_account("drive", false, AccountStatus::Complete, 1)],
    )));
    assert!(session.recent().results().is_none());
    assert_eq!(
        session.recent().status(),
        crate::session::RecentStatus::Idle
    );

    session.apply_event(Event::IndexSnapshot(index_snapshot(
        true,
        vec![index_account("drive", true, AccountStatus::Complete, 1)],
    )));
    let effects = session.apply(Command::LoadRecent);
    let Effect::Recent { request } = effects[0].clone() else {
        panic!("recent read expected");
    };
    session.apply_event(Event::RecentFinished {
        request,
        result: Ok(recent_response(&[("drive", "docs/a.txt", Some(1), 1)])),
    });
    session.apply_event(Event::IndexCleared);
    assert!(session.recent().results().is_none());
    assert_eq!(
        session.recent().status(),
        crate::session::RecentStatus::Idle
    );
}

#[test]
fn recent_state_debug_omits_filenames_and_paths() {
    let results: RecentResults = group_recent_files(
        recent_response(&[("drive", "PRIVATE/PATH-SENTINEL/文件.txt", Some(1), 1)]),
        RECENT_UI_LIMIT,
    );
    let state = crate::session::RecentState {
        status: crate::session::RecentStatus::Ready,
        request: Some(RecentRequestId(1)),
        results: Some(results),
        error: None,
    };
    let debug = format!("{state:?}");
    assert!(!debug.contains("PRIVATE/PATH-SENTINEL"));
    assert!(!debug.contains("文件"));
    assert!(debug.contains("results"));
}

#[test]
fn recent_reveal_waits_for_the_live_listing_before_selecting() {
    let results: RecentResults = group_recent_files(
        recent_response(&[("drive", "docs/report.txt", Some(1), 1)]),
        RECENT_UI_LIMIT,
    );
    let row = results.first_row().expect("recent row").clone();
    let mut session = SessionState::new(Route::Recent);
    let effects = session.apply(Command::RevealHit {
        pane: PaneId::Primary,
        hit: row.as_action_hit(),
    });
    let Effect::List { request, path, .. } = effects[0].clone() else {
        panic!("recent reveal must request a live listing");
    };
    assert_eq!(path.to_string(), "drive:docs");
    assert_eq!(session.pane(PaneId::Primary).selection().len(), 0);

    session.apply_event(Event::ListingFinished {
        request,
        result: Ok(vec![entry("report.txt", false, Some(1))]),
    });
    assert!(
        session
            .pane(PaneId::Primary)
            .selection()
            .contains("report.txt")
    );
    assert!(session.pane(PaneId::Primary).status().contains("已定位"));
}

#[test]
fn search_state_debug_omits_the_query_text() {
    let mut session = enabled_session();
    session.apply(Command::SetSearchQuery("PRIVATE-QUERY-SENTINEL".to_owned()));
    let debug = format!("{:?}", session.search());
    assert!(!debug.contains("PRIVATE-QUERY-SENTINEL"));
    assert!(debug.contains("query_len"));
}
#[test]
fn app_owned_navigation_uses_app_owned_config_scope() {
    let mut session = SessionState::new(Route::Browse);
    let effects = session.apply(Command::OpenAppOwned {
        pane: PaneId::Primary,
        path: CloudPath::parse("my_drive:docs").unwrap(),
    });
    let Effect::List { path, scope, .. } = effects[0].clone() else {
        panic!("expected a list effect");
    };
    assert_eq!(path.remote(), "app/my_drive");
    assert_eq!(scope, ConfigScope::AppOwned);

    // Refresh and back/forward keep the same scope for that remote.
    let refresh = session.apply(Command::Refresh {
        pane: PaneId::Primary,
    });
    assert!(matches!(
        &refresh[0],
        Effect::List {
            scope: ConfigScope::AppOwned,
            ..
        }
    ));

    // A normal remote still uses the default config.
    let normal = session.apply(Command::Navigate {
        pane: PaneId::Secondary,
        path: CloudPath::parse("drive:root").unwrap(),
    });
    assert!(matches!(
        &normal[0],
        Effect::List {
            scope: ConfigScope::Default,
            ..
        }
    ));
}

#[test]
fn app_owned_live_verification_drives_connection_without_default_probe() {
    let mut session = SessionState::new(Route::Browse);
    session.apply(Command::AppOwnedRemotesLoaded(vec!["my_drive".to_owned()]));
    assert!(
        session.config_scope(&CloudPath::parse("app/my_drive:").unwrap()) == ConfigScope::AppOwned
    );
    // Merely configured is not connected.
    assert_ne!(session.connection(), &Connection::Ready);

    session.apply(Command::AppOwnedVerified("my_drive".to_owned()));
    assert_eq!(session.connection(), &Connection::Ready);
    assert!(
        session
            .visible_remotes()
            .contains(&"app/my_drive".to_owned())
    );

    // A default probe that sees no remotes must not clear a verified
    // app-owned remote, because it never reads the app-owned config.
    let effects = session.apply(Command::Probe);
    let Effect::Probe { request } = effects[0].clone() else {
        panic!("expected probe");
    };
    session.apply_event(Event::ProbeFinished {
        request,
        connection: Connection::NoRemotes,
        version: Some("v1.76.0".to_owned()),
        remotes: vec![],
    });
    assert_eq!(session.connection(), &Connection::Ready);
    assert!(
        session
            .visible_remotes()
            .contains(&"app/my_drive".to_owned())
    );

    // Removal drops the verified remote.
    session.apply(Command::AppOwnedRemoved("my_drive".to_owned()));
    assert!(
        !session
            .visible_remotes()
            .contains(&"app/my_drive".to_owned())
    );
}
#[test]
fn reprobe_failure_drops_connected_evidence_but_keeps_app_owned_scope() {
    let mut session = SessionState::new(Route::Browse);
    session.apply(Command::AppOwnedRemotesLoaded(vec!["my_drive".to_owned()]));
    session.apply(Command::AppOwnedVerified("my_drive".to_owned()));
    assert_eq!(session.connection(), &Connection::Ready);
    assert!(
        session
            .visible_remotes()
            .contains(&"app/my_drive".to_owned())
    );

    // A write whose live probe failed rolls the config back; the shell must
    // no longer show the remote as connected, but its listing must stay
    // app-owned-config scoped so a retry still works.
    let effects = session.apply(Command::AppOwnedProbeFailed("my_drive".to_owned()));
    assert!(effects.is_empty());
    assert!(
        !session
            .visible_remotes()
            .contains(&"app/my_drive".to_owned())
    );
    assert_ne!(session.connection(), &Connection::Ready);
    assert_eq!(
        session.config_scope(&CloudPath::parse("app/my_drive:").unwrap()),
        ConfigScope::AppOwned
    );

    // A fresh successful probe can restore connected state.
    session.apply(Command::AppOwnedVerified("my_drive".to_owned()));
    assert_eq!(session.connection(), &Connection::Ready);
    assert!(
        session
            .visible_remotes()
            .contains(&"app/my_drive".to_owned())
    );
}

#[test]
fn unprobed_app_owned_and_imported_remotes_appear_in_sidebar_with_unprobed_status() {
    let mut session = SessionState::new(Route::Browse);
    session.apply(Command::AppOwnedRemotesLoaded(vec!["nas".to_owned()]));
    session.apply(Command::AppOwnedMetaLoaded(BTreeMap::from([(
        "nas".to_owned(),
        RemoteMeta {
            backend: "webdav".to_owned(),
            label: Some("家用 NAS".to_owned()),
        },
    )])));
    let effects = session.apply(Command::Probe);
    let Effect::Probe { request } = effects[0].clone() else {
        panic!("expected probe");
    };
    session.apply_event(Event::ProbeFinished {
        request,
        connection: Connection::Ready,
        version: Some("v1.76.0".to_owned()),
        remotes: vec!["work".to_owned()],
    });

    let sidebar = session.sidebar_remotes();
    assert_eq!(sidebar.len(), 2);
    assert_eq!(session.configured_remote_count(), 2);
    assert!(!session.should_show_welcome());

    assert_eq!(
        sidebar[0],
        SidebarRemote {
            raw_name: "app/nas".to_owned(),
            display_name: "家用 NAS".to_owned(),
            backend: Some("webdav".to_owned()),
            source: RemoteSource::AppOwned,
            probe_status: ProbeStatus::Unprobed,
            is_app_owned: true,
        }
    );
    assert_eq!(
        sidebar[1],
        SidebarRemote {
            raw_name: "work".to_owned(),
            display_name: "work".to_owned(),
            backend: None,
            source: RemoteSource::Imported,
            probe_status: ProbeStatus::Unprobed,
            is_app_owned: false,
        }
    );
    assert_eq!(
        session.initial_remote_to_open(Some("work")),
        Some("work".to_owned())
    );
    assert_eq!(
        session.initial_remote_to_open(None),
        Some("app/nas".to_owned())
    );
}

#[test]
fn listing_success_promotes_remote_to_connected_and_failure_to_failed() {
    let mut session = SessionState::new(Route::Browse);
    session.apply(Command::AppOwnedRemotesLoaded(vec!["nas".to_owned()]));
    let probe_effects = session.apply(Command::Probe);
    let Effect::Probe {
        request: probe_request,
    } = probe_effects[0].clone()
    else {
        panic!("expected probe");
    };
    session.apply_event(Event::ProbeFinished {
        request: probe_request,
        connection: Connection::Ready,
        version: Some("v1.76.0".to_owned()),
        remotes: vec!["work".to_owned()],
    });

    // 1. Live listing on app/nas succeeds -> Connected
    let effects = session.apply(Command::SelectAccount("app/nas".to_owned()));
    let Effect::List { request, path, .. } = effects[0].clone() else {
        panic!("expected list effect");
    };
    assert_eq!(path.to_string(), "app/nas:");
    session.apply_event(Event::ListingFinished {
        request,
        result: Ok(vec![entry("file.txt", false, Some(10))]),
    });
    let nas = session
        .sidebar_remotes()
        .into_iter()
        .find(|r| r.raw_name == "app/nas")
        .unwrap();
    assert_eq!(nas.probe_status, ProbeStatus::Connected);

    // 2. Refresh on app/nas fails -> Failed
    let refresh = session.apply(Command::Refresh {
        pane: PaneId::Primary,
    });
    let Effect::List { request, .. } = refresh[0].clone() else {
        panic!("expected list effect");
    };
    session.apply_event(Event::ListingFinished {
        request,
        result: Err(ListError::CommandFailed(Some(1))),
    });
    let nas = session
        .sidebar_remotes()
        .into_iter()
        .find(|r| r.raw_name == "app/nas")
        .unwrap();
    assert_eq!(nas.probe_status, ProbeStatus::Failed);

    // 3. Live listing on imported remote "work" succeeds -> Connected, then fails -> Failed
    let effects = session.apply(Command::SelectAccount("work".to_owned()));
    let Effect::List { request, path, .. } = effects[0].clone() else {
        panic!("expected list effect");
    };
    assert_eq!(path.to_string(), "work:");
    session.apply_event(Event::ListingFinished {
        request,
        result: Ok(vec![]),
    });
    let work = session
        .sidebar_remotes()
        .into_iter()
        .find(|r| r.raw_name == "work")
        .unwrap();
    assert_eq!(work.probe_status, ProbeStatus::Connected);

    let refresh = session.apply(Command::Refresh {
        pane: PaneId::Primary,
    });
    let Effect::List { request, .. } = refresh[0].clone() else {
        panic!("expected list effect");
    };
    session.apply_event(Event::ListingFinished {
        request,
        result: Err(ListError::CommandFailed(Some(1))),
    });
    let work = session
        .sidebar_remotes()
        .into_iter()
        .find(|r| r.raw_name == "work")
        .unwrap();
    assert_eq!(work.probe_status, ProbeStatus::Failed);
}

#[test]
fn welcome_shows_only_when_zero_configured_remotes_or_broken_rclone() {
    let mut session = SessionState::new(Route::Browse);
    let effects = session.apply(Command::Probe);
    let Effect::Probe { request } = effects[0].clone() else {
        panic!("expected probe");
    };
    session.apply_event(Event::ProbeFinished {
        request,
        connection: Connection::NoRemotes,
        version: Some("v1.76.0".to_owned()),
        remotes: vec![],
    });
    assert_eq!(session.configured_remote_count(), 0);
    assert!(session.should_show_welcome());

    // Adding a single unprobed app-owned remote immediately exits welcome gate
    session.apply(Command::AppOwnedRemotesLoaded(vec!["nas".to_owned()]));
    assert_eq!(session.configured_remote_count(), 1);
    assert!(!session.should_show_welcome());

    // Broken or missing rclone still forces welcome/setup guidance
    let effects = session.apply(Command::Probe);
    let Effect::Probe { request } = effects[0].clone() else {
        panic!("expected probe");
    };
    session.apply_event(Event::ProbeFinished {
        request,
        connection: Connection::MissingRclone,
        version: None,
        remotes: vec![],
    });
    assert!(session.should_show_welcome());
}

#[test]
fn show_hidden_filters_dotfiles_and_updates_counts_without_filter_noise() {
    let (mut session, _) = loaded_session(vec![
        entry(".DS_Store", false, Some(4096)),
        entry(".hidden_dir", true, None),
        entry("Notes.txt", false, Some(100)),
    ]);
    assert_eq!(session.pane(PaneId::Primary).rows_count(), 3);
    assert_eq!(session.pane(PaneId::Primary).total_count(), 3);
    assert_eq!(session.pane(PaneId::Primary).status(), "3 个项目");

    session.apply(Command::SetShowHidden(false));
    assert_eq!(session.pane(PaneId::Primary).rows_count(), 1);
    assert_eq!(session.pane(PaneId::Primary).total_count(), 1);
    assert_eq!(session.pane(PaneId::Primary).status(), "1 个项目");
    assert_eq!(names(&session, PaneId::Primary), vec!["Notes.txt"]);

    session.apply(Command::SetFilter {
        pane: PaneId::Primary,
        filter: "missing".to_owned(),
    });
    assert_eq!(session.pane(PaneId::Primary).status(), "0 / 1 个项目");

    session.apply(Command::SetShowHidden(true));
    assert_eq!(session.pane(PaneId::Primary).total_count(), 3);
}

#[test]
fn quota_generation_guard_drops_stale_probe_events() {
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

    let fx1 = session.apply(Command::RefreshQuotas {
        only_unprobed: false,
    });
    let Effect::ProbeQuotas { generation: g1, .. } = fx1[0].clone() else {
        panic!("expected ProbeQuotas");
    };
    assert_eq!(*session.remote_quota("drive"), RemoteQuotaState::Probing);

    let fx2 = session.apply(Command::RefreshQuotas {
        only_unprobed: false,
    });
    let Effect::ProbeQuotas { generation: g2, .. } = fx2[0].clone() else {
        panic!("expected ProbeQuotas");
    };
    assert_ne!(g1, g2);

    session.apply_event(Event::QuotaFinished {
        generation: g1,
        raw_name: "drive".to_owned(),
        state: RemoteQuotaState::Unsupported,
    });
    assert_eq!(*session.remote_quota("drive"), RemoteQuotaState::Probing);

    let quota = olyvo_rclone::StorageQuota {
        total_bytes: Some(1000),
        used_bytes: Some(250),
        free_bytes: Some(750),
        trashed_bytes: None,
        other_bytes: None,
    };
    session.apply_event(Event::QuotaFinished {
        generation: g2,
        raw_name: "drive".to_owned(),
        state: RemoteQuotaState::Available(quota),
    });
    assert_eq!(
        *session.remote_quota("drive"),
        RemoteQuotaState::Available(quota)
    );
}

#[test]
fn legacy_routes_map_cleanly_to_arc_workspace_and_sheets() {
    let mut session = SessionState::new(Route::Home);
    assert_eq!(session.workspace_view(), WorkspaceView::Home);
    assert_eq!(session.active_sheet(), ActiveSheet::None);

    session.apply(Command::SetRoute(Route::Search));
    assert_eq!(session.workspace_view(), WorkspaceView::Browse);
    assert_eq!(session.active_sheet(), ActiveSheet::CommandSearch);

    session.apply(Command::SetRoute(Route::AddCloud));
    assert_eq!(session.workspace_view(), WorkspaceView::AddCloud);
    assert_eq!(session.active_sheet(), ActiveSheet::None);

    session.apply(Command::SetRoute(Route::Settings));
    assert_eq!(session.workspace_view(), WorkspaceView::Settings);
    assert_eq!(session.active_sheet(), ActiveSheet::None);

    session.apply(Command::SetWorkspaceView(WorkspaceView::Recent));
    assert_eq!(session.workspace_view(), WorkspaceView::Recent);
    assert_eq!(session.route(), Route::Recent);
    assert_eq!(session.active_sheet(), ActiveSheet::None);

    session.apply(Command::SetWorkspaceView(WorkspaceView::Transfers));
    assert_eq!(session.workspace_view(), WorkspaceView::Transfers);
    assert_eq!(session.route(), Route::Transfers);

    session.apply(Command::OpenSheet(ActiveSheet::Help));
    assert_eq!(session.active_sheet(), ActiveSheet::Help);
    session.apply(Command::CloseSheet);
    assert_eq!(session.active_sheet(), ActiveSheet::None);

    assert!(!session.sidebar_collapsed());
    session.apply(Command::ToggleSidebar);
    assert!(session.sidebar_collapsed());

    assert!(!session.folder_filter_open());
    session.apply(Command::SetFolderFilterOpen(true));
    assert!(session.folder_filter_open());

    assert_eq!(session.pane_split_ratio(), 0.5);
    session.apply(Command::SetSplitRatio(0.1));
    assert_eq!(session.pane_split_ratio(), 0.25);
    session.apply(Command::SetSplitRatio(0.9));
    assert_eq!(session.pane_split_ratio(), 0.75);
    session.apply(Command::SetSplitRatio(0.6));
    assert_eq!(session.pane_split_ratio(), 0.6);

    assert_eq!(
        session.sidebar_width(),
        f32::from(crate::theme::SIDEBAR_WIDTH)
    );
    session.apply(Command::SetSidebarWidth(100.0));
    assert_eq!(session.sidebar_width(), crate::theme::SIDEBAR_MIN_WIDTH);
    session.apply(Command::SetSidebarWidth(999.0));
    assert_eq!(session.sidebar_width(), crate::theme::SIDEBAR_MAX_WIDTH);
    session.apply(Command::SetSidebarWidth(280.0));
    assert_eq!(session.sidebar_width(), 280.0);
}

#[test]
fn tab_titles_derive_from_route_and_browse_location() {
    assert_eq!(tab_title(&SessionState::new(Route::Home)), "首页");
    assert_eq!(tab_title(&SessionState::new(Route::Transfers)), "传输");

    let mut session = SessionState::new(Route::Browse);
    assert_eq!(tab_title(&session), "浏览");
    session.apply(Command::Navigate {
        pane: PaneId::Primary,
        path: CloudPath::parse("drive:Docs/Reports").unwrap(),
    });
    assert_eq!(tab_title(&session), "Reports");

    session.apply(Command::Navigate {
        pane: PaneId::Primary,
        path: CloudPath::parse("drive:").unwrap(),
    });
    assert_eq!(tab_title(&session), "drive");
}

#[test]
fn configured_remote_names_includes_unprobed_app_owned_and_imported_remotes() {
    let mut session = SessionState::new(Route::Browse);
    let probe_effects = session.apply(Command::Probe);
    let Effect::Probe { request } = probe_effects[0] else {
        panic!("probe must request a probe");
    };
    session.apply_event(Event::ProbeFinished {
        request,
        connection: Connection::Ready,
        version: Some("rclone v1.76.0".into()),
        remotes: vec!["dropbox_work".into()],
    });
    session.apply(Command::AppOwnedRemotesLoaded(vec![
        "nas_a".into(),
        "nas_b".into(),
    ]));
    session.apply(Command::AppOwnedVerified("nas_a".into()));

    // `visible_remotes()` excludes unprobed `app/nas_b`.
    assert_eq!(
        session.visible_remotes(),
        vec!["app/nas_a".to_owned(), "dropbox_work".to_owned()]
    );

    // `configured_remote_names()` includes both verified and unprobed
    // `app/*` plus imported remotes so CopySheet & CatalogService see all.
    assert_eq!(
        session.configured_remote_names(),
        vec![
            "app/nas_a".to_owned(),
            "app/nas_b".to_owned(),
            "dropbox_work".to_owned(),
        ]
    );
}

#[test]
fn prefill_applies_only_while_loading_and_memory_cache_beats_catalog_index() {
    let mut session = SessionState::new(Route::Browse);
    let root = CloudPath::root("drive").expect("root path");
    let effects = session.apply(Command::Navigate {
        pane: PaneId::Primary,
        path: root,
    });
    let Effect::List {
        request,
        allow_cache,
        ..
    } = effects[0].clone()
    else {
        panic!("navigate must emit List");
    };
    assert!(allow_cache);
    assert!(session.pane(PaneId::Primary).is_loading());

    let mem_entries = vec![CloudEntry {
        name: "from_memory.txt".into(),
        is_dir: false,
        bytes: Some(10),
        mime_type: None,
        modified_at: None,
    }];
    session.apply_event(Event::DirectoryPrefilled {
        request,
        entries: mem_entries,
        source: PrefillSource::MemoryCache,
    });
    assert_eq!(
        session.pane(PaneId::Primary).visible_names(),
        vec!["from_memory.txt".to_owned()]
    );
    // Still loading until the live listing reconciles it.
    assert!(session.pane(PaneId::Primary).is_loading());

    // Slower catalog prefill must not overwrite memory cache for the same request.
    session.apply_event(Event::DirectoryPrefilled {
        request,
        entries: vec![CloudEntry {
            name: "from_catalog.txt".into(),
            is_dir: false,
            bytes: Some(5),
            mime_type: None,
            modified_at: None,
        }],
        source: PrefillSource::CatalogIndex,
    });
    assert_eq!(
        session.pane(PaneId::Primary).visible_names(),
        vec!["from_memory.txt".to_owned()]
    );

    // Live listing finishes and wins cleanly.
    session.apply_event(Event::ListingFinished {
        request,
        result: Ok(vec![CloudEntry {
            name: "live.txt".into(),
            is_dir: false,
            bytes: Some(20),
            mime_type: None,
            modified_at: None,
        }]),
    });
    assert!(!session.pane(PaneId::Primary).is_loading());
    assert_eq!(
        session.pane(PaneId::Primary).visible_names(),
        vec!["live.txt".to_owned()]
    );

    // Stale prefill arriving after live completion must be ignored.
    session.apply_event(Event::DirectoryPrefilled {
        request,
        entries: vec![CloudEntry {
            name: "stale.txt".into(),
            is_dir: false,
            bytes: Some(1),
            mime_type: None,
            modified_at: None,
        }],
        source: PrefillSource::CatalogIndex,
    });
    assert_eq!(
        session.pane(PaneId::Primary).visible_names(),
        vec!["live.txt".to_owned()]
    );
}

#[test]
fn a_grid_steps_a_whole_row_while_a_list_steps_one_tile() {
    let (mut session, _) = loaded_session(synthetic_entries(12));
    session.apply(Command::SortBy {
        pane: PaneId::Primary,
        column: SortColumn::Name,
    });

    // List: one row per step, exactly as before.
    session.apply(Command::MoveFocus {
        pane: PaneId::Primary,
        movement: FocusMovement::Home,
        extend: false,
    });
    session.apply(Command::MoveFocus {
        pane: PaneId::Primary,
        movement: FocusMovement::Down,
        extend: false,
    });
    assert_eq!(session.pane(PaneId::Primary).focus_position(), Some(1));

    // Grid with four tiles per row: Down lands on the tile below, not the next
    // one to the right.
    session.apply(Command::SetGridColumns {
        pane: PaneId::Primary,
        columns: 4,
    });
    session.apply(Command::MoveFocus {
        pane: PaneId::Primary,
        movement: FocusMovement::Home,
        extend: false,
    });
    session.apply(Command::MoveFocus {
        pane: PaneId::Primary,
        movement: FocusMovement::Down,
        extend: false,
    });
    assert_eq!(session.pane(PaneId::Primary).focus_position(), Some(4));

    // Right/Left stay one tile even in a grid, and clamp at the edges.
    session.apply(Command::MoveFocus {
        pane: PaneId::Primary,
        movement: FocusMovement::Right,
        extend: false,
    });
    assert_eq!(session.pane(PaneId::Primary).focus_position(), Some(5));
    session.apply(Command::MoveFocus {
        pane: PaneId::Primary,
        movement: FocusMovement::Left,
        extend: false,
    });
    assert_eq!(session.pane(PaneId::Primary).focus_position(), Some(4));

    // Shift+Right extends the selection instead of moving the anchor away.
    session.apply(Command::MoveFocus {
        pane: PaneId::Primary,
        movement: FocusMovement::Right,
        extend: true,
    });
    assert_eq!(session.pane(PaneId::Primary).selection().len(), 2);

    // Up steps a whole row from wherever the focus is (5 - 4 = 1).
    session.apply(Command::MoveFocus {
        pane: PaneId::Primary,
        movement: FocusMovement::Up,
        extend: false,
    });
    assert_eq!(session.pane(PaneId::Primary).focus_position(), Some(1));

    // Switching back to a list resets the step, otherwise one arrow press would
    // jump four rows for the rest of the session.
    session.apply(Command::SetGridColumns {
        pane: PaneId::Primary,
        columns: 1,
    });
    session.apply(Command::MoveFocus {
        pane: PaneId::Primary,
        movement: FocusMovement::Down,
        extend: false,
    });
    assert_eq!(session.pane(PaneId::Primary).focus_position(), Some(2));
}

#[test]
fn closed_tab_history_is_capped_at_eight_and_pops_lifo() {
    let mut session = SessionState::new(Route::Home);
    for index in 0..12 {
        let path = CloudPath::parse(&format!("drive:tab{index}")).expect("path");
        session.push_closed_tabs(&[crate::infra::settings::TabSnapshot::from_browse(&path)]);
    }

    assert_eq!(session.closed_tabs().len(), MAX_CLOSED_TABS);
    let mut restored = Vec::new();
    while let Some(snapshot) = session.pop_closed_tab() {
        restored.push(snapshot);
    }
    assert_eq!(restored.len(), MAX_CLOSED_TABS);
    for (offset, snapshot) in restored.iter().enumerate() {
        assert_eq!(snapshot.route, Route::Browse);
        assert_eq!(
            snapshot.browse_path.as_deref(),
            Some(format!("drive:tab{}", 11 - offset).as_str())
        );
    }
    assert!(session.closed_tabs().is_empty());
}

#[test]
fn reopen_closed_tab_restores_lifo_route_and_browse_directory() {
    let mut store =
        store_with_routes(&[Route::Home, Route::Browse, Route::Transfers, Route::Recent]);
    let browse_id = store.tabs()[1].id();
    let _ = store.apply_store_command(Command::SelectTab { id: browse_id });
    let _ = store.apply_store_command(Command::Navigate {
        pane: PaneId::Primary,
        path: CloudPath::parse("drive:Docs/Reports").expect("path"),
    });
    let recent_id = store.tabs()[3].id();

    let _ = store.apply_store_command(Command::CloseTab { id: browse_id });
    let _ = store.apply_store_command(Command::CloseTab { id: recent_id });
    assert_eq!(store.state().route(), Route::Transfers);
    assert_eq!(store.state().closed_tabs().len(), 2);
    assert_eq!(
        store.state().closed_tabs().front().unwrap().route,
        Route::Recent
    );

    let effects = store.apply_store_command(Command::ReopenClosedTab);
    assert!(effects.is_empty());
    assert_eq!(store.state().route(), Route::Recent);
    assert_eq!(store.state().closed_tabs().len(), 1);
    assert_eq!(
        store.state().closed_tabs().front().unwrap().route,
        Route::Browse
    );

    let effects = store.apply_store_command(Command::ReopenClosedTab);
    assert_eq!(store.state().route(), Route::Browse);
    assert_eq!(
        store
            .state()
            .pane(PaneId::Primary)
            .location()
            .unwrap()
            .to_string(),
        "drive:Docs/Reports"
    );
    let Effect::List { owner, path, .. } = effects[0].clone() else {
        panic!("restoring a Browse directory must request its listing");
    };
    assert_eq!(owner, store.active_tab_id());
    assert_ne!(owner, browse_id);
    assert_eq!(path.to_string(), "drive:Docs/Reports");
    assert!(store.state().closed_tabs().is_empty());

    let active = store.active_tab_id();
    assert!(
        store
            .apply_store_command(Command::ReopenClosedTab)
            .is_empty()
    );
    assert_eq!(store.active_tab_id(), active);
}

#[test]
fn reopen_closed_tab_respects_max_tabs_without_losing_the_snapshot() {
    let mut store = store_with_routes(&[Route::Home]);
    while store.tabs().len() < MAX_TABS {
        let _ = store.apply_store_command(Command::NewTab);
    }
    let closed_id = store.tabs()[MAX_TABS - 1].id();
    let _ = store.apply_store_command(Command::CloseTab { id: closed_id });
    assert_eq!(store.tabs().len(), MAX_TABS - 1);
    assert_eq!(store.state().closed_tabs().len(), 1);

    let _ = store.apply_store_command(Command::NewTab);
    assert_eq!(store.tabs().len(), MAX_TABS);
    let active_before = store.active_tab_id();
    assert!(
        store
            .apply_store_command(Command::ReopenClosedTab)
            .is_empty()
    );
    assert_eq!(store.tabs().len(), MAX_TABS);
    assert_eq!(store.active_tab_id(), active_before);
    assert_eq!(store.state().closed_tabs().len(), 1);

    let another_id = store.tabs()[0].id();
    let _ = store.apply_store_command(Command::CloseTab { id: another_id });
    assert_eq!(store.state().closed_tabs().len(), 2);
    let _ = store.apply_store_command(Command::ReopenClosedTab);
    assert_eq!(store.tabs().len(), MAX_TABS);
    assert_eq!(store.state().route(), Route::Home);
    assert_eq!(store.state().closed_tabs().len(), 1);
}

#[test]
fn move_tab_reorders_without_changing_the_active_tab() {
    let mut store = store_with_routes(&[Route::Home, Route::Browse, Route::Recent]);
    let ids: Vec<_> = store.tabs().iter().map(|tab| tab.id()).collect();
    let active = store.active_tab_id();

    let _ = store.apply_store_command(Command::MoveTab { id: ids[0], to: 2 });
    let after: Vec<_> = store.tabs().iter().map(|tab| tab.id()).collect();
    assert_eq!(after, vec![ids[1], ids[2], ids[0]]);
    assert_eq!(store.active_tab_id(), active);

    let _ = store.apply_store_command(Command::MoveTab { id: ids[2], to: 99 });
    let after: Vec<_> = store.tabs().iter().map(|tab| tab.id()).collect();
    assert_eq!(after, vec![ids[1], ids[0], ids[2]]);
    assert_eq!(store.active_tab_id(), active);
}

#[test]
fn duplicate_tab_copies_route_and_directory_and_obeys_max_tabs() {
    let mut store = store_with_routes(&[Route::Browse, Route::Home]);
    let browse_id = store.tabs()[0].id();
    let _ = store.apply_store_command(Command::SelectTab { id: browse_id });
    let _ = store.apply_store_command(Command::Navigate {
        pane: PaneId::Primary,
        path: CloudPath::parse("drive:Docs/Reports").expect("path"),
    });

    let effects = store.apply_store_command(Command::DuplicateTab { id: browse_id });
    assert_eq!(store.tabs().len(), 3);
    assert_eq!(store.state().route(), Route::Browse);
    assert_eq!(
        store
            .state()
            .pane(PaneId::Primary)
            .location()
            .unwrap()
            .to_string(),
        "drive:Docs/Reports"
    );
    let Effect::List { owner, path, .. } = effects[0].clone() else {
        panic!("duplicating Browse must request the copied directory");
    };
    assert_eq!(owner, store.active_tab_id());
    assert_ne!(owner, browse_id);
    assert_eq!(path.to_string(), "drive:Docs/Reports");

    let home_id = store.tabs()[1].id();
    assert!(
        store
            .apply_store_command(Command::DuplicateTab { id: home_id })
            .is_empty()
    );
    assert_eq!(store.state().route(), Route::Home);

    while store.tabs().len() < MAX_TABS {
        let _ = store.apply_store_command(Command::NewTab);
    }
    let count = store.tabs().len();
    let active = store.active_tab_id();
    assert!(
        store
            .apply_store_command(Command::DuplicateTab { id: active })
            .is_empty()
    );
    assert_eq!(store.tabs().len(), count);
    assert_eq!(store.active_tab_id(), active);
}

#[test]
fn close_other_tabs_keeps_the_anchor_and_records_every_closed_snapshot() {
    let mut store =
        store_with_routes(&[Route::Home, Route::Browse, Route::Transfers, Route::Recent]);
    let anchor = store.tabs()[1].id();
    let _ = store.apply_store_command(Command::CloseOtherTabs { id: anchor });
    assert_eq!(store.tabs().len(), 1);
    assert_eq!(store.tabs()[0].id(), anchor);
    assert_eq!(store.active_tab_id(), anchor);
    assert_eq!(store.state().route(), Route::Browse);
    assert_eq!(store.state().closed_tabs().len(), 3);
    assert_eq!(
        store.state().closed_tabs().front().unwrap().route,
        Route::Recent
    );
    assert_eq!(
        store.state().closed_tabs().back().unwrap().route,
        Route::Home
    );

    let _ = store.apply_store_command(Command::CloseOtherTabs { id: anchor });
    let _ = store.apply_store_command(Command::CloseTabsToRight { id: anchor });
    let _ = store.apply_store_command(Command::CloseTab { id: anchor });
    assert_eq!(store.tabs().len(), 1);
    assert_eq!(store.active_tab_id(), anchor);
    assert_eq!(store.state().closed_tabs().len(), 3);

    let _ = store.apply_store_command(Command::ReopenClosedTab);
    assert_eq!(store.tabs().len(), 2);
    assert_eq!(store.state().route(), Route::Recent);
    assert_eq!(store.state().closed_tabs().len(), 2);
}

#[test]
fn close_tabs_to_right_truncates_at_the_anchor_and_never_removes_it() {
    let mut store =
        store_with_routes(&[Route::Home, Route::Browse, Route::Transfers, Route::Recent]);
    let home_id = store.tabs()[0].id();
    let anchor = store.tabs()[1].id();
    let _ = store.apply_store_command(Command::CloseTabsToRight { id: anchor });
    assert_eq!(store.tabs().len(), 2);
    assert_eq!(store.tabs()[0].id(), home_id);
    assert_eq!(store.tabs()[1].id(), anchor);
    assert_eq!(store.active_tab_id(), anchor);
    assert_eq!(store.state().closed_tabs().len(), 2);
    assert_eq!(
        store.state().closed_tabs().front().unwrap().route,
        Route::Recent
    );
    assert_eq!(
        store.state().closed_tabs().back().unwrap().route,
        Route::Transfers
    );

    let _ = store.apply_store_command(Command::CloseTabsToRight { id: anchor });
    assert_eq!(store.tabs().len(), 2);
    assert_eq!(store.state().closed_tabs().len(), 2);

    let _ = store.apply_store_command(Command::CloseTabsToRight { id: home_id });
    assert_eq!(store.tabs().len(), 1);
    assert_eq!(store.active_tab_id(), home_id);
    assert_eq!(store.state().closed_tabs().len(), 3);
    assert_eq!(
        store.state().closed_tabs().front().unwrap().route,
        Route::Browse
    );

    let _ = store.apply_store_command(Command::CloseTabsToRight { id: home_id });
    let _ = store.apply_store_command(Command::ReopenClosedTab);
    assert_eq!(store.tabs().len(), 2);
    assert_eq!(store.state().route(), Route::Browse);
    assert_eq!(store.state().closed_tabs().len(), 2);
}

#[test]
fn a_single_tab_survives_every_close_command_and_unknown_tab_ids() {
    let mut store = store_with_routes(&[Route::Home]);
    let only = store.tabs()[0].id();
    let unknown = TabId(999);
    for command in [
        Command::CloseTab { id: only },
        Command::CloseOtherTabs { id: only },
        Command::CloseTabsToRight { id: only },
        Command::CloseTab { id: unknown },
        Command::CloseOtherTabs { id: unknown },
        Command::CloseTabsToRight { id: unknown },
        Command::DuplicateTab { id: unknown },
        Command::ReopenClosedTab,
    ] {
        let _ = store.apply_store_command(command);
        assert_eq!(store.tabs().len(), 1);
        assert_eq!(store.active_tab_id(), only);
        assert!(store.state().closed_tabs().is_empty());
    }
}
