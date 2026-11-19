//! Pure session state: routes, panes, selection, layout and banners.
//!
//! Every transition is a plain function over domain values, so navigation,
//! multi-selection and stale-result handling are unit-tested without a window.
//! [`crate::store::SessionStore`] owns one of these and executes the effects.

use crate::accounts_model::{AccountsCommand, AccountsEffect, AccountsState, ManagedAccount};
use crate::backend_config_model::{ConfigCommand, ConfigEffect, ConfigPageState};
use crate::index_model::{
    IndexAction, IndexFailure, IndexPhase, IndexScan, IndexSnapshot, ScanOutcome, index_phase,
};
use crate::recent_model::{RECENT_UI_LIMIT, RecentResults, group_recent_files};
use crate::search_model::{
    SearchNotice, SearchRequestId, SearchResults, SearchStatus, hit_parent_path,
};
use crate::setup_model::{RcloneState, SetupCommand, SetupEffect, SetupState};
use olyvo_catalog::SearchHit;
use olyvo_domain::{CloudEntry, CloudPath, CopyPreviewItem};
use std::collections::BTreeSet;
use std::fmt;
/// Rows moved by Page Up / Page Down in the table.
const PAGE_ROWS: usize = 10;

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
pub struct ProbeId(u64);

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
    Home,
    End,
    PageUp,
    PageDown,
}

