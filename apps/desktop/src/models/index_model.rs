//! Presentation-side index model.
//!
//! These types carry aggregate counts, account display names and enum tokens
//! only — never an indexed filename, a remote path or a search query. They are
//! safe to keep in the session state and safe to include in a diagnostic log;
//! the app writes no such log.
//!
//! The reducer and the background service share the model so a snapshot coming
//! from the worker is applied without reinterpreting it in the view.

use olyvo_catalog::{AccountStatus, CatalogErrorKind, STALE_ACCOUNT_AGE_SECS, ScanStatus};
use olyvo_domain::format_bytes_human;
use std::fmt;

/// Days shown in the stale-index warning. Derived from the catalog's real
/// staleness threshold so the copy can never drift from the query behavior.
pub const STALE_WARNING_DAYS: i64 = STALE_ACCOUNT_AGE_SECS / (24 * 60 * 60);

/// Why a local index operation failed. Messages are actionable and contain no
/// provider output, filename, path or query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexFailure {
    NoDataDir,
    NotOptedIn,
    Cancelled,
    ScanRunning,
    Missing,
    Permission,
    Database,
    Schema,
    UnsupportedVersion,
    AccountNotFound,
    InvalidAccount,
    Network,
    Auth,
    Quota,
    NotFound,
    InvalidResponse,
    Limit,
    ClearFailed,
    Io,
    /// Usable rows were indexed, then a subtree could not be listed.
    SourcePartial,
}

impl IndexFailure {
    pub fn from_kind(kind: CatalogErrorKind) -> Self {
        match kind {
            CatalogErrorKind::Missing => Self::Missing,
            CatalogErrorKind::Io => Self::Io,
            CatalogErrorKind::Permission => Self::Permission,
            CatalogErrorKind::Database => Self::Database,
            CatalogErrorKind::Schema => Self::Schema,
            CatalogErrorKind::UnsupportedVersion => Self::UnsupportedVersion,
            CatalogErrorKind::AccountNotFound => Self::AccountNotFound,
            CatalogErrorKind::InvalidAccount => Self::InvalidAccount,
            CatalogErrorKind::NotOptedIn => Self::NotOptedIn,
            CatalogErrorKind::Cancelled => Self::Cancelled,
            CatalogErrorKind::ScanRunning => Self::ScanRunning,
            CatalogErrorKind::Auth => Self::Auth,
            CatalogErrorKind::Quota => Self::Quota,
            CatalogErrorKind::Network => Self::Network,
            CatalogErrorKind::NotFound => Self::NotFound,
            CatalogErrorKind::InvalidResponse | CatalogErrorKind::InvalidEntry => {
                Self::InvalidResponse
            }
            CatalogErrorKind::Limit => Self::Limit,
            CatalogErrorKind::ClearFailed => Self::ClearFailed,
            CatalogErrorKind::SourcePartial => Self::SourcePartial,
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            Self::NoDataDir => "无法确定 Olyvo 数据目录（请检查 HOME 环境变量），本地索引不可用。",
            Self::NotOptedIn => "本地索引未启用，或这个账号尚未同意建立索引。",
            Self::Cancelled => "操作已取消；已写入的索引内容保持不变。",
            Self::ScanRunning => "索引扫描正在进行；请等待扫描完成后再整理索引库。",
            Self::Missing => "本地索引尚未建立。",
            Self::Permission => "无法访问本地索引目录，请检查数据目录权限后重试。",
            Self::Database => "本地索引数据库出错；可以清除索引后重新建立。",
            Self::Schema => "本地索引结构不符合预期；清除索引后会重新建立。",
            Self::UnsupportedVersion => {
                "本地索引由更新版本的 Olyvo 创建；请升级 Olyvo，不要降级使用。"
            }
            Self::AccountNotFound => "这个账号尚未登记到本地索引。",
            Self::InvalidAccount => "账号名称无法用于本地索引。",
            Self::Network => "无法访问云盘，请检查网络连接与账号授权后重试。",
            Self::Auth => "云盘账号授权可能已失效，请在 rclone 中重新授权后重试。",
            Self::Quota => "云盘配额或频率限制已触发，请稍后重试。",
            Self::NotFound => "云盘位置不存在或已被移除。",
            Self::InvalidResponse => "云盘返回了无法识别的数据；没有写入任何索引内容。",
            Self::Limit => "已达到索引上限，索引是部分结果。",
            Self::ClearFailed => {
                "有索引文件未能删除，数据可能仍然存在。请关闭其他 Olyvo 窗口并检查目录权限后重试。"
            }
            Self::Io => "本地索引读取或写入失败，请检查磁盘空间与目录权限。",
            Self::SourcePartial => {
                "部分目录无法读取（例如受保护的保险箱文件夹）；已读取的文件已保留，索引为部分完成。"
            }
        }
    }
}

