//! Full-page 4-category settings workspace (`WorkspaceView::Settings`).
//!
//! Uses GPUI Kit `Settings` (`SettingPage` / `SettingGroup` / `SettingItem` /
//! `SettingField`) across 4 searchable categories:
//! 1. `外观与工作区` — theme, motion preference, row density, default pane layout, startup page
//! 2. `浏览与传输安全` — hidden files visibility, default sort, capability probing & read-only guardrails
//! 3. `本地索引与隐私` — opt-in SQLite FTS5 filename index, per-account toggles, scan/cancel/physical clear
//! 4. `存储配置与诊断` — reclaimable download cache scan/confirm-delete, data dir breakdown, rclone & rollback diagnostics

use crate::accounts_model::AccountsCommand;
use crate::backend_config_model::ConfigCommand;
use crate::diagnostics::{self, EXCLUDED_ITEMS, INCLUDED_ITEMS};
use crate::session::{Command, PaneLayout, Sort, SortColumn, SortDirection, WorkspaceView};
use crate::settings::{
    MotionPreference, RowDensity, StartupPage, ThemePreference, normalize_capability_timeout_ms,
};
use crate::store::{SessionStore, connection_label, connection_status_token};
use crate::theme::palette::{Palette, tabular_figures};
use crate::views::format::human_bytes;
use gpui_kit::assets::IconName;
use gpui_kit::component::group_box::GroupBoxVariant;
use gpui_kit::component::setting::{
    SettingField, SettingGroup, SettingItem, SettingPage, Settings,
};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex,
    spinner::Spinner,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub(crate) const DATA_DIR_DISPLAY_PATH: &str = "~/Library/Application Support/Olyvo";
pub(crate) const INDEX_PRIVACY_SUMMARY: &str = "默认关闭（Opt-in）。启用后仅在本机 SQLite FTS5 数据库（目录 0700 / 文件 0600）记录文件名、相对路径、大小与修改时间；绝不读取文件内容、哈希、缩略图或 OCR，日志不记录任何查询词或路径。";

const DOWNLOAD_RUN_DIR_PREFIX: &str = "olyvo-download-";

/// Initial preference snapshot passed into `SettingsView` from `OlyvoApp`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SettingsInitialPrefs {
    pub theme_pref: ThemePreference,
    pub row_density: RowDensity,
    pub motion_pref: MotionPreference,
    pub startup_page: StartupPage,
    pub default_layout: PaneLayout,
    pub probe_capabilities: bool,
    pub capability_timeout_ms: u64,
}

pub(crate) type ThemePrefHandler = Rc<dyn Fn(ThemePreference, &mut App)>;
pub(crate) type MotionPrefHandler = Rc<dyn Fn(MotionPreference, &mut App)>;
pub(crate) type DensityPrefHandler = Rc<dyn Fn(RowDensity, &mut App)>;
pub(crate) type LayoutPrefHandler = Rc<dyn Fn(PaneLayout, &mut App)>;
pub(crate) type StartupPageHandler = Rc<dyn Fn(StartupPage, &mut App)>;
pub(crate) type BrowseDefaultsHandler = Rc<dyn Fn(&mut App)>;
pub(crate) type CapabilityProbeHandler = Rc<dyn Fn(bool, u64, &mut App)>;
pub(crate) type ActiveDownloadDirsFn = Rc<dyn Fn(&App) -> BTreeSet<PathBuf>>;

/// App-level callbacks invoked by `SettingsView` controls with only `&mut App` / `&App`.
#[derive(Clone)]
pub(crate) struct SettingsCallbacks {
    pub on_change_theme: ThemePrefHandler,
    pub on_change_motion: MotionPrefHandler,
    pub on_change_density: DensityPrefHandler,
    pub on_change_default_layout: LayoutPrefHandler,
    pub on_change_startup_page: StartupPageHandler,
    pub on_browse_defaults_changed: BrowseDefaultsHandler,
    pub on_change_capability_probe: CapabilityProbeHandler,
    pub active_download_dirs: ActiveDownloadDirsFn,
}

/// Pure diagnostics summary for testing and rendering in Storage & Diagnostics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DiagnosticsSummary {
    pub rclone_status: String,
    pub rclone_version: String,
    pub data_dir_path: String,
    pub rollback_status: String,
    pub rollback_available: bool,
}

/// Builds the secret-free diagnostics summary shown in Settings Page 4.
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

/// One candidate `olyvo-download-*` directory discovered inside temp storage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReclaimableTempDir {
    pub path: PathBuf,
    pub bytes: u64,
    pub pid: Option<u32>,
}

/// Aggregate result of scanning temp storage for orphaned `olyvo-download-*` dirs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ReclaimableScanReport {
    pub reclaimable: Vec<ReclaimableTempDir>,
    pub total_bytes: u64,
    pub skipped_active_count: usize,
    pub skipped_live_pid_count: usize,
}

/// Aggregate result of user-confirmed deletion of reclaimed download directories.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DeleteReclaimableOutcome {
    pub deleted_dirs: usize,
    pub freed_bytes: u64,
    pub failed_dirs: usize,
}

/// Real on-disk breakdown of Olyvo's private data directory (`default_data_dir()`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DataDirUsage {
    pub journal_bytes: u64,
    pub catalog_bytes: u64,
    pub config_and_meta_bytes: u64,
    pub total_bytes: u64,
}

