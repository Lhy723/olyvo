//! Small on-disk preferences: theme mode, window size, route and open tabs.
//!
//! The files live in the platform data directory next to the transfer journal.
//! The format is deliberately line-based (`key=value`) so the app needs no new
//! dependency for two integers and a route name. Tab persistence is additive:
//! a file without `tabs=` lines loads as one tab from `route=`, exactly as
//! before tabs existed, and unknown lines are ignored by both directions.
//! Persisted values carry no secrets: routes and cloud paths only.

use crate::session::{MAX_TABS, Route};
use gpui_kit::component::{
    ActiveTheme as _, Selectable as _, Sizable as _, Theme, ThemeMode, button::Button, h_flex,
    v_flex,
};
use gpui_kit::*;
use olyvo_domain::CloudPath;
use std::{fs, path::PathBuf};

pub(crate) const MIN_WINDOW_WIDTH: f32 = 960.;
pub(crate) const MIN_WINDOW_HEIGHT: f32 = 600.;
pub(crate) const DEFAULT_WINDOW_WIDTH: f32 = 1180.;
pub(crate) const DEFAULT_WINDOW_HEIGHT: f32 = 760.;

/// The persisted shape of one tab: its route and, for a tab left on Browse,
/// the primary pane's location. Only these two facts survive a restart; the
/// rest of a page's state (selection, history, layout) starts fresh.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TabSnapshot {
    pub route: Route,
    pub browse_path: Option<String>,
}

impl TabSnapshot {
    pub(crate) fn from_route(route: Route) -> Self {
        Self {
            route,
            browse_path: None,
        }
    }

    /// A snapshot for a tab left on Browse, remembering its folder. M53's tab
    /// bar reads it from the active pane on persist.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "persist site lands with the M53 tab bar UI")
    )]
    pub(crate) fn from_browse(path: &CloudPath) -> Self {
        Self {
            route: Route::Browse,
            browse_path: Some(path.as_rclone_arg()),
        }
    }
}

/// Persisted window geometry and tab session, restored on the next launch.
/// `route` mirrors the active tab's route so existing readers (and older
/// builds) keep seeing the plain last-route line.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct UiPrefs {
    pub width: f32,
    pub height: f32,
    pub route: Route,
    pub tabs: Vec<TabSnapshot>,
    pub active_tab: usize,
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            width: DEFAULT_WINDOW_WIDTH,
            height: DEFAULT_WINDOW_HEIGHT,
            route: Route::Browse,
            tabs: vec![TabSnapshot::from_route(Route::Browse)],
            active_tab: 0,
        }
    }
}

impl UiPrefs {
    /// Geometry from a live window plus the route to restore, with the same
    /// minimum-size guard as loading from disk. One tab: the pre-tabs default.
    pub(crate) fn with_geometry(width: f32, height: f32, route: Route) -> Self {
        Self {
            width,
            height,
            route,
            tabs: vec![TabSnapshot::from_route(route)],
            active_tab: 0,
        }
        .sanitized()
    }

    /// Geometry plus the full tab session, for M53's tab-bar wiring.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "persist site lands with the M53 tab bar UI")
    )]
    pub(crate) fn with_tabs(width: f32, height: f32, tabs: &[TabSnapshot], active: usize) -> Self {
        Self {
            width,
            height,
            route: tabs
                .get(active)
                .map(|tab| tab.route)
                .unwrap_or(Route::Browse),
            tabs: tabs.to_vec(),
            active_tab: active,
        }
        .sanitized()
    }

    fn sanitized(mut self) -> Self {
        if !self.width.is_finite() || self.width < MIN_WINDOW_WIDTH {
            self.width = DEFAULT_WINDOW_WIDTH;
        }
        if !self.height.is_finite() || self.height < MIN_WINDOW_HEIGHT {
            self.height = DEFAULT_WINDOW_HEIGHT;
        }
        if self.tabs.is_empty() {
            self.tabs = vec![TabSnapshot::from_route(self.route)];
        }
        // The tab cap is a session invariant: a corrupt file never restores
        // more tabs than the shell allows.
        self.tabs.truncate(MAX_TABS);
        if self.active_tab >= self.tabs.len() {
            self.active_tab = self.tabs.len() - 1;
        }
        self.route = self.tabs[self.active_tab].route;
        self
    }
}

fn settings_dir() -> Option<PathBuf> {
    // Same platform data directory as the transfer journal.
    olyvo_journal::default_data_dir()
}

fn settings_path() -> Option<PathBuf> {
    settings_dir().map(|dir| dir.join("settings.txt"))
}

fn prefs_path() -> Option<PathBuf> {
    settings_dir().map(|dir| dir.join("window.txt"))
}

pub(crate) fn load_theme_mode() -> ThemeMode {
    settings_path()
        .and_then(|path| fs::read_to_string(path).ok())
        .map(|raw| {
            if raw.trim() == "dark" {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            }
        })
        .unwrap_or(ThemeMode::Light)
}

pub(crate) fn save_theme_mode(mode: ThemeMode) {
    if let Some(path) = settings_path() {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(path, mode.name());
    }
}

pub(crate) fn load_ui_prefs() -> UiPrefs {
    prefs_path()
        .and_then(|path| fs::read_to_string(path).ok())
        .map(|raw| parse_prefs(&raw))
        .unwrap_or_default()
        .sanitized()
}

pub(crate) fn save_ui_prefs(prefs: &UiPrefs) {
    let Some(path) = prefs_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(path, format_prefs(prefs));
}

