//! Arc Home Overview page (`WorkspaceView::Home`): real storage capacity
//! visualization (`BarChart`), multi-dimensional breakdown (`PieChart`), live
//! account health, local catalog summary, and quick actions per managed space.
//!
//! Strictly obeys `AGENTS.md` Rule #3: never invents quota figures for
//! unprobed or unsupported remotes, and never claims a remote is connected
//! without a live probe.
//!
//! The storage-insights section (V3-5B) answers three questions from the local
//! filename index only: the file-type breakdown feeds the existing breakdown
//! chart, and the biggest files plus the duplicate candidates are listed for
//! inspection. It asks the index once when Home is shown and again only on an
//! explicit refresh, never lists a remote, never removes or dedupes anything,
//! and labels every panel "仅基于当前本地索引快照" while the index is partial or
//! stale.

use crate::models::index_model::{IndexFailure, index_phase};
use crate::models::search_model::hit_cloud_path;
use crate::services::catalog_service::{InsightsAnswer, InsightsService};
use crate::services::transfer_service::TransferHistory;
use crate::session::{
    Command, Connection, ProbeStatus, RemoteQuotaState, RemoteSource, SessionState, SidebarRemote,
    WorkspaceView,
};
use crate::store::{SessionStore, StoreEvent};
use crate::theme::palette::{Palette, tabular_figures};
use crate::views::command_search::format_epoch_utc;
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
use olyvo_catalog::{
    DuplicateCopy, DuplicateGroup, FileKind, LargestFile, SearchHit, StorageInsights,
};
use olyvo_domain::CopyRecordState;
use std::sync::mpsc::{Receiver, TryRecvError};

/// Shown on every insights panel while the index is partial or stale, so a
/// number read from an unfinished scan is never presented as the whole picture.
const SNAPSHOT_LABEL: &str = "仅基于当前本地索引快照";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HomePieMetric {
    QuotaUsed,
    IndexedFiles,
    FileTypes,
    Connectivity,
}

impl HomePieMetric {
    pub(crate) const ALL: [Self; 4] = [
        Self::QuotaUsed,
        Self::IndexedFiles,
        Self::FileTypes,
        Self::Connectivity,
    ];

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::QuotaUsed => "已用空间",
            Self::IndexedFiles => "索引文件数",
            Self::FileTypes => "文件类型",
            Self::Connectivity => "连通状态",
        }
    }
}

/// Chinese label for one indexed kind. The catalog crate owns the stable
/// [`FileKind`] tokens; the wording of them belongs to the view.
pub(crate) const fn kind_label(kind: FileKind) -> &'static str {
    match kind {
        FileKind::Image => "图片",
        FileKind::Video => "视频",
        FileKind::Audio => "音频",
        FileKind::Document => "文档",
        FileKind::Archive => "压缩包",
        FileKind::Code => "代码",
        FileKind::Other => "其他",
    }
}

/// One indexed file the insights lists can act on.
///
/// `name`/`account` are the display strings; the `Debug` implementation prints
/// lengths only so a diagnostic line can never carry a filename.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct InsightFileRow {
    pub name: SharedString,
    pub account: SharedString,
    pub size_label: SharedString,
    pub modified_label: SharedString,
    /// Identity the existing reveal action consumes. Only account, path and name
    /// are read from it; the row ids are unused by that action, exactly like the
    /// Recent view's adapter.
    pub hit: SearchHit,
}

impl std::fmt::Debug for InsightFileRow {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("InsightFileRow")
            .field("size_label", &self.size_label)
            .field("modified_label", &self.modified_label)
            .finish_non_exhaustive()
    }
}

/// One group of rows that share a normalized name and a size.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct DuplicateGroupRow {
    pub name: SharedString,
    pub size_label: SharedString,
    pub copies: Vec<InsightFileRow>,
    /// The catalog bounded the copies it returned; more exist.
    pub truncated: bool,
}

impl std::fmt::Debug for DuplicateGroupRow {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DuplicateGroupRow")
            .field("size_label", &self.size_label)
            .field("copies", &self.copies.len())
            .field("truncated", &self.truncated)
            .finish_non_exhaustive()
    }
}

