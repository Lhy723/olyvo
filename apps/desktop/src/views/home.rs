//! Arc Home Overview page (`WorkspaceView::Home`): real storage capacity
//! visualization (`BarChart`), multi-dimensional breakdown (`PieChart`), live
//! account health, local catalog summary, and quick actions per managed space.
//!
//! Strictly obeys `AGENTS.md` Rule #3: never invents quota figures for
//! unprobed or unsupported remotes, and never claims a remote is connected
//! without a live probe.

use crate::index_model::index_phase;
use crate::session::{
    Command, Connection, ProbeStatus, RemoteQuotaState, RemoteSource, SessionState, SidebarRemote,
    WorkspaceView,
};
use crate::store::{SessionStore, StoreEvent};
use crate::theme::palette::{Palette, tabular_figures};
use crate::transfer_service::TransferHistory;
use crate::views::format::human_bytes;
use crate::views::sidebar::remote_icon;
use gpui_kit::assets::IconName;
use gpui_kit::component::chart::{BarChart, PieChart};
use gpui_kit::component::{
    Icon, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    spinner::Spinner,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_domain::CopyRecordState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HomePieMetric {
    QuotaUsed,
    IndexedFiles,
    Connectivity,
}

impl HomePieMetric {
    pub(crate) const ALL: [Self; 3] = [Self::QuotaUsed, Self::IndexedFiles, Self::Connectivity];

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::QuotaUsed => "已用空间",
            Self::IndexedFiles => "索引文件数",
            Self::Connectivity => "连通状态",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BarUnit {
    KiB,
    MiB,
    GiB,
}

impl BarUnit {
    fn choose(max_bytes: u64) -> Self {
        const GIB: u64 = 1024 * 1024 * 1024;
        const MIB: u64 = 1024 * 1024;
        if max_bytes >= GIB {
            Self::GiB
        } else if max_bytes >= MIB {
            Self::MiB
        } else {
            Self::KiB
        }
    }

    pub(crate) fn scale(self, bytes: u64) -> f64 {
        let divisor = match self {
            Self::KiB => 1024.0,
            Self::MiB => 1024.0 * 1024.0,
            Self::GiB => 1024.0 * 1024.0 * 1024.0,
        };
        bytes as f64 / divisor
    }

    pub(crate) const fn suffix(self) -> &'static str {
        match self {
            Self::KiB => "KB",
            Self::MiB => "MB",
            Self::GiB => "GB",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct QuotaBarDatum {
    pub raw_name: String,
    pub label: SharedString,
    pub used_bytes: u64,
    pub total_bytes: Option<u64>,
    pub free_bytes: Option<u64>,
    pub scaled_used: f64,
    pub color_slot: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PieSliceDatum {
    pub label: SharedString,
    pub value: f32,
    pub detail: SharedString,
    pub color_slot: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StorageCardModel {
    pub remote: SidebarRemote,
    pub quota: RemoteQuotaState,
    pub quota_summary: SharedString,
    pub usage_ratio: Option<f32>,
    pub indexed_entries: Option<u64>,
    pub index_label: SharedString,
    pub stale: bool,
    pub can_probe_now: bool,
    pub can_scan_now: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct HomeSummaryViewModel {
    pub missing_rclone: bool,
    pub total_remotes: usize,
    pub connected_remotes: usize,
    pub failed_remotes: usize,
    pub unprobed_remotes: usize,
    pub oauth_count: usize,
    pub app_owned_count: usize,
    pub imported_count: usize,
    pub quota_reported_count: usize,
    pub quota_unsupported_count: usize,
    pub quota_probing_count: usize,
    pub probed_used_bytes: Option<u64>,
    pub probed_total_bytes: Option<u64>,
    pub index_enabled: bool,
    pub index_entries: u64,
    pub index_enabled_accounts: usize,
    pub index_stale: bool,
    pub index_phase_label: &'static str,
    pub active_transfers: usize,
    pub history_total: usize,
    pub history_completed: usize,
    pub history_interrupted: usize,
    pub history_failed: usize,
    pub bar_unit: BarUnit,
    pub quota_bars: Vec<QuotaBarDatum>,
    pub quota_slices: Vec<PieSliceDatum>,
    pub index_slices: Vec<PieSliceDatum>,
    pub connectivity_slices: Vec<PieSliceDatum>,
    pub cards: Vec<StorageCardModel>,
}

impl HomeSummaryViewModel {
    pub(crate) fn build(
        state: &SessionState,
        active_transfers: usize,
        history: &TransferHistory,
    ) -> Self {
        let remotes = state.sidebar_remotes();
        let snapshot = state.index_snapshot();
        let scanning = state.scanning().is_some();
        let index_phase_label = index_phase(snapshot, scanning).label();

        let total_remotes = remotes.len();
        let mut connected_remotes = 0usize;
        let mut failed_remotes = 0usize;
        let mut unprobed_remotes = 0usize;
        let mut oauth_count = 0usize;
        let mut app_owned_count = 0usize;
        let mut imported_count = 0usize;

        let mut quota_reported_count = 0usize;
        let mut quota_unsupported_count = 0usize;
        let mut quota_probing_count = 0usize;
        let mut used_sum: u64 = 0;
        let mut used_seen = false;
        let mut total_sum: u64 = 0;
        let mut total_seen = false;

        struct RawQuotaBar {
            raw_name: String,
            label: SharedString,
            used: u64,
            total: Option<u64>,
            free: Option<u64>,
            slot: usize,
        }

        let mut raw_bars: Vec<RawQuotaBar> = Vec::new();
        let mut index_slices: Vec<PieSliceDatum> = Vec::new();
        let mut cards: Vec<StorageCardModel> = Vec::with_capacity(remotes.len());

        for (ix, remote) in remotes.into_iter().enumerate() {
            match remote.probe_status {
                ProbeStatus::Connected => connected_remotes += 1,
                ProbeStatus::Failed => failed_remotes += 1,
                ProbeStatus::Unprobed => unprobed_remotes += 1,
            }
            match remote.source {
                RemoteSource::ManagedOAuth => oauth_count += 1,
                RemoteSource::AppOwned => app_owned_count += 1,
                RemoteSource::Imported => imported_count += 1,
            }

            let quota = state.remote_quota(&remote.raw_name).clone();
            let mut usage_ratio = None;
            let quota_summary = match &quota {
                RemoteQuotaState::Unprobed => {
                    if matches!(remote.source, RemoteSource::ManagedOAuth) {
                        SharedString::from("完成实时授权后可检测配额")
                    } else {
                        SharedString::from("尚未探测配额")
                    }
                }
                RemoteQuotaState::Probing => {
                    quota_probing_count += 1;
                    SharedString::from("正在读取容量配额…")
                }
                RemoteQuotaState::Unsupported => {
                    quota_unsupported_count += 1;
                    SharedString::from("该协议不提供容量配额接口")
                }
                RemoteQuotaState::Unavailable => SharedString::from("容量暂不可用（可重新检测）"),
                RemoteQuotaState::Available(q) => {
                    quota_reported_count += 1;
                    if let Some(used) = q.used_bytes {
                        used_sum = used_sum.saturating_add(used);
                        used_seen = true;
                        raw_bars.push(RawQuotaBar {
                            raw_name: remote.raw_name.clone(),
                            label: SharedString::from(remote.display_name.clone()),
                            used,
                            total: q.total_bytes,
                            free: q.free_bytes,
                            slot: ix,
                        });
                    }
                    if let Some(total) = q.total_bytes {
                        total_sum = total_sum.saturating_add(total);
                        total_seen = true;
                    }
                    if let (Some(used), Some(total)) = (q.used_bytes, q.total_bytes) {
                        if total > 0 {
                            usage_ratio = Some((used as f64 / total as f64).clamp(0.0, 1.0) as f32);
                        }
                        let free_part = q
                            .free_bytes
                            .map(|f| format!(" · 剩余 {}", human_bytes(f)))
                            .unwrap_or_default();
                        SharedString::from(format!(
                            "已用 {} / {}{free_part}",
                            human_bytes(used),
                            human_bytes(total)
                        ))
                    } else if let Some(used) = q.used_bytes {
                        SharedString::from(format!("已用 {}（未报告总容量）", human_bytes(used)))
                    } else if let Some(free) = q.free_bytes {
                        SharedString::from(format!("剩余 {}（未报告已用容量）", human_bytes(free)))
                    } else {
                        SharedString::from("已响应配额接口，未包含可用数字")
                    }
                }
            };

            let account = snapshot.account_or_default(&remote.raw_name);
            let indexed_entries = account.enabled.then_some(account.entry_count);
            if account.enabled && account.entry_count > 0 {
                index_slices.push(PieSliceDatum {
                    label: SharedString::from(remote.display_name.clone()),
                    value: account.entry_count as f32,
                    detail: SharedString::from(format!("{} 个文件", account.entry_count)),
                    color_slot: ix,
                });
            }
            let index_label = if !snapshot.enabled {
                SharedString::from("总索引未开启")
            } else if !account.enabled {
                SharedString::from("该盘未启用索引")
            } else {
                SharedString::from(account.detail_label())
            };

            let can_probe_now = !matches!(remote.source, RemoteSource::ManagedOAuth)
                && !matches!(quota, RemoteQuotaState::Probing);
            let can_scan_now = snapshot.enabled && account.enabled && !scanning;

            cards.push(StorageCardModel {
                remote,
                quota,
                quota_summary,
                usage_ratio,
                indexed_entries,
                index_label,
                stale: account.stale,
                can_probe_now,
                can_scan_now,
            });
        }

        let max_used = raw_bars.iter().map(|b| b.used).max().unwrap_or(0);
        let bar_unit = BarUnit::choose(max_used);

        let quota_bars: Vec<QuotaBarDatum> = raw_bars
            .iter()
            .map(|b| QuotaBarDatum {
                raw_name: b.raw_name.clone(),
                label: b.label.clone(),
                used_bytes: b.used,
                total_bytes: b.total,
                free_bytes: b.free,
                scaled_used: bar_unit.scale(b.used),
                color_slot: b.slot,
            })
            .collect();

        let quota_slices: Vec<PieSliceDatum> = raw_bars
            .iter()
            .filter(|b| b.used > 0)
            .map(|b| PieSliceDatum {
                label: b.label.clone(),
                value: b.used as f32,
                detail: human_bytes(b.used),
                color_slot: b.slot,
            })
            .collect();

        let mut connectivity_slices = Vec::new();
        if connected_remotes > 0 {
            connectivity_slices.push(PieSliceDatum {
                label: SharedString::from("已连接（已实测）"),
                value: connected_remotes as f32,
                detail: SharedString::from(format!("{connected_remotes} 个")),
                color_slot: 1, // success green
            });
        }
        if unprobed_remotes > 0 {
            connectivity_slices.push(PieSliceDatum {
                label: SharedString::from("尚未检测"),
                value: unprobed_remotes as f32,
                detail: SharedString::from(format!("{unprobed_remotes} 个")),
                color_slot: 4, // subtle/muted
            });
        }
        if failed_remotes > 0 {
            connectivity_slices.push(PieSliceDatum {
                label: SharedString::from("连接失败 / 需认证"),
                value: failed_remotes as f32,
                detail: SharedString::from(format!("{failed_remotes} 个")),
                color_slot: 3, // danger rose
            });
        }

        let mut history_completed = 0usize;
        let mut history_interrupted = 0usize;
        let mut history_failed = 0usize;
        for record in &history.records {
            match record.state {
                CopyRecordState::Completed => history_completed += 1,
                CopyRecordState::Interrupted | CopyRecordState::Cancelled => {
                    history_interrupted += 1;
                }
                CopyRecordState::Failed => history_failed += 1,
            }
        }

        Self {
            missing_rclone: matches!(
                state.connection(),
                Connection::MissingRclone | Connection::Broken(_)
            ),
            total_remotes,
            connected_remotes,
            failed_remotes,
            unprobed_remotes,
            oauth_count,
            app_owned_count,
            imported_count,
            quota_reported_count,
            quota_unsupported_count,
            quota_probing_count,
            probed_used_bytes: used_seen.then_some(used_sum),
            probed_total_bytes: total_seen.then_some(total_sum),
            index_enabled: snapshot.enabled,
            index_entries: snapshot.entries,
            index_enabled_accounts: snapshot.enabled_count(),
            index_stale: snapshot.any_stale(),
            index_phase_label,
            active_transfers,
            history_total: history.records.len(),
            history_completed,
            history_interrupted,
            history_failed,
            bar_unit,
            quota_bars,
            quota_slices,
            index_slices,
            connectivity_slices,
            cards,
        }
    }

    pub(crate) fn effective_pie_metric(&self, requested: Option<HomePieMetric>) -> HomePieMetric {
        if let Some(explicit) = requested {
            return explicit;
        }
        if !self.quota_slices.is_empty() {
            HomePieMetric::QuotaUsed
        } else if !self.index_slices.is_empty() {
            HomePieMetric::IndexedFiles
        } else {
            HomePieMetric::Connectivity
        }
    }

    pub(crate) fn slices_for(&self, metric: HomePieMetric) -> &[PieSliceDatum] {
        match metric {
            HomePieMetric::QuotaUsed => &self.quota_slices,
            HomePieMetric::IndexedFiles => &self.index_slices,
            HomePieMetric::Connectivity => &self.connectivity_slices,
        }
    }
}

pub(crate) struct HomeView {
    store: Entity<SessionStore>,
    active_transfers: usize,
    history: TransferHistory,
    selected_pie_metric: Option<HomePieMetric>,
    _subscriptions: Vec<Subscription>,
}

impl HomeView {
    pub(crate) fn new(store: Entity<SessionStore>, cx: &mut Context<Self>) -> Self {
        let sub = cx.subscribe(&store, |_this, _store, _event: &StoreEvent, cx| {
            cx.notify();
        });
        Self {
            store,
            active_transfers: 0,
            history: TransferHistory::default(),
            selected_pie_metric: None,
            _subscriptions: vec![sub],
        }
    }

    pub(crate) fn set_transfer_summary(
        &mut self,
        active_transfers: usize,
        history: TransferHistory,
        cx: &mut Context<Self>,
    ) {
        self.active_transfers = active_transfers;
        self.history = history;
        cx.notify();
    }

    fn slot_color(slot: usize, palette: &Palette) -> Hsla {
        match slot % 5 {
            0 => palette.accent,
            1 => palette.success,
            2 => palette.amber,
            3 => palette.danger,
            _ => palette.accent_text,
        }
    }

    fn render_kpi_card(
        title: &'static str,
        value: String,
        subtitle: String,
        accent_color: Hsla,
        palette: &Palette,
    ) -> Div {
        v_flex()
            .flex_1()
            .min_w(px(180.))
            .gap_1p5()
            .p_3p5()
            .rounded(px(10.))
            .bg(palette.elevated_bg)
            .border_1()
            .border_color(palette.border)
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .font_medium()
                            .text_color(palette.text_muted)
                            .child(title),
                    )
                    .child(div().size(px(7.)).rounded_full().bg(accent_color)),
            )
            .child(
                div()
                    .text_xl()
                    .font_semibold()
                    .font_features(tabular_figures())
                    .text_color(palette.text)
                    .truncate()
                    .child(value),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(palette.text_subtle)
                    .truncate()
                    .child(subtitle),
            )
    }

    fn render_onboarding_hero(
        &self,
        vm: &HomeSummaryViewModel,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let store_add = self.store.clone();
        let store_settings = self.store.clone();
        v_flex()
            .w_full()
            .gap_3()
            .p_5()
            .rounded(px(12.))
            .bg(palette.elevated_bg)
            .border_1()
            .border_color(palette.border)
            .child(
                h_flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .size(px(44.))
                            .rounded(px(12.))
                            .bg(palette.accent_soft)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Icon::new(IconName::Cloud)
                                    .large()
                                    .text_color(palette.accent_text),
                            ),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_base()
                                    .font_semibold()
                                    .text_color(palette.text)
                                    .child(if vm.missing_rclone {
                                        "尚未检测到本机 rclone (>= 1.76.0)"
                                    } else {
                                        "欢迎使用 Olyvo · 连接你的多云盘空间"
                                    }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(palette.text_muted)
                                    .child(if vm.missing_rclone {
                                        "Olyvo 依赖本机 rclone 只读浏览云盘并在显式确认后安全复制。请先在「设置 → 存储配置与诊断」确认安装情况。"
                                    } else {
                                        "添加任意云存储后，首页将实时呈现各盘容量配额图表、连通状态、本机索引与近期传输记录。"
                                    }),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .when(!vm.missing_rclone, |row| {
                        row.child(
                            Button::new("home-hero-add-cloud")
                                .primary()
                                .small()
                                .icon(IconName::Plus)
                                .label("添加网盘")
                                .on_click(move |_, _, cx| {
                                    store_add.update(cx, |s, cx| {
                                        s.dispatch(
                                            Command::SetWorkspaceView(WorkspaceView::AddCloud),
                                            cx,
                                        );
                                    });
                                }),
                        )
                    })
                    .child(
                        Button::new("home-hero-open-settings")
                            .small()
                            .icon(IconName::Settings)
                            .label(if vm.missing_rclone {
                                "前往设置检查环境"
                            } else {
                                "打开设置"
                            })
                            .accessibility_label(if vm.missing_rclone {
                                "前往设置检查环境"
                            } else {
                                "打开设置"
                            })
                            .on_click(move |_, _, cx| {
                                store_settings.update(cx, |s, cx| {
                                    s.dispatch(
                                        Command::SetWorkspaceView(WorkspaceView::Settings),
                                        cx,
                                    );
                                });
                            }),
                    )
                    .when(vm.missing_rclone, |row| {
                        row.child(
                            Button::new("home-hero-reprobe")
                                .primary()
                                .small()
                                .icon(IconName::RefreshCw)
                                .label("重新检测 rclone")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.store
                                        .update(cx, |s, cx| s.dispatch(Command::Probe, cx));
                                })),
                        )
                    }),
            )
    }

    fn render_bar_chart_card(
        &self,
        vm: &HomeSummaryViewModel,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let unit_suffix = vm.bar_unit.suffix();
        let card = v_flex()
            .w_full()
            .h_full()
            .min_w_0()
            .gap_2p5()
            .p_4()
            .rounded(px(12.))
            .bg(palette.elevated_bg)
            .border_1()
            .border_color(palette.border)
            .child(
                h_flex()
                    .w_full()
                    .min_h(px(38.))
                    .items_start()
                    .justify_between()
                    .gap_2()
                    .child(
                        v_flex()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_sm()
                                    .font_semibold()
                                    .text_color(palette.text)
                                    .child(format!("云盘已用空间对比 ({unit_suffix})")),
                            )
                            .child(div().text_xs().text_color(palette.text_muted).child(
                                if vm.quota_reported_count > 0 {
                                    format!(
                                        "仅统计已通过 rclone about 实测返回容量数据的 {} 个云盘",
                                        vm.quota_reported_count
                                    )
                                } else {
                                    "仅展示真实探测到的云盘容量，绝不猜测或凑数".to_owned()
                                },
                            )),
                    )
                    .when(vm.quota_probing_count > 0, |row| {
                        row.child(
                            h_flex()
                                .items_center()
                                .gap_1()
                                .child(Spinner::new().small())
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.text_muted)
                                        .child("探测中…"),
                                ),
                        )
                    }),
            );

        if vm.quota_bars.is_empty() {
            return card.child(
                v_flex()
                    .w_full()
                    .h(px(210.))
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .rounded(px(8.))
                    .bg(palette.card_bg)
                    .border_1()
                    .border_color(palette.border)
                    .child(div().text_xs().text_color(palette.text_muted).child(
                        if vm.total_remotes == 0 {
                            "添加并连接云盘后，这里会展示真实容量柱状图"
                        } else if vm.quota_unsupported_count == vm.total_remotes {
                            "当前所有云盘协议均未提供配额接口"
                        } else {
                            "暂无可用配额数字，可点击探测当前存储容量"
                        },
                    ))
                    .when(vm.total_remotes > 0, |box_div| {
                        box_div.child(
                            Button::new("home-bar-probe-now")
                                .small()
                                .icon(IconName::RefreshCw)
                                .label("探测存储容量")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.store.update(cx, |s, cx| {
                                        s.dispatch(
                                            Command::RefreshQuotas {
                                                only_unprobed: false,
                                            },
                                            cx,
                                        );
                                    });
                                })),
                        )
                    }),
            );
        }

        let p_copy = *palette;
        let chart = BarChart::new(vm.quota_bars.clone())
            .id("home-quota-bar-chart")
            .name("已用空间")
            .band(|d| d.label.clone())
            .value(|d| d.scaled_used)
            .value_axis(true)
            .value_tick_count(4)
            .value_tick_format(move |v| format!("{v:.1} {unit_suffix}"))
            .tooltip_value(|d, _| {
                if let Some(total) = d.total_bytes {
                    SharedString::from(format!(
                        "{} / {}",
                        human_bytes(d.used_bytes),
                        human_bytes(total)
                    ))
                } else {
                    human_bytes(d.used_bytes)
                }
            })
            .fill(move |d, _, _, _| Self::slot_color(d.color_slot, &p_copy))
            .corner_radii(Corners {
                top_left: px(6.),
                top_right: px(6.),
                bottom_left: px(0.),
                bottom_right: px(0.),
            })
            .max_band_width(px(44.))
            .min_length(4.);

        card.child(div().w_full().h(px(210.)).child(chart))
    }

    fn render_pie_chart_card(
        &self,
        vm: &HomeSummaryViewModel,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let active_metric = vm.effective_pie_metric(self.selected_pie_metric);
        let slices = vm.slices_for(active_metric).to_vec();

        let mut metric_tabs = h_flex()
            .gap_1()
            .p(px(2.))
            .rounded(px(7.))
            .bg(palette.card_bg);
        for metric in HomePieMetric::ALL {
            let active = metric == active_metric;
            metric_tabs = metric_tabs.child(
                div()
                    .id(SharedString::from(format!("home-pie-{}", metric.label())))
                    .px_2()
                    .py_0p5()
                    .rounded(px(5.))
                    .cursor_pointer()
                    .text_xs()
                    .when(active, |d| {
                        d.bg(palette.selected_bg)
                            .font_semibold()
                            .text_color(palette.accent_text)
                    })
                    .when(!active, |d| {
                        d.text_color(palette.text_muted)
                            .hover(|s| s.bg(palette.hover_bg).text_color(palette.text))
                    })
                    .child(metric.label())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected_pie_metric = Some(metric);
                        cx.notify();
                    })),
            );
        }

        let card = v_flex()
            .w_full()
            .h_full()
            .min_w_0()
            .gap_2p5()
            .p_4()
            .rounded(px(12.))
            .bg(palette.elevated_bg)
            .border_1()
            .border_color(palette.border)
            .child(
                h_flex()
                    .w_full()
                    .min_h(px(38.))
                    .items_start()
                    .justify_between()
                    .gap_2()
                    .child(
                        v_flex()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_sm()
                                    .font_semibold()
                                    .text_color(palette.text)
                                    .child("空间与状态分布"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(palette.text_muted)
                                    .child("按已用空间、索引文件数或连通状态占比展示"),
                            ),
                    )
                    .child(metric_tabs),
            );

        if slices.is_empty() {
            return card.child(
                div()
                    .w_full()
                    .h(px(210.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(8.))
                    .bg(palette.card_bg)
                    .border_1()
                    .border_color(palette.border)
                    .child(div().text_xs().text_color(palette.text_muted).child(
                        match active_metric {
                            HomePieMetric::QuotaUsed => "尚无已用的云盘配额字节数据",
                            HomePieMetric::IndexedFiles => "尚无已收录的本地文件名索引数据",
                            HomePieMetric::Connectivity => "暂无已配置的云存储空间",
                        },
                    )),
            );
        }

        let p_copy = *palette;
        let pie = PieChart::new(slices.clone())
            .id(SharedString::from(format!(
                "home-pie-chart-{}",
                active_metric.label()
            )))
            .inner_radius_ratio(0.62)
            .pad_angle(0.03)
            .value(|d| d.value)
            .color(move |d| Self::slot_color(d.color_slot, &p_copy))
            .tooltip_name(|d| d.label.clone())
            .tooltip_value(|d, _, pct| SharedString::from(format!("{} ({pct:.1}%)", d.detail)));

        let mut legend = v_flex().flex_1().min_w_0().gap_2().justify_center();
        for slice in &slices {
            legend = legend.child(
                h_flex()
                    .w_full()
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
                                    .rounded_full()
                                    .flex_shrink_0()
                                    .bg(Self::slot_color(slice.color_slot, palette)),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .text_color(palette.text)
                                    .child(slice.label.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .font_features(tabular_figures())
                            .text_color(palette.text_muted)
                            .child(slice.detail.clone()),
                    ),
            );
        }

        card.child(
            h_flex()
                .w_full()
                .h(px(210.))
                .items_center()
                .gap_4()
                .child(div().w(px(190.)).h(px(190.)).flex_shrink_0().child(pie))
                .child(legend),
        )
    }

    fn render_storage_card(
        &self,
        model: &StorageCardModel,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let remote = &model.remote;
        let (dot_color, status_text) =
            crate::views::sidebar::probe_indicator(remote.probe_status, palette);
        let source_badge = match remote.source {
            RemoteSource::ManagedOAuth => "OAuth Keychain",
            RemoteSource::AppOwned => "应用独占 0600",
            RemoteSource::Imported => "本机导入",
        };
        let raw_browse = remote.raw_name.clone();
        let raw_scan = remote.raw_name.clone();
        let raw_probe = remote.raw_name.clone();

        let bar_color = match model.usage_ratio {
            Some(r) if r >= 0.92 => palette.danger,
            Some(r) if r >= 0.80 => palette.amber,
            _ => palette.accent,
        };

        v_flex()
            .flex_1()
            .min_w(px(300.))
            .gap_2p5()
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
                        h_flex()
                            .min_w_0()
                            .items_center()
                            .gap_2()
                            .child(
                                Icon::new(remote_icon(remote))
                                    .small()
                                    .text_color(palette.accent_text),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .font_semibold()
                                    .text_color(palette.text)
                                    .child(SharedString::from(remote.display_name.clone())),
                            )
                            .when_some(remote.backend.clone(), |row, backend| {
                                row.child(
                                    div()
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded(px(5.))
                                        .bg(palette.card_bg)
                                        .text_xs()
                                        .text_color(palette.text_muted)
                                        .child(backend),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .px_2()
                            .py_0p5()
                            .rounded(px(999.))
                            .bg(palette.card_bg)
                            .border_1()
                            .border_color(palette.border)
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child(source_badge),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1p5()
                            .child(div().size(px(7.)).rounded_full().bg(dot_color))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(palette.text_muted)
                                    .child(status_text),
                            ),
                    )
                    .when(remote.display_name != remote.raw_name, |row| {
                        row.child(
                            div()
                                .text_xs()
                                .text_color(palette.text_subtle)
                                .truncate()
                                .child(SharedString::from(remote.raw_name.clone())),
                        )
                    }),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap_1()
                    .child(
                        div()
                            .w_full()
                            .h(px(6.))
                            .rounded_full()
                            .bg(palette.card_bg)
                            .overflow_hidden()
                            .when_some(model.usage_ratio, |bar, ratio| {
                                bar.child(
                                    div()
                                        .h_full()
                                        .w(relative(ratio.clamp(0.02, 1.0)))
                                        .rounded_full()
                                        .bg(bar_color),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_features(tabular_figures())
                            .text_color(palette.text_muted)
                            .truncate()
                            .child(model.quota_summary.clone()),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .pt_1()
                    .border_t_1()
                    .border_color(palette.border)
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_features(tabular_figures())
                            .text_xs()
                            .text_color(if model.stale {
                                palette.amber
                            } else {
                                palette.text_subtle
                            })
                            .child(model.index_label.clone()),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .gap_1()
                            .when(model.can_probe_now, |row| {
                                row.child(
                                    Button::new(SharedString::from(format!(
                                        "home-card-probe-{}",
                                        remote.raw_name
                                    )))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::RefreshCw)
                                    .tooltip("检测此云盘连接与容量")
                                    .accessibility_label(format!(
                                        "检测 {} 连接与容量",
                                        remote.display_name
                                    ))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let r1 = raw_probe.clone();
                                        let r2 = raw_probe.clone();
                                        this.store.update(cx, |s, cx| {
                                            s.dispatch(Command::ProbeSingleRemote(r1), cx);
                                            s.dispatch(Command::RefreshRemoteQuota(r2), cx);
                                        });
                                    })),
                                )
                            })
                            .when(model.can_scan_now, |row| {
                                row.child(
                                    Button::new(SharedString::from(format!(
                                        "home-card-scan-{}",
                                        remote.raw_name
                                    )))
                                    .ghost()
                                    .xsmall()
                                    .label("扫描索引")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let target = raw_scan.clone();
                                        this.store.update(cx, |s, cx| {
                                            s.set_account_indexing(target, true, cx);
                                            s.start_index_scan(cx);
                                        });
                                    })),
                                )
                            })
                            .child(
                                Button::new(SharedString::from(format!(
                                    "home-card-browse-{}",
                                    remote.raw_name
                                )))
                                .small()
                                .label("浏览")
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        let target = raw_browse.clone();
                                        this.store.update(cx, |s, cx| {
                                            s.dispatch(Command::SelectAccount(target), cx);
                                        });
                                    },
                                )),
                            ),
                    ),
            )
    }
}

