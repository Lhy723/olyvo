use crate::theme::Palette;
use crate::theme::tokens::{RADIUS_LG, RADIUS_MD, SPACE_LG, SPACE_MD, SPACE_SM};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;
use gpui_kit::{Div, Hsla, Pixels, px};
fn card_surface(p: &Palette, bg: Hsla, pad: Pixels, gap: Pixels, radius: Pixels) -> Div {
    card_surface_with_border(bg, p.border, pad, gap, radius)
}

fn card_surface_with_border(
    bg: Hsla,
    border: Hsla,
    pad: Pixels,
    gap: Pixels,
    radius: Pixels,
) -> Div {
    v_flex()
        .w_full()
        .gap(gap)
        .p(pad)
        .rounded(radius)
        .bg(bg)
        .border_1()
        .border_color(border)
}
pub(crate) fn section_card(palette: &Palette) -> Div {
    card_surface(palette, palette.elevated_bg, SPACE_LG, px(10.), RADIUS_LG).min_w_0()
}
pub(crate) fn compact_section_card(palette: &Palette, padding: Pixels, gap: Pixels) -> Div {
    card_surface(palette, palette.elevated_bg, padding, gap, px(10.))
}
pub(crate) fn record_card(palette: &Palette, padding: Pixels, gap: Pixels) -> Div {
    card_surface(palette, palette.elevated_bg, padding, gap, px(8.))
}
pub(crate) fn workspace_card(palette: &Palette, padding: Pixels) -> Div {
    card_surface(palette, palette.elevated_bg, padding, px(12.), px(10.))
}
pub(crate) fn outlined_section_card(palette: &Palette) -> Div {
    card_surface(palette, palette.card_bg, SPACE_LG, px(12.), RADIUS_LG)
}
pub(crate) fn record_row_card(palette: &Palette, padding: Pixels) -> Div {
    h_flex()
        .w_full()
        .min_w_0()
        .items_center()
        .gap(SPACE_MD)
        .p(padding)
        .rounded(RADIUS_MD)
        .bg(palette.card_bg)
        .border_1()
        .border_color(palette.border)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NoticeTone {
    Accent,
    Success,
    Warning,
    Danger,
}

/// Shared tonal surface for inline notices and explicit confirmation cards.
/// Content and actions stay with the caller so IDs, copy and callbacks remain
/// view-owned; only radius, border, spacing and light/dark colors are unified.
pub(crate) fn notice_card(palette: &Palette, tone: NoticeTone) -> Div {
    let (background, border) = match tone {
        NoticeTone::Accent => (palette.accent_soft, palette.accent),
        NoticeTone::Success => (palette.success_soft, palette.success),
        NoticeTone::Warning => (palette.amber_soft, palette.amber),
        NoticeTone::Danger => (palette.danger_soft, palette.danger),
    };
    card_surface_with_border(background, border, SPACE_MD, SPACE_SM, RADIUS_MD)
}