impl fmt::Display for IndexFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.message())
    }
}

/// Scan-specific failure text. A scan flushes every 1000 rows and keeps them
/// when it fails, so a parse error must never reuse the generic "nothing was
/// written" wording used for commands. Other provider/credential failures keep
/// their existing accurate message.
fn scan_failure_message(failure: IndexFailure) -> &'static str {
    match failure {
        IndexFailure::InvalidResponse => "扫描中断；已写入的部分索引仍保留，可重新索引。",
        other => other.message(),
    }
}

/// Which index operation failed, so the view can prefix an actionable message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexAction {
    ToggleIndexing,
    ToggleAccount,
    Scan,
    Clear,
    Compact,
}

impl IndexAction {
    pub fn message(self, failure: IndexFailure) -> String {
        let prefix = match self {
            Self::ToggleIndexing => "无法更改索引开关",
            Self::ToggleAccount => "无法更改账号的索引设置",
            Self::Scan => "无法继续建立索引",
            Self::Clear => "无法清除本地索引",
            Self::Compact => "无法整理并压缩本地索引",
        };
        format!("{prefix}：{}", failure.message())
    }
}

/// Maps the redacted `accounts.scan_error` token persisted by the catalog to an
/// actionable failure. Unknown tokens stay `None` rather than inventing a
/// reason: after a restart such an account may show only "出错" until it is
/// rescanned.
pub fn scan_error_from_token(token: &str) -> Option<IndexFailure> {
    Some(match token {
        "auth" => IndexFailure::Auth,
        "quota" => IndexFailure::Quota,
        "network" => IndexFailure::Network,
        "not_found" => IndexFailure::NotFound,
        "invalid_response" => IndexFailure::InvalidResponse,
        "cancelled" => IndexFailure::Cancelled,
        _ => return None,
    })
}

/// One account row shown by Home and the accounts page. The remote name is the
/// same display value the sidebar already shows; no token or e-mail is stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexAccount {
    pub remote: String,
    pub enabled: bool,
    pub status: AccountStatus,
    pub entry_count: u64,
    pub stale: bool,
    /// Last successful scan completion, used by optional idle refresh.
    pub last_scan_finished_at: Option<i64>,
    /// Last persisted scan failure token, mapped to an actionable reason.
    pub scan_error: Option<IndexFailure>,
}

impl IndexAccount {
    pub fn status_label(&self) -> &'static str {
        match self.status {
            AccountStatus::Never => "未索引",
            AccountStatus::Running => "索引中",
            AccountStatus::Complete if self.stale => "快照过期",
            AccountStatus::Complete => "完整",
            AccountStatus::Partial => "部分",
            AccountStatus::Cancelled => "已取消",
            AccountStatus::Error => "出错",
        }
    }

    /// One status line for the account card. A persisted scan failure is
    /// appended when the catalog stored a known reason; an unknown token stays
    /// a bare "出错" rather than inventing one. `status_label` already marks a
    /// stale complete account as "快照过期", so the suffix is only added for
    /// other statuses.
    pub fn detail_label(&self) -> String {
        if !self.enabled && self.status == AccountStatus::Never {
            return "未纳入索引".to_owned();
        }
        let stale = if self.stale && self.status != AccountStatus::Complete {
            " · 已过时"
        } else {
            ""
        };
        let error = self
            .scan_error
            .map(|failure| format!(" · {}", scan_failure_message(failure)))
            .unwrap_or_default();
        format!(
            "{} · {} 个文件{}{}",
            self.status_label(),
            self.entry_count,
            stale,
            error
        )
    }
}

