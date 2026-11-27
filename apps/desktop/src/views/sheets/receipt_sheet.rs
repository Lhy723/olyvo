//! Capability-aware per-file transfer receipt sheet (`ReceiptSheet`).
//!
//! Styled with [`Palette::current`] over [`TaskSnapshot`] and
//! [`olyvo_domain::TransferReceipt`]. Every row uses the fixed verification
//! vocabulary (`copied — unverified`, `verified — size`, `verified — SHA-256`,
//! `skipped — same name`, `failed — reason`), separates partial artifacts from
//! unstarted items, never claims 100% for incomplete runs, and renders the
//! 4-part failure panel (`what happened / preserved state / primary next step /
//! copy diagnostics`) with an optional `"重新确认并重试"` action when the run
//! is safely retryable.

#![allow(dead_code)]

use crate::models::feedback::{FailurePanel, cause_explanation, receipt_failure};
use crate::services::transfer_service::{TaskSnapshot, TaskState};
use crate::theme::palette::{Palette, tabular_figures};
use crate::views::export::receipt_rows;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _, WindowExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex,
    menu::{DropdownMenu as _, PopupMenuItem},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_domain::{
    ExportFormat, FailureCause, HashCapability, ReceiptExportRow, ReceiptItem, ReceiptStatus,
    TransferReceipt,
};
use std::rc::Rc;

const MAX_ITEM_ROWS: usize = 400;
const MAX_NOT_STARTED_ROWS: usize = 20;

pub(crate) type RetryHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// Saves one redacted receipt export. The handler owns the native save panel,
/// the private write and the confirmation toast; the sheet only passes the
/// already-redacted rows and the chosen format.
pub(crate) type ReceiptExportHandler = Rc<dyn Fn(Vec<ReceiptExportRow>, ExportFormat, &mut App)>;

/// True when the snapshot represents a terminal, incomplete run whose error
/// template recommends retrying unfinished items (always via re-confirmation
/// in `CopySheet`).
pub(crate) fn can_retry(snapshot: &TaskSnapshot) -> bool {
    snapshot.retry_affordance()
}

/// Fixed verification vocabulary from `docs/DESIGN.md`.
pub(crate) fn status_label(status: ReceiptStatus) -> &'static str {
    status.label()
}

/// Formats a per-item receipt status token, appending the stable cause token
/// (`failed — <reason>`) for failed items.
pub(crate) fn item_label(item: &ReceiptItem) -> String {
    match item.status() {
        ReceiptStatus::Failed => format!(
            "failed — {}",
            item.cause().unwrap_or(FailureCause::Unknown).token()
        ),
        status => status_label(status).to_owned(),
    }
}

/// Orders failure rows first, then confirmed writes, then skips (preserving
/// manifest order within each bucket).
pub(crate) fn ordered_items(receipt: &TransferReceipt, limit: usize) -> (Vec<&ReceiptItem>, usize) {
    let mut items: Vec<&ReceiptItem> = receipt.items().iter().collect();
    items.sort_by_key(|item| match item.status() {
        ReceiptStatus::Failed => 0,
        ReceiptStatus::CopiedUnverified
        | ReceiptStatus::VerifiedSize
        | ReceiptStatus::VerifiedSha256 => 1,
        ReceiptStatus::SkippedSameName => 2,
    });
    let total = items.len();
    items.truncate(limit);
    (items, total.saturating_sub(limit))
}

/// Honest run summary label. Never shows a completion percentage or claims
/// verification when items are unverified.
pub(crate) fn completion_label(receipt: &TransferReceipt) -> String {
    let summary = receipt.summary();
    if receipt.is_complete() {
        format!(
            "全部 {} 项都有结果；其中 {} 项通过大小或 SHA-256 校验，{} 项未验证。完成不等于全部校验。",
            summary.total(),
            summary.verified(),
            summary.copied_unverified
        )
    } else {
        format!(
            "未完成：{} 项失败、{} 项未开始；已写入 {} 项（其中 {} 项未验证）仍然保留在目标位置。",
            summary.failed,
            summary.not_started,
            summary.written(),
            summary.copied_unverified
        )
    }
}

