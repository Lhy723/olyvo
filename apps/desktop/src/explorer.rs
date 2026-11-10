//! Browsing pane: header with breadcrumb and filter, file table, listing state
//! and status line. One window hosts two independent panes.

use crate::ui::{centered_panel, format_modified_short, human_bytes, sort_entries};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    status_bar::StatusBar,
    table::{Column, ColumnSort, DataTable, TableDelegate, TableEvent, TableSelection, TableState},
    v_flex,
};
use gpui_kit::*;
use olyvo_domain::{CloudEntry, CloudPath};
use olyvo_rclone::{RcloneClient, RcloneError};

/// Which half of the explorer split a pane occupies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneSide {
    Left,
    Right,
}

impl PaneSide {
    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
        }
    }

    pub(crate) fn other(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
        }
    }
}

/// Table data source. It owns the full listing plus the filtered rows that the
/// table currently shows.
struct FileTableDelegate {
    /// Untouched listing, kept so filter changes never need a new request.
    all_entries: Vec<CloudEntry>,
    /// Rows currently visible: filtered from `all_entries`, in the applied order.
    entries: Vec<CloudEntry>,
    filter: String,
    columns: Vec<Column>,
    /// Last applied sort, re-applied when a new listing arrives.
    sort: Option<(usize, ColumnSort)>,
    busy: bool,
}

impl FileTableDelegate {
    fn new() -> Self {
        Self {
            all_entries: Vec::new(),
            entries: Vec::new(),
            filter: String::new(),
            columns: vec![
                Column::new("name", "名称").width(px(200.)).sortable(),
                Column::new("size", "大小")
                    .width(px(70.))
                    .text_right()
                    .sortable(),
                Column::new("modified", "修改时间").width(px(120.)),
            ],
            sort: None,
            busy: false,
        }
    }

    fn entry(&self, row_ix: usize) -> Option<&CloudEntry> {
        self.entries.get(row_ix)
    }

    /// Row index of `name` in the currently visible rows, if present.
    pub fn visible_position_of(&self, name: &str) -> Option<usize> {
        self.entries.iter().position(|entry| entry.name == name)
    }

    fn visible_count(&self) -> usize {
        self.entries.len()
    }

    fn total_count(&self) -> usize {
        self.all_entries.len()
    }

    fn set_entries(&mut self, mut entries: Vec<CloudEntry>) {
        if let Some((col_ix, sort)) = self.sort {
            sort_entries(&mut entries, col_ix, sort);
        }
        self.all_entries = entries;
        self.apply_filter();
    }

    fn set_filter(&mut self, filter: &str) {
        let filter = filter.to_lowercase();
        if self.filter == filter {
            return;
        }
        self.filter = filter;
        self.apply_filter();
    }

    /// Recompute the visible rows from the full listing. `all_entries` already
    /// carries the applied sort, so filtering preserves the requested order.
    fn apply_filter(&mut self) {
        if self.filter.is_empty() {
            self.entries.clone_from(&self.all_entries);
            return;
        }
        self.entries = self
            .all_entries
            .iter()
            .filter(|entry| entry.name.to_lowercase().contains(&self.filter))
            .cloned()
            .collect();
    }

    fn sort_by(&mut self, col_ix: usize, sort: ColumnSort) {
        self.sort = Some((col_ix, sort));
        sort_entries(&mut self.all_entries, col_ix, sort);
        self.apply_filter();
    }

    fn set_busy(&mut self, busy: bool) {
        self.busy = busy;
    }
}

impl TableDelegate for FileTableDelegate {
    fn columns_count(&self, _cx: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, _cx: &App) -> usize {
        self.visible_count()
    }

    fn column(&self, col_ix: usize, _cx: &App) -> Column {
        let mut column = self.columns[col_ix].clone();
        if let Some((sort_col, sort)) = self.sort
            && sort_col == col_ix
        {
            column.sort = Some(sort);
        }
        column
    }

