//! Upload approval modal (`UploadSheet`, ADR-0018).
//!
//! Opened when Finder files/folders are dropped on a browse pane with a real
//! remote `CloudPath`, and reopened when a failed/cancelled upload is retried.
//! Planning runs on the background executor and only reads local metadata and
//! folder listings; nothing is written locally or remotely until the user
//! confirms, and the confirmed approval is handed to `UploadService`.
//!
//! Each dropped folder becomes one approval rooted at `destination/folder`;
//! each dropped regular file becomes one single-entry approval rooted at its
//! parent folder. Symlinks, special files, non-UTF-8 names and names that
//! cannot be mapped safely to a remote path are rejected with a visible reason.

use crate::models::upload_model::{
    UploadApproval, UploadDraft, UploadDraftTotals, UploadJobId, is_safe_upload_name,
    single_file_manifest,
};
use crate::services::upload_service::{UploadPlanError, UploadStartError, plan_local_upload};
use crate::theme::palette::{Palette, tabular_figures};
use crate::views::format::human_bytes as format_bytes;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, WindowExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex,
    spinner::Spinner,
    v_flex,
};
use gpui_kit::*;
use olyvo_domain::CloudPath;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// Exact non-destructive promise shown before any upload can start.
pub(crate) const UPLOAD_SAFETY_NOTICE: &str =
    "同名文件跳过，不覆盖、不删除；上传前写入本地上传记录";

/// Why a dropped local root was not added to the upload manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UploadRejectedRoot {
    pub display_name: String,
    pub reason: String,
}

/// Result of planning one Finder drop off the UI thread.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct UploadDropPlan {
    pub drafts: Vec<UploadDraft>,
    pub rejected: Vec<UploadRejectedRoot>,
}

fn display_name_for(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

/// Plans dropped local files and folders into approval drafts. Runs on the
/// background executor: it only reads local metadata and walks the selected
/// folders, and never writes anything.
pub(crate) fn plan_dropped_uploads(destination: &CloudPath, paths: &[PathBuf]) -> UploadDropPlan {
    let mut plan = UploadDropPlan::default();
    for path in paths {
        let display_name = display_name_for(path);
        match plan_dropped_root(destination, path, display_name.clone()) {
            Ok(draft) => plan.drafts.push(draft),
            Err(reason) => plan.rejected.push(UploadRejectedRoot {
                display_name,
                reason,
            }),
        }
    }
    plan
}

fn plan_dropped_root(
    destination: &CloudPath,
    path: &Path,
    display_name: String,
) -> Result<UploadDraft, String> {
    if !path.is_absolute() {
        return Err("不是绝对路径，未读取".to_owned());
    }
    let Some(raw_name) = path.file_name() else {
        return Err("没有可用的本地名称，未上传".to_owned());
    };
    let Some(name) = raw_name.to_str() else {
        return Err("名称不是有效的 UTF-8，未上传".to_owned());
    };
    let metadata = std::fs::symlink_metadata(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => "找不到这个本地项目（可能已被移动），未上传".to_owned(),
        _ => "无法读取本地项目（请检查磁盘权限），未上传".to_owned(),
    })?;
    let file_type = metadata.file_type();
    if file_type.is_symlink() {
        return Err("符号链接不会被跟随或上传".to_owned());
    }
    if !is_safe_upload_name(name) {
        return Err("名称包含无法安全映射到云端的字符，未上传".to_owned());
    }
    if file_type.is_dir() {
        let destination_root = destination
            .join(name)
            .map_err(|_| "文件夹名称无法映射到该云端目录，未上传".to_owned())?;
        let manifest = plan_local_upload(path).map_err(plan_error_message)?;
        Ok(UploadDraft {
            display_name,
            is_dir: true,
            approval: UploadApproval {
                job_id: 0,
                local_root: path.to_path_buf(),
                destination_root,
                manifest,
            },
        })
    } else if file_type.is_file() {
        if destination.join(name).is_err() {
            return Err("文件名称无法映射到该云端目录，未上传".to_owned());
        }
        let Some(parent) = path.parent() else {
            return Err("找不到文件所在的本地文件夹，未上传".to_owned());
        };
        let manifest = single_file_manifest(name, metadata.len())
            .ok_or_else(|| "文件名称无法安全映射到云端，未上传".to_owned())?;
        Ok(UploadDraft {
            display_name,
            is_dir: false,
            approval: UploadApproval {
                job_id: 0,
                local_root: parent.to_path_buf(),
                destination_root: destination.clone(),
                manifest,
            },
        })
    } else {
        Err("只支持普通文件和文件夹；符号链接与特殊文件未上传".to_owned())
    }
}