/// Builds the minimal identity the existing search/reveal actions consume.
fn action_hit(
    account: &str,
    path: &str,
    name: &str,
    size_bytes: Option<u64>,
    modified_at: Option<i64>,
    indexed_at: i64,
) -> SearchHit {
    SearchHit {
        entry_id: 0,
        account_id: 0,
        account: account.to_owned(),
        path: path.to_owned(),
        name: name.to_owned(),
        is_dir: false,
        size_bytes,
        modified_at,
        indexed_at,
        tier: olyvo_catalog::RankTier::Prefix,
    }
}

impl InsightFileRow {
    fn from_largest(file: &LargestFile) -> Self {
        Self {
            name: SharedString::from(file.name.clone()),
            account: SharedString::from(file.account.clone()),
            size_label: human_bytes(file.size_bytes),
            modified_label: modified_label(file.modified_at),
            hit: action_hit(
                &file.account,
                &file.path,
                &file.name,
                Some(file.size_bytes),
                file.modified_at,
                0,
            ),
        }
    }

    fn from_copy(group: &DuplicateGroup, copy: &DuplicateCopy) -> Self {
        Self {
            name: SharedString::from(copy.name.clone()),
            account: SharedString::from(copy.account.clone()),
            size_label: human_bytes(group.size_bytes),
            modified_label: modified_label(copy.modified_at),
            hit: action_hit(
                &copy.account,
                &copy.path,
                &copy.name,
                Some(group.size_bytes),
                copy.modified_at,
                copy.indexed_at,
            ),
        }
    }
}

/// `修改于 2026-11-09 15:52 UTC`, or an honest "provider did not report a time".
fn modified_label(modified_at: Option<i64>) -> SharedString {
    match modified_at {
        Some(seconds) => SharedString::from(format!("修改于 {}", format_epoch_utc(seconds))),
        None => SharedString::from("修改时间未报告"),
    }
}

impl DuplicateGroupRow {
    fn from_group(group: &DuplicateGroup) -> Self {
        Self {
            name: SharedString::from(group.normalized_name.clone()),
            size_label: human_bytes(group.size_bytes),
            copies: group
                .copies
                .iter()
                .map(|copy| InsightFileRow::from_copy(group, copy))
                .collect(),
            truncated: group.truncated,
        }
    }
}

/// Why the insights read produced no snapshot. Both variants are actionable and
/// neither invents a number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InsightsFailure {
    /// The catalog read itself failed; `IndexFailure` already carries an
    /// actionable message.
    Catalog(IndexFailure),
    /// The read worker stopped without answering.
    WorkerStopped,
}

impl InsightsFailure {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Catalog(failure) => failure.message(),
            Self::WorkerStopped => {
                "本地索引洞察的读取线程已停止，未读到任何数据；请重新打开窗口后再试。"
            }
        }
    }
}

