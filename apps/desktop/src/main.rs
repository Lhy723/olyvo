//! Olyvo's single-window desktop shell. Rclone integration stays read-only
//! except the confirmed, non-overwriting copy path.

#![recursion_limit = "256"]

mod infra;
mod models;
mod motion;
mod services;
#[allow(dead_code)]
mod session;
mod shell;
#[allow(dead_code)]
mod store;
mod theme;
mod views;

use gpui_kit::component::Theme;
use gpui_kit::*;
use infra::settings::load_theme_mode;
use infra::{diagnostics, memory_reclaim, orphan_sweep, settings, temp_hygiene};
use shell::OlyvoApp;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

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
        ToggleSidebar,
        NewTab,
        CloseTab,
        ReopenClosedTab,
        SelectTab1,
        SelectTab2,
        SelectTab3,
        SelectTab4,
        SelectTab5,
        SelectTab6,
        SelectTab7,
        SelectTab8,
        SelectTab9,
        ToggleDock,
        CancelActiveTransfer,
        RetryTransfer,
        GoHome,
        GoBrowse,
        GoSearch,
        FocusSearch,
        ShowHelp,
        GoToPath,
        OpenSettings,
        FocusFilter,
        FocusPrimaryPane,
        FocusSecondaryPane,
        SelectAllRows,
        PreviewSelected,
        RenameSelected,
        CopySelection,
        CopyCloudPath,
        PasteItems,
        SortByName,
        SortBySize,
        SortByModified,
        ExtendSelectionUp,
        ExtendSelectionDown,
        ExtendSelectionLeft,
        ExtendSelectionRight,
        SelectLeft,
        SelectRight,
        ExtendSelectionFirst,
        ExtendSelectionLast,
        ExtendSelectionPageUp,
        ExtendSelectionPageDown,
        QuitApp
    ]
);

/// A one-shot path written after the new window has actually opened. The
/// update helper polls for this file and rolls back if it does not appear.
static UPDATE_CONFIRM_MARKER: Mutex<Option<PathBuf>> = Mutex::new(None);

fn main() {
    let mut args = std::env::args_os();
    let _program = args.next();
    if args.next().as_deref() == Some(OsStr::new(olyvo_update::UPDATE_APPLY_ARG)) {
        let Some(request) = args.next() else {
            eprintln!("olyvo: update helper is missing its request path");
            std::process::exit(2);
        };
        match olyvo_update::apply_update(Path::new(&request), olyvo_update::ApplyOptions::default())
        {
            Ok(()) => std::process::exit(0),
            Err(error) => {
                eprintln!("olyvo: update helper failed: {error}");
                std::process::exit(1);
            }
        }
    }

    let mut args = std::env::args_os();
    let _program = args.next();
    if args.next().as_deref() == Some(OsStr::new(olyvo_update::UPDATE_CONFIRM_ARG))
        && let Some(marker) = args.next()
    {
        *UPDATE_CONFIRM_MARKER
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(PathBuf::from(marker));
    }

    diagnostics::mark_process_start();
    // Apply the persisted network policy before any OAuth or rclone child runs.
    infra::proxy::reload_rclone_proxy();
    // A SIGKILL leaves the in-flight rclone child reparented to init; it keeps
    // writing until that file finishes. Terminate those leftovers before this
    // instance can start its own copy on the same paths.
    orphan_sweep::sweep_orphaned_children();
    // A killed run also skips the `Drop` that removes its private scratch
    // directories. The scan is strictly prefix-gated and never binds startup;
    // only the numeric outcome reaches the diagnostics export.
    temp_hygiene::start_background_sweep();
    let application = application().with_assets(assets::AllAssets);
    // Closing the last window keeps the process alive (macOS document-style);
    // the Dock icon must bring a window back. `cx.windows()` can still list a
    // window that is closing, so count live windows explicitly.
    application.on_reopen(|cx| {
        if LIVE_WINDOWS.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            open_main_window(cx);
        } else {
            cx.activate(true);
        }
    });
    application.run(|cx| {
        init(cx);
        gpui_kit::component::set_locale("zh-CN");
        theme::register_root_plugin(cx);
        let settings_started = std::time::Instant::now();
        Theme::change(load_theme_mode(), None, cx);
        diagnostics::add_settings_load_ms(settings_started.elapsed());
        theme::apply_theme_tuning(cx);
        let is_mac = cx.platform_info().is_mac();
        cx.bind_keys(app_key_bindings(is_mac));
        // macOS handles Cmd-Q as a menu key equivalent before it reaches the
        // window, so the quit path must also exist as an application menu
        // item; the platform derives the shortcut from the binding above.
        cx.set_menus([Menu::new("Olyvo").items([MenuItem::action("退出 Olyvo", QuitApp)])]);
        let closed = cx.on_window_closed(|cx, _id| {
            // `fetch_sub` hands back the pre-decrement value, so this is the
            // count of windows still alive.
            let remaining = LIVE_WINDOWS
                .fetch_sub(1, std::sync::atomic::Ordering::SeqCst)
                .saturating_sub(1);
            // Dock-only: nothing is on screen, so the main thread is the one
            // safe place to hand the window's caches back to the system.
            if remaining == 0 {
                memory_reclaim::reclaim_idle_memory(cx);
            }
        });
        // App-lifetime subscription: dropping it would stop the count.
        std::mem::forget(closed);
        open_main_window(cx);
    });
}