/// Explains what the destination's hash capability means for verification.
pub(crate) fn capability_note(capability: HashCapability) -> &'static str {
    match capability {
        HashCapability::Unavailable => {
            "该存储位置不提供 SHA-256；复制只能按大小或存在性校验，回执不会声称哈希校验。"
        }
        HashCapability::Md5Only => {
            "该存储位置只提供 MD5；Olyvo 不把 MD5 当作回执校验级别，复制按大小校验。"
        }
        HashCapability::Sha256 => {
            "该存储位置提供 SHA-256；只有实际哈希校验成功的项目才显示内容哈希。"
        }
    }
}

/// Builds a strictly redacted, secret-free, path-free diagnostic summary for
/// clipboard copy inside the 4-part failure panel. Contains only stable state
/// tokens, capability tokens, and aggregate counts — never remote names, file
/// paths, filenames, or credentials.
pub(crate) fn redacted_diagnostics_summary(receipt: &TransferReceipt) -> String {
    let summary = receipt.summary();
    let hash_token = match receipt.hash_capability() {
        HashCapability::Unavailable => "unavailable",
        HashCapability::Md5Only => "md5_only",
        HashCapability::Sha256 => "sha256",
    };
    let cause_token = receipt
        .error_template()
        .map(|template| template.cause.token())
        .unwrap_or("none");
    format!(
        "olyvo-receipt state={} cause={} hash_capability={} verified_sha256={} verified_size={} copied_unverified={} skipped={} failed={} not_started={}",
        receipt.state().token(),
        cause_token,
        hash_token,
        summary.verified_sha256,
        summary.verified_size,
        summary.copied_unverified,
        summary.skipped,
        summary.failed,
        summary.not_started,
    )
}

pub(crate) struct ReceiptSheet {
    snapshot: TaskSnapshot,
    diagnostics_copied: bool,
}

impl ReceiptSheet {
    fn new(snapshot: TaskSnapshot) -> Self {
        Self {
            snapshot,
            diagnostics_copied: false,
        }
    }

    fn copy_diagnostics(&mut self, summary: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(summary));
        self.diagnostics_copied = true;
        cx.notify();
    }

    fn render_header(&self, palette: &Palette, cx: &App) -> Div {
        let mono = cx.theme().mono_font_family.clone();
        let (icon, color) = task_state_style(self.snapshot.state, palette);
        h_flex()
            .w_full()
            .min_w_0()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .rounded(px(8.))
            .border_1()
            .border_color(palette.border)
            .bg(palette.elevated_bg)
            .child(Icon::new(icon).small().text_color(color))
            .child(
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .font_semibold()
                    .text_color(color)
                    .child(self.snapshot.state.label()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(mono)
                    .text_xs()
                    .text_color(palette.text)
                    .child(SharedString::from(format!(
                        "{} → {}",
                        self.snapshot.source, self.snapshot.destination
                    ))),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .font_features(tabular_figures())
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child(SharedString::from(format!(
                        "{} · 已用 {}s · {}",
                        self.snapshot.progress_label(),
                        self.snapshot.elapsed_secs,
                        self.snapshot.verification_label()
                    ))),
            )
    }

    fn render_four_part_failure_panel(
        &self,
        panel: &FailurePanel,
        receipt: &TransferReceipt,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let diag_text = redacted_diagnostics_summary(receipt);
        v_flex()
            .w_full()
            .gap_2()
            .p_3()
            .rounded(px(8.))
            .border_1()
            .border_color(palette.danger.opacity(0.35))
            .bg(palette.danger_soft)
            .child(
                Alert::error("receipt-sheet-error-template", panel.happened.clone())
                    .title(panel.title.clone()),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(palette.text)
                    .child(panel.preserved.clone()),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child(panel.next_step.clone()),
            )
            .child(
                h_flex().w_full().justify_end().pt_1().child(
                    Button::new("receipt-sheet-copy-diagnostics")
                        .ghost()
                        .small()
                        .icon(IconName::Copy)
                        .label(if self.diagnostics_copied {
                            "已复制脱敏诊断摘要"
                        } else {
                            "复制诊断信息"
                        })
                        .accessibility_label(if self.diagnostics_copied {
                            "已复制脱敏诊断摘要"
                        } else {
                            "复制诊断信息"
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.copy_diagnostics(diag_text.clone(), cx);
                        })),
                ),
            )
    }
}

