//! Bottom-centre toast notifications (`views/toast.rs`).
//!
//! Two halves, deliberately separated:
//!
//! - [`ToastQueue`] is the whole model and stays pure. Every mutation takes the
//!   current `Instant` instead of reading a clock, so the `2.5s` lifetime, the
//!   hover pause, the three-visible cap and manual dismissal are unit-testable
//!   without sleeping. It owns no entity, window or timer.
//! - [`ToastHost`] is the `Entity` the shell mounts. It renders the queue
//!   bottom-centre above the transfer pill, arms exactly one expiry timer for
//!   the earliest deadline, and turns pointer hover into a paused countdown.
//!
//! Toasts are transient by design: nothing here is journaled, logged or
//! persisted, and the transfer pill keeps its own corner of the window.

use crate::infra::settings::MotionPreference;
use crate::motion::{effective_reduce_motion, micro_transition};
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::base::TransitionState;
use gpui_kit::component::{
    Icon, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::*;
use std::time::{Duration, Instant};

/// How long a toast stays on screen without being hovered (`2.5s`).
pub(crate) const TOAST_TTL: Duration = Duration::from_millis(2_500);

/// At most this many toasts are visible at once; pushing past it drops the
/// oldest one, so a burst of completions can never bury the newest result.
pub(crate) const MAX_VISIBLE_TOASTS: usize = 3;

/// Distance from the mounting container's bottom edge. The transfer pill sits
/// `16px` above that edge and is `36px` tall, so its top is at `52px`; `56px`
/// clears it while the stack grows upward.
pub(crate) const TOAST_BOTTOM_OFFSET: Pixels = px(56.);

/// Stable identity of one toast within a queue.
pub(crate) type ToastId = u64;

/// Which accent and icon a toast uses. The text still carries the meaning on
/// its own; the kind only decorates it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToastKind {
    /// The action finished, and the reported state is the real one.
    Success,
    /// The action did not finish. The toast names what happened and the owning
    /// surface keeps the full, actionable detail.
    Error,
}

/// One visible toast: its text plus the clock state the queue needs.
#[derive(Clone, Debug)]
pub(crate) struct Toast {
    id: ToastId,
    kind: ToastKind,
    text: SharedString,
    /// Absolute expiry. Hovering pauses the countdown, so this moves forward by
    /// exactly the hovered time when the pointer leaves.
    expires_at: Instant,
    /// Set while the pointer rests on the toast; the countdown is frozen until
    /// it clears.
    hovered_since: Option<Instant>,
}

impl Toast {
    pub(crate) fn id(&self) -> ToastId {
        self.id
    }

    pub(crate) fn kind(&self) -> ToastKind {
        self.kind
    }

    pub(crate) fn text(&self) -> &SharedString {
        &self.text
    }

    /// A hovered toast never expires: the countdown has not been running.
    fn is_expired(&self, now: Instant) -> bool {
        self.hovered_since.is_none() && now >= self.expires_at
    }
}

/// Pure toast model: oldest first, at most [`MAX_VISIBLE_TOASTS`] entries.
#[derive(Debug, Default)]
pub(crate) struct ToastQueue {
    next_id: ToastId,
    toasts: Vec<Toast>,
}

impl ToastQueue {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Pushes a toast that expires [`TOAST_TTL`] after `now`, dropping the
    /// oldest visible one when the queue is already full. Returns its id so the
    /// caller can pause or dismiss exactly this toast.
    pub(crate) fn push(
        &mut self,
        kind: ToastKind,
        text: impl Into<SharedString>,
        now: Instant,
    ) -> ToastId {
        self.next_id = self.next_id.wrapping_add(1);
        let id = self.next_id;
        self.toasts.push(Toast {
            id,
            kind,
            text: text.into(),
            expires_at: now + TOAST_TTL,
            hovered_since: None,
        });
        while self.toasts.len() > MAX_VISIBLE_TOASTS {
            self.toasts.remove(0);
        }
        id
    }

    /// Visible toasts, oldest first.
    pub(crate) fn toasts(&self) -> &[Toast] {
        &self.toasts
    }

    /// Freezes the countdown while `hovered` is true, and on unhover shifts the
    /// expiry forward by the hovered time so the remaining time is unchanged.
    ///
    /// Returns whether the deadline actually moved; unknown ids and repeated
    /// identical requests are no-ops.
    pub(crate) fn set_hovered(&mut self, id: ToastId, hovered: bool, now: Instant) -> bool {
        let Some(toast) = self.toasts.iter_mut().find(|toast| toast.id == id) else {
            return false;
        };
        match (toast.hovered_since, hovered) {
            (None, true) => {
                toast.hovered_since = Some(now);
                true
            }
            (Some(since), false) => {
                toast.expires_at += now.saturating_duration_since(since);
                toast.hovered_since = None;
                true
            }
            _ => false,
        }
    }

