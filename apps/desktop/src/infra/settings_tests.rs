// Explicit imports only: the parent's `gpui_kit::*` glob would otherwise
// shadow the standard `#[test]` attribute with GPUI's test macro.
use super::list_column_widths::{
    DEFAULT_LIST_MODIFIED_COLUMN_WIDTH, DEFAULT_LIST_SIZE_COLUMN_WIDTH, ListColumn,
    ListColumnWidths, MAX_LIST_MODIFIED_COLUMN_WIDTH, MAX_LIST_SIZE_COLUMN_WIDTH,
    MIN_LIST_MODIFIED_COLUMN_WIDTH, MIN_LIST_SIZE_COLUMN_WIDTH,
};
use super::{
    AppSettings, AutoIndexRefreshInterval, DEFAULT_CAPABILITY_TIMEOUT_MS, DEFAULT_WINDOW_HEIGHT,
    DEFAULT_WINDOW_WIDTH, MAX_TABS, MotionPreference, RowDensity, StartupPage, TabSnapshot,
    ThemePreference, ThumbnailCacheBudget, TransferBandwidthLimit, UiPrefs, format_prefs,
    format_settings, parse_prefs, parse_settings, write_private_text_file,
};
use crate::session::{PaneLayout, Route, SortColumn, SortDirection};
use crate::theme::typography::{TypographyPrefs, UiFontSize, UiFontWeight, UiTextContrast};
use olyvo_domain::CloudPath;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;

fn prefs_with_tabs(tabs: &[TabSnapshot], active: usize) -> UiPrefs {
    UiPrefs {
        width: DEFAULT_WINDOW_WIDTH,
        height: DEFAULT_WINDOW_HEIGHT,
        route: tabs
            .get(active)
            .map(|tab| tab.route)
            .unwrap_or(Route::Browse),
        tabs: tabs.to_vec(),
        active_tab: active,
        ..UiPrefs::default()
    }
}

#[test]
fn prefs_round_trip_keeps_geometry_and_route() {
    let prefs = UiPrefs::with_geometry(1320., 840., Route::Settings);
    assert_eq!(prefs.tabs.len(), 1);
    assert_eq!(prefs.active_tab, 0);
    let raw = format_prefs(&prefs);
    assert_eq!(parse_prefs(&raw), prefs);
}

#[test]
fn list_column_widths_drag_follows_the_pointer_for_both_columns() {
    let defaults = ListColumnWidths::default();
    assert_eq!(defaults.size, DEFAULT_LIST_SIZE_COLUMN_WIDTH);
    assert_eq!(defaults.size, 104.);
    assert_eq!(defaults.modified, DEFAULT_LIST_MODIFIED_COLUMN_WIDTH);
    assert_eq!(defaults.modified, 148.);

    // Both dividers sit on the left edge of their trailing column, so
    // dragging right moves the boundary right and narrows that column.
    let size_right = defaults.resized(ListColumn::Size, 20.);
    assert_eq!(size_right.size, 84.);
    assert_eq!(size_right.modified, defaults.modified);

    let size_left = defaults.resized(ListColumn::Size, -20.);
    assert_eq!(size_left.size, 124.);
    assert_eq!(size_left.modified, defaults.modified);

    let modified_right = defaults.resized(ListColumn::Modified, 20.);
    assert_eq!(modified_right.size, defaults.size);
    assert_eq!(modified_right.modified, 128.);

    let modified_left = defaults.resized(ListColumn::Modified, -20.);
    assert_eq!(modified_left.size, defaults.size);
    assert_eq!(modified_left.modified, 168.);

    // Current-width accessor mirrors the pair.
    assert_eq!(size_left.width(ListColumn::Size), 124.);
    assert_eq!(modified_left.width(ListColumn::Modified), 168.);
}

