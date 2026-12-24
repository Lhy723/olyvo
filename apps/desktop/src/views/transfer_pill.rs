//! Transfer status trigger and popover (`views/transfer_pill.rs`, Task 9 / spec §5.3.8).
//!
//! The trigger is a compact icon-only button in the bottom `StatusBarView`
//! ([`PillTriggerModel`]); clicking it opens a `380px` message/task list card
//! anchored above the status bar:
//! - Hidden automatically when idle and there are no active, unseen, or
//!   interrupted journal tasks (`should_show_pill`).
//! - The trigger shows a spinner while a task runs, a state-colored icon
//!   otherwise, and a numeric badge for interrupted or unseen task counts.
//! - Expanded card entrance fades over `micro_transition()` (`135ms` ease-out),
//!   collapsing to a single frame under Reduce Motion.
//! - Surfacing startup `Interrupted` journal runs in amber on first paint so
//!   crashed transfers are never hidden silently.
//! - Progress bar caps at `99%` (`display_progress_percent`) while running,
//!   verifying, or cancelling, returning `100` ONLY after terminal verified
//!   completion.
//! - Cancellation shows `"正在取消…"` until the adapter confirms the child
//!   process has been killed and reaped (`TaskState::Cancelled` -> `"已取消"`).

use crate::infra::settings::MotionPreference;
use crate::motion::{effective_reduce_motion, micro_transition};
use crate::services::transfer_service::{TaskId, TaskSnapshot, TaskState};
use crate::theme::palette::{DOCK_MAX_HEIGHT, Palette, tabular_figures};
use gpui_kit::assets::IconName;
use gpui_kit::base::TransitionState;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_transfer::TransferPhase;
use std::rc::Rc;

const EXPANDED_WIDTH: Pixels = px(380.);

/// Side of the icon-only trigger button mounted in the `28px` status bar.
pub(crate) const TRIGGER_SIZE: Pixels = px(24.);

pub(crate) type PillCancelHandler = Rc<dyn Fn(TaskId, &mut App)>;
pub(crate) type PillRetryTaskHandler = Rc<dyn Fn(TaskId, &mut Window, &mut App)>;
pub(crate) type PillOpenReceiptHandler = Rc<dyn Fn(TaskSnapshot, &mut Window, &mut App)>;
pub(crate) type PillOpenHistoryHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// Determines whether the status-bar transfer trigger should be visible.
///
/// Hidden when idle (`tasks` has no running runs and no unseen terminal runs)
/// and either `interrupted_journal_count == 0` or `dismissed` is true for idle
/// startup alerts. An active running task ALWAYS shows the trigger.
pub(crate) fn should_show_pill(
    tasks: &[TaskSnapshot],
    interrupted_journal_count: usize,
    dismissed: bool,
) -> bool {
    if tasks.iter().any(TaskSnapshot::is_running) {
        return true;
    }
    if dismissed {
        return false;
    }
    !tasks.is_empty() || interrupted_journal_count > 0
}

/// Semantic color of the compact status-bar transfer trigger.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PillTriggerTone {
    Accent,
    Amber,
    Danger,
    Success,
}

/// Pure snapshot the status bar needs to render the compact transfer trigger.
///
/// `None` (from [`pill_trigger_model`]) means the trigger is hidden, matching
/// [`should_show_pill`] so the status bar never shows a populated icon while
/// idle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PillTriggerModel {
    /// Show a spinner instead of the static icon.
    pub running: bool,
    pub tone: PillTriggerTone,
    /// Numeric badge: interrupted startup runs, multiple running tasks, or
    /// unseen terminal tasks.
    pub badge: Option<usize>,
    pub badge_tone: PillTriggerTone,
    /// Whether the message/task list popover is open.
    pub expanded: bool,
    pub tooltip: SharedString,
    pub accessibility_label: SharedString,
}

/// Next expanded state after the status-bar trigger or the card's collapse
/// button is clicked.
pub(crate) fn toggled_expansion(expanded: bool) -> bool {
    !expanded
}