    fn perform_sort(
        &mut self,
        col_ix: usize,
        sort: ColumnSort,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        self.sort_by(col_ix, sort);
        cx.notify();
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let Some(entry) = self.entry(row_ix) else {
            return div().into_any_element();
        };

        match col_ix {
            0 => {
                let (icon, color) = if entry.is_dir {
                    (IconName::Folder, cx.theme().primary)
                } else {
                    (IconName::File, cx.theme().muted_foreground)
                };
                h_flex()
                    .w_full()
                    .min_w_0()
                    .gap_2()
                    .child(Icon::new(icon).small().text_color(color))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(SharedString::from(entry.name.as_str())),
                    )
                    .into_any_element()
            }
            1 => div()
                .w_full()
                .text_right()
                .child(if entry.is_dir {
                    SharedString::from("—")
                } else {
                    entry
                        .bytes
                        .map(human_bytes)
                        .unwrap_or_else(|| SharedString::from("—"))
                })
                .into_any_element(),
            2 => div()
                .w_full()
                .truncate()
                .child(
                    entry
                        .modified_at
                        .as_deref()
                        .map(format_modified_short)
                        .unwrap_or_else(|| SharedString::from("—")),
                )
                .into_any_element(),
            _ => div().into_any_element(),
        }
    }

    fn cell_label(&self, row_ix: usize, col_ix: usize, _cx: &App) -> Option<SharedString> {
        let entry = self.entry(row_ix)?;
        Some(match col_ix {
            0 => SharedString::from(entry.name.as_str()),
            1 => {
                if entry.is_dir {
                    SharedString::from("—")
                } else {
                    entry
                        .bytes
                        .map(human_bytes)
                        .unwrap_or_else(|| SharedString::from("—"))
                }
            }
            2 => entry
                .modified_at
                .as_deref()
                .map(format_modified_short)
                .unwrap_or_else(|| SharedString::from("—")),
            _ => return None,
        })
    }

    fn loading(&self, _cx: &App) -> bool {
        self.busy
    }

    fn render_empty(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let message = if self.filter.is_empty() {
            "此文件夹为空"
        } else {
            "没有匹配的项目"
        };
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_2()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(Icon::new(IconName::FolderOpen).small())
            .child(message)
    }
}

/// Events the pane raises so the window can adjust probe-level state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExplorerEvent {
    /// The pane started a navigation, which supersedes a running probe.
    Navigated,
    /// A listing discovered that the rclone executable is gone.
    RcloneMissing,
    /// The table selection changed.
    SelectionChanged,
    /// The table selection was cleared without a new selection.
    SelectionCleared,
    /// A navigation finished and the pane shows the requested directory.
    PathChanged,
}

