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
use std::path::{Path, PathBuf};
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

fn load_proxy_prefs_from(path: &Path) -> ProxyPrefs {
    fs::read_to_string(path)
        .ok()
        .map(|raw| parse_proxy_prefs(&raw))
        .unwrap_or_default()
}

pub(crate) fn load_proxy_prefs() -> ProxyPrefs {
    proxy_path()
        .map(|path| load_proxy_prefs_from(&path))
        .unwrap_or_default()
}

fn save_proxy_prefs_at(path: &Path, prefs: &ProxyPrefs) -> io::Result<()> {
    write_private_atomic(path, serialize_proxy_prefs(prefs).as_bytes())
}

pub(crate) fn save_proxy_prefs(prefs: &ProxyPrefs) -> io::Result<()> {
    let path = proxy_path().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "Olyvo data directory is unavailable",
        )
    })?;
    save_proxy_prefs_at(&path, prefs)
}

/// The subset of proxy preferences owned by Settings → 浏览与安全 → 网络.
/// `None` fields were not changed by this edit and keep the persisted value.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct ProxySettingsPatch {
    pub mode: Option<ProxyMode>,
    pub manual_url: Option<String>,
}

impl ProxySettingsPatch {
    pub(crate) fn is_empty(&self) -> bool {
        self.mode.is_none() && self.manual_url.is_none()
    }
}

/// Applies only the changed Settings-owned fields onto the freshly loaded
/// persisted prefs so per-cloud `bypass` entries edited in 云盘管理 are kept.
pub(crate) fn merge_proxy_settings_patch(
    mut persisted: ProxyPrefs,
    patch: &ProxySettingsPatch,
) -> ProxyPrefs {
    if let Some(mode) = patch.mode {
        persisted.mode = mode;
    }
    if let Some(url) = &patch.manual_url {
        persisted.manual_url = url.trim().to_owned();
    }
    persisted
}

fn apply_proxy_settings_patch_at(
    path: &Path,
    patch: &ProxySettingsPatch,
) -> Result<ProxyPrefs, ProxyPrefs> {
    let persisted = load_proxy_prefs_from(path);
    let merged = merge_proxy_settings_patch(persisted, patch);
    match save_proxy_prefs_at(path, &merged) {
        Ok(()) => Ok(merged),
        Err(_) => Err(load_proxy_prefs_from(path)),
    }
}

/// Load-modify-save of Settings-owned proxy fields. Returns the merged prefs
/// that are now on disk on success, or the still-persisted prefs on failure.
pub(crate) fn apply_proxy_settings_patch(
    patch: &ProxySettingsPatch,
) -> Result<ProxyPrefs, ProxyPrefs> {
    let Some(path) = proxy_path() else {
        return Err(ProxyPrefs::default());
    };
    apply_proxy_settings_patch_at(&path, patch)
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

/// Accepted schemes/format for a manually entered proxy URL. Shared by the
/// validator and the settings validation line so both stay in step.
pub(crate) const MANUAL_PROXY_URL_FORMAT_HINT: &str =
    "需以 http://、https://、socks5:// 或 socks5h:// 开头且不含空格，例如 http://127.0.0.1:7890";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ManualProxyUrlState {
    /// Blank input: no manual proxy is configured (fail-closed: direct).
    Empty,
    /// Trimmed, accepted URL.
    Valid(String),
    /// Non-empty input rejected by the fail-closed validator.
    Invalid,
}

pub(crate) fn manual_proxy_url_state(raw: &str) -> ManualProxyUrlState {
    let value = raw.trim();
    if value.is_empty() {
        return ManualProxyUrlState::Empty;
    }
    let (scheme, rest) = match value.split_once("://") {
        Some(parts) => parts,
        None => return ManualProxyUrlState::Invalid,
    };
    if !matches!(scheme, "http" | "https" | "socks5" | "socks5h")
        || rest.is_empty()
        || value.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return ManualProxyUrlState::Invalid;
    }
    ManualProxyUrlState::Valid(value.to_owned())
}

