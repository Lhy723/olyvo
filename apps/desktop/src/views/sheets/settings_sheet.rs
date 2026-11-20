//! Grouped modal settings sheet (`SettingsSheet`) styled with `Palette::current(cx)`.
//!
//! Covers:
//! 1. 外观与布局 (`ThemePreference::{System, Light, Dark}` + `RowDensity::{Comfortable, Compact}`)
//! 2. 本地文件名索引与隐私 (opt-in toggle, per-account toggles, scan/cancel, physical clear confirmation)
//! 3. 存储与基础诊断 (rclone status/version, `~/Library/Application Support/Olyvo`, rollback availability)
//!
//! Deliberately omits the unbuilt R5 redacted diagnostics export button per spec §5.3.9.

#![allow(dead_code)]

use crate::accounts_model::AccountsCommand;
use crate::backend_config_model::ConfigCommand;
use crate::session::Command;
use crate::settings::{
    RowDensity, ThemePreference, load_ui_prefs, save_theme_pref_async, save_ui_prefs_async,
};
use crate::store::{SessionStore, connection_label};
use crate::theme::palette::{Palette, apply_theme_tuning, tabular_figures};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, StyledExt as _, Theme,
    WindowExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex,
    spinner::Spinner,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::rc::Rc;

pub(crate) const DATA_DIR_DISPLAY_PATH: &str = "~/Library/Application Support/Olyvo";
pub(crate) const INDEX_PRIVACY_SUMMARY: &str = "默认关闭（Opt-in）。启用后仅在本机 SQLite FTS5 数据库（目录 0700 / 文件 0600）记录文件名、相对路径、大小与修改时间；绝不读取文件内容、哈希、缩略图或 OCR，日志不记录任何查询词或路径。";

pub(crate) type DensityChangeHandler = Rc<dyn Fn(RowDensity, &mut Window, &mut App)>;
pub(crate) type ThemeChangeHandler = Rc<dyn Fn(ThemePreference, &mut Window, &mut App)>;

/// Pure diagnostics summary for testing and rendering in Section 3.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DiagnosticsSummary {
    pub rclone_status: String,
    pub rclone_version: String,
    pub data_dir_path: String,
    pub rollback_status: String,
    pub rollback_available: bool,
}

/// Builds the secret-free diagnostics summary shown in Settings Section 3.
pub(crate) fn build_diagnostics_summary(
    rclone_status: &str,
    rclone_version: Option<&str>,
    rollback_available: bool,
    rollback_reason: Option<&str>,
) -> DiagnosticsSummary {
    let rollback_status = if rollback_available {
        "可用（存在 0600 写前备份快照，可在「添加网盘 → 已连接与回滚」中恢复）".to_owned()
    } else if let Some(reason) = rollback_reason {
        format!("不可用（{reason}）")
    } else {
        "暂无备份快照（首次写入或删除应用独占配置前自动生成 0600 备份）".to_owned()
    };

    DiagnosticsSummary {
        rclone_status: rclone_status.to_owned(),
        rclone_version: rclone_version.unwrap_or("未检测到").to_owned(),
        data_dir_path: format!("{DATA_DIR_DISPLAY_PATH}（目录 0700 / 文件 0600）"),
        rollback_status,
        rollback_available,
    }
}

pub(crate) struct SettingsSheet {
    store: Entity<SessionStore>,
    row_density: RowDensity,
    theme_pref: ThemePreference,
    on_change_density: DensityChangeHandler,
    on_change_theme: ThemeChangeHandler,
    confirming_clear_index: bool,
    _store_subscription: Subscription,
}

impl SettingsSheet {
    pub(crate) fn new(
        store: Entity<SessionStore>,
        row_density: RowDensity,
        theme_pref: ThemePreference,
        on_change_density: DensityChangeHandler,
        on_change_theme: ThemeChangeHandler,
        cx: &mut Context<Self>,
    ) -> Self {
        let _store_subscription = cx.observe(&store, |_, _, cx| {
            cx.notify();
        });
        Self {
            store,
            row_density,
            theme_pref,
            on_change_density,
            on_change_theme,
            confirming_clear_index: false,
            _store_subscription,
        }
    }

