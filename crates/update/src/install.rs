//! Transactional install helper for a verified Olyvo.app update.
//!
//! The running app writes an InstallRequest and launches the same binary with
//! --olyvo-apply-update <request.json> before quitting. The helper waits for
//! the old process to exit, renames Olyvo.app to a sibling backup, moves the
//! verified staged bundle into place, launches the new bundle with a
//! confirmation-file argument, and rolls back if that confirmation does not
//! arrive. A small JSON notice in the updates state directory reports the last
//! outcome to the relaunched app.

use crate::Version;
use crate::bundle::{BundleError, inspect_app_bundle};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const INSTALL_REQUEST_SCHEMA: u32 = 1;
pub const RESULT_NOTICE_SCHEMA: u32 = 1;
pub const RESULT_NOTICE_FILE: &str = "last-result.json";
pub const UPDATE_APPLY_ARG: &str = "--olyvo-apply-update";
pub const UPDATE_CONFIRM_ARG: &str = "--olyvo-update-confirm";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct InstallRequest {
    pub schema: u32,
    pub old_pid: u32,
    pub old_bundle: PathBuf,
    pub staged_bundle: PathBuf,
    pub state_dir: PathBuf,
    pub version: String,
    pub token: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NoticeOutcome {
    Installed,
    RolledBack,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct UpdateResultNotice {
    pub schema: u32,
    pub outcome: NoticeOutcome,
    pub version: String,
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallError {
    InvalidRequest(String),
    Io(String),
    Bundle(BundleError),
    ParentDidNotExit,
    RolledBack(String),
    InstallFailed(String),
}

impl fmt::Display for InstallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRequest(reason) => write!(f, "更新安装请求无效：{reason}"),
            Self::Io(detail) => write!(f, "更新安装文件操作失败：{detail}"),
            Self::Bundle(err) => write!(f, "更新包无效：{err}"),
            Self::ParentDidNotExit => write!(f, "旧版本没有按时退出，未改动任何文件。"),
            Self::RolledBack(reason) => write!(f, "新版本启动确认失败，已恢复原版本：{reason}"),
            Self::InstallFailed(reason) => write!(f, "更新安装失败：{reason}"),
        }
    }
}

impl std::error::Error for InstallError {}

impl From<BundleError> for InstallError {
    fn from(value: BundleError) -> Self {
        Self::Bundle(value)
    }
}

fn io_error(err: std::io::Error) -> InstallError {
    InstallError::Io(err.to_string())
}

#[derive(Debug, Clone, Copy)]
pub struct ApplyOptions {
    pub parent_exit_timeout: Duration,
    pub confirm_timeout: Duration,
    pub poll_interval: Duration,
}

