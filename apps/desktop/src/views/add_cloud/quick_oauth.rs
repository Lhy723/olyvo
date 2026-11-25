//! Quick OAuth tab: 3-step app-owned `rclone authorize` wizard.

use super::*;

impl AddCloudView {
    pub(super) fn render_quick_oauth_tab(
        &self,
        state: &SessionState,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let config = state.config();
        let quick = &config.quick_oauth;
        let active_provider = quick.provider;
        let authorizing = quick.is_authorizing();
        let mono = cx.theme().mono_font_family.clone();

        let provider_meta = |provider: AccountProvider| match provider {
            AccountProvider::Google => (
                "只读浏览",
                palette.success_soft,
                palette.success,
                "安全浏览与跨云复制读取",
            ),
            AccountProvider::OneDrive => (
                "可读写",
                palette.accent_soft,
                palette.accent_text,
                "支持读取与跨云复制写入",
            ),
            AccountProvider::Dropbox => (
                "可读写",
                palette.accent_soft,
                palette.accent_text,
                "支持读取与跨云复制写入",
            ),
        };

        let active_step: u8 = match &quick.phase {
            QuickOAuthPhase::Authorizing { .. }
            | QuickOAuthPhase::Connected { .. }
            | QuickOAuthPhase::Failed { .. } => 3,
            QuickOAuthPhase::Idle => 2,
        };

        let step_pill = |step_num: u8, title: &'static str| {
            let is_current = active_step == step_num;
            let is_done = active_step > step_num;
            h_flex()
                .items_center()
                .gap_1p5()
                .px_2p5()
                .py_1()
                .rounded(px(999.))
                .border_1()
                .border_color(if is_current {
                    palette.accent
                } else {
                    palette.border
                })
                .bg(if is_current {
                    palette.accent_soft
                } else {
                    palette.elevated_bg
                })
                .child(
                    div()
                        .size(px(18.))
                        .rounded(px(999.))
                        .bg(if is_current || is_done {
                            palette.accent
                        } else {
                            palette.hover_bg
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(11.))
                        .font_semibold()
                        .text_color(if is_current || is_done {
                            palette.accent_fg
                        } else {
                            palette.text_muted
                        })
                        .child(if is_done {
                            "✓".to_owned()
                        } else {
                            step_num.to_string()
                        }),
                )
                .child(
                    div()
                        .text_xs()
                        .font_medium()
                        .text_color(if is_current {
                            palette.text
                        } else {
                            palette.text_muted
                        })
                        .child(title),
                )
        };

        let step_bar = h_flex()
            .w_full()
            .items_center()
            .gap_2()
            .flex_wrap()
            .child(step_pill(1, "选择云盘"))
            .child(
                Icon::new(IconName::ChevronRight)
                    .xsmall()
                    .text_color(palette.text_subtle),
            )
            .child(step_pill(2, "命名与授权"))
            .child(
                Icon::new(IconName::ChevronRight)
                    .xsmall()
                    .text_color(palette.text_subtle),
            )
            .child(step_pill(3, "验证并开始浏览"));

        let mut selector_row = h_flex().w_full().gap_2p5();
        for provider in AccountProvider::ALL {
            let is_active = provider == active_provider;
            let (badge_label, badge_bg, badge_fg, role_desc) = provider_meta(provider);
            selector_row = selector_row.child(
                div()
                    .id(SharedString::from(format!(
                        "oauth-card-{}",
                        provider.as_str()
                    )))
                    .flex_1()
                    .min_w_0()
                    .p_3()
                    .rounded(px(10.))
                    .cursor_pointer()
                    .bg(if is_active {
                        palette.selected_bg
                    } else {
                        palette.elevated_bg
                    })
                    .border_1()
                    .border_color(if is_active {
                        palette.accent
                    } else {
                        palette.border
                    })
                    .when(!is_active, |d| {
                        d.hover(|s| s.border_color(palette.border_strong).bg(palette.hover_bg))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_oauth_provider(provider, cx);
                    }))
                    .child(
                        v_flex()
                            .w_full()
                            .gap_1p5()
                            .child(
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .child(Icon::new(IconName::Cloud).small().text_color(
                                        if is_active {
                                            palette.accent_text
                                        } else {
                                            palette.text_muted
                                        },
                                    ))
                                    .child(badge_chip(badge_label, badge_bg, badge_fg)),
                            )
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_semibold()
                                    .text_color(palette.text)
                                    .child(provider.label()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(palette.text_muted)
                                    .truncate()
                                    .child(role_desc),
                            ),
                    ),
            );
        }

