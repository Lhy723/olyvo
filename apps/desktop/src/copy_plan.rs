//! Read-only copy plan preview. The dialog only lists what a future copy
//! would do: it never invokes a mutating rclone command.

use crate::ui::human_bytes;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _, WindowExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex,
    spinner::Spinner,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_domain::{CloudEntry, CloudPath, CopyPreview, CopyPreviewItem, DomainError};
use olyvo_rclone::{RcloneClient, RcloneError};

enum PlanState {
    Loading,
    Ready(CopyPreview),
    Failed {
        message: SharedString,
        retryable: bool,
    },
}

/// Builds the preview off the UI thread after listing the destination directory
/// to detect name conflicts. No transfer or write command is ever issued.
struct CopyPlanState {
    source: CloudPath,
    destination: CloudPath,
    items: Vec<CopyPreviewItem>,
    state: PlanState,
    generation: u64,
}

impl CopyPlanState {
    pub fn new(
        _window: &mut Window,
        cx: &mut Context<Self>,
        source: CloudPath,
        destination: CloudPath,
        items: Vec<CopyPreviewItem>,
    ) -> Self {
        let mut this = Self {
            source,
            destination,
            items,
            state: PlanState::Loading,
            generation: 0,
        };
        this.start_listing(cx);
        this
    }

    fn start_listing(&mut self, cx: &mut Context<Self>) {
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.state = PlanState::Loading;
        cx.notify();

        let destination = self.destination.clone();
        let work =
            cx.background_spawn(async move { RcloneClient::new().list_directory(&destination) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |state, cx| {
                if state.generation != generation {
                    return;
                }
                state.apply_listing(result, cx);
            });
        })
        .detach();
    }

    fn apply_listing(
        &mut self,
        result: Result<Vec<CloudEntry>, RcloneError>,
        cx: &mut Context<Self>,
    ) {
        let next = match result {
            Ok(entries) => {
                let existing_names: Vec<String> =
                    entries.into_iter().map(|entry| entry.name).collect();
                match CopyPreview::new(
                    self.source.clone(),
                    self.destination.clone(),
                    std::mem::take(&mut self.items),
                    &existing_names,
                ) {
                    Ok(preview) => PlanState::Ready(preview),
                    Err(error) => PlanState::Failed {
                        message: plan_error_message(&error),
                        retryable: false,
                    },
                }
            }
            Err(error) => PlanState::Failed {
                message: listing_error_message(&error),
                retryable: true,
            },
        };
        self.state = next;
        cx.notify();
    }
}

fn listing_error_message(error: &RcloneError) -> SharedString {
    match error {
        RcloneError::NotFound => "未检测到 rclone。请先安装 rclone，然后重试。".into(),
        RcloneError::CommandFailed(_) => {
            "无法读取目标文件夹。请检查网络连接与账号授权后重试。".into()
        }
        RcloneError::Io(_) => "无法启动 rclone。请确认 rclone 已正确安装后重试。".into(),
        RcloneError::InvalidResponse => "rclone 返回了无法识别的数据，请重试。".into(),
    }
}

fn plan_error_message(error: &DomainError) -> SharedString {
    match error {
        DomainError::SameSourceAndDestination => "无法生成复制计划：源与目标是同一个位置。".into(),
        DomainError::RecursiveCopy => {
            "无法生成复制计划：不能把文件夹复制到它自己的子文件夹。".into()
        }
        DomainError::InvalidRemote | DomainError::InvalidPath => {
            "无法生成复制计划：路径无效。".into()
        }
        DomainError::InvalidTransition => "无法生成复制计划：当前状态不允许复制。".into(),
    }
}

impl Render for CopyPlanState {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body =
            v_flex()
                .w_full()
                .gap_3()
                .p_1()
                .child(paths_row(&self.source, &self.destination, cx));

        match &self.state {
            PlanState::Loading => {
                body = body.child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(Spinner::new().small())
                        .child("正在读取目标文件夹…"),
                );
            }
            PlanState::Ready(preview) => {
                body = body
                    .child(plan_stats(preview, cx))
                    .child(items_section(preview, cx))
                    .when(preview.has_conflicts(), |this| {
                        this.child(
                            Alert::warning(
                                "copy-plan-conflicts",
                                format!(
                                    "目标位置已存在以下同名项：{}。默认跳过同名文件（不会覆盖）。",
                                    preview.conflicts.join("、")
                                ),
                            )
                            .title("发现同名项"),
                        )
                    })
                    .child(
                        Alert::info(
                            "copy-plan-readonly",
                            "仅预览：不会写入、覆盖或删除任何云端数据。",
                        )
                        .title("只读预览"),
                    );
            }
            PlanState::Failed { message, retryable } => {
                body = body.child(
                    Alert::error("copy-plan-error", message.clone()).title("无法生成复制计划"),
                );
                if *retryable {
                    body = body.child(
                        Button::new("copy-plan-retry")
                            .primary()
                            .icon(IconName::RefreshCw)
                            .label("重试")
                            .on_click(cx.listener(|this, _, _, cx| this.start_listing(cx))),
                    );
                }
            }
        }

        body
    }
}