/// Builds the compact trigger snapshot from the same visibility rules as the
/// expanded card. Returns `None` while the trigger must stay hidden.
pub(crate) fn pill_trigger_model(
    tasks: &[TaskSnapshot],
    interrupted_journal_count: usize,
    dismissed: bool,
    expanded: bool,
) -> Option<PillTriggerModel> {
    if !should_show_pill(tasks, interrupted_journal_count, dismissed) {
        return None;
    }
    let running_count = tasks.iter().filter(|task| task.is_running()).count();
    let running = running_count > 0;
    let has_failed = tasks.iter().any(|task| task.state == TaskState::Failed);
    let tone = if running {
        PillTriggerTone::Accent
    } else if interrupted_journal_count > 0 {
        PillTriggerTone::Amber
    } else if has_failed {
        PillTriggerTone::Danger
    } else {
        PillTriggerTone::Success
    };
    let badge = if interrupted_journal_count > 0 {
        Some(interrupted_journal_count)
    } else if running_count > 1 {
        Some(running_count)
    } else if !running && !tasks.is_empty() {
        Some(tasks.len())
    } else {
        None
    };
    let badge_tone = if interrupted_journal_count > 0 {
        PillTriggerTone::Amber
    } else {
        tone
    };
    let summary = summary_text_for(tasks, interrupted_journal_count);
    // The badge is a separate signal from the running/last-task summary, so
    // spell out what it counts whenever the summary does not already say it.
    // Combined states (running + interrupted, multiple unseen terminal tasks)
    // must name both the summary and the badge count to hover and screen
    // readers, not leave the badge unexplained.
    let badge_detail = if interrupted_journal_count > 0 {
        Some(format!("{interrupted_journal_count} 个上次中断任务待处理"))
    } else if running_count > 1 {
        Some(format!("{running_count} 个后台传输"))
    } else if !running && !tasks.is_empty() {
        Some(format!("{} 个任务", tasks.len()))
    } else {
        None
    };
    let summary_text: &str = summary.as_ref();
    let detail_text = match badge_detail {
        Some(detail) if !summary_text.contains(&detail) => format!("{summary_text} · {detail}"),
        _ => summary_text.to_owned(),
    };
    let action = if expanded { "收起" } else { "展开" };
    let expanded_state = if expanded {
        "已展开，点击收起"
    } else {
        "点击展开任务列表"
    };
    Some(PillTriggerModel {
        running,
        tone,
        badge,
        badge_tone,
        expanded,
        tooltip: SharedString::from(format!("{detail_text} · 点击{action}")),
        accessibility_label: SharedString::from(format!(
            "后台传输：{detail_text}，{expanded_state}"
        )),
    })
}

fn summary_text_for(tasks: &[TaskSnapshot], interrupted_journal_count: usize) -> SharedString {
    let running: Vec<&TaskSnapshot> = tasks.iter().filter(|t| t.is_running()).collect();
    if let Some(first) = running.first() {
        let chip = status_chip_label_for_task(first);
        let pct = display_progress_percent(first)
            .map(|p| format!(" {p}%"))
            .unwrap_or_default();
        if running.len() > 1 {
            return SharedString::from(format!("{chip}{pct} · 共 {} 个后台传输", running.len()));
        }
        // Live throughput of the one running task: the measured rate, and an
        // ETA only when rclone estimated one. With several running tasks the
        // numbers are omitted, because they would belong to an unnamed one.
        let live = first
            .progress
            .map(|progress| {
                let mut parts = vec![
                    crate::views::format::transfer_speed_label(progress.speed_bps).to_string(),
                ];
                if let Some(eta) = crate::views::format::transfer_eta_label(progress.eta_secs) {
                    parts.push(eta.to_string());
                }
                format!(" · {}", parts.join(" · "))
            })
            .unwrap_or_default();
        return SharedString::from(format!(
            "{chip}{pct}{live} · {} · {}",
            first.progress_label(),
            first.bandwidth_label()
        ));
    }

    if interrupted_journal_count > 0 {
        return SharedString::from(format!("{interrupted_journal_count} 个上次中断任务待处理"));
    }

    if let Some(latest) = tasks.last() {
        return SharedString::from(format!(
            "{} · {}",
            status_chip_label_for_task(latest),
            latest.progress_label()
        ));
    }

    SharedString::from("传输空闲")
}

