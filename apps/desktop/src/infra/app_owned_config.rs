//! App-owned rclone config sink (ADR-0012).
//!
//! This module is the only place that writes `rclone.conf`. It accepts a
//! destination directory injected by the caller so tests never touch the real
//! user config or home directory. The user's `~/.config/rclone/rclone.conf`
//! and `RCLONE_CONFIG` are never read, written or renamed.
//!
//! Secrets are supplied by the caller at confirmation time and exist only in
//! the request passed to the adapter's argv. They are never formatted into an
//! error message, `Debug` output, a log line or a session event.

use crate::models::backend_config_model::ConfigConfirmResult;
use olyvo_rclone::{
    AUTHORIZE_TIMEOUT, AppOwnedConfigError, AppOwnedConfigPath, AppOwnedConfigRequest,
    AppOwnedOAuthCreateRequest, AppOwnedRclone, OAuthAuthorizeRequest, RcloneClient, RcloneFailure,
};
use std::{
    collections::BTreeMap,
    error::Error,
    fmt,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

pub const CONFIG_FILE_NAME: &str = "rclone.conf";
pub const BACKUP_PREFIX: &str = "rclone.conf.olyvo-backup.";

/// Safe errors shown to the user. Each explains what happened, what was
/// preserved and what to try; no raw stderr or secret is included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigSinkError {
    InvalidDraft,
    RemoteConflict,
    MissingSecret,
    RcloneMissing,
    OldRcloneVersion,
    AuthorizeFailed,
    AuthorizeTimedOut,
    AuthorizeCancelled,
    BackupFailed,
    WriteFailed,
    RollbackFailed,
    PermissionDenied,
    UnexpectedChange,
    ProbeFailed,
}

impl ConfigSinkError {
    pub fn message(self) -> &'static str {
        match self {
            Self::InvalidDraft => {
                "配置草稿无效。请返回检查后端、remote 名和必填字段后重试；没有写入任何文件。"
            }
            Self::RemoteConflict => {
                "应用独占配置里已经有同名 remote。Olyvo 不会覆盖它；请换一个名字，或先删除已有 remote。"
            }
            Self::MissingSecret => {
                "有密钥字段缺少值。请回到表单重新填写被标记为已设置的密钥；没有写入任何文件。"
            }
            Self::RcloneMissing => {
                "没有找到 rclone。请先安装 rclone 1.76.0 或更高版本再重试；配置未改动。"
            }
            Self::OldRcloneVersion => {
                "当前本机 rclone 版本低于 1.76.0，请升级后重试；没有打开浏览器，原配置保持不变。"
            }
            Self::AuthorizeFailed => {
                "浏览器 OAuth 授权失败或未返回有效令牌，已取消写入；原配置保持不变。请检查网络、账号权限或自定义 Client ID 后重试。"
            }
            Self::AuthorizeTimedOut => {
                "等待系统浏览器完成授权超时，本地回调已停止；没有写入任何文件，请重试。"
            }
            Self::AuthorizeCancelled => "已取消本次浏览器授权并终止回调进程；原配置保持不变。",
            Self::BackupFailed => {
                "写前备份失败，已停止写入。原配置保持不变；请检查应用数据目录权限和磁盘空间后重试。"
            }
            Self::WriteFailed => {
                "rclone 拒绝写入配置。原配置已从备份恢复（若是新建配置已清理未完成项）；请检查字段和后端要求后重试。"
            }
            Self::RollbackFailed => {
                "写入失败，且自动恢复备份也失败了。请保留应用数据目录并联系支持；不要手动删除备份文件。"
            }
            Self::PermissionDenied => {
                "没有权限访问应用独占配置目录（macOS 为 ~/Library/Application Support/Olyvo，Windows 为 %APPDATA%\\Olyvo）。请检查权限后重试；原配置保持不变。"
            }
            Self::UnexpectedChange => {
                "配置在写入期间发生变化，已停止操作。请重试；如果连续出现，请检查是否有其他程序同时在修改该文件。"
            }
            Self::ProbeFailed => {
                "配置写入后 live probe 未通过，已回滚原配置，因此不会显示为已连接。请检查网络和账号权限后重试。"
            }
        }
    }
}

impl fmt::Display for ConfigSinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl Error for ConfigSinkError {}

/// Confirmed form values plus the raw secrets held by the view at the moment
/// of the explicit "写入并连接" action. `Debug` never prints secret values.
pub struct WriteRequest {
    pub confirmation: ConfigConfirmResult,
    pub secrets: BTreeMap<crate::models::backend_config_model::OptionId, String>,
}

impl fmt::Debug for WriteRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WriteRequest")
            .field("backend", &self.confirmation.backend)
            .field("remote", &self.confirmation.remote)
            .field("values", &self.confirmation.values.len())
            .field(
                "secrets",
                &self.confirmation.values.iter().filter(|v| v.secret).count(),
            )
            .finish_non_exhaustive()
    }
}

/// What rollback can actually restore right now. Reported honestly so the UI
/// never claims an accurate rollback when no immutable backup exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RollbackState {
    /// Absolute path of the newest immutable pre-change snapshot (0600).
    Available { path: PathBuf },
    /// The most recent operation wrote the config without creating a backup
    /// (there was no pre-existing config). Nothing meaningful to restore.
    NoBackup,
    /// A backup operation or automatic restore failed; do not claim success.
    Unavailable { reason: &'static str },
}

/// Input for controlled Quick OAuth authorization + app-owned persistence.
/// Optional `client_id` / `client_secret` are redacted in `Debug` and zeroized
/// on drop.
pub struct QuickOAuthWriteRequest {
    pub backend: String,
    pub remote: Option<String>,
    pub scope: Option<String>,
    pub label: Option<String>,
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub reauth: bool,
}

impl Drop for QuickOAuthWriteRequest {
    fn drop(&mut self) {
        zeroize_opt_string(&mut self.client_id);
        zeroize_opt_string(&mut self.client_secret);
    }
}