/// Aggregate index state. `available` means the database exists; it does not
/// imply that indexing is on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IndexSnapshot {
    pub available: bool,
    pub enabled: bool,
    pub entries: u64,
    pub accounts: Vec<IndexAccount>,
}

impl IndexSnapshot {
    pub fn account(&self, remote: &str) -> Option<&IndexAccount> {
        self.accounts
            .iter()
            .find(|account| account.remote == remote)
    }

    /// Account row for display; remotes known from a probe but not yet
    /// registered in the index appear as `never` without writing anything.
    pub fn account_or_default(&self, remote: &str) -> IndexAccount {
        self.account(remote)
            .cloned()
            .unwrap_or_else(|| IndexAccount {
                remote: remote.to_owned(),
                enabled: false,
                status: AccountStatus::Never,
                entry_count: 0,
                stale: false,
                last_scan_finished_at: None,
                scan_error: None,
            })
    }

    pub fn enabled_accounts(&self) -> impl Iterator<Item = &IndexAccount> {
        self.accounts.iter().filter(|account| account.enabled)
    }

    /// True only when indexing is on and an opted-in account with indexed
    /// rows is stale. Disabled accounts are excluded from scans, so they can
    /// never keep the warning lit.
    pub fn any_stale(&self) -> bool {
        self.enabled
            && self
                .enabled_accounts()
                .any(|account| account.entry_count > 0 && account.stale)
    }

    pub fn enabled_count(&self) -> usize {
        self.enabled_accounts().count()
    }
}

/// Enabled/disabled state for the indexing page controls, derived purely
/// from the snapshot and live flags so the matrix is unit-tested.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexControls {
    pub can_scan: bool,
    pub can_compact: bool,
    pub can_ask_clear: bool,
    pub can_toggle_accounts: bool,
    pub auto_refresh_editable: bool,
    pub show_clear_confirmation: bool,
}

pub fn index_controls(
    snapshot: &IndexSnapshot,
    scanning: bool,
    compacting: bool,
    confirming_clear: bool,
) -> IndexControls {
    IndexControls {
        can_scan: snapshot.enabled
            && snapshot.enabled_count() > 0
            && !scanning
            && !compacting
            && !confirming_clear,
        can_compact: snapshot.available && !scanning && !compacting && !confirming_clear,
        can_ask_clear: !compacting && !confirming_clear,
        can_toggle_accounts: snapshot.enabled && !scanning,
        auto_refresh_editable: snapshot.enabled,
        show_clear_confirmation: confirming_clear && !compacting,
    }
}

/// Why the per-account index switches are currently disabled, if they are.
/// Shown inline above the account list so a disabled switch has a visible
/// reason instead of silently ignoring clicks.
pub fn toggle_disabled_reason(snapshot_enabled: bool, scanning: bool) -> Option<&'static str> {
    if !snapshot_enabled {
        Some("总开关已关闭；开启索引后可单独切换各云盘的索引开关。")
    } else if scanning {
        Some("扫描进行中；扫描结束后可切换各云盘的索引开关。")
    } else {
        None
    }
}