/// Computes an honest integer percentage `[0, 100]` for a task's progress bar.
///
/// Honesty rule (spec §5.3.8):
/// - While running, verifying, or cancelling, percentage is strictly capped at
///   `99` even if item counts or copied bytes equal 100%, so the UI never
///   claims completion before verification settles.
/// - Returns `Some(100)` ONLY on `TaskState::Completed` when the run finished
///   all items cleanly.
/// - Incomplete failed/cancelled runs return their actual unfinished fraction
///   capped at `99` (never `100`).
pub(crate) fn display_progress_percent(task: &TaskSnapshot) -> Option<u8> {
    if task.cancelling && task.is_running() {
        return raw_progress_percent(task).map(|p| p.min(99));
    }
    match task.state {
        TaskState::Queued => None,
        TaskState::Running => raw_progress_percent(task).map(|p| p.min(99)),
        TaskState::Completed => {
            if task.failed == 0 && task.pending == 0 {
                Some(100)
            } else {
                raw_progress_percent(task).map(|p| p.min(99))
            }
        }
        TaskState::Failed | TaskState::Cancelled => raw_progress_percent(task).map(|p| p.min(99)),
    }
}

fn raw_progress_percent(task: &TaskSnapshot) -> Option<u8> {
    if let (Some(copied), Some(total)) = (task.bytes_copied, task.bytes_total)
        && total > 0
    {
        let pct = ((copied as u128 * 100) / total as u128).min(100) as u8;
        return Some(pct);
    }
    let total_items = task.total();
    if total_items > 0 {
        let pct = ((task.done() as u128 * 100) / total_items as u128).min(100) as u8;
        return Some(pct);
    }
    None
}

/// Maps `TaskState` and the explicit `cancelling` flag to the status chip label.
/// `TaskState::Running` with `cancelling == true` ALWAYS renders `"正在取消…"`
/// until child kill+reap confirms `TaskState::Cancelled` -> `"已取消"`.
pub(crate) fn status_chip_label_for_task(task: &TaskSnapshot) -> &'static str {
    if task.is_running() && task.cancelling {
        return "正在取消…";
    }
    if task.is_running() && task.phase == Some(TransferPhase::Verifying) {
        return "校验中…";
    }
    status_chip_label(task.state)
}

/// Maps a [`TaskState`] directly to its status chip label.
pub(crate) fn status_chip_label(state: TaskState) -> &'static str {
    match state {
        TaskState::Queued => "排队中",
        TaskState::Running => "进行中",
        TaskState::Completed => "已完成",
        TaskState::Failed => "未完成",
        TaskState::Cancelled => "已取消",
    }
}

/// Status-bar transfer trigger state and its anchored `380px` task-list popover.
pub(crate) struct TransferPillView {
    tasks: Vec<TaskSnapshot>,
    interrupted_journal_count: usize,
    expanded: bool,
    dismissed: bool,
    motion_pref: MotionPreference,
    /// Expand/collapse phase, owned by the view rather than keyed to the mounted
    /// popover card: the status-bar trigger stays mounted while the card mounts
    /// and unmounts, so the phase lives here to make expansion fade in over
    /// `micro_transition` (immediately under Reduce Motion) and collapse cleanly.
    expand_transition: TransitionState<f32>,
    on_cancel: PillCancelHandler,
    on_retry_task: PillRetryTaskHandler,
    on_open_receipt: PillOpenReceiptHandler,
    on_open_history: PillOpenHistoryHandler,
}

