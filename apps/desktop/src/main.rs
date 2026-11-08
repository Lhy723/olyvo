//! Olyvo's first native window. Rclone integration is intentionally read-only.
//! This uses GPUI Kit's documented Root-hosted app bootstrap.

use gpui_kit::component::button::Button;
use gpui_kit::*;
use olyvo_domain::{CloudEntry, CloudPath};
use olyvo_rclone::{RcloneClient, RcloneError, RcloneProbe, RcloneStatus};

const BG: u32 = 0x10151d;
const PANEL: u32 = 0x19212d;
const LINE: u32 = 0x293344;
const FG: u32 = 0xeaf1fa;
const MUTED: u32 = 0x8fa2bb;
const ACCENT: u32 = 0x3d7dd8;
const SELECTED: u32 = 0x223047;

#[derive(Debug, Clone, PartialEq, Eq)]
enum ConnectState {
    Probing,
    Ready,
    MissingRclone,
    RcloneBroken(Option<i32>),
    NoRemotes,
}

struct Explorer {
    remotes: Vec<String>,
    entries: Vec<CloudEntry>,
    current: Option<CloudPath>,
    selected: Option<String>,
    status: String,
    busy: bool,
    connect_state: ConnectState,
    /// Path whose last listing failed; shows a retry action until navigation succeeds.
    listing_failed: Option<CloudPath>,
    generation: u64,
    focus_handle: FocusHandle,
}

impl Explorer {
    fn new(cx: &mut Context<Self>) -> Self {
        let mut app = Self {
            remotes: vec![],
            entries: vec![],
            current: None,
            selected: None,
            status: "正在检测本地 rclone ...".into(),
            busy: false,
            connect_state: ConnectState::Probing,
            listing_failed: None,
            generation: 0,
            // The file list tracks this handle, and a tracked handle carries its
            // own tab-stop flags — a div-level `tab_index` is ignored in that
            // path, so the container is made a tab stop here.
            focus_handle: cx.focus_handle().tab_index(0).tab_stop(true),
        };
        app.refresh_remotes(cx);
        app
    }

