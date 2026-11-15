//! Olyvo's native explorer window. Rclone integration is intentionally read-only.
//! The UI is built from GPUI Kit components and theme tokens only.

#![recursion_limit = "256"]

mod app;
mod copy_plan;
pub mod explorer;
mod help;
mod preview;
mod settings;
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
        RefreshRemotes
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
        cx.bind_keys([
            KeyBinding::new("enter", OpenSelected, Some(EXPLORER_CONTEXT)),
            KeyBinding::new("backspace", NavigateUp, Some(EXPLORER_CONTEXT)),
            KeyBinding::new("alt-left", NavigateBack, Some(EXPLORER_CONTEXT)),
            KeyBinding::new("alt-right", NavigateForward, Some(EXPLORER_CONTEXT)),
            KeyBinding::new(refresh_keystroke, RefreshRemotes, Some(EXPLORER_CONTEXT)),
        ]);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(size(px(1440.), px(880.)), cx)),
            ..Default::default()
        };
        open_window(options, cx, |window, cx| {
            cx.new(|cx| OlyvoApp::new(window, cx))
        })
        .expect("Failed to create Olyvo window");
        cx.activate(true);
    });
}