impl Render for HomeView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::current(cx);
        let vm = {
            let state = self.store.read(cx).state();
            HomeSummaryViewModel::build(state, self.active_transfers, &self.history)
        };

        let quota_value = match (vm.probed_used_bytes, vm.probed_total_bytes) {
            (Some(used), Some(total)) => {
                format!("{} / {}", human_bytes(used), human_bytes(total))
            }
            (Some(used), None) => format!("已用 {}", human_bytes(used)),
            (None, _) => {
                if vm.quota_probing_count > 0 {
                    "探测中…".to_owned()
                } else if vm.total_remotes == 0 {
                    "暂无数据".to_owned()
                } else if vm.quota_unsupported_count == vm.total_remotes {
                    "协议不支持".to_owned()
                } else {
                    "待探测".to_owned()
                }
            }
        };
        let quota_subtitle = if vm.quota_reported_count > 0 {
            format!("{} 个云盘已返回实时配额", vm.quota_reported_count)
        } else {
            "支持配额的协议可实时查询容量".to_owned()
        };

        let index_value = if vm.index_enabled {
            format!("{} 个文件", vm.index_entries)
        } else {
            "未开启".to_owned()
        };
        let index_subtitle = if vm.index_enabled {
            format!(
                "{} · {} 个盘启用{}",
                vm.index_phase_label,
                vm.index_enabled_accounts,
                if vm.index_stale { " · 含过期" } else { "" }
            )
        } else {
            "Opt-in 默认关闭 · 可在设置启用".to_owned()
        };

        let transfer_value = if vm.active_transfers > 0 {
            format!("{} 进行中", vm.active_transfers)
        } else {
            format!("{} 条记录", vm.history_total)
        };
        let transfer_subtitle = format!(
            "完成 {} · 待重试 {} · 异常 {}",
            vm.history_completed, vm.history_interrupted, vm.history_failed
        );

        let kpis = h_flex()
            .w_full()
            .flex_wrap()
            .gap_3()
            .child(Self::render_kpi_card(
                "已连接存储",
                format!("{} / {}", vm.connected_remotes, vm.total_remotes),
                format!(
                    "OAuth {} · 独占 {} · 导入 {}",
                    vm.oauth_count, vm.app_owned_count, vm.imported_count
                ),
                if vm.connected_remotes > 0 {
                    palette.success
                } else {
                    palette.text_subtle
                },
                &palette,
            ))
            .child(Self::render_kpi_card(
                "已探明容量",
                quota_value,
                quota_subtitle,
                palette.accent,
                &palette,
            ))
            .child(Self::render_kpi_card(
                "本地文件名索引",
                index_value,
                index_subtitle,
                if vm.index_stale {
                    palette.amber
                } else if vm.index_enabled {
                    palette.success
                } else {
                    palette.text_subtle
                },
                &palette,
            ))
            .child(Self::render_kpi_card(
                "近期传输",
                transfer_value,
                transfer_subtitle,
                if vm.history_interrupted > 0 || vm.history_failed > 0 {
                    palette.amber
                } else {
                    palette.accent
                },
                &palette,
            ));

        let mut content = v_flex()
            .w_full()
            .max_w(px(1160.))
            .mx_auto()
            .gap_4()
            .child(kpis);

        if vm.total_remotes == 0 || vm.missing_rclone {
            content = content.child(self.render_onboarding_hero(&vm, &palette, cx));
        }

        if vm.total_remotes > 0 {
            content = content.child(
                div()
                    .grid()
                    .grid_cols(2)
                    .w_full()
                    .gap_3()
                    .child(self.render_bar_chart_card(&vm, &palette, cx))
                    .child(self.render_pie_chart_card(&vm, &palette, cx)),
            );

            let mut grid = h_flex().w_full().flex_wrap().gap_3();
            for model in &vm.cards {
                grid = grid.child(self.render_storage_card(model, &palette, cx));
            }
            content = content.child(
                v_flex()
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
                                    .child(format!("所有存储空间（{}）", vm.cards.len())),
                            )
                            .child(
                                Button::new("home-grid-add-cloud")
                                    .ghost()
                                    .small()
                                    .icon(IconName::Plus)
                                    .label("添加网盘")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.store.update(cx, |s, cx| {
                                            s.dispatch(
                                                Command::SetWorkspaceView(WorkspaceView::AddCloud),
                                                cx,
                                            );
                                        });
                                    })),
                            ),
                    )
                    .child(grid),
            );
        }

        div()
            .id("home-overview-scroll")
            .size_full()
            .overflow_y_scroll()
            .p_5()
            .child(content)
    }
}