fn plan_error_message(error: UploadPlanError) -> String {
    error.message().to_owned()
}

/// What the sheet hands to the shell once the user confirms.
#[derive(Debug, Clone)]
pub(crate) enum UploadConfirmation {
    /// Newly planned approvals; a mixed drop produces one per dropped root.
    New(Vec<UploadApproval>),
    /// A narrowed re-approval of an earlier job, accepted only by
    /// `UploadService::retry`.
    Retry {
        job_id: UploadJobId,
        reapproved: UploadApproval,
    },
}

/// Hands a confirmed approval set to the shell; `Err` keeps the sheet open.
pub(crate) type ConfirmUploadHandler =
    Rc<dyn Fn(UploadConfirmation, &mut Window, &mut App) -> Result<(), SharedString>>;

#[derive(Debug, Clone)]
enum SheetMode {
    Drop {
        destination: CloudPath,
        paths: Vec<PathBuf>,
    },
    Retry {
        job_id: UploadJobId,
        reapproved: UploadApproval,
    },
}

#[derive(Debug, Clone)]
enum PlanState {
    Planning,
    Ready {
        drafts: Vec<UploadDraft>,
        rejected: Vec<UploadRejectedRoot>,
    },
}

pub(crate) struct UploadSheet {
    mode: SheetMode,
    state: PlanState,
    generation: u64,
    audit_available: bool,
    action_error: Option<SharedString>,
    on_confirm: ConfirmUploadHandler,
}

impl UploadSheet {
    fn new(
        mode: SheetMode,
        audit_available: bool,
        on_confirm: ConfirmUploadHandler,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = match &mode {
            SheetMode::Retry { reapproved, .. } => PlanState::Ready {
                drafts: vec![UploadDraft {
                    display_name: "未完成文件重试".to_owned(),
                    is_dir: true,
                    approval: reapproved.clone(),
                }],
                rejected: Vec::new(),
            },
            SheetMode::Drop { .. } => PlanState::Planning,
        };
        let mut sheet = Self {
            mode,
            state,
            generation: 0,
            audit_available,
            action_error: None,
            on_confirm,
        };
        if matches!(sheet.mode, SheetMode::Drop { .. }) {
            sheet.start_planning(cx);
        }
        sheet
    }

