//! Arc Floating Canvas main shell (`OlyvoApp`).
//!
//! Coordinates the translucent left `SidebarView`, the `8px`-inset floating
//! workspace card(s) (Welcome gate, Home Overview, Single Browse +
//! `WorkspaceHeaderView`, ArcMD Split-Card Dual Pane with hover pill splitter,
//! `RecentView`, `TransfersView`, `AddCloudView`, `SettingsView`), the optional
//! `InspectorView`, `TransferPillView`, `CommandSearchOverlay`, modal sheets
//! (`HelpSheet`, `CopySheet`, `ReceiptSheet`, `DownloadSheet`), signal-driven
//! background service wakeups, conditional 1s elapsed ticker, native window
//! activation/appearance observation, and clean preference persistence.

use crate::infra::async_signal::AsyncSignal;
use crate::infra::rclone_backend::RcloneBackend;
use crate::infra::saved_searches::SavedSearch;
use crate::infra::settings::{
    self, AutoIndexRefreshInterval, BrowseViewMode, MotionPreference, RowDensity, StartupPage,
    TabSnapshot, ThemePreference, ThumbnailCacheBudget, TransferBandwidthLimit, UiPrefs,
    normalize_capability_timeout_ms,
};
use crate::infra::workspaces::Workspace;
use crate::models::backend_config_model::ConfigCommand;
use crate::models::download_model::{DownloadFailure, DownloadPlan, download_from_selection};
use crate::motion::{
    OVERLAY_MS, effective_duration_ms, effective_reduce_motion, effective_spring,
    overlay_transition,
};
use crate::services::download_service::{
    DownloadId, DownloadService, DownloadSnapshot, DownloadState, DragOutRun, MAX_DRAG_OUT_FILES,
    drag_out_plan, reveal_in_finder, reveal_target,
};
use crate::services::thumbnail_service::ThumbnailStore;
use crate::services::transfer_service::{
    self, PollReport, TaskId, TaskSnapshot, TaskState, TransferCapabilities, TransferRequest,
    TransferService,
};
use crate::services::update_service::UpdateService;
use crate::session::{
    ActiveSheet, Command, Connection, FileComparePair, FocusMovement, PaneId, PaneLayout, Route,
    SortColumn, TransferSnapshot, WorkspaceView,
};
use crate::store::{SessionStore, StoreEvent};
use crate::theme::{
    INSPECTOR_WIDTH, MIN_PANE_WIDTH, Palette, SIDEBAR_WIDTH, TOOLBAR_HEIGHT, apply_theme_tuning,
};
use crate::views::add_cloud::AddCloudView;
use crate::views::command_search::{
    CommandActionHandler, CommandSearchOverlay, SavedSearchHandler, SearchCopyHandler,
    SearchDownloadHandler,
};
use crate::views::file_list::{
    CopyRequestHandler, DragOutRequestHandler, ExternalDropHandler, FileListView,
    InspectRequestHandler, LocalDragProvider, OpenFileHandler, PasteRequestHandler,
};
use crate::views::header::WorkspaceHeaderView;
use crate::views::home::{HomeView, QuickContinueIntent};
use crate::views::inspector::InspectorView;
use crate::views::recent::{RecentRetryRecordHandler, RecentView};
use crate::views::settings_page::{SettingsCallbacks, SettingsInitialPrefs, SettingsView};
use crate::views::sheets::copy_sheet::{self, ApproveTransferHandler};
use crate::views::sheets::download_sheet::{self, DownloadSheetHandle};
use crate::views::sheets::file_compare_sheet::{FileCompareSheet, build_file_compare_sheet};
use crate::views::sheets::go_to_path_sheet::GoToPathSheet;
use crate::views::sheets::help_sheet::HelpSheet;
use crate::views::sheets::preview_sheet;
use crate::views::sheets::receipt_sheet::{self, ReceiptExportHandler, RetryHandler};
use crate::views::sheets::rename_sheet;
use crate::views::sidebar::SidebarView;
use crate::views::status_bar::{STATUS_BAR_HEIGHT, StatusBarView};
use crate::views::toast::{ToastActionHandler, ToastHost, ToastKind};
use crate::views::transfer_pill::TransferPillView;
use crate::views::transfers::{
    TransferHandlers, TransferHistory, TransferRetryRecordHandler, TransfersView,
    retry_preview_items,
};
use crate::views::window_drag::WindowDragHandle;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::sidebar::SidebarToggleButton;
use gpui_kit::component::{
    Disableable as _, Icon, Sizable as _, StyledExt as _, Theme, ThemeMode, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_domain::{CloudEntry, CloudPath, CopyPreviewItem};
use olyvo_transfer::ApprovedTransfer;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
mod command_actions;
mod export;
mod focus_reclaim;
mod new;
mod saved_searches;
mod sheets;
mod shortcuts;
mod tab_bar;
mod welcome;
mod workspaces;
const PANE_GAP_PX: f32 = 10.0;
const CANVAS_PADDING_PX: f32 = 8.0;
const ELAPSED_TICK_INTERVAL: Duration = Duration::from_secs(1);
/// True only while at least one transfer or download task is actively running.
/// When false, no periodic elapsed timer is kept alive on the window.
pub(crate) fn needs_elapsed_ticker(transfers_active: bool, downloads_active: bool) -> bool {
    transfers_active || downloads_active
}

/// Uncached files in request order, capped, plus how many exceeded the cap.
/// Cached files are filtered first, so they never consume a download slot.
fn cap_missing_files(
    files: &[CloudPath],
    is_cached: impl Fn(&CloudPath) -> bool,
    max: usize,
) -> (Vec<CloudPath>, usize) {
    let mut missing: Vec<CloudPath> = files
        .iter()
        .filter(|path| !is_cached(path))
        .cloned()
        .collect();
    let over_limit = missing.len().saturating_sub(max);
    missing.truncate(max);
    (missing, over_limit)
}

/// What a drag-out toast leaves out, named only when it really happened.
fn drag_out_skip_suffix(skipped_dirs: usize, over_limit: usize) -> Option<String> {
    let mut parts = Vec::new();
    if skipped_dirs > 0 {
        parts.push(format!("{skipped_dirs} 个文件夹"));
    }
    if over_limit > 0 {
        parts.push(format!(
            "超出 {MAX_DRAG_OUT_FILES} 项上限的 {over_limit} 项"
        ));
    }
    (!parts.is_empty()).then(|| format!("（已跳过：{}）", parts.join("、")))
}

/// The Settings page owns its full height and provides its own scrolling
/// heading, so the 44px workspace top bar is omitted on that route only.
pub(crate) fn shows_workspace_header(view: WorkspaceView) -> bool {
    view != WorkspaceView::Settings
}
/// Computes the clamped split ratio in `[min_ratio, 1.0 - min_ratio]` so
/// neither split card shrinks below `min_pane_width`.
pub(crate) fn compute_split_ratio(
    cursor_x: f32,
    container_left: f32,
    container_width: f32,
    min_pane_width: f32,
) -> f32 {
    let usable = (container_width - PANE_GAP_PX).max(1.0);
    if usable <= min_pane_width * 2.0 {
        return 0.5;
    }
    let min_ratio = (min_pane_width / usable).clamp(0.25, 0.48);
    let max_ratio = (1.0 - min_ratio).clamp(0.52, 0.75);
    let raw = (cursor_x - container_left) / container_width.max(1.0);
    if !raw.is_finite() {
        return 0.5;
    }
    raw.clamp(min_ratio, max_ratio)
}
pub(crate) fn resolve_dark_mode(pref: ThemePreference, window: &Window) -> bool {
    match pref {
        ThemePreference::Dark => true,
        ThemePreference::Light => false,
        ThemePreference::System => matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        ),
    }
}

