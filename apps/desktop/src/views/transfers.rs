//! Cached `TransfersView` (`views/transfers.rs`, Task 9 / spec §5.3.8).
//!
//! Displays three evidence sources in one newest-first timeline:
//! 1. Current-session transfer runs (`TaskSnapshot`s owned by `TransferService`)
//!    with live progress, `取消`, `重试`, and `查看回执` opening `ReceiptSheet`.
//! 2. In-memory upload/download session snapshots (`ActivityItem`s from
//!    `UploadService` / `DownloadService`) with live speed/ETA honesty, inline
//!    cancel and upload-only re-approved retry. They are never journal records.
//! 3. Durable past-session records loaded from `transfers.jsonl`
//!    (`TransferHistory`), honestly presenting summary status, counts,
//!    verification/issue paths, and `重试` reopening `CopySheet` — never
//!    claiming in-memory per-file receipts for historical journal lines.
//! 4. Durable upload/download history reconstructed from `uploads.jsonl` /
//!    `downloads.jsonl` (`StoredActivityHistory`), rendered as read-only
//!    `历史记录` rows (no cancel/retry/receipt, no invented bytes or duration).

use self::transfers_tree::{
    TransferTree, TreeCache, TreeEntryKind, TreeItemState, VisibleTreeRow, journal_record_tree,
    journal_tree_signature, session_task_tree, session_tree_signature, toggle_tree_node,
    visible_tree_rows,
};
use crate::models::activity_history::{
    StoredActivityHistory, StoredActivityOutcome, StoredActivityRecord,
};
use crate::models::activity_model::{ActivityItem, ActivityKey, ActivityKind, ActivityState};
use crate::models::feedback::{cause_explanation, cause_label, receipt_failure, summary_label};
use crate::services::transfer_service::{
    TaskId, TaskItemsSnapshot, TaskProgress, TaskSnapshot, TaskState,
};
use crate::theme::palette::{Palette, empty_state, tabular_figures};
use crate::views::components::{
    BadgeTone, outlined_section_card, record_card, record_row_card, status_badge,
    status_badge_with_icon,
};
use crate::views::format::{
    activity_bytes_label, activity_speed_label, transfer_bytes_label, transfer_eta_label,
    transfer_speed_label,
};
use crate::views::transfer_pill::{
    activity_chip_label, activity_kind_icon, activity_route_label, activity_row_animates,
};
use crate::views::transfers_insights::{TransferInsights, fold_transfer_insights};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_domain::{CopyItemStatus, CopyPreviewItem, CopyRecord, CopyRecordState, now_unix_secs};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

#[path = "transfers_tree.rs"]
pub(crate) mod transfers_tree;

pub(crate) use crate::services::transfer_service::TransferHistory;

pub(crate) type TransferCancelHandler = Rc<dyn Fn(TaskId, &mut App)>;
pub(crate) type TransferPrioritizeHandler = Rc<dyn Fn(TaskId, &mut App)>;
pub(crate) type TransferRetryTaskHandler = Rc<dyn Fn(TaskId, &mut Window, &mut App)>;
pub(crate) type TransferRetryFailedTaskHandler = Rc<dyn Fn(TaskId, &mut Window, &mut App)>;
pub(crate) type TransferOpenReceiptHandler = Rc<dyn Fn(TaskSnapshot, &mut Window, &mut App)>;
pub(crate) type TransferRetryRecordHandler = Rc<dyn Fn(CopyRecord, &mut Window, &mut App)>;
pub(crate) type ActivityCancelHandler = Rc<dyn Fn(ActivityKey, &mut App)>;
pub(crate) type ActivityRetryHandler = Rc<dyn Fn(ActivityKey, &mut Window, &mut App)>;

/// Formats `"source → destination"` for a durable journal record.
pub(crate) fn paths_label(record: &CopyRecord) -> SharedString {
    SharedString::from(format!("{} → {}", record.source, record.destination))
}

/// Formats relative elapsed age since the journal record started.
pub(crate) fn record_age_label(record: &CopyRecord) -> String {
    let now = now_unix_secs();
    olyvo_journal::elapsed_label(record.started_at, now)
}

/// Formats item counts recorded in the journal (`已复制 X · 跳过 Y [· 失败 Z] [· 待处理 W]`).
///
/// The journal's `started` event records the roots the user picked, not every
/// expanded file, so a folder root must never read as "1 pending file": when a
/// record contains a folder, the label counts the per-file checkpoints instead
/// and says so.
pub(crate) fn counts_label(record: &CopyRecord) -> String {
    let folder_roots = record.items.iter().filter(|item| item.is_dir).count();
    if folder_roots > 0 {
        let mut copied = 0;
        let mut skipped = 0;
        let mut failed = 0;
        for checkpoint in &record.item_checkpoints {
            match checkpoint.status {
                CopyItemStatus::Copied => copied += 1,
                CopyItemStatus::Skipped => skipped += 1,
                CopyItemStatus::Failed => failed += 1,
                CopyItemStatus::Pending => {}
            }
        }
        let mut label = format!("已确认文件 {copied} 个 · 跳过 {skipped}");
        if failed > 0 {
            label.push_str(&format!(" · 失败 {failed}"));
        }
        label.push_str(&format!(" · 文件夹根 {folder_roots} 个"));
        return label;
    }
    let (copied, skipped, failed, pending) = record.counts();
    let mut label = format!("已复制 {copied} · 跳过 {skipped}");
    if failed > 0 {
        label.push_str(&format!(" · 失败 {failed}"));
    }
    if pending > 0 {
        label.push_str(&format!(" · 待处理 {pending}"));
    }
    label
}

/// Maps a retryable journal record into preview items for `CopySheet`.
pub(crate) fn retry_preview_items(record: &CopyRecord) -> Vec<CopyPreviewItem> {
    record
        .retry_items()
        .into_iter()
        .map(|item| CopyPreviewItem {
            name: item.name,
            is_dir: item.is_dir,
            // Sizes were never journaled; the confirmation sheet re-lists the
            // live source rather than inventing byte counts.
            bytes: None,
        })
        .collect()
}

/// Chinese status label for a durable journal record.
///
/// Palette-free so the keyword filter can search the exact word the row shows
/// without a theme lookup.
pub(crate) fn record_state_label(state: CopyRecordState) -> &'static str {
    match state {
        CopyRecordState::Completed => "已完成",
        CopyRecordState::Failed => "未完成",
        CopyRecordState::Cancelled => "已取消",
        CopyRecordState::Interrupted => "已中断",
    }
}

/// Icon, WCAG-compliant palette color, and Chinese label for a `CopyRecordState`.
pub(crate) fn record_state_presentation(
    state: CopyRecordState,
    palette: &Palette,
) -> (IconName, Hsla, &'static str) {
    let (icon, color) = match state {
        CopyRecordState::Completed => (IconName::CircleCheck, palette.success),
        CopyRecordState::Failed => (IconName::CircleX, palette.danger),
        CopyRecordState::Cancelled => (IconName::CircleMinus, palette.amber),
        CopyRecordState::Interrupted => (IconName::CircleDashed, palette.amber),
    };
    (icon, color, record_state_label(state))
}

/// Icon, WCAG-compliant palette color, and Chinese label for a session `TaskSnapshot`.
pub(crate) fn task_state_presentation(
    task: &TaskSnapshot,
    palette: &Palette,
) -> (IconName, Hsla, &'static str) {
    if task.is_running() && task.cancelling {
        return (IconName::CircleDashed, palette.amber, "正在取消…");
    }
    match task.state {
        TaskState::Queued => (IconName::Clock, palette.amber, "排队中"),
        TaskState::Running => (IconName::CircleDashed, palette.accent_text, "进行中"),
        TaskState::Completed => (IconName::CircleCheck, palette.success, "已完成"),
        TaskState::Failed => (IconName::CircleX, palette.danger, "未完成"),
        TaskState::Cancelled => (IconName::CircleMinus, palette.amber, "已取消"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransferFilter {
    All,
    Active,
    FailedOrInterrupted,
}

impl TransferFilter {
    const ALL: [Self; 3] = [Self::All, Self::Active, Self::FailedOrInterrupted];

    const fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Active => "进行中",
            Self::FailedOrInterrupted => "失败·中断",
        }
    }
}

/// Default page sections, in fixed display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransferSection {
    Ongoing,
    Completed,
    FailedOrInterrupted,
}

impl TransferSection {
    pub(crate) const ALL: [Self; 3] = [Self::Ongoing, Self::Completed, Self::FailedOrInterrupted];

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Ongoing => "进行中",
            Self::Completed => "已完成",
            Self::FailedOrInterrupted => "失败·中断",
        }
    }

    pub(crate) const fn empty_label(self) -> &'static str {
        match self {
            Self::Ongoing => "暂无进行中的上传、下载或传输",
            Self::Completed => "暂无已完成的上传、下载或传输",
            Self::FailedOrInterrupted => "暂无失败、取消或中断的记录",
        }
    }
}

