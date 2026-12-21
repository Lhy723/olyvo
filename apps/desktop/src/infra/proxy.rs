//! Global proxy preferences and the macOS system-proxy resolver.
//!
//! rclone accepts one process-wide proxy. Olyvo persists the selected global
//! mode (system / manual / direct) and the remote names that must bypass it.
//! The adapter reads the resolved config before every rclone child spawn.

use crate::infra::private_fs::write_private_atomic;
use olyvo_rclone::{ProxyConfig, set_proxy_config};
use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::process::Command;

const PROXY_FILE: &str = "proxy.txt";

/// How rclone obtains an HTTP(S) proxy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ProxyMode {
    /// Read macOS network proxy settings (HTTP/HTTPS/SOCKS) via scutil.
    #[default]
    System,
    /// One user-entered proxy URL for HTTP and HTTPS.
    Manual,
    /// Clear inherited proxy variables for every rclone child.
    Direct,
}

impl ProxyMode {
    pub(crate) const ALL: [Self; 3] = [Self::System, Self::Manual, Self::Direct];

    pub(crate) const fn key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Manual => "manual",
            Self::Direct => "direct",
        }
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::System => "使用系统代理",
            Self::Manual => "手动填写代理地址",
            Self::Direct => "关闭（直连）",
        }
    }

    pub(crate) fn from_key(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.key() == raw.trim())
    }
}

/// Persisted proxy preferences. The URL may contain credentials, so the file is
/// written through the private 0600 atomic writer and never logged.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct ProxyPrefs {
    pub mode: ProxyMode,
    pub manual_url: String,
    /// Canonical rclone remote names that must connect directly.
    pub bypass: BTreeSet<String>,
}

fn proxy_path() -> Option<PathBuf> {
    olyvo_journal::default_data_dir().map(|dir| dir.join(PROXY_FILE))
}

pub(crate) fn load_proxy_prefs() -> ProxyPrefs {
    let Some(path) = proxy_path() else {
        return ProxyPrefs::default();
    };
    fs::read_to_string(path)
        .ok()
        .map(|raw| parse_proxy_prefs(&raw))
        .unwrap_or_default()
}

pub(crate) fn save_proxy_prefs(prefs: &ProxyPrefs) -> io::Result<()> {
    let path = proxy_path().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "Olyvo data directory is unavailable",
        )
    })?;
    write_private_atomic(&path, serialize_proxy_prefs(prefs).as_bytes())
}

fn serialize_proxy_prefs(prefs: &ProxyPrefs) -> String {
    let mut raw = format!(
        "mode={}\nmanual_url={}\n",
        prefs.mode.key(),
        prefs.manual_url.trim()
    );
    for remote in &prefs.bypass {
        raw.push_str("bypass=");
        raw.push_str(remote);
        raw.push('\n');
    }
    raw
}

fn parse_proxy_prefs(raw: &str) -> ProxyPrefs {
    let mut prefs = ProxyPrefs::default();
    for line in raw.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(value) = line.strip_prefix("mode=") {
            if let Some(mode) = ProxyMode::from_key(value) {
                prefs.mode = mode;
            }
        } else if let Some(value) = line.strip_prefix("manual_url=") {
            prefs.manual_url = value.trim().to_owned();
        } else if let Some(value) = line.strip_prefix("bypass=") {
            let value = value.trim();
            if !value.is_empty() && !value.chars().any(char::is_control) {
                prefs.bypass.insert(value.to_owned());
            }
        }
    }
    prefs
}

/// Canonical key used both by the connected-remotes UI and rclone argv.
pub(crate) fn remote_key(remote: &str) -> &str {
    remote.strip_prefix("app/").unwrap_or(remote)
}

pub(crate) fn remote_uses_proxy(remote: &str) -> bool {
    !load_proxy_prefs().bypass.contains(remote_key(remote))
}

