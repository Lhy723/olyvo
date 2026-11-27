use super::*;

impl OlyvoApp {
    pub(super) fn render_welcome_card(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let palette = Palette::current(cx);
        let state = self.store.read(cx).state();
        let conn = state.connection();
        let missing_rclone = matches!(conn, Connection::MissingRclone | Connection::Broken(_));
        let store_add = self.store.clone();
        let store_probe = self.store.clone();
        let welcome_entity = cx.entity().downgrade();

        v_flex()
            .flex_1()
            .min_h_0()
            .rounded(px(12.))
            .bg(palette.card_bg)
            .border_1()
            .border_color(palette.border)
            .overflow_hidden()
            .child(div().w_full().h(px(1.)).bg(palette.inset_highlight))
            .child(
                self.header
                    .clone()
                    .cached(StyleRefinement::default().w_full().h(TOOLBAR_HEIGHT)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .p_8()
                    .gap_4()
                    .child(
                        div()
                            .size(px(56.))
                            .rounded(px(14.))
                            .bg(palette.accent_soft)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Icon::new(IconName::Cloud)
                                    .large()
                                    .text_color(palette.accent_text),
                            ),
                    )
                    .child(
                        div()
                            .text_lg()
                            .font_semibold()
                            .text_color(palette.text)
                            .child(if missing_rclone {
                                "需要本地 rclone"
                            } else {
                                "连接你的第一个云盘"
                            }),
                    )
                    .child(
                        div()
                            .max_w(px(460.))
                            .text_center()
                            .text_sm()
                            .text_color(palette.text_muted)
                            .child(if missing_rclone {
                                "Olyvo 使用本机 rclone 只读浏览云端目录，并仅在显式确认后执行不覆盖复制。请先安装 rclone（>= 1.76.0）后重新检测。"
                            } else {
                                "所有浏览默认只读；跨盘复制必须经预览确认且绝不覆盖同名文件。现在添加一个网盘即可开始浏览和建立本机文件名索引。"
                            }),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .when(missing_rclone, |this| {
                                this.child(
                                    Button::new("welcome-copy-install-command")
                                        .outline()
                                        .icon(IconName::Copy)
                                        .label("复制安装命令")
                                        .tooltip("复制 brew install rclone 到剪贴板")
                                        .accessibility_label("复制 rclone 安装命令")
                                        .on_click(move |_, _, cx| {
                                            let welcome_entity = welcome_entity.clone();
                                            cx.defer(move |cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    crate::models::setup_model::INSTALL_COMMAND
                                                        .to_owned(),
                                                ));
                                                let _ = welcome_entity.update(cx, |app, cx| {
                                                    app.push_toast("已复制 rclone 安装命令", cx);
                                                });
                                            });
                                        }),
                                )
                                .child(
                                    Button::new("welcome-reprobe")
                                        .primary()
                                        .icon(IconName::RefreshCw)
                                        .label("重新检测 rclone")
                                        .on_click(move |_, _, cx| {
                                            store_probe.update(cx, |s, cx| {
                                                s.dispatch(Command::Probe, cx);
                                            });
                                        }),
                                )
                            })
                            .child(
                                Button::new("welcome-add-cloud")
                                    .when(!missing_rclone, |b| b.primary())
                                    .icon(IconName::Plus)
                                    .label("添加网盘")
                                    .on_click(move |_, _, cx| {
                                        store_add.update(cx, |s, cx| {
                                            s.dispatch(
                                                Command::SetWorkspaceView(WorkspaceView::AddCloud),
                                                cx,
                                            );
                                        });
                                    }),
                            ),
                    ),
            )
            .into_any_element()
    }
}