pub(crate) fn save_route(route: Route) {
    let mut prefs = load_ui_prefs();
    if prefs.route == route {
        return;
    }
    prefs.route = route;
    if let Some(tab) = prefs.tabs.get_mut(prefs.active_tab) {
        tab.route = route;
        if route != Route::Browse {
            tab.browse_path = None;
        }
    }
    save_ui_prefs(&prefs);
}

fn parse_prefs(raw: &str) -> UiPrefs {
    let mut prefs = UiPrefs::default();
    let mut tabs: Vec<TabSnapshot> = Vec::new();
    let mut active_tab: Option<usize> = None;
    for line in raw.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "width" => {
                if let Ok(width) = value.trim().parse::<f32>() {
                    prefs.width = width;
                }
            }
            "height" => {
                if let Ok(height) = value.trim().parse::<f32>() {
                    prefs.height = height;
                }
            }
            "route" => {
                if let Some(route) = Route::from_key(value.trim()) {
                    prefs.route = route;
                }
            }
            "active_tab" => {
                if let Ok(index) = value.trim().parse::<usize>() {
                    active_tab = Some(index);
                }
            }
            // One persisted tab per line: `tabs.<index>.route=<route>` and,
            // only for a tab left on Browse, `tabs.<index>.path=<remote:path>`.
            key if key.trim().starts_with("tabs.") => {
                let Some((index, field)) = key.trim()["tabs.".len()..].split_once('.') else {
                    continue;
                };
                let Ok(index) = index.parse::<usize>() else {
                    continue;
                };
                if tabs.len() <= index {
                    tabs.resize(index + 1, TabSnapshot::from_route(prefs.route));
                }
                match field {
                    "route" => {
                        if let Some(route) = Route::from_key(value.trim()) {
                            tabs[index].route = route;
                        }
                    }
                    "path" => {
                        // A path that no longer parses is dropped, not
                        // trusted; the tab still restores at Browse root.
                        if value.trim().is_empty() {
                            tabs[index].browse_path = None;
                        } else if let Ok(path) = CloudPath::parse(value.trim()) {
                            tabs[index].browse_path = Some(path.as_rclone_arg());
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    if !tabs.is_empty() {
        prefs.tabs = tabs;
    } else {
        prefs.tabs = vec![TabSnapshot::from_route(prefs.route)];
    }
    prefs.active_tab = active_tab.unwrap_or(0);
    prefs.sanitized()
}

fn format_prefs(prefs: &UiPrefs) -> String {
    let mut raw = format!(
        "width={}\nheight={}\nroute={}\nactive_tab={}\n",
        prefs.width.round() as i64,
        prefs.height.round() as i64,
        prefs.route.key(),
        prefs.active_tab,
    );
    for (index, tab) in prefs.tabs.iter().enumerate() {
        raw.push_str(&format!("tabs.{}.route={}\n", index, tab.route.key()));
        if let Some(path) = &tab.browse_path {
            raw.push_str(&format!("tabs.{index}.path={path}\n"));
        }
    }
    raw
}

pub(crate) fn theme_mode_button(
    id: &'static str,
    label: &'static str,
    selected: bool,
    mode: ThemeMode,
) -> Button {
    Button::new(id)
        .small()
        .label(label)
        .selected(selected)
        .on_click(move |_, window, cx| {
            Theme::change(mode, Some(window), cx);
            save_theme_mode(mode);
        })
}

pub(crate) fn theme_row(cx: &App) -> impl IntoElement {
    let is_dark = Theme::global(cx).mode.is_dark();
    h_flex()
        .gap_2()
        .child(theme_mode_button(
            "theme-light",
            "浅色",
            !is_dark,
            ThemeMode::Light,
        ))
        .child(theme_mode_button(
            "theme-dark",
            "深色",
            is_dark,
            ThemeMode::Dark,
        ))
}

pub(crate) fn info_row(label: &'static str, value: SharedString, cx: &App) -> Div {
    h_flex()
        .w_full()
        .min_w_0()
        .justify_between()
        .gap_3()
        .text_sm()
        .child(
            div()
                .flex_shrink_0()
                .text_color(cx.theme().muted_foreground)
                .child(label),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_right()
                .text_color(cx.theme().foreground)
                .child(value),
        )
}

pub(crate) fn about_text(cx: &App) -> Div {
    v_flex()
        .gap_2()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child("Olyvo 0.1.0 · 本地优先的多云盘客户端。")
        .child(
            "复制安全模式：复制只写入目标位置，同名默认跳过；不会覆盖、删除或移动文件，也不会读取或显示 rclone 配置内容。",
        )
}

#[cfg(test)]
mod tests {
    // Explicit imports only: the parent's `gpui_kit::*` glob would otherwise
    // shadow the standard `#[test]` attribute with GPUI's test macro.
    use super::{
        DEFAULT_WINDOW_HEIGHT, DEFAULT_WINDOW_WIDTH, MAX_TABS, TabSnapshot, UiPrefs, format_prefs,
        parse_prefs,
    };
    use crate::session::Route;
    use olyvo_domain::CloudPath;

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
    fn a_tab_file_without_a_legacy_route_line_still_loads() {
        // Only tab lines; `route` mirrors the active tab on load.
        let prefs =
            parse_prefs("width=1200\nactive_tab=1\ntabs.0.route=home\ntabs.1.route=settings\n");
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
}