pub(crate) enum UnifiedTransferItem<'a> {
    Session(&'a TaskSnapshot),
    /// In-memory upload/download session row. Never a durable journal record.
    Activity(&'a ActivityItem),
    Journal(&'a CopyRecord),
    /// Durable upload/download audit record from an earlier session. Read-only
    /// ledger evidence; never merged into `transfers.jsonl` rows.
    Stored(&'a StoredActivityRecord),
}

/// One timeline row's default section, derived only from its recorded state.
pub(crate) fn section_for_item(item: &UnifiedTransferItem<'_>) -> TransferSection {
    match item {
        UnifiedTransferItem::Session(task) => {
            if task.is_running() || task.is_queued() {
                TransferSection::Ongoing
            } else if task.state == TaskState::Completed {
                TransferSection::Completed
            } else {
                TransferSection::FailedOrInterrupted
            }
        }
        UnifiedTransferItem::Activity(activity) => {
            if activity.is_active() {
                TransferSection::Ongoing
            } else if activity.state == ActivityState::Completed {
                TransferSection::Completed
            } else {
                TransferSection::FailedOrInterrupted
            }
        }
        UnifiedTransferItem::Journal(record) => match record.state {
            CopyRecordState::Completed => TransferSection::Completed,
            CopyRecordState::Failed | CopyRecordState::Cancelled | CopyRecordState::Interrupted => {
                TransferSection::FailedOrInterrupted
            }
        },
        UnifiedTransferItem::Stored(record) => {
            if record.outcome.is_completed() {
                TransferSection::Completed
            } else {
                TransferSection::FailedOrInterrupted
            }
        }
    }
}

/// Timeline rows bucketed into the default 进行中 / 已完成 / 失败·中断 sections.
///
/// Order inside each section is the merged newest-first order, so sections
/// change grouping without scrambling timestamps.
pub(crate) struct TransferSections<'a> {
    pub(crate) ongoing: Vec<UnifiedTransferItem<'a>>,
    pub(crate) completed: Vec<UnifiedTransferItem<'a>>,
    pub(crate) failed_or_interrupted: Vec<UnifiedTransferItem<'a>>,
}

impl<'a> TransferSections<'a> {
    pub(crate) fn get(&self, section: TransferSection) -> &[UnifiedTransferItem<'a>] {
        match section {
            TransferSection::Ongoing => &self.ongoing,
            TransferSection::Completed => &self.completed,
            TransferSection::FailedOrInterrupted => &self.failed_or_interrupted,
        }
    }

    #[cfg(test)]
    pub(crate) fn count(&self, section: TransferSection) -> usize {
        self.get(section).len()
    }

    #[cfg(test)]
    pub(crate) fn total(&self) -> usize {
        self.ongoing.len() + self.completed.len() + self.failed_or_interrupted.len()
    }
}

/// Splits an already-filtered timeline into the three default sections.
pub(crate) fn group_transfer_sections<'a>(
    timeline: Vec<UnifiedTransferItem<'a>>,
) -> TransferSections<'a> {
    let mut sections = TransferSections {
        ongoing: Vec::new(),
        completed: Vec::new(),
        failed_or_interrupted: Vec::new(),
    };
    for item in timeline {
        match section_for_item(&item) {
            TransferSection::Ongoing => sections.ongoing.push(item),
            TransferSection::Completed => sections.completed.push(item),
            TransferSection::FailedOrInterrupted => sections.failed_or_interrupted.push(item),
        }
    }
    sections
}

/// Live speed line derived only from measured `TaskProgress` values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LiveSpeedPresentation {
    pub(crate) bytes: String,
    pub(crate) speed: String,
    pub(crate) eta: Option<String>,
    pub(crate) measured: bool,
    pub(crate) animate: bool,
}

/// Formats the live progress line without inventing a rate or ETA.
///
/// A zero rate reads `计算中` and never animates as if a speed were known;
/// Reduce Motion keeps the measured numbers while disabling motion.
pub(crate) fn live_speed_presentation(
    progress: &TaskProgress,
    reduce_motion: bool,
) -> LiveSpeedPresentation {
    let measured = progress.speed_bps > 0;
    LiveSpeedPresentation {
        bytes: transfer_bytes_label(progress).to_string(),
        speed: transfer_speed_label(progress.speed_bps).to_string(),
        eta: transfer_eta_label(progress.eta_secs).map(|eta| eta.to_string()),
        measured,
        animate: measured && !reduce_motion,
    }
}

/// Honest progress fraction for an active task, capped at `0.99`.
///
/// Uses the copy child's measured byte fraction when available, otherwise
/// the resolved-item fraction from the manifest. `None` means indeterminate
/// (queued, no total, or terminal), never a made-up percentage.
pub(crate) fn active_progress_fraction(task: &TaskSnapshot) -> Option<f32> {
    if task.is_queued() || !task.is_running() {
        return None;
    }
    if let Some(progress) = task.progress
        && let Some(fraction) = progress.progress_fraction
    {
        return Some(fraction.clamp(0.0, 0.99) as f32);
    }
    let total = task.total();
    if total == 0 {
        return None;
    }
    Some((task.done() as f32 / total as f32).clamp(0.0, 0.99))
}

/// Whether an active row should animate under the current Reduce Motion state.
pub(crate) fn active_row_animates(task: &TaskSnapshot, reduce_motion: bool) -> bool {
    (task.is_running() || task.is_queued()) && !reduce_motion
}

/// Kind glyph and Chinese label for one unified activity row.
pub(crate) fn activity_kind_presentation(kind: ActivityKind) -> (IconName, &'static str) {
    (activity_kind_icon(kind), kind.label())
}

/// Icon, WCAG-compliant palette color, and Chinese state chip label for an
/// in-memory upload/download activity. An active cancelling item always reads
/// `正在取消…` and never `已取消` before the service confirms the terminal state.
pub(crate) fn activity_state_presentation(
    item: &ActivityItem,
    palette: &Palette,
) -> (IconName, Hsla, &'static str) {
    let label = activity_chip_label(item);
    if item.is_active() && item.cancelling {
        return (IconName::CircleDashed, palette.amber, label);
    }
    match item.state {
        ActivityState::Queued => (IconName::Clock, palette.amber, label),
        ActivityState::Running => (IconName::CircleDashed, palette.accent_text, label),
        ActivityState::Completed => (IconName::CircleCheck, palette.success, label),
        ActivityState::Failed => (IconName::CircleX, palette.danger, label),
        ActivityState::Cancelled => (IconName::CircleMinus, palette.amber, label),
    }
}

/// Icon, WCAG-compliant palette color, and Chinese label for a durable
/// upload/download ledger row.
pub(crate) fn stored_activity_state_presentation(
    outcome: StoredActivityOutcome,
    palette: &Palette,
) -> (IconName, Hsla, &'static str) {
    match outcome {
        StoredActivityOutcome::Completed => {
            (IconName::CircleCheck, palette.success, outcome.label())
        }
        StoredActivityOutcome::Failed => (IconName::CircleX, palette.danger, outcome.label()),
        StoredActivityOutcome::Cancelled => (IconName::CircleMinus, palette.amber, outcome.label()),
        StoredActivityOutcome::Interrupted => {
            (IconName::CircleDashed, palette.amber, outcome.label())
        }
    }
}

/// Progress-bar contract for one activity row: a real measured fraction, an
/// indeterminate active state, or no bar once terminal without a percent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum ActivityProgress {
    Determinate(f32),
    Indeterminate,
    None,
}

/// Maps an activity's honest `percent` into what the row may paint.
///
/// A non-finite value is treated as unknown (indeterminate while active, no bar
/// when terminal) so it can never become a NaN width. No percent is invented
/// for a terminal row that never measured one.
pub(crate) fn activity_progress(item: &ActivityItem) -> ActivityProgress {
    match item.percent {
        Some(percent) if percent.is_finite() => {
            ActivityProgress::Determinate(percent.clamp(0.0, 100.0) / 100.0)
        }
        Some(_) if item.is_active() => ActivityProgress::Indeterminate,
        Some(_) => ActivityProgress::None,
        None if item.is_active() => ActivityProgress::Indeterminate,
        None => ActivityProgress::None,
    }
}

/// Honest bytes/speed/ETA text and animation flags for one activity row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ActivityLivePresentation {
    pub(crate) bytes: Option<String>,
    pub(crate) speed: Option<String>,
    pub(crate) eta: Option<String>,
    /// True when the service measured a rate, including `Some(0)` stall.
    pub(crate) measured_speed: bool,
    pub(crate) animate_speed: bool,
    pub(crate) animate_row: bool,
}

/// Formats an upload/download row from measured values only: `None` while
/// running reads `计算中`, `Some(0)` reads `0 B/s`, and terminal rows omit the
/// speed line. Motion is gated by Reduce Motion.
pub(crate) fn activity_live_presentation(
    item: &ActivityItem,
    reduce_motion: bool,
) -> ActivityLivePresentation {
    let running = item.running;
    ActivityLivePresentation {
        bytes: activity_bytes_label(item).map(|label| label.to_string()),
        speed: if running {
            activity_speed_label(item).map(|label| label.to_string())
        } else {
            None
        },
        eta: transfer_eta_label(item.eta_secs).map(|label| label.to_string()),
        measured_speed: running && item.speed_bps.is_some(),
        animate_speed: running
            && matches!(item.speed_bps, Some(rate) if rate > 0)
            && !reduce_motion,
        animate_row: activity_row_animates(item, reduce_motion),
    }
}

/// Which inline actions one upload/download session row offers.
///
/// Uploads and downloads never expose a receipt or folder tree in this view:
/// they are in-memory session snapshots, not durable journal entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ActivityRowActions {
    pub(crate) show_cancel: bool,
    pub(crate) cancel_enabled: bool,
    pub(crate) retry: bool,
    pub(crate) receipt: bool,
    pub(crate) tree: bool,
}