/// Multi-row selection keyed by entry name (a stable cloud value), not by row
/// index, so sorting and filtering never point at a different file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Selection {
    rows: BTreeSet<String>,
    anchor: Option<String>,
    focus: Option<String>,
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

    fn clear(&mut self) {
        self.rows.clear();
        self.anchor = None;
        self.focus = None;
    }

    fn select_single(&mut self, name: &str) {
        self.rows.clear();
        self.rows.insert(name.to_owned());
        self.anchor = Some(name.to_owned());
        self.focus = Some(name.to_owned());
    }

    fn toggle(&mut self, name: &str) {
        if !self.rows.remove(name) {
            self.rows.insert(name.to_owned());
        }
        self.anchor = Some(name.to_owned());
        self.focus = Some(name.to_owned());
    }

    fn select_range(&mut self, names: &[String], anchor: Option<&str>, target: &str) {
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
    fn retain_visible(&mut self, visible: &[String]) {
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

#[derive(Debug, Clone, PartialEq, Eq)]
enum Listing {
    Idle,
    Loading,
    Loaded,
    Failed,
}

/// One browse pane. Both panes are owned by the session even in single-pane
/// layout, so switching layouts never loses a path or a selection.
#[derive(Debug, Clone)]
pub struct PaneState {
    location: Option<CloudPath>,
    back: Vec<CloudPath>,
    forward: Vec<CloudPath>,
    listing: Listing,
    entries: Vec<CloudEntry>,
    visible: Vec<usize>,
    filter: String,
    sort: Sort,
    selection: Selection,
    request: Option<RequestId>,
    error: Option<PaneError>,
    status: String,
}

impl PaneState {
    fn new(status: &str) -> Self {
        Self {
            location: None,
            back: Vec::new(),
            forward: Vec::new(),
            listing: Listing::Idle,
            entries: Vec::new(),
            visible: Vec::new(),
            filter: String::new(),
            sort: Sort::default(),
            selection: Selection::default(),
            request: None,
            error: None,
            status: status.to_owned(),
        }
    }

    pub fn location(&self) -> Option<&CloudPath> {
        self.location.as_ref()
    }

    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    pub fn is_loading(&self) -> bool {
        self.listing == Listing::Loading
    }

    pub fn pending_request(&self) -> Option<RequestId> {
        self.request
    }

    pub fn error(&self) -> Option<&PaneError> {
        self.error.as_ref()
    }

    pub fn filter(&self) -> &str {
        &self.filter
    }

    pub fn sort(&self) -> Sort {
        self.sort
    }

    pub fn status(&self) -> &str {
        &self.status
    }

    pub fn selection(&self) -> &Selection {
        &self.selection
    }

    pub fn total_count(&self) -> usize {
        self.entries.len()
    }

    pub fn rows_count(&self) -> usize {
        self.visible.len()
    }

    pub fn visible_row(&self, row_ix: usize) -> Option<&CloudEntry> {
        self.visible
            .get(row_ix)
            .and_then(|entry_ix| self.entries.get(*entry_ix))
    }

    pub fn visible_position_of(&self, name: &str) -> Option<usize> {
        self.visible
            .iter()
            .position(|entry_ix| self.entries[*entry_ix].name == name)
    }

    /// Selects one visible entry by name. Used by the search "show in browse"
    /// action after the folder's live listing arrived; a name the live listing
    /// no longer contains is never selected.
    pub fn select_name(&mut self, name: &str) -> bool {
        if self.visible_position_of(name).is_none() {
            return false;
        }
        self.selection.select_single(name);
        true
    }

    pub fn focus_position(&self) -> Option<usize> {
        self.selection
            .focus()
            .and_then(|name| self.visible_position_of(name))
    }

    /// Selected entries in visible order, so copy plans are deterministic.
    pub fn selected_entries(&self) -> Vec<CloudEntry> {
        self.visible
            .iter()
            .map(|entry_ix| &self.entries[*entry_ix])
            .filter(|entry| self.selection.contains(&entry.name))
            .cloned()
            .collect()
    }

    /// Selected entries plus their folder. `None` until a folder is open.
    pub fn selection_entries_with_path(&self) -> Option<(&CloudPath, Vec<CloudEntry>)> {
        Some((self.location.as_ref()?, self.selected_entries()))
    }

    pub fn visible_names(&self) -> Vec<String> {
        self.visible
            .iter()
            .map(|entry_ix| self.entries[*entry_ix].name.clone())
            .collect()
    }

    fn start_navigation(&mut self, path: CloudPath, request: RequestId) -> Effect {
        if let Some(current) = &self.location
            && current != &path
        {
            self.back.push(current.clone());
            self.forward.clear();
        }
        self.load(path, request)
    }

    fn load(&mut self, path: CloudPath, request: RequestId) -> Effect {
        let effect = Effect::List {
            request,
            path: path.clone(),
            scope: ConfigScope::default(),
        };
        self.location = Some(path.clone());
        self.listing = Listing::Loading;
        self.request = Some(request);
        self.entries.clear();
        self.visible.clear();
        self.filter.clear();
        self.selection.clear();
        self.error = None;
        self.status = format!("正在读取 {path} ...");
        effect
    }

    fn refresh(&mut self, request: RequestId) -> Option<Effect> {
        self.location.clone().map(|path| self.load(path, request))
    }

    fn go_back(&mut self, request: RequestId) -> Option<Effect> {
        let previous = self.back.pop()?;
        if let Some(current) = self.location.replace(previous.clone()) {
            self.forward.push(current);
        }
        Some(self.load(previous, request))
    }

    fn go_forward(&mut self, request: RequestId) -> Option<Effect> {
        let next = self.forward.pop()?;
        if let Some(current) = self.location.replace(next.clone()) {
            self.back.push(current);
        }
        Some(self.load(next, request))
    }

    fn up_path(&self) -> Option<CloudPath> {
        self.location
            .as_ref()
            .filter(|path| !path.is_root())
            .map(CloudPath::parent)
    }

    fn apply_listing(&mut self, request: RequestId, entries: Vec<CloudEntry>) {
        if self.request != Some(request) {
            return;
        }
        self.request = None;
        self.listing = Listing::Loaded;
        self.error = None;
        self.entries = entries;
        sort_entries(&mut self.entries, self.sort);
        self.recompute_visible();
        self.selection.clear();
        self.status = format!("{} 个项目", self.entries.len());
    }

    fn apply_listing_error(&mut self, request: RequestId, error: ListError) -> bool {
        if self.request != Some(request) {
            return false;
        }
        self.request = None;
        self.listing = Listing::Failed;
        self.entries.clear();
        self.visible.clear();
        self.selection.clear();
        let Some(path) = self.location.clone() else {
            return false;
        };
        self.status = error.message(&path);
        self.error = Some(PaneError {
            path,
            message: self.status.clone(),
        });
        matches!(error, ListError::NotFound)
    }

    fn reset(&mut self) {
        self.location = None;
        self.back.clear();
        self.forward.clear();
        self.listing = Listing::Idle;
        self.entries.clear();
        self.visible.clear();
        self.filter.clear();
        self.selection.clear();
        self.request = None;
        self.error = None;
        self.status = "请选择云盘开始浏览".to_owned();
    }

    fn recompute_visible(&mut self) {
        let filter = self.filter.to_lowercase();
        self.visible = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| filter.is_empty() || entry.name.to_lowercase().contains(&filter))
            .map(|(entry_ix, _)| entry_ix)
            .collect();
        let names = self.visible_names();
        self.selection.retain_visible(&names);
    }

    fn click_row(&mut self, row_ix: usize, modifiers: ClickModifiers) {
        let Some(entry_name) = self.visible_row(row_ix).map(|entry| entry.name.clone()) else {
            return;
        };
        let names = self.visible_names();
        if modifiers.shift {
            let anchor = self.selection.anchor.clone();
            self.selection
                .select_range(&names, anchor.as_deref(), &entry_name);
        } else if modifiers.command {
            self.selection.toggle(&entry_name);
        } else {
            self.selection.select_single(&entry_name);
        }
        self.status = selection_status(&self.selection);
    }

    fn move_focus(&mut self, movement: FocusMovement, extend: bool) {
        if self.visible.is_empty() {
            return;
        }
        let last = self.visible.len() - 1;
        let current = self
            .selection
            .focus()
            .and_then(|name| self.visible_position_of(name));
        let target = match (movement, current) {
            (FocusMovement::Down, Some(row)) => (row + 1).min(last),
            (FocusMovement::Down, None) => 0,
            (FocusMovement::Up, Some(row)) => row.saturating_sub(1),
            (FocusMovement::Up, None) => last,
            (FocusMovement::Home, _) => 0,
            (FocusMovement::End, _) => last,
            (FocusMovement::PageDown, Some(row)) => (row + PAGE_ROWS).min(last),
            (FocusMovement::PageDown, None) => 0,
            (FocusMovement::PageUp, Some(row)) => row.saturating_sub(PAGE_ROWS),
            (FocusMovement::PageUp, None) => last,
        };
        let Some(name) = self.visible_row(target).map(|entry| entry.name.clone()) else {
            return;
        };
        if extend {
            let names = self.visible_names();
            let anchor = self.selection.anchor.clone();
            self.selection
                .select_range(&names, anchor.as_deref(), &name);
        } else {
            self.selection.select_single(&name);
        }
        self.status = selection_status(&self.selection);
    }

    fn select_all(&mut self) {
        let names = self.visible_names();
        if names.is_empty() {
            return;
        }
        self.selection.rows = names.iter().cloned().collect();
        if self.selection.anchor.is_none() {
            self.selection.anchor = names.first().cloned();
        }
        if self.selection.focus.is_none() {
            self.selection.focus = names.last().cloned();
        }
        self.status = format!("已选择 {} 项", self.selection.len());
    }

    fn clear_selection(&mut self) {
        self.selection.clear();
        self.status = counts_status(self.rows_count(), self.entries.len(), &self.filter);
    }

    /// Opens a folder row, or explains why a file cannot be opened yet.
    fn activate_row(&mut self, row_ix: usize) -> Option<CloudPath> {
        let entry = self.visible_row(row_ix)?.clone();
        self.selection.select_single(&entry.name);
        if !entry.is_dir {
            self.status = format!("已选中：{}（下载将在后续里程碑实现）", entry.name);
            return None;
        }
        let path = self.location.as_ref()?.join(&entry.name).ok()?;
        self.status = format!("已选中：{}", entry.name);
        Some(path)
    }

    fn activate_selected(&mut self) -> Option<CloudPath> {
        let row = self
            .selection
            .focus()
            .and_then(|name| self.visible_position_of(name))
            .or_else(|| {
                self.selection
                    .rows()
                    .iter()
                    .next()
                    .and_then(|name| self.visible_position_of(name))
            })?;
        self.activate_row(row)
    }

    fn set_filter(&mut self, filter: String) {
        if self.filter == filter {
            return;
        }
        self.filter = filter;
        self.recompute_visible();
        self.status = counts_status(self.rows_count(), self.entries.len(), &self.filter);
    }

    fn sort_by(&mut self, column: SortColumn) {
        self.sort = self.sort.toggled(column);
        sort_entries(&mut self.entries, self.sort);
        self.recompute_visible();
    }

    fn remote_missing(&self, remotes: &[String]) -> bool {
        self.location
            .as_ref()
            .is_some_and(|path| !remotes.iter().any(|remote| remote == path.remote()))
    }
}

fn selection_status(selection: &Selection) -> String {
    if selection.len() > 1 {
        format!("已选中 {} 项", selection.len())
    } else if let Some(name) = selection.rows().iter().next() {
        format!("已选中：{name}")
    } else {
        "未选择项目".to_owned()
    }
}

fn counts_status(visible: usize, total: usize, filter: &str) -> String {
    if filter.is_empty() {
        format!("{total} 个项目")
    } else {
        format!("{visible} / {total} 个项目")
    }
}

fn size_key(entry: &CloudEntry) -> u64 {
    entry.bytes.unwrap_or(0)
}

fn sort_entries(entries: &mut [CloudEntry], sort: Sort) {
    entries.sort_by(|a, b| {
        // DESIGN.md: folders sort first by default, then the chosen column.
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| match (sort.column, sort.direction) {
                (SortColumn::Name, SortDirection::Ascending) => {
                    a.name.to_lowercase().cmp(&b.name.to_lowercase())
                }
                (SortColumn::Name, SortDirection::Descending) => {
                    b.name.to_lowercase().cmp(&a.name.to_lowercase())
                }
                (SortColumn::Size, direction) => {
                    let ordering = size_key(a).cmp(&size_key(b));
                    match direction {
                        SortDirection::Ascending => ordering,
                        SortDirection::Descending => ordering.reverse(),
                    }
                }
                (SortColumn::Modified, direction) => {
                    let ordering = a
                        .modified_at
                        .as_deref()
                        .unwrap_or("")
                        .cmp(b.modified_at.as_deref().unwrap_or(""));
                    match direction {
                        SortDirection::Ascending => ordering,
                        SortDirection::Descending => ordering.reverse(),
                    }
                }
            })
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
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
    query: String,
    status: SearchStatus,
    request: Option<SearchRequestId>,
    results: Option<SearchResults>,
    error: Option<IndexFailure>,
    notice: Option<SearchNotice>,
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
    status: RecentStatus,
    request: Option<RecentRequestId>,
    results: Option<RecentResults>,
    error: Option<IndexFailure>,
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
struct PendingReveal {
    pane: PaneId,
    request: RequestId,
    name: String,
}

#[derive(Debug, Clone)]
pub struct SessionState {
    route: Route,
    pane_layout: PaneLayout,
    active_pane: PaneId,
    panes: [PaneState; 2],
    connection: Connection,
    remotes: Vec<String>,
    rclone_version: Option<String>,
    probe_request: Option<ProbeId>,
    next_request: u64,
    inspector_open: bool,
    dock_expanded: bool,
    transfer_snapshot: TransferSnapshot,
    interrupted_dismissed: bool,
    index: IndexSnapshot,
    index_failure: Option<(IndexAction, IndexFailure)>,
    scanning: Option<IndexScan>,
    last_scan: Option<(String, ScanOutcome)>,
    search: SearchState,
    next_search: u64,
    recent: RecentState,
    next_recent: u64,
    pending_reveal: Option<PendingReveal>,
    accounts: AccountsState,
    setup: SetupState,
    config: ConfigPageState,
    /// Remotes that live only in the app-owned config. Used solely to choose
    /// the listing config scope; presence here is not "connected" evidence.
    app_owned_remotes: BTreeSet<String>,
    /// Subset of app-owned remotes with a successful live probe. Only these
    /// participate in the shell's connection state.
    verified_app_owned: BTreeSet<String>,
}

impl SessionState {
    pub fn new(route: Route) -> Self {
        Self {
            route,
            pane_layout: PaneLayout::Single,
            active_pane: PaneId::Primary,
            panes: [
                PaneState::new("请选择云盘开始浏览"),
                PaneState::new("选择目标位置"),
            ],
            connection: Connection::Probing,
            remotes: Vec::new(),
            rclone_version: None,
            probe_request: None,
            next_request: 0,
            inspector_open: false,
            dock_expanded: false,
            transfer_snapshot: TransferSnapshot::default(),
            interrupted_dismissed: false,
            index: IndexSnapshot::default(),
            index_failure: None,
            scanning: None,
            last_scan: None,
            search: SearchState::default(),
            next_search: 0,
            recent: RecentState::default(),
            next_recent: 0,
            pending_reveal: None,
            accounts: AccountsState::default(),
            setup: SetupState::default(),
            config: ConfigPageState::default(),
            app_owned_remotes: BTreeSet::new(),
            verified_app_owned: BTreeSet::new(),
        }
    }

    pub fn index_snapshot(&self) -> &IndexSnapshot {
        &self.index
    }

    pub fn index_phase(&self) -> IndexPhase {
        index_phase(&self.index, self.scanning.is_some())
    }

    pub fn scanning(&self) -> Option<&IndexScan> {
        self.scanning.as_ref()
    }

    pub fn last_scan(&self) -> Option<(&str, ScanOutcome)> {
        self.last_scan
            .as_ref()
            .map(|(remote, outcome)| (remote.as_str(), *outcome))
    }

    pub fn index_failure(&self) -> Option<(IndexAction, IndexFailure)> {
        self.index_failure
    }

    pub fn search(&self) -> &SearchState {
        &self.search
    }

    pub fn recent(&self) -> &RecentState {
        &self.recent
    }

    pub fn accounts(&self) -> &AccountsState {
        &self.accounts
    }

    pub fn set_reauth_identity(&mut self, identity: crate::account_gateway::AccountIdentity) {
        self.accounts.set_reauth_identity(identity);
    }

    pub fn setup(&self) -> &SetupState {
        &self.setup
    }

    pub fn config(&self) -> &ConfigPageState {
        &self.config
    }

    /// All remotes the shell may show as present (default-probed plus
    /// live-verified app-owned). Never includes merely configured remotes.
    pub fn visible_remotes(&self) -> Vec<String> {
        let mut remotes = self.remotes.clone();
        remotes.extend(
            self.verified_app_owned
                .iter()
                .map(|name| format!("app/{name}")),
        );
        remotes.sort();
        remotes.dedup();
        remotes
    }

    /// Registers remotes found in the app-owned config for listing scope only.
    pub fn set_app_owned_remotes(&mut self, remotes: Vec<String>) {
        self.app_owned_remotes = remotes.into_iter().collect();
        self.verified_app_owned
            .retain(|remote| self.app_owned_remotes.contains(remote));
        self.apply_probe_state();
    }

    /// Only call after a successful live probe of an app-owned remote.
    pub fn verify_app_owned_remote(&mut self, remote: String) {
        self.app_owned_remotes.insert(remote.clone());
        self.verified_app_owned.insert(remote);
        // A successful live probe is evidence of connectivity even if a prior
        // failure left the shell at NoRemotes.
        if matches!(self.connection, Connection::Probing | Connection::NoRemotes) {
            self.connection = Connection::Ready;
        }
        self.apply_probe_state();
    }

    /// Drop connected evidence for one remote while keeping its listing scope,
    /// so a failed probe cannot leave a stale "connected" label and the remote
    /// remains browsable/retryable with the app-owned config.
    pub fn unverify_app_owned_remote_keep_scope(&mut self, remote: &str) {
        self.verified_app_owned.remove(remote);
        self.apply_probe_state();
    }

    pub fn unverify_app_owned_remote(&mut self, remote: &str) {
        self.app_owned_remotes.remove(remote);
        self.verified_app_owned.remove(remote);
        self.apply_probe_state();
    }

    pub fn config_scope(&self, path: &CloudPath) -> ConfigScope {
        if path.is_app_owned() {
            ConfigScope::AppOwned
        } else {
            ConfigScope::Default
        }
    }

    /// Whether a query may be sent to the catalog. The index must exist and
    /// indexing must be on; a disabled index never answers a search.
    pub fn can_search(&self) -> bool {
        self.index.available && self.index.enabled
    }

    /// The request the store's debounce timer must fire, if any.
    pub fn pending_search(&self) -> Option<SearchRequestId> {
        (self.search.status == SearchStatus::Debouncing)
            .then_some(self.search.request)
            .flatten()
    }

    /// The two-pane destination folder offered by the copy dialog.
    pub fn copy_destination(&self) -> Option<&CloudPath> {
        if self.pane_layout != PaneLayout::TwoPane {
            return None;
        }
        self.pane(self.destination()).location()
    }

    pub fn route(&self) -> Route {
        self.route
    }

    pub fn pane_layout(&self) -> PaneLayout {
        self.pane_layout
    }

    pub fn active_pane(&self) -> PaneId {
        self.active_pane
    }

    pub fn pane(&self, pane: PaneId) -> &PaneState {
        &self.panes[pane.index()]
    }

    pub fn active(&self) -> &PaneState {
        self.pane(self.active_pane)
    }

    pub fn destination(&self) -> PaneId {
        self.active_pane.other()
    }

    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    pub fn remotes(&self) -> &[String] {
        &self.remotes
    }

    pub fn rclone_version(&self) -> Option<&str> {
        self.rclone_version.as_deref()
    }

    pub fn inspector_open(&self) -> bool {
        self.inspector_open
    }

    pub fn dock_expanded(&self) -> bool {
        self.dock_expanded
    }

    pub fn transfer_snapshot(&self) -> &TransferSnapshot {
        &self.transfer_snapshot
    }

    pub fn interrupted_banner(&self) -> Option<&TransferSnapshot> {
        (self.transfer_snapshot.interrupted > 0 && !self.interrupted_dismissed)
            .then_some(&self.transfer_snapshot)
    }

    /// Whether the active pane can offer "copy to the other pane" right now.
    pub fn copy_selection(&self) -> Result<CopySelection, CopyUnavailable> {
        let source = self.active();
        let source_path = source
            .location()
            .cloned()
            .ok_or(CopyUnavailable::NotBrowsing)?;
        let entries = source.selected_entries();
        if entries.is_empty() {
            return Err(CopyUnavailable::NoSelection);
        }
        let items = entries
            .into_iter()
            .map(|entry| CopyPreviewItem {
                name: entry.name,
                is_dir: entry.is_dir,
                bytes: entry.bytes,
            })
            .collect();
        Ok(CopySelection {
            source: source_path,
            items,
        })
    }

    pub fn apply(&mut self, command: Command) -> Vec<Effect> {
        let mut effects = match command {
            Command::NewTab | Command::CloseTab { .. } | Command::SelectTab { .. } => {
                // Handled by TabsState, which intercepts them before any page
                // state is reached; a page never opens or closes tabs.
                Vec::new()
            }
            // Results returning from background effects are handled by
            // TabsState too: a page result is never re-applied by a page.
            Command::SetupResult { .. } | Command::ConfigResult { .. } => Vec::new(),
            Command::SetRoute(route) => {
                self.route = route;
                Vec::new()
            }
            Command::SetPaneLayout(layout) => {
                self.pane_layout = layout;
                if layout == PaneLayout::Single {
                    self.active_pane = PaneId::Primary;
                }
                Vec::new()
            }
            Command::SetActivePane(pane) => {
                self.active_pane = match self.pane_layout {
                    PaneLayout::Single => PaneId::Primary,
                    PaneLayout::TwoPane => pane,
                };
                Vec::new()
            }
            Command::Navigate { pane, path } => self.navigate(pane, path),
            Command::NavigateUp { pane } => match self.pane(pane).up_path() {
                Some(parent) => self.navigate(pane, parent),
                None => Vec::new(),
            },
            Command::GoBack { pane } => self.go_back(pane),
            Command::GoForward { pane } => self.go_forward(pane),
            Command::Refresh { pane } => {
                let request = self.issue_request(pane);
                self.panes[pane.index()]
                    .refresh(request)
                    .into_iter()
                    .collect()
            }
            Command::ClickRow {
                pane,
                row,
                modifiers,
            } => {
                self.activate_pane(pane);
                self.panes[pane.index()].click_row(row, modifiers);
                Vec::new()
            }
            Command::MoveFocus {
                pane,
                movement,
                extend,
            } => {
                self.activate_pane(pane);
                self.panes[pane.index()].move_focus(movement, extend);
                Vec::new()
            }
            Command::SelectAll { pane } => {
                self.activate_pane(pane);
                self.panes[pane.index()].select_all();
                Vec::new()
            }
            Command::ClearSelection { pane } => {
                self.panes[pane.index()].clear_selection();
                Vec::new()
            }
            Command::ActivateSelected { pane } => self.activate_selected(pane),
            Command::ActivateRow { pane, row } => {
                self.activate_pane(pane);
                match self.panes[pane.index()].activate_row(row) {
                    Some(path) => self.navigate(pane, path),
                    None => Vec::new(),
                }
            }
            Command::SetFilter { pane, filter } => {
                self.panes[pane.index()].set_filter(filter);
                Vec::new()
            }
            Command::SortBy { pane, column } => {
                self.panes[pane.index()].sort_by(column);
                Vec::new()
            }
            Command::ToggleInspector => {
                self.inspector_open = !self.inspector_open;
                Vec::new()
            }
            Command::SetInspector(open) => {
                self.inspector_open = open;
                Vec::new()
            }
            Command::ToggleDock => {
                self.dock_expanded = !self.dock_expanded;
                Vec::new()
            }
            Command::SetSearchQuery(query) => self.set_search_query(query),
            Command::BeginSearch { request } => self.begin_search(request),
            Command::RetrySearch => self.retry_search(),
            Command::SetSearchNotice(notice) => {
                self.search.notice = notice;
                Vec::new()
            }
            Command::RevealHit { pane, hit } => self.reveal_hit(pane, hit),
            Command::LoadRecent => self.load_recent(),
            Command::DismissIndexFailure => {
                self.index_failure = None;
                Vec::new()
            }
            Command::Probe => self.probe(),
            Command::SetTransferSnapshot(snapshot) => {
                if snapshot.interrupted == 0 {
                    self.interrupted_dismissed = false;
                }
                self.transfer_snapshot = snapshot;
                Vec::new()
            }
            Command::DismissInterruptedBanner => {
                self.interrupted_dismissed = true;
                Vec::new()
            }
            Command::Accounts(command) => self.apply_accounts_command(command),
            Command::Setup(command) => self.apply_setup_command(command),
            Command::Config(command) => self
                .config
                .apply(command)
                .into_iter()
                .map(Effect::from)
                .collect(),
            Command::AppOwnedRemotesLoaded(remotes) => {
                self.set_app_owned_remotes(remotes);
                Vec::new()
            }
            Command::AppOwnedVerified(remote) => {
                self.verify_app_owned_remote(remote);
                Vec::new()
            }
            Command::AppOwnedRemoved(remote) => {
                self.unverify_app_owned_remote(&remote);
                Vec::new()
            }
            Command::AppOwnedProbeFailed(remote) => {
                self.unverify_app_owned_remote_keep_scope(&remote);
                Vec::new()
            }
            Command::OpenAppOwned { pane, path } => {
                self.app_owned_remotes.insert(path.remote_name().to_owned());
                self.navigate(pane, path.in_app_config())
            }
        };
        // Stamp the correct config scope on every list effect after state
        // updates, so navigation, refresh, back/forward and reveal all use the
        // same app-owned config path for a remote that lives only there.
        for effect in &mut effects {
            if let Effect::List { path, scope, .. } = effect {
                *scope = self.config_scope(path);
            }
        }
        effects
    }

    pub fn apply_event(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::ProbeFinished {
                request,
                connection,
                version,
                remotes,
            } => {
                if self.probe_request != Some(request) {
                    return Vec::new();
                }
                self.probe_request = None;
                self.connection = connection.clone();
                self.rclone_version = version.clone();
                self.remotes = remotes.clone();
                if connection == Connection::NoRemotes && !self.verified_app_owned.is_empty() {
                    self.connection = Connection::Ready;
                }
                self.apply_probe_state();
                let setup_state = RcloneState::from_probe(
                    version,
                    remotes,
                    connection == Connection::MissingRclone,
                    matches!(connection, Connection::Broken(_)),
                );
                let effects = self.setup.apply_probe(setup_state);
                effects.into_iter().map(Effect::from).collect()
            }
            Event::ListingFinished { request, result } => {
                let index = request.pane.index();
                // A reveal is only completed by the live listing it requested;
                // a superseded navigation drops it without selecting anything.
                let applied = self.panes[index].request == Some(request);
                if !applied {
                    if self
                        .pending_reveal
                        .as_ref()
                        .is_some_and(|reveal| reveal.request == request)
                    {
                        self.pending_reveal = None;
                    }
                    return Vec::new();
                }
                match result {
                    Ok(entries) => {
                        self.panes[index].apply_listing(request, entries);
                        if self.connection == Connection::Probing {
                            self.connection = Connection::Ready;
                        }
                        self.finish_reveal(request);
                    }
                    Err(error) => {
                        let missing = self.panes[index].apply_listing_error(request, error);
                        if missing {
                            self.connection = Connection::MissingRclone;
                            self.remotes.clear();
                        }
                        if self
                            .pending_reveal
                            .as_ref()
                            .is_some_and(|reveal| reveal.request == request)
                        {
                            self.pending_reveal = None;
                        }
                    }
                }
                Vec::new()
            }
            Event::IndexSnapshot(snapshot) => self.apply_index_snapshot(snapshot),
            Event::ScanStarted { remote } => {
                self.scanning = Some(IndexScan { remote, entries: 0 });
                Vec::new()
            }
            Event::ScanProgress { entries } => {
                if let Some(scan) = &mut self.scanning {
                    scan.entries = entries;
                }
                Vec::new()
            }
            Event::ScanFinished { remote, outcome } => {
                self.scanning = None;
                self.last_scan = Some((remote, outcome));
                Vec::new()
            }
            Event::SearchFinished { request, result } => {
                if self.search.request != Some(request)
                    || self.search.status != SearchStatus::Loading
                {
                    return Vec::new();
                }
                match result {
                    Ok(results) => {
                        self.search.status = SearchStatus::Ready;
                        self.search.results = Some(results);
                        self.search.error = None;
                    }
                    Err(failure) => {
                        self.search.status = SearchStatus::Error;
                        self.search.results = None;
                        self.search.error = Some(failure);
                    }
                }
                Vec::new()
            }
            Event::RecentFinished { request, result } => {
                if self.recent.request != Some(request)
                    || self.recent.status != RecentStatus::Loading
                {
                    return Vec::new();
                }
                match result {
                    Ok(response) => {
                        self.recent.status = RecentStatus::Ready;
                        self.recent.results = Some(group_recent_files(response, RECENT_UI_LIMIT));
                        self.recent.error = None;
                    }
                    Err(failure) => {
                        self.recent.status = RecentStatus::Error;
                        self.recent.results = None;
                        self.recent.error = Some(failure);
                    }
                }
                Vec::new()
            }
            Event::IndexCleared => {
                self.index = IndexSnapshot::default();
                self.index_failure = None;
                self.scanning = None;
                self.last_scan = None;
                self.search.results = None;
                self.search.error = None;
                self.search.status = SearchStatus::Idle;
                self.search.request = None;
                self.recent = RecentState::default();
                Vec::new()
            }
            Event::IndexFailure { action, failure } => {
                self.index_failure = Some((action, failure));
                Vec::new()
            }
            Event::AccountsAccountsSeeded { accounts } => {
                // seeding only adds display shells, never a connected badge.
                for account in accounts {
                    if !self
                        .accounts
                        .accounts
                        .iter()
                        .any(|a| a.remote == account.remote)
                    {
                        self.accounts.accounts.push(account);
                    }
                }
                Vec::new()
            }
        }
    }

    /// Seeds a local managed remote as an unverified account shell. This is
    /// display data only; the returned effect requests a live probe, and no
    /// local entry can set `ProbeStatus::Success`.
    pub fn seed_account_shell(&mut self, remote: &str) -> Vec<Effect> {
        self.accounts
            .seed_account_shell(remote)
            .into_iter()
            .map(Effect::from)
            .collect()
    }

    fn apply_accounts_command(&mut self, command: AccountsCommand) -> Vec<Effect> {
        self.accounts
            .apply(command)
            .into_iter()
            .map(Effect::from)
            .collect()
    }

    fn set_search_query(&mut self, query: String) -> Vec<Effect> {
        if self.search.query == query {
            return Vec::new();
        }
        let cancel = (self.search.status == SearchStatus::Loading)
            .then_some(self.search.request)
            .flatten();
        let empty = query.trim().is_empty();
        let request = if empty {
            None
        } else {
            self.next_search = self.next_search.wrapping_add(1);
            Some(SearchRequestId(self.next_search))
        };
        self.search = SearchState {
            query,
            status: if empty {
                SearchStatus::Idle
            } else {
                SearchStatus::Debouncing
            },
            request,
            results: None,
            error: None,
            notice: None,
        };
        cancel
            .map(|request| Effect::CancelSearch { request })
            .into_iter()
            .collect()
    }

    /// Starts a new search generation. The store schedules the 150 ms debounce
    /// for the returned id.
    fn arm_search(&mut self) -> Option<SearchRequestId> {
        if self.search.query.trim().is_empty() {
            return None;
        }
        self.next_search = self.next_search.wrapping_add(1);
        Some(SearchRequestId(self.next_search))
    }

    fn retry_search(&mut self) -> Vec<Effect> {
        if self.search.query.trim().is_empty()
            || matches!(
                self.search.status,
                SearchStatus::Loading | SearchStatus::Debouncing
            )
            || !self.can_search()
        {
            return Vec::new();
        }
        let request = self.arm_search();
        self.search.request = request;
        self.search.status = if request.is_some() {
            SearchStatus::Debouncing
        } else {
            SearchStatus::Idle
        };
        self.search.error = None;
        self.search.notice = None;
        Vec::new()
    }

    fn begin_search(&mut self, request: SearchRequestId) -> Vec<Effect> {
        if self.search.status != SearchStatus::Debouncing || self.search.request != Some(request) {
            return Vec::new();
        }
        if !self.can_search() {
            // Index off: the view shows the privacy CTA instead of a query.
            self.search.status = SearchStatus::Idle;
            self.search.request = None;
            return Vec::new();
        }
        self.search.status = SearchStatus::Loading;
        self.search.error = None;
        vec![Effect::Search {
            request,
            query: self.search.query.clone(),
        }]
    }

    fn apply_setup_command(&mut self, command: SetupCommand) -> Vec<Effect> {
        let is_open = matches!(command, SetupCommand::Open);
        let effects = self.setup.apply(command);
        // Keep the wizard's environment view in sync with the canonical probe
        // result; selection and live-probe state remain owned by SetupState.
        if is_open {
            let connection = self.connection.clone();
            let rclone = RcloneState::from_probe(
                self.rclone_version.clone(),
                self.remotes.clone(),
                connection == Connection::MissingRclone,
                matches!(connection, Connection::Broken(_)),
            );
            let synced = self.setup.apply_probe(rclone);
            debug_assert!(synced.is_empty());
        }
        effects.into_iter().map(Effect::from).collect()
    }

    fn apply_index_snapshot(&mut self, snapshot: IndexSnapshot) -> Vec<Effect> {
        let was_ready = self.can_search();
        let was_enabled = self.index.enabled;
        self.index = snapshot;
        // A snapshot says nothing about whether the previous user action
        // succeeded: several commands emit `Failed` and then a snapshot. The
        // failure is cleared by an explicit dismissal or by starting a new
        // index action, never by a snapshot in the same batch.
        let mut effects = Vec::new();
        if !was_ready
            && self.can_search()
            && !self.search.query.trim().is_empty()
            && matches!(self.search.status, SearchStatus::Idle)
        {
            let request = self.arm_search();
            self.search.request = request;
            self.search.status = SearchStatus::Debouncing;
        }
        // A newly enabled index can answer Recent; a disabled one must drop
        // its snapshot so no stale index rows are shown as current.
        if !was_enabled && self.index.enabled {
            effects.extend(self.load_recent());
        } else if was_enabled && !self.index.enabled {
            self.recent = RecentState::default();
        }
        effects
    }

    fn load_recent(&mut self) -> Vec<Effect> {
        if !self.can_search() {
            return Vec::new();
        }
        self.next_recent = self.next_recent.wrapping_add(1);
        let request = RecentRequestId(self.next_recent);
        self.recent = RecentState {
            status: RecentStatus::Loading,
            request: Some(request),
            results: None,
            error: None,
        };
        vec![Effect::Recent { request }]
    }

    /// Navigates the pane to the hit's parent folder and remembers the name to
    /// select **after** the live listing arrives. Nothing is selected from the
    /// index.
    fn reveal_hit(&mut self, pane: PaneId, hit: SearchHit) -> Vec<Effect> {
        let Ok(parent) = hit_parent_path(&hit) else {
            self.search.notice = Some(SearchNotice::Failure(
                crate::search_model::SearchActionFailure::UnsupportedAccount,
            ));
            return Vec::new();
        };
        let name = hit.name.clone();
        let effects = self.navigate(pane, parent);
        if let Some(Effect::List { request, .. }) = effects.first() {
            self.pending_reveal = Some(PendingReveal {
                pane,
                request: *request,
                name,
            });
        }
        effects
    }

    fn finish_reveal(&mut self, request: RequestId) {
        let Some(reveal) = self.pending_reveal.clone() else {
            return;
        };
        if reveal.request != request {
            return;
        }
        self.pending_reveal = None;
        let pane = &mut self.panes[reveal.pane.index()];
        if pane.select_name(&reveal.name) {
            pane.status = format!("已定位「{}」（已重新读取当前文件夹）", reveal.name);
        } else {
            pane.status = "索引中的这个项目已不存在；已显示重新读取的文件夹。".to_owned();
        }
    }

    fn activate_pane(&mut self, pane: PaneId) {
        if self.pane_layout == PaneLayout::TwoPane {
            self.active_pane = pane;
        } else {
            self.active_pane = PaneId::Primary;
        }
    }

    fn navigate(&mut self, pane: PaneId, path: CloudPath) -> Vec<Effect> {
        self.activate_pane(pane);
        let request = self.issue_request(pane);
        if self.connection == Connection::Probing {
            self.connection = Connection::Ready;
        }
        vec![self.panes[pane.index()].start_navigation(path, request)]
    }

    fn go_back(&mut self, pane: PaneId) -> Vec<Effect> {
        let request = self.issue_request(pane);
        self.panes[pane.index()]
            .go_back(request)
            .into_iter()
            .collect()
    }

    fn go_forward(&mut self, pane: PaneId) -> Vec<Effect> {
        let request = self.issue_request(pane);
        self.panes[pane.index()]
            .go_forward(request)
            .into_iter()
            .collect()
    }

    fn activate_selected(&mut self, pane: PaneId) -> Vec<Effect> {
        match self.panes[pane.index()].activate_selected() {
            Some(path) => self.navigate(pane, path),
            None => Vec::new(),
        }
    }

    fn issue_request(&mut self, pane: PaneId) -> RequestId {
        self.next_request = self.next_request.wrapping_add(1);
        RequestId {
            pane,
            sequence: self.next_request,
        }
    }

    fn probe(&mut self) -> Vec<Effect> {
        self.next_request = self.next_request.wrapping_add(1);
        let request = ProbeId(self.next_request);
        self.probe_request = Some(request);
        self.connection = Connection::Probing;
        vec![Effect::Probe { request }]
    }

    fn apply_probe_state(&mut self) {
        match &self.connection {
            Connection::Ready => {
                let remotes = self.visible_remotes();
                for pane in PaneId::ALL {
                    let state = &mut self.panes[pane.index()];
                    if state.remote_missing(&remotes) {
                        state.reset();
                    }
                }
                let visible = self.visible_remotes();
                if visible.is_empty() {
                    self.connection = Connection::NoRemotes;
                    self.reset_panes("尚未配置任何云盘");
                } else {
                    let status = format!("已连接 {} 个存储位置", visible.len());
                    self.set_idle_pane_status(&status);
                }
            }
            Connection::NoRemotes => self.reset_panes("尚未配置任何云盘"),
            Connection::MissingRclone => self.reset_panes("未检测到 rclone"),
            Connection::Broken(_) => self.reset_panes("rclone 命令执行失败"),
            Connection::Probing => {}
        }
    }

    fn reset_panes(&mut self, status: &str) {
        for pane in PaneId::ALL {
            let state = &mut self.panes[pane.index()];
            state.reset();
            state.status = status.to_owned();
        }
    }

    fn set_idle_pane_status(&mut self, status: &str) {
        for pane in PaneId::ALL {
            let state = &mut self.panes[pane.index()];
            if state.location.is_none() {
                state.status = status.to_owned();
            }
        }
    }

    /// Whether any pane still waits for this listing. Routing helper for
    /// [`TabsState`]: request ids are globally unique across tabs, so at most
    /// one tab can own a request.
    fn has_pending_listing(&self, request: RequestId) -> bool {
        self.panes.iter().any(|pane| pane.request == Some(request))
    }

    fn has_pending_probe(&self, request: ProbeId) -> bool {
        self.probe_request == Some(request)
    }

    fn has_pending_search(&self, request: SearchRequestId) -> bool {
        self.search.request == Some(request)
    }

    fn has_pending_recent(&self, request: RecentRequestId) -> bool {
        self.recent.request == Some(request)
    }

    /// Applies a probe result as environment truth without touching this
    /// session's own (possibly in-flight) probe request or its wizard page.
    /// Used to keep background tabs in sync when another tab's probe finished.
    fn sync_probe_result(
        &mut self,
        connection: &Connection,
        version: Option<&str>,
        remotes: &[String],
    ) {
        self.connection = connection.clone();
        self.rclone_version = version.map(str::to_owned);
        self.remotes = remotes.to_vec();
        if *connection == Connection::NoRemotes && !self.verified_app_owned.is_empty() {
            self.connection = Connection::Ready;
        }
        self.apply_probe_state();
    }

    /// A fresh Home page that starts informed: environment facts are copied
    /// from the source session, so a new tab never shows a stale "probing"
    /// shell. Page state (panes, search, wizard, dock) starts empty, and
    /// `request_base` reserves a globally unique request-id range for it.
    fn spawned_from(source: &SessionState, request_base: u64) -> SessionState {
        let mut state = Self::new(Route::Home);
        state.next_request = request_base;
        state.next_search = request_base;
        state.next_recent = request_base;
        state.connection = source.connection.clone();
        state.remotes = source.remotes.clone();
        state.rclone_version = source.rclone_version.clone();
        state.accounts = source.accounts.clone();
        state.index = source.index.clone();
        state.index_failure = source.index_failure;
        state.scanning = source.scanning.clone();
        state.last_scan = source.last_scan.clone();
        state.transfer_snapshot = source.transfer_snapshot.clone();
        state.interrupted_dismissed = source.interrupted_dismissed;
        state.app_owned_remotes = source.app_owned_remotes.clone();
        state.verified_app_owned = source.verified_app_owned.clone();
        state
    }
}

/// Upper bound on simultaneously open tabs. A small, hard cap keeps a stray
/// "new tab" loop from multiplying background listings; the M53 tab bar reads
/// the same constant to disable its "+" action.
pub const MAX_TABS: usize = 8;

/// Stable identity of one page tab. Ids are never reused, so a view can hold
/// one across closing other tabs, and a stale id is a safe no-op.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TabId(pub u64);

/// User-visible tab title, derived from page state: the Browse location's
/// tail for a browsing tab (the remote name at the root), the route label
/// otherwise. Derived, never stored, so it can never go stale.
pub fn tab_title(state: &SessionState) -> String {
    if state.route == Route::Browse {
        match state.active().location() {
            Some(path) if path.is_root() => path.remote().to_owned(),
            Some(path) => path
                .relative_path()
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .to_owned(),
            None => Route::Browse.label().to_owned(),
        }
    } else {
        state.route.label().to_owned()
    }
}

/// One tab: a stable id plus the full page state it remembers.
#[derive(Debug)]
pub struct TabState {
    id: TabId,
    state: SessionState,
}

impl TabState {
    pub fn id(&self) -> TabId {
        self.id
    }

    /// The full page state this tab remembers: route, panes, selection,
    /// history, banners — everything the single-window session owned before.
    pub fn state(&self) -> &SessionState {
        &self.state
    }

    /// Derived title for the tab bar.
    pub fn title(&self) -> String {
        tab_title(&self.state)
    }
}

/// The tabbed shell around per-page session state. Exactly one tab is active:
/// page commands apply to it, while environment facts (probe results, the
/// app-owned config registry, the dock snapshot, accounts) reach every tab so
/// a switch never shows stale shell state. Request-scoped results are routed
/// back to the tab that issued the request: every tab allocates ids from its
/// own disjoint range, so ownership is unambiguous even across switches and
/// closes. With a single tab the behaviour is identical to a bare
/// [`SessionState`].
#[derive(Debug)]
pub struct TabsState {
    tabs: Vec<TabState>,
    active: usize,
    next_tab_id: u64,
}

impl TabsState {
    pub fn new(initial_route: Route) -> Self {
        Self {
            tabs: vec![TabState {
                id: TabId(0),
                state: SessionState::new(initial_route),
            }],
            active: 0,
            next_tab_id: 1,
        }
    }

    /// Every open tab in tab-bar order.
    pub fn tabs(&self) -> &[TabState] {
        &self.tabs
    }

    /// The active tab's id (tab bar wiring).
    pub fn active_id(&self) -> TabId {
        self.tabs[self.active].id()
    }

    /// The page state the shell should render right now.
    pub fn active_state(&self) -> &SessionState {
        self.tabs()[self.active].state()
    }

    pub fn apply(&mut self, command: Command) -> Vec<Effect> {
        match command {
            Command::NewTab => self.new_tab(),
            Command::CloseTab { id } => self.close_tab(id),
            Command::SelectTab { id } => self.select_tab(id),
            // A debounce timer may fire after a switch; the search belongs to
            // the tab that armed it, not to whichever tab is active now.
            Command::BeginSearch { request } => self.apply_begin_search(request),
            // Setup/config results come back stamped with their owning tab:
            // applying them to the active tab would paste one page's outcome
            // onto another (a stuck `writing` spinner, a foreign notice, or a
            // live-list result accepted across coinciding per-tab generations).
            Command::SetupResult { owner, command } => {
                self.apply_page_result(owner, Command::Setup(command))
            }
            Command::ConfigResult { owner, command } => {
                self.apply_page_result(owner, Command::Config(command))
            }
            command if is_environment_command(&command) => self.apply_command_everywhere(command),
            command => {
                let owner = self.tabs[self.active].id();
                let effects = self.tabs[self.active].state.apply(command);
                stamp_owner(owner, effects)
            }
        }
    }

    pub fn apply_event(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::ProbeFinished {
                request,
                connection,
                version,
                remotes,
            } => self.apply_probe_finished(request, connection, version, remotes),
            Event::ListingFinished { request, result } => {
                self.apply_listing_finished(request, result)
            }
            Event::SearchFinished { request, result } => {
                self.apply_search_finished(request, result)
            }
            Event::RecentFinished { request, result } => {
                self.apply_recent_finished(request, result)
            }
            // Index, scan and seed events describe shell-wide truth; every tab
            // keeps its own consistent view of the global index.
            event => self.apply_event_everywhere(event),
        }
    }

    /// The active tab's pending debounced search, if any.
    pub fn pending_search(&self) -> Option<SearchRequestId> {
        self.tabs[self.active].state.pending_search()
    }

    /// Seeds an unverified account shell into every tab; only the active tab's
    /// effect is returned, so one remote is live-probed exactly once.
    pub fn seed_account_shell(&mut self, remote: &str) -> Vec<Effect> {
        self.apply_to_every_tab(|state| state.seed_account_shell(remote))
    }

    pub fn set_reauth_identity(&mut self, identity: crate::account_gateway::AccountIdentity) {
        for tab in &mut self.tabs {
            tab.state.set_reauth_identity(identity.clone());
        }
    }

    /// Applies to every tab, keeping only the active tab's effects so a
    /// broadcast never multiplies background work.
    fn apply_to_every_tab(
        &mut self,
        apply: impl FnMut(&mut SessionState) -> Vec<Effect>,
    ) -> Vec<Effect> {
        let mut apply = apply;
        let mut effects = Vec::new();
        for (index, tab) in self.tabs.iter_mut().enumerate() {
            let tab_effects = apply(&mut tab.state);
            if index == self.active {
                effects = tab_effects;
            }
        }
        effects
    }

    fn apply_command_everywhere(&mut self, command: Command) -> Vec<Effect> {
        self.apply_to_every_tab(move |state| state.apply(command.clone()))
    }

    fn apply_event_everywhere(&mut self, event: Event) -> Vec<Effect> {
        let mut effects = Vec::new();
        for tab in &mut self.tabs {
            effects.extend(tab.state.apply_event(event.clone()));
        }
        effects
    }

    fn new_tab(&mut self) -> Vec<Effect> {
        if self.tabs.len() >= MAX_TABS {
            return Vec::new();
        }
        let id = TabId(self.next_tab_id);
        self.next_tab_id = self.next_tab_id.wrapping_add(1);
        // Request ids are globally unique per tab: each tab owns a disjoint
        // 2^32-wide range of the u64 id space, so a finished result can always
        // be routed home even after switches or closes.
        let base = id.0.wrapping_mul(1 << 32);
        let state = SessionState::spawned_from(&self.tabs[self.active].state, base);
        self.tabs.push(TabState { id, state });
        self.active = self.tabs.len() - 1;
        Vec::new()
    }

    fn close_tab(&mut self, id: TabId) -> Vec<Effect> {
        // At least one tab always stays open.
        if self.tabs.len() <= 1 {
            return Vec::new();
        }
        let Some(index) = self.tabs.iter().position(|tab| tab.id() == id) else {
            return Vec::new();
        };
        self.tabs.remove(index);
        if index < self.active {
            self.active -= 1;
        } else if self.active == self.tabs.len() {
            // The active last tab was closed: move to its left neighbor.
            self.active -= 1;
        }
        Vec::new()
    }

    fn select_tab(&mut self, id: TabId) -> Vec<Effect> {
        if let Some(index) = self.tabs.iter().position(|tab| tab.id() == id) {
            self.active = index;
        }
        Vec::new()
    }

    fn apply_begin_search(&mut self, request: SearchRequestId) -> Vec<Effect> {
        let Some(index) = self
            .tabs
            .iter()
            .position(|tab| tab.state.has_pending_search(request))
        else {
            return Vec::new();
        };
        self.tabs[index]
            .state
            .apply(Command::BeginSearch { request })
    }

    /// Routes a setup/config result to the tab that owns it. A result whose
    /// tab has since been closed is dropped without touching any other tab,
    /// exactly like a stale listing.
    fn apply_page_result(&mut self, owner: TabId, command: Command) -> Vec<Effect> {
        let Some(index) = self.tabs.iter().position(|tab| tab.id() == owner) else {
            return Vec::new();
        };
        let effects = self.tabs[index].state.apply(command);
        stamp_owner(owner, effects)
    }

    fn apply_probe_finished(
        &mut self,
        request: ProbeId,
        connection: Connection,
        version: Option<String>,
        remotes: Vec<String>,
    ) -> Vec<Effect> {
        // A result for a request no tab owns is stale (its tab closed, or a
        // newer probe superseded it) and is dropped, exactly as before tabs.
        let Some(owner) = self
            .tabs
            .iter()
            .position(|tab| tab.state.has_pending_probe(request))
        else {
            return Vec::new();
        };
        let mut effects = Vec::new();
        for (index, tab) in self.tabs.iter_mut().enumerate() {
            if index == owner {
                let event = Event::ProbeFinished {
                    request,
                    connection: connection.clone(),
                    version: version.clone(),
                    remotes: remotes.clone(),
                };
                effects = tab.state.apply_event(event);
            } else {
                // Every other tab learns the same environment truth without
                // clearing its own in-flight probe request, if any.
                tab.state
                    .sync_probe_result(&connection, version.as_deref(), &remotes);
            }
        }
        effects
    }

    fn apply_listing_finished(
        &mut self,
        request: RequestId,
        result: Result<Vec<CloudEntry>, ListError>,
    ) -> Vec<Effect> {
        let Some(index) = self
            .tabs
            .iter()
            .position(|tab| tab.state.has_pending_listing(request))
        else {
            return Vec::new();
        };
        self.tabs[index]
            .state
            .apply_event(Event::ListingFinished { request, result })
    }

    fn apply_search_finished(
        &mut self,
        request: SearchRequestId,
        result: Result<SearchResults, IndexFailure>,
    ) -> Vec<Effect> {
        let Some(index) = self
            .tabs
            .iter()
            .position(|tab| tab.state.has_pending_search(request))
        else {
            return Vec::new();
        };
        self.tabs[index]
            .state
            .apply_event(Event::SearchFinished { request, result })
    }

    fn apply_recent_finished(
        &mut self,
        request: RecentRequestId,
        result: Result<olyvo_catalog::RecentFilesResponse, IndexFailure>,
    ) -> Vec<Effect> {
        let Some(index) = self
            .tabs
            .iter()
            .position(|tab| tab.state.has_pending_recent(request))
        else {
            return Vec::new();
        };
        self.tabs[index]
            .state
            .apply_event(Event::RecentFinished { request, result })
    }
}

/// Commands carrying environment truth — probe-derived connection, the
/// app-owned config registry, the transfer dock snapshot, the account list —
/// describe the whole shell, not one page: every tab applies them so a switch
/// never shows stale shell state.
fn is_environment_command(command: &Command) -> bool {
    matches!(
        command,
        Command::SetTransferSnapshot(_)
            | Command::DismissInterruptedBanner
            | Command::DismissIndexFailure
            | Command::AppOwnedRemotesLoaded(_)
            | Command::AppOwnedVerified(_)
            | Command::AppOwnedRemoved(_)
            | Command::AppOwnedProbeFailed(_)
            | Command::Accounts(_)
    )
}

/// Stamps page effects with the tab that produced them, so the store can
/// route each result home. Environment effects keep their payload: their
/// results are environment commands that broadcast on their own.
fn stamp_owner(owner: TabId, effects: Vec<Effect>) -> Vec<Effect> {
    effects
        .into_iter()
        .map(|effect| match effect {
            Effect::Setup {
                owner: from,
                effect,
            } => Effect::Setup {
                owner,
                effect: {
                    debug_assert_eq!(from, TabId(0), "page effect stamped twice");
                    effect
                },
            },
            Effect::Config {
                owner: from,
                effect,
            } => Effect::Config {
                owner,
                effect: {
                    debug_assert_eq!(from, TabId(0), "page effect stamped twice");
                    effect
                },
            },
            effect => effect,
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    SetRoute(Route),
    /// Opens a new tab seeded with the current shell facts, focused on Home.
    /// Constructed by the M53 tab bar and ⌘T.
    NewTab,
    /// Closes the tab with this id; at least one tab always remains, and
    /// closing the active tab selects an adjacent one. Unknown ids are no-ops.
    CloseTab {
        id: TabId,
    },
    /// Focuses the tab with this id. Unknown ids are no-ops.
    SelectTab {
        id: TabId,
    },
    SetPaneLayout(PaneLayout),
    SetActivePane(PaneId),
    Navigate {
        pane: PaneId,
        path: CloudPath,
    },
    NavigateUp {
        pane: PaneId,
    },
    GoBack {
        pane: PaneId,
    },
    GoForward {
        pane: PaneId,
    },
    Refresh {
        pane: PaneId,
    },
    ClickRow {
        pane: PaneId,
        row: usize,
        modifiers: ClickModifiers,
    },
    MoveFocus {
        pane: PaneId,
        movement: FocusMovement,
        extend: bool,
    },
    SelectAll {
        pane: PaneId,
    },
    ClearSelection {
        pane: PaneId,
    },
    ActivateSelected {
        pane: PaneId,
    },
    ActivateRow {
        pane: PaneId,
        row: usize,
    },
    SetFilter {
        pane: PaneId,
        filter: String,
    },
    SortBy {
        pane: PaneId,
        column: SortColumn,
    },
    ToggleInspector,
    SetInspector(bool),
    ToggleDock,
    SetSearchQuery(String),
    BeginSearch {
        request: SearchRequestId,
    },
    RetrySearch,
    SetSearchNotice(Option<SearchNotice>),
    RevealHit {
        pane: PaneId,
        hit: SearchHit,
    },
    LoadRecent,
    DismissIndexFailure,
    Probe,
    SetTransferSnapshot(TransferSnapshot),
    DismissInterruptedBanner,
    Accounts(AccountsCommand),
    Setup(SetupCommand),
    Config(ConfigCommand),
    /// A setup-page result returning from a background effect. The store
    /// re-wraps the finished work with the effect's owning tab so the shell
    /// applies it there, never on whichever tab is active when it lands.
    SetupResult {
        owner: TabId,
        command: SetupCommand,
    },
    /// A config-page result returning from a background effect; routed home
    /// like [`Command::SetupResult`].
    ConfigResult {
        owner: TabId,
        command: ConfigCommand,
    },
    /// App-owned remotes observed in the app-owned config file (not evidence
    /// of connectivity). Drives listing scope only.
    AppOwnedRemotesLoaded(Vec<String>),
    /// Only dispatch after a successful live probe through app-owned config.
    AppOwnedVerified(String),
    AppOwnedRemoved(String),
    /// Live probe failed after a write (or a write failed after backup). The
    /// config may have been restored; connected evidence must be dropped while
    /// listing scope is kept so the remote can still be retried.
    AppOwnedProbeFailed(String),
    /// Register a remote as app-owned and immediately browse it. Used by the
    /// Accounts card so listing uses the explicit app-owned config path.
    OpenAppOwned {
        pane: PaneId,
        path: CloudPath,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Probe {
        request: ProbeId,
    },
    List {
        request: RequestId,
        path: CloudPath,
        scope: ConfigScope,
    },
    Search {
        request: SearchRequestId,
        query: String,
    },
    CancelSearch {
        request: SearchRequestId,
    },
    Recent {
        request: RecentRequestId,
    },
    Accounts(AccountsEffect),
    Setup {
        owner: TabId,
        effect: SetupEffect,
    },
    Config {
        owner: TabId,
        effect: ConfigEffect,
    },
}

impl From<SetupEffect> for Effect {
    fn from(effect: SetupEffect) -> Self {
        Self::Setup {
            owner: TabId(0),
            effect,
        }
    }
}

impl From<ConfigEffect> for Effect {
    fn from(effect: ConfigEffect) -> Self {
        Self::Config {
            owner: TabId(0),
            effect,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    ProbeFinished {
        request: ProbeId,
        connection: Connection,
        version: Option<String>,
        remotes: Vec<String>,
    },
    ListingFinished {
        request: RequestId,
        result: Result<Vec<CloudEntry>, ListError>,
    },
    IndexSnapshot(IndexSnapshot),
    ScanStarted {
        remote: String,
    },
    ScanProgress {
        entries: u64,
    },
    ScanFinished {
        remote: String,
        outcome: ScanOutcome,
    },
    SearchFinished {
        request: SearchRequestId,
        result: Result<SearchResults, IndexFailure>,
    },
    RecentFinished {
        request: RecentRequestId,
        result: Result<olyvo_catalog::RecentFilesResponse, IndexFailure>,
    },
    IndexCleared,
    IndexFailure {
        action: IndexAction,
        failure: IndexFailure,
    },
    #[allow(dead_code)]
    AccountsAccountsSeeded {
        accounts: Vec<ManagedAccount>,
    },
}

/// Adapter from the account reducer's effects to the shell effect type.
impl From<AccountsEffect> for Effect {
    fn from(effect: AccountsEffect) -> Self {
        Effect::Accounts(effect)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index_model::IndexAccount;
    use crate::recent_model::{RECENT_UI_LIMIT, RecentResults, group_recent_files};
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
        crate::search_model::group_search_hits(olyvo_catalog::SearchResponse {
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
        let Effect::List {
            path,
            scope,
            request: _,
        } = effects[0].clone()
        else {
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
            session.config_scope(&CloudPath::parse("app/my_drive:").unwrap())
                == ConfigScope::AppOwned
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

    fn tab_ids(tabs: &TabsState) -> Vec<TabId> {
        tabs.tabs().iter().map(|tab| tab.id()).collect()
    }

    fn navigate_active(tabs: &mut TabsState, path: &str) {
        // The shell routes to Browse before navigating, matching app.rs.
        tabs.apply(Command::SetRoute(Route::Browse));
        tabs.apply(Command::Navigate {
            pane: PaneId::Primary,
            path: CloudPath::parse(path).unwrap(),
        });
    }

    #[test]
    fn a_new_tab_opens_home_and_keeps_the_original_page() {
        let mut tabs = TabsState::new(Route::Browse);
        navigate_active(&mut tabs, "drive:Docs");
        let first_id = tabs.active_id();

        tabs.apply(Command::NewTab);

        // The new tab becomes active and starts at Home with an empty browser.
        assert_eq!(tab_ids(&tabs), vec![first_id, TabId(1)]);
        assert_eq!(tabs.active_state().route(), Route::Home);
        assert!(
            tabs.active_state()
                .pane(PaneId::Primary)
                .location()
                .is_none()
        );
        // The first tab still remembers its browsing session.
        let first = tabs
            .tabs()
            .iter()
            .find(|tab| tab.id() == first_id)
            .unwrap()
            .state();
        assert_eq!(first.route(), Route::Browse);
        assert_eq!(
            first.pane(PaneId::Primary).location().unwrap().to_string(),
            "drive:Docs"
        );
    }

    #[test]
    fn a_spawned_tab_starts_with_the_current_environment_facts() {
        let mut tabs = TabsState::new(Route::Browse);
        tabs.apply_event(Event::IndexSnapshot(index_snapshot(
            true,
            vec![index_account("drive", true, AccountStatus::Complete, 7)],
        )));
        tabs.apply_event(Event::ScanStarted {
            remote: "drive".to_owned(),
        });
        tabs.apply_event(Event::ScanProgress { entries: 42 });

        tabs.apply(Command::NewTab);

        // A new tab never shows a stale "probing" shell or an empty index: the
        // shell facts are copied, while page state starts fresh.
        assert!(tabs.active_state().can_search());
        assert_eq!(tabs.active_state().index_snapshot().entries, 7);
        assert_eq!(tabs.active_state().scanning().unwrap().entries, 42);
    }

    #[test]
    fn closing_the_active_tab_selects_the_adjacent_tab() {
        let mut tabs = TabsState::new(Route::Home);
        tabs.apply(Command::NewTab);
        let middle = tabs.active_id();
        tabs.apply(Command::NewTab);
        let last = tabs.active_id();

        tabs.apply(Command::CloseTab { id: last });
        assert_eq!(tabs.active_id(), middle);
        tabs.apply(Command::CloseTab { id: middle });
        assert_eq!(tab_ids(&tabs), vec![TabId(0)]);
        assert_eq!(tabs.active_id(), TabId(0));
    }

    #[test]
    fn closing_a_leading_tab_keeps_the_active_index_pointing_at_the_same_tab() {
        let mut tabs = TabsState::new(Route::Home);
        let first = tabs.active_id();
        tabs.apply(Command::NewTab);
        let second = tabs.active_id();

        tabs.apply(Command::SelectTab { id: second });
        tabs.apply(Command::CloseTab { id: first });
        assert_eq!(tab_ids(&tabs), vec![second]);
        assert_eq!(tabs.active_id(), second);
    }

    #[test]
    fn the_last_tab_cannot_be_closed_and_unknown_ids_are_noops() {
        let mut tabs = TabsState::new(Route::Home);
        tabs.apply(Command::CloseTab { id: TabId(0) });
        assert_eq!(tab_ids(&tabs), vec![TabId(0)]);
        assert_eq!(tabs.active_id(), TabId(0));

        tabs.apply(Command::CloseTab { id: TabId(999) });
        tabs.apply(Command::SelectTab { id: TabId(999) });
        assert_eq!(tab_ids(&tabs), vec![TabId(0)]);
        assert_eq!(tabs.active_id(), TabId(0));
    }

    #[test]
    fn route_and_pane_state_stay_independent_per_tab() {
        let mut tabs = TabsState::new(Route::Home);
        navigate_active(&mut tabs, "drive:A");
        tabs.apply(Command::SetPaneLayout(PaneLayout::TwoPane));
        tabs.apply(Command::SetActivePane(PaneId::Secondary));
        let first = tabs.active_id();

        tabs.apply(Command::NewTab);
        let second = tabs.active_id();
        assert_eq!(tabs.active_state().pane_layout(), PaneLayout::Single);
        assert_eq!(tabs.active_state().active_pane(), PaneId::Primary);

        // Tab two navigates somewhere else; tab one must not move.
        navigate_active(&mut tabs, "backup:B");
        tabs.apply(Command::SelectTab { id: first });
        assert_eq!(tabs.active_state().route(), Route::Browse);
        assert_eq!(
            tabs.active_state()
                .pane(PaneId::Primary)
                .location()
                .unwrap()
                .to_string(),
            "drive:A"
        );
        assert_eq!(tabs.active_state().active_pane(), PaneId::Secondary);
        assert_eq!(tabs.active_state().pane_layout(), PaneLayout::TwoPane);

        tabs.apply(Command::SelectTab { id: second });
        assert_eq!(
            tabs.active_state()
                .pane(PaneId::Primary)
                .location()
                .unwrap()
                .to_string(),
            "backup:B"
        );
    }

    #[test]
    fn at_most_eight_tabs_can_be_open() {
        let mut tabs = TabsState::new(Route::Home);
        for _ in 1..MAX_TABS {
            tabs.apply(Command::NewTab);
        }
        assert_eq!(tabs.tabs().len(), MAX_TABS);
        let before = tab_ids(&tabs);

        // Over the cap the command is a no-op, not an error.
        tabs.apply(Command::NewTab);
        assert_eq!(tabs.tabs().len(), MAX_TABS);
        assert_eq!(tab_ids(&tabs), before);
    }

    #[test]
    fn tab_titles_derive_from_route_and_browse_location() {
        assert_eq!(tab_title(&SessionState::new(Route::Home)), "首页");
        assert_eq!(tab_title(&SessionState::new(Route::Transfers)), "传输");

        let plain = SessionState::new(Route::Browse);
        assert_eq!(tab_title(&plain), "浏览");
        let mut tabs = TabsState::new(Route::Browse);
        navigate_active(&mut tabs, "drive:Docs/Reports");
        assert_eq!(tab_title(tabs.active_state()), "Reports");

        // At a remote root the remote name is the meaningful tail.
        let mut root = TabsState::new(Route::Browse);
        navigate_active(&mut root, "drive:");
        assert_eq!(tab_title(root.active_state()), "drive");
    }

    #[test]
    fn listing_results_reach_the_tab_that_issued_the_request() {
        let mut tabs = TabsState::new(Route::Home);
        navigate_active(&mut tabs, "drive:A");
        let first_request = match &tabs.tabs()[0].state.panes[PaneId::Primary.index()].request {
            Some(request) => *request,
            None => panic!("navigate must record a pending listing"),
        };

        tabs.apply(Command::NewTab);
        navigate_active(&mut tabs, "backup:B");
        let second_request = match tabs.active_state().pane(PaneId::Primary).pending_request() {
            Some(request) => request,
            None => panic!("second navigate must record a pending listing"),
        };
        assert_ne!(first_request, second_request);

        // The active tab's result is applied; then a late result for the
        // first tab still finds its owner even though tab one is inactive.
        tabs.apply_event(Event::ListingFinished {
            request: second_request,
            result: Ok(vec![entry("b.txt", false, Some(1))]),
        });
        assert_eq!(tabs.active_state().pane(PaneId::Primary).total_count(), 1);
        tabs.apply_event(Event::ListingFinished {
            request: first_request,
            result: Ok(vec![entry("a.txt", false, Some(1))]),
        });
        assert_eq!(tabs.tabs()[0].state.pane(PaneId::Primary).total_count(), 1);
        assert_eq!(tabs.active_state().pane(PaneId::Primary).total_count(), 1);
    }

    #[test]
    fn results_for_closed_tabs_are_dropped_without_panicking() {
        let mut tabs = TabsState::new(Route::Home);
        navigate_active(&mut tabs, "drive:A");
        let closed_tab_request = match tabs.active_state().pane(PaneId::Primary).pending_request() {
            Some(request) => request,
            None => panic!("navigate must record a pending listing"),
        };
        let closed_tab = tabs.active_id();
        tabs.apply(Command::NewTab);
        assert_ne!(tabs.active_id(), closed_tab);

        // Close the tab that issued the listing request while another one is
        // open, so the shell keeps running.
        tabs.apply(Command::CloseTab { id: closed_tab });
        assert_eq!(tab_ids(&tabs).len(), 1);

        // The closed tab's request ids are never reused; a late result finds
        // no owner and is silently dropped without touching the active tab.
        tabs.apply_event(Event::ListingFinished {
            request: closed_tab_request,
            result: Ok(vec![entry("late.txt", false, Some(1))]),
        });
        assert!(tabs.active_state().pane(PaneId::Primary).error().is_none());
        assert_eq!(tabs.active_state().pane(PaneId::Primary).total_count(), 0);
        assert_eq!(tabs.active_state().route(), Route::Home);
        assert!(
            tabs.active_state()
                .pane(PaneId::Primary)
                .location()
                .is_none()
        );
    }

    #[test]
    fn environment_commands_and_events_reach_every_tab() {
        let mut tabs = TabsState::new(Route::Home);
        tabs.apply(Command::NewTab);
        tabs.apply(Command::NewTab);

        tabs.apply(Command::SetTransferSnapshot(TransferSnapshot {
            total: 3,
            interrupted: 1,
            resumable: 1,
            ..TransferSnapshot::default()
        }));
        for tab in tabs.tabs() {
            assert_eq!(tab.state.transfer_snapshot().interrupted, 1);
        }

        tabs.apply_event(Event::IndexSnapshot(index_snapshot(
            true,
            vec![index_account("drive", true, AccountStatus::Complete, 4)],
        )));
        for tab in tabs.tabs() {
            assert!(tab.state.can_search());
        }
    }

    #[test]
    fn switching_tabs_does_not_reset_global_services_or_in_flight_state() {
        let mut tabs = TabsState::new(Route::Search);
        tabs.apply_event(Event::IndexSnapshot(index_snapshot(
            true,
            vec![index_account("drive", true, AccountStatus::Complete, 10)],
        )));
        tabs.apply(Command::SetSearchQuery("report".to_owned()));
        let request = tabs.pending_search().expect("a query is pending");
        let first = tabs.active_id();

        tabs.apply(Command::NewTab);
        // The store only schedules the active tab's debounce, but the first
        // tab's query stays armed and its timer result still lands there.
        tabs.apply(Command::BeginSearch { request });
        tabs.apply_event(Event::SearchFinished {
            request,
            result: Ok(search_results(vec![search_hit("drive", "docs/a.txt")])),
        });
        tabs.apply(Command::SelectTab { id: first });
        assert_eq!(tabs.active_state().search().status(), SearchStatus::Ready);
        assert!(tabs.active_state().search().results().is_some());
    }

    #[test]
    fn app_owned_scope_survives_a_tab_spawn() {
        let mut tabs = TabsState::new(Route::Browse);
        tabs.apply(Command::AppOwnedRemotesLoaded(vec!["my_drive".to_owned()]));
        tabs.apply(Command::AppOwnedVerified("my_drive".to_owned()));

        tabs.apply(Command::NewTab);
        assert_eq!(
            tabs.active_state()
                .config_scope(&CloudPath::parse("app/my_drive:").unwrap()),
            ConfigScope::AppOwned
        );
        assert!(
            tabs.active_state()
                .visible_remotes()
                .contains(&"app/my_drive".to_owned())
        );
    }

    /// Arms a confirmed config write on the active tab's page, the same path
    /// the Add Cloud view drives through the reducer.
    fn arm_config_write(tabs: &mut TabsState, remote: &str) {
        let effects = tabs.apply(Command::Config(ConfigCommand::Open));
        let Effect::Config {
            effect: ConfigEffect::LoadCatalog { generation },
            ..
        } = effects[0].clone()
        else {
            panic!("open must load the catalog");
        };
        tabs.apply(Command::Config(ConfigCommand::LoadSucceeded {
            generation,
            catalog: config_catalog(),
        }));
        tabs.apply(Command::Config(ConfigCommand::SelectBackend(
            "webdav".to_owned(),
        )));
        tabs.apply(Command::Config(ConfigCommand::SetRemote(remote.to_owned())));
        tabs.apply(Command::Config(ConfigCommand::SetValue {
            id: config_url_option(),
            value: "https://example.com/dav".to_owned(),
        }));
        tabs.apply(Command::Config(ConfigCommand::BeginReview));
        tabs.apply(Command::Config(ConfigCommand::Confirm));
        let effects = tabs.apply(Command::Config(ConfigCommand::WriteAndConnect {
            secrets: Vec::new(),
        }));
        assert!(
            matches!(effects.as_slice(), [Effect::Config { .. }]),
            "a confirmed draft must emit one sink effect, got {effects:?}"
        );
        assert!(tabs.active_state().config().sink.is_writing());
    }

    fn config_catalog() -> crate::backend_config_model::CatalogView {
        use olyvo_rclone::{BackendOption, BackendOptionType, BackendSpec};
        crate::backend_config_model::CatalogView::from_specs(vec![BackendSpec {
            name: "webdav".to_owned(),
            description: "WebDAV".to_owned(),
            prefix: "webdav".to_owned(),
            aliases: Vec::new(),
            hidden: false,
            overview: None,
            options: vec![BackendOption {
                key: "url".to_owned(),
                provider: None,
                kind: BackendOptionType::String,
                required: true,
                is_password: false,
                sensitive: false,
                advanced: false,
                hide: 0,
                default: None,
                examples: Vec::new(),
                help: None,
            }],
        }])
    }

    fn config_url_option() -> crate::backend_config_model::OptionId {
        use olyvo_rclone::{BackendOption, BackendOptionType};
        crate::backend_config_model::OptionId::new(&BackendOption {
            key: "url".to_owned(),
            provider: None,
            kind: BackendOptionType::String,
            required: true,
            is_password: false,
            sensitive: false,
            advanced: false,
            hide: 0,
            default: None,
            examples: Vec::new(),
            help: None,
        })
    }

    #[test]
    fn config_results_route_to_the_owning_tab_after_a_switch() {
        let mut tabs = TabsState::new(Route::AddCloud);
        let owner = tabs.active_id();
        arm_config_write(&mut tabs, "drive");
        tabs.apply(Command::NewTab);
        let other = tabs.active_id();
        assert_ne!(owner, other);

        // Tab B's page has its own untouched sink state.
        assert!(!tabs.active_state().config().sink.is_writing());

        // The store reports A's finished write while B is active.
        tabs.apply(Command::ConfigResult {
            owner,
            command: ConfigCommand::SinkFinished {
                remote: "drive".to_owned(),
                result: Ok(()),
            },
        });
        // The outcome landed in A: no stuck spinner, correct success notice.
        let home_tab = tabs
            .tabs()
            .iter()
            .find(|tab| tab.id() == owner)
            .expect("owning tab is open")
            .state();
        assert!(!home_tab.config().sink.is_writing());
        assert_eq!(home_tab.config().sink.success(), Some("drive"));
        // B never saw A's outcome: no notice, no stuck writing state.
        let away_tab = tabs
            .tabs()
            .iter()
            .find(|tab| tab.id() == other)
            .expect("active tab is open")
            .state();
        assert!(!away_tab.config().sink.is_writing());
        assert!(away_tab.config().sink.success().is_none());
        assert!(away_tab.config().sink.failure().is_none());
    }

    #[test]
    fn a_config_result_for_a_closed_tab_is_dropped_without_touching_the_active_page() {
        let mut tabs = TabsState::new(Route::AddCloud);
        let owner = tabs.active_id();
        arm_config_write(&mut tabs, "drive");

        tabs.apply(Command::NewTab);
        tabs.apply(Command::CloseTab { id: owner });
        assert_eq!(tabs.active_id(), TabId(1));

        // The late result finds no owner and is silently dropped, exactly
        // like a stale listing; the surviving tab's page stays clean.
        tabs.apply(Command::ConfigResult {
            owner,
            command: ConfigCommand::SinkFinished {
                remote: "drive".to_owned(),
                result: Err(crate::backend_config_model::ConfigSinkFailure::WriteFailed),
            },
        });
        assert!(!tabs.active_state().config().sink.is_writing());
        assert!(tabs.active_state().config().sink.failure().is_none());
        assert!(tabs.active_state().config().sink.success().is_none());
    }

    #[test]
    fn setup_generation_results_never_cross_tabs() {
        let mut tabs = TabsState::new(Route::Setup);
        // Tab A selects a remote: its live listing starts at generation 1.
        let owner = tabs.active_id();
        let tab_a = &mut tabs.tabs[0].state;
        tab_a.setup.rclone = RcloneState::HasRemotes {
            version: Some("rclone v1.76.0".to_owned()),
            remotes: vec!["drive".to_owned()],
        };
        tab_a
            .setup
            .apply(SetupCommand::SelectRemote {
                remote: "drive".to_owned(),
            })
            .into_iter()
            .for_each(|effect| {
                let SetupEffect::LiveList { generation, .. } = effect else {
                    panic!("select must start a live listing");
                };
                assert_eq!(generation, 1);
            });

        // Tab B runs the same selection and coincidentally reaches the same
        // generation counter value — the collision the M52 finding describes.
        tabs.apply(Command::NewTab);
        let other = tabs.active_id();
        let active_ix = tabs.active;
        let tab_b = &mut tabs.tabs[active_ix].state;
        tab_b.setup.rclone = RcloneState::HasRemotes {
            version: Some("rclone v1.76.0".to_owned()),
            remotes: vec!["drive".to_owned()],
        };
        tab_b
            .setup
            .apply(SetupCommand::SelectRemote {
                remote: "drive".to_owned(),
            })
            .into_iter()
            .for_each(|effect| {
                let SetupEffect::LiveList { generation, .. } = effect else {
                    panic!("select must start a live listing");
                };
                assert_eq!(generation, 1);
            });

        // A's success arrives while B is active, addressed to A: it must land
        // in A and never decide B's probe outcome.
        tabs.apply(Command::SetupResult {
            owner,
            command: SetupCommand::ProbeSucceeded { generation: 1 },
        });
        let home_tab = tabs
            .tabs()
            .iter()
            .find(|tab| tab.id() == owner)
            .expect("owning tab is open")
            .state();
        assert!(home_tab.setup.connected());
        assert!(!tabs.active_state().setup.connected());
        let _ = other;
    }
}
