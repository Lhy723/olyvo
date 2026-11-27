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

use crate::models::feedback::{receipt_failure, summary_label};
use crate::services::transfer_service::{TaskId, TaskSnapshot, TaskState};
use crate::theme::palette::{Palette, empty_state, tabular_figures};
use crate::views::components::{BadgeTone, outlined_section_card, record_card, status_badge};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_domain::{CopyItemStatus, CopyPreviewItem, CopyRecord, CopyRecordState, now_unix_secs};
use std::rc::Rc;

pub(crate) use crate::services::transfer_service::TransferHistory;

/// Maximum historical journal rows rendered in `TransfersView`.
const MAX_VISIBLE_RECORDS: usize = 60;

pub(crate) type TransferCancelHandler = Rc<dyn Fn(TaskId, &mut App)>;
pub(crate) type TransferPrioritizeHandler = Rc<dyn Fn(TaskId, &mut App)>;
pub(crate) type TransferRetryTaskHandler = Rc<dyn Fn(TaskId, &mut Window, &mut App)>;
pub(crate) type TransferRetryFailedTaskHandler = Rc<dyn Fn(TaskId, &mut Window, &mut App)>;
pub(crate) type TransferOpenReceiptHandler = Rc<dyn Fn(TaskSnapshot, &mut Window, &mut App)>;
pub(crate) type TransferRetryRecordHandler = Rc<dyn Fn(CopyRecord, &mut Window, &mut App)>;

/// Formats `"source → destination"` for a durable journal record.
pub(crate) fn paths_label(record: &CopyRecord) -> SharedString {
    SharedString::from(format!("{} → {}", record.source, record.destination))
}

/// Formats relative elapsed age since the journal record started.
pub(crate) fn record_age_label(record: &CopyRecord) -> String {
    let now = now_unix_secs();
    olyvo_journal::elapsed_label(record.started_at, now)
}

/// Formats item counts recorded in the journal (`已复制 X · 跳过 Y [· 失败 Z] [· 待处理 W]`).
///
/// The journal's `started` event records the roots the user picked, not every
/// expanded file, so a folder root must never read as "1 pending file": when a
/// record contains a folder, the label counts the per-file checkpoints instead
/// and says so.
pub(crate) fn counts_label(record: &CopyRecord) -> String {
    let folder_roots = record.items.iter().filter(|item| item.is_dir).count();
    if folder_roots > 0 {
        let mut copied = 0;
        let mut skipped = 0;
        let mut failed = 0;
        for checkpoint in &record.item_checkpoints {
            match checkpoint.status {
                CopyItemStatus::Copied => copied += 1,
                CopyItemStatus::Skipped => skipped += 1,
                CopyItemStatus::Failed => failed += 1,
                CopyItemStatus::Pending => {}
            }
        }
        let mut label = format!("已确认文件 {copied} 个 · 跳过 {skipped}");
        if failed > 0 {
            label.push_str(&format!(" · 失败 {failed}"));
        }
        label.push_str(&format!(" · 文件夹根 {folder_roots} 个（展开明细见回执）"));
        return label;
    }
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
        TaskState::Queued => (IconName::Clock, palette.amber, "排队中"),
        TaskState::Running => (IconName::CircleDashed, palette.accent_text, "进行中"),
        TaskState::Completed => (IconName::CircleCheck, palette.success, "已完成"),
        TaskState::Failed => (IconName::CircleX, palette.danger, "未完成"),
        TaskState::Cancelled => (IconName::CircleMinus, palette.amber, "已取消"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransferFilter {
    All,
    Active,
    FailedOrInterrupted,
}

impl TransferFilter {
    const ALL: [Self; 3] = [Self::All, Self::Active, Self::FailedOrInterrupted];

    const fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Active => "进行中",
            Self::FailedOrInterrupted => "失败 / 中断",
        }
    }
}

