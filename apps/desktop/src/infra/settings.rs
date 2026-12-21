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
use crate::theme::typography::{TypographyPrefs, UiFontSize, UiFontWeight, UiTextContrast};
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
    sync::{Mutex, MutexGuard},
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

/// Optional idle-only index refresh. `Off` is the sole default and no timer is
/// armed until the user explicitly opts in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum AutoIndexRefreshInterval {
    #[default]
    Off,
    Every6Hours,
    Every12Hours,
    Every24Hours,
}

impl AutoIndexRefreshInterval {
    pub(crate) const ALL: [Self; 4] = [
        Self::Off,
        Self::Every6Hours,
        Self::Every12Hours,
        Self::Every24Hours,
    ];

    pub(crate) const fn key(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Every6Hours => "6h",
            Self::Every12Hours => "12h",
            Self::Every24Hours => "24h",
        }
    }

    pub(crate) fn from_key(raw: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|interval| interval.key() == raw.trim())
    }

    pub(crate) const fn seconds(self) -> Option<u64> {
        match self {
            Self::Off => None,
            Self::Every6Hours => Some(6 * 60 * 60),
            Self::Every12Hours => Some(12 * 60 * 60),
            Self::Every24Hours => Some(24 * 60 * 60),
        }
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Off => "关闭",
            Self::Every6Hours => "每 6 小时",
            Self::Every12Hours => "每 12 小时",
            Self::Every24Hours => "每 24 小时",
        }
    }
}

/// On-disk ceiling for the Grid / Gallery thumbnail cache, stored in
/// `settings.txt`.
///
/// Three fixed tiers keep the value a bounded enum: a hand-edited or corrupted
/// file can only fall back to the default, never to an arbitrary byte count
/// that would let the cache grow without a visible limit in Settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ThumbnailCacheBudget {
    Small32MiB,
    #[default]
    Default64MiB,
    Large128MiB,
}

impl ThumbnailCacheBudget {
    pub(crate) const ALL: [Self; 3] = [Self::Small32MiB, Self::Default64MiB, Self::Large128MiB];

    pub(crate) const fn key(self) -> &'static str {
        match self {
            Self::Small32MiB => "32",
            Self::Default64MiB => "64",
            Self::Large128MiB => "128",
        }
    }

    pub(crate) fn from_key(raw: &str) -> Option<Self> {
        let token = raw.trim();
        Self::ALL.into_iter().find(|tier| tier.key() == token)
    }

    pub(crate) const fn bytes(self) -> u64 {
        match self {
            Self::Small32MiB => 32 * 1024 * 1024,
            Self::Default64MiB => 64 * 1024 * 1024,
            Self::Large128MiB => 128 * 1024 * 1024,
        }
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Small32MiB => "32 MiB（节省磁盘）",
            Self::Default64MiB => "64 MiB（推荐）",
            Self::Large128MiB => "128 MiB（缓存更多缩略图）",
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

/// List trailing-column geometry lives in its own file so this module — which
/// owns every on-disk preference file — stays inside the `1,200`-line
/// implementation cap. It is re-exported here, the one import path the views
/// use (`crate::infra::settings::ListColumnWidths`).
#[path = "settings/list_column_widths.rs"]
mod list_column_widths;

pub(crate) use list_column_widths::{ListColumn, ListColumnWidths};

/// All preferences stored in `settings.txt`. The parser remains compatible
/// with the legacy single-token theme file and ignores unknown keys.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct AppSettings {
    pub(crate) theme: ThemePreference,
    pub(crate) list_column_widths: ListColumnWidths,
    pub(crate) thumbnail_cache_budget: ThumbnailCacheBudget,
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
/// the folders of the primary and (in two-pane layout) secondary panes. Only
/// these facts survive a restart; the rest of a page's state (selection,
/// history, scroll position) starts fresh.
///
/// `secondary_browse_path` is optional so a `window.txt` / `workspaces.json`
/// written before two-pane presets existed still loads: the field is simply
/// absent there and the right pane restores to its empty state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TabSnapshot {
    pub route: Route,
    pub browse_path: Option<String>,
    pub secondary_browse_path: Option<String>,
}

impl TabSnapshot {
    pub(crate) fn from_route(route: Route) -> Self {
        Self {
            route,
            browse_path: None,
            secondary_browse_path: None,
        }
    }