    fn start_planning(&mut self, cx: &mut Context<Self>) {
        let SheetMode::Drop { destination, paths } = &self.mode else {
            return;
        };
        let destination = destination.clone();
        let paths = paths.clone();
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.state = PlanState::Planning;
        self.action_error = None;
        cx.notify();

        let work = cx.background_spawn(async move { plan_dropped_uploads(&destination, &paths) });
        cx.spawn(async move |this, cx| {
            let plan = work.await;
            let _ = this.update(cx, |sheet, cx| {
                if sheet.generation != generation {
                    return;
                }
                sheet.state = PlanState::Ready {
                    drafts: plan.drafts,
                    rejected: plan.rejected,
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn has_ready_drafts(&self) -> bool {
        matches!(&self.state, PlanState::Ready { drafts, .. } if !drafts.is_empty())
    }

    fn approve(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.audit_available {
            self.action_error = Some(SharedString::from(UploadStartError::NoAudit.message()));
            cx.notify();
            return;
        }
        let PlanState::Ready { drafts, .. } = &self.state else {
            return;
        };
        let confirmation = match &self.mode {
            SheetMode::Drop { .. } => {
                UploadConfirmation::New(drafts.iter().map(|draft| draft.approval.clone()).collect())
            }
            SheetMode::Retry { job_id, reapproved } => UploadConfirmation::Retry {
                job_id: *job_id,
                reapproved: reapproved.clone(),
            },
        };
        if drafts.is_empty() && matches!(self.mode, SheetMode::Drop { .. }) {
            return;
        }
        match (self.on_confirm)(confirmation, window, cx) {
            Ok(()) => window.close_dialog(cx),
            Err(message) => {
                self.action_error = Some(message);
                cx.notify();
            }
        }
    }
}

struct UploadSheetFooter {
    state: Entity<UploadSheet>,
    _subscription: Subscription,
}

impl UploadSheetFooter {
    fn new(state: Entity<UploadSheet>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&state, |_, _, cx| cx.notify());
        Self {
            state,
            _subscription: subscription,
        }
    }
}

impl Render for UploadSheetFooter {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (can_confirm, audit_available, is_retry) = {
            let sheet = self.state.read(cx);
            (
                sheet.has_ready_drafts(),
                sheet.audit_available,
                matches!(sheet.mode, SheetMode::Retry { .. }),
            )
        };
        let disabled = !can_confirm || !audit_available;
        h_flex()
            .w_full()
            .justify_end()
            .gap_2()
            .child(
                Button::new("upload-sheet-confirm")
                    .primary()
                    .small()
                    .icon(IconName::ArrowUp)
                    .label(if is_retry {
                        "确认重试上传"
                    } else {
                        "确认上传"
                    })
                    .accessibility_label(if is_retry {
                        "确认重试上传"
                    } else {
                        "确认上传"
                    })
                    .disabled(disabled)
                    .tooltip(if !audit_available {
                        "无法写入本地上传记录，上传不可用"
                    } else if can_confirm {
                        "按确认后的清单逐个上传，同名文件跳过"
                    } else {
                        "没有可确认的上传项目"
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.state.update(cx, |sheet, cx| sheet.approve(window, cx));
                    })),
            )
            .child(
                Button::new("upload-sheet-cancel")
                    .small()
                    .label("取消")
                    .on_click(|_, window, cx| window.close_dialog(cx)),
            )
    }
}

impl Render for UploadSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::current(cx);
        let mut body = v_flex()
            .w_full()
            .gap_3()
            .p_1()
            .child(div().text_xs().text_color(palette.text_muted).child(
            if matches!(self.mode, SheetMode::Retry { .. }) {
                "重新确认上次未完成的上传项目；这一步只读取清单，确认前不会写入云端。"
            } else {
                "将本地文件或文件夹上传到当前云端目录；这一步只读取本地并生成清单，确认前不会上传。"
            },
        ));

        if !self.audit_available {
            body = body.child(
                Alert::error("upload-sheet-no-audit", UploadStartError::NoAudit.message())
                    .title("无法写入本地上传记录"),
            );
        }
        if let Some(message) = &self.action_error {
            body = body.child(
                Alert::error("upload-sheet-action-error", message.clone()).title("无法开始上传"),
            );
        }

        let safety_banner = h_flex()
            .w_full()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .rounded(px(8.))
            .border_1()
            .border_color(palette.success.opacity(0.35))
            .bg(palette.success_soft)
            .text_xs()
            .text_color(palette.success)
            .child(
                Icon::new(IconName::CircleCheck)
                    .small()
                    .text_color(palette.success),
            )
            .child(UPLOAD_SAFETY_NOTICE);

        match &self.mode {
            SheetMode::Retry { reapproved, .. } => {
                body = body
                    .child(safety_banner)
                    .child(render_retry_plan(reapproved, &palette, cx));
            }
            SheetMode::Drop { .. } => match &self.state {
                PlanState::Planning => {
                    body = body
                        .child(safety_banner)
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .gap_2()
                                .py_3()
                                .child(Spinner::new().small())
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(palette.text_muted)
                                        .child("正在读取本地文件并生成上传清单…"),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.text_subtle)
                                .child("这一步只读取，不会上传、覆盖或删除任何内容。"),
                        );
                }
                PlanState::Ready { drafts, rejected } => {
                    body = body.child(safety_banner);
                    if drafts.is_empty() {
                        body = body.child(
                            Alert::warning(
                                "upload-sheet-nothing",
                                "没有可以上传的本地项目；未写入任何文件。",
                            )
                            .title("没有可上传的项目"),
                        );
                    } else {
                        let totals = UploadDraftTotals::from_drafts(drafts);
                        body = body
                            .child(render_totals(&totals, &palette))
                            .child(render_drafts(drafts, &palette, cx));
                        if totals.skipped_entries > 0 {
                            body = body.child(
                                Alert::warning(
                                    "upload-sheet-skipped",
                                    format!(
                                        "已跳过 {} 项无法安全映射的本地条目（符号链接、特殊文件、非 UTF-8 或不安全名称）；它们不会上传。",
                                        totals.skipped_entries
                                    ),
                                )
                                .title("部分本地条目已跳过"),
                            );
                        }
                    }
                    if !rejected.is_empty() {
                        body = body.child(render_rejected(rejected, &palette));
                    }
                }
            },
        }