/// Extracts the creator PID from `olyvo-download-{millis}-{pid}-run-{seq}`.
pub(crate) fn parse_download_run_pid(dir_name: &str) -> Option<u32> {
    let rest = dir_name.strip_prefix(DOWNLOAD_RUN_DIR_PREFIX)?;
    let (prefix, _seq) = rest.split_once("-run-")?;
    let (_millis, pid_str) = prefix.rsplit_once('-')?;
    pid_str.parse::<u32>().ok().filter(|&p| p > 0)
}

#[cfg(unix)]
fn is_other_pid_alive(pid: u32) -> bool {
    let current = std::process::id();
    if pid == 0 || pid == current {
        return false;
    }
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(not(unix))]
fn is_other_pid_alive(pid: u32) -> bool {
    let _ = pid;
    false
}

/// Computes total regular-file bytes under `root` without following symlinks.
fn dir_regular_bytes(root: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(root) else {
        return 0;
    };
    let mut sum = 0u64;
    for entry in entries.flatten() {
        let Ok(meta) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_file() {
            sum = sum.saturating_add(meta.len());
        } else if meta.is_dir() {
            sum = sum.saturating_add(dir_regular_bytes(&entry.path()));
        }
    }
    sum
}

/// Scans `base` for `olyvo-download-*` directories that are safe to reclaim.
pub(crate) fn scan_reclaimable_download_dirs(
    base: &Path,
    active_run_dirs: &BTreeSet<PathBuf>,
) -> ReclaimableScanReport {
    scan_reclaimable_download_dirs_with(base, active_run_dirs, is_other_pid_alive)
}

pub(crate) fn scan_reclaimable_download_dirs_with<F>(
    base: &Path,
    active_run_dirs: &BTreeSet<PathBuf>,
    mut pid_alive: F,
) -> ReclaimableScanReport
where
    F: FnMut(u32) -> bool,
{
    let mut report = ReclaimableScanReport::default();
    let Ok(entries) = fs::read_dir(base) else {
        return report;
    };
    let current_pid = std::process::id();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.starts_with(DOWNLOAD_RUN_DIR_PREFIX) {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        if active_run_dirs.contains(&path) {
            report.skipped_active_count += 1;
            continue;
        }
        let pid = parse_download_run_pid(name);
        if let Some(p) = pid
            && p != current_pid
            && pid_alive(p)
        {
            report.skipped_live_pid_count += 1;
            continue;
        }
        let bytes = dir_regular_bytes(&path);
        report.total_bytes = report.total_bytes.saturating_add(bytes);
        report
            .reclaimable
            .push(ReclaimableTempDir { path, bytes, pid });
    }
    report.reclaimable.sort_by(|a, b| a.path.cmp(&b.path));
    report
}

/// Deletes previously scanned `olyvo-download-*` directories inside `base`,
/// re-checking prefix/parent/active-dir/live-PID guards right before removal.
pub(crate) fn delete_reclaimable_download_dirs(
    base: &Path,
    targets: &[ReclaimableTempDir],
    active_run_dirs: &BTreeSet<PathBuf>,
) -> DeleteReclaimableOutcome {
    delete_reclaimable_download_dirs_with(base, targets, active_run_dirs, is_other_pid_alive)
}

pub(crate) fn delete_reclaimable_download_dirs_with<F>(
    base: &Path,
    targets: &[ReclaimableTempDir],
    active_run_dirs: &BTreeSet<PathBuf>,
    mut pid_alive: F,
) -> DeleteReclaimableOutcome
where
    F: FnMut(u32) -> bool,
{
    let mut outcome = DeleteReclaimableOutcome::default();
    let current_pid = std::process::id();

    for target in targets {
        let Some(name) = target.path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if target.path.parent() != Some(base) || !name.starts_with(DOWNLOAD_RUN_DIR_PREFIX) {
            continue;
        }
        if active_run_dirs.contains(&target.path) {
            continue;
        }
        if let Some(pid) = parse_download_run_pid(name)
            && pid != current_pid
            && pid_alive(pid)
        {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&target.path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        match fs::remove_dir_all(&target.path) {
            Ok(()) => {
                outcome.deleted_dirs += 1;
                outcome.freed_bytes = outcome.freed_bytes.saturating_add(target.bytes);
            }
            Err(_) => {
                outcome.failed_dirs += 1;
            }
        }
    }
    outcome
}

/// Summarizes on-disk usage inside `data_dir` by file role.
pub(crate) fn compute_data_dir_usage(data_dir: &Path) -> DataDirUsage {
    let mut usage = DataDirUsage::default();
    let Ok(entries) = fs::read_dir(data_dir) else {
        return usage;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let bytes = if meta.is_file() {
            meta.len()
        } else if meta.is_dir() {
            dir_regular_bytes(&path)
        } else {
            0
        };
        usage.total_bytes = usage.total_bytes.saturating_add(bytes);
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with("transfers.jsonl") {
            usage.journal_bytes = usage.journal_bytes.saturating_add(bytes);
        } else if name.starts_with("catalog.db") {
            usage.catalog_bytes = usage.catalog_bytes.saturating_add(bytes);
        } else if name.starts_with("rclone.conf") || name == "remotes_meta.json" {
            usage.config_and_meta_bytes = usage.config_and_meta_bytes.saturating_add(bytes);
        }
    }
    usage
}

fn pane_layout_key(layout: PaneLayout) -> &'static str {
    match layout {
        PaneLayout::Single => "single",
        PaneLayout::TwoPane => "two_pane",
    }
}