#[test]
fn list_column_widths_drag_clamps_and_rejects_non_finite_input() {
    let defaults = ListColumnWidths::default();

    // Dragging far right narrows to the minimum; far left widens to the max.
    assert_eq!(
        defaults.resized(ListColumn::Size, 10_000.),
        ListColumnWidths {
            size: MIN_LIST_SIZE_COLUMN_WIDTH,
            modified: defaults.modified,
        }
    );
    assert_eq!(
        defaults.resized(ListColumn::Size, -10_000.),
        ListColumnWidths {
            size: MAX_LIST_SIZE_COLUMN_WIDTH,
            modified: defaults.modified,
        }
    );
    assert_eq!(
        defaults.resized(ListColumn::Modified, 10_000.),
        ListColumnWidths {
            size: defaults.size,
            modified: MIN_LIST_MODIFIED_COLUMN_WIDTH,
        }
    );
    assert_eq!(
        defaults.resized(ListColumn::Modified, -10_000.),
        ListColumnWidths {
            size: defaults.size,
            modified: MAX_LIST_MODIFIED_COLUMN_WIDTH,
        }
    );
    assert_eq!(
        defaults.resized(ListColumn::Size, f32::MAX).size,
        MIN_LIST_SIZE_COLUMN_WIDTH
    );
    assert_eq!(
        defaults.resized(ListColumn::Size, f32::MIN).size,
        MAX_LIST_SIZE_COLUMN_WIDTH
    );
    assert_eq!(
        defaults.resized(ListColumn::Modified, f32::MAX).modified,
        MIN_LIST_MODIFIED_COLUMN_WIDTH
    );
    assert_eq!(
        defaults.resized(ListColumn::Modified, f32::MIN).modified,
        MAX_LIST_MODIFIED_COLUMN_WIDTH
    );

    assert_eq!(defaults.resized(ListColumn::Size, f32::NAN), defaults);
    assert_eq!(
        defaults.resized(ListColumn::Modified, f32::INFINITY),
        defaults
    );
    assert_eq!(
        defaults.resized(ListColumn::Size, f32::NEG_INFINITY),
        defaults
    );
    assert_eq!(ListColumnWidths::new(f32::NAN, f32::NEG_INFINITY), defaults);
    assert_eq!(
        ListColumnWidths::new(-1., 10_000.),
        ListColumnWidths {
            size: MIN_LIST_SIZE_COLUMN_WIDTH,
            modified: MAX_LIST_MODIFIED_COLUMN_WIDTH,
        }
    );
}

#[test]
fn resetting_one_column_keeps_the_other_columns_custom_width() {
    let custom = ListColumnWidths::new(136., 212.);

    let size_reset = custom.reset_column(ListColumn::Size);
    assert_eq!(size_reset.size, DEFAULT_LIST_SIZE_COLUMN_WIDTH);
    assert_eq!(size_reset.modified, 212.);

    let modified_reset = custom.reset_column(ListColumn::Modified);
    assert_eq!(modified_reset.size, 136.);
    assert_eq!(modified_reset.modified, DEFAULT_LIST_MODIFIED_COLUMN_WIDTH);

    // Resetting an already-default column changes nothing and still clamps.
    assert_eq!(size_reset.reset_column(ListColumn::Size), size_reset);
}

#[test]
fn keyboard_arrows_move_the_boundary_left_and_right_in_steps() {
    assert_eq!(
        ListColumnWidths::keyboard_boundary_delta("left", false),
        Some(-8.)
    );
    assert_eq!(
        ListColumnWidths::keyboard_boundary_delta("right", false),
        Some(8.)
    );
    assert_eq!(
        ListColumnWidths::keyboard_boundary_delta("left", true),
        Some(-32.)
    );
    assert_eq!(
        ListColumnWidths::keyboard_boundary_delta("right", true),
        Some(32.)
    );
    for key in ["up", "down", "a", "", "left-right"] {
        assert_eq!(ListColumnWidths::keyboard_boundary_delta(key, false), None);
        assert_eq!(ListColumnWidths::keyboard_boundary_delta(key, true), None);
    }

    let defaults = ListColumnWidths::default();
    // Left widens the trailing column, Right narrows it, Shift moves 4x.
    let left = defaults.resized(
        ListColumn::Size,
        ListColumnWidths::keyboard_boundary_delta("left", false).unwrap(),
    );
    assert_eq!(left.size, 112.);
    let right = defaults.resized(
        ListColumn::Modified,
        ListColumnWidths::keyboard_boundary_delta("right", false).unwrap(),
    );
    assert_eq!(right.modified, 140.);
    let coarse_left = defaults.resized(
        ListColumn::Size,
        ListColumnWidths::keyboard_boundary_delta("left", true).unwrap(),
    );
    assert_eq!(coarse_left.size, 136.);
    let coarse_right = defaults.resized(
        ListColumn::Modified,
        ListColumnWidths::keyboard_boundary_delta("right", true).unwrap(),
    );
    assert_eq!(coarse_right.modified, 116.);

    // Repeated steps stop at the same clamps as dragging.
    let mut stepped = defaults;
    for _ in 0..20 {
        stepped = stepped.resized(
            ListColumn::Size,
            ListColumnWidths::keyboard_boundary_delta("right", false).unwrap(),
        );
    }
    assert_eq!(stepped.size, MIN_LIST_SIZE_COLUMN_WIDTH);
    for _ in 0..20 {
        stepped = stepped.resized(
            ListColumn::Modified,
            ListColumnWidths::keyboard_boundary_delta("left", true).unwrap(),
        );
    }
    assert_eq!(stepped.modified, MAX_LIST_MODIFIED_COLUMN_WIDTH);
}