        let is_expanded = self.expanded_scope_provider == Some(active_provider);
        let active_backend =
            crate::models::backend_config_model::oauth_backend_for_provider(active_provider);
        let suggested_remote = suggest_oauth_remote_name(active_backend, config.sink.remotes());
        let remote_trimmed = self.quick_remote_value.trim();
        let remote_invalid = !remote_trimmed.is_empty()
            && !valid_app_owned_remote_input(remote_trimmed)
            && quick.reauth_remote.is_none();
        let label_error = validate_friendly_label(&self.quick_label_value).err();
        let cid_trimmed = self.quick_client_id_value.trim();
        let csec_trimmed = self.quick_client_secret_value.trim();
        let missing_client_id_for_secret = !csec_trimmed.is_empty() && cid_trimmed.is_empty();
        let can_start = !authorizing
            && !remote_invalid
            && label_error.is_none()
            && !missing_client_id_for_secret;

        let step1_card = v_flex()
            .w_full()
            .gap_2p5()
            .p_3p5()
            .rounded(px(10.))
            .bg(palette.card_bg)
            .border_1()
            .border_color(palette.border)
            .child(
                div()
                    .text_xs()
                    .font_semibold()
                    .text_color(palette.text)
                    .child("第 1 步 · 选择要连接的云盘服务"),
            )
            .child(selector_row);

