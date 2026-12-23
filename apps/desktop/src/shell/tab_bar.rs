//! Integrated title bar and `TabBar` (`OlyvoApp::render_tab_bar`).
//!
//! Owns the traffic-light clearance strip, the per-tab pill (icon, title,
//! close button, enter animation), the `+` button guarded by
//! `crate::session::MAX_TABS`, and the window-drag spacer that lets the
//! window be moved by the empty part of the bar.

use super::*;
use crate::motion::{
    MICRO_MS, TAB_REORDER_MS, arc_ease_out, effective_duration_ms, effective_reduce_motion,
    micro_transition,
};
use crate::views::sidebar::{SIDEBAR_TOGGLE_SIZE_REM, expanded_toggle_center_y_px};
use gpui_kit::base::{Interpolate, transition};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};

/// Gap between tabs, matching `gap_1p5()` on the tab bar.
const TAB_GAP_PX: f32 = 6.0;
/// Minimum height of the integrated tab bar row.
const TAB_BAR_MIN_HEIGHT_PX: f32 = 36.0;

/// Height of the tab bar: at least 36px, and tall enough to fully contain the
/// sidebar toggle, whose center matches the expanded toggle in the sidebar.
pub(crate) fn tab_bar_height_px(rem_px: f32) -> f32 {
    let toggle_bottom =
        expanded_toggle_center_y_px(rem_px) + rem_px * SIDEBAR_TOGGLE_SIZE_REM / 2.0;
    if toggle_bottom > TAB_BAR_MIN_HEIGHT_PX {
        toggle_bottom.ceil()
    } else {
        TAB_BAR_MIN_HEIGHT_PX
    }
}

/// Top edge of the collapsed toggle inside the tab bar. The tab bar starts at
/// the window top, so anchoring the expanded toggle's vertical center keeps
/// both toggles at the same height on screen.
pub(crate) fn collapsed_toggle_top_px(rem_px: f32) -> f32 {
    expanded_toggle_center_y_px(rem_px) - rem_px * SIDEBAR_TOGGLE_SIZE_REM / 2.0
}

/// Popup callbacks run outside the tab pill's listener. Defer the store write
/// so its synchronous `Changed` subscription cannot refresh the same entity
/// while the menu click is still being dispatched.
fn dispatch_tab_menu_command(store: Entity<SessionStore>, command: Command, cx: &mut App) {
    cx.defer(move |cx| {
        store.update(cx, |store, cx| store.dispatch(command, cx));
    });
}

#[derive(Clone)]
struct TabDrag {
    id: crate::session::TabId,
    title: SharedString,
    icon: IconName,
}

struct TabDragPreview {
    title: SharedString,
    icon: IconName,
}

impl Render for TabDragPreview {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::current(cx);
        h_flex()
            .gap_1p5()
            .max_w(px(184.))
            .px_2p5()
            .py_1()
            .rounded(px(8.))
            .border_1()
            .border_color(palette.border_strong)
            .bg(palette.card_bg)
            .text_xs()
            .text_color(palette.text)
            .opacity(0.85)
            .child(Icon::new(self.icon).xsmall().text_color(palette.text_muted))
            .child(div().truncate().child(self.title.clone()))
    }
}

impl OlyvoApp {
    fn finish_tab_drag(&mut self, cx: &mut Context<Self>) {
        if self.tab_dragging.take().is_some() {
            cx.notify();
        }
    }

    /// Offsets each tab from its old visual x to its new flex slot. Using the
    /// measured pre-reorder widths keeps the slide exact even when titles give
    /// tabs very different widths.
    fn tab_reorder_shifts(
        &self,
        ids: &[crate::session::TabId],
        from: usize,
        to: usize,
    ) -> Option<Vec<(crate::session::TabId, f32)>> {
        if ids.len() != self.tab_bounds.len() {
            return None;
        }
        let mut layout = Vec::with_capacity(ids.len());
        for id in ids {
            let (_, bounds) = self
                .tab_bounds
                .iter()
                .find(|(candidate, _)| candidate == id)?;
            let width = f32::from(bounds.size.width);
            if width <= 0. {
                return None;
            }
            layout.push((*id, f32::from(bounds.origin.x), width));
        }
        let start = layout.first()?.1;
        let mut final_ids = ids.to_vec();
        let moved = final_ids.remove(from);
        final_ids.insert(to, moved);
        let mut cursor = start;
        let mut shifts = Vec::new();
        for id in final_ids {
            let (_, old_left, width) = layout.iter().find(|(candidate, _, _)| *candidate == id)?;
            let shift = old_left - cursor;
            if shift.abs() > 0.5 {
                shifts.push((id, shift));
            }
            cursor += width + TAB_GAP_PX;
        }
        Some(shifts)
    }

