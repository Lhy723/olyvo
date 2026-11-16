//! Small on-disk preferences: theme mode, last route and window size.
//!
//! The files live in the platform data directory next to the transfer journal.
//! The format is deliberately line-based (`key=value`) so the app needs no new
//! dependency for two integers and a route name.

use crate::session::Route;
use gpui_kit::component::{
    ActiveTheme as _, Selectable as _, Sizable as _, Theme, ThemeMode, button::Button, h_flex,
    v_flex,
};
use gpui_kit::*;
use std::{fs, path::PathBuf};

pub(crate) const MIN_WINDOW_WIDTH: f32 = 960.;
pub(crate) const MIN_WINDOW_HEIGHT: f32 = 600.;
pub(crate) const DEFAULT_WINDOW_WIDTH: f32 = 1180.;
pub(crate) const DEFAULT_WINDOW_HEIGHT: f32 = 760.;

/// Persisted window geometry and route, restored on the next launch.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct UiPrefs {
    pub width: f32,
    pub height: f32,
    pub route: Route,
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            width: DEFAULT_WINDOW_WIDTH,
            height: DEFAULT_WINDOW_HEIGHT,
            route: Route::Browse,
        }
    }
}

impl UiPrefs {
    /// Geometry from a live window plus the route to restore, with the same
    /// minimum-size guard as loading from disk.
    pub(crate) fn with_geometry(width: f32, height: f32, route: Route) -> Self {
        Self {
            width,
            height,
            route,
        }
        .sanitized()
    }

    fn sanitized(mut self) -> Self {
        if !self.width.is_finite() || self.width < MIN_WINDOW_WIDTH {
            self.width = DEFAULT_WINDOW_WIDTH;
        }
        if !self.height.is_finite() || self.height < MIN_WINDOW_HEIGHT {
            self.height = DEFAULT_WINDOW_HEIGHT;
        }
        self
    }
}

fn settings_dir() -> Option<PathBuf> {
    // Same platform data directory as the transfer journal.
    olyvo_journal::default_data_dir()
}

fn settings_path() -> Option<PathBuf> {
    settings_dir().map(|dir| dir.join("settings.txt"))
}

fn prefs_path() -> Option<PathBuf> {
    settings_dir().map(|dir| dir.join("window.txt"))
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

pub(crate) fn save_theme_mode(mode: ThemeMode) {
    if let Some(path) = settings_path() {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(path, mode.name());
    }
}

pub(crate) fn load_ui_prefs() -> UiPrefs {
    prefs_path()
        .and_then(|path| fs::read_to_string(path).ok())
        .map(|raw| parse_prefs(&raw))
        .unwrap_or_default()
        .sanitized()
}

pub(crate) fn save_ui_prefs(prefs: &UiPrefs) {
    let Some(path) = prefs_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(path, format_prefs(prefs));
}

pub(crate) fn save_route(route: Route) {
    let mut prefs = load_ui_prefs();
    if prefs.route == route {
        return;
    }
    prefs.route = route;
    save_ui_prefs(&prefs);
}

fn parse_prefs(raw: &str) -> UiPrefs {
    let mut prefs = UiPrefs::default();
    for line in raw.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "width" => {
                if let Ok(width) = value.trim().parse::<f32>() {
                    prefs.width = width;
                }
            }
            "height" => {
                if let Ok(height) = value.trim().parse::<f32>() {
                    prefs.height = height;
                }
            }
            "route" => {
                if let Some(route) = Route::from_key(value.trim()) {
                    prefs.route = route;
                }
            }
            _ => {}
        }
    }
    prefs
}

fn format_prefs(prefs: &UiPrefs) -> String {
    format!(
        "width={}\nheight={}\nroute={}\n",
        prefs.width.round() as i64,
        prefs.height.round() as i64,
        prefs.route.key()
    )
}

pub(crate) fn theme_mode_button(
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

pub(crate) fn theme_row(cx: &App) -> impl IntoElement {
    let is_dark = Theme::global(cx).mode.is_dark();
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
        ))
}

pub(crate) fn info_row(label: &'static str, value: SharedString, cx: &App) -> Div {
    h_flex()
        .w_full()
        .min_w_0()
        .justify_between()
        .gap_3()
        .text_sm()
        .child(
            div()
                .flex_shrink_0()
                .text_color(cx.theme().muted_foreground)
                .child(label),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_right()
                .text_color(cx.theme().foreground)
                .child(value),
        )
}

pub(crate) fn about_text(cx: &App) -> Div {
    v_flex()
        .gap_2()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child("Olyvo 0.1.0 · 本地优先的多云盘客户端。")
        .child(
            "复制安全模式：复制只写入目标位置，同名默认跳过；不会覆盖、删除或移动文件，也不会读取或显示 rclone 配置内容。",
        )
}

#[cfg(test)]
mod tests {
    // Explicit imports only: the parent's `gpui_kit::*` glob would otherwise
    // shadow the standard `#[test]` attribute with GPUI's test macro.
    use super::{DEFAULT_WINDOW_HEIGHT, DEFAULT_WINDOW_WIDTH, UiPrefs, format_prefs, parse_prefs};
    use crate::session::Route;

    #[test]
    fn prefs_round_trip_keeps_geometry_and_route() {
        let prefs = UiPrefs {
            width: 1320.,
            height: 840.,
            route: Route::Settings,
        };
        let raw = format_prefs(&prefs);
        assert_eq!(parse_prefs(&raw), prefs);
    }

    #[test]
    fn malformed_prefs_fall_back_to_defaults() {
        let prefs = parse_prefs("width=nope\nheight=12\nroute=unknown\njunk");
        let prefs = prefs.sanitized();
        assert_eq!(prefs.width, DEFAULT_WINDOW_WIDTH);
        assert_eq!(prefs.height, DEFAULT_WINDOW_HEIGHT);
        assert_eq!(prefs.route, Route::Browse);
    }

    #[test]
    fn geometry_prefs_carry_route_and_enforce_the_minimum() {
        let prefs = UiPrefs::with_geometry(1280., 800., Route::Settings);
        assert_eq!(
            prefs,
            UiPrefs {
                width: 1280.,
                height: 800.,
                route: Route::Settings,
            }
        );
        let raw = format_prefs(&prefs);
        assert_eq!(parse_prefs(&raw), prefs);

        let small = UiPrefs::with_geometry(700., 400., Route::Browse);
        assert_eq!(small.width, DEFAULT_WINDOW_WIDTH);
        assert_eq!(small.height, DEFAULT_WINDOW_HEIGHT);
        assert_eq!(small.route, Route::Browse);
    }

    #[test]
    fn valid_route_survives_and_minimum_size_is_enforced() {
        let prefs = parse_prefs("width=700\nheight=400\nroute=transfers\n").sanitized();
        assert_eq!(prefs.width, DEFAULT_WINDOW_WIDTH);
        assert_eq!(prefs.height, DEFAULT_WINDOW_HEIGHT);
        assert_eq!(prefs.route, Route::Transfers);
    }
}