/// The pane that regains keyboard focus when a modal palette closes.
pub(super) fn focus_after_sheet_close(
    previous: ActiveSheet,
    current: ActiveSheet,
    active_pane: PaneId,
) -> Option<PaneId> {
    (matches!(
        previous,
        ActiveSheet::CommandSearch
            | ActiveSheet::Help
            | ActiveSheet::GoToPath
            | ActiveSheet::FileCompare
    ) && current == ActiveSheet::None)
        .then_some(active_pane)
}

fn sync_theme_for_window(pref: ThemePreference, window: &Window, cx: &mut App) {
    let target_dark = resolve_dark_mode(pref, window);
    if Theme::global(cx).mode.is_dark() != target_dark {
        let mode = if target_dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        };
        Theme::change(mode, None, cx);
        apply_theme_tuning(cx);
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct PollActions {
    pub notify: bool,
    pub refresh_history: bool,
    pub refresh_destinations: Vec<CloudPath>,
}

pub(crate) fn poll_actions(report: PollReport) -> PollActions {
    PollActions {
        notify: report.changed,
        refresh_history: !report.finished.is_empty(),
        refresh_destinations: report
            .finished
            .into_iter()
            .map(|task| task.destination)
            .collect(),
    }
}

pub(crate) struct OlyvoApp {
    store: Entity<SessionStore>,
    sidebar: Entity<SidebarView>,
    header: Entity<WorkspaceHeaderView>,
    file_lists: [Entity<FileListView>; 2],
    inspector: Entity<InspectorView>,
    thumbnails: Entity<ThumbnailStore>,
    home_view: Entity<HomeView>,
    recent_view: Entity<RecentView>,
    transfers_view: Entity<TransfersView>,
    add_cloud_view: Entity<AddCloudView>,
    settings_view: Entity<SettingsView>,
    update_service: Entity<UpdateService>,
    transfer_pill: Entity<TransferPillView>,
    status_bar: Entity<StatusBarView>,
    toast_host: Entity<ToastHost>,
    command_search: Entity<CommandSearchOverlay>,
    help_sheet: Entity<HelpSheet>,
    /// Built on every `⌘⇧G` so it always prefills the active pane's path.
    go_to_path_sheet: Option<Entity<GoToPathSheet>>,
    /// Built on demand from the two single-file pane selections.
    file_compare_sheet: Option<Entity<FileCompareSheet>>,
    service: TransferService,
    downloads: DownloadService,
    active_download_dirs: Arc<Mutex<BTreeSet<PathBuf>>>,
    download_sheet: Option<(DownloadId, DownloadSheetHandle)>,
    /// Remote files downloaded during this run, keyed to the local path a
    /// completed download verified on disk. Shared with the drag-out provider
    /// so dragging the same rows again offers real `ExternalPaths`.
    drag_out_cache: Rc<RefCell<HashMap<CloudPath, PathBuf>>>,
    /// Drag-out download batches still waiting on at least one item.
    drag_out_runs: Vec<DragOutRun>,
    history: TransferHistory,
    history_generation: u64,
    theme_pref: ThemePreference,
    row_density: RowDensity,
    motion_pref: MotionPreference,
    typography: crate::theme::typography::TypographyPrefs,
    startup_page: StartupPage,
    default_layout: PaneLayout,
    probe_capabilities: bool,
    capability_timeout_ms: u64,
    transfer_bandwidth_limit: TransferBandwidthLimit,
    auto_index_refresh: AutoIndexRefreshInterval,
    auto_update_check: bool,
    saved_searches: Vec<SavedSearch>,
    saved_searches_data_dir: Option<PathBuf>,
    saved_searches_ready: bool,
    saved_searches_busy: bool,
    saved_searches_load_failed: bool,
    saved_search_notice: Option<&'static str>,
    /// Explicitly saved tab-set presets. The shell owns the only writer.
    workspaces: Vec<Workspace>,
    workspaces_data_dir: Option<PathBuf>,
    workspaces_ready: bool,
    workspaces_busy: bool,
    workspaces_load_failed: bool,
    workspace_notice: Option<&'static str>,
    drag: WindowDragHandle,
    elapsed_ticker_running: bool,
    focus_reclaim: crate::infra::memory_reclaim::IdleFocusGate,
    focus_reclaim_task: Option<Task<()>>,
    focus_reclaim_generation: u64,
    split_dragging: bool,
    sidebar_resizing: bool,
    /// Horizontal offsets (in px) used for the one-shot tab reorder slide.
    tab_reorder_shifts: Vec<(crate::session::TabId, f32)>,
    tab_reorder_generation: u64,
    /// Last measured bounds for every tab pill while a tab is being dragged.
    tab_bounds: Vec<(crate::session::TabId, Bounds<Pixels>)>,
    tab_dragging: Option<crate::session::TabId>,
    last_bounds: Bounds<Pixels>,
    last_persisted_route: Route,
    last_persisted_tabs_sig: (
        usize,
        usize,
        Option<String>,
        crate::infra::settings::BrowseViewMode,
    ),
    last_workspace_view: WorkspaceView,
    /// Last `(active pane location, view mode)` the thumbnail queue was pruned
    /// for, so a store notification only cancels when that scope really moved.
    thumb_scope: Option<(Option<CloudPath>, BrowseViewMode)>,
    /// Last sheet seen by the store subscription, used to restore keyboard
    /// focus when the command palette closes.
    last_sheet: ActiveSheet,
    _subscriptions: Vec<Subscription>,
    _async_tasks: Vec<Task<()>>,
}

impl OlyvoApp {
    pub(super) fn dispatch(&mut self, command: Command, cx: &mut Context<Self>) {
        if matches!(&command, Command::Refresh { .. }) {
            self.thumbnails.update(cx, |thumbs, _| {
                thumbs.clear_failures();
            });
        }
        self.store
            .update(cx, |store, cx| store.dispatch(command, cx));
    }

    pub(super) fn active_pane(&self, cx: &App) -> PaneId {
        self.store.read(cx).state().active_pane()
    }

    /// Shows one transient confirmation toast (`2.5s`, hover pauses it).
    ///
    /// Only for a state the shell already verified — a completed copy, a file
    /// that really reached its temporary path. Errors keep their own surface
    /// with the full preserved-state/next-step text; a toast only names what
    /// happened.
    pub(crate) fn push_toast(&mut self, text: &str, cx: &mut Context<Self>) {
        self.push_toast_kind(ToastKind::Success, text, cx);
    }

    pub(crate) fn push_toast_kind(&mut self, kind: ToastKind, text: &str, cx: &mut Context<Self>) {
        self.toast_host
            .update(cx, |host, cx| host.push(kind, text, cx));
    }

    pub(crate) fn push_toast_with_action(
        &mut self,
        text: &str,
        action_label: &str,
        handler: ToastActionHandler,
        cx: &mut Context<Self>,
    ) {
        self.toast_host.update(cx, |host, cx| {
            host.push_with_action(ToastKind::Success, text, action_label, handler, cx);
        });
    }

    /// Dragging rows out with nothing local yet: download the selected files
    /// into one private run directory. Only files are copied, the batch is
    /// capped after already-local files are filtered out, and the toast
    /// describes what was actually started and left out.
    pub(super) fn begin_drag_out_download(
        &mut self,
        items: Vec<(CloudPath, bool)>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Split first without a cap, then drop cached files, and only then
        // apply the cap: a cached file must never consume a download slot and
        // hide an uncached item behind the limit.
        let requests = crate::views::file_list::drag_out_requests(&items, usize::MAX);
        let (missing, over_limit) = {
            let cache = self.drag_out_cache.borrow();
            cap_missing_files(
                &requests.files,
                |path| cache.get(path).is_some_and(|local| local.is_file()),
                MAX_DRAG_OUT_FILES,
            )
        };
        let suffix = drag_out_skip_suffix(requests.skipped_dirs, over_limit).unwrap_or_default();
        let plans: Vec<DownloadPlan> = missing
            .iter()
            .filter_map(|path| drag_out_plan(path.clone()))
            .collect();
        if plans.is_empty() {
            if requests.files.is_empty() {
                self.push_toast_kind(ToastKind::Error, "拖出的内容里没有可下载的文件", cx);
            } else if missing.is_empty() {
                self.push_toast_kind(
                    ToastKind::Success,
                    "所选文件已在本地缓存，可再次拖出；文件夹无法拖出",
                    cx,
                );
            } else {
                self.push_toast_kind(
                    ToastKind::Error,
                    "拖出的文件没有可用的本地文件名，无法下载",
                    cx,
                );
            }
            return;
        }
        match self.downloads.start_batch(plans) {
            Ok(batch) => {
                let started = batch.started.len();
                if started > 0 {
                    self.drag_out_runs
                        .push(DragOutRun::new(batch.run_dir, batch.started));
                    self.push_toast_kind(
                        ToastKind::Success,
                        &format!("正在下载 {started} 项以完成拖出，完成后会在访达中显示{suffix}"),
                        cx,
                    );
                }
                if !batch.failed.is_empty() {
                    self.push_toast_kind(
                        ToastKind::Error,
                        &format!(
                            "{} 项无法开始下载；云端文件未被修改，可重试或改用复制",
                            batch.failed.len()
                        ),
                        cx,
                    );
                }
                if started == 0 && batch.failed.is_empty() {
                    self.push_toast_kind(ToastKind::Error, "拖出下载未开始：没有可下载的项目", cx);
                }
                self.sync_active_counts_and_ticker(cx);
            }
            Err(failure) => self.push_toast_kind(ToastKind::Error, failure.message(), cx),
        }
    }

    /// Feeds one terminal download into its drag-out run. When the last item
    /// settles, the batch is reported once: real files are revealed in Finder,
    /// and a partial or empty batch says so instead of claiming success.
    fn note_drag_out_finished(&mut self, task: DownloadSnapshot, cx: &mut Context<Self>) {
        let Some(run_index) = self
            .drag_out_runs
            .iter()
            .position(|run| run.contains(task.id))
        else {
            return;
        };
        let update = self.drag_out_runs[run_index].apply(task.id, task.state, &task.path);
        if let Some((source, path)) = update.cached {
            self.drag_out_cache.borrow_mut().insert(source, path);
        }
        let Some(settled) = update.settled else {
            return;
        };
        self.drag_out_runs.remove(run_index);
        let summary = settled.summary;
        if summary.finished == 0 {
            self.push_toast_kind(
                ToastKind::Error,
                &format!(
                    "拖出下载未完成：{} 项失败，{} 项已取消；云端文件未被修改",
                    summary.failed, summary.cancelled
                ),
                cx,
            );
            return;
        }
        let target = reveal_target(&settled.run_dir, &settled.files);
        self.reveal_path(target.clone(), cx);
        let text = if summary.is_complete() {
            format!("已下载 {} 项，已在访达中显示", summary.finished)
        } else {
            format!(
                "已下载 {} 项，{} 项未完成；已在访达中显示已完成的文件",
                summary.finished,
                summary.failed + summary.cancelled
            )
        };
        let this = cx.entity().downgrade();
        let handler: ToastActionHandler = Rc::new(move |_window, cx| {
            let target = target.clone();
            let _ = this.update(cx, |app, cx| app.reveal_path(target.clone(), cx));
        });
        self.push_toast_with_action(&text, "在访达中显示", handler, cx);
    }

    /// Reveals a local path in Finder off the UI thread; a failure is reported
    /// honestly instead of silently doing nothing.
    fn reveal_path(&mut self, target: PathBuf, cx: &mut Context<Self>) {
        let work = cx.background_spawn(async move { reveal_in_finder(&target) });
        cx.spawn(async move |this, cx| {
            if work.await.is_err() {
                let _ = this.update(cx, |app, cx| {
                    app.push_toast_kind(
                        ToastKind::Error,
                        "无法在访达中显示下载的文件；可从下载面板复制临时路径",
                        cx,
                    );
                });
            }
        })
        .detach();
    }

    /// Prunes queued thumbnail fetches that no longer belong to what is on
    /// screen: a directory change keeps only the newly active directory's
    /// queued fetches, and leaving Grid/Gallery drops the queue entirely.
    ///
    /// Runs from the store sync path and only when the scope actually moved, so
    /// repeated notifications cost one comparison. In-flight fetches are left
    /// alone (killing a mid-transfer child buys nothing) and both LRU caps keep
    /// applying to anything already cached. No file I/O happens on the UI thread.
    pub(super) fn sync_thumbnail_queue(&mut self, cx: &mut Context<Self>) {
        let scope = {
            let state = self.store.read(cx).state();
            (
                state.pane(state.active_pane()).location().cloned(),
                state.browse_view_mode(),
            )
        };
        if self.thumb_scope.as_ref() == Some(&scope) {
            return;
        }
        self.thumb_scope = Some(scope.clone());
        let (location, mode) = scope;
        let active_parent = matches!(
            mode,
            BrowseViewMode::CompactGrid | BrowseViewMode::LargeGrid | BrowseViewMode::Gallery
        )
        .then_some(location)
        .flatten();
        self.thumbnails.update(cx, |thumbs, _| {
            thumbs.cancel_outside(active_parent.as_ref());
        });
    }

    pub(super) fn focus_pane(&self, pane: PaneId, window: &mut Window, cx: &mut App) {
        let target = self.file_lists[pane.index()].clone();
        target.update(cx, |view, cx| view.focus(window, cx));
    }

    fn prefs_from_bounds_and_store(
        width: f32,
        height: f32,
        row_density: RowDensity,
        store: &SessionStore,
    ) -> UiPrefs {
        let state = store.state();
        // `tab_snapshot` is the single shape used by the tab bar, closed-tab
        // restore and workspace presets, so a split tab persists both folders.
        let tab_snaps: Vec<TabSnapshot> = store
            .tabs()
            .iter()
            .map(|tab| tab.state().tab_snapshot())
            .collect();
        let mut prefs = UiPrefs::with_tabs(width, height, &tab_snaps, store.active_tab_index());
        prefs.sidebar_collapsed = state.sidebar_collapsed();
        prefs.sidebar_width = state.sidebar_width();
        prefs.row_density = row_density;
        prefs.last_remote = state
            .pane(PaneId::Primary)
            .location()
            .map(|p| p.remote().to_owned());
        let pane_primary = state.pane(PaneId::Primary);
        prefs.show_hidden = pane_primary.show_hidden();
        prefs.default_sort_col = pane_primary.sort().column;
        prefs.default_sort_dir = pane_primary.sort().direction;
        prefs.browse_view_mode = state.browse_view_mode();
        prefs
    }

    pub(super) fn snapshot_prefs(&self, cx: &App) -> UiPrefs {
        let mut prefs = Self::prefs_from_bounds_and_store(
            f32::from(self.last_bounds.size.width),
            f32::from(self.last_bounds.size.height),
            self.row_density,
            self.store.read(cx),
        );
        prefs.startup_page = self.startup_page;
        prefs.default_layout = self.default_layout;
        prefs.motion_pref = self.motion_pref;
        prefs.typography = self.typography;
        prefs.probe_capabilities = self.probe_capabilities;
        prefs.capability_timeout_ms = self.capability_timeout_ms;
        prefs.transfer_bandwidth_limit = self.transfer_bandwidth_limit;
        prefs.auto_index_refresh = self.auto_index_refresh;
        prefs.auto_update_check = self.auto_update_check;
        prefs
    }

    pub(super) fn apply_row_density(&mut self, density: RowDensity, cx: &mut Context<Self>) {
        self.row_density = density;
        for list in &self.file_lists {
            list.update(cx, |view, cx| view.set_row_density(density, cx));
        }
        let settings_prefs = SettingsInitialPrefs {
            theme_pref: self.theme_pref,
            row_density: density,
            motion_pref: self.motion_pref,
            typography: self.typography,
            startup_page: self.startup_page,
            default_layout: self.default_layout,
            probe_capabilities: self.probe_capabilities,
            capability_timeout_ms: self.capability_timeout_ms,
            transfer_bandwidth_limit: self.transfer_bandwidth_limit,
            auto_index_refresh: self.auto_index_refresh,
            auto_update_check: self.auto_update_check,
        };
        self.settings_view
            .update(cx, |view, cx| view.sync_prefs(settings_prefs, cx));
        let prefs = self.snapshot_prefs(cx);
        settings::save_ui_prefs_async(prefs, cx.background_executor());
        cx.notify();
    }

    pub(super) fn sync_transfer_views(&mut self, cx: &mut Context<Self>) {
        let tasks: Vec<TaskSnapshot> = self.service.tasks().cloned().collect();
        let transfer_busy = tasks
            .iter()
            .any(|task| task.is_running() || task.is_queued());
        self.store.update(cx, |store, cx| {
            store.set_auto_index_transfer_busy(transfer_busy, cx);
        });
        let active_count = tasks.iter().filter(|t| t.is_running()).count();
        let interrupted_count = self.history.interrupted_count();
        let history_for_home = self.history.clone();
        let task_items = self.service.item_snapshots();
        self.transfers_view.update(cx, |view, cx| {
            view.set_snapshots(tasks.clone(), self.history.clone(), task_items, cx);
        });
        self.transfer_pill.update(cx, |view, cx| {
            view.sync(tasks, interrupted_count, cx);
        });
        self.home_view.update(cx, |view, cx| {
            view.set_transfer_summary(active_count, history_for_home, cx);
        });
    }

    pub(super) fn sync_active_counts_and_ticker(&mut self, cx: &mut Context<Self>) {
        if let Ok(mut guard) = self.active_download_dirs.lock() {
            *guard = self
                .downloads
                .tasks()
                .filter(|t| t.is_running())
                .map(|t| t.run_dir.clone())
                .collect();
        }
        let transfers_active = self.service.active_count();
        let downloads_active = self.downloads.tasks().filter(|t| t.is_running()).count();
        let total_active = transfers_active + downloads_active;
        self.sidebar.update(cx, |sb, cx| {
            sb.set_active_tasks_count(total_active, cx);
        });
        self.sync_transfer_views(cx);

        if needs_elapsed_ticker(transfers_active > 0, downloads_active > 0)
            && !self.elapsed_ticker_running
        {
            self.elapsed_ticker_running = true;
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(ELAPSED_TICK_INTERVAL).await;
                    let keep_going = this.update(cx, |app, cx| {
                        app.poll_transfers(cx);
                        app.poll_downloads(cx);
                        let active_tx = app.service.active_count() > 0;
                        let active_dl = app.downloads.tasks().any(|t| t.is_running());
                        if !needs_elapsed_ticker(active_tx, active_dl) {
                            app.elapsed_ticker_running = false;
                            false
                        } else {
                            true
                        }
                    });
                    match keep_going {
                        Ok(true) => continue,
                        _ => break,
                    }
                }
            })
            .detach();
        }
    }

    fn poll_transfers(&mut self, cx: &mut Context<Self>) {
        let report = self.service.poll(Instant::now());
        // Report completion only on the honest terminal state: every item
        // verified and nothing left failed or pending. Anything else keeps its
        // own dock/sheet surface instead of a cheerful toast.
        let completed: Vec<TaskSnapshot> = report
            .finished
            .iter()
            .filter(|task| {
                task.state == TaskState::Completed && task.failed == 0 && task.pending == 0
            })
            .cloned()
            .collect();
        let actions = poll_actions(report);
        if actions.refresh_history {
            self.refresh_history(cx);
            self.store.update(cx, |store, _| {
                for destination in &actions.refresh_destinations {
                    store.invalidate_listing_cache_path(destination);
                }
            });
            for destination in &actions.refresh_destinations {
                for pane in PaneId::ALL {
                    let shows_destination =
                        self.store.read(cx).state().pane(pane).location() == Some(destination);
                    if shows_destination {
                        self.dispatch(Command::Refresh { pane }, cx);
                    }
                }
            }
        }
        for task in completed {
            let done = task.done();
            let total = task.total();
            let task_id = task.id;
            let this = cx.entity().downgrade();
            let handler: ToastActionHandler = Rc::new(move |window, cx| {
                let _ = this.update(cx, |app, cx| {
                    let snapshot = app.service.tasks().find(|task| task.id == task_id).cloned();
                    if let Some(snapshot) = snapshot {
                        app.open_task_receipt(snapshot, window, cx);
                    }
                });
            });
            self.push_toast_with_action(
                &format!("复制完成 · {done}/{total} 个文件"),
                "查看收据",
                handler,
                cx,
            );
        }
        self.sync_active_counts_and_ticker(cx);
        self.reclaim_unfocused_if_idle(cx);
        if actions.notify {
            cx.notify();
        }
    }

    fn poll_downloads(&mut self, cx: &mut Context<Self>) {
        let report = self.downloads.poll(Instant::now());
        if let Some((id, handle)) = &self.download_sheet {
            if let Some(snapshot) = self.downloads.tasks().find(|task| task.id == *id) {
                handle.update(snapshot.clone(), cx);
            }
            let finished = report.finished.iter().any(|task| task.id == *id);
            if finished && !self.downloads.tasks().any(|task| task.id == *id) {
                self.download_sheet = None;
            }
        }
        let drag_out_ids: HashSet<DownloadId> = self
            .drag_out_runs
            .iter()
            .flat_map(|run| run.ids())
            .collect();
        for task in &report.finished {
            if drag_out_ids.contains(&task.id) {
                // One summary per gesture instead of one toast per file.
                self.note_drag_out_finished(task.clone(), cx);
                continue;
            }
            match &task.state {
                DownloadState::Finished { .. } => {
                    self.push_toast(&format!("下载完成 · {}", task.name), cx);
                }
                // A cancel is the user's own action, not a failure: it stays in
                // the download panel instead of turning into an error toast.
                DownloadState::Failed(failure) if *failure != DownloadFailure::Cancelled => {
                    self.push_toast_kind(
                        ToastKind::Error,
                        &format!("{} · {}", failure.title(), task.name),
                        cx,
                    );
                }
                DownloadState::Failed(_) | DownloadState::Cancelled | DownloadState::Copying => {}
            }
        }
        self.sync_active_counts_and_ticker(cx);
        self.reclaim_unfocused_if_idle(cx);
        if report.changed {
            cx.notify();
        }
    }

    fn poll_catalog(&mut self, cx: &mut Context<Self>) {
        self.store.update(cx, |store, cx| store.poll_catalog(cx));
        self.reclaim_unfocused_if_idle(cx);
    }

    fn refresh_history(&mut self, cx: &mut Context<Self>) {
        self.history_generation = self.history_generation.wrapping_add(1);
        let generation = self.history_generation;
        let handle = self.service.journal_handle();
        let work = cx.background_spawn(async move { transfer_service::load_history(handle) });
        cx.spawn(async move |this, cx| {
            let history = work.await;
            let _ = this.update(cx, |app, cx| {
                if app.history_generation != generation {
                    return;
                }
                let snapshot = TransferSnapshot {
                    total: history.records.len(),
                    interrupted: history.interrupted_count(),
                    resumable: history.resumable_count(),
                    load_error: history.load_error.clone(),
                    skipped_lines: history.skipped_lines,
                    ignored_events: history.ignored_events,
                    journal_path: history.journal_path.clone(),
                };
                app.history = history.clone();
                app.recent_view.update(cx, |view, cx| {
                    view.set_history(history, cx);
                });
                app.sync_transfer_views(cx);
                app.dispatch(Command::SetTransferSnapshot(snapshot), cx);
            });
        })
        .detach();
    }

    fn split_container_geometry(&self, sidebar_collapsed: bool, sidebar_width: f32) -> (f32, f32) {
        let left = if sidebar_collapsed {
            CANVAS_PADDING_PX
        } else {
            sidebar_width
        };
        let win_width = f32::from(self.last_bounds.size.width).max(760.0);
        let width = (win_width - left - CANVAS_PADDING_PX).max(1.0);
        (left, width)
    }

    fn render_dual_pane_cards(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let palette = Palette::current(cx);
        let state = self.store.read(cx).state();
        let active_pane = state.active_pane();
        let sidebar_collapsed = state.sidebar_collapsed();
        let sidebar_width = state.sidebar_width();
        let split_ratio = state.pane_split_ratio();
        let inspector_open = state.inspector_open();
        let (container_left, container_width) =
            self.split_container_geometry(sidebar_collapsed, sidebar_width);
        let min_pane_f32 = f32::from(MIN_PANE_WIDTH);
        let usable_width = (container_width - PANE_GAP_PX).max(min_pane_f32 * 2.0);
        let left_width = (usable_width * split_ratio).max(min_pane_f32);

        let left_header = self.header.read(cx).render_pane_card_header(
            self.header.clone(),
            PaneId::Primary,
            active_pane == PaneId::Primary,
            cx,
        );
        let right_header = self.header.read(cx).render_pane_card_header(
            self.header.clone(),
            PaneId::Secondary,
            active_pane == PaneId::Secondary,
            cx,
        );

        let left_active = active_pane == PaneId::Primary;
        let right_active = active_pane == PaneId::Secondary;
        let store_left = self.store.clone();
        let store_right = self.store.clone();

        v_flex()
            .flex_1()
            .min_h_0()
            .gap(px(8.))
            .child(
                h_flex()
                    .id("arcmd-split-container")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _window, cx| {
                        if this.split_dragging {
                            let ratio = compute_split_ratio(
                                f32::from(ev.position.x),
                                container_left,
                                container_width,
                                min_pane_f32,
                            );
                            this.dispatch(Command::SetSplitRatio(ratio), cx);
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _ev: &MouseUpEvent, _window, _cx| {
                            this.split_dragging = false;
                        }),
                    )
                    .child(
                        v_flex()
                            .id("arcmd-left-card")
                            .w(px(left_width))
                            .min_w(MIN_PANE_WIDTH)
                            .h_full()
                            .rounded(px(12.))
                            .bg(palette.card_bg)
                            .when(left_active, |d| d.border_2().border_color(palette.accent))
                            .when(!left_active, |d| {
                                d.border_1().border_color(palette.border).opacity(0.92)
                            })
                            .overflow_hidden()
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                if !left_active {
                                    store_left.update(cx, |s, cx| {
                                        s.dispatch(Command::SetActivePane(PaneId::Primary), cx);
                                    });
                                }
                            })
                            .child(div().mx(px(12.)).h(px(1.)).bg(palette.inset_highlight))
                            .child(left_header)
                            .child(
                                div().flex_1().min_h_0().w_full().child(
                                    self.file_lists[0]
                                        .clone()
                                        .cached(StyleRefinement::default().size_full()),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .id("arcmd-split-handle")
                            .w(px(PANE_GAP_PX))
                            .h_full()
                            .flex_shrink_0()
                            .cursor_col_resize()
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, ev: &MouseDownEvent, _window, cx| {
                                    if ev.click_count == 2 {
                                        this.split_dragging = false;
                                        this.dispatch(Command::SetSplitRatio(0.5), cx);
                                    } else {
                                        this.split_dragging = true;
                                    }
                                }),
                            )
                            .child(
                                div()
                                    .w(px(4.))
                                    .h(px(38.))
                                    .rounded_full()
                                    .bg(palette.border_strong)
                                    .opacity(if self.split_dragging { 1.0 } else { 0.35 })
                                    .hover(|s| s.opacity(1.0)),
                            ),
                    )
                    .child(
                        v_flex()
                            .id("arcmd-right-card")
                            .flex_1()
                            .min_w(MIN_PANE_WIDTH)
                            .h_full()
                            .rounded(px(12.))
                            .bg(palette.card_bg)
                            .when(right_active, |d| d.border_2().border_color(palette.accent))
                            .when(!right_active, |d| {
                                d.border_1().border_color(palette.border).opacity(0.92)
                            })
                            .overflow_hidden()
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                if !right_active {
                                    store_right.update(cx, |s, cx| {
                                        s.dispatch(Command::SetActivePane(PaneId::Secondary), cx);
                                    });
                                }
                            })
                            .child(div().mx(px(12.)).h(px(1.)).bg(palette.inset_highlight))
                            .child(right_header)
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_h_0()
                                    .child(
                                        div().flex_1().min_w_0().h_full().child(
                                            self.file_lists[1]
                                                .clone()
                                                .cached(StyleRefinement::default().size_full()),
                                        ),
                                    )
                                    .when(inspector_open, |this| {
                                        this.child(self.inspector.clone().cached(
                                            StyleRefinement::default().w(INSPECTOR_WIDTH).h_full(),
                                        ))
                                    }),
                            ),
                    ),
            )
            .into_any_element()
    }
}