/// Action visibility derived from the activity flags. Retry is shown only for
/// a terminal upload whose remaining failed/cancelled files may be re-approved;
/// downloads never retry.
pub(crate) fn activity_row_actions(item: &ActivityItem) -> ActivityRowActions {
    if item.is_active() {
        ActivityRowActions {
            show_cancel: true,
            cancel_enabled: item.can_cancel,
            retry: false,
            receipt: false,
            tree: false,
        }
    } else {
        ActivityRowActions {
            show_cancel: false,
            cancel_enabled: false,
            retry: item.kind == ActivityKind::Upload && item.can_retry,
            receipt: false,
            tree: false,
        }
    }
}

/// Palette color of the activity row's percent/indeterminate track.
pub(crate) fn activity_bar_color(item: &ActivityItem, palette: &Palette) -> Hsla {
    if item.is_active() && item.cancelling {
        return palette.amber;
    }
    match item.state {
        ActivityState::Queued => palette.amber,
        ActivityState::Running => palette.accent,
        ActivityState::Completed => palette.success,
        ActivityState::Failed => palette.danger,
        ActivityState::Cancelled => palette.amber,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TransferDay {
    Today,
    Yesterday,
    Earlier,
}

const SHANGHAI_UTC_OFFSET_SECS: i64 = 8 * 60 * 60;

fn local_day_index(timestamp: u64) -> i64 {
    (timestamp as i64 + SHANGHAI_UTC_OFFSET_SECS).div_euclid(24 * 60 * 60)
}

fn transfer_day(started_at: u64, now: u64) -> TransferDay {
    let today = local_day_index(now);
    match local_day_index(started_at) {
        day if day >= today => TransferDay::Today,
        day if day == today - 1 => TransferDay::Yesterday,
        _ => TransferDay::Earlier,
    }
}

fn progress_segments(copied: usize, skipped: usize, failed: usize) -> [f32; 3] {
    let total = copied.saturating_add(skipped).saturating_add(failed);
    if total == 0 {
        return [0.0; 3];
    }
    [
        copied as f32 / total as f32,
        skipped as f32 / total as f32,
        failed as f32 / total as f32,
    ]
}

/// Lowercased search text for one timeline row.
///
/// Built only from data already in memory: the source and destination paths,
/// the status word the row displays, and — for a run with a typed failure — the
/// failure cause. Volatile fields (elapsed seconds, live progress, current item)
/// are excluded so the filter result cannot flicker between frames, and nothing
/// here reads the journal file, the catalog or the network.
pub(crate) fn transfer_search_text(item: &UnifiedTransferItem<'_>) -> String {
    let mut haystack = String::new();
    match item {
        UnifiedTransferItem::Session(task) => {
            haystack.push_str(ActivityKind::Transfer.label());
            haystack.push(' ');
            haystack.push_str(&task.source.to_string());
            haystack.push(' ');
            haystack.push_str(&task.destination.to_string());
            haystack.push(' ');
            haystack.push_str(task.state.label());
            if let Some(cause) = task
                .receipt()
                .and_then(|receipt| receipt.error_template())
                .map(|template| template.cause)
            {
                haystack.push(' ');
                haystack.push_str(cause_label(cause));
                haystack.push(' ');
                haystack.push_str(cause.token());
                haystack.push(' ');
                haystack.push_str(cause_explanation(cause));
            }
        }
        UnifiedTransferItem::Activity(activity) => {
            haystack.push_str(&activity.source);
            haystack.push(' ');
            haystack.push_str(&activity.destination);
            haystack.push(' ');
            haystack.push_str(&activity.title);
            haystack.push(' ');
            haystack.push_str(activity.kind.label());
            haystack.push(' ');
            haystack.push_str(activity_chip_label(activity));
            haystack.push(' ');
            haystack.push_str(activity.state.label());
        }
        UnifiedTransferItem::Journal(record) => {
            haystack.push_str(ActivityKind::Transfer.label());
            haystack.push(' ');
            haystack.push_str(&record.source.to_string());
            haystack.push(' ');
            haystack.push_str(&record.destination.to_string());
            haystack.push(' ');
            haystack.push_str(record_state_label(record.state));
            // The journal never stores a typed cause; the paths whose
            // verification failed are the only failure evidence it has.
            for issue in &record.verification_issues {
                haystack.push(' ');
                haystack.push_str(issue);
            }
        }
        UnifiedTransferItem::Stored(record) => {
            haystack.push_str(&record.search_text());
        }
    }
    haystack.to_lowercase()
}

/// True when `keyword` matches one timeline row's source, destination, status
/// or failure reason. An empty or whitespace-only keyword matches everything;
/// matching is case-insensitive and performs no I/O.
///
/// Test-only by design (V9-1A): `merge_transfer_timeline` narrows the keyword
/// once and reuses the lowercased needle for every row, so it inlines the same
/// predicate instead of paying a per-row trim/lowercase through this helper.
#[cfg(test)]
pub(crate) fn transfer_item_matches(item: &UnifiedTransferItem<'_>, keyword: &str) -> bool {
    let needle = keyword.trim().to_lowercase();
    needle.is_empty() || transfer_search_text(item).contains(&needle)
}

impl UnifiedTransferItem<'_> {
    fn started_at(&self, now_unix: u64, now_instant: Instant) -> u64 {
        match self {
            Self::Session(task) => now_unix.saturating_sub(task.elapsed_secs),
            Self::Activity(activity) => {
                // Activity snapshots carry their real start instant; terminal
                // rows therefore keep a stable day header as `now` advances.
                let age = now_instant
                    .saturating_duration_since(activity.started_at)
                    .as_secs();
                now_unix.saturating_sub(age)
            }
            Self::Journal(record) => record.started_at,
            Self::Stored(record) => record.started_at_unix_secs(),
        }
    }

    fn progress_counts(&self) -> (usize, usize, usize) {
        match self {
            Self::Session(task) => (task.copied, task.skipped, task.failed),
            // Activity rows render their own percent/indeterminate track from
            // `ActivityItem::percent`; they never claim per-file counts here.
            Self::Activity(_) => (0, 0, 0),
            // Durable upload/download ledger rows paint no progress track.
            Self::Stored(_) => (0, 0, 0),
            Self::Journal(record) => {
                let (_, skipped, failed, _) = record.counts();
                let copied = record
                    .item_checkpoints
                    .iter()
                    .filter(|item| item.status == CopyItemStatus::Copied)
                    .count();
                (copied, skipped, failed)
            }
        }
    }
}

fn transfer_day_header(day: TransferDay, palette: &Palette) -> Div {
    div()
        .w_full()
        .pt_2()
        .pb_1()
        .text_xs()
        .font_semibold()
        .text_color(palette.text_muted)
        .child(match day {
            TransferDay::Today => "今天",
            TransferDay::Yesterday => "昨天",
            TransferDay::Earlier => "更早",
        })
}

fn transfer_ratio_bar(item: &UnifiedTransferItem<'_>, palette: &Palette) -> Div {
    let (copied, skipped, failed) = item.progress_counts();
    let segments = progress_segments(copied, skipped, failed);
    h_flex()
        .w_full()
        .h(px(4.))
        .rounded(px(2.))
        .overflow_hidden()
        .bg(palette.elevated_bg)
        .child(div().w(relative(segments[0])).h_full().bg(palette.success))
        .child(div().w(relative(segments[1])).h_full().bg(palette.amber))
        .child(div().w(relative(segments[2])).h_full().bg(palette.danger))
}

/// Applies a looping opacity pulse only when motion is allowed.
fn pulse_wrapper(element: Div, id: SharedString, period_ms: u64, animate: bool) -> AnyElement {
    if animate {
        element
            .with_animation(
                id,
                Animation::new(Duration::from_millis(period_ms)).repeat_synced(),
                |element, delta| {
                    let wave = (delta * std::f32::consts::TAU).sin() * 0.5 + 0.5;
                    element.opacity(0.55 + 0.45 * wave)
                },
            )
            .into_any_element()
    } else {
        element.into_any_element()
    }
}

/// A thin moving segment for measurements that have no known maximum.
///
/// The animation never encodes a percentage: for an indeterminate active task
/// or a measured speed it only shows flow, while the adjacent text carries the
/// honest number.
fn flow_track(
    color: Hsla,
    id: SharedString,
    animate: bool,
    period_ms: u64,
    width_fraction: f32,
    height: Pixels,
) -> Div {
    let track = div()
        .relative()
        .w_full()
        .h(height)
        .rounded_full()
        .overflow_hidden()
        .bg(color.opacity(0.16));
    let segment = div()
        .absolute()
        .top_0()
        .h_full()
        .w(relative(width_fraction))
        .rounded_full()
        .bg(color);
    if animate {
        track.child(segment.with_animation(
            id,
            Animation::new(Duration::from_millis(period_ms)).repeat_synced(),
            move |element, delta| {
                let phase = 1.0 - (2.0 * delta - 1.0).abs();
                element
                    .left(relative((1.0 - width_fraction) * phase))
                    .opacity(0.55 + 0.45 * (1.0 - phase))
            },
        ))
    } else {
        track.child(segment.left(relative(0.0)).opacity(0.65))
    }
}

/// Progress track shared by live transfer runs and unified activity rows.
///
/// A `Some(fraction)` paints only the real measured fraction (callers cap
/// active values at 0.99). `None` paints an indeterminate flow track that
/// never encodes a percentage. Motion is gated by the caller's `animate` flag.
fn progress_track(
    fraction: Option<f32>,
    color: Hsla,
    palette: &Palette,
    id_base: String,
    animate: bool,
) -> Div {
    match fraction {
        Some(fraction) => {
            let track = div()
                .relative()
                .w_full()
                .h(px(4.))
                .rounded_full()
                .overflow_hidden()
                .bg(palette.border)
                .child(
                    div()
                        .h_full()
                        .w(relative(fraction))
                        .rounded_full()
                        .bg(color),
                );
            if animate {
                track.child(
                    div()
                        .absolute()
                        .top_0()
                        .h_full()
                        .w(relative(0.22))
                        .rounded_full()
                        .bg(palette.text.opacity(0.35))
                        .with_animation(
                            SharedString::from(format!("{id_base}-sheen")),
                            Animation::new(Duration::from_millis(1200)).repeat_synced(),
                            |element, delta| element.left(relative(delta * 0.78)),
                        ),
                )
            } else {
                track
            }
        }
        None => flow_track(
            color,
            SharedString::from(format!("{id_base}-indeterminate")),
            animate,
            1300,
            0.34,
            px(4.),
        )
        .bg(color.opacity(0.16)),
    }
}

/// Animated progress bar for a live task; never claims 100% while active.
fn active_progress_track(task: &TaskSnapshot, palette: &Palette, reduce_motion: bool) -> Div {
    let animate = active_row_animates(task, reduce_motion);
    let color = if task.cancelling || task.is_queued() {
        palette.amber
    } else {
        palette.accent
    };
    progress_track(
        active_progress_fraction(task),
        color,
        palette,
        format!("transfers-active-{}", task.id),
        animate,
    )
}

/// Progress track for an upload/download activity row.
///
/// Paints a real percent when the model measured one, an indeterminate flow
/// track while active without a percent, and nothing for a terminal row whose
/// percent stayed unknown.
fn activity_progress_track(
    item: &ActivityItem,
    palette: &Palette,
    reduce_motion: bool,
) -> Option<Div> {
    let animate = activity_row_animates(item, reduce_motion);
    let color = activity_bar_color(item, palette);
    let id_base = format!("transfers-activity-progress-{}", item.key.label());
    match activity_progress(item) {
        ActivityProgress::Determinate(fraction) => Some(progress_track(
            Some(fraction),
            color,
            palette,
            id_base,
            animate,
        )),
        ActivityProgress::Indeterminate => {
            Some(progress_track(None, color, palette, id_base, animate))
        }
        ActivityProgress::None => None,
    }
}

fn tree_state_badge(
    state: TreeItemState,
    kind: TreeEntryKind,
    label: &'static str,
    cx: &App,
) -> Div {
    let (tone, icon) = match (kind, state) {
        (TreeEntryKind::Unknown, TreeItemState::Failed) => (BadgeTone::Danger, IconName::CircleX),
        (TreeEntryKind::Unknown, TreeItemState::Pending) => (BadgeTone::Neutral, IconName::Clock),
        (TreeEntryKind::Unknown, _) => (BadgeTone::Neutral, IconName::CircleDashed),
        (_, TreeItemState::Pending) => (BadgeTone::Neutral, IconName::Clock),
        (_, TreeItemState::CopiedUnverified) => (BadgeTone::Warning, IconName::CircleDashed),
        (_, TreeItemState::VerifiedSize | TreeItemState::VerifiedSha256) => {
            (BadgeTone::Success, IconName::CircleCheck)
        }
        (_, TreeItemState::SkippedSameName) => (BadgeTone::Neutral, IconName::CircleMinus),
        (_, TreeItemState::Failed) => (BadgeTone::Danger, IconName::CircleX),
    };
    status_badge_with_icon(icon, label, tone, cx)
}

/// Whether a durable journal row shows a retry affordance.
pub(crate) fn journal_record_retryable(record: &CopyRecord) -> bool {
    record.is_resumable() && !record.id.starts_with("rename-") && !record.id.starts_with("edit-")
}

/// Counts timeline rows that expose a retry action (transfers, journal records
/// and re-approvable uploads; downloads never retry).
pub(crate) fn retryable_timeline_count(items: &[UnifiedTransferItem<'_>]) -> usize {
    items
        .iter()
        .filter(|item| match item {
            UnifiedTransferItem::Session(task) => task.retry_affordance(),
            UnifiedTransferItem::Activity(activity) => activity_row_actions(activity).retry,
            UnifiedTransferItem::Journal(record) => journal_record_retryable(record),
            // Durable upload/download ledger rows have no re-approval binding.
            UnifiedTransferItem::Stored(_) => false,
        })
        .count()
}

/// Merges live transfer runs, in-memory upload/download activities and durable
/// journal records into one newest-first timeline, keeping only rows that
/// satisfy `filter` and `keyword`.
///
/// The keyword is narrowed over in-memory fields only, so typing re-renders from
/// data the view already holds. Upload/download activities stay separate
/// `Activity` rows and are never folded into journal records. Every matching
/// journal row is rendered without a count cap.
///
/// Durable upload/download rows (`stored`) are appended as separate read-only
/// `Stored` rows, filtered by the same keyword/status rules and never merged
/// into journal records.
#[cfg(test)]
pub(crate) fn merge_transfer_timeline<'a>(
    tasks: &'a [TaskSnapshot],
    activities: &'a [ActivityItem],
    records: &'a [CopyRecord],
    filter: TransferFilter,
    keyword: &str,
) -> Vec<UnifiedTransferItem<'a>> {
    merge_transfer_timeline_with_stored(tasks, activities, records, &[], filter, keyword)
}

