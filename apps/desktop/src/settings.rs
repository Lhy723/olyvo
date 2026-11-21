//! Small on-disk preferences: theme mode, window size, route and open tabs.
//!
//! The files live in the platform data directory next to the transfer journal.
//! The format is deliberately line-based (`key=value`) so the app needs no new
//! dependency for two integers and a route name. Tab persistence is additive:
//! a file without `tabs=` lines loads as one tab from `route=`, exactly as
//! before tabs existed, and unknown lines are ignored by both directions.
//! Persisted values carry no secrets: routes and cloud paths only.

use crate::session::{MAX_TABS, PaneLayout, Route, Sort, SortColumn, SortDirection};
use crate::theme::apply_theme_tuning;
use gpui_kit::component::{
    ActiveTheme as _, Selectable as _, Sizable as _, Theme, ThemeMode, button::Button, h_flex,
    v_flex,
};
use gpui_kit::*;
use olyvo_domain::CloudPath;
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

pub(crate) const MIN_WINDOW_WIDTH: f32 = 960.;
pub(crate) const MIN_WINDOW_HEIGHT: f32 = 600.;
pub(crate) const DEFAULT_WINDOW_WIDTH: f32 = 1180.;
pub(crate) const DEFAULT_WINDOW_HEIGHT: f32 = 760.;
pub(crate) const DEFAULT_CAPABILITY_TIMEOUT_MS: u64 = 3000;

/// Startup landing page preference stored in `window.txt`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum StartupPage {
    #[default]
    Home,
    RestoreLast,
    Browse,
}

impl StartupPage {
    pub(crate) const fn key(self) -> &'static str {
        match self {
            Self::Home => "home",
            Self::RestoreLast => "restore",
            Self::Browse => "browse",
        }
    }

    pub(crate) fn from_key(raw: &str) -> Option<Self> {
        match raw.trim() {
            "home" => Some(Self::Home),
            "restore" => Some(Self::RestoreLast),
            "browse" => Some(Self::Browse),
            _ => None,
        }
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Home => "首页概览",
            Self::RestoreLast => "恢复上次页面",
            Self::Browse => "文件浏览",
        }
    }

    pub(crate) const fn resolve_route(self, persisted: Route) -> Route {
        match self {
            Self::Home => Route::Home,
            Self::Browse => Route::Browse,
            Self::RestoreLast => match persisted {
                Route::Home | Route::Browse | Route::Recent | Route::Transfers => persisted,
                _ => Route::Browse,
            },
        }
    }
}

/// Interface motion preference stored in `window.txt`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum MotionPreference {
    #[default]
    System,
    Enabled,
    Reduced,
}

impl MotionPreference {
    pub(crate) const fn key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Enabled => "enabled",
            Self::Reduced => "reduced",
        }
    }

    pub(crate) fn from_key(raw: &str) -> Option<Self> {
        match raw.trim() {
            "system" => Some(Self::System),
            "enabled" => Some(Self::Enabled),
            "reduced" => Some(Self::Reduced),
            _ => None,
        }
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::System => "跟随系统",
            Self::Enabled => "始终开启动效",
            Self::Reduced => "始终减弱动效",
        }
    }
}

pub(crate) fn normalize_capability_timeout_ms(ms: u64) -> u64 {
    match ms {
        2000 | 3000 | 5000 => ms,
        _ => DEFAULT_CAPABILITY_TIMEOUT_MS,
    }
}

fn pane_layout_key(layout: PaneLayout) -> &'static str {
    match layout {
        PaneLayout::Single => "single",
        PaneLayout::TwoPane => "two_pane",
    }
}

fn pane_layout_from_key(raw: &str) -> Option<PaneLayout> {
    match raw.trim() {
        "single" => Some(PaneLayout::Single),
        "two_pane" => Some(PaneLayout::TwoPane),
        _ => None,
    }
}

fn sort_column_key(column: SortColumn) -> &'static str {
    match column {
        SortColumn::Name => "name",
        SortColumn::Size => "size",
        SortColumn::Modified => "modified",
    }
}

fn sort_column_from_key(raw: &str) -> Option<SortColumn> {
    match raw.trim() {
        "name" => Some(SortColumn::Name),
        "size" => Some(SortColumn::Size),
        "modified" => Some(SortColumn::Modified),
        _ => None,
    }
}

