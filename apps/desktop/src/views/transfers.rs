//! Cached `TransfersView` (`views/transfers.rs`, Task 9 / spec §5.3.8).
//!
//! Displays BOTH:
//! 1. Current-session runs (`TaskSnapshot`s owned by `TransferService`, capped at
//!    16 in memory) with live progress, `取消`, `重试`, and `查看回执` opening
//!    `ReceiptSheet`.
//! 2. Durable past-session records loaded from `transfers.jsonl`
//!    (`TransferHistory`), honestly presenting summary status, counts,
//!    verification/issue paths, and `重试` reopening `CopySheet` — never
//!    claiming in-memory per-file receipts for historical journal lines.

#![allow(dead_code)]

use crate::feedback::{receipt_failure, summary_label};
use crate::theme::palette::{Palette, empty_state, tabular_figures};
use crate::transfer_service::{TaskId, TaskSnapshot, TaskState};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_domain::{CopyPreviewItem, CopyRecord, CopyRecordState};
use std::rc::Rc;

pub(crate) use crate::transfer_service::TransferHistory;

/// Maximum historical journal rows rendered in `TransfersView`.
const MAX_VISIBLE_RECORDS: usize = 60;

pub(crate) type TransferCancelHandler = Rc<dyn Fn(TaskId, &mut App)>;
pub(crate) type TransferRetryTaskHandler = Rc<dyn Fn(TaskId, &mut Window, &mut App)>;
pub(crate) type TransferOpenReceiptHandler = Rc<dyn Fn(TaskSnapshot, &mut Window, &mut App)>;
pub(crate) type TransferRetryRecordHandler = Rc<dyn Fn(CopyRecord, &mut Window, &mut App)>;

/// Formats `"source → destination"` for a durable journal record.
pub(crate) fn paths_label(record: &CopyRecord) -> SharedString {
    SharedString::from(format!("{} → {}", record.source, record.destination))
}

/// Formats relative elapsed age since the journal record started.
pub(crate) fn record_age_label(record: &CopyRecord) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    olyvo_journal::elapsed_label(record.started_at, now)
}

/// Formats item counts recorded in the journal (`已复制 X · 跳过 Y [· 失败 Z] [· 待处理 W]`).
pub(crate) fn counts_label(record: &CopyRecord) -> String {
    let (copied, skipped, failed, pending) = record.counts();
    let mut label = format!("已复制 {copied} · 跳过 {skipped}");
    if failed > 0 {
        label.push_str(&format!(" · 失败 {failed}"));
    }
    if pending > 0 {
        label.push_str(&format!(" · 待处理 {pending}"));
    }
    label
}

/// Maps a retryable journal record into preview items for `CopySheet`.
pub(crate) fn retry_preview_items(record: &CopyRecord) -> Vec<CopyPreviewItem> {
    record
        .retry_items()
        .into_iter()
        .map(|item| CopyPreviewItem {
            name: item.name,
            is_dir: item.is_dir,
            // Sizes were never journaled; the confirmation sheet re-lists the
            // live source rather than inventing byte counts.
            bytes: None,
        })
        .collect()
}

/// Icon, WCAG-compliant palette color, and Chinese label for a `CopyRecordState`.
pub(crate) fn record_state_presentation(
    state: CopyRecordState,
    palette: &Palette,
) -> (IconName, Hsla, &'static str) {
    match state {
        CopyRecordState::Completed => (IconName::CircleCheck, palette.success, "已完成"),
        CopyRecordState::Failed => (IconName::CircleX, palette.danger, "未完成"),
        CopyRecordState::Cancelled => (IconName::CircleMinus, palette.amber, "已取消"),
        CopyRecordState::Interrupted => (IconName::CircleDashed, palette.amber, "已中断"),
    }
}

/// Icon, WCAG-compliant palette color, and Chinese label for a session `TaskSnapshot`.
pub(crate) fn task_state_presentation(
    task: &TaskSnapshot,
    palette: &Palette,
) -> (IconName, Hsla, &'static str) {
    if task.is_running() && task.cancelling {
        return (IconName::CircleDashed, palette.amber, "正在取消…");
    }
    match task.state {
        TaskState::Running => (IconName::CircleDashed, palette.accent_text, "进行中"),
        TaskState::Completed => (IconName::CircleCheck, palette.success, "已完成"),
        TaskState::Failed => (IconName::CircleX, palette.danger, "未完成"),
        TaskState::Cancelled => (IconName::CircleMinus, palette.amber, "已取消"),
    }
}