pub(crate) enum UnifiedTransferItem<'a> {
    Session(&'a TaskSnapshot),
    Journal(&'a CopyRecord),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TransferDay {
    Today,
    Yesterday,
    Earlier,
}

const SHANGHAI_UTC_OFFSET_SECS: i64 = 8 * 60 * 60;

fn local_day_index(timestamp: u64) -> i64 {
    (timestamp as i64 + SHANGHAI_UTC_OFFSET_SECS).div_euclid(24 * 60 * 60)
}

fn transfer_day(started_at: u64, now: u64) -> TransferDay {
    let today = local_day_index(now);
    match local_day_index(started_at) {
        day if day >= today => TransferDay::Today,
        day if day == today - 1 => TransferDay::Yesterday,
        _ => TransferDay::Earlier,
    }
}

fn progress_segments(copied: usize, skipped: usize, failed: usize) -> [f32; 3] {
    let total = copied.saturating_add(skipped).saturating_add(failed);
    if total == 0 {
        return [0.0; 3];
    }
    [
        copied as f32 / total as f32,
        skipped as f32 / total as f32,
        failed as f32 / total as f32,
    ]
}

impl UnifiedTransferItem<'_> {
    fn started_at(&self, now: u64) -> u64 {
        match self {
            Self::Session(task) => now.saturating_sub(task.elapsed_secs),
            Self::Journal(record) => record.started_at,
        }
    }

    fn progress_counts(&self) -> (usize, usize, usize) {
        match self {
            Self::Session(task) => (task.copied, task.skipped, task.failed),
            Self::Journal(record) => {
                let (_, skipped, failed, _) = record.counts();
                let copied = record
                    .item_checkpoints
                    .iter()
                    .filter(|item| item.status == CopyItemStatus::Copied)
                    .count();
                (copied, skipped, failed)
            }
        }
    }
}

fn transfer_day_header(day: TransferDay, palette: &Palette) -> Div {
    div()
        .w_full()
        .pt_2()
        .pb_1()
        .text_xs()
        .font_semibold()
        .text_color(palette.text_muted)
        .child(match day {
            TransferDay::Today => "今天",
            TransferDay::Yesterday => "昨天",
            TransferDay::Earlier => "更早",
        })
}

fn transfer_ratio_bar(item: &UnifiedTransferItem<'_>, palette: &Palette) -> Div {
    let (copied, skipped, failed) = item.progress_counts();
    let segments = progress_segments(copied, skipped, failed);
    h_flex()
        .w_full()
        .h(px(4.))
        .rounded(px(2.))
        .overflow_hidden()
        .bg(palette.elevated_bg)
        .child(div().w(relative(segments[0])).h_full().bg(palette.success))
        .child(div().w(relative(segments[1])).h_full().bg(palette.amber))
        .child(div().w(relative(segments[2])).h_full().bg(palette.danger))
}

pub(crate) fn merge_transfer_timeline<'a>(
    tasks: &'a [TaskSnapshot],
    records: &'a [CopyRecord],
    filter: TransferFilter,
) -> Vec<UnifiedTransferItem<'a>> {
    let mut seen_run_ids = std::collections::HashSet::with_capacity(tasks.len());
    let mut out = Vec::new();
    for task in tasks.iter().rev() {
        seen_run_ids.insert(task.run_id.as_str());
        let include = match filter {
            TransferFilter::All => true,
            TransferFilter::Active => task.is_running(),
            TransferFilter::FailedOrInterrupted => {
                matches!(task.state, TaskState::Failed | TaskState::Cancelled)
            }
        };
        if include {
            out.push(UnifiedTransferItem::Session(task));
        }
    }
    let mut journal_added = 0;
    for record in records.iter().rev() {
        if seen_run_ids.contains(record.id.as_str()) {
            continue;
        }
        let include = match filter {
            TransferFilter::All => true,
            TransferFilter::Active => false,
            TransferFilter::FailedOrInterrupted => matches!(
                record.state,
                CopyRecordState::Failed | CopyRecordState::Interrupted | CopyRecordState::Cancelled
            ),
        };
        if include {
            out.push(UnifiedTransferItem::Journal(record));
            journal_added += 1;
            if journal_added >= MAX_VISIBLE_RECORDS {
                break;
            }
        }
    }
    let now = now_unix_secs();
    out.sort_by_key(|item| std::cmp::Reverse(item.started_at(now)));
    out
}

/// Cached workspace view combining live session transfer runs and durable
/// `transfers.jsonl` history into one chronological timeline.
pub(crate) struct TransfersView {
    tasks: Vec<TaskSnapshot>,
    history: TransferHistory,
    filter: TransferFilter,
    on_cancel: TransferCancelHandler,
    on_prioritize: TransferPrioritizeHandler,
    on_retry_task: TransferRetryTaskHandler,
    on_retry_failed_task: TransferRetryFailedTaskHandler,
    on_open_receipt: TransferOpenReceiptHandler,
    on_retry_record: TransferRetryRecordHandler,
}

