#![allow(dead_code)] // Shared primitive retained for behavior-neutral migration.
use crate::theme::Palette;
use crate::theme::tokens::RADIUS_SM;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Sizable as _, h_flex};
use gpui_kit::*;
use gpui_kit::{App, ElementId, SharedString, Window};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// How long a successful copy keeps its check icon before restoring Copy.
pub(crate) const COPY_CONFIRM_MS: u64 = 800;

/// Pure, clock-injected lifetime of a copied control's temporary check icon.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CopyConfirmation {
    started_at: Instant,
}

impl CopyConfirmation {
    pub(crate) const fn new(started_at: Instant) -> Self {
        Self { started_at }
    }

    pub(crate) fn is_confirmed_at(self, now: Instant) -> bool {
        now.saturating_duration_since(self.started_at) < Duration::from_millis(COPY_CONFIRM_MS)
    }
}

/// Small reusable control state with an exact 800 ms lifetime. Each click
/// invalidates the previous expiry generation, so stale timers cannot restore
/// the icon while a newer copy confirmation is still active.
pub(crate) struct CopyFeedbackState {
    confirmation: Option<CopyConfirmation>,
    generation: u64,
}

impl CopyFeedbackState {
    pub(crate) fn new() -> Self {
        Self {
            confirmation: None,
            generation: 0,
        }
    }

    pub(crate) fn is_confirmed_at(&self, now: Instant) -> bool {
        self.confirmation
            .is_some_and(|confirmation| confirmation.is_confirmed_at(now))
    }

    pub(crate) fn begin(&mut self, now: Instant) -> u64 {
        self.confirmation = Some(CopyConfirmation::new(now));
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }

    pub(crate) fn reset(&mut self) {
        self.confirmation = None;
        self.generation = self.generation.wrapping_add(1);
    }

    pub(crate) fn finish_if_current(&mut self, generation: u64, now: Instant) -> bool {
        if self.generation != generation || self.is_confirmed_at(now) {
            return false;
        }
        self.confirmation = None;
        self.generation = self.generation.wrapping_add(1);
        true
    }
}

pub(crate) type CopyPathHandler = Rc<dyn Fn(String, &mut Window, &mut App)>;

pub(crate) struct CopyablePathRow {
    id: ElementId,
    label: SharedString,
    path: String,
    accessibility_label: SharedString,
    mono_font_family: SharedString,
    on_copy: CopyPathHandler,
    feedback: CopyFeedbackState,
    expiry_generation: Option<u64>,
}

impl CopyablePathRow {
    fn new(
        id: ElementId,
        label: SharedString,
        path: String,
        accessibility_label: SharedString,
        mono_font_family: SharedString,
        on_copy: CopyPathHandler,
    ) -> Self {
        Self {
            id,
            label,
            path,
            accessibility_label,
            mono_font_family,
            on_copy,
            feedback: CopyFeedbackState::new(),
            expiry_generation: None,
        }
    }

    fn copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.path.clone();
        (self.on_copy)(path, window, cx);
        let generation = self.feedback.begin(Instant::now());
        self.expiry_generation = Some(generation);
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(COPY_CONFIRM_MS))
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.expiry_generation != Some(generation) {
                    return;
                }
                if view.feedback.finish_if_current(generation, Instant::now()) {
                    view.expiry_generation = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for CopyablePathRow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::current(cx);
        let confirmed = self.feedback.is_confirmed_at(Instant::now());
        h_flex()
            .id(self.id.clone())
            .w_full()
            .min_w_0()
            .items_center()
            .gap_2()
            .px_2p5()
            .py_1p5()
            .rounded(RADIUS_SM)
            .border_1()
            .border_color(palette.border)
            .bg(palette.elevated_bg)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(self.mono_font_family.clone())
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child(self.label.clone()),
            )
            .child(
                Button::new(SharedString::from(format!("{}-copy", self.path)))
                    .ghost()
                    .xsmall()
                    .icon(if confirmed {
                        IconName::CircleCheck
                    } else {
                        IconName::Copy
                    })
                    .tooltip(if confirmed {
                        "已复制"
                    } else {
                        "复制路径"
                    })
                    .accessibility_label(if confirmed {
                        SharedString::from("已复制云端路径")
                    } else {
                        self.accessibility_label.clone()
                    })
                    .on_click(cx.listener(|this, _, window, cx| this.copy(window, cx))),
            )
    }
}

pub(crate) fn copyable_path_row(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    path: String,
    accessibility_label: impl Into<SharedString>,
    mono_font_family: SharedString,
    on_copy: CopyPathHandler,
    cx: &mut App,
) -> AnyElement {
    cx.new(|_| {
        CopyablePathRow::new(
            id.into(),
            label.into(),
            path,
            accessibility_label.into(),
            mono_font_family,
            on_copy,
        )
    })
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{COPY_CONFIRM_MS, CopyConfirmation, CopyFeedbackState};
    use std::time::{Duration, Instant};

    #[test]
    fn copy_check_lasts_exactly_800ms_then_restores() {
        assert_eq!(COPY_CONFIRM_MS, 800);
        let started = Instant::now();
        let confirmation = CopyConfirmation::new(started);
        assert!(confirmation.is_confirmed_at(started));
        assert!(confirmation.is_confirmed_at(started + Duration::from_millis(799)));
        assert!(!confirmation.is_confirmed_at(started + Duration::from_millis(800)));
        assert!(!confirmation.is_confirmed_at(started + Duration::from_secs(1)));
    }

    #[test]
    fn older_clock_samples_do_not_end_copy_confirmation_early() {
        let started = Instant::now();
        let confirmation = CopyConfirmation::new(started);
        assert!(confirmation.is_confirmed_at(started - Duration::from_millis(1)));
        assert!(confirmation.is_confirmed_at(started + Duration::from_millis(400)));
    }

    #[test]
    fn repeated_copy_invalidates_the_previous_expiry() {
        let now = Instant::now();
        let mut state = CopyFeedbackState::new();
        let first = state.begin(now);
        assert_ne!(first, 0);
        assert!(state.is_confirmed_at(now));
        let second = state.begin(now + Duration::from_millis(400));
        assert_ne!(second, first);

        assert!(!state.finish_if_current(first, now + Duration::from_millis(800)));
        assert!(state.is_confirmed_at(now + Duration::from_millis(800)));
        assert!(!state.finish_if_current(second, now + Duration::from_millis(1199)));
        assert!(state.finish_if_current(second, now + Duration::from_millis(1200)));
        assert!(!state.is_confirmed_at(now + Duration::from_millis(1200)));
        assert!(!state.finish_if_current(second, now + Duration::from_secs(2)));
    }

    #[test]
    fn context_reset_clears_the_check_and_stales_the_old_expiry() {
        let now = Instant::now();
        let mut state = CopyFeedbackState::new();
        let old_generation = state.begin(now);
        state.reset();
        assert!(!state.is_confirmed_at(now));
        assert!(!state.finish_if_current(old_generation, now + Duration::from_secs(1)));

        let new_generation = state.begin(now + Duration::from_secs(1));
        assert_ne!(new_generation, old_generation);
        assert!(!state.finish_if_current(old_generation, now + Duration::from_millis(1_400)));
        assert!(
            state.is_confirmed_at(now + Duration::from_millis(1_400)),
            "stale expiry must not clear a newer copy"
        );
    }
}