        body
    }
}

fn render_totals(totals: &UploadDraftTotals, palette: &Palette) -> Div {
    let label = format!(
        "共 {} 项 · {} 个文件 · {} 个空文件夹 · 合计 {} · 跳过 {} 项",
        totals.items,
        totals.files,
        totals.directories,
        format_bytes(totals.total_bytes),
        totals.skipped_entries,
    );
    v_flex()
        .w_full()
        .gap_1()
        .px_3()
        .py_2()
        .rounded(px(8.))
        .border_1()
        .border_color(palette.border)
        .bg(palette.elevated_bg)
        .child(
            div()
                .text_xs()
                .font_semibold()
                .text_color(palette.text_muted)
                .child("上传清单总计"),
        )
        .child(
            div()
                .font_features(tabular_figures())
                .text_sm()
                .font_semibold()
                .text_color(palette.text)
                .child(SharedString::from(label)),
        )
}

fn render_drafts(drafts: &[UploadDraft], palette: &Palette, cx: &App) -> AnyElement {
    v_flex()
        .id("upload-sheet-drafts")
        .w_full()
        .max_h(px(260.))
        .overflow_y_scroll()
        .gap_1()
        .p_1()
        .rounded(px(8.))
        .border_1()
        .border_color(palette.border)
        .bg(palette.card_bg)
        .children(
            drafts
                .iter()
                .map(|draft| render_draft_row(draft, palette, cx)),
        )
        .into_any_element()
}

fn render_draft_row(draft: &UploadDraft, palette: &Palette, cx: &App) -> AnyElement {
    let mono = cx.theme().mono_font_family.clone();
    let summary = draft.summary();
    let destination = upload_display_destination(draft);
    let detail = format!(
        "{} 个文件 · {} 个空文件夹 · {} · 跳过 {} 项",
        summary.files,
        summary.directories,
        format_bytes(summary.total_bytes),
        summary.skipped_entries,
    );
    let row_id = SharedString::from(format!(
        "upload-sheet-draft-{}-{}-{}",
        draft.approval.local_root.to_string_lossy(),
        draft.display_name,
        draft.approval.destination_root
    ));
    h_flex()
        .id(row_id)
        .w_full()
        .min_w_0()
        .items_center()
        .gap_2()
        .py_1()
        .child(
            Icon::new(if draft.is_dir {
                IconName::Folder
            } else {
                IconName::File
            })
            .small()
            .text_color(if draft.is_dir {
                palette.accent_text
            } else {
                palette.text_muted
            }),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(
                    div()
                        .w_full()
                        .truncate()
                        .text_xs()
                        .text_color(palette.text)
                        .child(SharedString::from(draft.display_name.clone())),
                )
                .child(
                    div()
                        .w_full()
                        .truncate()
                        .font_family(mono)
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child(SharedString::from(format!("目标：{destination}"))),
                ),
        )
        .child(
            div()
                .flex_shrink_0()
                .font_features(tabular_figures())
                .text_xs()
                .text_color(palette.text_muted)
                .child(SharedString::from(detail)),
        )
        .into_any_element()
}

fn upload_display_destination(draft: &UploadDraft) -> String {
    if draft.is_dir {
        return draft.approval.destination_root.to_string();
    }
    draft
        .approval
        .manifest
        .files
        .first()
        .and_then(|file| draft.approval.destination_for(&file.relative_path).ok())
        .map_or_else(
            || draft.approval.destination_root.to_string(),
            |path| path.to_string(),
        )
}

