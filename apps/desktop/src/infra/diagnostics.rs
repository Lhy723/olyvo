//! Redacted, shareable diagnostics export (R5 release gate).
//!
//! The export is an aggregate-only summary a user can attach to a bug report.
//! It is assembled from counters and closed-vocabulary enum tokens; the builder
//! never receives a filename, a path, a remote name or a query, so there is
//! nothing that could be "forgotten" during rendering.
//!
//! Data sources and what is taken from each:
//!
//! - compiled-in application version, OS and architecture;
//! - the rclone probe's fixed status label plus a **validated** version token
//!   (anything that is not `vMAJOR.MINOR[.PATCH][-suffix]` is reported as
//!   unparseable, so a wrapper script cannot smuggle text into the export);
//! - `remotes_meta.json` for the **backend type** of app-owned remotes only;
//!   the remote names that key that file are never copied out, and the count of
//!   imported remotes is passed in as a number;
//! - [`olyvo_catalog::Catalog::read_status`] for catalog totals (accounts,
//!   entries, directories, scan-state counts). It opens the database read-only
//!   and never creates, migrates or repairs it;
//! - `transfers.jsonl` folded into run states and item-status counts. Item
//!   names, run ids, remotes and verification-issue text are dropped.
//!
//! What is deliberately absent: file/folder names, cloud or local paths,
//! remote names, account e-mails, search queries, saved-search titles/queries,
//! workspace-preset names and their multi-tab directory paths, tokens,
//! `client_secret`, rclone stderr and the local data-directory path
//! (the UI shows a fixed `~/Library/Application Support/Olyvo` display string instead).
//!
//! Exports are written `0600` inside the existing private `0700` data directory
//! with `create_new`, so an export can never overwrite a user file.

use crate::infra::private_fs::write_private_new;
use olyvo_catalog::CatalogStatus;
use olyvo_domain::{
    CopyRecordState, format_bytes_iec, format_duration_compact, format_unix_utc, now_unix_secs,
};
use olyvo_journal::{JOURNAL_FILE_NAME, TransferJournal};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

/// Process start, recorded once from `main` so the export can state an honest
/// uptime instead of "time since the settings page was opened".
static PROCESS_START: OnceLock<Instant> = OnceLock::new();

/// Numeric-only cold-start stage timings. No path, command or provider text can
/// enter this struct, and it is never persisted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct StartupTimings {
    pub settings_load_ms: u64,
    pub journal_fold_ms: u64,
    pub window_open_ms: u64,
    pub first_probe_ms: u64,
}

static STARTUP_TIMINGS: Mutex<StartupTimings> = Mutex::new(StartupTimings {
    settings_load_ms: 0,
    journal_fold_ms: 0,
    window_open_ms: 0,
    first_probe_ms: 0,
});

pub(crate) fn add_settings_load_ms(duration: Duration) {
    let mut timings = STARTUP_TIMINGS.lock().unwrap_or_else(|e| e.into_inner());
    timings.settings_load_ms = timings
        .settings_load_ms
        .saturating_add(duration.as_millis() as u64);
}

pub(crate) fn record_journal_fold_ms(duration: Duration) {
    STARTUP_TIMINGS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .journal_fold_ms = duration.as_millis() as u64;
}

pub(crate) fn record_window_open_ms(duration: Duration) {
    STARTUP_TIMINGS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .window_open_ms = duration.as_millis() as u64;
}

pub(crate) fn record_first_probe_ms(duration: Duration) {
    STARTUP_TIMINGS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .first_probe_ms = duration.as_millis() as u64;
}

pub(crate) fn startup_timings() -> StartupTimings {
    *STARTUP_TIMINGS.lock().unwrap_or_else(|e| e.into_inner())
}

fn render_startup_timings(timings: &StartupTimings) -> String {
    format!(
        "\n[启动耗时]\nsettings_load_ms: {}\njournal_fold_ms: {}\nwindow_open_ms: {}\nfirst_probe_ms: {}\n",
        timings.settings_load_ms,
        timings.journal_fold_ms,
        timings.window_open_ms,
        timings.first_probe_ms,
    )
}

/// Records process start for the export's uptime line. Idempotent.
pub(crate) fn mark_process_start() {
    PROCESS_START.get_or_init(Instant::now);
}

/// Elapsed time since [`mark_process_start`].
pub(crate) fn process_uptime() -> Duration {
    PROCESS_START.get_or_init(Instant::now).elapsed()
}

