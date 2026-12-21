//! Software update settings page (SettingsView::updates_page).

use super::*;
use crate::services::update_service::{UpdatePhase, UpdateService};
use std::rc::Rc;

pub(crate) const UPDATE_DEV_BUILD_WARNING: &str =
    "当前不是从 Olyvo.app 启动，开发构建仅支持检查更新，下载与安装已禁用（不会替换当前程序）。";
pub(crate) const UPDATE_NOTES_TITLE: &str = "更新说明";
pub(crate) const UPDATE_NOTES_MAX_HEIGHT: f32 = 160.;
pub(crate) const UPDATE_PROGRESS_BAR_HEIGHT: f32 = 4.;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct UpdatePanelActions {
    pub check: bool,
    pub download: bool,
    pub cancel_download: bool,
    pub install: bool,
    pub confirm_install: bool,
    pub cancel_install: bool,
}

pub(crate) fn update_panel_actions(
    phase: &UpdatePhase,
    supported: bool,
    confirming_install: bool,
) -> UpdatePanelActions {
    let check = matches!(
        phase,
        UpdatePhase::Idle
            | UpdatePhase::UpToDate { .. }
            | UpdatePhase::Failed { .. }
            | UpdatePhase::Available(_)
    );
    let download = supported && matches!(phase, UpdatePhase::Available(_));
    let cancel_download = matches!(phase, UpdatePhase::Downloading { .. });
    let ready = matches!(phase, UpdatePhase::Ready { .. });
    let install = supported && ready && !confirming_install;
    let confirm_install = supported && ready && confirming_install;
    UpdatePanelActions {
        check,
        download,
        cancel_download,
        install,
        confirm_install,
        cancel_install: confirm_install,
    }
}