impl TransferPillView {
    pub(crate) fn new(
        on_cancel: PillCancelHandler,
        on_retry_task: PillRetryTaskHandler,
        on_open_receipt: PillOpenReceiptHandler,
        on_open_history: PillOpenHistoryHandler,
    ) -> Self {
        Self {
            tasks: Vec::new(),
            interrupted_journal_count: 0,
            expanded: false,
            dismissed: false,
            motion_pref: MotionPreference::System,
            expand_transition: TransitionState::default(),
            on_cancel,
            on_retry_task,
            on_open_receipt,
            on_open_history,
        }
    }

    pub(crate) fn set_motion_pref(&mut self, pref: MotionPreference, cx: &mut Context<Self>) {
        self.motion_pref = pref;
        cx.notify();
    }

    /// Synchronizes latest task snapshots and startup interrupted journal count.
    /// Automatically un-dismisses when a new active task starts or a new
    /// interrupted run appears.
    pub(crate) fn sync(
        &mut self,
        tasks: Vec<TaskSnapshot>,
        interrupted_journal_count: usize,
        cx: &mut Context<Self>,
    ) {
        let had_active = self.tasks.iter().any(TaskSnapshot::is_running);
        let has_active = tasks.iter().any(TaskSnapshot::is_running);
        if (!had_active && has_active)
            || tasks.len() > self.tasks.len()
            || interrupted_journal_count > self.interrupted_journal_count
        {
            self.dismissed = false;
        }
        self.tasks = tasks;
        self.interrupted_journal_count = interrupted_journal_count;
        cx.notify();
    }

    pub(crate) fn is_visible(&self) -> bool {
        should_show_pill(&self.tasks, self.interrupted_journal_count, self.dismissed)
    }

    pub(crate) fn set_expanded(&mut self, expanded: bool, cx: &mut Context<Self>) {
        self.expanded = expanded;
        cx.notify();
    }

    pub(crate) fn toggle_expanded(&mut self, cx: &mut Context<Self>) {
        self.set_expanded(toggled_expansion(self.expanded), cx);
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.dismissed = true;
        self.expanded = false;
        cx.notify();
    }

    /// Snapshot for the compact status-bar trigger, `None` when hidden.
    pub(crate) fn trigger_model(&self) -> Option<PillTriggerModel> {
        pill_trigger_model(
            &self.tasks,
            self.interrupted_journal_count,
            self.dismissed,
            self.expanded,
        )
    }