#[test]
fn settings_round_trip_preserves_theme_and_list_widths_with_legacy_fallback() {
    let settings = AppSettings {
        theme: ThemePreference::Dark,
        list_column_widths: ListColumnWidths::new(136., 212.),
        thumbnail_cache_budget: ThumbnailCacheBudget::Large128MiB,
    };
    let raw = format_settings(&settings);
    assert!(raw.contains("theme=dark\n"));
    assert!(raw.contains("list_size_width=136\n"));
    assert!(raw.contains("list_modified_width=212\n"));
    assert!(raw.contains("thumbnail_cache_budget=128\n"));
    assert_eq!(parse_settings(&raw), settings);

    assert_eq!(
        parse_settings("dark"),
        AppSettings {
            theme: ThemePreference::Dark,
            ..AppSettings::default()
        }
    );
    assert_eq!(
        parse_settings("theme=light\nunknown=value\n"),
        AppSettings {
            theme: ThemePreference::Light,
            ..AppSettings::default()
        }
    );

    let malformed = parse_settings("theme=light\nlist_size_width=NaN\nlist_modified_width=99999\n");
    assert_eq!(malformed.theme, ThemePreference::Light);
    assert_eq!(
        malformed.list_column_widths,
        ListColumnWidths {
            size: DEFAULT_LIST_SIZE_COLUMN_WIDTH,
            modified: MAX_LIST_MODIFIED_COLUMN_WIDTH,
        }
    );
}

#[test]
fn thumbnail_cache_budget_has_three_tiers_and_falls_back_to_64_mib() {
    assert_eq!(
        AppSettings::default().thumbnail_cache_budget,
        ThumbnailCacheBudget::Default64MiB
    );
    assert_eq!(ThumbnailCacheBudget::default().bytes(), 64 * 1024 * 1024);
    assert_eq!(ThumbnailCacheBudget::Small32MiB.bytes(), 32 * 1024 * 1024);
    assert_eq!(ThumbnailCacheBudget::Large128MiB.bytes(), 128 * 1024 * 1024);
    assert_eq!(
        ThumbnailCacheBudget::ALL.map(ThumbnailCacheBudget::key),
        ["32", "64", "128"]
    );

    for tier in ThumbnailCacheBudget::ALL {
        let formatted = format_settings(&AppSettings {
            thumbnail_cache_budget: tier,
            ..AppSettings::default()
        });
        assert!(formatted.contains(&format!("thumbnail_cache_budget={}\n", tier.key())));
        assert_eq!(parse_settings(&formatted).thumbnail_cache_budget, tier);
        assert_eq!(ThumbnailCacheBudget::from_key(tier.key()), Some(tier));
    }

    // A hand-edited or corrupted value can only fall back to the default.
    for invalid in ["", "48", "64MiB", "1024", "large", "-1", "0"] {
        assert_eq!(ThumbnailCacheBudget::from_key(invalid), None);
        assert_eq!(
            parse_settings(&format!("thumbnail_cache_budget={invalid}")).thumbnail_cache_budget,
            ThumbnailCacheBudget::Default64MiB
        );
    }
    // A settings file written before this budget existed keeps the default.
    assert_eq!(
        parse_settings("theme=dark\n").thumbnail_cache_budget,
        ThumbnailCacheBudget::Default64MiB
    );
}

