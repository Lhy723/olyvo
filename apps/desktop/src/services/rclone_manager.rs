//! Homebrew-backed rclone install and upgrade helpers.
//!
//! Olyvo does not bundle rclone. For a Mac with Homebrew, the normal way to
//! replace a missing or too-old rclone is to let Homebrew do it: brew install
//! rclone / brew upgrade rclone. We never overwrite Homebrew-owned files.
//! The caller runs this on the background executor and re-probes afterwards.

use crate::models::setup_model::{MINIMUM_VERSION, parse_version};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RcloneAction {
    Install,
    Upgrade,
}

impl RcloneAction {
    pub(crate) const fn command_args(self) -> [&'static str; 2] {
        match self {
            Self::Install => ["install", "rclone"],
            Self::Upgrade => ["upgrade", "rclone"],
        }
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Install => "通过 Homebrew 安装 rclone",
            Self::Upgrade => "通过 Homebrew 升级 rclone",
        }
    }
}

/// Decide what rclone needs: nothing, a fresh brew install, or a brew upgrade.
pub(crate) fn action_for_version(version: Option<&str>) -> Option<RcloneAction> {
    match version {
        None => Some(RcloneAction::Install),
        Some(raw) => match parse_version(raw) {
            Some(parsed) if parsed < MINIMUM_VERSION => Some(RcloneAction::Upgrade),
            _ => None,
        },
    }
}

/// Locate Homebrew without relying on a Finder-launched app's minimal PATH.
pub(crate) fn find_homebrew() -> Option<PathBuf> {
    let fixed = [
        Path::new("/opt/homebrew/bin/brew"),
        Path::new("/usr/local/bin/brew"),
    ];
    if let Some(path) = fixed.iter().find(|path| is_executable(path)) {
        return Some((*path).to_path_buf());
    }
    let path_var = std::env::var_os("PATH")?;
    std::env::split_paths(&path_var)
        .map(|dir| dir.join("brew"))
        .find(|candidate| is_executable(candidate))
}

fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Run the Homebrew action to completion. This is deliberately blocking; call
/// it from a background task only. It never accepts arbitrary arguments,
/// never uses a shell, and returns only a fixed user-facing result.
pub(crate) fn run_homebrew_action(action: RcloneAction) -> Result<(), String> {
    let Some(brew) = find_homebrew() else {
        return Err(
            "未检测到 Homebrew。请安装 Homebrew，或手动安装 rclone 1.76.0 或更高版本。".to_owned(),
        );
    };
    if action == RcloneAction::Upgrade {
        let listed = Command::new(&brew)
            .args(["list", "--versions", "rclone"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        if !listed.is_ok_and(|status| status.success()) {
            return Err("当前 rclone 不是由 Homebrew 管理的，不能用 brew upgrade 升级。请手动更新或安装官方版本。".to_owned());
        }
    }
    let output = Command::new(&brew)
        .args(action.command_args())
        .env("HOMEBREW_NO_AUTO_UPDATE", "1")
        .env("HOMEBREW_NO_ANALYTICS", "1")
        .env("HOMEBREW_NO_INSTALL_CLEANUP", "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output();
    let status = match output {
        Ok(output) => output.status,
        Err(_) => return Err("无法启动 Homebrew。请确认 Homebrew 可正常使用后重试。".to_owned()),
    };
    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "Homebrew {} rclone 未成功（退出码 {}）。请在终端运行 brew {} rclone 查看详细原因。",
            if action == RcloneAction::Install {
                "install"
            } else {
                "upgrade"
            },
            status.code().unwrap_or(-1),
            if action == RcloneAction::Install {
                "install"
            } else {
                "upgrade"
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chooses_install_upgrade_or_nothing_from_the_probe_version() {
        assert_eq!(action_for_version(None), Some(RcloneAction::Install));
        assert_eq!(
            action_for_version(Some("v1.75.9")),
            Some(RcloneAction::Upgrade)
        );
        assert_eq!(action_for_version(Some("v1.76.0")), None);
        assert_eq!(action_for_version(Some("v1.76.1")), None);
        assert_eq!(action_for_version(Some("rclone v1.76.0")), None);
        assert_eq!(action_for_version(Some("not a version")), None);
    }

    #[test]
    fn command_args_are_fixed_and_never_shell() {
        assert_eq!(RcloneAction::Install.command_args(), ["install", "rclone"]);
        assert_eq!(RcloneAction::Upgrade.command_args(), ["upgrade", "rclone"]);
    }
}
