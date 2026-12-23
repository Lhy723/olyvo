//! Virtualized list view (`uniform_list`) and its column header.

use super::*;

/// Placeholder block widths for the loading rows. Fixed pixel widths from the
/// real row layout's scale, varied by row so the placeholder reads as a list
/// rather than a stack of identical bars.
const SKELETON_NAME_WIDTHS: [f32; 5] = [132., 214., 96., 168., 118.];
const SKELETON_SIZE_WIDTHS: [f32; 3] = [36., 48., 28.];
const SKELETON_TIME_WIDTHS: [f32; 3] = [72., 96., 60.];
/// The visible mark is thin, but the pointer target stays easy to grab.
const LIST_DIVIDER_HIT_WIDTH: f32 = 9.;

/// Hover tooltip for a column divider: names the column, reports its current
/// width in whole pixels and explains both adjustment gestures.
pub(super) fn list_divider_tooltip(column: ListColumn, width_px: f32) -> SharedString {
    SharedString::from(format!(
        "{}列宽 {:.0}px · 拖动或方向键调整，双击恢复默认",
        column.label(),
        width_px.round()
    ))
}

/// Accessible name for a column divider, mirroring the tooltip's column,
/// current width and interaction hints for screen readers.
pub(super) fn list_divider_aria_label(column: ListColumn, width_px: f32) -> SharedString {
    SharedString::from(format!(
        "调整{}列宽，当前 {:.0}px；拖动或按左右方向键调整，双击恢复默认",
        column.label(),
        width_px.round()
    ))
}

/// Decides whether a keystroke belongs to a focused list divider. Only plain
/// Left/Right and Shift+Left/Right are claimed while a divider holds focus,
/// so Cmd/Ctrl/Alt chords and arrow keys pressed on the list keep their
/// explorer selection bindings. The view intercepts keystrokes before GPUI
/// resolves those `EXPLORER_CONTEXT` actions, which would otherwise consume
/// Left/Right before any divider handler ran.
pub(super) fn list_divider_key_step(
    key: &str,
    modifiers: &Modifiers,
    focused_column: Option<ListColumn>,
) -> Option<(ListColumn, f32)> {
    let column = focused_column?;
    if modifiers.platform || modifiers.control || modifiers.alt || modifiers.function {
        return None;
    }
    let delta = ListColumnWidths::keyboard_boundary_delta(key, modifiers.shift)?;
    Some((column, delta))
}

impl FileListView {
    /// Placeholder rows for a cold listing.
    ///
    /// Every measurement comes from [`Self::render_rows`]: the same
    /// `row_density` height, the same `px_3` padding and the same shared trailing
    /// column widths. Swapping to real rows is therefore a repaint, not a
    /// reflow.
    pub(super) fn render_skeleton_rows(&self, cx: &mut Context<Self>) -> AnyElement {
        let list_id = SharedString::from(format!("uniform-file-skeleton-{}", self.pane.key()));
        uniform_list(
            list_id,
            SKELETON_ROWS,
            cx.processor(Self::render_skeleton_row_range),
        )
        .flex_1()
        .w_full()
        .into_any_element()
    }

    fn render_skeleton_row_range(
        &mut self,
        range: Range<usize>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let p = Palette::current(cx);
        let widths = *self.list_column_widths.read(cx);
        let row_h = px(self.row_density.row_height_px());
        let pane_id = self.pane;
        let bar = move |w: f32, h: f32| {
            div()
                .w(px(w))
                .h(px(h))
                .flex_shrink_0()
                .rounded(px(4.))
                .bg(p.skeleton_bg)
        };

        range
            .map(|ix| {
                h_flex()
                    .id(SharedString::from(format!(
                        "file-skeleton-{}-{ix}",
                        pane_id.key()
                    )))
                    .w_full()
                    .h(row_h)
                    .px_3()
                    .items_center()
                    .gap_2()
                    .child(bar(16., 16.))
                    .child(div().flex_1().min_w_0().child(bar(
                        SKELETON_NAME_WIDTHS[ix % SKELETON_NAME_WIDTHS.len()],
                        9.,
                    )))
                    .child(
                        div()
                            .w(px(widths.size))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .child(bar(
                                SKELETON_SIZE_WIDTHS[ix % SKELETON_SIZE_WIDTHS.len()],
                                8.,
                            )),
                    )
                    .child(
                        div()
                            .w(px(widths.modified))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .child(bar(
                                SKELETON_TIME_WIDTHS[ix % SKELETON_TIME_WIDTHS.len()],
                                8.,
                            )),
                    )
                    .into_any_element()
            })
            .collect()
    }