#[cfg(test)]
mod tests {
    // Explicit imports only: parent `gpui_kit::*` glob shadows `#[test]`.
    use super::{HomePieMetric, HomeSummaryViewModel};
    use crate::session::{
        Command, Connection, Effect, Event, RemoteQuotaState, Route, SessionState,
    };
    use crate::transfer_service::TransferHistory;
    use olyvo_rclone::StorageQuota;

    #[test]
    fn home_summary_reports_honest_quotas_without_inventing_missing_totals() {
        let mut session = SessionState::new(Route::Home);
        let probe_fx = session.apply(Command::Probe);
        let Effect::Probe { request } = probe_fx[0].clone() else {
            panic!("expected probe");
        };
        session.apply_event(Event::ProbeFinished {
            request,
            connection: Connection::Ready,
            version: Some("v1.76.0".to_owned()),
            remotes: vec!["drive".to_owned(), "s3".to_owned()],
        });

        let refresh_fx = session.apply(Command::RefreshQuotas {
            only_unprobed: false,
        });
        let Effect::ProbeQuotas { generation, .. } = refresh_fx[0].clone() else {
            panic!("expected ProbeQuotas");
        };

        // `drive` reports used without total; `s3` reports Unsupported.
        session.apply_event(Event::QuotaFinished {
            generation,
            raw_name: "drive".to_owned(),
            state: RemoteQuotaState::Available(StorageQuota {
                total_bytes: None,
                used_bytes: Some(2 * 1024 * 1024),
                free_bytes: None,
                trashed_bytes: None,
                other_bytes: None,
            }),
        });
        session.apply_event(Event::QuotaFinished {
            generation,
            raw_name: "s3".to_owned(),
            state: RemoteQuotaState::Unsupported,
        });

        let vm = HomeSummaryViewModel::build(&session, 0, &TransferHistory::default());
        assert_eq!(vm.total_remotes, 2);
        assert_eq!(vm.quota_reported_count, 1);
        assert_eq!(vm.quota_unsupported_count, 1);
        assert_eq!(vm.probed_used_bytes, Some(2 * 1024 * 1024));
        assert_eq!(vm.probed_total_bytes, None);
        assert_eq!(vm.quota_bars.len(), 1);
        assert_eq!(vm.cards[0].usage_ratio, None);
        assert!(vm.cards[0].quota_summary.contains("未报告总容量"));
        assert!(vm.cards[1].quota_summary.contains("不提供容量配额"));
    }