impl Default for ApplyOptions {
    fn default() -> Self {
        Self {
            parent_exit_timeout: Duration::from_secs(15),
            confirm_timeout: Duration::from_secs(30),
            poll_interval: Duration::from_millis(100),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenRequest {
    pub request_path: PathBuf,
    pub confirmation_path: PathBuf,
}

/// Generate a fresh request in the update state directory. The old app reads
/// this result and spawns itself with UPDATE_APPLY_ARG.
pub fn write_install_request(
    state_dir: &Path,
    old_pid: u32,
    old_bundle: &Path,
    staged_bundle: &Path,
    version: &str,
) -> Result<WrittenRequest, InstallError> {
    let token = format!("{}-{}", old_pid, unix_nanos());
    let request = InstallRequest {
        schema: INSTALL_REQUEST_SCHEMA,
        old_pid,
        old_bundle: old_bundle.to_path_buf(),
        staged_bundle: staged_bundle.to_path_buf(),
        state_dir: state_dir.to_path_buf(),
        version: version.to_owned(),
        token: token.clone(),
    };
    fs::create_dir_all(state_dir).map_err(io_error)?;
    let request_path = state_dir.join(format!("apply-{token}.json"));
    let data = serde_json::to_vec(&request)
        .map_err(|err| InstallError::InvalidRequest(err.to_string()))?;
    write_private_new(&request_path, &data)?;
    Ok(WrittenRequest {
        request_path,
        confirmation_path: state_dir.join(format!("confirm-{token}")),
    })
}

pub fn confirmation_path(state_dir: &Path, token: &str) -> PathBuf {
    state_dir.join(format!("confirm-{token}"))
}

fn unix_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos())
}

fn write_private_new(path: &Path, bytes: &[u8]) -> Result<(), InstallError> {
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt as _;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(path).map_err(io_error)?;
    file.write_all(bytes).map_err(io_error)?;
    file.flush().map_err(io_error)?;
    Ok(())
}

fn write_notice(
    state_dir: &Path,
    outcome: NoticeOutcome,
    version: &str,
    message: Option<String>,
) -> Result<(), InstallError> {
    let notice = UpdateResultNotice {
        schema: RESULT_NOTICE_SCHEMA,
        outcome,
        version: version.to_owned(),
        message,
    };
    let data = serde_json::to_vec(&notice).map_err(|err| InstallError::Io(err.to_string()))?;
    let tmp = state_dir.join(format!("last-result.tmp-{}", std::process::id()));
    let final_path = state_dir.join(RESULT_NOTICE_FILE);
    let _ = fs::remove_file(&tmp);
    write_private_new(&tmp, &data)?;
    fs::rename(&tmp, &final_path).map_err(io_error)?;
    Ok(())
}

/// Read and remove the last install outcome notice, if one exists. Called once
/// when the desktop process starts.
pub fn take_notice(state_dir: &Path) -> Option<UpdateResultNotice> {
    let path = state_dir.join(RESULT_NOTICE_FILE);
    let data = fs::read(&path).ok()?;
    let _ = fs::remove_file(&path);
    serde_json::from_slice(&data).ok()
}

/// Read a request JSON file and apply it. Returns Ok after the new app
/// confirms its first window opened. On failure before or after the swap the
/// original app is relaunched when possible.
pub fn apply_update(request_path: &Path, options: ApplyOptions) -> Result<(), InstallError> {
    let raw =
        fs::read(request_path).map_err(|err| InstallError::InvalidRequest(err.to_string()))?;
    if raw.len() > 64 * 1024 {
        return Err(InstallError::InvalidRequest("请求文件过大".to_owned()));
    }
    let request: InstallRequest = serde_json::from_slice(&raw)
        .map_err(|_| InstallError::InvalidRequest("请求 JSON 无效".to_owned()))?;
    if request.schema != INSTALL_REQUEST_SCHEMA {
        return Err(InstallError::InvalidRequest("schema 不受支持".to_owned()));
    }
    validate_token(&request.token)?;
    let expected = Version::parse(&request.version)
        .ok_or_else(|| InstallError::InvalidRequest("version 无效".to_owned()))?;

    let state_dir = fs::canonicalize(&request.state_dir).map_err(io_error)?;
    let old_bundle = fs::canonicalize(&request.old_bundle).map_err(io_error)?;
    let staged_bundle = fs::canonicalize(&request.staged_bundle).map_err(io_error)?;
    if !staged_bundle.starts_with(&state_dir) || staged_bundle == old_bundle {
        return Err(InstallError::InvalidRequest(
            "暂存路径不在更新目录内".to_owned(),
        ));
    }
    let staging_root = staged_bundle
        .parent()
        .and_then(|parent| parent.parent())
        .map(Path::to_path_buf)
        .filter(|root| root.starts_with(&state_dir) && root != &state_dir);
    if old_bundle.extension().and_then(|s| s.to_str()) != Some("app") {
        return Err(InstallError::InvalidRequest("旧路径不是 .app".to_owned()));
    }
    let old_name = old_bundle
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| InstallError::InvalidRequest("旧路径没有文件名".to_owned()))?
        .to_owned();
    let old_info = inspect_app_bundle(&old_bundle)?;
    let staged_info = inspect_app_bundle(&staged_bundle)?;
    if staged_info.version != expected {
        return Err(InstallError::InvalidRequest(
            "暂存版本与请求不一致".to_owned(),
        ));
    }
    if old_info.version == expected {
        return Err(InstallError::InvalidRequest(
            "待安装版本与当前版本相同".to_owned(),
        ));
    }
    let backup = old_bundle.with_file_name(format!(".{old_name}.olyvo-old-{}", request.token));
    if backup.exists() {
        return Err(InstallError::InvalidRequest("备份路径已存在".to_owned()));
    }
    let confirm = confirmation_path(&state_dir, &request.token);
    let _ = fs::remove_file(&confirm);

    let old_exe = old_bundle.join("Contents/MacOS").join(&old_info.executable);
    if request.old_pid != 0 && pid_exists(request.old_pid) {
        let deadline = Instant::now() + options.parent_exit_timeout;
        while pid_exists(request.old_pid) {
            if Instant::now() >= deadline {
                let _ = write_notice(
                    &state_dir,
                    NoticeOutcome::Failed,
                    &request.version,
                    Some("旧版本没有按时退出".to_owned()),
                );
                return Err(InstallError::ParentDidNotExit);
            }
            std::thread::sleep(options.poll_interval.min(Duration::from_millis(100)));
        }
    }

