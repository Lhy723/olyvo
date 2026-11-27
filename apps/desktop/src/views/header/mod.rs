//! Unified 44px workspace top bar and 40px ArcMD per-pane card headers.
//!
//! Renders inside the floating workspace card: macOS traffic-light clearance
//! (when the sidebar is collapsed), back/forward history, clickable breadcrumbs
//! with cached sibling-directory quick-switch popovers, collapsible `⌘F` folder
//! filter pill, one-click kind filter chips
//! ([`DocFilter`]), bounded-spin `⌘R` refresh button, single/dual-pane switcher,
//! and `⌘I` inspector toggle.

mod breadcrumbs;
mod controls;
#[cfg(test)]
mod tests;

use crate::infra::settings::MotionPreference;
use crate::motion::effective_reduce_motion;
use crate::session::{Command, PaneId, WorkspaceView};
use crate::store::{SessionStore, StoreEvent};
use crate::theme::{Palette, TOOLBAR_HEIGHT};
use crate::views::window_drag::WindowDragHandle;
use breadcrumbs::BreadcrumbMenuTarget;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{Icon, Sizable as _, StyledExt as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

#[allow(unused_imports)]
pub(crate) use breadcrumbs::{breadcrumb_label, compact_segments};
#[allow(unused_imports)]
pub(crate) use controls::{
    DocFilter, LARGE_FILE_BYTES, SORT_TARGETS, doc_chips_supported, doc_filter, set_doc_filter,
    sort_shortcut_glyph, sort_target_label, toggled_doc_filter,
};

pub(crate) type CopyToOtherHandler = Rc<dyn Fn(&mut Window, &mut App)>;
pub(crate) type CompareFoldersHandler = Rc<dyn Fn(&mut Window, &mut App)>;
pub(crate) type CompareFilesHandler = Rc<dyn Fn(&mut Window, &mut App)>;

pub(crate) struct WorkspaceHeaderView {
    store: Entity<SessionStore>,
    drag: WindowDragHandle,
    filters: [Entity<InputState>; 2],
    filter_values: [String; 2],
    refresh_spin_until: Option<Instant>,
    motion_pref: MotionPreference,
    on_copy_to_other: Option<CopyToOtherHandler>,
    on_compare_folders: Option<CompareFoldersHandler>,
    on_compare_files: Option<CompareFilesHandler>,
    /// Shared by the single-pane renderer and both dual-pane card headers.
    /// Interior mutability keeps those render paths on one implementation
    /// without routing every click back through this entity.
    breadcrumb_menu: Rc<RefCell<Option<BreadcrumbMenuTarget>>>,
    _subscriptions: Vec<Subscription>,
}

impl WorkspaceHeaderView {
    pub(crate) fn new(
        store: Entity<SessionStore>,
        on_copy_to_other: Option<CopyToOtherHandler>,
        on_compare_folders: Option<CompareFoldersHandler>,
        on_compare_files: Option<CompareFilesHandler>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let primary_filter = cx.new(|cx| InputState::new(window, cx).placeholder("过滤当前文件夹"));
        let secondary_filter =
            cx.new(|cx| InputState::new(window, cx).placeholder("过滤目标文件夹"));

        let mut subscriptions = vec![cx.subscribe_in(
            &store,
            window,
            |this, store, _event: &StoreEvent, window, cx| {
                this.sync_filters_from_store(window, cx);
                let state = store.read(cx).state();
                let stale = this
                    .breadcrumb_menu
                    .borrow()
                    .as_ref()
                    .is_some_and(|target| {
                        state.workspace_view() != WorkspaceView::Browse
                            || state.pane(target.pane).location().is_none_or(|location| {
                                !location.segments().contains(&target.ancestor)
                            })
                    });
                if stale {
                    this.breadcrumb_menu.borrow_mut().take();
                }
                cx.notify();
            },
        )];

        for (pane, filter) in [
            (PaneId::Primary, &primary_filter),
            (PaneId::Secondary, &secondary_filter),
        ] {
            subscriptions.push(cx.subscribe_in(
                filter,
                window,
                move |this, input, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        let value = input.read(cx).value().to_string();
                        if value != this.filter_values[pane.index()] {
                            this.filter_values[pane.index()] = value.clone();
                            this.store.update(cx, |s, cx| {
                                s.dispatch(
                                    Command::SetFilter {
                                        pane,
                                        filter: value,
                                    },
                                    cx,
                                );
                            });
                        }
                    } else if matches!(event, InputEvent::PressEnter { .. }) {
                        // Keep focus cleanly in the workspace on Enter.
                        let _ = window;
                    }
                },
            ));
        }

        Self {
            store,
            drag: WindowDragHandle::new(),
            filters: [primary_filter, secondary_filter],
            filter_values: [String::new(), String::new()],
            refresh_spin_until: None,
            motion_pref: MotionPreference::System,
            on_copy_to_other,
            on_compare_folders,
            on_compare_files,
            breadcrumb_menu: Rc::new(RefCell::new(None)),
            _subscriptions: subscriptions,
        }
    }

    pub(crate) fn set_motion_pref(&mut self, pref: MotionPreference, cx: &mut Context<Self>) {
        self.motion_pref = pref;
        cx.notify();
    }
}