impl Render for ReceiptSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::current(cx);
        let mono = cx.theme().mono_font_family.clone();
        let mut body = v_flex()
            .w_full()
            .gap_3()
            .p_1()
            .child(self.render_header(&palette, cx));

        if let Some(error) = &self.snapshot.journal_error {
            body = body
                .child(
                    Alert::error(
                        "receipt-sheet-journal-error",
                        SharedString::from(error.clone()),
                    )
                    .title("本地记录失败"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child("这是本地记录写入失败，不是云端复制失败；已写入的文件不会被删除，也不会因重试而自动覆盖。"),
                );
        }

        if self.snapshot.checkpoint_failures > 0 {
            body = body.child(
                Alert::warning(
                    "receipt-sheet-checkpoint-failures",
                    format!(
                        "{} 条逐项记录未能写入本地日志；最终状态仍由逐项校验决定，未记录的项不会被当作已完成。",
                        self.snapshot.checkpoint_failures
                    ),
                )
                .title("逐项记录不完整"),
            );
        }

        let Some(receipt) = self.snapshot.receipt().cloned() else {
            return body.child(
                Alert::warning(
                    "receipt-sheet-missing",
                    "这次运行没有生成逐项回执（清单状态不一致）。上面的计数来自本地记录，不会被当作完成，也不会显示 100%。",
                )
                .title("逐项回执不可用"),
            );
        };

        body =
            body.child(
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
                            .font_features(tabular_figures())
                            .text_xs()
                            .text_color(palette.text)
                            .child(SharedString::from(completion_label(&receipt))),
                    )
                    .child(div().text_xs().text_color(palette.text_muted).child(
                        SharedString::from(capability_note(receipt.hash_capability())),
                    ))
                    .child(div().text_xs().text_color(palette.text_muted).child(
                        SharedString::from(crate::services::transfer_service::capability_note(
                            &self.snapshot.capabilities,
                        )),
                    )),
            );

        if !receipt.is_complete() {
            let summary = receipt.summary();
            let artifacts = receipt.partial_artifacts();
            let mut line = format!(
                "{} 项失败、{} 项未开始；本次已确认写入 {} 个文件、{} 个文件夹。已写入不等于已完成。",
                summary.failed,
                summary.not_started,
                artifacts.file_count(),
                artifacts.directory_count(),
            );
            if !artifacts.is_empty() {
                let names: Vec<&str> = artifacts
                    .items()
                    .take(3)
                    .map(|item| item.relative_path())
                    .collect();
                line.push_str(&format!("例如：{}。", names.join("、")));
            }
            body = body.child(
                Alert::warning("receipt-sheet-incomplete", SharedString::from(line))
                    .title("这次复制未完成"),
            );
        }

        if !self.snapshot.journal_failure_is_primary()
            && let Some(panel) = receipt_failure(&receipt)
        {
            body = body.child(self.render_four_part_failure_panel(&panel, &receipt, &palette, cx));
        }

        let (rows, omitted) = ordered_items(&receipt, MAX_ITEM_ROWS);
        let mut list: Stateful<Div> = v_flex()
            .id("receipt-sheet-items")
            .w_full()
            .gap_1()
            .max_h(px(340.))
            .overflow_y_scroll()
            .p_2()
            .rounded(px(8.))
            .border_1()
            .border_color(palette.border)
            .bg(palette.card_bg);

        for item in rows {
            list = list.child(render_item(
                item,
                receipt.hash_capability(),
                &palette,
                &mono,
            ));
        }

        body = body
            .child(
                v_flex()
                    .w_full()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(palette.text)
                            .child("逐项回执"),
                    )
                    .child(list),
            )
            .when(omitted > 0, |this| {
                this.child(
                    div()
                        .font_features(tabular_figures())
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child(SharedString::from(format!(
                            "仅显示前 {} 项（失败项优先），其余 {} 项按相同规则处理；顶部计数包含全部项目。",
                            MAX_ITEM_ROWS, omitted
                        ))),
                )
            });

        let not_started = receipt.not_started();
        if !not_started.is_empty() {
            let shown: Vec<SharedString> = not_started
                .iter()
                .take(MAX_NOT_STARTED_ROWS)
                .map(|path| SharedString::from(path.clone()))
                .collect();
            let mut section = v_flex().w_full().gap_1().child(
                div()
                    .font_features(tabular_figures())
                    .text_xs()
                    .font_semibold()
                    .text_color(palette.text)
                    .child(SharedString::from(format!(
                        "未开始（{} 项）",
                        not_started.len()
                    ))),
            );
            for path in shown {
                section = section.child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .items_center()
                        .gap_2()
                        .child(
                            Icon::new(IconName::CircleDashed)
                                .small()
                                .text_color(palette.text_muted),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_family(mono.clone())
                                .text_xs()
                                .text_color(palette.text_muted)
                                .child(path),
                        ),
                );
            }
            if not_started.len() > MAX_NOT_STARTED_ROWS {
                section = section.child(
                    div()
                        .font_features(tabular_figures())
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child(format!(
                            "另有 {} 项未开始，未显示的项不会被当作已复制。",
                            not_started.len() - MAX_NOT_STARTED_ROWS
                        )),
                );
            }
            body = body.child(section);
        }

        body.child(
            div()
                .text_xs()
                .text_color(palette.text_subtle)
                .child("回执只描述这一次运行：跳过项在本次之前就存在，失败项的目标状态未知；不会覆盖、删除或移动任何文件。"),
        )
    }
}

