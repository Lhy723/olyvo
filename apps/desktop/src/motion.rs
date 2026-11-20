//! Spring and curve motion primitives with explicit Reduce Motion compliance
//! (spec §6.1).

#![allow(dead_code)]

use gpui_kit::SpringConfig;
use gpui_kit::base::motion::{Easing, ReducedMotion, Transition};
use std::time::Duration;

/// Fast micro-interaction transition duration (`135ms`) for row actions,
/// toggles, and focus rings.
pub(crate) const MICRO_MS: u64 = 135;

/// Modal and Cmd-K search overlay entrance duration (`160ms`).
pub(crate) const OVERLAY_MS: u64 = 160;

/// Hover dwell threshold (`250ms`) before revealing full-path tooltips.
pub(crate) const HOVER_DWELL_MS: u64 = 250;

/// Delayed loading indicator threshold (`300ms`) to prevent flicker on fast
/// listings.
pub(crate) const SPINNER_DELAY_MS: u64 = 300;

/// Critically damped spring (`stiffness = 380.0, damping = 32.0, mass = 1.0`,
/// settling in ~200–220ms with zero bounce/overshoot) for sidebar collapse,
/// inspector drawer slide-in, and floating transfer pill expansion.
pub(crate) const fn panel_spring() -> SpringConfig {
    SpringConfig::new(380.0, 32.0, 1.0)
}

/// Returns `true` when reduced motion should be applied given the user's
/// persisted `MotionPreference` and the OS accessibility setting.
pub(crate) const fn effective_reduce_motion(
    pref: crate::settings::MotionPreference,
    system_reduced: bool,
) -> bool {
    match pref {
        crate::settings::MotionPreference::System => system_reduced,
        crate::settings::MotionPreference::Enabled => false,
        crate::settings::MotionPreference::Reduced => true,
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

/// Builds a `135ms` micro-interaction `Transition` respecting `reduce_motion`.
pub(crate) fn micro_transition(reduce_motion: bool) -> Transition {
    Transition::new(effective_duration_ms(MICRO_MS, reduce_motion))
        .easing(arc_ease_out())
        .reduced_motion(ReducedMotion::Finish)
}

/// Builds a `160ms` modal overlay `Transition` respecting `reduce_motion`.
pub(crate) fn overlay_transition(reduce_motion: bool) -> Transition {
    Transition::new(effective_duration_ms(OVERLAY_MS, reduce_motion))
        .easing(arc_ease_out())
        .reduced_motion(ReducedMotion::Finish)
}

#[cfg(test)]
mod tests {
    use super::{
        HOVER_DWELL_MS, MICRO_MS, OVERLAY_MS, SPINNER_DELAY_MS, effective_duration_ms,
        effective_spring, panel_spring,
    };
    use std::time::Duration;

    #[test]
    fn reduce_motion_preference_overrides_system_setting() {
        use crate::settings::MotionPreference;

        assert!(!super::effective_reduce_motion(
            MotionPreference::System,
            false
        ));
        assert!(super::effective_reduce_motion(
            MotionPreference::System,
            true
        ));
        assert!(!super::effective_reduce_motion(
            MotionPreference::Enabled,
            true
        ));
        assert!(super::effective_reduce_motion(
            MotionPreference::Reduced,
            false
        ));
    }

    #[test]
    fn reduce_motion_zeros_durations_and_disables_spring() {
        assert_eq!(MICRO_MS, 135);
        assert_eq!(OVERLAY_MS, 160);
        assert_eq!(HOVER_DWELL_MS, 250);
        assert_eq!(SPINNER_DELAY_MS, 300);

        assert!(effective_duration_ms(MICRO_MS, true).is_zero());
        assert!(effective_duration_ms(OVERLAY_MS, true).is_zero());
        assert_eq!(
            effective_duration_ms(OVERLAY_MS, false),
            Duration::from_millis(160)
        );

        assert!(effective_spring(true).is_none());
        let spring = effective_spring(false).expect("spring must be enabled when !reduce_motion");
        assert_eq!(spring, panel_spring());
        assert_eq!(spring.stiffness, 380.0);
        assert_eq!(spring.damping, 32.0);
        assert_eq!(spring.mass, 1.0);
    }
}
