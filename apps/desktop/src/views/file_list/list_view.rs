//! Virtualized list view (`uniform_list`) and its column header.

use super::*;

/// Placeholder block widths for the loading rows. Fixed pixel widths from the
/// real row layout's scale, varied by row so the placeholder reads as a list
/// rather than a stack of identical bars.
const SKELETON_NAME_WIDTHS: [f32; 5] = [132., 214., 96., 168., 118.];
const SKELETON_SIZE_WIDTHS: [f32; 3] = [36., 48., 28.];
const SKELETON_TIME_WIDTHS: [f32; 3] = [72., 96., 60.];

impl FileListView {
    /// Placeholder rows for a cold listing.
    ///
    /// Every measurement comes from [`Self::render_rows`]: the same
    /// `row_density` height, the same `px_3` padding, the same `104`/`148` px
    /// trailing columns. Swapping to real rows is therefore a repaint, not a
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
                            .w(px(104.))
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
                            .w(px(148.))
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

        h_flex()
            .w_full()
            .h(px(28.))
            .px_3()
            .flex_shrink_0()
            .items_center()
            .bg(p.elevated_bg)
            .border_b_1()
            .border_color(p.border)
            .child(div().flex_1().min_w_0().child(header_cell(
                "name",
                "名称",
                SortColumn::Name,
                false,
                cx,
            )))
            .child(div().w(px(104.)).flex_shrink_0().child(header_cell(
                "size",
                "大小",
                SortColumn::Size,
                true,
                cx,
            )))
            .child(div().w(px(148.)).flex_shrink_0().child(header_cell(
                "modified",
                "修改时间",
                SortColumn::Modified,
                true,
                cx,
            )))
            .into_any_element()
    }

    pub(super) fn render_rows(
        &mut self,
        range: Range<usize>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let p = Palette::current(cx);
        let row_h = px(self.row_density.row_height_px());
        let pane_id = self.pane;
        let (selection, location) = {
            let state = self.store.read(cx).state();
            let pane = state.pane(pane_id);
            (pane.selection().clone(), pane.location().cloned())
        };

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
            let icon_color = if row.is_dir { p.accent } else { p.text_muted };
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
                        .w(px(104.))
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
                        .w(px(148.))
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

            items.push(row_el.into_any_element());
        }
        items
    }
}