    /// Drops every toast whose countdown ran out, returning how many went away.
    pub(crate) fn expire(&mut self, now: Instant) -> usize {
        let before = self.toasts.len();
        self.toasts.retain(|toast| !toast.is_expired(now));
        before - self.toasts.len()
    }

    /// Removes the toast with `id`; `true` when it was still visible.
    pub(crate) fn dismiss(&mut self, id: ToastId) -> bool {
        let before = self.toasts.len();
        self.toasts.retain(|toast| toast.id != id);
        before != self.toasts.len()
    }

    /// Earliest instant at which [`Self::expire`] will drop a toast, so the host
    /// can arm one timer instead of polling. Hovered toasts never contribute:
    /// their countdown is not running.
    pub(crate) fn next_expiry(&self) -> Option<Instant> {
        self.toasts
            .iter()
            .filter(|toast| toast.hovered_since.is_none())
            .map(|toast| toast.expires_at)
            .min()
    }
}

/// Renders the queue as a bottom-centre stack.
pub(crate) struct ToastHost {
    queue: ToastQueue,
    motion_pref: MotionPreference,
    /// Per-toast entrance fade, keyed by id and dropped with the toast. Entry
    /// `0` is sampled at `0.0` first so a new toast fades in over
    /// `micro_transition` instead of snapping.
    fades: Vec<(ToastId, TransitionState<f32>)>,
    /// Bumped on every re-arm. A timer that wakes after a newer deadline exists
    /// stops instead of racing it, so at most one timer owns the queue.
    expiry_generation: u64,
}

impl ToastHost {
    pub(crate) fn new() -> Self {
        Self {
            queue: ToastQueue::new(),
            motion_pref: MotionPreference::System,
            fades: Vec::new(),
            expiry_generation: 0,
        }
    }

    pub(crate) fn set_motion_pref(&mut self, pref: MotionPreference, cx: &mut Context<Self>) {
        self.motion_pref = pref;
        cx.notify();
    }

    /// Publishes one toast and arms its expiry.
    pub(crate) fn push(
        &mut self,
        kind: ToastKind,
        text: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.queue.push(kind, text, Instant::now());
        self.rearm(cx);
        cx.notify();
    }

    /// Positions the single pending expiry timer on the earliest live deadline.
    fn rearm(&mut self, cx: &mut Context<Self>) {
        self.expiry_generation = self.expiry_generation.wrapping_add(1);
        let generation = self.expiry_generation;
        let Some(mut deadline) = self.queue.next_expiry() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            loop {
                let wait = deadline.saturating_duration_since(Instant::now());
                cx.background_executor().timer(wait).await;
                let next = this.update(cx, |host: &mut Self, cx| {
                    if host.expiry_generation != generation {
                        // A newer deadline replaced this timer while it slept.
                        return None;
                    }
                    host.queue.expire(Instant::now());
                    cx.notify();
                    host.queue.next_expiry()
                });
                match next {
                    Ok(Some(deadline_next)) => deadline = deadline_next,
                    _ => break,
                }
            }
        })
        .detach();
    }

    fn set_hovered(&mut self, id: ToastId, hovered: bool, cx: &mut Context<Self>) {
        if self.queue.set_hovered(id, hovered, Instant::now()) {
            self.rearm(cx);
            cx.notify();
        }
    }

    fn dismiss(&mut self, id: ToastId, cx: &mut Context<Self>) {
        if self.queue.dismiss(id) {
            self.rearm(cx);
            cx.notify();
        }
    }

    /// Current entrance opacity for one toast, advancing its fade one frame.
    fn fade(&mut self, id: ToastId, window: &mut Window, cx: &mut Context<Self>) -> f32 {
        let reduce_motion = effective_reduce_motion(self.motion_pref, cx.reduce_motion());
        let transition = micro_transition(reduce_motion);
        let slot = match self.fades.iter().position(|(key, _)| *key == id) {
            Some(index) => &mut self.fades[index].1,
            None => {
                let state = TransitionState::<f32>::default();
                // The first sample of a fresh `TransitionState` adopts its
                // target, so seed `0.0` before asking for `1.0`; under Reduce
                // Motion both collapse to the target in one frame.
                state.sample(0.0, transition.clone(), window, cx);
                self.fades.push((id, state));
                let index = self.fades.len() - 1;
                &mut self.fades[index].1
            }
        };
        slot.sample(1.0, transition, window, cx).value
    }
}