impl fmt::Debug for QuickOAuthWriteRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QuickOAuthWriteRequest")
            .field("backend", &self.backend)
            .field("remote", &self.remote)
            .field("scope", &self.scope)
            .field("has_label", &self.label.is_some())
            .field("has_client_id", &self.client_id.is_some())
            .field("has_client_secret", &self.client_secret.is_some())
            .field("reauth", &self.reauth)
            .finish()
    }
}

/// Derive a clean, non-conflicting remote name for Quick OAuth when the user
/// leaves the field blank. Never begins with `olyvo_`.
pub fn suggest_oauth_remote_name(backend: &str, existing: &[String]) -> String {
    let base = match backend {
        "drive" => "google_drive",
        "onedrive" => "onedrive",
        "dropbox" => "dropbox",
        _ => "cloud_remote",
    };
    if !existing.iter().any(|item| item == base) {
        return base.to_owned();
    }
    for idx in 2_u32..=999 {
        let candidate = format!("{base}_{idx}");
        if !existing.iter().any(|item| item == &candidate) {
            return candidate;
        }
    }
    format!("{base}_alt")
}

/// I/O result of a config change. No secret or config content is carried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteOutcome {
    Applied {
        /// Path of the immutable snapshot taken before this change, if any.
        backup: Option<PathBuf>,
    },
}

pub struct ConfigSink {
    directory: PathBuf,
    client: RcloneClient,
    cancel: AtomicBool,
}

impl fmt::Debug for ConfigSink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConfigSink")
            .field("directory", &self.directory)
            .finish_non_exhaustive()
    }
}

impl ConfigSink {
    pub fn new(directory: PathBuf, client: RcloneClient) -> Self {
        Self {
            directory,
            client,
            cancel: AtomicBool::new(false),
        }
    }

    pub fn config_path(&self) -> PathBuf {
        self.directory.join(CONFIG_FILE_NAME)
    }

    /// Path pinned to the injected app-owned data dir. The adapter derives
    /// `rclone.conf` itself; a caller cannot point this at another config.
    fn pinned_path(&self) -> Result<AppOwnedConfigPath, ConfigSinkError> {
        AppOwnedConfigPath::new(self.directory.clone()).map_err(|_| ConfigSinkError::InvalidDraft)
    }

    fn client(&self) -> Result<AppOwnedRclone, ConfigSinkError> {
        Ok(AppOwnedRclone::new(
            self.client.clone(),
            self.pinned_path()?,
        ))
    }

    /// Snapshot the current config into a NEW immutable 0600 file. Never
    /// truncate an existing backup: a later failed operation must not destroy
    /// the only good pre-change state. The file name carries a generation so
    /// the newest snapshot is discoverable without reading config contents.
    fn snapshot_backup(&self, before: &[u8]) -> Result<PathBuf, ConfigSinkError> {
        ensure_private_dir(&self.directory)?;
        let generation = next_backup_generation(&self.directory)?;
        let path = self
            .directory
            .join(format!("{BACKUP_PREFIX}{generation:020}"));
        write_private_file(&path, before)?;
        ensure_private_file(&path)?;
        Ok(path)
    }

    /// Restore from a specific immutable backup used by the operation that
    /// failed. Never picks a newer backup implicitly.
    fn restore_from(&self, backup: &Path) -> Result<(), ConfigSinkError> {
        let bytes = fs::read(backup).map_err(|_| ConfigSinkError::RollbackFailed)?;
        ensure_private_file(backup).map_err(|_| ConfigSinkError::RollbackFailed)?;
        write_private_file(&self.config_path(), &bytes).map_err(|_| ConfigSinkError::RollbackFailed)
    }

    /// Restore `backup` after an interrupted/failed mutation, or remove a
    /// freshly created config file if none existed before the attempt.
    fn rollback_or_cleanup(
        &self,
        backup: Option<&Path>,
        before_existed: bool,
        config_path: &Path,
        error: ConfigSinkError,
    ) -> ConfigSinkError {
        match backup {
            Some(path) => match self.restore_from(path) {
                Ok(()) => error,
                Err(_) => ConfigSinkError::RollbackFailed,
            },
            None => {
                if !before_existed {
                    let _ = fs::remove_file(config_path);
                }
                error
            }
        }
    }

    /// Write one confirmed remote. Sequence: validate → private dir → conflict
    /// check → immutable `0600` snapshot → rclone config create → verify file
    /// changed → live probe. Any failure after a snapshot restores THAT
    /// snapshot; a failed restore is reported distinctly and never as success.
    pub fn write_and_probe(&self, request: &WriteRequest) -> Result<WriteOutcome, ConfigSinkError> {
        self.cancel.store(false, Ordering::Relaxed);
        let client = self.client()?;
        let mut options = options_from(request)?;
        if options.iter().any(|(key, _)| key == "token")
            && !options.iter().any(|(key, _)| key == "config_refresh_token")
        {
            options.push(("config_refresh_token".to_owned(), "false".to_owned()));
        }
        let config_path = self.config_path();

        ensure_private_dir(&self.directory)?;
        let before = read_snapshot(&config_path)?;
        let before_existed = before.is_some();
        if contains_remote(before.as_deref(), &request.confirmation.remote) {
            return Err(ConfigSinkError::RemoteConflict);
        }

        let backup = match &before {
            Some(bytes) => Some(self.snapshot_backup(bytes)?),
            None => None,
        };

        let adapter_request = AppOwnedConfigRequest {
            backend: request.confirmation.backend.clone(),
            remote: request.confirmation.remote.clone(),
            options,
        };
        let fail = |error| {
            self.rollback_or_cleanup(backup.as_deref(), before_existed, &config_path, error)
        };
        if let Err(error) = client.create_remote(&adapter_request, &self.cancel) {
            return Err(fail(map_adapter_error(error)));
        }
        let after = read_snapshot(&config_path).map_err(fail)?;
        if after.as_deref() == before.as_deref() {
            return Err(fail(ConfigSinkError::UnexpectedChange));
        }
        // Live evidence only: a written config entry is never "connected".
        client
            .probe(&request.confirmation.remote, &self.cancel)
            .map_err(|_| fail(ConfigSinkError::ProbeFailed))?;
        let _ = crate::infra::app_owned_meta::upsert_remote_meta(
            &self.directory,
            &request.confirmation.remote,
            crate::infra::app_owned_meta::RemoteMeta {
                backend: request.confirmation.backend.clone(),
                label: None,
            },
        );
        Ok(WriteOutcome::Applied {
            backup: backup.clone(),
        })
    }