    pub(crate) fn set_row_density(&mut self, row_density: RowDensity) {
        self.row_density = row_density;
    }

    pub(crate) fn set_theme_pref(&mut self, theme_pref: ThemePreference) {
        self.theme_pref = theme_pref;
    }

    fn select_theme(&mut self, pref: ThemePreference, window: &mut Window, cx: &mut Context<Self>) {
        self.theme_pref = pref;
        let system_dark = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
        let mode = pref.resolve(system_dark);
        Theme::change(mode, Some(window), cx);
        apply_theme_tuning(cx);
        save_theme_pref_async(pref, cx.background_executor());
        let cb = self.on_change_theme.clone();
        cb(pref, window, cx);
        cx.notify();
    }

    fn select_density(&mut self, density: RowDensity, window: &mut Window, cx: &mut Context<Self>) {
        self.row_density = density;
        let mut prefs = load_ui_prefs();
        prefs.row_density = density;
        save_ui_prefs_async(prefs, cx.background_executor());
        let cb = self.on_change_density.clone();
        cb(density, window, cx);
        cx.notify();
    }

    fn close(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.store
            .update(cx, |store, cx| store.dispatch(Command::CloseSheet, cx));
        if window.has_active_dialog(cx) {
            window.close_dialog(cx);
        }
    }