    /// A snapshot for a tab left on Browse, remembering its folder. The tab
    /// bar reads it from the active pane on persist.
    pub(crate) fn from_browse(path: &CloudPath) -> Self {
        Self::from_browse_with_secondary(path, None)
    }

    /// A snapshot for a Browse tab that may have both panes open; `secondary`
    /// is the right pane's folder, recorded only for a two-pane layout.
    pub(crate) fn from_browse_with_secondary(
        path: &CloudPath,
        secondary: Option<&CloudPath>,
    ) -> Self {
        Self {
            route: Route::Browse,
            browse_path: Some(path.to_string()),
            secondary_browse_path: secondary.map(ToString::to_string),
        }
    }
}

/// Structured transfer bandwidth policy. Persisted values are parsed as a
/// bounded integer enum; raw user strings never reach rclone argv.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum TransferBandwidthLimit {
    #[default]
    Unlimited,
    LimitKiBps(u32),
}

impl TransferBandwidthLimit {
    pub(crate) const PRESETS: [Self; 6] = [
        Self::Unlimited,
        Self::LimitKiBps(512),
        Self::LimitKiBps(1024),
        Self::LimitKiBps(2048),
        Self::LimitKiBps(5120),
        Self::LimitKiBps(10240),
    ];

    pub(crate) fn new(kibps: u32) -> Option<Self> {
        (1..=1024 * 1024)
            .contains(&kibps)
            .then_some(Self::LimitKiBps(kibps))
    }

    pub(crate) fn from_key(raw: &str) -> Option<Self> {
        match raw {
            "unlimited" => Some(Self::Unlimited),
            _ if !raw.is_empty() && raw.bytes().all(|byte| byte.is_ascii_digit()) => {
                raw.parse::<u32>().ok().and_then(Self::new)
            }
            _ => None,
        }
    }

    pub(crate) fn key(self) -> String {
        match self {
            Self::Unlimited => "unlimited".to_owned(),
            Self::LimitKiBps(value) => value.to_string(),
        }
    }

    pub(crate) fn kibps(self) -> Option<u32> {
        match self {
            Self::Unlimited => None,
            Self::LimitKiBps(value) => Some(value),
        }
    }

