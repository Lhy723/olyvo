//! Transfer status trigger and popover (`views/transfer_pill.rs`, Task 9 / spec §5.3.8).
//!
//! The trigger is a compact icon-only button in the bottom `StatusBarView`
//! ([`PillTriggerModel`]); clicking it opens a `380px` message/task list card
//! anchored above the status bar. Rows cover every unified
//! [`crate::models::activity_model::ActivityItem`]: uploads, downloads and
//! cloud-to-cloud transfers alike.
//! - Hidden automatically when idle and there are no active, unseen, or
//!   interrupted journal tasks (`should_show_pill`).
//! - The trigger shows a spinner while any upload, download or transfer is
//!   active (running or queued), a state-colored icon otherwise, and a numeric
//!   badge for interrupted or unseen counts.
//! - Expanded card entrance fades over `micro_transition()` (`135ms` ease-out),
//!   collapsing to a single frame under Reduce Motion.
//! - Surfacing startup `Interrupted` journal runs in amber on first paint so
//!   crashed transfers are never hidden silently.
//! - A progress bar renders only when the model has a real percent (capped at
//!   `99` while active); an indeterminate row never paints a filled bar.
//! - Cancellation shows `"正在取消…"` and disables repeat cancel until the
//!   service confirms the terminal `Cancelled` state.

use crate::infra::settings::MotionPreference;
use crate::models::activity_model::{ActivityItem, ActivityKey, ActivityKind, ActivityState};
use crate::motion::{effective_reduce_motion, micro_transition};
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
use std::rc::Rc;
use std::time::Duration;

const EXPANDED_WIDTH: Pixels = px(380.);

/// Side of the icon-only trigger button mounted in the `28px` status bar.
pub(crate) const TRIGGER_SIZE: Pixels = px(24.);

