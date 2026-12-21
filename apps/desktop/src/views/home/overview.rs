use super::HomeView;
use super::charts::{
    BarUnit, HomePieMetric, PieSliceDatum, QuotaBarDatum, QuotaWarningLevel, kind_label,
    quota_usage,
};
use super::insights::{DuplicateGroupRow, HomeInsightsState, InsightFileRow, InsightsFailure};
use crate::models::index_model::{IndexPhase, index_phase};
use crate::motion::micro_transition;
use crate::services::transfer_service::TransferHistory;
use crate::session::{
    Command, Connection, ProbeStatus, RemoteQuotaState, RemoteSource, SessionState, SidebarRemote,
    WorkspaceView,
};
use crate::theme::palette::{Palette, tabular_figures};
use crate::views::components::BadgeTone;
use crate::views::format::human_bytes;
use crate::views::sidebar::remote_icon;
use gpui_kit::assets::IconName;
use gpui_kit::base::transition;
use gpui_kit::component::{
    Icon, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_catalog::StorageInsights;
use olyvo_domain::CopyRecordState;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KpiChip {
    pub label: String,
    pub tone: BadgeTone,
}

/// Source-count chips for the "已连接存储" KPI card: only sources with a
/// nonzero count take row space, so `导入 0` never appears.
pub(crate) fn source_count_chips(
    oauth_count: usize,
    app_owned_count: usize,
    imported_count: usize,
) -> Vec<KpiChip> {
    [
        ("OAuth", oauth_count, BadgeTone::Neutral),
        ("独占", app_owned_count, BadgeTone::Accent),
        ("导入", imported_count, BadgeTone::Neutral),
    ]
    .into_iter()
    .filter(|(_, count, _)| *count > 0)
    .map(|(label, count, tone)| KpiChip {
        label: format!("{label} {count}"),
        tone,
    })
    .collect()
}

/// Transfer chips for the "近期传输" KPI card: zero counts are hidden instead of
/// rendering `完成 0` / `待重试 0` / `异常 0`.
pub(crate) fn transfer_count_chips(
    completed: usize,
    interrupted: usize,
    failed: usize,
) -> Vec<KpiChip> {
    [
        ("完成", completed, BadgeTone::Success),
        ("待重试", interrupted, BadgeTone::Warning),
        ("异常", failed, BadgeTone::Danger),
    ]
    .into_iter()
    .filter(|(_, count, _)| *count > 0)
    .map(|(label, count, tone)| KpiChip {
        label: format!("{label} {count}"),
        tone,
    })
    .collect()
}

/// The index KPI row keeps only the enabled-accounts chip while indexing is on;
/// partial/stale/error detail lives on the card dot and its tooltip instead of
/// noisy warning chips.
pub(crate) fn index_kpi_chips(index_enabled: bool, enabled_accounts: usize) -> Vec<KpiChip> {
    if !index_enabled {
        return Vec::new();
    }
    vec![KpiChip {
        label: format!("{enabled_accounts} 个盘启用"),
        tone: BadgeTone::Neutral,
    }]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IndexKpiTone {
    Success,
    Warning,
    Danger,
    Neutral,
}

/// Honest card-dot state for the index KPI: amber while the snapshot is partial
/// or stale, danger on error, green only when indexing is healthy.
pub(crate) fn index_kpi_tone(index_enabled: bool, phase: IndexPhase, stale: bool) -> IndexKpiTone {
    if !index_enabled {
        IndexKpiTone::Neutral
    } else if phase == IndexPhase::Error {
        IndexKpiTone::Danger
    } else if stale || phase == IndexPhase::Partial {
        IndexKpiTone::Warning
    } else {
        IndexKpiTone::Success
    }
}

/// Plain-Chinese hover/accessibility explanation for an index card that is
/// partial, stale, or errored. `None` means the healthy or disabled state has
/// nothing extra to disclose.
pub(crate) fn index_status_tooltip(
    index_enabled: bool,
    phase: IndexPhase,
    stale: bool,
) -> Option<SharedString> {
    if !index_enabled {
        return None;
    }
    let text = match (phase, stale) {
        (IndexPhase::Partial, true) => "索引部分完成，含过期快照；请到设置 → 索引 查看或重建",
        (IndexPhase::Partial, false) => "索引部分完成；请到设置 → 索引 查看或重建",
        (IndexPhase::Error, true) => "索引出错，含过期快照；请到设置 → 索引 查看或重建",
        (IndexPhase::Error, false) => "索引出错；请到设置 → 索引 查看或重建",
        (_, true) => "索引含过期快照；请到设置 → 索引 重建",
        _ => return None,
    };
    Some(SharedString::from(text))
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
    pub index_phase: IndexPhase,
    pub active_transfers: usize,
    pub history_total: usize,
    pub history_completed: usize,
    pub history_interrupted: usize,
    pub history_failed: usize,
    pub bar_unit: BarUnit,
    /// Minimum painted bar length. Zero keeps an explicitly reported zero-used
    /// drive at the baseline instead of drawing GPUI's visibility stub.
    pub quota_bar_min_length: f32,
    pub quota_bars: Vec<QuotaBarDatum>,
    pub quota_slices: Vec<PieSliceDatum>,
    pub index_slices: Vec<PieSliceDatum>,
    pub file_type_slices: Vec<PieSliceDatum>,
    pub connectivity_slices: Vec<PieSliceDatum>,
    pub cards: Vec<StorageCardModel>,
    /// Total indexed bytes and rows behind the file-type slices.
    pub file_type_total: SharedString,
    /// The index was read at all; `false` means "missing database or indexing
    /// off", never "the drives are empty".
    pub insight_indexed: bool,
    /// The answer must be labelled [`SNAPSHOT_LABEL`](super::insights::SNAPSHOT_LABEL).
    pub insight_snapshot_label: bool,
    pub insight_loading: bool,
    pub insight_error: Option<&'static str>,
    pub top_files: Vec<InsightFileRow>,
    pub top_files_truncated: bool,
    pub duplicate_groups: Vec<DuplicateGroupRow>,
    pub duplicate_groups_truncated: bool,
}

impl HomeSummaryViewModel {
    pub(crate) fn build(
        state: &SessionState,
        active_transfers: usize,
        history: &TransferHistory,
        insights: Option<&StorageInsights>,
    ) -> Self {
        let remotes = state.sidebar_remotes();
        let snapshot = state.index_snapshot();
        let scanning = state.scanning().is_some();
        let index_phase = index_phase(snapshot, scanning);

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
            color_slot: usize,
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
            let usage_ratio = match &quota {
                RemoteQuotaState::Available(q) => quota_usage(q.used_bytes, q.total_bytes).ratio,
                _ => None,
            };
            let quota_summary = match &quota {
                RemoteQuotaState::Unprobed => {
                    if matches!(remote.source, RemoteSource::ManagedOAuth) {
                        SharedString::from("完成实时授权后可检测配额")
                    } else {
                        SharedString::from("尚未检测配额")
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
                            color_slot: ix,
                        });
                    }
                    if let Some(total) = q.total_bytes.filter(|total| *total > 0) {
                        total_sum = total_sum.saturating_add(total);
                        total_seen = true;
                    }
                    if usage_ratio.is_some() {
                        let free_part = q
                            .free_bytes
                            .map(|f| format!(" · 剩余 {}", human_bytes(f)))
                            .unwrap_or_default();
                        SharedString::from(format!(
                            "已用 {} / {}{free_part}",
                            human_bytes(q.used_bytes.expect("usage requires used bytes")),
                            human_bytes(q.total_bytes.expect("usage requires total bytes"))
                        ))
                    } else if let Some(total) = q.total_bytes {
                        let used_part = q
                            .used_bytes
                            .map(|used| format!("已用 {} / ", human_bytes(used)))
                            .unwrap_or_default();
                        SharedString::from(format!(
                            "{used_part}{}（总容量无效，无法计算使用率）",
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
                    kind: None,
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
        let has_zero_used = raw_bars.iter().any(|b| b.used == 0);
        // GPUI draws a minimum-length stub for a zero-height bar. That would
        // invent usage where `rclone about` explicitly reported zero, so keep
        // an honest baseline in the comparison chart when such a drive exists.
        let min_used = if has_zero_used { 0. } else { 4. };
        let bar_unit = BarUnit::choose(max_used);

        let quota_bars: Vec<QuotaBarDatum> = raw_bars
            .iter()
            .map(|b| {
                let usage = quota_usage(Some(b.used), b.total);
                QuotaBarDatum {
                    raw_name: b.raw_name.clone(),
                    label: b.label.clone(),
                    used_bytes: b.used,
                    total_bytes: b.total,
                    free_bytes: b.free,
                    scaled_used: bar_unit.scale(b.used),
                    warning_level: usage.level,
                    color_slot: b.color_slot,
                }
            })
            .collect();

        let quota_slices: Vec<PieSliceDatum> = raw_bars
            .iter()
            .filter(|b| b.used > 0)
            .map(|b| PieSliceDatum {
                label: b.label.clone(),
                value: b.used as f32,
                detail: human_bytes(b.used),
                color_slot: b.color_slot,
                kind: None,
            })
            .collect();

        let mut connectivity_slices = Vec::new();
        if connected_remotes > 0 {
            connectivity_slices.push(PieSliceDatum {
                label: SharedString::from("已连接"),
                value: connected_remotes as f32,
                detail: SharedString::from(format!("{connected_remotes} 个")),
                color_slot: 1, // success green
                kind: None,
            });
        }
        if unprobed_remotes > 0 {
            connectivity_slices.push(PieSliceDatum {
                label: SharedString::from("未检测"),
                value: unprobed_remotes as f32,
                detail: SharedString::from(format!("{unprobed_remotes} 个")),
                color_slot: 4, // subtle/muted
                kind: None,
            });
        }
        if failed_remotes > 0 {
            connectivity_slices.push(PieSliceDatum {
                label: SharedString::from("连接失败"),
                value: failed_remotes as f32,
                detail: SharedString::from(format!("{failed_remotes} 个")),
                color_slot: 3, // danger rose
                kind: None,
            });
        }

        // Storage insights (V3-5B). Every slice, row and total below comes from
        // the local index snapshot the view asked for; nothing is estimated and
        // an unread index stays visibly unread.
        let mut file_type_slices: Vec<PieSliceDatum> = Vec::new();
        let mut top_files: Vec<InsightFileRow> = Vec::new();
        let mut duplicate_groups: Vec<DuplicateGroupRow> = Vec::new();
        let mut file_type_total = SharedString::from("尚无本地索引数据");
        let mut insight_indexed = false;
        let mut insight_snapshot_label = false;
        let mut top_files_truncated = false;
        let mut duplicate_groups_truncated = false;
        if let Some(snapshot) = insights {
            insight_indexed = snapshot.indexed;
            insight_snapshot_label = snapshot.needs_snapshot_label();
            let breakdown = &snapshot.breakdown;
            if breakdown.total_files > 0 {
                file_type_total = SharedString::from(format!(
                    "{} · {} 个文件",
                    human_bytes(breakdown.total_bytes),
                    breakdown.total_files
                ));
            }
            // Bytes drive the share; an index where no provider reported a size
            // falls back to the row count so the chart still shows the mix, and
            // says so instead of pretending the bytes are zero.
            let by_bytes = breakdown.total_bytes > 0;
            for (slot, totals) in breakdown
                .kinds
                .iter()
                .filter(|totals| totals.files > 0)
                .enumerate()
            {
                let detail = if by_bytes {
                    format!("{} · {} 个文件", human_bytes(totals.bytes), totals.files)
                } else {
                    format!("{} 个文件（大小未报告）", totals.files)
                };
                file_type_slices.push(PieSliceDatum {
                    label: SharedString::from(kind_label(totals.kind)),
                    value: if by_bytes {
                        totals.bytes as f32
                    } else {
                        totals.files as f32
                    },
                    detail: SharedString::from(detail),
                    color_slot: slot,
                    kind: Some(totals.kind),
                });
            }
            top_files = snapshot
                .largest
                .files
                .iter()
                .map(InsightFileRow::from_largest)
                .collect();
            top_files_truncated = snapshot.largest.truncated;
            duplicate_groups = snapshot
                .duplicates
                .groups
                .iter()
                .map(DuplicateGroupRow::from_group)
                .collect();
            duplicate_groups_truncated = snapshot.duplicates.truncated;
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
            index_phase,
            active_transfers,
            history_total: history.records.len(),
            history_completed,
            history_interrupted,
            history_failed,
            bar_unit,
            quota_bar_min_length: min_used,
            quota_bars,
            quota_slices,
            index_slices,
            file_type_slices,
            connectivity_slices,
            cards,
            file_type_total,
            insight_indexed,
            insight_snapshot_label,
            insight_loading: false,
            insight_error: None,
            top_files,
            top_files_truncated,
            duplicate_groups,
            duplicate_groups_truncated,
        }
    }

    /// Records the view-owned fetch state (loading, failure) that the pure
    /// session snapshot cannot know about.
    pub(crate) fn apply_insights_state(&mut self, state: &HomeInsightsState) {
        self.insight_loading = state.loading;
        self.insight_error = state.failure.map(InsightsFailure::message);
    }

    pub(crate) fn effective_pie_metric(&self, requested: Option<HomePieMetric>) -> HomePieMetric {
        if let Some(explicit) = requested {
            return explicit;
        }
        if !self.quota_slices.is_empty() {
            HomePieMetric::QuotaUsed
        } else if !self.index_slices.is_empty() {
            HomePieMetric::IndexedFiles
        } else if !self.file_type_slices.is_empty() {
            HomePieMetric::FileTypes
        } else {
            HomePieMetric::Connectivity
        }
    }

    pub(crate) fn slices_for(&self, metric: HomePieMetric) -> &[PieSliceDatum] {
        match metric {
            HomePieMetric::QuotaUsed => &self.quota_slices,
            HomePieMetric::IndexedFiles => &self.index_slices,
            HomePieMetric::FileTypes => &self.file_type_slices,
            HomePieMetric::Connectivity => &self.connectivity_slices,
        }
    }

    /// Honest empty-state text for one breakdown dimension.
    pub(super) fn empty_slice_text(&self, metric: HomePieMetric) -> &'static str {
        match metric {
            HomePieMetric::QuotaUsed => "尚无已用的云盘配额字节数据",
            HomePieMetric::IndexedFiles => "尚无已收录的本地文件名索引数据",
            HomePieMetric::FileTypes => {
                if !self.insight_indexed {
                    "本地索引未开启，未读取任何文件信息"
                } else {
                    "本地索引中还没有可归类的文件"
                }
            }
            HomePieMetric::Connectivity => "暂无已配置的云存储空间",
        }
    }
}

impl HomeView {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_kpi_card(
        id: &'static str,
        title: &'static str,
        value: String,
        subtitle: AnyElement,
        accent_color: Hsla,
        palette: &Palette,
        tooltip: Option<SharedString>,
    ) -> AnyElement {
        let card = v_flex()
            .id(id)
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
            .child(subtitle);
        match tooltip {
            Some(text) => {
                let aria = text.clone();
                card.aria_label(aria)
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(text.clone())
                            .text_xs()
                            .line_height(relative(1.35))
                            .whitespace_normal()
                            .max_w(px(320.))
                            .py_1()
                            .build(window, cx)
                    })
                    .into_any_element()
            }
            None => card.into_any_element(),
        }
    }

    pub(super) fn render_onboarding_hero(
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
                                        "未检测到本机 rclone（≥ 1.76）"
                                    } else {
                                        "欢迎使用 Olyvo · 连接你的多云盘空间"
                                    }),
                            )
                            .child(div().text_xs().text_color(palette.text_muted).child(
                                if vm.missing_rclone {
                                    "需要本机 rclone；请到 设置 → 存储 检查安装。"
                                } else {
                                    "添加云存储后，这里显示配额、连通状态、索引与传输。"
                                },
                            )),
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

    pub(super) fn render_storage_card(
        &self,
        model: &StorageCardModel,
        palette: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let remote = &model.remote;
        let (dot_color, status_text) =
            crate::views::sidebar::probe_indicator(remote.probe_status, palette);
        let source_badge = match remote.source {
            RemoteSource::ManagedOAuth => "OAuth 登录",
            RemoteSource::AppOwned => "Olyvo 配置",
            RemoteSource::Imported => "本机导入",
        };
        let raw_browse = remote.raw_name.clone();
        let raw_scan = remote.raw_name.clone();
        let raw_probe = remote.raw_name.clone();

        let bar_color = match model.usage_ratio {
            Some(ratio) => QuotaWarningLevel::from_ratio(ratio).color(palette),
            None => palette.text_subtle,
        };
        // Reported usage changes when a quota probe answers; the fill grows to
        // the new fraction over `micro_transition` instead of jumping, and
        // Reduce Motion adopts it in a single frame.
        let bar_fraction = transition(
            (
                SharedString::from(format!("home-quota-bar-{}", remote.raw_name)),
                "width",
            ),
            model.usage_ratio.unwrap_or_default(),
            micro_transition(cx.reduce_motion()),
            window,
            cx,
        );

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
                                Icon::new(remote_icon(remote)).small().when(
                                    remote
                                        .backend
                                        .as_deref()
                                        .and_then(
                                            crate::views::provider_icons::provider_for_backend,
                                        )
                                        .is_none(),
                                    |icon| icon.text_color(palette.accent_text),
                                ),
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
                            .when_some(model.usage_ratio, |bar, _| {
                                bar.child(
                                    div()
                                        .h_full()
                                        .w(relative(bar_fraction))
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
