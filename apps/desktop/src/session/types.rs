//! Session value types shared by the pane state, the reducer and the views.

use crate::models::index_model::IndexFailure;
use crate::models::recent_model::RecentResults;
use crate::models::search_model::{SearchNotice, SearchRequestId, SearchResults, SearchStatus};
use olyvo_catalog::SearchHit;
use olyvo_domain::{CloudEntry, CloudPath, CopyPreviewItem};
use std::collections::BTreeSet;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PaneId {
    Primary,
    Secondary,
}

impl PaneId {
    pub const ALL: [Self; 2] = [Self::Primary, Self::Secondary];

    pub fn index(self) -> usize {
        match self {
            Self::Primary => 0,
            Self::Secondary => 1,
        }
    }

    pub fn other(self) -> Self {
        match self {
            Self::Primary => Self::Secondary,
            Self::Secondary => Self::Primary,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Primary => "primary",
            Self::Secondary => "secondary",
        }
    }
}

/// Top-level destinations reachable from the sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Setup,
    AddCloud,
    Home,
    Search,
    Accounts,
    Recent,
    Transfers,
    Settings,
    Browse,
}

impl Route {
    /// Stable key used by the persisted window preferences.
    pub fn key(self) -> &'static str {
        match self {
            Self::Setup => "setup",
            Self::AddCloud => "add-cloud",
            Self::Home => "home",
            Self::Search => "search",
            Self::Accounts => "accounts",
            Self::Recent => "recent",
            Self::Transfers => "transfers",
            Self::Settings => "settings",
            Self::Browse => "browse",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Some(match key {
            "setup" => Self::Setup,
            "add-cloud" => Self::AddCloud,
            "home" => Self::Home,
            "search" => Self::Search,
            "accounts" => Self::Accounts,
            "recent" => Self::Recent,
            "transfers" => Self::Transfers,
            "settings" => Self::Settings,
            "browse" => Self::Browse,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Setup => "配置向导",
            Self::AddCloud => "添加云端",
            Self::Home => "首页",
            Self::Search => "搜索",
            Self::Accounts => "账号",
            Self::Recent => "最近",
            Self::Transfers => "传输",
            Self::Settings => "设置",
            Self::Browse => "浏览",
        }
    }

    /// Maps legacy persisted routes into the Arc single-window workspace view
    /// and optional modal sheet.
    pub fn to_arc_state(self) -> (WorkspaceView, ActiveSheet) {
        match self {
            Self::Browse => (WorkspaceView::Browse, ActiveSheet::None),
            Self::Home => (WorkspaceView::Home, ActiveSheet::None),
            Self::Recent => (WorkspaceView::Recent, ActiveSheet::None),
            Self::Transfers => (WorkspaceView::Transfers, ActiveSheet::None),
            Self::Search => (WorkspaceView::Browse, ActiveSheet::CommandSearch),
            Self::AddCloud | Self::Accounts | Self::Setup => {
                (WorkspaceView::AddCloud, ActiveSheet::None)
            }
            Self::Settings => (WorkspaceView::Settings, ActiveSheet::None),
        }
    }
}

/// Live storage quota state for one configured cloud remote.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum RemoteQuotaState {
    #[default]
    Unprobed,
    Probing,
    Available(olyvo_rclone::StorageQuota),
    Unsupported,
    Unavailable,
}

/// Target remote passed to background storage-quota and reachability effects.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteProbeTarget {
    pub raw_name: String,
    pub remote_name: String,
    pub is_app_owned: bool,
}

/// Honest live-probe connectivity status shown in the Arc sidebar.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeStatus {
    Unprobed,
    Connected,
    Failed,
}

/// Configuration origin of a remote shown in the sidebar.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteSource {
    ManagedOAuth,
    AppOwned,
    Imported,
}

/// A configured cloud drive entry rendered in the Arc sidebar.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidebarRemote {
    pub raw_name: String,
    pub display_name: String,
    pub backend: Option<String>,
    pub source: RemoteSource,
    pub probe_status: ProbeStatus,
    pub is_app_owned: bool,
}

/// Main floating-island workspace surface in Option A (Arc Floating Canvas).
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WorkspaceView {
    #[default]
    Home,
    Browse,
    Recent,
    Transfers,
    AddCloud,
    Settings,
}

