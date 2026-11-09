//! Window shell: probe lifecycle, sidebar, toolbar and onboarding panels.

use crate::explorer::{ExplorerEvent, ExplorerPane};
use crate::settings;
use crate::ui::{centered_panel, command_chip, guide_panel, guide_step, readonly_note};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex,
    sidebar::{Sidebar, SidebarGroup, SidebarMenuItem},
    spinner::Spinner,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_domain::CloudPath;
use olyvo_rclone::{RcloneClient, RcloneProbe, RcloneStatus};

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
    pane: Entity<ExplorerPane>,
    _subscriptions: Vec<Subscription>,
}

impl OlyvoApp {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let pane = cx.new(|cx| ExplorerPane::new(window, cx));
        let subscriptions = vec![
            cx.observe(&pane, |_, _, cx| cx.notify()),
            cx.subscribe(&pane, |this, _pane, event: &ExplorerEvent, cx| {
                this.on_pane_event(event, cx);
            }),
        ];
        let mut app = Self {
            remotes: Vec::new(),
            connect_state: ConnectState::Probing,
            busy: false,
            generation: 0,
            rclone_version: None,
            pane,
            _subscriptions: subscriptions,
        };
        app.refresh_remotes(cx);
        app
    }

    fn on_pane_event(&mut self, event: &ExplorerEvent, cx: &mut Context<Self>) {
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
        }
        cx.notify();
    }

    fn refresh_remotes(&mut self, cx: &mut Context<Self>) {
        self.busy = true;
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.connect_state = ConnectState::Probing;
        self.pane.update(cx, |pane, cx| pane.begin_probe(cx));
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
                let current = self.pane.read(cx).current_path(cx);
                let previous_remote = current.map(|current| current.remote().to_owned());
                let current_missing =
                    previous_remote.is_some_and(|remote| !remotes.contains(&remote));
                if current_missing {
                    // The remote we were browsing no longer exists.
                    self.pane.update(cx, |pane, cx| pane.reset(cx));
                }
                self.remotes = remotes.into_iter().map(SharedString::from).collect();
                self.connect_state = ConnectState::Ready;
                let status = format!("已连接 {} 个存储位置", self.remotes.len());
                self.set_pane_status(status, cx);
            }
            RcloneStatus::Ready => {
                self.remotes.clear();
                self.pane.update(cx, |pane, cx| pane.reset(cx));
                self.connect_state = ConnectState::NoRemotes;
                self.set_pane_status("尚未配置任何云盘", cx);
            }
            RcloneStatus::ExecutableMissing => {
                self.remotes.clear();
                self.pane.update(cx, |pane, cx| pane.reset(cx));
                self.connect_state = ConnectState::MissingRclone;
                self.set_pane_status("未检测到 rclone", cx);
            }
            RcloneStatus::CommandFailed(code) => {
                self.remotes.clear();
                self.pane.update(cx, |pane, cx| pane.reset(cx));
                self.connect_state = ConnectState::RcloneBroken(code);
                self.set_pane_status("rclone 命令执行失败", cx);
            }
        }
    }

    fn set_pane_status(&mut self, status: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.pane.update(cx, |pane, _cx| pane.set_status(status));
    }

    fn navigate(&mut self, path: CloudPath, cx: &mut Context<Self>) {
        self.pane.update(cx, |pane, cx| pane.navigate(path, cx));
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
        let current_path = self.pane.read(cx).current_path(cx);
        let current_remote = current_path.map(|path| path.remote().to_owned());
        let mut group = SidebarGroup::new("存储位置");
        if self.connect_state == ConnectState::Ready {
            for remote in &self.remotes {
                let name = remote.clone();
                let active = current_remote.as_deref() == Some(name.as_str());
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
        let busy = self.busy || self.pane.read(cx).is_busy();
        let up_path = self.pane.read(cx).up_path();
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
            .when(busy, |this| this.child(Spinner::new().small()))
            .child(div().flex_1())
            .when_some(up_path, |this, parent| {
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
        settings::open_settings(window, cx, version, remote_count, move |_, cx| {
            if let Some(app) = this.upgrade() {
                app.update(cx, |app, cx| app.refresh_remotes(cx));
            }
        });
    }

    fn render_breadcrumb(&self, cx: &mut Context<Self>) -> AnyElement {
        self.pane.update(cx, |pane, cx| pane.render_breadcrumb(cx))
    }

    fn render_content(&mut self, cx: &mut Context<Self>) -> AnyElement {
        match self.connect_state.clone() {
            ConnectState::Ready => self.pane.update(cx, |pane, cx| pane.render_body(cx)),
            ConnectState::Probing => self.render_probing(cx),
            ConnectState::MissingRclone => Self::render_missing_rclone(cx),
            ConnectState::RcloneBroken(code) => Self::render_rclone_broken(code, cx),
            ConnectState::NoRemotes => Self::render_no_remotes(cx),
        }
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
                        .child(self.pane.read(cx).status()),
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

    fn render_status(&self, cx: &mut Context<Self>) -> AnyElement {
        self.pane.update(cx, |pane, cx| pane.render_status(cx))
    }

    fn on_action_open_selected(
        &mut self,
        _: &crate::OpenSelected,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pane.update(cx, |pane, cx| pane.activate_selected(cx));
    }

    fn on_action_navigate_up(
        &mut self,
        _: &crate::NavigateUp,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pane.update(cx, |pane, cx| pane.navigate_up(cx));
    }

    fn on_action_refresh(
        &mut self,
        _: &crate::RefreshRemotes,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.refresh_remotes(cx);
    }
}

impl Render for OlyvoApp {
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
                    .key_context(crate::EXPLORER_CONTEXT)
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