    fn render_progress_bar(&self, task: &TaskSnapshot, palette: &Palette) -> Option<Div> {
        let pct = display_progress_percent(task)?;
        let bar_color = match task.state {
            TaskState::Queued => palette.amber,
            TaskState::Running if task.cancelling => palette.amber,
            TaskState::Running => palette.accent,
            TaskState::Completed => palette.success,
            TaskState::Failed => palette.danger,
            TaskState::Cancelled => palette.amber,
        };
        Some(
            div()
                .w_full()
                .h(px(4.))
                .rounded_full()
                .bg(palette.border)
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(relative(f32::from(pct) / 100.0))
                        .rounded_full()
                        .bg(bar_color),
                ),
        )
    }

    fn render_task_card_row(&self, task: &TaskSnapshot, cx: &mut Context<Self>) -> Div {
        let palette = Palette::current(cx);
        let theme = cx.theme();
        let chip = status_chip_label_for_task(task);
        let chip_color = if task.is_running() && task.cancelling {
            palette.amber
        } else {
            match task.state {
                TaskState::Queued => palette.amber,
                TaskState::Running => palette.accent_text,
                TaskState::Completed => palette.success,
                TaskState::Failed => palette.danger,
                TaskState::Cancelled => palette.amber,
            }
        };
        let id = task.id;
        let pct_label = display_progress_percent(task)
            .map(|p| format!("{p}%"))
            .unwrap_or_default();

        let mut actions = h_flex().flex_shrink_0().items_center().gap_1();
        if task.is_running() || task.is_queued() {
            let mut cancel_btn = Button::new(SharedString::from(format!("pill-cancel-{id}")))
                .danger()
                .xsmall()
                .icon(IconName::X)
                .label(if task.cancelling {
                    "正在取消…"
                } else if task.is_queued() {
                    "取消排队"
                } else {
                    "取消"
                })
                .accessibility_label(if task.cancelling {
                    format!("正在取消传输 {id}")
                } else if task.is_queued() {
                    format!("取消排队任务 {id}")
                } else {
                    format!("取消传输 {id}")
                })
                .disabled(task.cancelling);
            if !task.cancelling {
                cancel_btn = cancel_btn.on_click(cx.listener(move |this, _, _, cx| {
                    (this.on_cancel)(id, cx);
                }));
            }
            actions = actions.child(cancel_btn);
        } else {
            if task.retry_affordance() {
                actions = actions.child(
                    Button::new(SharedString::from(format!("pill-retry-{id}")))
                        .ghost()
                        .xsmall()
                        .icon(IconName::RefreshCw)
                        .label("重试")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            (this.on_retry_task)(id, window, cx);
                        })),
                );
            }
            let receipt_snapshot = task.clone();
            actions = actions.child(
                Button::new(SharedString::from(format!("pill-receipt-{id}")))
                    .ghost()
                    .xsmall()
                    .icon(IconName::File)
                    .label("回执")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        (this.on_open_receipt)(receipt_snapshot.clone(), window, cx);
                    })),
            );
        }

        let mut row = v_flex()
            .w_full()
            .min_w_0()
            .gap_1p5()
            .p_2p5()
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
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .font_semibold()
                            .text_color(chip_color)
                            .child(chip),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(theme.mono_font_family.clone())
                            .text_xs()
                            .text_color(palette.text)
                            .child(SharedString::from(format!(
                                "{} → {}",
                                task.source, task.destination
                            ))),
                    )
                    .child(actions),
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
                    .child(SharedString::from(format!(
                        "{} · {} · {}s · {}",
                        task.progress_label(),
                        task.bytes_label(),
                        task.elapsed_secs,
                        task.bandwidth_label()
                    )))
                    .when(!pct_label.is_empty(), |this| {
                        this.child(SharedString::from(pct_label))
                    }),
            );

        if task.is_running()
            && let Some(progress) = task.progress
        {
            // One compact line from numbers the copy child actually printed.
            // Tabular figures keep the widths stable while they tick; the text
            // itself is the accessible name, matching the dismiss/cancel buttons
            // that carry an explicit label because they are interactive.
            row = row.child(
                div()
                    .w_full()
                    .truncate()
                    .text_xs()
                    .font_features(tabular_figures())
                    .text_color(palette.text_muted)
                    .child(crate::views::format::transfer_progress_label(&progress)),
            );
        }

        if let Some(bar) = self.render_progress_bar(task, &palette) {
            row = row.child(bar);
        }
        row
    }

    fn render_expanded_card(&self, expansion: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::current(cx);
        let has_running = self.tasks.iter().any(TaskSnapshot::is_running);

        let card = v_flex()
            .id("transfer-pill-expanded")
            .w(EXPANDED_WIDTH)
            .max_h(DOCK_MAX_HEIGHT)
            .rounded(px(12.))
            .border_1()
            .border_color(palette.border_strong)
            .bg(palette.card_bg)
            .overflow_hidden()
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(palette.border)
                    .bg(palette.elevated_bg)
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
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(palette.text)
                                    .child("后台传输任务"),
                            ),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1()
                            .child(
                                Button::new("pill-open-history")
                                    .ghost()
                                    .xsmall()
                                    .label("全部记录")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        (this.on_open_history)(window, cx);
                                    })),
                            )
                            .when(!has_running, |this| {
                                this.child(
                                    Button::new("pill-dismiss")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::X)
                                        .tooltip("收起并隐藏空闲提示")
                                        .accessibility_label("关闭后台传输提示")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.dismiss(cx);
                                        })),
                                )
                            })
                            .child(
                                Button::new("pill-collapse")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::ChevronDown)
                                    .tooltip("收起任务列表")
                                    .accessibility_label("收起后台传输任务列表")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.toggle_expanded(cx);
                                    })),
                            ),
                    ),
            );

        let mut body: Stateful<Div> = v_flex()
            .id("transfer-pill-body")
            .w_full()
            .flex_1()
            .min_h_0()
            .gap_2()
            .p_3()
            .overflow_y_scroll();

        if self.interrupted_journal_count > 0 {
            // Amber stays a small accent: a neutral surface with a 3px left
            // bar, a warning icon and amber copy keep the severity honest
            // without turning the row into a solid warning block.
            body = body.child(
                h_flex()
                    .w_full()
                    .items_stretch()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(palette.border)
                    .bg(palette.elevated_bg)
                    .overflow_hidden()
                    .child(div().w(px(3.)).flex_shrink_0().bg(palette.amber))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .px_2p5()
                            .py_2()
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        // Small amber-tinted chip: the icon is
                                        // the only amber surface left, so the
                                        // warning reads at a glance without a
                                        // solid block of color.
                                        h_flex()
                                            .flex_shrink_0()
                                            .items_center()
                                            .justify_center()
                                            .w(px(18.))
                                            .h(px(18.))
                                            .rounded(px(5.))
                                            .bg(palette.amber_surface())
                                            .child(
                                                Icon::new(IconName::TriangleAlert)
                                                    .xsmall()
                                                    .text_color(palette.amber),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_xs()
                                            .text_color(palette.amber)
                                            .child(SharedString::from(format!(
                                                "{} 个上次未完成的复制任务；重试会跳过同名文件。",
                                                self.interrupted_journal_count
                                            ))),
                                    ),
                            )
                            .child(
                                Button::new("pill-view-interrupted")
                                    .xsmall()
                                    .label("查看")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        (this.on_open_history)(window, cx);
                                    })),
                            ),
                    ),
            );
        }

        for task in self.tasks.iter().rev() {
            body = body.child(self.render_task_card_row(task, cx));
        }

        card.child(body)
            .opacity(expansion)
            .mt(px((1.0 - expansion) * 12.0))
            .into_any_element()
    }
}