pub(crate) type PillCancelHandler = Rc<dyn Fn(ActivityKey, &mut App)>;
pub(crate) type PillRetryHandler = Rc<dyn Fn(ActivityKey, &mut Window, &mut App)>;
pub(crate) type PillOpenReceiptHandler = Rc<dyn Fn(ActivityKey, &mut Window, &mut App)>;
pub(crate) type PillOpenHistoryHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// Determines whether the status-bar transfer trigger should be visible.
///
/// Hidden when idle (`activities` has no active upload, download or transfer
/// and no unseen terminal items) and either `interrupted_journal_count == 0` or
/// `dismissed` is true for idle startup alerts. An active item ALWAYS shows
/// the trigger.
pub(crate) fn should_show_pill(
    activities: &[ActivityItem],
    interrupted_journal_count: usize,
    dismissed: bool,
) -> bool {
    if activities.iter().any(ActivityItem::is_active) {
        return true;
    }
    if dismissed {
        return false;
    }
    !activities.is_empty() || interrupted_journal_count > 0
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
    /// Show a spinner instead of the static icon while any activity is active
    /// (running or queued), across uploads, downloads and transfers.
    pub running: bool,
    pub tone: PillTriggerTone,
    /// Numeric badge: interrupted startup runs, multiple active activities, or
    /// unseen terminal items.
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

/// Whether a newly synced list should un-dismiss the pill: an active item
/// appears, any new activity key appears, or the interrupted journal count
/// grew.
pub(crate) fn should_reset_dismissal(
    previous: &[ActivityItem],
    next: &[ActivityItem],
    previous_interrupted: usize,
    next_interrupted: usize,
) -> bool {
    let had_active = previous.iter().any(ActivityItem::is_active);
    let has_active = next.iter().any(ActivityItem::is_active);
    let has_new_activity = next
        .iter()
        .any(|item| previous.iter().all(|old| old.key != item.key));
    (!had_active && has_active) || has_new_activity || next_interrupted > previous_interrupted
}

/// Builds the compact trigger snapshot from the same visibility rules as the
/// expanded card. Returns `None` while the trigger must stay hidden.
pub(crate) fn pill_trigger_model(
    activities: &[ActivityItem],
    interrupted_journal_count: usize,
    dismissed: bool,
    expanded: bool,
) -> Option<PillTriggerModel> {
    if !should_show_pill(activities, interrupted_journal_count, dismissed) {
        return None;
    }
    let active_count = activities.iter().filter(|item| item.is_active()).count();
    let running = active_count > 0;
    let has_failed = activities
        .iter()
        .any(|item| item.state == ActivityState::Failed);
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
    } else if active_count > 1 {
        Some(active_count)
    } else if !running && !activities.is_empty() {
        Some(activities.len())
    } else {
        None
    };
    let badge_tone = if interrupted_journal_count > 0 {
        PillTriggerTone::Amber
    } else {
        tone
    };
    let summary = summary_text_for(activities, interrupted_journal_count);
    // The badge is a separate signal from the running/last-item summary, so
    // spell out what it counts whenever the summary does not already say it.
    // Combined states (active + interrupted, multiple unseen terminal items)
    // must name both the summary and the badge count to hover and screen
    // readers, not leave the badge unexplained.
    let badge_detail = if interrupted_journal_count > 0 {
        Some(format!("{interrupted_journal_count} 个上次中断任务待处理"))
    } else if active_count > 1 {
        Some(format!("{active_count} 个后台传输"))
    } else if !running && !activities.is_empty() {
        Some(format!("{} 个任务", activities.len()))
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

fn summary_text_for(activities: &[ActivityItem], interrupted_journal_count: usize) -> SharedString {
    let active: Vec<&ActivityItem> = activities.iter().filter(|item| item.is_active()).collect();
    if let Some(first) = active.first() {
        let chip = activity_chip_label(first);
        let pct = activity_percent_label(first)
            .map(|pct| format!(" {pct}"))
            .unwrap_or_default();
        // Live throughput of the first active item: the measured rate, and an
        // ETA only when one was actually measured.
        let live = if first.running {
            crate::views::format::activity_speed_label(first)
                .map(|speed| {
                    let mut parts = vec![speed.to_string()];
                    if let Some(eta) = crate::views::format::transfer_eta_label(first.eta_secs) {
                        parts.push(eta.to_string());
                    }
                    format!(" · {}", parts.join(" · "))
                })
                .unwrap_or_default()
        } else {
            String::new()
        };
        let quota = first
            .bandwidth_label
            .as_deref()
            .map(|label| format!(" · {label}"))
            .unwrap_or_default();
        if active.len() > 1 {
            return SharedString::from(format!(
                "{} · {chip}{pct}{live} · 共 {} 个后台传输",
                first.kind.label(),
                active.len()
            ));
        }
        return SharedString::from(format!(
            "{} · {chip}{pct}{live}{quota} · {}",
            first.kind.label(),
            first.title
        ));
    }

    if interrupted_journal_count > 0 {
        return SharedString::from(format!("{interrupted_journal_count} 个上次中断任务待处理"));
    }

    if let Some(latest) = activities.first() {
        let pct = activity_percent_label(latest)
            .map(|pct| format!(" {pct}"))
            .unwrap_or_default();
        return SharedString::from(format!(
            "{} · {}{pct} · {}",
            latest.kind.label(),
            activity_chip_label(latest),
            latest.title
        ));
    }

    SharedString::from("传输空闲")
}

/// Maps an activity's state and explicit `cancelling` flag to the status chip
/// label. An active item with `cancelling == true` ALWAYS renders
/// `"正在取消…"` until the service confirms the terminal `Cancelled` state.
pub(crate) fn activity_chip_label(item: &ActivityItem) -> &'static str {
    if item.is_active() && item.cancelling {
        "正在取消…"
    } else {
        item.state.label()
    }
}

/// Honest integer percent label, present only when the model has a real
/// fraction.
pub(crate) fn activity_percent_label(item: &ActivityItem) -> Option<String> {
    item.percent
        .map(|percent| format!("{}%", percent.clamp(0.0, 100.0).round() as u32))
}

/// `source → destination`, falling back to whichever side is present and then
/// the stable title.
pub(crate) fn activity_route_label(item: &ActivityItem) -> String {
    match (
        item.source.trim().is_empty(),
        item.destination.trim().is_empty(),
    ) {
        (false, false) => format!("{} → {}", item.source, item.destination),
        (false, true) => item.source.clone(),
        (true, false) => item.destination.clone(),
        (true, true) => item.title.clone(),
    }
}

/// Kind glyph for one unified activity row.
pub(crate) fn activity_kind_icon(kind: ActivityKind) -> IconName {
    match kind {
        ActivityKind::Upload => IconName::Upload,
        ActivityKind::Download => IconName::Download,
        ActivityKind::Transfer => IconName::ArrowLeftRight,
    }
}

/// Fraction `[0, 1]` for the row progress bar; `None` when the row is
/// indeterminate (no fake filled bar).
pub(crate) fn activity_bar_fraction(item: &ActivityItem) -> Option<f32> {
    item.percent
        .map(|percent| percent.clamp(0.0, 100.0) / 100.0)
}

/// Per-row animation is allowed only while the item is active and Reduce
/// Motion is off; Reduce Motion keeps a static kind icon.
pub(crate) fn activity_row_animates(item: &ActivityItem, reduce_motion: bool) -> bool {
    item.is_active() && !reduce_motion
}

/// Which row actions an activity offers, derived from its model flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ActivityRowActions {
    Active { cancel_enabled: bool },
    Terminal { retry: bool, receipt: bool },
}