pub(crate) fn set_remote_use_proxy(remote: &str, use_proxy: bool) -> io::Result<()> {
    let mut prefs = load_proxy_prefs();
    let key = remote_key(remote);
    if use_proxy {
        prefs.bypass.remove(key);
    } else {
        prefs.bypass.insert(key.to_owned());
    }
    save_proxy_prefs(&prefs)?;
    reload_rclone_proxy();
    Ok(())
}

/// Re-applies the persisted preferences to the next rclone child.
pub(crate) fn reload_rclone_proxy() {
    set_proxy_config(Some(runtime_config(&load_proxy_prefs())));
}

fn runtime_config(prefs: &ProxyPrefs) -> ProxyConfig {
    let (http_proxy, https_proxy, no_proxy) = match prefs.mode {
        ProxyMode::Direct => (None, None, None),
        ProxyMode::Manual => match validate_manual_proxy_url(&prefs.manual_url) {
            Some(url) => (Some(url.clone()), Some(url), None),
            None => (None, None, None),
        },
        ProxyMode::System => {
            let system = system_proxy();
            (system.http, system.https, system.no_proxy)
        }
    };
    ProxyConfig {
        http_proxy,
        https_proxy,
        no_proxy,
        bypass_remotes: prefs.bypass.clone(),
    }
}

