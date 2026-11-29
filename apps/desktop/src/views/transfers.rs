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

use crate::models::feedback::{cause_explanation, cause_label, receipt_failure, summary_label};
use crate::services::transfer_service::{TaskId, TaskSnapshot, TaskState};
use crate::theme::palette::{Palette, empty_state, tabular_figures};
use crate::views::components::{
    BadgeTone, outlined_section_card, record_card, record_row_card, status_badge,
};
use crate::views::transfers_insights::{TransferInsights, fold_transfer_insights};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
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

/// Chinese status label for a durable journal record.
///
/// Palette-free so the keyword filter can search the exact word the row shows
/// without a theme lookup.
pub(crate) fn record_state_label(state: CopyRecordState) -> &'static str {
    match state {
        CopyRecordState::Completed => "已完成",
        CopyRecordState::Failed => "未完成",
        CopyRecordState::Cancelled => "已取消",
        CopyRecordState::Interrupted => "已中断",
    }
}

/// Icon, WCAG-compliant palette color, and Chinese label for a `CopyRecordState`.
pub(crate) fn record_state_presentation(
    state: CopyRecordState,
    palette: &Palette,
) -> (IconName, Hsla, &'static str) {
    let (icon, color) = match state {
        CopyRecordState::Completed => (IconName::CircleCheck, palette.success),
        CopyRecordState::Failed => (IconName::CircleX, palette.danger),
        CopyRecordState::Cancelled => (IconName::CircleMinus, palette.amber),
        CopyRecordState::Interrupted => (IconName::CircleDashed, palette.amber),
    };
    (icon, color, record_state_label(state))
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

/// Lowercased search text for one timeline row.
///
/// Built only from data already in memory: the source and destination paths,
/// the status word the row displays, and — for a run with a typed failure — the
/// failure cause. Volatile fields (elapsed seconds, live progress, current item)
/// are excluded so the filter result cannot flicker between frames, and nothing
/// here reads the journal file, the catalog or the network.
pub(crate) fn transfer_search_text(item: &UnifiedTransferItem<'_>) -> String {
    let mut haystack = String::new();
    match item {
        UnifiedTransferItem::Session(task) => {
            haystack.push_str(&task.source.to_string());
            haystack.push(' ');
            haystack.push_str(&task.destination.to_string());
            haystack.push(' ');
            haystack.push_str(task.state.label());
            if let Some(cause) = task
                .receipt()
                .and_then(|receipt| receipt.error_template())
                .map(|template| template.cause)
            {
                haystack.push(' ');
                haystack.push_str(cause_label(cause));
                haystack.push(' ');
                haystack.push_str(cause.token());
                haystack.push(' ');
                haystack.push_str(cause_explanation(cause));
            }
        }
        UnifiedTransferItem::Journal(record) => {
            haystack.push_str(&record.source.to_string());
            haystack.push(' ');
            haystack.push_str(&record.destination.to_string());
            haystack.push(' ');
            haystack.push_str(record_state_label(record.state));
            // The journal never stores a typed cause; the paths whose
            // verification failed are the only failure evidence it has.
            for issue in &record.verification_issues {
                haystack.push(' ');
                haystack.push_str(issue);
            }
        }
    }
    haystack.to_lowercase()
}

/// True when `keyword` matches one timeline row's source, destination, status
/// or failure reason. An empty or whitespace-only keyword matches everything;
/// matching is case-insensitive and performs no I/O.
///
/// Test-only by design (V9-1A): `merge_transfer_timeline` narrows the keyword
/// once and reuses the lowercased needle for every row, so it inlines the same
/// predicate instead of paying a per-row trim/lowercase through this helper.
#[cfg(test)]
pub(crate) fn transfer_item_matches(item: &UnifiedTransferItem<'_>, keyword: &str) -> bool {
    let needle = keyword.trim().to_lowercase();
    needle.is_empty() || transfer_search_text(item).contains(&needle)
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

/// Merges live session runs and durable journal records into one newest-first
/// timeline, keeping only rows that satisfy `filter` and `keyword`.
///
/// The keyword is narrowed over in-memory fields only, so typing re-renders from
/// data the view already holds. Journal rows are still capped at
/// [`MAX_VISIBLE_RECORDS`] *after* they match, so a keyword never silently
/// truncates the matches it found.
pub(crate) fn merge_transfer_timeline<'a>(
    tasks: &'a [TaskSnapshot],
    records: &'a [CopyRecord],
    filter: TransferFilter,
    keyword: &str,
) -> Vec<UnifiedTransferItem<'a>> {
    let needle = keyword.trim().to_lowercase();
    let matches_keyword = |item: &UnifiedTransferItem<'a>| {
        needle.is_empty() || transfer_search_text(item).contains(&needle)
    };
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
        let item = UnifiedTransferItem::Session(task);
        if include && matches_keyword(&item) {
            out.push(item);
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
        let item = UnifiedTransferItem::Journal(record);
        if include && matches_keyword(&item) {
            out.push(item);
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

/// Shell callbacks the transfers view routes back into the app.
pub(crate) struct TransferHandlers {
    pub(crate) cancel: TransferCancelHandler,
    pub(crate) prioritize: TransferPrioritizeHandler,
    pub(crate) retry_task: TransferRetryTaskHandler,
    pub(crate) retry_failed_task: TransferRetryFailedTaskHandler,
    pub(crate) open_receipt: TransferOpenReceiptHandler,
    pub(crate) retry_record: TransferRetryRecordHandler,
}

/// Cached workspace view combining live session transfer runs and durable
/// `transfers.jsonl` history into one chronological timeline.
pub(crate) struct TransfersView {
    tasks: Vec<TaskSnapshot>,
    history: TransferHistory,
    filter: TransferFilter,
    /// Current keyword filter text, mirroring the input's value.
    keyword: String,
    keyword_input: Entity<InputState>,
    handlers: TransferHandlers,
    _subscriptions: Vec<Subscription>,
}

impl TransfersView {
    pub(crate) fn new(
        handlers: TransferHandlers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let keyword_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("过滤来源、目标、状态或失败原因"));
        let subscription = cx.subscribe_in(
            &keyword_input,
            window,
            |this, input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.keyword = input.read(cx).value().to_string();
                    cx.notify();
                }
            },
        );
        Self {
            tasks: Vec::new(),
            history: TransferHistory::default(),
            filter: TransferFilter::All,
            keyword: String::new(),
            keyword_input,
            handlers,
            _subscriptions: vec![subscription],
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

    /// Compact cumulative summary folded from the timeline already in memory.
    ///
    /// The problem count is the control itself: one click narrows the timeline
    /// to failed / interrupted / cancelled runs, so triage starts without
    /// opening the journal, the catalog or the network.
    fn render_insights_bar(&self, insights: &TransferInsights, cx: &mut Context<Self>) -> Div {
        let palette = Palette::current(cx);
        let problems_button = Button::new("transfers-insights-problems")
            .xsmall()
            .when(insights.has_unfinished_items(), |button| button.danger())
            .when(!insights.has_unfinished_items(), |button| button.ghost())
            .label(insights.problems_label())
            .tooltip(if insights.has_unfinished_items() {
                format!(
                    "{}；点击只看失败 / 中断 / 取消的记录",
                    insights.summary_label()
                )
            } else {
                format!("{}；当前没有待处理或失败的对象", insights.summary_label())
            })
            .accessibility_label(format!(
                "{}，切换到失败 / 中断筛选",
                insights.problems_label()
            ))
            .on_click(cx.listener(|this, _, _, cx| {
                this.filter = TransferFilter::FailedOrInterrupted;
                cx.notify();
            }));

        record_row_card(&palette, px(10.))
            .child(
                Icon::new(IconName::Sigma)
                    .small()
                    .text_color(palette.accent_text),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .font_features(tabular_figures())
                    .text_color(palette.text_muted)
                    .child(SharedString::from(insights.headline_label())),
            )
            .child(problems_button)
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
                    (this.handlers.cancel)(id, cx);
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
                            (this.handlers.prioritize)(id, cx);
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
                            (this.handlers.retry_failed_task)(id, window, cx);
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
                            (this.handlers.retry_task)(id, window, cx);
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
                        (this.handlers.open_receipt)(receipt_snapshot.clone(), window, cx);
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
                                        (this.handlers.retry_record)(
                                            retry_record.clone(),
                                            window,
                                            cx,
                                        );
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
        let keyword = self.keyword.clone();
        let timeline =
            merge_transfer_timeline(&self.tasks, &self.history.records, self.filter, &keyword);
        // V9-3B: cumulative summary of every run this view already holds. Folded
        // here, from memory only, so the bar never adds a journal or backend read.
        let insights = fold_transfer_insights(&self.tasks, &self.history.records);
        let insights_bar = (insights.runs > 0).then(|| self.render_insights_bar(&insights, cx));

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

        // In-memory keyword filter: the input only writes `self.keyword`, and the
        // timeline is narrowed from snapshots the view already owns.
        let keyword_input = div().w(px(240.)).child(
            Input::new(&self.keyword_input)
                .xsmall()
                .cleanable(true)
                .prefix(
                    Icon::new(IconName::Search)
                        .xsmall()
                        .text_color(palette.text_muted),
                ),
        );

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
                    h_flex()
                        .items_center()
                        .gap_3()
                        .flex_wrap()
                        .child(filter_pills)
                        .child(keyword_input)
                        .child(
                            div()
                                .text_xs()
                                .font_features(tabular_figures())
                                .text_color(palette.text_muted)
                                .child(SharedString::from(if resumable_count > 0 {
                                    format!(
                                        "共 {} 条 · {} 条可重试",
                                        timeline.len(),
                                        resumable_count
                                    )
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
            let (empty_title, empty_body) = if keyword.trim().is_empty() {
                match self.filter {
                    TransferFilter::All => (
                        "暂无传输任务或历史记录",
                        SharedString::from(
                            "批准复制后，后台任务实时进度与持久化日志（transfers.jsonl）都会汇总在这里。",
                        ),
                    ),
                    TransferFilter::Active => (
                        "当前没有进行中的传输",
                        SharedString::from("所有已完成或历史传输可通过切换到「全部」查看。"),
                    ),
                    TransferFilter::FailedOrInterrupted => (
                        "没有失败或中断的任务",
                        SharedString::from("当前会话与本地日志中没有任何未完成的异常记录。"),
                    ),
                }
            } else {
                // Naming the keyword, not silently showing an empty list, so the
                // user knows the timeline is filtered rather than empty.
                (
                    "没有匹配的传输记录",
                    SharedString::from(format!(
                        "来源、目标、状态或失败原因都不含「{}」；清空关键词即可恢复完整时间线。",
                        keyword.trim()
                    )),
                )
            };
            unified_card = unified_card.child(empty_state(
                IconName::ListChecks,
                empty_title,
                Some(empty_body),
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
            // The cap note only describes the unfiltered timeline: a keyword
            // match list is already what the user asked for.
            if self.filter == TransferFilter::All
                && keyword.trim().is_empty()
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
                    .when_some(insights_bar, |this, bar| this.child(bar))
                    .child(unified_card),
            )
    }
}

#[cfg(test)]
#[path = "transfers_tests.rs"]
mod tests;
