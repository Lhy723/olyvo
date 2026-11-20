use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::base::{GlobalState, InteractiveElementExt as _, TextSelection};
use gpui_kit::{App, Div, InteractiveElement as _, MouseButton, MouseMoveEvent, Stateful, Window};

/// Shared drag & double-click controller for custom titlebar / chrome strips.
///
/// Olyvo configures `TitlebarOptions { appears_transparent: true, .. }` with
/// `app_owns_titlebar_drag: true`, so macOS AppKit expects the app to initiate
/// window moves explicitly via `window.start_window_move()` and zoom via
/// `window.titlebar_double_click()`.
#[derive(Clone, Default)]
pub(crate) struct WindowDragHandle {
    state: Rc<DragState>,
}

#[derive(Default)]
struct DragState {
    should_move: Cell<bool>,
    allow_double_click: Cell<bool>,
}

impl WindowDragHandle {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn begin(&self, default_prevented: bool) {
        let ready = !default_prevented;
        self.state.should_move.set(ready);
        self.state.allow_double_click.set(ready);
    }

    pub(crate) fn cancel(&self) {
        self.state.should_move.set(false);
        self.state.allow_double_click.set(false);
    }

    fn cancel_move(&self) {
        self.state.should_move.set(false);
    }

    pub(crate) fn take_if_ready(&self) -> bool {
        let ready = self.state.should_move.replace(false);
        if ready {
            self.state.allow_double_click.set(false);
        }
        ready
    }

    pub(crate) fn take_double_click(&self) -> bool {
        self.state.allow_double_click.replace(false)
    }

    /// Attaches window drag and titlebar double-click behavior to `el`.
    ///
    /// Interactive child controls (`Button`, `SidebarToggleButton`, `Input`,
    /// custom pills with `window.prevent_default()` on mouse-down) keep priority:
    /// when `window.default_prevented()` is true, neither drag nor titlebar
    /// double-click zoom triggers.
    pub(crate) fn attach(&self, el: Stateful<Div>) -> Stateful<Div> {
        let down_handle = self.clone();
        let move_handle = self.clone();
        let up_handle = self.clone();
        let out_handle = self.clone();
        let double_handle = self.clone();

        el.on_double_click(move |_, window, _| {
            if !double_handle.take_double_click() {
                return;
            }
            #[cfg(target_os = "macos")]
            window.titlebar_double_click();
            #[cfg(not(target_os = "macos"))]
            window.zoom_window();
        })
        .on_mouse_down_out(move |_, _, _| {
            out_handle.cancel();
        })
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            let prevented = window.default_prevented();
            down_handle.begin(prevented);
            if !prevented && cx.has_global::<GlobalState>() {
                GlobalState::suppress_text_selection(cx);
            }
        })
        .on_mouse_up(MouseButton::Left, move |_, _, _| {
            up_handle.cancel_move();
        })
        .on_mouse_move(
            move |event: &MouseMoveEvent, window: &mut Window, cx: &mut App| {
                if event.pressed_button != Some(MouseButton::Left) {
                    move_handle.cancel();
                    return;
                }
                if move_handle.take_if_ready() {
                    TextSelection::end(window, cx);
                    cx.stop_active_drag(window);
                    window.start_window_move();
                }
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::WindowDragHandle;

    #[test]
    fn drag_handle_respects_default_prevented_and_consumes_move() {
        let drag = WindowDragHandle::new();

        drag.begin(true);
        assert!(!drag.take_if_ready());
        assert!(!drag.take_double_click());

        drag.begin(false);
        assert!(drag.take_if_ready());
        assert!(!drag.take_if_ready());
        assert!(!drag.take_double_click());
    }

    #[test]
    fn drag_handle_cancel_aborts_pending_move() {
        let drag = WindowDragHandle::new();

        drag.begin(false);
        drag.cancel();
        assert!(!drag.take_if_ready());
        assert!(!drag.take_double_click());
    }

    #[test]
    fn drag_handle_preserves_double_click_after_mouse_up_until_consumed() {
        let drag = WindowDragHandle::new();

        drag.begin(false);
        drag.cancel_move();
        assert!(!drag.take_if_ready());
        assert!(drag.take_double_click());
        assert!(!drag.take_double_click());
    }
}