impl Render for OlyvoApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        sync_theme_for_window(self.theme_pref, window, cx);
        let palette = Palette::current(cx);
        let active_tab_id = self.store.read(cx).active_tab_id();
        let state = self.store.read(cx).state();
        let sidebar_collapsed = state.sidebar_collapsed();
        let show_welcome = state.should_show_welcome();
        let workspace_view = state.workspace_view();
        let pane_layout = state.pane_layout();
        let active_pane = state.active_pane();
        let inspector_open = state.inspector_open();
        let reduce_motion = effective_reduce_motion(self.motion_pref, cx.reduce_motion());
        // Publish the resolved preference on GPUI's own flag too: `with_animation`
        // and `with_spring`, plus the `Sidebar` component's internal width
        // transition, only consult that one. Without it, `MotionPreference::Reduced`
        // would still animate library-owned motion for its full duration.
        if reduce_motion != cx.reduce_motion() {
            cx.set_reduce_motion(reduce_motion);
        }
        let route_dur = effective_duration_ms(OVERLAY_MS, reduce_motion);

        let main_surface: AnyElement = if show_welcome && workspace_view == WorkspaceView::Browse {
            self.render_welcome_card(cx)
        } else if workspace_view == WorkspaceView::Browse && pane_layout == PaneLayout::TwoPane {
            self.render_dual_pane_cards(cx)
        } else {
            let raw_body: AnyElement = match workspace_view {
                WorkspaceView::Home => v_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        self.home_view
                            .clone()
                            .cached(StyleRefinement::default().flex_1().size_full()),
                    )
                    .into_any_element(),
                WorkspaceView::Browse => h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        div().flex_1().min_w_0().h_full().child(
                            self.file_lists[active_pane.index()]
                                .clone()
                                .cached(StyleRefinement::default().size_full()),
                        ),
                    )
                    .when(inspector_open, |this| {
                        let inspector_el = self
                            .inspector
                            .clone()
                            .cached(StyleRefinement::default().w(INSPECTOR_WIDTH).h_full());
                        let panel = div()
                            .id(SharedString::from(format!(
                                "inspector-drawer-shell-{}",
                                active_pane.key()
                            )))
                            .w(INSPECTOR_WIDTH)
                            .h_full()
                            .flex_shrink_0()
                            .child(inspector_el);
                        match effective_spring(reduce_motion) {
                            // The drawer is mounted at its final width and slides
                            // in through offset and opacity, so the file list beside
                            // it takes its destination width on the first frame and
                            // only the drawer's own paint interpolates.
                            Some(spring) => this.child(panel.with_spring(
                                SharedString::from(format!(
                                    "inspector-drawer-spring-{}",
                                    active_pane.key()
                                )),
                                gpui_kit::SpringAnimation::new(spring).to(true).from(false),
                                |el, expanded: gpui_kit::AnimationPhase| {
                                    let phase = expanded.0.clamp(0.0, 1.0);
                                    el.opacity(phase).ml(px((1.0 - phase) * 12.0))
                                },
                            )),
                            None => this.child(panel),
                        }
                    })
                    .into_any_element(),
                WorkspaceView::Recent => v_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        self.recent_view
                            .clone()
                            .cached(StyleRefinement::default().flex_1().size_full()),
                    )
                    .into_any_element(),
                WorkspaceView::Transfers => v_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        self.transfers_view
                            .clone()
                            .cached(StyleRefinement::default().flex_1().size_full()),
                    )
                    .into_any_element(),
                WorkspaceView::AddCloud => v_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        self.add_cloud_view
                            .clone()
                            .cached(StyleRefinement::default().flex_1().size_full()),
                    )
                    .into_any_element(),
                WorkspaceView::Settings => v_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        self.settings_view
                            .clone()
                            .cached(StyleRefinement::default().flex_1().size_full()),
                    )
                    .into_any_element(),
            };
            let animated_body: AnyElement = if route_dur > Duration::ZERO {
                div()
                    .id(SharedString::from(format!(
                        "ws-stage-{workspace_view:?}-{}",
                        active_tab_id.0
                    )))
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(raw_body)
                    .with_animation(
                        SharedString::from(format!(
                            "ws-anim-{workspace_view:?}-{}",
                            active_tab_id.0
                        )),
                        gpui_kit::Animation::new(route_dur).with_easing(gpui_kit::ease_out_quint()),
                        |el, delta| {
                            let d = delta.clamp(0.0, 1.0);
                            el.opacity(0.45 + 0.55 * d).pt(px((1.0 - d) * 4.0))
                        },
                    )
                    .into_any_element()
            } else {
                raw_body
            };

            v_flex()
                .flex_1()
                .min_h_0()
                .rounded(px(12.))
                .bg(palette.card_bg)
                .border_1()
                .border_color(palette.border)
                .overflow_hidden()
                .child(div().mx(px(12.)).h(px(1.)).bg(palette.inset_highlight))
                .when(shows_workspace_header(workspace_view), |this| {
                    this.child(
                        self.header
                            .clone()
                            .cached(StyleRefinement::default().w_full().h(TOOLBAR_HEIGHT)),
                    )
                })
                .child(animated_body)
                .into_any_element()
        };

        let sheet_overlay = self.render_sheet_overlay(window, cx);

        div()
            .id("olyvo-arc-root")
            .size_full()
            .relative()
            .bg(palette.sidebar_bg)
            .text_color(palette.text)
            .on_action(cx.listener(Self::on_action_open_selected))
            .on_action(cx.listener(Self::on_action_navigate_up))
            .on_action(cx.listener(Self::on_action_navigate_back))
            .on_action(cx.listener(Self::on_action_navigate_forward))
            .on_action(cx.listener(Self::on_action_refresh))
            .on_action(cx.listener(Self::on_action_toggle_inspector))
            .on_action(cx.listener(Self::on_action_toggle_sidebar))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _window, cx| {
                if this.sidebar_resizing {
                    this.dispatch(Command::SetSidebarWidth(f32::from(ev.position.x)), cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _ev: &MouseUpEvent, _window, cx| {
                    if this.sidebar_resizing {
                        this.sidebar_resizing = false;
                        let prefs = this.snapshot_prefs(cx);
                        settings::save_ui_prefs_async(prefs, cx.background_executor());
                    }
                }),
            )
            .on_action(cx.listener(Self::on_action_new_tab))
            .on_action(cx.listener(Self::on_action_close_tab))
            .on_action(cx.listener(Self::on_action_reopen_closed_tab))
            .on_action(cx.listener(Self::on_action_select_tab_1))
            .on_action(cx.listener(Self::on_action_select_tab_2))
            .on_action(cx.listener(Self::on_action_select_tab_3))
            .on_action(cx.listener(Self::on_action_select_tab_4))
            .on_action(cx.listener(Self::on_action_select_tab_5))
            .on_action(cx.listener(Self::on_action_select_tab_6))
            .on_action(cx.listener(Self::on_action_select_tab_7))
            .on_action(cx.listener(Self::on_action_select_tab_8))
            .on_action(cx.listener(Self::on_action_select_tab_9))
            .on_action(cx.listener(Self::on_action_quit))
            .on_action(cx.listener(Self::on_action_toggle_dock))
            .on_action(cx.listener(Self::on_action_cancel_transfer))
            .on_action(cx.listener(Self::on_action_retry_transfer))
            .on_action(cx.listener(Self::on_action_go_home))
            .on_action(cx.listener(Self::on_action_go_browse))
            .on_action(cx.listener(Self::on_action_go_search))
            .on_action(cx.listener(Self::on_action_focus_search))
            .on_action(cx.listener(Self::on_action_show_help))
            .on_action(cx.listener(Self::on_action_go_to_path))
            .on_action(cx.listener(Self::on_action_open_settings))
            .on_action(cx.listener(Self::on_action_focus_filter))
            .on_action(cx.listener(Self::on_action_focus_primary))
            .on_action(cx.listener(Self::on_action_focus_secondary))
            .on_action(cx.listener(Self::on_action_select_all))
            .on_action(cx.listener(Self::on_action_preview_selected))
            .on_action(cx.listener(Self::on_action_rename_selected))
            .on_action(cx.listener(Self::on_action_copy_selection))
            .on_action(cx.listener(Self::on_action_copy_cloud_path))
            .on_action(cx.listener(Self::on_action_paste_items))
            .on_action(cx.listener(Self::on_action_sort_by_name))
            .on_action(cx.listener(Self::on_action_sort_by_size))
            .on_action(cx.listener(Self::on_action_sort_by_modified))
            .on_action(cx.listener(Self::on_action_select_left))
            .on_action(cx.listener(Self::on_action_select_right))
            .on_action(cx.listener(Self::on_action_extend_left))
            .on_action(cx.listener(Self::on_action_extend_right))
            .on_action(cx.listener(Self::on_action_extend_up))
            .on_action(cx.listener(Self::on_action_extend_down))
            .on_action(cx.listener(Self::on_action_extend_first))
            .on_action(cx.listener(Self::on_action_extend_last))
            .on_action(cx.listener(Self::on_action_extend_page_up))
            .on_action(cx.listener(Self::on_action_extend_page_down))
            .child(
                h_flex()
                    .size_full()
                    .overflow_hidden()
                    .child(self.sidebar.clone())
                    .when(!sidebar_collapsed, |row| {
                        row.child(
                            div()
                                .id("arc-sidebar-resize-handle")
                                .w(px(5.))
                                .h_full()
                                .flex_shrink_0()
                                .cursor_col_resize()
                                .hover(|style| style.bg(palette.border_strong))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, ev: &MouseDownEvent, _window, cx| {
                                        if ev.click_count == 2 {
                                            this.sidebar_resizing = false;
                                            this.dispatch(
                                                Command::SetSidebarWidth(f32::from(SIDEBAR_WIDTH)),
                                                cx,
                                            );
                                        } else {
                                            this.sidebar_resizing = true;
                                        }
                                    }),
                                ),
                        )
                    })
                    .child(
                        v_flex()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .px(px(CANVAS_PADDING_PX))
                            .pb(px(CANVAS_PADDING_PX))
                            .when(!sidebar_collapsed, |d| d.pl(px(0.)))
                            .child(self.render_tab_bar(sidebar_collapsed, window, cx))
                            .child(main_surface)
                            .child(self.status_bar.clone())
                            // The transfer popover anchors above the status bar's
                            // right edge, where its trigger icon sits; the pill
                            // entity renders zero-size while collapsed. The toast
                            // host paints after it so transient confirmations are
                            // never covered by an open popover.
                            .child(
                                div()
                                    .absolute()
                                    .right(px(16.))
                                    .bottom(STATUS_BAR_HEIGHT + px(16.))
                                    .child(self.transfer_pill.clone()),
                            )
                            .child(self.toast_host.clone()),
                    ),
            )
            .child(self.command_search.clone())
            .when_some(sheet_overlay, |this, overlay| this.child(overlay))
    }
}