    // First half of the swap: move the old bundle aside, then the staged one in.
    if let Err(err) = fs::rename(&old_bundle, &backup) {
        let _ = write_notice(
            &state_dir,
            NoticeOutcome::Failed,
            &request.version,
            Some("无法替换应用目录".to_owned()),
        );
        let _ = spawn_relaunch(&old_exe, &state_dir, &request.version);
        return Err(InstallError::InstallFailed(format!(
            "无法移动旧版本：{err}"
        )));
    }
    if let Err(err) = fs::rename(&staged_bundle, &old_bundle) {
        let _ = fs::rename(&backup, &old_bundle);
        let _ = write_notice(
            &state_dir,
            NoticeOutcome::Failed,
            &request.version,
            Some("无法写入新版本".to_owned()),
        );
        let _ = spawn_relaunch(&old_exe, &state_dir, &request.version);
        return Err(InstallError::InstallFailed(format!(
            "无法移动新版本：{err}"
        )));
    }

    // From here the new bundle is in place. Tell the new process what is about
    // to happen so it can display "已更新至 vX" when it starts.
    let _ = write_notice(&state_dir, NoticeOutcome::Installed, &request.version, None);

    let mut child = match Command::new(
        old_bundle
            .join("Contents/MacOS")
            .join(&staged_info.executable),
    )
    .arg(UPDATE_CONFIRM_ARG)
    .arg(&confirm)
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .spawn()
    {
        Ok(child) => child,
        Err(err) => {
            rollback_after_failed_launch(
                &state_dir,
                &old_bundle,
                &backup,
                &staged_bundle,
                &request.version,
                &old_exe,
                &err.to_string(),
            );
            return Err(InstallError::RolledBack(err.to_string()));
        }
    };

    let deadline = Instant::now() + options.confirm_timeout;
    loop {
        if confirm.exists() {
            let _ = fs::remove_file(&confirm);
            let _ = fs::remove_dir_all(&backup);
            let _ = fs::remove_file(request_path);
            if let Some(root) = &staging_root {
                let _ = fs::remove_dir_all(root);
            }
            let _ = child.try_wait();
            return Ok(());
        }
        if let Ok(Some(status)) = child.try_wait() {
            rollback_after_failed_launch(
                &state_dir,
                &old_bundle,
                &backup,
                &staged_bundle,
                &request.version,
                &old_exe,
                &format!("新版本退出：{status}"),
            );
            return Err(InstallError::RolledBack(format!(
                "新版本提前退出：{status}"
            )));
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            rollback_after_failed_launch(
                &state_dir,
                &old_bundle,
                &backup,
                &staged_bundle,
                &request.version,
                &old_exe,
                "等待启动确认超时",
            );
            return Err(InstallError::RolledBack("等待启动确认超时".to_owned()));
        }
        std::thread::sleep(options.poll_interval.min(Duration::from_millis(200)));
    }
}

fn validate_token(token: &str) -> Result<(), InstallError> {
    if token.is_empty()
        || token.len() > 80
        || !token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(InstallError::InvalidRequest("token 无效".to_owned()));
    }
    Ok(())
}

