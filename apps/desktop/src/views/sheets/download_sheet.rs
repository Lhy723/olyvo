//! Non-blocking download & open sheet (`DownloadSheet`).
//!
//! Styled with [`Palette::current`] over [`DownloadSnapshot`]. The background
//! download worker is owned by `DownloadService` (private `0700` temp dir,
//! child kill+reap cancellation), while launching the macOS default app runs
//! strictly off the UI thread via `cx.background_spawn`.

#![allow(dead_code)]

use crate::models::download_model::{CLEANUP_NOTICE, DownloadFailure, DownloadResult};
use crate::services::download_service::{DownloadId, DownloadSnapshot, DownloadState};
use crate::theme::palette::{Palette, tabular_figures};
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

pub(crate) type CancelHandler = Rc<dyn Fn(DownloadId, &mut App)>;

/// Handle held by the shell/caller to push fresh [`DownloadSnapshot`] updates
/// from `DownloadService` into an open `DownloadSheet`.
#[derive(Clone)]
pub(crate) struct DownloadSheetHandle {
    entity: WeakEntity<DownloadSheet>,
}

impl DownloadSheetHandle {
    pub(crate) fn update(&self, snapshot: DownloadSnapshot, cx: &mut App) {
        let _ = self.entity.update(cx, |sheet, cx| {
            sheet.apply_snapshot(snapshot);
            cx.notify();
        });
    }
}

pub(crate) struct DownloadSheet {
    snapshot: DownloadSnapshot,
    opening: bool,
    open_failure: Option<DownloadFailure>,
    path_copied: bool,
}

impl DownloadSheet {
    fn new(snapshot: DownloadSnapshot) -> Self {
        Self {
            snapshot,
            opening: false,
            open_failure: None,
            path_copied: false,
        }
    }

    fn apply_snapshot(&mut self, mut snapshot: DownloadSnapshot) {
        if snapshot.id != self.snapshot.id {
            self.opening = false;
            self.open_failure = None;
            self.path_copied = false;
        } else if let Some(failure) = self.open_failure
            && matches!(snapshot.state, DownloadState::Finished { .. })
        {
            // Preserve an explicit open failure over stale Finished snapshots
            // emitted by DownloadService polls.
            snapshot.state = DownloadState::Failed(failure);
        }
        self.snapshot = snapshot;
    }