impl Render for WorkspaceHeaderView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::current(cx);
        let state = self.store.read(cx).state();
        let workspace_view = state.workspace_view();
        let welcome = state.should_show_welcome() && workspace_view == WorkspaceView::Browse;
        let active_pane = state.active_pane();
        let pane_state = state.pane(active_pane);
        let can_back = pane_state.can_go_back();
        let can_forward = pane_state.can_go_forward();
        let reduce_motion = effective_reduce_motion(self.motion_pref, cx.reduce_motion());

        let left_area: AnyElement = if welcome {
            div()
                .text_sm()
                .font_semibold()
                .text_color(palette.text)
                .child("欢迎使用 Olyvo")
                .into_any_element()
        } else {
            match workspace_view {
                WorkspaceView::Browse => self
                    .render_browse_navigation(
                        active_pane,
                        can_back,
                        can_forward,
                        &palette,
                        cx,
                        reduce_motion,
                    )
                    .into_any_element(),
                WorkspaceView::Recent => h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(IconName::Clock)
                            .small()
                            .text_color(palette.text_muted),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .text_color(palette.text)
                            .child("最近文件"),
                    )
                    .into_any_element(),
                WorkspaceView::Home | WorkspaceView::AddCloud | WorkspaceView::Settings => h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(match workspace_view {
                            WorkspaceView::Home => IconName::LayoutDashboard,
                            WorkspaceView::AddCloud => IconName::Plus,
                            WorkspaceView::Settings => IconName::Settings,
                            _ => IconName::Info,
                        })
                        .small()
                        .text_color(palette.text_muted),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .text_color(palette.text)
                            .child(match workspace_view {
                                WorkspaceView::Home => "首页概览",
                                WorkspaceView::AddCloud => "添加与管理云盘",
                                WorkspaceView::Settings => "应用设置",
                                _ => "",
                            }),
                    )
                    .into_any_element(),
                WorkspaceView::Transfers => h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(IconName::ListChecks)
                            .small()
                            .text_color(palette.text_muted),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .text_color(palette.text)
                            .child("传输历史"),
                    )
                    .into_any_element(),
            }
        };

        h_flex()
            .id("workspace-header-44px")
            .map(|bar| self.drag.attach(bar))
            .w_full()
            .h(TOOLBAR_HEIGHT)
            .px_3()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(palette.border)
            .child(left_area)
            // Draggable spacer occupying spare titlebar width.
            .child(
                div()
                    .id("hdr-drag-spacer")
                    .min_w(px(24.))
                    .flex_1()
                    .h_full()
                    .window_control_area(WindowControlArea::Drag),
            )
            .when(workspace_view == WorkspaceView::Home, |this| {
                self.render_home_controls(this)
            })
            .when(
                !welcome && workspace_view == WorkspaceView::Browse,
                |this| self.render_browse_controls(this, &palette, cx),
            )
    }
}