fn task_state_style(state: TaskState, palette: &Palette) -> (IconName, Hsla) {
    match state {
        TaskState::Queued => (IconName::Clock, palette.amber),
        TaskState::Running => (IconName::CircleDashed, palette.accent_text),
        TaskState::Completed => (IconName::CircleCheck, palette.success),
        TaskState::Failed => (IconName::CircleX, palette.danger),
        TaskState::Cancelled => (IconName::CircleMinus, palette.amber),
    }
}

pub(crate) fn status_style(status: ReceiptStatus, palette: &Palette) -> (IconName, Hsla) {
    match status {
        ReceiptStatus::CopiedUnverified => (IconName::CircleDashed, palette.amber),
        ReceiptStatus::VerifiedSize | ReceiptStatus::VerifiedSha256 => {
            (IconName::CircleCheck, palette.success)
        }
        ReceiptStatus::SkippedSameName => (IconName::CircleMinus, palette.text_muted),
        ReceiptStatus::Failed => (IconName::CircleX, palette.danger),
    }
}

fn item_explanation(item: &ReceiptItem, capability: HashCapability) -> &'static str {
    if item.is_dir() {
        return match item.status() {
            ReceiptStatus::Failed => {
                cause_explanation(item.cause().unwrap_or(FailureCause::Unknown))
            }
            ReceiptStatus::SkippedSameName => "目标已有同名文件夹，未改动。",
            _ => "文件夹已存在于目标位置；文件夹没有内容需要校验。",
        };
    }
    match item.status() {
        ReceiptStatus::CopiedUnverified => "已写入，但只确认了存在（或未检查），大小与内容未验证。",
        ReceiptStatus::VerifiedSize => {
            if capability.supports_sha256() {
                "已写入并按大小校验；该项没有可用的 SHA-256。"
            } else {
                "已写入并按大小校验；该存储位置不提供 SHA-256。"
            }
        }
        ReceiptStatus::VerifiedSha256 => "已写入，并校验了 SHA-256 内容哈希。",
        ReceiptStatus::SkippedSameName => "目标已有同名项，未覆盖、未改动。",
        ReceiptStatus::Failed => cause_explanation(item.cause().unwrap_or(FailureCause::Unknown)),
    }
}

fn render_item(
    item: &ReceiptItem,
    capability: HashCapability,
    palette: &Palette,
    mono: &SharedString,
) -> Div {
    let (icon, color) = status_style(item.status(), palette);
    v_flex()
        .w_full()
        .min_w_0()
        .gap_1()
        .py_1()
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .items_center()
                .gap_2()
                .child(Icon::new(icon).xsmall().text_color(color))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(mono.clone())
                        .text_xs()
                        .text_color(palette.text)
                        .child(SharedString::from(item.relative_path().to_owned())),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .font_family(mono.clone())
                        .text_xs()
                        .text_color(color)
                        .child(SharedString::from(item_label(item))),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(palette.text_muted)
                .child(item_explanation(item, capability)),
        )
}