    fn open_in_background(&mut self, cx: &mut Context<Self>) {
        if self.opening || !matches!(self.snapshot.state, DownloadState::Finished { .. }) {
            return;
        }
        let target_id = self.snapshot.id;
        let result = build_download_result(&self.snapshot);
        self.opening = true;
        self.open_failure = None;
        cx.notify();

        let work = cx.background_spawn(async move {
            crate::services::download_service::open_with_default_app(&result)
        });
        cx.spawn(async move |this, cx| {
            let outcome = work.await;
            let _ = this.update(cx, |sheet, cx| {
                if sheet.snapshot.id != target_id {
                    return;
                }
                sheet.opening = false;
                if let Err(failure) = outcome {
                    sheet.open_failure = Some(failure);
                    sheet.snapshot.state = DownloadState::Failed(failure);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn copy_temp_path(&mut self, cx: &mut Context<Self>) {
        let raw = self.snapshot.path.to_string_lossy().into_owned();
        cx.write_to_clipboard(ClipboardItem::new_string(raw));
        self.path_copied = true;
        cx.notify();
    }

    fn render_temp_path_card(&self, palette: &Palette, cx: &mut Context<Self>) -> Div {
        let mono = cx.theme().mono_font_family.clone();
        v_flex()
            .w_full()
            .gap_1()
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(palette.text)
                            .child("私密临时位置（0700）"),
                    )
                    .child(
                        Button::new("download-sheet-copy-path")
                            .ghost()
                            .small()
                            .icon(IconName::Copy)
                            .label(if self.path_copied {
                                "已复制路径"
                            } else {
                                "复制路径"
                            })
                            .accessibility_label(if self.path_copied {
                                "已复制路径"
                            } else {
                                "复制路径"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.copy_temp_path(cx);
                            })),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .p_2()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(palette.border)
                    .bg(palette.elevated_bg)
                    .font_family(mono)
                    .text_xs()
                    .text_color(palette.text)
                    .child(SharedString::from(
                        self.snapshot.path.to_string_lossy().into_owned(),
                    )),
            )
    }
}

impl Render for DownloadSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::current(cx);
        let snapshot = &self.snapshot;
        let mut body = v_flex()
            .w_full()
            .gap_3()
            .p_1()
            .child(
                div()
                    .text_sm()
                    .font_semibold()
                    .text_color(palette.text)
                    .child(SharedString::from(snapshot.name.clone())),
            )
            .child(div().text_xs().text_color(palette.text_muted).child(
                "下载只读取云端文件到本次运行的私密临时目录（0700）；不会修改云端，也不会镜像整个文件夹。",
            ));

        match snapshot.state {
            DownloadState::Copying => {
                let percent = snapshot.percent();
                body = body
                    .child(
                        Progress::new(SharedString::from(format!(
                            "download-sheet-progress-{}",
                            snapshot.id
                        )))
                        .w_full()
                        .loading(percent.is_none())
                        .value(percent.unwrap_or(0.))
                        .small(),
                    )
                    .child(
                        div()
                            .font_features(tabular_figures())
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child(SharedString::from(progress_status_label(snapshot))),
                    );
            }
            DownloadState::Finished { bytes } => {
                body = body
                    .child(
                        Alert::success(
                            "download-sheet-success",
                            "文件已下载到私密临时目录；点击“用默认应用打开”将在后台启动系统默认应用。",
                        )
                        .title("下载完成"),
                    )
                    .child(self.render_temp_path_card(&palette, cx))
                    .child(
                        div()
                            .font_features(tabular_figures())
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child(SharedString::from(local_size_label(bytes, snapshot.bytes))),
                    );
            }
            DownloadState::Failed(failure) => {
                body = body.child(
                    Alert::error("download-sheet-failure", failure.message())
                        .title(failure.title()),
                );
                if matches!(failure, DownloadFailure::OpenFailed) {
                    body = body.child(self.render_temp_path_card(&palette, cx));
                }
                body = body
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text)
                            .child(SharedString::from(failure.preserved())),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child(SharedString::from(failure.next_step())),
                    );
            }
            DownloadState::Cancelled => {
                body = body
                    .child(
                        Alert::warning(
                            "download-sheet-cancelled",
                            "已取消下载；复制进程已经停止并回收，未用默认应用打开。",
                        )
                        .title("下载已取消"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child(DownloadFailure::Cancelled.preserved()),
                    );
            }
        }

        body.child(
            div()
                .text_xs()
                .text_color(palette.text_subtle)
                .child(CLEANUP_NOTICE),
        )
    }
}

struct DownloadSheetFooter {
    state: Entity<DownloadSheet>,
    cancel: CancelHandler,
    _subscription: Subscription,
}

impl DownloadSheetFooter {
    fn new(state: Entity<DownloadSheet>, cancel: CancelHandler, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&state, |_, _, cx| cx.notify());
        Self {
            state,
            cancel,
            _subscription: subscription,
        }
    }
}

impl Render for DownloadSheetFooter {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (id, state, cancelling, opening) = {
            let sheet = self.state.read(cx);
            (
                sheet.snapshot.id,
                sheet.snapshot.state,
                sheet.snapshot.cancelling,
                sheet.opening,
            )
        };

        let mut row = h_flex().w_full().justify_end().gap_2();
        if state == DownloadState::Copying {
            row = row.child(
                Button::new(SharedString::from(format!("download-sheet-cancel-{id}")))
                    .small()
                    .danger()
                    .icon(IconName::X)
                    .label(if cancelling {
                        "正在取消…"
                    } else {
                        "取消下载"
                    })
                    .accessibility_label(if cancelling {
                        "正在取消下载…"
                    } else {
                        "取消下载"
                    })
                    .tooltip("确认前会等待复制进程被终止并回收")
                    .disabled(cancelling)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        (this.cancel)(id, cx);
                        cx.notify();
                    })),
            );
        }

        let is_ready = matches!(state, DownloadState::Finished { .. });
        row = row
            .child(
                Button::new(SharedString::from(format!("download-sheet-open-{id}")))
                    .primary()
                    .small()
                    .icon(IconName::ExternalLink)
                    .label(if opening {
                        "正在打开…"
                    } else {
                        "用默认应用打开"
                    })
                    .accessibility_label(if opening {
                        "正在用默认应用打开…"
                    } else {
                        "用默认应用打开"
                    })
                    .disabled(!is_ready || opening)
                    .tooltip(if is_ready {
                        "在后台线程调用 macOS 系统默认应用打开已下载的文件"
                    } else {
                        "下载完成后才能打开"
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.state
                            .update(cx, |sheet, cx| sheet.open_in_background(cx));
                    })),
            )
            .child(
                Button::new("download-sheet-close")
                    .small()
                    .label("关闭")
                    .on_click(|_, window, cx| window.close_dialog(cx)),
            );

        row
    }
}

pub(crate) fn build_download_result(snapshot: &DownloadSnapshot) -> DownloadResult {
    DownloadResult {
        name: snapshot.name.clone(),
        path: snapshot.path.clone(),
        bytes: snapshot.bytes,
    }
}

