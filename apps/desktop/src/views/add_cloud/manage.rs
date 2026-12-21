//! Configured remotes tab: rename, re-authorize and rollback.

use super::*;

pub(crate) const PROXY_LABEL: &str = "使用代理";
pub(crate) const PROXY_TOOLTIP: &str = "为此云盘单独启用或关闭代理";

pub(crate) fn proxy_switch_accessibility_label(display_name: &str) -> String {
    format!("{PROXY_TOOLTIP}：{display_name}")
}

/// Which icon a connected-cloud row shows before its display name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RemoteRowIconSource {
    Backend,
    CloudFallback,
    FolderFallback,
}

/// Resolves the backend of a connected-cloud row. Managed and imported rows
/// carry it on `remote.backend`; an app-owned row falls back to the
/// `remotes_meta` entry when the snapshot has no backend yet.
pub(crate) fn remote_row_backend(
    remote: &SidebarRemote,
    app_owned_meta: &BTreeMap<String, RemoteMeta>,
) -> Option<String> {
    if let Some(backend) = remote
        .backend
        .as_deref()
        .map(str::trim)
        .filter(|backend| !backend.is_empty())
    {
        return Some(backend.to_owned());
    }
    if matches!(remote.source, RemoteSource::AppOwned) {
        let short_name = remote
            .raw_name
            .strip_prefix("app/")
            .unwrap_or(&remote.raw_name);
        return app_owned_meta
            .get(short_name)
            .map(|meta| meta.backend.trim().to_owned())
            .filter(|backend| !backend.is_empty());
    }
    None
}

pub(crate) fn remote_row_icon_source(
    remote: &SidebarRemote,
    app_owned_meta: &BTreeMap<String, RemoteMeta>,
) -> RemoteRowIconSource {
    if remote_row_backend(remote, app_owned_meta)
        .is_some_and(|backend| crate::views::provider_icons::backend_icon(&backend).is_some())
    {
        return RemoteRowIconSource::Backend;
    }
    match remote.source {
        RemoteSource::ManagedOAuth | RemoteSource::AppOwned => RemoteRowIconSource::CloudFallback,
        RemoteSource::Imported => RemoteRowIconSource::FolderFallback,
    }
}

pub(crate) fn remote_row_icon(
    remote: &SidebarRemote,
    app_owned_meta: &BTreeMap<String, RemoteMeta>,
    palette: &Palette,
) -> Icon {
    match remote_row_icon_source(remote, app_owned_meta) {
        RemoteRowIconSource::Backend => remote_row_backend(remote, app_owned_meta)
            .and_then(|backend| crate::views::provider_icons::backend_icon(&backend))
            .unwrap_or_else(|| Icon::new(IconName::Cloud).text_color(palette.text_muted)),
        RemoteRowIconSource::CloudFallback => {
            Icon::new(IconName::Cloud).text_color(palette.text_muted)
        }
        RemoteRowIconSource::FolderFallback => {
            Icon::new(IconName::Folder).text_color(palette.text_muted)
        }
    }
}