/// Cached workspace view for current-session transfer tasks and durable
/// `transfers.jsonl` history.
pub(crate) struct TransfersView {
    tasks: Vec<TaskSnapshot>,
    history: TransferHistory,
    on_cancel: TransferCancelHandler,
    on_retry_task: TransferRetryTaskHandler,
    on_open_receipt: TransferOpenReceiptHandler,
    on_retry_record: TransferRetryRecordHandler,
}

impl TransfersView {
    pub(crate) fn new(
        on_cancel: TransferCancelHandler,
        on_retry_task: TransferRetryTaskHandler,
        on_open_receipt: TransferOpenReceiptHandler,
        on_retry_record: TransferRetryRecordHandler,
    ) -> Self {
        Self {
            tasks: Vec::new(),
            history: TransferHistory::default(),
            on_cancel,
            on_retry_task,
            on_open_receipt,
            on_retry_record,
        }
    }

    /// Replaces the displayed in-session task snapshots and durable journal
    /// history, notifying GPUI to re-render only this cached view.
    pub(crate) fn set_snapshots(
        &mut self,
        tasks: Vec<TaskSnapshot>,
        history: TransferHistory,
        cx: &mut Context<Self>,
    ) {
        self.tasks = tasks;
        self.history = history;
        cx.notify();
    }

    fn render_badge(&self, text: impl Into<SharedString>, fg: Hsla, bg: Hsla) -> Div {
        div()
            .px_2()
            .py_0p5()
            .rounded(px(6.))
            .border_1()
            .border_color(fg.opacity(0.35))
            .bg(bg)
            .text_xs()
            .font_features(tabular_figures())
            .text_color(fg)
            .child(text.into())
    }