    #[test]
    fn pie_metric_smart_fallback_prefers_populated_data_dimension() {
        let mut session = SessionState::new(Route::Home);
        let probe_fx = session.apply(Command::Probe);
        let Effect::Probe { request } = probe_fx[0].clone() else {
            panic!("expected probe");
        };
        session.apply_event(Event::ProbeFinished {
            request,
            connection: Connection::Ready,
            version: Some("v1.76.0".to_owned()),
            remotes: vec!["drive".to_owned()],
        });

        let vm_unprobed = HomeSummaryViewModel::build(&session, 0, &TransferHistory::default());
        assert_eq!(
            vm_unprobed.effective_pie_metric(None),
            HomePieMetric::Connectivity
        );

        let fx = session.apply(Command::RefreshQuotas {
            only_unprobed: false,
        });
        let Effect::ProbeQuotas { generation, .. } = fx[0].clone() else {
            panic!("expected ProbeQuotas");
        };
        session.apply_event(Event::QuotaFinished {
            generation,
            raw_name: "drive".to_owned(),
            state: RemoteQuotaState::Available(StorageQuota {
                total_bytes: Some(1000),
                used_bytes: Some(500),
                free_bytes: Some(500),
                trashed_bytes: None,
                other_bytes: None,
            }),
        });
        let vm_with_quota = HomeSummaryViewModel::build(&session, 0, &TransferHistory::default());
        assert_eq!(
            vm_with_quota.effective_pie_metric(None),
            HomePieMetric::QuotaUsed
        );
        // Explicit override wins even if empty
        assert_eq!(
            vm_with_quota.effective_pie_metric(Some(HomePieMetric::IndexedFiles)),
            HomePieMetric::IndexedFiles
        );
    }
}
