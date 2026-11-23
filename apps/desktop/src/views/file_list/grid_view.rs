//! Compact and large grid views with lazy thumbnail cards.

use super::*;

impl FileListView {
    pub(super) fn estimated_pane_width_px(&self, window: &Window, cx: &App) -> f32 {
        let state = self.store.read(cx).state();
        let total = f32::from(window.viewport_size().width).max(640.0);
        let sidebar = if state.sidebar_collapsed() {
            0.0
        } else {
            f32::from(SIDEBAR_WIDTH)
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
            p.text_muted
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
            crate::settings::MotionPreference::System,
            cx.reduce_motion(),
        );
        let pane_id = self.pane;
        let cols = self.grid_columns_count(is_large, window, cx);
        let (selection, focus_name, location, entries) = {
            let store = self.store.read(cx);
            let pane = store.state().pane(pane_id);
            (
                pane.selection().clone(),
                pane.selection().focus().map(str::to_owned),
                pane.location().cloned(),
                (0..self.rows.len())
                    .map(|ix| pane.visible_row(ix).cloned())
                    .collect::<Vec<_>>(),
            )
        };
        let tile_box = if is_large { px(108.) } else { px(52.) };
        let row_gap = px(10.);

        let mut out = Vec::with_capacity(range.len());
        for row_idx in range {
            let start = row_idx * cols;
            let end = (start + cols).min(self.rows.len());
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

            for ix in start..end {
                let row = &self.rows[ix];
                let entry = entries.get(ix).and_then(|e| e.as_ref());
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
                        row,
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
                row_line = row_line.child(card);
            }
            out.push(row_line.into_any_element());
        }
        out
    }
}
