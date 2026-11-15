//! Settings dialog and the small on-disk theme preference.

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Selectable as _, Sizable as _, StyledExt as _, Theme, ThemeMode,
    WindowExt as _, button::Button, h_flex, v_flex,
};
use gpui_kit::*;
use std::{fs, path::PathBuf, rc::Rc};

type RecheckHandler = Rc<dyn Fn(&mut Window, &mut App)>;

pub(crate) fn open_settings(
    window: &mut Window,
    cx: &mut App,
    version: SharedString,
    remote_count: usize,
    on_recheck: impl Fn(&mut Window, &mut App) + 'static,
) {
    let on_recheck: RecheckHandler = Rc::new(on_recheck);
    window.open_dialog(cx, move |dialog, _window, cx| {
        let is_dark = Theme::global(cx).mode.is_dark();
        let version = version.clone();
        let on_recheck = on_recheck.clone();
        dialog
            .title("设置")
            .w(px(480.))
            .child(
                v_flex()
                    .gap_4()
                    .p_1()
                    .child(settings_section_title("外观", cx))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(theme_mode_button(
                                "theme-light",
                                "浅色",
                                !is_dark,
                                ThemeMode::Light,
                            ))
                            .child(theme_mode_button(
                                "theme-dark",
                                "深色",
                                is_dark,
                                ThemeMode::Dark,
                            )),
                    )
                    .child(settings_section_title("rclone 环境", cx))
                    .child(
                        v_flex()
                            .gap_1()
                            .child(
                                h_flex()
                                    .justify_between()
                                    .child("版本")
                                    .child(version),
                            )
                            .child(
                                h_flex()
                                    .justify_between()
                                    .child("已配置云盘")
                                    .child(remote_count.to_string()),
                            ),
                    )
                    .child(
                        Button::new("settings-recheck")
                            .small()
                            .icon(IconName::RefreshCw)
                            .label("重新检测")
                            .on_click(move |_, window, cx| on_recheck(window, cx)),
                    )
                    .child(settings_section_title("关于", cx))
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(
                                "Olyvo 0.1.0 · 复制安全模式：复制只写入目标位置，同名默认跳过；不会覆盖、删除或移动文件，也不会读取或显示 rclone 配置内容。",
                            ),
                    ),
            )
            .footer(
                h_flex().justify_end().child(
                    Button::new("settings-close")
                        .label("关闭")
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                ),
            )
    });
}

fn settings_section_title(label: &'static str, cx: &App) -> Div {
    div()
        .text_sm()
        .font_semibold()
        .text_color(cx.theme().foreground)
        .child(label)
}

fn theme_mode_button(
    id: &'static str,
    label: &'static str,
    selected: bool,
    mode: ThemeMode,
) -> Button {
    Button::new(id)
        .small()
        .label(label)
        .selected(selected)
        .on_click(move |_, window, cx| {
            Theme::change(mode, Some(window), cx);
            save_theme_mode(mode);
        })
}

fn settings_path() -> Option<PathBuf> {
    // Same platform data directory as the transfer journal.
    olyvo_journal::default_data_dir().map(|dir| dir.join("settings.txt"))
}

pub(crate) fn load_theme_mode() -> ThemeMode {
    settings_path()
        .and_then(|path| fs::read_to_string(path).ok())
        .map(|raw| {
            if raw.trim() == "dark" {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            }
        })
        .unwrap_or(ThemeMode::Light)
}

fn save_theme_mode(mode: ThemeMode) {
    if let Some(path) = settings_path() {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(path, mode.name());
    }
}