/// Merges live session runs, in-memory upload/download activities, durable
/// `transfers.jsonl` records and durable upload/download audit records into
/// one newest-first timeline. `stored` is expected oldest first.
pub(crate) fn merge_transfer_timeline_with_stored<'a>(
    tasks: &'a [TaskSnapshot],
    activities: &'a [ActivityItem],
    records: &'a [CopyRecord],
    stored: &'a [StoredActivityRecord],
    filter: TransferFilter,
    keyword: &str,
) -> Vec<UnifiedTransferItem<'a>> {
    let needle = keyword.trim().to_lowercase();
    let matches_keyword = |item: &UnifiedTransferItem<'a>| {
        needle.is_empty() || transfer_search_text(item).contains(&needle)
    };
    let mut seen_run_ids = std::collections::HashSet::with_capacity(tasks.len());
    let mut out = Vec::new();
    for task in tasks.iter().rev() {
        seen_run_ids.insert(task.run_id.as_str());
        let include = match filter {
            TransferFilter::All => true,
            TransferFilter::Active => task.is_running() || task.is_queued(),
            TransferFilter::FailedOrInterrupted => {
                matches!(task.state, TaskState::Failed | TaskState::Cancelled)
            }
        };
        let item = UnifiedTransferItem::Session(task);
        if include && matches_keyword(&item) {
            out.push(item);
        }
    }
    for activity in activities {
        let include = match filter {
            TransferFilter::All => true,
            TransferFilter::Active => activity.is_active(),
            TransferFilter::FailedOrInterrupted => {
                matches!(
                    activity.state,
                    ActivityState::Failed | ActivityState::Cancelled
                )
            }
        };
        let item = UnifiedTransferItem::Activity(activity);
        if include && matches_keyword(&item) {
            out.push(item);
        }
    }
    for record in records.iter().rev() {
        if seen_run_ids.contains(record.id.as_str()) {
            continue;
        }
        let include = match filter {
            TransferFilter::All => true,
            TransferFilter::Active => false,
            TransferFilter::FailedOrInterrupted => matches!(
                record.state,
                CopyRecordState::Failed | CopyRecordState::Interrupted | CopyRecordState::Cancelled
            ),
        };
        let item = UnifiedTransferItem::Journal(record);
        if include && matches_keyword(&item) {
            out.push(item);
        }
    }
    for record in stored.iter().rev() {
        let include = match filter {
            TransferFilter::All => true,
            TransferFilter::Active => false,
            TransferFilter::FailedOrInterrupted => record.outcome.is_failed_or_interrupted(),
        };
        let item = UnifiedTransferItem::Stored(record);
        if include && matches_keyword(&item) {
            out.push(item);
        }
    }
    let now = now_unix_secs();
    let now_instant = Instant::now();
    out.sort_by_key(|item| std::cmp::Reverse(item.started_at(now, now_instant)));
    out
}

/// Shell callbacks the transfers view routes back into the app.
pub(crate) struct TransferHandlers {
    pub(crate) cancel: TransferCancelHandler,
    pub(crate) prioritize: TransferPrioritizeHandler,
    pub(crate) retry_task: TransferRetryTaskHandler,
    pub(crate) retry_failed_task: TransferRetryFailedTaskHandler,
    pub(crate) open_receipt: TransferOpenReceiptHandler,
    pub(crate) retry_record: TransferRetryRecordHandler,
    pub(crate) cancel_activity: ActivityCancelHandler,
    pub(crate) retry_activity: ActivityRetryHandler,
}

