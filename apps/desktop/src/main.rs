//! Olyvo's native explorer window. Rclone integration is intentionally read-only.
//! The UI is built from GPUI Kit components and theme tokens only.

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Selectable as _, Sizable as _, StyledExt as _, Theme, ThemeMode,
    WindowExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex,
    sidebar::{Sidebar, SidebarGroup, SidebarMenuItem},
    spinner::Spinner,
    status_bar::StatusBar,
    table::{Column, ColumnSort, DataTable, TableDelegate, TableEvent, TableState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_domain::{CloudEntry, CloudPath};
use olyvo_rclone::{RcloneClient, RcloneError, RcloneProbe, RcloneStatus};
use std::{fs, path::PathBuf};

const EXPLORER_CONTEXT: &str = "OlyvoExplorer";

actions!(olyvo, [OpenSelected, NavigateUp, RefreshRemotes]);

#[derive(Debug, Clone, PartialEq, Eq)]
enum ConnectState {
    Probing,
    Ready,
    MissingRclone,
    RcloneBroken(Option<i32>),
    NoRemotes,
}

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

struct Explorer {
    remotes: Vec<SharedString>,
    status: SharedString,
    selected: Option<SharedString>,
    current: Option<CloudPath>,
    connect_state: ConnectState,
    /// Path whose listing failed; the content area shows a retry panel.
    listing_failed: Option<CloudPath>,
    busy: bool,
    generation: u64,
    rclone_version: Option<SharedString>,
    table: Entity<TableState<FileTableDelegate>>,
    _subscriptions: Vec<Subscription>,
}

impl Explorer {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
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
        let mut explorer = Self {
            remotes: Vec::new(),
            status: SharedString::from("正在检测本地 rclone ..."),
            selected: None,
            current: None,
            connect_state: ConnectState::Probing,
            listing_failed: None,
            busy: false,
            generation: 0,
            rclone_version: None,
            table,
            _subscriptions: subscriptions,
        };
        explorer.refresh_remotes(cx);
        explorer
    }

    fn refresh_remotes(&mut self, cx: &mut Context<Self>) {
        self.busy = true;
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.connect_state = ConnectState::Probing;
        self.status = SharedString::from("正在检测本地 rclone ...");
        // A running listing is superseded; stop its loading state so the next
        // ready probe never leaves the table spinning.
        self.table.update(cx, |table, cx| {
            table.delegate_mut().set_busy(false);
            table.refresh(cx);
        });
        cx.notify();

        let work = cx.background_spawn(async move { RcloneClient::new().probe() });
        cx.spawn(async move |this, cx| {
            let probe = work.await;
            let _ = this.update(cx, |state, cx| {
                if state.generation != generation {
                    return;
                }
                state.busy = false;
                state.apply_probe(probe, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_probe(&mut self, probe: RcloneProbe, cx: &mut Context<Self>) {
        let RcloneProbe {
            status,
            version,
            remotes,
        } = probe;
        self.rclone_version = version.map(SharedString::from);
        match status {
            RcloneStatus::Ready if !remotes.is_empty() => {
                let previous_remote = self
                    .current
                    .as_ref()
                    .map(|current| current.remote().to_owned());
                let current_missing =
                    previous_remote.is_some_and(|remote| !remotes.contains(&remote));
                if current_missing {
                    // The remote we were browsing no longer exists.
                    self.reset_browsing(cx);
                }
                self.remotes = remotes.into_iter().map(SharedString::from).collect();
                self.connect_state = ConnectState::Ready;
                self.status = format!("已连接 {} 个存储位置", self.remotes.len()).into();
            }
            RcloneStatus::Ready => {
                self.status = SharedString::from("尚未配置任何云盘");
                self.reset_browsing(cx);
                self.connect_state = ConnectState::NoRemotes;
            }
            RcloneStatus::ExecutableMissing => {
                self.status = SharedString::from("未检测到 rclone");
                self.reset_browsing(cx);
                self.connect_state = ConnectState::MissingRclone;
            }
            RcloneStatus::CommandFailed(code) => {
                self.status = SharedString::from("rclone 命令执行失败");
                self.reset_browsing(cx);
                self.connect_state = ConnectState::RcloneBroken(code);
            }
        }
    }

    fn reset_browsing(&mut self, cx: &mut Context<Self>) {
        self.remotes.clear();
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

    fn navigate(&mut self, path: CloudPath, cx: &mut Context<Self>) {
        self.current = Some(path.clone());
        // A navigation supersedes a running probe (its generation is bumped
        // below), so the browse view must not stay behind the probe spinner.
        self.connect_state = ConnectState::Ready;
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

    /// Applies a failed listing. Only `NotFound` leaves the browse view,
    /// because a vanished binary is an environment problem; every other
    /// failure keeps `current` and `ConnectState::Ready` so the breadcrumb,
    /// the parent action, and the retry action stay available.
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
                self.reset_browsing(cx);
                self.status = SharedString::from("未检测到 rclone");
                self.connect_state = ConnectState::MissingRclone;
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

    fn up_path(&self) -> Option<CloudPath> {
        self.current
            .as_ref()
            .filter(|path| !path.is_root())
            .map(CloudPath::parent)
    }

    fn navigate_up(&mut self, cx: &mut Context<Self>) {
        if let Some(parent) = self.up_path() {
            self.navigate(parent, cx);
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

    fn on_action_open_selected(
        &mut self,
        _: &OpenSelected,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selected = self.table.read(cx).selected_row();
        if let Some(row_ix) = selected {
            self.activate_row(row_ix, cx);
        }
    }

    fn on_action_navigate_up(&mut self, _: &NavigateUp, _: &mut Window, cx: &mut Context<Self>) {
        self.navigate_up(cx);
    }

    fn on_action_refresh(&mut self, _: &RefreshRemotes, _: &mut Window, cx: &mut Context<Self>) {
        self.refresh_remotes(cx);
    }

    fn sidebar_hint(&self) -> &'static str {
        match &self.connect_state {
            ConnectState::Probing => "正在检测...",
            ConnectState::Ready => "",
            ConnectState::MissingRclone => "未检测到 rclone",
            ConnectState::RcloneBroken(_) => "rclone 暂不可用",
            ConnectState::NoRemotes => "尚未配置云盘",
        }
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let mut group = SidebarGroup::new("存储位置");
        if self.connect_state == ConnectState::Ready {
            for remote in &self.remotes {
                let name = remote.clone();
                let active = self
                    .current
                    .as_ref()
                    .is_some_and(|current| current.remote() == name.as_str());
                group = group.child(
                    SidebarMenuItem::new(remote.as_str())
                        .icon(Icon::new(IconName::Cloud).small())
                        .active(active)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Ok(path) = CloudPath::root(name.as_str()) {
                                this.navigate(path, cx);
                            }
                        })),
                );
            }
        } else {
            group = group.child(SidebarMenuItem::new(self.sidebar_hint()).disable(true));
        }

        Sidebar::new("remotes")
            .collapsible(false)
            .header(
                v_flex()
                    .gap_1()
                    .child(div().text_lg().font_semibold().child("Olyvo"))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.sidebar_foreground.opacity(0.7))
                            .child("所有云盘，一个空间"),
                    ),
            )
            .child(group)
            .footer(
                div()
                    .text_xs()
                    .text_color(theme.sidebar_foreground.opacity(0.7))
                    .child("只读访问"),
            )
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        h_flex()
            .h(px(56.))
            .flex_shrink_0()
            .px_4()
            .gap_3()
            .border_b_1()
            .border_color(theme.border)
            .child(div().text_lg().font_semibold().child("我的文件"))
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("只读预览"),
            )
            .when(self.busy, |this| this.child(Spinner::new().small()))
            .child(div().flex_1())
            .when_some(self.up_path(), |this, parent| {
                this.child(
                    Button::new("navigate-up")
                        .ghost()
                        .small()
                        .icon(IconName::ArrowUp)
                        .label("上一级")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.navigate(parent.clone(), cx);
                        })),
                )
            })
            .child(
                Button::new("refresh-remotes")
                    .ghost()
                    .small()
                    .icon(IconName::RefreshCw)
                    .label("刷新")
                    .on_click(cx.listener(|this, _, _, cx| this.refresh_remotes(cx))),
            )
            .child(
                Button::new("open-settings")
                    .ghost()
                    .small()
                    .icon(IconName::Settings)
                    .label("设置")
                    .on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx))),
            )
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        let version = self
            .rclone_version
            .clone()
            .unwrap_or_else(|| SharedString::from("未检测到"));
        let remote_count = self.remotes.len();
        window.open_dialog(cx, move |dialog, _window, cx| {
            let is_dark = Theme::global(cx).mode.is_dark();
            let this = this.clone();
            let version = version.clone();
            dialog
                .title("设置")
                .w(px(480.))
                .child(
                    v_flex()
                        .gap_4()
                        .p_1()
                        .child(settings_section_title("外观", cx))
                        .child(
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
                                )),
                        )
                        .child(settings_section_title("rclone 环境", cx))
                        .child(
                            v_flex()
                                .gap_1()
                                .child(
                                    h_flex()
                                        .justify_between()
                                        .child("版本")
                                        .child(version),
                                )
                                .child(
                                    h_flex()
                                        .justify_between()
                                        .child("已配置云盘")
                                        .child(remote_count.to_string()),
                                ),
                        )
                        .child(
                            Button::new("settings-recheck")
                                .small()
                                .icon(IconName::RefreshCw)
                                .label("重新检测")
                                .on_click(move |_, _, cx| {
                                    if let Some(explorer) = this.upgrade() {
                                        explorer.update(cx, |explorer, cx| {
                                            explorer.refresh_remotes(cx);
                                        });
                                    }
                                }),
                        )
                        .child(settings_section_title("关于", cx))
                        .child(
                            div()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child(
                                    "Olyvo 0.1.0 · 只读模式：只调用 rclone 的只读命令，不会修改云端数据，也不会读取或显示 rclone 配置内容。",
                                ),
                        ),
                )
                .footer(
                    h_flex().justify_end().child(
                        Button::new("settings-close")
                            .label("关闭")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ),
                )
        });
    }

    fn render_breadcrumb(&self, cx: &mut Context<Self>) -> impl IntoElement {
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

        breadcrumb
    }

    fn render_content(&mut self, cx: &mut Context<Self>) -> AnyElement {
        match self.connect_state.clone() {
            ConnectState::Ready if self.current.is_none() => centered_panel(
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
            .into_any_element(),
            ConnectState::Ready => self.render_files(cx),
            ConnectState::Probing => self.render_probing(cx),
            ConnectState::MissingRclone => Self::render_missing_rclone(cx),
            ConnectState::RcloneBroken(code) => Self::render_rclone_broken(code, cx),
            ConnectState::NoRemotes => Self::render_no_remotes(cx),
        }
    }

    fn render_files(&mut self, cx: &mut Context<Self>) -> AnyElement {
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

    fn render_probing(&self, cx: &mut Context<Self>) -> AnyElement {
        centered_panel(
            v_flex()
                .items_center()
                .gap_3()
                .child(Spinner::new().large())
                .child(
                    div()
                        .text_color(cx.theme().foreground)
                        .child(self.status.clone()),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child("正在加载，请稍候..."),
                ),
        )
        .into_any_element()
    }

    fn render_missing_rclone(cx: &mut Context<Self>) -> AnyElement {
        let panel = guide_panel()
            .child(
                Alert::warning(
                    "missing-rclone",
                    "Olyvo 通过本机安装的 rclone 访问云盘，但当前系统找不到 rclone 命令。",
                )
                .title("未检测到 rclone"),
            )
            .child(guide_step(1, "安装 rclone（macOS 使用 Homebrew）：", cx))
            .child(command_chip("brew install rclone", cx))
            .child(guide_step(
                2,
                "其他系统请参考 https://rclone.org/install/ 选择安装方式。",
                cx,
            ))
            .child(command_chip("rclone version", cx))
            .child(guide_step(3, "确认安装成功后，点击下方按钮重新检测。", cx))
            .child(readonly_note(cx))
            .child(
                Button::new("retry-missing-rclone")
                    .primary()
                    .label("刷新重试")
                    .on_click(cx.listener(|this, _, _, cx| this.refresh_remotes(cx))),
            );
        centered_panel(panel).into_any_element()
    }

    fn render_rclone_broken(code: Option<i32>, cx: &mut Context<Self>) -> AnyElement {
        let code_text = code
            .map(|code| code.to_string())
            .unwrap_or_else(|| "未知".to_owned());
        let panel = guide_panel()
            .child(
                Alert::error(
                    "broken-rclone",
                    format!("rclone 返回了非零退出状态（退出码：{code_text}）。"),
                )
                .title("rclone 命令执行失败"),
            )
            .child(guide_step(
                1,
                "可能原因：账号凭据已失效，或 rclone 配置已损坏。",
                cx,
            ))
            .child(guide_step(
                2,
                "请在终端运行以下命令，按提示重新授权或检查安装：",
                cx,
            ))
            .child(command_chip("rclone config", cx))
            .child(guide_step(3, "处理完成后，点击下方按钮重新检测。", cx))
            .child(readonly_note(cx))
            .child(
                Button::new("retry-broken-rclone")
                    .primary()
                    .label("刷新重试")
                    .on_click(cx.listener(|this, _, _, cx| this.refresh_remotes(cx))),
            );
        centered_panel(panel).into_any_element()
    }

    fn render_no_remotes(cx: &mut Context<Self>) -> AnyElement {
        let panel = guide_panel()
            .child(
                Alert::info(
                    "no-remotes",
                    "Olyvo 已检测到 rclone，但还没有可用的存储账号。",
                )
                .title("尚未配置云盘"),
            )
            .child(guide_step(
                1,
                "在终端运行 rclone config，按提示添加你的存储账号：",
                cx,
            ))
            .child(command_chip("rclone config", cx))
            .child(guide_step(
                2,
                "支持 Google Drive、OneDrive、S3、WebDAV 等 rclone 后端。",
                cx,
            ))
            .child(guide_step(
                3,
                "完成后回到 Olyvo，点击下方按钮刷新账号列表。",
                cx,
            ))
            .child(readonly_note(cx))
            .child(
                Button::new("refresh-no-remotes")
                    .primary()
                    .label("刷新云盘")
                    .on_click(cx.listener(|this, _, _, cx| this.refresh_remotes(cx))),
            );
        centered_panel(panel).into_any_element()
    }

    fn render_status(&self, cx: &mut Context<Self>) -> impl IntoElement {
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
    }
}

impl Render for Explorer {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.render_sidebar(cx))
            .child(
                v_flex()
                    .flex_1()
                    .h_full()
                    .min_w_0()
                    .key_context(EXPLORER_CONTEXT)
                    .on_action(cx.listener(Self::on_action_open_selected))
                    .on_action(cx.listener(Self::on_action_navigate_up))
                    .on_action(cx.listener(Self::on_action_refresh))
                    .child(self.render_toolbar(cx))
                    .child(self.render_breadcrumb(cx))
                    .child(self.render_content(cx))
                    .child(self.render_status(cx)),
            )
    }
}