    /// Controlled Quick OAuth onboarding / re-authorization (ADR-0013):
    /// version check & conflict check -> `rclone --config= authorize` (respecting
    /// `cancel`) -> immutable `0600` backup -> non-interactive OAuth `config
    /// create/update` -> mode `0600` check -> live `lsjson` probe.
    pub fn authorize_and_probe_oauth(
        &self,
        request: &QuickOAuthWriteRequest,
        cancel: &AtomicBool,
    ) -> Result<(String, WriteOutcome), ConfigSinkError> {
        if cancel.load(Ordering::Relaxed) {
            return Err(ConfigSinkError::AuthorizeCancelled);
        }
        let client = self.client()?;
        if !matches!(request.backend.as_str(), "drive" | "onedrive" | "dropbox") {
            return Err(ConfigSinkError::InvalidDraft);
        }
        ensure_private_dir(&self.directory)?;
        let config_path = self.config_path();
        let before = read_snapshot(&config_path)?;
        let before_existed = before.is_some();

        let requested_remote = request
            .remote
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let remote = match (request.reauth, requested_remote) {
            (true, Some(name)) => {
                if !crate::views::add_cloud::valid_app_owned_remote_input(name)
                    || !contains_remote(before.as_deref(), name)
                {
                    return Err(ConfigSinkError::InvalidDraft);
                }
                name.to_owned()
            }
            (true, None) => return Err(ConfigSinkError::InvalidDraft),
            (false, Some(name)) => {
                if !crate::views::add_cloud::valid_app_owned_remote_input(name) {
                    return Err(ConfigSinkError::InvalidDraft);
                }
                if contains_remote(before.as_deref(), name) {
                    return Err(ConfigSinkError::RemoteConflict);
                }
                name.to_owned()
            }
            (false, None) => {
                suggest_oauth_remote_name(&request.backend, &section_headers(before.as_deref()))
            }
        };

        // Pre-check rclone >= 1.76.0 before opening a browser window.
        if let Err(err) = self.client.require_supported_version() {
            return Err(match err {
                RcloneFailure::NotFound => ConfigSinkError::RcloneMissing,
                RcloneFailure::UnsupportedVersion { .. } => ConfigSinkError::OldRcloneVersion,
                RcloneFailure::Cancelled => ConfigSinkError::AuthorizeCancelled,
                RcloneFailure::TimedOut { .. } => ConfigSinkError::AuthorizeTimedOut,
                _ => ConfigSinkError::AuthorizeFailed,
            });
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(ConfigSinkError::AuthorizeCancelled);
        }

        let token = client
            .authorize_oauth(
                &OAuthAuthorizeRequest {
                    backend: request.backend.clone(),
                    scope: request.scope.clone(),
                    client_id: request.client_id.clone(),
                    client_secret: request.client_secret.clone(),
                },
                AUTHORIZE_TIMEOUT,
                cancel,
            )
            .map_err(|error| match error {
                AppOwnedConfigError::Cancelled => ConfigSinkError::AuthorizeCancelled,
                AppOwnedConfigError::TimedOut => ConfigSinkError::AuthorizeTimedOut,
                AppOwnedConfigError::RcloneUnavailable => ConfigSinkError::RcloneMissing,
                AppOwnedConfigError::InvalidOption
                | AppOwnedConfigError::InvalidBackendName
                | AppOwnedConfigError::InvalidRemoteName => ConfigSinkError::InvalidDraft,
                _ => ConfigSinkError::AuthorizeFailed,
            })?;

        let current_before = read_snapshot(&config_path)?;
        if current_before.as_deref() != before.as_deref() {
            return Err(ConfigSinkError::UnexpectedChange);
        }
        let backup = match &current_before {
            Some(bytes) => Some(self.snapshot_backup(bytes)?),
            None => None,
        };
        let fail = |error| {
            self.rollback_or_cleanup(backup.as_deref(), before_existed, &config_path, error)
        };

        let oauth_request = AppOwnedOAuthCreateRequest {
            backend: request.backend.clone(),
            remote: remote.clone(),
            scope: request.scope.clone(),
            client_id: request.client_id.clone(),
            client_secret: request.client_secret.clone(),
            token,
            reauth: request.reauth,
        };
        if let Err(error) = client.write_oauth_remote(&oauth_request, cancel) {
            let mapped = match error {
                AppOwnedConfigError::Cancelled => ConfigSinkError::AuthorizeCancelled,
                AppOwnedConfigError::TimedOut => ConfigSinkError::AuthorizeTimedOut,
                other => map_adapter_error(other),
            };
            return Err(fail(mapped));
        }

        let after = read_snapshot(&config_path).map_err(fail)?;
        if after.is_none() || (!request.reauth && after.as_deref() == before.as_deref()) {
            return Err(fail(ConfigSinkError::UnexpectedChange));
        }

        client
            .probe(&remote, cancel)
            .map_err(|_| fail(ConfigSinkError::ProbeFailed))?;

        let existing_label = if request.reauth {
            crate::infra::app_owned_meta::load_remotes_meta(&self.directory)
                .get(&remote)
                .and_then(|meta| meta.label.clone())
        } else {
            None
        };
        let label = request.label.clone().or(existing_label);
        let _ = crate::infra::app_owned_meta::upsert_remote_meta(
            &self.directory,
            &remote,
            crate::infra::app_owned_meta::RemoteMeta {
                backend: request.backend.clone(),
                label,
            },
        );
        Ok((
            remote,
            WriteOutcome::Applied {
                backup: backup.clone(),
            },
        ))
    }