/// Every static shortcut this app registers, in one list.
///
/// Kept out of `main()` so the uniqueness test can inspect exactly what
/// `cx.bind_keys` installs: a chord may only ever resolve to one action inside
/// one key context, otherwise the later binding silently wins.
fn app_key_bindings(is_mac: bool) -> Vec<KeyBinding> {
    // Cmd/Ctrl-1..8 select tabs by position; 9 selects the last tab.
    let (refresh, inspector, back, forward, settings, dock, filter) = shell_keystrokes(is_mac);
    let (focus_primary, focus_secondary) = pane_focus_keystrokes(is_mac);
    let [sort_name, sort_size, sort_modified] = sort_keystrokes(is_mac);
    vec![
        KeyBinding::new("enter", OpenSelected, Some(EXPLORER_CONTEXT)),
        KeyBinding::new("space", PreviewSelected, Some(EXPLORER_CONTEXT)),
        KeyBinding::new("f2", RenameSelected, Some(EXPLORER_CONTEXT)),
        KeyBinding::new("backspace", NavigateUp, Some(EXPLORER_CONTEXT)),
        KeyBinding::new("alt-left", NavigateBack, Some(EXPLORER_CONTEXT)),
        KeyBinding::new("alt-right", NavigateForward, Some(EXPLORER_CONTEXT)),
        KeyBinding::new(back, NavigateBack, None),
        KeyBinding::new(forward, NavigateForward, None),
        KeyBinding::new(refresh, RefreshRemotes, Some(EXPLORER_CONTEXT)),
        KeyBinding::new(inspector, ToggleInspector, None),
        KeyBinding::new(toggle_sidebar_keystroke(is_mac), ToggleSidebar, None),
        KeyBinding::new(new_tab_keystroke(is_mac), NewTab, None),
        KeyBinding::new(close_tab_keystroke(is_mac), CloseTab, None),
        KeyBinding::new(reopen_closed_tab_keystroke(is_mac), ReopenClosedTab, None),
        KeyBinding::new(dock, ToggleDock, None),
        KeyBinding::new(
            cancel_transfer_keystroke(is_mac),
            CancelActiveTransfer,
            None,
        ),
        KeyBinding::new(retry_transfer_keystroke(is_mac), RetryTransfer, None),
        KeyBinding::new(filter, FocusFilter, Some(EXPLORER_CONTEXT)),
        KeyBinding::new(settings, OpenSettings, None),
        KeyBinding::new(show_help_keystroke(is_mac), ShowHelp, None),
        KeyBinding::new(go_to_path_keystroke(is_mac), GoToPath, None),
        KeyBinding::new(if is_mac { "cmd-1" } else { "ctrl-1" }, SelectTab1, None),
        KeyBinding::new(if is_mac { "cmd-2" } else { "ctrl-2" }, SelectTab2, None),
        KeyBinding::new(if is_mac { "cmd-3" } else { "ctrl-3" }, SelectTab3, None),
        KeyBinding::new(if is_mac { "cmd-4" } else { "ctrl-4" }, SelectTab4, None),
        KeyBinding::new(if is_mac { "cmd-5" } else { "ctrl-5" }, SelectTab5, None),
        KeyBinding::new(if is_mac { "cmd-6" } else { "ctrl-6" }, SelectTab6, None),
        KeyBinding::new(if is_mac { "cmd-7" } else { "ctrl-7" }, SelectTab7, None),
        KeyBinding::new(if is_mac { "cmd-8" } else { "ctrl-8" }, SelectTab8, None),
        KeyBinding::new(if is_mac { "cmd-9" } else { "ctrl-9" }, SelectTab9, None),
        KeyBinding::new(search_keystroke(is_mac), FocusSearch, None),
        KeyBinding::new(focus_primary, FocusPrimaryPane, None),
        KeyBinding::new(focus_secondary, FocusSecondaryPane, None),
        KeyBinding::new(
            select_all_keystroke(is_mac),
            SelectAllRows,
            Some(EXPLORER_CONTEXT),
        ),
        KeyBinding::new(
            copy_selection_keystroke(is_mac),
            CopySelection,
            Some(EXPLORER_CONTEXT),
        ),
        KeyBinding::new(
            copy_cloud_path_keystroke(is_mac),
            CopyCloudPath,
            Some(EXPLORER_CONTEXT),
        ),
        KeyBinding::new(
            paste_items_keystroke(is_mac),
            PasteItems,
            Some(EXPLORER_CONTEXT),
        ),
        // V8-5A: ⌘⌥1/2/3 sort by name/size/modified; pressing the same
        // digit again flips ascending/descending (`Sort::toggled`).
        KeyBinding::new(sort_name, SortByName, None),
        KeyBinding::new(sort_size, SortBySize, None),
        KeyBinding::new(sort_modified, SortByModified, None),
        KeyBinding::new("left", SelectLeft, Some(EXPLORER_CONTEXT)),
        KeyBinding::new("right", SelectRight, Some(EXPLORER_CONTEXT)),
        KeyBinding::new("shift-left", ExtendSelectionLeft, Some(EXPLORER_CONTEXT)),
        KeyBinding::new("shift-right", ExtendSelectionRight, Some(EXPLORER_CONTEXT)),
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
        // macOS convention: closing the last window keeps the app alive,
        // so Cmd-Q must be an explicit, working quit path.
        KeyBinding::new(if is_mac { "cmd-q" } else { "ctrl-q" }, QuitApp, None),
    ]
}