impl TransfersView {
    pub(crate) fn new(
        on_cancel: TransferCancelHandler,
        on_prioritize: TransferPrioritizeHandler,
        on_retry_task: TransferRetryTaskHandler,
        on_retry_failed_task: TransferRetryFailedTaskHandler,
        on_open_receipt: TransferOpenReceiptHandler,
        on_retry_record: TransferRetryRecordHandler,
    ) -> Self {
        Self {
            tasks: Vec::new(),
            history: TransferHistory::default(),
            filter: TransferFilter::All,
            on_cancel,
            on_prioritize,
            on_retry_task,
            on_retry_failed_task,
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

        if task.is_running() || task.is_queued() {
            let cancel_label = if task.cancelling {
                "正在取消…"
            } else if task.is_queued() {
                "取消排队"
            } else {
                "取消"
            };
            let mut cancel_btn = Button::new(SharedString::from(format!("transfers-cancel-{id}")))
                .danger()
                .xsmall()
                .icon(IconName::X)
                .label(cancel_label)
                .disabled(task.cancelling)
                .tooltip(if task.is_queued() {
                    "取消排队，不会启动子进程"
                } else {
                    "终止传输并等待 rclone 子进程退出回收后才确认已取消"
                })
                .accessibility_label(if task.cancelling {
                    format!("正在取消传输 {id}")
                } else if task.is_queued() {
                    format!("取消排队任务 {id}")
                } else {
                    format!("取消传输 {id}")
                });
            if !task.cancelling {
                cancel_btn = cancel_btn.on_click(cx.listener(move |this, _, _, cx| {
                    (this.on_cancel)(id, cx);
                }));
            }
            if task.can_prioritize() {
                header = header.child(
                    Button::new(SharedString::from(format!("transfers-prioritize-{id}")))
                        .ghost()
                        .xsmall()
                        .icon(IconName::ArrowUpToLine)
                        .tooltip("移到等待队列队首，不中断当前任务")
                        .accessibility_label(format!("优先执行排队任务 {id}"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            (this.on_prioritize)(id, cx);
                        })),
                );
            }
            header = header.child(cancel_btn);
        } else {
            let failed_retry_count = task.failed_retry_items().len();
            if failed_retry_count > 0 {
                header = header.child(
                    Button::new(SharedString::from(format!("transfers-retry-failed-{id}")))
                        .xsmall()
                        .icon(IconName::RefreshCw)
                        .label(format!("仅重试失败 {failed_retry_count} 项"))
                        .tooltip("只把失败项重新加入审批；已复制与跳过项不会重试")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            (this.on_retry_failed_task)(id, window, cx);
                        })),
                );
            }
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

        // Live byte line for the running copy, built only from numbers the rclone
        // child printed: no rate or ETA is ever derived from elapsed time.
        let live_progress = task
            .is_running()
            .then_some(task.progress)
            .flatten()
            .map(|progress| crate::views::format::transfer_progress_label(&progress));

        let summary_counts = task
            .receipt()
            .map(|r| summary_label(r.summary()))
            .unwrap_or_else(|| {
                format!(
                    "已复制 {} · 跳过 {} · 失败 {} · 待处理 {}",
                    task.copied, task.skipped, task.failed, task.pending
                )
            });

        let mut row = record_card(&palette, px(12.), px(6.))
            .min_w_0()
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
            .when_some(live_progress, |this, line| {
                // Tabular figures keep the numbers from shifting as they tick;
                // the visible text is the accessible name, like the buttons here
                // that carry an explicit `accessibility_label` because they are
                // interactive.
                this.child(
                    div()
                        .w_full()
                        .truncate()
                        .text_xs()
                        .font_features(tabular_figures())
                        .text_color(palette.text_muted)
                        .child(line),
                )
            })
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

        let mut row =
            record_card(&palette, px(12.), px(6.))
                .min_w_0()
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
                        .when(
                            record.is_resumable()
                                && !record.id.starts_with("rename-")
                                && !record.id.starts_with("edit-"),
                            |this| {
                                this.child(
                                    Button::new(SharedString::from(format!(
                                        "transfers-record-retry-{}",
                                        record.id
                                    )))
                                    .xsmall()
                                    .icon(IconName::RefreshCw)
                                    .label("重试")
                                    .tooltip("重新打开复制确认弹窗，只复制未完成项目")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        (this.on_retry_record)(retry_record.clone(), window, cx);
                                    })),
                                )
                            },
                        ),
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
        let timeline = merge_transfer_timeline(&self.tasks, &self.history.records, self.filter);

        let filter_pills =
            h_flex()
                .items_center()
                .gap_1()
                .children(TransferFilter::ALL.into_iter().map(|mode| {
                    let selected = self.filter == mode;
                    Button::new(("transfers-filter", mode as usize))
                        .xsmall()
                        .when(selected, |b| b.primary())
                        .when(!selected, |b| b.ghost())
                        .label(mode.label())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.filter = mode;
                            cx.notify();
                        }))
                }));

        let mut unified_card = outlined_section_card(&palette).child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_2()
                .flex_wrap()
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
                                .child("全部传输记录"),
                        )
                        .when(active_count > 0, |this| {
                            this.child(status_badge(
                                format!("{active_count} 个进行中"),
                                BadgeTone::Accent,
                                cx,
                            ))
                        })
                        .when(interrupted_count > 0, |this| {
                            this.child(status_badge(
                                format!("{interrupted_count} 条中断"),
                                BadgeTone::Warning,
                                cx,
                            ))
                        }),
                )
                .child(
                    h_flex().items_center().gap_3().child(filter_pills).child(
                        div()
                            .text_xs()
                            .font_features(tabular_figures())
                            .text_color(palette.text_muted)
                            .child(SharedString::from(if resumable_count > 0 {
                                format!("共 {} 条 · {} 条可重试", timeline.len(), resumable_count)
                            } else {
                                format!("共 {} 条", timeline.len())
                            })),
                    ),
                ),
        );

        if let Some(error) = &self.history.load_error {
            unified_card = unified_card.child(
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
            unified_card = unified_card.child(
                Alert::warning(
                    "transfers-history-corrupt-lines",
                    format!("{}；其余记录仍可安全查看或重试。", details.join("，")),
                )
                .title("部分日志行已跳过"),
            );
        }

        if timeline.is_empty() {
            let (empty_title, empty_body) = match self.filter {
                TransferFilter::All => (
                    "暂无传输任务或历史记录",
                    "批准复制后，后台任务实时进度与持久化日志（transfers.jsonl）都会汇总在这里。",
                ),
                TransferFilter::Active => (
                    "当前没有进行中的传输",
                    "所有已完成或历史传输可通过切换到「全部」查看。",
                ),
                TransferFilter::FailedOrInterrupted => (
                    "没有失败或中断的任务",
                    "当前会话与本地日志中没有任何未完成的异常记录。",
                ),
            };
            unified_card = unified_card.child(empty_state(
                IconName::ListChecks,
                empty_title,
                Some(SharedString::from(empty_body)),
                cx,
            ));
        } else {
            let mut rows = v_flex().w_full().gap_2();
            let now = now_unix_secs();
            let mut last_day = None;
            for item in &timeline {
                let day = transfer_day(item.started_at(now), now);
                if last_day != Some(day) {
                    rows = rows.child(transfer_day_header(day, &palette));
                    last_day = Some(day);
                }
                let row = match item {
                    UnifiedTransferItem::Session(task) => self.render_session_task(task, cx),
                    UnifiedTransferItem::Journal(record) => self.render_journal_record(record, cx),
                };
                rows = rows.child(
                    v_flex()
                        .w_full()
                        .gap_1()
                        .child(row)
                        .child(transfer_ratio_bar(item, &palette)),
                );
            }
            unified_card = unified_card.child(rows);
            if self.filter == TransferFilter::All
                && self.history.records.len() > MAX_VISIBLE_RECORDS
            {
                unified_card = unified_card.child(
                    div()
                        .text_xs()
                        .font_features(tabular_figures())
                        .text_color(palette.text_subtle)
                        .child(SharedString::from(format!(
                            "历史记录最多展示最近 {} 条，日志共 {} 条。",
                            MAX_VISIBLE_RECORDS,
                            self.history.records.len()
                        ))),
                );
            }
        }

        if let Some(path) = &self.history.journal_path {
            unified_card = unified_card.child(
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
                    .child(SharedString::from(format!("持久化日志：{path}"))),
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
                                    .child("传输与历史"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(palette.text_muted)
                                    .child("只复制不覆盖、不删除；跨重启记录按任务编号自动去重合并展示，重试始终需重新确认。"),
                            ),
                    )
                    .child(unified_card),
            )
    }
}