/// Current resident bytes on macOS, read through the kernel's task-info API.
/// Other platforms report `None` rather than inventing a number.
#[cfg(target_os = "macos")]
pub(crate) fn current_rss_bytes() -> Option<u64> {
    #[repr(C)]
    struct TimeValue {
        seconds: i32,
        microseconds: i32,
    }
    #[repr(C)]
    struct TaskBasicInfo {
        virtual_size: u64,
        resident_size: u64,
        resident_size_max: u64,
        user_time: TimeValue,
        system_time: TimeValue,
        policy: i32,
        suspend_count: i32,
    }
    unsafe extern "C" {
        fn mach_task_self() -> u32;
        fn task_info(task: u32, flavor: i32, info: *mut std::ffi::c_void, count: *mut u32) -> i32;
    }
    let mut info = TaskBasicInfo {
        virtual_size: 0,
        resident_size: 0,
        resident_size_max: 0,
        user_time: TimeValue {
            seconds: 0,
            microseconds: 0,
        },
        system_time: TimeValue {
            seconds: 0,
            microseconds: 0,
        },
        policy: 0,
        suspend_count: 0,
    };
    let mut count = (std::mem::size_of::<TaskBasicInfo>() / std::mem::size_of::<u32>()) as u32;
    let result = unsafe {
        task_info(
            mach_task_self(),
            20,
            (&mut info as *mut TaskBasicInfo).cast(),
            &mut count,
        )
    };
    (result == 0).then_some(info.resident_size)
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn current_rss_bytes() -> Option<u64> {
    None
}

/// File-name prefix for an exported summary inside the data directory.
pub(crate) const EXPORT_FILE_PREFIX: &str = "olyvo-diagnostics-";

/// Shown to the user before export. Every entry is a fact the builder reads.
pub(crate) const INCLUDED_ITEMS: [&str; 7] = [
    "Olyvo 版本、操作系统与 CPU 架构",
    "rclone 状态与版本号",
    "已配置 remote 的数量与后端类型分布（不含名称）",
    "本地索引聚合统计：账号/条目/目录数量与扫描状态计数（零文件名与路径）",
    "传输日志聚合计数：运行状态、条目状态与错误/校验问题数量（零路径与项目名）",
    "关键阶段耗时：本次运行时长、索引最近一次扫描距今时间",
    "运行水位：RSS、目录缓存目录/条目数、缩略图张数/字节数、启动临时清理目录数/字节数（仅纯数字）",
];

/// Shown to the user before export — the hard exclusion list.
pub(crate) const EXCLUDED_ITEMS: [&str; 6] = [
    "任何文件名、文件夹名、云端路径或本地绝对路径",
    "remote 名称、账号邮箱或授权信息",
    "搜索历史、已保存智能视图标题或查询词",
    "工作区预设名称与其多标签目录路径",
    "token、client_secret、密码或 rclone 配置内容",
    "rclone stderr、原始命令行或进程环境",
];

/// Everything the renderer is allowed to see. No user-controlled string
/// reaches this struct except the two validated tokens.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Facts {
    app_version: String,
    os: &'static str,
    arch: &'static str,
    uptime: Duration,
    rclone_status: &'static str,
    rclone_version: Option<String>,
    configured_remotes: usize,
    /// `backend -> count`, sorted; `None` counts imported/unrecorded remotes.
    backends: BTreeMap<Option<String>, usize>,
    catalog: CatalogFact,
    journal: JournalFact,
    runtime: RuntimeStats,
    startup: StartupTimings,
    generated_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CatalogFact {
    /// No database file exists: the user never opted in.
    Absent,
    /// The database exists but read-only status failed; only the typed kind.
    Unreadable(&'static str),
    Status(CatalogStatus),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct JournalFact {
    /// No journal file exists yet.
    absent: bool,
    runs: usize,
    completed: usize,
    failed: usize,
    cancelled: usize,
    interrupted: usize,
    items: usize,
    copied: usize,
    skipped: usize,
    item_failed: usize,
    pending: usize,
    verification_issues: usize,
    ignored_events: usize,
}

/// Aggregate-only runtime counters. No field can carry a path, filename,
/// account, query or provider text.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct RuntimeStats {
    pub rss_bytes: Option<u64>,
    pub listing_directories: usize,
    pub listing_entries: usize,
    pub thumbnail_count: usize,
    pub thumbnail_bytes: u64,
    /// Startup `temp_hygiene` sweep: how many abandoned private temp
    /// directories were removed and how many bytes they held. The sweep hands
    /// over numbers only, so no path can reach this struct.
    pub temp_dirs_removed: usize,
    pub temp_bytes_freed: u64,
}

/// Builds the export text from a private data directory (if one exists) and the
/// already-known rclone/UI state. Never creates, migrates or repairs anything.
#[cfg(test)]
pub(crate) fn build_export(
    data_dir: Option<&Path>,
    rclone_status: &'static str,
    rclone_version: Option<&str>,
    configured_remotes: usize,
    uptime: Duration,
) -> String {
    build_export_with_runtime(
        data_dir,
        rclone_status,
        rclone_version,
        configured_remotes,
        uptime,
        RuntimeStats::default(),
    )
}

pub(crate) fn build_export_with_runtime(
    data_dir: Option<&Path>,
    rclone_status: &'static str,
    rclone_version: Option<&str>,
    configured_remotes: usize,
    uptime: Duration,
    runtime: RuntimeStats,
) -> String {
    let facts = Facts {
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        uptime,
        rclone_status,
        rclone_version: rclone_version.and_then(sanitize_version_token),
        configured_remotes,
        backends: data_dir.map(backend_distribution).unwrap_or_default(),
        catalog: data_dir.map(catalog_fact).unwrap_or(CatalogFact::Absent),
        journal: data_dir.map(journal_fact).unwrap_or(JournalFact {
            absent: true,
            ..JournalFact::default()
        }),
        runtime,
        startup: startup_timings(),
        generated_at: now_unix_secs(),
    };
    render(&facts)
}

/// Writes the summary as a new `0600` file in `data_dir`.
pub(crate) fn write_export(data_dir: &Path, text: &str) -> io::Result<PathBuf> {
    olyvo_journal::ensure_data_dir(data_dir)?;
    let mut attempt = 0_u32;
    loop {
        let candidate = data_dir.join(format!(
            "{EXPORT_FILE_PREFIX}{}-{attempt}.txt",
            now_unix_secs()
        ));
        match write_private_new(&candidate, text.as_bytes()) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                attempt = attempt.saturating_add(1);
                if attempt > 32 {
                    return Err(error);
                }
            }
            Err(error) => return Err(error),
        }
    }
}

