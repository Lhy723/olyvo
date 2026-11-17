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

use crate::backend_config_model::ConfigConfirmResult;
use olyvo_rclone::{AppOwnedConfigError, AppOwnedConfigRequest, AppOwnedRclone, RcloneClient};
use std::{
    collections::BTreeMap,
    error::Error,
    fmt,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

pub const CONFIG_FILE_NAME: &str = "rclone.conf";
pub const BACKUP_FILE_NAME: &str = "rclone.conf.olyvo-backup";

/// Safe errors shown to the user. Each explains what happened, what was
/// preserved and what to try; no raw stderr or secret is included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigSinkError {
    InvalidDraft,
    RemoteConflict,
    MissingSecret,
    RcloneMissing,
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
            Self::BackupFailed => {
                "写前备份失败，已停止写入。原配置保持不变；请检查应用数据目录权限和磁盘空间后重试。"
            }
            Self::WriteFailed => {
                "rclone 拒绝写入配置。原配置已从备份恢复；请检查字段和后端要求后重试。"
            }
            Self::RollbackFailed => {
                "写入失败，且自动恢复备份也失败了。请保留应用数据目录并联系支持；不要手动删除备份文件。"
            }
            Self::PermissionDenied => {
                "没有权限访问应用独占配置目录。请检查 ~/Library/Application Support/Olyvo 的权限后重试；原配置保持不变。"
            }
            Self::UnexpectedChange => {
                "配置在写入期间发生变化，已停止操作。请重试；如果连续出现，请检查是否有其他程序同时在修改该文件。"
            }
            Self::ProbeFailed => {
                "配置已写入，但 live probe 没有通过，因此不会显示为已连接。请检查网络和后端凭据后重试连接。"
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
    pub secrets: BTreeMap<crate::backend_config_model::OptionId, String>,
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

/// I/O result of a config change. No secret or config content is carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteOutcome {
    Applied { backed_up: bool },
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

    fn client(&self) -> Result<AppOwnedRclone, ConfigSinkError> {
        AppOwnedRclone::new(self.client.clone(), self.config_path())
            .map_err(|_| ConfigSinkError::InvalidDraft)
    }

    /// Write one confirmed remote. Sequence: validate → private dir → conflict
    /// check → optional `0600` backup → rclone config create → verify file
    /// changed → live probe. Any failure after a backup restores it; a failed
    /// rollback is reported distinctly and never described as success.
    pub fn write_and_probe(&self, request: &WriteRequest) -> Result<WriteOutcome, ConfigSinkError> {
        self.cancel
            .store(false, std::sync::atomic::Ordering::Relaxed);
        let client = self.client()?;
        let options = options_from(request)?;
        let config_path = self.config_path();
        let backup_path = self.directory.join(BACKUP_FILE_NAME);

        ensure_private_dir(&self.directory)?;
        let before = read_snapshot(&config_path)?;
        if contains_remote(before.as_deref(), &request.confirmation.remote) {
            return Err(ConfigSinkError::RemoteConflict);
        }

        let backed_up = if let Some(bytes) = &before {
            match write_private_file(&backup_path, bytes) {
                Ok(()) => true,
                Err(ConfigSinkError::PermissionDenied) => {
                    return Err(ConfigSinkError::BackupFailed);
                }
                Err(_) => return Err(ConfigSinkError::BackupFailed),
            }
        } else {
            false
        };

        let adapter_request = AppOwnedConfigRequest {
            backend: request.confirmation.backend.clone(),
            remote: request.confirmation.remote.clone(),
            options,
        };
        if let Err(error) = client.create_remote(&adapter_request, &self.cancel) {
            return Err(self.finish_failure(
                backed_up,
                before.as_deref(),
                map_adapter_error(error),
            ));
        }
        let after = read_snapshot(&config_path)
            .map_err(|error| self.finish_failure(backed_up, before.as_deref(), error))?;
        if after.as_deref() == before.as_deref() {
            return Err(self.finish_failure(
                backed_up,
                before.as_deref(),
                ConfigSinkError::UnexpectedChange,
            ));
        }
        // Live evidence only: a written config entry is never "connected".
        client
            .probe(&request.confirmation.remote, &self.cancel)
            .map_err(|_| ConfigSinkError::ProbeFailed)?;
        Ok(WriteOutcome::Applied { backed_up })
    }

    /// Approved removal of one app-owned remote. The same backup and rollback
    /// rules apply; `rclone config delete` is the only destructive command and
    /// it can never address a managed `olyvo_*` remote name.
    pub fn delete_remote(&self, remote: &str) -> Result<WriteOutcome, ConfigSinkError> {
        self.cancel
            .store(false, std::sync::atomic::Ordering::Relaxed);
        let client = self.client()?;
        let config_path = self.config_path();
        let backup_path = self.directory.join(BACKUP_FILE_NAME);
        ensure_private_dir(&self.directory)?;
        let before = read_snapshot(&config_path)?;
        if !contains_remote(before.as_deref(), remote) {
            return Err(ConfigSinkError::InvalidDraft);
        }
        let backed_up =
            match write_private_file(&backup_path, before.as_deref().unwrap_or_default()) {
                Ok(()) => true,
                Err(_) => return Err(ConfigSinkError::BackupFailed),
            };
        if let Err(error) = client.delete_remote(remote, &self.cancel) {
            return Err(self.finish_failure(
                backed_up,
                before.as_deref(),
                map_adapter_error(error),
            ));
        }
        let after = read_snapshot(&config_path)
            .map_err(|error| self.finish_failure(backed_up, before.as_deref(), error))?;
        if after.as_deref() == before.as_deref() {
            return Err(self.finish_failure(
                backed_up,
                before.as_deref(),
                ConfigSinkError::UnexpectedChange,
            ));
        }
        Ok(WriteOutcome::Applied { backed_up })
    }

    /// List remote names for the management UI without exposing any values.
    pub fn list_remotes(&self) -> Result<Vec<String>, ConfigSinkError> {
        self.client()?
            .list_remotes(&self.cancel)
            .map_err(map_adapter_error)
    }

    /// User-confirmed rollback to the last `0600` backup. Never automatic.
    pub fn rollback(&self) -> Result<(), ConfigSinkError> {
        let backup_path = self.directory.join(BACKUP_FILE_NAME);
        let bytes = fs::read(&backup_path).map_err(|_| ConfigSinkError::BackupFailed)?;
        ensure_private_file(&backup_path)?;
        write_private_file(&self.config_path(), &bytes)?;
        Ok(())
    }

    fn finish_failure(
        &self,
        backed_up: bool,
        before: Option<&[u8]>,
        error: ConfigSinkError,
    ) -> ConfigSinkError {
        if backed_up {
            if let Some(bytes) = before
                && write_private_file(&self.config_path(), bytes).is_ok()
            {
                return error;
            }
            ConfigSinkError::RollbackFailed
        } else {
            error
        }
    }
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
        if !crate::backend_config_model::valid_remote_name(&request.confirmation.remote) {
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

fn map_adapter_error(error: AppOwnedConfigError) -> ConfigSinkError {
    use AppOwnedConfigError as E;
    match error {
        E::InvalidPath(_) | E::InvalidRemoteName | E::InvalidBackendName | E::InvalidOption => {
            ConfigSinkError::InvalidDraft
        }
        E::RcloneUnavailable => ConfigSinkError::RcloneMissing,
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
fn contains_remote(bytes: Option<&[u8]>, remote: &str) -> bool {
    let Some(bytes) = bytes else {
        return false;
    };
    let target = format!("[{remote}]");
    String::from_utf8_lossy(bytes)
        .lines()
        .any(|line| line.trim() == target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend_config_model::{ConfirmationValue, OptionId};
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
    fn creates_private_directory_and_backs_up_existing_config() {
        let dir = temp_dir("private");
        fs::create_dir_all(&dir).unwrap();
        let script = shim(
            &dir,
            "for a in \"$@\"; do case \"$a\" in --config=*) cfg=${a#--config=};; esac; done\nif [ \"$1\" = lsjson ]; then printf '[]\n'; exit 0; fi\nprintf '[my_drive]\\ntype = webdav\\n' >> \"$cfg\"\nexit 0",
        );
        let sink = ConfigSink::new(dir.join("Olyvo"), RcloneClient::with_executable(script));
        fs::create_dir_all(dir.join("Olyvo")).unwrap();
        fs::write(sink.config_path(), b"[existing]\ntype = local\n").unwrap();
        let result = sink.write_and_probe(&request()).unwrap();
        assert_eq!(result, WriteOutcome::Applied { backed_up: true });
        let metadata = fs::metadata(dir.join("Olyvo")).unwrap();
        assert_eq!(metadata.permissions().mode() & 0o777, 0o700);
        let config = fs::read(sink.config_path()).unwrap();
        let backup = fs::read(dir.join("Olyvo").join(BACKUP_FILE_NAME)).unwrap();
        for path in [sink.config_path(), dir.join("Olyvo").join(BACKUP_FILE_NAME)] {
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        assert!(String::from_utf8_lossy(&backup).contains("[existing]"));
        assert!(String::from_utf8_lossy(&config).contains("[my_drive]"));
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

    #[cfg(unix)]
    #[test]
    fn failed_backup_aborts_the_write() {
        let dir = temp_dir("backup-fail");
        fs::create_dir_all(dir.join("Olyvo")).unwrap();
        fs::write(dir.join("Olyvo").join(CONFIG_FILE_NAME), b"[keep]\n").unwrap();
        fs::write(
            dir.join("Olyvo").join(BACKUP_FILE_NAME),
            b"unrelated content",
        )
        .unwrap();
        fs::set_permissions(
            dir.join("Olyvo").join(BACKUP_FILE_NAME),
            fs::Permissions::from_mode(0o400),
        )
        .unwrap();
        let script = shim(&dir, "exit 0");
        let sink = ConfigSink::new(dir.join("Olyvo"), RcloneClient::with_executable(script));
        // The sink's private-file hardening narrows the existing backup before
        // writing, so make the directory read-only to force a real failure.
        fs::set_permissions(dir.join("Olyvo"), fs::Permissions::from_mode(0o500)).unwrap();
        let error = sink.write_and_probe(&request()).unwrap_err();
        assert!(matches!(
            error,
            ConfigSinkError::BackupFailed | ConfigSinkError::PermissionDenied
        ));
        fs::set_permissions(dir.join("Olyvo"), fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            fs::read(dir.join("Olyvo").join(CONFIG_FILE_NAME)).unwrap(),
            b"[keep]\n"
        );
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
        assert_eq!(
            sink.delete_remote("my_drive"),
            Ok(WriteOutcome::Applied { backed_up: true })
        );
        let backup = fs::read(dir.join("Olyvo").join(BACKUP_FILE_NAME)).unwrap();
        assert!(String::from_utf8_lossy(&backup).contains("[my_drive]"));
        assert_eq!(
            fs::metadata(dir.join("Olyvo").join(BACKUP_FILE_NAME))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            sink.delete_remote("missing"),
            Err(ConfigSinkError::InvalidDraft)
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
