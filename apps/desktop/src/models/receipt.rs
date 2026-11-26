//! Capability-aware per-file receipt surface.
//!
//! This dialog is the only place that shows per-item copy evidence. Every
//! status comes from the domain [`TransferReceipt`], built by the transfer
//! service from the final manifest; this module only localizes labels, orders
//! rows and renders them. It never derives verification from a successful
//! copy, never shows a completion percentage, and never claims SHA-256 unless
//! the backend advertised that capability.
//!
//! A receipt is in-memory evidence for one run. It is not the journal, not a
//! permission to retry and not proof that a partial run completed.

use crate::models::feedback::{cause_explanation, receipt_failure, render_failure_panel};
use crate::services::transfer_service::{TaskSnapshot, TaskState};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _, WindowExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_domain::{FailureCause, HashCapability, ReceiptItem, ReceiptStatus, TransferReceipt};
use std::rc::Rc;

/// A large manifest cannot render every row; failures and writes are shown
/// first and the rest is summarized by count.
const MAX_ITEM_ROWS: usize = 400;
const MAX_NOT_STARTED_ROWS: usize = 20;

pub(crate) type RetryHandler = Rc<dyn Fn(&mut Window, &mut App)>;

struct ReceiptView {
    snapshot: TaskSnapshot,
}

impl ReceiptView {
    fn render_header(&self, cx: &App) -> Div {
        let theme = cx.theme();
        let snapshot = &self.snapshot;
        let (icon, color) = task_state_style(snapshot.state, cx);
        h_flex()
            .w_full()
            .min_w_0()
            .items_center()
            .gap_2()
            .child(Icon::new(icon).small().text_color(color))
            .child(
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(color)
                    .child(snapshot.state.label()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(theme.mono_font_family.clone())
                    .text_xs()
                    .text_color(theme.foreground)
                    .child(SharedString::from(format!(
                        "{} → {}",
                        snapshot.source, snapshot.destination
                    ))),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(SharedString::from(format!(
                        "{} · 已用 {}s · {}",
                        snapshot.progress_label(),
                        snapshot.elapsed_secs,
                        snapshot.verification_label()
                    ))),
            )
    }

    fn render_body(&self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let mut body = v_flex()
            .w_full()
            .gap_3()
            .p_1()
            .child(self.render_header(cx));

        if let Some(error) = &self.snapshot.journal_error {
            body = body
                .child(
                    Alert::error("receipt-journal-error", SharedString::from(error.clone()))
                        .title("本地记录失败"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("这是本地记录写入失败，不是云端复制失败；已写入的文件不会被删除，也不会因重试而自动覆盖。"),
                );
        }
        if self.snapshot.checkpoint_failures > 0 {
            body = body.child(
                Alert::warning(
                    "receipt-checkpoint-failures",
                    format!(
                        "{} 条逐项记录未能写入本地日志；最终状态仍由逐项校验决定，未记录的项不会被当作已完成。",
                        self.snapshot.checkpoint_failures
                    ),
                )
                .title("逐项记录不完整"),
            );
        }

        let Some(receipt) = self.snapshot.receipt() else {
            return body.child(
                Alert::warning(
                    "receipt-missing",
                    "这次运行没有生成逐项回执（清单状态不一致）。上面的计数来自本地记录，不会被当作完成，也不会显示 100%。",
                )
                .title("逐项回执不可用"),
            );
        };

        body = body
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(SharedString::from(completion_label(receipt))),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(SharedString::from(capability_note(
                        receipt.hash_capability(),
                    ))),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(SharedString::from(
                        crate::services::transfer_service::capability_note(
                            &self.snapshot.capabilities,
                        ),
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
                Alert::warning("receipt-incomplete", SharedString::from(line))
                    .title("这次复制未完成"),
            );
        }

        // A local journal failure before the first write is the whole story:
        // the receipt has no failed items, so the domain fallback would call it
        // an unclassified provider failure. Show the local cause instead and
        // only keep a provider template when failed items actually exist.
        if !self.snapshot.journal_failure_is_primary()
            && let Some(panel) = receipt_failure(receipt)
        {
            body = body.child(render_failure_panel("receipt-error-template", &panel, cx));
        }

        let (rows, omitted) = ordered_items(receipt, MAX_ITEM_ROWS);
        let mut list: Stateful<Div> = v_flex()
            .id("receipt-items")
            .w_full()
            .gap_1()
            .max_h(px(360.))
            .overflow_y_scroll();
        for item in rows {
            list = list.child(render_item(item, receipt.hash_capability(), cx));
        }
        body = body
            .child(
                v_flex()
                    .w_full()
                    .gap_1()
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .text_color(theme.foreground)
                            .child("逐项回执"),
                    )
                    .child(list),
            )
            .when(omitted > 0, |this| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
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
                    .text_sm()
                    .font_semibold()
                    .text_color(theme.foreground)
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
                                .text_color(theme.muted_foreground),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_family(theme.mono_font_family.clone())
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(path),
                        ),
                );
            }
            if not_started.len() > MAX_NOT_STARTED_ROWS {
                section = section.child(div().text_xs().text_color(theme.muted_foreground).child(
                    format!(
                        "另有 {} 项未开始，未显示的项不会被当作已复制。",
                        not_started.len() - MAX_NOT_STARTED_ROWS
                    ),
                ));
            }
            body = body.child(section);
        }

        body.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("回执只描述这一次运行：跳过项在本次之前就存在，失败项的目标状态未知；不会覆盖、删除或移动任何文件。"),
        )
    }
}

