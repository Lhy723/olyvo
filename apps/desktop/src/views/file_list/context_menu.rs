use super::*;

impl FileListView {
    pub(super) fn render_context_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.context_menu?;
        let p = Palette::current(cx);
        let pane_id = self.pane;
        let (has_location, row_entry, has_clipboard, location) = {
            let store = self.store.read(cx);
            let pane = store.state().pane(pane_id);
            let loc = pane.location().cloned();
            let entry = menu.row_ix.and_then(|ix| pane.visible_row(ix).cloned());
            (loc.is_some(), entry, store.clipboard().is_some(), loc)
        };
        if !has_location {
            return None;
        }
        let menu_item = |id: &'static str, icon: IconName, label: &'static str| {
            h_flex()
                .id(SharedString::from(format!("{id}-{}", pane_id.key())))
                .w_full()
                .h(px(28.))
                .px_2p5()
                .gap_2()
                .items_center()
                .rounded(px(6.))
                .cursor_pointer()
                .text_xs()
                .text_color(p.text)
                .hover(|s| s.bg(p.hover_bg))
                .child(Icon::new(icon).xsmall().text_color(p.text_muted))
                .child(label)
        };

        let mut list = v_flex()
            .id(SharedString::from(format!(
                "file-ctx-menu-{}",
                pane_id.key()
            )))
            .w(px(208.))
            .p_1()
            .gap_0p5()
            .rounded(px(10.))
            .bg(p.elevated_bg)
            .border_1()
            .border_color(p.border_strong)
            .shadow_md()
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            });

        if let (Some(row_ix), Some(entry)) = (menu.row_ix, row_entry) {
            list = list.child(
                menu_item(
                    "ctx-open",
                    if entry.is_dir {
                        IconName::FolderOpen
                    } else {
                        IconName::Eye
                    },
                    if entry.is_dir {
                        "打开文件夹"
                    } else {
                        "快速预览 (Space)"
                    },
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.context_menu = None;
                    this.open_or_enter_row(row_ix, window, cx);
                })),
            );
            if !entry.is_dir {
                list = list.child(
                    menu_item(
                        "ctx-dl-open",
                        IconName::ExternalLink,
                        "下载并用默认应用打开",
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.context_menu = None;
                        this.download_open_row(row_ix, window, cx);
                    })),
                );
            }
            if entry.is_dir
                && let Some(parent) = location.as_ref()
                && let Ok(folder_path) = parent.join(&entry.name)
            {
                list = list.child(
                    menu_item("ctx-new-tab", IconName::Plus, "在新标签页打开").on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.context_menu = None;
                            this.dispatch(Command::NewTabAt(folder_path.clone()), cx);
                        }),
                    ),
                );
            }
            list =
                list.child(div().w_full().h(px(1.)).my_0p5().bg(p.border))
                    .child(menu_item("ctx-copy", IconName::Copy, "复制 (⌘C)").on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.context_menu = None;
                            this.store.update(cx, |s, cx| {
                                let _ = s.copy_active_selection_to_clipboard(cx);
                            });
                        }),
                    ))
                    .child(
                        menu_item("ctx-copy-to", IconName::ArrowRight, "复制到其他位置…").on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.context_menu = None;
                                (this.on_copy_selected)(pane_id, window, cx);
                            }),
                        ),
                    );
            if let Some(parent) = location.clone() {
                let rename_entry = entry.clone();
                list = list.child(
                    menu_item("ctx-rename", IconName::File, "重命名 (F2)").on_click(cx.listener(
                        move |this, _, window, cx| {
                            this.context_menu = None;
                            (this.on_rename_file)(parent.clone(), rename_entry.clone(), window, cx);
                        },
                    )),
                );
            }
            list = list.child(
                menu_item("ctx-inspect", IconName::Info, "查看详情 (⌘I)").on_click(cx.listener(
                    move |this, _, window, cx| {
                        this.context_menu = None;
                        (this.on_inspect_selected)(pane_id, window, cx);
                    },
                )),
            );
        }

        if has_clipboard {
            if menu.row_ix.is_some() {
                list = list.child(div().w_full().h(px(1.)).my_0p5().bg(p.border));
            }
            list = list.child(
                menu_item("ctx-paste", IconName::Folder, "粘贴到当前目录 (⌘V)").on_click(
                    cx.listener(move |this, _, window, cx| {
                        this.context_menu = None;
                        (this.on_paste_here)(pane_id, window, cx);
                    }),
                ),
            );
        }

        list = list.child(
            menu_item("ctx-refresh", IconName::RefreshCw, "刷新目录 (⌘R)").on_click(cx.listener(
                move |this, _, _, cx| {
                    this.context_menu = None;
                    this.dispatch(Command::Refresh { pane: pane_id }, cx);
                },
            )),
        );

        Some(
            deferred(
                anchored()
                    .position(menu.position)
                    .snap_to_window_with_margin(px(8.))
                    .child(list),
            )
            .with_priority(20)
            .into_any_element(),
        )
    }
}