#[cfg(test)]
mod tests {
    use super::shortcuts::tab_index_for_digit;
    use super::{
        PollActions, cap_missing_files, compute_split_ratio, drag_out_skip_suffix,
        needs_elapsed_ticker, poll_actions, shows_workspace_header,
    };
    use crate::services::transfer_service::{
        PollReport, TaskSnapshot, TaskState, TransferCapabilities,
    };
    use crate::session::WorkspaceView;
    use crate::theme::MIN_PANE_WIDTH;
    use olyvo_domain::{CloudPath, VerificationLevel};

    #[test]
    fn workspace_header_is_hidden_only_on_settings_route() {
        for view in [
            WorkspaceView::Home,
            WorkspaceView::Browse,
            WorkspaceView::Recent,
            WorkspaceView::Transfers,
            WorkspaceView::AddCloud,
        ] {
            assert!(shows_workspace_header(view), "{view:?} keeps its header");
        }
        assert!(!shows_workspace_header(WorkspaceView::Settings));
    }

    #[test]
    fn cached_files_do_not_consume_the_drag_out_cap() {
        let files: Vec<CloudPath> = (0..17)
            .map(|index| CloudPath::parse(&format!("drive:f{index}.txt")).unwrap())
            .collect();
        // 16 cached plus one uncached: the uncached file must still be scheduled.
        let cached: std::collections::HashSet<CloudPath> = files[..16].iter().cloned().collect();
        let (missing, over_limit) = cap_missing_files(&files, |path| cached.contains(path), 16);
        assert_eq!(missing, vec![files[16].clone()]);
        assert_eq!(over_limit, 0);
        // Uncached items beyond the cap are counted, not silently dropped.
        let (missing, over_limit) = cap_missing_files(&files, |_| false, 16);
        assert_eq!(missing.len(), 16);
        assert_eq!(over_limit, 1);
    }