    /// Approved removal of one app-owned remote. The same immutable-backup and
    /// rollback rules apply; `rclone config delete` can never address a
    /// managed `olyvo_*` remote name.
    pub fn delete_remote(&self, remote: &str) -> Result<WriteOutcome, ConfigSinkError> {
        self.cancel.store(false, Ordering::Relaxed);
        let client = self.client()?;
        let config_path = self.config_path();
        ensure_private_dir(&self.directory)?;
        let before = read_snapshot(&config_path)?;
        let before_existed = before.is_some();
        if !contains_remote(before.as_deref(), remote) {
            return Err(ConfigSinkError::InvalidDraft);
        }
        let backup = match &before {
            Some(bytes) => Some(self.snapshot_backup(bytes)?),
            None => None,
        };
        let fail = |error| {
            self.rollback_or_cleanup(backup.as_deref(), before_existed, &config_path, error)
        };
        if let Err(error) = client.delete_remote(remote, &self.cancel) {
            return Err(fail(map_adapter_error(error)));
        }
        let after = read_snapshot(&config_path).map_err(fail)?;
        if after.as_deref() == before.as_deref() {
            return Err(fail(ConfigSinkError::UnexpectedChange));
        }
        let _ = crate::infra::app_owned_meta::remove_remote_meta(&self.directory, remote);
        Ok(WriteOutcome::Applied {
            backup: backup.clone(),
        })
    }

    /// List one directory through the app-owned config. This is the only
    /// listing path for app-owned remotes; no default config is consulted.
    pub fn list_directory(
        &self,
        path: &olyvo_domain::CloudPath,
    ) -> Result<Vec<olyvo_domain::CloudEntry>, ConfigSinkError> {
        self.client()?
            .list_directory(path, &self.cancel)
            .map_err(map_adapter_error)
    }

    /// Fast single-level directory listing with `--no-mimetype` for interactive
    /// Browse latency; falls back cleanly to exact filenames and extensions.
    pub fn list_directory_fast(
        &self,
        path: &olyvo_domain::CloudPath,
    ) -> Result<Vec<olyvo_domain::CloudEntry>, ConfigSinkError> {
        // App-owned remotes include providers whose *cold* root listing can take
        // 20–40 s (Google Drive on a fresh connection). Interactive browsing and
        // the copy destination picker share this path, so it gets a longer
        // budget than the adapter default; a dead remote still fails in 60 s.
        self.client()?
            .list_directory_fast_bounded(path, std::time::Duration::from_secs(60), &self.cancel)
            .map_err(map_adapter_error)
    }

    /// List remote names for the management UI without exposing any values.
    pub fn list_remotes(&self) -> Result<Vec<String>, ConfigSinkError> {
        let remotes = self
            .client()?
            .list_remotes(&self.cancel)
            .map_err(map_adapter_error)?;
        let _ = crate::infra::app_owned_meta::sync_with_active_remotes(&self.directory, &remotes);
        Ok(remotes)
    }

    /// User-confirmed rollback to the newest immutable `0600` backup. Never
    /// automatic; the caller must ask for confirmation first.
    pub fn rollback(&self) -> Result<(), ConfigSinkError> {
        match self.rollback_state() {
            RollbackState::Available { path } => {
                self.restore_from(&path)?;
                if let Ok(snapshot) = read_snapshot(&self.config_path()) {
                    let active = section_headers(snapshot.as_deref());
                    let _ = crate::infra::app_owned_meta::sync_with_active_remotes(
                        &self.directory,
                        &active,
                    );
                }
                Ok(())
            }
            RollbackState::NoBackup => Err(ConfigSinkError::BackupFailed),
            RollbackState::Unavailable { .. } => Err(ConfigSinkError::RollbackFailed),
        }
    }

    /// Honest description of what a user-confirmed rollback would restore.
    pub fn rollback_state(&self) -> RollbackState {
        match newest_backup(&self.directory) {
            Ok(Some(path)) => RollbackState::Available { path },
            Ok(None) => RollbackState::NoBackup,
            Err(_) => RollbackState::Unavailable {
                reason: "无法读取应用独占配置目录中的备份文件",
            },
        }
    }
}

/// Lowest unused generation: count existing immutable snapshots. Backup files
/// are append-only, so the highest generation is always the most recent.
fn next_backup_generation(dir: &Path) -> Result<u64, ConfigSinkError> {
    let entries = fs::read_dir(dir).map_err(|_| ConfigSinkError::BackupFailed)?;
    let mut max = 0_u64;
    for entry in entries {
        let entry = entry.map_err(|_| ConfigSinkError::BackupFailed)?;
        let name = entry.file_name();
        let lossy = name.to_string_lossy();
        let Some(rest) = lossy.strip_prefix(BACKUP_PREFIX) else {
            continue;
        };
        if let Ok(generation) = rest.parse::<u64>() {
            max = max.max(generation);
        }
    }
    Ok(max.saturating_add(1))
}

fn newest_backup(dir: &Path) -> Result<Option<PathBuf>, ConfigSinkError> {
    let entries = fs::read_dir(dir).map_err(|_| ConfigSinkError::BackupFailed)?;
    let mut newest: Option<(u64, PathBuf)> = None;
    for entry in entries {
        let entry = entry.map_err(|_| ConfigSinkError::BackupFailed)?;
        let name = entry.file_name();
        let lossy = name.to_string_lossy();
        let Some(rest) = lossy.strip_prefix(BACKUP_PREFIX) else {
            continue;
        };
        if let Ok(generation) = rest.parse::<u64>()
            && newest
                .as_ref()
                .is_none_or(|(current, _)| generation > *current)
        {
            newest = Some((generation, entry.path()));
        }
    }
    Ok(newest.map(|(_, path)| path))
}

/// Convert M45's masked confirmation into rclone `key=value` argv options.
/// Secret markers require a matching raw value supplied at confirmation time;
/// non-secret values cannot overwrite a secret-marked field.
fn options_from(request: &WriteRequest) -> Result<Vec<(String, String)>, ConfigSinkError> {
    if request.confirmation.backend.is_empty() {
        return Err(ConfigSinkError::InvalidDraft);
    }
    let mut options = Vec::new();
    for value in &request.confirmation.values {
        let key = value.id.config_key();
        if !crate::models::backend_config_model::valid_remote_name(&request.confirmation.remote) {
            return Err(ConfigSinkError::InvalidDraft);
        }
        if value.secret {
            let secret = request
                .secrets
                .get(&value.id)
                .ok_or(ConfigSinkError::MissingSecret)?;
            if secret.is_empty() {
                return Err(ConfigSinkError::MissingSecret);
            }
            options.push((key, secret.clone()));
        } else {
            options.push((key, value.display.clone()));
        }
    }
    Ok(options)
}

