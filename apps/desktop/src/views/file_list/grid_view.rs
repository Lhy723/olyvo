//! Compact and large grid views with lazy thumbnail cards.

use super::*;

impl FileListView {
    /// Height every grid card is floored to, real and placeholder alike.
    ///
    /// Derived from the card's own box: `p_2` (8 px) top and bottom, the 1 px
    /// border, the thumbnail frame, one `gap_1p5` (6 px), the name line and — in
    /// the large grid — a second gap plus the size line. A text line is its font
    /// size times GPUI's 1.618 line-height ratio, rounded up. Both kinds of card
    /// paint into this floor, which is what keeps the swap from shifting the
    /// rows below it.
    pub(super) fn grid_card_height(is_large: bool) -> Pixels {
        const NAME_LINE: f32 = 20.; // 12 px `text_xs` at 1.618
        const SIZE_LINE: f32 = 19.; // 11 px at 1.618
        const PADDING: f32 = 8.; // p_2
        const GAP: f32 = 6.; // gap_1p5
        const BORDER: f32 = 1.;
        let tile = if is_large { 108. } else { 52. };
        let mut height = PADDING * 2. + BORDER * 2. + tile + GAP + NAME_LINE;
        if is_large {
            height += GAP + SIZE_LINE;
        }
        px(height)
    }

    /// Placeholder cards for a cold listing: the same grid, gaps, padding,
    /// thumbnail frame and card height as [`Self::render_grid_rows`].
    pub(super) fn render_skeleton_grid(
        &self,
        is_large: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let cols = self.grid_columns_count(is_large, window, cx);
        let grid_rows = SKELETON_CARDS.div_ceil(cols);
        let list_id = SharedString::from(format!(
            "uniform-file-grid-skeleton-{}-{}",
            if is_large { "lg" } else { "sm" },
            self.pane.key()
        ));
        uniform_list(
            list_id,
            grid_rows,
            cx.processor(move |this, range, window, cx| {
                this.render_skeleton_grid_rows(is_large, range, window, cx)
            }),
        )
        .flex_1()
        .w_full()
        .into_any_element()
    }

    fn render_skeleton_grid_rows(
        &mut self,
        is_large: bool,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let p = Palette::current(cx);
        let cols = self.grid_columns_count(is_large, window, cx);
        let tile_box = if is_large { px(108.) } else { px(52.) };
        let row_gap = px(10.);
        let card_h = Self::grid_card_height(is_large);
        let pane_id = self.pane;
        // Bars stay inside the tile's width so a narrow compact card never
        // paints a placeholder wider than the card.
        let tile_px = f32::from(tile_box);
        let name_widths = [0.82_f32, 0.62, 0.92, 0.5];
        let size_widths = [0.42_f32, 0.32, 0.38];

        range
            .map(|row_idx| {
                let start = row_idx * cols;
                let mut row_line = div()
                    .id(SharedString::from(format!(
                        "grid-skeleton-row-{}-{row_idx}",
                        pane_id.key()
                    )))
                    .grid()
                    .grid_cols(cols as u16)
                    .w_full()
                    .px_3()
                    .py_1()
                    .gap(row_gap);
                for ix in start..start + cols {
                    let name_w = px(tile_px * name_widths[ix % name_widths.len()]);
                    let size_w = px(tile_px * size_widths[ix % size_widths.len()]);
                    row_line =
                        row_line.child(
                            v_flex()
                                .id(SharedString::from(format!(
                                    "grid-skeleton-tile-{}-{ix}",
                                    pane_id.key()
                                )))
                                .w_full()
                                .min_w_0()
                                .min_h(card_h)
                                .p_2()
                                .gap_1p5()
                                .items_center()
                                .rounded(px(10.))
                                .border_1()
                                .border_color(p.border)
                                .bg(p.card_bg)
                                .child(
                                    div()
                                        .w(tile_box)
                                        .h(tile_box)
                                        .flex_shrink_0()
                                        .rounded(px(8.))
                                        .bg(p.skeleton_bg),
                                )
                                .child(div().w(tile_box).flex().justify_center().child(
                                    div().w(name_w).h(px(9.)).rounded(px(4.)).bg(p.skeleton_bg),
                                ))
                                .when(is_large, |card| {
                                    card.child(div().w(tile_box).flex().justify_center().child(
                                        div().w(size_w).h(px(8.)).rounded(px(4.)).bg(p.skeleton_bg),
                                    ))
                                }),
                        );
                }
                row_line.into_any_element()
            })
            .collect()
    }