fn open_main_window(cx: &mut App) {
    let settings_started = std::time::Instant::now();
    let prefs = settings::load_ui_prefs();
    diagnostics::add_settings_load_ms(settings_started.elapsed());
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(
            None,
            size(px(prefs.width), px(prefs.height)),
            cx,
        )),
        window_min_size: Some(size(
            px(settings::MIN_WINDOW_WIDTH),
            px(settings::MIN_WINDOW_HEIGHT),
        )),
        window_background: WindowBackgroundAppearance::Blurred,
        titlebar: Some(TitlebarOptions {
            title: Some("Olyvo".into()),
            appears_transparent: true,
            traffic_light_position: Some(point(px(14.), px(14.))),
        }),
        app_owns_titlebar_drag: true,
        ..Default::default()
    };
    let window_started = std::time::Instant::now();
    // GPUI Kit 0.13 opens windows asynchronously; dropping the pending task
    // cancels the request, so the open must be driven to completion here.
    let opened = open_window(options, cx, move |window, cx| {
        let root = cx.new(|cx| OlyvoApp::new(window, cx, prefs));
        // The Dock-only reclaim pass needs a way back to this window's caches;
        // the handle stays weak so it never keeps a closing window alive.
        memory_reclaim::register_window(root.downgrade());
        root
    });
    cx.spawn(async move |cx| match opened.await {
        Ok(_) => {
            diagnostics::record_window_open_ms(window_started.elapsed());
            LIVE_WINDOWS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            cx.update(|cx| cx.activate(true));
            confirm_update_window_ready();
        }
        Err(error) => {
            // No window exists yet, so this failure has no in-app surface:
            // report it on stderr and end the process instead of idling on a
            // menu bar that can never open a window.
            eprintln!("olyvo: failed to create the main window: {error}");
            cx.update(|cx| cx.quit());
        }
    })
    .detach();
}

fn confirm_update_window_ready() {
    let marker = UPDATE_CONFIRM_MARKER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    if let Some(marker) = marker
        && std::fs::write(&marker, b"ok").is_err()
    {
        eprintln!("olyvo: could not write the update confirmation marker");
    }
}

/// Windows this process has open. Closed windows may linger briefly in
/// `App::windows()`, so the Dock-reopen handler uses this counter instead.
static LIVE_WINDOWS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

type ShellKeystrokes = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
);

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

