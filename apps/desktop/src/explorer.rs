//! Browsing pane: breadcrumb, file table, listing state and status line.

use crate::ui::{centered_panel, format_modified, human_bytes, sort_entries};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex,
    status_bar::StatusBar,
    table::{Column, ColumnSort, DataTable, TableDelegate, TableEvent, TableState},
    v_flex,
};
use gpui_kit::*;
use olyvo_domain::{CloudEntry, CloudPath};
use olyvo_rclone::{RcloneClient, RcloneError};

/// Table data source. It owns the rows and the column definitions.
struct FileTableDelegate {
    entries: Vec<CloudEntry>,
    columns: Vec<Column>,
    /// Last applied sort, re-applied when a new listing arrives.
    sort: Option<(usize, ColumnSort)>,
    busy: bool,
}

impl FileTableDelegate {
    fn new() -> Self {
        Self {
            entries: Vec::new(),
            columns: vec![
                Column::new("name", "名称").width(px(320.)).sortable(),
                Column::new("size", "大小")
                    .width(px(120.))
                    .text_right()
                    .sortable(),
                Column::new("modified", "修改时间").width(px(200.)),
            ],
            sort: None,
            busy: false,
        }
    }

    fn entry(&self, row_ix: usize) -> Option<&CloudEntry> {
        self.entries.get(row_ix)
    }

    fn set_entries(&mut self, mut entries: Vec<CloudEntry>) {
        if let Some((col_ix, sort)) = self.sort {
            sort_entries(&mut entries, col_ix, sort);
        }
        self.entries = entries;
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
        self.entries.len()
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
        self.sort = Some((col_ix, sort));
        sort_entries(&mut self.entries, col_ix, sort);
        cx.notify();
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let Some(entry) = self.entries.get(row_ix) else {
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
                .child(
                    entry
                        .bytes
                        .map(human_bytes)
                        .unwrap_or_else(|| SharedString::from("—")),
                )
                .into_any_element(),
            2 => div()
                .w_full()
                .truncate()
                .child(
                    entry
                        .modified_at
                        .as_deref()
                        .map(format_modified)
                        .unwrap_or_else(|| SharedString::from("—")),
                )
                .into_any_element(),
            _ => div().into_any_element(),
        }
    }

    fn cell_label(&self, row_ix: usize, col_ix: usize, _cx: &App) -> Option<SharedString> {
        let entry = self.entries.get(row_ix)?;
        Some(match col_ix {
            0 => SharedString::from(entry.name.as_str()),
            1 => entry
                .bytes
                .map(human_bytes)
                .unwrap_or_else(|| SharedString::from("—")),
            2 => entry
                .modified_at
                .as_deref()
                .map(format_modified)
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
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_2()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(Icon::new(IconName::FolderOpen).small())
            .child("此文件夹为空")
    }
}

/// Events the pane raises so the window can adjust probe-level state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExplorerEvent {
    /// The pane started a navigation, which supersedes a running probe.
    Navigated,
    /// A listing discovered that the rclone executable is gone.
    RcloneMissing,
}

pub struct ExplorerPane {
    current: Option<CloudPath>,
    selected: Option<SharedString>,
    /// Path whose listing failed; the content area shows a retry panel.
    listing_failed: Option<CloudPath>,
    busy: bool,
    generation: u64,
    status: SharedString,
    table: Entity<TableState<FileTableDelegate>>,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ExplorerEvent> for ExplorerPane {}

impl ExplorerPane {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let table = cx.new(|cx| {
            TableState::new(FileTableDelegate::new(), window, cx)
                .row_selectable(true)
                .sortable(true)
                .cell_selectable(false)
        });
        let subscriptions = vec![cx.subscribe_in(
            &table,
            window,
            |this, _table, event: &TableEvent, _window, cx| match event {
                TableEvent::SelectRow(row_ix) => this.select_row(*row_ix, cx),
                TableEvent::DoubleClickedRow(row_ix) => this.activate_row(*row_ix, cx),
                _ => {}
            },
        )];
        Self {
            current: None,
            selected: None,
            listing_failed: None,
            busy: false,
            generation: 0,
            status: SharedString::from("正在检测本地 rclone ..."),
            table,
            focus_handle: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    pub fn navigate(&mut self, path: CloudPath, cx: &mut Context<Self>) {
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
                    }
                    Err(error) => state.apply_listing_error(error, &requested, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if let Some(current) = self.current.clone() {
            self.navigate(current, cx);
        }
    }

    pub fn current_path(&self, _cx: &App) -> Option<CloudPath> {
        self.current.clone()
    }

    pub fn selected_entry(&self, cx: &App) -> Option<CloudEntry> {
        let table = self.table.read(cx);
        let row_ix = table.selected_row()?;
        table.delegate().entry(row_ix).cloned()
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    pub fn focus_pane(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus_handle, cx);
    }

    pub fn pane_focus_handle(&self) -> FocusHandle {
        self.focus_handle.clone()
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

    pub(crate) fn navigate_up(&mut self, cx: &mut Context<Self>) {
        if let Some(parent) = self.up_path() {
            self.navigate(parent, cx);
        }
    }

    pub(crate) fn activate_selected(&mut self, cx: &mut Context<Self>) {
        let selected = self.table.read(cx).selected_row();
        if let Some(row_ix) = selected {
            self.activate_row(row_ix, cx);
        }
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
        cx.notify();
    }

    fn activate_row(&mut self, row_ix: usize, cx: &mut Context<Self>) {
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
        self.navigate(path, cx);
    }

    pub(crate) fn render_breadcrumb(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let mut breadcrumb = h_flex()
            .w_full()
            .flex_shrink_0()
            .flex_wrap()
            .px_4()
            .py_2()
            .gap_1()
            .border_b_1()
            .border_color(theme.border);

        match &self.current {
            Some(current) => {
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
                        Button::new(segment.to_string())
                            .ghost()
                            .compact()
                            .label(label)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.navigate(segment.clone(), cx);
                            })),
                    );
                }
            }
            None => {
                breadcrumb = breadcrumb.child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child("请选择左侧云盘"),
                );
            }
        }

        breadcrumb.into_any_element()
    }

    pub(crate) fn render_body(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.current.is_none() {
            return centered_panel(
                v_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(IconName::Cloud)
                            .large()
                            .text_color(cx.theme().muted_foreground),
                    )
                    .child(
                        div()
                            .text_color(cx.theme().foreground)
                            .child("请选择左侧云盘"),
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
                                "listing-error",
                                "无法读取当前文件夹。请检查网络连接或目录是否存在，然后重试，或返回上一级。",
                            )
                            .title("读取失败"),
                        ),
                    )
                    .child(
                        Button::new("retry-listing")
                            .primary()
                            .label("重试")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.navigate(failed.clone(), cx);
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

    pub(crate) fn render_status(&self, cx: &mut Context<Self>) -> AnyElement {
        StatusBar::new()
            .left(div().min_w_0().truncate().child(self.status.clone()))
            .right(
                h_flex()
                    .gap_1()
                    .child(
                        Icon::new(IconName::Eye)
                            .xsmall()
                            .text_color(cx.theme().muted_foreground),
                    )
                    .child("只读访问"),
            )
            .into_any_element()
    }
}

impl Render for ExplorerPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .flex_1()
            .h_full()
            .min_w_0()
            .child(self.render_breadcrumb(cx))
            .child(self.render_body(cx))
            .child(self.render_status(cx))
    }
}