fn render_retry_plan(reapproved: &UploadApproval, palette: &Palette, cx: &App) -> Div {
    let mono = cx.theme().mono_font_family.clone();
    let summary = reapproved.summary();
    let totals_label = format!(
        "{} 个未完成文件 · {} 个空文件夹 · 合计 {}",
        summary.files,
        summary.directories,
        format_bytes(summary.total_bytes)
    );
    let files = v_flex()
        .id("upload-sheet-retry-files")
        .w_full()
        .max_h(px(220.))
        .overflow_y_scroll()
        .gap_1()
        .p_1()
        .rounded(px(8.))
        .border_1()
        .border_color(palette.border)
        .bg(palette.card_bg)
        .children(reapproved.manifest.files.iter().map(|file| {
            h_flex()
                .w_full()
                .min_w_0()
                .items_center()
                .gap_2()
                .py_0p5()
                .child(
                    Icon::new(IconName::File)
                        .xsmall()
                        .text_color(palette.text_muted),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(mono.clone())
                        .text_xs()
                        .text_color(palette.text)
                        .child(SharedString::from(file.relative_path.clone())),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .font_features(tabular_figures())
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child(format_bytes(file.bytes)),
                )
        }));
    v_flex()
        .w_full()
        .gap_2()
        .child(
            div()
                .text_xs()
                .font_semibold()
                .text_color(palette.text_muted)
                .child("重试目标"),
        )
        .child(
            div()
                .w_full()
                .min_w_0()
                .truncate()
                .font_family(mono)
                .text_xs()
                .text_color(palette.text)
                .child(SharedString::from(reapproved.destination_root.to_string())),
        )
        .child(
            div()
                .text_xs()
                .text_color(palette.text_muted)
                .child("仅重试上次失败或取消的文件；已成功或已跳过的文件不会重复处理。"),
        )
        .child(
            div()
                .font_features(tabular_figures())
                .text_sm()
                .font_semibold()
                .text_color(palette.text)
                .child(SharedString::from(totals_label)),
        )
        .child(files)
}

fn render_rejected(rejected: &[UploadRejectedRoot], palette: &Palette) -> Div {
    v_flex()
        .w_full()
        .gap_1()
        .px_3()
        .py_2()
        .rounded(px(8.))
        .border_1()
        .border_color(palette.amber.opacity(0.35))
        .bg(palette.amber_soft)
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .child(
                    Icon::new(IconName::TriangleAlert)
                        .xsmall()
                        .text_color(palette.amber),
                )
                .child(
                    div()
                        .text_xs()
                        .font_semibold()
                        .text_color(palette.amber)
                        .child(SharedString::from(format!(
                            "{} 个拖入项目未加入上传清单",
                            rejected.len()
                        ))),
                ),
        )
        .child(
            v_flex()
                .id("upload-sheet-rejected")
                .w_full()
                .max_h(px(140.))
                .overflow_y_scroll()
                .gap_0p5()
                .children(rejected.iter().map(|root| {
                    div()
                        .w_full()
                        .truncate()
                        .text_xs()
                        .text_color(palette.text)
                        .child(SharedString::from(format!(
                            "{}：{}",
                            root.display_name, root.reason
                        )))
                })),
        )
}

/// Opens the approval sheet for a Finder drop on a remote pane. Planning
/// starts immediately on the background executor; nothing uploads until the
/// user presses 确认上传.
pub(crate) fn open_upload_sheet_for_drop(
    destination: CloudPath,
    paths: Vec<PathBuf>,
    audit_available: bool,
    on_confirm: ConfirmUploadHandler,
    window: &mut Window,
    cx: &mut App,
) {
    open_upload_sheet(
        SheetMode::Drop { destination, paths },
        audit_available,
        on_confirm,
        window,
        cx,
    );
}

/// Reopens the approval sheet with a fresh approval restricted to the
/// retryable files of an earlier job. The narrowed approval is only handed to
/// `UploadService::retry` after the user confirms it again.
pub(crate) fn open_upload_retry_sheet(
    job_id: UploadJobId,
    reapproved: UploadApproval,
    audit_available: bool,
    on_confirm: ConfirmUploadHandler,
    window: &mut Window,
    cx: &mut App,
) {
    open_upload_sheet(
        SheetMode::Retry { job_id, reapproved },
        audit_available,
        on_confirm,
        window,
        cx,
    );
}