pub(crate) fn activity_row_actions(item: &ActivityItem) -> ActivityRowActions {
    if item.is_active() {
        return ActivityRowActions::Active {
            cancel_enabled: item.can_cancel,
        };
    }
    ActivityRowActions::Terminal {
        retry: item.can_retry,
        // Receipts exist only for terminal cloud-to-cloud transfers; uploads
        // and downloads never offer one.
        receipt: item.kind == ActivityKind::Transfer && item.state.is_terminal(),
    }
}

/// Status-bar transfer trigger state and its anchored `380px` task-list popover.
pub(crate) struct TransferPillView {
    activities: Vec<ActivityItem>,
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
    on_retry: PillRetryHandler,
    on_open_receipt: PillOpenReceiptHandler,
    on_open_history: PillOpenHistoryHandler,
}

impl TransferPillView {
    pub(crate) fn new(
        on_cancel: PillCancelHandler,
        on_retry: PillRetryHandler,
        on_open_receipt: PillOpenReceiptHandler,
        on_open_history: PillOpenHistoryHandler,
    ) -> Self {
        Self {
            activities: Vec::new(),
            interrupted_journal_count: 0,
            expanded: false,
            dismissed: false,
            motion_pref: MotionPreference::System,
            expand_transition: TransitionState::default(),
            on_cancel,
            on_retry,
            on_open_receipt,
            on_open_history,
        }
    }

    pub(crate) fn set_motion_pref(&mut self, pref: MotionPreference, cx: &mut Context<Self>) {
        self.motion_pref = pref;
        cx.notify();
    }

    /// Synchronizes the latest unified activity rows and startup interrupted
    /// journal count. Automatically un-dismisses when an active item appears,
    /// a new activity key appears, or a new interrupted run appears.
    pub(crate) fn sync(
        &mut self,
        activities: Vec<ActivityItem>,
        interrupted_journal_count: usize,
        cx: &mut Context<Self>,
    ) {
        if should_reset_dismissal(
            &self.activities,
            &activities,
            self.interrupted_journal_count,
            interrupted_journal_count,
        ) {
            self.dismissed = false;
        }
        self.activities = activities;
        self.interrupted_journal_count = interrupted_journal_count;
        cx.notify();
    }