    #[test]
    fn drag_out_skip_suffix_names_only_real_skips() {
        assert_eq!(drag_out_skip_suffix(0, 0), None);
        assert_eq!(
            drag_out_skip_suffix(2, 0).as_deref(),
            Some("（已跳过：2 个文件夹）")
        );
        assert_eq!(
            drag_out_skip_suffix(0, 3).as_deref(),
            Some("（已跳过：超出 16 项上限的 3 项）")
        );
        assert_eq!(
            drag_out_skip_suffix(1, 2).as_deref(),
            Some("（已跳过：1 个文件夹、超出 16 项上限的 2 项）")
        );
    }

    #[test]
    fn idle_elapsed_timer_is_disabled_when_no_active_tasks() {
        assert!(!needs_elapsed_ticker(false, false));
        assert!(needs_elapsed_ticker(true, false));
        assert!(needs_elapsed_ticker(false, true));
        assert!(needs_elapsed_ticker(true, true));
    }

    #[test]
    fn tab_digits_clamp_to_existing_tabs_and_nine_selects_last() {
        assert_eq!(tab_index_for_digit(1, 3), Some(0));
        assert_eq!(tab_index_for_digit(3, 3), Some(2));
        assert_eq!(tab_index_for_digit(4, 3), None);
        assert_eq!(tab_index_for_digit(8, 3), None);
        assert_eq!(tab_index_for_digit(9, 3), Some(2));
        assert_eq!(tab_index_for_digit(9, 0), None);
        assert_eq!(tab_index_for_digit(0, 3), None);
    }

