use super::*;
use crate::motion::{effective_reduce_motion, micro_transition};
use gpui_kit::base::transition;

impl FileListView {
    fn render_error_card(
        &self,
        path: CloudPath,
        message: String,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let retry_path = path.clone();
        let can_up = !path.is_root();
        let parent_path = path.parent();
        let pane = self.pane;

        v_flex()
            .flex_1()
            .w_full()
            .items_center()
            .justify_center()
            .p_6()
            .child(
                v_flex()
                    .max_w(px(460.))
                    .w_full()
                    .p_4()
                    .gap_2p5()
                    .rounded(px(10.))
                    .bg(p.elevated_bg)
                    .border_1()
                    .border_color(p.border_strong)
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(Icon::new(IconName::CircleX).small().text_color(p.danger))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text)
                                    .child("无法读取目录"),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(p.text_muted)
                            .child(SharedString::from(message)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.text_subtle)
                            .child("当前路径与历史记录已保留，未对云端执行任何写入或改动。"),
                    )
                    .child(
                        h_flex()
                            .pt_1()
                            .gap_2()
                            .child(
                                Button::new(SharedString::from(format!(
                                    "retry-list-{}",
                                    pane.key()
                                )))
                                .primary()
                                .small()
                                .icon(IconName::RefreshCw)
                                .label("重试")
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.dispatch(
                                            Command::Navigate {
                                                pane,
                                                path: retry_path.clone(),
                                            },
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .when(can_up, |d| {
                                d.child(
                                    Button::new(SharedString::from(format!(
                                        "up-list-{}",
                                        pane.key()
                                    )))
                                    .ghost()
                                    .small()
                                    .icon(IconName::ArrowUp)
                                    .label("返回上一级")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.dispatch(
                                            Command::Navigate {
                                                pane,
                                                path: parent_path.clone(),
                                            },
                                            cx,
                                        );
                                    })),
                                )
                            }),
                    ),
            )
            .into_any_element()
    }
}