fn centered_panel(panel: impl IntoElement) -> Stateful<Div> {
    div()
        .id("centered-panel")
        .flex_1()
        .h_full()
        .min_w_0()
        .overflow_y_scroll()
        .flex()
        .items_center()
        .justify_center()
        .p_6()
        .child(panel)
}

fn guide_panel() -> Div {
    v_flex().w(px(560.)).gap_4()
}

fn guide_step(index: u8, text: impl Into<SharedString>, cx: &App) -> Div {
    let text: SharedString = text.into();
    h_flex()
        .w_full()
        .items_start()
        .gap_2()
        .child(
            div()
                .flex_shrink_0()
                .text_sm()
                .text_color(cx.theme().primary)
                .child(format!("{index}.")),
        )
        .child(
            div()
                .text_sm()
                .text_color(cx.theme().foreground)
                .child(text),
        )
}

fn command_chip(command: &'static str, cx: &App) -> Div {
    div()
        .w_full()
        .px_3()
        .py_2()
        .rounded(cx.theme().radius)
        .border_1()
        .border_color(cx.theme().border)
        .bg(cx.theme().muted)
        .font_family(cx.theme().mono_font_family.clone())
        .text_sm()
        .child(command)
}

fn readonly_note(cx: &App) -> Div {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child("Olyvo 只调用 rclone 的只读命令，不会读取或显示 rclone 配置内容。")
}

