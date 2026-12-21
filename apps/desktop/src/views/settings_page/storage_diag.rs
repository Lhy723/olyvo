//! `存储` settings page (`SettingsView::storage_and_diagnostics_page`).

use super::*;

impl SettingsView {
    pub(super) fn storage_and_diagnostics_page(&self) -> SettingPage {
        let bridge = self.bridge.clone();
        let resets = SettingsPageReset::default();

        let b_cache = bridge.clone();
        let cache_item = settings_panel_item(
            "settings-download-cache",
            help::DOWNLOAD_CACHE,
            &["缓存", "临时", "下载", "清理", "temp", "download", "cache"],
            move |_window, cx| {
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
                        notice_card(&palette, NoticeTone::Danger)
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

                box_ui.into_any_element()
            },
        );

        let budget_options = ThumbnailCacheBudget::ALL
            .iter()
            .map(|tier| {
                (
                    SharedString::from(tier.key()),
                    SharedString::from(tier.label()),
                )
            })
            .collect();
        let b_budget_get = bridge.clone();
        let b_budget_set = bridge.clone();
        let budget_item = settings_dropdown_item(
            "settings-thumbnail-budget",
            "缩略图缓存磁盘预算",
            help::THUMBNAIL_BUDGET,
            &[
                "缩略图",
                "缓存",
                "预算",
                "磁盘",
                "thumbnail",
                "cache",
                "budget",
            ],
            budget_options,
            move |cx| SharedString::from(b_budget_get.read(cx).thumbnails.read(cx).budget().key()),
            move |key, cx| {
                let Some(budget) = ThumbnailCacheBudget::from_key(key.as_ref()) else {
                    return;
                };
                // The shell owns both halves: it applies the tier to the
                // store — which evicts the oldest thumbnails in the same
                // call, so the numbers below are never stale — and persists
                // it `0600` in the background.
                let cb = b_budget_set
                    .read(cx)
                    .callbacks
                    .on_change_thumbnail_budget
                    .clone();
                cb(budget, cx);
            },
            Some("64"),
            &resets,
        );

        let b_thumb = bridge.clone();
        let thumb_toast = self.index_toast_host.clone();
        let thumb_stats_item = settings_panel_item(
            "settings-thumbnail-stats",
            help::THUMBNAIL_STATS,
            &[
                "缩略图",
                "缓存",
                "张数",
                "占用",
                "清空",
                "thumbnail",
                "clear",
            ],
            move |_window, cx| {
                let palette = Palette::current(cx);
                let mono = cx.theme().mono_font_family.clone();
                let (count, bytes, budget_bytes) = {
                    let thumbs = b_thumb.read(cx).thumbnails.clone();
                    let thumbs = thumbs.read(cx);
                    let (count, bytes) = thumbs.stats();
                    (count, bytes, thumbs.max_cache_bytes())
                };

                let b_clear = b_thumb.clone();
                let toast = thumb_toast.clone();

                v_flex()
                .w_full()
                .gap_2()
                .child(kv_row(
                    "已缓存缩略图",
                    format!("{count} 张"),
                    false,
                    &mono,
                    &palette,
                ))
                .child(kv_row(
                    "实际占用 / 预算上限",
                    format!(
                        "{} / {}",
                        human_bytes(bytes),
                        human_bytes(budget_bytes)
                    ),
                    false,
                    &mono,
                    &palette,
                ))
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child("缓存目录为私有 0700 目录、文件 0600，仅保存显示尺寸的缩略图。清空只删除本机临时文件，不会删除、移动或重新上传任何云端内容。"),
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
                            Button::new("settings-thumbnail-clear")
                                .ghost()
                                .small()
                                .icon(IconName::Trash)
                                .label("清空缩略图缓存")
                                .accessibility_label("清空缩略图缓存")
                                .disabled(count == 0)
                                .on_click(move |_, _, cx| {
                                    let (removed, freed) = b_clear.update(cx, |b, cx| {
                                        let outcome = b.thumbnails.update(cx, |store, cx| {
                                            let outcome = store.clear_all();
                                            cx.notify();
                                            outcome
                                        });
                                        cx.notify();
                                        outcome
                                    });
                                    let text = if removed == 0 {
                                        "缩略图缓存已是空的".to_owned()
                                    } else {
                                        format!(
                                            "已清空 {removed} 张缩略图缓存，释放 {}",
                                            human_bytes(freed)
                                        )
                                    };
                                    toast.update(cx, |host, cx| {
                                        host.push(ToastKind::Success, text, cx);
                                    });
                                }),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.text_subtle)
                                .child(format!("上限 {} · 最多 96 张", human_bytes(budget_bytes))),
                        ),
                )
                .into_any_element()
            },
        );

        let b_usage = bridge.clone();
        let data_dir_item = settings_panel_item(
            "settings-data-dir",
            help::DATA_DIR,
            &["数据目录", "占用", "日志", "0700", "0600", "rclone.conf"],
            move |window, cx| {
                let palette = Palette::current(cx);
                let mono = cx.theme().mono_font_family.clone();
                let (usage, usage_scanning, store, motion_pref) = {
                    let b = b_usage.read(cx);
                    (
                        b.data_dir_usage.clone(),
                        b.data_dir_scanning,
                        b.store.clone(),
                        b.motion_pref,
                    )
                };
                let reduce_motion =
                    crate::motion::effective_reduce_motion(motion_pref, cx.reduce_motion());
                let resolved_data_dir = olyvo_journal::default_data_dir()
                    .map(|dir| dir.display().to_string())
                    .unwrap_or_else(|| DATA_DIR_DISPLAY_PATH.to_owned());

                let b_refresh = b_usage.clone();
                let s_go_rollback = store;

                let mut panel = v_flex().w_full().gap_3();

                if let Some(u) = usage {
                    let segments = data_dir_usage_segments(&u);
                    let total = u.total_bytes;
                    // Dimming while a background scan runs is a smooth,
                    // honest refresh cue; Reduce Motion snaps in one frame.
                    let scan_opacity = transition(
                        ("settings-data-dir-scanning", "opacity"),
                        if usage_scanning { 0.72_f32 } else { 1.0_f32 },
                        crate::motion::micro_transition(reduce_motion),
                        window,
                        cx,
                    );

                    let mut hero = v_flex()
                        .w_full()
                        .gap_2p5()
                        .p_3()
                        .rounded(px(10.))
                        .bg(palette.elevated_bg)
                        .border_1()
                        .border_color(palette.border)
                        .opacity(scan_opacity)
                        .child(
                            h_flex()
                                .w_full()
                                .items_end()
                                .justify_between()
                                .gap_2()
                                .child(
                                    v_flex()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(palette.text_muted)
                                                .child("数据目录总计"),
                                        )
                                        .child(
                                            div()
                                                .text_size(rems(1.75))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .font_features(tabular_figures())
                                                .text_color(palette.text)
                                                .child(human_bytes(total)),
                                        ),
                                )
                                .when(usage_scanning, |row| {
                                    row.child(
                                        h_flex()
                                            .items_center()
                                            .gap_1()
                                            .pb_1()
                                            .child(Spinner::new().small())
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(palette.text_muted)
                                                    .child("正在统计…"),
                                            ),
                                    )
                                })
                                .when(!usage_scanning && total > 0, |row| {
                                    row.child(
                                        div()
                                            .pb_1()
                                            .text_xs()
                                            .text_color(palette.text_subtle)
                                            .child("真实磁盘占用 · 本机只读统计"),
                                    )
                                }),
                        );

                    if total == 0 {
                        hero = hero
                            .child(
                                div()
                                    .w_full()
                                    .h(px(10.))
                                    .rounded_full()
                                    .bg(palette.skeleton_bg),
                            )
                            .child(
                                div().text_xs().text_color(palette.text_muted).child(
                                    "数据目录中暂无文件占用（0 B）。刷新后如有新文件会在这里按类别显示。",
                                ),
                            );
                    } else {
                        let mut bar = h_flex()
                            .w_full()
                            .h(px(10.))
                            .rounded_full()
                            .overflow_hidden()
                            .bg(palette.skeleton_bg);
                        for segment in segments.iter().filter(|segment| segment.bytes > 0) {
                            let animated = transition(
                                (
                                    SharedString::from(format!(
                                        "settings-data-dir-segment-{}",
                                        segment.kind.key()
                                    )),
                                    "width",
                                ),
                                segment.fraction.clamp(0.0, 1.0),
                                crate::motion::micro_transition(reduce_motion),
                                window,
                                cx,
                            );
                            bar = bar.child(
                                div()
                                    .h_full()
                                    .w(relative(animated.clamp(0.0, 1.0)))
                                    .bg(data_dir_segment_color(segment.kind, &palette)),
                            );
                        }
                        hero = hero.child(bar);
                        let mut legend = v_flex().w_full().gap_1p5();
                        for segment in segments {
                            let color = data_dir_segment_color(segment.kind, &palette);
                            legend = legend.child(
                                h_flex()
                                    .w_full()
                                    .min_w_0()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .child(
                                        h_flex()
                                            .min_w_0()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .size(px(8.))
                                                    .flex_shrink_0()
                                                    .rounded_full()
                                                    .bg(color),
                                            )
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_xs()
                                                    .text_color(if segment.bytes > 0 {
                                                        palette.text
                                                    } else {
                                                        palette.text_muted
                                                    })
                                                    .child(segment.kind.label()),
                                            ),
                                    )
                                    .child(
                                        h_flex()
                                            .flex_shrink_0()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .font_family(mono.clone())
                                                    .text_xs()
                                                    .font_features(tabular_figures())
                                                    .text_color(palette.text)
                                                    .child(human_bytes(segment.bytes)),
                                            )
                                            .child(
                                                div()
                                                    .w(px(36.))
                                                    .text_right()
                                                    .text_xs()
                                                    .font_features(tabular_figures())
                                                    .text_color(palette.text_subtle)
                                                    .child(format!("{}%", segment.percent)),
                                            ),
                                    ),
                            );
                        }
                        hero = hero.child(legend);
                    }
                    panel = panel.child(hero);
                } else {
                    panel = panel.child(
                        div()
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child("点击「刷新占用统计」查看应用数据目录的真实磁盘占用明细。"),
                    );
                }

                panel
                    .child(
                        v_flex()
                            .w_full()
                            .gap_1p5()
                            .pt_2()
                            .border_t_1()
                            .border_color(palette.border)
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
                            )),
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
                                    .label("前往「已连接」")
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
                    .into_any_element()
            },
        );

        let b_diag = bridge;
        let diag_item = settings_panel_item(
            "settings-diagnostics",
            help::DIAGNOSTICS,
            &[
                "rclone",
                "版本",
                "诊断",
                "回滚",
                "probe",
                "diagnostics",
                "导出",
                "分享",
            ],
            move |_window, cx| {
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
                let rclone_version = b_diag
                    .read(cx)
                    .store
                    .read(cx)
                    .state()
                    .rclone_version()
                    .map(str::to_owned);
                let rclone_action =
                    crate::services::rclone_manager::action_for_version(rclone_version.as_deref());
                let brew_available = crate::services::rclone_manager::find_homebrew().is_some();
                let rclone_action_busy = b_diag.read(cx).rclone_action_busy;
                let rclone_action_outcome = b_diag.read(cx).rclone_action_outcome.clone();
                let rclone_check_busy = b_diag.read(cx).rclone_check_busy;
                let rclone_check_outcome = b_diag.read(cx).rclone_check_outcome.clone();
                let rclone_detected = rclone_version.is_some();
                let b_rclone_action = b_diag.clone();
                let b_rclone_check = b_diag.clone();
                let b_rclone_upgrade = b_diag.clone();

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
                .when(rclone_detected, |this| {
                    this.child(
                        h_flex()
                            .w_full()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new("settings-rclone-check-update")
                                    .ghost()
                                    .small()
                                    .icon(IconName::RefreshCw)
                                    .label(if rclone_check_busy {
                                        "正在检查更新…"
                                    } else {
                                        "检查 rclone 更新"
                                    })
                                    .accessibility_label(if rclone_check_busy {
                                        "正在检查 rclone 更新…"
                                    } else {
                                        "检查 rclone 更新"
                                    })
                                    .disabled(rclone_check_busy || rclone_action_busy)
                                    .on_click({
                                        let b = b_rclone_check.clone();
                                        move |_, _, cx| {
                                            SettingsBridge::start_rclone_update_check(b.clone(), cx);
                                        }
                                    }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(palette.text_subtle)
                                    .child("通过本机 Homebrew 检查是否有新版本"),
                            ),
                    )
                })
                .when_some(rclone_action, |this, action| {
                    let button = Button::new("settings-rclone-homebrew")
                        .small()
                        .label(if rclone_action_busy {
                            "正在通过 Homebrew 处理…"
                        } else {
                            action.label()
                        })
                        .disabled(rclone_action_busy)
                        .on_click({
                            let b = b_rclone_action.clone();
                            move |_, _, cx| {
                                SettingsBridge::start_homebrew_rclone_action(b.clone(), cx);
                            }
                        });
                    if brew_available {
                        this.child(
                            record_card(&palette, SPACE_MD, SPACE_XS)
                                .child(
                                    div()
                                        .text_xs()
                                        .font_semibold()
                                        .text_color(palette.text)
                                        .child("由 Homebrew 管理本机 rclone"),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.text_muted)
                                        .child(action.label()),
                                )
                                .child(button),
                        )
                    } else {
                        this.child(
                            Alert::warning(
                                "settings-rclone-no-brew",
                                "未检测到 Homebrew。请安装 Homebrew，或从 rclone.org 手动安装 1.76.0 或更高版本。",
                            )
                            .title("需要本机 rclone"),
                        )
                    }
                })
                .when_some(rclone_action_outcome, |this, outcome| {
                    if outcome.ok {
                        this.child(Alert::success("settings-rclone-action-ok", outcome.message).title("rclone 更新"))
                    } else {
                        this.child(Alert::error("settings-rclone-action-err", outcome.message).title("rclone 更新失败"))
                    }
                })
                .when_some(rclone_check_outcome, |this, outcome| {
                    let message = outcome.message();
                    let title = outcome.title();
                    let alert = match &outcome {
                        RcloneUpdateCheck::UpToDate { .. } => {
                            Alert::success("settings-rclone-check-result", message)
                        }
                        RcloneUpdateCheck::UpdateAvailable { .. } => {
                            Alert::info("settings-rclone-check-result", message)
                        }
                        RcloneUpdateCheck::HomebrewMissing
                        | RcloneUpdateCheck::NotBrewManaged => {
                            Alert::warning("settings-rclone-check-result", message)
                        }
                        RcloneUpdateCheck::Failed(_) => {
                            Alert::error("settings-rclone-check-result", message)
                        }
                    }
                    .title(title);
                    let this = this.child(alert);
                    if outcome.is_update_available() {
                        this.child(
                            Button::new("settings-rclone-check-upgrade")
                                .small()
                                .label("通过 Homebrew 升级 rclone")
                                .accessibility_label("通过 Homebrew 升级 rclone")
                                .disabled(rclone_check_busy || rclone_action_busy)
                                .on_click({
                                    let b = b_rclone_upgrade.clone();
                                    move |_, _, cx| {
                                        SettingsBridge::start_homebrew_rclone_upgrade(b.clone(), cx);
                                    }
                                }),
                        )
                    } else {
                        this
                    }
                })
                .child(kv_row(
                    "应用独占配置回滚",
                    summary.rollback_status,
                    false,
                    &mono,
                    &palette,
                ))
                .child(
                    record_card(&palette, SPACE_MD, SPACE_XS)
                        .child(
                            h_flex()
                                .items_center()
                                .gap_1()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_semibold()
                                        .text_color(palette.text)
                                        .child("导出可分享的排障摘要"),
                                )
                                .child({
                                    let detail = diagnostics_detail_tooltip();
                                    div()
                                        .id("settings-diag-export-detail")
                                        .child(
                                            Icon::new(IconName::Info)
                                                .xsmall()
                                                .text_color(palette.text_muted),
                                        )
                                        .tooltip(move |window, cx| {
                                            settings_item_tooltip(detail.clone()).build(window, cx)
                                        })
                                }),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.text_muted)
                                .child("仅含版本、状态与计数，不含账号、路径、凭据或查询词。"),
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
                .into_any_element()
            },
        );

        SettingPage::new("存储")
            .icon(IconName::HardDrive)
            .header_style(&settings_page_hidden_header_style())
            .resettable(false)
            .default_open(true)
            .group(settings_page_scroll_header(
                "storage",
                "存储",
                "缓存、数据目录与 rclone 诊断",
                "settings-help-storage",
                "下载缓存、缩略图预算、数据目录统计、rclone 安装/更新与配置回退。",
                &[
                    "缓存",
                    "临时",
                    "下载",
                    "清理",
                    "temp",
                    "download",
                    "cache",
                    "缩略图缓存磁盘预算",
                    "缩略图",
                    "预算",
                    "磁盘",
                    "thumbnail",
                    "budget",
                    "张数",
                    "占用",
                    "清空",
                    "clear",
                    "数据目录",
                    "日志",
                    "0700",
                    "0600",
                    "rclone.conf",
                    "rclone",
                    "版本",
                    "诊断",
                    "回滚",
                    "probe",
                    "diagnostics",
                    "导出",
                    "分享",
                ],
                &resets,
            ))
            .group(styled_setting_group().title("缓存").item(cache_item))
            .group(
                styled_setting_group()
                    .title("缩略图")
                    .item(budget_item)
                    .item(thumb_stats_item),
            )
            .group(styled_setting_group().title("数据目录").item(data_dir_item))
            .group(styled_setting_group().title("rclone").item(diag_item))
    }
}

fn data_dir_segment_color(kind: DataDirUsageKind, palette: &Palette) -> Hsla {
    match kind {
        DataDirUsageKind::Journal => palette.accent,
        DataDirUsageKind::Catalog => palette.success,
        DataDirUsageKind::ConfigAndMeta => palette.amber,
        DataDirUsageKind::Other => palette.text_subtle,
    }
}