pub struct ExplorerPane {
    side: PaneSide,
    current: Option<CloudPath>,
    /// Visited paths behind/ahead of `current` for 后退/前进.
    back: Vec<CloudPath>,
    forward: Vec<CloudPath>,
    selected: Option<SharedString>,
    /// Path whose listing failed; the content area shows a retry panel.
    listing_failed: Option<CloudPath>,
    busy: bool,
    generation: u64,
    status: SharedString,
    filter: Entity<InputState>,
    filter_query: String,
    table: Entity<TableState<FileTableDelegate>>,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ExplorerEvent> for ExplorerPane {}

impl ExplorerPane {
    pub fn new(window: &mut Window, cx: &mut Context<Self>, side: PaneSide) -> Self {
        let table = cx.new(|cx| {
            TableState::new(FileTableDelegate::new(), window, cx)
                .row_selectable(true)
                .sortable(true)
                .cell_selectable(false)
        });
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("过滤当前文件夹"));
        let focus_handle = table.read(cx).focus_handle(cx);
        let subscriptions = vec![
            cx.observe(&table, |this, table, cx| {
                this.reconcile_selection(&table, cx);
            }),
            cx.subscribe_in(
                &table,
                window,
                |this, _table, event: &TableEvent, window, cx| match event {
                    TableEvent::SelectRow(row_ix) => this.select_row(*row_ix, cx),
                    TableEvent::DoubleClickedRow(row_ix) => {
                        this.activate_row(*row_ix, window, cx);
                    }
                    TableEvent::ClearSelection => this.handle_clear_selection(cx),
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &filter,
                window,
                |this, _input, event: &InputEvent, _window, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.apply_filter_from_input(cx);
                    }
                },
            ),
        ];
        Self {
            side,
            current: None,
            back: Vec::new(),
            forward: Vec::new(),
            selected: None,
            listing_failed: None,
            busy: false,
            generation: 0,
            status: SharedString::from("正在检测本地 rclone ..."),
            filter,
            filter_query: String::new(),
            table,
            focus_handle,
            _subscriptions: subscriptions,
        }
    }

    pub fn navigate(&mut self, path: CloudPath, window: &mut Window, cx: &mut Context<Self>) {
        // Re-opening the current folder (refresh, breadcrumb re-click) is not a
        // history step.
        if self.current.as_ref() != Some(&path) {
            if let Some(current) = self.current.clone() {
                self.back.push(current);
            }
            self.forward.clear();
        }
        self.load(path, window, cx);
    }

    pub fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(previous) = self.back.pop() else {
            return;
        };
        if let Some(current) = self.current.clone() {
            self.forward.push(current);
        }
        self.load(previous, window, cx);
    }

    pub fn go_forward(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(next) = self.forward.pop() else {
            return;
        };
        if let Some(current) = self.current.clone() {
            self.back.push(current);
        }
        self.load(next, window, cx);
    }

    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    fn load(&mut self, path: CloudPath, window: &mut Window, cx: &mut Context<Self>) {
        // Every new listing starts with the full folder visible.
        self.clear_filter(window, cx);
        self.current = Some(path.clone());
        self.selected = None;
        self.listing_failed = None;
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.busy = true;
        self.status = format!("正在读取 {path} ...").into();
        self.table.update(cx, |table, cx| {
            table.delegate_mut().set_busy(true);
            table.delegate_mut().set_entries(Vec::new());
            table.refresh(cx);
            table.clear_selection(cx);
        });
        cx.notify();
        cx.emit(ExplorerEvent::Navigated);

        let requested = path.clone();
        let work = cx.background_spawn(async move { RcloneClient::new().list_directory(&path) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |state, cx| {
                if state.generation != generation {
                    return;
                }
                state.busy = false;
                match result {
                    Ok(entries) => {
                        state.selected = None;
                        state.listing_failed = None;
                        state.status = format!("{} 个项目", entries.len()).into();
                        state.table.update(cx, |table, cx| {
                            table.delegate_mut().set_busy(false);
                            table.delegate_mut().set_entries(entries);
                            table.refresh(cx);
                            table.clear_selection(cx);
                        });
                        cx.emit(ExplorerEvent::PathChanged);
                    }
                    Err(error) => state.apply_listing_error(error, &requested, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(current) = self.current.clone() {
            self.navigate(current, window, cx);
        }
    }

    pub fn current_path(&self, _cx: &App) -> Option<CloudPath> {
        self.current.clone()
    }

    pub fn selected_entry(&self, cx: &App) -> Option<CloudEntry> {
        let name = self.selected.as_ref()?;
        let delegate = self.table.read(cx).delegate();
        delegate
            .all_entries
            .iter()
            .find(|entry| entry.name == name.as_str())
            .or_else(|| {
                delegate
                    .entries
                    .iter()
                    .find(|entry| entry.name == name.as_str())
            })
            .cloned()
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    /// Focus the table so keyboard actions land in this pane.
    pub fn focus_pane(&self, window: &mut Window, cx: &mut App) {
        self.focus_handle.focus(window, cx);
    }

    pub fn pane_focus_handle(&self) -> FocusHandle {
        self.focus_handle.clone()
    }

    /// Drop the filter text and show the full folder again.
    pub fn clear_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input_empty = self.filter.read(cx).value().is_empty();
        if self.filter_query.is_empty() && input_empty {
            return;
        }
        self.filter_query.clear();
        self.filter
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.table.update(cx, |table, cx| {
            table.delegate_mut().set_filter("");
            table.clear_selection(cx);
            table.refresh(cx);
        });
        cx.notify();
    }

    pub(crate) fn begin_probe(&mut self, cx: &mut Context<Self>) {
        self.generation = self.generation.wrapping_add(1);
        self.busy = false;
        self.status = SharedString::from("正在检测本地 rclone ...");
        self.table.update(cx, |table, cx| {
            table.delegate_mut().set_busy(false);
            table.refresh(cx);
        });
        cx.notify();
    }

    pub(crate) fn reset(&mut self, cx: &mut Context<Self>) {
        self.current = None;
        self.selected = None;
        self.listing_failed = None;
        self.table.update(cx, |table, cx| {
            table.delegate_mut().set_busy(false);
            table.delegate_mut().set_entries(Vec::new());
            table.refresh(cx);
            table.clear_selection(cx);
        });
    }

    pub(crate) fn set_status(&mut self, status: impl Into<SharedString>) {
        self.status = status.into();
    }

    pub(crate) fn status(&self) -> SharedString {
        self.status.clone()
    }

    pub(crate) fn up_path(&self) -> Option<CloudPath> {
        self.current
            .as_ref()
            .filter(|path| !path.is_root())
            .map(CloudPath::parent)
    }

    pub(crate) fn navigate_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(parent) = self.up_path() {
            self.navigate(parent, window, cx);
        }
    }

    pub(crate) fn activate_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.table.read(cx).selected_row();
        if let Some(row_ix) = selected {
            self.activate_row(row_ix, window, cx);
        }
    }

    fn apply_filter_from_input(&mut self, cx: &mut Context<Self>) {
        let query = self.filter.read(cx).value().to_string();
        if query == self.filter_query {
            return;
        }
        self.filter_query = query;
        let filter = self.filter_query.clone();
        let (visible, total) = self.table.update(cx, |table, cx| {
            table.delegate_mut().set_filter(&filter);
            table.clear_selection(cx);
            table.refresh(cx);
            (
                table.delegate().visible_count(),
                table.delegate().total_count(),
            )
        });
        self.selected = None;
        if !self.busy {
            self.status = if self.filter_query.is_empty() {
                format!("{total} 个项目").into()
            } else {
                format!("{visible} / {total} 个项目").into()
            };
        }
        cx.notify();
    }

    fn apply_listing_error(
        &mut self,
        error: RcloneError,
        requested: &CloudPath,
        cx: &mut Context<Self>,
    ) {
        self.selected = None;
        self.table.update(cx, |table, cx| {
            table.delegate_mut().set_busy(false);
            table.delegate_mut().set_entries(Vec::new());
            table.refresh(cx);
            table.clear_selection(cx);
        });
        match error {
            RcloneError::NotFound => {
                self.reset(cx);
                self.status = SharedString::from("未检测到 rclone");
                cx.emit(ExplorerEvent::RcloneMissing);
            }
            RcloneError::CommandFailed(code) => {
                let code_text = code
                    .map(|code| code.to_string())
                    .unwrap_or_else(|| "未知".to_owned());
                self.status = format!(
                    "无法读取 {requested}（退出码 {code_text}）。检查网络或目录是否存在后重试，或返回上一级。"
                )
                .into();
                self.listing_failed = Some(requested.clone());
            }
            RcloneError::Io(_) => {
                self.status = SharedString::from("无法启动 rclone，请检查安装与文件权限后重试。");
                self.listing_failed = Some(requested.clone());
            }
            RcloneError::InvalidResponse => {
                self.status = SharedString::from(
                    "rclone 返回了无法识别的数据，请确认 rclone 版本 >= 1.76.0 后重试。",
                );
                self.listing_failed = Some(requested.clone());
            }
        }
    }

    fn select_row(&mut self, row_ix: usize, cx: &mut Context<Self>) {
        let Some(name) = self
            .table
            .read(cx)
            .delegate()
            .entry(row_ix)
            .map(|entry| SharedString::from(entry.name.as_str()))
        else {
            return;
        };
        self.selected = Some(name.clone());
        self.status = format!("已选中：{name}").into();
        cx.emit(ExplorerEvent::SelectionChanged);
        cx.notify();
    }

    /// The selected name is the source of truth, so the highlighted row must
    /// follow it when sorting or filtering reorders the table. Runs from the
    /// observed table notification, outside the table's own update.
    fn reconcile_selection(
        &mut self,
        table: &Entity<TableState<FileTableDelegate>>,
        cx: &mut Context<Self>,
    ) {
        let Some(name) = self.selected.clone() else {
            return;
        };
        let is_selected_row = {
            let table = table.read(cx);
            table
                .selected_row()
                .and_then(|row_ix| table.delegate().entry(row_ix))
                .is_some_and(|entry| entry.name == name.as_str())
        };
        if is_selected_row {
            return;
        }
        let target = table.read(cx).delegate().visible_position_of(name.as_str());
        match target {
            Some(row_ix) => table.update(cx, |table, cx| {
                table.set_selection(TableSelection::Row(row_ix), cx);
            }),
            None => {
                // The selected entry is filtered out: no row may stay selected.
                self.selected = None;
                table.update(cx, |table, cx| table.clear_selection(cx));
            }
        }
    }

    fn handle_clear_selection(&mut self, cx: &mut Context<Self>) {
        self.selected = None;
        cx.emit(ExplorerEvent::SelectionCleared);
        cx.notify();
    }

    fn activate_row(&mut self, row_ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some((name, is_dir)) = self
            .table
            .read(cx)
            .delegate()
            .entry(row_ix)
            .map(|entry| (SharedString::from(entry.name.as_str()), entry.is_dir))
        else {
            return;
        };
        self.selected = Some(name.clone());
        cx.emit(ExplorerEvent::SelectionChanged);
        if !is_dir {
            self.status = format!("已选中：{name}（下载与复制将在后续里程碑实现）").into();
            cx.notify();
            return;
        }
        let Some(path) = self
            .current
            .as_ref()
            .and_then(|current| current.join(name.as_str()).ok())
        else {
            return;
        };
        self.navigate(path, window, cx);
    }

    fn element_id(&self, name: &str) -> SharedString {
        SharedString::from(format!("{name}-{}", self.side.key()))
    }

    fn empty_hint(&self) -> &'static str {
        match self.side {
            PaneSide::Left => "请选择左侧云盘",
            PaneSide::Right => "选择右侧目标位置",
        }
    }

    fn empty_hint_detail(&self) -> &'static str {
        match self.side {
            PaneSide::Left => "从左侧选择云盘后开始浏览",
            PaneSide::Right => "先点击右侧面板，再从左侧选择云盘",
        }
    }

    fn empty_icon(&self) -> IconName {
        match self.side {
            PaneSide::Left => IconName::Cloud,
            PaneSide::Right => IconName::FolderOpen,
        }
    }

    fn render_breadcrumb(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let mut breadcrumb = h_flex()
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .flex_wrap()
            .items_center()
            .px_4()
            .pt_2()
            .pb_1()
            .gap_1();

        match &self.current {
            Some(current) => {
                breadcrumb = breadcrumb.child(
                    Button::new(self.element_id("pane-back"))
                        .ghost()
                        .compact()
                        .icon(IconName::ChevronLeft)
                        .tooltip("后退")
                        .accessibility_label("后退")
                        .disabled(!self.can_go_back())
                        .on_click(cx.listener(|this, _, window, cx| this.go_back(window, cx))),
                );
                breadcrumb = breadcrumb.child(
                    Button::new(self.element_id("pane-forward"))
                        .ghost()
                        .compact()
                        .icon(IconName::ChevronRight)
                        .tooltip("前进")
                        .accessibility_label("前进")
                        .disabled(!self.can_go_forward())
                        .on_click(cx.listener(|this, _, window, cx| this.go_forward(window, cx))),
                );
                for (index, segment) in current.segments().into_iter().enumerate() {
                    if index > 0 {
                        breadcrumb = breadcrumb.child(
                            div()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child("/"),
                        );
                    }
                    let label = if segment.is_root() {
                        SharedString::from(segment.remote())
                    } else {
                        segment
                            .relative_path()
                            .rsplit('/')
                            .next()
                            .map(SharedString::from)
                            .unwrap_or_else(|| SharedString::from(segment.relative_path()))
                    };
                    breadcrumb = breadcrumb.child(
                        Button::new(self.element_id(&format!("crumb-{segment}")))
                            .ghost()
                            .compact()
                            .label(label)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.navigate(segment.clone(), window, cx);
                            })),
                    );
                }
            }
            None => {
                breadcrumb = breadcrumb.child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(self.empty_hint()),
                );
            }
        }

        breadcrumb = breadcrumb.child(div().flex_1());

        if let Some(parent) = self.up_path() {
            breadcrumb = breadcrumb.child(
                Button::new(self.element_id("pane-up"))
                    .ghost()
                    .compact()
                    .icon(IconName::ArrowUp)
                    .tooltip("上一级")
                    .accessibility_label("上一级")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.navigate(parent.clone(), window, cx);
                    })),
            );
        }

        breadcrumb
            .child(
                Button::new(self.element_id("pane-refresh"))
                    .ghost()
                    .compact()
                    .icon(IconName::RefreshCw)
                    .tooltip("刷新")
                    .accessibility_label("刷新")
                    .on_click(cx.listener(|this, _, window, cx| this.refresh(window, cx))),
            )
            .into_any_element()
    }

    fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let border = cx.theme().border;
        let muted_foreground = cx.theme().muted_foreground;
        v_flex()
            .w_full()
            .flex_shrink_0()
            .border_b_1()
            .border_color(border)
            .child(self.render_breadcrumb(cx))
            .child(
                h_flex().w_full().px_4().pb_2().gap_2().child(
                    Input::new(&self.filter).small().cleanable(true).prefix(
                        Icon::new(IconName::Search)
                            .xsmall()
                            .text_color(muted_foreground),
                    ),
                ),
            )
            .into_any_element()
    }

    fn render_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        if self.current.is_none() {
            return centered_panel(
                v_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(self.empty_icon())
                            .large()
                            .text_color(theme.muted_foreground),
                    )
                    .child(div().text_color(theme.foreground).child(self.empty_hint()))
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(self.empty_hint_detail()),
                    ),
            )
            .into_any_element();
        }

        let mut content = v_flex().flex_1().min_h_0().min_w_0().w_full().gap_3().p_4();

        if let Some(failed) = self.listing_failed.clone() {
            content = content.child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(
                        div().flex_1().min_w_0().child(
                            Alert::error(
                                self.element_id("listing-error"),
                                "无法读取当前文件夹。请检查网络连接或目录是否存在，然后重试，或返回上一级。",
                            )
                            .title("读取失败"),
                        ),
                    )
                    .child(
                        Button::new(self.element_id("retry-listing"))
                            .primary()
                            .label("重试")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.navigate(failed.clone(), window, cx);
                            })),
                    ),
            );
        } else {
            let accessible_label = match &self.selected {
                Some(name) => SharedString::from(format!("文件列表，已选中 {name}")),
                None => SharedString::from("文件列表"),
            };
            content = content.child(
                div().flex_1().min_h_0().w_full().child(
                    DataTable::new(&self.table)
                        .accessibility_label(accessible_label)
                        .stripe(false)
                        .bordered(true)
                        .scroll_bounce(true)
                        .small(),
                ),
            );
        }

        content.into_any_element()
    }

    fn render_status(&self, cx: &mut Context<Self>) -> AnyElement {
        let (visible, total) = {
            let delegate = self.table.read(cx).delegate();
            (delegate.visible_count(), delegate.total_count())
        };
        let counts = if visible == total {
            format!("{total} 个项目")
        } else {
            format!("{visible} / {total} 个项目")
        };
        StatusBar::new()
            .left(div().min_w_0().truncate().child(self.status.clone()))
            .right(
                h_flex()
                    .gap_3()
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(counts),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Icon::new(IconName::Eye)
                                    .xsmall()
                                    .text_color(cx.theme().muted_foreground),
                            )
                            .child("只读浏览 · 复制不覆盖"),
                    ),
            )
            .into_any_element()
    }
}

