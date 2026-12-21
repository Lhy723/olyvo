//! Software update settings page (SettingsView::updates_page).

use super::*;
use crate::services::update_service::UpdatePhase;

impl SettingsView {
    pub(super) fn updates_page(&self) -> SettingPage {
        let bridge = self.bridge.clone();
        let update_service = self.update_service.clone();
        let resets = SettingsPageReset::default();

        let get_service = update_service.clone();
        let set_service = update_service.clone();
        let set_bridge = bridge.clone();
        let auto_item = settings_switch_item(
            "settings-auto-update-check",
            "启动时自动检查更新",
            help::AUTO_UPDATE_CHECK,
            &["更新", "升级", "自动", "update", "upgrade"],
            move |cx| get_service.read(cx).auto_check,
            move |enabled, cx| {
                let callback = set_bridge
                    .read(cx)
                    .callbacks
                    .on_change_auto_update_check
                    .clone();
                callback(enabled, cx);
                if enabled {
                    set_service.update(cx, |service, cx| service.check_now(cx));
                }
            },
            Some(true),
            &resets,
        );

        let panel_service = update_service.clone();
        let panel_item = settings_panel_item(
            "settings-update-panel",
            help::UPDATE_PANEL,
            &["更新", "升级", "版本", "update", "upgrade", "version"],
            move |_window, cx| {
                let palette = Palette::current(cx);
                let (phase, current, supported, notice) = {
                    let service = panel_service.read(cx);
                    (
                        service.phase.clone(),
                        service.current_version,
                        service.install_supported,
                        service.last_notice.clone(),
                    )
                };

                let mut body = v_flex()
                .w_full()
                .gap_2p5()
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_sm()
                                .font_semibold()
                                .text_color(palette.text)
                                .child("Olyvo 桌面端"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.text_muted)
                                .font_features(tabular_figures())
                                .child(format!("当前版本 v{current}")),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child("更新清单使用内嵌公钥验证 RSA/SHA-256 签名；下载后再核对 SHA-256，只有验证通过才会暂存。安装会短暂替换 Olyvo.app 并重启，启动确认失败会自动恢复旧版本。"),
                );

                if let Some(notice) = &notice {
                    let text = match notice.outcome {
                        olyvo_update::NoticeOutcome::Installed => {
                            format!("已更新至 v{}。", notice.version)
                        }
                        olyvo_update::NoticeOutcome::RolledBack => {
                            format!(
                                "新版本没有通过启动确认，已自动恢复原版本。{}",
                                notice.message.clone().unwrap_or_default()
                            )
                        }
                        olyvo_update::NoticeOutcome::Failed => {
                            format!(
                                "上次更新安装未完成：{}",
                                notice.message.clone().unwrap_or_default()
                            )
                        }
                    };
                    body = body.child(match notice.outcome {
                        olyvo_update::NoticeOutcome::Installed => {
                            Alert::success("settings-update-installed", text).title("更新完成")
                        }
                        olyvo_update::NoticeOutcome::RolledBack => {
                            Alert::warning("settings-update-rolled-back", text)
                                .title("已恢复原版本")
                        }
                        olyvo_update::NoticeOutcome::Failed => {
                            Alert::error("settings-update-install-failed", text).title("更新未完成")
                        }
                    });
                }

                let mut actions = h_flex().w_full().flex_wrap().items_center().gap_2();
                match &phase {
                    UpdatePhase::Idle => {
                        body = body.child(
                            div()
                                .text_xs()
                                .text_color(palette.text_muted)
                                .child("尚未检查更新。"),
                        );
                    }
                    UpdatePhase::Checking => {
                        body = body.child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(Spinner::new().small())
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.text)
                                        .child("正在检查更新…"),
                                ),
                        );
                    }
                    UpdatePhase::UpToDate { latest } => {
                        body = body.child(
                            Alert::success(
                                "settings-update-latest",
                                format!("已是最新版本 v{latest}。"),
                            )
                            .title("检查完成"),
                        );
                    }
                    UpdatePhase::Available(update) => {
                        body = body.child(
                            Alert::info(
                                "settings-update-available",
                                format!(
                                    "新版本：v{} · 下载大小 {} · 当前设备 {}",
                                    update.version,
                                    human_bytes(update.target.size),
                                    update.target.target
                                ),
                            )
                            .title("发现新版本"),
                        );
                        if !update.notes.trim().is_empty() {
                            body = body.child(
                                div()
                                    .text_xs()
                                    .text_color(palette.text_muted)
                                    .child(update.notes.clone()),
                            );
                        }
                    }
                    UpdatePhase::Downloading {
                        update,
                        downloaded,
                        cancelling,
                    } => {
                        let percent = if update.target.size == 0 {
                            0
                        } else {
                            ((*downloaded).min(update.target.size) as u128 * 100
                                / update.target.size as u128) as u64
                        };
                        body = body.child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(Spinner::new().small())
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.text)
                                        .font_features(tabular_figures())
                                        .child(format!(
                                            "正在下载 v{} · {} / {} ({}%)",
                                            update.version,
                                            human_bytes(*downloaded),
                                            human_bytes(update.target.size),
                                            percent
                                        )),
                                ),
                        );
                        actions = actions.child(
                            Button::new("settings-update-cancel")
                                .ghost()
                                .small()
                                .label(if *cancelling {
                                    "正在取消…"
                                } else {
                                    "取消下载"
                                })
                                .disabled(*cancelling)
                                .on_click({
                                    let service = panel_service.clone();
                                    move |_, _, cx| {
                                        service
                                            .update(cx, |service, cx| service.cancel_download(cx));
                                    }
                                }),
                        );
                    }
                    UpdatePhase::Ready { update, .. } => {
                        body = body.child(
                            Alert::success(
                                "settings-update-ready",
                                format!(
                                    "v{} 已下载，摘要与签名校验通过。安装会退出并重新启动 Olyvo。",
                                    update.version
                                ),
                            )
                            .title("更新已就绪"),
                        );
                        actions = actions.child(
                            Button::new("settings-update-install")
                                .primary()
                                .small()
                                .label("安装并重启")
                                .on_click({
                                    let service = panel_service.clone();
                                    move |_, _, cx| {
                                        service.update(cx, |service, cx| service.install_ready(cx));
                                    }
                                }),
                        );
                    }
                    UpdatePhase::Failed(message) => {
                        body = body.child(
                            Alert::error("settings-update-error", message.clone())
                                .title("更新未完成"),
                        );
                    }
                    UpdatePhase::Installing { version } => {
                        body = body.child(
                            Alert::info(
                                "settings-update-installing",
                                format!("正在安装 v{version} 并重启，请稍候…"),
                            )
                            .title("安装中"),
                        );
                    }
                }

                if !supported {
                    body = body.child(
                    Alert::warning(
                        "settings-update-dev-build",
                        "当前不是从 Olyvo.app 启动，应用内安装已禁用（不会替换开发构建）。检查更新仍可使用。",
                    )
                    .title("开发构建"),
                );
                }

                if matches!(
                    phase,
                    UpdatePhase::Idle
                        | UpdatePhase::UpToDate { .. }
                        | UpdatePhase::Failed(_)
                        | UpdatePhase::Available(_)
                ) {
                    actions = actions.child(
                        Button::new("settings-update-check")
                            .small()
                            .icon(IconName::RefreshCw)
                            .label("检查更新")
                            .on_click({
                                let service = panel_service.clone();
                                move |_, _, cx| {
                                    service.update(cx, |service, cx| service.check_now(cx));
                                }
                            }),
                    );
                }
                if matches!(phase, UpdatePhase::Available(_)) {
                    actions = actions.child(
                        Button::new("settings-update-download")
                            .primary()
                            .small()
                            .label("下载更新")
                            .on_click({
                                let service = panel_service.clone();
                                move |_, _, cx| {
                                    service.update(cx, |service, cx| service.start_download(cx));
                                }
                            }),
                    );
                }
                body.child(actions).into_any_element()
            },
        );

        SettingPage::new("更新")
            .icon(IconName::RefreshCw)
            .header_style(&settings_page_hidden_header_style())
            .resettable(false)
            .default_open(true)
            .group(settings_page_scroll_header(
                "updates",
                "更新",
                "签名更新与自动检查",
                "settings-help-updates",
                "检查 GitHub 签名更新；开发构建只检查不安装。",
                &[
                    "启动时自动检查更新",
                    "更新",
                    "升级",
                    "自动",
                    "update",
                    "upgrade",
                    "版本",
                    "version",
                ],
                &resets,
            ))
            .group(styled_setting_group().title("自动检查").item(auto_item))
            .group(styled_setting_group().title("版本与安装").item(panel_item))
    }
}