#[test]
fn bandwidth_limit_round_trips_and_rejects_invalid_values() {
    let prefs = UiPrefs {
        transfer_bandwidth_limit: TransferBandwidthLimit::LimitKiBps(2048),
        ..UiPrefs::default()
    };
    let raw = format_prefs(&prefs);
    assert_eq!(parse_prefs(&raw), prefs);
    assert_eq!(
        parse_prefs("transfer_bwlimit=512").transfer_bandwidth_limit,
        TransferBandwidthLimit::LimitKiBps(512)
    );
    for invalid in ["0", "1048577", "2MB/s", "unlimited;sync", "-1"] {
        assert_eq!(
            parse_prefs(&format!("transfer_bwlimit={invalid}")).transfer_bandwidth_limit,
            TransferBandwidthLimit::Unlimited
        );
    }
    assert!(TransferBandwidthLimit::new(0).is_none());
    assert!(TransferBandwidthLimit::new(1024 * 1024 + 1).is_none());
}

#[test]
fn auto_index_refresh_defaults_off_and_round_trips_only_known_intervals() {
    assert_eq!(
        UiPrefs::default().auto_index_refresh,
        AutoIndexRefreshInterval::Off
    );
    for interval in AutoIndexRefreshInterval::ALL {
        let prefs = UiPrefs {
            auto_index_refresh: interval,
            ..UiPrefs::default()
        };
        assert_eq!(parse_prefs(&format_prefs(&prefs)), prefs);
    }
    assert_eq!(
        parse_prefs("auto_index_refresh=every-minute").auto_index_refresh,
        AutoIndexRefreshInterval::Off
    );
}

#[test]
fn auto_update_check_defaults_on_and_round_trips_false() {
    assert!(UiPrefs::default().auto_update_check);
    let prefs = UiPrefs {
        auto_update_check: false,
        ..UiPrefs::default()
    };
    assert!(!parse_prefs(&format_prefs(&prefs)).auto_update_check);
    assert!(parse_prefs("auto_update_check=maybe").auto_update_check);
    assert!(!parse_prefs("auto_update_check=0").auto_update_check);
}

#[test]
fn sidebar_width_round_trips_and_invalid_values_fall_back() {
    assert_eq!(UiPrefs::default().sidebar_width, 220.0);
    let prefs = UiPrefs {
        sidebar_width: 300.0,
        ..UiPrefs::default()
    };
    assert_eq!(parse_prefs(&format_prefs(&prefs)).sidebar_width, 300.0);
    assert_eq!(parse_prefs("sidebar_width=1").sidebar_width, 220.0);
    assert_eq!(parse_prefs("sidebar_width=9999").sidebar_width, 220.0);
    assert_eq!(parse_prefs("sidebar_width=NaN").sidebar_width, 220.0);
}

#[test]
fn typography_prefs_round_trip_and_invalid_values_fall_back() {
    let typography = TypographyPrefs {
        font_size: UiFontSize::ExtraLarge,
        font_weight: UiFontWeight::Semibold,
        text_contrast: UiTextContrast::Strong,
    };
    let prefs = UiPrefs {
        typography,
        ..UiPrefs::default()
    };
    assert_eq!(parse_prefs(&format_prefs(&prefs)).typography, typography);

    let fallback = UiPrefs::default().typography;
    assert_eq!(parse_prefs("ui_font_size=huge").typography, fallback);
    assert_eq!(parse_prefs("ui_font_weight=heavy").typography, fallback);
    assert_eq!(parse_prefs("ui_text_contrast=faint").typography, fallback);
}

#[test]
fn malformed_prefs_fall_back_to_defaults() {
    let prefs = parse_prefs("width=nope\nheight=12\nroute=unknown\njunk");
    let prefs = prefs.sanitized();
    assert_eq!(prefs.width, DEFAULT_WINDOW_WIDTH);
    assert_eq!(prefs.height, DEFAULT_WINDOW_HEIGHT);
    assert_eq!(prefs.route, Route::Browse);
    assert_eq!(prefs.tabs.len(), 1);
    assert_eq!(prefs.tabs[0].route, Route::Browse);
}