    fn refresh_remotes(&mut self, cx: &mut Context<Self>) {
        self.busy = true;
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        // While the probe runs the UI hides remote rows and the file list, so
        // a stale view never shows; a successful probe keeps the browsing
        // position, while any not-ready result resets it in `apply_probe`.
        self.connect_state = ConnectState::Probing;
        self.status = "正在检测本地 rclone ...".into();
        cx.notify();
        let work = cx.background_spawn(async move { RcloneClient::new().probe() });
        cx.spawn(async move |this, cx| {
            let probe = work.await;
            let _ = this.update(cx, |state, cx| {
                if state.generation != generation {
                    return;
                }
                state.busy = false;
                state.apply_probe(probe);
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_probe(&mut self, probe: RcloneProbe) {
        let RcloneProbe {
            status, remotes, ..
        } = probe;
        match status {
            RcloneStatus::Ready if !remotes.is_empty() => {
                self.status = format!("已连接 {} 个存储位置", remotes.len());
                let current_remote = self
                    .current
                    .as_ref()
                    .map(|current| current.remote().to_owned());
                if let Some(remote) = current_remote
                    && !remotes.contains(&remote)
                {
                    // The remote we were browsing no longer exists.
                    self.entries.clear();
                    self.current = None;
                    self.selected = None;
                    self.listing_failed = None;
                }
                self.remotes = remotes;
                self.connect_state = ConnectState::Ready;
            }
            RcloneStatus::Ready => {
                self.status = "尚未配置任何云盘".into();
                self.reset_browsing();
                self.connect_state = ConnectState::NoRemotes;
            }
            RcloneStatus::ExecutableMissing => {
                self.status = "未检测到 rclone".into();
                self.reset_browsing();
                self.connect_state = ConnectState::MissingRclone;
            }
            RcloneStatus::CommandFailed(code) => {
                self.status = "rclone 命令执行失败".into();
                self.reset_browsing();
                self.connect_state = ConnectState::RcloneBroken(code);
            }
        }
    }

    fn reset_browsing(&mut self) {
        self.remotes.clear();
        self.entries.clear();
        self.current = None;
        self.selected = None;
        self.listing_failed = None;
    }

    fn navigate(&mut self, path: CloudPath, cx: &mut Context<Self>) {
        self.current = Some(path.clone());
        self.entries.clear();
        self.selected = None;
        self.listing_failed = None;
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.busy = true;
        self.status = format!("正在读取 {path} ...");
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
                        state.status = format!("{} 个文件 / 文件夹", entries.len());
                        state.entries = entries;
                        state.listing_failed = None;
                    }
                    Err(err) => state.apply_listing_error(err, &requested),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Applies a failed directory listing. Only `NotFound` leaves the browse
    /// view, because a vanished binary is an environment problem; every other
    /// failure keeps `current` and `ConnectState::Ready` so the breadcrumb,
    /// the parent action, and the retry action stay available.
    fn apply_listing_error(&mut self, error: RcloneError, requested: &CloudPath) {
        // The rows go away with the listing.
        self.entries.clear();
        self.selected = None;
        match error {
            RcloneError::NotFound => {
                self.reset_browsing();
                self.status = "未检测到 rclone".into();
                self.connect_state = ConnectState::MissingRclone;
            }
            RcloneError::CommandFailed(code) => {
                let code_text = code
                    .map(|code| code.to_string())
                    .unwrap_or_else(|| "未知".to_owned());
                self.status = format!(
                    "无法读取 {requested}（退出码 {code_text}）。检查网络或目录是否存在后重试，或返回上一级。"
                );
                self.listing_failed = Some(requested.clone());
            }
            RcloneError::Io(_) => {
                self.status = "无法启动 rclone，请检查安装与文件权限后重试。".into();
                self.listing_failed = Some(requested.clone());
            }
            RcloneError::InvalidResponse => {
                let message = "rclone 返回了无法识别的数据，请确认 rclone 版本 >= 1.76.0 后重试。";
                self.status = message.to_owned();
                self.listing_failed = Some(requested.clone());
            }
        }
    }

    fn selected_index(&self) -> Option<usize> {
        let selected = self.selected.as_deref()?;
        self.entries.iter().position(|entry| entry.name == selected)
    }

    fn select_index(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(name) = self.entries.get(index).map(|entry| entry.name.clone()) else {
            return;
        };
        self.selected = Some(name);
        cx.notify();
    }

    fn activate_index(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some((name, is_dir)) = self
            .entries
            .get(index)
            .map(|entry| (entry.name.clone(), entry.is_dir))
        else {
            return;
        };
        self.selected = Some(name.clone());
        if !is_dir {
            cx.notify();
            return;
        }
        let Some(path) = self
            .current
            .as_ref()
            .and_then(|current| current.join(&name).ok())
        else {
            return;
        };
        self.navigate(path, cx);
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.entries.is_empty() {
            return;
        }
        let len = self.entries.len();
        let next = match self.selected_index() {
            Some(current) => (current as isize + delta).rem_euclid(len as isize) as usize,
            None if delta > 0 => 0,
            None => len - 1,
        };
        self.selected = Some(self.entries[next].name.clone());
        cx.notify();
    }

    fn on_list_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.focus_handle.is_focused(window) {
            return;
        }
        match event.keystroke.key.as_str() {
            "up" => self.move_selection(-1, cx),
            "down" => self.move_selection(1, cx),
            "enter" => {
                if let Some(index) = self.selected_index() {
                    self.activate_index(index, cx);
                }
            }
            "escape" | "backspace" => {
                let Some(parent) = self
                    .current
                    .as_ref()
                    .filter(|path| !path.is_root())
                    .map(CloudPath::parent)
                else {
                    return;
                };
                self.navigate(parent, cx);
            }
            _ => return,
        }
        cx.stop_propagation();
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

    fn render_probing(&self) -> Stateful<Div> {
        centered_panel(
            div()
                .w(px(460.))
                .bg(rgb(PANEL))
                .border_1()
                .border_color(rgb(LINE))
                .rounded_md()
                .p_5()
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .child(div().text_color(rgb(FG)).child(self.status.clone()))
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(MUTED))
                        .child("正在加载，请稍候..."),
                ),
        )
    }

    fn render_missing_rclone(cx: &mut Context<Self>) -> Stateful<Div> {
        let panel = guide_panel()
            .child(div().text_xl().text_color(rgb(FG)).child("未检测到 rclone"))
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child("Olyvo 通过本机安装的 rclone 访问云盘，但当前系统找不到 rclone 命令。"),
            )
            .child(guide_step(1, "安装 rclone（macOS 使用 Homebrew）："))
            .child(command_chip("brew install rclone"))
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child("其他系统请参考 https://rclone.org/install/ 选择安装方式。"),
            )
            .child(guide_step(2, "在终端运行以下命令，确认安装成功："))
            .child(command_chip("rclone version"))
            .child(guide_step(3, "安装完成后点击下方按钮重新检测。"))
            .child(readonly_note())
            .child(
                Button::new("retry-missing-rclone")
                    .label("刷新重试")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.refresh_remotes(cx);
                    })),
            );
        centered_panel(panel)
    }

    fn render_rclone_broken(code: Option<i32>, cx: &mut Context<Self>) -> Stateful<Div> {
        let code_text = code
            .map(|code| code.to_string())
            .unwrap_or_else(|| "未知".to_owned());
        let panel = guide_panel()
            .child(
                div()
                    .text_xl()
                    .text_color(rgb(FG))
                    .child("rclone 命令执行失败"),
            )
            .child(div().text_sm().text_color(rgb(MUTED)).child(format!(
                "rclone 返回了非零退出状态（退出码：{code_text}）。"
            )))
            .child(guide_step(
                1,
                "可能原因：账号凭据已失效，或 rclone 配置损坏。",
            ))
            .child(guide_step(
                2,
                "请在终端运行以下命令，按提示重新授权或检查安装：",
            ))
            .child(command_chip("rclone config"))
            .child(guide_step(3, "处理完成后点击下方按钮重新检测。"))
            .child(readonly_note())
            .child(
                Button::new("retry-broken-rclone")
                    .label("刷新重试")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.refresh_remotes(cx);
                    })),
            );
        centered_panel(panel)
    }

    fn render_no_remotes(cx: &mut Context<Self>) -> Stateful<Div> {
        let panel = guide_panel()
            .child(
                div()
                    .text_xl()
                    .text_color(rgb(FG))
                    .child("尚未配置任何云盘"),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child("Olyvo 已检测到 rclone，但还没有可用的存储账号。"),
            )
            .child(guide_step(
                1,
                "在终端运行以下命令，按提示添加你的存储账号：",
            ))
            .child(command_chip("rclone config"))
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child("支持 Google Drive、OneDrive、S3、WebDAV 等 rclone 后端。"),
            )
            .child(guide_step(
                2,
                "完成后回到 Olyvo，点击下方按钮刷新账号列表。",
            ))
            .child(readonly_note())
            .child(
                Button::new("refresh-no-remotes")
                    .label("刷新云盘")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.refresh_remotes(cx);
                    })),
            );
        centered_panel(panel)
    }

    fn render_files(&mut self, cx: &mut Context<Self>) -> Stateful<Div> {
        let mut breadcrumb = div()
            .p_2()
            .bg(rgb(PANEL))
            .rounded_md()
            .flex()
            .items_center()
            .gap_1()
            .flex_wrap();
        if let Some(current) = &self.current {
            breadcrumb = breadcrumb.child(div().text_sm().text_color(rgb(MUTED)).child("当前位置"));
            for (index, segment) in current.segments().into_iter().enumerate() {
                if index > 0 {
                    breadcrumb =
                        breadcrumb.child(div().text_sm().text_color(rgb(MUTED)).child("/"));
                }
                let label = if index == 0 {
                    segment.to_string()
                } else {
                    segment
                        .relative_path()
                        .rsplit('/')
                        .next()
                        .unwrap_or_default()
                        .to_owned()
                };
                breadcrumb = breadcrumb.child(
                    Button::new(format!("crumb-{index}"))
                        .label(label)
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.navigate(segment.clone(), cx);
                        })),
                );
            }
        } else {
            breadcrumb = breadcrumb.child(div().text_color(rgb(MUTED)).child("请选择左侧云盘"));
        }

        let mut content = div()
            .id("file-list")
            .track_focus(&self.focus_handle)
            .key_context("FileList")
            .flex_1()
            .h_full()
            .min_w_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_3()
            .p_5()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.on_list_key_down(event, window, cx);
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(div().text_xl().text_color(rgb(FG)).child("我的文件"))
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(MUTED))
                            .child("只读预览 · 不会修改云端数据"),
                    ),
            )
            .child(breadcrumb)
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child(self.status.clone()),
            );

        if let Some(failed) = self.listing_failed.clone() {
            content = content.child(Button::new("retry-listing").label("重试").on_click(
                cx.listener(move |this, _, _, cx| {
                    this.navigate(failed.clone(), cx);
                }),
            ));
        }

        if let Some(current) = &self.current
            && !current.is_root()
        {
            let parent = current.parent();
            content =
                content.child(Button::new("up").label("← 返回上一级").on_click(
                    cx.listener(move |this, _, _, cx| this.navigate(parent.clone(), cx)),
                ));
        }

        if self.busy {
            content = content.child(div().text_color(rgb(MUTED)).child("正在加载，请稍候..."));
        }
        for (index, item) in self.entries.iter().enumerate() {
            let label = format!("{}  {}", if item.is_dir { "📁" } else { "📄" }, item.name);
            let entry_selected = self.selected.as_deref() == Some(item.name.as_str());
            let bytes = item
                .bytes
                .map(|v| format!("  ·  {v} bytes"))
                .unwrap_or_default();
            let row_label = format!("{label}{bytes}");
            let view = cx.weak_entity();
            content = content.child(
                div()
                    .id(format!("file-{index}"))
                    .role(Role::Button)
                    .aria_label(row_label.clone())
                    .on_a11y_action(AccessibleAction::Click, move |_, window, cx| {
                        // gpui's built-in Click fallback synthesizes a click with
                        // click_count 1, which only selects. Screen readers get the
                        // explicit activation path so folders open.
                        let _ = view.update(cx, |this, cx| {
                            window.focus(&this.focus_handle, cx);
                            this.activate_index(index, cx);
                        });
                    })
                    .w_full()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(if entry_selected { ACCENT } else { LINE }))
                    .bg(rgb(if entry_selected { SELECTED } else { PANEL }))
                    .p_2()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        window.focus(&this.focus_handle, cx);
                        this.select_index(index, cx);
                        if event.click_count() == 2 {
                            this.activate_index(index, cx);
                        }
                    }))
                    .child(row_label),
            );
        }

        if let Some(name) = &self.selected {
            content = content.child(
                div()
                    .text_color(rgb(MUTED))
                    .child(format!("已选中：{name}（下载和复制将在后续里程碑实现）")),
            );
        }
        content
    }
}

