//! Universal backend tab: catalog search, schema form and pre-write confirmation.

use super::*;

impl AddCloudView {
    pub(super) fn render_universal_rclone_tab(
        &self,
        state: &SessionState,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let config = state.config();
        let toolbar = h_flex()
            .w_full()
            .items_center()
            .gap_2()
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&self.search_input)
                        .small()
                        .cleanable(true)
                        .prefix(
                            Icon::new(IconName::Search)
                                .small()
                                .text_color(palette.text_subtle),
                        ),
                ),
            )
            .child(
                Button::new("universal-reload")
                    .ghost()
                    .small()
                    .icon(IconName::RefreshCw)
                    .label("重新加载")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dispatch_config(ConfigCommand::Reload, cx);
                    })),
            )
            .child(
                Button::new("universal-reset")
                    .ghost()
                    .small()
                    .label("重置草稿")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.reset_universal(window, cx);
                    })),
            );

        let mut body = v_flex().w_full().gap_3();

        match config.catalog.status() {
            ConfigStatus::Idle => {
                body = body.child(toolbar).child(
                    v_flex()
                        .w_full()
                        .gap_2()
                        .p_4()
                        .rounded(px(10.))
                        .bg(palette.elevated_bg)
                        .border_1()
                        .border_color(palette.border)
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_semibold()
                                .text_color(palette.text)
                                .child("读取本机 rclone 支持的全部协议 schema"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.text_muted)
                                .child("列表、模板与表单字段均直接读取本机 `rclone config providers`（携带 `--config=` 空配置），绝不读取你的个人 rclone.conf。"),
                        )
                        .child(
                            h_flex().child(
                                Button::new("universal-load-catalog")
                                    .primary()
                                    .small()
                                    .label("加载后端列表")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.dispatch_config(ConfigCommand::Open, cx);
                                    })),
                            ),
                        ),
                );
            }
            ConfigStatus::Loading => {
                body = body.child(toolbar).child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_2()
                        .p_4()
                        .rounded(px(10.))
                        .bg(palette.elevated_bg)
                        .border_1()
                        .border_color(palette.border)
                        .child(Spinner::new().small())
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.text_muted)
                                .child("正在读取本机 rclone 的全部后端 schema…"),
                        ),
                );
            }
            ConfigStatus::Error => {
                let message = config
                    .catalog
                    .failure()
                    .map(|failure| failure.message())
                    .unwrap_or("无法读取后端列表。");
                body = body.child(toolbar).child(
                    Alert::error("universal-catalog-error", message).title("后端列表不可用"),
                );
            }
            ConfigStatus::Ready => match &config.draft {
                None => {
                    body = body
                        .child(toolbar)
                        .child(self.render_backend_catalog(state, palette, cx));
                }
                Some(draft) => {
                    if config.confirm {
                        body = body.child(self.render_confirmation(state, draft, palette, cx));
                    } else {
                        body = body.child(self.render_backend_form(state, draft, palette, cx));
                    }
                }
            },
        }

        body.into_any_element()
    }

    fn render_backend_catalog(
        &self,
        state: &SessionState,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let config = state.config();
        let total_backends = config
            .catalog
            .catalog()
            .map(|c| c.backends().len())
            .unwrap_or(0);
        let rows = config.catalog.rows();

        let mut container = v_flex().w_full().gap_4();

        if self.search_value.trim().is_empty()
            && let Some(catalog) = config.catalog.catalog()
        {
            let mut template_chips = h_flex().w_full().flex_wrap().gap_2();
            let mut has_templates = false;
            for template in COMMON_TEMPLATES {
                if catalog.get(template.backend).is_some() {
                    has_templates = true;
                    let backend = template.backend.to_owned();
                    template_chips = template_chips.child(
                        Button::new(SharedString::from(format!(
                            "template-chip-{}",
                            template.backend
                        )))
                        .small()
                        .label(format!("{} ({})", template.title, template.backend))
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.select_backend(backend.clone(), window, cx);
                            },
                        )),
                    );
                }
            }
            if has_templates {
                container = container.child(
                    v_flex()
                        .w_full()
                        .gap_2()
                        .p_4()
                        .rounded(px(12.))
                        .bg(palette.elevated_bg)
                        .border_1()
                        .border_color(palette.border)
                        .child(
                            div()
                                .text_xs()
                                .font_semibold()
                                .text_color(palette.text)
                                .child("常用模板快捷入口"),
                        )
                        .child(template_chips),
                );
            }
        }

        let header_row = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .font_features(tabular_figures())
                    .text_xs()
                    .font_semibold()
                    .text_color(palette.text_muted)
                    .child(if self.all_types || !self.search_value.trim().is_empty() {
                        format!(
                            "匹配 {} 个协议（本机 rclone 共支持 {} 种）",
                            rows.len(),
                            total_backends
                        )
                    } else {
                        format!("常用协议（共支持 {} 种）", total_backends)
                    }),
            )
            .when(self.search_value.trim().is_empty(), |row| {
                row.child(
                    Button::new("universal-toggle-all-types")
                        .ghost()
                        .small()
                        .label(if self.all_types {
                            "仅看常用 4 种"
                        } else {
                            "展开全部协议"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.all_types = !this.all_types;
                            cx.notify();
                        })),
                )
            });

        let mut list = v_flex()
            .w_full()
            .gap_1p5()
            .p_4()
            .rounded(px(12.))
            .bg(palette.elevated_bg)
            .border_1()
            .border_color(palette.border)
            .child(header_row);

        if rows.is_empty() {
            list = list.child(
                div()
                    .py_4()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child("没有匹配的协议。请换一个关键词，或清空搜索框浏览全部协议。"),
            );
        } else {
            let expanded = self.all_types || !self.search_value.trim().is_empty();
            let mut last_group = String::new();
            for row in rows {
                if !expanded && !matches!(row.name.as_str(), "webdav" | "s3" | "sftp" | "ftp") {
                    continue;
                }
                let group_label = row.group.label();
                if last_group != group_label {
                    last_group = group_label.clone();
                    list = list.child(
                        div()
                            .pt_2()
                            .pb_0p5()
                            .text_xs()
                            .font_semibold()
                            .text_color(palette.accent_text)
                            .child(group_label),
                    );
                }
                let backend = row.name.clone();
                let title = backend_title(&backend);
                list = list.child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .px_2p5()
                        .py_1p5()
                        .rounded(px(8.))
                        .bg(palette.card_bg)
                        .border_1()
                        .border_color(palette.border)
                        .hover(|s| s.bg(palette.hover_bg))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_0p5()
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap_1p5()
                                        .child(
                                            div()
                                                .text_size(px(13.))
                                                .font_semibold()
                                                .text_color(palette.text)
                                                .child(title),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(palette.text_subtle)
                                                .child(row.name.clone()),
                                        ),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_xs()
                                        .text_color(palette.text_muted)
                                        .child(row.description),
                                ),
                        )
                        .child(
                            Button::new(SharedString::from(format!(
                                "universal-select-{}",
                                row.name
                            )))
                            .small()
                            .label("配置")
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.select_backend(backend.clone(), window, cx);
                                },
                            )),
                        ),
                );
            }
        }

        container.child(list).into_any_element()
    }

    fn render_backend_form(
        &self,
        state: &SessionState,
        draft: &ConfigDraft,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let config = state.config();
        let has_template = COMMON_TEMPLATES.iter().any(|t| t.backend == draft.backend);
        let guidance = COMMON_TEMPLATES
            .iter()
            .find(|t| t.backend == draft.backend)
            .map(|t| t.guidance)
            .unwrap_or("按 schema 填写连接字段；高级或可选字段可在下方展开。");

        let mut form = v_flex()
            .w_full()
            .gap_4()
            .p_5()
            .rounded(px(12.))
            .bg(palette.elevated_bg)
            .border_1()
            .border_color(palette.border)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        Button::new("universal-back-list")
                            .ghost()
                            .small()
                            .icon(IconName::ArrowLeft)
                            .label("返回协议列表")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.back_to_backend_list(window, cx);
                            })),
                    )
                    .when(has_template, |row| {
                        let backend = draft.backend.clone();
                        row.child(
                            Button::new("universal-apply-template")
                                .ghost()
                                .small()
                                .label("应用常用模板引导")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.apply_template(&backend, cx);
                                })),
                        )
                    }),
            )
            .child(
                v_flex()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_semibold()
                                    .text_color(palette.text)
                                    .child(backend_title(&draft.backend)),
                            )
                            .child(badge_chip(
                                &draft.backend,
                                palette.accent_soft,
                                palette.accent_text,
                            )),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child(guidance),
                    ),
            )
            .when_some(provider_for_oauth_backend(&draft.backend), |panel, oauth_provider| {
                panel.child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .p_2p5()
                        .rounded(px(8.))
                        .bg(palette.accent_soft)
                        .border_1()
                        .border_color(palette.border)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .text_color(palette.text)
                                .child(format!(
                                    "{} 支持通过「快捷连接 OAuth」直接打开浏览器获取并保存令牌，无需手动填写高级 token JSON。",
                                    oauth_provider.label()
                                )),
                        )
                        .child(
                            Button::new("universal-jump-quick-oauth")
                                .small()
                                .label("切换到快捷连接")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.back_to_backend_list(window, cx);
                                    this.select_oauth_provider(oauth_provider, cx);
                                    this.set_tab(AddCloudTab::QuickOAuth, cx);
                                })),
                        ),
                )
            });

        // Remote name + validation
        let remote_valid = valid_app_owned_remote_input(&draft.remote);
        let remote_hint = if draft.remote.starts_with("olyvo_") {
            "remote 名不能以 olyvo_ 开头（olyvo_ 保留给 OAuth 托管账号）。"
        } else if remote_valid || !self.name_blurred {
            "使用小写字母、数字或下划线（a-z0-9_），例如 home_nas。"
        } else {
            "remote 名无效：仅允许小写字母、数字和下划线，且不能为空。"
        };
        let remote_hint_color =
            if draft.remote.starts_with("olyvo_") || (!remote_valid && self.name_blurred) {
                palette.danger
            } else {
                palette.text_muted
            };

        form = form.child(
            v_flex()
                .w_full()
                .gap_1()
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .w(px(200.))
                                .text_xs()
                                .font_medium()
                                .text_color(palette.text)
                                .child("remote 名称 *"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(&self.remote_input).small()),
                        ),
                )
                .child(
                    div()
                        .pl(px(212.))
                        .text_xs()
                        .text_color(remote_hint_color)
                        .child(remote_hint),
                ),
        );

        // Optional friendly display label (persisted to 0600 remotes_meta.json)
        let label_check = validate_friendly_label(&self.label_value);
        let label_error = label_check.as_ref().err().copied();
        form = form.child(
            v_flex()
                .w_full()
                .gap_1()
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .w(px(200.))
                                .text_xs()
                                .font_medium()
                                .text_color(palette.text)
                                .child("友好名称（可选）"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(&self.label_input).small().cleanable(true)),
                        ),
                )
                .child(
                    div()
                        .pl(px(212.))
                        .text_xs()
                        .text_color(if label_error.is_some() {
                            palette.danger
                        } else {
                            palette.text_subtle
                        })
                        .child(
                            label_error.unwrap_or(
                                "仅用于侧栏与列表展示，写入本机 0600 remotes_meta.json（不含任何凭据）。",
                            ),
                        ),
                ),
        );

        // Schema-driven fields
        if let Some(spec) = config.catalog.catalog().and_then(|c| c.get(&draft.backend)) {
            let fields = form_fields(spec, draft.advanced);
            let mut last_section: Option<FieldSection> = None;
            for field in fields {
                if last_section != Some(field.section) {
                    last_section = Some(field.section);
                    form = form.child(
                        div()
                            .pt_2()
                            .text_xs()
                            .font_semibold()
                            .text_color(palette.accent_text)
                            .child(field.section.label()),
                    );
                }
                let Some((input, _)) = self.fields.get(&field.id) else {
                    continue;
                };
                let editor = Input::new(input).small();
                let editor = if field.secret {
                    editor.content_type(InputContentType::Password)
                } else {
                    editor
                };
                let secret_status = if field.secret {
                    if draft.secret_is_set(&field.id) {
                        Some("已设置")
                    } else {
                        Some("未设置")
                    }
                } else {
                    None
                };
                let label_text = if field.required {
                    format!("{} *", field_label(&field.id))
                } else {
                    field_label(&field.id)
                };

                form = form.child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .w(px(200.))
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(palette.text)
                                .child(label_text),
                        )
                        .child(div().flex_1().min_w_0().child(editor))
                        .when_some(secret_status, |row, status| {
                            row.child(badge_chip(
                                status,
                                if status == "已设置" {
                                    palette.success_soft
                                } else {
                                    palette.hover_bg
                                },
                                if status == "已设置" {
                                    palette.success
                                } else {
                                    palette.text_subtle
                                },
                            ))
                        })
                        .when_some(field.help, |row, help| {
                            row.child(
                                Button::new(SharedString::from(format!(
                                    "universal-help-{}",
                                    field.id.config_key()
                                )))
                                .ghost()
                                .small()
                                .label("?")
                                .tooltip(help),
                            )
                        }),
                );
            }
        }

        let catalog_ready = config.catalog.catalog();
        let can_review = catalog_ready.is_some_and(|c| draft.can_confirm(c))
            && valid_app_owned_remote_input(&draft.remote)
            && label_check.is_ok();

        form = form.child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .pt_1()
                .child(
                    Button::new("universal-toggle-advanced")
                        .ghost()
                        .small()
                        .label(if draft.advanced {
                            "隐藏高级字段"
                        } else {
                            "显示高级字段"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dispatch_config(ConfigCommand::ToggleAdvanced, cx);
                        })),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .when(!can_review, |row| {
                            row.child(
                                div()
                                    .text_xs()
                                    .text_color(palette.text_muted)
                                    .child("请填写所有必填字段与合法 remote 名"),
                            )
                        })
                        .child(
                            Button::new("universal-review")
                                .primary()
                                .small()
                                .label("检查并确认")
                                .disabled(!can_review)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dispatch_config(ConfigCommand::BeginReview, cx);
                                })),
                        ),
                ),
        );

        form.into_any_element()
    }

    fn render_confirmation(
        &self,
        state: &SessionState,
        draft: &ConfigDraft,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let config = state.config();
        let mono = cx.theme().mono_font_family.clone();
        let vm = ConfirmationViewModel::build(
            draft,
            config.catalog.catalog(),
            Some(&self.label_value),
            config.command_exposed,
            &self.secret_values,
        );

        let mut panel = v_flex()
            .w_full()
            .gap_3()
            .p_3p5()
            .rounded(px(10.))
            .bg(palette.elevated_bg)
            .border_1()
            .border_color(palette.border)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_semibold()
                            .text_color(palette.text)
                            .child("写前安全确认"),
                    )
                    .child(
                        Button::new("universal-back-form")
                            .ghost()
                            .small()
                            .icon(IconName::ArrowLeft)
                            .label("返回修改")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.exposed_command = None;
                                this.copied_command_feedback = false;
                                this.dispatch_config(ConfigCommand::BackToForm, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .font_semibold()
                    .text_color(palette.text)
                    .child(format!("后端：{} · remote：{}", vm.backend, vm.remote)),
            )
            .when_some(vm.friendly_label.clone(), |col, label| {
                col.child(
                    div()
                        .text_xs()
                        .text_color(palette.accent_text)
                        .child(format!("友好名称（仅存于 remotes_meta.json）：{label}")),
                )
            })
            .child(
                div()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child(vm.target_notice),
            );

        let mut fields_box = v_flex()
            .w_full()
            .gap_1p5()
            .p_3()
            .rounded(px(8.))
            .bg(palette.card_bg)
            .border_1()
            .border_color(palette.border);
        for row in &vm.rows {
            fields_box = fields_box.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .w(px(210.))
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child(row.label.clone()),
                    )
                    .child(if row.secret {
                        badge_chip(
                            &row.display_value,
                            if row.is_set {
                                palette.success_soft
                            } else {
                                palette.hover_bg
                            },
                            if row.is_set {
                                palette.success
                            } else {
                                palette.text_subtle
                            },
                        )
                        .into_any_element()
                    } else {
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_right()
                            .text_xs()
                            .text_color(palette.text)
                            .child(SharedString::from(row.display_value.clone()))
                            .into_any_element()
                    }),
            );
        }
        panel = panel
            .child(fields_box)
            .child(
                Alert::warning("universal-exposure-warning", vm.exposure_warning)
                    .title("明文暴露警告"),
            )
            .child(
                h_flex().gap_2().child(
                    Button::new("universal-expose-command")
                        .ghost()
                        .small()
                        .label(if config.command_exposed {
                            "已显示完整命令"
                        } else {
                            "显式显示完整命令"
                        })
                        .on_click(cx.listener(|this, _, _, cx| this.expose_command(cx))),
                ),
            );

        if config.command_exposed
            && let Some(command) = self.exposed_command.clone().or(vm.exposed_command)
        {
            let copy_cmd = command.clone();
            panel = panel.child(
                v_flex()
                    .w_full()
                    .gap_2()
                    .p_3()
                    .rounded(px(8.))
                    .bg(palette.card_bg)
                    .border_1()
                    .border_color(palette.amber)
                    .child(
                        div()
                            .font_family(mono)
                            .text_xs()
                            .text_color(palette.text)
                            .child(command),
                    )
                    .child(
                        h_flex().gap_2().items_center().child(
                            Button::new("universal-copy-command")
                                .small()
                                .icon(IconName::Copy)
                                .label(if self.copied_command_feedback {
                                    "已复制（请注意清空剪贴板）"
                                } else {
                                    "复制完整命令（有暴露风险）"
                                })
                                .accessibility_label(if self.copied_command_feedback {
                                    "已复制（请注意清空剪贴板）"
                                } else {
                                    "复制完整命令（有暴露风险）"
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        copy_cmd.clone(),
                                    ));
                                    this.copied_command_feedback = true;
                                    cx.notify();
                                })),
                        ),
                    ),
            );
        }

        panel = panel
            .child(
                Alert::warning("universal-storage-warning", vm.storage_notice)
                    .title("明文存储、ps 参数暴露与 0600 备份提示"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child(vm.write_notice),
            )
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("universal-confirm-draft")
                            .primary()
                            .small()
                            .label(if config.confirmed.is_some() {
                                "草稿已确认"
                            } else {
                                "确认草稿"
                            })
                            .disabled(config.confirmed.is_some())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dispatch_config(ConfigCommand::Confirm, cx);
                            })),
                    )
                    .when_some(config.confirmed.clone(), |row, confirmed| {
                        let write_remote = confirmed.remote.clone();
                        let write_backend = confirmed.backend.clone();
                        row.child(
                            Button::new("universal-write-connect")
                                .primary()
                                .small()
                                .label(if config.sink.is_writing() {
                                    "写入并 live probe 中…"
                                } else {
                                    "写入并连接"
                                })
                                .disabled(config.sink.is_writing())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let Some(draft) =
                                        this.store.read(cx).state().config().draft.clone()
                                    else {
                                        return;
                                    };
                                    let catalog = this
                                        .store
                                        .read(cx)
                                        .state()
                                        .config()
                                        .catalog
                                        .catalog()
                                        .cloned();
                                    let secrets = retained_secret_values(
                                        catalog.as_ref(),
                                        &draft,
                                        &this.secret_values,
                                    );
                                    this.secret_values = secrets.clone();
                                    let label =
                                        validate_friendly_label(&this.label_value).ok().flatten();
                                    this.pending_write_meta =
                                        Some((write_remote.clone(), write_backend.clone(), label));
                                    let pairs: Vec<_> = secrets.into_iter().collect();
                                    this.dispatch_config(
                                        ConfigCommand::WriteAndConnect { secrets: pairs },
                                        cx,
                                    );
                                })),
                        )
                    }),
            );

        if let Some(failure) = config.sink.failure() {
            panel = panel.child(
                Alert::error("universal-sink-failure", failure.message()).title("写入未成功"),
            );
        }
        if let Some(success) = config.sink.success() {
            let browse_remote = format!("app/{success}");
            panel = panel.child(
                v_flex()
                    .w_full()
                    .gap_2()
                    .child(
                        Alert::success(
                            "universal-sink-success",
                            format!(
                                "{success} 已写入应用独占配置并通过 live probe，现在可安全浏览。"
                            ),
                        )
                        .title("连接已验证"),
                    )
                    .child(
                        h_flex().child(
                            Button::new("universal-browse-now")
                                .primary()
                                .small()
                                .icon(IconName::FolderOpen)
                                .label("立即浏览该云盘")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.clear_sensitive_transient_state();
                                    this.store.update(cx, |store, cx| {
                                        store.dispatch(
                                            Command::SelectAccount(browse_remote.clone()),
                                            cx,
                                        );
                                    });
                                })),
                        ),
                    ),
            );
        }

        panel.into_any_element()
    }
}