pub(crate) fn validate_manual_proxy_url(raw: &str) -> Option<String> {
    match manual_proxy_url_state(raw) {
        ManualProxyUrlState::Valid(url) => Some(url),
        ManualProxyUrlState::Empty | ManualProxyUrlState::Invalid => None,
    }
}

/// The state a future rclone child will actually use for the persisted prefs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProxyEffectiveState {
    SystemDetected {
        http: Option<String>,
        https: Option<String>,
    },
    SystemNone,
    ManualActive(String),
    ManualInactiveEmpty,
    ManualInactiveInvalid,
    Direct,
}

impl ProxyEffectiveState {
    pub(crate) fn message(&self) -> String {
        match self {
            Self::SystemDetected { http, https } => {
                let endpoint = match (http.as_deref(), https.as_deref()) {
                    (Some(http), Some(https)) if http != https => {
                        format!("HTTP {http} · HTTPS {https}")
                    }
                    (Some(http), _) => http.to_owned(),
                    (None, Some(https)) => https.to_owned(),
                    (None, None) => String::new(),
                };
                format!("当前生效：系统代理（{endpoint}）。")
            }
            Self::SystemNone => "未检测到系统代理，当前将直连。".to_owned(),
            Self::ManualActive(url) => format!("当前生效：手动代理 {url}。"),
            Self::ManualInactiveEmpty => "手动代理地址为空，未生效，当前将直连。".to_owned(),
            Self::ManualInactiveInvalid => "手动代理地址格式无效，未生效，当前将直连。".to_owned(),
            Self::Direct => {
                "当前生效：直连（不使用代理）；「云盘管理」中每个云盘的「使用代理」开关已停用。"
                    .to_owned()
            }
        }
    }

    /// True when the resolved state actually routes through a proxy.
    pub(crate) fn uses_proxy(&self) -> bool {
        matches!(self, Self::SystemDetected { .. } | Self::ManualActive(_))
    }
}

pub(crate) fn effective_proxy_state(
    mode: ProxyMode,
    manual_url: &str,
    system: &SystemProxy,
) -> ProxyEffectiveState {
    match mode {
        ProxyMode::System => {
            if system.http.is_some() || system.https.is_some() {
                ProxyEffectiveState::SystemDetected {
                    http: system.http.clone(),
                    https: system.https.clone(),
                }
            } else {
                ProxyEffectiveState::SystemNone
            }
        }
        ProxyMode::Manual => match manual_proxy_url_state(manual_url) {
            ManualProxyUrlState::Valid(url) => ProxyEffectiveState::ManualActive(url),
            ManualProxyUrlState::Empty => ProxyEffectiveState::ManualInactiveEmpty,
            ManualProxyUrlState::Invalid => ProxyEffectiveState::ManualInactiveInvalid,
        },
        ProxyMode::Direct => ProxyEffectiveState::Direct,
    }
}

/// Compact effective-state line for Settings → 浏览与安全 → 网络. `system`
/// is `None` while the background `scutil` probe has not produced a result.
pub(crate) fn proxy_status_message(
    mode: ProxyMode,
    manual_url: &str,
    system: Option<&SystemProxy>,
) -> String {
    match mode {
        ProxyMode::System => match system {
            Some(system) => effective_proxy_state(mode, manual_url, system).message(),
            None => "正在检测系统代理…".to_owned(),
        },
        _ => effective_proxy_state(mode, manual_url, &SystemProxy::default()).message(),
    }
}

