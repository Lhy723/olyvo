//! Gallery view with large preview tiles.

use super::*;

impl FileListView {
    pub(super) fn render_gallery(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = Palette::current(cx);
        let reduce_motion = crate::motion::effective_reduce_motion(
            crate::infra::settings::MotionPreference::System,
            cx.reduce_motion(),
        );
        let pane_id = self.pane;
        let (location, selected_ix, entries) = {
            let store = self.store.read(cx);
            let pane = store.state().pane(pane_id);
            let loc = pane.location().cloned();
            let focus_name = pane.selection().focus().map(str::to_owned);
            let sel_ix = focus_name
                .as_deref()
                .and_then(|n| self.rows.iter().position(|r| r.name.as_ref() == n))
                .or_else(|| (!self.rows.is_empty()).then_some(0));
            let list = (0..self.rows.len())
                .map(|ix| pane.visible_row(ix).cloned())
                .collect::<Vec<_>>();
            (loc, sel_ix, list)
        };

        let active_ix = selected_ix.unwrap_or(0);
        let window_start = active_ix.saturating_sub(8);
        let window_end = (active_ix + 12).min(self.rows.len());

        let hero = if let Some(row) = self.rows.get(active_ix) {
            let active_entry = entries.get(active_ix).and_then(|e| e.as_ref());
            let thumb_state = self.request_thumbnail_if_needed(location.as_ref(), active_entry, cx);
            let modified = active_entry
                .and_then(|e| e.modified_at.as_deref())
                .map(format_modified)
                .unwrap_or_else(|| SharedString::from("—"));
            let hero_retry_target = location
                .as_ref()
                .zip(active_entry)
                .map(|(loc, ent)| (loc.clone(), ent.clone()));

            let stage_content: AnyElement = match thumb_state {
                Some(ThumbnailState::Ready(local_path)) => {
                    let anim_dur = crate::motion::effective_duration_ms(
                        crate::motion::OVERLAY_MS,
                        reduce_motion,
                    );
                    let stage_img = div()
                        .id(SharedString::from(format!(
                            "gallery-hero-stage-{active_ix}"
                        )))
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                if event.click_count >= 2 {
                                    this.open_or_enter_row(active_ix, window, cx);
                                }
                            }),
                        )
                        .child(img(local_path).size_full().object_fit(ObjectFit::Contain));
                    if anim_dur > Duration::ZERO {
                        stage_img
                            .with_animation(
                                SharedString::from(format!("gallery-hero-anim-{active_ix}")),
                                Animation::new(anim_dur).with_easing(gpui_kit::ease_out_quint()),
                                |el, d| el.opacity(d.clamp(0.0, 1.0)),
                            )
                            .into_any_element()
                    } else {
                        stage_img.into_any_element()
                    }
                }
                Some(ThumbnailState::Loading) => v_flex()
                    .items_center()
                    .justify_center()
                    .gap_2p5()
                    .child(Icon::new(row.kind_icon).large().text_color(p.accent_text))
                    .child(Spinner::new().small())
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.text_muted)
                            .child("正在加载高清画廊预览…"),
                    )
                    .into_any_element(),
                Some(ThumbnailState::Failed) => v_flex()
                    .items_center()
                    .justify_center()
                    .gap_2p5()
                    .child(Icon::new(row.kind_icon).large().text_color(p.text_muted))
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.text_muted)
                            .child("缩略图加载超时或失败"),
                    )
                    .when_some(hero_retry_target, |col, (parent_path, entry)| {
                        col.child(
                            Button::new("gallery-hero-retry")
                                .outline()
                                .small()
                                .icon(IconName::RefreshCw)
                                .label("重试加载图片")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.thumbnails.update(cx, |thumbs, cx| {
                                        thumbs.retry_failed(&parent_path, &entry, cx);
                                    });
                                })),
                        )
                    })
                    .into_any_element(),
                None => v_flex()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .child(Icon::new(row.kind_icon).large().text_color(p.text_muted))
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.text_muted)
                            .child(row.kind_label),
                    )
                    .into_any_element(),
            };

            v_flex()
                .flex_1()
                .w_full()
                .min_h(px(260.))
                .p_4()
                .gap_3()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .w_full()
                        .min_h(px(220.))
                        .max_w(px(1040.))
                        .rounded(px(14.))
                        .overflow_hidden()
                        .bg(p.card_bg)
                        .border_1()
                        .border_color(p.border)
                        .p_3()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(stage_content),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .text_sm()
                                .font_semibold()
                                .text_color(p.text)
                                .child(row.name.clone()),
                        )
                        .child(div().text_xs().text_color(p.text_muted).child(format!(
                            "{} · {} · {}",
                            row.kind_label, row.size_label, modified
                        )))
                        .child(
                            Button::new(SharedString::from(format!(
                                "gallery-open-{}",
                                pane_id.key()
                            )))
                            .primary()
                            .xsmall()
                            .label(if row.is_dir {
                                "进入文件夹"
                            } else {
                                "大图预览 / 编辑"
                            })
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.open_or_enter_row(active_ix, window, cx);
                                },
                            )),
                        )
                        .child(
                            Button::new(SharedString::from(format!(
                                "gallery-inspect-{}",
                                pane_id.key()
                            )))
                            .ghost()
                            .xsmall()
                            .label("详情")
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    (this.on_inspect_selected)(pane_id, window, cx);
                                },
                            )),
                        ),
                )
        } else {
            v_flex().flex_1().w_full()
        };

        let mut strip = h_flex()
            .id(SharedString::from(format!(
                "gallery-strip-{}",
                pane_id.key()
            )))
            .w_full()
            .h(px(104.))
            .flex_shrink_0()
            .overflow_x_scroll()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .border_t_1()
            .border_color(p.border);

        for ix in 0..self.rows.len() {
            let row = &self.rows[ix];
            let entry = entries.get(ix).and_then(|e| e.as_ref());
            let in_thumb_window = ix >= window_start && ix < window_end;
            let thumb_state = if in_thumb_window {
                self.request_thumbnail_if_needed(location.as_ref(), entry, cx)
            } else {
                None
            };
            let is_selected = ix == active_ix;
            let _ = &entry;
            strip = strip.child(
                v_flex()
                    .id(SharedString::from(format!(
                        "gallery-thumb-{}-{ix}",
                        pane_id.key()
                    )))
                    .w(px(76.))
                    .flex_shrink_0()
                    .p_1()
                    .gap_1()
                    .items_center()
                    .rounded(px(8.))
                    .cursor_pointer()
                    .border_1()
                    .border_color(if is_selected { p.accent } else { p.border })
                    .bg(if is_selected {
                        p.selected_bg
                    } else {
                        p.elevated_bg
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            this.context_menu = None;
                            this.focus_handle.focus(window, cx);
                            if event.click_count >= 2 {
                                this.open_or_enter_row(ix, window, cx);
                            } else {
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
                        }),
                    )
                    .child(self.render_visual_thumbnail(
                        row,
                        thumb_state,
                        ThumbBoxOptions {
                            box_size: px(54.),
                            corner: px(6.),
                            fit: ObjectFit::Cover,
                            reduce_motion,
                            retry_target: None,
                        },
                        &p,
                        cx,
                    ))
                    .child(
                        div()
                            .w_full()
                            .text_center()
                            .text_size(px(10.))
                            .truncate()
                            .text_color(p.text)
                            .child(row.name.clone()),
                    ),
            );
        }

        v_flex()
            .flex_1()
            .w_full()
            .min_h_0()
            .overflow_hidden()
            .child(hero)
            .child(strip)
            .into_any_element()
    }
}