fn sort_direction_key(direction: SortDirection) -> &'static str {
    match direction {
        SortDirection::Ascending => "asc",
        SortDirection::Descending => "desc",
    }
}

fn sort_direction_from_key(raw: &str) -> Option<SortDirection> {
    match raw.trim() {
        "asc" => Some(SortDirection::Ascending),
        "desc" => Some(SortDirection::Descending),
        _ => None,
    }
}

/// User preference for appearance mode stored in `settings.txt`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ThemePreference {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemePreference {
    pub(crate) const fn key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub(crate) fn from_key(raw: &str) -> Option<Self> {
        let token = raw
            .trim()
            .strip_prefix("theme=")
            .unwrap_or(raw.trim())
            .trim();
        match token {
            "system" => Some(Self::System),
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }

    #[allow(dead_code)]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::System => "跟随系统",
            Self::Light => "浅色",
            Self::Dark => "深色",
        }
    }

    #[allow(dead_code)]
    pub(crate) const fn resolve(self, system_dark: bool) -> ThemeMode {
        match self {
            Self::System => {
                if system_dark {
                    ThemeMode::Dark
                } else {
                    ThemeMode::Light
                }
            }
            Self::Light => ThemeMode::Light,
            Self::Dark => ThemeMode::Dark,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum BrowseViewMode {
    #[default]
    List,
    CompactGrid,
    LargeGrid,
    MillerColumns,
    Gallery,
}

impl BrowseViewMode {
    pub(crate) const ALL: [Self; 5] = [
        Self::List,
        Self::CompactGrid,
        Self::LargeGrid,
        Self::MillerColumns,
        Self::Gallery,
    ];

    pub(crate) const fn key(self) -> &'static str {
        match self {
            Self::List => "list",
            Self::CompactGrid => "compact_grid",
            Self::LargeGrid => "large_grid",
            Self::MillerColumns => "miller",
            Self::Gallery => "gallery",
        }
    }

    pub(crate) fn from_key(raw: &str) -> Option<Self> {
        match raw.trim() {
            "list" => Some(Self::List),
            "compact_grid" => Some(Self::CompactGrid),
            "large_grid" => Some(Self::LargeGrid),
            "miller" => Some(Self::MillerColumns),
            "gallery" => Some(Self::Gallery),
            _ => None,
        }
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::List => "列表",
            Self::CompactGrid => "小图标",
            Self::LargeGrid => "大图标",
            Self::MillerColumns => "分栏",
            Self::Gallery => "画廊",
        }
    }
}

/// File-list row height density preference stored in `window.txt`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum RowDensity {
    #[default]
    Comfortable,
    Compact,
}

impl RowDensity {
    pub(crate) const fn key(self) -> &'static str {
        match self {
            Self::Comfortable => "comfortable",
            Self::Compact => "compact",
        }
    }

    pub(crate) fn from_key(raw: &str) -> Option<Self> {
        match raw.trim() {
            "comfortable" => Some(Self::Comfortable),
            "compact" => Some(Self::Compact),
            _ => None,
        }
    }

    #[allow(dead_code)]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Comfortable => "舒适",
            Self::Compact => "紧凑",
        }
    }

    #[allow(dead_code)]
    pub(crate) const fn row_height_px(self) -> f32 {
        match self {
            Self::Comfortable => 36.,
            Self::Compact => 28.,
        }
    }
}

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

    /// A snapshot for a tab left on Browse, remembering its folder. The tab
    /// bar reads it from the active pane on persist.
    pub(crate) fn from_browse(path: &CloudPath) -> Self {
        Self {
            route: Route::Browse,
            browse_path: Some(path.to_string()),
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
    pub sidebar_collapsed: bool,
    pub row_density: RowDensity,
    pub last_remote: Option<String>,
    pub startup_page: StartupPage,
    pub default_layout: PaneLayout,
    pub default_sort_col: SortColumn,
    pub default_sort_dir: SortDirection,
    pub show_hidden: bool,
    pub motion_pref: MotionPreference,
    pub probe_capabilities: bool,
    pub capability_timeout_ms: u64,
    pub browse_view_mode: BrowseViewMode,
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            width: DEFAULT_WINDOW_WIDTH,
            height: DEFAULT_WINDOW_HEIGHT,
            route: Route::Browse,
            tabs: vec![TabSnapshot::from_route(Route::Browse)],
            active_tab: 0,
            sidebar_collapsed: false,
            row_density: RowDensity::Comfortable,
            last_remote: None,
            startup_page: StartupPage::Home,
            default_layout: PaneLayout::Single,
            default_sort_col: SortColumn::Name,
            default_sort_dir: SortDirection::Ascending,
            show_hidden: true,
            motion_pref: MotionPreference::System,
            probe_capabilities: true,
            capability_timeout_ms: DEFAULT_CAPABILITY_TIMEOUT_MS,
            browse_view_mode: BrowseViewMode::List,
        }
    }
}