pub(crate) const fn update_dev_build_warning(supported: bool) -> Option<&'static str> {
    if supported {
        None
    } else {
        Some(UPDATE_DEV_BUILD_WARNING)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct UpdateDownloadProgress {
    pub fraction: f32,
    pub percent: u32,
}

pub(crate) fn update_download_progress(downloaded: u64, total: u64) -> UpdateDownloadProgress {
    if total == 0 {
        return UpdateDownloadProgress {
            fraction: 0.0,
            percent: 0,
        };
    }
    let clamped = downloaded.min(total);
    let fraction = (clamped as f64 / total as f64).clamp(0.0, 1.0) as f32;
    let percent = ((clamped as u128 * 100) / total as u128) as u32;
    UpdateDownloadProgress { fraction, percent }
}

pub(crate) fn install_confirmation_copy(version: &str, current_version: &str) -> (String, String) {
    (
        format!("确认安装 v{version} 并退出重启？"),
        format!(
            "Olyvo 将退出并重新启动以安装 v{version}（当前 v{current_version}）。安装会短暂替换 Olyvo.app；若新版本启动确认失败，会自动回滚恢复当前版本。"
        ),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AutoUpdateChangeSource {
    UserToggle,
    PageReset,
}

pub(crate) const fn auto_update_requests_check(
    enabled: bool,
    source: AutoUpdateChangeSource,
) -> bool {
    enabled && matches!(source, AutoUpdateChangeSource::UserToggle)
}

pub(crate) fn apply_auto_update_preference(
    bridge: &Entity<SettingsBridge>,
    service: &Entity<UpdateService>,
    enabled: bool,
    source: AutoUpdateChangeSource,
    cx: &mut App,
) {
    let callback = bridge
        .read(cx)
        .callbacks
        .on_change_auto_update_check
        .clone();
    callback(enabled, cx);
    if auto_update_requests_check(enabled, source) {
        service.update(cx, |service, cx| service.check_now(cx));
    }
}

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
                apply_auto_update_preference(
                    &set_bridge,
                    &set_service,
                    enabled,
                    AutoUpdateChangeSource::UserToggle,
                    cx,
                );
            },
            None,
            &resets,
        );

        // "恢复默认" restores the persisted preference without triggering a
        // network check, matching the behavior of every other settings page.
        let reset_service = update_service.clone();
        let reset_service_for_dirty = update_service.clone();
        let reset_bridge = bridge.clone();
        resets.register(
            Rc::new(move |cx: &App| !reset_service_for_dirty.read(cx).auto_check),
            Rc::new(move |_window: &mut Window, cx: &mut App| {
                apply_auto_update_preference(
                    &reset_bridge,
                    &reset_service,
                    true,
                    AutoUpdateChangeSource::PageReset,
                    cx,
                );
            }),
        );

        let panel_service = update_service.clone();
        let panel_bridge = bridge.clone();
        let panel_item = settings_panel_item(
            "settings-update-panel",
            help::UPDATE_PANEL,
            &["更新", "升级", "版本", "update", "upgrade", "version"],
            move |window, cx| {
                let palette = Palette::current(cx);
                let (phase, current, supported, notice, confirming_install, motion_pref) = {
                    let service = panel_service.read(cx);
                    (
                        service.phase.clone(),
                        service.current_version,
                        service.install_supported,
                        service.last_notice.clone(),
                        service.confirming_install,
                        panel_bridge.read(cx).motion_pref,
                    )
                };
                let actions = update_panel_actions(&phase, supported, confirming_install);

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

                let mut action_row = h_flex().w_full().flex_wrap().items_center().gap_2();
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
                                v_flex()
                                    .w_full()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_semibold()
                                            .text_color(palette.text)
                                            .child(UPDATE_NOTES_TITLE),
                                    )
                                    .child(
                                        div()
                                            .id("settings-update-notes-scroll")
                                            .w_full()
                                            .max_h(px(UPDATE_NOTES_MAX_HEIGHT))
                                            .overflow_y_scroll()
                                            .child(
                                                div()
                                                    .w_full()
                                                    .text_xs()
                                                    .line_height(relative(1.5))
                                                    .whitespace_normal()
                                                    .text_color(palette.text_muted)
                                                    .child(update.notes.clone()),
                                            ),
                                    ),
                            );
                        }
                    }
                    UpdatePhase::Downloading {
                        update,
                        downloaded,
                        cancelling,
                    } => {
                        let progress = update_download_progress(*downloaded, update.target.size);
                        let reduce_motion =
                            crate::motion::effective_reduce_motion(motion_pref, cx.reduce_motion());
                        let animated = transition(
                            ("settings-update-progress", "width"),
                            progress.fraction,
                            crate::motion::micro_transition(reduce_motion),
                            window,
                            cx,
                        );
                        body = body.child(
                            v_flex()
                                .w_full()
                                .gap_2()
                                .child(
                                    h_flex()
                                        .w_full()
                                        .items_center()
                                        .gap_2()
                                        .child(Spinner::new().small())
                                        .child(
                                            div()
                                                .min_w_0()
                                                .text_xs()
                                                .text_color(palette.text)
                                                .font_features(tabular_figures())
                                                .child(format!(
                                                    "正在下载 v{} · {} / {} ({}%)",
                                                    update.version,
                                                    human_bytes(*downloaded),
                                                    human_bytes(update.target.size),
                                                    progress.percent
                                                )),
                                        ),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .h(px(UPDATE_PROGRESS_BAR_HEIGHT))
                                        .rounded_full()
                                        .overflow_hidden()
                                        .bg(palette.skeleton_bg)
                                        .child(
                                            div()
                                                .h_full()
                                                .w(relative(animated.clamp(0.0, 1.0)))
                                                .bg(palette.accent),
                                        ),
                                ),
                        );
                        if actions.cancel_download {
                            action_row = action_row.child(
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
                                            service.update(cx, |service, cx| {
                                                service.cancel_download(cx)
                                            });
                                        }
                                    }),
                            );
                        }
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
                        if actions.confirm_install {
                            let (title, body_text) =
                                install_confirmation_copy(&update.version, current);
                            let service_confirm = panel_service.clone();
                            let service_cancel = panel_service.clone();
                            body = body.child(
                                notice_card(&palette, NoticeTone::Warning)
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_semibold()
                                            .text_color(palette.text)
                                            .child(title),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(palette.text_muted)
                                            .child(body_text),
                                    )
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .flex_wrap()
                                            .gap_2()
                                            .child(
                                                Button::new("settings-update-confirm-install")
                                                    .primary()
                                                    .small()
                                                    .label("确认安装并重启")
                                                    .accessibility_label(format!(
                                                        "确认安装 v{} 并重启",
                                                        update.version
                                                    ))
                                                    .on_click(move |_, _, cx| {
                                                        service_confirm
                                                            .update(cx, |service, cx| {
                                                                service.install_ready(cx)
                                                            });
                                                    }),
                                            )
                                            .child(
                                                Button::new("settings-update-cancel-install")
                                                    .ghost()
                                                    .small()
                                                    .label("取消")
                                                    .accessibility_label(format!(
                                                        "取消安装 v{}",
                                                        update.version
                                                    ))
                                                    .on_click(move |_, _, cx| {
                                                        service_cancel.update(cx, |service, cx| {
                                                            service.cancel_install_confirmation(cx)
                                                        });
                                                    }),
                                            ),
                                    ),
                            );
                        }
                    }
                    UpdatePhase::Failed { kind, message } => {
                        body = body.child(
                            Alert::error("settings-update-error", message.clone())
                                .title(kind.title()),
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

                if let Some(warning) = update_dev_build_warning(supported) {
                    body = body.child(
                        Alert::warning("settings-update-dev-build", warning).title("开发构建"),
                    );
                }

                if actions.check {
                    action_row = action_row.child(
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
                if actions.download {
                    action_row = action_row.child(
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
                if actions.install {
                    action_row = action_row.child(
                        Button::new("settings-update-install")
                            .primary()
                            .small()
                            .label("安装并重启")
                            .accessibility_label("安装并重启")
                            .on_click({
                                let service = panel_service.clone();
                                move |_, _, cx| {
                                    service.update(cx, |service, cx| {
                                        service.request_install_confirmation(cx)
                                    });
                                }
                            }),
                    );
                }
                body.child(action_row).into_any_element()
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
                "检查 GitHub 签名更新；开发构建仅支持检查更新，下载与安装已禁用。",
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

#[cfg(test)]
mod tests {
    // Explicit imports only: parent `gpui_kit::*` glob must not shadow `#[test]`.
    use super::{
        AutoUpdateChangeSource, UPDATE_DEV_BUILD_WARNING, UPDATE_NOTES_MAX_HEIGHT,
        UPDATE_NOTES_TITLE, UPDATE_PROGRESS_BAR_HEIGHT, auto_update_requests_check, help,
        install_confirmation_copy, update_dev_build_warning, update_download_progress,
        update_panel_actions,
    };
    use crate::services::update_service::{AvailableUpdate, UpdateFailureKind, UpdatePhase};
    use olyvo_update::UpdateTarget;
    use std::path::PathBuf;

    fn sample_update() -> AvailableUpdate {
        AvailableUpdate {
            version: "0.2.0".to_owned(),
            notes: "修复若干问题。".to_owned(),
            target: UpdateTarget {
                target: "aarch64-apple-darwin".to_owned(),
                url: "https://example.invalid/olyvo.zip".to_owned(),
                sha256: "0".repeat(64),
                size: 1000,
            },
        }
    }

    fn ready_phase() -> UpdatePhase {
        UpdatePhase::Ready {
            update: sample_update(),
            staged_bundle: PathBuf::from("/tmp/staging/Olyvo.app"),
            staging_root: PathBuf::from("/tmp/staging"),
        }
    }

    fn all_phases() -> Vec<UpdatePhase> {
        let update = sample_update();
        vec![
            UpdatePhase::Idle,
            UpdatePhase::Checking,
            UpdatePhase::UpToDate {
                latest: "0.2.0".to_owned(),
            },
            UpdatePhase::Available(update.clone()),
            UpdatePhase::Downloading {
                update: update.clone(),
                downloaded: 500,
                cancelling: false,
            },
            UpdatePhase::Ready {
                update,
                staged_bundle: PathBuf::from("/tmp/staging/Olyvo.app"),
                staging_root: PathBuf::from("/tmp/staging"),
            },
            UpdatePhase::Failed {
                kind: UpdateFailureKind::Check,
                message: "无法连接更新服务器。当前版本未改变。".to_owned(),
            },
            UpdatePhase::Failed {
                kind: UpdateFailureKind::Download,
                message: "下载更新包中断。当前版本未改变。".to_owned(),
            },
            UpdatePhase::Failed {
                kind: UpdateFailureKind::Install,
                message: "安装失败。当前版本未改变。".to_owned(),
            },
            UpdatePhase::Installing {
                version: "0.2.0".to_owned(),
            },
        ]
    }

    #[test]
    fn update_panel_actions_match_every_phase_and_supported_combination() {
        for phase in all_phases() {
            for supported in [true, false] {
                let actions = update_panel_actions(&phase, supported, false);
                match &phase {
                    UpdatePhase::Idle
                    | UpdatePhase::UpToDate { .. }
                    | UpdatePhase::Failed { .. } => {
                        assert!(actions.check, "check offered for {phase:?}");
                        assert!(!actions.download && !actions.install);
                        assert!(!actions.cancel_download);
                        assert!(!actions.confirm_install && !actions.cancel_install);
                    }
                    UpdatePhase::Checking | UpdatePhase::Installing { .. } => {
                        assert!(!actions.check && !actions.download && !actions.install);
                        assert!(!actions.cancel_download);
                        assert!(!actions.confirm_install && !actions.cancel_install);
                    }
                    UpdatePhase::Available(_) => {
                        assert!(actions.check);
                        assert_eq!(
                            actions.download, supported,
                            "download must follow supported for {phase:?}"
                        );
                        assert!(!actions.install && !actions.cancel_download);
                        assert!(!actions.confirm_install && !actions.cancel_install);
                    }
                    UpdatePhase::Downloading { .. } => {
                        assert!(actions.cancel_download);
                        assert!(!actions.check && !actions.download && !actions.install);
                        assert!(!actions.confirm_install && !actions.cancel_install);
                    }
                    UpdatePhase::Ready { .. } => {
                        assert_eq!(
                            actions.install, supported,
                            "install must follow supported for {phase:?}"
                        );
                        assert!(!actions.check && !actions.download && !actions.cancel_download);
                        assert!(!actions.confirm_install && !actions.cancel_install);
                    }
                }
                if !supported {
                    assert!(
                        !actions.download,
                        "dev build offered download for {phase:?}"
                    );
                    assert!(!actions.install, "dev build offered install for {phase:?}");
                    assert!(!actions.confirm_install && !actions.cancel_install);
                }
            }
        }
    }

    #[test]
    fn ready_install_requires_explicit_confirmation_and_support() {
        let ready = ready_phase();
        let armed = update_panel_actions(&ready, true, false);
        assert!(armed.install);
        assert!(!armed.confirm_install && !armed.cancel_install);

        let confirming = update_panel_actions(&ready, true, true);
        assert!(!confirming.install);
        assert!(confirming.confirm_install && confirming.cancel_install);

        let unsupported = update_panel_actions(&ready, false, true);
        assert!(!unsupported.install);
        assert!(!unsupported.confirm_install && !unsupported.cancel_install);
    }

    #[test]
    fn dev_build_warning_states_download_and_install_are_disabled() {
        assert_eq!(update_dev_build_warning(true), None);
        assert_eq!(
            update_dev_build_warning(false),
            Some(UPDATE_DEV_BUILD_WARNING)
        );
        assert!(UPDATE_DEV_BUILD_WARNING.contains("Olyvo.app"));
        assert!(UPDATE_DEV_BUILD_WARNING.contains("开发构建仅支持检查更新"));
        assert!(UPDATE_DEV_BUILD_WARNING.contains("下载与安装已禁用"));
        assert!(help::UPDATE_PANEL.contains("开发构建仅支持检查更新"));
        assert!(help::UPDATE_PANEL.contains("下载与安装已禁用"));
    }

    #[test]
    fn failure_titles_name_the_failed_operation() {
        assert_eq!(UpdateFailureKind::Check.title(), "检查更新失败");
        assert_eq!(UpdateFailureKind::Download.title(), "下载未完成");
        assert_eq!(UpdateFailureKind::Install.title(), "安装未完成");
        assert_ne!(
            UpdateFailureKind::Check.title(),
            UpdateFailureKind::Install.title()
        );
        assert_ne!(
            UpdateFailureKind::Download.title(),
            UpdateFailureKind::Install.title()
        );
    }

    #[test]
    fn download_progress_is_honest_and_clamped() {
        let unknown = update_download_progress(50, 0);
        assert_eq!(unknown.percent, 0);
        assert_eq!(unknown.fraction, 0.0);

        let half = update_download_progress(50, 100);
        assert_eq!(half.percent, 50);
        assert!((half.fraction - 0.5).abs() < 1e-6);

        let floor = update_download_progress(999, 1000);
        assert_eq!(floor.percent, 99);

        let overshoot = update_download_progress(150, 100);
        assert_eq!(overshoot.percent, 100);
        assert_eq!(overshoot.fraction, 1.0);
    }

    #[test]
    fn install_confirmation_names_version_and_rollback_behavior() {
        let (title, body) = install_confirmation_copy("0.2.0", "0.1.0");
        assert!(title.contains("0.2.0"));
        assert!(title.contains("退出") && title.contains("重启"));
        assert!(body.contains("0.2.0") && body.contains("0.1.0"));
        assert!(body.contains("退出") && body.contains("重新启动"));
        assert!(body.contains("Olyvo.app"));
        assert!(body.contains("回滚") && body.contains("恢复"));
    }

    #[test]
    fn page_reset_restores_preference_without_requesting_a_check() {
        assert!(!auto_update_requests_check(
            true,
            AutoUpdateChangeSource::PageReset
        ));
        assert!(!auto_update_requests_check(
            false,
            AutoUpdateChangeSource::PageReset
        ));
        assert!(auto_update_requests_check(
            true,
            AutoUpdateChangeSource::UserToggle
        ));
        assert!(!auto_update_requests_check(
            false,
            AutoUpdateChangeSource::UserToggle
        ));
    }

    #[test]
    fn update_notes_are_labeled_and_bounded() {
        assert_eq!(UPDATE_NOTES_TITLE, "更新说明");
        const { assert!(UPDATE_NOTES_MAX_HEIGHT > 0.0 && UPDATE_NOTES_MAX_HEIGHT <= 240.0) };
        const { assert!(UPDATE_PROGRESS_BAR_HEIGHT > 0.0 && UPDATE_PROGRESS_BAR_HEIGHT <= 8.0) };
    }
}