fn paths_row(source: &CloudPath, destination: &CloudPath, cx: &App) -> Div {
    h_flex()
        .w_full()
        .min_w_0()
        .items_center()
        .gap_2()
        .child(path_chip("源", source, cx))
        .child(
            Icon::new(IconName::ArrowRight)
                .small()
                .text_color(cx.theme().muted_foreground),
        )
        .child(path_chip("目标", destination, cx))
}

fn path_chip(label: &'static str, path: &CloudPath, cx: &App) -> Div {
    v_flex()
        .flex_1()
        .min_w_0()
        .gap_1()
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(label),
        )
        .child(
            div()
                .w_full()
                .min_w_0()
                .truncate()
                .px_2()
                .py_1()
                .rounded(cx.theme().radius)
                .border_1()
                .border_color(cx.theme().border)
                .bg(cx.theme().muted)
                .font_family(cx.theme().mono_font_family.clone())
                .text_xs()
                .text_color(cx.theme().foreground)
                .child(SharedString::from(path.to_string())),
        )
}

fn plan_stats(preview: &CopyPreview, cx: &App) -> Div {
    h_flex()
        .w_full()
        .items_end()
        .gap_4()
        .child(stat(
            "文件",
            SharedString::from(preview.file_count().to_string()),
            cx,
        ))
        .child(stat(
            "文件夹",
            SharedString::from(preview.folder_count().to_string()),
            cx,
        ))
        .child(div().flex_1())
        .child(stat(
            "总大小",
            preview
                .total_bytes
                .map(human_bytes)
                .unwrap_or_else(|| SharedString::from("大小未知")),
            cx,
        ))
}

/// Lists every selected item with its exact source path.
fn items_section(preview: &CopyPreview, cx: &App) -> Div {
    let mut list = v_flex().w_full().gap_1();
    for item in &preview.items {
        let (icon, color) = if item.is_dir {
            (IconName::Folder, cx.theme().primary)
        } else {
            (IconName::File, cx.theme().muted_foreground)
        };
        let source_path = match preview.source.join(item.name.as_str()) {
            Ok(path) => SharedString::from(path.to_string()),
            Err(_) => SharedString::from(format!("{}/{}", preview.source, item.name)),
        };
        let mut row = h_flex()
            .w_full()
            .min_w_0()
            .items_center()
            .gap_2()
            .py_1()
            .child(Icon::new(icon).small().text_color(color))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_xs()
                    .text_color(cx.theme().foreground)
                    .child(source_path),
            );
        if !item.is_dir
            && let Some(bytes) = item.bytes
        {
            row = row.child(
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(human_bytes(bytes)),
            );
        }
        list = list.child(row);
    }

    v_flex()
        .w_full()
        .gap_1()
        .child(
            div()
                .text_sm()
                .font_semibold()
                .text_color(cx.theme().foreground)
                .child("复制项目"),
        )
        .child(list)
}

fn stat(label: &'static str, value: SharedString, cx: &App) -> Div {
    v_flex()
        .gap_1()
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(label),
        )
        .child(
            div()
                .text_sm()
                .font_semibold()
                .text_color(cx.theme().foreground)
                .child(value),
        )
}

/// Opens the read-only copy plan preview dialog.
pub fn open_copy_plan(
    window: &mut Window,
    cx: &mut App,
    source: CloudPath,
    destination: CloudPath,
    items: Vec<CopyPreviewItem>,
) {
    let state = cx.new(|cx| CopyPlanState::new(window, cx, source, destination, items));
    window.open_dialog(cx, move |dialog, _window, _cx| {
        dialog
            .title("复制计划（预览）")
            .w(px(560.))
            .child(state.clone())
            .footer(
                h_flex().justify_end().child(
                    Button::new("copy-plan-close")
                        .label("关闭")
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                ),
            )
    });
}
