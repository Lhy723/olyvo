//! Process-wide proxy routing for rclone child processes.
//!
//! rclone has one `--http-proxy` / environment proxy per process, not one per
//! remote. Olyvo therefore resolves the selected remotes for each argv and
//! either clears or supplies the standard proxy environment for that child.
//! A command that touches both a proxy-using remote and a bypassed remote is
//! rejected rather than silently sending the direct remote through the proxy.

use crate::RcloneFailure;
use std::{collections::BTreeSet, process::Command, sync::RwLock};

/// Effective proxy configuration for rclone children.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProxyConfig {
    pub http_proxy: Option<String>,
    pub https_proxy: Option<String>,
    pub no_proxy: Option<String>,
    /// Canonical rclone remote names that must bypass the global proxy.
    pub bypass_remotes: BTreeSet<String>,
}

static PROXY_CONFIG: RwLock<Option<ProxyConfig>> = RwLock::new(None);

/// Installs the effective proxy config for all subsequent rclone children.
/// `None` restores the legacy inherited-environment behaviour (tests only).
pub fn set_proxy_config(config: Option<ProxyConfig>) {
    let mut slot = PROXY_CONFIG
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *slot = config;
}

const PROXY_KEYS: [&str; 10] = [
    "HTTP_PROXY",
    "http_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "ALL_PROXY",
    "all_proxy",
    "NO_PROXY",
    "no_proxy",
    "FTP_PROXY",
    "ftp_proxy",
];

fn current() -> Option<ProxyConfig> {
    PROXY_CONFIG
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// Finds remote-looking positional arguments (`remote:path`) without treating
/// flags, URLs, or Windows drive letters as remotes.
pub(crate) fn remote_names_in_args(args: &[&str]) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for arg in args {
        if arg.starts_with('-') {
            continue;
        }
        let Some((remote, rest)) = arg.split_once(':') else {
            continue;
        };
        if remote.is_empty()
            || remote.contains('/')
            || remote.contains('\\')
            || rest.starts_with("//")
            || (remote.len() == 1
                && remote.as_bytes()[0].is_ascii_alphabetic()
                && rest.starts_with('\\'))
        {
            continue;
        }
        names.insert(remote.to_owned());
    }
    names
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Decision {
    Use,
    Direct,
    Conflict,
}

fn decide_for_args(args: &[&str], config: &ProxyConfig) -> Decision {
    if config.http_proxy.is_none() && config.https_proxy.is_none() {
        return Decision::Direct;
    }
    let remotes = remote_names_in_args(args);
    if remotes.is_empty() {
        // `rclone authorize <backend>` and other non-path commands: no named
        // remote is available, so follow the global choice.
        return Decision::Use;
    }
    let mut use_proxy = false;
    let mut direct = false;
    for remote in remotes {
        if config.bypass_remotes.contains(&remote) {
            direct = true;
        } else {
            use_proxy = true;
        }
    }
    if use_proxy && direct {
        Decision::Conflict
    } else if use_proxy {
        Decision::Use
    } else {
        Decision::Direct
    }
}

/// Applies proxy env to a prepared child command. Must run after `.env_clear()`
/// and any explicit env list have been applied.
pub(crate) fn apply_proxy_env(command: &mut Command, args: &[&str]) -> Result<(), RcloneFailure> {
    let Some(config) = current() else {
        return Ok(());
    };
    match decide_for_args(args, &config) {
        Decision::Conflict => return Err(RcloneFailure::ProxyPolicyConflict),
        Decision::Direct => {
            for key in PROXY_KEYS {
                command.env_remove(key);
            }
            return Ok(());
        }
        Decision::Use => {
            for key in PROXY_KEYS {
                command.env_remove(key);
            }
            if let Some(value) = config.http_proxy.as_deref() {
                command.env("HTTP_PROXY", value).env("http_proxy", value);
            }
            if let Some(value) = config.https_proxy.as_deref() {
                command.env("HTTPS_PROXY", value).env("https_proxy", value);
            }
            if let Some(value) = config
                .https_proxy
                .as_deref()
                .or(config.http_proxy.as_deref())
            {
                command.env("ALL_PROXY", value).env("all_proxy", value);
            }
            if let Some(value) = config.no_proxy.as_deref().filter(|v| !v.is_empty()) {
                command.env("NO_PROXY", value).env("no_proxy", value);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Decision, ProxyConfig, decide_for_args, remote_names_in_args};
    use std::collections::BTreeSet;

    fn config() -> ProxyConfig {
        ProxyConfig {
            http_proxy: Some("http://127.0.0.1:7890".into()),
            https_proxy: Some("http://127.0.0.1:7890".into()),
            no_proxy: None,
            bypass_remotes: BTreeSet::from(["OneDrive".to_owned()]),
        }
    }

    #[test]
    fn remote_args_are_detected_but_flags_urls_and_windows_paths_are_not() {
        let args = [
            "copy",
            "Google1:in/a b",
            "OneDrive:out",
            "--config=/x:y",
            "https://x:y",
            "C:\\tmp",
        ];
        assert_eq!(
            remote_names_in_args(&args),
            BTreeSet::from(["Google1".to_owned(), "OneDrive".to_owned()])
        );
    }

    #[test]
    fn per_remote_bypass_is_respected_for_single_remote_commands() {
        assert_eq!(
            decide_for_args(&["lsjson", "Google1:"], &config()),
            Decision::Use
        );
        assert_eq!(
            decide_for_args(&["lsjson", "OneDrive:"], &config()),
            Decision::Direct
        );
    }

    #[test]
    fn mixed_remote_policies_are_blocked_instead_of_silently_proxying_both() {
        assert_eq!(
            decide_for_args(&["copy", "Google1:a", "OneDrive:b"], &config()),
            Decision::Conflict
        );
    }

    #[test]
    fn no_proxy_means_direct_and_commands_without_remotes_follow_global() {
        let direct = ProxyConfig::default();
        assert_eq!(
            decide_for_args(&["lsjson", "Google1:"], &direct),
            Decision::Direct
        );
        assert_eq!(
            decide_for_args(&["authorize", "drive"], &config()),
            Decision::Use
        );
        assert_eq!(decide_for_args(&["version"], &config()), Decision::Use);
    }
}