/// The fixed display path shown in the UI; the real absolute path never leaves
/// the process.
pub(crate) const DATA_DIR_DISPLAY: &str = "~/Library/Application Support/Olyvo";

fn render(facts: &Facts) -> String {
    let mut out = String::new();
    out.push_str("Olyvo 诊断摘要（安全分享版）\n");
    out.push_str(&format!(
        "生成时间(UTC): {}\n",
        format_unix_utc(facts.generated_at)
    ));
    out.push_str("------------------------------------------------------------\n");

    out.push_str("[应用]\n");
    out.push_str(&format!("应用版本: {}\n", facts.app_version));
    out.push_str(&format!("运行平台: {} / {}\n", facts.os, facts.arch));
    out.push_str(&format!(
        "本次运行时长: {}\n",
        format_duration_compact(facts.uptime)
    ));

    out.push_str(&render_startup_timings(&facts.startup));
    out.push_str("\n[运行水位]\n");
    out.push_str(&format!(
        "RSS: {}\n",
        facts
            .runtime
            .rss_bytes
            .map_or_else(|| "不可用".to_owned(), |bytes| format!("{bytes} bytes"))
    ));
    out.push_str(&format!(
        "目录缓存: {} 个目录 · {} 个条目\n",
        facts.runtime.listing_directories, facts.runtime.listing_entries
    ));
    out.push_str(&format!(
        "缩略图缓存: {} 张 · {} bytes\n",
        facts.runtime.thumbnail_count, facts.runtime.thumbnail_bytes
    ));
    out.push_str(&format!(
        "启动临时清理: {} 个目录 · {} bytes\n",
        facts.runtime.temp_dirs_removed, facts.runtime.temp_bytes_freed
    ));

    out.push_str("\n[rclone]\n");
    out.push_str(&format!("状态: {}\n", facts.rclone_status));
    out.push_str(&format!(
        "版本: {}\n",
        facts
            .rclone_version
            .as_deref()
            .unwrap_or("未检测到/无法解析")
    ));
    // Closed vocabulary only ("内置" / "PATH" / "系统目录" / "未找到"); the
    // resolved absolute path must never reach the shareable export.
    out.push_str(&format!(
        "来源: {}\n",
        olyvo_rclone::resolve_rclone_executable().source.label()
    ));
    out.push_str(&format!(
        "最近取消回收: {}\n",
        crate::services::transfer_service::last_cancel_reap_ms()
            .map_or_else(|| "无记录".to_owned(), |ms| format!("{ms} ms"))
    ));
    out.push_str(&format!("已配置 remote: {}\n", facts.configured_remotes));
    out.push_str(&format!(
        "后端类型分布: {}\n",
        render_backends(&facts.backends)
    ));

    out.push_str("\n[本地索引]\n");
    match &facts.catalog {
        CatalogFact::Absent => {
            out.push_str("数据库: 不存在（从未启用本地索引）\n");
        }
        CatalogFact::Unreadable(kind) => {
            out.push_str(&format!("数据库: 存在但只读状态读取失败（{kind}）\n"));
        }
        CatalogFact::Status(status) => {
            out.push_str(&format!(
                "数据库大小: {}\n",
                format_bytes_iec(status.database_bytes)
            ));
            out.push_str(&format!(
                "总开关: {}\n",
                if status.indexing_enabled {
                    "已开启"
                } else {
                    "已关闭"
                }
            ));
            out.push_str(&format!(
                "账号: {}（已启用 {}）\n",
                status.accounts, status.enabled_accounts
            ));
            out.push_str(&format!(
                "条目: {} · 目录: {}\n",
                status.entries, status.dirs
            ));
            out.push_str(&format!(
                "扫描状态计数: never={} running={} complete={} partial={} cancelled={} error={}\n",
                status.status_counts.never,
                status.status_counts.running,
                status.status_counts.complete,
                status.status_counts.partial,
                status.status_counts.cancelled,
                status.status_counts.error
            ));
            out.push_str(&format!(
                "部分账号: {} · 过期账号: {}\n",
                status.partial_accounts, status.stale_accounts
            ));
            out.push_str(&format!(
                "最近一次扫描开始(UTC): {}\n",
                describe_timestamp(status.last_scan_started_at, facts.generated_at)
            ));
            out.push_str(&format!(
                "最近一次完整扫描(UTC): {}\n",
                describe_timestamp(status.last_scan_finished_at, facts.generated_at)
            ));
        }
    }

    out.push_str("\n[传输日志]\n");
    let journal = &facts.journal;
    if journal.absent {
        out.push_str("记录: 无（尚未发生本地记录的复制任务）\n");
    } else {
        out.push_str(&format!(
            "运行记录: {}（完成 {} · 失败 {} · 取消 {} · 中断 {}）\n",
            journal.runs, journal.completed, journal.failed, journal.cancelled, journal.interrupted
        ));
        out.push_str(&format!(
            "条目: {}（copied={} skipped={} failed={} pending={}）\n",
            journal.items, journal.copied, journal.skipped, journal.item_failed, journal.pending
        ));
        out.push_str(&format!(
            "校验问题: {} · 无法解析的事件: {}\n",
            journal.verification_issues, journal.ignored_events
        ));
    }

    out.push_str("\n[关键阶段耗时]\n");
    out.push_str(&format!(
        "应用启动至今: {}\n",
        format_duration_compact(facts.uptime)
    ));
    if let CatalogFact::Status(status) = &facts.catalog {
        out.push_str(&format!(
            "索引最近一次完整扫描距今: {}\n",
            match status.last_scan_finished_at {
                Some(at) if facts.generated_at >= at as u64 => {
                    format_duration_compact(Duration::from_secs(facts.generated_at - at as u64))
                }
                Some(_) => "时钟异常（时间戳在未来）".to_owned(),
                None => "尚无完整扫描".to_owned(),
            }
        ));
    }

    out.push_str("------------------------------------------------------------\n");
    out.push_str("不包含: 文件名、文件夹名、云端/本地路径、remote 名称、账号邮箱、搜索词、工作区预设名称与其目录路径、token、client_secret、rclone stderr 或配置内容。\n");
    out.push_str(&format!(
        "本机数据目录（仅显示固定占位路径）: {DATA_DIR_DISPLAY}\n"
    ));
    out
}

