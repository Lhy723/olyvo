//! Keyboard shortcuts dialog. Only bindings registered in `main.rs` and keys
//! handled by the browse table are presented as available; the rest are marked
//! as upcoming.

use gpui_kit::component::{
    ActiveTheme as _, StyledExt as _, WindowExt as _, button::Button, h_flex, v_flex,
};
use gpui_kit::*;

pub fn open_help(window: &mut Window, cx: &mut App) {
    let is_mac = cx.platform_info().is_mac();
    let (refresh, focus_primary, focus_secondary, inspector, select_all) = if is_mac {
        ("Cmd-R", "Cmd-Option-1", "Cmd-Option-2", "Cmd-I", "Cmd-A")
    } else {
        ("Ctrl-R", "Ctrl-Alt-1", "Ctrl-Alt-2", "Ctrl-I", "Ctrl-A")
    };
    let (home, browse, search, filter, dock, settings, back, forward) = if is_mac {
        (
            "Cmd-1", "Cmd-2", "Cmd-3", "Cmd-F", "Cmd-J", "Cmd-,", "Cmd-[", "Cmd-]",
        )
    } else {
        (
            "Ctrl-1", "Ctrl-2", "Ctrl-3", "Ctrl-F", "Ctrl-J", "Ctrl-,", "Ctrl-[", "Ctrl-]",
        )
    };
    let (cancel_transfer, retry_transfer) = if is_mac {
        ("Cmd-.", "Cmd-Shift-R")
    } else {
        ("Ctrl-.", "Ctrl-Shift-R")
    };
    window.open_dialog(cx, move |dialog, _window, cx| {
        dialog
            .title("键盘快捷键")
            .w(px(460.))
            .child(
                v_flex()
                    .gap_1()
                    .p_1()
                    .child(section_title("当前可用", cx))
                    .child(shortcut_row("打开/进入文件夹", "Enter", true, cx))
                    .child(shortcut_row("返回上一级", "Backspace", true, cx))
                    .child(shortcut_row("后退（也可用 Alt-Left）", back, true, cx))
                    .child(shortcut_row("前进（也可用 Alt-Right）", forward, true, cx))
                    .child(shortcut_row("刷新当前文件夹", refresh, true, cx))
                    .child(shortcut_row("首页", home, true, cx))
                    .child(shortcut_row("浏览", browse, true, cx))
                    .child(shortcut_row("搜索", search, true, cx))
                    .child(shortcut_row("打开设置", settings, true, cx))
                    .child(shortcut_row("聚焦主窗格", focus_primary, true, cx))
                    .child(shortcut_row(
                        "进入双栏并聚焦目标窗格",
                        focus_secondary,
                        true,
                        cx,
                    ))
                    .child(shortcut_row("显示/隐藏详情", inspector, true, cx))
                    .child(shortcut_row("展开/收起传输栏", dock, true, cx))
                    .child(shortcut_row("取消当前传输", cancel_transfer, true, cx))
                    .child(shortcut_row(
                        "重试未完成的传输（会重新确认）",
                        retry_transfer,
                        true,
                        cx,
                    ))
                    .child(shortcut_row(
                        "多选（点击/Cmd 或 Ctrl 点击/Shift 点击）",
                        "Cmd/Ctrl、Shift",
                        true,
                        cx,
                    ))
                    .child(shortcut_row(
                        "全选可见行（表格聚焦时）",
                        select_all,
                        true,
                        cx,
                    ))
                    .child(shortcut_row("清除选择", "Esc", true, cx))
                    .child(shortcut_row(
                        "移动选择（Shift 扩展）",
                        "方向键 / Home / End / PgUp / PgDn",
                        true,
                        cx,
                    ))
                    .child(shortcut_row("过滤当前文件夹", filter, true, cx))
                    .child(shortcut_row("传输记录", "底部传输栏「记录」", true, cx))
                    .child(section_title("即将支持", cx))
                    .child(shortcut_row("全局搜索", "Cmd-K / Ctrl-K", false, cx))
                    .child(shortcut_row(
                        "下载并用默认应用打开",
                        "Enter（文件）",
                        false,
                        cx,
                    ))
                    .child(shortcut_row("拖放到另一栏", "拖拽", false, cx)),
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
