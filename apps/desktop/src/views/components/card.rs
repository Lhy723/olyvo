use crate::theme::Palette;
use crate::theme::tokens::{RADIUS_LG, SPACE_LG};
use gpui_kit::component::v_flex;
use gpui_kit::*;
use gpui_kit::{Div, Hsla, Pixels, px};
fn card_surface(p: &Palette, bg: Hsla, pad: Pixels, gap: Pixels, radius: Pixels) -> Div {
    v_flex()
        .w_full()
        .gap(gap)
        .p(pad)
        .rounded(radius)
        .bg(bg)
        .border_1()
        .border_color(p.border)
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
