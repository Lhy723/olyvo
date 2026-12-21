//! Homebrew-backed rclone install and upgrade helpers.
//!
//! Olyvo does not bundle rclone. For a Mac with Homebrew, the normal way to
//! replace a missing or too-old rclone is to let Homebrew do it: brew install
//! rclone / brew upgrade rclone. We never overwrite Homebrew-owned files.
//! The caller runs this on the background executor and re-probes afterwards.

use crate::models::setup_model::{MINIMUM_VERSION, parse_version};
use serde_json::Value;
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

/// Fixed Homebrew argv for the read-only update check. The caller never
/// accepts arbitrary arguments and never runs through a shell.
pub(crate) const CHECK_LIST_ARGS: [&str; 3] = ["list", "--versions", "rclone"];
pub(crate) const CHECK_OUTDATED_ARGS: [&str; 3] = ["outdated", "--quiet", "rclone"];
pub(crate) const CHECK_INFO_ARGS: [&str; 4] = ["info", "--json=v2", "--formula", "rclone"];

/// Honest result of the Homebrew-backed rclone update check. Only variants
/// backed by actual Homebrew output are reported; unknown versions are never
/// invented.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RcloneUpdateCheck {
    UpToDate {
        installed: String,
    },
    UpdateAvailable {
        installed: String,
        latest: Option<String>,
    },
    HomebrewMissing,
    NotBrewManaged,
    Failed(&'static str),
}

impl RcloneUpdateCheck {
    pub(crate) const fn title(&self) -> &'static str {
        match self {
            Self::UpToDate { .. } => "rclone 更新检查",
            Self::UpdateAvailable { .. } => "发现 rclone 更新",
            Self::HomebrewMissing | Self::NotBrewManaged => "无法通过 Homebrew 检查更新",
            Self::Failed(_) => "检查 rclone 更新失败",
        }
    }

    pub(crate) fn message(&self) -> String {
        match self {
            Self::UpToDate { installed } => {
                format!("Homebrew 报告已安装的 rclone {installed} 已是最新版本。")
            }
            Self::UpdateAvailable {
                installed,
                latest: Some(latest),
            } => format!(
                "Homebrew 报告 rclone 有新版本：已安装 {installed}，最新 {latest}。"
            ),
            Self::UpdateAvailable {
                installed,
                latest: None,
            } => format!("Homebrew 报告 rclone 有新版本可升级（已安装 {installed}）。"),
            Self::HomebrewMissing => {
                "未检测到 Homebrew，无法检查 rclone 更新。请安装 Homebrew，或从 rclone.org 手动更新。".to_owned()
            }
            Self::NotBrewManaged => {
                "当前 rclone 不是由 Homebrew 管理的，无法通过 Homebrew 检查更新。请手动更新官方版本。".to_owned()
            }
            Self::Failed(message) => (*message).to_owned(),
        }
    }

    pub(crate) const fn is_update_available(&self) -> bool {
        matches!(self, Self::UpdateAvailable { .. })
    }
}

/// Parses `brew list --versions rclone` output such as `rclone 1.76.1` into
/// the installed version token. Returns `None` when the formula is absent.
pub(crate) fn parse_brew_installed_version(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        let formula = parts.next()?;
        if !formula.eq_ignore_ascii_case("rclone") {
            return None;
        }
        parts
            .last()
            .map(str::to_owned)
            .filter(|version| !version.is_empty() && version.len() <= 48)
    })
}

/// Parses `brew outdated --quiet rclone`: a line naming `rclone` means the
/// installed formula is behind Homebrew's recorded latest version.
pub(crate) fn parse_brew_outdated_quiet(output: &str) -> bool {
    output
        .lines()
        .any(|line| line.trim().eq_ignore_ascii_case("rclone"))
}

/// Parses the stable version of the `rclone` formula from
/// `brew info --json=v2 --formula rclone`. Missing or malformed JSON yields
/// `None` rather than an invented version.
pub(crate) fn parse_brew_latest_version(json: &str) -> Option<String> {
    let value: Value = serde_json::from_str(json).ok()?;
    let formula = value.get("formulae")?.as_array()?.iter().find(|formula| {
        formula
            .get("name")
            .and_then(Value::as_str)
            .is_some_and(|name| name.eq_ignore_ascii_case("rclone"))
    })?;
    let stable = formula.get("versions")?.get("stable")?.as_str()?.trim();
    (!stable.is_empty() && stable.len() <= 48).then(|| stable.to_owned())
}

/// Maps parsed Homebrew facts to an honest user-facing check outcome.
pub(crate) fn classify_rclone_update_check(
    installed: Option<String>,
    outdated: bool,
    latest: Option<String>,
) -> RcloneUpdateCheck {
    match (installed, outdated) {
        (None, _) => RcloneUpdateCheck::NotBrewManaged,
        (Some(installed), true) => RcloneUpdateCheck::UpdateAvailable { installed, latest },
        (Some(installed), false) => RcloneUpdateCheck::UpToDate { installed },
    }
}