/// Pane focus moved off `⌘⌥1/⌘⌥2` in V8-5A, where those digits sort the active
/// pane's listing; the arrow chord keeps the "move sideways" meaning.
fn pane_focus_keystrokes(is_mac: bool) -> (&'static str, &'static str) {
    if is_mac {
        ("cmd-alt-left", "cmd-alt-right")
    } else {
        ("ctrl-alt-left", "ctrl-alt-right")
    }
}

/// V8-5A: `⌘⌥1/⌘⌥2/⌘⌥3` sort by name, size and modified time. The digit order
/// mirrors `views::header::controls::SORT_TARGETS`; the toolbar chip and the
/// `HelpSheet` row print the same digits.
fn sort_keystrokes(is_mac: bool) -> [&'static str; 3] {
    if is_mac {
        ["cmd-alt-1", "cmd-alt-2", "cmd-alt-3"]
    } else {
        ["ctrl-alt-1", "ctrl-alt-2", "ctrl-alt-3"]
    }
}

fn select_all_keystroke(is_mac: bool) -> &'static str {
    if is_mac { "cmd-a" } else { "ctrl-a" }
}

fn copy_selection_keystroke(is_mac: bool) -> &'static str {
    if is_mac { "cmd-c" } else { "ctrl-c" }
}

fn copy_cloud_path_keystroke(is_mac: bool) -> &'static str {
    if is_mac {
        "cmd-shift-c"
    } else {
        "ctrl-shift-c"
    }
}

fn paste_items_keystroke(is_mac: bool) -> &'static str {
    if is_mac { "cmd-v" } else { "ctrl-v" }
}

fn toggle_sidebar_keystroke(is_mac: bool) -> &'static str {
    if is_mac { "cmd-\\" } else { "ctrl-\\" }
}

fn new_tab_keystroke(is_mac: bool) -> &'static str {
    if is_mac { "cmd-t" } else { "ctrl-t" }
}

fn close_tab_keystroke(is_mac: bool) -> &'static str {
    if is_mac { "cmd-w" } else { "ctrl-w" }
}

fn reopen_closed_tab_keystroke(is_mac: bool) -> &'static str {
    if is_mac {
        "cmd-shift-t"
    } else {
        "ctrl-shift-t"
    }
}

fn show_help_keystroke(is_mac: bool) -> &'static str {
    if is_mac { "cmd-/" } else { "ctrl-/" }
}