    fn render_session_task(&self, task: &TaskSnapshot, cx: &mut Context<Self>) -> Div {
        let palette = Palette::current(cx);
        let mono_font_family = cx.theme().mono_font_family.clone();
        let (icon, color, state_label) = task_state_presentation(task, &palette);
        let id = task.id;

        let mut header = h_flex()
            .w_full()
            .min_w_0()
            .items_center()
            .gap_2()
            .child(Icon::new(icon).small().text_color(color))
            .child(
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .font_semibold()
                    .text_color(color)
                    .child(state_label),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(mono_font_family.clone())
                    .text_xs()
                    .text_color(palette.text)
                    .child(SharedString::from(format!(
                        "{} → {}",
                        task.source, task.destination
                    ))),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .font_features(tabular_figures())
                    .text_color(palette.text_muted)
                    .child(SharedString::from(format!("已用 {}s", task.elapsed_secs))),
            );

        if task.is_running() {
            let cancel_label = if task.cancelling {
                "正在取消…"
            } else {
                "取消"
            };
            let mut cancel_btn = Button::new(SharedString::from(format!("transfers-cancel-{id}")))
                .danger()
                .xsmall()
                .icon(IconName::X)
                .label(cancel_label)
                .disabled(task.cancelling)
                .tooltip("终止传输并等待 rclone 子进程退出回收后才确认已取消");
            if !task.cancelling {
                cancel_btn = cancel_btn.on_click(cx.listener(move |this, _, _, cx| {
                    (this.on_cancel)(id, cx);
                }));
            }
            header = header.child(cancel_btn);
        } else {
            if task.retry_affordance() {
                header = header.child(
                    Button::new(SharedString::from(format!("transfers-retry-task-{id}")))
                        .xsmall()
                        .icon(IconName::RefreshCw)
                        .label("重试")
                        .tooltip("重新打开复制审批并核对目标位置（绝不自动覆盖）")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            (this.on_retry_task)(id, window, cx);
                        })),
                );
            }
            let receipt_snapshot = task.clone();
            header = header.child(
                Button::new(SharedString::from(format!("transfers-receipt-{id}")))
                    .primary()
                    .xsmall()
                    .icon(IconName::File)
                    .label("查看回执")
                    .tooltip("打开逐文件校验回执与部分产物说明")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        (this.on_open_receipt)(receipt_snapshot.clone(), window, cx);
                    })),
            );
        }

        let summary_counts = task
            .receipt()
            .map(|r| summary_label(r.summary()))
            .unwrap_or_else(|| {
                format!(
                    "已复制 {} · 跳过 {} · 失败 {} · 待处理 {}",
                    task.copied, task.skipped, task.failed, task.pending
                )
            });

        let mut row = v_flex()
            .w_full()
            .min_w_0()
            .gap_1p5()
            .p_3()
            .rounded(px(8.))
            .border_1()
            .border_color(palette.border)
            .bg(palette.elevated_bg)
            .child(header)
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .font_features(tabular_figures())
                    .text_color(palette.text_muted)
                    .child(SharedString::from(if task.is_running() {
                        format!("{} · {}", task.phase_label(), task.progress_label())
                    } else {
                        task.progress_label()
                    }))
                    .child("·")
                    .child(SharedString::from(task.bytes_label()))
                    .when(task.is_terminal(), |this| {
                        this.child("·").child(SharedString::from(format!(
                            "校验：{}",
                            task.verification_label()
                        )))
                    })
                    .when_some(task.current_item.clone(), |this, current| {
                        this.child("·").child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_family(mono_font_family.clone())
                                .child(SharedString::from(format!("当前：{current}"))),
                        )
                    }),
            )
            .child(
                div()
                    .text_xs()
                    .font_features(tabular_figures())
                    .text_color(palette.text_muted)
                    .child(SharedString::from(summary_counts)),
            )
            .child(
                div()
                    .w_full()
                    .truncate()
                    .text_xs()
                    .text_color(palette.text_subtle)
                    .child(SharedString::from(task.capability_note())),
            );

        if let Some(receipt) = task.receipt()
            && !task.journal_failure_is_primary()
            && let Some(panel) = receipt_failure(receipt)
        {
            row = row
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.danger)
                        .child(panel.happened),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child(panel.next_step),
                );
        }
        if let Some(journal_err) = &task.journal_error {
            row = row.child(
                div()
                    .text_xs()
                    .text_color(palette.amber)
                    .child(SharedString::from(journal_err.clone())),
            );
        }
        if task.checkpoint_failures > 0 {
            row = row.child(
                div()
                    .text_xs()
                    .text_color(palette.amber)
                    .child(SharedString::from(format!(
                        "{} 条逐项断点未能写入本地日志；最终状态仍以校验结果为准。",
                        task.checkpoint_failures
                    ))),
            );
        }
        for issue in task.issues.iter().take(3) {
            row = row.child(
                div()
                    .text_xs()
                    .text_color(palette.danger)
                    .child(SharedString::from(format!(
                        "{}: {}",
                        issue.path, issue.message
                    ))),
            );
        }
        row
    }

    fn render_journal_record(&self, record: &CopyRecord, cx: &mut Context<Self>) -> Div {
        let palette = Palette::current(cx);
        let mono_font_family = cx.theme().mono_font_family.clone();
        let (icon, color, state_label) = record_state_presentation(record.state, &palette);
        let retry_record = record.clone();

        let mut row = v_flex()
            .w_full()
            .min_w_0()
            .gap_1p5()
            .p_3()
            .rounded(px(8.))
            .border_1()
            .border_color(palette.border)
            .bg(palette.elevated_bg)
            .child(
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
                            .font_semibold()
                            .text_color(color)
                            .child(state_label),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(mono_font_family.clone())
                            .text_xs()
                            .text_color(palette.text)
                            .child(paths_label(record)),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .font_features(tabular_figures())
                            .text_color(palette.text_muted)
                            .child(SharedString::from(record_age_label(record))),
                    )
                    .when(record.is_resumable(), |this| {
                        this.child(
                            Button::new(SharedString::from(format!(
                                "transfers-record-retry-{}",
                                record.id
                            )))
                            .xsmall()
                            .icon(IconName::RefreshCw)
                            .label("重试")
                            .tooltip("重新打开复制确认弹窗，只复制未完成项目")
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    (this.on_retry_record)(retry_record.clone(), window, cx);
                                },
                            )),
                        )
                    }),
            )
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .text_xs()
                    .font_features(tabular_figures())
                    .text_color(palette.text_muted)
                    .child(SharedString::from(counts_label(record)))
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_subtle)
                            .child("来自 transfers.jsonl 摘要（历史会话不含逐文件内存回执）"),
                    ),
            );

        if !record.verification_issues.is_empty() {
            row = row.child(
                div()
                    .text_xs()
                    .text_color(palette.danger)
                    .child(SharedString::from(format!(
                        "校验未通过路径：{}",
                        record.verification_issues.join("、")
                    ))),
            );
        }

        row
    }
}

