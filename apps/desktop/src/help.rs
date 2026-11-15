//! Keyboard shortcuts dialog. Only bindings registered in `main.rs` today are
//! presented as available; the rest are marked as upcoming.

use gpui_kit::component::{
    ActiveTheme as _, StyledExt as _, WindowExt as _, button::Button, h_flex, v_flex,
};
use gpui_kit::*;

pub fn open_help(window: &mut Window, cx: &mut App) {
    let is_mac = cx.platform_info().is_mac();
    let (refresh, focus_left, focus_right) = if is_mac {
        ("Cmd-R", "Cmd-1", "Cmd-2")
    } else {
        ("Ctrl-R", "Ctrl-1", "Ctrl-2")
    };
    window.open_dialog(cx, move |dialog, _window, cx| {
        dialog
            .title("键盘快捷键")
            .w(px(440.))
            .child(
                v_flex()
                    .gap_1()
                    .p_1()
                    .child(section_title("当前可用", cx))
                    .child(shortcut_row("打开/进入", "Enter", true, cx))
                    .child(shortcut_row("返回上一级", "Backspace", true, cx))
                    .child(shortcut_row("后退", "Alt-Left", true, cx))
                    .child(shortcut_row("前进", "Alt-Right", true, cx))
                    .child(shortcut_row("刷新", refresh, true, cx))
                    .child(shortcut_row("切换左侧窗格", focus_left, true, cx))
                    .child(shortcut_row("切换右侧窗格", focus_right, true, cx))
                    .child(shortcut_row("过滤当前文件夹", "点击过滤框输入", true, cx))
                    .child(shortcut_row(
                        "查看/重试传输记录",
                        "工具栏「传输记录」",
                        true,
                        cx,
                    ))
                    .child(section_title("即将支持", cx))
                    .child(shortcut_row("打开设置", "Cmd-,", false, cx)),
            )
            .footer(
                h_flex().justify_end().child(
                    Button::new("help-close")
                        .label("关闭")
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                ),
            )
    });
}

fn section_title(label: &'static str, cx: &App) -> Div {
    div()
        .pt_2()
        .text_sm()
        .font_semibold()
        .text_color(cx.theme().foreground)
        .child(label)
}

fn shortcut_row(action: &'static str, keys: &'static str, available: bool, cx: &App) -> Div {
    let theme = cx.theme();
    h_flex()
        .w_full()
        .min_w_0()
        .items_center()
        .justify_between()
        .gap_3()
        .py_1()
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_sm()
                .text_color(if available {
                    theme.foreground
                } else {
                    theme.muted_foreground
                })
                .child(action),
        )
        .child(if available {
            key_chip(keys, cx)
        } else {
            div()
                .flex_shrink_0()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("即将支持")
        })
}

fn key_chip(keys: &'static str, cx: &App) -> Div {
    div()
        .flex_shrink_0()
        .px_2()
        .py_1()
        .rounded(cx.theme().radius)
        .border_1()
        .border_color(cx.theme().border)
        .bg(cx.theme().muted)
        .font_family(cx.theme().mono_font_family.clone())
        .text_xs()
        .text_color(cx.theme().foreground)
        .child(keys)
}