impl Render for Explorer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut sidebar = div()
            .w(px(258.))
            .h_full()
            .bg(rgb(PANEL))
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().text_xl().text_color(rgb(FG)).child("Olyvo"))
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child("ALL YOUR CLOUDS, ONE SPACE"),
            )
            .child(
                Button::new("refresh-remotes")
                    .label("刷新云盘")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.refresh_remotes(cx);
                    })),
            )
            .child(div().mt_3().text_color(rgb(MUTED)).child("存储位置"));

        if self.connect_state == ConnectState::Ready {
            for (index, remote) in self.remotes.iter().enumerate() {
                let name = remote.clone();
                sidebar = sidebar.child(
                    Button::new(format!("remote-{index}"))
                        .label(format!("☁  {name}"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Ok(path) = CloudPath::root(&name) {
                                this.navigate(path, cx);
                            }
                        })),
                );
            }
        } else {
            sidebar = sidebar.child(
                div()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child(self.sidebar_hint()),
            );
        }

        let connect_state = self.connect_state.clone();
        let content = match connect_state {
            ConnectState::Ready => self.render_files(cx),
            ConnectState::Probing => self.render_probing(),
            ConnectState::MissingRclone => Self::render_missing_rclone(cx),
            ConnectState::RcloneBroken(code) => Self::render_rclone_broken(code, cx),
            ConnectState::NoRemotes => Self::render_no_remotes(cx),
        };

        div()
            .size_full()
            .bg(rgb(BG))
            .text_color(rgb(FG))
            .flex()
            .child(sidebar)
            .child(content)
    }
}