impl Render for TransfersView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::current(cx);
        let mono_font_family = cx.theme().mono_font_family.clone();
        let active_count = self.tasks.iter().filter(|t| t.is_running()).count();
        let interrupted_count = self.history.interrupted_count();
        let resumable_count = self.history.resumable_count();

        let mut session_card = v_flex()
            .w_full()
            .gap_3()
            .p_4()
            .rounded(px(12.))
            .border_1()
            .border_color(palette.border)
            .bg(palette.card_bg)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Icon::new(IconName::ListChecks)
                                    .small()
                                    .text_color(palette.accent_text),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .font_semibold()
                                    .text_color(palette.text)
                                    .child("本次会话任务队列"),
                            )
                            .when(active_count > 0, |this| {
                                this.child(self.render_badge(
                                    format!("{active_count} 个进行中"),
                                    palette.accent_text,
                                    palette.accent_soft,
                                ))
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_features(tabular_figures())
                            .text_color(palette.text_muted)
                            .child(SharedString::from(format!(
                                "{} 条内存任务",
                                self.tasks.len()
                            ))),
                    ),
            );

        if self.tasks.is_empty() {
            session_card = session_card.child(empty_state(
                IconName::ListChecks,
                "本次会话暂无后台复制任务",
                Some(SharedString::from(
                    "批准复制后，任务由后台 TransferService 持有；切换视图或关闭弹窗都不会取消。",
                )),
                cx,
            ));
        } else {
            let mut task_list = v_flex().w_full().gap_2();
            for task in self.tasks.iter().rev() {
                task_list = task_list.child(self.render_session_task(task, cx));
            }
            session_card = session_card.child(task_list);
        }

        let mut history_card = v_flex()
            .w_full()
            .gap_3()
            .p_4()
            .rounded(px(12.))
            .border_1()
            .border_color(palette.border)
            .bg(palette.card_bg)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Icon::new(IconName::Clock)
                                    .small()
                                    .text_color(palette.accent_text),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .font_semibold()
                                    .text_color(palette.text)
                                    .child("持久化传输历史 · transfers.jsonl"),
                            )
                            .when(interrupted_count > 0, |this| {
                                this.child(self.render_badge(
                                    format!("{interrupted_count} 条中断"),
                                    palette.amber,
                                    palette.amber_soft,
                                ))
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_features(tabular_figures())
                            .text_color(palette.text_muted)
                            .child(SharedString::from(if resumable_count > 0 {
                                format!(
                                    "共 {} 条 · {} 条可重试",
                                    self.history.records.len(),
                                    resumable_count
                                )
                            } else {
                                format!("共 {} 条记录", self.history.records.len())
                            })),
                    ),
            );

        if let Some(error) = &self.history.load_error {
            history_card = history_card.child(
                Alert::error(
                    "transfers-history-load-error",
                    SharedString::from(error.clone()),
                )
                .title("无法读取本地传输记录"),
            );
        }
        if self.history.skipped_lines > 0 || self.history.ignored_events > 0 {
            let mut details = Vec::new();
            if self.history.skipped_lines > 0 {
                details.push(format!("{} 行无法解析", self.history.skipped_lines));
            }
            if self.history.ignored_events > 0 {
                details.push(format!("{} 条事件校验未通过", self.history.ignored_events));
            }
            history_card = history_card.child(
                Alert::warning(
                    "transfers-history-corrupt-lines",
                    format!("{}；其余记录仍可安全查看或重试。", details.join("，")),
                )
                .title("部分日志行已跳过"),
            );
        }

        if self.history.records.is_empty() {
            history_card = history_card.child(empty_state(
                IconName::Clock,
                "还没有历史复制记录",
                Some(SharedString::from(
                    "每次复制在写入云端前都会先落盘 started 记录并 fsync，确保中断可追踪。",
                )),
                cx,
            ));
        } else {
            let visible: Vec<&CopyRecord> = self
                .history
                .records
                .iter()
                .rev()
                .take(MAX_VISIBLE_RECORDS)
                .collect();
            let mut records_list = v_flex().w_full().gap_2();
            for record in &visible {
                records_list = records_list.child(self.render_journal_record(record, cx));
            }
            history_card = history_card.child(records_list);
            if self.history.records.len() > visible.len() {
                history_card = history_card.child(
                    div()
                        .text_xs()
                        .font_features(tabular_figures())
                        .text_color(palette.text_subtle)
                        .child(SharedString::from(format!(
                            "仅显示最近 {} 条，共 {} 条历史记录。",
                            MAX_VISIBLE_RECORDS,
                            self.history.records.len()
                        ))),
                );
            }
        }

        if let Some(path) = &self.history.journal_path {
            history_card = history_card.child(
                div()
                    .w_full()
                    .min_w_0()
                    .truncate()
                    .px_2p5()
                    .py_1p5()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(palette.border)
                    .bg(palette.elevated_bg)
                    .font_family(mono_font_family.clone())
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child(SharedString::from(format!("日志位置：{path}"))),
            );
        }

        div()
            .id("transfers-view-scroll")
            .size_full()
            .overflow_y_scroll()
            .p_5()
            .child(
                v_flex()
                    .w_full()
                    .gap_4()
                    .child(
                        v_flex()
                            .w_full()
                            .gap_1()
                            .child(
                                div()
                                    .text_base()
                                    .font_semibold()
                                    .text_color(palette.text)
                                    .child("传输历史与后台任务"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(palette.text_muted)
                                    .child("只复制不覆盖、不删除；重试始终重新打开复制确认弹窗。"),
                            ),
                    )
                    .child(session_card)
                    .child(history_card),
            )
    }
}