/// Non-contradictory status summary for the indexing panel. When the master
/// switch is off it states that the retained index is no longer updated and
/// that the refresh interval only takes effect once indexing is enabled.
pub fn index_summary_text(
    snapshot: &IndexSnapshot,
    phase: IndexPhase,
    auto_refresh_off: bool,
    auto_refresh_label: &str,
) -> String {
    let auto_refresh = if !snapshot.enabled {
        if auto_refresh_off {
            "定时刷新：关闭".to_owned()
        } else {
            format!("定时刷新：开启索引后生效（{auto_refresh_label}）")
        }
    } else {
        format!("定时刷新：{auto_refresh_label}")
    };
    if !snapshot.enabled {
        return format!(
            "索引已关闭（已收录 {} 个文件，停止更新）· {auto_refresh}",
            snapshot.entries
        );
    }
    if snapshot.enabled_count() == 0 {
        return format!("索引已开启 · 尚未纳入任何云盘 · {auto_refresh}");
    }
    format!(
        "当前状态：{} · 已收录 {} 个文件 · {} 个云盘已开启索引 · {auto_refresh}",
        phase.label(),
        snapshot.entries,
        snapshot.enabled_count()
    )
}

/// Stale-index alert body. The day count follows the catalog threshold and the
/// suggested action matches the real button label; when scanning is currently
/// available it points at that button, otherwise it explains why it is blocked.
pub fn stale_alert_text(can_scan: bool) -> String {
    if can_scan {
        format!(
            "部分已纳入索引的云盘超过 {STALE_WARNING_DAYS} 天未完整更新，建议点击「立即扫描已启用账号」刷新快照。"
        )
    } else {
        format!(
            "部分已纳入索引的云盘超过 {STALE_WARNING_DAYS} 天未完整更新；请先完成当前操作或取消确认，再点击「立即扫描已启用账号」刷新快照。"
        )
    }
}

/// Accessible name for one account's index switch.
pub fn account_switch_accessibility_label(display_name: &str) -> String {
    format!("索引云盘：{display_name}")
}

/// Global index phase shown in the toolbar/Home.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexPhase {
    Never,
    Off,
    Running,
    Complete,
    Partial,
    Error,
}

impl IndexPhase {
    pub fn label(self) -> &'static str {
        match self {
            Self::Never => "从未索引",
            Self::Off => "索引已关闭",
            Self::Running => "正在索引",
            Self::Complete => "索引完整",
            Self::Partial => "索引部分完成",
            Self::Error => "索引出错",
        }
    }
}

/// Derives the global phase from the persisted snapshot plus the live scan
/// flag. Pure so the presentation rules are unit-tested without a window.
pub fn index_phase(snapshot: &IndexSnapshot, scanning: bool) -> IndexPhase {
    if scanning {
        return IndexPhase::Running;
    }
    if !snapshot.available {
        return IndexPhase::Never;
    }
    if !snapshot.enabled {
        return IndexPhase::Off;
    }
    let enabled: Vec<&IndexAccount> = snapshot.enabled_accounts().collect();
    if enabled.is_empty() {
        return IndexPhase::Never;
    }
    if enabled
        .iter()
        .any(|account| account.status == AccountStatus::Error)
    {
        return IndexPhase::Error;
    }
    if enabled
        .iter()
        .all(|account| account.status == AccountStatus::Complete)
    {
        return IndexPhase::Complete;
    }
    if enabled
        .iter()
        .all(|account| account.status == AccountStatus::Never)
    {
        return IndexPhase::Never;
    }
    IndexPhase::Partial
}

/// One live scan attempt as reported by the worker. Counts only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexScan {
    pub remote: String,
    pub entries: u64,
}

/// Outcome of one account scan, kept for the Home status line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScanOutcome {
    pub status: ScanStatus,
    pub entries: u64,
    pub limit_hit: bool,
    /// Why the scan ended as cancelled/error, when the source or database gave
    /// a typed reason. Counts and enum tokens only.
    pub failure: Option<IndexFailure>,
}