fn zeroize_opt_string(secret: &mut Option<String>) {
    if let Some(value) = secret.as_mut() {
        let mut bytes = std::mem::take(value).into_bytes();
        bytes.fill(0);
        std::hint::black_box(&bytes);
    }
}

fn map_adapter_error(error: AppOwnedConfigError) -> ConfigSinkError {
    use AppOwnedConfigError as E;
    match error {
        E::InvalidPath(_) | E::InvalidRemoteName | E::InvalidBackendName | E::InvalidOption => {
            ConfigSinkError::InvalidDraft
        }
        E::InvalidToken => ConfigSinkError::AuthorizeFailed,
        E::RcloneUnavailable => ConfigSinkError::RcloneMissing,
        E::Cancelled => ConfigSinkError::AuthorizeCancelled,
        E::TimedOut => ConfigSinkError::AuthorizeTimedOut,
        E::Io("permission denied") => ConfigSinkError::PermissionDenied,
        E::CommandFailed(_) | E::Io(_) | E::ConcurrentModification => ConfigSinkError::WriteFailed,
    }
}

fn ensure_private_dir(dir: &Path) -> Result<(), ConfigSinkError> {
    olyvo_journal::ensure_data_dir(dir).map_err(|error| match error.kind() {
        io::ErrorKind::PermissionDenied => ConfigSinkError::PermissionDenied,
        _ => ConfigSinkError::WriteFailed,
    })
}

fn ensure_private_file(path: &Path) -> Result<(), ConfigSinkError> {
    olyvo_journal::ensure_private_file_mode(path).map_err(|error| match error.kind() {
        io::ErrorKind::PermissionDenied => ConfigSinkError::PermissionDenied,
        _ => ConfigSinkError::WriteFailed,
    })
}

fn read_snapshot(path: &Path) -> Result<Option<Vec<u8>>, ConfigSinkError> {
    match fs::read(path) {
        Ok(bytes) => {
            ensure_private_file(path)?;
            Ok(Some(bytes))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            Err(ConfigSinkError::PermissionDenied)
        }
        Err(_) => Err(ConfigSinkError::WriteFailed),
    }
}

fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), ConfigSinkError> {
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt as _;

    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(path).map_err(|error| match error.kind() {
        io::ErrorKind::PermissionDenied => ConfigSinkError::PermissionDenied,
        _ => ConfigSinkError::WriteFailed,
    })?;
    ensure_private_file(path)?;
    file.write_all(bytes)
        .map_err(|_| ConfigSinkError::WriteFailed)?;
    file.flush().map_err(|_| ConfigSinkError::WriteFailed)?;
    Ok(())
}

/// Read only section headers (`[remote]`) from the app-owned file. Config
/// values (including secrets) are deliberately never parsed or retained.
fn section_headers(bytes: Option<&[u8]>) -> Vec<String> {
    let Some(bytes) = bytes else {
        return Vec::new();
    };
    String::from_utf8_lossy(bytes)
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            let name = trimmed.strip_prefix('[')?.strip_suffix(']')?.trim();
            (!name.is_empty()).then(|| name.to_owned())
        })
        .collect()
}