/// Opens the per-file transfer receipt sheet for one terminal in-session task.
///
/// The export footer action is only offered when the run produced a receipt:
/// without per-item evidence there is nothing honest to export.
pub(crate) fn open_receipt_sheet(
    snapshot: TaskSnapshot,
    on_retry: Option<RetryHandler>,
    on_retry_failed: Option<RetryHandler>,
    on_export: Option<ReceiptExportHandler>,
    window: &mut Window,
    cx: &mut App,
) {
    let allow_retry = on_retry.is_some() && can_retry(&snapshot);
    let failed_count = snapshot.failed_retry_items().len();
    let allow_retry_failed = on_retry_failed.is_some() && failed_count > 0;
    // Projected once, from in-memory evidence only: no I/O happens until the
    // user actually picks a destination for the export.
    let export_rows = snapshot.receipt().map(receipt_rows).unwrap_or_default();
    let allow_export = on_export.is_some() && !export_rows.is_empty();
    let footer_retry = on_retry;
    let footer_retry_failed = on_retry_failed;
    let footer_export = on_export;
    let sheet = cx.new(|_| ReceiptSheet::new(snapshot));
    window.open_dialog(cx, move |dialog, _window, _cx| {
        let retry_handler = footer_retry.clone();
        let retry_failed_handler = footer_retry_failed.clone();
        let export_handler = footer_export.clone();
        let export_rows = export_rows.clone();
        dialog
            .title("复制回执")
            .w(px(720.))
            .child(sheet.clone())
            .footer(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap_2()
                    .when(allow_export, |this| {
                        this.child(
                            Button::new("receipt-sheet-export")
                                .ghost()
                                .icon(IconName::Download)
                                .label("导出收据")
                                .tooltip(
                                    "导出每条项目的相对路径、状态与原因；不含凭据与本机路径，绝不覆盖已有文件",
                                )
                                .accessibility_label("导出收据（CSV/Markdown）")
                                .dropdown_menu(move |menu, _, _| {
                                    let mut menu = menu;
                                    for format in [ExportFormat::Csv, ExportFormat::Markdown] {
                                        let rows = export_rows.clone();
                                        let handler = export_handler.clone();
                                        menu = menu.item(
                                            PopupMenuItem::new(format!(
                                                "导出收据（{}）",
                                                format.label()
                                            ))
                                            .on_click(move |_, _, cx| {
                                                if let Some(handler) = &handler {
                                                    handler(rows.clone(), format, cx);
                                                }
                                            }),
                                        );
                                    }
                                    menu
                                }),
                        )
                    })
                    .when(allow_retry_failed, |this| {
                        this.child(
                            Button::new("receipt-sheet-footer-retry-failed")
                                .primary()
                                .icon(IconName::RefreshCw)
                                .label(format!("仅重试失败 {failed_count} 项"))
                                .tooltip("只重新审批失败项；已复制和跳过项不会重试")
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    if let Some(handler) = &retry_failed_handler {
                                        handler(window, cx);
                                    }
                                }),
                        )
                    })
                    .when(allow_retry, |this| {
                        this.child(
                            Button::new("receipt-sheet-footer-retry")
                                .primary()
                                .icon(IconName::RefreshCw)
                                .label("重新确认并重试")
                                .tooltip("重新读取目标位置并再次确认；不会覆盖同名文件")
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    if let Some(handler) = &retry_handler {
                                        handler(window, cx);
                                    }
                                }),
                        )
                    })
                    .child(
                        Button::new("receipt-sheet-close")
                            .label("关闭")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ),
            )
    });
}

#[cfg(test)]
mod tests {
    // Explicit imports only: parent glob-imports `gpui_kit::*`.
    use super::{
        capability_note, completion_label, item_label, ordered_items, redacted_diagnostics_summary,
        status_label,
    };
    use olyvo_domain::{
        CloudPath, CopyItemStatus, CopyPreviewItem, FailureCause, HashCapability, ReceiptState,
        ReceiptStatus, TransferDirectory, TransferFile, TransferManifest, TransferReceipt,
        VerificationLevel,
    };
    use std::collections::HashMap;

    fn sample_file(
        path: &str,
        status: CopyItemStatus,
        verification: VerificationLevel,
    ) -> TransferFile {
        TransferFile {
            relative_path: path.to_owned(),
            bytes: Some(128),
            status,
            verification,
        }
    }