impl ScanOutcome {
    pub fn label(self) -> &'static str {
        match self.status {
            ScanStatus::Complete => "完整",
            ScanStatus::Partial if self.limit_hit => "部分完成（达到上限）",
            ScanStatus::Partial => "部分完成（部分目录无法读取）",
            ScanStatus::Cancelled => "已取消",
            ScanStatus::Error => "出错",
        }
    }

    pub fn is_complete(self) -> bool {
        self.status == ScanStatus::Complete
    }

    /// Actionable reason for a non-complete outcome, if one was reported.
    /// Shared with the account card so both surfaces describe a scan failure
    /// identically.
    pub fn failure_message(self) -> Option<&'static str> {
        self.failure.map(scan_failure_message)
    }
}

/// Counts and byte sizes from one user-requested catalog maintenance pass.
/// Contains no account name, filename, path or query and is safe to log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexMaintenanceReport {
    pub pruned_accounts: usize,
    pub before_bytes: u64,
    pub after_bytes: u64,
}

impl IndexMaintenanceReport {
    pub fn toast_text(self) -> String {
        let freed = self.before_bytes.saturating_sub(self.after_bytes);
        let mut text = format!(
            "索引库已压缩：{} → {}（释放 {}）",
            format_bytes_human(self.before_bytes),
            format_bytes_human(self.after_bytes),
            format_bytes_human(freed)
        );
        if self.pruned_accounts > 0 {
            text.push_str(&format!(" · 已清理 {} 个已移除账号", self.pruned_accounts));
        }
        text
    }
}

#[cfg(test)]
mod tests {
    // Explicit imports only: sibling GPUI modules must not shadow `#[test]`.
    use super::{
        IndexAccount, IndexFailure, IndexMaintenanceReport, IndexPhase, IndexSnapshot,
        STALE_WARNING_DAYS, ScanOutcome, account_switch_accessibility_label, index_controls,
        index_phase, index_summary_text, scan_error_from_token, stale_alert_text,
        toggle_disabled_reason,
    };
    use olyvo_catalog::{AccountStatus, ScanStatus};

    fn account(remote: &str, enabled: bool, status: AccountStatus, entries: u64) -> IndexAccount {
        IndexAccount {
            remote: remote.to_owned(),
            enabled,
            status,
            entry_count: entries,
            stale: false,
            last_scan_finished_at: None,
            scan_error: None,
        }
    }

    fn snapshot(enabled: bool, accounts: Vec<IndexAccount>) -> IndexSnapshot {
        IndexSnapshot {
            available: true,
            enabled,
            entries: accounts.iter().map(|account| account.entry_count).sum(),
            accounts,
        }
    }

    #[test]
    fn a_missing_database_is_never_regardless_of_scan_flag() {
        let missing = IndexSnapshot::default();
        assert_eq!(index_phase(&missing, false), IndexPhase::Never);
        assert_eq!(index_phase(&missing, true), IndexPhase::Running);
    }

    #[test]
    fn a_disabled_index_reports_off_even_with_rows() {
        let snapshot = snapshot(
            false,
            vec![account("drive", true, AccountStatus::Complete, 10)],
        );
        assert_eq!(index_phase(&snapshot, false), IndexPhase::Off);
    }

    #[test]
    fn phases_follow_the_enabled_accounts() {
        let never = snapshot(true, vec![account("drive", true, AccountStatus::Never, 0)]);
        assert_eq!(index_phase(&never, false), IndexPhase::Never);

        let complete = snapshot(
            true,
            vec![account("drive", true, AccountStatus::Complete, 10)],
        );
        assert_eq!(index_phase(&complete, false), IndexPhase::Complete);

        let partial = snapshot(
            true,
            vec![
                account("drive", true, AccountStatus::Complete, 10),
                account("backup", true, AccountStatus::Partial, 4),
            ],
        );
        assert_eq!(index_phase(&partial, false), IndexPhase::Partial);

        let pending = snapshot(
            true,
            vec![
                account("drive", true, AccountStatus::Complete, 10),
                account("backup", true, AccountStatus::Never, 0),
            ],
        );
        assert_eq!(index_phase(&pending, false), IndexPhase::Partial);

        let error = snapshot(true, vec![account("drive", true, AccountStatus::Error, 0)]);
        assert_eq!(index_phase(&error, false), IndexPhase::Error);
    }

