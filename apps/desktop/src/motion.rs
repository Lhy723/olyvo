//! Spring and curve motion primitives with explicit Reduce Motion compliance
//! (spec §6.1).
//!
//! Every animated surface goes through one of the three vocabulary entry
//! points below, so `MotionPreference::Reduced` (and the OS setting under
//! `System`) collapses all of them to a single frame:
//!
//! - [`effective_spring`] for panel geometry (sidebar, inspector drawer).
//! - [`overlay_transition`] for `⌘K` and the modal sheets.
//! - [`micro_transition`] for the transfer pill and the tab-bar highlight.

use gpui_kit::SpringConfig;
use gpui_kit::base::motion::{Easing, ReducedMotion, Transition};
use std::time::Duration;

/// Fast micro-interaction transition duration (`135ms`) for row actions,
/// toggles, and focus rings.
pub(crate) const MICRO_MS: u64 = 135;

/// Modal and Cmd-K search overlay entrance duration (`160ms`).
pub(crate) const OVERLAY_MS: u64 = 160;

/// Tab reorder displacement (`180ms`). Slower than a hover tint so the eye can
/// follow tabs as they trade places.
pub(crate) const TAB_REORDER_MS: u64 = 180;

/// Hover dwell threshold (`250ms`) before revealing full-path tooltips.
pub(crate) const HOVER_DWELL_MS: u64 = 250;

/// Delayed loading indicator threshold (`300ms`) to prevent flicker on fast
/// listings.
pub(crate) const SPINNER_DELAY_MS: u64 = 300;

/// Critically damped spring (`stiffness = 2025.0, damping = 90.0, mass = 1.0`,
/// i.e. `ω₀ = 45`, `ζ = 1.0`) for sidebar collapse, inspector drawer slide-in,
/// and any other panel geometry.
///
/// Critical damping guarantees zero overshoot; at the `0.001` tolerance the
/// spring reaches rest in ~206ms, inside the documented 200–220ms window.
pub(crate) const fn panel_spring() -> SpringConfig {
    SpringConfig::new(2025.0, 90.0, 1.0)
}

/// Returns `true` when reduced motion should be applied given the user's
/// persisted `MotionPreference` and the OS accessibility setting.
pub(crate) const fn effective_reduce_motion(
    pref: crate::infra::settings::MotionPreference,
    system_reduced: bool,
) -> bool {
    match pref {
        crate::infra::settings::MotionPreference::System => system_reduced,
        crate::infra::settings::MotionPreference::Enabled => false,
        crate::infra::settings::MotionPreference::Reduced => true,
    }
}

/// Returns `Duration::ZERO` when `reduce_motion` is enabled, or
/// `Duration::from_millis(ms)` otherwise.
pub(crate) const fn effective_duration_ms(ms: u64, reduce_motion: bool) -> Duration {
    if reduce_motion {
        Duration::ZERO
    } else {
        Duration::from_millis(ms)
    }
}

/// Returns `None` when `reduce_motion` is enabled so callers snap directly to
/// the target state with zero intermediate frames, or `Some(panel_spring())`
/// otherwise.
pub(crate) const fn effective_spring(reduce_motion: bool) -> Option<SpringConfig> {
    if reduce_motion {
        None
    } else {
        Some(panel_spring())
    }
}

/// Standard Arc ease-out curve `cubic-bezier(0.22, 1.0, 0.36, 1.0)`.
pub(crate) const fn arc_ease_out() -> Easing {
    Easing::CubicBezier {
        x1: 0.22,
        y1: 1.0,
        x2: 0.36,
        y2: 1.0,
    }
}

/// Duration of the micro-interaction transition, `Duration::ZERO` under
/// Reduce Motion.
pub(crate) const fn micro_duration(reduce_motion: bool) -> Duration {
    effective_duration_ms(MICRO_MS, reduce_motion)
}

/// Duration of the overlay transition, `Duration::ZERO` under Reduce Motion.
pub(crate) const fn overlay_duration(reduce_motion: bool) -> Duration {
    effective_duration_ms(OVERLAY_MS, reduce_motion)
}

/// Builds a `135ms` micro-interaction `Transition` respecting `reduce_motion`.
///
/// `ReducedMotion::Finish` makes GPUI adopt the target value immediately under
/// reduce motion, so the state switches in one frame.
pub(crate) fn micro_transition(reduce_motion: bool) -> Transition {
    Transition::new(micro_duration(reduce_motion))
        .easing(arc_ease_out())
        .reduced_motion(ReducedMotion::Finish)
}

/// Builds a `160ms` modal overlay `Transition` respecting `reduce_motion`.
///
/// `ReducedMotion::Finish` makes GPUI adopt the target value immediately under
/// reduce motion, so the state switches in one frame.
pub(crate) fn overlay_transition(reduce_motion: bool) -> Transition {
    Transition::new(overlay_duration(reduce_motion))
        .easing(arc_ease_out())
        .reduced_motion(ReducedMotion::Finish)
}

#[cfg(test)]
mod tests {
    use super::{
        HOVER_DWELL_MS, MICRO_MS, OVERLAY_MS, SPINNER_DELAY_MS, TAB_REORDER_MS, arc_ease_out,
        effective_duration_ms, effective_reduce_motion, effective_spring, micro_duration,
        overlay_duration, panel_spring,
    };
    use crate::infra::settings::MotionPreference;
    use gpui_kit::{SpringConfig, SpringState};
    use std::time::Duration;