fn backend_distribution(data_dir: &Path) -> BTreeMap<Option<String>, usize> {
    let mut out: BTreeMap<Option<String>, usize> = BTreeMap::new();
    for meta in crate::infra::app_owned_meta::load_remotes_meta(data_dir).into_values() {
        // `load_remotes_meta` already rejects anything outside
        // `[a-z0-9_-]`; re-check so a future caller cannot widen the grammar.
        if meta
            .backend
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
        {
            *out.entry(Some(meta.backend)).or_default() += 1;
        } else {
            *out.entry(None).or_default() += 1;
        }
    }
    out
}

fn catalog_fact(data_dir: &Path) -> CatalogFact {
    match olyvo_catalog::Catalog::read_status(data_dir) {
        Ok(status) => CatalogFact::Status(status),
        Err(error) => match error.kind() {
            olyvo_catalog::CatalogErrorKind::Missing => CatalogFact::Absent,
            kind => CatalogFact::Unreadable(kind_token(kind)),
        },
    }
}

/// Stable enum tokens only — never the error's `Display` text.
fn kind_token(kind: olyvo_catalog::CatalogErrorKind) -> &'static str {
    use olyvo_catalog::CatalogErrorKind as K;
    match kind {
        K::Missing => "missing",
        K::Io => "io",
        K::Permission => "permission",
        K::Database => "database",
        K::Schema => "schema",
        K::UnsupportedVersion => "unsupported_version",
        K::AccountNotFound => "account_not_found",
        K::InvalidAccount => "invalid_account",
        K::NotOptedIn => "not_opted_in",
        K::Cancelled => "cancelled",
        K::Auth => "auth",
        K::Quota => "quota",
        K::Network => "network",
        K::NotFound => "not_found",
        K::InvalidResponse => "invalid_response",
        K::InvalidEntry => "invalid_entry",
        K::Limit => "limit",
        K::SourcePartial => "partial_source",
        K::ClearFailed => "clear_failed",
        K::ScanRunning => "scan_running",
    }
}