fn entry_size(entry: &CloudEntry) -> u64 {
    entry.bytes.unwrap_or(0)
}

fn sort_entries(entries: &mut [CloudEntry], col_ix: usize, sort: ColumnSort) {
    match (col_ix, sort) {
        (1, ColumnSort::Ascending) => entries.sort_by(|a, b| {
            entry_size(a)
                .cmp(&entry_size(b))
                .then_with(|| a.name.cmp(&b.name))
        }),
        (1, ColumnSort::Descending) => entries.sort_by(|a, b| {
            entry_size(b)
                .cmp(&entry_size(a))
                .then_with(|| a.name.cmp(&b.name))
        }),
        (0, ColumnSort::Descending) => {
            entries.sort_by_cached_key(|entry| std::cmp::Reverse(entry.name.to_lowercase()));
        }
        _ => entries.sort_by_cached_key(|entry| entry.name.to_lowercase()),
    }
}

fn human_bytes(bytes: u64) -> SharedString {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return SharedString::from(format!("{bytes} B"));
    }
    let mut value = bytes as f64 / 1024.;
    let mut unit = 0;
    while value >= 1024. && unit + 1 < UNITS.len() {
        value /= 1024.;
        unit += 1;
    }
    SharedString::from(format!("{value:.1} {}", UNITS[unit]))
}