        let mut step2_card = v_flex()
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
                            .text_xs()
                            .font_semibold()
                            .text_color(palette.text)
                            .child(if quick.reauth_remote.is_some() {
                                format!("第 2 步 · 重新授权 {}", active_provider.label())
                            } else {
                                format!(
                                    "第 2 步 · 为 {} 起个名字并授权登录",
                                    active_provider.label()
                                )
                            }),
                    )
                    .child(
                        Button::new("oauth-toggle-advanced")
                            .ghost()
                            .xsmall()
                            .selected(self.show_oauth_advanced)
                            .icon(if self.show_oauth_advanced {
                                IconName::ChevronUp
                            } else {
                                IconName::ChevronDown
                            })
                            .label(if self.show_oauth_advanced {
                                "收起高级与安全选项"
                            } else {
                                "高级与安全说明"
                            })
                            .accessibility_label(if self.show_oauth_advanced {
                                "收起高级与安全选项"
                            } else {
                                "高级与安全说明"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_oauth_advanced = !this.show_oauth_advanced;
                                cx.notify();
                            })),
                    ),
            );

        if let Some(target_remote) = &quick.reauth_remote {
            step2_card = step2_card.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_2p5()
                    .py_2()
                    .rounded(px(8.))
                    .bg(palette.accent_soft)
                    .border_1()
                    .border_color(palette.accent)
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text)
                            .child(format!("重授权目标：{target_remote}（先备份再更新凭证）")),
                    )
                    .child(
                        Button::new("oauth-cancel-reauth-target")
                            .ghost()
                            .small()
                            .label("改为新增连接")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dispatch_config(
                                    ConfigCommand::CancelQuickOAuthReauthTarget,
                                    cx,
                                );
                            })),
                    ),
            );
        } else {
            step2_card = step2_card.child(
                v_flex()
                    .w_full()
                    .gap_1()
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .w(px(108.))
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(palette.text_muted)
                                    .child("显示名称（可选）"),
                            )
                            .child(div().flex_1().min_w_0().child(
                                Input::new(&self.quick_label_input).small().cleanable(true),
                            )),
                    )
                    .when_some(label_error, |col, msg| {
                        col.child(
                            div()
                                .pl(px(116.))
                                .text_xs()
                                .text_color(palette.danger)
                                .child(msg),
                        )
                    }),
            );
        }

        if active_provider == AccountProvider::Google {
            let mut scope_row = h_flex().w_full().flex_wrap().gap_1p5();
            for choice in crate::models::backend_config_model::GoogleDriveScope::ALL {
                let selected = quick.google_scope == choice;
                scope_row = scope_row.child(
                    Button::new(SharedString::from(format!(
                        "gdrive-scope-{}",
                        choice.scope_tag()
                    )))
                    .when(selected, |b| b.primary())
                    .when(!selected, |b| b.ghost())
                    .xsmall()
                    .disabled(authorizing)
                    .label(choice.label())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.dispatch_config(ConfigCommand::SetGoogleDriveScope(choice), cx);
                    })),
                );
            }
            step2_card = step2_card.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .w(px(108.))
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child("Google 权限"),
                    )
                    .child(div().flex_1().min_w_0().child(scope_row)),
            );
        }

        if self.show_oauth_advanced {
            step2_card = step2_card.child(
                v_flex()
                    .w_full()
                    .gap_2p5()
                    .p_3()
                    .rounded(px(8.))
                    .bg(palette.card_bg)
                    .border_1()
                    .border_color(palette.border)
                    .when(quick.reauth_remote.is_none(), |col| {
                        col.child(
                            v_flex()
                                .w_full()
                                .gap_1()
                                .child(
                                    h_flex()
                                        .w_full()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .w(px(108.))
                                                .flex_shrink_0()
                                                .text_xs()
                                                .text_color(palette.text_muted)
                                                .child("内部标识"),
                                        )
                                        .child(
                                            div().flex_1().min_w_0().child(
                                                Input::new(&self.quick_remote_input)
                                                    .small()
                                                    .cleanable(true),
                                            ),
                                        ),
                                )
                                .child(
                                    div()
                                        .pl(px(116.))
                                        .text_xs()
                                        .font_family(mono.clone())
                                        .text_color(if remote_invalid {
                                            palette.danger
                                        } else {
                                            palette.text_subtle
                                        })
                                        .child(if remote_invalid {
                                            "仅允许小写字母、数字和下划线（a-z0-9_），且不能以 olyvo_ 开头".to_owned()
                                        } else {
                                            format!("留空将自动使用：{suggested_remote}")
                                        }),
                                ),
                        )
                    })
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .child(
                                Button::new("oauth-toggle-custom-client")
                                    .ghost()
                                    .xsmall()
                                    .selected(self.show_custom_oauth_client)
                                    .label(if self.show_custom_oauth_client {
                                        "收起自定义 Client ID / Secret"
                                    } else {
                                        "填写自定义 Client ID / Secret"
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.show_custom_oauth_client =
                                            !this.show_custom_oauth_client;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new(SharedString::from(format!(
                                    "oauth-select-{}",
                                    active_provider.as_str()
                                )))
                                .ghost()
                                .xsmall()
                                .selected(is_expanded)
                                .label(if is_expanded {
                                    "收起 OAuth Scope"
                                } else {
                                    "查看 OAuth Scope"
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_scope_preview(active_provider, cx);
                                })),
                            ),
                    )
                    .when(self.show_custom_oauth_client, |col| {
                        col.child(
                            v_flex()
                                .w_full()
                                .gap_2()
                                .child(
                                    h_flex()
                                        .w_full()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .w(px(108.))
                                                .flex_shrink_0()
                                                .text_xs()
                                                .text_color(palette.text_muted)
                                                .child("Client ID"),
                                        )
                                        .child(
                                            div().flex_1().min_w_0().child(
                                                Input::new(&self.quick_client_id_input)
                                                    .small()
                                                    .cleanable(true),
                                            ),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .w_full()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .w(px(108.))
                                                .flex_shrink_0()
                                                .text_xs()
                                                .text_color(palette.text_muted)
                                                .child("Client Secret"),
                                        )
                                        .child(
                                            div().flex_1().min_w_0().child(
                                                Input::new(&self.quick_client_secret_input)
                                                    .small()
                                                    .mask_toggle(),
                                            ),
                                        ),
                                )
                                .when(missing_client_id_for_secret, |inner| {
                                    inner.child(
                                        div()
                                            .pl(px(116.))
                                            .text_xs()
                                            .text_color(palette.danger)
                                            .child("填写 Client Secret 时必须同时填写对应的 Client ID。"),
                                    )
                                }),
                        )
                    })
                    .when(is_expanded, |card| {
                        let scopes_to_show: Vec<&'static str> =
                            if active_provider == AccountProvider::Google {
                                vec![quick.google_scope.as_scope_str()]
                            } else {
                                approved_scopes(active_provider).to_vec()
                            };
                        let mut chips = h_flex().w_full().flex_wrap().gap_1p5();
                        for scope in scopes_to_show {
                            chips = chips.child(
                                div()
                                    .px_2()
                                    .py_0p5()
                                    .rounded(px(6.))
                                    .bg(palette.elevated_bg)
                                    .border_1()
                                    .border_color(palette.border)
                                    .text_xs()
                                    .font_family(mono.clone())
                                    .text_color(palette.accent_text)
                                    .child(scope),
                            );
                        }
                        card.child(chips)
                    })
                    .child(div().w_full().h(px(1.)).bg(palette.border))
                    .child(
                        v_flex()
                            .w_full()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_medium()
                                    .text_color(palette.text)
                                    .child(active_provider.scope_summary()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(palette.text_muted)
                                    .child(OAUTH_APP_OWNED_NOTICE),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(palette.text_muted)
                                    .child(OAUTH_DISK_ENCRYPTION_NOTICE),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(palette.text_muted)
                                    .child(NO_DELETE_NOTICE),
                            ),
                    ),
            );
        }

        step2_card = step2_card.child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.text_subtle)
                        .child("凭证仅保存于应用隔离的 0600 配置，绝不触碰你自己的 rclone.conf。"),
                )
                .child(
                    Button::new(SharedString::from(format!(
                        "oauth-connect-{}",
                        active_provider.as_str()
                    )))
                    .primary()
                    .disabled(!can_start)
                    .label(if quick.reauth_remote.is_some() {
                        format!("去浏览器重新授权 {}", active_provider.label())
                    } else {
                        format!("去浏览器授权并连接 {}", active_provider.label())
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.start_quick_oauth(active_provider, cx);
                    })),
                ),
        );

        let mut body = v_flex()
            .w_full()
            .gap_3()
            .child(step_bar)
            .child(step1_card)
            .child(step2_card);

        match &quick.phase {
            QuickOAuthPhase::Idle => {}
            QuickOAuthPhase::Authorizing {
                provider,
                remote,
                reauth,
            } => {
                let target_note = match remote.as_deref() {
                    Some(name) if *reauth => format!("（重授权 {name}）"),
                    Some(name) => format!("（标识：{name}）"),
                    None => String::new(),
                };
                body = body.child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .p_3p5()
                        .rounded(px(10.))
                        .bg(palette.card_bg)
                        .border_1()
                        .border_color(palette.accent)
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .items_center()
                                .gap_2()
                                .child(Spinner::new().small())
                                .child(div().min_w_0().text_xs().text_color(palette.text).child(
                                    format!(
                                        "第 3 步 · 请在系统浏览器中完成 {} 授权{target_note}…",
                                        provider.label(),
                                    ),
                                )),
                        )
                        .child(
                            Button::new("oauth-waiting-cancel")
                                .ghost()
                                .small()
                                .icon(IconName::X)
                                .label("取消")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dispatch_config(ConfigCommand::CancelQuickOAuth, cx);
                                })),
                        ),
                );
            }
            QuickOAuthPhase::Failed { provider, failure } => {
                let retry_provider = *provider;
                body = body.child(
                    v_flex()
                        .w_full()
                        .gap_2()
                        .p_3p5()
                        .rounded(px(10.))
                        .bg(palette.card_bg)
                        .border_1()
                        .border_color(palette.danger)
                        .child(
                            Alert::error("add-cloud-oauth-error", failure.message())
                                .title(format!("{} 授权未完成", provider.label())),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    Button::new("oauth-error-retry")
                                        .primary()
                                        .small()
                                        .icon(IconName::RefreshCw)
                                        .label("重试授权")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.start_quick_oauth(retry_provider, cx);
                                        })),
                                )
                                .child(
                                    Button::new("oauth-error-dismiss")
                                        .ghost()
                                        .small()
                                        .label("关闭提示")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.dispatch_config(
                                                ConfigCommand::DismissQuickOAuthNotice,
                                                cx,
                                            );
                                        })),
                                ),
                        ),
                );
            }
            QuickOAuthPhase::Connected { provider, remote } => {
                let browse_remote = remote.clone();
                body = body.child(
                    v_flex()
                        .w_full()
                        .gap_2p5()
                        .p_4()
                        .rounded(px(10.))
                        .bg(palette.card_bg)
                        .border_1()
                        .border_color(palette.success)
                        .child(
                            Alert::info(
                                "add-cloud-oauth-connected",
                                format!(
                                    "{}（标识：{remote}）已通过在线探测，随时可在文件浏览或跨云粘贴中使用。",
                                    provider.label(),
                                ),
                            )
                            .title("添加成功 · 云盘已就绪"),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    Button::new("oauth-connected-browse")
                                        .primary()
                                        .icon(IconName::FolderOpen)
                                        .label("立即浏览文件")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.open_app_owned_browse(&browse_remote, cx);
                                        })),
                                )
                                .child(
                                    Button::new("oauth-connected-list")
                                        .ghost()
                                        .label("去管理已连接云盘")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.set_tab(AddCloudTab::ConnectedAndRollback, cx);
                                        })),
                                )
                                .child(
                                    Button::new("oauth-connected-dismiss")
                                        .ghost()
                                        .label("继续添加其他")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.dispatch_config(
                                                ConfigCommand::DismissQuickOAuthNotice,
                                                cx,
                                            );
                                        })),
                                ),
                        ),
                );
            }
        }

        body.into_any_element()
    }
}