fn validate_manual_proxy_url(raw: &str) -> Option<String> {
    let value = raw.trim();
    let (scheme, rest) = value.split_once("://")?;
    if !matches!(scheme, "http" | "https" | "socks5" | "socks5h")
        || rest.is_empty()
        || value.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    Some(value.to_owned())
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SystemProxy {
    pub http: Option<String>,
    pub https: Option<String>,
    pub no_proxy: Option<String>,
}

fn system_proxy() -> SystemProxy {
    #[cfg(target_os = "macos")]
    {
        if let Ok(output) = Command::new("/usr/sbin/scutil").arg("--proxy").output()
            && output.status.success()
        {
            let parsed = parse_scutil_proxy(&String::from_utf8_lossy(&output.stdout));
            if parsed.http.is_some() || parsed.https.is_some() {
                return parsed;
            }
        }
    }
    system_proxy_from_environment()
}

fn system_proxy_from_environment() -> SystemProxy {
    let value = |upper: &str, lower: &str| {
        env::var(upper)
            .ok()
            .or_else(|| env::var(lower).ok())
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    };
    let http = value("HTTP_PROXY", "http_proxy");
    let https = value("HTTPS_PROXY", "https_proxy").or_else(|| http.clone());
    let no_proxy = value("NO_PROXY", "no_proxy");
    SystemProxy {
        http,
        https,
        no_proxy,
    }
}

fn parse_scutil_proxy(raw: &str) -> SystemProxy {
    let mut http_enabled = false;
    let mut https_enabled = false;
    let mut socks_enabled = false;
    let mut http_host = None;
    let mut http_port = None;
    let mut https_host = None;
    let mut https_port = None;
    let mut socks_host = None;
    let mut socks_port = None;
    let mut exceptions = Vec::new();
    let mut in_exceptions = false;
    for line in raw.lines() {
        let line = line.trim();
        if line.starts_with("ExceptionsList : <array>") {
            in_exceptions = true;
            continue;
        }
        if in_exceptions {
            if line == "}" {
                in_exceptions = false;
                continue;
            }
            if let Some((_, value)) = line.split_once(" : ") {
                let value = value.trim().trim_matches('"');
                if !value.is_empty() {
                    exceptions.push(value.to_owned());
                }
            }
            continue;
        }
        let Some((key, value)) = line.split_once(" : ") else {
            continue;
        };
        let value = value.trim().trim_matches('"');
        match key {
            "HTTPEnable" => http_enabled = value == "1",
            "HTTPSEnable" => https_enabled = value == "1",
            "SOCKSEnable" => socks_enabled = value == "1",
            "HTTPProxy" => http_host = Some(value.to_owned()),
            "HTTPPort" => http_port = value.parse::<u16>().ok(),
            "HTTPSProxy" => https_host = Some(value.to_owned()),
            "HTTPSPort" => https_port = value.parse::<u16>().ok(),
            "SOCKSProxy" => socks_host = Some(value.to_owned()),
            "SOCKSPort" => socks_port = value.parse::<u16>().ok(),
            _ => {}
        }
    }
    let http = http_enabled
        .then(|| proxy_url(http_host.as_deref(), http_port))
        .flatten();
    let https = https_enabled
        .then(|| proxy_url(https_host.as_deref(), https_port))
        .flatten();
    let socks = socks_enabled
        .then(|| proxy_url(socks_host.as_deref(), socks_port))
        .flatten();
    let (http, https) = if http.is_some() || https.is_some() {
        (http.clone(), https.or_else(|| http.clone()))
    } else if let Some(socks) = socks {
        let url = socks.replacen("http://", "socks5://", 1);
        (Some(url.clone()), Some(url))
    } else {
        (None, None)
    };
    let no_proxy = (!exceptions.is_empty()).then(|| exceptions.join(","));
    SystemProxy {
        http,
        https,
        no_proxy,
    }
}

fn proxy_url(host: Option<&str>, port: Option<u16>) -> Option<String> {
    let host = host?.trim();
    let port = port?;
    if host.is_empty() {
        return None;
    }
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    Some(format!("http://{host}:{port}"))
}

#[cfg(test)]
mod tests {
    use super::{
        ProxyMode, ProxyPrefs, parse_proxy_prefs, parse_scutil_proxy, serialize_proxy_prefs,
        validate_manual_proxy_url,
    };
    use std::collections::BTreeSet;

    #[test]
    fn prefs_round_trip_without_losing_remote_bypass() {
        let prefs = ProxyPrefs {
            mode: ProxyMode::Manual,
            manual_url: "http://127.0.0.1:7890".into(),
            bypass: BTreeSet::from(["OneDrive".to_owned(), "Google1".to_owned()]),
        };
        let parsed = parse_proxy_prefs(&serialize_proxy_prefs(&prefs));
        assert_eq!(parsed, prefs);
    }

    #[test]
    fn manual_proxy_url_accepts_http_and_socks_but_rejects_unsafe_values() {
        assert_eq!(
            validate_manual_proxy_url("  http://127.0.0.1:7890  "),
            Some("http://127.0.0.1:7890".into())
        );
        assert_eq!(
            validate_manual_proxy_url("socks5h://proxy.local:1080"),
            Some("socks5h://proxy.local:1080".into())
        );
        assert_eq!(validate_manual_proxy_url("127.0.0.1:7890"), None);
        assert_eq!(validate_manual_proxy_url("http://bad host:1"), None);
    }

    #[test]
    fn macos_scutil_proxy_and_exceptions_are_converted_to_urls() {
        let raw = r#"
<dictionary> {
  ExceptionsList : <array> {
    0 : *zhihu.com
    1 : localhost
  }
  HTTPEnable : 1
  HTTPPort : 7890
  HTTPProxy : 127.0.0.1
  HTTPSEnable : 1
  HTTPSPort : 7891
  HTTPSProxy : 127.0.0.1
  ProxyAutoConfigEnable : 0
  SOCKSEnable : 0
}
"#;
        let parsed = parse_scutil_proxy(raw);
        assert_eq!(parsed.http.as_deref(), Some("http://127.0.0.1:7890"));
        assert_eq!(parsed.https.as_deref(), Some("http://127.0.0.1:7891"));
        assert_eq!(parsed.no_proxy.as_deref(), Some("*zhihu.com,localhost"));
    }

    #[test]
    fn macos_socks_only_is_a_usable_fallback() {
        let raw = r#"
<dictionary> {
  HTTPEnable : 0
  HTTPSEnable : 0
  SOCKSEnable : 1
  SOCKSPort : 1080
  SOCKSProxy : 127.0.0.1
}
"#;
        let parsed = parse_scutil_proxy(raw);
        assert_eq!(parsed.http.as_deref(), Some("socks5://127.0.0.1:1080"));
        assert_eq!(parsed.https.as_deref(), Some("socks5://127.0.0.1:1080"));
    }
}
