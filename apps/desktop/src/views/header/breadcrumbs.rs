use super::WorkspaceHeaderView;
use crate::motion::{arc_ease_out, overlay_duration};
use crate::session::{Command, PaneId, SidebarRemote};
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Selectable as _, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_domain::{CloudEntry, CloudPath};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

/// A breadcrumb menu is a shortcut, not a second directory browser. Bounding
/// it keeps a 50k-row cached directory from mounting tens of thousands of
/// focusable rows; the footer discloses the omitted count.
pub(super) const MAX_BREADCRUMB_MENU_PATHS: usize = 100;

/// Resolves the friendly label for one breadcrumb segment: root shows the
/// sidebar remote's display name if known; child folders show their basename.
pub(crate) fn breadcrumb_label(path: &CloudPath, remotes: &[SidebarRemote]) -> SharedString {
    if path.is_root() {
        let remote_key = path.remote();
        if let Some(found) = remotes.iter().find(|r| r.raw_name == remote_key) {
            return SharedString::from(found.display_name.clone());
        }
        return SharedString::from(remote_key.to_owned());
    }
    let name = path
        .relative_path()
        .rsplit('/')
        .next()
        .unwrap_or(path.relative_path());
    SharedString::from(name.to_owned())
}

/// Returns breadcrumb segments capped for narrow cards (`root`, `…`, last two)
/// when depth exceeds `max_segments`, preserving full clickable paths.
pub(crate) fn compact_segments(path: &CloudPath, max_segments: usize) -> Vec<(bool, CloudPath)> {
    let segs = path.segments();
    if segs.len() <= max_segments || max_segments < 3 {
        return segs.into_iter().map(|p| (false, p)).collect();
    }
    let mut out = Vec::with_capacity(max_segments);
    out.push((false, segs[0].clone()));
    // Middle ellipsis jumps back to the parent of the first kept tail segment.
    let tail_start = segs.len() - (max_segments - 2);
    out.push((true, segs[tail_start - 1].clone()));
    for seg in &segs[tail_start..] {
        out.push((false, seg.clone()));
    }
    out
}

/// The ancestor whose quick-switch popover is open. `current` is the branch
/// the active breadcrumb path is on, so the menu can mark it without guessing
/// from display text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct BreadcrumbMenuTarget {
    pub(super) pane: PaneId,
    pub(super) ancestor: CloudPath,
    pub(super) current: CloudPath,
}

/// Projects a cached parent listing to safe direct-child paths in listing
/// order. Files and malformed names never become navigation targets.
pub(super) fn cached_sibling_paths(parent: &CloudPath, entries: &[CloudEntry]) -> Vec<CloudPath> {
    entries
        .iter()
        .filter(|entry| entry.is_dir)
        .filter_map(|entry| parent.join(&entry.name).ok())
        .collect()
}

/// Keeps the popover bounded while reporting how many real cached choices were
/// omitted. The caller renders `total` separately from the returned prefix.
pub(super) fn bounded_menu_paths(paths: Vec<CloudPath>) -> (Vec<CloudPath>, usize) {
    let total = paths.len();
    let shown = total.min(MAX_BREADCRUMB_MENU_PATHS);
    (paths.into_iter().take(shown).collect(), total)
}

/// Closes only the popover that requested it. This identity guard matters when
/// one trigger opens a different popover during the same outside-click pass.
fn close_breadcrumb_menu(
    target: &BreadcrumbMenuTarget,
    menu: &Rc<RefCell<Option<BreadcrumbMenuTarget>>>,
    cx: &mut App,
) {
    let close = {
        let mut slot = menu.borrow_mut();
        if slot.as_ref() == Some(target) {
            slot.take();
            true
        } else {
            false
        }
    };
    if close {
        cx.refresh_windows();
    }
}