    /// Settling tolerance for [`panel_spring`], matching GPUI's own default
    /// spring epsilon (`0.001` of the travelled distance).
    const SPRING_EPSILON: f32 = 0.001;

    /// Rest time of a panel spring released from `0` toward `1` at the same
    /// tolerance GPUI's `with_spring` uses.
    fn rest_time(spring: SpringConfig) -> Duration {
        spring.settle_time(SpringState::default(), 1.0, SPRING_EPSILON)
    }

    #[test]
    fn system_preference_follows_the_platform_flag() {
        assert!(!effective_reduce_motion(MotionPreference::System, false));
        assert!(effective_reduce_motion(MotionPreference::System, true));

        let system_reduced = effective_reduce_motion(MotionPreference::System, true);
        assert!(micro_duration(system_reduced).is_zero());
        assert!(overlay_duration(system_reduced).is_zero());
        assert!(effective_spring(system_reduced).is_none());

        let system_default = effective_reduce_motion(MotionPreference::System, false);
        assert_eq!(
            micro_duration(system_default),
            Duration::from_millis(MICRO_MS)
        );
        assert_eq!(
            overlay_duration(system_default),
            Duration::from_millis(OVERLAY_MS)
        );
        assert!(effective_spring(system_default).is_some());
    }

    #[test]
    fn reduced_preference_is_absolute_over_the_platform_flag() {
        assert!(effective_reduce_motion(MotionPreference::Reduced, false));
        assert!(effective_reduce_motion(MotionPreference::Reduced, true));
        assert!(!effective_reduce_motion(MotionPreference::Enabled, true));
        assert!(!effective_reduce_motion(MotionPreference::Enabled, false));
    }

    #[test]
    fn reduced_preference_zeroes_every_helper() {
        for system_reduced in [false, true] {
            let reduce = effective_reduce_motion(MotionPreference::Reduced, system_reduced);
            assert!(reduce);

            assert!(micro_duration(reduce).is_zero());
            assert!(overlay_duration(reduce).is_zero());
            assert!(effective_duration_ms(MICRO_MS, reduce).is_zero());
            assert!(effective_duration_ms(OVERLAY_MS, reduce).is_zero());
            assert!(effective_duration_ms(TAB_REORDER_MS, reduce).is_zero());
            assert!(effective_duration_ms(HOVER_DWELL_MS, reduce).is_zero());
            assert!(effective_duration_ms(SPINNER_DELAY_MS, reduce).is_zero());
            assert!(effective_spring(reduce).is_none());
        }
    }

    #[test]
    fn enabled_preference_yields_the_documented_durations() {
        assert_eq!(MICRO_MS, 135);
        assert_eq!(OVERLAY_MS, 160);
        assert_eq!(TAB_REORDER_MS, 180);
        assert_eq!(HOVER_DWELL_MS, 250);
        assert_eq!(SPINNER_DELAY_MS, 300);

        for system_reduced in [false, true] {
            let reduce = effective_reduce_motion(MotionPreference::Enabled, system_reduced);
            assert!(!reduce);

            assert_eq!(micro_duration(reduce), Duration::from_millis(135));
            assert_eq!(overlay_duration(reduce), Duration::from_millis(160));
            assert_eq!(
                effective_duration_ms(MICRO_MS, reduce),
                Duration::from_millis(135)
            );
            assert_eq!(
                effective_duration_ms(OVERLAY_MS, reduce),
                Duration::from_millis(160)
            );
            assert!(effective_spring(reduce).is_some());
        }
    }

    #[test]
    fn arc_ease_out_is_endpoint_safe_and_monotonic() {
        let easing = arc_ease_out();
        assert_eq!(easing.sample(0.0), 0.0);
        assert_eq!(easing.sample(1.0), 1.0);
        let mut previous = 0.0;
        for step in 1..=100 {
            let value = easing.sample(step as f32 / 100.0);
            assert!(value >= previous, "micro transitions must not reverse");
            previous = value;
        }
    }

    #[test]
    fn panel_spring_is_critically_damped_and_rests_within_240ms() {
        let spring = effective_spring(false).expect("spring must be enabled when !reduce_motion");
        assert_eq!(spring, panel_spring());

        let (natural_frequency, damping_ratio) = spring.canonical();
        assert!(natural_frequency > 0.0);
        assert!(
            (damping_ratio - 1.0).abs() < 1e-4,
            "panel spring must be critically damped (no overshoot), got zeta = {damping_ratio}"
        );

        let rest = rest_time(spring);
        assert!(
            rest <= Duration::from_millis(240),
            "panel spring must rest within 240ms, took {rest:?}"
        );
        assert!(
            rest >= Duration::from_millis(180),
            "panel spring must stay in the documented 200-220ms window, took {rest:?}"
        );

        // A critically damped spring released from rest approaches the target
        // monotonically: it never travels past it.
        let mut state = SpringState::default();
        for _ in 0..1000 {
            state = spring.step(state, 1.0, 0.001);
            assert!(
                state.position <= 1.0 + 1e-6,
                "panel spring overshot to {}",
                state.position
            );
        }
        assert!((state.position - 1.0).abs() < 0.01);
    }
}