pub(crate) fn progress_status_label(snapshot: &DownloadSnapshot) -> String {
    match snapshot.percent() {
        Some(value) => format!("正在下载… {value:.0}% · 已用 {}s", snapshot.elapsed_secs),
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
    }
}

pub(crate) fn local_size_label(actual_bytes: Option<u64>, expected_bytes: Option<u64>) -> String {
    match (actual_bytes, expected_bytes) {
        (Some(actual), Some(expected)) if actual == expected => {
            format!("本地大小：{}（与 live 列表一致）", format_bytes(actual))
        }
        (Some(actual), _) => format!("本地大小：{}", format_bytes(actual)),
        (None, _) => "本地大小：无法读取".to_owned(),
    }
}

fn format_bytes(bytes: u64) -> SharedString {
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

/// Opens the download & open modal sheet.
pub(crate) fn open_download_sheet(
    snapshot: DownloadSnapshot,
    on_cancel: CancelHandler,
    window: &mut Window,
    cx: &mut App,
) -> DownloadSheetHandle {
    let sheet = cx.new(|_| DownloadSheet::new(snapshot));
    let handle = DownloadSheetHandle {
        entity: sheet.downgrade(),
    };
    let footer = cx.new(|cx| DownloadSheetFooter::new(sheet.clone(), on_cancel, cx));
    window.open_dialog(cx, move |dialog, _window, _cx| {
        dialog
            .title("下载文件")
            .w(px(620.))
            .child(sheet.clone())
            .footer(footer.clone())
    });
    handle
}

#[cfg(test)]
mod tests {
    // Explicit imports only: parent glob-imports `gpui_kit::*`.
    use super::{DownloadSheet, build_download_result, progress_status_label};
    use crate::models::download_model::DownloadFailure;
    use crate::services::download_service::{
        DownloadSnapshot, DownloadState, open_with_default_app,
    };
    use std::path::PathBuf;
    use std::time::Instant;

    fn sample_snapshot(
        id: u64,
        state: DownloadState,
        bytes: Option<u64>,
        copied_bytes: Option<u64>,
    ) -> DownloadSnapshot {
        DownloadSnapshot {
            id,
            name: "report.pdf".to_owned(),
            state,
            run_dir: PathBuf::from("/tmp/olyvo-download-test"),
            path: PathBuf::from("/tmp/olyvo-download-test/report.pdf"),
            bytes,
            copied_bytes,
            cancelling: false,
            elapsed_secs: 2,
            started: Instant::now(),
        }
    }

    #[test]
    fn download_progress_reports_determinate_and_honest_indeterminate_labels() {
        let determinate = sample_snapshot(1, DownloadState::Copying, Some(100), Some(42));
        assert_eq!(
            progress_status_label(&determinate),
            "正在下载… 42% · 已用 2s"
        );

        let known_total_no_bytes = sample_snapshot(2, DownloadState::Copying, Some(100), None);
        let label = progress_status_label(&known_total_no_bytes);
        assert!(label.contains("尚无本地字节反馈"), "{label}");
        assert!(!label.contains("100%"), "{label}");

        let unknown_total = sample_snapshot(3, DownloadState::Copying, None, Some(50));
        let label = progress_status_label(&unknown_total);
        assert!(label.contains("云端未提供大小"), "{label}");
        assert!(!label.contains("100%"), "{label}");
    }

    #[test]
    fn open_failure_is_preserved_over_stale_finished_snapshot() {
        let finished = sample_snapshot(
            7,
            DownloadState::Finished { bytes: Some(64) },
            Some(64),
            Some(64),
        );
        let mut sheet = DownloadSheet::new(finished.clone());
        sheet.open_failure = Some(DownloadFailure::OpenFailed);
        sheet.snapshot.state = DownloadState::Failed(DownloadFailure::OpenFailed);

        // Later poll arrives with Finished for the same task id: must stay Failed(OpenFailed).
        sheet.apply_snapshot(finished);
        assert_eq!(
            sheet.snapshot.state,
            DownloadState::Failed(DownloadFailure::OpenFailed)
        );

        // New download task id clears prior open failure cleanly.
        let next = sample_snapshot(8, DownloadState::Copying, Some(128), None);
        sheet.apply_snapshot(next);
        assert_eq!(sheet.snapshot.id, 8);
        assert_eq!(sheet.snapshot.state, DownloadState::Copying);
        assert!(sheet.open_failure.is_none());
    }

    #[test]
    fn missing_temp_file_open_returns_typed_open_failed() {
        let missing = sample_snapshot(
            9,
            DownloadState::Finished { bytes: Some(10) },
            Some(10),
            Some(10),
        );
        let result = build_download_result(&missing);
        assert_eq!(result.path, missing.path);
        assert_eq!(
            open_with_default_app(&result),
            Err(DownloadFailure::OpenFailed)
        );
    }
}
