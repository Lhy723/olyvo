//! Pure session state: routes, panes, selection, layout and banners.
//!
//! Every transition is a plain function over domain values, so navigation,
//! multi-selection and stale-result handling are unit-tested without a window.
//! [`crate::store::SessionStore`] owns one of these and executes the effects.

use olyvo_domain::{CloudEntry, CloudPath, CopyPreviewItem};
use std::collections::BTreeSet;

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListError {
    NotFound,
    CommandFailed(Option<i32>),
    Io(String),
    InvalidResponse,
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
    pub destination: CloudPath,
    pub items: Vec<CopyPreviewItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyUnavailable {
    NotBrowsing,
    NoDestination,
    NoSelection,
    SameLocation,
}

impl CopyUnavailable {
    pub fn message(self) -> &'static str {
        match self {
            Self::NotBrowsing => "请先打开一个文件夹，再选择要复制的项目。",
            Self::NoDestination => "切换到双栏布局并选择目标文件夹后，才能复制项目。",
            Self::NoSelection => "先选择要复制的项目。",
            Self::SameLocation => "源与目标是同一个文件夹，请切换目标栏到其他位置。",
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
        }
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
        if self.pane_layout != PaneLayout::TwoPane {
            return Err(CopyUnavailable::NoDestination);
        }
        let source = self.active();
        let destination = self.pane(self.destination());
        let source_path = source
            .location()
            .cloned()
            .ok_or(CopyUnavailable::NotBrowsing)?;
        let destination_path = destination
            .location()
            .cloned()
            .ok_or(CopyUnavailable::NoDestination)?;
        if source_path == destination_path {
            return Err(CopyUnavailable::SameLocation);
        }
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
            destination: destination_path,
            items,
        })
    }

    pub fn apply(&mut self, command: Command) -> Vec<Effect> {
        match command {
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
        }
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
                self.connection = connection;
                self.rclone_version = version;
                self.remotes = remotes;
                self.apply_probe_state();
                Vec::new()
            }
            Event::ListingFinished { request, result } => {
                let index = request.pane.index();
                match result {
                    Ok(entries) => {
                        self.panes[index].apply_listing(request, entries);
                        if self.connection == Connection::Probing {
                            self.connection = Connection::Ready;
                        }
                    }
                    Err(error) => {
                        let missing = self.panes[index].apply_listing_error(request, error);
                        if missing {
                            self.connection = Connection::MissingRclone;
                            self.remotes.clear();
                        }
                    }
                }
                Vec::new()
            }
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
                let remotes = self.remotes.clone();
                for pane in PaneId::ALL {
                    let state = &mut self.panes[pane.index()];
                    if state.remote_missing(&remotes) {
                        state.reset();
                    }
                }
                if self.remotes.is_empty() {
                    self.connection = Connection::NoRemotes;
                    self.reset_panes("尚未配置任何云盘");
                } else {
                    let status = format!("已连接 {} 个存储位置", self.remotes.len());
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    SetRoute(Route),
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
    Probe,
    SetTransferSnapshot(TransferSnapshot),
    DismissInterruptedBanner,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Probe { request: ProbeId },
    List { request: RequestId, path: CloudPath },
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
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn copy_adapter_requires_two_panes_and_a_selection() {
        let (mut session, _) = loaded_session(vec![
            entry("a.txt", false, Some(10)),
            entry("docs", true, None),
        ]);
        assert_eq!(
            session.copy_selection(),
            Err(CopyUnavailable::NoDestination)
        );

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
        assert_eq!(selection.destination.to_string(), "backup:Projects");
        assert_eq!(selection.items.len(), 2);
        assert_eq!(selection.items[0].name, "docs");
        assert!(selection.items[0].is_dir);
        assert_eq!(selection.items[1].name, "a.txt");
        assert!(!selection.items[1].is_dir);

        session.apply(Command::Navigate {
            pane: PaneId::Secondary,
            path: CloudPath::parse("drive:Projects").unwrap(),
        });
        assert_eq!(session.copy_selection(), Err(CopyUnavailable::SameLocation));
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
}
