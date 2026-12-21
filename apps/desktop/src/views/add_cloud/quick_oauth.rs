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

        let google_scope = quick.google_scope;
        let google_tone =
            if google_scope == crate::models::backend_config_model::GoogleDriveScope::ReadOnly {
                BadgeTone::Success
            } else {
                BadgeTone::Accent
            };
        let google_desc = match google_scope {
            crate::models::backend_config_model::GoogleDriveScope::FullDrive => {
                "可浏览并复制到 Drive，新建文件夹、重命名和编辑写回"
            }
            crate::models::backend_config_model::GoogleDriveScope::DriveFile => {
                "仅访问 Olyvo 创建或你在 Google 选择器授权的文件"
            }
            crate::models::backend_config_model::GoogleDriveScope::ReadOnly => {
                "只读浏览与跨云复制来源，不能写入 Drive"
            }
        };
        let provider_meta = |provider: AccountProvider| match provider {
            AccountProvider::Google => (google_scope.badge(), google_tone, google_desc),
            AccountProvider::OneDrive => ("可读写", BadgeTone::Accent, "支持读取与跨云复制写入"),
            AccountProvider::Dropbox => ("可读写", BadgeTone::Accent, "支持读取与跨云复制写入"),
        };

        let mut selector_row = h_flex().w_full().gap_2p5();
        for provider in AccountProvider::ALL {
            let is_active = provider == active_provider;
            let (badge_label, badge_tone, role_desc) = provider_meta(provider);
            selector_row = selector_row.child(
                record_card(palette, SPACE_MD, px(0.))
                    .id(SharedString::from(format!(
                        "oauth-card-{}",
                        provider.as_str()
                    )))
                    .flex_1()
                    .min_w_0()
                    .cursor_pointer()
                    .bg(if is_active {
                        palette.selected_bg
                    } else {
                        palette.elevated_bg
                    })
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
                                    .child(
                                        crate::views::provider_icons::provider_icon(provider)
                                            .small(),
                                    )
                                    .child(
                                        status_badge(badge_label, badge_tone, cx)
                                            .flex_shrink_0()
                                            .font_medium(),
                                    ),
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

        let step1_card =
            compact_section_card(palette, SPACE_MD, SPACE_SM)
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .size(px(20.))
                                .rounded(RADIUS_PILL)
                                .bg(palette.accent_soft)
                                .border_1()
                                .border_color(palette.accent.opacity(0.35))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(11.))
                                .font_semibold()
                                .text_color(palette.accent_text)
                                .child("1"),
                        )
                        .child(
                            v_flex()
                                .min_w_0()
                                .gap_0p5()
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .font_semibold()
                                        .text_color(palette.text)
                                        .child("选择云盘服务"),
                                )
                                .child(div().text_xs().text_color(palette.text_muted).child(
                                    "三种常用网盘可直接使用 OAuth 授权，无需手动填写 token。",
                                )),
                        ),
                )
                .child(selector_row);

        let mut step2_card = compact_section_card(palette, SPACE_MD, SPACE_MD).child(
            h_flex()
                .w_full()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .size(px(20.))
                        .rounded(RADIUS_PILL)
                        .bg(palette.accent_soft)
                        .border_1()
                        .border_color(palette.accent.opacity(0.35))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(11.))
                        .font_semibold()
                        .text_color(palette.accent_text)
                        .child("2"),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_semibold()
                                .text_color(palette.text)
                                .child(if quick.reauth_remote.is_some() {
                                    format!("重新授权 {}", active_provider.label())
                                } else {
                                    "命名并授权".to_owned()
                                }),
                        )
                        .child(div().text_xs().text_color(palette.text_muted).child(
                            if quick.reauth_remote.is_some() {
                                "更新现有云盘的登录凭证，旧凭证会先自动备份。".to_owned()
                            } else {
                                format!(
                                    "为 {} 设置可选显示名称，然后完成 OAuth 授权。",
                                    active_provider.label()
                                )
                            },
                        )),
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
            step2_card =
                step2_card.child(
                    notice_card(palette, NoticeTone::Accent).child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(div().text_xs().text_color(palette.text).child(format!(
                                "重新授权目标：{target_remote}（先备份再更新凭证）"
                            )))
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
                    .items_start()
                    .gap_2()
                    .child(
                        div()
                            .w(px(108.))
                            .h(px(24.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child("Google 权限"),
                    )
                    .child(
                        v_flex().flex_1().min_w_0().gap_1().child(scope_row).child(
                            div()
                                .text_xs()
                                .text_color(palette.text_muted)
                                .child(quick.google_scope.summary()),
                        ),
                    ),
            );
        }

        if self.show_oauth_advanced {
            step2_card = step2_card.child(
                record_card(palette, SPACE_MD, SPACE_SM)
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
                                status_badge(scope, BadgeTone::Neutral, cx)
                                    .font_family(mono.clone())
                                    .text_color(palette.accent_text),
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
                                    .child(match active_provider {
                                        AccountProvider::Google => quick.google_scope.summary(),
                                        _ => active_provider.scope_summary(),
                                    }),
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
                        .child("凭证仅保存在 Olyvo 的云盘配置中。"),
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
                    notice_card(palette, NoticeTone::Accent).child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .items_center()
                                    .gap_2()
                                    .child(Spinner::new().small())
                                    .child(div().min_w_0().text_xs().text_color(palette.text).child(
                                        format!(
                                            "等待浏览器授权 · 请在系统浏览器中完成 {} 授权{target_note}…",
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
                    ),
                );
            }
            QuickOAuthPhase::Failed { provider, failure } => {
                let retry_provider = *provider;
                body = body.child(empty_or_error_panel(
                    "add-cloud-oauth-error",
                    format!("{} 授权未完成", provider.label()),
                    failure.message(),
                    None,
                    Some(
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
                            )
                            .into_any_element(),
                    ),
                    palette,
                ));
            }
            QuickOAuthPhase::Connected { provider, remote } => {
                let browse_remote = remote.clone();
                body = body.child(
                    notice_card(palette, NoticeTone::Success)
                        .child(
                            Alert::info(
                                "add-cloud-oauth-connected",
                                format!(
                                    "{}（标识：{remote}）已通过连接检测，随时可在文件浏览或跨云粘贴中使用。",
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