/// `2026-11-09T15:52:48.388554290+08:00` -> `2026-11-09 15:52`
fn format_modified(raw: &str) -> SharedString {
    match raw.split_once('T') {
        Some((date, rest)) => {
            let time = rest.get(..5).unwrap_or(rest);
            SharedString::from(format!("{date} {time}"))
        }
        None => SharedString::from(raw),
    }
}

fn settings_section_title(label: &'static str, cx: &App) -> Div {
    div()
        .text_sm()
        .font_semibold()
        .text_color(cx.theme().foreground)
        .child(label)
}

fn theme_mode_button(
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

fn settings_path() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(|home| PathBuf::from(home).join("Library/Application Support/Olyvo/settings.txt"))
}

fn load_theme_mode() -> ThemeMode {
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

fn save_theme_mode(mode: ThemeMode) {
    if let Some(path) = settings_path() {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(path, mode.name());
    }
}

fn main() {
    application().with_assets(assets::AllAssets).run(|cx| {
        init(cx);
        Theme::change(load_theme_mode(), None, cx);
        let refresh_keystroke = if cx.platform_info().is_mac() {
            "cmd-r"
        } else {
            "ctrl-r"
        };
        cx.bind_keys([
            KeyBinding::new("enter", OpenSelected, Some(EXPLORER_CONTEXT)),
            KeyBinding::new("backspace", NavigateUp, Some(EXPLORER_CONTEXT)),
            KeyBinding::new(refresh_keystroke, RefreshRemotes, Some(EXPLORER_CONTEXT)),
        ]);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(size(px(1100.), px(740.)), cx)),
            ..Default::default()
        };
        open_window(options, cx, |window, cx| {
            cx.new(|cx| Explorer::new(window, cx))
        })
        .expect("Failed to create Olyvo window");
        cx.activate(true);
    });
}