fn journal_fact(data_dir: &Path) -> JournalFact {
    let path = data_dir.join(JOURNAL_FILE_NAME);
    if !path.try_exists().unwrap_or(false) {
        return JournalFact {
            absent: true,
            ..JournalFact::default()
        };
    }
    let journal = TransferJournal::new(path);
    let (records, load_stats) = match journal.records() {
        Ok(loaded) => loaded,
        Err(_) => {
            // An unreadable journal is reported as present-but-countless rather
            // than as "no runs"; the error text itself is never included.
            return JournalFact {
                absent: false,
                ..JournalFact::default()
            };
        }
    };
    // Folding already drops runs that do not replay; count what is left.
    let mut fact = JournalFact {
        absent: false,
        ignored_events: load_stats.skipped_lines + load_stats.unknown_events,
        runs: records.len(),
        ..JournalFact::default()
    };
    for record in &records {
        match record.state {
            CopyRecordState::Completed => fact.completed += 1,
            CopyRecordState::Failed => fact.failed += 1,
            CopyRecordState::Cancelled => fact.cancelled += 1,
            CopyRecordState::Interrupted => fact.interrupted += 1,
        }
        let (copied, skipped, failed, pending) = record.counts();
        fact.items += record.items.len();
        fact.copied += copied;
        fact.skipped += skipped;
        fact.item_failed += failed;
        fact.pending += pending;
        fact.verification_issues += record.verification_issues.len();
    }
    fact
}

fn render_backends(backends: &BTreeMap<Option<String>, usize>) -> String {
    if backends.is_empty() {
        return "未记录（无应用配置 remote 元数据）".to_owned();
    }
    let mut parts = Vec::with_capacity(backends.len());
    for (backend, count) in backends {
        let label = backend.as_deref().unwrap_or("导入/未探测");
        parts.push(format!("{label}={count}"));
    }
    parts.join(", ")
}

