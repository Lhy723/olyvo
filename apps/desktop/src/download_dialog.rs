//! Download/open progress dialog.
//!
//! The service owns the worker; this dialog only observes and cancels it. A
//! cancelled download never claims a completed open, and a successful copy is
//! reported with the exact private temporary path so cleanup is explicit.

use crate::download_model::CLEANUP_NOTICE;
use crate::download_service::{DownloadId, DownloadSnapshot, DownloadState};
use crate::ui::human_bytes;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, WindowExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex,
    progress::Progress,
    v_flex,
};
use gpui_kit::*;
use std::rc::Rc;

/// Called on the UI thread after a completed copy, so the system `open`
/// command is never launched from a background worker thread.
type OpenHandler = Rc<dyn Fn(DownloadSnapshot, &mut Window, &mut App)>;
type CancelHandler = Rc<dyn Fn(DownloadId, &mut App)>;

pub(crate) struct DownloadPanel {
    snapshot: DownloadSnapshot,
    open: OpenHandler,
}

impl DownloadPanel {
    fn new(snapshot: DownloadSnapshot, open: OpenHandler) -> Self {
        Self { snapshot, open }
    }

    fn update(&mut self, snapshot: DownloadSnapshot) {
        self.snapshot = snapshot;
    }

    fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let snapshot = self.snapshot.clone();
        (self.open)(snapshot, window, cx);
    }
}

impl Render for DownloadPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let snapshot = &self.snapshot;
        let mut body = v_flex()
            .w_full()
            .gap_3()
            .p_1()
            .child(
                div()
                    .text_sm()
                    .font_semibold()
                    .text_color(theme.foreground)
                    .child(SharedString::from(snapshot.name.clone())),
            )
            .child(div().text_xs().text_color(theme.muted_foreground).child(
                "下载只读取云端文件到本次运行的私密临时目录；不会修改云端，也不会镜像整个文件夹。",
            ));

        match snapshot.state {
            DownloadState::Copying => {
                let percent = snapshot.percent();
                body = body
                    .child(
                        Progress::new(SharedString::from(format!(
                            "download-progress-{}",
                            snapshot.id
                        )))
                        .w_full()
                        .loading(percent.is_none())
                        .value(percent.unwrap_or(0.))
                        .small(),
                    )
                    .child(div().text_xs().text_color(theme.muted_foreground).child(
                        SharedString::from(match percent {
                            Some(value) => {
                                format!("正在下载… {value:.0}% · 已用 {}s", snapshot.elapsed_secs)
                            }
                            None => match snapshot.bytes {
                                Some(_) => format!(
                                    "正在下载…（大小已知，尚无本地字节反馈）· 已用 {}s",
                                    snapshot.elapsed_secs
                                ),
                                None => format!(
                                    "正在下载…（云端未提供大小）· 已用 {}s",
                                    snapshot.elapsed_secs
                                ),
                            },
                        }),
                    ));
            }
            DownloadState::Finished { bytes } => {
                body = body
                    .child(
                        Alert::success(
                            "download-success",
                            "文件已下载；点击“用默认应用打开”后会在系统中启动。",
                        )
                        .title("下载完成"),
                    )
                    .child(path_row(&snapshot.path, cx))
                    .child(div().text_xs().text_color(theme.muted_foreground).child(
                        SharedString::from(match (bytes, snapshot.bytes) {
                            (Some(actual), Some(expected)) if actual == expected => {
                                format!("本地大小：{}（与 live 列表一致）", human_bytes(actual))
                            }
                            (Some(actual), _) => format!("本地大小：{}", human_bytes(actual)),
                            (None, _) => "本地大小：无法读取".to_owned(),
                        }),
                    ));
            }
            DownloadState::Failed(failure) => {
                body = body.child(
                    Alert::error("download-failure", failure.message()).title(failure.title()),
                );
                if matches!(failure, crate::download_model::DownloadFailure::OpenFailed) {
                    body = body.child(path_row(&snapshot.path, cx));
                }
                body = body
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(SharedString::from(failure.preserved())),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(SharedString::from(failure.next_step())),
                    );
            }
            DownloadState::Cancelled => {
                body = body
                    .child(
                        Alert::warning(
                            "download-cancelled",
                            "已取消下载；复制进程已经停止并回收，未用默认应用打开。",
                        )
                        .title("下载已取消"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(crate::download_model::DownloadFailure::Cancelled.preserved()),
                    );
            }
        }

        body.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(CLEANUP_NOTICE),
        )
    }
}

