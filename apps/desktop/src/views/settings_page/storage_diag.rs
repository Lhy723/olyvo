//! `存储配置与诊断` settings page (`SettingsView::storage_and_diagnostics_page`).

use super::*;

impl SettingsView {
    pub(super) fn storage_and_diagnostics_page(&self) -> SettingPage {
        let bridge = self.bridge.clone();

        let b_cache = bridge.clone();
        let cache_item = SettingItem::render(move |_options, _window, cx| {
            let palette = Palette::current(cx);
            let (scan, scanning, deleting, confirming, outcome) = {
                let b = b_cache.read(cx);
                (
                    b.temp_scan.clone(),
                    b.temp_scanning,
                    b.temp_deleting,
                    b.confirming_temp_delete,
                    b.last_delete_outcome.clone(),
                )
            };

            let b_scan_btn = b_cache.clone();
            let b_ask_del = b_cache.clone();
            let b_confirm_del = b_cache.clone();
            let b_cancel_del = b_cache.clone();

            let mut box_ui = v_flex()
                .w_full()
                .gap_2p5()
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child("使用「下载查看」功能时，文件保存在系统临时目录的私有 olyvo-download-* 子目录中。此处仅扫描该前缀目录并自动跳过正在进行下载的进程，绝不触碰系统其他临时文件或任何云端数据。"),
                )
                .child(
                    h_flex()
                        .w_full()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(
                            Button::new("settings-temp-scan")
                                .small()
                                .icon(IconName::RefreshCw)
                                .label(if scanning { "正在扫描…" } else { "扫描可清理缓存" })
                                .accessibility_label(if scanning {
                                    "正在扫描…"
                                } else {
                                    "扫描可清理缓存"
                                })
                                .disabled(scanning || deleting)
                                .on_click(move |_, _, cx| {
                                    SettingsBridge::start_temp_scan(b_scan_btn.clone(), cx);
                                }),
                        )
                        .when_some(scan.as_ref().filter(|s| !s.reclaimable.is_empty()), |row, report| {
                            let label = format!(
                                "清理可回收缓存（{}）",
                                human_bytes(report.total_bytes)
                            );
                            row.child(
                                Button::new("settings-temp-ask-delete")
                                    .ghost()
                                    .small()
                                    .icon(IconName::Trash)
                                    .accessibility_label(label.clone())
                                    .label(label)
                                    .disabled(scanning || deleting)
                                    .on_click(move |_, _, cx| {
                                        b_ask_del.update(cx, |b, cx| {
                                            b.confirming_temp_delete = true;
                                            cx.notify();
                                        });
                                    }),
                            )
                        }),
                );

            if let Some(report) = &scan {
                let mut status_text = format!(
                    "已发现 {} 个可清理临时目录（共 {}）",
                    report.reclaimable.len(),
                    human_bytes(report.total_bytes)
                );
                if report.skipped_active_count > 0 || report.skipped_live_pid_count > 0 {
                    status_text.push_str(&format!(
                        " · 已安全跳过 {} 个活动或存活进程目录",
                        report.skipped_active_count + report.skipped_live_pid_count
                    ));
                }
                box_ui = box_ui.child(
                    div()
                        .text_xs()
                        .font_features(tabular_figures())
                        .text_color(palette.text)
                        .child(status_text),
                );
            }

            if let Some(res) = &outcome {
                box_ui = box_ui.child(
                    Alert::success(
                        "settings-temp-delete-result",
                        format!(
                            "已安全清理 {} 个临时目录，释放 {}；未成功 {} 个。",
                            res.deleted_dirs,
                            human_bytes(res.freed_bytes),
                            res.failed_dirs
                        ),
                    )
                    .title("缓存清理完成"),
                );
            }

            if confirming && let Some(report) = &scan {
                box_ui = box_ui.child(
                    v_flex()
                        .w_full()
                        .gap_2()
                        .p_3()
                        .rounded(px(8.))
                        .bg(palette.danger_soft)
                        .border_1()
                        .border_color(palette.danger)
                        .child(
                            div()
                                .text_xs()
                                .font_semibold()
                                .text_color(palette.text)
                                .child(format!(
                                    "确认永久删除 {} 个本地下载临时目录（{}）？",
                                    report.reclaimable.len(),
                                    human_bytes(report.total_bytes)
                                )),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    Button::new("settings-temp-confirm-delete")
                                        .small()
                                        .danger()
                                        .icon(IconName::Trash)
                                        .label("确认删除临时缓存")
                                        .disabled(deleting)
                                        .on_click(move |_, _, cx| {
                                            SettingsBridge::start_temp_delete(
                                                b_confirm_del.clone(),
                                                cx,
                                            );
                                        }),
                                )
                                .child(
                                    Button::new("settings-temp-cancel-delete")
                                        .ghost()
                                        .small()
                                        .label("取消")
                                        .on_click(move |_, _, cx| {
                                            b_cancel_del.update(cx, |b, cx| {
                                                b.confirming_temp_delete = false;
                                                cx.notify();
                                            });
                                        }),
                                ),
                        ),
                );
            }

            box_ui
        })
        .keywords(["缓存", "临时", "下载", "清理", "temp", "download", "cache"]);

        let b_usage = bridge.clone();
        let data_dir_item = SettingItem::render(move |_options, _window, cx| {
            let palette = Palette::current(cx);
            let mono = cx.theme().mono_font_family.clone();
            let (usage, usage_scanning, store) = {
                let b = b_usage.read(cx);
                (
                    b.data_dir_usage.clone(),
                    b.data_dir_scanning,
                    b.store.clone(),
                )
            };
            let resolved_data_dir = olyvo_journal::default_data_dir()
                .map(|dir| dir.display().to_string())
                .unwrap_or_else(|| DATA_DIR_DISPLAY_PATH.to_owned());

            let b_refresh = b_usage.clone();
            let s_go_rollback = store;

            let mut panel = v_flex()
                .w_full()
                .gap_2()
                .child(kv_row(
                    "数据目录规范路径",
                    format!("{DATA_DIR_DISPLAY_PATH}（目录 0700 / 文件 0600）"),
                    true,
                    &mono,
                    &palette,
                ))
                .child(kv_row(
                    "本机解析路径",
                    resolved_data_dir,
                    true,
                    &mono,
                    &palette,
                ));

            if let Some(u) = usage {
                panel = panel
                    .child(kv_row(
                        "传输历史日志 (transfers.jsonl)",
                        human_bytes(u.journal_bytes).to_string(),
                        false,
                        &mono,
                        &palette,
                    ))
                    .child(kv_row(
                        "本机文件名索引 (catalog.db*)",
                        human_bytes(u.catalog_bytes).to_string(),
                        false,
                        &mono,
                        &palette,
                    ))
                    .child(kv_row(
                        "应用独占配置与元数据",
                        human_bytes(u.config_and_meta_bytes).to_string(),
                        false,
                        &mono,
                        &palette,
                    ))
                    .child(kv_row(
                        "数据目录总计",
                        human_bytes(u.total_bytes).to_string(),
                        false,
                        &mono,
                        &palette,
                    ));
            } else {
                panel = panel.child(
                    div()
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child("点击「刷新占用统计」查看应用数据目录的真实磁盘占用明细。"),
                );
            }

            panel.child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .pt_1()
                    .child(
                        Button::new("settings-data-dir-refresh")
                            .ghost()
                            .small()
                            .icon(IconName::RefreshCw)
                            .label(if usage_scanning {
                                "正在统计…"
                            } else {
                                "刷新占用统计"
                            })
                            .accessibility_label(if usage_scanning {
                                "正在统计…"
                            } else {
                                "刷新占用统计"
                            })
                            .disabled(usage_scanning)
                            .on_click(move |_, _, cx| {
                                SettingsBridge::start_data_dir_scan(b_refresh.clone(), cx);
                            }),
                    )
                    .child(
                        Button::new("settings-open-add-cloud-rollback")
                            .ghost()
                            .small()
                            .icon(IconName::FolderOpen)
                            .label("前往「已连接与回滚」")
                            .on_click(move |_, _, cx| {
                                s_go_rollback.update(cx, |st, cx| {
                                    st.dispatch(
                                        Command::SetWorkspaceView(WorkspaceView::AddCloud),
                                        cx,
                                    );
                                });
                            }),
                    ),
            )
        })
        .keywords(["数据目录", "占用", "日志", "0700", "0600", "rclone.conf"]);

        let b_diag = bridge;
        let diag_item = SettingItem::render(move |_options, _window, cx| {
            let palette = Palette::current(cx);
            let mono = cx.theme().mono_font_family.clone();
            let store = b_diag.read(cx).store.clone();
            let summary = {
                let state = store.read(cx).state();
                let (conn_text, _) = connection_label(state.connection(), cx);
                let sink = &state.config().sink;
                build_diagnostics_summary(
                    conn_text.as_ref(),
                    state.rclone_version(),
                    sink.rollback_available(),
                    sink.rollback_reason(),
                )
            };

            let s_probe = store.clone();
            let s_rollback = store;
            let b_export = b_diag.clone();
            let export_state = b_diag.read(cx).diagnostics_export.clone();

            v_flex()
                .w_full()
                .gap_2()
                .child(kv_row(
                    "rclone 状态",
                    summary.rclone_status,
                    false,
                    &mono,
                    &palette,
                ))
                .child(kv_row(
                    "rclone 版本",
                    summary.rclone_version,
                    true,
                    &mono,
                    &palette,
                ))
                .child(kv_row(
                    "应用独占配置回滚",
                    summary.rollback_status,
                    false,
                    &mono,
                    &palette,
                ))
                .child(
                    v_flex()
                        .w_full()
                        .gap_1p5()
                        .p_3()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(palette.border)
                        .bg(palette.elevated_bg)
                        .child(
                            div()
                                .text_xs()
                                .font_semibold()
                                .text_color(palette.text)
                                .child("导出可分享的排障摘要"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.text_muted)
                                .child(format!("包含：{}。", INCLUDED_ITEMS.join("；"))),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.text_muted)
                                .child(format!("绝不包含：{}。", EXCLUDED_ITEMS.join("；"))),
                        )
                        .child(
                            h_flex()
                                .w_full()
                                .flex_wrap()
                                .items_center()
                                .gap_2()
                                .child(
                                    Button::new("settings-diag-export")
                                        .small()
                                        .icon(IconName::Copy)
                                        .label("导出并复制诊断摘要")
                                        .on_click(move |_, _, cx| {
                                            SettingsBridge::export_diagnostics(
                                                b_export.clone(),
                                                cx,
                                            );
                                        }),
                                )
                                .when_some(export_state.as_ref(), |row, state| {
                                    row.child(
                                        div().text_xs().text_color(palette.text_subtle).child(
                                            match state.failure {
                                                Some("no_data_dir") => {
                                                    "未找到应用数据目录，未生成文件。".to_owned()
                                                }
                                                Some(_) => "写入诊断文件失败，可重试。".to_owned(),
                                                None => format!(
                                                    "已复制到剪贴板，并保存为 {}（0600）",
                                                    state.file_name
                                                ),
                                            },
                                        ),
                                    )
                                }),
                        ),
                )
                .child(
                    h_flex()
                        .w_full()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .pt_1()
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    Button::new("settings-diag-reprobe")
                                        .ghost()
                                        .small()
                                        .icon(IconName::RefreshCw)
                                        .label("重新检测 rclone")
                                        .on_click(move |_, _, cx| {
                                            s_probe.update(cx, |st, cx| {
                                                st.dispatch(Command::Probe, cx);
                                            });
                                        }),
                                )
                                .child(
                                    Button::new("settings-diag-refresh-rollback")
                                        .ghost()
                                        .small()
                                        .icon(IconName::RefreshCw)
                                        .label("刷新备份回滚状态")
                                        .on_click(move |_, _, cx| {
                                            s_rollback.update(cx, |st, cx| {
                                                st.dispatch(
                                                    Command::Config(
                                                        ConfigCommand::RefreshManagedRemotes,
                                                    ),
                                                    cx,
                                                );
                                            });
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.text_subtle)
                                .child("Olyvo 0.1.0 · 只读浏览与不覆盖安全复制"),
                        ),
                )
        })
        .keywords([
            "rclone",
            "版本",
            "诊断",
            "回滚",
            "probe",
            "diagnostics",
            "导出",
            "分享",
        ]);

        SettingPage::new("存储配置与诊断")
            .icon(IconName::HardDrive)
            .description("管理下载查看缓存、本机数据目录统计及 rclone 运行诊断")
            .default_open(true)
            .group(
                SettingGroup::new()
                    .title("临时下载与查看缓存")
                    .item(cache_item),
            )
            .group(
                SettingGroup::new()
                    .title("应用数据目录与权限隔离")
                    .item(data_dir_item),
            )
            .group(
                SettingGroup::new()
                    .title("rclone 与运行环境")
                    .item(diag_item),
            )
    }
}