impl Render for ExplorerPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .flex_1()
            .w_full()
            .h_full()
            .min_w_0()
            .child(self.render_header(cx))
            .child(self.render_body(cx))
            .child(self.render_status(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::FileTableDelegate;
    use gpui_kit::component::table::ColumnSort;
    use olyvo_domain::CloudEntry;

    fn synthetic_entries() -> Vec<CloudEntry> {
        (0..10_000)
            .map(|index| {
                let is_dir = index % 10 == 0;
                let name = match index % 3 {
                    0 => format!("Alpha_{index:05}"),
                    1 => format!("beta_{index:05}"),
                    _ => format!("Gamma_{index:05}"),
                };
                CloudEntry {
                    name,
                    is_dir,
                    bytes: if is_dir {
                        None
                    } else {
                        Some(((index as u64) * 37) % 1_000_003)
                    },
                    mime_type: None,
                    modified_at: None,
                }
            })
            .collect()
    }

    fn visible_names(delegate: &FileTableDelegate) -> Vec<String> {
        (0..delegate.visible_count())
            .map(|row| {
                delegate
                    .entry(row)
                    .expect("visible row")
                    .name
                    .to_lowercase()
            })
            .collect()
    }

    fn visible_sizes(delegate: &FileTableDelegate) -> Vec<u64> {
        (0..delegate.visible_count())
            .map(|row| delegate.entry(row).expect("visible row").bytes.unwrap_or(0))
            .collect()
    }

    #[test]
    fn filters_ten_thousand_entries_case_insensitively() {
        let mut delegate = FileTableDelegate::new();
        delegate.set_entries(synthetic_entries());
        assert_eq!(delegate.visible_count(), 10_000);
        assert_eq!(delegate.total_count(), 10_000);

        delegate.set_filter("alpha");
        assert_eq!(delegate.visible_count(), 3_334);
        assert!(
            visible_names(&delegate)
                .iter()
                .all(|name| name.contains("alpha"))
        );

        // The same query in upper case must match the same rows.
        delegate.set_filter("ALPHA");
        assert_eq!(delegate.visible_count(), 3_334);

        // A mid-name substring, supplied in upper case.
        delegate.set_filter("MM");
        assert_eq!(delegate.visible_count(), 3_333);
        assert!(
            visible_names(&delegate)
                .iter()
                .all(|name| name.contains("mm"))
        );

        // A filter that matches nothing yields zero rows.
        delegate.set_filter("no-such-entry");
        assert_eq!(delegate.visible_count(), 0);

        // Clearing restores every row without another listing.
        delegate.set_filter("");
        assert_eq!(delegate.visible_count(), 10_000);
    }

    #[test]
    fn sorts_all_and_filtered_rows() {
        let mut delegate = FileTableDelegate::new();
        delegate.set_entries(synthetic_entries());

        delegate.sort_by(0, ColumnSort::Ascending);
        let ascending = visible_names(&delegate);
        assert!(ascending.windows(2).all(|pair| pair[0] <= pair[1]));

        delegate.sort_by(0, ColumnSort::Descending);
        let descending = visible_names(&delegate);
        assert!(descending.windows(2).all(|pair| pair[0] >= pair[1]));

        delegate.sort_by(1, ColumnSort::Ascending);
        let sizes = visible_sizes(&delegate);
        assert!(sizes.windows(2).all(|pair| pair[0] <= pair[1]));

        delegate.sort_by(1, ColumnSort::Descending);
        let sizes = visible_sizes(&delegate);
        assert!(sizes.windows(2).all(|pair| pair[0] >= pair[1]));

        // Filtering keeps the order applied to the full listing.
        delegate.set_filter("alpha");
        assert_eq!(delegate.visible_count(), 3_334);
        let sizes = visible_sizes(&delegate);
        assert!(sizes.windows(2).all(|pair| pair[0] >= pair[1]));

        delegate.sort_by(0, ColumnSort::Ascending);
        let names = visible_names(&delegate);
        assert_eq!(names.len(), 3_334);
        assert!(names.windows(2).all(|pair| pair[0] <= pair[1]));
    }

    #[test]
    fn reselecting_filter_does_not_require_a_relisting() {
        let mut delegate = FileTableDelegate::new();
        delegate.set_entries(synthetic_entries());
        delegate.set_filter("beta");
        let filtered = delegate.visible_count();
        delegate.set_filter("alpha");
        assert_eq!(delegate.total_count(), 10_000);
        assert!(delegate.visible_count() > 0);
        assert_ne!(delegate.visible_count(), filtered);
    }
}