    pub(crate) fn is_visible(&self) -> bool {
        should_show_pill(
            &self.activities,
            self.interrupted_journal_count,
            self.dismissed,
        )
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
            &self.activities,
            self.interrupted_journal_count,
            self.dismissed,
            self.expanded,
        )
    }

    fn render_progress_bar(&self, item: &ActivityItem, palette: &Palette) -> Option<Div> {
        let fraction = activity_bar_fraction(item)?;
        let bar_color = match item.state {
            ActivityState::Queued => palette.amber,
            ActivityState::Running if item.cancelling => palette.amber,
            ActivityState::Running => palette.accent,
            ActivityState::Completed => palette.success,
            ActivityState::Failed => palette.danger,
            ActivityState::Cancelled => palette.amber,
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
                        .w(relative(fraction))
                        .rounded_full()
                        .bg(bar_color),
                ),
        )
    }

    fn render_activity_row(
        &self,
        item: &ActivityItem,
        reduce_motion: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = Palette::current(cx);
        let theme = cx.theme();
        let chip = activity_chip_label(item);
        let chip_color = if item.is_active() && item.cancelling {
            palette.amber
        } else {
            match item.state {
                ActivityState::Queued => palette.amber,
                ActivityState::Running => palette.accent_text,
                ActivityState::Completed => palette.success,
                ActivityState::Failed => palette.danger,
                ActivityState::Cancelled => palette.amber,
            }
        };
        let icon_color = if activity_row_animates(item, reduce_motion) {
            palette.accent_text
        } else {
            palette.text_muted
        };
        let kind_icon = Icon::new(activity_kind_icon(item.kind))
            .xsmall()
            .text_color(icon_color);
        let icon_element: AnyElement = if activity_row_animates(item, reduce_motion) {
            div()
                .flex_shrink_0()
                .child(kind_icon)
                .with_animation(
                    SharedString::from(format!("pill-activity-active-{}", item.key.label())),
                    Animation::new(Duration::from_millis(1100)).repeat_synced(),
                    |element, delta| {
                        let wave = (delta * std::f32::consts::TAU).sin() * 0.5 + 0.5;
                        element.opacity(0.4 + 0.6 * wave)
                    },
                )
                .into_any_element()
        } else {
            div().flex_shrink_0().child(kind_icon).into_any_element()
        };

        let key = item.key.clone();
        let mut actions = h_flex().flex_shrink_0().items_center().gap_1();
        match activity_row_actions(item) {
            ActivityRowActions::Active { cancel_enabled } => {
                let label = if item.is_active() && item.cancelling {
                    "正在取消…"
                } else if item.state == ActivityState::Queued {
                    "取消排队"
                } else {
                    "取消"
                };
                let accessibility = if item.is_active() && item.cancelling {
                    format!("正在取消{} {}", key.kind.label(), key.id)
                } else if item.state == ActivityState::Queued {
                    format!("取消排队{}任务 {}", key.kind.label(), key.id)
                } else {
                    format!("取消{} {}", key.kind.label(), key.id)
                };
                let mut cancel_btn =
                    Button::new(SharedString::from(format!("pill-cancel-{}", key.label())))
                        .danger()
                        .xsmall()
                        .icon(IconName::X)
                        .label(label)
                        .accessibility_label(accessibility)
                        .disabled(!cancel_enabled);
                if cancel_enabled {
                    let cancel_key = key.clone();
                    cancel_btn = cancel_btn.on_click(cx.listener(move |this, _, _, cx| {
                        (this.on_cancel)(cancel_key.clone(), cx);
                    }));
                }
                actions = actions.child(cancel_btn);
            }
            ActivityRowActions::Terminal { retry, receipt } => {
                if retry {
                    let retry_key = key.clone();
                    actions = actions.child(
                        Button::new(SharedString::from(format!("pill-retry-{}", key.label())))
                            .ghost()
                            .xsmall()
                            .icon(IconName::RefreshCw)
                            .label("重试")
                            .accessibility_label(format!("重试{}任务 {}", key.kind.label(), key.id))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                (this.on_retry)(retry_key.clone(), window, cx);
                            })),
                    );
                }
                if receipt {
                    let receipt_key = key.clone();
                    actions = actions.child(
                        Button::new(SharedString::from(format!("pill-receipt-{}", key.label())))
                            .ghost()
                            .xsmall()
                            .icon(IconName::File)
                            .label("回执")
                            .accessibility_label(format!("查看{}回执", key.kind.label()))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                (this.on_open_receipt)(receipt_key.clone(), window, cx);
                            })),
                    );
                }
            }
        }

        let mut meta_parts: Vec<String> = Vec::new();
        if let Some(bytes) = crate::views::format::activity_bytes_label(item) {
            meta_parts.push(bytes.to_string());
        }
        meta_parts.push(format!("{}s", item.elapsed_secs));
        if let Some(speed) = crate::views::format::activity_speed_label(item) {
            meta_parts.push(speed.to_string());
        }
        if let Some(eta) = crate::views::format::transfer_eta_label(item.eta_secs) {
            meta_parts.push(eta.to_string());
        }
        let meta = meta_parts.join(" · ");
        let pct_label = activity_percent_label(item);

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
                    .child(icon_element)
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .font_semibold()
                            .text_color(palette.text)
                            .child(item.kind.label()),
                    )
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
                            .child(SharedString::from(activity_route_label(item))),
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
                    .child(SharedString::from(meta))
                    .when_some(pct_label, |this, pct| this.child(SharedString::from(pct))),
            );

        if let Some(bar) = self.render_progress_bar(item, &palette) {
            row = row.child(bar);
        }
        row
    }

    fn render_expanded_card(
        &self,
        expansion: f32,
        reduce_motion: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let palette = Palette::current(cx);
        let has_active = self.activities.iter().any(ActivityItem::is_active);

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
                            .when(!has_active, |this| {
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

        for item in self.activities.iter() {
            body = body.child(self.render_activity_row(item, reduce_motion, cx));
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

        self.render_expanded_card(expansion, reduce_motion, cx)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    // Explicit imports only: GPUI's `test` macro must never shadow `#[test]`.
    use super::{
        ActivityRowActions, PillTriggerTone, activity_bar_fraction, activity_chip_label,
        activity_kind_icon, activity_percent_label, activity_route_label, activity_row_actions,
        activity_row_animates, pill_trigger_model, should_reset_dismissal, should_show_pill,
        toggled_expansion,
    };
    use crate::models::activity_model::{ActivityItem, ActivityKey, ActivityKind, ActivityState};
    use gpui_kit::assets::IconName;
    use std::time::Instant;

    fn item(kind: ActivityKind, state: ActivityState, id: u64) -> ActivityItem {
        ActivityItem {
            key: ActivityKey::new(kind, id),
            kind,
            state,
            source: "drive:docs/report.pdf".to_owned(),
            destination: "backup:docs/report.pdf".to_owned(),
            title: "report.pdf".to_owned(),
            percent: match state {
                ActivityState::Queued => Some(0.0),
                ActivityState::Running => Some(42.0),
                ActivityState::Completed => Some(100.0),
                ActivityState::Failed | ActivityState::Cancelled => Some(99.0),
            },
            bytes_done: Some(1_000),
            bytes_total: Some(2_000),
            speed_bps: match state {
                ActivityState::Running => Some(1_048_576),
                _ => None,
            },
            eta_secs: None,
            bandwidth_label: (kind == ActivityKind::Transfer && state == ActivityState::Running)
                .then(|| "不限速".to_owned()),
            elapsed_secs: 3,
            cancelling: false,
            running: state == ActivityState::Running,
            can_cancel: matches!(state, ActivityState::Queued | ActivityState::Running),
            can_retry: matches!(state, ActivityState::Failed | ActivityState::Cancelled)
                && kind != ActivityKind::Download,
            started_at: Instant::now(),
        }
    }

    fn transfer(state: ActivityState, id: u64) -> ActivityItem {
        item(ActivityKind::Transfer, state, id)
    }

    fn upload(state: ActivityState, id: u64) -> ActivityItem {
        item(ActivityKind::Upload, state, id)
    }

    fn download(state: ActivityState, id: u64) -> ActivityItem {
        item(ActivityKind::Download, state, id)
    }

    #[test]
    fn pill_hides_when_idle_and_no_unseen_or_interrupted_runs() {
        assert!(!should_show_pill(&[], 0, false));
        assert!(!should_show_pill(&[], 0, true));

        // Startup interrupted run surfaces the pill until dismissed.
        assert!(should_show_pill(&[], 2, false));
        assert!(!should_show_pill(&[], 2, true));

        // Unseen completed run shows until dismissed.
        let completed = transfer(ActivityState::Completed, 1);
        assert!(should_show_pill(std::slice::from_ref(&completed), 0, false));
        assert!(!should_show_pill(&[completed], 0, true));

        // Any active activity (running or queued) keeps the pill visible even
        // if dismissed earlier, across all three kinds.
        for active in [
            transfer(ActivityState::Running, 1),
            transfer(ActivityState::Queued, 2),
            upload(ActivityState::Running, 3),
            upload(ActivityState::Queued, 4),
            download(ActivityState::Running, 5),
        ] {
            assert!(
                should_show_pill(std::slice::from_ref(&active), 0, true),
                "{:?} must keep the trigger visible",
                active.key
            );
        }
    }

    #[test]
    fn progress_bar_requires_a_real_percent_and_caps_to_the_range() {
        let mut indeterminate = transfer(ActivityState::Running, 1);
        indeterminate.percent = None;
        assert_eq!(activity_bar_fraction(&indeterminate), None);
        assert_eq!(activity_percent_label(&indeterminate), None);

        let mut running = transfer(ActivityState::Running, 2);
        running.percent = Some(42.0);
        assert_eq!(activity_bar_fraction(&running), Some(0.42));
        assert_eq!(activity_percent_label(&running).as_deref(), Some("42%"));

        // Active percentages are capped in the model at 99; 100 is reserved
        // for a verified terminal completion and the bar clamps overflow.
        let mut capped = transfer(ActivityState::Running, 3);
        capped.percent = Some(99.0);
        assert_eq!(activity_bar_fraction(&capped), Some(0.99));
        capped.percent = Some(100.0);
        assert_eq!(activity_bar_fraction(&capped), Some(1.0));
        capped.percent = Some(150.0);
        assert_eq!(activity_bar_fraction(&capped), Some(1.0));
        capped.percent = Some(-5.0);
        assert_eq!(activity_bar_fraction(&capped), Some(0.0));

        let completed = transfer(ActivityState::Completed, 4);
        assert_eq!(completed.percent, Some(100.0));
        assert_eq!(activity_bar_fraction(&completed), Some(1.0));
    }

    #[test]
    fn trigger_is_hidden_with_the_card_when_idle_or_dismissed() {
        assert!(pill_trigger_model(&[], 0, false, false).is_none());
        assert!(pill_trigger_model(&[], 0, true, false).is_none());
        assert!(pill_trigger_model(&[], 2, true, false).is_none());
        assert!(pill_trigger_model(&[], 2, false, false).is_some());
        let completed = transfer(ActivityState::Completed, 1);
        assert!(pill_trigger_model(std::slice::from_ref(&completed), 0, true, false).is_none());
        let running = transfer(ActivityState::Running, 2);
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
    fn trigger_shows_spinner_for_running_and_queued_across_all_kinds() {
        let running = pill_trigger_model(&[transfer(ActivityState::Running, 1)], 0, false, false)
            .expect("running trigger");
        assert!(running.running);
        assert_eq!(running.tone, PillTriggerTone::Accent);
        assert_eq!(running.badge, None);
        assert!(running.tooltip.contains("云间传输"));
        assert!(running.tooltip.contains("进行中"));
        assert!(running.tooltip.contains("1.0 MB/s"));
        assert!(running.tooltip.contains("report.pdf"));

        let queued_upload =
            pill_trigger_model(&[upload(ActivityState::Queued, 2)], 0, false, false)
                .expect("queued upload trigger");
        assert!(
            queued_upload.running,
            "a queued upload must keep the spinner animation active"
        );
        assert_eq!(queued_upload.tone, PillTriggerTone::Accent);
        assert_eq!(queued_upload.badge, None);
        assert!(queued_upload.tooltip.contains("上传"));
        assert!(queued_upload.tooltip.contains("排队中"));

        let running_download =
            pill_trigger_model(&[download(ActivityState::Running, 3)], 0, false, false)
                .expect("running download trigger");
        assert!(running_download.running);
        assert_eq!(running_download.tone, PillTriggerTone::Accent);
        assert!(running_download.tooltip.contains("下载"));
        assert!(running_download.tooltip.contains("进行中"));

        let multiple = pill_trigger_model(
            &[
                upload(ActivityState::Running, 4),
                download(ActivityState::Running, 5),
            ],
            0,
            false,
            false,
        )
        .expect("multi-kind trigger");
        assert!(multiple.running);
        assert_eq!(multiple.badge, Some(2));
        assert_eq!(multiple.badge_tone, PillTriggerTone::Accent);
        assert!(multiple.tooltip.contains("上传"));
        assert!(multiple.tooltip.contains("共 2 个后台传输"));
        assert!(multiple.accessibility_label.contains("2 个后台传输"));

        let terminal = pill_trigger_model(
            &[
                transfer(ActivityState::Completed, 6),
                upload(ActivityState::Completed, 7),
            ],
            0,
            false,
            false,
        )
        .expect("terminal-only trigger");
        assert!(!terminal.running);
    }

    #[test]
    fn trigger_distinguishes_failed_and_completed_unseen_tasks() {
        let failed = pill_trigger_model(&[upload(ActivityState::Failed, 1)], 0, false, false)
            .expect("failed trigger");
        assert_eq!(failed.tone, PillTriggerTone::Danger);
        assert_eq!(failed.badge, Some(1));
        assert!(failed.tooltip.contains("未完成"));
        assert!(failed.tooltip.contains("上传"));

        let completed =
            pill_trigger_model(&[download(ActivityState::Completed, 2)], 0, false, false)
                .expect("completed trigger");
        assert_eq!(completed.tone, PillTriggerTone::Success);
        assert_eq!(completed.badge, Some(1));
        assert!(completed.tooltip.contains("已完成"));
        assert!(completed.tooltip.contains("下载"));
        assert!(completed.tooltip.contains("1 个任务"));
        assert!(completed.accessibility_label.contains("1 个任务"));
    }

    #[test]
    fn trigger_names_interrupted_badge_alongside_running_summary() {
        let model = pill_trigger_model(&[transfer(ActivityState::Running, 1)], 2, false, false)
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
        let model = pill_trigger_model(
            &[
                transfer(ActivityState::Failed, 1),
                upload(ActivityState::Completed, 2),
                download(ActivityState::Completed, 3),
            ],
            0,
            false,
            false,
        )
        .expect("multiple terminal trigger");
        assert_eq!(model.badge, Some(3));
        assert!(model.tooltip.contains("未完成"));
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
    fn cancelling_state_never_claims_cancelled_before_confirmation() {
        let mut cancelling = upload(ActivityState::Running, 7);
        cancelling.cancelling = true;
        cancelling.can_cancel = false;
        assert_eq!(activity_chip_label(&cancelling), "正在取消…");
        assert_ne!(activity_chip_label(&cancelling), "已取消");
        assert_eq!(
            activity_row_actions(&cancelling),
            ActivityRowActions::Active {
                cancel_enabled: false
            },
            "repeat cancel is disabled while the cancellation is pending"
        );

        let mut cancelled = download(ActivityState::Cancelled, 8);
        cancelled.cancelling = false;
        assert_eq!(activity_chip_label(&cancelled), "已取消");
        assert_eq!(
            activity_chip_label(&transfer(ActivityState::Cancelled, 9)),
            "已取消"
        );
    }

    #[test]
    fn dismissal_resets_only_for_active_new_or_interrupted_activity() {
        let completed = transfer(ActivityState::Completed, 1);
        let active = transfer(ActivityState::Running, 1);
        let new_upload = upload(ActivityState::Completed, 2);

        assert!(!should_reset_dismissal(
            std::slice::from_ref(&completed),
            std::slice::from_ref(&completed),
            0,
            0
        ));
        assert!(should_reset_dismissal(
            std::slice::from_ref(&completed),
            std::slice::from_ref(&active),
            0,
            0
        ));
        assert!(should_reset_dismissal(
            std::slice::from_ref(&completed),
            &[new_upload],
            0,
            0
        ));
        assert!(should_reset_dismissal(
            std::slice::from_ref(&active),
            std::slice::from_ref(&active),
            0,
            1
        ));
        assert!(!should_reset_dismissal(
            std::slice::from_ref(&active),
            std::slice::from_ref(&active),
            0,
            0
        ));
    }

    #[test]
    fn row_animation_is_gated_by_active_state_and_reduce_motion() {
        let running = transfer(ActivityState::Running, 1);
        let queued = upload(ActivityState::Queued, 2);
        let completed = transfer(ActivityState::Completed, 3);
        let failed = download(ActivityState::Failed, 4);

        assert!(activity_row_animates(&running, false));
        assert!(activity_row_animates(&queued, false));
        assert!(!activity_row_animates(&completed, false));
        assert!(!activity_row_animates(&failed, false));

        // Reduce Motion renders a static icon even for active rows.
        assert!(!activity_row_animates(&running, true));
        assert!(!activity_row_animates(&queued, true));
    }

    #[test]
    fn row_actions_route_actions_by_kind_and_state() {
        assert_eq!(
            activity_row_actions(&transfer(ActivityState::Running, 1)),
            ActivityRowActions::Active {
                cancel_enabled: true
            }
        );
        assert_eq!(
            activity_row_actions(&upload(ActivityState::Queued, 2)),
            ActivityRowActions::Active {
                cancel_enabled: true
            }
        );
        assert_eq!(
            activity_row_actions(&download(ActivityState::Running, 3)),
            ActivityRowActions::Active {
                cancel_enabled: true
            }
        );

        let mut cancelling = upload(ActivityState::Running, 4);
        cancelling.cancelling = true;
        cancelling.can_cancel = false;
        assert_eq!(
            activity_row_actions(&cancelling),
            ActivityRowActions::Active {
                cancel_enabled: false
            }
        );

        // Retry belongs to failed/cancelled uploads and transfers; downloads
        // never offer retry, and only terminal transfers offer a receipt.
        assert_eq!(
            activity_row_actions(&upload(ActivityState::Failed, 5)),
            ActivityRowActions::Terminal {
                retry: true,
                receipt: false
            }
        );
        assert_eq!(
            activity_row_actions(&transfer(ActivityState::Failed, 6)),
            ActivityRowActions::Terminal {
                retry: true,
                receipt: true
            }
        );
        assert_eq!(
            activity_row_actions(&transfer(ActivityState::Completed, 7)),
            ActivityRowActions::Terminal {
                retry: false,
                receipt: true
            }
        );
        assert_eq!(
            activity_row_actions(&download(ActivityState::Failed, 8)),
            ActivityRowActions::Terminal {
                retry: false,
                receipt: false
            }
        );
        assert_eq!(
            activity_row_actions(&upload(ActivityState::Completed, 9)),
            ActivityRowActions::Terminal {
                retry: false,
                receipt: false
            }
        );
    }

    #[test]
    fn row_labels_cover_kinds_routes_and_missing_fields() {
        assert_eq!(activity_kind_icon(ActivityKind::Upload), IconName::Upload);
        assert_eq!(
            activity_kind_icon(ActivityKind::Download),
            IconName::Download
        );
        assert_eq!(
            activity_kind_icon(ActivityKind::Transfer),
            IconName::ArrowLeftRight
        );

        let transfer_item = transfer(ActivityState::Running, 1);
        assert_eq!(
            activity_route_label(&transfer_item),
            "drive:docs/report.pdf → backup:docs/report.pdf"
        );

        let mut title_only = upload(ActivityState::Running, 2);
        title_only.source.clear();
        title_only.destination.clear();
        assert_eq!(activity_route_label(&title_only), "report.pdf");

        let mut source_only = download(ActivityState::Running, 3);
        source_only.destination.clear();
        assert_eq!(activity_route_label(&source_only), "drive:docs/report.pdf");

        let mut dest_only = download(ActivityState::Running, 4);
        dest_only.source.clear();
        assert_eq!(activity_route_label(&dest_only), "backup:docs/report.pdf");

        // Display title falls back to source for all kinds already tested in
        // the activity model; here the row route never renders empty arrows.
        assert!(!activity_route_label(&dest_only).contains('→'));
    }
}