    pub(super) fn estimated_pane_width_px(&self, window: &Window, cx: &App) -> f32 {
        let state = self.store.read(cx).state();
        let total = f32::from(window.viewport_size().width).max(640.0);
        let sidebar = if state.sidebar_collapsed() {
            0.0
        } else {
            state.sidebar_width()
        };
        let inspector = if state.inspector_open() {
            f32::from(INSPECTOR_WIDTH)
        } else {
            0.0
        };
        let available = (total - sidebar - inspector - 32.0).max(260.0);
        if state.pane_layout() == PaneLayout::TwoPane {
            (available * 0.5).max(240.0)
        } else {
            available
        }
    }

    pub(super) fn grid_columns_count(&self, is_large: bool, window: &Window, cx: &App) -> usize {
        let pane_w = self.estimated_pane_width_px(window, cx);
        let tile_w = if is_large { 164.0 } else { 126.0 };
        ((pane_w - 24.0) / tile_w).floor().clamp(2.0, 8.0) as usize
    }

    pub(super) fn request_thumbnail_if_needed(
        &self,
        parent: Option<&CloudPath>,
        entry: Option<&CloudEntry>,
        cx: &mut Context<Self>,
    ) -> Option<ThumbnailState> {
        let parent = parent?;
        let entry = entry?;
        if !is_eligible_for_thumbnail(entry) {
            return None;
        }
        let file_path = parent.join(&entry.name).ok()?;
        let current = self.thumbnails.read(cx).state_for(&file_path).cloned();
        if current.is_none() {
            let entry_clone = entry.clone();
            let parent_clone = parent.clone();
            self.thumbnails.update(cx, |thumbs, cx| {
                thumbs.request_visible(&parent_clone, &entry_clone, cx);
            });
            return Some(ThumbnailState::Loading);
        }
        current
    }