    #[test]
    fn split_ratio_clamps_to_safe_pane_bounds() {
        let min_pane = f32::from(MIN_PANE_WIDTH);
        assert_eq!(compute_split_ratio(100.0, 0.0, 500.0, min_pane), 0.5);

        let far_left = compute_split_ratio(20.0, 0.0, 1010.0, min_pane);
        assert!((far_left - 0.32).abs() < 0.001, "got {far_left}");

        let far_right = compute_split_ratio(990.0, 0.0, 1010.0, min_pane);
        assert!((far_right - 0.68).abs() < 0.001, "got {far_right}");

        let center = compute_split_ratio(505.0, 0.0, 1010.0, min_pane);
        assert!((center - 0.5).abs() < 0.001, "got {center}");
    }

    #[test]
    fn poll_actions_reports_changes_and_finished_destinations() {
        let dest = CloudPath::parse("backup:docs").unwrap();
        let report = PollReport {
            changed: true,
            finished: vec![TaskSnapshot {
                id: 1,
                run_id: "run-1".into(),
                source: CloudPath::parse("drive:src").unwrap(),
                destination: dest.clone(),
                state: TaskState::Completed,
                queue_position: None,
                phase: None,
                files_total: 1,
                dirs_total: 0,
                copied: 1,
                skipped: 0,
                failed: 0,
                pending: 0,
                bytes_total: Some(5),
                bytes_copied: Some(5),
                progress: None,
                current_item: None,
                cancelling: false,
                elapsed_secs: 1,
                issues: Vec::new(),
                journal_error: None,
                checkpoint_failures: 0,
                verification: VerificationLevel::Size,
                capabilities: TransferCapabilities::default(),
                bandwidth_limit: crate::infra::settings::TransferBandwidthLimit::Unlimited,
                roots: Vec::new(),
                receipt: None,
                cancel_reap_ms: None,
            }],
        };
        let actions = poll_actions(report);
        assert_eq!(
            actions,
            PollActions {
                notify: true,
                refresh_history: true,
                refresh_destinations: vec![dest],
            }
        );
    }
}