    pub(crate) fn label(self) -> String {
        match self {
            Self::Unlimited => "不限速".to_owned(),
            Self::LimitKiBps(kib) if kib % 1024 == 0 => {
                format!("已限速 {} MB/s", kib / 1024)
            }
            Self::LimitKiBps(kib) => format!("已限速 {kib} KB/s"),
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
    pub sidebar_width: f32,
    pub row_density: RowDensity,
    pub last_remote: Option<String>,
    pub startup_page: StartupPage,
    pub default_layout: PaneLayout,
    pub default_sort_col: SortColumn,
    pub default_sort_dir: SortDirection,
    pub show_hidden: bool,
    pub motion_pref: MotionPreference,
    pub typography: TypographyPrefs,
    pub probe_capabilities: bool,
    pub capability_timeout_ms: u64,
    pub browse_view_mode: BrowseViewMode,
    pub transfer_bandwidth_limit: TransferBandwidthLimit,
    pub auto_index_refresh: AutoIndexRefreshInterval,
    pub auto_update_check: bool,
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
            sidebar_width: 220.0,
            row_density: RowDensity::Comfortable,
            last_remote: None,
            startup_page: StartupPage::Home,
            default_layout: PaneLayout::Single,
            default_sort_col: SortColumn::Name,
            default_sort_dir: SortDirection::Ascending,
            show_hidden: true,
            motion_pref: MotionPreference::System,
            typography: TypographyPrefs::default(),
            probe_capabilities: true,
            capability_timeout_ms: DEFAULT_CAPABILITY_TIMEOUT_MS,
            browse_view_mode: BrowseViewMode::List,
            transfer_bandwidth_limit: TransferBandwidthLimit::Unlimited,
            auto_index_refresh: AutoIndexRefreshInterval::Off,
            auto_update_check: true,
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
        if !self.sidebar_width.is_finite()
            || self.sidebar_width < crate::theme::SIDEBAR_MIN_WIDTH
            || self.sidebar_width > crate::theme::SIDEBAR_MAX_WIDTH
        {
            self.sidebar_width = f32::from(crate::theme::SIDEBAR_WIDTH);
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
        if let TransferBandwidthLimit::LimitKiBps(value) = self.transfer_bandwidth_limit
            && TransferBandwidthLimit::new(value).is_none()
        {
            self.transfer_bandwidth_limit = TransferBandwidthLimit::Unlimited;
        }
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

// Theme and List-width changes use read-modify-write on the same file. Keep
// their background saves serialized so one preference cannot clobber the other
// or expose a partially written settings file to a concurrent load.
static SETTINGS_FILE_LOCK: Mutex<()> = Mutex::new(());

fn settings_file_lock() -> MutexGuard<'static, ()> {
    SETTINGS_FILE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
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

pub(crate) fn load_app_settings() -> AppSettings {
    let _guard = settings_file_lock();
    load_app_settings_unlocked()
}

fn load_app_settings_unlocked() -> AppSettings {
    let Some(path) = settings_path() else {
        return AppSettings::default();
    };
    let Ok(raw) = fs::read_to_string(&path) else {
        return AppSettings::default();
    };
    let _ = olyvo_journal::ensure_private_file_mode(&path);
    parse_settings(&raw)
}

pub(crate) fn load_theme_pref() -> ThemePreference {
    load_app_settings().theme
}

pub(crate) fn save_theme_pref(pref: ThemePreference) {
    let _guard = settings_file_lock();
    let mut settings = load_app_settings_unlocked();
    settings.theme = pref;
    save_app_settings(&settings);
}

#[allow(dead_code)]
pub(crate) fn save_theme_pref_async(pref: ThemePreference, executor: &BackgroundExecutor) {
    executor
        .spawn(async move { save_theme_pref(pref) })
        .detach();
}

pub(crate) fn save_list_column_widths(widths: ListColumnWidths) {
    let _guard = settings_file_lock();
    let mut settings = load_app_settings_unlocked();
    settings.list_column_widths = ListColumnWidths::new(widths.size, widths.modified);
    save_app_settings(&settings);
}

pub(crate) fn save_list_column_widths_async(
    widths: ListColumnWidths,
    executor: &BackgroundExecutor,
) {
    executor
        .spawn(async move { save_list_column_widths(widths) })
        .detach();
}

/// Persists the thumbnail cache budget on a background thread.
///
/// The tier itself is applied to the in-memory store immediately by the
/// caller, so the LRU eviction a smaller budget implies never waits for disk.
pub(crate) fn save_thumbnail_cache_budget_async(
    budget: ThumbnailCacheBudget,
    executor: &BackgroundExecutor,
) {
    executor
        .spawn(async move {
            let _guard = settings_file_lock();
            let mut settings = load_app_settings_unlocked();
            if settings.thumbnail_cache_budget == budget {
                return;
            }
            settings.thumbnail_cache_budget = budget;
            save_app_settings(&settings);
        })
        .detach();
}

fn save_app_settings(settings: &AppSettings) {
    if let Some(path) = settings_path() {
        let _ = write_private_text_file(&path, &format_settings(settings));
    }
}

fn parse_settings(raw: &str) -> AppSettings {
    let mut settings = AppSettings::default();
    let mut widths = ListColumnWidths::default();
    for line in raw.lines() {
        let Some((key, value)) = line.split_once('=') else {
            // Before settings became key-value based, the whole file was one
            // of `system`, `light` or `dark`.
            if let Some(theme) = ThemePreference::from_key(line) {
                settings.theme = theme;
            }
            continue;
        };
        match key.trim() {
            "theme" => {
                if let Some(theme) = ThemePreference::from_key(value) {
                    settings.theme = theme;
                }
            }
            "list_size_width" => {
                if let Ok(width) = value.trim().parse::<f32>() {
                    widths.size = width;
                }
            }
            "list_modified_width" => {
                if let Ok(width) = value.trim().parse::<f32>() {
                    widths.modified = width;
                }
            }
            "thumbnail_cache_budget" => {
                if let Some(budget) = ThumbnailCacheBudget::from_key(value) {
                    settings.thumbnail_cache_budget = budget;
                }
            }
            _ => {}
        }
    }
    settings.list_column_widths = ListColumnWidths::new(widths.size, widths.modified);
    settings
}

fn format_settings(settings: &AppSettings) -> String {
    let widths = ListColumnWidths::new(
        settings.list_column_widths.size,
        settings.list_column_widths.modified,
    );
    format!(
        "theme={}\nlist_size_width={}\nlist_modified_width={}\nthumbnail_cache_budget={}\n",
        settings.theme.key(),
        widths.size,
        widths.modified,
        settings.thumbnail_cache_budget.key(),
    )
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
            tab.secondary_browse_path = None;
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
            "sidebar_width" => {
                if let Ok(width) = value.trim().parse::<f32>() {
                    prefs.sidebar_width = width;
                }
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
            "ui_font_size" => {
                if let Some(size) = UiFontSize::from_key(value.trim()) {
                    prefs.typography.font_size = size;
                }
            }
            "ui_font_weight" => {
                if let Some(weight) = UiFontWeight::from_key(value.trim()) {
                    prefs.typography.font_weight = weight;
                }
            }
            "ui_text_contrast" => {
                if let Some(contrast) = UiTextContrast::from_key(value.trim()) {
                    prefs.typography.text_contrast = contrast;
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
            "auto_index_refresh" => {
                if let Some(interval) = AutoIndexRefreshInterval::from_key(value) {
                    prefs.auto_index_refresh = interval;
                }
            }
            "transfer_bwlimit" => {
                if let Some(limit) = TransferBandwidthLimit::from_key(value.trim()) {
                    prefs.transfer_bandwidth_limit = limit;
                }
            }
            "auto_update_check" => {
                prefs.auto_update_check = match value.trim() {
                    "true" | "1" => true,
                    "false" | "0" => false,
                    _ => prefs.auto_update_check,
                };
            }
            // One persisted tab per line: `tabs.<index>.route=<route>` and,
            // only for a tab left on Browse, `tabs.<index>.path=<remote:path>`
            // plus `tabs.<index>.secondary_path=<remote:path>` when the right
            // pane had a folder of its own. Older files lack the last line and
            // still restore.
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
                    "secondary_path" => {
                        // Same guard as `path`: only a path the grammar still
                        // accepts becomes a restorable right pane.
                        if value.trim().is_empty() {
                            tabs[index].secondary_browse_path = None;
                        } else if let Ok(path) = CloudPath::parse(value.trim()) {
                            tabs[index].secondary_browse_path = Some(path.to_string());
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
        "width={}\nheight={}\nroute={}\nactive_tab={}\nsidebar_collapsed={}\nsidebar_width={}\nrow_density={}\n\
         startup_page={}\ndefault_layout={}\ndefault_sort_col={}\ndefault_sort_dir={}\n\
         show_hidden={}\nmotion_pref={}\nui_font_size={}\nui_font_weight={}\nui_text_contrast={}\nprobe_capabilities={}\ncapability_timeout_ms={}\nbrowse_view_mode={}\ntransfer_bwlimit={}\nauto_index_refresh={}\nauto_update_check={}\n",
        prefs.width.round() as i64,
        prefs.height.round() as i64,
        prefs.route.key(),
        prefs.active_tab,
        prefs.sidebar_collapsed,
        prefs.sidebar_width.round() as i64,
        prefs.row_density.key(),
        prefs.startup_page.key(),
        pane_layout_key(prefs.default_layout),
        sort_column_key(prefs.default_sort_col),
        sort_direction_key(prefs.default_sort_dir),
        prefs.show_hidden,
        prefs.motion_pref.key(),
        prefs.typography.font_size.key(),
        prefs.typography.font_weight.key(),
        prefs.typography.text_contrast.key(),
        prefs.probe_capabilities,
        normalize_capability_timeout_ms(prefs.capability_timeout_ms),
        prefs.browse_view_mode.key(),
        prefs.transfer_bandwidth_limit.key(),
        prefs.auto_index_refresh.key(),
        prefs.auto_update_check,
    );
    if let Some(last_remote) = &prefs.last_remote {
        raw.push_str(&format!("last_remote={last_remote}\n"));
    }
    for (index, tab) in prefs.tabs.iter().enumerate() {
        raw.push_str(&format!("tabs.{}.route={}\n", index, tab.route.key()));
        if let Some(path) = &tab.browse_path {
            raw.push_str(&format!("tabs.{index}.path={path}\n"));
        }
        if let Some(path) = &tab.secondary_browse_path {
            raw.push_str(&format!("tabs.{index}.secondary_path={path}\n"));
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
        .child(format!(
            "Olyvo {} · 本地优先的多云盘客户端。",
            env!("CARGO_PKG_VERSION")
        ))
        .child(
            "复制安全模式：复制只写入目标位置，同名默认跳过；不会覆盖、删除或移动文件，也不会读取或显示 rclone 配置内容。",
        )
}

#[cfg(test)]
#[path = "settings_tests.rs"]
mod tests;