/// Cached workspace view combining live session transfer runs and durable
/// `transfers.jsonl` history, grouped into 进行中 / 已完成 / 失败·中断 sections.
pub(crate) struct TransfersView {
    tasks: Vec<TaskSnapshot>,
    /// In-memory upload/download session rows fed by the shell. Session-only:
    /// never persisted or merged into journal records.
    activities: Vec<ActivityItem>,
    history: TransferHistory,
    /// Durable upload/download history from `uploads.jsonl`/`downloads.jsonl`
    /// for earlier sessions. Rendered as read-only `历史记录` rows.
    stored_history: StoredActivityHistory,
    /// Versioned per-item evidence for live session tasks, keyed by task id.
    task_items: HashMap<TaskId, TaskItemsSnapshot>,
    /// Expanded folder-tree nodes, keyed stably by task/record id and path.
    /// Polls update snapshots without clearing this set.
    expanded_tree: HashSet<String>,
    /// Built folder trees memoized per owner and evidence signature.
    tree_cache: RefCell<TreeCache>,
    filter: TransferFilter,
    /// Current keyword filter text, mirroring the input's value.
    keyword: String,
    keyword_input: Entity<InputState>,
    handlers: TransferHandlers,
    _subscriptions: Vec<Subscription>,
}

impl TransfersView {
    pub(crate) fn new(
        handlers: TransferHandlers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let keyword_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("过滤来源、目标、状态或失败原因"));
        let subscription = cx.subscribe_in(
            &keyword_input,
            window,
            |this, input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.keyword = input.read(cx).value().to_string();
                    cx.notify();
                }
            },
        );
        Self {
            tasks: Vec::new(),
            activities: Vec::new(),
            history: TransferHistory::default(),
            stored_history: StoredActivityHistory::default(),
            task_items: HashMap::new(),
            expanded_tree: HashSet::new(),
            tree_cache: RefCell::new(TreeCache::default()),
            filter: TransferFilter::All,
            keyword: String::new(),
            keyword_input,
            handlers,
            _subscriptions: vec![subscription],
        }
    }

    /// Replaces the displayed in-session transfer snapshots, upload/download
    /// session activities, per-item evidence and durable journal history,
    /// notifying GPUI to re-render only this cached view. Folder-tree expansion
    /// state is intentionally preserved across polls.
    pub(crate) fn set_snapshots(
        &mut self,
        tasks: Vec<TaskSnapshot>,
        activities: Vec<ActivityItem>,
        history: TransferHistory,
        stored_history: StoredActivityHistory,
        task_items: HashMap<TaskId, TaskItemsSnapshot>,
        cx: &mut Context<Self>,
    ) {
        // Keep cached trees for owners that still exist; their evidence
        // signatures decide whether a rebuild is actually needed.
        let task_ids: HashSet<TaskId> = tasks.iter().map(|task| task.id).collect();
        let record_ids: HashSet<&str> = history
            .records
            .iter()
            .map(|record| record.id.as_str())
            .collect();
        self.tree_cache.get_mut().retain(|owner| {
            if let Some(id) = owner.strip_prefix("task-") {
                id.parse::<TaskId>().is_ok_and(|id| task_ids.contains(&id))
            } else if let Some(id) = owner.strip_prefix("record-") {
                record_ids.contains(id)
            } else {
                false
            }
        });
        self.tasks = tasks;
        self.activities = activities;
        self.history = history;
        self.stored_history = stored_history;
        self.task_items = task_items;
        cx.notify();
    }

    /// Compact cumulative summary folded from the timeline already in memory.
    ///
    /// The problem count is the control itself: one click narrows the timeline
    /// to failed / interrupted / cancelled runs, so triage starts without
    /// opening the journal, the catalog or the network.
    fn render_insights_bar(&self, insights: &TransferInsights, cx: &mut Context<Self>) -> Div {
        let palette = Palette::current(cx);
        let problems_button = Button::new("transfers-insights-problems")
            .xsmall()
            .when(insights.has_unfinished_items(), |button| button.danger())
            .when(!insights.has_unfinished_items(), |button| button.ghost())
            .label(insights.problems_label())
            .tooltip(if insights.has_unfinished_items() {
                format!(
                    "{}；只统计云间传输与本地传输日志，不含上传/下载记录；点击只看失败·中断筛选",
                    insights.summary_label()
                )
            } else {
                format!(
                    "{}；只统计云间传输与本地传输日志，不含上传/下载记录；当前没有待处理或失败的对象",
                    insights.summary_label()
                )
            })
            .accessibility_label(format!(
                "{}，切换到失败·中断筛选",
                insights.problems_label()
            ))
            .on_click(cx.listener(|this, _, _, cx| {
                this.filter = TransferFilter::FailedOrInterrupted;
                cx.notify();
            }));

        record_row_card(&palette, px(10.))
            .child(
                Icon::new(IconName::Sigma)
                    .small()
                    .text_color(palette.accent_text),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .font_features(tabular_figures())
                    .text_color(palette.text_muted)
                    .child(SharedString::from(insights.headline_label())),
            )
            .child(problems_button)
    }

    fn render_live_speed(
        &self,
        task_id: TaskId,
        progress: &TaskProgress,
        palette: &Palette,
        reduce_motion: bool,
    ) -> Div {
        let presentation = live_speed_presentation(progress, reduce_motion);
        let speed_text = div()
            .text_xs()
            .font_features(tabular_figures())
            .text_color(if presentation.measured {
                palette.accent_text
            } else {
                palette.text_muted
            })
            .child(SharedString::from(presentation.speed.clone()));
        let speed_element = if presentation.animate {
            speed_text
                .with_animation(
                    SharedString::from(format!("transfers-speed-pulse-{task_id}")),
                    Animation::new(Duration::from_millis(900)).repeat_synced(),
                    |element, delta| {
                        let wave = (delta * std::f32::consts::TAU).sin() * 0.5 + 0.5;
                        element.opacity(0.62 + 0.38 * wave)
                    },
                )
                .into_any_element()
        } else {
            speed_text.into_any_element()
        };
        let mut line = h_flex()
            .w_full()
            .min_w_0()
            .items_center()
            .gap_1p5()
            .text_xs()
            .text_color(palette.text_muted)
            .child(
                div()
                    .font_features(tabular_figures())
                    .child(SharedString::from(presentation.bytes)),
            )
            .child("·")
            .child(speed_element);
        if let Some(eta) = presentation.eta {
            line = line.child("·").child(
                div()
                    .font_features(tabular_figures())
                    .child(SharedString::from(eta)),
            );
        }
        let mut block = v_flex().w_full().gap_1().child(line);
        if presentation.measured {
            block = block.child(flow_track(
                palette.accent,
                SharedString::from(format!("transfers-speed-flow-{task_id}")),
                presentation.animate,
                1200,
                0.32,
                px(2.),
            ));
        }
        block
    }

    fn render_cached_tree(
        &self,
        owner: &str,
        signature: u64,
        build: impl FnOnce() -> Option<TransferTree>,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let mut cache = self.tree_cache.borrow_mut();
        let tree = cache.get_or_build(owner, signature, build)?;
        Some(self.render_tree_section(tree, owner, palette, cx))
    }

    fn render_tree_section(
        &self,
        tree: &TransferTree,
        owner: &str,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let rows = visible_tree_rows(tree, &self.expanded_tree, owner);
        let mut list = v_flex().w_full().gap_0p5();
        for row in rows {
            list = list.child(self.render_tree_row(row, owner, palette, cx));
        }
        v_flex()
            .w_full()
            .min_w_0()
            .gap_1()
            .mt_1()
            .pt_1p5()
            .pl_2()
            .border_l_1()
            .border_color(palette.border)
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .gap_1p5()
                    .child(
                        Icon::new(IconName::FolderTree)
                            .xsmall()
                            .text_color(palette.accent_text),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .font_medium()
                            .text_color(palette.text_muted)
                            .child("文件夹内容"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .font_features(tabular_figures())
                            .text_color(palette.text_subtle)
                            .child(SharedString::from(tree.summary.label())),
                    ),
            )
            .child(list)
    }

    fn render_tree_row(
        &self,
        row: VisibleTreeRow<'_>,
        owner: &str,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let node = row.node;
        let indent = px(6.0 + row.depth as f32 * 14.0);
        let mono_font_family = cx.theme().mono_font_family.clone();
        if node.is_expandable() {
            let key_owner = owner.to_owned();
            let path = node.path.clone();
            let expanded = row.expanded;
            let summary = node.summary.label();
            let name = node.name.clone();
            let toggle_id =
                SharedString::from(format!("transfers-tree-toggle-{owner}-{}", node.path));
            let accessibility = format!(
                "{}文件夹 {}，{}",
                if expanded { "折叠" } else { "展开" },
                node.path,
                summary
            );
            return Button::new(toggle_id)
                .ghost()
                .xsmall()
                .w_full()
                .accessibility_label(accessibility)
                .on_click(cx.listener(move |this, _, _, cx| {
                    toggle_tree_node(&mut this.expanded_tree, &key_owner, &path);
                    cx.notify();
                }))
                .child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .items_center()
                        .gap_1p5()
                        .pl(indent)
                        .child(
                            Icon::new(if expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .xsmall()
                            .text_color(palette.text_muted),
                        )
                        .child(
                            Icon::new(if expanded {
                                IconName::FolderOpen
                            } else {
                                IconName::Folder
                            })
                            .xsmall()
                            .text_color(palette.accent_text),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_family(mono_font_family)
                                .text_xs()
                                .text_color(palette.text)
                                .child(SharedString::from(name)),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_xs()
                                .font_features(tabular_figures())
                                .text_color(palette.text_muted)
                                .child(SharedString::from(summary)),
                        ),
                )
                .into_any_element();
        }

        let (icon, icon_color) = match node.kind {
            TreeEntryKind::Directory => (IconName::Folder, palette.accent_text),
            TreeEntryKind::File => (IconName::File, palette.text_muted),
            TreeEntryKind::Unknown => (IconName::FileQuestionMark, palette.text_subtle),
        };
        let mut content = h_flex()
            .w_full()
            .min_w_0()
            .items_center()
            .gap_1p5()
            .pl(indent)
            .child(div().w(px(14.)).flex_shrink_0())
            .child(Icon::new(icon).xsmall().text_color(icon_color))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(mono_font_family)
                    .text_xs()
                    .text_color(palette.text)
                    .child(SharedString::from(node.name.clone())),
            );
        if node.kind == TreeEntryKind::Directory {
            content = content.child(
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .font_features(tabular_figures())
                    .text_color(palette.text_muted)
                    .child(SharedString::from(node.summary.label())),
            );
        }
        if let (Some(state), Some(label)) = (node.state, node.status_label()) {
            content = content.child(tree_state_badge(state, node.kind, label, cx));
        }
        content.into_any_element()
    }

    fn render_transfer_section(
        &self,
        section: TransferSection,
        items: &[UnifiedTransferItem<'_>],
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let count = items.len();
        let (icon, color, tone) = match section {
            TransferSection::Ongoing => (IconName::Loader, palette.accent_text, BadgeTone::Accent),
            TransferSection::Completed => {
                (IconName::CircleCheck, palette.success, BadgeTone::Success)
            }
            TransferSection::FailedOrInterrupted => {
                (IconName::TriangleAlert, palette.danger, BadgeTone::Danger)
            }
        };
        let heading_color = if count == 0 {
            palette.text_subtle
        } else {
            color
        };
        let badge_tone = if count == 0 { BadgeTone::Neutral } else { tone };
        let mut body = v_flex().w_full().gap_2();
        if items.is_empty() {
            body = body.child(
                div()
                    .w_full()
                    .px_1()
                    .py_1()
                    .text_xs()
                    .text_color(palette.text_subtle)
                    .child(section.empty_label()),
            );
        } else {
            let now = now_unix_secs();
            let now_instant = Instant::now();
            let mut last_day = None;
            for item in items {
                let day = transfer_day(item.started_at(now, now_instant), now);
                if last_day != Some(day) {
                    body = body.child(transfer_day_header(day, palette));
                    last_day = Some(day);
                }
                let row = match item {
                    UnifiedTransferItem::Session(task) => self.render_session_task(task, cx),
                    UnifiedTransferItem::Activity(activity) => {
                        self.render_activity_row(activity, palette, cx)
                    }
                    UnifiedTransferItem::Journal(record) => self.render_journal_record(record, cx),
                    UnifiedTransferItem::Stored(record) => {
                        self.render_stored_activity_row(record, palette, cx)
                    }
                };
                // Activity rows paint their own percent/indeterminate track;
                // durable ledger rows paint no track at all; transfer session
                // rows paint theirs only while active.
                let renders_own_progress = matches!(
                    item,
                    UnifiedTransferItem::Activity(_) | UnifiedTransferItem::Stored(_)
                ) || matches!(
                    item,
                    UnifiedTransferItem::Session(task)
                        if task.is_running() || task.is_queued()
                );
                body = body.child(
                    v_flex()
                        .w_full()
                        .gap_1()
                        .child(row)
                        .when(!renders_own_progress, |this| {
                            this.child(transfer_ratio_bar(item, palette))
                        }),
                );
            }
        }
        v_flex()
            .w_full()
            .gap_2()
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .pt_1()
                    .child(Icon::new(icon).small().text_color(heading_color))
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .text_color(palette.text)
                            .child(section.label()),
                    )
                    .child(status_badge(format!("{count} 条"), badge_tone, cx)),
            )
            .child(body)
    }

    fn render_activity_row(
        &self,
        item: &ActivityItem,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let mono_font_family = cx.theme().mono_font_family.clone();
        let reduce_motion = cx.reduce_motion();
        let live = activity_live_presentation(item, reduce_motion);
        let (state_icon, color, state_label) = activity_state_presentation(item, palette);
        let (kind_icon, kind_label) = activity_kind_presentation(item.kind);
        let actions = activity_row_actions(item);
        let key = item.key.clone();
        let key_label = key.label();
        let route = activity_route_label(item);

        let kind_group = pulse_wrapper(
            h_flex()
                .flex_shrink_0()
                .items_center()
                .gap_1()
                .child(Icon::new(kind_icon).xsmall().text_color(palette.text_muted))
                .child(
                    div()
                        .text_xs()
                        .font_semibold()
                        .text_color(palette.text_muted)
                        .child(kind_label),
                ),
            SharedString::from(format!("transfers-activity-kind-pulse-{key_label}")),
            1200,
            live.animate_row,
        );

        let mut header = h_flex()
            .w_full()
            .min_w_0()
            .items_center()
            .gap_2()
            .child(kind_group)
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_1()
                    .child(Icon::new(state_icon).xsmall().text_color(color))
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(color)
                            .child(state_label),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(mono_font_family)
                    .text_xs()
                    .text_color(palette.text)
                    .child(SharedString::from(route)),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .font_features(tabular_figures())
                    .text_color(palette.text_muted)
                    .child(SharedString::from(format!("已用 {}s", item.elapsed_secs))),
            );

        if actions.show_cancel {
            let cancel_label = if item.cancelling {
                "正在取消…"
            } else if item.state == ActivityState::Queued {
                "取消排队"
            } else {
                "取消"
            };
            let accessibility = if item.cancelling {
                format!("正在取消{kind_label} {}", key.id)
            } else if item.state == ActivityState::Queued {
                format!("取消排队{kind_label} {}", key.id)
            } else {
                format!("取消{kind_label} {}", key.id)
            };
            let mut cancel_btn = Button::new(SharedString::from(format!(
                "transfers-activity-cancel-{key_label}"
            )))
            .danger()
            .xsmall()
            .icon(IconName::X)
            .label(cancel_label)
            .disabled(!actions.cancel_enabled)
            .tooltip(if item.state == ActivityState::Queued {
                "取消排队，不会启动子进程"
            } else {
                "终止任务并等待后台进程退出回收后才确认已取消"
            })
            .accessibility_label(accessibility);
            if actions.cancel_enabled {
                let cancel_key = key.clone();
                cancel_btn = cancel_btn.on_click(cx.listener(move |this, _, _, cx| {
                    (this.handlers.cancel_activity)(cancel_key.clone(), cx);
                }));
            }
            header = header.child(cancel_btn);
        }
        if actions.retry {
            let retry_key = key.clone();
            header = header.child(
                Button::new(SharedString::from(format!(
                    "transfers-activity-retry-{key_label}"
                )))
                .xsmall()
                .icon(IconName::RefreshCw)
                .label("重试")
                .tooltip("重新打开上传审批，只重试失败或取消的文件（不自动覆盖）")
                .accessibility_label(format!("重试{kind_label}任务 {}", key.id))
                .on_click(cx.listener(move |this, _, window, cx| {
                    (this.handlers.retry_activity)(retry_key.clone(), window, cx);
                })),
            );
        }

        let mut meta = h_flex()
            .w_full()
            .min_w_0()
            .items_center()
            .gap_1p5()
            .text_xs()
            .font_features(tabular_figures())
            .text_color(palette.text_muted);
        let mut has_meta = false;
        if let Some(bytes) = &live.bytes {
            meta = meta.child(SharedString::from(bytes.clone()));
            has_meta = true;
        }
        if let Some(speed) = &live.speed {
            if has_meta {
                meta = meta.child("·");
            }
            let speed_color = match item.speed_bps {
                Some(0) => palette.amber,
                Some(_) => palette.accent_text,
                None => palette.text_muted,
            };
            let speed_element = div()
                .text_xs()
                .font_features(tabular_figures())
                .text_color(speed_color)
                .child(SharedString::from(speed.clone()));
            meta = meta.child(if live.animate_speed {
                speed_element
                    .with_animation(
                        SharedString::from(format!("transfers-activity-speed-pulse-{key_label}")),
                        Animation::new(Duration::from_millis(900)).repeat_synced(),
                        |element, delta| {
                            let wave = (delta * std::f32::consts::TAU).sin() * 0.5 + 0.5;
                            element.opacity(0.62 + 0.38 * wave)
                        },
                    )
                    .into_any_element()
            } else {
                speed_element.into_any_element()
            });
            has_meta = true;
        }
        if let Some(eta) = &live.eta {
            if has_meta {
                meta = meta.child("·");
            }
            meta = meta.child(SharedString::from(eta.clone()));
            has_meta = true;
        }
        if has_meta {
            meta = meta.child("·");
        }
        meta = meta.child(
            div()
                .flex_shrink_0()
                .text_color(palette.text_subtle)
                .child("仅当前会话"),
        );

        let mut row = record_card(palette, px(12.), px(6.))
            .min_w_0()
            .child(header)
            .child(meta);
        if let Some(track) = activity_progress_track(item, palette, reduce_motion) {
            row = row.child(track);
        }
        row.child(
            div()
                .w_full()
                .truncate()
                .text_xs()
                .text_color(palette.text_subtle)
                .child("会话内快照，不并入持久化传输日志。"),
        )
    }

    /// Read-only durable upload/download ledger row. No cancel, retry or
    /// receipt action, no progress track, and no invented bytes or duration.
    fn render_stored_activity_row(
        &self,
        record: &StoredActivityRecord,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let mono_font_family = cx.theme().mono_font_family.clone();
        let (state_icon, color, state_label) =
            stored_activity_state_presentation(record.outcome, palette);
        let kind_icon = activity_kind_icon(record.kind);
        let kind_label = record.kind.label();
        let route = record.route_label();

        let header = h_flex()
            .w_full()
            .min_w_0()
            .items_center()
            .gap_2()
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_1()
                    .child(Icon::new(kind_icon).xsmall().text_color(palette.text_muted))
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(palette.text_muted)
                            .child(kind_label),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_1()
                    .child(Icon::new(state_icon).xsmall().text_color(color))
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(color)
                            .child(state_label),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(mono_font_family)
                    .text_xs()
                    .text_color(palette.text)
                    .child(SharedString::from(route)),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(palette.text_subtle)
                    .child("历史记录"),
            );

        let meta = h_flex()
            .w_full()
            .min_w_0()
            .items_center()
            .gap_1p5()
            .text_xs()
            .font_features(tabular_figures())
            .text_color(palette.text_muted);
        let meta = if let Some(counts) = record.upload_counts_label() {
            meta.child(SharedString::from(counts))
        } else {
            meta.child("远端文件 · 大小、耗时与本地路径未记录")
        };

        record_card(palette, px(12.), px(6.))
            .min_w_0()
            .child(header)
            .child(meta)
            .child(
                div()
                    .w_full()
                    .truncate()
                    .text_xs()
                    .text_color(palette.text_subtle)
                    .child(record.history_note()),
            )
    }

    fn render_session_task(&self, task: &TaskSnapshot, cx: &mut Context<Self>) -> Div {
        let palette = Palette::current(cx);
        let mono_font_family = cx.theme().mono_font_family.clone();
        let (icon, color, state_label) = task_state_presentation(task, &palette);
        let id = task.id;
        let reduce_motion = cx.reduce_motion();
        let animate_active = active_row_animates(task, reduce_motion);

        let (kind_icon, kind_label) = activity_kind_presentation(ActivityKind::Transfer);
        let mut header = h_flex()
            .w_full()
            .min_w_0()
            .items_center()
            .gap_2()
            .child(pulse_wrapper(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_1()
                    .child(Icon::new(kind_icon).xsmall().text_color(palette.text_muted))
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(palette.text_muted)
                            .child(kind_label),
                    ),
                SharedString::from(format!("transfers-state-pulse-{id}")),
                1200,
                animate_active,
            ))
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_1()
                    .child(Icon::new(icon).xsmall().text_color(color))
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(color)
                            .child(state_label),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(mono_font_family.clone())
                    .text_xs()
                    .text_color(palette.text)
                    .child(SharedString::from(format!(
                        "{} → {}",
                        task.source, task.destination
                    ))),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .font_features(tabular_figures())
                    .text_color(palette.text_muted)
                    .child(SharedString::from(format!("已用 {}s", task.elapsed_secs))),
            );

        if task.is_running() || task.is_queued() {
            let cancel_label = if task.cancelling {
                "正在取消…"
            } else if task.is_queued() {
                "取消排队"
            } else {
                "取消"
            };
            let mut cancel_btn = Button::new(SharedString::from(format!("transfers-cancel-{id}")))
                .danger()
                .xsmall()
                .icon(IconName::X)
                .label(cancel_label)
                .disabled(task.cancelling)
                .tooltip(if task.is_queued() {
                    "取消排队，不会启动子进程"
                } else {
                    "终止传输并等待 rclone 子进程退出回收后才确认已取消"
                })
                .accessibility_label(if task.cancelling {
                    format!("正在取消传输 {id}")
                } else if task.is_queued() {
                    format!("取消排队任务 {id}")
                } else {
                    format!("取消传输 {id}")
                });
            if !task.cancelling {
                cancel_btn = cancel_btn.on_click(cx.listener(move |this, _, _, cx| {
                    (this.handlers.cancel)(id, cx);
                }));
            }
            if task.can_prioritize() {
                header = header.child(
                    Button::new(SharedString::from(format!("transfers-prioritize-{id}")))
                        .ghost()
                        .xsmall()
                        .icon(IconName::ArrowUpToLine)
                        .tooltip("移到等待队列队首，不中断当前任务")
                        .accessibility_label(format!("优先执行排队任务 {id}"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            (this.handlers.prioritize)(id, cx);
                        })),
                );
            }
            header = header.child(cancel_btn);
        } else {
            let failed_retry_count = task.failed_retry_items().len();
            if failed_retry_count > 0 {
                header = header.child(
                    Button::new(SharedString::from(format!("transfers-retry-failed-{id}")))
                        .xsmall()
                        .icon(IconName::RefreshCw)
                        .label(format!("仅重试失败 {failed_retry_count} 项"))
                        .tooltip("只把失败项重新加入审批；已复制与跳过项不会重试")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            (this.handlers.retry_failed_task)(id, window, cx);
                        })),
                );
            }
            if task.retry_affordance() {
                header = header.child(
                    Button::new(SharedString::from(format!("transfers-retry-task-{id}")))
                        .xsmall()
                        .icon(IconName::RefreshCw)
                        .label("重试")
                        .tooltip("重新打开复制审批并核对目标位置（不自动覆盖）")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            (this.handlers.retry_task)(id, window, cx);
                        })),
                );
            }
            let receipt_snapshot = task.clone();
            header = header.child(
                Button::new(SharedString::from(format!("transfers-receipt-{id}")))
                    .primary()
                    .xsmall()
                    .icon(IconName::File)
                    .label("查看回执")
                    .tooltip("打开逐文件校验回执与部分产物说明")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        (this.handlers.open_receipt)(receipt_snapshot.clone(), window, cx);
                    })),
            );
        }

        let summary_counts = task
            .receipt()
            .map(|r| summary_label(r.summary()))
            .unwrap_or_else(|| {
                format!(
                    "已复制 {} · 跳过 {} · 失败 {} · 待处理 {}",
                    task.copied, task.skipped, task.failed, task.pending
                )
            });

        let mut row = record_card(&palette, px(12.), px(6.))
            .min_w_0()
            .child(header)
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .font_features(tabular_figures())
                    .text_color(palette.text_muted)
                    .child(SharedString::from(if task.is_running() {
                        format!("{} · {}", task.phase_label(), task.progress_label())
                    } else {
                        task.progress_label()
                    }))
                    .child("·")
                    .child(SharedString::from(task.bytes_label()))
                    .when(task.is_terminal(), |this| {
                        this.child("·").child(SharedString::from(format!(
                            "校验：{}",
                            task.verification_label()
                        )))
                    })
                    .when_some(task.current_item.clone(), |this, current| {
                        this.child("·").child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_family(mono_font_family.clone())
                                .child(SharedString::from(format!("当前：{current}"))),
                        )
                    }),
            )
            .when_some(
                task.is_running().then_some(task.progress).flatten(),
                |this, progress| {
                    // Live bytes/speed/ETA come only from numbers the rclone
                    // child printed; a missing rate stays "计算中".
                    this.child(self.render_live_speed(id, &progress, &palette, reduce_motion))
                },
            )
            .when(task.is_running() || task.is_queued(), |this| {
                this.child(active_progress_track(task, &palette, reduce_motion))
            })
            .child(
                div()
                    .text_xs()
                    .font_features(tabular_figures())
                    .text_color(palette.text_muted)
                    .child(SharedString::from(summary_counts)),
            )
            .child(
                div()
                    .w_full()
                    .truncate()
                    .text_xs()
                    .text_color(palette.text_subtle)
                    .child(SharedString::from(task.capability_note())),
            );

        if let Some(receipt) = task.receipt()
            && !task.journal_failure_is_primary()
            && let Some(panel) = receipt_failure(receipt)
        {
            row = row
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.danger)
                        .child(panel.happened),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child(panel.next_step),
                );
        }
        if let Some(journal_err) = &task.journal_error {
            row = row.child(
                div()
                    .text_xs()
                    .text_color(palette.amber)
                    .child(SharedString::from(journal_err.clone())),
            );
        }
        if task.checkpoint_failures > 0 {
            row = row.child(
                div()
                    .text_xs()
                    .text_color(palette.amber)
                    .child(SharedString::from(format!(
                        "{} 条逐项断点未能写入本地日志；最终状态仍以校验结果为准。",
                        task.checkpoint_failures
                    ))),
            );
        }
        for issue in task.issues.iter().take(3) {
            row = row.child(
                div()
                    .text_xs()
                    .text_color(palette.danger)
                    .child(SharedString::from(format!(
                        "{}: {}",
                        issue.path, issue.message
                    ))),
            );
        }
        let items_snapshot = self.task_items.get(&task.id);
        let live_items = items_snapshot
            .map(|snapshot| snapshot.items.as_slice())
            .unwrap_or(&[]);
        let signature = session_tree_signature(
            task,
            items_snapshot.map(|snapshot| snapshot.generation),
            live_items,
        );
        if let Some(tree_section) = self.render_cached_tree(
            &format!("task-{id}"),
            signature,
            || session_task_tree(task, live_items),
            &palette,
            cx,
        ) {
            row = row.child(tree_section);
        }
        row
    }

    fn render_journal_record(&self, record: &CopyRecord, cx: &mut Context<Self>) -> Div {
        let palette = Palette::current(cx);
        let mono_font_family = cx.theme().mono_font_family.clone();
        let (icon, color, state_label) = record_state_presentation(record.state, &palette);
        let retry_record = record.clone();

        let mut row = record_card(&palette, px(12.), px(6.))
            .min_w_0()
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap_1()
                            .child(
                                Icon::new(IconName::ArrowLeftRight)
                                    .xsmall()
                                    .text_color(palette.text_muted),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(palette.text_muted)
                                    .child(ActivityKind::Transfer.label()),
                            ),
                    )
                    .child(Icon::new(icon).xsmall().text_color(color))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .font_semibold()
                            .text_color(color)
                            .child(state_label),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(mono_font_family.clone())
                            .text_xs()
                            .text_color(palette.text)
                            .child(paths_label(record)),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .font_features(tabular_figures())
                            .text_color(palette.text_muted)
                            .child(SharedString::from(record_age_label(record))),
                    )
                    .when(journal_record_retryable(record), |this| {
                        this.child(
                            Button::new(SharedString::from(format!(
                                "transfers-record-retry-{}",
                                record.id
                            )))
                            .xsmall()
                            .icon(IconName::RefreshCw)
                            .label("重试")
                            .tooltip("重新打开复制确认弹窗，只复制未完成项目")
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    (this.handlers.retry_record)(retry_record.clone(), window, cx);
                                },
                            )),
                        )
                    }),
            )
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .text_xs()
                    .font_features(tabular_figures())
                    .text_color(palette.text_muted)
                    .child(SharedString::from(counts_label(record)))
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_subtle)
                            .child("日志摘要"),
                    ),
            );

        if !record.verification_issues.is_empty() {
            row = row.child(
                div()
                    .text_xs()
                    .text_color(palette.danger)
                    .child(SharedString::from(format!(
                        "校验未通过路径：{}",
                        record.verification_issues.join("、")
                    ))),
            );
        }

        let signature = journal_tree_signature(record);
        if let Some(tree_section) = self.render_cached_tree(
            &format!("record-{}", record.id),
            signature,
            || journal_record_tree(record),
            &palette,
            cx,
        ) {
            row = row.child(tree_section);
        }

        row
    }
}