fn path_row(path: &std::path::Path, cx: &App) -> Div {
    let theme = cx.theme();
    v_flex()
        .w_full()
        .gap_1()
        .child(
            div()
                .text_xs()
                .font_semibold()
                .text_color(theme.foreground)
                .child("临时路径"),
        )
        .child(
            div()
                .w_full()
                .p_2()
                .rounded(theme.radius)
                .bg(theme.muted.opacity(0.5))
                .font_family(theme.mono_font_family.clone())
                .text_xs()
                .text_color(theme.foreground)
                .child(SharedString::from(path.to_string_lossy().into_owned())),
        )
}

struct DownloadFooter {
    state: Entity<DownloadPanel>,
    cancel: CancelHandler,
    _subscription: Subscription,
}

impl DownloadFooter {
    fn new(state: Entity<DownloadPanel>, cancel: CancelHandler, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&state, |_, _, cx| cx.notify());
        Self {
            state,
            cancel,
            _subscription: subscription,
        }
    }
}

impl Render for DownloadFooter {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let snapshot = self.state.read(cx).snapshot.clone();
        let mut row = h_flex().w_full().justify_end().gap_2();
        if snapshot.state == DownloadState::Copying {
            let id = snapshot.id;
            row = row.child(
                Button::new(SharedString::from(format!("download-cancel-{id}")))
                    .small()
                    .danger()
                    .icon(IconName::X)
                    .label(if snapshot.cancelling {
                        "正在取消…"
                    } else {
                        "取消下载"
                    })
                    .tooltip("确认前会等待复制进程被终止并回收")
                    .disabled(snapshot.cancelling)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        (this.cancel)(id, cx);
                        cx.notify();
                    })),
            );
        }
        let can_open = matches!(snapshot.state, DownloadState::Finished { .. });
        let open_id = snapshot.id;
        row = row
            .child(
                Button::new(SharedString::from(format!("download-open-{open_id}")))
                    .primary()
                    .small()
                    .icon(IconName::ExternalLink)
                    .label("用默认应用打开")
                    .disabled(!can_open)
                    .tooltip(if can_open {
                        "调用 macOS 系统默认应用打开已下载的文件"
                    } else {
                        "下载完成后才能打开"
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.state.update(cx, |panel, cx| panel.open(window, cx));
                    })),
            )
            .child(
                Button::new("download-close")
                    .small()
                    .label("关闭")
                    .on_click(|_, window, cx| window.close_dialog(cx)),
            );
        row
    }
}

/// Opens the download dialog. The caller supplies callbacks into the app-owned
/// service; the dialog itself never holds a worker or a filesystem handle.
pub(crate) fn open_download_dialog(
    window: &mut Window,
    cx: &mut App,
    snapshot: DownloadSnapshot,
    on_cancel: impl Fn(DownloadId, &mut App) + 'static,
    on_open: impl Fn(DownloadSnapshot, &mut Window, &mut App) + 'static,
) -> DownloadPanelHandle {
    let on_open: OpenHandler = Rc::new(on_open);
    let cancel: CancelHandler = Rc::new(on_cancel);
    let panel = cx.new(|_| DownloadPanel::new(snapshot, on_open));
    let handle = panel.downgrade();
    let footer = cx.new(|cx| DownloadFooter::new(panel.clone(), cancel, cx));
    window.open_dialog(cx, move |dialog, _window, _cx| {
        dialog
            .title("下载文件")
            .w(px(640.))
            .child(panel.clone())
            .footer(footer.clone())
    });
    handle
}

pub(crate) type DownloadPanelHandle = WeakEntity<DownloadPanel>;

pub(crate) fn update_panel(handle: &DownloadPanelHandle, snapshot: DownloadSnapshot, cx: &mut App) {
    let _ = handle.update(cx, |panel, cx| {
        panel.update(snapshot);
        cx.notify();
    });
}