impl WorkspaceHeaderView {
    /// Cached sibling-directory popover shared by the unified header and both
    /// ArcMD pane cards. Root switches among already-loaded sidebar remotes;
    /// every deeper segment reads only `DirListingCache` through the store.
    fn render_breadcrumb_menu(
        &self,
        id_prefix: &str,
        target: &BreadcrumbMenuTarget,
        palette: &Palette,
        cx: &App,
        reduce_motion: bool,
    ) -> AnyElement {
        let state = self.store.read(cx).state();
        let remotes = state.sidebar_remotes();
        let is_root = target.ancestor.is_root();
        let (paths, empty_message) = if is_root {
            (
                remotes
                    .iter()
                    .filter_map(|remote| CloudPath::root(&remote.raw_name).ok())
                    .collect::<Vec<_>>(),
                "暂无可切换的网盘",
            )
        } else if let Some(entries) = self
            .store
            .read(cx)
            .cached_directory(&target.ancestor.parent())
        {
            (
                cached_sibling_paths(&target.ancestor.parent(), &entries),
                "此目录没有子文件夹",
            )
        } else {
            (Vec::new(), "此目录暂无缓存，请先打开该目录后再快切")
        };
        let (shown_paths, total_paths) = bounded_menu_paths(paths);
        let shown_count = shown_paths.len();
        let current = target.current.clone();
        let title = if is_root {
            "切换网盘"
        } else {
            "切换同级目录"
        };

        let esc_state = self.breadcrumb_menu.clone();
        let esc_target = target.clone();
        let mut menu = v_flex()
            .id(SharedString::from(format!(
                "{id_prefix}-crumb-menu-{}-{}",
                target.pane.key(),
                target.ancestor
            )))
            .w(px(280.))
            .max_h(px(336.))
            .p_1()
            .gap_1()
            .rounded(px(10.))
            .bg(palette.elevated_bg)
            .border_1()
            .border_color(palette.border_strong)
            .shadow_md()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(move |event: &KeyDownEvent, _window, cx| {
                if event.keystroke.key == "escape" {
                    close_breadcrumb_menu(&esc_target, &esc_state, cx);
                    cx.stop_propagation();
                }
            })
            .child(
                v_flex()
                    .w_full()
                    .px_1()
                    .pt_0p5()
                    .gap_0p5()
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(palette.text)
                            .child(title),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_muted)
                            .truncate()
                            .child(if is_root {
                                "来自当前账号列表".to_owned()
                            } else {
                                format!(
                                    "来自缓存：{}",
                                    breadcrumb_label(&target.ancestor, &remotes)
                                )
                            }),
                    ),
            );

        if shown_paths.is_empty() {
            menu = menu.child(
                div()
                    .w_full()
                    .px_2()
                    .py_3()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child(empty_message),
            );
        } else {
            let mut rows = v_flex()
                .id(SharedString::from(format!(
                    "{id_prefix}-crumb-menu-rows-{}-{}",
                    target.pane.key(),
                    target.ancestor
                )))
                .w_full()
                .max_h(px(252.))
                .gap_0p5()
                .overflow_y_scroll();
            for path in shown_paths {
                let is_current = path == current;
                let label = breadcrumb_label(&path, &remotes);
                let accessibility_label = if is_current {
                    format!("当前目录：{label}")
                } else {
                    format!("切换到目录：{label}")
                };
                let store = self.store.clone();
                let pane = target.pane;
                let menu_state = self.breadcrumb_menu.clone();
                let destination = path.clone();
                let current = current.clone();
                rows = rows.child(
                    Button::new(SharedString::from(format!(
                        "{id_prefix}-crumb-menu-item-{}-{}",
                        pane.key(),
                        path
                    )))
                    .ghost()
                    .xsmall()
                    .w_full()
                    .icon(if is_current {
                        IconName::Check
                    } else {
                        IconName::Folder
                    })
                    .label(label)
                    .selected(is_current)
                    .accessibility_label(accessibility_label)
                    .on_click(move |_, _, cx| {
                        menu_state.borrow_mut().take();
                        if destination != current {
                            store.update(cx, |store, cx| {
                                store.dispatch(
                                    Command::Navigate {
                                        pane,
                                        path: destination.clone(),
                                    },
                                    cx,
                                );
                            });
                        }
                        cx.refresh_windows();
                    }),
                );
            }
            menu = menu.child(rows);
        }

        if total_paths > shown_count {
            menu = menu.child(
                div()
                    .w_full()
                    .px_1()
                    .pb_0p5()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child(format!(
                        "仅显示前 {} 个，另有 {} 个未显示",
                        shown_count,
                        total_paths - shown_count
                    )),
            );
        }

        let duration = overlay_duration(reduce_motion);
        let easing = arc_ease_out();
        let menu: AnyElement = if duration > Duration::ZERO {
            menu.with_animation(
                SharedString::from(format!(
                    "{id_prefix}-crumb-menu-appear-{}-{}",
                    target.pane.key(),
                    target.ancestor
                )),
                Animation::new(duration).with_easing(move |progress| easing.sample(progress)),
                |element, delta| {
                    let phase = delta.clamp(0.0, 1.0);
                    element.opacity(phase).mt(px((1.0 - phase) * -4.0))
                },
            )
            .into_any_element()
        } else {
            menu.into_any_element()
        };

        deferred(
            anchored()
                .anchor(Anchor::TopLeft)
                .offset(point(px(0.), px(26.)))
                .snap_to_window_with_margin(px(8.))
                .child(menu),
        )
        .with_priority(30)
        .into_any_element()
    }

    pub(super) fn render_breadcrumbs(
        &self,
        id_prefix: &str,
        pane: PaneId,
        max_segments: usize,
        palette: &Palette,
        cx: &App,
        reduce_motion: bool,
    ) -> Div {
        let state = self.store.read(cx).state();
        let remotes = state.sidebar_remotes();
        let pane_state = state.pane(pane);
        let mut bar = h_flex()
            .min_w_0()
            .flex_1()
            .items_center()
            .gap_1()
            .overflow_hidden();

        let Some(location) = pane_state.location() else {
            return bar.child(
                div()
                    .text_sm()
                    .font_medium()
                    .text_color(palette.text_muted)
                    .truncate()
                    .child(pane_state.status().to_owned()),
            );
        };

        let segments = compact_segments(location, max_segments);
        let total = segments.len();
        for (ix, (is_ellipsis, seg)) in segments.into_iter().enumerate() {
            if ix > 0 {
                bar = bar.child(
                    div()
                        .text_xs()
                        .text_color(palette.text_subtle)
                        .flex_shrink_0()
                        .child("/"),
                );
            }
            let is_last = ix + 1 == total;
            let label: SharedString = if is_ellipsis {
                SharedString::from("…")
            } else {
                breadcrumb_label(&seg, &remotes)
            };
            let store = self.store.clone();
            let path = seg.clone();
            let menu_state = self.breadcrumb_menu.clone();
            let mut crumb = h_flex()
                .id(SharedString::from(format!("{id_prefix}-crumb-{ix}-{seg}")))
                .items_center()
                .gap_0p5()
                .flex_shrink_0()
                .child(
                    div()
                        .id(SharedString::from(format!(
                            "{id_prefix}-crumb-label-{ix}-{seg}"
                        )))
                        .px_1p5()
                        .py_0p5()
                        .rounded(px(6.))
                        .max_w(px(160.))
                        .overflow_hidden()
                        .cursor_pointer()
                        .hover(|s| s.bg(palette.hover_bg))
                        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                        .on_click(move |_, _, cx| {
                            menu_state.borrow_mut().take();
                            let target = path.clone();
                            store.update(cx, |s, cx| {
                                s.dispatch(Command::Navigate { pane, path: target }, cx);
                            });
                        })
                        .child(
                            div()
                                .text_sm()
                                .when(is_last, |d| d.font_semibold().text_color(palette.text))
                                .when(!is_last, |d| d.font_normal().text_color(palette.text_muted))
                                .truncate()
                                .child(label.clone()),
                        ),
                );

            // The text keeps its direct-navigation behavior; this separate
            // chevron is the quick-switch trigger, so a click never has to
            // guess whether the user meant "go here" or "show siblings".
            if !is_last {
                let menu_target = BreadcrumbMenuTarget {
                    pane,
                    ancestor: seg.clone(),
                    current: seg.clone(),
                };
                let is_open = self.breadcrumb_menu.borrow().as_ref() == Some(&menu_target);
                let trigger_state = self.breadcrumb_menu.clone();
                let toggle_target = menu_target.clone();
                let esc_state = self.breadcrumb_menu.clone();
                let esc_target = menu_target.clone();
                let trigger_label = if is_ellipsis {
                    "显示省略路径的同级目录".to_owned()
                } else {
                    format!("切换同级目录：{label}")
                };
                crumb = crumb.child(
                    div()
                        .id(SharedString::from(format!("{id_prefix}-crumb-switch-{ix}")))
                        .relative()
                        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                        .on_key_down(move |event: &KeyDownEvent, _window, cx| {
                            if event.keystroke.key == "escape" {
                                close_breadcrumb_menu(&esc_target, &esc_state, cx);
                                cx.stop_propagation();
                            }
                        })
                        .child(
                            Button::new(SharedString::from(format!(
                                "{id_prefix}-crumb-switch-button-{ix}"
                            )))
                            .ghost()
                            .xsmall()
                            .icon(IconName::ChevronDown)
                            .selected(is_open)
                            .open(is_open)
                            .tooltip(trigger_label.clone())
                            .accessibility_label(trigger_label)
                            .on_click(move |_, _, cx| {
                                {
                                    let mut slot = trigger_state.borrow_mut();
                                    if slot.as_ref() == Some(&toggle_target) {
                                        slot.take();
                                    } else {
                                        slot.replace(toggle_target.clone());
                                    }
                                }
                                cx.refresh_windows();
                            }),
                        )
                        .when(is_open, |this| {
                            let close_state = self.breadcrumb_menu.clone();
                            let close_target = menu_target.clone();
                            this.on_mouse_down_out(move |_, _, cx| {
                                close_breadcrumb_menu(&close_target, &close_state, cx);
                            })
                            .child(self.render_breadcrumb_menu(
                                id_prefix,
                                &menu_target,
                                palette,
                                cx,
                                reduce_motion,
                            ))
                        }),
                );
            }
            bar = bar.child(crumb);
        }
        bar
    }
}
