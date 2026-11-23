//! Miller columns (multi-column) view.

use super::*;

impl FileListView {
    pub(super) fn render_miller_columns(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = Palette::current(cx);
        let pane_id = self.pane;
        let location = {
            let store = self.store.read(cx);
            store.state().pane(pane_id).location().cloned()
        };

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

        for (col_idx, anc_path) in display_ancestors {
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

            if let Some(siblings) = self.store.read(cx).cached_directory(anc_path) {
                let mut col = v_flex()
                    .id(SharedString::from(format!(
                        "miller-anc-col-{}-{col_idx}",
                        pane_id.key()
                    )))
                    .w(px(210.))
                    .h_full()
                    .flex_shrink_0()
                    .border_r_1()
                    .border_color(p.border)
                    .overflow_y_scroll()
                    .p_1p5()
                    .gap_0p5();
                for (sib_ix, sib) in siblings.into_iter().filter(|e| e.is_dir).enumerate() {
                    let is_active_dir = sib.name == child_target_name;
                    if let Ok(target) = anc_path.join(&sib.name) {
                        col = col.child(
                            h_flex()
                                .id(SharedString::from(format!(
                                    "miller-sib-{}-{col_idx}-{sib_ix}",
                                    pane_id.key()
                                )))
                                .w_full()
                                .h(px(28.))
                                .px_2()
                                .gap_1p5()
                                .items_center()
                                .rounded(px(6.))
                                .cursor_pointer()
                                .bg(if is_active_dir {
                                    p.selected_bg
                                } else {
                                    gpui_kit::transparent_black()
                                })
                                .hover(|s| s.bg(p.hover_bg))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.dispatch(
                                        Command::Navigate {
                                            pane: pane_id,
                                            path: target.clone(),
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
                                        .truncate()
                                        .text_color(p.text)
                                        .child(sib.name),
                                )
                                .child(Icon::new(IconName::ChevronRight).xsmall().text_color(
                                    if is_active_dir {
                                        p.accent_text
                                    } else {
                                        p.text_subtle
                                    },
                                )),
                        );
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
                let col = v_flex()
                    .id(SharedString::from(format!(
                        "miller-anc-fallback-{}-{col_idx}",
                        pane_id.key()
                    )))
                    .w(px(196.))
                    .h_full()
                    .flex_shrink_0()
                    .border_r_1()
                    .border_color(p.border)
                    .p_1p5()
                    .child(
                        h_flex()
                            .id(SharedString::from(format!(
                                "miller-anc-btn-{}-{col_idx}",
                                pane_id.key()
                            )))
                            .w_full()
                            .h(px(28.))
                            .px_2()
                            .gap_1p5()
                            .items_center()
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|s| s.bg(p.hover_bg))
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
                                    .truncate()
                                    .text_color(p.text)
                                    .child(anc_label),
                            ),
                    );
                ancestor_cols.push(col.into_any_element());
            }
        }

        let count = self.rows.len();
        let current_col = div().flex_1().min_w(px(280.)).h_full().child(
            uniform_list(
                SharedString::from(format!("miller-cur-list-{}", pane_id.key())),
                count,
                cx.processor(Self::render_rows),
            )
            .track_scroll(&self.scroll_handle)
            .size_full(),
        );

        h_flex()
            .flex_1()
            .w_full()
            .min_h_0()
            .overflow_hidden()
            .children(ancestor_cols)
            .child(current_col)
            .into_any_element()
    }
}