    pub(super) fn render_column_header(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let sort = self.store.read(cx).state().pane(self.pane).sort();
        let widths = *self.list_column_widths.read(cx);
        let dragging_column = self.list_divider_drag.map(|drag| drag.column);
        let pane = self.pane;

        let header_cell = |id: &'static str,
                           label: &'static str,
                           column: SortColumn,
                           align_right: bool,
                           cx: &mut Context<Self>| {
            let active = sort.column == column;
            let arrow = if active {
                match sort.direction {
                    SortDirection::Ascending => " ↑",
                    SortDirection::Descending => " ↓",
                }
            } else {
                ""
            };
            let text = SharedString::from(format!("{label}{arrow}"));
            h_flex()
                .id(SharedString::from(format!(
                    "col-header-{}-{id}",
                    pane.key()
                )))
                .items_center()
                .when(align_right, |d| d.justify_end())
                .cursor_pointer()
                .text_xs()
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(if active { p.text } else { p.text_muted })
                .hover(|s| s.text_color(p.text))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.dispatch(Command::SortBy { pane, column }, cx);
                }))
                .child(text)
        };

        let divider = |column: ListColumn, id: &'static str, cx: &mut Context<Self>| {
            let dragging = dragging_column == Some(column);
            let width = widths.width(column);
            let tooltip = list_divider_tooltip(column, width);
            let aria_label = list_divider_aria_label(column, width);
            let focus = self.list_divider_focus(column).clone();
            let focus_for_click = focus.clone();
            div()
                .id(SharedString::from(format!(
                    "list-divider-{}-{id}",
                    pane.key()
                )))
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .w(px(LIST_DIVIDER_HIT_WIDTH))
                .ml(px(-LIST_DIVIDER_HIT_WIDTH / 2.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_col_resize()
                .rounded(px(3.))
                .track_focus(&focus)
                .tab_index(0)
                .tab_stop(true)
                .focus(|s| s.bg(p.accent_soft).border_1().border_color(p.accent))
                .role(Role::Splitter)
                .aria_label(aria_label)
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        focus_for_click.focus(window, cx);
                        if event.click_count >= 2 {
                            this.reset_list_column_width(column, cx);
                        } else {
                            this.begin_list_divider_drag(column, f32::from(event.position.x), cx);
                        }
                    }),
                )
                .child(
                    div()
                        .w(px(2.))
                        .h(px(16.))
                        .rounded(px(1.))
                        .bg(if dragging { p.accent } else { p.border_strong })
                        .opacity(if dragging { 1.0 } else { 0.65 })
                        .hover(|s| s.opacity(1.0)),
                )
        };

        h_flex()
            .w_full()
            .h(px(28.))
            .px_3()
            .flex_shrink_0()
            .relative()
            .items_center()
            .bg(p.elevated_bg)
            .border_b_1()
            .border_color(p.border)
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                this.update_list_divider_drag(f32::from(event.position.x), cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _event: &MouseUpEvent, _, cx| {
                    this.end_list_divider_drag(cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _event: &MouseUpEvent, _, cx| {
                    this.end_list_divider_drag(cx);
                }),
            )
            .child(div().flex_1().min_w_0().child(header_cell(
                "name",
                "名称",
                SortColumn::Name,
                false,
                cx,
            )))
            .child(
                div()
                    .relative()
                    .w(px(widths.size))
                    .flex_shrink_0()
                    .child(header_cell("size", "大小", SortColumn::Size, true, cx))
                    .child(divider(ListColumn::Size, "size", cx)),
            )
            .child(
                div()
                    .relative()
                    .w(px(widths.modified))
                    .flex_shrink_0()
                    .child(header_cell(
                        "modified",
                        "修改时间",
                        SortColumn::Modified,
                        true,
                        cx,
                    ))
                    .child(divider(ListColumn::Modified, "modified", cx)),
            )
            .into_any_element()
    }

    fn begin_list_divider_drag(
        &mut self,
        column: ListColumn,
        start_x: f32,
        cx: &mut Context<Self>,
    ) {
        if !start_x.is_finite() {
            return;
        }
        self.list_divider_drag = Some(ListDividerDragState {
            column,
            start_x,
            start_widths: *self.list_column_widths.read(cx),
        });
        cx.stop_propagation();
        cx.notify();
    }

    fn update_list_divider_drag(&mut self, cursor_x: f32, cx: &mut Context<Self>) {
        let Some(drag) = self.list_divider_drag else {
            return;
        };
        if !cursor_x.is_finite() {
            return;
        }
        let next = drag
            .start_widths
            .resized(drag.column, cursor_x - drag.start_x);
        if self.set_list_column_widths(next, false, cx) {
            // The shared entity is updated only from input callbacks, never from
            // render. Both panes observe it and repaint from the same width pair.
            cx.notify();
        }
    }

    fn set_list_column_widths(
        &mut self,
        next: ListColumnWidths,
        persist: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if *self.list_column_widths.read(cx) == next {
            return false;
        }
        self.list_column_widths.update(cx, |widths, cx| {
            *widths = next;
            cx.notify();
        });
        if persist {
            crate::infra::settings::save_list_column_widths_async(next, cx.background_executor());
        }
        true
    }

    pub(super) fn adjust_list_column_width(
        &mut self,
        column: ListColumn,
        boundary_delta: f32,
        cx: &mut Context<Self>,
    ) {
        let next = self
            .list_column_widths
            .read(cx)
            .resized(column, boundary_delta);
        if self.set_list_column_widths(next, true, cx) {
            cx.notify();
        }
    }

    fn end_list_divider_drag(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.list_divider_drag.take() else {
            return;
        };
        let widths = *self.list_column_widths.read(cx);
        if widths != drag.start_widths {
            crate::infra::settings::save_list_column_widths_async(widths, cx.background_executor());
        }
        cx.notify();
    }

    /// Double-click resets only the divider's own column; the other column
    /// keeps whatever custom width it has.
    fn reset_list_column_width(&mut self, column: ListColumn, cx: &mut Context<Self>) {
        self.list_divider_drag = None;
        let next = self.list_column_widths.read(cx).reset_column(column);
        self.set_list_column_widths(next, true, cx);
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn render_rows(
        &mut self,
        range: Range<usize>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let p = Palette::current(cx);
        let widths = *self.list_column_widths.read(cx);
        let row_h = px(self.row_density.row_height_px());
        let pane_id = self.pane;
        let (selection, location) = {
            let state = self.store.read(cx).state();
            let pane = state.pane(pane_id);
            (pane.selection().clone(), pane.location().cloned())
        };
        // One selection scan per painted range, shared by every selected row.
        let selected_payload = location
            .as_ref()
            .and_then(|parent| self.selection_drag_payload(parent, cx));

        let mut items = Vec::with_capacity(range.len());
        for painted_ix in range {
            // `painted_ix` is a layout position; `ix` is the session row index
            // every command addresses. With the `全部` chip they are equal.
            let Some((row, ix)) = self.display_row(painted_ix) else {
                continue;
            };
            let dwell_ready = self.dwell_ready_target == Some(HoverTarget::Row(ix));
            let is_selected = selection.contains(row.name.as_ref());
            let is_focused = selection.focus() == Some(row.name.as_ref());
            let group_name = SharedString::from(format!("row-grp-{}-{ix}", pane_id.key()));
            let row_id = SharedString::from(format!("file-row-{}-{}", pane_id.key(), row.name));
            let icon_color = if row.is_dir {
                p.accent
            } else {
                crate::views::format::file_kind_color(row.kind_label, &p)
            };
            let full_tooltip = dwell_ready.then(|| {
                location
                    .as_ref()
                    .and_then(|parent| parent.join(row.name.as_ref()).ok())
                    .map(|path| SharedString::from(path.to_string()))
                    .unwrap_or_else(|| row.name.clone())
            });

            let open_id = SharedString::from(format!("row-open-{}-{ix}", pane_id.key()));
            let copy_id = SharedString::from(format!("row-copy-{}-{ix}", pane_id.key()));
            let info_id = SharedString::from(format!("row-info-{}-{ix}", pane_id.key()));
            let is_dir = row.is_dir;

            let action_pill = h_flex()
                .id(SharedString::from(format!(
                    "row-actions-{}-{ix}",
                    pane_id.key()
                )))
                .items_center()
                .gap_0p5()
                .px_1()
                .py_0p5()
                .rounded(px(6.))
                .bg(p.elevated_bg)
                .border_1()
                .border_color(p.border)
                .invisible()
                .group_hover(group_name.clone(), |s| s.visible())
                .when(is_selected, |s| s.visible())
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .child(
                    Button::new(open_id)
                        .ghost()
                        .xsmall()
                        .icon(if is_dir {
                            IconName::FolderOpen
                        } else {
                            IconName::Eye
                        })
                        .tooltip(if is_dir {
                            "进入文件夹"
                        } else {
                            "快速预览 (Space)"
                        })
                        .accessibility_label(if is_dir {
                            format!("进入文件夹 {}", row.name)
                        } else {
                            format!("快速预览 {}", row.name)
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_or_enter_row(ix, window, cx);
                        })),
                )
                .child(
                    Button::new(copy_id)
                        .ghost()
                        .xsmall()
                        .icon(IconName::Copy)
                        .tooltip("复制到…")
                        .accessibility_label(format!("复制 {} 到其他位置", row.name))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let already = this
                                .store
                                .read(cx)
                                .state()
                                .pane(pane_id)
                                .visible_row(ix)
                                .is_some_and(|e| {
                                    this.store
                                        .read(cx)
                                        .state()
                                        .pane(pane_id)
                                        .selection()
                                        .contains(&e.name)
                                });
                            if !already {
                                this.dispatch(
                                    Command::ClickRow {
                                        pane: pane_id,
                                        row: ix,
                                        modifiers: ClickModifiers {
                                            command: false,
                                            shift: false,
                                        },
                                    },
                                    cx,
                                );
                            }
                            (this.on_copy_selected)(pane_id, window, cx);
                        })),
                )
                .child(
                    Button::new(info_id)
                        .ghost()
                        .xsmall()
                        .icon(IconName::Info)
                        .tooltip("详情")
                        .accessibility_label(format!("查看 {} 的详情", row.name))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.dispatch(
                                Command::ClickRow {
                                    pane: pane_id,
                                    row: ix,
                                    modifiers: ClickModifiers {
                                        command: false,
                                        shift: false,
                                    },
                                },
                                cx,
                            );
                            (this.on_inspect_selected)(pane_id, window, cx);
                        })),
                );

            let mut row_el = h_flex()
                .id(row_id)
                .group(group_name)
                .w_full()
                .h(row_h)
                .px_3()
                .items_center()
                .gap_2()
                .cursor_pointer()
                .bg(if is_selected {
                    p.selected_bg
                } else {
                    gpui_kit::transparent_black()
                })
                .hover(|s| {
                    s.bg(if is_selected {
                        p.selected_bg
                    } else {
                        p.hover_bg
                    })
                })
                .when(is_focused, |d| {
                    d.border_1().border_color(p.border_strong).rounded(px(6.))
                })
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    this.on_row_hover(ix, *hovered, cx);
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        this.context_menu = None;
                        this.focus_handle.focus(window, cx);
                        if event.click_count >= 2 {
                            this.open_or_enter_row(ix, window, cx);
                        } else {
                            let modifiers = ClickModifiers {
                                command: event.modifiers.platform || event.modifiers.control,
                                shift: event.modifiers.shift,
                            };
                            this.dispatch(
                                Command::ClickRow {
                                    pane: pane_id,
                                    row: ix,
                                    modifiers,
                                },
                                cx,
                            );
                        }
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.focus_handle.focus(window, cx);
                        if this.store.read(cx).state().active_pane() != pane_id {
                            this.dispatch(Command::SetActivePane(pane_id), cx);
                        }
                        let already_selected = this
                            .store
                            .read(cx)
                            .state()
                            .pane(pane_id)
                            .visible_row(ix)
                            .is_some_and(|e| {
                                this.store
                                    .read(cx)
                                    .state()
                                    .pane(pane_id)
                                    .selection()
                                    .contains(&e.name)
                            });
                        if !already_selected {
                            this.dispatch(
                                Command::ClickRow {
                                    pane: pane_id,
                                    row: ix,
                                    modifiers: ClickModifiers {
                                        command: false,
                                        shift: false,
                                    },
                                },
                                cx,
                            );
                        }
                        this.context_menu = Some(ContextMenuState {
                            row_ix: Some(ix),
                            position: event.position,
                        });
                        cx.notify();
                    }),
                )
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap_2()
                        .child(
                            Icon::new(row.kind_icon)
                                .small()
                                .text_color(icon_color)
                                .flex_shrink_0(),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(13.))
                                .text_color(p.text)
                                .text_overflow(TextOverflow::TruncateMiddle(SharedString::from(
                                    "…",
                                )))
                                .child(row.name.clone()),
                        ),
                )
                .child(
                    div()
                        .w(px(widths.size))
                        .flex_shrink_0()
                        .text_right()
                        .text_xs()
                        .font_features(tabular_figures())
                        .text_color(p.text_muted)
                        .child(row.size_label.clone()),
                )
                .child(
                    div()
                        .relative()
                        .w(px(widths.modified))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_end()
                        .child(
                            div()
                                .text_right()
                                .text_xs()
                                .font_features(tabular_figures())
                                .text_color(p.text_subtle)
                                .child(row.modified_label.clone()),
                        )
                        .child(
                            div()
                                .absolute()
                                .right_0()
                                .top_0()
                                .bottom_0()
                                .flex()
                                .items_center()
                                .child(action_pill),
                        ),
                );

            if let Some(tip) = full_tooltip {
                row_el = row_el
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                    })
                    // The view already enforced HOVER_DWELL_MS; do not add
                    // GPUI's default 500 ms tooltip delay on top of it.
                    .tooltip_show_delay(Duration::ZERO);
            }

            let drag_payload = if selection.contains(row.name.as_ref()) {
                selected_payload.clone()
            } else {
                location
                    .as_ref()
                    .and_then(|parent| self.row_drag_payload(ix, &row, parent, cx))
            };
            row_el = self.with_row_drag(row_el, drag_payload);

            items.push(row_el.into_any_element());
        }
        items
    }
}
