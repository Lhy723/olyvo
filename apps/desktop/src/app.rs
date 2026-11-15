//! Window shell: probe lifecycle, sidebar, toolbar and onboarding panels.

use crate::copy_plan;
use crate::explorer::{ExplorerEvent, ExplorerPane, PaneSide};
use crate::preview::DetailsPanel;
use crate::settings;
use crate::transfers::{self, TransferHistory};
use crate::ui::{centered_panel, command_chip, guide_panel, guide_step, readonly_note};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _, WindowExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex, h_resizable, resizable_panel,
    sidebar::{Sidebar, SidebarGroup, SidebarMenuItem},
    spinner::Spinner,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_domain::CloudPath;
use olyvo_journal::TransferJournal;
use olyvo_rclone::{RcloneClient, RcloneProbe, RcloneStatus};

actions!(olyvo, [FocusLeftPane, FocusRightPane]);

#[derive(Debug, Clone, PartialEq, Eq)]
enum ConnectState {
    Probing,
    Ready,
    MissingRclone,
    RcloneBroken(Option<i32>),
    NoRemotes,
}

pub(crate) struct OlyvoApp {
    remotes: Vec<SharedString>,
    connect_state: ConnectState,
    busy: bool,
    generation: u64,
    rclone_version: Option<SharedString>,
    left: Entity<ExplorerPane>,
    right: Entity<ExplorerPane>,
    details: Entity<DetailsPanel>,
    active_pane: PaneSide,
    /// Local durable copy journal; `None` when no per-user data directory exists.
    journal: Option<TransferJournal>,
    history: TransferHistory,
    interrupted_banner_dismissed: bool,
    _subscriptions: Vec<Subscription>,
}

impl OlyvoApp {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let left = cx.new(|cx| ExplorerPane::new(window, cx, PaneSide::Left));
        let right = cx.new(|cx| ExplorerPane::new(window, cx, PaneSide::Right));
        let details = cx.new(|_| DetailsPanel::new());
        let app_weak = cx.entity().downgrade();
        details.update(cx, |panel, _cx| {
            panel.on_copy_to_other_pane(move |window, cx| {
                if let Some(app) = app_weak.upgrade() {
                    app.update(cx, |app, cx| app.open_copy_plan(window, cx));
                }
            });
        });
        let subscriptions = vec![
            cx.observe(&left, |_, _, cx| cx.notify()),
            cx.observe(&right, |_, _, cx| cx.notify()),
            cx.subscribe(&left, |this, _pane, event: &ExplorerEvent, cx| {
                this.on_pane_event(PaneSide::Left, event, cx);
            }),
            cx.subscribe(&right, |this, _pane, event: &ExplorerEvent, cx| {
                this.on_pane_event(PaneSide::Right, event, cx);
            }),
        ];

        let focus_left = if cx.platform_info().is_mac() {
            "cmd-1"
        } else {
            "ctrl-1"
        };
        let focus_right = if cx.platform_info().is_mac() {
            "cmd-2"
        } else {
            "ctrl-2"
        };
        cx.bind_keys([
            KeyBinding::new(focus_left, FocusLeftPane, None),
            KeyBinding::new(focus_right, FocusRightPane, None),
        ]);