impl UiPrefs {
    pub(crate) fn initial_route(&self) -> Route {
        self.startup_page.resolve_route(self.route)
    }

    pub(crate) fn default_sort(&self) -> Sort {
        Sort {
            column: self.default_sort_col,
            direction: self.default_sort_dir,
        }
    }

    /// Geometry from a live window plus the route to restore, with the same
    /// minimum-size guard as loading from disk. One tab: the pre-tabs default.
    /// Production persists through [`Self::with_tabs`]; this constructor
    /// remains for the settings tests and as the legacy single-tab shape.
    #[cfg(test)]
    pub(crate) fn with_geometry(width: f32, height: f32, route: Route) -> Self {
        Self {
            width,
            height,
            route,
            tabs: vec![TabSnapshot::from_route(route)],
            active_tab: 0,
            ..Self::default()
        }
        .sanitized()
    }

    /// Geometry plus the full tab session, for the tab bar's persist path.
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
            ..Self::default()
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
        self.last_remote = self
            .last_remote
            .take()
            .and_then(|remote| sanitize_remote_token(&remote));
        self.capability_timeout_ms = normalize_capability_timeout_ms(self.capability_timeout_ms);
        self
    }
}

fn sanitize_remote_token(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || trimmed
            .chars()
            .any(|c| c.is_control() || matches!(c, '\\' | ':'))
        || trimmed.contains("..")
    {
        return None;
    }
    Some(trimmed.to_owned())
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

fn write_private_text_file(path: &Path, contents: &str) -> io::Result<()> {
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt as _;

    if let Some(parent) = path.parent() {
        olyvo_journal::ensure_data_dir(parent)?;
    }
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(path)?;
    olyvo_journal::ensure_private_file_mode(path)?;
    file.write_all(contents.as_bytes())?;
    file.flush()?;
    Ok(())
}

pub(crate) fn load_theme_pref() -> ThemePreference {
    let Some(path) = settings_path() else {
        return ThemePreference::System;
    };
    let Ok(raw) = fs::read_to_string(&path) else {
        return ThemePreference::System;
    };
    let _ = olyvo_journal::ensure_private_file_mode(&path);
    ThemePreference::from_key(&raw).unwrap_or(ThemePreference::System)
}

pub(crate) fn save_theme_pref(pref: ThemePreference) {
    if let Some(path) = settings_path() {
        let _ = write_private_text_file(&path, pref.key());
    }
}

#[allow(dead_code)]
pub(crate) fn save_theme_pref_async(pref: ThemePreference, executor: &BackgroundExecutor) {
    executor
        .spawn(async move { save_theme_pref(pref) })
        .detach();
}

pub(crate) fn load_theme_mode() -> ThemeMode {
    match load_theme_pref() {
        ThemePreference::Dark => ThemeMode::Dark,
        ThemePreference::Light | ThemePreference::System => ThemeMode::Light,
    }
}

pub(crate) fn save_theme_mode(mode: ThemeMode) {
    let pref = if mode.is_dark() {
        ThemePreference::Dark
    } else {
        ThemePreference::Light
    };
    save_theme_pref(pref);
}

pub(crate) fn load_ui_prefs() -> UiPrefs {
    let Some(path) = prefs_path() else {
        return UiPrefs::default();
    };
    let Ok(raw) = fs::read_to_string(&path) else {
        return UiPrefs::default();
    };
    let _ = olyvo_journal::ensure_private_file_mode(&path);
    parse_prefs(&raw).sanitized()
}

pub(crate) fn save_ui_prefs(prefs: &UiPrefs) {
    let Some(path) = prefs_path() else {
        return;
    };
    let _ = write_private_text_file(&path, &format_prefs(prefs));
}

#[allow(dead_code)]
pub(crate) fn save_ui_prefs_async(prefs: UiPrefs, executor: &BackgroundExecutor) {
    executor
        .spawn(async move { save_ui_prefs(&prefs) })
        .detach();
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
            "sidebar_collapsed" => {
                prefs.sidebar_collapsed = match value.trim() {
                    "true" | "1" => true,
                    "false" | "0" => false,
                    _ => prefs.sidebar_collapsed,
                };
            }
            "row_density" => {
                if let Some(density) = RowDensity::from_key(value.trim()) {
                    prefs.row_density = density;
                }
            }
            "last_remote" => {
                prefs.last_remote = sanitize_remote_token(value);
            }
            "startup_page" => {
                if let Some(page) = StartupPage::from_key(value) {
                    prefs.startup_page = page;
                }
            }
            "default_layout" => {
                if let Some(layout) = pane_layout_from_key(value) {
                    prefs.default_layout = layout;
                }
            }
            "default_sort_col" => {
                if let Some(col) = sort_column_from_key(value) {
                    prefs.default_sort_col = col;
                }
            }
            "default_sort_dir" => {
                if let Some(dir) = sort_direction_from_key(value) {
                    prefs.default_sort_dir = dir;
                }
            }
            "show_hidden" => {
                prefs.show_hidden = match value.trim() {
                    "true" | "1" => true,
                    "false" | "0" => false,
                    _ => prefs.show_hidden,
                };
            }
            "motion_pref" => {
                if let Some(pref) = MotionPreference::from_key(value) {
                    prefs.motion_pref = pref;
                }
            }
            "probe_capabilities" => {
                prefs.probe_capabilities = match value.trim() {
                    "true" | "1" => true,
                    "false" | "0" => false,
                    _ => prefs.probe_capabilities,
                };
            }
            "capability_timeout_ms" => {
                if let Ok(ms) = value.trim().parse::<u64>() {
                    prefs.capability_timeout_ms = normalize_capability_timeout_ms(ms);
                }
            }
            "browse_view_mode" => {
                if let Some(mode) = BrowseViewMode::from_key(value) {
                    prefs.browse_view_mode = mode;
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
                            tabs[index].browse_path = Some(path.to_string());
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
        "width={}\nheight={}\nroute={}\nactive_tab={}\nsidebar_collapsed={}\nrow_density={}\n\
         startup_page={}\ndefault_layout={}\ndefault_sort_col={}\ndefault_sort_dir={}\n\
         show_hidden={}\nmotion_pref={}\nprobe_capabilities={}\ncapability_timeout_ms={}\nbrowse_view_mode={}\n",
        prefs.width.round() as i64,
        prefs.height.round() as i64,
        prefs.route.key(),
        prefs.active_tab,
        prefs.sidebar_collapsed,
        prefs.row_density.key(),
        prefs.startup_page.key(),
        pane_layout_key(prefs.default_layout),
        sort_column_key(prefs.default_sort_col),
        sort_direction_key(prefs.default_sort_dir),
        prefs.show_hidden,
        prefs.motion_pref.key(),
        prefs.probe_capabilities,
        normalize_capability_timeout_ms(prefs.capability_timeout_ms),
        prefs.browse_view_mode.key(),
    );
    if let Some(last_remote) = &prefs.last_remote {
        raw.push_str(&format!("last_remote={last_remote}\n"));
    }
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
            apply_theme_tuning(cx);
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
        DEFAULT_CAPABILITY_TIMEOUT_MS, DEFAULT_WINDOW_HEIGHT, DEFAULT_WINDOW_WIDTH, MAX_TABS,
        MotionPreference, RowDensity, StartupPage, TabSnapshot, ThemePreference, UiPrefs,
        format_prefs, parse_prefs, write_private_text_file,
    };
    use crate::session::{PaneLayout, Route, SortColumn, SortDirection};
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

        write_private_text_file(&settings_file, ThemePreference::Dark.key()).unwrap();
        let prefs = UiPrefs::default();
        write_private_text_file(&window_file, &format_prefs(&prefs)).unwrap();

        assert_eq!(
            ThemePreference::from_key(&fs::read_to_string(&settings_file).unwrap()),
            Some(ThemePreference::Dark)
        );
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
}
