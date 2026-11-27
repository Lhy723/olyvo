use crate::theme::Palette;
use crate::theme::tokens::RADIUS_MD;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    Icon, Sizable as _, StyledExt as _, alert::Alert, h_flex, spinner::Spinner, v_flex,
};
use gpui_kit::*;
use gpui_kit::{AnyElement, Div, SharedString, div, px};
pub(crate) fn empty_panel(
    icon: IconName,
    title: impl Into<SharedString>,
    hint: impl Into<SharedString>,
    palette: &Palette,
) -> Div {
    v_flex()
        .w_full()
        .items_center()
        .justify_center()
        .gap_2()
        .py_8()
        .child(Icon::new(icon).large().text_color(palette.text_subtle))
        .child(
            div()
                .text_sm()
                .font_medium()
                .text_color(palette.text)
                .child(title.into()),
        )
        .child(
            div()
                .text_xs()
                .text_color(palette.text_muted)
                .child(hint.into()),
        )
}
pub(crate) fn inline_empty_state(message: impl Into<SharedString>, palette: &Palette) -> Div {
    div()
        .w_full()
        .py_3()
        .text_xs()
        .text_color(palette.text_muted)
        .child(message.into())
}
pub(crate) fn compact_empty_box(message: impl Into<SharedString>, palette: &Palette) -> Div {
    v_flex()
        .w_full()
        .items_center()
        .justify_center()
        .py_6()
        .rounded(RADIUS_MD)
        .bg(palette.card_bg)
        .border_1()
        .border_color(palette.border)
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
