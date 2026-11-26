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
use olyvo_rclone::{AppOwnedConfigPath, AppOwnedConfigRequest, AppOwnedRclone, RcloneClient};
use std::{
    error::Error,
    fmt, fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

mod backup;
mod oauth;
mod sink;

#[cfg(test)]
mod tests;

use self::backup::{
    contains_remote, ensure_data_dir, ensure_private_file, newest_backup, read_snapshot,
    section_headers, write_private_file,
};
pub use self::sink::{ConfigSink, QuickOAuthWriteRequest, WriteOutcome, WriteRequest};
use self::sink::{map_adapter_error, next_backup_generation, options_from};

pub const CONFIG_FILE_NAME: &str = "rclone.conf";
pub const BACKUP_PREFIX: &str = "rclone.conf.olyvo-backup.";

/// What rollback can actually restore right now. Reported honestly so the UI
/// never claims an accurate rollback when no immutable backup exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RollbackState {
    Available { path: PathBuf },
    NoBackup,
    Unavailable { reason: &'static str },
}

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
        ensure_data_dir(&self.directory)?;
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

        ensure_data_dir(&self.directory)?;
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

    /// Approved removal of one app-owned remote. The same immutable-backup and
    /// rollback rules apply; `rclone config delete` can never address a
    /// managed `olyvo_*` remote name.
    pub fn delete_remote(&self, remote: &str) -> Result<WriteOutcome, ConfigSinkError> {
        self.cancel.store(false, Ordering::Relaxed);
        let client = self.client()?;
        let config_path = self.config_path();
        ensure_data_dir(&self.directory)?;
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
