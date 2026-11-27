//! Miller columns (multi-column) view.

use super::*;
use crate::theme::tokens::{RADIUS_SM, SPACE_SM, SPACE_XS};

impl FileListView {
    pub(super) fn render_miller_columns(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = Palette::current(cx);
        let pane_id = self.pane;
        let location = {
            let store = self.store.read(cx);
            store.state().pane(pane_id).location().cloned()
        };

        // Layout belongs to the view, not to settings: it survives tab and
        // browse-mode switches for this process, but is never written to disk.
        {
            let store = self.store.read(cx);
            self.miller_memory
                .retain_open_tabs(store.tabs().iter().map(|tab| tab.id()));
        }
        let tab_id = self.store.read(cx).active_tab_id();
        let ratios = self.miller_memory.ratios(tab_id);
        let ready_target = self.dwell_ready_target.clone();

        let mut ancestor_paths = Vec::new();
        if let Some(loc) = location.as_ref()
            && !loc.is_root()
        {
            let mut cursor = loc.parent();
            let mut rev = Vec::new();
            loop {
                rev.push(cursor.clone());
                if cursor.is_root() {
                    break;
                }
                cursor = cursor.parent();
            }
            rev.reverse();
            ancestor_paths = rev;
        }

        // Render up to the last two cached ancestor hierarchy levels cleanly (no duplicate details pane!).
        let mut ancestor_cols: Vec<AnyElement> = Vec::new();
        let display_ancestors: Vec<(usize, &CloudPath)> = ancestor_paths
            .iter()
            .enumerate()
            .rev()
            .take(2)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();

        for (slot, (col_idx, anc_path)) in display_ancestors.iter().copied().enumerate() {
            let child_target_name = if col_idx + 1 < ancestor_paths.len() {
                ancestor_paths[col_idx + 1]
                    .relative_path()
                    .rsplit('/')
                    .next()
                    .unwrap_or("")
            } else {
                location
                    .as_ref()
                    .and_then(|l| l.relative_path().rsplit('/').next())
                    .unwrap_or("")
            };
            let column_ratio = ratios.ancestor_ratio(slot);

            if let Some(siblings) = self.store.read(cx).cached_directory(anc_path) {
                let mut col = v_flex()
                    .id(SharedString::from(format!(
                        "miller-anc-col-{}-{}",
                        pane_id.key(),
                        anc_path
                    )))
                    .w(relative(column_ratio))
                    .h_full()
                    .flex_shrink_0()
                    .min_w_0()
                    .border_r_1()
                    .border_color(p.border)
                    .overflow_y_scroll()
                    .p_1p5()
                    .gap_0p5();
                for sib in siblings.into_iter().filter(|e| e.is_dir) {
                    let is_active_dir = sib.name == child_target_name;
                    if let Ok(target) = anc_path.join(&sib.name) {
                        let click_path = target.clone();
                        let hover_path = target.clone();
                        let mut row = h_flex()
                            .id(SharedString::from(format!(
                                "miller-sib-{}-{}",
                                pane_id.key(),
                                target
                            )))
                            .w_full()
                            .h(px(28.))
                            .px_2()
                            .gap_1p5()
                            .items_center()
                            .rounded(RADIUS_SM)
                            .cursor_pointer()
                            .bg(if is_active_dir {
                                p.selected_bg
                            } else {
                                gpui_kit::transparent_black()
                            })
                            .hover(|s| s.bg(p.hover_bg))
                            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                                this.on_path_hover(hover_path.clone(), *hovered, cx);
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.dispatch(
                                    Command::Navigate {
                                        pane: pane_id,
                                        path: click_path.clone(),
                                    },
                                    cx,
                                );
                            }))
                            .child(Icon::new(IconName::Folder).xsmall().text_color(
                                if is_active_dir {
                                    p.accent_text
                                } else {
                                    p.text_muted
                                },
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .when(is_active_dir, |d| d.font_semibold())
                                    .text_overflow(TextOverflow::TruncateMiddle(
                                        SharedString::from("…"),
                                    ))
                                    .text_color(p.text)
                                    .child(sib.name),
                            )
                            .child(Icon::new(IconName::ChevronRight).xsmall().text_color(
                                if is_active_dir {
                                    p.accent_text
                                } else {
                                    p.text_subtle
                                },
                            ));
                        row = Self::with_dwell_path_tooltip(row, ready_target.clone(), target);
                        col = col.child(row);
                    }
                }
                ancestor_cols.push(col.into_any_element());
            } else {
                let anc_label = if anc_path.is_root() {
                    self.store
                        .read(cx)
                        .state()
                        .remote_display_name(anc_path.remote())
                } else {
                    anc_path
                        .relative_path()
                        .rsplit('/')
                        .next()
                        .unwrap_or(anc_path.remote())
                        .to_owned()
                };
                let jump_path = anc_path.clone();
                let hover_path = anc_path.clone();
                let mut row = h_flex()
                    .id(SharedString::from(format!(
                        "miller-anc-btn-{}-{}",
                        pane_id.key(),
                        anc_path
                    )))
                    .w_full()
                    .h(px(28.))
                    .px_2()
                    .gap_1p5()
                    .items_center()
                    .rounded(RADIUS_SM)
                    .cursor_pointer()
                    .hover(|s| s.bg(p.hover_bg))
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        this.on_path_hover(hover_path.clone(), *hovered, cx);
                    }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.dispatch(
                            Command::Navigate {
                                pane: pane_id,
                                path: jump_path.clone(),
                            },
                            cx,
                        );
                    }))
                    .child(
                        Icon::new(if anc_path.is_root() {
                            IconName::Cloud
                        } else {
                            IconName::Folder
                        })
                        .xsmall()
                        .text_color(p.accent_text),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_overflow(TextOverflow::TruncateMiddle(SharedString::from("…")))
                            .text_color(p.text)
                            .child(anc_label),
                    );
                row = Self::with_dwell_path_tooltip(row, ready_target.clone(), anc_path.clone());
                ancestor_cols.push(
                    v_flex()
                        .id(SharedString::from(format!(
                            "miller-anc-fallback-{}-{}",
                            pane_id.key(),
                            anc_path
                        )))
                        .w(relative(column_ratio))
                        .h_full()
                        .flex_shrink_0()
                        .min_w_0()
                        .border_r_1()
                        .border_color(p.border)
                        .p_1p5()
                        .child(row)
                        .into_any_element(),
                );
            }
        }

        let count = self.rows.len();
        let current_col = div()
            .w(relative(ratios.current_ratio(display_ancestors.len())))
            .min_w_0()
            .flex_shrink_0()
            .h_full()
            .child(
                uniform_list(
                    SharedString::from(format!("miller-cur-list-{}", pane_id.key())),
                    count,
                    cx.processor(Self::render_rows),
                )
                .track_scroll(&self.scroll_handle)
                .size_full(),
            );

        let mut handles = Vec::new();
        let mut boundary = 0.0;
        for (divider, (_, path)) in display_ancestors.iter().enumerate() {
            boundary += ratios.ancestor_ratio(divider);
            let handle = div()
                .id(SharedString::from(format!(
                    "miller-resize-{}-{}",
                    pane_id.key(),
                    path
                )))
                .absolute()
                .left(relative(boundary))
                .top_0()
                .bottom_0()
                .w(SPACE_SM)
                .ml(px(-f32::from(SPACE_SM) / 2.0))
                .cursor_col_resize()
                .flex()
                .items_center()
                .justify_center()
                .role(Role::Splitter)
                .aria_label("调整 Miller 列宽")
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        if event.click_count >= 2 {
                            this.reset_miller_ratios(cx);
                        } else {
                            this.begin_miller_drag(divider, f32::from(event.position.x), cx);
                        }
                    }),
                )
                .child(
                    div()
                        .w(SPACE_XS)
                        .h(px(38.))
                        .rounded(RADIUS_SM)
                        .bg(
                            if self.miller_drag.is_some_and(|drag| drag.divider == divider) {
                                p.accent
                            } else {
                                p.border_strong
                            },
                        )
                        .opacity(if self.miller_drag.is_some() {
                            1.0
                        } else {
                            0.45
                        })
                        .hover(|s| s.opacity(1.0)),
                );
            handles.push(handle);
        }

        let geometry = self.miller_geometry.clone();
        let columns = h_flex()
            .id(SharedString::from(format!(
                "miller-columns-{}",
                pane_id.key()
            )))
            .relative()
            .size_full()
            .min_w_0()
            .overflow_hidden()
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                this.update_miller_drag(f32::from(event.position.x), cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _event: &MouseUpEvent, _, cx| {
                    this.end_miller_drag(cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _event: &MouseUpEvent, _, cx| {
                    this.end_miller_drag(cx);
                }),
            )
            .children(ancestor_cols)
            .child(current_col)
            .children(handles);

        div()
            .flex_1()
            .w_full()
            .min_h_0()
            .overflow_hidden()
            .on_children_prepainted(move |bounds, _, _| {
                if let Some(bounds) = bounds.first() {
                    geometry.set(Some(*bounds));
                }
            })
            .child(columns)
            .into_any_element()
    }

    fn with_dwell_path_tooltip(
        mut element: Stateful<Div>,
        ready_target: Option<HoverTarget>,
        path: CloudPath,
    ) -> Stateful<Div> {
        if ready_target == Some(HoverTarget::Path(path.clone())) {
            let tip = SharedString::from(path.to_string());
            element = element
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                })
                // Dwell is owned by FileListView; GPUI must not add another
                // default delay after the 250 ms threshold has elapsed.
                .tooltip_show_delay(Duration::ZERO);
        }
        element
    }

    fn begin_miller_drag(&mut self, divider: usize, start_x: f32, cx: &mut Context<Self>) {
        let tab_id = self.store.read(cx).active_tab_id();
        self.miller_drag = Some(MillerDragState {
            tab: tab_id,
            divider,
            start_x,
            start_ratios: self.miller_memory.ratios(tab_id),
        });
        cx.stop_propagation();
        cx.notify();
    }

    fn update_miller_drag(&mut self, cursor_x: f32, cx: &mut Context<Self>) {
        let Some(drag) = self.miller_drag else {
            return;
        };
        let Some(bounds) = self.miller_geometry.get() else {
            return;
        };
        let mut ratios = drag.start_ratios;
        if !ratios.drag_ancestor_ratio(
            drag.divider,
            drag.start_x,
            cursor_x,
            f32::from(bounds.size.width),
        ) {
            return;
        }
        let tab_id = self.store.read(cx).active_tab_id();
        if tab_id != drag.tab {
            self.miller_drag = None;
            cx.notify();
            return;
        }
        if self.miller_memory.set_ratios(tab_id, ratios) {
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn end_miller_drag(&mut self, cx: &mut Context<Self>) {
        if self.miller_drag.take().is_some() {
            cx.notify();
        }
    }

    fn reset_miller_ratios(&mut self, cx: &mut Context<Self>) {
        let tab_id = self.store.read(cx).active_tab_id();
        self.miller_drag = None;
        self.miller_memory
            .set_ratios(tab_id, MillerColumnRatios::default());
        cx.stop_propagation();
        cx.notify();
    }
}