    #[test]
    fn disabled_accounts_do_not_change_the_global_phase() {
        let snapshot = snapshot(
            true,
            vec![
                account("drive", true, AccountStatus::Complete, 10),
                account("backup", false, AccountStatus::Error, 0),
            ],
        );
        assert_eq!(index_phase(&snapshot, false), IndexPhase::Complete);
    }

    #[test]
    fn a_live_scan_wins_over_the_persisted_snapshot() {
        let snapshot = snapshot(
            true,
            vec![account("drive", true, AccountStatus::Complete, 10)],
        );
        assert_eq!(index_phase(&snapshot, true), IndexPhase::Running);
    }

    #[test]
    fn stale_and_partial_helpers_use_only_opted_in_accounts() {
        let mut stale = account("drive", true, AccountStatus::Complete, 10);
        stale.stale = true;
        let mut disabled_stale = account("off", false, AccountStatus::Complete, 99);
        disabled_stale.stale = true;
        let mixed = snapshot(
            true,
            vec![
                stale,
                disabled_stale,
                account("unknown", false, AccountStatus::Never, 0),
            ],
        );
        assert!(mixed.any_stale());
        assert_eq!(mixed.enabled_count(), 1);

        // A disabled global switch never raises the stale warning, even when
        // an opted-in account row is older than the threshold.
        let mut stale_enabled = account("drive", true, AccountStatus::Complete, 10);
        stale_enabled.stale = true;
        let off = snapshot(false, vec![stale_enabled.clone()]);
        assert!(!off.any_stale());
        assert_eq!(off.enabled_count(), 1);

        // Only an opted-in stale account with rows lights the warning.
        let only_disabled = snapshot(
            true,
            vec![{
                let mut stale = account("off", false, AccountStatus::Complete, 10);
                stale.stale = true;
                stale
            }],
        );
        assert!(!only_disabled.any_stale());

        let no_rows = snapshot(
            true,
            vec![{
                let mut stale = account("drive", true, AccountStatus::Never, 0);
                stale.stale = true;
                stale
            }],
        );
        assert!(!no_rows.any_stale());
    }

    #[test]
    fn account_detail_keeps_a_persisted_scan_error() {
        let mut failed = account("drive", true, AccountStatus::Error, 0);
        failed.scan_error = Some(IndexFailure::Network);
        let detail = failed.detail_label();
        assert!(detail.contains("出错"), "{detail}");
        assert!(detail.contains("无法访问云盘"), "{detail}");

        let mut stale = account("backup", true, AccountStatus::Complete, 10);
        stale.stale = true;
        let stale_detail = stale.detail_label();
        assert!(stale_detail.contains("快照过期"));
        assert_eq!(
            stale_detail.matches("快照过期").count(),
            1,
            "{stale_detail}"
        );

        let mut stale_partial = account("partial", true, AccountStatus::Partial, 10);
        stale_partial.stale = true;
        let partial_detail = stale_partial.detail_label();
        assert!(partial_detail.contains("部分 · 10 个文件 · 已过时"));
        assert_eq!(partial_detail.matches("已过时").count(), 1);

        let never = account("empty", false, AccountStatus::Never, 0);
        assert_eq!(never.detail_label(), "未纳入索引");
        let never_enabled = account("empty-on", true, AccountStatus::Never, 0);
        assert_eq!(never_enabled.detail_label(), "未索引 · 0 个文件");
    }

    #[test]
    fn account_detail_uses_the_scan_failure_text_for_invalid_response() {
        let mut failed = account("drive", true, AccountStatus::Error, 1_001);
        failed.scan_error = Some(IndexFailure::InvalidResponse);
        let detail = failed.detail_label();
        assert!(detail.contains("1001 个文件"), "{detail}");
        assert!(detail.contains("部分索引仍保留"), "{detail}");
        assert!(!detail.contains("没有写入"), "{detail}");
    }