    pub(super) fn render_visual_thumbnail(
        &self,
        row: &RowDisplayData,
        thumb_state: Option<ThumbnailState>,
        style: ThumbBoxOptions,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let icon_color = if row.is_dir {
            p.accent_text
        } else {
            crate::views::format::file_kind_color(row.kind_label, p)
        };
        let mut frame = div()
            .w(style.box_size)
            .h(style.box_size)
            .flex_shrink_0()
            .rounded(style.corner)
            .overflow_hidden()
            .bg(p.elevated_bg)
            .border_1()
            .border_color(p.border)
            .flex()
            .items_center()
            .justify_center();

        match thumb_state {
            Some(ThumbnailState::Ready(local_path)) => {
                let anim_dur = crate::motion::effective_duration_ms(
                    crate::motion::MICRO_MS,
                    style.reduce_motion,
                );
                let img_el = img(local_path)
                    .w(style.box_size)
                    .h(style.box_size)
                    .object_fit(style.fit)
                    .rounded(style.corner);
                frame = frame.child(if anim_dur > Duration::ZERO {
                    img_el
                        .with_animation(
                            SharedString::from(format!("thumb-fade-{}", row.name)),
                            Animation::new(anim_dur).with_easing(gpui_kit::ease_out_quint()),
                            |el, d| el.opacity(d.clamp(0.0, 1.0)),
                        )
                        .into_any_element()
                } else {
                    img_el.into_any_element()
                });
            }
            Some(ThumbnailState::Loading) => {
                frame = frame
                    .relative()
                    .child(Icon::new(row.kind_icon).large().text_color(icon_color))
                    .child(
                        div()
                            .absolute()
                            .right(px(4.))
                            .bottom(px(4.))
                            .child(Spinner::new().xsmall()),
                    );
            }
            Some(ThumbnailState::Failed) if style.retry_target.is_some() => {
                frame = frame
                    .relative()
                    .child(Icon::new(row.kind_icon).large().text_color(icon_color))
                    .when_some(style.retry_target, |f, (parent_path, entry)| {
                        f.child(
                            div()
                                .id(SharedString::from(format!("thumb-retry-{}", entry.name)))
                                .absolute()
                                .right(px(4.))
                                .bottom(px(4.))
                                .px_1p5()
                                .py_0p5()
                                .rounded(px(4.))
                                .bg(p.card_bg)
                                .border_1()
                                .border_color(p.border_strong)
                                .cursor_pointer()
                                .text_size(px(10.))
                                .text_color(p.accent_text)
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.thumbnails.update(cx, |thumbs, cx| {
                                        thumbs.retry_failed(&parent_path, &entry, cx);
                                    });
                                }))
                                .child("重试"),
                        )
                    });
            }
            _ => {
                frame = frame.child(Icon::new(row.kind_icon).large().text_color(icon_color));
            }
        }
        frame
    }

    pub(super) fn render_grid_rows(
        &mut self,
        is_large: bool,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let p = Palette::current(cx);
        let reduce_motion = crate::motion::effective_reduce_motion(
            crate::infra::settings::MotionPreference::System,
            cx.reduce_motion(),
        );
        let pane_id = self.pane;
        let cols = self.grid_columns_count(is_large, window, cx);
        let card_h = Self::grid_card_height(is_large);
        let painted_len = self.display_len();
        let (selection, focus_name, location, entries) = {
            let store = self.store.read(cx);
            let pane = store.state().pane(pane_id);
            let entries = (0..painted_len)
                .map(|painted_ix| {
                    let session_ix = match self.display.as_ref() {
                        Some(display) => *display.get(painted_ix)?,
                        None => painted_ix,
                    };
                    pane.visible_row(session_ix).cloned()
                })
                .collect::<Vec<_>>();
            (
                pane.selection().clone(),
                pane.selection().focus().map(str::to_owned),
                pane.location().cloned(),
                entries,
            )
        };
        // One selection scan per painted range, shared by every selected card.
        let selected_payload = location
            .as_ref()
            .and_then(|parent| self.selection_drag_payload(parent, cx));
        let tile_box = if is_large { px(108.) } else { px(52.) };
        let row_gap = px(10.);

        let mut out = Vec::with_capacity(range.len());
        for row_idx in range {
            let start = row_idx * cols;
            let end = (start + cols).min(painted_len);
            let mut row_line = div()
                .id(SharedString::from(format!(
                    "grid-row-{}-{row_idx}",
                    pane_id.key()
                )))
                .grid()
                .grid_cols(cols as u16)
                .w_full()
                .px_3()
                .py_1()
                .gap(row_gap);

            for painted_ix in start..end {
                // `ix` addresses the session row (what every command takes);
                // `painted_ix` is only the grid position.
                let Some((row, ix)) = self.display_row(painted_ix) else {
                    continue;
                };
                let entry = entries.get(painted_ix).and_then(|e| e.as_ref());
                let is_selected = selection.contains(row.name.as_ref());
                let is_focused = focus_name.as_deref() == Some(row.name.as_ref());
                let thumb_state = if entry.is_some_and(is_eligible_for_thumbnail) {
                    self.request_thumbnail_if_needed(location.as_ref(), entry, cx)
                } else {
                    None
                };
                let retry_target = location
                    .as_ref()
                    .zip(entry)
                    .map(|(loc, ent)| (loc.clone(), ent.clone()));

                let mut card = v_flex()
                    .id(SharedString::from(format!(
                        "grid-tile-{}-{ix}",
                        pane_id.key()
                    )))
                    .w_full()
                    .min_w_0()
                    // The same floor the placeholder cards use, so a real card
                    // and the skeleton it replaces are the same height.
                    .min_h(card_h)
                    .p_2()
                    .gap_1p5()
                    .items_center()
                    .rounded(px(10.))
                    .cursor_pointer()
                    .border_1()
                    .border_color(if is_selected {
                        p.accent
                    } else if is_focused {
                        p.border_strong
                    } else {
                        p.border
                    })
                    .bg(if is_selected {
                        p.selected_bg
                    } else {
                        p.card_bg
                    })
                    .hover(|s| {
                        s.border_color(if is_selected {
                            p.accent
                        } else {
                            p.border_strong
                        })
                        .bg(if is_selected {
                            p.selected_bg
                        } else {
                            p.hover_bg
                        })
                    })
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
                            this.context_menu = Some(ContextMenuState {
                                row_ix: Some(ix),
                                position: event.position,
                            });
                            cx.notify();
                        }),
                    )
                    .child(self.render_visual_thumbnail(
                        &row,
                        thumb_state,
                        ThumbBoxOptions {
                            box_size: tile_box,
                            corner: px(8.),
                            fit: ObjectFit::Cover,
                            reduce_motion,
                            retry_target,
                        },
                        &p,
                        cx,
                    ))
                    .child(
                        div()
                            .w_full()
                            .text_center()
                            .text_xs()
                            .font_medium()
                            .truncate()
                            .text_color(p.text)
                            .child(row.name.clone()),
                    );

                if is_large {
                    card = card.child(
                        div()
                            .text_size(px(11.))
                            .font_features(tabular_figures())
                            .text_color(p.text_subtle)
                            .child(if row.is_dir {
                                SharedString::from("文件夹")
                            } else {
                                row.size_label.clone()
                            }),
                    );
                }
                let drag_payload = if is_selected {
                    selected_payload.clone()
                } else {
                    location
                        .as_ref()
                        .and_then(|parent| self.row_drag_payload(ix, &row, parent, cx))
                };
                card = self.with_row_drag(card, drag_payload);
                row_line = row_line.child(card);
            }
            out.push(row_line.into_any_element());
        }
        out
    }
}