    /// Move the tab and record exact displacement for neighbours. Called from
    /// drag-move (so tabs yield under the pointer), not on drop.
    fn reorder_tab(&mut self, id: crate::session::TabId, to: usize, cx: &mut Context<Self>) {
        let (from, ids) = {
            let store = self.store.read(cx);
            let ids: Vec<_> = store.tabs().iter().map(|tab| tab.id()).collect();
            let Some(from) = ids.iter().position(|candidate| *candidate == id) else {
                return;
            };
            (from, ids)
        };
        let to = to.min(ids.len().saturating_sub(1));
        if from == to {
            return;
        }
        self.tab_reorder_shifts = self.tab_reorder_shifts(&ids, from, to).unwrap_or_default();
        self.tab_reorder_generation = self.tab_reorder_generation.wrapping_add(1);
        let store = self.store.clone();
        store.update(cx, |store, cx| {
            store.dispatch(Command::MoveTab { id, to }, cx);
        });
        cx.notify();
    }

    pub(super) fn render_tab_bar(
        &self,
        sidebar_collapsed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = Palette::current(cx);
        let rem_px = f32::from(crate::theme::typography::current(cx).font_size.rem_px());
        let reduce_motion = effective_reduce_motion(self.motion_pref, cx.reduce_motion());
        let tab_anim_dur = effective_duration_ms(MICRO_MS, reduce_motion);
        let tab_reorder_dur = effective_duration_ms(TAB_REORDER_MS, reduce_motion);
        let (tabs, active_id): (Vec<(crate::session::TabId, SharedString, IconName)>, _) = {
            let store = self.store.read(cx);
            let active_id = store.active_tab_id();
            let list = store
                .tabs()
                .iter()
                .map(|tab| {
                    let state = tab.state();
                    let icon = match state.workspace_view() {
                        WorkspaceView::Home => IconName::LayoutDashboard,
                        WorkspaceView::Browse => {
                            if state.active().location().is_some_and(|p| !p.is_root()) {
                                IconName::FolderOpen
                            } else {
                                IconName::Cloud
                            }
                        }
                        WorkspaceView::Recent => IconName::Clock,
                        WorkspaceView::Transfers => IconName::ListChecks,
                        WorkspaceView::AddCloud => IconName::Cloud,
                        WorkspaceView::Settings => IconName::Settings,
                    };
                    (tab.id(), SharedString::from(tab.title()), icon)
                })
                .collect();
            (list, active_id)
        };
        let tab_count = tabs.len();
        let can_close = tab_count > 1;
        let can_add = tab_count < crate::session::MAX_TABS;
        // A count/selection-keyed phase gives both new and removed tabs one
        // shared 135ms Arc ease-out pulse instead of a hard list snap.
        let tab_bar_phase = transition(
            (
                SharedString::from(format!("workspace-tabs-{}-{}", tabs.len(), active_id.0)),
                "opacity",
            ),
            1.0_f32,
            micro_transition(reduce_motion),
            window,
            cx,
        );
        let store_sidebar = self.store.clone();
        let store_new = self.store.clone();
        let drag_app = cx.entity().downgrade();
        let bounds_app = drag_app.clone();
        let tab_ids: Vec<_> = tabs.iter().map(|(id, _, _)| *id).collect();
        let tab_child_offset: usize = if sidebar_collapsed { 2 } else { 0 };

        h_flex()
            .on_children_prepainted(move |children, _window, cx| {
                let Some(measured) =
                    children.get(tab_child_offset..tab_child_offset.saturating_add(tab_ids.len()))
                else {
                    return;
                };
                let next: Vec<_> = tab_ids
                    .iter()
                    .copied()
                    .zip(measured.iter().copied())
                    .collect();
                let app = bounds_app.clone();
                let _ = app.update(cx, |app, _cx| {
                    app.tab_bounds = next;
                });
            })
            .id("workspace-tab-bar")
            .opacity(tab_bar_phase)
            .w_full()
            .h(px(tab_bar_height_px(rem_px)))
            .flex_shrink_0()
            .items_center()
            .gap_1p5()
            .on_drag_move(
                cx.listener(|this, ev: &DragMoveEvent<TabDrag>, _window, cx| {
                    let drag_id = ev.drag(cx).id;
                    if this.tab_dragging != Some(drag_id) {
                        this.tab_dragging = Some(drag_id);
                        this.tab_reorder_shifts.clear();
                    }
                    if !ev.bounds.contains(&ev.event.position) {
                        return;
                    }
                    let (from, ids) = {
                        let store = this.store.read(cx);
                        let ids: Vec<_> = store.tabs().iter().map(|tab| tab.id()).collect();
                        let Some(from) = ids.iter().position(|candidate| *candidate == drag_id)
                        else {
                            return;
                        };
                        (from, ids)
                    };
                    // Count tabs whose midpoint is left of the pointer. The
                    // dragged tab's own slot subtracts one when moving right.
                    let mut insertion = 0usize;
                    for id in &ids {
                        let Some((_, bounds)) = this
                            .tab_bounds
                            .iter()
                            .find(|(candidate, _)| candidate == id)
                        else {
                            return;
                        };
                        if ev.event.position.x > bounds.center().x {
                            insertion += 1;
                        }
                    }
                    let to = if from < insertion {
                        insertion.saturating_sub(1)
                    } else {
                        insertion
                    };
                    let to = to.min(ids.len().saturating_sub(1));
                    if to != from {
                        this.reorder_tab(drag_id, to, cx);
                    }
                }),
            )
            .when(sidebar_collapsed, |this| {
                this.child(
                    div()
                        .id("tabbar-traffic-light-clearance")
                        .w(px(68.))
                        .h_full()
                        .flex_shrink_0()
                        .window_control_area(WindowControlArea::Drag),
                )
                .child(
                    div()
                        .id("tabbar-collapsed-toggle-slot")
                        .h_full()
                        .flex()
                        .flex_shrink_0()
                        .items_start()
                        .pt(px(collapsed_toggle_top_px(rem_px)))
                        .child(
                            SidebarToggleButton::new()
                                .collapsed(true)
                                .accessibility_label("展开侧边栏")
                                .on_click(move |_, _, cx| {
                                    store_sidebar.update(cx, |s, cx| {
                                        s.dispatch(Command::ToggleSidebar, cx);
                                    });
                                }),
                        ),
                )
            })
            .children(
                tabs.into_iter()
                    .enumerate()
                    .map(|(tab_index, (tab_id, title, icon))| {
                        let selected = tab_id == active_id;
                        let store_select = self.store.clone();
                        let store_close = self.store.clone();
                        let store_mid = self.store.clone();
                        let drag_title = title.clone();
                        let drag_app = drag_app.clone();
                        let dragging = cx.has_active_drag() && self.tab_dragging == Some(tab_id);
                        let reorder_shift = self
                            .tab_reorder_shifts
                            .iter()
                            .find_map(|(id, shift)| (*id == tab_id).then_some(*shift))
                            .unwrap_or(0.);
                        let reorder_generation = self.tab_reorder_generation;
                        // One `135ms` phase drives the whole active highlight, so moving
                        // the selection crossfades the pill instead of snapping it.
                        let highlight = transition(
                            (("workspace-tab-highlight", tab_id.0), "fill"),
                            if selected { 1.0_f32 } else { 0.0_f32 },
                            micro_transition(reduce_motion),
                            window,
                            cx,
                        );
                        let border_color = palette
                            .border
                            .interpolate(&palette.border_strong, highlight);
                        let background = palette.hover_bg.interpolate(&palette.card_bg, highlight);
                        let icon_color = palette
                            .text_muted
                            .interpolate(&palette.accent_text, highlight);
                        let title_color = palette.text_muted.interpolate(&palette.text, highlight);
                        let pill = h_flex()
                            .id(("workspace-tab", tab_id.0))
                            .h(px(28.))
                            .max_w(px(184.))
                            .min_w(px(84.))
                            .pl_2p5()
                            .pr_1p5()
                            .gap_1p5()
                            .items_center()
                            .rounded(px(8.))
                            .cursor_pointer()
                            .border_1()
                            .border_color(border_color)
                            .bg(background)
                            .when(!selected, |pill| pill.hover(|s| s.bg(palette.selected_bg)))
                            .on_click(move |_, _, cx| {
                                store_select.update(cx, |s, cx| {
                                    s.dispatch(Command::SelectTab { id: tab_id }, cx);
                                });
                            })
                            .when(dragging, |pill| pill.opacity(0.35))
                            .on_drag(
                                TabDrag {
                                    id: tab_id,
                                    title: drag_title,
                                    icon,
                                },
                                move |drag, _, _, cx| {
                                    cx.new(|_| TabDragPreview {
                                        title: drag.title.clone(),
                                        icon: drag.icon,
                                    })
                                },
                            )
                            .on_drop(move |_drag: &TabDrag, _window, cx| {
                                let app = drag_app.clone();
                                cx.defer(move |cx| {
                                    let _ = app.update(cx, |app, cx| app.finish_tab_drag(cx));
                                });
                            })
                            .on_mouse_down(MouseButton::Middle, move |_, _, cx| {
                                if can_close {
                                    store_mid.update(cx, |s, cx| {
                                        s.dispatch(Command::CloseTab { id: tab_id }, cx);
                                    });
                                }
                            })
                            .child(Icon::new(icon).xsmall().text_color(icon_color))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .font_medium()
                                    .truncate()
                                    .text_color(title_color)
                                    .child(title),
                            )
                            .when(can_close, |pill| {
                                pill.child(
                                    Button::new(("workspace-tab-close", tab_id.0))
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::X)
                                        .accessibility_label(format!("关闭标签页 {}", tab_id.0))
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            store_close.update(cx, |s, cx| {
                                                s.dispatch(Command::CloseTab { id: tab_id }, cx);
                                            });
                                        }),
                                )
                            });
                        let store_menu = self.store.clone();
                        let has_right = tab_index + 1 < tab_count;
                        let pill = pill.context_menu(move |menu, _, _| {
                            let store_duplicate = store_menu.clone();
                            let store_close = store_menu.clone();
                            let store_close_others = store_menu.clone();
                            let store_close_right = store_menu.clone();
                            menu.item(
                                PopupMenuItem::new("复制此标签页")
                                    .disabled(!can_add)
                                    .on_click(move |_, _, cx| {
                                        dispatch_tab_menu_command(
                                            store_duplicate.clone(),
                                            Command::DuplicateTab { id: tab_id },
                                            cx,
                                        );
                                    }),
                            )
                            .item(
                                PopupMenuItem::new("关闭此标签页")
                                    .disabled(!can_close)
                                    .on_click(move |_, _, cx| {
                                        dispatch_tab_menu_command(
                                            store_close.clone(),
                                            Command::CloseTab { id: tab_id },
                                            cx,
                                        );
                                    }),
                            )
                            .item(
                                PopupMenuItem::new("关闭其他标签页")
                                    .disabled(!can_close)
                                    .on_click(move |_, _, cx| {
                                        dispatch_tab_menu_command(
                                            store_close_others.clone(),
                                            Command::CloseOtherTabs { id: tab_id },
                                            cx,
                                        );
                                    }),
                            )
                            .item(
                                PopupMenuItem::new("关闭右侧标签页")
                                    .disabled(!has_right)
                                    .on_click(move |_, _, cx| {
                                        dispatch_tab_menu_command(
                                            store_close_right.clone(),
                                            Command::CloseTabsToRight { id: tab_id },
                                            cx,
                                        );
                                    }),
                            )
                        });
                        if tab_reorder_dur > Duration::ZERO && reorder_shift != 0. {
                            let easing = arc_ease_out();
                            pill.with_animation(
                                SharedString::from(format!(
                                    "tab-reorder-{}-{}",
                                    reorder_generation, tab_id.0
                                )),
                                gpui_kit::Animation::new(tab_reorder_dur)
                                    .with_easing(move |progress| easing.sample(progress)),
                                move |el, d| {
                                    let remain = 1.0 - d.clamp(0.0, 1.0);
                                    el.relative().left(px(reorder_shift * remain))
                                },
                            )
                            .into_any_element()
                        } else if tab_anim_dur > Duration::ZERO {
                            let easing = arc_ease_out();
                            pill.with_animation(
                                SharedString::from(format!("tab-enter-{}", tab_id.0)),
                                gpui_kit::Animation::new(tab_anim_dur)
                                    .with_easing(move |progress| easing.sample(progress)),
                                |el, d| el.opacity(d.clamp(0.0, 1.0)),
                            )
                            .into_any_element()
                        } else {
                            pill.into_any_element()
                        }
                    }),
            )
            .child(
                Button::new("workspace-new-tab-btn")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Plus)
                    .accessibility_label("新建标签页")
                    .disabled(!can_add)
                    .on_click(move |_, _, cx| {
                        store_new.update(cx, |s, cx| {
                            s.dispatch(Command::NewTab, cx);
                        });
                    }),
            )
            .child(
                self.drag.attach(
                    div()
                        .id("workspace-tabbar-drag-spacer")
                        .flex_1()
                        .h_full()
                        .window_control_area(WindowControlArea::Drag),
                ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{TAB_BAR_MIN_HEIGHT_PX, collapsed_toggle_top_px, tab_bar_height_px};
    use crate::theme::typography::UiFontSize;
    use crate::views::sidebar::{
        SIDEBAR_TOGGLE_SIZE_REM, expanded_toggle_center_y_px, expanded_toggle_row_bottom_px,
        expanded_toggle_row_top_px, expanded_toggle_top_px, sidebar_toggle_row_px,
    };

    fn toggle_half_px(rem_px: f32) -> f32 {
        rem_px * SIDEBAR_TOGGLE_SIZE_REM / 2.0
    }

    /// Vertical center of the collapsed sidebar toggle from the window top.
    fn collapsed_toggle_center_y_px(rem_px: f32) -> f32 {
        collapsed_toggle_top_px(rem_px) + toggle_half_px(rem_px)
    }

    #[test]
    fn collapsed_and_expanded_sidebar_toggle_vertical_centers_match() {
        for size in UiFontSize::ALL {
            let rem_px = f32::from(size.rem_px());
            let expanded_top = expanded_toggle_top_px(rem_px);
            let expanded_center = expanded_toggle_center_y_px(rem_px);
            let collapsed_center = collapsed_toggle_center_y_px(rem_px);
            assert!(
                (expanded_center - collapsed_center).abs() < 0.001,
                "{size:?}: expanded center {expanded_center} vs collapsed {collapsed_center}"
            );
            assert!(
                (expanded_center - (expanded_top + toggle_half_px(rem_px))).abs() < 0.001,
                "{size:?}: expanded center is not the button midpoint"
            );
        }
        // Standard 16px root: a 24px button at 14px top has its center at 26px.
        let standard = f32::from(UiFontSize::Standard.rem_px());
        assert_eq!(expanded_toggle_top_px(standard), 14.0);
        assert_eq!(collapsed_toggle_center_y_px(standard), 26.0);
        assert_eq!(expanded_toggle_center_y_px(standard), 26.0);
        assert_eq!(sidebar_toggle_row_px(standard), 28.0);
        assert_eq!(tab_bar_height_px(standard), 38.0);
    }

    #[test]
    fn sidebar_toggle_stays_inside_the_tab_bar_and_sidebar_row_at_every_font_size() {
        for size in UiFontSize::ALL {
            let rem_px = f32::from(size.rem_px());
            let half = toggle_half_px(rem_px);

            let bar_height = tab_bar_height_px(rem_px);
            assert!(bar_height >= TAB_BAR_MIN_HEIGHT_PX);
            let collapsed_top = collapsed_toggle_top_px(rem_px);
            let collapsed_bottom = collapsed_top + 2.0 * half;
            assert!(collapsed_top >= 0.0, "{size:?}: negative toggle top");
            assert!(
                collapsed_bottom <= bar_height + 0.001,
                "{size:?}: collapsed toggle bottom {collapsed_bottom} exceeds bar {bar_height}"
            );

            let expanded_top = expanded_toggle_top_px(rem_px);
            let expanded_bottom = expanded_top + 2.0 * half;
            assert!(
                expanded_top >= expanded_toggle_row_top_px(rem_px) - 0.001,
                "{size:?}: expanded toggle top {expanded_top} is above its row"
            );
            assert!(
                expanded_bottom <= expanded_toggle_row_bottom_px(rem_px) + 0.001,
                "{size:?}: expanded toggle bottom {expanded_bottom} exceeds its row"
            );
        }
    }
}