    #[test]
    fn scan_error_tokens_map_known_tokens_and_ignore_unknown() {
        assert_eq!(
            scan_error_from_token("network"),
            Some(IndexFailure::Network)
        );
        assert_eq!(scan_error_from_token("auth"), Some(IndexFailure::Auth));
        assert_eq!(
            scan_error_from_token("cancelled"),
            Some(IndexFailure::Cancelled)
        );
        assert_eq!(scan_error_from_token("unknown"), None);
        assert_eq!(scan_error_from_token("clear_failed"), None);
    }

    #[test]
    fn scan_failure_text_keeps_partial_rows_for_invalid_response() {
        let outcome = ScanOutcome {
            status: ScanStatus::Error,
            entries: 1_001,
            limit_hit: false,
            failure: Some(IndexFailure::InvalidResponse),
        };
        let message = outcome.failure_message().expect("a failure message");
        assert!(message.contains("部分索引仍保留"), "{message}");
        assert!(!message.contains("没有写入"), "{message}");

        // Provider/credential failures keep their existing accurate wording.
        for failure in [
            IndexFailure::Network,
            IndexFailure::Auth,
            IndexFailure::Quota,
            IndexFailure::Cancelled,
        ] {
            let outcome = ScanOutcome {
                status: ScanStatus::Error,
                entries: 0,
                limit_hit: false,
                failure: Some(failure),
            };
            assert_eq!(outcome.failure_message(), Some(failure.message()));
        }
    }

    #[test]
    fn maintenance_toast_reports_real_sizes_and_optional_cleanup_count() {
        let report = IndexMaintenanceReport {
            pruned_accounts: 2,
            before_bytes: 154 * 1024 * 1024,
            after_bytes: 118 * 1024 * 1024,
        };
        assert_eq!(
            report.toast_text(),
            "索引库已压缩：154.0 MB → 118.0 MB（释放 36.0 MB） · 已清理 2 个已移除账号"
        );

        let no_cleanup = IndexMaintenanceReport {
            pruned_accounts: 0,
            before_bytes: 1024,
            after_bytes: 1024,
        };
        assert_eq!(
            no_cleanup.toast_text(),
            "索引库已压缩：1.0 KB → 1.0 KB（释放 0 B）"
        );
    }

    #[test]
    fn scan_outcome_labels_never_claim_completeness_for_partial_runs() {
        assert!(
            ScanOutcome {
                status: ScanStatus::Complete,
                entries: 1,
                limit_hit: false,
                failure: None,
            }
            .is_complete()
        );
        for status in [
            ScanStatus::Partial,
            ScanStatus::Cancelled,
            ScanStatus::Error,
        ] {
            let outcome = ScanOutcome {
                status,
                entries: 1,
                limit_hit: status == ScanStatus::Partial,
                failure: None,
            };
            assert!(!outcome.is_complete());
            assert!(!outcome.label().is_empty());
        }
    }
    #[test]
    fn stale_warning_days_follow_the_catalog_threshold() {
        assert_eq!(STALE_WARNING_DAYS, 7);
        assert_eq!(
            STALE_WARNING_DAYS,
            olyvo_catalog::STALE_ACCOUNT_AGE_SECS / (24 * 60 * 60)
        );
    }