fn centered_panel(panel: Div) -> Stateful<Div> {
    div()
        .id("guide-panel")
        .flex_1()
        .h_full()
        .min_w_0()
        .overflow_y_scroll()
        .flex()
        .items_center()
        .justify_center()
        .p_5()
        .child(panel)
}

fn guide_panel() -> Div {
    div()
        .w(px(560.))
        .bg(rgb(PANEL))
        .border_1()
        .border_color(rgb(LINE))
        .rounded_md()
        .p_5()
        .flex()
        .flex_col()
        .gap_3()
}

fn guide_step(index: u8, text: &str) -> Div {
    div()
        .flex()
        .items_start()
        .gap_2()
        .child(
            div()
                .flex_shrink_0()
                .text_sm()
                .text_color(rgb(ACCENT))
                .child(format!("{index}.")),
        )
        .child(div().text_sm().text_color(rgb(FG)).child(text.to_owned()))
}

fn command_chip(command: &str) -> Div {
    div()
        .bg(rgb(BG))
        .border_1()
        .border_color(rgb(LINE))
        .rounded_md()
        .px_3()
        .py_2()
        .text_sm()
        .text_color(rgb(FG))
        .child(command.to_owned())
}

fn readonly_note() -> Div {
    div()
        .text_xs()
        .text_color(rgb(MUTED))
        .child("Olyvo 只调用 rclone 的只读命令，不会读取或显示 rclone 配置内容。")
}

fn main() {
    application().with_assets(assets::Assets).run(|cx| {
        init(cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(size(px(1100.), px(740.)), cx)),
            ..Default::default()
        };
        open_window(options, cx, |_, cx| cx.new(Explorer::new))
            .expect("Failed to create Olyvo window");
    });
}