#[cfg(test)]
mod tests {
    // Explicit imports only: GPUI's `test` macro must never shadow `#[test]`.
    use super::{
        TransferDay, TransferFilter, TransferHistory, UnifiedTransferItem, counts_label,
        merge_transfer_timeline, paths_label, progress_segments, record_age_label,
        retry_preview_items, transfer_day,
    };
    use crate::services::transfer_service::{TaskSnapshot, TaskState, TransferCapabilities};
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
    fn a_folder_root_never_reads_as_one_pending_file() {
        let source = CloudPath::parse("drive:").unwrap();
        let destination = CloudPath::parse("backup:").unwrap();
        // The journal records the picked root only; two files were confirmed
        // before the process died.
        let roots = vec![("olyvo-bench".to_owned(), true)];
        let checkpoints: Vec<JournalEvent> = ["olyvo-bench/a.txt", "olyvo-bench/b.txt"]
            .iter()
            .enumerate()
            .map(|(index, path)| JournalEvent::ItemFinished {
                id: "run-1".to_owned(),
                at: 1_700_000_010 + index as u64,
                path: (*path).to_owned(),
                status: CopyItemStatus::Copied,
                verification: olyvo_domain::VerificationLevel::Size,
            })
            .collect();
        let mut events = vec![JournalEvent::started(
            "run-1",
            1_700_000_000,
            &source,
            &destination,
            &roots,
        )];
        events.extend(checkpoints);
        let mut records = fold_journal(events);
        let record = records.remove(0);

        let label = counts_label(&record);
        assert!(
            label.contains("已确认文件 2 个"),
            "copied files must be counted from checkpoints: {label}"
        );
        assert!(
            label.contains("文件夹根 1 个"),
            "the folder root must be named as such: {label}"
        );
        assert!(
            !label.contains("待处理 1"),
            "a folder root must never read as one pending file: {label}"
        );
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

    #[test]
    fn transfer_day_groups_across_midnight_and_year_boundaries() {
        let now = 1_767_240_000; // 2026-01-01 12:00 Asia/Shanghai
        assert_eq!(transfer_day(1_767_196_800, now), TransferDay::Today);
        assert_eq!(transfer_day(1_767_196_799, now), TransferDay::Yesterday);
        assert_eq!(transfer_day(1_767_110_340, now), TransferDay::Earlier);
    }

    #[test]
    fn transfer_ratio_segments_are_normalized_and_empty_without_evidence() {
        let segments = progress_segments(2, 1, 1);
        assert!((segments.iter().sum::<f32>() - 1.0).abs() < f32::EPSILON);
        assert_eq!(segments, [0.5, 0.25, 0.25]);
        assert_eq!(progress_segments(0, 0, 0), [0.0; 3]);
    }

    #[test]
    fn merge_transfer_timeline_deduplicates_session_runs_from_journal_history() {
        let mut r1 = record_with(
            TransferState::Completed,
            &[CopyItemStatus::Copied],
            Vec::new(),
        );
        r1.id = "run-live".to_owned();
        let mut r2 = record_with(TransferState::Failed, &[CopyItemStatus::Failed], Vec::new());
        r2.id = "run-old-failed".to_owned();

        let live_task = TaskSnapshot {
            id: 1,
            run_id: "run-live".to_owned(),
            source: CloudPath::parse("drive:Projects").unwrap(),
            destination: CloudPath::parse("backup:Projects").unwrap(),
            state: TaskState::Completed,
            queue_position: None,
            phase: None,
            files_total: 1,
            dirs_total: 0,
            copied: 1,
            skipped: 0,
            failed: 0,
            pending: 0,
            bytes_total: Some(128),
            bytes_copied: Some(128),
            progress: None,
            current_item: None,
            cancelling: false,
            elapsed_secs: 1,
            issues: Vec::new(),
            journal_error: None,
            checkpoint_failures: 0,
            verification: olyvo_domain::VerificationLevel::None,
            capabilities: TransferCapabilities::default(),
            bandwidth_limit: crate::infra::settings::TransferBandwidthLimit::Unlimited,
            roots: Vec::new(),
            receipt: None,
            cancel_reap_ms: None,
        };

        let tasks = [live_task];
        let records = [r1, r2];
        let all = merge_transfer_timeline(&tasks, &records, TransferFilter::All);
        assert_eq!(all.len(), 2);
        assert!(matches!(all[0], UnifiedTransferItem::Session(_)));
        assert!(matches!(all[1], UnifiedTransferItem::Journal(rec) if rec.id == "run-old-failed"));

        let failed_only =
            merge_transfer_timeline(&tasks, &records, TransferFilter::FailedOrInterrupted);
        assert_eq!(failed_only.len(), 1);
        assert!(matches!(
            failed_only[0],
            UnifiedTransferItem::Journal(rec) if rec.id == "run-old-failed"
        ));
    }
}