fn open_upload_sheet(
    mode: SheetMode,
    audit_available: bool,
    on_confirm: ConfirmUploadHandler,
    window: &mut Window,
    cx: &mut App,
) {
    let title = if matches!(&mode, SheetMode::Retry { .. }) {
        "确认重试上传"
    } else {
        "确认上传"
    };
    let sheet = cx.new(|cx| UploadSheet::new(mode, audit_available, on_confirm, cx));
    let footer = cx.new(|cx| UploadSheetFooter::new(sheet.clone(), cx));
    window.open_dialog(cx, move |dialog, _window, _cx| {
        dialog
            .title(title)
            .w(px(680.))
            .child(sheet.clone())
            .footer(footer.clone())
    });
}

#[cfg(test)]
mod tests {
    // Explicit imports only: the parent module glob-imports `gpui_kit::*`.
    use super::plan_dropped_uploads;
    use crate::models::upload_model::UploadDraftTotals;
    use olyvo_domain::CloudPath;
    use std::{
        fs,
        path::PathBuf,
        sync::atomic::{AtomicU32, Ordering},
    };

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    fn temp_dir(tag: &str) -> PathBuf {
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "olyvo-upload-sheet-{}-{tag}-{unique}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn cloud(input: &str) -> CloudPath {
        CloudPath::parse(input).unwrap()
    }

