use crate::theme::Palette;
use crate::theme::palette::tabular_figures;
use crate::theme::tokens::{RADIUS_PILL, RADIUS_SM};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Icon, Sizable as _, StyledExt as _, h_flex};
use gpui_kit::*;
use gpui_kit::{App, ClickEvent, Div, SharedString, Window, div};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)] // Semantic tones are part of the shared badge contract.
pub(crate) enum BadgeTone {
    Accent,
    Success,
    Warning,
    Danger,
    Neutral,
}

/// Shared compact badge for view-specific semantic colors that are already
/// resolved from the active palette.
pub(crate) fn colored_badge(
    label: impl Into<SharedString>,
    background: gpui_kit::Hsla,
    foreground: gpui_kit::Hsla,
) -> Div {
    div()
        .flex_shrink_0()
        .px_2()
        .py_0p5()
        .rounded(RADIUS_PILL)
        .bg(background)
        .text_size(px(11.))
        .font_medium()
        .text_color(foreground)
        .child(label.into())
}

fn badge_colors(tone: BadgeTone, palette: &Palette) -> (gpui_kit::Hsla, gpui_kit::Hsla) {
    match tone {
        BadgeTone::Accent => (palette.accent_text, palette.accent_soft),
        BadgeTone::Success => (palette.success, palette.success_soft),
        BadgeTone::Warning => (palette.amber, palette.amber_soft),
        BadgeTone::Danger => (palette.danger, palette.danger_soft),
        BadgeTone::Neutral => (palette.text_muted, palette.elevated_bg),
    }
}

pub(crate) fn status_badge(label: impl Into<SharedString>, tone: BadgeTone, cx: &App) -> Div {
    let palette = Palette::current(cx);
    let (foreground, background) = badge_colors(tone, &palette);
    div()
        .px_2()
        .py_0p5()
        .rounded(RADIUS_SM)
        .border_1()
        .border_color(foreground.opacity(0.35))
        .bg(background)
        .text_xs()
        .font_features(tabular_figures())
        .text_color(foreground)
        .child(label.into())
}

pub(crate) fn tone_icon(tone: BadgeTone) -> IconName {
    match tone {
        BadgeTone::Accent => IconName::RefreshCw,
        BadgeTone::Success => IconName::CircleCheck,
        BadgeTone::Warning => IconName::TriangleAlert,
        BadgeTone::Danger => IconName::CircleX,
        BadgeTone::Neutral => IconName::CircleDashed,
    }
}

/// Compact icon-first status tag: the label stays a short noun phrase and the
/// explanatory detail belongs in the owning control's tooltip, not in the badge.
pub(crate) fn status_badge_with_icon(
    icon: IconName,
    label: impl Into<SharedString>,
    tone: BadgeTone,
    cx: &App,
) -> Div {
    let palette = Palette::current(cx);
    let (foreground, background) = badge_colors(tone, &palette);
    h_flex()
        .flex_shrink_0()
        .items_center()
        .gap_1()
        .px_2()
        .py_0p5()
        .rounded(RADIUS_SM)
        .border_1()
        .border_color(foreground.opacity(0.35))
        .bg(background)
        .text_xs()
        .font_features(tabular_figures())
        .text_color(foreground)
        .child(Icon::new(icon).xsmall().text_color(foreground))
        .child(label.into())
}

pub(crate) fn filter_pill(
    id: impl Into<gpui_kit::ElementId>,
    label: impl Into<SharedString>,
    remove_label: impl Into<SharedString>,
    on_remove: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    palette: &Palette,
) -> Div {
    h_flex()
        .items_center()
        .gap_1()
        .pl_2()
        .pr_1()
        .py_0p5()
        .rounded(px(9.))
        .border_1()
        .border_color(palette.border)
        .bg(palette.accent_soft)
        .child(
            div()
                .text_xs()
                .text_color(palette.accent_text)
                .child(label.into()),
        )
        .child(
            Button::new(id)
                .ghost()
                .xsmall()
                .icon(IconName::X)
                .accessibility_label(remove_label)
                .on_click(move |event, window, cx| on_remove(event, window, cx)),
        )
}