fn pane_layout_from_key(raw: &str) -> PaneLayout {
    match raw {
        "two_pane" => PaneLayout::TwoPane,
        _ => PaneLayout::Single,
    }
}

fn sort_col_key(column: SortColumn) -> &'static str {
    match column {
        SortColumn::Name => "name",
        SortColumn::Size => "size",
        SortColumn::Modified => "modified",
    }
}

fn sort_col_from_key(raw: &str) -> SortColumn {
    match raw {
        "size" => SortColumn::Size,
        "modified" => SortColumn::Modified,
        _ => SortColumn::Name,
    }
}

fn sort_dir_key(direction: SortDirection) -> &'static str {
    match direction {
        SortDirection::Ascending => "asc",
        SortDirection::Descending => "desc",
    }
}

fn sort_dir_from_key(raw: &str) -> SortDirection {
    match raw {
        "desc" => SortDirection::Descending,
        _ => SortDirection::Ascending,
    }
}

/// Independent state bridge read & mutated by GPUI Kit `SettingField` closures
/// (`&App` / `&mut App`) without colliding with `SettingsView::render` borrows.
struct SettingsBridge {
    store: Entity<SessionStore>,
    theme_pref: ThemePreference,
    row_density: RowDensity,
    motion_pref: MotionPreference,
    startup_page: StartupPage,
    default_layout: PaneLayout,
    probe_capabilities: bool,
    capability_timeout_ms: u64,
    callbacks: SettingsCallbacks,
    temp_scan: Option<ReclaimableScanReport>,
    temp_scanning: bool,
    temp_deleting: bool,
    confirming_temp_delete: bool,
    last_delete_outcome: Option<DeleteReclaimableOutcome>,
    data_dir_usage: Option<DataDirUsage>,
    data_dir_scanning: bool,
    confirming_clear_index: bool,
    diagnostics_export: Option<DiagnosticsExportState>,
}

/// Result of the last "导出诊断摘要" action.
///
/// Only the export's *file name* is kept: the absolute data-directory path is
/// never rendered, and the export text itself goes to the clipboard instead of
/// being retained in memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DiagnosticsExportState {
    pub file_name: String,
    pub copied: bool,
    /// Stable token for the failure line; never an OS error string.
    pub failure: Option<&'static str>,
}