impl AddCloudView {
    pub(super) fn render_connected_and_rollback_tab(
        &self,
        state: &SessionState,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let remotes = state.sidebar_remotes();
        let accounts = state.accounts();
        let sink = &state.config().sink;

        let intro = v_flex()
            .w_full()
            .gap_1()
            .child(
                div()
                    .text_size(px(17.))
                    .font_semibold()
                    .text_color(palette.text)
                    .child("管理已连接云盘"),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(palette.text_muted)
                    .child("查看连接状态、重新授权、重命名，或在需要时恢复 Olyvo 的云盘配置。"),
            );
        let mut body = v_flex().w_full().gap_3().child(intro);

        if let Some(disconnect_note) = &accounts.last_disconnect {
            body = body.child(
                Alert::info(
                    "connected-last-disconnect",
                    SharedString::from(disconnect_note.clone()),
                )
                .title("OAuth 账号已断开"),
            );
        }
        if let Some(failure) = sink.failure() {
            body = body.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_2()
                    .child(
                        div().flex_1().min_w_0().child(
                            Alert::error("connected-sink-failure", failure.message())
                                .title("Olyvo 云盘配置操作未成功"),
                        ),
                    )
                    .child(
                        Button::new("connected-sink-failure-dismiss")
                            .ghost()
                            .small()
                            .label("知道了")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dispatch_config(ConfigCommand::DismissSinkNotice, cx);
                            })),
                    ),
            );
        } else if let Some(success) = sink.success() {
            let msg = if success.is_empty() {
                "Olyvo 云盘配置操作已完成。".to_owned()
            } else {
                format!("Olyvo 云盘配置操作已完成：{success}")
            };
            body = body.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Alert::success("connected-sink-success", msg).title("操作成功")),
                    )
                    .child(
                        Button::new("connected-sink-success-dismiss")
                            .ghost()
                            .small()
                            .label("知道了")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dispatch_config(ConfigCommand::DismissSinkNotice, cx);
                            })),
                    ),
            );
        }

        // Remotes list
        let mut list_card = v_flex()
            .w_full()
            .gap_2()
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
                            .text_size(px(13.))
                            .font_semibold()
                            .text_color(palette.text)
                            .child(format!("已配置云盘（{}）", remotes.len())),
                    )
                    .child(
                        Button::new("connected-refresh-all")
                            .ghost()
                            .small()
                            .icon(IconName::RefreshCw)
                            .tooltip("全部重新检测")
                            .accessibility_label("全部重新检测")
                            .disabled(self.store.read(cx).health_check_running())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.store.update(cx, |store, cx| {
                                    store.dispatch(Command::HealthCheckAll, cx);
                                });
                            })),
                    ),
            );

        if remotes.is_empty() {
            list_card = list_card.child(inline_empty_state(
                "还没有任何已配置的云盘。请在「添加云盘」或「全部协议」中添加，或在本机 rclone 中配置后刷新。",
                palette,
            ));
        } else {
            for remote in &remotes {
                list_card = list_card.child(self.render_remote_row(remote, state, palette, cx));
            }
        }

        if let Some(pending_delete) = sink.pending_delete() {
            let pending_delete = pending_delete.to_owned();
            list_card = list_card.child(
                notice_card(palette, NoticeTone::Danger)
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(palette.text)
                            .child(format!("确认从 Olyvo 云盘配置删除「{pending_delete}」？")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child("删除前会自动生成备份；只会从 Olyvo 的云盘配置中移除该云盘，不会删除云端文件，也不会修改你个人 rclone 的配置。"),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("connected-delete-confirm")
                                    .small()
                                    .danger()
                                    .label("确认删除")
                                    .disabled(sink.is_writing())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.dispatch_config(ConfigCommand::DeleteRemote, cx);
                                    })),
                            )
                            .child(
                                Button::new("connected-delete-cancel")
                                    .ghost()
                                    .small()
                                    .label("取消")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.dispatch_config(
                                            ConfigCommand::CancelDeleteRemote,
                                            cx,
                                        );
                                    })),
                            ),
                    ),
            );
        }

        body = body.child(list_card);

        // App-owned config rollback card (`RollbackState`)
        let rollback_available = sink.rollback_available();
        let rollback_reason = sink.rollback_reason();
        let rollback_status_text = if rollback_available {
            "检测到上次修改前自动保存的备份。确认恢复会把 Olyvo 的云盘配置还原到最近一次修改前的状态。"
        } else {
            rollback_reason
                .unwrap_or("暂无可恢复的备份（仅在写入或删除 Olyvo 云盘配置前自动生成）。")
        };

        let mut rollback_card = compact_section_card(palette, SPACE_MD, SPACE_SM)
            .child(
                div()
                    .text_size(px(13.))
                    .font_semibold()
                    .text_color(palette.text)
                    .child("配置备份与恢复"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(if rollback_reason.is_some() {
                        palette.amber
                    } else {
                        palette.text_muted
                    })
                    .child(rollback_status_text),
            )
            .child(
                h_flex().gap_2().child(
                    Button::new("connected-rollback-ask")
                        .small()
                        .label("从备份恢复…")
                        .disabled(!rollback_available || sink.is_writing())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dispatch_config(ConfigCommand::AskRollback, cx);
                        })),
                ),
            );

        if sink.pending_rollback() {
            rollback_card = rollback_card.child(
                notice_card(palette, NoticeTone::Warning)
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(palette.text)
                            .child("确认用最新备份覆盖当前的 Olyvo 云盘配置？"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child("此操作仅还原 Olyvo 的云盘配置，不会修改你个人 rclone 的配置或任何云端数据。"),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("connected-rollback-confirm")
                                    .primary()
                                    .small()
                                    .label("确认恢复")
                                    .disabled(sink.is_writing())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.dispatch_config(ConfigCommand::ConfirmRollback, cx);
                                    })),
                            )
                            .child(
                                Button::new("connected-rollback-cancel")
                                    .ghost()
                                    .small()
                                    .label("取消")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.dispatch_config(ConfigCommand::CancelRollback, cx);
                                    })),
                            ),
                    ),
            );
        }

        body.child(rollback_card).into_any_element()
    }

    fn render_remote_row(
        &self,
        remote: &SidebarRemote,
        state: &SessionState,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let managed = state
            .accounts()
            .accounts
            .iter()
            .find(|a| a.remote == remote.raw_name);
        let needs_reauth = managed.is_some_and(|a| a.needs_reauth);

        let (probe_label, probe_tone) = match remote.probe_status {
            ProbeStatus::Connected => ("已连接", BadgeTone::Success),
            ProbeStatus::Failed => (
                if needs_reauth {
                    "需要重新授权"
                } else {
                    "连接失败"
                },
                BadgeTone::Danger,
            ),
            ProbeStatus::Unprobed => ("未检测", BadgeTone::Neutral),
        };

        let source_label = match remote.source {
            RemoteSource::ManagedOAuth => "OAuth 登录",
            RemoteSource::AppOwned => "Olyvo 配置",
            RemoteSource::Imported => "已导入 rclone 云盘（只读）",
        };

        let browse_raw = remote.raw_name.clone();
        let row_id = remote.raw_name.clone();

        let mut actions = h_flex().flex_shrink_0().items_center().gap_1p5().child(
            Button::new(SharedString::from(format!("connected-browse-{row_id}")))
                .ghost()
                .small()
                .icon(IconName::FolderOpen)
                .tooltip("浏览")
                .accessibility_label(format!("浏览 {}", remote.display_name))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.clear_sensitive_transient_state();
                    this.store.update(cx, |store, cx| {
                        store.dispatch(Command::SelectAccount(browse_raw.clone()), cx);
                    });
                })),
        );

        match remote.source {
            RemoteSource::ManagedOAuth => {
                let reauth_remote = remote.raw_name.clone();
                let reauth_account_id = managed.map(|a| a.account_id.clone()).unwrap_or_default();
                let disconnect_remote = remote.raw_name.clone();
                actions = actions
                    .child(
                        Button::new(SharedString::from(format!("connected-reauth-{row_id}")))
                            .ghost()
                            .small()
                            .icon(IconName::KeyRound)
                            .tooltip("重新授权")
                            .accessibility_label(format!("重新授权 {}", remote.display_name))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.dispatch_accounts(
                                    AccountsCommand::Reauth {
                                        remote: reauth_remote.clone(),
                                        account_id: reauth_account_id.clone(),
                                    },
                                    cx,
                                );
                                this.active_tab = AddCloudTab::QuickOAuth;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("connected-disconnect-{row_id}")))
                            .ghost()
                            .small()
                            .label("断开")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.dispatch_accounts(
                                    AccountsCommand::Disconnect {
                                        remote: disconnect_remote.clone(),
                                    },
                                    cx,
                                );
                            })),
                    );
            }
            RemoteSource::AppOwned => {
                let short_name = remote
                    .raw_name
                    .strip_prefix("app/")
                    .unwrap_or(&remote.raw_name)
                    .to_owned();
                let backend_for_label = state
                    .app_owned_meta()
                    .get(&short_name)
                    .map(|m| m.backend.clone())
                    .or_else(|| remote.backend.clone())
                    .unwrap_or_else(|| "custom".to_owned());
                let current_label = state
                    .app_owned_meta()
                    .get(&short_name)
                    .and_then(|m| m.label.clone())
                    .unwrap_or_default();
                let rename_remote = short_name.clone();
                let rename_backend = backend_for_label.clone();
                let rename_prefill = current_label.clone();
                actions = actions.child(
                    Button::new(SharedString::from(format!("connected-rename-{row_id}")))
                        .ghost()
                        .small()
                        .icon(IconName::Pencil)
                        .tooltip("改名")
                        .accessibility_label(format!("改名 {}", remote.display_name))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.editing_label_remote =
                                Some((rename_remote.clone(), rename_backend.clone()));
                            this.editing_label_value = rename_prefill.clone();
                            this.editing_label_input.update(cx, |input, cx| {
                                input.set_value(&rename_prefill, window, cx);
                            });
                            cx.notify();
                        })),
                );
                if let Some(backend) = remote
                    .backend
                    .as_deref()
                    .filter(|b| provider_for_oauth_backend(b).is_some())
                {
                    let reauth_backend = backend.to_owned();
                    let reauth_remote = short_name.clone();
                    actions = actions.child(
                        Button::new(SharedString::from(format!("connected-reauth-{row_id}")))
                            .ghost()
                            .small()
                            .icon(IconName::KeyRound)
                            .tooltip("重新授权")
                            .accessibility_label(format!("重新授权 {}", remote.display_name))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.dispatch_config(
                                    ConfigCommand::BeginQuickOAuthReauth {
                                        backend: reauth_backend.clone(),
                                        remote: reauth_remote.clone(),
                                    },
                                    cx,
                                );
                                this.set_tab(AddCloudTab::QuickOAuth, cx);
                            })),
                    );
                }
                actions = actions.child(
                    Button::new(SharedString::from(format!("connected-delete-{row_id}")))
                        .ghost()
                        .small()
                        .icon(IconName::Trash)
                        .tooltip("删除")
                        .accessibility_label(format!("删除 {}", remote.display_name))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.dispatch_config(
                                ConfigCommand::AskDeleteRemote(short_name.clone()),
                                cx,
                            );
                        })),
                );
            }
            RemoteSource::Imported => {}
        }

        let editing_target = if remote.is_app_owned {
            let short_name = remote
                .raw_name
                .strip_prefix("app/")
                .unwrap_or(&remote.raw_name);
            self.editing_label_remote
                .as_ref()
                .filter(|(r, _)| r == short_name)
                .cloned()
        } else {
            None
        };

        let subtitle = match &remote.backend {
            Some(backend) => format!("{source_label} · {backend} · {}", remote.raw_name),
            None => format!("{source_label} · {}", remote.raw_name),
        };

        let row_icon = remote_row_icon(remote, state.app_owned_meta(), palette);
        let proxy_checked = crate::infra::proxy::remote_uses_proxy(&remote.raw_name);
        let proxy_disabled =
            crate::infra::proxy::load_proxy_prefs().mode == crate::infra::proxy::ProxyMode::Direct;
        let proxy_key = remote.raw_name.clone();
        let mut card = record_card(palette, SPACE_SM, SPACE_SM).child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(
                            h_flex()
                                .w_full()
                                .min_w_0()
                                .items_center()
                                .gap_2()
                                .child(row_icon.with_size(px(16.)).flex_shrink_0())
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(13.))
                                        .font_semibold()
                                        .text_color(palette.text)
                                        .child(SharedString::from(remote.display_name.clone())),
                                )
                                .child(
                                    status_badge(probe_label, probe_tone, cx)
                                        .flex_shrink_0()
                                        .font_medium(),
                                )
                                .child(
                                    h_flex()
                                        .flex_shrink_0()
                                        .items_center()
                                        .gap_1p5()
                                        .text_xs()
                                        .text_color(palette.text_muted)
                                        .child(PROXY_LABEL)
                                        .child(
                                            Switch::new(SharedString::from(format!(
                                                "connected-proxy-{row_id}"
                                            )))
                                            .checked(proxy_checked)
                                            .disabled(proxy_disabled)
                                            .small()
                                            .tooltip(PROXY_TOOLTIP)
                                            .accessibility_label(SharedString::from(
                                                proxy_switch_accessibility_label(
                                                    &remote.display_name,
                                                ),
                                            ))
                                            .on_click(move |next: &bool, _, cx| {
                                                let _ = crate::infra::proxy::set_remote_use_proxy(
                                                    &proxy_key, *next,
                                                );
                                                cx.refresh_windows();
                                            }),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(palette.text_muted)
                                .child(subtitle),
                        ),
                )
                .child(actions),
        );

        if let Some((edit_remote, edit_backend)) = editing_target {
            let parsed_label = validate_friendly_label(&self.editing_label_value);
            let error_msg = parsed_label.as_ref().err().cloned();
            let valid_label = parsed_label.ok();
            let save_disabled = valid_label.is_none();
            card =
                card.child(
                    v_flex()
                        .w_full()
                        .gap_1p5()
                        .pt_2()
                        .border_t_1()
                        .border_color(palette.border)
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .gap_2()
                                .child(
                                    div().flex_1().min_w_0().child(
                                        Input::new(&self.editing_label_input)
                                            .small()
                                            .cleanable(true),
                                    ),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "connected-rename-save-{row_id}"
                                    )))
                                    .primary()
                                    .small()
                                    .disabled(save_disabled)
                                    .label("保存")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(label) = valid_label.clone() {
                                            this.editing_label_remote = None;
                                            this.dispatch_config(
                                                ConfigCommand::UpdateRemoteLabel {
                                                    remote: edit_remote.clone(),
                                                    backend: edit_backend.clone(),
                                                    label,
                                                },
                                                cx,
                                            );
                                        }
                                    })),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "connected-rename-cancel-{row_id}"
                                    )))
                                    .ghost()
                                    .small()
                                    .label("取消")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.editing_label_remote = None;
                                        cx.notify();
                                    })),
                                ),
                        )
                        .when_some(error_msg, |col, msg| {
                            col.child(div().text_xs().text_color(palette.danger).child(msg))
                        }),
                );
        }

        card
    }
}
