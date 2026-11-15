//! Olyvo's single-window desktop shell. Rclone integration stays read-only
//! except the confirmed, non-overwriting copy path.

#![recursion_limit = "256"]

mod app;
mod browse;
mod copy_plan;
mod help;
mod session;
mod settings;
mod store;
mod transfers;
#[cfg(test)]
mod transfers_tests;
mod ui;

use app::OlyvoApp;
use gpui_kit::component::Theme;
use gpui_kit::*;
use settings::load_theme_mode;

pub(crate) const EXPLORER_CONTEXT: &str = "OlyvoExplorer";

actions!(
    olyvo,
    [
        OpenSelected,
        NavigateUp,
        NavigateBack,
        NavigateForward,
        RefreshRemotes,
        ToggleInspector,
        FocusPrimaryPane,
        FocusSecondaryPane
    ]
);

fn main() {
    application().with_assets(assets::AllAssets).run(|cx| {
        init(cx);
        Theme::change(load_theme_mode(), None, cx);
        let refresh_keystroke = if cx.platform_info().is_mac() {
            "cmd-r"
        } else {
            "ctrl-r"
        };
        let inspector_keystroke = if cx.platform_info().is_mac() {
            "cmd-i"
        } else {
            "ctrl-i"
        };
        cx.bind_keys([
            KeyBinding::new("enter", OpenSelected, Some(EXPLORER_CONTEXT)),
            KeyBinding::new("backspace", NavigateUp, Some(EXPLORER_CONTEXT)),
            KeyBinding::new("alt-left", NavigateBack, Some(EXPLORER_CONTEXT)),
            KeyBinding::new("alt-right", NavigateForward, Some(EXPLORER_CONTEXT)),
            KeyBinding::new(refresh_keystroke, RefreshRemotes, Some(EXPLORER_CONTEXT)),
            KeyBinding::new(inspector_keystroke, ToggleInspector, None),
            KeyBinding::new("cmd-1", FocusPrimaryPane, None),
            KeyBinding::new("cmd-2", FocusSecondaryPane, None),
            KeyBinding::new("ctrl-1", FocusPrimaryPane, None),
            KeyBinding::new("ctrl-2", FocusSecondaryPane, None),
        ]);
        let prefs = settings::load_ui_prefs();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(
                size(px(prefs.width), px(prefs.height)),
                cx,
            )),
            window_min_size: Some(size(
                px(settings::MIN_WINDOW_WIDTH),
                px(settings::MIN_WINDOW_HEIGHT),
            )),
            titlebar: Some(TitlebarOptions {
                title: Some("Olyvo".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let initial_route = prefs.route;
        open_window(options, cx, move |window, cx| {
            cx.new(|cx| OlyvoApp::new(window, cx, initial_route))
        })
        .expect("Failed to create Olyvo window");
        cx.activate(true);
    });
}