impl Render for ToastHost {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.queue.toasts().is_empty() {
            // Nothing to show: one empty element keeps the mount free and lets
            // the per-toast fade states go.
            self.fades.clear();
            return div().id("toast-host-idle").into_any_element();
        }

        let palette = Palette::current(cx);
        let visible: Vec<ToastId> = self.queue.toasts().iter().map(Toast::id).collect();
        self.fades.retain(|(id, _)| visible.contains(id));

        let mut stack = v_flex().w_full().items_center().gap_1p5();
        for index in 0..self.queue.toasts().len() {
            let (id, kind, text) = {
                let toast = &self.queue.toasts()[index];
                (toast.id(), toast.kind(), toast.text().clone())
            };
            let fade = self.fade(id, window, cx);
            let (icon, accent) = match kind {
                ToastKind::Success => (IconName::CircleCheck, palette.success),
                ToastKind::Error => (IconName::CircleAlert, palette.danger),
            };

            stack = stack.child(
                h_flex()
                    .id(SharedString::from(format!("toast-{id}")))
                    .max_w(px(460.))
                    .items_center()
                    .gap_2()
                    .py_1p5()
                    .pl_2p5()
                    .pr_1()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(accent.opacity(0.45))
                    .bg(palette.elevated_bg)
                    .opacity(fade)
                    // The toast text is the container's accessible name; the
                    // close button below carries its own `accessibility_label`.
                    .role(Role::Alert)
                    .aria_label(text.clone())
                    .on_hover(cx.listener(move |this, hovered: &bool, _window, cx| {
                        this.set_hovered(id, *hovered, cx);
                    }))
                    .child(Icon::new(icon).xsmall().text_color(accent))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .font_medium()
                            .text_color(palette.text)
                            .child(text),
                    )
                    .child(
                        Button::new(SharedString::from(format!("toast-dismiss-{id}")))
                            .ghost()
                            .xsmall()
                            .icon(IconName::X)
                            .tooltip("关闭提示")
                            .accessibility_label("关闭提示")
                            .on_click(cx.listener(move |this, _, _, cx| this.dismiss(id, cx))),
                    ),
            );
        }

        div()
            .id("toast-host")
            .absolute()
            .left_0()
            .right_0()
            .bottom(TOAST_BOTTOM_OFFSET)
            .flex()
            .justify_center()
            .child(stack)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    // Explicit imports only: GPUI's `test` macro must never shadow `#[test]`.
    use super::{MAX_VISIBLE_TOASTS, TOAST_TTL, ToastKind, ToastQueue};
    use std::time::{Duration, Instant};

    fn ids(queue: &ToastQueue) -> Vec<u64> {
        queue.toasts().iter().map(|toast| toast.id()).collect()
    }

    fn texts(queue: &ToastQueue) -> Vec<String> {
        queue
            .toasts()
            .iter()
            .map(|toast| toast.text().to_string())
            .collect()
    }

    #[test]
    fn push_keeps_text_and_kind_oldest_first_with_distinct_ids() {
        let start = Instant::now();
        let mut queue = ToastQueue::new();

        let first = queue.push(ToastKind::Success, "复制完成", start);
        let second = queue.push(ToastKind::Error, "下载未完成", start);

        assert_ne!(first, second);
        assert_eq!(ids(&queue), vec![first, second]);
        assert_eq!(
            queue.toasts().iter().map(|t| t.kind()).collect::<Vec<_>>(),
            vec![ToastKind::Success, ToastKind::Error]
        );
        assert_eq!(texts(&queue), vec!["复制完成", "下载未完成"]);
    }

    #[test]
    fn a_toast_expires_after_2_5_seconds_without_hover() {
        assert_eq!(TOAST_TTL, Duration::from_millis(2_500));

        let start = Instant::now();
        let mut queue = ToastQueue::new();
        queue.push(ToastKind::Success, "复制完成", start);

        assert_eq!(queue.next_expiry(), Some(start + TOAST_TTL));
        assert_eq!(queue.expire(start + Duration::from_millis(2_499)), 0);
        assert_eq!(queue.toasts().len(), 1);

        assert_eq!(queue.expire(start + TOAST_TTL), 1);
        assert!(queue.toasts().is_empty());
        assert_eq!(queue.next_expiry(), None);
    }

    #[test]
    fn hover_freezes_the_countdown_and_resumes_with_the_remainder() {
        let start = Instant::now();
        let mut queue = ToastQueue::new();
        let id = queue.push(ToastKind::Success, "复制完成", start);
        let hovered_at = start + Duration::from_secs(1);
        let left_at = start + Duration::from_secs(10);

        assert!(queue.set_hovered(id, true, hovered_at));
        // A hovered toast is not a pending deadline and cannot expire, no
        // matter how long the pointer rests on it.
        assert_eq!(queue.next_expiry(), None);
        assert_eq!(queue.expire(left_at), 0);
        assert_eq!(queue.toasts().len(), 1);

        // Leaving after 9 s of hover moves the expiry by those 9 s, so the 1.5 s
        // that were left at hover time are still left.
        assert!(queue.set_hovered(id, false, left_at));
        assert_eq!(
            queue.next_expiry(),
            Some(start + TOAST_TTL + Duration::from_secs(9))
        );
        assert_eq!(queue.expire(left_at + Duration::from_millis(1_499)), 0);
        assert_eq!(queue.expire(left_at + Duration::from_millis(1_500)), 1);
        assert!(queue.toasts().is_empty());
    }

    #[test]
    fn repeated_or_unknown_hover_requests_change_nothing() {
        let start = Instant::now();
        let mut queue = ToastQueue::new();
        let id = queue.push(ToastKind::Success, "复制完成", start);

        // Unknown id, and "leave" without having entered.
        assert!(!queue.set_hovered(id + 100, true, start));
        assert!(!queue.set_hovered(id, false, start));
        assert_eq!(queue.next_expiry(), Some(start + TOAST_TTL));

        assert!(queue.set_hovered(id, true, start));
        // Entering twice must not restart the freeze from a later instant.
        assert!(!queue.set_hovered(id, true, start + Duration::from_secs(2)));
        assert!(queue.set_hovered(id, false, start + Duration::from_secs(2)));
        assert_eq!(
            queue.next_expiry(),
            Some(start + TOAST_TTL + Duration::from_secs(2))
        );
        assert!(!queue.set_hovered(id, false, start + Duration::from_secs(3)));
    }

    #[test]
    fn at_most_three_toasts_stay_visible_and_the_oldest_is_dropped() {
        assert_eq!(MAX_VISIBLE_TOASTS, 3);

        let start = Instant::now();
        let mut queue = ToastQueue::new();
        let mut pushed = Vec::new();
        for index in 0..5 {
            pushed.push(queue.push(ToastKind::Success, format!("第 {index} 条"), start));
        }

        assert_eq!(queue.toasts().len(), MAX_VISIBLE_TOASTS);
        assert_eq!(ids(&queue), pushed[2..].to_vec());
        assert_eq!(texts(&queue), vec!["第 2 条", "第 3 条", "第 4 条"]);
    }

    #[test]
    fn dismiss_removes_only_the_named_toast() {
        let start = Instant::now();
        let mut queue = ToastQueue::new();
        let first = queue.push(ToastKind::Success, "一", start);
        let second = queue.push(ToastKind::Success, "二", start);
        let third = queue.push(ToastKind::Success, "三", start);

        assert!(queue.dismiss(second));
        assert_eq!(ids(&queue), vec![first, third]);
        // The id is gone: dismissing it again reports nothing to do.
        assert!(!queue.dismiss(second));
        assert_eq!(texts(&queue), vec!["一", "三"]);
    }

    #[test]
    fn next_expiry_is_the_earliest_unhovered_deadline() {
        let start = Instant::now();
        let mut queue = ToastQueue::new();
        let first = queue.push(ToastKind::Success, "一", start);
        let second = queue.push(ToastKind::Success, "二", start + Duration::from_secs(1));

        assert_eq!(queue.next_expiry(), Some(start + TOAST_TTL));

        assert!(queue.set_hovered(first, true, start));
        assert_eq!(
            queue.next_expiry(),
            Some(start + Duration::from_secs(1) + TOAST_TTL)
        );

        assert!(queue.set_hovered(second, true, start + Duration::from_secs(1)));
        assert_eq!(queue.next_expiry(), None);

        assert!(queue.set_hovered(first, false, start + Duration::from_secs(4)));
        assert_eq!(
            queue.next_expiry(),
            Some(start + TOAST_TTL + Duration::from_secs(4))
        );
    }
}
