//! Single-field rename modal shared by the sidebar's two user-named lists.
//!
//! "常用位置" aliases and "智能视图" titles are both edited straight from the
//! sidebar, and both live in a private `0600` store the shell owns. This sheet
//! only collects one bounded, control-character-free name and hands it back;
//! the store stays the only writer, so a name that fails validation there is
//! still refused even if it slips through this form.

use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    Disableable as _, Icon, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use gpui_kit::*;
use std::rc::Rc;

/// Hands the accepted name back to the shell, which owns the store.
pub(crate) type RenameSubmitHandler = Rc<dyn Fn(String, &mut Window, &mut App)>;

/// Why the typed name cannot be saved yet, or `None` when it can.
///
/// Mirrors the store's own rule (`infra::clean_private_text`) so the field can
/// say what is wrong while typing instead of only after a refused write.
pub(crate) fn rename_name_error(raw: &str, max_chars: usize) -> Option<&'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Some("名称不能为空");
    }
    if trimmed.chars().count() > max_chars {
        return Some("名称过长，请缩短后再试");
    }
    if trimmed.chars().any(char::is_control) {
        return Some("名称不能包含控制字符");
    }
    None
}

/// The modal body: one input, one live verdict, one confirm button.
pub(crate) struct SidebarRenameSheet {
    input: Entity<InputState>,
    hint: &'static str,
    max_chars: usize,
    error: Option<&'static str>,
    on_submit: RenameSubmitHandler,
    _sub: Subscription,
}

impl SidebarRenameSheet {
    fn new(
        prefill: &str,
        hint: &'static str,
        max_chars: usize,
        on_submit: RenameSubmitHandler,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(prefill.to_owned())
                .placeholder("输入新的名称")
        });
        let _sub = cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                this.revalidate(cx);
                cx.notify();
            }
        });
        Self {
            input,
            hint,
            max_chars,
            error: None,
            on_submit,
            _sub,
        }
    }

    fn revalidate(&mut self, cx: &App) {
        let value = self.input.read(cx).value().to_string();
        self.error = rename_name_error(&value, self.max_chars);
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.input.read(cx).value().to_string();
        if let Some(error) = rename_name_error(&value, self.max_chars) {
            self.error = Some(error);
            cx.notify();
            return;
        }
        let on_submit = self.on_submit.clone();
        on_submit(value.trim().to_owned(), window, cx);
        window.close_dialog(cx);
    }

    pub(crate) fn focus_input(&self, window: &mut Window, cx: &mut App) {
        self.input.read(cx).focus_handle(cx).focus(window, cx);
    }
}

impl Render for SidebarRenameSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::current(cx);
        let hint_color = if self.error.is_some() {
            p.danger
        } else {
            p.text_muted
        };
        let verdict = self.error.unwrap_or(self.hint);
        v_flex()
            .id("sidebar-rename-sheet")
            .w_full()
            .gap_2()
            .child(
                div()
                    .w_full()
                    .child(Input::new(&self.input).small().cleanable(true)),
            )
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_1p5()
                    .child(Icon::new(IconName::Info).xsmall().text_color(hint_color))
                    .child(
                        div()
                            .truncate()
                            .text_xs()
                            .text_color(hint_color)
                            .child(verdict),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("sidebar-rename-cancel")
                            .small()
                            .label("取消")
                            .accessibility_label("取消重命名")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("sidebar-rename-submit")
                            .primary()
                            .small()
                            .label("保存名称")
                            .accessibility_label("保存新的名称")
                            .disabled(self.error.is_some())
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    ),
            )
    }
}

/// Opens the rename modal prefilled with the name the row shows now.
pub(crate) fn open_sidebar_rename_sheet(
    title: &'static str,
    hint: &'static str,
    prefill: &str,
    max_chars: usize,
    on_submit: RenameSubmitHandler,
    window: &mut Window,
    cx: &mut App,
) {
    let sheet = cx
        .new(|cx| SidebarRenameSheet::new(prefill, hint, max_chars, on_submit.clone(), window, cx));
    sheet.update(cx, |sheet, cx| sheet.focus_input(window, cx));
    window.open_dialog(cx, move |dialog, _window, _cx| {
        dialog.title(title).w(px(420.)).child(sheet.clone())
    });
}

#[cfg(test)]
mod tests {
    use super::rename_name_error;

    #[test]
    fn a_name_is_accepted_only_when_it_is_bounded_and_printable() {
        assert_eq!(rename_name_error("  合同  ", 60), None);
        assert_eq!(rename_name_error("", 60), Some("名称不能为空"));
        assert_eq!(rename_name_error("   ", 60), Some("名称不能为空"));
        assert_eq!(
            rename_name_error("带\n换行", 60),
            Some("名称不能包含控制字符")
        );
        let too_long = "长".repeat(61);
        assert_eq!(
            rename_name_error(&too_long, 60),
            Some("名称过长，请缩短后再试")
        );
        // The limit counts characters, not bytes: 60 CJK characters fit.
        let at_limit = "长".repeat(60);
        assert_eq!(rename_name_error(&at_limit, 60), None);
    }
}