    #[test]
    fn enable_matrix_respects_master_switch_accounts_and_mutual_exclusion() {
        let off = snapshot(
            false,
            vec![account("drive", true, AccountStatus::Complete, 10)],
        );
        let controls = index_controls(&off, false, false, false);
        assert!(!controls.can_scan);
        assert!(!controls.can_toggle_accounts);
        assert!(!controls.auto_refresh_editable);
        assert!(controls.can_compact);
        assert!(controls.can_ask_clear);

        let no_accounts = snapshot(true, vec![account("drive", false, AccountStatus::Never, 0)]);
        let controls = index_controls(&no_accounts, false, false, false);
        assert!(!controls.can_scan);
        assert!(controls.auto_refresh_editable);
        assert!(controls.can_toggle_accounts);

        let ready = snapshot(
            true,
            vec![account("drive", true, AccountStatus::Complete, 10)],
        );
        let controls = index_controls(&ready, false, false, false);
        assert!(controls.can_scan);
        assert!(controls.can_compact);
        assert!(controls.can_ask_clear);
        assert!(!controls.show_clear_confirmation);

        let scanning = index_controls(&ready, true, false, false);
        assert!(!scanning.can_scan);
        assert!(!scanning.can_compact);
        assert!(!scanning.can_toggle_accounts);
        assert!(scanning.can_ask_clear);

        let compacting = index_controls(&ready, false, true, false);
        assert!(!compacting.can_scan);
        assert!(!compacting.can_compact);
        assert!(!compacting.can_ask_clear);
        assert!(!compacting.show_clear_confirmation);

        let confirming = index_controls(&ready, false, false, true);
        assert!(!confirming.can_scan);
        assert!(!confirming.can_compact);
        assert!(!confirming.can_ask_clear);
        assert!(confirming.show_clear_confirmation);

        // Confirmation cannot coexist with an in-flight compaction.
        let stale_confirm = index_controls(&ready, false, true, true);
        assert!(!stale_confirm.show_clear_confirmation);
    }

    #[test]
    fn summary_is_honest_when_index_off_or_no_accounts_are_included() {
        let off = snapshot(
            false,
            vec![account("drive", true, AccountStatus::Complete, 12)],
        );
        let off_summary = index_summary_text(&off, IndexPhase::Off, false, "每 6 小时");
        assert_eq!(
            off_summary,
            "索引已关闭（已收录 12 个文件，停止更新）· 定时刷新：开启索引后生效（每 6 小时）"
        );
        assert!(!off_summary.contains("个云盘已开启索引"));
        let off_no_auto = index_summary_text(&off, IndexPhase::Off, true, "关闭");
        assert_eq!(
            off_no_auto,
            "索引已关闭（已收录 12 个文件，停止更新）· 定时刷新：关闭"
        );

        let no_accounts = snapshot(true, vec![account("drive", false, AccountStatus::Never, 0)]);
        assert_eq!(
            index_summary_text(&no_accounts, IndexPhase::Never, true, "关闭"),
            "索引已开启 · 尚未纳入任何云盘 · 定时刷新：关闭"
        );

        let enabled = snapshot(
            true,
            vec![account("drive", true, AccountStatus::Complete, 12)],
        );
        assert_eq!(
            index_summary_text(&enabled, IndexPhase::Complete, false, "每 12 小时"),
            "当前状态：索引完整 · 已收录 12 个文件 · 1 个云盘已开启索引 · 定时刷新：每 12 小时"
        );
    }

    #[test]
    fn stale_alert_names_the_real_button_and_derives_days() {
        let enabled = stale_alert_text(true);
        assert!(enabled.contains("7 天"), "{enabled}");
        assert!(enabled.contains("「立即扫描已启用账号」"), "{enabled}");
        assert!(enabled.contains("建议点击"), "{enabled}");
        assert!(!enabled.contains("「立即扫描」"), "{enabled}");

        let blocked = stale_alert_text(false);
        assert!(blocked.contains("7 天"), "{blocked}");
        assert!(blocked.contains("「立即扫描已启用账号」"), "{blocked}");
        assert!(blocked.contains("取消确认"), "{blocked}");
    }

    #[test]
    fn toggle_disabled_reason_and_switch_accessibility_label_are_plain_chinese() {
        assert!(toggle_disabled_reason(false, false).is_some());
        assert!(toggle_disabled_reason(true, true).is_some());
        assert_eq!(toggle_disabled_reason(true, false), None);
        assert_eq!(
            account_switch_accessibility_label("我的网盘"),
            "索引云盘：我的网盘"
        );
    }
}
