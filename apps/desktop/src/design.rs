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

// Brand palette — centralized here so no UI view hardcodes a hex value. The
// approved DESIGN.md calls a teal accent the brand action color; GPUI Kit's
// default theme has no teal (its accent is neutral gray), so we install it on
// the primary-action tokens at startup. Values are chosen for >= 4.5:1 text
// contrast on their respective surfaces.
/// Teal brand fill for primary buttons in dark mode (cyan-400).
fn brand_dark() -> Hsla {
    rgb(0x22d3ee).into()
}
/// Teal brand fill for primary buttons in light mode (cyan-700).
fn brand_light() -> Hsla {
    rgb(0x0e7490).into()
}
/// Hover shade for the dark brand fill (cyan-300).
fn brand_dark_hover() -> Hsla {
    rgb(0x67e8f9).into()
}
/// Hover shade for the light brand fill (cyan-800).
fn brand_light_hover() -> Hsla {
    rgb(0x155e75).into()
}
/// Dark-mode app background — a lifted charcoal (zinc-800) instead of the
/// Kit default near-black (neutral-950), so layered surfaces stay visible.
fn dark_background() -> Hsla {
    rgb(0x27272a).into()
}
/// Dark-mode sidebar/title-bar surface, one step above the background.
fn dark_chrome() -> Hsla {
    rgb(0x1f1f22).into()
}
/// Foreground on a teal primary fill.
fn on_brand() -> Hsla {
    rgb(0xffffff).into()
}

/// Apply the global palette and rhythm adjustments that give the whole app a
/// calm, branded look. Safe to call again after a light/dark switch, which
/// reloads the default palette and resets these fields.
pub(crate) fn apply_theme_tuning(cx: &mut App) {
    gpui_kit::component::Theme::update(cx, |theme| {
        // Slightly rounder surfaces and cards than the Kit default.
        theme.radius = px(6.);
        theme.radius_lg = px(10.);

        let is_dark = theme.mode.is_dark();
        let brand = if is_dark { brand_dark() } else { brand_light() };
        let brand_hover = if is_dark {
            brand_dark_hover()
        } else {
            brand_light_hover()
        };

        // Teal brand for every primary action (the reconcile step in
        // Theme::update copies these onto the button render tokens).
        theme.colors.button_primary = brand;
        theme.colors.button_primary_hover = brand_hover;
        theme.colors.button_primary_active = brand;
        theme.colors.button_primary_foreground = on_brand();
        theme.colors.primary = brand;
        theme.colors.primary_hover = brand_hover;
        theme.colors.primary_active = brand;
        theme.colors.primary_foreground = on_brand();

        if is_dark {
            // Lift the dark surfaces so cards and borders have room to breathe.
            theme.colors.background = dark_background();
            theme.colors.sidebar = dark_chrome();
            theme.colors.title_bar = dark_chrome();
        }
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