impl Render for TransferPillView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let reduce_motion = effective_reduce_motion(self.motion_pref, cx.reduce_motion());
        // Sampled before the visibility check so the phase keeps tracking while the
        // popover is dismissed. Under Reduce Motion the policy is zero-length, so
        // this settles on the target in the frame the state flips.
        let expansion = self
            .expand_transition
            .sample(
                if self.expanded { 1.0 } else { 0.0 },
                micro_transition(reduce_motion),
                window,
                cx,
            )
            .value;

        if !self.is_visible() || !self.expanded {
            return div().id("transfer-pill-hidden").into_any_element();
        }

        self.render_expanded_card(expansion, cx).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    // Explicit imports only: GPUI's `test` macro must never shadow `#[test]`.
    use super::{
        PillTriggerTone, display_progress_percent, pill_trigger_model, should_show_pill,
        status_chip_label, status_chip_label_for_task, toggled_expansion,
    };
    use crate::services::transfer_service::{TaskSnapshot, TaskState, TransferCapabilities};
    use olyvo_domain::{CloudPath, VerificationLevel};
    use olyvo_transfer::TransferPhase;

    fn sample_task(state: TaskState) -> TaskSnapshot {
        TaskSnapshot {
            id: 1,
            run_id: "run-1".to_owned(),
            source: CloudPath::parse("drive:docs").unwrap(),
            destination: CloudPath::parse("backup:docs").unwrap(),
            state,
            queue_position: None,
            phase: Some(TransferPhase::Copying),
            files_total: 10,
            dirs_total: 0,
            copied: 10,
            skipped: 0,
            failed: 0,
            pending: 0,
            bytes_total: Some(1_000),
            bytes_copied: Some(1_000),
            progress: None,
            current_item: None,
            cancelling: false,
            elapsed_secs: 4,
            started: std::time::Instant::now(),
            issues: Vec::new(),
            journal_error: None,
            checkpoint_failures: 0,
            verification: VerificationLevel::Size,
            capabilities: TransferCapabilities::default(),
            bandwidth_limit: crate::infra::settings::TransferBandwidthLimit::Unlimited,
            roots: Vec::new(),
            receipt: None,
            cancel_reap_ms: None,
        }
    }

    #[test]
    fn pill_hides_when_idle_and_no_unseen_or_interrupted_runs() {
        assert!(!should_show_pill(&[], 0, false));
        assert!(!should_show_pill(&[], 0, true));

        // Startup interrupted run surfaces the pill until dismissed.
        assert!(should_show_pill(&[], 2, false));
        assert!(!should_show_pill(&[], 2, true));

        // Unseen completed run shows until dismissed.
        let completed = sample_task(TaskState::Completed);
        assert!(should_show_pill(std::slice::from_ref(&completed), 0, false));
        assert!(!should_show_pill(&[completed], 0, true));

        // Running tasks always keep the pill visible even if dismissed earlier.
        let running = sample_task(TaskState::Running);
        assert!(should_show_pill(&[running], 0, true));
    }

    #[test]
    fn progress_caps_at_99_percent_before_verification_completes() {
        let mut running_full_bytes = sample_task(TaskState::Running);
        running_full_bytes.phase = Some(TransferPhase::Copying);
        assert_eq!(display_progress_percent(&running_full_bytes), Some(99));

        running_full_bytes.phase = Some(TransferPhase::Verifying);
        assert_eq!(display_progress_percent(&running_full_bytes), Some(99));

        running_full_bytes.cancelling = true;
        assert_eq!(display_progress_percent(&running_full_bytes), Some(99));

        let mut failed_full_bytes = sample_task(TaskState::Failed);
        failed_full_bytes.phase = None;
        assert_eq!(display_progress_percent(&failed_full_bytes), Some(99));

        let mut completed_with_pending = sample_task(TaskState::Completed);
        completed_with_pending.pending = 1;
        assert_eq!(display_progress_percent(&completed_with_pending), Some(99));

        let mut verified_completed = sample_task(TaskState::Completed);
        verified_completed.phase = None;
        assert_eq!(display_progress_percent(&verified_completed), Some(100));
    }

    #[test]
    fn trigger_is_hidden_with_the_card_when_idle_or_dismissed() {
        assert!(pill_trigger_model(&[], 0, false, false).is_none());
        assert!(pill_trigger_model(&[], 0, true, false).is_none());
        assert!(pill_trigger_model(&[], 2, true, false).is_none());
        assert!(pill_trigger_model(&[], 2, false, false).is_some());
        let completed = sample_task(TaskState::Completed);
        assert!(pill_trigger_model(std::slice::from_ref(&completed), 0, true, false).is_none());
        let running = sample_task(TaskState::Running);
        assert!(pill_trigger_model(&[running], 0, true, false).is_some());
    }

    #[test]
    fn trigger_names_interrupted_count_with_amber_badge() {
        let model = pill_trigger_model(&[], 2, false, false).expect("interrupted trigger");
        assert!(!model.running);
        assert_eq!(model.tone, PillTriggerTone::Amber);
        assert_eq!(model.badge, Some(2));
        assert_eq!(model.badge_tone, PillTriggerTone::Amber);
        assert!(model.tooltip.contains("2 个上次中断任务待处理"));
        assert!(model.tooltip.contains("展开"));
        assert!(model.accessibility_label.contains("2 个上次中断任务待处理"));
        assert!(model.accessibility_label.contains("点击展开任务列表"));
    }

    #[test]
    fn trigger_shows_spinner_for_running_and_counts_multiple_runs() {
        let single = pill_trigger_model(&[sample_task(TaskState::Running)], 0, false, false)
            .expect("running trigger");
        assert!(single.running);
        assert_eq!(single.tone, PillTriggerTone::Accent);
        assert_eq!(single.badge, None);
        assert!(single.tooltip.contains("进行中"));

        let mut second = sample_task(TaskState::Running);
        second.id = 2;
        let multiple =
            pill_trigger_model(&[sample_task(TaskState::Running), second], 0, false, false)
                .expect("multi-running trigger");
        assert!(multiple.running);
        assert_eq!(multiple.badge, Some(2));
        assert!(multiple.tooltip.contains("共 2 个后台传输"));
    }

    #[test]
    fn trigger_distinguishes_failed_and_completed_unseen_tasks() {
        let failed = pill_trigger_model(&[sample_task(TaskState::Failed)], 0, false, false)
            .expect("failed trigger");
        assert_eq!(failed.tone, PillTriggerTone::Danger);
        assert_eq!(failed.badge, Some(1));
        assert!(failed.tooltip.contains("未完成"));

        let completed = pill_trigger_model(&[sample_task(TaskState::Completed)], 0, false, false)
            .expect("completed trigger");
        assert_eq!(completed.tone, PillTriggerTone::Success);
        assert_eq!(completed.badge, Some(1));
        assert!(completed.tooltip.contains("已完成"));
        assert!(completed.tooltip.contains("1 个任务"));
        assert!(completed.accessibility_label.contains("1 个任务"));
    }

    #[test]
    fn trigger_names_interrupted_badge_alongside_running_summary() {
        let running = sample_task(TaskState::Running);
        let model = pill_trigger_model(&[running], 2, false, false)
            .expect("running plus interrupted trigger");
        assert!(model.running);
        assert_eq!(model.tone, PillTriggerTone::Accent);
        assert_eq!(model.badge, Some(2));
        assert_eq!(model.badge_tone, PillTriggerTone::Amber);
        assert!(model.tooltip.contains("进行中"));
        assert!(model.tooltip.contains("2 个上次中断任务待处理"));
        assert!(model.accessibility_label.contains("进行中"));
        assert!(model.accessibility_label.contains("2 个上次中断任务待处理"));
    }

    #[test]
    fn trigger_names_the_unseen_task_count_for_multiple_terminal_tasks() {
        let mut first = sample_task(TaskState::Failed);
        first.id = 1;
        let mut second = sample_task(TaskState::Completed);
        second.id = 2;
        let mut third = sample_task(TaskState::Completed);
        third.id = 3;
        let model = pill_trigger_model(&[first, second, third], 0, false, false)
            .expect("multiple terminal trigger");
        assert_eq!(model.badge, Some(3));
        assert!(model.tooltip.contains("已完成"));
        assert!(model.tooltip.contains("3 个任务"));
        assert!(model.accessibility_label.contains("3 个任务"));
    }

    #[test]
    fn trigger_click_toggles_popover_open_and_closed() {
        let expanded = toggled_expansion(false);
        assert!(expanded);
        let open = pill_trigger_model(&[], 2, false, expanded).expect("open trigger");
        assert!(open.expanded);
        assert!(open.tooltip.contains("收起"));

        let collapsed = toggled_expansion(expanded);
        assert!(!collapsed);
        let closed = pill_trigger_model(&[], 2, false, collapsed).expect("closed trigger");
        assert!(!closed.expanded);
        assert!(closed.tooltip.contains("展开"));
    }

    #[test]
    fn trigger_reflects_expanded_state_in_tooltip_and_label() {
        let collapsed = pill_trigger_model(&[], 2, false, false).expect("collapsed trigger");
        let expanded = pill_trigger_model(&[], 2, false, true).expect("expanded trigger");
        assert!(!collapsed.expanded);
        assert!(expanded.expanded);
        assert!(expanded.tooltip.contains("收起"));
        assert!(expanded.accessibility_label.contains("已展开，点击收起"));
    }

    #[test]
    fn cancelling_state_never_claims_cancelled_before_reap() {
        let mut task = sample_task(TaskState::Running);
        task.cancelling = true;
        assert_eq!(status_chip_label_for_task(&task), "正在取消…");
        assert_ne!(status_chip_label_for_task(&task), "已取消");

        task.state = TaskState::Cancelled;
        task.cancelling = false;
        task.phase = None;
        assert_eq!(status_chip_label_for_task(&task), "已取消");
        assert_eq!(status_chip_label(TaskState::Cancelled), "已取消");
    }
}
