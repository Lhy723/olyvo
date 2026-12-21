//! `索引` settings page (`SettingsView::index_and_privacy_page`).

use super::*;

impl SettingsView {
    pub(super) fn index_and_privacy_page(&self) -> SettingPage {
        let bridge = self.bridge.clone();
        let store = self.store.clone();
        let resets = SettingsPageReset::default();

        let s_idx_get = store.clone();
        let b_idx_set = bridge.clone();
        let global_switch_item = settings_switch_item(
            "settings-enable-index",
            "启用本机文件名索引（Cmd+K 快速搜索）",
            help::ENABLE_INDEX,
            &["索引", "搜索", "Cmd+K", "fts5", "index"],
            move |cx| s_idx_get.read(cx).state().index_snapshot().enabled,
            move |next, cx| {
                let s = b_idx_set.read(cx).store.clone();
                s.update(cx, |store, cx| {
                    if !next {
                        store.cancel_index_scan(cx);
                    }
                    store.set_indexing_enabled(next, cx);
                });
            },
            Some(false),
            &resets,
        );

        let auto_options = AutoIndexRefreshInterval::ALL
            .iter()
            .map(|interval| {
                (
                    SharedString::from(interval.key()),
                    SharedString::from(interval.label()),
                )
            })
            .collect();
        let b_auto_get = bridge.clone();
        let b_auto_set = bridge.clone();
        let auto_refresh_item = settings_dropdown_item(
            "settings-auto-index-refresh",
            "可选定时增量索引",
            help::AUTO_INDEX_REFRESH,
            &["定时", "增量", "刷新", "索引", "隐私", "auto"],
            auto_options,
            move |cx| SharedString::from(b_auto_get.read(cx).auto_index_refresh.key()),
            move |key, cx| {
                let Some(interval) = AutoIndexRefreshInterval::from_key(key.as_ref()) else {
                    return;
                };
                let cb = b_auto_set.update(cx, |b, cx| {
                    b.auto_index_refresh = interval;
                    cx.notify();
                    b.callbacks.on_change_auto_index.clone()
                });
                cb(interval, cx);
            },
            Some("off"),
            &resets,
        );

        let b_status = bridge.clone();
        let index_status_item = settings_panel_item(
            "settings-index-status",
            help::INDEX_STATUS,
            &[
                "扫描",
                "整理",
                "压缩",
                "VACUUM",
                "清除索引",
                "删除",
                "状态",
                "scan",
                "compact",
                "clear",
            ],
            move |_window, cx| {
                let palette = Palette::current(cx);
                let confirming = b_status.read(cx).confirming_clear_index;
                let compacting = b_status.read(cx).compacting_index;
                let (snapshot, phase, scanning, last_scan, index_failure) = {
                    let s = b_status.read(cx).store.clone();
                    let st = s.read(cx).state();
                    (
                        st.index_snapshot().clone(),
                        st.index_phase(),
                        st.scanning().cloned(),
                        st.last_scan()
                            .map(|(remote, outcome)| (remote.to_owned(), outcome)),
                        st.index_failure(),
                    )
                };

                let mut panel = v_flex().w_full().gap_2p5();

                if let Some((action, failure)) = index_failure {
                    let b_dismiss = b_status.clone();
                    panel = panel.child(empty_or_error_panel(
                        "settings-index-failure",
                        "索引操作未成功",
                        SharedString::from(action.message(failure)),
                        None,
                        Some(
                            Button::new("settings-index-failure-dismiss")
                                .ghost()
                                .small()
                                .label("知道了")
                                .on_click(move |_, _, cx| {
                                    let s = b_dismiss.read(cx).store.clone();
                                    s.update(cx, |st, cx| {
                                        st.dispatch(Command::DismissIndexFailure, cx);
                                    });
                                })
                                .into_any_element(),
                        ),
                        &palette,
                    ));
                }

                let auto_refresh = b_status.read(cx).auto_index_refresh;
                let summary_text = format!(
                    "当前状态：{} · 已收录 {} 个文件 · {} 个云盘已开启索引 · 定时刷新：{}",
                    phase.label(),
                    snapshot.entries,
                    snapshot.enabled_count(),
                    auto_refresh.label()
                );

                let can_scan = snapshot.enabled
                    && snapshot.enabled_count() > 0
                    && scanning.is_none()
                    && !compacting;
                let can_compact =
                    snapshot.available && scanning.is_none() && !compacting && !confirming;
                let b_scan = b_status.clone();
                let b_compact = b_status.clone();
                let b_ask_clear = b_status.clone();

                panel = panel.child(
                    h_flex()
                        .w_full()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(
                            div()
                                .text_xs()
                                .font_features(tabular_figures())
                                .text_color(palette.text)
                                .child(summary_text),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    Button::new("settings-index-start-scan")
                                        .primary()
                                        .small()
                                        .icon(IconName::RefreshCw)
                                        .label("立即扫描已启用账号")
                                        .disabled(!can_scan)
                                        .on_click(move |_, _, cx| {
                                            let s = b_scan.read(cx).store.clone();
                                            s.update(cx, |st, cx| st.start_index_scan(cx));
                                        }),
                                )
                                .child(
                                    Button::new("settings-index-compact")
                                        .ghost()
                                        .small()
                                        .icon(IconName::HardDrive)
                                        .label(if compacting {
                                            "正在整理索引库…"
                                        } else {
                                            "整理并压缩索引库"
                                        })
                                        .disabled(!can_compact)
                                        .on_click(move |_, _, cx| {
                                            SettingsBridge::start_index_compaction(
                                                b_compact.clone(),
                                                cx,
                                            );
                                        }),
                                )
                                .child(
                                    Button::new("settings-index-ask-clear")
                                        .ghost()
                                        .small()
                                        .icon(IconName::Trash)
                                        .label("清除本地索引库…")
                                        .disabled(compacting)
                                        .on_click(move |_, _, cx| {
                                            b_ask_clear.update(cx, |b, cx| {
                                                b.confirming_clear_index = true;
                                                cx.notify();
                                            });
                                        }),
                                ),
                        ),
                );

                if let Some(scan) = &scanning {
                    let b_cancel = b_status.clone();
                    panel = panel.child(
                        record_row_card(&palette, SPACE_SM)
                            .justify_between()
                            .child(
                                h_flex()
                                    .min_w_0()
                                    .items_center()
                                    .gap_2()
                                    .child(Spinner::new().small())
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .font_features(tabular_figures())
                                            .text_xs()
                                            .text_color(palette.text)
                                            .child(format!(
                                                "正在扫描 {}（已读取 {} 个文件）…",
                                                scan.remote, scan.entries
                                            )),
                                    ),
                            )
                            .child(
                                Button::new("settings-index-cancel-scan")
                                    .small()
                                    .danger()
                                    .icon(IconName::X)
                                    .label("停止扫描")
                                    .on_click(move |_, _, cx| {
                                        let s = b_cancel.read(cx).store.clone();
                                        s.update(cx, |st, cx| st.cancel_index_scan(cx));
                                    }),
                            ),
                    );
                } else if let Some((remote, outcome)) = &last_scan {
                    let detail = outcome
                        .failure_message()
                        .map(|msg| format!(" · {msg}"))
                        .unwrap_or_default();
                    panel = panel.child(
                        div()
                            .font_features(tabular_figures())
                            .text_xs()
                            .text_color(if outcome.is_complete() {
                                palette.text_muted
                            } else {
                                palette.amber
                            })
                            .child(format!("最近扫描：{remote} · {}{detail}", outcome.label())),
                    );
                }

                if snapshot.any_stale() {
                    panel = panel.child(
                        Alert::warning(
                            "settings-index-stale",
                            "部分云盘的索引已超过 7 天未完整更新，建议点击「立即扫描」刷新快照。",
                        )
                        .title("索引已过时"),
                    );
                }

                if confirming {
                    let b_confirm = b_status.clone();
                    let b_abort = b_status.clone();
                    panel = panel.child(
                    notice_card(&palette, NoticeTone::Danger)
                        .child(
                            div()
                                .text_xs()
                                .font_semibold()
                                .text_color(palette.text)
                                .child("确认物理删除本机索引数据库？"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.text_muted)
                                .child("这将停止当前扫描、关闭索引并物理删除本机 SQLite 索引库（含 DB / WAL / SHM 文件）。云端账号中的任何文件都不会被修改或删除。"),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    Button::new("settings-index-confirm-clear")
                                        .small()
                                        .danger()
                                        .icon(IconName::Trash)
                                        .label("确认物理删除索引")
                                        .on_click(move |_, _, cx| {
                                            let s = b_confirm.update(cx, |b, cx| {
                                                b.confirming_clear_index = false;
                                                cx.notify();
                                                b.store.clone()
                                            });
                                            s.update(cx, |st, cx| {
                                                st.cancel_index_scan(cx);
                                                st.clear_index(cx);
                                            });
                                        }),
                                )
                                .child(
                                    Button::new("settings-index-cancel-clear")
                                        .ghost()
                                        .small()
                                        .label("取消")
                                        .on_click(move |_, _, cx| {
                                            b_abort.update(cx, |b, cx| {
                                                b.confirming_clear_index = false;
                                                cx.notify();
                                            });
                                        }),
                                ),
                        ),
                );
                }