/// Blocking system proxy probe; callers on the UI thread must run this on the
/// background executor.
pub(crate) fn detect_system_proxy() -> SystemProxy {
    system_proxy()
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
        MANUAL_PROXY_URL_FORMAT_HINT, ManualProxyUrlState, ProxyEffectiveState, ProxyMode,
        ProxyPrefs, ProxySettingsPatch, SystemProxy, apply_proxy_settings_patch_at,
        effective_proxy_state, load_proxy_prefs_from, manual_proxy_url_state,
        merge_proxy_settings_patch, parse_proxy_prefs, parse_scutil_proxy, proxy_status_message,
        save_proxy_prefs_at, serialize_proxy_prefs, validate_manual_proxy_url,
    };
    use std::collections::BTreeSet;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_proxy_test_path(tag: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "olyvo-proxy-test-{tag}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir.join("proxy.txt")
    }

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
    fn settings_patch_preserves_external_bypass_and_only_changes_owned_fields() {
        let path = unique_proxy_test_path("merge");
        let initial = ProxyPrefs {
            mode: ProxyMode::System,
            manual_url: String::new(),
            bypass: BTreeSet::new(),
        };
        save_proxy_prefs_at(&path, &initial).unwrap();

        // 云盘管理 toggles a per-cloud proxy switch after Settings loaded.
        let mut toggled = load_proxy_prefs_from(&path);
        toggled.bypass.insert("CloudA".to_owned());
        save_proxy_prefs_at(&path, &toggled).unwrap();

        // Mode-only save from Settings keeps the externally added bypass entry.
        let mode_patch = ProxySettingsPatch {
            mode: Some(ProxyMode::Direct),
            manual_url: None,
        };
        let applied = apply_proxy_settings_patch_at(&path, &mode_patch).unwrap();
        assert_eq!(applied.mode, ProxyMode::Direct);
        assert_eq!(applied.bypass, BTreeSet::from(["CloudA".to_owned()]));
        let on_disk = load_proxy_prefs_from(&path);
        assert_eq!(on_disk, applied);
        assert!(on_disk.bypass.contains("CloudA"));

        // URL-only save keeps bypass and the other owned field (mode).
        let url_patch = ProxySettingsPatch {
            mode: None,
            manual_url: Some(" http://127.0.0.1:7890 ".into()),
        };
        let applied = apply_proxy_settings_patch_at(&path, &url_patch).unwrap();
        assert_eq!(applied.mode, ProxyMode::Direct);
        assert_eq!(applied.manual_url, "http://127.0.0.1:7890");
        assert_eq!(applied.bypass, BTreeSet::from(["CloudA".to_owned()]));

        // Another external toggle arriving before the next save still survives.
        let mut toggled_again = load_proxy_prefs_from(&path);
        toggled_again.bypass.insert("CloudB".to_owned());
        save_proxy_prefs_at(&path, &toggled_again).unwrap();
        let applied = apply_proxy_settings_patch_at(
            &path,
            &ProxySettingsPatch {
                mode: Some(ProxyMode::Manual),
                manual_url: None,
            },
        )
        .unwrap();
        assert_eq!(applied.mode, ProxyMode::Manual);
        assert_eq!(applied.manual_url, "http://127.0.0.1:7890");
        assert_eq!(
            applied.bypass,
            BTreeSet::from(["CloudA".to_owned(), "CloudB".to_owned()])
        );

        // Pure merge helper leaves untouched fields intact.
        let merged = merge_proxy_settings_patch(
            applied.clone(),
            &ProxySettingsPatch {
                mode: None,
                manual_url: Some("socks5://127.0.0.1:1080".into()),
            },
        );
        assert_eq!(merged.mode, ProxyMode::Manual);
        assert_eq!(merged.manual_url, "socks5://127.0.0.1:1080");
        assert!(merged.bypass.contains("CloudA") && merged.bypass.contains("CloudB"));
        assert!(ProxySettingsPatch::default().is_empty());

        let _ = fs::remove_dir_all(path.parent().unwrap());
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
    fn manual_proxy_url_state_reports_empty_valid_and_invalid_with_scheme_hint() {
        assert_eq!(manual_proxy_url_state("   "), ManualProxyUrlState::Empty);
        assert_eq!(
            manual_proxy_url_state(" https://proxy.local:8443 "),
            ManualProxyUrlState::Valid("https://proxy.local:8443".into())
        );
        for invalid in [
            "127.0.0.1:7890",
            "ftp://127.0.0.1:21",
            "http://",
            "socks5://bad host:1080",
            "socks5://ho\nst:1080",
        ] {
            assert_eq!(
                manual_proxy_url_state(invalid),
                ManualProxyUrlState::Invalid,
                "expected invalid: {invalid:?}"
            );
        }
        assert!(MANUAL_PROXY_URL_FORMAT_HINT.contains("http://"));
        assert!(MANUAL_PROXY_URL_FORMAT_HINT.contains("socks5://"));
        assert!(MANUAL_PROXY_URL_FORMAT_HINT.contains("不含空格"));
    }

    #[test]
    fn effective_proxy_state_is_honest_for_every_mode_and_fail_closed() {
        let detected = SystemProxy {
            http: Some("http://127.0.0.1:7890".into()),
            https: Some("http://127.0.0.1:7890".into()),
            no_proxy: Some("localhost".into()),
        };
        let empty = SystemProxy::default();

        let system = effective_proxy_state(ProxyMode::System, "", &detected);
        assert_eq!(
            system,
            ProxyEffectiveState::SystemDetected {
                http: Some("http://127.0.0.1:7890".into()),
                https: Some("http://127.0.0.1:7890".into()),
            }
        );
        assert!(system.uses_proxy());
        assert_eq!(
            system.message(),
            "当前生效：系统代理（http://127.0.0.1:7890）。"
        );

        let system_none = effective_proxy_state(ProxyMode::System, "", &empty);
        assert_eq!(system_none, ProxyEffectiveState::SystemNone);
        assert!(!system_none.uses_proxy());
        assert!(system_none.message().contains("未检测到系统代理"));
        assert!(system_none.message().contains("直连"));

        assert_eq!(
            effective_proxy_state(ProxyMode::Manual, " http://127.0.0.1:7890 ", &empty),
            ProxyEffectiveState::ManualActive("http://127.0.0.1:7890".into())
        );
        assert_eq!(
            effective_proxy_state(ProxyMode::Manual, "", &empty),
            ProxyEffectiveState::ManualInactiveEmpty
        );
        let invalid = effective_proxy_state(ProxyMode::Manual, "127.0.0.1:7890", &empty);
        assert_eq!(invalid, ProxyEffectiveState::ManualInactiveInvalid);
        assert!(!invalid.uses_proxy());
        assert!(invalid.message().contains("格式无效"));
        assert!(invalid.message().contains("直连"));

        let direct = effective_proxy_state(ProxyMode::Direct, "http://127.0.0.1:7890", &detected);
        assert_eq!(direct, ProxyEffectiveState::Direct);
        assert!(!direct.uses_proxy());
        assert!(direct.message().contains("直连"));
        assert!(direct.message().contains("云盘管理"));
        assert!(direct.message().contains("使用代理"));
        assert!(direct.message().contains("已停用"));
    }

    #[test]
    fn proxy_status_message_distinguishes_probing_from_checked_system_state() {
        assert_eq!(
            proxy_status_message(ProxyMode::System, "", None),
            "正在检测系统代理…"
        );
        assert_eq!(
            proxy_status_message(ProxyMode::System, "", Some(&SystemProxy::default())),
            "未检测到系统代理，当前将直连。"
        );
        assert_eq!(
            proxy_status_message(ProxyMode::Direct, "", None),
            ProxyEffectiveState::Direct.message()
        );
        assert_eq!(
            proxy_status_message(ProxyMode::Manual, "socks5://127.0.0.1:1080", None),
            "当前生效：手动代理 socks5://127.0.0.1:1080。"
        );
    }

    #[test]
    fn proxy_mode_and_prefs_default_to_system_with_empty_manual_url() {
        assert_eq!(ProxyMode::default(), ProxyMode::System);
        assert_eq!(ProxyMode::default().key(), "system");
        assert_eq!(ProxyMode::Manual.key(), "manual");
        assert_eq!(ProxyMode::Direct.key(), "direct");
        assert_eq!(ProxyMode::from_key(" manual "), Some(ProxyMode::Manual));
        assert_eq!(ProxyMode::from_key("bogus"), None);
        let prefs = ProxyPrefs::default();
        assert_eq!(prefs.mode, ProxyMode::System);
        assert!(prefs.manual_url.is_empty());
        assert!(prefs.bypass.is_empty());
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