        let journal = TransferJournal::open_default();
        let history = TransferHistory::load(journal.as_ref());
        let mut app = Self {
            remotes: Vec::new(),
            connect_state: ConnectState::Probing,
            busy: false,
            generation: 0,
            rclone_version: None,
            left,
            right,
            details,
            active_pane: PaneSide::Left,
            journal,
            history,
            interrupted_banner_dismissed: false,
            _subscriptions: subscriptions,
        };
        app.refresh_remotes(cx);
        app
    }

    fn pane_entity(&self, side: PaneSide) -> Entity<ExplorerPane> {
        match side {
            PaneSide::Left => self.left.clone(),
            PaneSide::Right => self.right.clone(),
        }
    }

    fn active_entity(&self) -> Entity<ExplorerPane> {
        self.pane_entity(self.active_pane)
    }

    fn on_pane_event(&mut self, side: PaneSide, event: &ExplorerEvent, cx: &mut Context<Self>) {
        match event {
            ExplorerEvent::Navigated => {
                // A navigation supersedes any running probe.
                self.connect_state = ConnectState::Ready;
                self.busy = false;
                self.generation = self.generation.wrapping_add(1);
            }
            ExplorerEvent::RcloneMissing => {
                self.remotes.clear();
                self.connect_state = ConnectState::MissingRclone;
                self.busy = false;
            }
            ExplorerEvent::SelectionChanged => {
                // Interacting with a pane's rows makes it the keyboard target.
                self.active_pane = side;
            }
            ExplorerEvent::SelectionCleared => {
                // Clearing a selection must not change the active pane; the
                // unconditional sync below refreshes the details panel.
            }
            ExplorerEvent::PathChanged => {}
        }
        self.sync_details(cx);
        cx.notify();
    }

    /// Mirror the active pane's selection into the details panel and decide
    /// whether "copy to the other pane" is available.
    fn sync_details(&mut self, cx: &mut Context<Self>) {
        let pane = self.active_entity();
        let other = self.pane_entity(self.active_pane.other());
        let (path, entry, destination_ready) = {
            let pane = pane.read(cx);
            let destination_ready = other.read(cx).current_path(cx).is_some();
            (
                pane.current_path(cx),
                pane.selected_entry(cx),
                destination_ready,
            )
        };
        let copy_enabled = path.is_some() && entry.is_some() && destination_ready;
        self.details.update(cx, |panel, cx| {
            panel.show(path, entry);
            panel.set_copy_enabled(copy_enabled);
            cx.notify();
        });
    }

    fn open_copy_plan(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let source = self.active_entity();
        let destination_pane = self.pane_entity(self.active_pane.other());
        let (source_path, entry, destination) = {
            let source = source.read(cx);
            (
                source.current_path(cx),
                source.selected_entry(cx),
                destination_pane.read(cx).current_path(cx),
            )
        };
        let (Some(source_path), Some(entry), Some(destination)) = (source_path, entry, destination)
        else {
            return;
        };
        let items = vec![olyvo_domain::CopyPreviewItem {
            name: entry.name.clone(),
            is_dir: entry.is_dir,
            bytes: entry.bytes,
        }];
        let this = cx.entity().downgrade();
        copy_plan::open_copy_plan(
            window,
            cx,
            source_path,
            destination,
            items,
            self.journal.clone(),
            move |window, cx| {
                destination_pane.update(cx, |pane, cx| pane.refresh(window, cx));
                if let Some(app) = this.upgrade() {
                    app.update(cx, |app, cx| app.refresh_history(cx));
                }
            },
        );
    }

    fn refresh_remotes(&mut self, cx: &mut Context<Self>) {
        self.busy = true;
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.connect_state = ConnectState::Probing;
        for side in [PaneSide::Left, PaneSide::Right] {
            self.pane_entity(side)
                .update(cx, |pane, cx| pane.begin_probe(cx));
        }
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
                for side in [PaneSide::Left, PaneSide::Right] {
                    let pane = self.pane_entity(side);
                    let current_remote = pane
                        .read(cx)
                        .current_path(cx)
                        .map(|path| path.remote().to_owned());
                    if current_remote.is_some_and(|remote| !remotes.contains(&remote)) {
                        // The remote this pane was browsing no longer exists.
                        pane.update(cx, |pane, cx| pane.reset(cx));
                    }
                }
                self.remotes = remotes.into_iter().map(SharedString::from).collect();
                self.connect_state = ConnectState::Ready;
                let status = format!("已连接 {} 个存储位置", self.remotes.len());
                self.set_pane_status(status, cx);
            }
            RcloneStatus::Ready => {
                self.remotes.clear();
                self.reset_panes(cx);
                self.connect_state = ConnectState::NoRemotes;
                self.set_pane_status("尚未配置任何云盘", cx);
            }
            RcloneStatus::ExecutableMissing => {
                self.remotes.clear();
                self.reset_panes(cx);
                self.connect_state = ConnectState::MissingRclone;
                self.set_pane_status("未检测到 rclone", cx);
            }
            RcloneStatus::CommandFailed(code) => {
                self.remotes.clear();
                self.reset_panes(cx);
                self.connect_state = ConnectState::RcloneBroken(code);
                self.set_pane_status("rclone 命令执行失败", cx);
            }
        }
    }

    fn reset_panes(&mut self, cx: &mut Context<Self>) {
        for side in [PaneSide::Left, PaneSide::Right] {
            self.pane_entity(side).update(cx, |pane, cx| pane.reset(cx));
        }
    }

    fn set_pane_status(&self, status: impl Into<SharedString>, cx: &mut Context<Self>) {
        let status = status.into();
        for side in [PaneSide::Left, PaneSide::Right] {
            self.pane_entity(side)
                .update(cx, |pane, _cx| pane.set_status(status.clone()));
        }
    }

    fn navigate(&mut self, path: CloudPath, window: &mut Window, cx: &mut Context<Self>) {
        let pane = self.active_entity();
        pane.update(cx, |pane, cx| pane.navigate(path, window, cx));
    }

    fn focus_active_pane(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.active_entity()
            .update(cx, |pane, cx| pane.focus_pane(window, cx));
    }

    fn activate_pane(&mut self, side: PaneSide, window: &mut Window, cx: &mut Context<Self>) {
        self.active_pane = side;
        self.pane_entity(side)
            .update(cx, |pane, cx| pane.focus_pane(window, cx));
        self.sync_details(cx);
        cx.notify();
    }

    fn activate_on_click(&mut self, side: PaneSide, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_pane == side {
            return;
        }
        let _ = window;
        self.active_pane = side;
        // Do not move keyboard focus here: clicks on the filter input or the
        // breadcrumb must keep their own focus. Row clicks focus the table.
        self.sync_details(cx);
        cx.notify();
    }

    /// Re-reads the local journal after a copy or retry changes it.
    fn refresh_history(&mut self, cx: &mut Context<Self>) {
        self.history = TransferHistory::load(self.journal.as_ref());
        if self.history.interrupted_count() == 0 {
            self.interrupted_banner_dismissed = false;
        }
        cx.notify();
    }

    fn open_transfer_center(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        let journal = self.journal.clone();
        let history = self.history.clone();
        transfers::open_transfer_center(window, cx, history, move |record, window, cx| {
            window.close_dialog(cx);
            let (source, destination) = (record.source.clone(), record.destination.clone());
            let items = transfers::retry_preview_items(&record);
            let journal = journal.clone();
            let this = this.clone();
            copy_plan::open_copy_plan(
                window,
                cx,
                source,
                destination,
                items,
                journal,
                move |window, cx| {
                    if let Some(app) = this.upgrade() {
                        app.update(cx, |app, cx| {
                            app.refresh_history(cx);
                            for side in [PaneSide::Left, PaneSide::Right] {
                                app.pane_entity(side)
                                    .update(cx, |pane, cx| pane.refresh(window, cx));
                            }
                        });
                    }
                },
            );
        });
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
        let current_remote = {
            let pane = self.active_entity();
            pane.read(cx).current_path(cx)
        }
        .map(|path| path.remote().to_owned());
        let mut group = SidebarGroup::new("存储位置");
        if self.connect_state == ConnectState::Ready {
            for remote in &self.remotes {
                let name = remote.clone();
                let active = current_remote.as_deref() == Some(name.as_str());
                group = group.child(
                    SidebarMenuItem::new(remote.as_str())
                        .icon(Icon::new(IconName::Cloud).small())
                        .active(active)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Ok(path) = CloudPath::root(name.as_str()) {
                                this.navigate(path, window, cx);
                                this.focus_active_pane(window, cx);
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
                    .child("复制不覆盖 · 不删除"),
            )
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let busy = self.busy || self.left.read(cx).is_busy() || self.right.read(cx).is_busy();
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
                    .child("浏览与复制"),
            )
            .when(busy, |this| this.child(Spinner::new().small()))
            .child(div().flex_1())
            .child(
                Button::new("open-transfers")
                    .ghost()
                    .small()
                    .icon(IconName::ListChecks)
                    .label(transfers_button_label(
                        self.history.interrupted_count(),
                        self.history.records.len(),
                    ))
                    .on_click(
                        cx.listener(|this, _, window, cx| this.open_transfer_center(window, cx)),
                    ),
            )
            .child(
                Button::new("open-help")
                    .ghost()
                    .small()
                    .icon(IconName::BookOpen)
                    .label("帮助")
                    .on_click(cx.listener(|_, _, window, cx| crate::help::open_help(window, cx))),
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
        settings::open_settings(window, cx, version, remote_count, move |_, cx| {
            if let Some(app) = this.upgrade() {
                app.update(cx, |app, cx| app.refresh_remotes(cx));
            }
        });
    }

    fn render_main(&self, cx: &mut Context<Self>) -> AnyElement {
        match self.connect_state.clone() {
            ConnectState::Ready => self.render_explorer(cx),
            ConnectState::Probing => self.render_probing(cx),
            ConnectState::MissingRclone => Self::render_missing_rclone(cx),
            ConnectState::RcloneBroken(code) => Self::render_rclone_broken(code, cx),
            ConnectState::NoRemotes => Self::render_no_remotes(cx),
        }
    }

    fn render_explorer(&self, cx: &mut Context<Self>) -> AnyElement {
        let border = cx.theme().border;
        h_flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(
                div().flex_1().min_w_0().h_full().child(
                    h_resizable("explorer-split")
                        .child(
                            resizable_panel()
                                .size_range(px(240.)..px(4000.))
                                .child(self.render_pane(PaneSide::Left, cx)),
                        )
                        .child(
                            resizable_panel()
                                .size_range(px(240.)..px(4000.))
                                .child(self.render_pane(PaneSide::Right, cx)),
                        ),
                ),
            )
            .child(
                div()
                    .w(px(280.))
                    .h_full()
                    .flex_shrink_0()
                    .border_l_1()
                    .border_color(border)
                    .child(self.details.clone()),
            )
            .into_any_element()
    }

    fn render_pane(&self, side: PaneSide, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let active = self.active_pane == side;
        div()
            .id(SharedString::from(format!("pane-{}", side.key())))
            .size_full()
            .min_w_0()
            .flex()
            .flex_col()
            .border_1()
            .border_color(if active { theme.primary } else { theme.border })
            // Capture so a click on a row, a button or the filter still marks
            // this pane as the active one before the child consumes the event.
            .capture_any_mouse_down(cx.listener(move |this, _, window, cx| {
                this.activate_on_click(side, window, cx);
            }))
            .child(self.pane_entity(side))
            .into_any_element()
    }

    /// A single, dismissible notice about runs interrupted by an app exit.
    /// Shown while browsing; the toolbar keeps the record count visible in every
    /// onboarding state.
    fn render_interrupted_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let interrupted = self.history.interrupted_count();
        if interrupted == 0
            || self.interrupted_banner_dismissed
            || self.connect_state != ConnectState::Ready
        {
            return None;
        }
        Some(
            h_flex()
                .w_full()
                .flex_shrink_0()
                .p_3()
                .gap_2()
                .items_center()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(
                    Alert::warning(
                        "interrupted-transfers",
                        format!(
                            "上次有 {interrupted} 个复制任务被中断（应用在复制过程中退出）。已复制的项目可能已存在，重试会跳过同名文件，不会覆盖。"
                        ),
                    )
                    .title("有复制任务中断"),
                )
                .child(div().flex_1())
                .child(
                    Button::new("view-interrupted-transfers")
                        .small()
                        .label("查看记录")
                        .on_click(
                            cx.listener(|this, _, window, cx| this.open_transfer_center(window, cx)),
                        ),
                )
                .child(
                    Button::new("dismiss-interrupted-transfers")
                        .small()
                        .ghost()
                        .icon(IconName::X)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.interrupted_banner_dismissed = true;
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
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
                        .child(self.active_entity().read(cx).status()),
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

    fn on_action_open_selected(
        &mut self,
        _: &crate::OpenSelected,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.active_entity();
        pane.update(cx, |pane, cx| pane.activate_selected(window, cx));
    }

    fn on_action_navigate_up(
        &mut self,
        _: &crate::NavigateUp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.active_entity();
        pane.update(cx, |pane, cx| pane.navigate_up(window, cx));
    }

    fn on_action_navigate_back(
        &mut self,
        _: &crate::NavigateBack,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.active_entity();
        pane.update(cx, |pane, cx| pane.go_back(window, cx));
    }

    fn on_action_navigate_forward(
        &mut self,
        _: &crate::NavigateForward,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.active_entity();
        pane.update(cx, |pane, cx| pane.go_forward(window, cx));
    }

    fn on_action_refresh(
        &mut self,
        _: &crate::RefreshRemotes,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.active_entity();
        pane.update(cx, |pane, cx| pane.refresh(window, cx));
    }

    fn on_action_focus_left(
        &mut self,
        _: &FocusLeftPane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.activate_pane(PaneSide::Left, window, cx);
    }

    fn on_action_focus_right(
        &mut self,
        _: &FocusRightPane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.activate_pane(PaneSide::Right, window, cx);
    }
}

impl Render for OlyvoApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .on_action(cx.listener(Self::on_action_focus_left))
            .on_action(cx.listener(Self::on_action_focus_right))
            .child(self.render_sidebar(cx))
            .child(
                v_flex()
                    .flex_1()
                    .h_full()
                    .min_w_0()
                    .key_context(crate::EXPLORER_CONTEXT)
                    .on_action(cx.listener(Self::on_action_open_selected))
                    .on_action(cx.listener(Self::on_action_navigate_up))
                    .on_action(cx.listener(Self::on_action_navigate_back))
                    .on_action(cx.listener(Self::on_action_navigate_forward))
                    .on_action(cx.listener(Self::on_action_refresh))
                    .child(self.render_toolbar(cx))
                    .when_some(self.render_interrupted_banner(cx), |this, banner| {
                        this.child(banner)
                    })
                    .child(self.render_main(cx)),
            )
    }
}

/// Compact transfer-records label: interrupted runs are the actionable part.
fn transfers_button_label(interrupted: usize, total: usize) -> SharedString {
    if interrupted > 0 {
        SharedString::from(format!("传输记录 · {interrupted} 中断"))
    } else if total > 0 {
        SharedString::from(format!("传输记录 · {total}"))
    } else {
        SharedString::from("传输记录")
    }
}