    fn render_appearance_section(&self, palette: &Palette, cx: &mut Context<Self>) -> Div {
        let theme_buttons = h_flex()
            .gap_1p5()
            .child(
                Button::new("settings-theme-system")
                    .small()
                    .selected(self.theme_pref == ThemePreference::System)
                    .label(ThemePreference::System.label())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.select_theme(ThemePreference::System, window, cx);
                    })),
            )
            .child(
                Button::new("settings-theme-light")
                    .small()
                    .selected(self.theme_pref == ThemePreference::Light)
                    .label(ThemePreference::Light.label())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.select_theme(ThemePreference::Light, window, cx);
                    })),
            )
            .child(
                Button::new("settings-theme-dark")
                    .small()
                    .selected(self.theme_pref == ThemePreference::Dark)
                    .label(ThemePreference::Dark.label())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.select_theme(ThemePreference::Dark, window, cx);
                    })),
            );

        let density_buttons = h_flex()
            .gap_1p5()
            .child(
                Button::new("settings-density-comfortable")
                    .small()
                    .selected(self.row_density == RowDensity::Comfortable)
                    .label("舒适 (36px)")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.select_density(RowDensity::Comfortable, window, cx);
                    })),
            )
            .child(
                Button::new("settings-density-compact")
                    .small()
                    .selected(self.row_density == RowDensity::Compact)
                    .label("紧凑 (28px)")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.select_density(RowDensity::Compact, window, cx);
                    })),
            );

        section_card("外观与布局", palette)
            .child(setting_control_row(
                "主题外观",
                "支持跟随 macOS 外观自动切换或固定浅色 / 深色毛玻璃色板",
                theme_buttons.into_any_element(),
                palette,
            ))
            .child(setting_control_row(
                "文件列表行高",
                "舒适模式 (36px) 提供更宽松呼吸感；紧凑模式 (28px) 同屏展示更多条目",
                density_buttons.into_any_element(),
                palette,
            ))
    }

    fn render_index_privacy_section(&self, palette: &Palette, cx: &mut Context<Self>) -> Div {
        let (snapshot, phase, scanning, last_scan, index_failure, sidebar_remotes) = {
            let state = self.store.read(cx).state();
            (
                state.index_snapshot().clone(),
                state.index_phase(),
                state.scanning().cloned(),
                state
                    .last_scan()
                    .map(|(remote, outcome)| (remote.to_owned(), outcome)),
                state.index_failure(),
                state.sidebar_remotes(),
            )
        };

        let mut card = section_card("本地文件名索引与隐私", palette).child(
            div()
                .text_xs()
                .text_color(palette.text_muted)
                .child(INDEX_PRIVACY_SUMMARY),
        );

        if let Some((action, failure)) = index_failure {
            card = card.child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_center()
                    .child(
                        div().flex_1().min_w_0().child(
                            Alert::error(
                                "settings-index-failure",
                                SharedString::from(action.message(failure)),
                            )
                            .title("索引操作未成功"),
                        ),
                    )
                    .child(
                        Button::new("settings-index-failure-dismiss")
                            .ghost()
                            .small()
                            .label("知道了")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.store.update(cx, |store, cx| {
                                    store.dispatch(Command::DismissIndexFailure, cx);
                                });
                            })),
                    ),
            );
        }

        let enabled = snapshot.enabled;
        let global_toggle = Button::new("settings-index-global-toggle")
            .small()
            .when(!enabled, |btn| btn.primary())
            .label(if enabled {
                "关闭本地索引"
            } else {
                "开启本地文件名索引"
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.store.update(cx, |store, cx| {
                    if enabled {
                        store.cancel_index_scan(cx);
                        store.set_indexing_enabled(false, cx);
                    } else {
                        store.set_indexing_enabled(true, cx);
                    }
                });
            }));

        let status_summary = format!(
            "{} · 已收录 {} 个文件 · {} 个云盘已开启索引",
            phase.label(),
            snapshot.entries,
            snapshot.enabled_count()
        );

        card = card.child(setting_control_row(
            "本地索引总开关",
            &status_summary,
            global_toggle.into_any_element(),
            palette,
        ));

        if let Some(scan) = &scanning {
            card = card.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .p_2p5()
                    .rounded(px(8.))
                    .bg(palette.card_bg)
                    .border_1()
                    .border_color(palette.border)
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
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.store
                                    .update(cx, |store, cx| store.cancel_index_scan(cx));
                            })),
                    ),
            );
        } else if let Some((remote, outcome)) = &last_scan {
            let detail = outcome
                .failure_message()
                .map(|msg| format!(" · {msg}"))
                .unwrap_or_default();
            card = card.child(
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
            card = card.child(
                Alert::warning(
                    "settings-index-stale",
                    "部分云盘的索引已超过 7 天未完整更新，建议点击「立即扫描」刷新快照。",
                )
                .title("索引已过时"),
            );
        }

        // Per-account toggles
        let mut accounts_list = v_flex().w_full().gap_1p5().pt_1();
        if sidebar_remotes.is_empty() {
            accounts_list = accounts_list.child(
                div()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child("尚未配置任何云盘；连接云盘后可在此按账号开启或关闭文件名索引。"),
            );
        } else {
            for remote in &sidebar_remotes {
                let raw_name = remote.raw_name.clone();
                let account = snapshot.account_or_default(&raw_name);
                let account_enabled = account.enabled;
                let allow_toggle = snapshot.enabled && scanning.is_none();
                let toggle_raw = raw_name.clone();

                accounts_list = accounts_list.child(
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
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_0p5()
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap_1p5()
                                        .child(Icon::new(IconName::Cloud).small().text_color(
                                            if account_enabled {
                                                palette.accent_text
                                            } else {
                                                palette.text_subtle
                                            },
                                        ))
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
                                        .when(remote.display_name != remote.raw_name, |row| {
                                            row.child(
                                                div()
                                                    .text_xs()
                                                    .text_color(palette.text_subtle)
                                                    .child(format!("({})", remote.raw_name)),
                                            )
                                        }),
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
                            Button::new(SharedString::from(format!(
                                "settings-account-index-{raw_name}"
                            )))
                            .small()
                            .selected(account_enabled)
                            .disabled(!allow_toggle)
                            .label(if account_enabled {
                                "已启用索引"
                            } else {
                                "启用索引"
                            })
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    let next = !account_enabled;
                                    let target = toggle_raw.clone();
                                    this.store.update(cx, |store, cx| {
                                        store.set_account_indexing(target.clone(), next, cx);
                                        store.dispatch(
                                            Command::Accounts(AccountsCommand::SetIndexing {
                                                remote: target,
                                                enabled: next,
                                            }),
                                            cx,
                                        );
                                    });
                                },
                            )),
                        ),
                );
            }
        }
        card = card.child(accounts_list);

        // Scan and Physical Clear Index controls
        let can_scan = snapshot.enabled && snapshot.enabled_count() > 0 && scanning.is_none();
        let actions_row = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_2()
            .pt_1()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("settings-index-start-scan")
                            .primary()
                            .small()
                            .icon(IconName::RefreshCw)
                            .label("立即扫描已启用账号")
                            .disabled(!can_scan)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.store
                                    .update(cx, |store, cx| store.start_index_scan(cx));
                            })),
                    )
                    .child(
                        Button::new("settings-index-ask-clear")
                            .ghost()
                            .small()
                            .icon(IconName::Trash)
                            .label("清除本地索引库…")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirming_clear_index = true;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(palette.text_subtle)
                    .child("清除仅物理删除本机索引文件，绝不触碰云端"),
            );
        card = card.child(actions_row);

        if self.confirming_clear_index {
            card = card.child(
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
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.confirming_clear_index = false;
                                        this.store.update(cx, |store, cx| {
                                            store.cancel_index_scan(cx);
                                            store.clear_index(cx);
                                        });
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("settings-index-cancel-clear")
                                    .ghost()
                                    .small()
                                    .label("取消")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.confirming_clear_index = false;
                                        cx.notify();
                                    })),
                            ),
                    ),
            );
        }

        card
    }

    fn render_diagnostics_section(&self, palette: &Palette, cx: &mut Context<Self>) -> Div {
        let summary = {
            let state = self.store.read(cx).state();
            let (conn_text, _) = connection_label(state.connection(), cx);
            let sink = &state.config().sink;
            build_diagnostics_summary(
                conn_text.as_ref(),
                state.rclone_version(),
                sink.rollback_available(),
                sink.rollback_reason(),
            )
        };
        let resolved_data_dir = olyvo_journal::default_data_dir()
            .map(|dir| dir.display().to_string())
            .unwrap_or_else(|| DATA_DIR_DISPLAY_PATH.to_owned());
        let mono = cx.theme().mono_font_family.clone();

        section_card("存储与基础诊断", palette)
            .child(kv_row(
                "rclone 状态",
                summary.rclone_status,
                false,
                &mono,
                palette,
            ))
            .child(kv_row(
                "rclone 版本",
                summary.rclone_version,
                true,
                &mono,
                palette,
            ))
            .child(kv_row(
                "数据目录规范路径",
                summary.data_dir_path,
                true,
                &mono,
                palette,
            ))
            .child(kv_row(
                "本机解析路径",
                resolved_data_dir,
                true,
                &mono,
                palette,
            ))
            .child(kv_row(
                "应用独占配置回滚",
                summary.rollback_status,
                false,
                &mono,
                palette,
            ))
            .child(
                h_flex()
                    .w_full()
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
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.store.update(cx, |store, cx| {
                                            store.dispatch(Command::Probe, cx);
                                        });
                                    })),
                            )
                            .child(
                                Button::new("settings-diag-refresh-rollback")
                                    .ghost()
                                    .small()
                                    .icon(IconName::RefreshCw)
                                    .label("刷新备份回滚状态")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.store.update(cx, |store, cx| {
                                            store.dispatch(
                                                Command::Config(
                                                    ConfigCommand::RefreshManagedRemotes,
                                                ),
                                                cx,
                                            );
                                        });
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_subtle)
                            .child("Olyvo 0.1.0 · 只读浏览与不覆盖安全复制"),
                    ),
            )
    }
}