    fn build_receipt(
        state: ReceiptState,
        files: Vec<TransferFile>,
        directories: Vec<TransferDirectory>,
        capability: HashCapability,
        causes: &[(&str, FailureCause)],
    ) -> TransferReceipt {
        let manifest = TransferManifest::new(
            CloudPath::parse("drive:secret_folder").unwrap(),
            CloudPath::parse("backup:secret_target").unwrap(),
            vec![CopyPreviewItem {
                name: "docs".to_owned(),
                is_dir: true,
                bytes: None,
            }],
            files,
            directories,
        )
        .unwrap();
        let causes: HashMap<String, FailureCause> = causes
            .iter()
            .map(|(path, cause)| ((*path).to_owned(), *cause))
            .collect();
        TransferReceipt::from_manifest("run-42", state, &manifest, capability, &causes).unwrap()
    }

    #[test]
    fn receipt_vocabulary_matches_fixed_spec_tokens() {
        assert_eq!(
            status_label(ReceiptStatus::CopiedUnverified),
            "copied — unverified"
        );
        assert_eq!(status_label(ReceiptStatus::VerifiedSize), "verified — size");
        assert_eq!(
            status_label(ReceiptStatus::VerifiedSha256),
            "verified — SHA-256"
        );
        assert_eq!(
            status_label(ReceiptStatus::SkippedSameName),
            "skipped — same name"
        );
        assert_eq!(status_label(ReceiptStatus::Failed), "failed");

        let receipt = build_receipt(
            ReceiptState::Failed,
            vec![sample_file(
                "docs/contract.pdf",
                CopyItemStatus::Failed,
                VerificationLevel::None,
            )],
            Vec::new(),
            HashCapability::Unavailable,
            &[("docs/contract.pdf", FailureCause::Network)],
        );
        let failed = receipt.failed_items().next().unwrap();
        assert_eq!(item_label(failed), "failed — network");
    }

    #[test]
    fn incomplete_receipt_never_claims_100_percent() {
        let receipt = build_receipt(
            ReceiptState::Cancelled,
            vec![
                sample_file(
                    "docs/a.txt",
                    CopyItemStatus::Copied,
                    VerificationLevel::Size,
                ),
                sample_file(
                    "docs/b.txt",
                    CopyItemStatus::Pending,
                    VerificationLevel::None,
                ),
            ],
            Vec::new(),
            HashCapability::Sha256,
            &[],
        );
        let label = completion_label(&receipt);
        assert!(!label.contains("100%"), "{label}");
        assert!(label.contains("未完成"), "{label}");
        assert!(label.contains("1 项未开始"), "{label}");

        let (ordered, omitted) = ordered_items(&receipt, 10);
        assert_eq!(omitted, 0);
        assert_eq!(ordered.len(), 1);
        assert!(capability_note(HashCapability::Sha256).contains("SHA-256"));
    }

    #[test]
    fn redacted_diagnostics_contains_counts_and_never_leaks_paths_or_remotes() {
        let receipt = build_receipt(
            ReceiptState::Failed,
            vec![
                sample_file(
                    "docs/confidential_payroll.xlsx",
                    CopyItemStatus::Failed,
                    VerificationLevel::None,
                ),
                sample_file(
                    "docs/readme.md",
                    CopyItemStatus::Copied,
                    VerificationLevel::Size,
                ),
            ],
            Vec::new(),
            HashCapability::Md5Only,
            &[("docs/confidential_payroll.xlsx", FailureCause::Auth)],
        );
        let diag = redacted_diagnostics_summary(&receipt);
        assert!(diag.contains("state=failed"), "{diag}");
        assert!(diag.contains("cause=auth"), "{diag}");
        assert!(diag.contains("hash_capability=md5_only"), "{diag}");
        assert!(diag.contains("verified_size=1"), "{diag}");
        assert!(diag.contains("failed=1"), "{diag}");
        assert!(!diag.contains("confidential_payroll"), "{diag}");
        assert!(!diag.contains("secret_folder"), "{diag}");
        assert!(!diag.contains("secret_target"), "{diag}");
        assert!(!diag.contains("drive"), "{diag}");
        assert!(!diag.contains("backup"), "{diag}");
    }
}
