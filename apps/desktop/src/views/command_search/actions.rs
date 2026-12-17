use super::CommandSearchOverlay;
use crate::models::command_actions::{
    CommandAction, CommandMode, filter_commands, move_command_selection,
    split_command_english_segments,
};
use crate::session::Command;
use crate::theme::palette::{Palette, tabular_figures};
use crate::views::components::empty_panel;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    Icon, Selectable as _, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

impl CommandSearchOverlay {
    pub(super) fn reset_command_mode(&mut self) {
        self.mode = CommandMode::Files;
        self.command_query.clear();
        self.selected_command = 0;
    }

    pub(super) fn set_command_mode(
        &mut self,
        mode: CommandMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.mode == mode {
            self.focus_input(window, cx);
            return;
        }
        self.mode = mode;
        self.command_query.clear();
        self.selected_command = 0;
        if mode == CommandMode::Commands {
            self.search_input
                .update(cx, |input, cx| input.set_value(">", window, cx));
            self.focus_input(window, cx);
        } else {
            let query = self.current_query(cx);
            self.apply_query(query, window, cx);
        }
    }

    pub(super) fn step_command_selection(&mut self, down: bool, cx: &mut Context<Self>) {
        let count = filter_commands(&self.command_query).len();
        self.selected_command = move_command_selection(self.selected_command, count, down);
        cx.notify();
    }

    pub(super) fn execute_command(
        &mut self,
        action: CommandAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let on_command = self.on_command.clone();
        self.clear_input_focus(window, cx);
        self.store
            .update(cx, |store, cx| store.dispatch(Command::CloseSheet, cx));
        self.reset_command_mode();
        on_command(action, window, cx);
    }

    pub(super) fn render_mode_switch(&self, cx: &mut Context<Self>) -> Div {
        h_flex()
            .flex_shrink_0()
            .items_center()
            .gap_0p5()
            .p_0p5()
            .rounded(px(8.))
            .border_1()
            .border_color(Palette::current(cx).border)
            .bg(Palette::current(cx).hover_bg)
            .child(
                Button::new("cmd-search-mode-files")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Search)
                    .label("搜文件")
                    .selected(self.mode == CommandMode::Files)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.set_command_mode(CommandMode::Files, window, cx);
                    })),
            )
            .child(
                Button::new("cmd-search-mode-commands")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Command)
                    .label("搜命令")
                    .selected(self.mode == CommandMode::Commands)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.set_command_mode(CommandMode::Commands, window, cx);
                    })),
            )
    }

    pub(super) fn render_command_body(&self, cx: &mut Context<Self>) -> Div {
        let palette = Palette::current(cx);
        let actions = filter_commands(&self.command_query);
        if actions.is_empty() {
            return empty_panel(
                IconName::Search,
                "没有匹配的命令",
                "试试中文、英文或拼音首字母；只展示已实现的动作。",
                &palette,
            );
        }

        let selected = self.selected_command.min(actions.len() - 1);
        let mut list = v_flex().w_full().gap_1();
        for (index, action) in actions.into_iter().enumerate() {
            let spec = action.spec();
            let is_selected = index == selected;
            list = list.child(
                h_flex()
                    .id(SharedString::from(format!("cmd-search-action-{index}")))
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .gap_2p5()
                    .px_2p5()
                    .py_1p5()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(if is_selected {
                        palette.accent.opacity(0.35)
                    } else {
                        palette.border
                    })
                    .bg(if is_selected {
                        palette.selected_bg
                    } else {
                        palette.card_bg
                    })
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.execute_command(action, window, cx);
                        }),
                    )
                    .child(
                        Icon::new(Self::command_icon(action, palette.is_dark))
                            .small()
                            .text_color(if is_selected {
                                palette.accent_text
                            } else {
                                palette.text_muted
                            }),
                    )
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_sm()
                                    .font_medium()
                                    .text_color(palette.text)
                                    .child(spec.title),
                            )
                            .child(self.render_command_english(spec.english_title, &palette)),
                    )
                    .when_some(command_shortcut(action), |this, glyph| {
                        this.child(
                            div()
                                .flex_shrink_0()
                                .text_xs()
                                .font_features(tabular_figures())
                                .text_color(palette.text_muted)
                                .child(glyph),
                        )
                    }),
            );
        }
        list
    }

    fn render_command_english(&self, text: &str, palette: &Palette) -> Div {
        let mut row = h_flex().min_w_0().items_center().overflow_hidden();
        for (segment, is_match) in split_command_english_segments(text, &self.command_query) {
            let mut span = div().text_xs().child(SharedString::from(segment));
            span = if is_match {
                span.font_medium().text_color(palette.accent_text)
            } else {
                span.text_color(palette.text_muted)
            };
            row = row.child(span);
        }
        row
    }

    fn command_icon(action: CommandAction, is_dark: bool) -> IconName {
        match action {
            CommandAction::ToggleTheme => {
                if is_dark {
                    IconName::Sun
                } else {
                    IconName::Moon
                }
            }
            CommandAction::ToggleRowDensity => IconName::ArrowUpDown,
            CommandAction::NewTab => IconName::Plus,
            CommandAction::ReopenClosedTab => IconName::RotateCcw,
            CommandAction::ComparePanes => IconName::GitCompare,
            CommandAction::CompareSelectedFiles => IconName::Columns2,
            CommandAction::GoToPath => IconName::CornerDownLeft,
            CommandAction::ExportDirectoryCsv => IconName::Download,
            CommandAction::ClearThumbnailCache => IconName::Trash,
            CommandAction::RecheckAccounts => IconName::HeartPulse,
            CommandAction::OpenSettings => IconName::Settings,
            CommandAction::OpenAddCloud => IconName::Cloud,
            CommandAction::ExportDiagnostics => IconName::FileText,
            CommandAction::CompactIndex => IconName::Archive,
        }
    }
}

/// Shortcuts shown beside a command only when a key binding actually exists.
fn command_shortcut(action: CommandAction) -> Option<&'static str> {
    let is_mac = cfg!(target_os = "macos");
    match action {
        CommandAction::NewTab => Some(if is_mac { "⌘T" } else { "Ctrl+T" }),
        CommandAction::ReopenClosedTab => Some(if is_mac { "⇧⌘T" } else { "Ctrl+Shift+T" }),
        CommandAction::GoToPath => Some(if is_mac { "⇧⌘G" } else { "Ctrl+Shift+G" }),
        CommandAction::OpenSettings => Some(if is_mac { "⌘," } else { "Ctrl+," }),
        _ => None,
    }
}