#[test]
fn geometry_prefs_carry_route_and_enforce_the_minimum() {
    let prefs = UiPrefs::with_geometry(1280., 800., Route::Settings);
    assert_eq!(
        prefs,
        UiPrefs {
            width: 1280.,
            height: 800.,
            route: Route::Settings,
            tabs: vec![TabSnapshot::from_route(Route::Settings)],
            active_tab: 0,
            ..UiPrefs::default()
        }
    );
    let raw = format_prefs(&prefs);
    assert_eq!(parse_prefs(&raw), prefs);

    let small = UiPrefs::with_geometry(700., 400., Route::Browse);
    assert_eq!(small.width, DEFAULT_WINDOW_WIDTH);
    assert_eq!(small.height, DEFAULT_WINDOW_HEIGHT);
    assert_eq!(small.route, Route::Browse);
}

#[test]
fn legacy_window_txt_without_new_keys_loads_with_defaults() {
    let prefs = parse_prefs("width=1280\nheight=800\nroute=home\n");
    assert_eq!(prefs.width, 1280.);
    assert_eq!(prefs.height, 800.);
    assert_eq!(prefs.route, Route::Home);
    assert!(!prefs.sidebar_collapsed);
    assert_eq!(prefs.row_density, RowDensity::Comfortable);
    assert_eq!(prefs.row_density.row_height_px(), 36.);
    assert_eq!(RowDensity::Compact.row_height_px(), 28.);
    assert_eq!(prefs.last_remote, None);

    let mut updated = prefs;
    updated.sidebar_collapsed = true;
    updated.row_density = RowDensity::Compact;
    updated.last_remote = Some("app/home_nas".to_owned());
    let raw = format_prefs(&updated);
    assert_eq!(parse_prefs(&raw), updated);
}

