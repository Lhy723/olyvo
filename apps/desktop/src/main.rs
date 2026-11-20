//! Olyvo's single-window desktop shell. Rclone integration stays read-only
//! except the confirmed, non-overwriting copy path.

#![recursion_limit = "256"]

mod account_gateway;
mod accounts_model;
mod add_cloud;
mod app;
mod app_owned_config;
mod app_owned_meta;
mod async_signal;
mod backend_config_model;
mod browse;
mod catalog_service;
mod copy_plan;
mod design;
mod destination_picker;
mod download_dialog;
mod download_model;
mod download_service;
mod feedback;
mod help;
mod index_model;
mod motion;
mod onboarding_service;
mod rclone_backend;
mod receipt;
mod recent_model;
mod search;
mod search_model;
mod session;
mod settings;
mod setup_model;
mod store;
mod theme;
mod transfer_service;
mod transfers;
#[cfg(test)]
mod transfers_tests;
mod ui;
mod views;

use app::OlyvoApp;
use gpui_kit::component::{Theme, TitleBar};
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
        ToggleDock,
        CancelActiveTransfer,
        RetryTransfer,
        GoHome,
        GoBrowse,
        GoSearch,
        FocusSearch,
        OpenSettings,
        FocusFilter,
        FocusPrimaryPane,
        FocusSecondaryPane,
        SelectAllRows,
        ExtendSelectionUp,
        ExtendSelectionDown,
        ExtendSelectionFirst,
        ExtendSelectionLast,
        ExtendSelectionPageUp,
        ExtendSelectionPageDown,
        NewTab,
        CloseTab
    ]
);

fn main() {
    application().with_assets(assets::AllAssets).run(|cx| {
        init(cx);
        Theme::change(load_theme_mode(), None, cx);
        design::apply_theme_tuning(cx);
        let is_mac = cx.platform_info().is_mac();
        // DESIGN.md keyboard map: routes keep Cmd-1/2/3; pane focus uses
        // Cmd-Option-1/2 so the two maps never collide.
        let route_keys = route_keystrokes(is_mac);
        let (refresh, inspector, back, forward, settings, dock, filter) = shell_keystrokes(is_mac);
        let (focus_primary, focus_secondary) = pane_focus_keystrokes(is_mac);
        cx.bind_keys([
            KeyBinding::new("enter", OpenSelected, Some(EXPLORER_CONTEXT)),
            KeyBinding::new("backspace", NavigateUp, Some(EXPLORER_CONTEXT)),
            KeyBinding::new("alt-left", NavigateBack, Some(EXPLORER_CONTEXT)),
            KeyBinding::new("alt-right", NavigateForward, Some(EXPLORER_CONTEXT)),
            KeyBinding::new(back, NavigateBack, None),
            KeyBinding::new(forward, NavigateForward, None),
            KeyBinding::new(refresh, RefreshRemotes, Some(EXPLORER_CONTEXT)),
            KeyBinding::new(inspector, ToggleInspector, None),
            KeyBinding::new(dock, ToggleDock, None),
            KeyBinding::new(
                cancel_transfer_keystroke(is_mac),
                CancelActiveTransfer,
                None,
            ),
            KeyBinding::new(retry_transfer_keystroke(is_mac), RetryTransfer, None),
            KeyBinding::new(filter, FocusFilter, Some(EXPLORER_CONTEXT)),
            KeyBinding::new(settings, OpenSettings, None),
            KeyBinding::new(route_keys[0], GoHome, None),
            KeyBinding::new(route_keys[1], GoBrowse, None),
            KeyBinding::new(route_keys[2], GoSearch, None),
            KeyBinding::new(search_keystroke(is_mac), FocusSearch, None),
            KeyBinding::new(focus_primary, FocusPrimaryPane, None),
            KeyBinding::new(focus_secondary, FocusSecondaryPane, None),
            KeyBinding::new(
                select_all_keystroke(is_mac),
                SelectAllRows,
                Some(EXPLORER_CONTEXT),
            ),
            KeyBinding::new("shift-up", ExtendSelectionUp, Some(EXPLORER_CONTEXT)),
            KeyBinding::new("shift-down", ExtendSelectionDown, Some(EXPLORER_CONTEXT)),
            KeyBinding::new("shift-home", ExtendSelectionFirst, Some(EXPLORER_CONTEXT)),
            KeyBinding::new("shift-end", ExtendSelectionLast, Some(EXPLORER_CONTEXT)),
            KeyBinding::new(
                "shift-pageup",
                ExtendSelectionPageUp,
                Some(EXPLORER_CONTEXT),
            ),
            KeyBinding::new(
                "shift-pagedown",
                ExtendSelectionPageDown,
                Some(EXPLORER_CONTEXT),
            ),
            // Tab shortcuts live outside the explorer context so they work on
            // every route, like the window chrome they extend. Cmd-W closes
            // only the in-app tab (the last one stays open); the real window
            // close is Cmd-Shift-W's job and is not bound here.
            KeyBinding::new(new_tab_keystroke(is_mac), NewTab, None),
            KeyBinding::new(close_tab_keystroke(is_mac), CloseTab, None),
        ]);
        let prefs = settings::load_ui_prefs();
        let mut options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(
                size(px(prefs.width), px(prefs.height)),
                cx,
            )),
            window_min_size: Some(size(
                px(settings::MIN_WINDOW_WIDTH),
                px(settings::MIN_WINDOW_HEIGHT),
            )),
            ..TitleBar::window_options()
        };
        if let Some(titlebar) = options.titlebar.as_mut() {
            titlebar.title = Some("Olyvo".into());
        }
        open_window(options, cx, move |window, cx| {
            cx.new(|cx| OlyvoApp::new(window, cx, prefs))
        })
        .expect("Failed to create Olyvo window");
        cx.activate(true);
    });
}