#[cfg(unix)]
fn pid_exists(pid: u32) -> bool {
    Command::new("/bin/kill")
        .arg("-0")
        .arg(pid.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn pid_exists(_pid: u32) -> bool {
    false
}

fn rollback_after_failed_launch(
    state_dir: &Path,
    old_bundle: &Path,
    backup: &Path,
    staged_bundle: &Path,
    version: &str,
    old_exe: &Path,
    reason: &str,
) {
    // Move the failed new bundle aside so the original can be restored.
    let failed = staged_bundle.with_file_name(format!("{}-failed", std::process::id()));
    let _ = fs::remove_dir_all(&failed);
    let moved_new = fs::rename(old_bundle, &failed).is_ok();
    let restored = if moved_new {
        fs::rename(backup, old_bundle).is_ok()
    } else {
        false
    };
    if restored {
        let _ = fs::remove_dir_all(&failed);
        let _ = write_notice(
            state_dir,
            NoticeOutcome::RolledBack,
            version,
            Some(reason.to_owned()),
        );
        let _ = spawn_relaunch(old_exe, state_dir, version);
    } else {
        let _ = write_notice(
            state_dir,
            NoticeOutcome::Failed,
            version,
            Some("恢复原版本失败，请从备份恢复".to_owned()),
        );
    }
}

fn spawn_relaunch(exe: &Path, state_dir: &Path, version: &str) -> std::io::Result<Child> {
    let _ = state_dir;
    let _ = version;
    Command::new(exe)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle::APP_BUNDLE_NAME;
    use std::os::unix::fs::PermissionsExt as _;

    fn write_bundle(root: &Path, version: &str, script: &str) -> PathBuf {
        let app = root.join(APP_BUNDLE_NAME);
        let contents = app.join("Contents");
        let macos = contents.join("MacOS");
        fs::create_dir_all(&macos).unwrap();
        fs::write(
            contents.join("Info.plist"),
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict><key>CFBundleIdentifier</key><string>app.olyvo.desktop</string><key>CFBundleShortVersionString</key><string>{version}</string><key>CFBundleExecutable</key><string>olyvo-desktop</string></dict></plist>\n"
            ),
        )
        .unwrap();
        let exe = macos.join("olyvo-desktop");
        fs::write(&exe, script).unwrap();
        let mut perms = fs::metadata(&exe).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&exe, perms).unwrap();
        app
    }

    fn fixture(root: &Path, staging_script: &str) -> (PathBuf, PathBuf, PathBuf) {
        let state = root.join("updates");
        let staging_root = state.join("staging").join("token-1");
        let old = root.join("Applications").join("Olyvo.app");
        fs::create_dir_all(&state).unwrap();
        let _old_app = write_bundle(&root.join("Applications"), "0.1.0", "#!/bin/sh\nexit 0\n");
        let staged_holder = write_bundle(&staging_root, "0.2.0", staging_script);
        (state, old, staged_holder)
    }

    #[test]
    fn install_succeeds_after_new_bundle_confirms() {
        let root = std::env::temp_dir().join(format!("olyvo-install-ok-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let (state, old, staged) = fixture(&root, "#!/bin/sh\nprintf ok > \"$2\"\nexit 0\n");
        let written = write_install_request(&state, 0, &old, &staged, "0.2.0").unwrap();
        apply_update(
            &written.request_path,
            ApplyOptions {
                parent_exit_timeout: Duration::from_millis(50),
                confirm_timeout: Duration::from_secs(2),
                poll_interval: Duration::from_millis(10),
            },
        )
        .unwrap();
        assert_eq!(
            inspect_app_bundle(&old).unwrap().version,
            Version::new(0, 2, 0)
        );
        let notice = take_notice(&state).expect("installed notice for the next app");
        assert_eq!(notice.outcome, NoticeOutcome::Installed);
        assert_eq!(notice.version, "0.2.0");
        assert!(take_notice(&state).is_none());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn install_rolls_back_when_new_bundle_never_confirms() {
        let root =
            std::env::temp_dir().join(format!("olyvo-install-rollback-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let (state, old, staged) = fixture(&root, "#!/bin/sh\nexit 3\n");
        let written = write_install_request(&state, 0, &old, &staged, "0.2.0").unwrap();
        let result = apply_update(
            &written.request_path,
            ApplyOptions {
                parent_exit_timeout: Duration::from_millis(50),
                confirm_timeout: Duration::from_secs(2),
                poll_interval: Duration::from_millis(10),
            },
        );
        assert!(matches!(result, Err(InstallError::RolledBack(_))));
        assert_eq!(
            inspect_app_bundle(&old).unwrap().version,
            Version::new(0, 1, 0)
        );
        let notice = take_notice(&state).expect("rollback notice");
        assert_eq!(notice.outcome, NoticeOutcome::RolledBack);
        assert_eq!(notice.version, "0.2.0");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_wrong_staged_version_is_rejected_before_any_swap() {
        let root = std::env::temp_dir().join(format!("olyvo-install-bad-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let (state, old, staged) = fixture(&root, "#!/bin/sh\nexit 0\n");
        let written = write_install_request(&state, 0, &old, &staged, "0.9.0").unwrap();
        let result = apply_update(&written.request_path, ApplyOptions::default());
        assert!(matches!(result, Err(InstallError::InvalidRequest(_))));
        assert_eq!(
            inspect_app_bundle(&old).unwrap().version,
            Version::new(0, 1, 0)
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn notices_are_consumed_once() {
        let root =
            std::env::temp_dir().join(format!("olyvo-install-notice-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        write_notice(&root, NoticeOutcome::Installed, "0.2.0", None).unwrap();
        assert_eq!(
            take_notice(&root).unwrap().outcome,
            NoticeOutcome::Installed
        );
        assert!(take_notice(&root).is_none());
        fs::remove_dir_all(&root).unwrap();
    }
}