impl Render for FileListView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.recompute_rows_if_needed(cx);
        let p = Palette::current(cx);
        let (has_location, error, is_loading, filter, view_mode, prefill) = {
            let state = self.store.read(cx).state();
            let pane = state.pane(self.pane);
            (
                pane.location().is_some(),
                pane.error().cloned(),
                pane.is_loading(),
                pane.filter().to_owned(),
                state.browse_view_mode(),
                pane.prefill_notice(),
            )
        };

        let filter_empty = filter.is_empty();
        let chip = doc_filter(self.pane);
        let reduce_motion = effective_reduce_motion(
            crate::infra::settings::MotionPreference::System,
            cx.reduce_motion(),
        );
        let content_phase = transition(
            SharedString::from(format!(
                "browse-content-{}-{view_mode:?}-{chip:?}-{filter}",
                self.pane.key()
            )),
            1.0_f32,
            micro_transition(reduce_motion),
            window,
            cx,
        );

        let selection_status = {
            let state = self.store.read(cx).state();
            let entries = state.pane(self.pane).selected_entries();
            (entries.len() >= 2).then(|| {
                h_flex()
                    .id(SharedString::from(format!(
                        "file-list-selection-status-{}",
                        self.pane.key()
                    )))
                    .w_full()
                    .flex_shrink_0()
                    .items_center()
                    .px_3()
                    .py_1()
                    .border_t_1()
                    .border_color(p.border)
                    .bg(p.elevated_bg)
                    .text_xs()
                    .font_features(tabular_figures())
                    .text_color(p.text_muted)
                    .child(selection_summary_label(&entries))
            })
        };
        let pane_id = self.pane;
        let has_prefill = prefill.is_some();
        let header = (view_mode == BrowseViewMode::List).then(|| self.render_column_header(&p, cx));

        let body: AnyElement = if !has_location {
            v_flex()
                .flex_1()
                .w_full()
                .items_center()
                .justify_center()
                .child(empty_state(
                    if pane_id == PaneId::Primary {
                        IconName::Cloud
                    } else {
                        IconName::FolderOpen
                    },
                    if pane_id == PaneId::Primary {
                        "从左侧选择一个云盘"
                    } else {
                        "为对侧分屏选择目标目录"
                    },
                    Some(SharedString::from("选择云盘后开始浏览。")),
                    cx,
                ))
                .into_any_element()
        } else if let Some(err) = error {
            self.render_error_card(err.path, err.message, &p, cx)
        } else if is_loading && self.rows.is_empty() {
            // Cold load: a placeholder stands in for the rows once the listing
            // has had `SPINNER_DELAY_MS` to answer, so the frame that finally
            // paints content does not move anything. Under the deadline the
            // stage stays empty instead of flashing a spinner.
            if should_show_skeleton(self.loading_started_at, Instant::now(), has_prefill) {
                let placeholder: AnyElement = match view_mode {
                    BrowseViewMode::List => self.render_skeleton_rows(cx),
                    BrowseViewMode::CompactGrid | BrowseViewMode::LargeGrid => {
                        let is_large = view_mode == BrowseViewMode::LargeGrid;
                        self.render_skeleton_grid(is_large, window, cx)
                    }
                    // Gallery and Miller columns have their own shape; they
                    // keep the empty stage rather than a mismatched skeleton.
                    _ => v_flex().flex_1().w_full().into_any_element(),
                };
                v_flex()
                    .flex_1()
                    .w_full()
                    .min_h_0()
                    // The placeholders are decorative: the frame carries one
                    // accessible name instead of exposing six empty rows.
                    .id("file-list-skeleton-stage")
                    .role(Role::ProgressIndicator)
                    .aria_label("正在读取云端目录")
                    .child(placeholder)
                    .into_any_element()
            } else {
                v_flex().flex_1().w_full().into_any_element()
            }
        } else if self.display_len() == 0 {
            // Either the keyword box or the chip (or both) filtered everything
            // out; one button clears both, so the empty state never strands a
            // filter the user cannot see.
            if !filter_empty || chip != DocFilter::All {
                v_flex()
                    .flex_1()
                    .w_full()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .child(empty_state(
                        IconName::Search,
                        "没有匹配当前筛选条件的文件",
                        None,
                        cx,
                    ))
                    .child(
                        Button::new(SharedString::from(format!(
                            "clear-filter-{}",
                            pane_id.key()
                        )))
                        .ghost()
                        .small()
                        .label("清空筛选")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            set_doc_filter(pane_id, DocFilter::All);
                            this.dispatch(
                                Command::SetFilter {
                                    pane: pane_id,
                                    filter: String::new(),
                                },
                                cx,
                            );
                            cx.refresh_windows();
                        })),
                    )
                    .into_any_element()
            } else {
                v_flex()
                    .flex_1()
                    .w_full()
                    .items_center()
                    .justify_center()
                    .child(empty_state(IconName::FolderOpen, "此文件夹为空", None, cx))
                    .into_any_element()
            }
        } else {
            let mode_content: AnyElement = match view_mode {
                BrowseViewMode::List => {
                    // Only a grid steps by row; every other view is one per step.
                    if self.store.read(cx).state().pane(self.pane).grid_columns() != 1 {
                        let store = self.store.clone();
                        let pane = self.pane;
                        cx.defer(move |cx| {
                            store.update(cx, |s, cx| {
                                s.dispatch(Command::SetGridColumns { pane, columns: 1 }, cx);
                            });
                        });
                    }
                    let count = self.display_len();
                    let list_id =
                        SharedString::from(format!("uniform-file-list-{}", pane_id.key()));
                    uniform_list(list_id, count, cx.processor(Self::render_rows))
                        .track_scroll(&self.scroll_handle)
                        .flex_1()
                        .w_full()
                        .into_any_element()
                }
                BrowseViewMode::CompactGrid | BrowseViewMode::LargeGrid => {
                    let is_large = view_mode == BrowseViewMode::LargeGrid;
                    let cols = self.grid_columns_count(is_large, window, cx);
                    // The grid owns the tiles-per-row maths; the session needs
                    // it so Up/Down step a whole row. Deferred, because a
                    // dispatch during render would notify into the frame being
                    // built; the inequality keeps it to one extra pass.
                    if self.store.read(cx).state().pane(self.pane).grid_columns() != cols {
                        let store = self.store.clone();
                        let pane = self.pane;
                        cx.defer(move |cx| {
                            store.update(cx, |s, cx| {
                                s.dispatch(
                                    Command::SetGridColumns {
                                        pane,
                                        columns: cols,
                                    },
                                    cx,
                                );
                            });
                        });
                    }
                    let grid_rows = self.display_len().div_ceil(cols);
                    let list_id = SharedString::from(format!(
                        "uniform-file-grid-{}-{}",
                        if is_large { "lg" } else { "sm" },
                        pane_id.key()
                    ));
                    uniform_list(
                        list_id,
                        grid_rows,
                        cx.processor(move |this, range, window, cx| {
                            this.render_grid_rows(is_large, range, window, cx)
                        }),
                    )
                    .track_scroll(&self.scroll_handle)
                    .flex_1()
                    .w_full()
                    .into_any_element()
                }
                BrowseViewMode::MillerColumns => {
                    // Only a grid steps by row; every other view is one per step.
                    if self.store.read(cx).state().pane(self.pane).grid_columns() != 1 {
                        let store = self.store.clone();
                        let pane = self.pane;
                        cx.defer(move |cx| {
                            store.update(cx, |s, cx| {
                                s.dispatch(Command::SetGridColumns { pane, columns: 1 }, cx);
                            });
                        });
                    }
                    self.render_miller_columns(cx)
                }
                BrowseViewMode::Gallery => {
                    // Only a grid steps by row; every other view is one per step.
                    if self.store.read(cx).state().pane(self.pane).grid_columns() != 1 {
                        let store = self.store.clone();
                        let pane = self.pane;
                        cx.defer(move |cx| {
                            store.update(cx, |s, cx| {
                                s.dispatch(Command::SetGridColumns { pane, columns: 1 }, cx);
                            });
                        });
                    }
                    self.render_gallery(cx)
                }
            };
            let stage = div()
                .id(SharedString::from(format!(
                    "browse-mode-{}-{view_mode:?}",
                    pane_id.key()
                )))
                .flex_1()
                .w_full()
                .min_h_0()
                .flex()
                .flex_col()
                .child(mode_content);
            stage.into_any_element()
        };

        let clipboard_bar = if has_location {
            let clip_info = self
                .store
                .read(cx)
                .clipboard()
                .map(|c| (c.items.len(), c.source.to_string()));
            clip_info.map(|(count, src)| {
                let store_clear = self.store.clone();
                h_flex()
                    .id(SharedString::from(format!(
                        "clipboard-paste-bar-{}",
                        pane_id.key()
                    )))
                    .w_full()
                    .h(px(34.))
                    .px_3()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .border_t_1()
                    .border_color(p.border)
                    .rounded_b(px(11.))
                    .bg(p.accent_soft)
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1p5()
                            .min_w_0()
                            .child(Icon::new(IconName::Copy).xsmall().text_color(p.accent_text))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(p.text)
                                    .truncate()
                                    .child(format!("已复制 {count} 项（来自 {src}）")),
                            ),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                Button::new(SharedString::from(format!(
                                    "clipboard-paste-btn-{}",
                                    pane_id.key()
                                )))
                                .primary()
                                .xsmall()
                                .label("粘贴到此目录 (⌘V)")
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        (this.on_paste_here)(pane_id, window, cx);
                                    },
                                )),
                            )
                            .child(
                                Button::new(SharedString::from(format!(
                                    "clipboard-clear-btn-{}",
                                    pane_id.key()
                                )))
                                .ghost()
                                .xsmall()
                                .label("清空")
                                .on_click(move |_, _, cx| {
                                    store_clear.update(cx, |s, cx| s.clear_clipboard(cx));
                                }),
                            ),
                    )
            })
        } else {
            None
        };

        let context_overlay = self.render_context_menu(cx);

        let (has_open_folder, modal_active, drop_target) = {
            let state = self.store.read(cx).state();
            let pane = state.pane(pane_id);
            (
                pane.location().is_some(),
                state.active_sheet() != ActiveSheet::None || self.context_menu.is_some(),
                pane.location().map(|path| path.to_string()),
            )
        };
        let drop_ready = drop_acceptance(has_open_folder, modal_active).is_ok();
        let drop_overlay =
            (self.external_drop_active && drop_ready && self.external_drop_count > 0).then(|| {
                let target = drop_target.clone().unwrap_or_default();
                h_flex()
                    .id(SharedString::from(format!(
                        "external-drop-overlay-{}",
                        pane_id.key()
                    )))
                    .absolute()
                    .inset_0()
                    .m_2()
                    .rounded(px(10.))
                    .bg(p.accent_soft)
                    .border_2()
                    .border_color(p.accent)
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .child(
                        Icon::new(IconName::ArrowUp)
                            .small()
                            .text_color(p.accent_text),
                    )
                    .child(
                        v_flex()
                            .max_w(px(420.))
                            .min_w_0()
                            .gap_0p5()
                            .child(div().truncate().text_sm().text_color(p.accent_text).child(
                                SharedString::from(format!(
                                    "松开后待上传确认：{} 个项目 → {target}",
                                    self.external_drop_count
                                )),
                            ))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(p.text_muted)
                                    .child("松开后打开确认窗口，确认前不会上传；同名文件将跳过"),
                            ),
                    )
            });
        let drop_notice = self.drop_notice.map(|reason| {
            h_flex()
                .id(SharedString::from(format!(
                    "external-drop-notice-{}",
                    pane_id.key()
                )))
                .w_full()
                .flex_shrink_0()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .border_t_1()
                .border_color(p.border)
                .bg(p.danger_soft)
                .child(
                    Icon::new(IconName::CircleAlert)
                        .xsmall()
                        .text_color(p.danger),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(p.text)
                        .child(SharedString::from(reason.message())),
                )
        });

        v_flex()
            .id(SharedString::from(format!(
                "file-list-pane-{}",
                pane_id.key()
            )))
            .relative()
            .rounded(px(10.))
            .border_2()
            .border_color(cx.theme().transparent)
            .track_focus(&self.focus_handle)
            .key_context(crate::EXPLORER_CONTEXT)
            .size_full()
            .min_w_0()
            .min_h_0()
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_drag_move::<ExternalPaths>(cx.listener(
                |this, ev: &DragMoveEvent<ExternalPaths>, _window, cx| {
                    if ev.bounds.contains(&ev.event.position) {
                        // Count what would really be handed on, so the overlay
                        // never promises duplicates, relative or over-cap paths.
                        let count =
                            normalize_dropped_paths(ev.drag(cx).paths().iter().cloned()).len();
                        this.note_external_drag(count, cx);
                    } else {
                        this.clear_external_drag(cx);
                    }
                },
            ))
            .on_file_drop_exit(cx.listener(|this, _ev: &FileDropEvent, _window, cx| {
                this.clear_external_drag(cx);
            }))
            .on_drop::<ExternalPaths>(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.handle_external_drop(paths.paths().to_vec(), window, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.context_menu = None;
                    this.drop_notice = None;
                    this.clear_external_drag(cx);
                    this.focus_handle.focus(window, cx);
                    if this.store.read(cx).state().active_pane() != pane_id {
                        this.dispatch(Command::SetActivePane(pane_id), cx);
                    }
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.focus_handle.focus(window, cx);
                    if this.store.read(cx).state().active_pane() != pane_id {
                        this.dispatch(Command::SetActivePane(pane_id), cx);
                    }
                    if this
                        .store
                        .read(cx)
                        .state()
                        .pane(pane_id)
                        .location()
                        .is_some()
                    {
                        this.context_menu = Some(ContextMenuState {
                            row_ix: None,
                            position: event.position,
                        });
                        cx.notify();
                    }
                }),
            )
            .when_some(header, |this, h| this.child(h))
            .when_some(prefill, |this, notice| {
                this.child(
                    h_flex()
                        .id("file-list-prefill-notice")
                        .w_full()
                        .flex_shrink_0()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_1()
                        .border_b_1()
                        .border_color(p.border)
                        .bg(p.accent_soft)
                        .child(Spinner::new().xsmall())
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.accent_text)
                                .child(SharedString::from(notice)),
                        ),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .opacity(content_phase)
                    .mt(px((1.0 - content_phase) * 4.0))
                    .child(body),
            )
            .when_some(clipboard_bar, |this, bar| this.child(bar))
            .when_some(selection_status, |this, status| this.child(status))
            .when_some(drop_notice, |this, notice| this.child(notice))
            .when_some(drop_overlay, |this, overlay| this.child(overlay))
            .when_some(context_overlay, |this, menu| this.child(menu))
    }
}