#[cfg(test)]
mod tests {
    // Explicit imports only: GPUI's `test` macro must never shadow `#[test]`.
    use super::{
        TransferHistory, counts_label, paths_label, record_age_label, retry_preview_items,
    };
    use gpui_kit::SharedString;
    use olyvo_domain::{
        CloudPath, CopyItemStatus, CopyRecord, JournalEvent, TransferState, fold_journal,
    };

    fn record_with(
        state: TransferState,
        statuses: &[CopyItemStatus],
        verification_issues: Vec<String>,
    ) -> CopyRecord {
        let source = CloudPath::parse("drive:Projects").unwrap();
        let destination = CloudPath::parse("backup:Projects").unwrap();
        let items: Vec<(String, bool)> = statuses
            .iter()
            .enumerate()
            .map(|(index, _)| (format!("item-{index}.txt"), false))
            .collect();
        let finished_items: Vec<olyvo_domain::CopyJobItem> = items
            .iter()
            .zip(statuses.iter())
            .map(|((name, is_dir), status)| olyvo_domain::CopyJobItem {
                name: name.clone(),
                is_dir: *is_dir,
                status: *status,
            })
            .collect();
        fold_journal([
            JournalEvent::started("run-1", 1_700_000_000, &source, &destination, &items),
            JournalEvent::finished(
                "run-1",
                1_700_000_100,
                state,
                &finished_items,
                verification_issues,
            ),
        ])
        .remove(0)
    }

    #[test]
    fn counts_label_omits_defaults_and_reports_pending() {
        let done = record_with(
            TransferState::Completed,
            &[CopyItemStatus::Copied],
            Vec::new(),
        );
        assert_eq!(counts_label(&done), "已复制 1 · 跳过 0");

        let interrupted = record_with(TransferState::Failed, &[CopyItemStatus::Copied], Vec::new());
        assert_eq!(counts_label(&interrupted), "已复制 1 · 跳过 0");

        let mixed = record_with(
            TransferState::Cancelled,
            &[CopyItemStatus::Copied, CopyItemStatus::Pending],
            Vec::new(),
        );
        assert_eq!(counts_label(&mixed), "已复制 1 · 跳过 0 · 待处理 1");
    }

    #[test]
    fn retry_items_are_previewed_without_invented_sizes() {
        let record = record_with(
            TransferState::Failed,
            &[
                CopyItemStatus::Copied,
                CopyItemStatus::Failed,
                CopyItemStatus::Pending,
            ],
            Vec::new(),
        );
        let items = retry_preview_items(&record);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].name, "item-1.txt");
        assert_eq!(items[1].name, "item-2.txt");
        assert!(items.iter().all(|item| item.bytes.is_none()));
        assert!(items.iter().all(|item| !item.is_dir));
    }

    #[test]
    fn history_counts_interrupted_and_resumable_runs() {
        let completed = record_with(
            TransferState::Completed,
            &[CopyItemStatus::Copied],
            Vec::new(),
        );
        let failed = record_with(TransferState::Failed, &[CopyItemStatus::Failed], Vec::new());
        let interrupted = fold_journal([JournalEvent::started(
            "run-2",
            1_700_000_200,
            &CloudPath::parse("drive:docs").unwrap(),
            &CloudPath::parse("backup:docs").unwrap(),
            &[("a.txt".to_owned(), false)],
        )])
        .remove(0);

        let history = TransferHistory {
            records: vec![completed, failed, interrupted],
            load_error: None,
            skipped_lines: 0,
            ignored_events: 0,
            journal_path: None,
        };
        assert_eq!(history.interrupted_count(), 1);
        assert_eq!(history.resumable_count(), 2);
    }

    #[test]
    fn paths_and_age_labels_are_stable() {
        let record = record_with(
            TransferState::Completed,
            &[CopyItemStatus::Copied],
            Vec::new(),
        );
        assert_eq!(
            paths_label(&record),
            SharedString::from("drive:Projects → backup:Projects")
        );
        assert!(!record_age_label(&record).is_empty());
    }
}
