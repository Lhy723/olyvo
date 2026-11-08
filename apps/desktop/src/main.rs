//! Olyvo's first native window. Rclone integration is intentionally read-only.
//! This uses GPUI Kit's documented Root-hosted app bootstrap.

use gpui_kit::component::button::Button;
use gpui_kit::*;
use olyvo_domain::{CloudEntry, CloudPath};
use olyvo_rclone::RcloneClient;

const BG: u32 = 0x10151d;
const PANEL: u32 = 0x19212d;
const LINE: u32 = 0x293344;
const FG: u32 = 0xeaf1fa;
const MUTED: u32 = 0x8fa2bb;

struct Explorer {
    remotes: Vec<String>,
    entries: Vec<CloudEntry>,
    current: Option<CloudPath>,
    selected: Option<String>,
    status: String,
    busy: bool,
    generation: u64,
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
            generation: 0,
        };
        app.refresh_remotes(cx);
        app
    }

    fn refresh_remotes(&mut self, cx: &mut Context<Self>) {
        self.busy = true;
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.status = "正在读取账号列表...".into();
        cx.notify();
        let work = cx.background_spawn(async move { RcloneClient::new().list_remotes() });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |state, cx| {
                if state.generation != generation {
                    return;
                }
                state.busy = false;
                match result {
                    Ok(remotes) => {
                        state.status = if remotes.is_empty() {
                            "没有已配置的云盘。请运行 rclone config 添加账号。".to_owned()
                        } else {
                            format!("已连接 {} 个存储位置", remotes.len())
                        };
                        state.remotes = remotes;
                    }
                    Err(err) => {
                        state.remotes.clear();
                        state.status = err.to_string();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn navigate(&mut self, path: CloudPath, cx: &mut Context<Self>) {
        self.current = Some(path.clone());
        self.entries.clear();
        self.selected = None;
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.busy = true;
        self.status = format!("正在读取 {path} ...");
        cx.notify();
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
                    }
                    Err(err) => {
                        state.status = err.to_string();
                        state.entries.clear();
                    }
                }
                cx.notify();
            });
        })
        .detach();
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

        let mut content = div()
            .id("file-list")
            .flex_1()
            .h_full()
            .min_w_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_3()
            .p_5()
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
            .child(
                div()
                    .p_3()
                    .bg(rgb(PANEL))
                    .rounded_md()
                    .text_color(rgb(MUTED))
                    .child(
                        self.current
                            .as_ref()
                            .map_or("请选择左侧云盘".to_owned(), |p| p.to_string()),
                    ),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child(self.status.clone()),
            );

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
            let entry_name = item.name.clone();
            let is_dir = item.is_dir;
            let base = self.current.clone();
            let bytes = item
                .bytes
                .map(|v| format!("  ·  {v} bytes"))
                .unwrap_or_default();
            content = content.child(
                div()
                    .w_full()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(LINE))
                    .bg(rgb(PANEL))
                    .p_2()
                    .child(
                        Button::new(format!("file-{index}"))
                            .label(format!("{label}{bytes}"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if is_dir {
                                    if let Some(path) =
                                        base.as_ref().and_then(|p| p.join(&entry_name).ok())
                                    {
                                        this.navigate(path, cx);
                                    }
                                } else {
                                    this.selected = Some(entry_name.clone());
                                    cx.notify();
                                }
                            })),
                    ),
            );
        }

        if let Some(name) = &self.selected {
            content = content.child(
                div()
                    .text_color(rgb(MUTED))
                    .child(format!("已选中：{name}（下载和复制将在后续里程碑实现）")),
            );
        }
        div()
            .size_full()
            .bg(rgb(BG))
            .text_color(rgb(FG))
            .flex()
            .child(sidebar)
            .child(content)
    }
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