impl Render for SettingsSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::current(cx);

        let header = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_3()
            .pb_3()
            .border_b_1()
            .border_color(palette.border)
            .child(
                v_flex()
                    .gap_0p5()
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_semibold()
                            .text_color(palette.text)
                            .child("设置"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child("外观与布局 · 本地文件名索引与隐私 · 存储与基础诊断"),
                    ),
            )
            .child(
                Button::new("settings-sheet-close-top")
                    .ghost()
                    .small()
                    .icon(IconName::X)
                    .tooltip("关闭 (Esc)")
                    .on_click(cx.listener(|this, _, window, cx| this.close(window, cx))),
            );

        let body = v_flex()
            .id("settings-sheet-scroll")
            .w_full()
            .max_h(px(520.))
            .overflow_y_scroll()
            .gap_3()
            .py_2()
            .child(self.render_appearance_section(&palette, cx))
            .child(self.render_index_privacy_section(&palette, cx))
            .child(self.render_diagnostics_section(&palette, cx));

        let footer = h_flex()
            .w_full()
            .justify_end()
            .pt_3()
            .border_t_1()
            .border_color(palette.border)
            .child(
                Button::new("settings-sheet-close-footer")
                    .small()
                    .label("完成")
                    .on_click(cx.listener(|this, _, window, cx| this.close(window, cx))),
            );

        v_flex()
            .id("settings-sheet-modal")
            .w(px(640.))
            .p_5()
            .gap_2()
            .rounded(px(12.))
            .bg(palette.card_bg)
            .border_1()
            .border_color(palette.border_strong)
            .child(header)
            .child(body)
            .child(footer)
    }
}