    #[test]
    fn plans_folders_and_single_files_into_separate_approvals() {
        let root = temp_dir("plan-mixed");
        let folder = root.join("photos");
        fs::create_dir_all(folder.join("sub")).unwrap();
        fs::create_dir_all(folder.join("empty")).unwrap();
        fs::write(folder.join("a.jpg"), b"abc").unwrap();
        fs::write(folder.join("sub/b.jpg"), b"de").unwrap();
        let note = root.join("note.txt");
        fs::write(&note, b"word").unwrap();

        let destination = cloud("drive:backup");
        let plan = plan_dropped_uploads(&destination, &[folder.clone(), note.clone()]);
        assert!(plan.rejected.is_empty(), "{:?}", plan.rejected);
        assert_eq!(plan.drafts.len(), 2);

        let folder_draft = &plan.drafts[0];
        assert_eq!(folder_draft.display_name, "photos");
        assert!(folder_draft.is_dir);
        assert_eq!(folder_draft.approval.local_root, folder);
        assert_eq!(
            folder_draft.approval.destination_root,
            cloud("drive:backup/photos")
        );
        let files: Vec<(&str, u64)> = folder_draft
            .approval
            .manifest
            .files
            .iter()
            .map(|file| (file.relative_path.as_str(), file.bytes))
            .collect();
        assert_eq!(files, vec![("a.jpg", 3), ("sub/b.jpg", 2)]);
        let dirs: Vec<&str> = folder_draft
            .approval
            .manifest
            .directories
            .iter()
            .map(|dir| dir.relative_path.as_str())
            .collect();
        assert_eq!(dirs, vec!["empty"]);
        assert_eq!(folder_draft.approval.manifest.total_bytes, 5);
        assert_eq!(
            folder_draft
                .approval
                .destination_for("a.jpg")
                .unwrap()
                .as_rclone_arg(),
            "drive:backup/photos/a.jpg"
        );

        let file_draft = &plan.drafts[1];
        assert_eq!(file_draft.display_name, "note.txt");
        assert!(!file_draft.is_dir);
        assert_eq!(file_draft.approval.local_root, root);
        assert_eq!(file_draft.approval.destination_root, destination);
        assert_eq!(file_draft.approval.manifest.files.len(), 1);
        assert_eq!(
            file_draft.approval.manifest.files[0].relative_path,
            "note.txt"
        );
        assert_eq!(file_draft.approval.manifest.files[0].bytes, 4);
        assert_eq!(file_draft.approval.manifest.total_bytes, 4);
        assert_eq!(
            file_draft
                .approval
                .destination_for("note.txt")
                .unwrap()
                .as_rclone_arg(),
            "drive:backup/note.txt"
        );

        let totals = UploadDraftTotals::from_drafts(&plan.drafts);
        assert_eq!(totals.items, 2);
        assert_eq!(totals.files, 3);
        assert_eq!(totals.directories, 1);
        assert_eq!(totals.total_bytes, 9);
        assert_eq!(totals.skipped_entries, 0);
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn plans_skip_symlinks_inside_folders_and_report_the_count() {
        let root = temp_dir("plan-inner-symlink");
        let folder = root.join("docs");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("real.txt"), b"abc").unwrap();
        std::os::unix::fs::symlink(folder.join("real.txt"), folder.join("link.txt")).unwrap();

        let plan = plan_dropped_uploads(&cloud("drive:backup"), &[folder]);
        assert_eq!(plan.drafts.len(), 1);
        assert!(plan.rejected.is_empty());
        let draft = &plan.drafts[0];
        assert_eq!(draft.approval.manifest.files.len(), 1);
        assert_eq!(draft.approval.manifest.skipped_entries, 1);
        assert_eq!(
            UploadDraftTotals::from_drafts(&plan.drafts).skipped_entries,
            1
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinks_non_utf8_unsafe_names_missing_and_empty_folders() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt as _;

        let root = temp_dir("plan-rejects");
        fs::write(root.join("target.txt"), b"abc").unwrap();
        let link = root.join("link.txt");
        std::os::unix::fs::symlink(root.join("target.txt"), &link).unwrap();

        // APFS rejects creating invalid-UTF-8 names, so this path is passed
        // without touching disk: the planner must refuse it by name before
        // any metadata read.
        let non_utf8 = root.join(OsString::from_vec(vec![b'b', 0xff, b'.', b't', b'x', b't']));

        let unsafe_name = root.join("bad\\name.txt");
        fs::write(&unsafe_name, b"x").unwrap();

        let empty = root.join("empty");
        fs::create_dir_all(&empty).unwrap();

        let missing = root.join("missing.txt");

        let destination = cloud("drive:backup");
        let plan = plan_dropped_uploads(
            &destination,
            &[
                link,
                non_utf8,
                unsafe_name,
                empty,
                missing,
                PathBuf::from("relative.txt"),
            ],
        );
        assert!(plan.drafts.is_empty());
        assert_eq!(plan.rejected.len(), 6);
        assert!(
            plan.rejected[0].reason.contains("符号链接"),
            "{:?}",
            plan.rejected[0]
        );
        assert!(
            plan.rejected[1].reason.contains("UTF-8"),
            "{:?}",
            plan.rejected[1]
        );
        assert!(
            plan.rejected[2].reason.contains("安全"),
            "{:?}",
            plan.rejected[2]
        );
        assert!(
            plan.rejected[3].reason.contains("没有任何可上传"),
            "{:?}",
            plan.rejected[3]
        );
        assert!(
            plan.rejected[4].reason.contains("找不到"),
            "{:?}",
            plan.rejected[4]
        );
        assert!(
            plan.rejected[5].reason.contains("绝对路径"),
            "{:?}",
            plan.rejected[5]
        );
        assert_eq!(
            UploadDraftTotals::from_drafts(&plan.drafts),
            UploadDraftTotals::default()
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn partial_drops_keep_valid_drafts_and_report_rejections() {
        let root = temp_dir("plan-partial");
        let good = root.join("good.txt");
        fs::write(&good, b"ok").unwrap();
        let missing = root.join("gone.txt");

        let plan = plan_dropped_uploads(&cloud("drive:backup"), &[good, missing]);
        assert_eq!(plan.drafts.len(), 1);
        assert_eq!(plan.rejected.len(), 1);
        assert_eq!(plan.rejected[0].display_name, "gone.txt");
        assert_eq!(
            UploadDraftTotals::from_drafts(&plan.drafts),
            UploadDraftTotals {
                items: 1,
                files: 1,
                directories: 0,
                total_bytes: 2,
                skipped_entries: 0,
            }
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn plan_reads_only_the_dropped_roots() {
        let root = temp_dir("plan-read-only");
        let file = root.join("note.txt");
        fs::write(&file, b"word").unwrap();
        let before = fs::read_dir(&root).unwrap().count();
        let plan = plan_dropped_uploads(&cloud("drive:backup"), &[file]);
        assert_eq!(plan.drafts.len(), 1);
        assert!(plan.rejected.is_empty());
        assert_eq!(fs::read_dir(&root).unwrap().count(), before);
        let _ = fs::remove_dir_all(&root);
    }
}