/// V7-4B: `⌘⇧G` jumps to a typed `remote:path` from any route.
fn go_to_path_keystroke(is_mac: bool) -> &'static str {
    if is_mac {
        "cmd-shift-g"
    } else {
        "ctrl-shift-g"
    }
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
    use super::{ShowHelp, ToggleSidebar};
    use super::{
        app_key_bindings, cancel_transfer_keystroke, close_tab_keystroke, copy_selection_keystroke,
        go_to_path_keystroke, new_tab_keystroke, pane_focus_keystrokes, paste_items_keystroke,
        reopen_closed_tab_keystroke, retry_transfer_keystroke, search_keystroke,
        select_all_keystroke, shell_keystrokes, show_help_keystroke, sort_keystrokes,
        toggle_sidebar_keystroke,
    };
    use gpui_kit::{Action as _, KeyBinding, Keystroke};

    /// One chord identity: `(key context, modifiers + key per stroke)`.
    ///
    /// Two different actions sharing one identity in one context means the
    /// later `KeyBinding` silently shadows the earlier one, so the shortcut the
    /// `HelpSheet` prints and the action that actually runs apart.
    fn chord_identity(binding: &KeyBinding) -> (String, String) {
        let context = binding
            .predicate()
            .map_or_else(|| "<global>".to_owned(), |predicate| predicate.to_string());
        let chord = binding
            .keystrokes()
            .iter()
            .map(|stroke| format!("{:?}+{}", stroke.modifiers(), stroke.key()))
            .collect::<Vec<_>>()
            .join(" ");
        (context, chord)
    }

    /// Every `(context, chord)` that carries two or more distinct actions.
    fn shortcut_conflicts(bindings: &[KeyBinding]) -> Vec<String> {
        let mut seen: std::collections::HashMap<(String, String), &'static str> =
            std::collections::HashMap::new();
        let mut conflicts = Vec::new();
        for binding in bindings {
            let action = binding.action().name();
            let (context, chord) = chord_identity(binding);
            match seen.get(&(context.clone(), chord.clone())) {
                Some(existing) if *existing != action => {
                    conflicts.push(format!("{context} · {chord}: {existing} and {action}"))
                }
                // The same action rebound twice is redundant but harmless, so it
                // is not a conflict; only a different action is.
                _ => {
                    seen.insert((context, chord), action);
                }
            }
        }
        conflicts
    }

    #[test]
    fn no_two_actions_share_a_chord_in_the_same_context() {
        for is_mac in [true, false] {
            let bindings = app_key_bindings(is_mac);
            assert!(
                bindings.len() >= 50,
                "the binding list must not silently shrink ({} entries)",
                bindings.len()
            );
            assert_eq!(
                shortcut_conflicts(&bindings),
                Vec::<String>::new(),
                "duplicate chords (macOS = {is_mac})"
            );
        }
    }

    #[test]
    fn a_hand_made_chord_collision_is_detected() {
        // Proves the guard actually fails: the same chord as `⇧⌘G` (global Go to
        // Path) re-bound to `⌘/` Help must be reported, and no other pair may be
        // invented along the way.
        let help = app_key_bindings(true)
            .into_iter()
            .find(|binding| binding.action().name() == ShowHelp.name())
            .expect("Help must be bound");
        assert_eq!(help.action().name(), ShowHelp.name());

        // Cross-context is not a conflict: the explorer-scoped chord differs.
        let scoped = KeyBinding::new(
            go_to_path_keystroke(true),
            ShowHelp,
            Some(super::EXPLORER_CONTEXT),
        );
        assert_eq!(shortcut_conflicts(&[scoped]), Vec::<String>::new());

        let mut bindings = app_key_bindings(true);
        bindings.push(KeyBinding::new("cmd-shift-g", ShowHelp, None));
        let conflicts = shortcut_conflicts(&bindings);
        assert_eq!(conflicts.len(), 1, "{conflicts:?}");
        assert!(conflicts[0].contains("GoToPath"), "{conflicts:?}");
        assert!(conflicts[0].contains("ShowHelp"), "{conflicts:?}");

        // A different action on a chord that is already used in another context
        // stays legal: `⌘I` only toggles the inspector globally.
        let mut cross_context = app_key_bindings(true);
        cross_context.push(KeyBinding::new(
            shell_keystrokes(true).1,
            ToggleSidebar,
            Some(super::EXPLORER_CONTEXT),
        ));
        assert_eq!(
            shortcut_conflicts(&cross_context),
            Vec::<String>::new(),
            "different contexts may reuse a chord"
        );
    }

    #[test]
    fn every_registered_shortcut_parses() {
        for is_mac in [true, false] {
            let tab_keys = if is_mac {
                [
                    "cmd-1", "cmd-2", "cmd-3", "cmd-4", "cmd-5", "cmd-6", "cmd-7", "cmd-8", "cmd-9",
                ]
            } else {
                [
                    "ctrl-1", "ctrl-2", "ctrl-3", "ctrl-4", "ctrl-5", "ctrl-6", "ctrl-7", "ctrl-8",
                    "ctrl-9",
                ]
            };
            for raw in tab_keys {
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
            let sorts = sort_keystrokes(is_mac);
            for raw in sorts {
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
                toggle_sidebar_keystroke(is_mac),
                new_tab_keystroke(is_mac),
                close_tab_keystroke(is_mac),
                reopen_closed_tab_keystroke(is_mac),
                copy_selection_keystroke(is_mac),
                paste_items_keystroke(is_mac),
                show_help_keystroke(is_mac),
                go_to_path_keystroke(is_mac),
            ] {
                assert!(Keystroke::parse(raw).is_ok(), "{raw} must parse");
            }
            assert_eq!(
                go_to_path_keystroke(is_mac),
                if is_mac {
                    "cmd-shift-g"
                } else {
                    "ctrl-shift-g"
                }
            );
            assert_eq!(
                sort_keystrokes(is_mac),
                if is_mac {
                    ["cmd-alt-1", "cmd-alt-2", "cmd-alt-3"]
                } else {
                    ["ctrl-alt-1", "ctrl-alt-2", "ctrl-alt-3"]
                }
            );
            // V8-5A moved pane focus off the digit chord. A shared keystroke
            // would silently drop one of the two actions, so the collision is
            // asserted rather than trusted.
            for sort in sort_keystrokes(is_mac) {
                assert!(
                    ![primary, secondary].contains(&sort),
                    "{sort} is bound twice"
                );
            }
        }
        for raw in [
            "enter",
            "space",
            "f2",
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