/// Contextual modal sheet / overlay mounted above the floating workspace.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ActiveSheet {
    #[default]
    None,
    CommandSearch,
    Help,
    /// `⌘⇧G` path jump; closes back to the active pane like the other modals.
    GoToPath,
    /// Read-only side-by-side comparison of the two selected pane files.
    FileCompare,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneLayout {
    Single,
    TwoPane,
}

impl PaneLayout {
    pub fn toggled(self) -> Self {
        match self {
            Self::Single => Self::TwoPane,
            Self::TwoPane => Self::Single,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortColumn {
    Name,
    Size,
    Modified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortDirection {
    Ascending,
    Descending,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sort {
    pub column: SortColumn,
    pub direction: SortDirection,
}

impl Default for Sort {
    fn default() -> Self {
        Self {
            column: SortColumn::Name,
            direction: SortDirection::Ascending,
        }
    }
}

impl Sort {
    /// Clicking the current column flips it; a new column starts ascending.
    pub fn toggled(self, column: SortColumn) -> Self {
        if self.column == column {
            Self {
                column,
                direction: match self.direction {
                    SortDirection::Ascending => SortDirection::Descending,
                    SortDirection::Descending => SortDirection::Ascending,
                },
            }
        } else {
            Self {
                column,
                direction: SortDirection::Ascending,
            }
        }
    }
}

/// Identifies one pane listing. Results carrying another id are stale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestId {
    pub pane: PaneId,
    pub sequence: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeId(pub(super) u64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Connection {
    Probing,
    Ready,
    MissingRclone,
    Broken(Option<i32>),
    NoRemotes,
}

/// Which rclone config a listing effect must use. `Default` keeps the
/// existing memory-only/default rclone behaviour; `AppOwned` routes through
/// the ADR-0012 app-owned config with an explicit `--config=<path>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConfigScope {
    #[default]
    Default,
    AppOwned,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListError {
    NotFound,
    CommandFailed(Option<i32>),
    Io(String),
    InvalidResponse,
    /// App-owned config path/remote could not be used. Never carries stderr.
    AppOwnedConfig(&'static str),
}

impl ListError {
    /// One actionable sentence per failure class: what happened and what to try.
    pub fn message(&self, path: &CloudPath) -> String {
        match self {
            Self::NotFound => "未检测到 rclone。请先安装 rclone，然后重试。".to_owned(),
            Self::CommandFailed(code) => {
                let code = code
                    .map(|code| code.to_string())
                    .unwrap_or_else(|| "未知".to_owned());
                format!(
                    "无法读取 {path}（退出码 {code}）。请检查网络连接或目录是否存在，然后重试，或返回上一级。"
                )
            }
            Self::Io(_) => "无法启动 rclone，请检查安装与文件权限后重试。".to_owned(),
            Self::InvalidResponse => {
                "rclone 返回了无法识别的数据，请确认 rclone 版本 >= 1.76.0 后重试。".to_owned()
            }
            Self::AppOwnedConfig(detail) => format!(
                "应用独占配置读取失败（{detail}）。请检查 ~/Library/Application Support/Olyvo/rclone.conf 与目录权限后重试；不会回退到你的 rclone 配置。"
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneError {
    pub path: CloudPath,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClickModifiers {
    pub command: bool,
    pub shift: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusMovement {
    Up,
    Down,
    /// One row left. In a grid this is one tile; in a list it is the same as
    /// `Up`, because there is no second axis.
    Left,
    /// One row right.
    Right,
    Home,
    End,
    PageUp,
    PageDown,
}

/// Multi-row selection keyed by entry name (a stable cloud value), not by row
/// index, so sorting and filtering never point at a different file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Selection {
    pub(super) rows: BTreeSet<String>,
    pub(super) anchor: Option<String>,
    pub(super) focus: Option<String>,
}

impl Selection {
    pub fn rows(&self) -> &BTreeSet<String> {
        &self.rows
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn contains(&self, name: &str) -> bool {
        self.rows.contains(name)
    }

    pub fn focus(&self) -> Option<&str> {
        self.focus.as_deref()
    }

    pub(super) fn clear(&mut self) {
        self.rows.clear();
        self.anchor = None;
        self.focus = None;
    }

    pub(super) fn select_single(&mut self, name: &str) {
        self.rows.clear();
        self.rows.insert(name.to_owned());
        self.anchor = Some(name.to_owned());
        self.focus = Some(name.to_owned());
    }

    pub(super) fn toggle(&mut self, name: &str) {
        if !self.rows.remove(name) {
            self.rows.insert(name.to_owned());
        }
        self.anchor = Some(name.to_owned());
        self.focus = Some(name.to_owned());
    }

    pub(super) fn select_range(&mut self, names: &[String], anchor: Option<&str>, target: &str) {
        let Some(target_pos) = names.iter().position(|name| name == target) else {
            return;
        };
        let anchor_pos = anchor
            .and_then(|anchor| names.iter().position(|name| name == anchor))
            .unwrap_or(target_pos);
        let (start, end) = if anchor_pos <= target_pos {
            (anchor_pos, target_pos)
        } else {
            (target_pos, anchor_pos)
        };
        self.rows = names[start..=end].iter().cloned().collect();
        self.focus = Some(target.to_owned());
    }

    /// Drops selected or focused names that the filter no longer shows.
    pub(super) fn retain_visible(&mut self, visible: &[String]) {
        let visible: BTreeSet<&str> = visible.iter().map(String::as_str).collect();
        self.rows.retain(|name| visible.contains(name.as_str()));
        if self
            .anchor
            .as_deref()
            .is_some_and(|anchor| !visible.contains(anchor))
        {
            self.anchor = None;
        }
        if self
            .focus
            .as_deref()
            .is_some_and(|focus| !visible.contains(focus))
        {
            self.focus = None;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrefillSource {
    MemoryCache,
    CatalogIndex,
}

impl PrefillSource {
    pub const fn status_suffix(self) -> &'static str {
        match self {
            Self::MemoryCache => "来自缓存，正在后台刷新…",
            Self::CatalogIndex => "来自本地索引缓存，正在校准…",
        }
    }
}

/// What the copy dialog needs, resolved from the session by a narrow adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopySelection {
    pub source: CloudPath,
    pub items: Vec<CopyPreviewItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyUnavailable {
    NotBrowsing,
    NoSelection,
}

impl CopyUnavailable {
    pub fn message(self) -> &'static str {
        match self {
            Self::NotBrowsing => "请先打开一个文件夹，再选择要复制的项目。",
            Self::NoSelection => "先选择要复制的项目。",
        }
    }
}

/// One side of the read-only "对比所选两文件" card: the folder being browsed
/// plus the single file selected inside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileCompareTarget {
    pub parent: CloudPath,
    pub entry: CloudEntry,
}

impl FileCompareTarget {
    /// Full cloud path of the selected file. `None` only when the entry name is
    /// not a legal path component, which never reaches a probe.
    pub fn path(&self) -> Option<CloudPath> {
        self.parent.join(&self.entry.name).ok()
    }

    /// The compare card's view of one indexed search hit.
    ///
    /// `None` for a directory, an account name that cannot form a legal
    /// `CloudPath`, or a parent path that fails the same rules — exactly the
    /// conditions that already block the index-backed preview action. The card
    /// never invents a location it cannot read.
    pub fn from_hit(hit: &SearchHit) -> Option<Self> {
        let (parent, entry) = crate::models::search_model::preview_from_hit(hit)?;
        Some(Self { parent, entry })
    }
}

/// The two files the compare card shows side by side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileComparePair {
    pub left: FileCompareTarget,
    pub right: FileCompareTarget,
}

/// Activation gate for "对比所选两文件": the two-pane layout, with exactly one
/// *file* selected on each side.
///
/// The two names need not match — comparing `report_v1.pdf` with
/// `report_final.pdf` is the whole point of the card. A folder selection, an
/// empty or multi-row selection, or the single-pane layout returns `None` so
/// the toolbar button stays disabled instead of opening an empty comparison.
pub fn compare_pair_gate(
    layout: PaneLayout,
    left: Option<FileCompareTarget>,
    right: Option<FileCompareTarget>,
) -> Option<FileComparePair> {
    if layout != PaneLayout::TwoPane {
        return None;
    }
    let (left, right) = (left?, right?);
    if left.entry.is_dir || right.entry.is_dir {
        return None;
    }
    Some(FileComparePair { left, right })
}

/// Activation gate for "对比前两项" inside a duplicate candidate group.
///
/// Unlike [`compare_pair_gate`] this does not need the two-pane layout: the pair
/// comes from one indexed group, not from the panes. It still refuses a missing
/// side, a folder, an unjoinable cloud path, and two entries that resolve to the
/// same cloud location — one file is not two copies.
pub fn duplicate_compare_pair(
    left: Option<FileCompareTarget>,
    right: Option<FileCompareTarget>,
) -> Option<FileComparePair> {
    let (left, right) = (left?, right?);
    if left.entry.is_dir || right.entry.is_dir {
        return None;
    }
    if left.path().is_none() || right.path().is_none() {
        return None;
    }
    if left.parent == right.parent && left.entry.name == right.entry.name {
        return None;
    }
    Some(FileComparePair { left, right })
}

/// Local transfer facts owned by the session: the dock and banner read these.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TransferSnapshot {
    pub total: usize,
    pub interrupted: usize,
    pub resumable: usize,
    pub load_error: Option<String>,
    pub skipped_lines: usize,
    pub ignored_events: usize,
    pub journal_path: Option<String>,
}

/// Search field, request and results. The query text is user data and is never
/// logged; `Debug` prints only its length.
#[derive(Clone, PartialEq, Eq)]
pub struct SearchState {
    pub(super) query: String,
    pub(super) status: SearchStatus,
    pub(super) request: Option<SearchRequestId>,
    pub(super) results: Option<SearchResults>,
    pub(super) error: Option<IndexFailure>,
    pub(super) notice: Option<SearchNotice>,
}

impl Default for SearchState {
    fn default() -> Self {
        Self {
            query: String::new(),
            status: SearchStatus::Idle,
            request: None,
            results: None,
            error: None,
            notice: None,
        }
    }
}

impl fmt::Debug for SearchState {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SearchState")
            .field("query_len", &self.query.chars().count())
            .field("status", &self.status)
            .field("request", &self.request)
            .field("results", &self.results)
            .field("error", &self.error)
            .field("notice", &self.notice)
            .finish_non_exhaustive()
    }
}

impl SearchState {
    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn status(&self) -> SearchStatus {
        self.status
    }

    #[cfg(test)]
    pub fn request(&self) -> Option<SearchRequestId> {
        self.request
    }

    pub fn results(&self) -> Option<&SearchResults> {
        self.results.as_ref()
    }

    pub fn error(&self) -> Option<IndexFailure> {
        self.error
    }

    pub fn notice(&self) -> Option<SearchNotice> {
        self.notice
    }
}

/// One recent-files generation. Incremented whenever the snapshot is
/// requested; late or duplicate worker events for older ids are dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RecentRequestId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecentStatus {
    Idle,
    Loading,
    Ready,
    Error,
}

/// Index-backed Recent state. Entries are a snapshot: actions must re-list the
/// live parent folder, never write from these rows.
#[derive(Clone, PartialEq, Eq)]
pub struct RecentState {
    pub(super) status: RecentStatus,
    pub(super) request: Option<RecentRequestId>,
    pub(super) results: Option<RecentResults>,
    pub(super) error: Option<IndexFailure>,
}

impl Default for RecentState {
    fn default() -> Self {
        Self {
            status: RecentStatus::Idle,
            request: None,
            results: None,
            error: None,
        }
    }
}

impl fmt::Debug for RecentState {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RecentState")
            .field("status", &self.status)
            .field("request", &self.request)
            .field("results", &self.results)
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

impl RecentState {
    pub fn status(&self) -> RecentStatus {
        self.status
    }

    pub fn results(&self) -> Option<&RecentResults> {
        self.results.as_ref()
    }

    pub fn error(&self) -> Option<IndexFailure> {
        self.error
    }
}

/// A search result waiting for its folder's live listing before it may be
/// selected. It is only completed from a fresh listing, never from the index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingReveal {
    pub(super) pane: PaneId,
    pub(super) request: RequestId,
    pub(super) name: String,
}
