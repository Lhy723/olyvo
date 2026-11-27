use crate::theme::Palette;
use crate::theme::tokens::RADIUS_MD;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    Icon, Sizable as _, Size, StyledExt as _, alert::Alert, h_flex, spinner::Spinner, v_flex,
};
use gpui_kit::*;
use gpui_kit::{AnyElement, Div, SharedString, div, px};

/// Soft accent disc that gives an empty state a focal point without competing
/// with the primary copy. The glyph stays on `palette.text`: `accent_text` over
/// this tinted disc drops below WCAG AA on the light elevated/sidebar surfaces,
/// while the text token clears 4.5:1 on every surface in both palettes.
fn soft_icon_disc(icon: IconName, disc: Pixels, glyph: Size, palette: &Palette) -> Div {
    div()
        .size(disc)
        .rounded_full()
        .bg(palette.accent_soft)
        .flex()
        .items_center()
        .justify_center()
        .child(Icon::new(icon).with_size(glyph).text_color(palette.text))
}

/// Centered empty state with the shared visual hierarchy: soft icon disc,
/// primary title, secondary hint, and at most one caller-supplied primary
/// action. The action is an `AnyElement` so its id, copy and callback stay with
/// the view that owns the flow.
pub(crate) fn empty_panel_with_action(
    icon: IconName,
    title: impl Into<SharedString>,
    hint: impl Into<SharedString>,
    action: Option<AnyElement>,
    palette: &Palette,
) -> Div {
    let mut panel = v_flex()
        .w_full()
        .items_center()
        .justify_center()
        .gap_2()
        .py_8()
        .child(soft_icon_disc(icon, px(44.), Size::Large, palette))
        .child(
            div()
                .max_w(px(420.))
                .text_center()
                .text_base()
                .font_semibold()
                .text_color(palette.text)
                .child(title.into()),
        )
        .child(
            div()
                .max_w(px(420.))
                .text_center()
                .text_xs()
                .text_color(palette.text_muted)
                .child(hint.into()),
        );
    if let Some(action) = action {
        panel = panel.child(action);
    }
    panel
}

pub(crate) fn empty_panel(
    icon: IconName,
    title: impl Into<SharedString>,
    hint: impl Into<SharedString>,
    palette: &Palette,
) -> Div {
    empty_panel_with_action(icon, title, hint, None, palette)
}
pub(crate) fn inline_empty_state(message: impl Into<SharedString>, palette: &Palette) -> Div {
    h_flex()
        .w_full()
        .items_center()
        .gap_2()
        .py_3()
        .child(soft_icon_disc(
            IconName::Info,
            px(28.),
            Size::Small,
            palette,
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_xs()
                .text_color(palette.text_muted)
                .child(message.into()),
        )
}
pub(crate) fn compact_empty_box(message: impl Into<SharedString>, palette: &Palette) -> Div {
    v_flex()
        .w_full()
        .items_center()
        .justify_center()
        .gap_2()
        .py_6()
        .rounded(RADIUS_MD)
        .bg(palette.card_bg)
        .border_1()
        .border_color(palette.border)
        .child(soft_icon_disc(
            IconName::Info,
            px(36.),
            Size::Medium,
            palette,
        ))
        .child(
            div()
                .max_w(px(520.))
                .text_center()
                .text_xs()
                .text_color(palette.text_muted)
                .child(message.into()),
        )
}
pub(crate) fn inline_status_panel(message: impl Into<SharedString>, palette: &Palette) -> Div {
    h_flex()
        .w_full()
        .items_center()
        .gap_2()
        .px_3()
        .py_2()
        .rounded(RADIUS_MD)
        .border_1()
        .border_color(palette.border)
        .bg(palette.elevated_bg)
        .child(Spinner::new().small())
        .child(
            div()
                .text_xs()
                .text_color(palette.text_muted)
                .child(message.into()),
        )
}
pub(crate) fn empty_or_error_panel(
    id: &'static str,
    title: impl Into<SharedString>,
    message: impl Into<SharedString>,
    next_step: Option<SharedString>,
    action: Option<AnyElement>,
    palette: &Palette,
) -> Div {
    let mut panel = v_flex()
        .w_full()
        .gap_2()
        .p_3()
        .rounded(RADIUS_MD)
        .border_1()
        .border_color(palette.danger.opacity(0.4))
        .bg(palette.danger_soft)
        .child(Alert::error(id, message.into()).title(title.into()));
    if let Some(next_step) = next_step {
        panel = panel.child(
            h_flex()
                .w_full()
                .min_w_0()
                .gap_1()
                .text_xs()
                .text_color(palette.text_muted)
                .child(next_step),
        );
    }
    if let Some(action) = action {
        panel = panel.child(action);
    }
    panel
}

#[cfg(test)]
mod tests {
    use crate::theme::Palette;

    #[test]
    fn soft_icon_disc_glyph_clears_wcag_aa_on_every_surface() {
        for is_dark in [true, false] {
            let palette = Palette::for_mode(is_dark);
            for surface in [palette.card_bg, palette.elevated_bg, palette.sidebar_bg] {
                let disc = surface.blend(palette.accent_soft);
                let ratio = Palette::contrast_ratio(palette.text, disc);
                assert!(
                    ratio >= 4.5,
                    "is_dark={is_dark} text/accent_soft contrast {ratio:.2} < 4.5"
                );
            }
        }
    }
}