                panel.into_any_element()
            },
        );

        let b_accounts = bridge;
        let per_account_item = settings_panel_item(
            "settings-index-accounts",
            help::INDEX_ACCOUNTS,
            &["账号", "云盘", "范围", "per-account"],
            move |_window, cx| {
                let palette = Palette::current(cx);
                let (snapshot, scanning, sidebar_remotes) = {
                    let s = b_accounts.read(cx).store.clone();
                    let st = s.read(cx).state();
                    (
                        st.index_snapshot().clone(),
                        st.scanning().cloned(),
                        st.sidebar_remotes(),
                    )
                };

                let mut list = v_flex().w_full().gap_2();
                if sidebar_remotes.is_empty() {
                    list = list.child(inline_empty_state(
                        "尚未配置任何云盘；在「云盘管理」中连接云盘后，可在此按账号独立开关索引。",
                        &palette,
                    ));
                } else {
                    for remote in &sidebar_remotes {
                        let raw_name = remote.raw_name.clone();
                        let account = snapshot.account_or_default(&raw_name);
                        let account_enabled = account.enabled;
                        let allow_toggle = snapshot.enabled && scanning.is_none();
                        let toggle_raw = raw_name.clone();
                        let b_row = b_accounts.clone();

                        list = list.child(
                            record_row_card(&palette, SPACE_MD)
                                .justify_between()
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
                                                    Icon::new(IconName::Cloud).small().text_color(
                                                        if account_enabled {
                                                            palette.accent_text
                                                        } else {
                                                            palette.text_subtle
                                                        },
                                                    ),
                                                )
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .truncate()
                                                        .text_size(px(13.))
                                                        .font_medium()
                                                        .text_color(palette.text)
                                                        .child(SharedString::from(
                                                            remote.display_name.clone(),
                                                        )),
                                                )
                                                .when(
                                                    remote.display_name != remote.raw_name,
                                                    |row| {
                                                        row.child(
                                                            div()
                                                                .text_xs()
                                                                .text_color(palette.text_subtle)
                                                                .child(format!(
                                                                    "({})",
                                                                    remote.raw_name
                                                                )),
                                                        )
                                                    },
                                                ),
                                        )
                                        .child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .font_features(tabular_figures())
                                                .text_xs()
                                                .text_color(palette.text_muted)
                                                .child(SharedString::from(account.detail_label())),
                                        ),
                                )
                                .child(
                                    Switch::new(SharedString::from(format!(
                                        "settings-account-index-{raw_name}"
                                    )))
                                    .checked(account_enabled)
                                    .disabled(!allow_toggle)
                                    .on_click(
                                        move |next: &bool, _, cx| {
                                            let next = *next;
                                            let target = toggle_raw.clone();
                                            let s = b_row.read(cx).store.clone();
                                            s.update(cx, |store, cx| {
                                                store.set_account_indexing(
                                                    target.clone(),
                                                    next,
                                                    cx,
                                                );
                                                store.dispatch(
                                                    Command::Accounts(
                                                        AccountsCommand::SetIndexing {
                                                            remote: target,
                                                            enabled: next,
                                                        },
                                                    ),
                                                    cx,
                                                );
                                            });
                                        },
                                    ),
                                ),
                        );
                    }
                }
                list.into_any_element()
            },
        );

        let privacy_item = settings_panel_item(
            "settings-index-privacy",
            help::INDEX_PRIVACY,
            &["隐私", "0700", "0600", "FTS5", "privacy"],
            |_window, cx| {
                let palette = Palette::current(cx);
                record_card(&palette, SPACE_MD, px(0.))
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child(INDEX_PRIVACY_SUMMARY)
                    .into_any_element()
            },
        );

        SettingPage::new("索引")
            .icon(IconName::Database)
            .header_style(&settings_page_hidden_header_style())
            .resettable(false)
            .default_open(true)
            .group(settings_page_scroll_header(
                "indexing",
                "索引",
                "本机文件名索引与隐私范围",
                "settings-help-indexing",
                "索引默认关闭；开启后只扫描本机文件名，可按云盘限定范围，并支持清理与压缩。",
                &[
                    "启用本机文件名索引（Cmd+K 快速搜索）",
                    "索引",
                    "搜索",
                    "Cmd+K",
                    "fts5",
                    "index",
                    "可选定时增量索引",
                    "定时",
                    "增量",
                    "刷新",
                    "隐私",
                    "auto",
                    "扫描",
                    "整理",
                    "压缩",
                    "VACUUM",
                    "清除索引",
                    "删除",
                    "状态",
                    "scan",
                    "compact",
                    "clear",
                    "账号",
                    "云盘",
                    "范围",
                    "per-account",
                    "0700",
                    "0600",
                    "FTS5",
                    "privacy",
                ],
                &resets,
            ))
            .group(
                styled_setting_group()
                    .title("索引")
                    .item(global_switch_item)
                    .item(auto_refresh_item)
                    .item(index_status_item),
            )
            .group(styled_setting_group().title("云盘").item(per_account_item))
            .group(styled_setting_group().title("隐私").item(privacy_item))
    }
}
