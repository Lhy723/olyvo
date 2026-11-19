//! Shared visual design tokens and primitives.
//!
//! Every route draws from this module so spacing, dimensions, surfaces and
//! number rendering stay consistent. Colors always come from the active theme
//! ([`ActiveTheme`]); there are no hardcoded hex values. The layout dimensions
//! match the approved `docs/DESIGN.md` contract — in particular the 34 px
//! title bar stays aligned with macOS traffic lights and the 44 px toolbar is
//! intentionally retained.

use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, v_flex};
use gpui_kit::*;
use std::sync::Arc;

/// DESIGN.md toolbar height.
pub(crate) const TOOLBAR_HEIGHT: Pixels = px(44.);
/// DESIGN.md sidebar and inspector widths.
pub(crate) const SIDEBAR_WIDTH: Pixels = px(220.);
pub(crate) const INSPECTOR_WIDTH: Pixels = px(300.);
/// A focused search field is easier to scan when it has a bounded width.
pub(crate) const SEARCH_MAX_WIDTH: Pixels = px(640.);
/// Minimum width for a dashboard/info card.
pub(crate) const CARD_MIN_WIDTH: Pixels = px(260.);
/// Expanded transfer dock ceiling.
pub(crate) const DOCK_MAX_HEIGHT: Pixels = px(320.);

/// OpenType tabular figures. Numeric columns and counters must not shift
/// horizontally as values change; Kit uses the same `tnum` feature internally.
pub(crate) fn tabular_figures() -> FontFeatures {
    FontFeatures(Arc::new(vec![("tnum".into(), 1)]))
}

/// Apply the small, global theme adjustments that give the whole app a calmer,
/// more consistent rhythm. Safe to call again after a light/dark switch, which
/// reloads the palette and resets these fields.
pub(crate) fn apply_theme_tuning(cx: &mut App) {
    gpui_kit::component::Theme::update(cx, |theme| {
        // Slightly rounder surfaces and cards than the Kit default, without
        // changing any color semantics.
        theme.radius = px(6.);
        theme.radius_lg = px(10.);
    });
}

/// The shared elevated-card surface. All dashboard/info cards use the same
/// border, radius and translucent fill so cards from different routes line up.
pub(crate) fn card_surface(theme: &gpui_kit::component::Theme) -> Hsla {
    theme.muted.opacity(0.35)
}

/// A single empty-state idiom: centered icon, clear title, optional hint.
/// Replaces the several ad-hoc empty states that differed in icon size and
/// text color across Browse, Search, Recent and the destination picker.
pub(crate) fn empty_state(
    icon: IconName,
    title: impl Into<SharedString>,
    hint: Option<SharedString>,
    cx: &App,
) -> Div {
    let theme = cx.theme();
    let mut this = v_flex()
        .w_full()
        .flex_1()
        .items_center()
        .justify_center()
        .gap_2()
        .py_10()
        .child(
            Icon::new(icon)
                .large()
                .text_color(theme.muted_foreground.opacity(0.7)),
        )
        .child(
            div()
                .text_sm()
                .font_medium()
                .text_color(theme.foreground)
                .child(title.into()),
        );
    if let Some(hint) = hint {
        this = this.child(
            div()
                .max_w(px(360.))
                .text_center()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(hint),
        );
    }
    this
}

#[cfg(test)]
mod tests {
    use super::tabular_figures;
    use super::{CARD_MIN_WIDTH, DOCK_MAX_HEIGHT, INSPECTOR_WIDTH, SEARCH_MAX_WIDTH};
    use super::{SIDEBAR_WIDTH, TOOLBAR_HEIGHT};
    use gpui_kit::px;

    #[test]
    fn tabular_figures_enables_tnum() {
        let features = tabular_figures();
        let list = features.tag_value_list();
        assert!(list.iter().any(|(tag, value)| tag == "tnum" && *value == 1));
    }

    #[test]
    fn layout_dimensions_match_design_contract() {
        assert_eq!(TOOLBAR_HEIGHT, px(44.));
        assert_eq!(SIDEBAR_WIDTH, px(220.));
        assert_eq!(INSPECTOR_WIDTH, px(300.));
        // Bounded widths keep search/cards readable on wide windows.
        assert!(SEARCH_MAX_WIDTH > CARD_MIN_WIDTH);
        assert!(DOCK_MAX_HEIGHT > TOOLBAR_HEIGHT);
    }
}