fn run_brew_readonly(brew: &Path, args: &[&str]) -> std::io::Result<std::process::Output> {
    Command::new(brew)
        .args(args)
        .env("HOMEBREW_NO_AUTO_UPDATE", "1")
        .env("HOMEBREW_NO_ANALYTICS", "1")
        .env("HOMEBREW_NO_INSTALL_CLEANUP", "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .output()
}

/// Checks whether a Homebrew-managed rclone has an update available. Blocking:
/// call from a background task only. Uses fixed argv, no shell and null
/// stdin/stderr; it never updates Homebrew itself (`HOMEBREW_NO_AUTO_UPDATE`)
/// and never changes rclone.
pub(crate) fn check_rclone_update() -> RcloneUpdateCheck {
    let Some(brew) = find_homebrew() else {
        return RcloneUpdateCheck::HomebrewMissing;
    };
    let list = match run_brew_readonly(&brew, &CHECK_LIST_ARGS) {
        Ok(output) => output,
        Err(_) => return RcloneUpdateCheck::Failed("无法启动 Homebrew，未完成 rclone 更新检查。"),
    };
    if !list.status.success() {
        return RcloneUpdateCheck::NotBrewManaged;
    }
    let installed = parse_brew_installed_version(&String::from_utf8_lossy(&list.stdout));
    if installed.is_none() {
        return RcloneUpdateCheck::NotBrewManaged;
    }
    let outdated = match run_brew_readonly(&brew, &CHECK_OUTDATED_ARGS) {
        Ok(output) if output.status.success() => {
            parse_brew_outdated_quiet(&String::from_utf8_lossy(&output.stdout))
        }
        Ok(_) => {
            return RcloneUpdateCheck::Failed(
                "Homebrew 未能完成更新检查。可在终端运行 brew update 后重试。",
            );
        }
        Err(_) => return RcloneUpdateCheck::Failed("无法启动 Homebrew，未完成 rclone 更新检查。"),
    };
    let latest = if outdated {
        match run_brew_readonly(&brew, &CHECK_INFO_ARGS) {
            Ok(output) if output.status.success() => {
                parse_brew_latest_version(&String::from_utf8_lossy(&output.stdout))
            }
            _ => None,
        }
    } else {
        None
    };
    classify_rclone_update_check(installed, outdated, latest)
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
        assert_eq!(CHECK_LIST_ARGS, ["list", "--versions", "rclone"]);
        assert_eq!(CHECK_OUTDATED_ARGS, ["outdated", "--quiet", "rclone"]);
        assert_eq!(
            CHECK_INFO_ARGS,
            ["info", "--json=v2", "--formula", "rclone"]
        );
    }

    #[test]
    fn parses_brew_list_and_outdated_outputs_honestly() {
        assert_eq!(
            parse_brew_installed_version("rclone 1.76.1\n"),
            Some("1.76.1".to_owned())
        );
        assert_eq!(
            parse_brew_installed_version("rclone 1.76.0 1.76.1"),
            Some("1.76.1".to_owned())
        );
        assert_eq!(parse_brew_installed_version(""), None);
        assert_eq!(parse_brew_installed_version("other 1.0.0"), None);
        assert_eq!(parse_brew_installed_version("rclone\n"), None);

        assert!(!parse_brew_outdated_quiet(""));
        assert!(!parse_brew_outdated_quiet("other-formula\n"));
        assert!(parse_brew_outdated_quiet("rclone\n"));
        assert!(parse_brew_outdated_quiet("other\n  rclone \n"));
    }

    #[test]
    fn parses_brew_info_json_and_never_invents_versions() {
        let json = r#"{"formulae":[{"name":"rclone","versions":{"stable":"1.76.1","head":"HEAD","bottle":true}}],"casks":[]}"#;
        assert_eq!(parse_brew_latest_version(json), Some("1.76.1".to_owned()));
        let other = r#"{"formulae":[{"name":"other","versions":{"stable":"9.9.9"}}]}"#;
        assert_eq!(parse_brew_latest_version(other), None);
        assert_eq!(parse_brew_latest_version("{not json"), None);
        assert_eq!(parse_brew_latest_version("{}"), None);
        assert_eq!(
            parse_brew_latest_version(
                r#"{"formulae":[{"name":"rclone","versions":{"stable":""}}]}"#
            ),
            None
        );
    }

    #[test]
    fn classifies_update_check_outcomes_without_faking_numbers() {
        assert_eq!(
            classify_rclone_update_check(None, false, None),
            RcloneUpdateCheck::NotBrewManaged
        );
        assert_eq!(
            classify_rclone_update_check(Some("1.76.1".to_owned()), false, None),
            RcloneUpdateCheck::UpToDate {
                installed: "1.76.1".to_owned()
            }
        );
        let available = classify_rclone_update_check(
            Some("1.75.0".to_owned()),
            true,
            Some("1.76.1".to_owned()),
        );
        assert!(available.is_update_available());
        assert_eq!(available.title(), "发现 rclone 更新");
        assert!(available.message().contains("1.75.0"));
        assert!(available.message().contains("1.76.1"));

        let no_latest = classify_rclone_update_check(Some("1.75.0".to_owned()), true, None);
        assert!(no_latest.is_update_available());
        assert!(no_latest.message().contains("1.75.0"));
        assert!(no_latest.message().contains("可升级"));

        assert!(
            RcloneUpdateCheck::HomebrewMissing
                .message()
                .contains("Homebrew")
        );
        assert!(
            RcloneUpdateCheck::NotBrewManaged
                .message()
                .contains("不是由 Homebrew 管理")
        );
        assert!(
            RcloneUpdateCheck::Failed("检查失败")
                .message()
                .contains("检查失败")
        );
    }
}
