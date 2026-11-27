// Explicit imports only: GPUI's `test` macro must never shadow `#[test]`.
use super::{
    SearchFocusGuard, SearchRowViewModel, format_bytes_label, format_epoch_utc,
    format_hit_parent_label, split_highlighted_segments,
};
use crate::models::index_model::IndexFailure;
use crate::models::search_model::{SearchActionFailure, SearchNotice};
use crate::session::{
    ActiveSheet, Command, ProbeStatus, RemoteSource, Route, SessionState, SidebarRemote,
};
use olyvo_catalog::{RankTier, SearchHit};

fn sample_hit(account: &str, path: &str, is_dir: bool) -> SearchHit {
    SearchHit {
        entry_id: 42,
        account_id: 7,
        account: account.to_owned(),
        path: path.to_owned(),
        name: path.rsplit('/').next().unwrap_or(path).to_owned(),
        is_dir,
        size_bytes: Some(15_518_924),
        modified_at: Some(1_700_000_000),
        indexed_at: 1_700_000_100,
        tier: RankTier::Prefix,
    }
}

#[test]
fn closing_or_pivoting_search_clears_input_focus_flag() {
    let mut state = SessionState::new(Route::Browse);
    let focus_guard = SearchFocusGuard::new();
    assert!(!focus_guard.is_focused());

    // Open Cmd-K overlay and focus the search input.
    let _ = state.apply(Command::OpenSheet(ActiveSheet::CommandSearch));
    assert_eq!(state.active_sheet(), ActiveSheet::CommandSearch);
    focus_guard.mark_focused();
    assert!(focus_guard.is_focused());

    // Pressing Esc or closing the overlay clears the input focus flag first.
    focus_guard.clear_for_close_or_pivot();
    let _ = state.apply(Command::CloseSheet);
    assert!(
        !focus_guard.is_focused(),
        "closing search overlay must clear active input focus for IME safety"
    );
    assert_eq!(state.active_sheet(), ActiveSheet::None);

    // Re-open search, focus input, then pivot to CopySheet after live revalidation.
    let _ = state.apply(Command::OpenSheet(ActiveSheet::CommandSearch));
    focus_guard.mark_focused();
    assert!(focus_guard.is_focused());

    focus_guard.clear_for_close_or_pivot();
    let _ = state.apply(Command::CloseSheet);
    assert!(
        !focus_guard.is_focused(),
        "pivoting from search to CopySheet must release input focus before handoff"
    );
    assert_eq!(state.active_sheet(), ActiveSheet::None);
}

#[test]
fn search_row_labels_never_contain_sentinel_tokens() {
    const ACCESS_SENTINEL: &str = "sentinel-access-9c31";
    const REFRESH_SENTINEL: &str = "sentinel-refresh-2b8d";
    const SECRET_SENTINEL: &str = "sentinel-secret-password-8f1a";

    let remotes = vec![
        SidebarRemote {
            raw_name: "olyvo_google_work".to_owned(),
            display_name: "工作 Google Drive".to_owned(),
            backend: Some("google".to_owned()),
            source: RemoteSource::ManagedOAuth,
            probe_status: ProbeStatus::Connected,
            is_app_owned: false,
        },
        SidebarRemote {
            raw_name: "app/home_nas".to_owned(),
            display_name: "家用 NAS".to_owned(),
            backend: Some("webdav".to_owned()),
            source: RemoteSource::AppOwned,
            probe_status: ProbeStatus::Unprobed,
            is_app_owned: true,
        },
    ];

    let hit = sample_hit("olyvo_google_work", "设计稿/2026/路线图.pdf", false);
    let vm = SearchRowViewModel::from_hit(&hit, &remotes);

    assert_eq!(vm.account_display.as_ref(), "工作 Google Drive");
    assert_eq!(vm.name.as_ref(), "路线图.pdf");
    assert_eq!(vm.parent_label.as_ref(), "olyvo_google_work:设计稿/2026");
    assert_eq!(
        vm.size_label.as_deref(),
        Some(format_bytes_label(15_518_924).as_ref())
    );
    assert_eq!(
        vm.modified_label.as_deref(),
        Some(format_epoch_utc(1_700_000_000).as_str())
    );

    let rendered_outputs = [
        vm.account_display.to_string(),
        vm.name.to_string(),
        vm.parent_label.to_string(),
        vm.subtitle_summary(),
        format!("{vm:?}"),
        format!("{vm:#?}"),
        SearchNotice::ListingFailed.message().to_owned(),
        SearchNotice::PathCopied.message().to_owned(),
        SearchNotice::Failure(SearchActionFailure::Missing)
            .message()
            .to_owned(),
        SearchNotice::Failure(SearchActionFailure::KindChanged)
            .message()
            .to_owned(),
        SearchNotice::Failure(SearchActionFailure::UnsupportedAccount)
            .message()
            .to_owned(),
        IndexFailure::Auth.message().to_owned(),
        IndexFailure::Network.message().to_owned(),
    ];

    for text in &rendered_outputs {
        assert!(!text.contains(ACCESS_SENTINEL));
        assert!(!text.contains(REFRESH_SENTINEL));
        assert!(!text.contains(SECRET_SENTINEL));
    }

    // Redacted Debug must not print the filename, path, or account string either.
    let debug_str = format!("{vm:?}");
    assert!(!debug_str.contains("路线图.pdf"));
    assert!(!debug_str.contains("设计稿/2026"));
    assert!(!debug_str.contains("olyvo_google_work"));

    // Match highlighting handles CJK, ASCII case and Emoji on UTF-8 boundaries.
    let original = "路线图_2026_RoadMap🚀.pdf";
    let segments = split_highlighted_segments(original, "路线 roadmap 🚀");
    assert_eq!(
        segments
            .iter()
            .map(|(text, _)| text.as_str())
            .collect::<String>(),
        original
    );
    let matched = segments
        .iter()
        .filter(|(_, is_match)| *is_match)
        .map(|(text, _)| text.as_str())
        .collect::<String>();
    assert!(matched.contains("路线"));
    assert!(matched.contains("RoadMap"));
    assert!(matched.contains("🚀"));
    assert!(
        split_highlighted_segments(original, "")
            .iter()
            .all(|(_, matched)| !matched)
    );
    assert!(
        split_highlighted_segments(original, "missing")
            .iter()
            .all(|(_, matched)| !matched)
    );
    assert_eq!(
        format_hit_parent_label(&hit),
        "olyvo_google_work:设计稿/2026"
    );
}