type ShellKeystrokes = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
);

fn route_keystrokes(is_mac: bool) -> [&'static str; 3] {
    if is_mac {
        ["cmd-1", "cmd-2", "cmd-3"]
    } else {
        ["ctrl-1", "ctrl-2", "ctrl-3"]
    }
}

/// DESIGN.md: Cmd-K is the global search entry from every route.
fn search_keystroke(is_mac: bool) -> &'static str {
    if is_mac { "cmd-k" } else { "ctrl-k" }
}

fn shell_keystrokes(is_mac: bool) -> ShellKeystrokes {
    if is_mac {
        (
            "cmd-r", "cmd-i", "cmd-[", "cmd-]", "cmd-,", "cmd-j", "cmd-f",
        )
    } else {
        (
            "ctrl-r", "ctrl-i", "ctrl-[", "ctrl-]", "ctrl-,", "ctrl-j", "ctrl-f",
        )
    }
}

fn pane_focus_keystrokes(is_mac: bool) -> (&'static str, &'static str) {
    if is_mac {
        ("cmd-alt-1", "cmd-alt-2")
    } else {
        ("ctrl-alt-1", "ctrl-alt-2")
    }
}

fn select_all_keystroke(is_mac: bool) -> &'static str {
    if is_mac { "cmd-a" } else { "ctrl-a" }
}

/// Browser-consistent tab shortcut: Cmd-T opens, Ctrl-T on other platforms.
fn new_tab_keystroke(is_mac: bool) -> &'static str {
    if is_mac { "cmd-t" } else { "ctrl-t" }
}

/// Cmd-W closes the active in-app tab; Ctrl-W elsewhere. No existing binding
/// uses these (routes use Cmd-1/2/3, the explorer map has no W), so the
/// browser habit carries over without a conflict.
fn close_tab_keystroke(is_mac: bool) -> &'static str {
    if is_mac { "cmd-w" } else { "ctrl-w" }
}

/// DESIGN.md: Cmd-. cancels the active transfer; cancellation confirms only
/// after the child process was killed and reaped.
fn cancel_transfer_keystroke(is_mac: bool) -> &'static str {
    if is_mac { "cmd-." } else { "ctrl-." }
}

/// DESIGN.md: Cmd-Shift-R retries the last interrupted/failed transfer. The
/// retry still goes through the approval dialog.
fn retry_transfer_keystroke(is_mac: bool) -> &'static str {
    if is_mac {
        "cmd-shift-r"
    } else {
        "ctrl-shift-r"
    }
}

#[cfg(test)]
mod tests {
    // Explicit import only: the parent's `gpui_kit::*` glob would otherwise
    // shadow the standard `#[test]` attribute with GPUI's test macro.
    use super::{
        cancel_transfer_keystroke, close_tab_keystroke, new_tab_keystroke, pane_focus_keystrokes,
        retry_transfer_keystroke, route_keystrokes, search_keystroke, select_all_keystroke,
        shell_keystrokes,
    };
    use gpui_kit::Keystroke;

    #[test]
    fn every_registered_shortcut_parses() {
        for is_mac in [true, false] {
            for raw in route_keystrokes(is_mac) {
                assert!(Keystroke::parse(raw).is_ok(), "{raw} must parse");
            }
            let (refresh, inspector, back, forward, settings, dock, filter) =
                shell_keystrokes(is_mac);
            for raw in [refresh, inspector, back, forward, settings, dock, filter] {
                assert!(Keystroke::parse(raw).is_ok(), "{raw} must parse");
            }
            let (primary, secondary) = pane_focus_keystrokes(is_mac);
            for raw in [primary, secondary] {
                assert!(Keystroke::parse(raw).is_ok(), "{raw} must parse");
            }
            let select_all = select_all_keystroke(is_mac);
            assert!(
                Keystroke::parse(select_all).is_ok(),
                "{select_all} must parse"
            );
            let search = search_keystroke(is_mac);
            assert!(Keystroke::parse(search).is_ok(), "{search} must parse");
            for raw in [
                cancel_transfer_keystroke(is_mac),
                retry_transfer_keystroke(is_mac),
                new_tab_keystroke(is_mac),
                close_tab_keystroke(is_mac),
            ] {
                assert!(Keystroke::parse(raw).is_ok(), "{raw} must parse");
            }
        }
        for raw in [
            "enter",
            "backspace",
            "alt-left",
            "alt-right",
            "shift-up",
            "shift-down",
            "shift-home",
            "shift-end",
            "shift-pageup",
            "shift-pagedown",
        ] {
            assert!(Keystroke::parse(raw).is_ok(), "{raw} must parse");
        }
    }
}