/// The Home view's own copy of the last insights answer.
///
/// `snapshot` is `None` until the first answer arrives; an empty *indexed*
/// snapshot (an index with no rows) is a real answer and must not be confused
/// with "nothing was read yet".
#[derive(Debug, Default)]
pub(crate) struct HomeInsightsState {
    pub(crate) snapshot: Option<StorageInsights>,
    pub(crate) loading: bool,
    pub(crate) failure: Option<InsightsFailure>,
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
    pub file_type_slices: Vec<PieSliceDatum>,
    pub connectivity_slices: Vec<PieSliceDatum>,
    pub cards: Vec<StorageCardModel>,
    /// Total indexed bytes and rows behind the file-type slices.
    pub file_type_total: SharedString,
    /// The index was read at all; `false` means "missing database or indexing
    /// off", never "the drives are empty".
    pub insight_indexed: bool,
    /// The answer must be labelled [`SNAPSHOT_LABEL`].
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
    fn empty_slice_text(&self, metric: HomePieMetric) -> &'static str {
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

pub(crate) struct HomeView {
    store: Entity<SessionStore>,
    active_transfers: usize,
    history: TransferHistory,
    selected_pie_metric: Option<HomePieMetric>,
    insights: HomeInsightsState,
    insights_service: InsightsService,
    /// The in-flight request's answer channel; `None` when nothing is pending.
    insights_answer: Option<Receiver<InsightsAnswer>>,
    /// Outcome of the last row action (path copied, or why it was not).
    insight_notice: Option<&'static str>,
    _subscriptions: Vec<Subscription>,
}

impl HomeView {
    pub(crate) fn new(store: Entity<SessionStore>, cx: &mut Context<Self>) -> Self {
        let sub = cx.subscribe(&store, |_this, _store, _event: &StoreEvent, cx| {
            cx.notify();
        });
        let mut insights_service = InsightsService::new();
        // One wakeup loop for the life of the view: the insights worker signals
        // when an answer is ready, so nobody polls or blocks the UI thread.
        if let Some(mut signal) = insights_service.take_signal() {
            cx.spawn(async move |this, cx| {
                loop {
                    signal.notified().await;
                    if this.update(cx, |view, cx| view.poll_insights(cx)).is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        let mut view = Self {
            store,
            active_transfers: 0,
            history: TransferHistory::default(),
            selected_pie_metric: None,
            insights: HomeInsightsState::default(),
            insights_service,
            insights_answer: None,
            insight_notice: None,
            _subscriptions: vec![sub],
        };
        // Asked once when Home is shown; afterwards only an explicit refresh
        // reads the index again.
        view.refresh_insights(cx);
        view
    }

    /// Asks the read-only insights worker for a fresh snapshot.
    ///
    /// Ignored while a request is already in flight, so a burst of clicks cannot
    /// queue reads behind each other.
    fn refresh_insights(&mut self, cx: &mut Context<Self>) {
        if self.insights.loading {
            return;
        }
        self.insights.loading = true;
        self.insights.failure = None;
        self.insights_answer = Some(self.insights_service.request());
        cx.notify();
    }

    /// Drains the pending answer, if it has arrived. Never blocks.
    fn poll_insights(&mut self, cx: &mut Context<Self>) {
        let received = match self.insights_answer.as_ref() {
            Some(answers) => answers.try_recv(),
            None => return,
        };
        match received {
            Ok(Ok(snapshot)) => {
                self.insights_answer = None;
                self.insights.snapshot = Some(snapshot);
                self.insights.loading = false;
                self.insights.failure = None;
            }
            Ok(Err(failure)) => {
                self.insights_answer = None;
                self.insights.loading = false;
                self.insights.failure = Some(InsightsFailure::Catalog(failure));
            }
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                self.insights_answer = None;
                self.insights.loading = false;
                self.insights.failure = Some(InsightsFailure::WorkerStopped);
            }
        }
        cx.notify();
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
                            .child(div().text_xs().text_color(palette.text_muted).child(
                                if active_metric == HomePieMetric::FileTypes {
                                    vm.file_type_total.clone()
                                } else {
                                    SharedString::from(
                                        "按已用空间、索引文件数、文件类型或连通状态占比展示",
                                    )
                                },
                            )),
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
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child(vm.empty_slice_text(active_metric)),
                    ),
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
        .when(
            active_metric == HomePieMetric::FileTypes && vm.insight_snapshot_label,
            |card| card.child(Self::render_snapshot_note(palette)),
        )
    }

    /// The honesty badge every insights panel carries while the index is partial
    /// or stale. The text is fixed so a screenshot cannot claim a whole picture.
    fn render_snapshot_note(palette: &Palette) -> Div {
        div()
            .flex_shrink_0()
            .px_1p5()
            .py_0p5()
            .rounded(px(5.))
            .bg(palette.amber_soft)
            .text_xs()
            .text_color(palette.amber)
            .child(SNAPSHOT_LABEL)
    }

    /// `定位到目录`: dispatches the existing reveal action, which navigates to
    /// the containing folder in Browse and selects the row there after the live
    /// re-listing. Home revalidates nothing on its own.
    fn reveal_row(&mut self, hit: &SearchHit, cx: &mut Context<Self>) {
        let hit = hit.clone();
        self.insight_notice = None;
        self.store.update(cx, |store, cx| {
            let pane = store.state().active_pane();
            store.dispatch(Command::SetWorkspaceView(WorkspaceView::Browse), cx);
            store.dispatch(Command::RevealHit { pane, hit }, cx);
        });
        cx.notify();
    }

    /// `复制路径`: copies the account-qualified cloud path of one indexed row.
    /// Clipboard only — no network call and no filesystem access.
    fn copy_row_path(&mut self, hit: &SearchHit, cx: &mut Context<Self>) {
        match hit_cloud_path(hit) {
            Ok(path) => {
                cx.write_to_clipboard(ClipboardItem::new_string(path.to_string()));
                self.insight_notice = Some("已复制该文件的云端路径");
            }
            Err(_) => {
                self.insight_notice = Some("这个账号名无法组成云端路径，未复制任何内容。");
            }
        }
        cx.notify();
    }

    /// One indexed row with the two actions Home can honestly perform.
    ///
    /// Home owns no preview handler: the preview sheet needs the shell's
    /// thumbnail store and download callback, so a "preview" button here would
    /// be a button that cannot do what it says. The row reveals the file in
    /// Browse instead, where the existing Space binding previews it, and the
    /// card header says so.
    fn render_insight_row(
        &self,
        row: &InsightFileRow,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let reveal = row.hit.clone();
        let copy = row.hit.clone();
        let key = format!("{}/{}", row.hit.account, row.hit.path);
        h_flex()
            .w_full()
            .items_center()
            .gap_3()
            .px_2()
            .py_1p5()
            .border_t_1()
            .border_color(palette.border)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(palette.text)
                    .child(row.name.clone()),
            )
            .child(
                div()
                    .w(px(120.))
                    .flex_shrink_0()
                    .truncate()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child(row.account.clone()),
            )
            .child(
                div()
                    .w(px(88.))
                    .flex_shrink_0()
                    .text_right()
                    .text_xs()
                    .font_features(tabular_figures())
                    .text_color(palette.text)
                    .child(row.size_label.clone()),
            )
            .child(
                div()
                    .w(px(196.))
                    .flex_shrink_0()
                    .truncate()
                    .text_xs()
                    .text_color(palette.text_subtle)
                    .child(row.modified_label.clone()),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .gap_1()
                    .child(
                        Button::new(SharedString::from(format!("home-insight-reveal-{key}")))
                            .ghost()
                            .xsmall()
                            .label("定位到目录")
                            .accessibility_label(format!("在浏览中定位 {}", row.name))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.reveal_row(&reveal, cx);
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("home-insight-copy-{key}")))
                            .ghost()
                            .xsmall()
                            .label("复制路径")
                            .accessibility_label(format!("复制 {} 的云端路径", row.name))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.copy_row_path(&copy, cx);
                            })),
                    ),
            )
    }

    /// A compact honest empty/failure box for an insights panel.
    fn insight_empty_box(palette: &Palette, message: impl Into<SharedString>) -> Div {
        v_flex()
            .w_full()
            .items_center()
            .justify_center()
            .py_6()
            .rounded(px(8.))
            .bg(palette.card_bg)
            .border_1()
            .border_color(palette.border)
            .child(
                div()
                    .max_w(px(520.))
                    .text_center()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child(message.into()),
            )
    }

    fn render_insights_header(
        &self,
        title: &'static str,
        subtitle: SharedString,
        vm: &HomeSummaryViewModel,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        h_flex()
            .w_full()
            .items_start()
            .justify_between()
            .gap_2()
            .child(
                v_flex()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .text_color(palette.text)
                            .child(title),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child(subtitle),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_2()
                    .when(vm.insight_snapshot_label, |row| {
                        row.child(Self::render_snapshot_note(palette))
                    })
                    .when(vm.insight_loading, |row| row.child(Spinner::new().small()))
                    .child(
                        Button::new("home-insights-refresh")
                            .ghost()
                            .xsmall()
                            .icon(IconName::RefreshCw)
                            .label("刷新洞察")
                            .on_click(cx.listener(|this, _, _, cx| this.refresh_insights(cx))),
                    ),
            )
    }

    fn render_top_files_card(
        &self,
        vm: &HomeSummaryViewModel,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut card = v_flex()
            .w_full()
            .min_w_0()
            .gap_2p5()
            .p_4()
            .rounded(px(12.))
            .bg(palette.elevated_bg)
            .border_1()
            .border_color(palette.border)
            .child(self.render_insights_header(
                "全云盘最大文件 Top 20",
                SharedString::from(
                    "点选任意一行会在浏览中定位到所在目录并选中该文件，按空格即可预览；只列出本地索引中报告过大小的文件",
                ),
                vm,
                palette,
                cx,
            ));

        if let Some(error) = vm.insight_error {
            return card.child(Self::insight_empty_box(palette, error));
        }
        if let Some(notice) = self.insight_notice {
            card = card.child(
                div()
                    .text_xs()
                    .text_color(palette.text_subtle)
                    .child(notice),
            );
        }
        if !vm.insight_indexed {
            return card.child(Self::insight_empty_box(
                palette,
                "本地索引未开启，Olyvo 不读取任何文件信息。可在「设置 → 存储配置与诊断」开启本地索引后重建快照。",
            ));
        }
        if vm.top_files.is_empty() {
            return card.child(Self::insight_empty_box(
                palette,
                if vm.insight_loading {
                    "正在读取本地索引快照…"
                } else {
                    "本地索引中还没有报告过文件大小的记录"
                },
            ));
        }

        let mut list = v_flex().w_full().pt_1();
        for row in &vm.top_files {
            list = list.child(self.render_insight_row(row, palette, cx));
        }
        card.child(list)
            .child(div().text_xs().text_color(palette.text_subtle).child(
                if vm.top_files_truncated {
                    format!(
                        "仅显示最大的 {} 个文件，索引中还有更小的记录",
                        vm.top_files.len()
                    )
                } else {
                    format!("索引中报告过大小的 {} 个文件全部列出", vm.top_files.len())
                },
            ))
    }

    fn render_duplicate_candidates_card(
        &self,
        vm: &HomeSummaryViewModel,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let card = v_flex()
            .w_full()
            .min_w_0()
            .gap_2p5()
            .p_4()
            .rounded(px(12.))
            .bg(palette.elevated_bg)
            .border_1()
            .border_color(palette.border)
            .child(self.render_insights_header(
                "跨云同名同大小文件（只读检视）",
                SharedString::from(
                    "按规范化文件名与大小聚合得到的候选副本；Olyvo 不提供删除或自动去重，请自行确认后再处理",
                ),
                vm,
                palette,
                cx,
            ));

        if let Some(error) = vm.insight_error {
            return card.child(Self::insight_empty_box(palette, error));
        }
        if !vm.insight_indexed {
            return card.child(Self::insight_empty_box(
                palette,
                "本地索引未开启，Olyvo 不读取任何文件信息，因此也没有可检视的候选副本。",
            ));
        }
        if vm.duplicate_groups.is_empty() {
            return card.child(Self::insight_empty_box(
                palette,
                if vm.insight_loading {
                    "正在读取本地索引快照…"
                } else {
                    "当前索引中没有文件名与大小都相同的记录"
                },
            ));
        }

        let mut list = v_flex().w_full().pt_1();
        for group in &vm.duplicate_groups {
            let mut group_card = v_flex()
                .w_full()
                .gap_1()
                .p_2p5()
                .rounded(px(8.))
                .bg(palette.card_bg)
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
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .font_medium()
                                .text_color(palette.text)
                                .child(group.name.clone()),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_xs()
                                .font_features(tabular_figures())
                                .text_color(palette.text_muted)
                                .child(SharedString::from(format!(
                                    "{} · {} 份副本{}",
                                    group.size_label,
                                    group.copies.len(),
                                    if group.truncated {
                                        "（还有更多）"
                                    } else {
                                        ""
                                    }
                                ))),
                        ),
                );
            for copy in &group.copies {
                group_card = group_card.child(self.render_insight_row(copy, palette, cx));
            }
            list = list.child(group_card);
        }
        card.child(list)
            .child(div().text_xs().text_color(palette.text_subtle).child(
                if vm.duplicate_groups_truncated {
                    format!(
                        "仅显示占用最大的 {} 组候选（还有更多组）",
                        vm.duplicate_groups.len()
                    )
                } else {
                    format!("共 {} 组候选", vm.duplicate_groups.len())
                },
            ))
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
        let mut vm = {
            let state = self.store.read(cx).state();
            HomeSummaryViewModel::build(
                state,
                self.active_transfers,
                &self.history,
                self.insights.snapshot.as_ref(),
            )
        };
        vm.apply_insights_state(&self.insights);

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

            // Storage insights (V3-5B): the same local index snapshot the chart
            // above reads, listed for inspection. Nothing here can write.
            content = content.child(
                v_flex()
                    .w_full()
                    .gap_3()
                    .child(self.render_top_files_card(&vm, &palette, cx))
                    .child(self.render_duplicate_candidates_card(&vm, &palette, cx)),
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
    use crate::services::transfer_service::TransferHistory;
    use crate::session::{
        Command, Connection, Effect, Event, RemoteQuotaState, Route, SessionState,
    };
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

        let vm = HomeSummaryViewModel::build(&session, 0, &TransferHistory::default(), None);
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

        let vm_unprobed =
            HomeSummaryViewModel::build(&session, 0, &TransferHistory::default(), None);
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
        let vm_with_quota =
            HomeSummaryViewModel::build(&session, 0, &TransferHistory::default(), None);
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