fn section_card(title: &'static str, palette: &Palette) -> Div {
    v_flex()
        .w_full()
        .gap_2p5()
        .p_3p5()
        .rounded(px(10.))
        .bg(palette.elevated_bg)
        .border_1()
        .border_color(palette.border)
        .child(
            div()
                .text_size(px(13.))
                .font_semibold()
                .text_color(palette.text)
                .child(title),
        )
}

fn setting_control_row(
    title: &'static str,
    subtitle: &str,
    control: AnyElement,
    palette: &Palette,
) -> Div {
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
                    div()
                        .text_size(px(13.))
                        .font_medium()
                        .text_color(palette.text)
                        .child(title),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child(SharedString::from(subtitle.to_owned())),
                ),
        )
        .child(div().flex_shrink_0().child(control))
}

fn kv_row(
    label: &'static str,
    value: String,
    use_mono: bool,
    mono_font: &SharedString,
    palette: &Palette,
) -> Div {
    let mut val = div()
        .min_w_0()
        .truncate()
        .text_right()
        .text_xs()
        .text_color(palette.text)
        .font_features(tabular_figures());
    if use_mono {
        val = val.font_family(mono_font.clone());
    }
    h_flex()
        .w_full()
        .min_w_0()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            div()
                .flex_shrink_0()
                .text_xs()
                .text_color(palette.text_muted)
                .child(label),
        )
        .child(val.child(SharedString::from(value)))
}

#[cfg(test)]
mod tests {
    // Explicit imports only: parent `gpui_kit::*` glob must not shadow `#[test]`.
    use super::{DATA_DIR_DISPLAY_PATH, INDEX_PRIVACY_SUMMARY, build_diagnostics_summary};

    #[test]
    fn diagnostics_summary_reports_honest_rollback_and_data_dir_without_r5_export() {
        let available = build_diagnostics_summary("已连接", Some("v1.76.0"), true, None);
        assert_eq!(available.rclone_version, "v1.76.0");
        assert!(available.data_dir_path.contains(DATA_DIR_DISPLAY_PATH));
        assert!(available.rollback_available);
        assert!(available.rollback_status.contains("0600"));

        let unavailable = build_diagnostics_summary(
            "已连接",
            None,
            false,
            Some("无法读取应用独占配置目录中的备份文件"),
        );
        assert_eq!(unavailable.rclone_version, "未检测到");
        assert!(!unavailable.rollback_available);
        assert!(
            unavailable
                .rollback_status
                .contains("无法读取应用独占配置目录中的备份文件")
        );

        let no_backup = build_diagnostics_summary("尚未配置云盘", Some("v1.76.2"), false, None);
        assert!(!no_backup.rollback_available);
        assert!(no_backup.rollback_status.contains("暂无备份快照"));
        assert!(INDEX_PRIVACY_SUMMARY.contains("0700"));
        assert!(INDEX_PRIVACY_SUMMARY.contains("0600"));
    }
}