impl SettingsBridge {
    fn start_temp_scan(bridge: Entity<Self>, cx: &mut App) {
        let active = bridge.read(cx).callbacks.active_download_dirs.clone();
        let active_dirs = active(cx);
        let already_busy = bridge.read(cx).temp_scanning || bridge.read(cx).temp_deleting;
        if already_busy {
            return;
        }
        bridge.update(cx, |b, cx| {
            b.temp_scanning = true;
            b.confirming_temp_delete = false;
            b.last_delete_outcome = None;
            cx.notify();
        });
        let base = std::env::temp_dir();
        let work = cx
            .background_executor()
            .spawn(async move { scan_reclaimable_download_dirs(&base, &active_dirs) });
        cx.spawn(async move |cx| {
            let report = work.await;
            bridge.update(cx, |b, cx| {
                b.temp_scan = Some(report);
                b.temp_scanning = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn start_temp_delete(bridge: Entity<Self>, cx: &mut App) {
        let (targets, active_fn, already_deleting) = {
            let b = bridge.read(cx);
            let targets = b
                .temp_scan
                .as_ref()
                .map(|r| r.reclaimable.clone())
                .unwrap_or_default();
            (
                targets,
                b.callbacks.active_download_dirs.clone(),
                b.temp_deleting,
            )
        };
        if already_deleting || targets.is_empty() {
            return;
        }
        let active_dirs = active_fn(cx);
        bridge.update(cx, |b, cx| {
            b.temp_deleting = true;
            b.confirming_temp_delete = false;
            cx.notify();
        });
        let base = std::env::temp_dir();
        let work = cx.background_executor().spawn(async move {
            let outcome = delete_reclaimable_download_dirs(&base, &targets, &active_dirs);
            let refreshed = scan_reclaimable_download_dirs(&base, &active_dirs);
            (outcome, refreshed)
        });
        cx.spawn(async move |cx| {
            let (outcome, refreshed) = work.await;
            bridge.update(cx, |b, cx| {
                b.last_delete_outcome = Some(outcome);
                b.temp_scan = Some(refreshed);
                b.temp_deleting = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn start_data_dir_scan(bridge: Entity<Self>, cx: &mut App) {
        if bridge.read(cx).data_dir_scanning {
            return;
        }
        let Some(dir) = olyvo_journal::default_data_dir() else {
            bridge.update(cx, |b, cx| {
                b.data_dir_usage = Some(DataDirUsage::default());
                cx.notify();
            });
            return;
        };
        bridge.update(cx, |b, cx| {
            b.data_dir_scanning = true;
            cx.notify();
        });
        let work = cx
            .background_executor()
            .spawn(async move { compute_data_dir_usage(&dir) });
        cx.spawn(async move |cx| {
            let usage = work.await;
            bridge.update(cx, |b, cx| {
                b.data_dir_usage = Some(usage);
                b.data_dir_scanning = false;
                cx.notify();
            });
        })
        .detach();
    }

    /// Builds the redacted R5 export on a background thread, writes it `0600`
    /// into the private data directory and copies the text to the clipboard.
    ///
    /// Only the fixed `connection_status_token` label, a validated rclone
    /// version, the remote *count* and aggregate counters leave the UI — no
    /// name, path or query is ever handed to the exporter.
    fn export_diagnostics(bridge: Entity<Self>, cx: &mut App) {
        let (status, version, remotes) = {
            let b = bridge.read(cx);
            let state = b.store.read(cx).state();
            (
                connection_status_token(state.connection()),
                state.rclone_version().map(str::to_owned),
                state.configured_remote_names().len(),
            )
        };
        let data_dir = olyvo_journal::default_data_dir();
        let uptime = diagnostics::process_uptime();
        bridge.update(cx, |b, cx| {
            b.diagnostics_export = None;
            cx.notify();
        });
        let work = cx.background_executor().spawn(async move {
            let Some(data_dir) = data_dir else {
                return Err("no_data_dir");
            };
            let text = diagnostics::build_export(
                Some(&data_dir),
                status,
                version.as_deref(),
                remotes,
                uptime,
            );
            diagnostics::write_export(&data_dir, &text)
                .map(|path| (text, path))
                .map_err(|_| "write_failed")
        });
        cx.spawn(async move |cx| {
            let outcome = work.await;
            bridge.update(cx, |b, cx| {
                b.diagnostics_export = Some(match outcome {
                    Ok((text, path)) => {
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                        DiagnosticsExportState {
                            file_name: path
                                .file_name()
                                .map(|name| name.to_string_lossy().into_owned())
                                .unwrap_or_default(),
                            copied: true,
                            failure: None,
                        }
                    }
                    Err(token) => DiagnosticsExportState {
                        file_name: String::new(),
                        copied: false,
                        failure: Some(token),
                    },
                });
                cx.notify();
            });
        })
        .detach();
    }
}

pub(crate) struct SettingsView {
    store: Entity<SessionStore>,
    bridge: Entity<SettingsBridge>,
    _subscriptions: Vec<Subscription>,
}

impl SettingsView {
    pub(crate) fn new(
        store: Entity<SessionStore>,
        initial: SettingsInitialPrefs,
        callbacks: SettingsCallbacks,
        cx: &mut Context<Self>,
    ) -> Self {
        let store_for_bridge = store.clone();
        let bridge = cx.new(move |_| SettingsBridge {
            store: store_for_bridge,
            theme_pref: initial.theme_pref,
            row_density: initial.row_density,
            motion_pref: initial.motion_pref,
            startup_page: initial.startup_page,
            default_layout: initial.default_layout,
            probe_capabilities: initial.probe_capabilities,
            capability_timeout_ms: normalize_capability_timeout_ms(initial.capability_timeout_ms),
            callbacks,
            temp_scan: None,
            temp_scanning: false,
            temp_deleting: false,
            confirming_temp_delete: false,
            last_delete_outcome: None,
            data_dir_usage: None,
            data_dir_scanning: false,
            confirming_clear_index: false,
            diagnostics_export: None,
        });

        let bridge_sub = cx.observe(&bridge, |_, _, cx| cx.notify());
        let store_sub = cx.observe(&store, |_, _, cx| cx.notify());

        Self {
            store,
            bridge,
            _subscriptions: vec![bridge_sub, store_sub],
        }
    }

    pub(crate) fn sync_prefs(&mut self, prefs: SettingsInitialPrefs, cx: &mut Context<Self>) {
        self.bridge.update(cx, |b, cx| {
            let next_timeout = normalize_capability_timeout_ms(prefs.capability_timeout_ms);
            let changed = b.theme_pref != prefs.theme_pref
                || b.row_density != prefs.row_density
                || b.motion_pref != prefs.motion_pref
                || b.startup_page != prefs.startup_page
                || b.default_layout != prefs.default_layout
                || b.probe_capabilities != prefs.probe_capabilities
                || b.capability_timeout_ms != next_timeout;
            b.theme_pref = prefs.theme_pref;
            b.row_density = prefs.row_density;
            b.motion_pref = prefs.motion_pref;
            b.startup_page = prefs.startup_page;
            b.default_layout = prefs.default_layout;
            b.probe_capabilities = prefs.probe_capabilities;
            b.capability_timeout_ms = next_timeout;
            if changed {
                cx.notify();
            }
        });
    }

    pub(crate) fn refresh_storage_stats(&mut self, cx: &mut Context<Self>) {
        let bridge = self.bridge.clone();
        SettingsBridge::start_data_dir_scan(bridge.clone(), cx);
        if bridge.read(cx).temp_scan.is_none() {
            SettingsBridge::start_temp_scan(bridge, cx);
        }
    }

    fn appearance_page(&self) -> SettingPage {
        let bridge = self.bridge.clone();

        let theme_options = vec![
            (SharedString::from("system"), SharedString::from("跟随系统")),
            (SharedString::from("light"), SharedString::from("浅色")),
            (SharedString::from("dark"), SharedString::from("深色")),
        ];
        let b_theme_get = bridge.clone();
        let b_theme_set = bridge.clone();
        let theme_item = SettingItem::new(
            "外观模式",
            SettingField::dropdown(
                theme_options,
                move |cx| SharedString::from(b_theme_get.read(cx).theme_pref.key()),
                move |key, cx| {
                    let next = ThemePreference::from_key(key.as_ref()).unwrap_or_default();
                    let cb = b_theme_set.update(cx, |b, cx| {
                        b.theme_pref = next;
                        cx.notify();
                        b.callbacks.on_change_theme.clone()
                    });
                    cb(next, cx);
                },
            )
            .default_value("system"),
        )
        .description("切换浅色、深色主题，或随 macOS 系统外观自动变化")
        .keywords(["主题", "外观", "深色", "浅色", "theme", "dark", "light"]);

        let motion_options = vec![
            (SharedString::from("system"), SharedString::from("跟随系统")),
            (
                SharedString::from("enabled"),
                SharedString::from("始终开启动效"),
            ),
            (
                SharedString::from("reduced"),
                SharedString::from("始终减弱动效"),
            ),
        ];
        let b_motion_get = bridge.clone();
        let b_motion_set = bridge.clone();
        let motion_item = SettingItem::new(
            "动效与过渡",
            SettingField::dropdown(
                motion_options,
                move |cx| SharedString::from(b_motion_get.read(cx).motion_pref.key()),
                move |key, cx| {
                    let next = MotionPreference::from_key(key.as_ref()).unwrap_or_default();
                    let cb = b_motion_set.update(cx, |b, cx| {
                        b.motion_pref = next;
                        cx.notify();
                        b.callbacks.on_change_motion.clone()
                    });
                    cb(next, cx);
                },
            )
            .default_value("system"),
        )
        .description("控制界面微交互、状态切换与加载动画的柔和程度")
        .keywords(["动效", "动画", "减弱", "motion", "reduce"]);

        let density_options = vec![
            (
                SharedString::from("comfortable"),
                SharedString::from("舒适（标准行高）"),
            ),
            (
                SharedString::from("compact"),
                SharedString::from("紧凑（高密度列表）"),
            ),
        ];
        let b_density_get = bridge.clone();
        let b_density_set = bridge.clone();
        let density_item = SettingItem::new(
            "文件列表行高密度",
            SettingField::dropdown(
                density_options,
                move |cx| SharedString::from(b_density_get.read(cx).row_density.key()),
                move |key, cx| {
                    let next = RowDensity::from_key(key.as_ref()).unwrap_or_default();
                    let cb = b_density_set.update(cx, |b, cx| {
                        b.row_density = next;
                        cx.notify();
                        b.callbacks.on_change_density.clone()
                    });
                    cb(next, cx);
                },
            )
            .default_value("comfortable"),
        )
        .description("调整文件列表行间距；紧凑模式可在单屏内显示更多条目")
        .keywords(["行高", "密度", "列表", "compact", "comfortable"]);

        let layout_options = vec![
            (SharedString::from("single"), SharedString::from("单栏浏览")),
            (
                SharedString::from("two_pane"),
                SharedString::from("双栏分屏浏览"),
            ),
        ];
        let b_layout_get = bridge.clone();
        let b_layout_set = bridge.clone();
        let layout_item = SettingItem::new(
            "默认浏览面板布局",
            SettingField::dropdown(
                layout_options,
                move |cx| SharedString::from(pane_layout_key(b_layout_get.read(cx).default_layout)),
                move |key, cx| {
                    let next = pane_layout_from_key(key.as_ref());
                    let cb = b_layout_set.update(cx, |b, cx| {
                        b.default_layout = next;
                        cx.notify();
                        b.callbacks.on_change_default_layout.clone()
                    });
                    cb(next, cx);
                },
            )
            .default_value("single"),
        )
        .description("控制「文件浏览」初始采用单栏或左右双栏分屏视图")
        .keywords(["分屏", "双栏", "单栏", "layout", "pane"]);

        let startup_options = vec![
            (SharedString::from("home"), SharedString::from("首页概览")),
            (
                SharedString::from("restore"),
                SharedString::from("恢复上次页面"),
            ),
            (SharedString::from("browse"), SharedString::from("文件浏览")),
        ];
        let b_start_get = bridge.clone();
        let b_start_set = bridge;
        let startup_item = SettingItem::new(
            "启动默认页面",
            SettingField::dropdown(
                startup_options,
                move |cx| SharedString::from(b_start_get.read(cx).startup_page.key()),
                move |key, cx| {
                    let next = StartupPage::from_key(key.as_ref()).unwrap_or_default();
                    let cb = b_start_set.update(cx, |b, cx| {
                        b.startup_page = next;
                        cx.notify();
                        b.callbacks.on_change_startup_page.clone()
                    });
                    cb(next, cx);
                },
            )
            .default_value("home"),
        )
        .description("下次打开 Olyvo 时进入首页空间概览、文件浏览或恢复上次工作路由")
        .keywords(["启动", "默认页", "首页", "startup", "home"]);

        SettingPage::new("外观与工作区")
            .icon(IconName::Palette)
            .description("配置界面主题、动效偏好、列表行高及工作区默认打开方式")
            .default_open(true)
            .group(
                SettingGroup::new()
                    .title("主题与动效")
                    .item(theme_item)
                    .item(motion_item),
            )
            .group(
                SettingGroup::new()
                    .title("列表与工作区布局")
                    .item(density_item)
                    .item(layout_item)
                    .item(startup_item),
            )
    }

    fn browse_and_safety_page(&self, probe_enabled: bool) -> SettingPage {
        let bridge = self.bridge.clone();
        let store = self.store.clone();

        let s_hidden_get = store.clone();
        let b_hidden_set = bridge.clone();
        let hidden_item = SettingItem::new(
            "显示隐藏文件（. 开头条目）",
            SettingField::switch(
                move |cx| {
                    let state = s_hidden_get.read(cx).state();
                    state.pane(state.active_pane()).show_hidden()
                },
                move |next, cx| {
                    let (s, cb) = {
                        let b = b_hidden_set.read(cx);
                        (
                            b.store.clone(),
                            b.callbacks.on_browse_defaults_changed.clone(),
                        )
                    };
                    s.update(cx, |st, cx| {
                        st.dispatch(Command::SetShowHidden(next), cx);
                    });
                    cb(cx);
                },
            )
            .default_value(true),
        )
        .description("关闭后浏览面板将过滤所有点号开头的隐藏文件与隐藏文件夹")
        .keywords(["隐藏", "dotfile", "hidden", "浏览"]);

        let sort_col_options = vec![
            (SharedString::from("name"), SharedString::from("名称")),
            (SharedString::from("size"), SharedString::from("大小")),
            (
                SharedString::from("modified"),
                SharedString::from("修改时间"),
            ),
        ];
        let s_scol_get = store.clone();
        let b_scol_set = bridge.clone();
        let sort_col_item = SettingItem::new(
            "默认排序字段",
            SettingField::dropdown(
                sort_col_options,
                move |cx| {
                    let state = s_scol_get.read(cx).state();
                    SharedString::from(sort_col_key(state.pane(state.active_pane()).sort().column))
                },
                move |key, cx| {
                    let col = sort_col_from_key(key.as_ref());
                    let (s, cb) = {
                        let b = b_scol_set.read(cx);
                        (
                            b.store.clone(),
                            b.callbacks.on_browse_defaults_changed.clone(),
                        )
                    };
                    s.update(cx, |st, cx| {
                        let state = st.state();
                        let dir = state.pane(state.active_pane()).sort().direction;
                        st.dispatch(
                            Command::SetDefaultSort(Sort {
                                column: col,
                                direction: dir,
                            }),
                            cx,
                        );
                    });
                    cb(cx);
                },
            )
            .default_value("name"),
        )
        .description("文件夹始终优先于文件显示，该设置决定组内排序依据")
        .keywords(["排序", "名称", "大小", "修改时间", "sort"]);

        let sort_dir_options = vec![
            (
                SharedString::from("asc"),
                SharedString::from("升序（A → Z / 小到大）"),
            ),
            (
                SharedString::from("desc"),
                SharedString::from("降序（Z → A / 新到旧）"),
            ),
        ];
        let s_sdir_get = store;
        let b_sdir_set = bridge.clone();
        let sort_dir_item = SettingItem::new(
            "默认排序方向",
            SettingField::dropdown(
                sort_dir_options,
                move |cx| {
                    let state = s_sdir_get.read(cx).state();
                    SharedString::from(sort_dir_key(
                        state.pane(state.active_pane()).sort().direction,
                    ))
                },
                move |key, cx| {
                    let dir = sort_dir_from_key(key.as_ref());
                    let (s, cb) = {
                        let b = b_sdir_set.read(cx);
                        (
                            b.store.clone(),
                            b.callbacks.on_browse_defaults_changed.clone(),
                        )
                    };
                    s.update(cx, |st, cx| {
                        let state = st.state();
                        let column = state.pane(state.active_pane()).sort().column;
                        st.dispatch(
                            Command::SetDefaultSort(Sort {
                                column,
                                direction: dir,
                            }),
                            cx,
                        );
                    });
                    cb(cx);
                },
            )
            .default_value("asc"),
        )
        .description("选择新建浏览标签页与默认列表的排列顺序")
        .keywords(["升序", "降序", "方向", "sort"]);

        let b_probe_get = bridge.clone();
        let b_probe_set = bridge.clone();
        let probe_cap_item = SettingItem::new(
            "复制前探测远端 Hash 与服务端能力",
            SettingField::switch(
                move |cx| b_probe_get.read(cx).probe_capabilities,
                move |enabled, cx| {
                    let (timeout_ms, cb) = b_probe_set.update(cx, |b, cx| {
                        b.probe_capabilities = enabled;
                        cx.notify();
                        (
                            b.capability_timeout_ms,
                            b.callbacks.on_change_capability_probe.clone(),
                        )
                    });
                    cb(enabled, timeout_ms, cx);
                },
            )
            .default_value(true),
        )
        .description("开启后在执行跨云复制前探测目标协议是否支持 SHA-256 与服务端复制，以便在回执中如实标注校验级别")
        .keywords(["hash", "校验", "能力", "探测", "capability", "sha256"]);

        let timeout_options = vec![
            (SharedString::from("2000"), SharedString::from("2 秒")),
            (
                SharedString::from("3000"),
                SharedString::from("3 秒（推荐）"),
            ),
            (SharedString::from("5000"), SharedString::from("5 秒")),
        ];
        let b_to_get = bridge.clone();
        let b_to_set = bridge;
        let timeout_item = SettingItem::new(
            "能力探测超时时间",
            SettingField::dropdown(
                timeout_options,
                move |cx| SharedString::from(b_to_get.read(cx).capability_timeout_ms.to_string()),
                move |key, cx| {
                    let parsed = key.parse::<u64>().unwrap_or(3000);
                    let next = normalize_capability_timeout_ms(parsed);
                    let (enabled, cb) = b_to_set.update(cx, |b, cx| {
                        b.capability_timeout_ms = next;
                        cx.notify();
                        (
                            b.probe_capabilities,
                            b.callbacks.on_change_capability_probe.clone(),
                        )
                    });
                    cb(enabled, next, cx);
                },
            )
            .default_value("3000"),
        )
        .disabled(!probe_enabled)
        .description("超过时限未返回能力描述时，回退至保守默认校验级别并继续安全复制")
        .keywords(["超时", "timeout", "探测"]);

        let safety_guardrail = SettingItem::render(|_options, _window, cx| {
            let palette = Palette::current(cx);
            h_flex()
                .w_full()
                .items_start()
                .gap_3()
                .p_3()
                .rounded(px(10.))
                .bg(palette.success_soft)
                .border_1()
                .border_color(palette.border_strong)
                .child(
                    div().mt_0p5().flex_shrink_0().child(
                        Icon::new(IconName::ShieldCheck)
                            .small()
                            .text_color(palette.success),
                    ),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .font_semibold()
                                .text_color(palette.text)
                                .child("不可绕过的只读与不覆盖安全防线"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.text_muted)
                                .child("Olyvo v1 仅使用 rclone copy / copyto --ignore-existing 与非破坏性 mkdir 创建计划内空目录。严禁 sync、delete、move、purge 或覆盖同名文件；任何跨云盘写入都必须经过逐文件预览确认，并在启动前将任务持久化到本机日志。"),
                        ),
                )
        })
        .keywords(["安全", "只读", "copy", "ignore-existing", "不覆盖"]);

        SettingPage::new("浏览与传输安全")
            .icon(IconName::Settings2)
            .description("管理浏览过滤、默认排序、远端校验能力探测与不覆盖传输保障")
            .default_open(true)
            .group(
                SettingGroup::new()
                    .title("文件浏览默认行为")
                    .item(hidden_item)
                    .item(sort_col_item)
                    .item(sort_dir_item),
            )
            .group(
                SettingGroup::new()
                    .title("传输校验与安全策略")
                    .item(probe_cap_item)
                    .item(timeout_item)
                    .item(safety_guardrail),
            )
    }

    fn index_and_privacy_page(&self) -> SettingPage {
        let bridge = self.bridge.clone();
        let store = self.store.clone();

        let s_idx_get = store.clone();
        let b_idx_set = bridge.clone();
        let global_switch_item = SettingItem::new(
            "启用本机文件名索引（Cmd+K 快速搜索）",
            SettingField::switch(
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
            )
            .default_value(false),
        )
        .description(
            "默认关闭（Opt-in）。仅在启用后扫描已勾选云盘的目录树并建立本机 FTS5 文件名索引",
        )
        .keywords(["索引", "搜索", "Cmd+K", "fts5", "index"]);

        let b_status = bridge.clone();
        let index_status_item = SettingItem::render(move |_options, _window, cx| {
            let palette = Palette::current(cx);
            let confirming = b_status.read(cx).confirming_clear_index;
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
                panel = panel.child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_2()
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
                                .on_click(move |_, _, cx| {
                                    let s = b_dismiss.read(cx).store.clone();
                                    s.update(cx, |st, cx| {
                                        st.dispatch(Command::DismissIndexFailure, cx);
                                    });
                                }),
                        ),
                );
            }

            let summary_text = format!(
                "当前状态：{} · 已收录 {} 个文件 · {} 个云盘已开启索引",
                phase.label(),
                snapshot.entries,
                snapshot.enabled_count()
            );

            let can_scan = snapshot.enabled && snapshot.enabled_count() > 0 && scanning.is_none();
            let b_scan = b_status.clone();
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
                                Button::new("settings-index-ask-clear")
                                    .ghost()
                                    .small()
                                    .icon(IconName::Trash)
                                    .label("清除本地索引库…")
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

            panel
        })
        .keywords(["扫描", "清除索引", "删除", "状态", "scan", "clear"]);

        let b_accounts = bridge;
        let per_account_item = SettingItem::render(move |_options, _window, cx| {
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
                list = list.child(div().text_xs().text_color(palette.text_muted).child(
                    "尚未配置任何云盘；在「添加网盘」中连接云盘后，可在此按账号独立开关索引。",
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
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .px_3()
                            .py_2()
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
                                ),
                            ),
                    );
                }
            }
            list
        })
        .keywords(["账号", "云盘", "范围", "per-account"]);

        let privacy_item = SettingItem::render(|_options, _window, cx| {
            let palette = Palette::current(cx);
            div()
                .w_full()
                .p_3()
                .rounded(px(8.))
                .bg(palette.card_bg)
                .border_1()
                .border_color(palette.border)
                .text_xs()
                .text_color(palette.text_muted)
                .child(INDEX_PRIVACY_SUMMARY)
        })
        .keywords(["隐私", "0700", "0600", "FTS5", "privacy"]);

        SettingPage::new("本地索引与隐私")
            .icon(IconName::Database)
            .description("管理 Cmd+K 本机文件名索引开关、分账号索引范围及彻底清除机制")
            .default_open(true)
            .group(
                SettingGroup::new()
                    .title("索引总开关与维护")
                    .item(global_switch_item)
                    .item(index_status_item),
            )
            .group(
                SettingGroup::new()
                    .title("按云盘控制索引范围")
                    .item(per_account_item),
            )
            .group(SettingGroup::new().title("隐私边界说明").item(privacy_item))
    }

    fn storage_and_diagnostics_page(&self) -> SettingPage {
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

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let probe_enabled = self.bridge.read(cx).probe_capabilities;
        let sidebar_style = StyleRefinement::default().bg(cx.theme().transparent);

        let settings = Settings::new("olyvo-settings")
            .sidebar_width(px(228.))
            .sidebar_size_range(px(184.)..px(280.))
            .sidebar_style(&sidebar_style)
            .with_group_variant(GroupBoxVariant::Outline)
            .pages([
                self.appearance_page(),
                self.browse_and_safety_page(probe_enabled),
                self.index_and_privacy_page(),
                self.storage_and_diagnostics_page(),
            ]);

        div()
            .id("olyvo-settings-page-root")
            .size_full()
            .min_w_0()
            .min_h_0()
            .child(settings)
    }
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
    use super::{
        DATA_DIR_DISPLAY_PATH, INDEX_PRIVACY_SUMMARY, build_diagnostics_summary,
        compute_data_dir_usage, delete_reclaimable_download_dirs_with, parse_download_run_pid,
        scan_reclaimable_download_dirs_with,
    };
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_test_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "olyvo-settings-page-test-{tag}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn diagnostics_summary_reports_honest_rollback_and_data_dir() {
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

    #[test]
    fn reclaimable_download_scan_only_picks_olyvo_download_dirs_and_skips_active_and_live_pids() {
        let base = unique_test_dir("reclaim");
        let reclaimable_dir = base.join("olyvo-download-100-424242-run-1");
        let active_dir = base.join("olyvo-download-101-434343-run-2");
        let live_pid_dir = base.join("olyvo-download-102-999999-run-3");
        let unrelated_dir = base.join("other-app-temp");

        fs::create_dir_all(&reclaimable_dir).unwrap();
        fs::create_dir_all(&active_dir).unwrap();
        fs::create_dir_all(&live_pid_dir).unwrap();
        fs::create_dir_all(&unrelated_dir).unwrap();

        fs::write(reclaimable_dir.join("a.bin"), vec![0u8; 256]).unwrap();
        fs::write(active_dir.join("b.bin"), vec![1u8; 128]).unwrap();
        fs::write(live_pid_dir.join("c.bin"), vec![2u8; 512]).unwrap();
        fs::write(unrelated_dir.join("keep.txt"), vec![3u8; 1024]).unwrap();

        assert_eq!(
            parse_download_run_pid("olyvo-download-100-424242-run-1"),
            Some(424242)
        );
        assert_eq!(parse_download_run_pid("other-app-temp"), None);

        let mut active = BTreeSet::new();
        active.insert(active_dir.clone());

        let report = scan_reclaimable_download_dirs_with(&base, &active, |pid| pid == 999999);
        assert_eq!(report.reclaimable.len(), 1);
        assert_eq!(report.reclaimable[0].path, reclaimable_dir);
        assert_eq!(report.reclaimable[0].bytes, 256);
        assert_eq!(report.total_bytes, 256);
        assert_eq!(report.skipped_active_count, 1);
        assert_eq!(report.skipped_live_pid_count, 1);

        let outcome =
            delete_reclaimable_download_dirs_with(&base, &report.reclaimable, &active, |pid| {
                pid == 999999
            });
        assert_eq!(outcome.deleted_dirs, 1);
        assert_eq!(outcome.freed_bytes, 256);
        assert_eq!(outcome.failed_dirs, 0);
        assert!(!reclaimable_dir.exists());
        assert!(active_dir.exists());
        assert!(live_pid_dir.exists());
        assert!(unrelated_dir.join("keep.txt").exists());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn compute_data_dir_usage_breaks_down_journal_catalog_and_config_bytes() {
        let dir = unique_test_dir("usage");
        fs::write(dir.join("transfers.jsonl"), vec![0u8; 100]).unwrap();
        fs::write(dir.join("catalog.db"), vec![1u8; 300]).unwrap();
        fs::write(dir.join("catalog.db-wal"), vec![2u8; 50]).unwrap();
        fs::write(dir.join("rclone.conf"), vec![3u8; 200]).unwrap();
        fs::write(dir.join("remotes_meta.json"), vec![4u8; 40]).unwrap();
        fs::write(dir.join("window.txt"), vec![5u8; 10]).unwrap();

        let usage = compute_data_dir_usage(&dir);
        assert_eq!(usage.journal_bytes, 100);
        assert_eq!(usage.catalog_bytes, 350);
        assert_eq!(usage.config_and_meta_bytes, 240);
        assert_eq!(usage.total_bytes, 700);

        let _ = fs::remove_dir_all(&dir);
    }
}