fn contains_remote(bytes: Option<&[u8]>, remote: &str) -> bool {
    section_headers(bytes).iter().any(|item| item == remote)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::backend_config_model::{ConfirmationValue, OptionId};
    use olyvo_rclone::RcloneClient;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt as _;

    fn request() -> WriteRequest {
        let id = OptionId::bare("pass");
        WriteRequest {
            confirmation: ConfigConfirmResult {
                backend: "webdav".to_owned(),
                remote: "my_drive".to_owned(),
                values: vec![ConfirmationValue {
                    id: id.clone(),
                    display: "已设置".to_owned(),
                    secret: true,
                    set: true,
                }],
            },
            secrets: BTreeMap::from([(id, "SENTINEL".to_owned())]),
        }
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("olyvo-sink-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn shim(dir: &Path, body: &str) -> PathBuf {
        let path = dir.join("rclone");
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        #[cfg(unix)]
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn backups(dir: &Path) -> Vec<PathBuf> {
        let mut paths: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .filter_map(|entry| {
                let entry = entry.unwrap();
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(BACKUP_PREFIX)
                    .then_some(entry.path())
            })
            .collect();
        paths.sort();
        paths
    }

    #[test]
    fn debug_never_contains_a_secret_value() {
        let debug = format!("{:?}", request());
        assert!(!debug.contains("SENTINEL"));
        assert!(debug.contains("secrets: 1"));
        let error = ConfigSinkError::WriteFailed;
        assert!(!format!("{error:?}").contains("SENTINEL"));
    }

    #[test]
    fn only_section_headers_are_read_for_conflicts() {
        let bytes = b"[my_drive]\ntype = webdav\npass = SENTINEL\n[other]\ntype = local\n";
        assert!(contains_remote(Some(bytes), "my_drive"));
        assert!(!contains_remote(Some(bytes), "other_drive"));
        assert!(!contains_remote(None, "my_drive"));
    }

    #[test]
    fn options_from_requires_a_raw_value_only_for_secret_markers() {
        let mut request = request();
        let options = options_from(&request).unwrap();
        assert_eq!(options, vec![("pass".to_owned(), "SENTINEL".to_owned())]);
        request.secrets.clear();
        assert_eq!(options_from(&request), Err(ConfigSinkError::MissingSecret));
    }

    #[cfg(unix)]
    #[test]
    fn creates_private_directory_and_immutable_backup() {
        let dir = temp_dir("private");
        fs::create_dir_all(&dir).unwrap();
        let script = shim(
            &dir,
            "for a in \"$@\"; do case \"$a\" in --config=*) cfg=${a#--config=};; esac; done\nif [ \"$1\" = lsjson ]; then printf '[]\n'; exit 0; fi\nprintf '[my_drive]\\ntype = webdav\\n' >> \"$cfg\"\nexit 0",
        );
        let sink = ConfigSink::new(dir.join("Olyvo"), RcloneClient::with_executable(script));
        fs::create_dir_all(dir.join("Olyvo")).unwrap();
        fs::write(sink.config_path(), b"[existing]\ntype = local\n").unwrap();
        let outcome = sink.write_and_probe(&request()).unwrap();
        let WriteOutcome::Applied { backup } = outcome;
        let backup = backup.expect("existing config must be backed up");
        assert!(backup.starts_with(dir.join("Olyvo")));
        assert_eq!(
            fs::metadata(dir.join("Olyvo"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        for path in [sink.config_path(), backup.clone()] {
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        assert!(String::from_utf8_lossy(&fs::read(&backup).unwrap()).contains("[existing]"));
        assert!(
            String::from_utf8_lossy(&fs::read(sink.config_path()).unwrap()).contains("[my_drive]")
        );
        assert!(matches!(
            sink.rollback_state(),
            RollbackState::Available { .. }
        ));
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn refuses_an_existing_remote_without_spawning_rclone() {
        let dir = temp_dir("conflict");
        fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("spawned");
        let script = shim(&dir, &format!("touch '{}'\nexit 0", marker.display()));
        let sink = ConfigSink::new(dir.join("Olyvo"), RcloneClient::with_executable(script));
        fs::create_dir_all(dir.join("Olyvo")).unwrap();
        fs::write(sink.config_path(), b"[my_drive]\ntype = webdav\n").unwrap();
        assert_eq!(
            sink.write_and_probe(&request()),
            Err(ConfigSinkError::RemoteConflict)
        );
        assert!(!marker.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn failed_write_restores_the_backup() {
        let dir = temp_dir("rollback");
        fs::create_dir_all(&dir).unwrap();
        let script = shim(&dir, "exit 7");
        let sink = ConfigSink::new(dir.join("Olyvo"), RcloneClient::with_executable(script));
        fs::create_dir_all(dir.join("Olyvo")).unwrap();
        fs::write(sink.config_path(), b"[existing]\ntype = local\n").unwrap();
        let error = sink.write_and_probe(&request()).unwrap_err();
        assert_eq!(error, ConfigSinkError::WriteFailed);
        assert_eq!(
            fs::read(sink.config_path()).unwrap(),
            b"[existing]\ntype = local\n"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rollback_state_is_accurate_when_no_backup_exists() {
        let dir = temp_dir("no-backup");
        fs::create_dir_all(dir.join("Olyvo")).unwrap();
        let sink = ConfigSink::new(dir.join("Olyvo"), RcloneClient::new());
        assert_eq!(sink.rollback_state(), RollbackState::NoBackup);
        assert_eq!(sink.rollback(), Err(ConfigSinkError::BackupFailed));
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn rollback_state_reports_the_newest_immutable_backup() {
        let dir = temp_dir("rollback-state");
        fs::create_dir_all(dir.join("Olyvo")).unwrap();
        let first = dir
            .join("Olyvo")
            .join(format!("{BACKUP_PREFIX}00000000000000000001"));
        let second = dir
            .join("Olyvo")
            .join(format!("{BACKUP_PREFIX}00000000000000000002"));
        fs::write(&first, b"OLD").unwrap();
        fs::write(&second, b"NEW").unwrap();
        let sink = ConfigSink::new(dir.join("Olyvo"), RcloneClient::new());
        assert_eq!(
            sink.rollback_state(),
            RollbackState::Available {
                path: second.clone()
            }
        );
        fs::write(sink.config_path(), b"CHANGED").unwrap();
        sink.rollback().unwrap();
        assert_eq!(fs::read(sink.config_path()).unwrap(), b"NEW");
        assert_eq!(fs::read(&first).unwrap(), b"OLD");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn delete_is_backed_up_and_requires_an_existing_remote() {
        let dir = temp_dir("delete");
        fs::create_dir_all(dir.join("Olyvo")).unwrap();
        let script = shim(
            &dir,
            "for a in \"$@\"; do case \"$a\" in --config=*) cfg=${a#--config=};; esac; done\nprintf '[other]\\ntype = local\\n' > \"$cfg\"\nexit 0",
        );
        let sink = ConfigSink::new(dir.join("Olyvo"), RcloneClient::with_executable(script));
        fs::write(
            sink.config_path(),
            b"[my_drive]\ntype = webdav\n[other]\ntype = local\n",
        )
        .unwrap();
        let outcome = sink.delete_remote("my_drive").unwrap();
        let WriteOutcome::Applied { backup } = outcome;
        let backup = backup.expect("existing config must be backed up");
        assert!(String::from_utf8_lossy(&fs::read(&backup).unwrap()).contains("[my_drive]"));
        assert_eq!(
            fs::metadata(&backup).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            sink.delete_remote("missing"),
            Err(ConfigSinkError::InvalidDraft)
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn second_failed_operation_cannot_overwrite_the_first_good_backup() {
        // Op 1 succeeds: backup #1 = ORIGINAL. Op 2 (different remote) makes
        // backup #2 = config-after-op-1, then fails before rollback; it must
        // restore from #2 and leave #1 (ORIGINAL) intact for a full rollback.
        let dir = temp_dir("two-ops");
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(dir.join("Olyvo")).unwrap();
        let fail_marker = dir.join("fail");
        let script = shim(
            &dir,
            &format!(
                "for a in \"$@\"; do case \"$a\" in --config=*) cfg=${{a#--config=}};; esac; done\n\
                 if [ \"$1\" = lsjson ]; then printf '[]\n'; exit 0; fi\n\
                 printf '[%s]\ntype = webdav\n' \"$3\" > \"$cfg\"\n\
                 if [ -f '{marker}' ]; then exit 7; fi\n\
                 exit 0",
                marker = fail_marker.display()
            ),
        );
        let sink = ConfigSink::new(dir.join("Olyvo"), RcloneClient::with_executable(script));
        fs::write(sink.config_path(), b"ORIGINAL").unwrap();
        let first = request();
        sink.write_and_probe(&first).unwrap();
        let all = backups(&dir.join("Olyvo"));
        assert_eq!(all.len(), 1);
        assert_eq!(fs::read(&all[0]).unwrap(), b"ORIGINAL");

        let mut second = request();
        second.confirmation.remote = "second_remote".to_owned();
        fs::write(&fail_marker, b"1").unwrap();
        let error = sink.write_and_probe(&second).unwrap_err();
        assert_eq!(error, ConfigSinkError::WriteFailed);

        // The failed operation restored from its own backup (#2): config is
        // back to the after-op-1 state, and #1 still holds ORIGINAL.
        let all = backups(&dir.join("Olyvo"));
        assert_eq!(all.len(), 2, "existing backups must never be truncated");
        assert_eq!(fs::read(&all[0]).unwrap(), b"ORIGINAL");
        assert!(
            String::from_utf8_lossy(&fs::read(sink.config_path()).unwrap()).contains("[my_drive]")
        );
        // A full rollback still reaches the state before the first operation.
        if let RollbackState::Available { path } = sink.rollback_state() {
            assert_eq!(path, all[1]);
        } else {
            panic!("rollback state must be available");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn backup_files_are_immutable_across_two_successful_operations() {
        let dir = temp_dir("two-backups");
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(dir.join("Olyvo")).unwrap();
        let script = shim(
            &dir,
            "for a in \"$@\"; do case \"$a\" in --config=*) cfg=${a#--config=};; esac; done\nif [ \"$1\" = lsjson ]; then printf '[]\n'; exit 0; fi\nprintf 'x' >> \"$cfg\"\nexit 0",
        );
        let sink = ConfigSink::new(dir.join("Olyvo"), RcloneClient::with_executable(script));
        fs::write(sink.config_path(), b"BASE\n").unwrap();
        sink.write_and_probe(&request()).unwrap();
        // second write with a different remote name
        let mut second = request();
        second.confirmation.remote = "other_drive".to_owned();
        sink.write_and_probe(&second).unwrap();
        let all = backups(&dir.join("Olyvo"));
        assert_eq!(all.len(), 2, "backups must never be truncated");
        assert_eq!(fs::read(&all[0]).unwrap(), b"BASE\n");
        assert!(fs::read(&all[1]).unwrap().len() > b"BASE\n".len());
        assert!(matches!(
            sink.rollback_state(),
            RollbackState::Available { .. }
        ));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn suggest_oauth_remote_name_picks_unique_non_managed_slug() {
        assert_eq!(suggest_oauth_remote_name("drive", &[]), "google_drive");
        assert_eq!(
            suggest_oauth_remote_name("drive", &["google_drive".to_owned()]),
            "google_drive_2"
        );
        assert_eq!(
            suggest_oauth_remote_name(
                "onedrive",
                &["onedrive".to_owned(), "onedrive_2".to_owned()]
            ),
            "onedrive_3"
        );
        assert_eq!(suggest_oauth_remote_name("dropbox", &[]), "dropbox");
    }

    #[test]
    fn quick_oauth_request_debug_redacts_client_secrets_and_labels() {
        let req = QuickOAuthWriteRequest {
            backend: "drive".to_owned(),
            remote: Some("work_drive".to_owned()),
            scope: Some("drive.readonly".to_owned()),
            label: Some("SENTINEL_LABEL".to_owned()),
            client_id: Some("SENTINEL_CID".to_owned()),
            client_secret: Some("SENTINEL_CSEC".to_owned()),
            reauth: false,
        };
        let debug = format!("{req:?}");
        assert!(!debug.contains("SENTINEL"));
        assert!(debug.contains("has_client_id: true"));
        assert!(debug.contains("has_client_secret: true"));
    }

    #[cfg(unix)]
    #[test]
    fn quick_oauth_authorizes_creates_0600_config_and_live_probes() {
        let dir = temp_dir("quick-oauth-ok");
        fs::create_dir_all(&dir).unwrap();
        let script = shim(
            &dir,
            "for a in \"$@\"; do case \"$a\" in --config=*) cfg=${a#--config=};; esac; done\n\
             if [ \"$1\" = version ]; then printf 'rclone v1.76.0\\n'; exit 0; fi\n\
             if [ \"$2\" = authorize ]; then\n\
               printf 'Paste the following into your remote machine --->\\n{\"access_token\":\"tok_sentinel_1\",\"token_type\":\"Bearer\"}\\n<---End paste\\n'\n\
               exit 0\n\
             fi\n\
             if [ \"$1\" = config ] && [ \"$2\" = create ]; then\n\
               printf '[%s]\\ntype = %s\\n' \"$3\" \"$4\" >> \"$cfg\"\n\
               printf '{\"State\":\"\",\"Option\":null,\"Error\":\"\"}\\n'\n\
               exit 0\n\
             fi\n\
             if [ \"$1\" = lsjson ]; then printf '[]\\n'; exit 0; fi\n\
             exit 9",
        );
        let olyvo_dir = dir.join("Olyvo");
        let sink = ConfigSink::new(olyvo_dir.clone(), RcloneClient::with_executable(script));
        let (remote, outcome) = sink
            .authorize_and_probe_oauth(
                &QuickOAuthWriteRequest {
                    backend: "drive".to_owned(),
                    remote: None,
                    scope: Some("drive.readonly".to_owned()),
                    label: Some("个人网盘".to_owned()),
                    client_id: None,
                    client_secret: None,
                    reauth: false,
                },
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(remote, "google_drive");
        assert!(matches!(outcome, WriteOutcome::Applied { backup: None }));
        assert_eq!(
            fs::metadata(sink.config_path())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        let meta = crate::infra::app_owned_meta::load_remotes_meta(&olyvo_dir);
        assert_eq!(meta.get("google_drive").unwrap().backend, "drive");
        assert_eq!(
            meta.get("google_drive").unwrap().label.as_deref(),
            Some("个人网盘")
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn quick_oauth_refuses_conflict_before_opening_browser_and_rolls_back_probe_failure() {
        let dir = temp_dir("quick-oauth-rollback");
        fs::create_dir_all(&dir).unwrap();
        let auth_marker = dir.join("authorized");
        let probe_fail = dir.join("fail_probe");
        let script = shim(
            &dir,
            &format!(
                "for a in \"$@\"; do case \"$a\" in --config=*) cfg=${{a#--config=}};; esac; done\n\
                 if [ \"$1\" = version ]; then printf 'rclone v1.76.0\\n'; exit 0; fi\n\
                 if [ \"$2\" = authorize ]; then\n\
                   touch '{marker}'\n\
                   printf 'Paste the following into your remote machine --->\\n{{\"access_token\":\"tok_2\"}}\\n<---End paste\\n'\n\
                   exit 0\n\
                 fi\n\
                 if [ \"$1\" = config ]; then\n\
                   printf '[existing]\\ntype = local\\n[%s]\\ntype = dropbox\\n' \"$3\" > \"$cfg\"\n\
                   printf '{{\"State\":\"\",\"Option\":null,\"Error\":\"\"}}\\n'\n\
                   exit 0\n\
                 fi\n\
                 if [ \"$1\" = lsjson ]; then\n\
                   if [ -f '{fail_probe}' ]; then exit 4; fi\n\
                   printf '[]\\n'; exit 0\n\
                 fi\n\
                 exit 9",
                marker = auth_marker.display(),
                fail_probe = probe_fail.display(),
            ),
        );
        let olyvo_dir = dir.join("Olyvo");
        fs::create_dir_all(&olyvo_dir).unwrap();
        let sink = ConfigSink::new(olyvo_dir.clone(), RcloneClient::with_executable(script));
        fs::write(sink.config_path(), b"[existing]\ntype = local\n").unwrap();

        // Explicit duplicate remote name fails conflict check WITHOUT launching authorize.
        let err = sink
            .authorize_and_probe_oauth(
                &QuickOAuthWriteRequest {
                    backend: "dropbox".to_owned(),
                    remote: Some("existing".to_owned()),
                    scope: None,
                    label: None,
                    client_id: None,
                    client_secret: None,
                    reauth: false,
                },
                &AtomicBool::new(false),
            )
            .unwrap_err();
        assert_eq!(err, ConfigSinkError::RemoteConflict);
        assert!(!auth_marker.exists());

        // Probe failure after authorize restores exact 0600 backup without leaving unverified remote.
        fs::write(&probe_fail, b"1").unwrap();
        let err = sink
            .authorize_and_probe_oauth(
                &QuickOAuthWriteRequest {
                    backend: "dropbox".to_owned(),
                    remote: Some("work_box".to_owned()),
                    scope: None,
                    label: None,
                    client_id: None,
                    client_secret: None,
                    reauth: false,
                },
                &AtomicBool::new(false),
            )
            .unwrap_err();
        assert_eq!(err, ConfigSinkError::ProbeFailed);
        assert_eq!(
            fs::read(sink.config_path()).unwrap(),
            b"[existing]\ntype = local\n"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn quick_oauth_reauth_backs_up_updates_section_and_preserves_label() {
        let dir = temp_dir("quick-oauth-reauth");
        fs::create_dir_all(&dir).unwrap();
        let args_log = dir.join("args.log");
        let script = shim(
            &dir,
            &format!(
                "for a in \"$@\"; do case \"$a\" in --config=*) cfg=${{a#--config=}};; esac; done\n\
                 printf '%s\\n' \"$*\" >> '{log}'\n\
                 if [ \"$1\" = version ]; then printf 'rclone v1.76.0\\n'; exit 0; fi\n\
                 if [ \"$2\" = authorize ]; then\n\
                   printf 'Paste the following into your remote machine --->\\n{{\"access_token\":\"tok_rotated\"}}\\n<---End paste\\n'\n\
                   exit 0\n\
                 fi\n\
                 if [ \"$1\" = config ] && [ \"$2\" = update ]; then\n\
                   printf '[google_drive]\\ntype = drive\\ntoken = rotated\\n' > \"$cfg\"\n\
                   printf '{{\"State\":\"\",\"Option\":null,\"Error\":\"\"}}\\n'\n\
                   exit 0\n\
                 fi\n\
                 if [ \"$1\" = lsjson ]; then printf '[]\\n'; exit 0; fi\n\
                 exit 9",
                log = args_log.display(),
            ),
        );
        let olyvo_dir = dir.join("Olyvo");
        fs::create_dir_all(&olyvo_dir).unwrap();
        let sink = ConfigSink::new(olyvo_dir.clone(), RcloneClient::with_executable(script));
        fs::write(
            sink.config_path(),
            b"[google_drive]\ntype = drive\ntoken = old\n",
        )
        .unwrap();
        crate::infra::app_owned_meta::upsert_remote_meta(
            &olyvo_dir,
            "google_drive",
            crate::infra::app_owned_meta::RemoteMeta {
                backend: "drive".to_owned(),
                label: Some("保留的友好名".to_owned()),
            },
        )
        .unwrap();

        let (remote, outcome) = sink
            .authorize_and_probe_oauth(
                &QuickOAuthWriteRequest {
                    backend: "drive".to_owned(),
                    remote: Some("google_drive".to_owned()),
                    scope: Some("drive.readonly".to_owned()),
                    label: None,
                    client_id: Some("cid_custom".to_owned()),
                    client_secret: Some("csec_custom".to_owned()),
                    reauth: true,
                },
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(remote, "google_drive");
        let WriteOutcome::Applied { backup } = outcome;
        let backup = backup.expect("reauth must create immutable 0600 backup");
        assert_eq!(
            fs::read(&backup).unwrap(),
            b"[google_drive]\ntype = drive\ntoken = old\n"
        );
        let meta = crate::infra::app_owned_meta::load_remotes_meta(&olyvo_dir);
        assert_eq!(
            meta.get("google_drive").unwrap().label.as_deref(),
            Some("保留的友好名")
        );
        let log = fs::read_to_string(&args_log).unwrap();
        assert!(log.contains("--drive-scope=drive.readonly -- drive cid_custom csec_custom"));
        let _ = fs::remove_dir_all(&dir);
    }
}