#[test]
fn saved_settings_and_window_files_enforce_0600_mode() {
    let dir = std::env::temp_dir().join(format!("olyvo-settings-0600-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let settings_file = dir.join("settings.txt");
    let window_file = dir.join("window.txt");

    let app_settings = AppSettings {
        theme: ThemePreference::Dark,
        list_column_widths: ListColumnWidths::new(128., 196.),
        thumbnail_cache_budget: ThumbnailCacheBudget::Small32MiB,
    };
    write_private_text_file(&settings_file, &format_settings(&app_settings)).unwrap();
    let prefs = UiPrefs {
        transfer_bandwidth_limit: TransferBandwidthLimit::LimitKiBps(5120),
        auto_index_refresh: AutoIndexRefreshInterval::Every12Hours,
        ..UiPrefs::default()
    };
    write_private_text_file(&window_file, &format_prefs(&prefs)).unwrap();
    assert_eq!(
        parse_prefs(&fs::read_to_string(&window_file).unwrap()),
        prefs
    );

    assert_eq!(
        parse_settings(&fs::read_to_string(&settings_file).unwrap()),
        app_settings
    );
    assert_eq!(app_settings.theme, ThemePreference::Dark);
    assert_eq!(
        ThemePreference::from_key("theme=system"),
        Some(ThemePreference::System)
    );

    #[cfg(unix)]
    {
        assert_eq!(
            fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(&settings_file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(&window_file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn valid_route_survives_and_minimum_size_is_enforced() {
    let prefs = parse_prefs("width=700\nheight=400\nroute=transfers\n").sanitized();
    assert_eq!(prefs.width, DEFAULT_WINDOW_WIDTH);
    assert_eq!(prefs.height, DEFAULT_WINDOW_HEIGHT);
    assert_eq!(prefs.route, Route::Transfers);
    // No tab lines: one tab at the persisted route, exactly as before tabs.
    assert_eq!(prefs.tabs.len(), 1);
    assert_eq!(prefs.tabs[0].route, Route::Transfers);
}

#[test]
fn tab_lines_round_trip_routes_paths_and_active_index() {
    let tabs = vec![
        TabSnapshot::from_browse(&CloudPath::parse("drive:Docs/Reports").unwrap()),
        TabSnapshot::from_route(Route::Search),
        TabSnapshot::from_route(Route::Transfers),
    ];
    let prefs = prefs_with_tabs(&tabs, 2);
    let raw = format_prefs(&prefs);
    assert!(raw.contains("tabs.0.route=browse\n"));
    assert!(raw.contains("tabs.0.path=drive:Docs/Reports\n"));
    assert!(raw.contains("tabs.1.route=search\n"));
    assert!(raw.contains("active_tab=2\n"));
    assert_eq!(parse_prefs(&raw), prefs);
}

#[test]
fn two_pane_tab_lines_round_trip_the_right_pane() {
    let primary = CloudPath::parse("drive:Docs").unwrap();
    let secondary = CloudPath::parse("backup:Archived/2026").unwrap();
    let tabs = vec![
        TabSnapshot::from_browse_with_secondary(&primary, Some(&secondary)),
        TabSnapshot::from_browse(&primary),
    ];
    let prefs = prefs_with_tabs(&tabs, 0);
    let raw = format_prefs(&prefs);
    assert!(raw.contains("tabs.0.path=drive:Docs\n"));
    assert!(raw.contains("tabs.0.secondary_path=backup:Archived/2026\n"));
    // Only a tab that actually had a right pane writes the line.
    assert!(!raw.contains("tabs.1.secondary_path"));
    assert_eq!(parse_prefs(&raw), prefs);

    // A `window.txt` written before the right pane was persisted simply has no
    // such line: the left pane still restores and the right one starts empty.
    let legacy =
        parse_prefs("route=browse\nactive_tab=0\ntabs.0.route=browse\ntabs.0.path=drive:Docs\n");
    assert_eq!(legacy.tabs[0].browse_path.as_deref(), Some("drive:Docs"));
    assert_eq!(legacy.tabs[0].secondary_browse_path, None);

    // An unparsable right pane is dropped, never trusted into a listing.
    let invalid = parse_prefs(
        "tabs.0.route=browse\ntabs.0.path=drive:Docs\ntabs.0.secondary_path=/etc/passwd\n",
    );
    assert_eq!(invalid.tabs[0].browse_path.as_deref(), Some("drive:Docs"));
    assert_eq!(invalid.tabs[0].secondary_browse_path, None);
}

#[test]
fn a_tab_file_without_a_legacy_route_line_still_loads() {
    // Only tab lines; `route` mirrors the active tab on load.
    let prefs = parse_prefs("width=1200\nactive_tab=1\ntabs.0.route=home\ntabs.1.route=settings\n");
    assert_eq!(prefs.route, Route::Settings);
    assert_eq!(prefs.active_tab, 1);
    assert_eq!(prefs.tabs[0].route, Route::Home);
    assert_eq!(prefs.tabs[1].route, Route::Settings);
}

#[test]
fn out_of_range_tab_lines_and_paths_are_dropped_safely() {
    let prefs = parse_prefs(
        "route=home\ntabs.0.route=browse\ntabs.0.path=not-a-cloud-path\ntabs.1.route=search\n",
    );
    assert_eq!(prefs.tabs[0].route, Route::Browse);
    assert_eq!(prefs.tabs[0].browse_path, None);
    assert_eq!(prefs.tabs[1].route, Route::Search);
    assert_eq!(prefs.active_tab, 0);

    // A path with an invalid remote survives as no path, not an error.
    let pathless = parse_prefs("tabs.0.route=browse\ntabs.0.path=/etc/passwd\n");
    assert_eq!(pathless.tabs[0].browse_path, None);
}

#[test]
fn tab_lines_beyond_the_cap_never_restore() {
    let raw = "route=home\ntabs.7.route=recent\ntabs.8.route=search\n";
    let prefs = parse_prefs(raw);
    // Index 8 is at (and past) the cap line: only 0..8 restore, and index
    // 8 itself is truncated away.
    assert_eq!(prefs.tabs.len(), MAX_TABS);
    assert_eq!(prefs.tabs[7].route, Route::Recent);
}

#[test]
fn more_tabs_than_the_cap_truncate_and_active_index_clamps() {
    let mut raw = String::from("active_tab=99\n");
    for index in 0..(MAX_TABS + 3) {
        raw.push_str(&format!("tabs.{index}.route=home\n"));
    }
    let prefs = parse_prefs(&raw);
    assert_eq!(prefs.tabs.len(), MAX_TABS);
    assert_eq!(prefs.active_tab, MAX_TABS - 1);
    assert_eq!(prefs.route, Route::Home);
}

#[test]
fn empty_tab_lines_fall_back_to_a_single_route_tab() {
    let prefs = parse_prefs("route=search\ntabs.0.path=drive:Docs\n");
    // A route-less first tab inherits the legacy route.
    assert_eq!(prefs.tabs[0].route, Route::Search);
    assert_eq!(prefs.tabs[0].browse_path, Some("drive:Docs".to_owned()));
}

#[test]
fn with_tabs_mirrors_the_active_tab_into_route() {
    let tabs = vec![
        TabSnapshot::from_route(Route::Home),
        TabSnapshot::from_route(Route::Recent),
    ];
    let prefs = UiPrefs::with_tabs(1300., 850., &tabs, 1);
    assert_eq!(prefs.route, Route::Recent);
    assert_eq!(prefs.active_tab, 1);
    assert_eq!(prefs.width, 1300.);

    // An out-of-range active index is clamped by the sanitizer.
    let clamped = UiPrefs::with_tabs(1300., 850., &tabs, 7).sanitized();
    assert_eq!(clamped.active_tab, 1);
    assert_eq!(clamped.route, Route::Recent);
}

#[test]
fn persisted_content_is_secret_free() {
    let tabs = vec![
        TabSnapshot::from_browse(&CloudPath::parse("drive:私人文件夹").unwrap()),
        TabSnapshot::from_route(Route::Settings),
    ];
    let raw = format_prefs(&prefs_with_tabs(&tabs, 0));
    // Only routes, geometry and cloud paths may appear; no token or secret
    // field names ever enter the file.
    assert!(!raw.contains("token"));
    assert!(!raw.contains("secret"));
    assert!(!raw.contains("password"));
}

#[test]
fn extended_workspace_prefs_round_trip_and_sanitize() {
    let mut prefs = UiPrefs::default();
    assert_eq!(prefs.startup_page, StartupPage::Home);
    assert_eq!(prefs.initial_route(), Route::Home);
    assert!(prefs.show_hidden);
    assert!(prefs.probe_capabilities);
    assert_eq!(prefs.capability_timeout_ms, DEFAULT_CAPABILITY_TIMEOUT_MS);

    prefs.startup_page = StartupPage::RestoreLast;
    prefs.default_layout = PaneLayout::TwoPane;
    prefs.default_sort_col = SortColumn::Size;
    prefs.default_sort_dir = SortDirection::Descending;
    prefs.show_hidden = false;
    prefs.motion_pref = MotionPreference::Reduced;
    prefs.probe_capabilities = false;
    prefs.capability_timeout_ms = 5000;
    prefs.tabs = vec![TabSnapshot::from_route(Route::Transfers)];
    prefs.route = Route::Transfers;

    let raw = format_prefs(&prefs);
    let loaded = parse_prefs(&raw);
    assert_eq!(loaded, prefs);
    assert_eq!(loaded.initial_route(), Route::Transfers);

    // Transient pages fall back to Browse under RestoreLast.
    assert_eq!(
        StartupPage::RestoreLast.resolve_route(Route::Settings),
        Route::Browse
    );
    assert_eq!(
        StartupPage::RestoreLast.resolve_route(Route::AddCloud),
        Route::Browse
    );

    let bad = parse_prefs("capability_timeout_ms=99999\nstartup_page=bogus\n");
    assert_eq!(bad.startup_page, StartupPage::Home);
    assert_eq!(bad.capability_timeout_ms, DEFAULT_CAPABILITY_TIMEOUT_MS);
    assert_eq!(bad.browse_view_mode, super::BrowseViewMode::List);

    for mode in super::BrowseViewMode::ALL {
        let p = UiPrefs {
            browse_view_mode: mode,
            ..UiPrefs::default()
        };
        let loaded = parse_prefs(&format_prefs(&p));
        assert_eq!(loaded.browse_view_mode, mode);
    }
}
