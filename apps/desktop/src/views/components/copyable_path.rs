#![allow(dead_code)] // Shared primitive retained for behavior-neutral migration.
use crate::theme::Palette;
use crate::theme::tokens::RADIUS_SM;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Sizable as _, h_flex};
use gpui_kit::*;
use gpui_kit::{App, Div, ElementId, SharedString, Stateful, Window, div};
use std::rc::Rc;
pub(crate) type CopyPathHandler = Rc<dyn Fn(String, &mut Window, &mut App)>;
pub(crate) fn copyable_path_row(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    path: String,
    accessibility_label: impl Into<SharedString>,
    mono_font_family: SharedString,
    on_copy: CopyPathHandler,
    palette: &Palette,
) -> Stateful<Div> {
    let copy_path = path.clone();
    h_flex()
        .id(id)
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
                .font_family(mono_font_family)
                .text_xs()
                .text_color(palette.text_muted)
                .child(label.into()),
        )
        .child(
            Button::new(SharedString::from(format!("{}-copy", path)))
                .ghost()
                .xsmall()
                .icon(IconName::Copy)
                .tooltip("复制路径")
                .accessibility_label(accessibility_label)
                .on_click(move |_, window, cx| on_copy(copy_path.clone(), window, cx)),
        )
}