impl Render for ReceiptView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_body(cx)
    }
}

fn task_state_style(state: TaskState, cx: &App) -> (IconName, Hsla) {
    let theme = cx.theme();
    match state {
        TaskState::Queued => (IconName::Clock, theme.warning),
        TaskState::Running => (IconName::CircleDashed, theme.primary),
        TaskState::Completed => (IconName::CircleCheck, theme.success),
        TaskState::Failed => (IconName::CircleX, theme.danger),
        TaskState::Cancelled => (IconName::CircleMinus, theme.warning),
    }
}

/// Exact fixed vocabulary from `docs/DESIGN.md`; a surface never invents a
/// stronger word for the same evidence. A failed item adds its stable cause
/// token, so the row reads `failed — reason`.
pub(crate) fn status_label(status: ReceiptStatus) -> &'static str {
    status.label()
}

pub(crate) fn item_label(item: &ReceiptItem) -> String {
    match item.status() {
        ReceiptStatus::Failed => format!(
            "failed — {}",
            item.cause().unwrap_or(FailureCause::Unknown).token()
        ),
        status => status_label(status).to_owned(),
    }
}

pub(crate) fn status_style(status: ReceiptStatus, cx: &App) -> (IconName, Hsla) {
    let theme = cx.theme();
    match status {
        // "Copied" and "verified" are different words and different colors.
        ReceiptStatus::CopiedUnverified => (IconName::CircleDashed, theme.warning),
        ReceiptStatus::VerifiedSize | ReceiptStatus::VerifiedSha256 => {
            (IconName::CircleCheck, theme.success)
        }
        ReceiptStatus::SkippedSameName => (IconName::CircleMinus, theme.muted_foreground),
        ReceiptStatus::Failed => (IconName::CircleX, theme.danger),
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

fn render_item(item: &ReceiptItem, capability: HashCapability, cx: &App) -> Div {
    let theme = cx.theme();
    let (icon, color) = status_style(item.status(), cx);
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
                        .font_family(theme.mono_font_family.clone())
                        .text_xs()
                        .text_color(theme.foreground)
                        .child(SharedString::from(item.relative_path().to_owned())),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(color)
                        .child(SharedString::from(item_label(item))),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(item_explanation(item, capability)),
        )
}

/// Failure rows first, then confirmed writes, then skips. The sort is stable,
/// so within a group the manifest order is preserved.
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

/// Honest run label. A run that is not complete never claims a full bar or a
/// percentage; a completed run still does not imply verification.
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

/// Opens the receipt dialog for one terminal task. Retry is optional and only
/// offered for runs with unfinished roots; it always re-opens the approval
/// dialog instead of writing from the receipt.
pub(crate) fn open_receipt(
    window: &mut Window,
    cx: &mut App,
    snapshot: TaskSnapshot,
    on_retry: Option<RetryHandler>,
) {
    let can_retry = on_retry.is_some() && snapshot.retry_affordance();
    let view = cx.new(|_| ReceiptView { snapshot });
    window.open_dialog(cx, move |dialog, _window, _cx| {
        let retry = on_retry.clone();
        dialog
            .title("复制回执")
            .w(px(720.))
            .child(view.clone())
            .footer(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap_2()
                    .when(can_retry, |this| {
                        this.child(
                            Button::new("receipt-retry")
                                .primary()
                                .icon(IconName::RefreshCw)
                                .label("重试未完成项")
                                .tooltip("重新读取目标位置并再次确认；不会覆盖同名文件")
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    if let Some(handler) = &retry {
                                        handler(window, cx);
                                    }
                                }),
                        )
                    })
                    .child(
                        Button::new("receipt-close")
                            .label("关闭")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ),
            )
    });
}