/// Accepts `v1.76.0`, `v1.76`, `1.76.0-DEV` — and nothing else. Anything that
/// does not look like a version is reported as unparseable instead of echoed.
fn sanitize_version_token(raw: &str) -> Option<String> {
    // The store keeps `rclone version`'s first line ("rclone v1.76.0"), so pick
    // the first version-shaped token instead of rejecting the whole line. The
    // emitted string is rebuilt from digits and dots only, so surrounding text
    // can never leak into the export.
    let candidate = raw
        .split_whitespace()
        .find(|token| {
            let body = token.strip_prefix('v').unwrap_or(token);
            body.chars()
                .next()
                .is_some_and(|first| first.is_ascii_digit())
        })
        .unwrap_or("");
    let token = candidate.strip_prefix('v').unwrap_or(candidate);
    let (core, suffix) = match token.split_once('-') {
        Some((core, suffix)) => (core, Some(suffix)),
        None => (token, None),
    };
    if suffix.is_some_and(|suffix| {
        suffix.is_empty()
            || !suffix
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_'))
    }) {
        return None;
    }
    let parts: Vec<&str> = core.split('.').collect();
    if !(2..=3).contains(&parts.len()) {
        return None;
    }
    if !parts
        .iter()
        .all(|part| !part.is_empty() && part.len() <= 4 && part.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    Some(match suffix {
        Some(suffix) => format!("v{core}-{suffix}"),
        None => format!("v{core}"),
    })
}

fn describe_timestamp(at: Option<i64>, now: u64) -> String {
    match at {
        None => "无".to_owned(),
        Some(at) if at < 0 => "无".to_owned(),
        Some(at) => {
            let at = at as u64;
            if at > now {
                "时钟异常（时间戳在未来）".to_owned()
            } else {
                format!(
                    "{}（距今 {}）",
                    format_unix_utc(at),
                    format_duration_compact(Duration::from_secs(now - at))
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    // Explicit imports only: a glob import would shadow `#[test]` with GPUI's
    // re-exported test macro.
    use super::{
        EXPORT_FILE_PREFIX, RuntimeStats, StartupTimings, build_export, build_export_with_runtime,
        current_rss_bytes, render_startup_timings, sanitize_version_token, write_export,
    };
    use olyvo_domain::{
        CloudPath, CopyItemStatus, JournalEvent, JournalItem, TransferState, format_bytes_iec,
        format_unix_utc,
    };
    use olyvo_journal::TransferJournal;
    use std::{
        fs,
        path::{Path, PathBuf},
        time::Duration,
    };

    const FILE_SENTINEL: &str = "LEAK-FILE-SENTINEL";
    const PATH_SENTINEL: &str = "LEAK-PATH-SENTINEL";
    // Lowercase so it also passes `remotes_meta.json`'s app-owned name grammar;
    // the export must still never print it.
    const REMOTE_SENTINEL: &str = "leak_remote_sentinel";
    const QUERY_SENTINEL: &str = "LEAK-QUERY-SENTINEL";
    const SAVED_TITLE_SENTINEL: &str = "LEAK-SAVED-TITLE-SENTINEL";
    const SAVED_QUERY_SENTINEL: &str = "LEAK-SAVED-QUERY-SENTINEL";
    const WORKSPACE_NAME_SENTINEL: &str = "LEAK-WORKSPACE-NAME-SENTINEL";
    const WORKSPACE_PATH_SENTINEL: &str = "LEAK-WORKSPACE-PATH-SENTINEL";
    const TOKEN_SENTINEL: &str = "LEAK-TOKEN-SENTINEL";
    const SECRET_SENTINEL: &str = "LEAK-CLIENT-SECRET-SENTINEL";
    const STDERR_SENTINEL: &str = "LEAK-STDERR-SENTINEL";
    const EMAIL_SENTINEL: &str = "leak@example.invalid";
    const USER_PATH_SENTINEL: &str = "/Users/leak-user/private";

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir()
                .join(format!("olyvo-diagnostics-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("temp dir");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn startup_timing_section_contains_only_fixed_numeric_labels() {
        let section = render_startup_timings(&StartupTimings {
            settings_load_ms: 7,
            journal_fold_ms: 3,
            window_open_ms: 19,
            first_probe_ms: 23,
        });
        assert!(section.contains("[启动耗时]"));
        for (label, value) in [
            ("settings_load_ms", 7),
            ("journal_fold_ms", 3),
            ("window_open_ms", 19),
            ("first_probe_ms", 23),
        ] {
            let line = format!("{label}: {value}");
            assert!(section.lines().any(|candidate| candidate == line));
        }
        for sentinel in [
            FILE_SENTINEL,
            PATH_SENTINEL,
            REMOTE_SENTINEL,
            QUERY_SENTINEL,
            SAVED_TITLE_SENTINEL,
            SAVED_QUERY_SENTINEL,
            WORKSPACE_NAME_SENTINEL,
            WORKSPACE_PATH_SENTINEL,
            TOKEN_SENTINEL,
            SECRET_SENTINEL,
            STDERR_SENTINEL,
            EMAIL_SENTINEL,
            USER_PATH_SENTINEL,
        ] {
            assert!(
                !section.contains(sentinel),
                "startup timings leaked {sentinel}"
            );
        }
    }

    #[test]
    fn sentinel_strings_never_reach_the_export() {
        let dir = TempDir::new("sentinels");

        // 1. A private remote-meta file whose keys are remote names.
        let meta =
            format!(r#"{{"{REMOTE_SENTINEL}":{{"backend":"webdav","label":"{EMAIL_SENTINEL}"}}}}"#);
        fs::write(dir.path().join("remotes_meta.json"), meta).expect("meta");

        // 1b. An explicitly saved search with sensitive title/query sentinels.
        let mut saved = crate::infra::saved_searches::SavedSearchStore::load(dir.path());
        saved
            .add(SAVED_TITLE_SENTINEL, SAVED_QUERY_SENTINEL)
            .expect("save sentinel search");
        assert!(dir.path().join("saved_searches.json").exists());

        // 1c. An explicitly saved workspace preset whose name and multi-tab
        //     directories are sentinels. Written through the production path.
        let mut workspaces = crate::infra::workspaces::WorkspaceStore::load(dir.path());
        workspaces
            .add(
                WORKSPACE_NAME_SENTINEL,
                crate::session::PaneLayout::TwoPane,
                &[
                    crate::infra::settings::TabSnapshot::from_browse(
                        &CloudPath::parse(&format!("{REMOTE_SENTINEL}:{WORKSPACE_PATH_SENTINEL}"))
                            .expect("workspace path"),
                    ),
                    crate::infra::settings::TabSnapshot::from_browse(
                        &CloudPath::parse(&format!("{REMOTE_SENTINEL}:{FILE_SENTINEL}"))
                            .expect("workspace path"),
                    ),
                ],
                1,
            )
            .expect("save sentinel workspace");
        let stored = fs::read_to_string(
            dir.path()
                .join(crate::infra::workspaces::WORKSPACES_FILE_NAME),
        )
        .expect("workspaces file");
        // The fixture is real: the sentinels are on disk, so the assertions
        // below can only pass because the export never reads that file.
        assert!(stored.contains(WORKSPACE_NAME_SENTINEL), "{stored}");
        assert!(stored.contains(WORKSPACE_PATH_SENTINEL), "{stored}");

        // 2. A real catalog containing a sentinel account and a sentinel path.
        {
            let mut catalog = olyvo_catalog::Catalog::open(dir.path()).expect("open catalog");
            catalog.set_indexing_enabled(true).expect("enable");
            catalog
                .register_account(REMOTE_SENTINEL)
                .expect("register account");
            catalog
                .set_account_enabled(REMOTE_SENTINEL, true)
                .expect("enable account");
        }

        // 3. A journal run whose remotes, item names and verification text all
        //    carry sentinels (including a token and a local user path).
        let journal = TransferJournal::new(dir.path().join(olyvo_journal::JOURNAL_FILE_NAME));
        let source = CloudPath::parse(&format!("{REMOTE_SENTINEL} drive:{PATH_SENTINEL}")).unwrap();
        let destination = CloudPath::parse("backup:inbox").unwrap();
        let items = vec![(format!("{FILE_SENTINEL}.txt"), false)];
        journal
            .append(&JournalEvent::started(
                format!("run-{TOKEN_SENTINEL}"),
                1_700_000_000,
                &source,
                &destination,
                &items,
            ))
            .expect("append started");
        journal
            .append(&JournalEvent::Finished {
                id: format!("run-{TOKEN_SENTINEL}"),
                at: 1_700_000_010,
                state: TransferState::Failed,
                items: vec![JournalItem {
                    name: format!("{FILE_SENTINEL}.txt"),
                    is_dir: false,
                    status: CopyItemStatus::Failed,
                }],
                verification_issues: vec![format!(
                    "{SECRET_SENTINEL} {STDERR_SENTINEL} {USER_PATH_SENTINEL}"
                )],
            })
            .expect("append finished");

        let export = build_export(
            Some(dir.path()),
            "已连接",
            Some(&format!("v1.76.0-{STDERR_SENTINEL} {QUERY_SENTINEL}")),
            1,
            Duration::from_secs(90),
        );

        for sentinel in [
            FILE_SENTINEL,
            PATH_SENTINEL,
            REMOTE_SENTINEL,
            QUERY_SENTINEL,
            SAVED_TITLE_SENTINEL,
            SAVED_QUERY_SENTINEL,
            WORKSPACE_NAME_SENTINEL,
            WORKSPACE_PATH_SENTINEL,
            TOKEN_SENTINEL,
            SECRET_SENTINEL,
            STDERR_SENTINEL,
            EMAIL_SENTINEL,
            USER_PATH_SENTINEL,
            "/Users/",
        ] {
            assert!(
                !export.contains(sentinel),
                "{sentinel:?} leaked into the diagnostics export:\n{export}"
            );
        }

        // Aggregate facts still show up: one run, one failed item, one issue.
        assert!(export.contains("运行记录: 1"), "{export}");
        assert!(export.contains("失败 1"), "{export}");
        assert!(export.contains("校验问题: 1"), "{export}");
        assert!(export.contains("已配置 remote: 1"), "{export}");
        assert!(export.contains("webdav=1"), "{export}");
        assert!(export.contains("条目: 0"), "{export}");
    }

    #[test]
    fn export_file_is_private_and_never_overwrites() {
        let dir = TempDir::new("export-file");
        let first = write_export(dir.path(), "first").expect("write export");
        let name = first.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with(EXPORT_FILE_PREFIX), "{name}");
        assert_eq!(fs::read_to_string(&first).unwrap(), "first");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(&first).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
            let dir_mode = fs::metadata(dir.path()).unwrap().permissions().mode();
            assert_eq!(dir_mode & 0o777, 0o700);
        }
        let second = write_export(dir.path(), "second").expect("second export");
        assert_ne!(first, second);
        assert_eq!(fs::read_to_string(&first).unwrap(), "first");
        assert_eq!(fs::read_to_string(&second).unwrap(), "second");
    }

    #[test]
    fn missing_data_dir_reports_absent_sources_without_creating_anything() {
        let dir = TempDir::new("absent");
        let nested = dir.path().join("never-created");
        let export = build_export(None, "未检测到 rclone", None, 0, Duration::ZERO);
        assert!(export.contains("数据库: 不存在"), "{export}");
        assert!(export.contains("记录: 无"), "{export}");
        assert!(export.contains("版本: 未检测到/无法解析"), "{export}");
        // `build_export` is read-only.
        assert!(!nested.exists());
        let export = build_export(Some(&nested), "尚未配置云盘", None, 0, Duration::ZERO);
        assert!(!nested.exists());
        assert!(export.contains("数据库: 不存在"), "{export}");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_rss_uses_the_real_task_info_symbol() {
        assert!(current_rss_bytes().is_some_and(|bytes| bytes > 0));
    }

    #[test]
    fn runtime_watermarks_are_numeric_and_cannot_carry_sentinels() {
        let runtime = RuntimeStats {
            rss_bytes: Some(123_456),
            listing_directories: 7,
            listing_entries: 8_910,
            thumbnail_count: 11,
            thumbnail_bytes: 12_345,
            temp_dirs_removed: 3,
            temp_bytes_freed: 4_096,
        };
        let export =
            build_export_with_runtime(None, "已就绪", Some("v1.76.0"), 0, Duration::ZERO, runtime);
        assert!(export.contains("RSS: 123456 bytes"), "{export}");
        assert!(
            export.contains("目录缓存: 7 个目录 · 8910 个条目"),
            "{export}"
        );
        assert!(
            export.contains("缩略图缓存: 11 张 · 12345 bytes"),
            "{export}"
        );
        assert!(
            export.contains("启动临时清理: 3 个目录 · 4096 bytes"),
            "{export}"
        );
        for sentinel in [
            FILE_SENTINEL,
            PATH_SENTINEL,
            REMOTE_SENTINEL,
            USER_PATH_SENTINEL,
        ] {
            assert!(!export.contains(sentinel), "{sentinel} leaked");
        }
    }

    #[test]
    fn temp_hygiene_watermarks_are_numbers_and_never_a_path() {
        let runtime = RuntimeStats {
            temp_dirs_removed: 12,
            temp_bytes_freed: 9_876_543,
            ..RuntimeStats::default()
        };
        let export =
            build_export_with_runtime(None, "已就绪", Some("v1.76.0"), 0, Duration::ZERO, runtime);
        let line = export
            .lines()
            .find(|line| line.starts_with("启动临时清理: "))
            .expect("the export must report the startup temp sweep");
        // The whole line is fixed labels plus two numbers: no name, no path.
        assert_eq!(line, "启动临时清理: 12 个目录 · 9876543 bytes");
        for sentinel in [
            PATH_SENTINEL,
            USER_PATH_SENTINEL,
            FILE_SENTINEL,
            "/tmp/",
            "/var/folders/",
            "/private/var/",
        ] {
            assert!(
                !export.contains(sentinel),
                "{sentinel:?} leaked into the diagnostics export:\n{export}"
            );
        }
    }

    #[test]
    fn cancel_reap_line_is_present_and_never_a_path() {
        let export = build_export(None, "已就绪", Some("v1.76.0"), 0, Duration::ZERO);
        let line = export
            .lines()
            .find(|line| line.starts_with("最近取消回收: "))
            .expect("the export must report the latest cancel latency");
        let value = line.trim_start_matches("最近取消回收: ");
        assert!(
            value == "无记录" || value.ends_with(" ms"),
            "unexpected cancel latency label: {value:?}"
        );
        assert!(!value.contains('/'), "no path may appear here");
    }

    #[test]
    fn rclone_source_line_is_a_closed_label_without_paths() {
        let export = build_export(None, "已就绪", Some("v1.76.0"), 0, Duration::ZERO);
        let line = export
            .lines()
            .find(|line| line.starts_with("来源: "))
            .expect("the export must show where rclone came from");
        let label = line.trim_start_matches("来源: ");
        assert!(
            matches!(label, "内置" | "PATH" | "系统目录" | "未找到"),
            "unexpected rclone source label: {label:?}"
        );
        assert!(!export.contains("/opt/homebrew"), "no install paths");
        assert!(!export.contains("/usr/local/bin"), "no install paths");
    }

    #[test]
    fn version_tokens_are_validated_before_they_are_echoed() {
        assert_eq!(
            sanitize_version_token("v1.76.0"),
            Some("v1.76.0".to_owned())
        );
        assert_eq!(sanitize_version_token("1.76"), Some("v1.76".to_owned()));
        assert_eq!(
            sanitize_version_token("v1.65.2-DEV"),
            Some("v1.65.2-DEV".to_owned())
        );
        // A full `rclone version` line is the real caller input.
        assert_eq!(
            sanitize_version_token("rclone v1.76.0"),
            Some("v1.76.0".to_owned())
        );
        // Hostile surroundings are dropped: only a rebuilt version token is kept.
        for (hostile, expected) in [
            ("v1.76.0 see /Users/secret", Some("v1.76.0")),
            ("v1.76.0\nSECOND-LINE", Some("v1.76.0")),
            ("v1.76.0-", None),
            ("v1.76.0-<script>", None),
            ("v1.76.0.5.6", None),
            ("no version here", None),
        ] {
            assert_eq!(
                sanitize_version_token(hostile).as_deref(),
                expected,
                "{hostile:?}"
            );
        }
        for hostile in ["v1.76.0 see /Users/secret", "v1.76.0\nSECOND-LINE"] {
            let token = sanitize_version_token(hostile).expect("a version token");
            assert!(!token.contains("/Users"), "{token}");
            assert!(!token.contains("SECOND"), "{token}");
        }
    }

    #[test]
    fn formatting_helpers_are_stable() {
        assert_eq!(format_unix_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_unix_utc(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(format_bytes_iec(512), "512 B");
        assert_eq!(format_bytes_iec(2048), "2.0 KiB");
        assert_eq!(format_bytes_iec(5 * 1024 * 1024), "5.0 MiB");
    }
}