impl Render for TransfersView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::current(cx);
        let mono_font_family = cx.theme().mono_font_family.clone();
        let active_count = self
            .tasks
            .iter()
            .filter(|task| task.is_running() || task.is_queued())
            .count()
            + self
                .activities
                .iter()
                .filter(|item| item.is_active())
                .count();
        let interrupted_count =
            self.history.interrupted_count() + self.stored_history.interrupted_count();
        let keyword = self.keyword.clone();
        let timeline = merge_transfer_timeline_with_stored(
            &self.tasks,
            &self.activities,
            &self.history.records,
            &self.stored_history.records,
            self.filter,
            &keyword,
        );
        let timeline_len = timeline.len();
        let retryable_count = retryable_timeline_count(&timeline);
        // V9-3B: cumulative summary of every transfer/journal run this view
        // already holds. Folded here from memory only; uploads/downloads
        // (session and durable history) are deliberately excluded.
        let insights = fold_transfer_insights(&self.tasks, &self.history.records);
        let insights_bar = (insights.runs > 0).then(|| self.render_insights_bar(&insights, cx));

        let filter_pills =
            h_flex()
                .items_center()
                .gap_1()
                .children(TransferFilter::ALL.into_iter().map(|mode| {
                    let selected = self.filter == mode;
                    Button::new(("transfers-filter", mode as usize))
                        .xsmall()
                        .when(selected, |b| b.primary())
                        .when(!selected, |b| b.ghost())
                        .label(mode.label())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.filter = mode;
                            cx.notify();
                        }))
                }));

        // In-memory keyword filter: the input only writes `self.keyword`, and the
        // timeline is narrowed from snapshots the view already owns.
        let keyword_input = div().w(px(240.)).child(
            Input::new(&self.keyword_input)
                .xsmall()
                .cleanable(true)
                .prefix(
                    Icon::new(IconName::Search)
                        .xsmall()
                        .text_color(palette.text_muted),
                ),
        );

        let mut unified_card = outlined_section_card(&palette).child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_2()
                .flex_wrap()
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Icon::new(IconName::ListChecks)
                                .small()
                                .text_color(palette.accent_text),
                        )
                        .child(
                            div()
                                .text_sm()
                                .font_semibold()
                                .text_color(palette.text)
                                .child("全部传输记录"),
                        )
                        .when(active_count > 0, |this| {
                            this.child(status_badge(
                                format!("{active_count} 个进行中"),
                                BadgeTone::Accent,
                                cx,
                            ))
                        })
                        .when(interrupted_count > 0, |this| {
                            this.child(status_badge(
                                format!("{interrupted_count} 条中断"),
                                BadgeTone::Warning,
                                cx,
                            ))
                        }),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap_3()
                        .flex_wrap()
                        .child(filter_pills)
                        .child(keyword_input)
                        .child(
                            div()
                                .text_xs()
                                .font_features(tabular_figures())
                                .text_color(palette.text_muted)
                                .child(SharedString::from(if retryable_count > 0 {
                                    format!("共 {} 条 · {} 条可重试", timeline_len, retryable_count)
                                } else {
                                    format!("共 {} 条", timeline_len)
                                })),
                        ),
                ),
        );

        if let Some(error) = &self.history.load_error {
            unified_card = unified_card.child(
                Alert::error(
                    "transfers-history-load-error",
                    SharedString::from(error.clone()),
                )
                .title("无法读取本地传输记录"),
            );
        }
        if let Some(error) = &self.stored_history.load_error {
            unified_card = unified_card.child(
                Alert::error(
                    "transfers-stored-history-load-error",
                    SharedString::from(error.clone()),
                )
                .title("无法读取本地上传/下载历史"),
            );
        }
        let corrupt_lines = self.history.skipped_lines + self.stored_history.skipped_lines;
        let ignored_events = self.history.ignored_events + self.stored_history.unknown_events;
        if corrupt_lines > 0 || ignored_events > 0 {
            let mut details = Vec::new();
            if corrupt_lines > 0 {
                details.push(format!("{corrupt_lines} 行无法解析"));
            }
            if ignored_events > 0 {
                details.push(format!("{ignored_events} 条事件无法识别或校验未通过"));
            }
            unified_card = unified_card.child(
                Alert::warning(
                    "transfers-history-corrupt-lines",
                    format!("{}；其余记录可查看或重试。", details.join("，")),
                )
                .title("部分日志行已跳过"),
            );
        }

        if timeline.is_empty() {
            let (empty_title, empty_body) = if keyword.trim().is_empty() {
                match self.filter {
                    TransferFilter::All => (
                        "暂无上传、下载或传输记录",
                        SharedString::from(
                            "批准复制、上传或下载后，后台任务、当前会话（仅当前会话）与持久化日志（transfers.jsonl / uploads.jsonl / downloads.jsonl）都会汇总在这里；上传/下载历史仅显示本次启动之前的记录。",
                        ),
                    ),
                    TransferFilter::Active => (
                        "当前没有进行中的上传、下载或传输",
                        SharedString::from("所有已完成或历史传输可通过切换到「全部」查看。"),
                    ),
                    TransferFilter::FailedOrInterrupted => (
                        "没有失败、取消或中断的任务",
                        SharedString::from("当前会话与本地日志中没有任何未完成的异常记录。"),
                    ),
                }
            } else {
                // Naming the keyword, not silently showing an empty list, so the
                // user knows the timeline is filtered rather than empty.
                (
                    "没有匹配的上传、下载或传输记录",
                    SharedString::from(format!(
                        "来源、目标、类型、状态或失败原因都不含「{}」；清空关键词即可恢复完整时间线。",
                        keyword.trim()
                    )),
                )
            };
            unified_card = unified_card.child(empty_state(
                IconName::ListChecks,
                empty_title,
                Some(empty_body),
                cx,
            ));
        } else {
            let sections = group_transfer_sections(timeline);
            let mut section_rows = v_flex().w_full().gap_4();
            for section in TransferSection::ALL {
                let items = sections.get(section);
                section_rows =
                    section_rows.child(self.render_transfer_section(section, items, &palette, cx));
            }
            unified_card = unified_card.child(section_rows);
        }

        if let Some(path) = &self.history.journal_path {
            unified_card = unified_card.child(
                div()
                    .w_full()
                    .min_w_0()
                    .truncate()
                    .px_2p5()
                    .py_1p5()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(palette.border)
                    .bg(palette.elevated_bg)
                    .font_family(mono_font_family.clone())
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child(SharedString::from(format!("持久化日志：{path}"))),
            );
        }

        div()
            .id("transfers-view-scroll")
            .size_full()
            .overflow_y_scroll()
            .p_5()
            .child(
                v_flex()
                    .w_full()
                    .gap_4()
                    .child(
                        v_flex()
                            .w_full()
                            .gap_1()
                            .child(
                                div()
                                    .text_base()
                                    .font_semibold()
                                    .text_color(palette.text)
                                    .child("传输与历史"),
                            )
                            .child(div().text_xs().text_color(palette.text_muted).child(
                                "只复制不覆盖、不删除；上传/下载会话标注「仅当前会话」，持久化历史标注「历史记录」且只读，重试需重新确认。",
                            )),
                    )
                    .when_some(insights_bar, |this, bar| this.child(bar))
                    .child(unified_card),
            )
    }
}

#[cfg(test)]
#[path = "transfers_tests.rs"]
mod tests;