#[cfg(test)]
mod tests {
    // Explicit imports only: the parent's Kit glob imports GPUI's `test`
    // macro, which would shadow the standard `#[test]` attribute.
    use super::{capability_note, completion_label, item_label, ordered_items, status_label};
    use olyvo_domain::{
        CloudPath, CopyItemStatus, CopyPreviewItem, FailureCause, HashCapability, ReceiptItem,
        ReceiptState, ReceiptStatus, TransferDirectory, TransferFile, TransferManifest,
        TransferReceipt, VerificationLevel,
    };
    use std::collections::HashMap;

    fn item(path: &str, status: CopyItemStatus, verification: VerificationLevel) -> TransferFile {
        TransferFile {
            relative_path: path.to_owned(),
            bytes: Some(5),
            status,
            verification,
        }
    }

    fn receipt(
        state: ReceiptState,
        files: Vec<TransferFile>,
        directories: Vec<TransferDirectory>,
        capability: HashCapability,
        causes: &[(&str, FailureCause)],
    ) -> TransferReceipt {
        let manifest = TransferManifest::new(
            CloudPath::parse("drive:docs").unwrap(),
            CloudPath::parse("backup:docs").unwrap(),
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
        TransferReceipt::from_manifest("run-1", state, &manifest, capability, &causes).unwrap()
    }

    #[test]
    fn labels_use_the_fixed_receipt_vocabulary() {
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
    }

    #[test]
    fn failed_rows_carry_the_reason_token() {
        let receipt = receipt(
            ReceiptState::Failed,
            vec![item(
                "docs/failed.txt",
                CopyItemStatus::Failed,
                VerificationLevel::None,
            )],
            Vec::new(),
            HashCapability::Unavailable,
            &[("docs/failed.txt", FailureCause::Network)],
        );
        let failed = receipt.failed_items().next().unwrap();
        assert_eq!(item_label(failed), "failed — network");
    }

    #[test]
    fn failure_rows_come_first_then_writes_then_skips() {
        let receipt = receipt(
            ReceiptState::Failed,
            vec![
                item(
                    "docs/skipped.txt",
                    CopyItemStatus::Skipped,
                    VerificationLevel::Size,
                ),
                item(
                    "docs/copied.txt",
                    CopyItemStatus::Copied,
                    VerificationLevel::Size,
                ),
                item(
                    "docs/failed.txt",
                    CopyItemStatus::Failed,
                    VerificationLevel::None,
                ),
                item(
                    "docs/unknown.txt",
                    CopyItemStatus::Copied,
                    VerificationLevel::Presence,
                ),
            ],
            Vec::new(),
            HashCapability::Sha256,
            &[("docs/failed.txt", FailureCause::Network)],
        );
        let (rows, omitted) = ordered_items(&receipt, 10);
        assert_eq!(omitted, 0);
        let paths: Vec<&str> = rows.iter().map(|item| item.relative_path()).collect();
        assert_eq!(
            paths,
            vec![
                "docs/failed.txt",
                "docs/copied.txt",
                "docs/unknown.txt",
                "docs/skipped.txt"
            ]
        );
        let (rows, omitted) = ordered_items(&receipt, 2);
        assert_eq!(rows.len(), 2);
        assert_eq!(omitted, 2);
    }

    #[test]
    fn an_incomplete_receipt_never_claims_a_hundred_percent() {
        let receipt = receipt(
            ReceiptState::Cancelled,
            vec![
                item(
                    "docs/a.txt",
                    CopyItemStatus::Copied,
                    VerificationLevel::Size,
                ),
                item(
                    "docs/b.txt",
                    CopyItemStatus::Pending,
                    VerificationLevel::None,
                ),
            ],
            Vec::new(),
            HashCapability::Unavailable,
            &[],
        );
        let label = completion_label(&receipt);
        assert!(!label.contains("100%"), "{label}");
        assert!(label.contains("未完成"), "{label}");
        assert!(label.contains("1 项未开始"), "{label}");
    }

    #[test]
    fn a_completed_receipt_still_separates_completion_from_verification() {
        let receipt = receipt(
            ReceiptState::Completed,
            vec![
                item(
                    "docs/a.txt",
                    CopyItemStatus::Copied,
                    VerificationLevel::Size,
                ),
                item(
                    "docs/b.txt",
                    CopyItemStatus::Copied,
                    VerificationLevel::Presence,
                ),
            ],
            Vec::new(),
            HashCapability::Unavailable,
            &[],
        );
        let label = completion_label(&receipt);
        assert!(label.contains("全部 2 项都有结果"), "{label}");
        assert!(label.contains("1 项未验证"), "{label}");
        assert!(label.contains("完成不等于全部校验"), "{label}");
        assert!(!label.contains("100%"), "{label}");
    }

    #[test]
    fn capability_notes_never_promise_a_hash_without_the_capability() {
        assert!(capability_note(HashCapability::Unavailable).contains("不提供 SHA-256"));
        assert!(capability_note(HashCapability::Md5Only).contains("只提供 MD5"));
        assert!(!capability_note(HashCapability::Md5Only).contains("可用内容哈希校验"));
        assert!(capability_note(HashCapability::Sha256).contains("只有实际哈希校验成功"));
        assert!(!capability_note(HashCapability::Unavailable).contains("已校验"));
        assert!(!capability_note(HashCapability::Md5Only).contains("已校验"));

        // A Hash level without SHA-256 capability downgrades to size; the
        // item label can then never read "verified — SHA-256".
        let downgraded = ReceiptItem::from_evidence(
            "docs/a.txt",
            false,
            CopyItemStatus::Copied,
            VerificationLevel::Hash,
            HashCapability::Md5Only,
            None,
        )
        .unwrap();
        assert_eq!(downgraded.status(), ReceiptStatus::VerifiedSize);
        assert_ne!(status_label(downgraded.status()), "verified — SHA-256");
    }

    #[test]
    fn directories_are_never_size_or_hash_verified() {
        let receipt = receipt(
            ReceiptState::Completed,
            Vec::new(),
            vec![TransferDirectory {
                relative_path: "docs/empty".to_owned(),
                status: CopyItemStatus::Copied,
                verification: VerificationLevel::Presence,
            }],
            HashCapability::Sha256,
            &[],
        );
        let directory = receipt.items().iter().find(|item| item.is_dir()).unwrap();
        assert_eq!(directory.status(), ReceiptStatus::CopiedUnverified);
        assert!(!directory.status().is_verified());
    }
}
