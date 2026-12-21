//! App-owned rclone config operations (ADR-0012).
//!
//! This is a narrow exception to the managed-account rule: only the explicit
//! app-owned path under Olyvo's data directory may be passed to `--config=`.
//! Secrets may enter argv here by owner approval, but no argv, stderr or config
//! content is logged or exposed through typed errors. `RCLONE_CONFIG` and the
//! user's config are never read.

use crate::{DEFAULT_TIMEOUT, MAX_CAPTURE_BYTES, RcloneClient, RcloneFailure, parse, process};
use olyvo_domain::{CloudEntry, CloudPath};
use serde::Deserialize;
use std::{
    error::Error,
    fmt,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::Duration,
};

/// Only this file name under Olyvo's data directory is writable by this path.
pub const APP_OWNED_CONFIG_FILE: &str = "rclone.conf";
/// Default wait budget for interactive browser OAuth completion via `rclone authorize`.
pub const AUTHORIZE_TIMEOUT: Duration = Duration::from_secs(180);
const MAX_AUTHORIZE_BYTES: usize = 128 * 1024;
const MAX_CONTINUE_STEPS: usize = 8;

/// Failure from an app-owned config operation. Never carries a secret, config
/// content, raw stderr or an arbitrary file path supplied by the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppOwnedConfigError {
    InvalidPath(&'static str),
    InvalidRemoteName,
    InvalidBackendName,
    InvalidOption,
    InvalidToken,
    RcloneUnavailable,
    Cancelled,
    TimedOut,
    CommandFailed(Option<i32>),
    Io(&'static str),
    ConcurrentModification,
}

impl fmt::Display for AppOwnedConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPath(detail) => write!(f, "invalid app-owned config path: {detail}"),
            Self::InvalidRemoteName => {
                write!(
                    f,
                    "remote name must use only lowercase letters, digits and underscores"
                )
            }
            Self::InvalidBackendName => write!(f, "backend name is not valid"),
            Self::InvalidOption => write!(f, "config option name or value is not valid"),
            Self::InvalidToken => write!(f, "rclone authorize returned an invalid token payload"),
            Self::RcloneUnavailable => {
                write!(f, "rclone was not found; install rclone >= 1.76.0 first")
            }
            Self::Cancelled => write!(f, "config operation was cancelled"),
            Self::TimedOut => write!(f, "config operation timed out"),
            Self::CommandFailed(code) => write!(
                f,
                "rclone rejected the config operation (status {code:?}); its output was not exposed"
            ),
            Self::Io(kind) => write!(f, "config operation failed: {kind}"),
            Self::ConcurrentModification => {
                write!(
                    f,
                    "the app-owned config changed during this operation; nothing was applied"
                )
            }
        }
    }
}

impl Error for AppOwnedConfigError {}

impl From<RcloneFailure> for AppOwnedConfigError {
    fn from(failure: RcloneFailure) -> Self {
        match failure {
            RcloneFailure::NotFound => Self::RcloneUnavailable,
            RcloneFailure::CommandFailed(code) => Self::CommandFailed(code),
            RcloneFailure::Io(error) => Self::Io(error_kind(&error)),
            RcloneFailure::InvalidResponse => Self::CommandFailed(None),
            RcloneFailure::TimedOut { .. } => Self::TimedOut,
            RcloneFailure::Cancelled => Self::Cancelled,
            RcloneFailure::OutputTooLarge { .. } => Self::CommandFailed(None),
            RcloneFailure::UnsupportedVersion { .. } => Self::CommandFailed(None),
            RcloneFailure::ProxyPolicyConflict => Self::CommandFailed(None),
        }
    }
}

fn error_kind(error: &std::io::Error) -> &'static str {
    match error.kind() {
        std::io::ErrorKind::NotFound => "not found",
        std::io::ErrorKind::PermissionDenied => "permission denied",
        std::io::ErrorKind::AlreadyExists => "already exists",
        std::io::ErrorKind::InvalidInput => "invalid input",
        std::io::ErrorKind::InvalidData => "invalid data",
        std::io::ErrorKind::TimedOut => "timed out",
        _ => "I/O error",
    }
}

/// One confirmed generic-config remote. Values are passed as argv elements;
/// `Debug` deliberately reports only counts so a caller cannot leak a secret
/// through diagnostics.
#[derive(Clone, PartialEq, Eq)]
pub struct AppOwnedConfigRequest {
    pub backend: String,
    pub remote: String,
    pub options: Vec<(String, String)>,
}

impl fmt::Debug for AppOwnedConfigRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppOwnedConfigRequest")
            .field("backend", &self.backend)
            .field("remote", &self.remote)
            .field("options", &self.options.len())
            .finish_non_exhaustive()
    }
}

fn valid_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 512
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

fn valid_remote_token(value: &str) -> bool {
    valid_token(value) && !value.starts_with("olyvo_")
}

fn valid_config_key(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && !value.starts_with('-')
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-' || byte == b'.'
        })
}

/// Validate the request before any subprocess or file write. Remote and
/// backend names use a narrow grammar; option values may contain arbitrary
/// text but no NUL (which cannot be represented in an argv element).
fn validate_request(request: &AppOwnedConfigRequest) -> Result<(), AppOwnedConfigError> {
    if !valid_remote_token(&request.remote) {
        return Err(AppOwnedConfigError::InvalidRemoteName);
    }
    if !valid_token(&request.backend) {
        return Err(AppOwnedConfigError::InvalidBackendName);
    }
    for (key, value) in &request.options {
        if !valid_config_key(key) || value.contains('\0') {
            return Err(AppOwnedConfigError::InvalidOption);
        }
    }
    Ok(())
}

/// Dedicated path for the one ADR-0012 app-owned config.
///
/// A caller supplies **only** the injected Olyvo data directory. The adapter
/// derives `<data_dir>/rclone.conf` itself, so no caller can point this path at
/// another config while claiming app-owned isolation. The directory must be
/// absolute, must not contain any `..` component, and its final component must
/// be `Olyvo` (matching the app-owned data dir). This is a caller contract
/// pinned at the adapter boundary; no environment variable is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppOwnedConfigPath {
    config_path: PathBuf,
}

impl AppOwnedConfigPath {
    pub fn new(data_dir: PathBuf) -> Result<Self, AppOwnedConfigError> {
        if !data_dir.is_absolute() {
            return Err(AppOwnedConfigError::InvalidPath(
                "the app-owned data directory must be absolute",
            ));
        }
        if data_dir
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
        {
            return Err(AppOwnedConfigError::InvalidPath(
                "the app-owned data directory must not contain '..'",
            ));
        }
        if !matches!(
            data_dir.file_name().and_then(|name| name.to_str()),
            Some("Olyvo") | Some("olyvo")
        ) {
            return Err(AppOwnedConfigError::InvalidPath(
                "the app-owned data directory must end in Olyvo",
            ));
        }
        Ok(Self {
            config_path: data_dir.join(APP_OWNED_CONFIG_FILE),
        })
    }

    /// Absolute path to the single permitted config file. No config content.
    pub fn config_path(&self) -> &Path {
        &self.config_path
    }

    /// Owner-supplied data directory (the parent of `config_path`).
    pub fn data_dir(&self) -> &Path {
        self.config_path
            .parent()
            .expect("derived config path always has a parent")
    }
}

/// Client scored to exactly one app-owned config file.
///
/// Construct through [`Self::new`] with an [`AppOwnedConfigPath`] supplied by
/// the app's data-dir owner. All calls pass `--config=<absolute app-owned
/// path>`; no managed environment or memory-only `--config=` is used by this type.
#[derive(Debug, Clone)]
pub struct AppOwnedRclone {
    client: RcloneClient,
    config_path: PathBuf,
}

impl AppOwnedRclone {
    pub fn new(client: RcloneClient, path: AppOwnedConfigPath) -> Self {
        Self {
            client,
            config_path: path.config_path().to_path_buf(),
        }
    }

    /// Opaque absolute config path for the confirmation UI. No config content.
    pub fn config_path(&self) -> &Path {
        &self.config_path
    }

    /// Run `rclone config create` with argv elements. rclone silently replaces
    /// an existing remote, so the caller must check conflicts before calling.
    pub fn create_remote(
        &self,
        request: &AppOwnedConfigRequest,
        cancel: &AtomicBool,
    ) -> Result<(), AppOwnedConfigError> {
        validate_request(request)?;
        let config = config_arg(&self.config_path)?;
        let mut args = vec![
            "config".to_owned(),
            "create".to_owned(),
            request.remote.clone(),
            request.backend.clone(),
            format!("--config={config}"),
        ];
        for (key, value) in &request.options {
            args.push(format!("{key}={value}"));
        }
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        process::run_null_stdio(
            &self
                .client
                .absolute_executable()
                .map_err(map_rclone_failure)?,
            &refs,
            None,
            DEFAULT_TIMEOUT,
            cancel,
        )
        .map_err(AppOwnedConfigError::from)?;
        Ok(())
    }

    /// Run `rclone config delete` for a known app-owned remote. The caller is
    /// responsible for approval and backup; this method only removes the entry.
    pub fn delete_remote(
        &self,
        remote: &str,
        cancel: &AtomicBool,
    ) -> Result<(), AppOwnedConfigError> {
        if !valid_remote_token(remote) {
            return Err(AppOwnedConfigError::InvalidRemoteName);
        }
        let config = format!("--config={}", config_arg(&self.config_path)?);
        let executable = self
            .client
            .absolute_executable()
            .map_err(map_rclone_failure)?;
        let args = ["config", "delete", remote, config.as_str()];
        process::run_null_stdio(&executable, &args, None, DEFAULT_TIMEOUT, cancel)
            .map_err(AppOwnedConfigError::from)?;
        Ok(())
    }

    /// List remote names from this app-owned file only. `--config=` points at a
    /// single file, so rclone sees no user remotes; malformed rows are skipped
    /// and an all-malformed response is an error rather than an empty list.
    pub fn list_remotes(&self, cancel: &AtomicBool) -> Result<Vec<String>, AppOwnedConfigError> {
        let config = format!("--config={}", config_arg(&self.config_path)?);
        let raw = process::run_capture(
            &self
                .client
                .absolute_executable()
                .map_err(map_rclone_failure)?,
            &["listremotes", config.as_str()],
            DEFAULT_TIMEOUT,
            cancel,
            MAX_CAPTURE_BYTES,
        )
        .map_err(AppOwnedConfigError::from)?;
        let listing = parse::parse_remote_listing(&String::from_utf8_lossy(&raw));
        if listing.remotes.is_empty() && listing.skipped > 0 {
            return Err(AppOwnedConfigError::CommandFailed(None));
        }
        Ok(listing.remotes)
    }

    /// Live probe for a remote in the app-owned file. A successful root listing
    /// is the only evidence that may produce a `connected` label.
    pub fn probe(
        &self,
        remote: &str,
        cancel: &AtomicBool,
    ) -> Result<Vec<CloudEntry>, AppOwnedConfigError> {
        if !valid_remote_token(remote) {
            return Err(AppOwnedConfigError::InvalidRemoteName);
        }
        let path = CloudPath::root(remote).map_err(|_| AppOwnedConfigError::InvalidRemoteName)?;
        let config = format!("--config={}", config_arg(&self.config_path)?);
        let target = path.as_rclone_arg();
        let raw = process::run_capture(
            &self
                .client
                .absolute_executable()
                .map_err(map_rclone_failure)?,
            &[
                "lsjson",
                "--max-depth",
                "1",
                target.as_str(),
                config.as_str(),
            ],
            DEFAULT_TIMEOUT,
            cancel,
            MAX_CAPTURE_BYTES,
        )
        .map_err(AppOwnedConfigError::from)?;
        let output =
            String::from_utf8(raw).map_err(|_| AppOwnedConfigError::CommandFailed(None))?;
        parse::parse_entries(&output).map_err(|_| AppOwnedConfigError::CommandFailed(None))
    }

    /// Read one directory through the app-owned remote.
    pub fn list_directory(
        &self,
        path: &CloudPath,
        cancel: &AtomicBool,
    ) -> Result<Vec<CloudEntry>, AppOwnedConfigError> {
        self.list_directory_with_options(path, false, DEFAULT_TIMEOUT, cancel)
    }

    /// Fast one-directory listing passing `--no-mimetype` for interactive Browse.
    pub fn list_directory_fast(
        &self,
        path: &CloudPath,
        cancel: &AtomicBool,
    ) -> Result<Vec<CloudEntry>, AppOwnedConfigError> {
        self.list_directory_with_options(path, true, DEFAULT_TIMEOUT, cancel)
    }

    /// Fast one-directory listing with an explicit timeout. Read-only: it never
    /// writes the config and never mutates the remote.
    pub fn list_directory_fast_bounded(
        &self,
        path: &CloudPath,
        timeout: std::time::Duration,
        cancel: &AtomicBool,
    ) -> Result<Vec<CloudEntry>, AppOwnedConfigError> {
        self.list_directory_with_options(path, true, timeout, cancel)
    }

    fn list_directory_with_options(
        &self,
        path: &CloudPath,
        no_mimetype: bool,
        timeout: std::time::Duration,
        cancel: &AtomicBool,
    ) -> Result<Vec<CloudEntry>, AppOwnedConfigError> {
        if !valid_token(path.remote_name()) {
            return Err(AppOwnedConfigError::InvalidRemoteName);
        }
        let config = format!("--config={}", config_arg(&self.config_path)?);
        let target = path.as_rclone_arg();
        let mut args = vec!["lsjson", "--max-depth", "1"];
        if no_mimetype {
            args.push("--no-mimetype");
        }
        args.push(target.as_str());
        args.push(config.as_str());
        let raw = process::run_capture(
            &self
                .client
                .absolute_executable()
                .map_err(map_rclone_failure)?,
            &args,
            timeout,
            cancel,
            MAX_CAPTURE_BYTES,
        )
        .map_err(AppOwnedConfigError::from)?;
        let output =
            String::from_utf8(raw).map_err(|_| AppOwnedConfigError::CommandFailed(None))?;
        parse::parse_entries(&output).map_err(|_| AppOwnedConfigError::CommandFailed(None))
    }

    /// Run controlled `rclone --config= authorize ...` (ADR-0013) without
    /// reading `~/.config/rclone/rclone.conf` or any parent `RCLONE_*` variable.
    pub fn authorize_oauth(
        &self,
        request: &OAuthAuthorizeRequest,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<AuthorizedToken, AppOwnedConfigError> {
        let args = build_authorize_argv(request)?;
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let executable = self
            .client
            .absolute_executable()
            .map_err(map_rclone_failure)?;
        let raw = process::run_capture(&executable, &refs, timeout, cancel, MAX_AUTHORIZE_BYTES)
            .map_err(AppOwnedConfigError::from)?;
        AuthorizedToken::parse_from_authorize_output(&raw)
    }

    /// Create or update one OAuth remote inside the app-owned config without
    /// opening an interactive prompt or second browser flow.
    pub fn write_oauth_remote(
        &self,
        request: &AppOwnedOAuthCreateRequest,
        cancel: &AtomicBool,
    ) -> Result<(), AppOwnedConfigError> {
        let config = config_arg(&self.config_path)?;
        let args = build_oauth_write_argv(request, &config)?;
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let executable = self
            .client
            .absolute_executable()
            .map_err(map_rclone_failure)?;
        let mut response = run_non_interactive_config(&executable, &refs, cancel)?;
        for _step in 0..MAX_CONTINUE_STEPS {
            if response.state.is_empty() {
                if !response.error.is_empty() {
                    return Err(AppOwnedConfigError::CommandFailed(None));
                }
                return Ok(());
            }
            if !response.error.is_empty() {
                return Err(AppOwnedConfigError::CommandFailed(None));
            }
            let Some(option) = response.option.as_ref() else {
                return Err(AppOwnedConfigError::CommandFailed(None));
            };
            if matches!(
                option.name.as_str(),
                "config_refresh_token" | "config_is_local" | "config_token"
            ) {
                return Err(AppOwnedConfigError::CommandFailed(None));
            }
            let answer = pick_non_interactive_answer(option)?;
            let config_flag = format!("--config={config}");
            let step_args = [
                "config",
                "update",
                request.remote.as_str(),
                config_flag.as_str(),
                "--non-interactive",
                "--continue",
                "--state",
                response.state.as_str(),
                "--result",
                answer,
            ];
            response = run_non_interactive_config(&executable, &step_args, cancel)?;
        }
        if response.state.is_empty() && response.error.is_empty() {
            Ok(())
        } else {
            Err(AppOwnedConfigError::CommandFailed(None))
        }
    }
}

fn zeroize_string(secret: &mut String) {
    let mut bytes = std::mem::take(secret).into_bytes();
    bytes.fill(0);
    std::hint::black_box(&bytes);
}

fn zeroize_opt_string(secret: &mut Option<String>) {
    if let Some(value) = secret.as_mut() {
        zeroize_string(value);
    }
}

/// Validated single-line JSON token blob produced by `rclone authorize`.
///
/// Redacted in `Debug`/`Display`, non-`Clone` by design, and wiped on drop.
#[derive(PartialEq, Eq)]
pub struct AuthorizedToken {
    json: String,
}

impl AuthorizedToken {
    /// Validate a compact or formatted JSON object carrying a non-empty string
    /// `access_token` and normalize it to a single-line JSON value.
    pub fn from_json(raw: &str) -> Result<Self, AppOwnedConfigError> {
        let trimmed = raw.trim();
        let value: serde_json::Value =
            serde_json::from_str(trimmed).map_err(|_| AppOwnedConfigError::InvalidToken)?;
        let Some(object) = value.as_object() else {
            return Err(AppOwnedConfigError::InvalidToken);
        };
        let has_access = object
            .get("access_token")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|token| !token.is_empty());
        if !has_access {
            return Err(AppOwnedConfigError::InvalidToken);
        }
        let compact =
            serde_json::to_string(&value).map_err(|_| AppOwnedConfigError::InvalidToken)?;
        if compact.contains('\0') || compact.contains('\n') || compact.contains('\r') {
            return Err(AppOwnedConfigError::InvalidToken);
        }
        Ok(Self { json: compact })
    }

    /// Extract the token JSON between `rclone authorize`'s paste markers.
    pub fn parse_from_authorize_output(raw: &[u8]) -> Result<Self, AppOwnedConfigError> {
        const START_MARKER: &str = "Paste the following into your remote machine --->";
        const END_MARKER: &str = "<---End paste";
        let text = std::str::from_utf8(raw).map_err(|_| AppOwnedConfigError::InvalidToken)?;
        let mut inside = false;
        let mut payload = String::new();
        for raw_line in text.lines() {
            let line = raw_line.trim_end_matches('\r').trim();
            if !inside {
                if line == START_MARKER {
                    inside = true;
                }
                continue;
            }
            if line == END_MARKER {
                return Self::from_json(&payload);
            }
            payload.push_str(line);
        }
        Err(AppOwnedConfigError::InvalidToken)
    }

    /// Boundary-only token JSON accessor for passing to `rclone config`.
    pub fn expose(&self) -> &str {
        &self.json
    }
}

impl Drop for AuthorizedToken {
    fn drop(&mut self) {
        zeroize_string(&mut self.json);
    }
}

impl fmt::Debug for AuthorizedToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AuthorizedToken(<redacted>)")
    }
}

impl fmt::Display for AuthorizedToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AuthorizedToken(<redacted>)")
    }
}

/// Request parameters for controlled `rclone --config= authorize`.
pub struct OAuthAuthorizeRequest {
    pub backend: String,
    pub scope: Option<String>,
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
}

impl Drop for OAuthAuthorizeRequest {
    fn drop(&mut self) {
        zeroize_opt_string(&mut self.client_id);
        zeroize_opt_string(&mut self.client_secret);
    }
}

impl fmt::Debug for OAuthAuthorizeRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthAuthorizeRequest")
            .field("backend", &self.backend)
            .field("scope", &self.scope)
            .field("has_client_id", &self.client_id.is_some())
            .field("has_client_secret", &self.client_secret.is_some())
            .finish()
    }
}

/// Request to create or re-authorize an app-owned OAuth remote.
pub struct AppOwnedOAuthCreateRequest {
    pub backend: String,
    pub remote: String,
    pub scope: Option<String>,
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub token: AuthorizedToken,
    pub reauth: bool,
}

impl Drop for AppOwnedOAuthCreateRequest {
    fn drop(&mut self) {
        zeroize_opt_string(&mut self.client_id);
        zeroize_opt_string(&mut self.client_secret);
    }
}

impl fmt::Debug for AppOwnedOAuthCreateRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppOwnedOAuthCreateRequest")
            .field("backend", &self.backend)
            .field("remote", &self.remote)
            .field("scope", &self.scope)
            .field("has_client_id", &self.client_id.is_some())
            .field("has_client_secret", &self.client_secret.is_some())
            .field("reauth", &self.reauth)
            .field("token", &self.token)
            .finish()
    }
}

#[derive(Debug, Deserialize)]
struct NonInteractiveConfigResponse {
    #[serde(rename = "State", default)]
    state: String,
    #[serde(rename = "Option", default)]
    option: Option<NonInteractiveConfigOption>,
    #[serde(rename = "Error", default)]
    error: String,
}

#[derive(Debug, Deserialize)]
struct NonInteractiveConfigOption {
    #[serde(rename = "Name", default)]
    name: String,
    #[serde(rename = "DefaultStr", default)]
    default_str: String,
    #[serde(rename = "Examples", default)]
    examples: Vec<NonInteractiveConfigExample>,
}

#[derive(Debug, Deserialize)]
struct NonInteractiveConfigExample {
    #[serde(rename = "Value", default)]
    value: String,
}

fn valid_scope_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && !value.starts_with('-')
        && !value
            .chars()
            .any(|ch| ch.is_ascii_whitespace() || ch.is_control())
}

fn valid_client_value(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 1024
        && !value.contains('\0')
        && !value.contains('\r')
        && !value.contains('\n')
}

fn validate_optional_client_pair(
    client_id: Option<&str>,
    client_secret: Option<&str>,
) -> Result<(Option<String>, Option<String>), AppOwnedConfigError> {
    let cid = client_id
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let csec = client_secret
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    if csec.is_some() && cid.is_none() {
        return Err(AppOwnedConfigError::InvalidOption);
    }
    if let Some(value) = cid.as_deref()
        && !valid_client_value(value)
    {
        return Err(AppOwnedConfigError::InvalidOption);
    }
    if let Some(value) = csec.as_deref()
        && !valid_client_value(value)
    {
        return Err(AppOwnedConfigError::InvalidOption);
    }
    Ok((cid, csec))
}

fn build_authorize_argv(
    request: &OAuthAuthorizeRequest,
) -> Result<Vec<String>, AppOwnedConfigError> {
    if !valid_token(&request.backend) {
        return Err(AppOwnedConfigError::InvalidBackendName);
    }
    let scope = match request
        .scope
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(value) => {
            if !valid_scope_token(value) {
                return Err(AppOwnedConfigError::InvalidOption);
            }
            Some(value)
        }
        None => None,
    };
    let (client_id, client_secret) = validate_optional_client_pair(
        request.client_id.as_deref(),
        request.client_secret.as_deref(),
    )?;

    let mut args = vec!["--config=".to_owned(), "authorize".to_owned()];
    if request.backend == "drive"
        && let Some(scope) = scope
    {
        args.push(format!("--drive-scope={scope}"));
    }
    // Terminate flags before positional backend / client arguments so a
    // hyphen-prefixed client secret cannot be interpreted as a CLI flag.
    args.push("--".to_owned());
    args.push(request.backend.clone());
    if let Some(cid) = client_id {
        args.push(cid);
        args.push(client_secret.unwrap_or_default());
    }
    Ok(args)
}

fn build_oauth_write_argv(
    request: &AppOwnedOAuthCreateRequest,
    config: &str,
) -> Result<Vec<String>, AppOwnedConfigError> {
    if !valid_remote_token(&request.remote) {
        return Err(AppOwnedConfigError::InvalidRemoteName);
    }
    if !valid_token(&request.backend) {
        return Err(AppOwnedConfigError::InvalidBackendName);
    }
    let scope = match request
        .scope
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(value) => {
            if !valid_scope_token(value) {
                return Err(AppOwnedConfigError::InvalidOption);
            }
            Some(value.to_owned())
        }
        None => None,
    };
    let (client_id, client_secret) = validate_optional_client_pair(
        request.client_id.as_deref(),
        request.client_secret.as_deref(),
    )?;

    let mut args = if request.reauth {
        vec![
            "config".to_owned(),
            "update".to_owned(),
            request.remote.clone(),
            format!("--config={config}"),
            "--non-interactive".to_owned(),
        ]
    } else {
        vec![
            "config".to_owned(),
            "create".to_owned(),
            request.remote.clone(),
            request.backend.clone(),
            format!("--config={config}"),
            "--non-interactive".to_owned(),
        ]
    };
    args.push("config_refresh_token=false".to_owned());
    if request.backend == "drive" {
        args.push("config_change_team_drive=false".to_owned());
        if client_id.is_none() {
            args.push("config_shared_client_id=true".to_owned());
        }
        if let Some(scope) = scope {
            args.push(format!("scope={scope}"));
        }
    } else if request.backend == "onedrive" {
        args.push("config_type=onedrive".to_owned());
    }
    if let Some(cid) = client_id {
        args.push(format!("client_id={cid}"));
    }
    if let Some(csec) = client_secret {
        args.push(format!("client_secret={csec}"));
    }
    args.push(format!("token={}", request.token.expose()));
    Ok(args)
}

fn run_non_interactive_config(
    executable: &Path,
    args: &[&str],
    cancel: &AtomicBool,
) -> Result<NonInteractiveConfigResponse, AppOwnedConfigError> {
    let raw = process::run_capture(executable, args, DEFAULT_TIMEOUT, cancel, MAX_CAPTURE_BYTES)
        .map_err(AppOwnedConfigError::from)?;
    let text = std::str::from_utf8(&raw).map_err(|_| AppOwnedConfigError::CommandFailed(None))?;
    serde_json::from_str::<NonInteractiveConfigResponse>(text.trim())
        .map_err(|_| AppOwnedConfigError::CommandFailed(None))
}

fn pick_non_interactive_answer(
    option: &NonInteractiveConfigOption,
) -> Result<&str, AppOwnedConfigError> {
    if !option.default_str.is_empty() {
        return Ok(&option.default_str);
    }
    option
        .examples
        .first()
        .map(|example| example.value.as_str())
        .filter(|value| !value.is_empty())
        .ok_or(AppOwnedConfigError::CommandFailed(None))
}

fn map_rclone_failure(failure: RcloneFailure) -> AppOwnedConfigError {
    AppOwnedConfigError::from(failure)
}

/// `--config=<path>` is one argv element; no shell and no `RCLONE_CONFIG`
/// environment variable is involved.
fn config_arg(path: &Path) -> Result<String, AppOwnedConfigError> {
    let text = path.to_str().ok_or(AppOwnedConfigError::InvalidPath(
        "config path must be valid UTF-8",
    ))?;
    if text.contains('\0') || text.starts_with('-') {
        return Err(AppOwnedConfigError::InvalidPath(
            "config path contains invalid characters",
        ));
    }
    Ok(text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(path: &Path) -> AppOwnedRclone {
        let data_dir = PathBuf::from("/tmp/Olyvo");
        AppOwnedRclone::new(
            RcloneClient::with_executable(path.to_path_buf()),
            AppOwnedConfigPath::new(data_dir).unwrap(),
        )
    }

    #[test]
    fn only_the_injected_app_owned_data_dir_is_accepted() {
        // A caller can only name a directory; the adapter derives rclone.conf.
        assert!(AppOwnedConfigPath::new(PathBuf::from("Olyvo")).is_err());
        assert!(AppOwnedConfigPath::new(PathBuf::from("/tmp/other")).is_err());
        assert!(AppOwnedConfigPath::new(PathBuf::from("/tmp/Other")).is_err());
        assert!(AppOwnedConfigPath::new(PathBuf::from("/tmp/foo/../Olyvo")).is_err());
        // A full config path supplied as the "data dir" is not a directory
        // contract and cannot be constructed.
        assert!(AppOwnedConfigPath::new(PathBuf::from("/tmp/Olyvo/rclone.conf")).is_err());
        let pinned = AppOwnedConfigPath::new(PathBuf::from("/tmp/Olyvo")).unwrap();
        assert_eq!(pinned.config_path(), Path::new("/tmp/Olyvo/rclone.conf"));
        assert_eq!(pinned.data_dir(), Path::new("/tmp/Olyvo"));
        let owned = AppOwnedRclone::new(RcloneClient::new(), pinned);
        assert_eq!(owned.config_path(), Path::new("/tmp/Olyvo/rclone.conf"));
    }

    #[test]
    fn request_validation_rejects_injection_shaped_names() {
        let base = AppOwnedConfigRequest {
            backend: "webdav".to_owned(),
            remote: "my_drive".to_owned(),
            options: Vec::new(),
        };
        assert!(validate_request(&base).is_ok());
        for remote in ["", "Upper", "a:b", "a b", "a\n", "--rc", "a/conf"] {
            let mut request = base.clone();
            request.remote = remote.to_owned();
            assert_eq!(
                validate_request(&request),
                Err(AppOwnedConfigError::InvalidRemoteName),
                "{remote:?} must be rejected"
            );
        }
        let mut request = base.clone();
        request.options.push(("url".to_owned(), "x\0y".to_owned()));
        assert_eq!(
            validate_request(&request),
            Err(AppOwnedConfigError::InvalidOption)
        );
        let mut request = base.clone();
        request.options.push(("--rc".to_owned(), "x".to_owned()));
        assert_eq!(
            validate_request(&request),
            Err(AppOwnedConfigError::InvalidOption)
        );
    }

    #[test]
    fn config_arg_is_one_argv_element() {
        assert_eq!(
            config_arg(Path::new("/tmp/Olyvo/rclone.conf")).unwrap(),
            "/tmp/Olyvo/rclone.conf"
        );
        assert!(
            config_arg(Path::new("relative/rclone.conf"))
                .unwrap()
                .starts_with("relative/")
        );
    }

    #[test]
    fn request_debug_never_exposes_option_values() {
        let request = AppOwnedConfigRequest {
            backend: "webdav".to_owned(),
            remote: "my_drive".to_owned(),
            options: vec![("pass".to_owned(), "SENTINEL".to_owned())],
        };
        let debug = format!("{request:?}");
        assert!(!debug.contains("SENTINEL"));
        assert!(debug.contains("options: 1"));
    }

    #[cfg(unix)]
    #[test]
    fn create_remote_uses_argv_with_explicit_config_and_no_shell() {
        use std::os::unix::fs::PermissionsExt as _;

        let root =
            std::env::temp_dir().join(format!("olyvo-app-owned-argv-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let script = root.join("rclone");
        let args_file = root.join("args.txt");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit 0\n",
                args_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let owned = client(&script);
        owned
            .create_remote(
                &AppOwnedConfigRequest {
                    backend: "webdav".to_owned(),
                    remote: "my_drive".to_owned(),
                    options: vec![
                        ("url".to_owned(), "https://example.invalid/a b".to_owned()),
                        ("pass".to_owned(), "SENTI'NEL$".to_owned()),
                    ],
                },
                &AtomicBool::new(false),
            )
            .unwrap();
        let recorded = std::fs::read_to_string(&args_file).unwrap();
        let lines: Vec<&str> = recorded.lines().collect();
        assert_eq!(
            lines,
            vec![
                "config",
                "create",
                "my_drive",
                "webdav",
                "--config=/tmp/Olyvo/rclone.conf",
                "url=https://example.invalid/a b",
                "pass=SENTI'NEL$",
            ]
        );
        for forbidden in ["--rc", "authorize", "sync", "delete", "move", "purge"] {
            assert!(!lines.contains(&forbidden), "forbidden argv: {forbidden}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn delete_remote_never_accepts_a_managed_remote_name() {
        use std::os::unix::fs::PermissionsExt as _;

        let root =
            std::env::temp_dir().join(format!("olyvo-app-owned-delete-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let script = root.join("rclone");
        std::fs::write(&script, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let owned = client(&script);
        assert_eq!(
            owned.delete_remote("olyvo_google_acct_1", &AtomicBool::new(false)),
            Err(AppOwnedConfigError::InvalidRemoteName)
        );
        let _ = std::fs::remove_dir_all(&root);
    }
    #[cfg(unix)]
    #[test]
    fn list_directory_uses_the_app_owned_config_argument() {
        use std::os::unix::fs::PermissionsExt as _;

        let root =
            std::env::temp_dir().join(format!("olyvo-app-owned-list-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let script = root.join("rclone");
        let args_file = root.join("args.txt");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nprintf '[{{\"Name\":\"a.txt\",\"IsDir\":false,\"Size\":1}}]\\n'\n",
                args_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let owned = client(&script);
        let entries = owned
            .list_directory(
                &CloudPath::parse("my_drive:docs").unwrap(),
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(entries.len(), 1);
        let recorded = std::fs::read_to_string(&args_file).unwrap();
        let lines: Vec<&str> = recorded.lines().collect();
        assert_eq!(
            lines,
            vec![
                "lsjson",
                "--max-depth",
                "1",
                "my_drive:docs",
                "--config=/tmp/Olyvo/rclone.conf"
            ]
        );
        // Managed env path must never be mixed in: no memory-only --config=.
        assert!(!lines.contains(&"--config="));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn authorized_token_and_requests_never_expose_secrets_in_debug_or_display() {
        let token = AuthorizedToken::from_json(
            r#"{"access_token":"SENTINEL_ACCESS","refresh_token":"SENTINEL_REFRESH"}"#,
        )
        .unwrap();
        assert!(!format!("{token:?}").contains("SENTINEL"));
        assert!(!format!("{token}").contains("SENTINEL"));

        let auth_req = OAuthAuthorizeRequest {
            backend: "drive".to_owned(),
            scope: Some("drive.readonly".to_owned()),
            client_id: Some("SENTINEL_CID".to_owned()),
            client_secret: Some("-SENTINEL_SEC".to_owned()),
        };
        let auth_debug = format!("{auth_req:?}");
        assert!(!auth_debug.contains("SENTINEL"));
        assert!(auth_debug.contains("has_client_id: true"));
        assert!(auth_debug.contains("has_client_secret: true"));

        let create_req = AppOwnedOAuthCreateRequest {
            backend: "drive".to_owned(),
            remote: "google_drive".to_owned(),
            scope: Some("drive.readonly".to_owned()),
            client_id: Some("SENTINEL_CID".to_owned()),
            client_secret: Some("SENTINEL_SEC".to_owned()),
            token,
            reauth: false,
        };
        let create_debug = format!("{create_req:?}");
        assert!(!create_debug.contains("SENTINEL"));
        assert!(create_debug.contains("AuthorizedToken(<redacted>)"));
    }

    #[test]
    fn parse_authorize_output_handles_crlf_and_rejects_malformed_tokens() {
        let valid = b"notice line\r\nPaste the following into your remote machine --->\r\n{\"access_token\":\"tok_123\",\"token_type\":\"Bearer\"}\r\n<---End paste\r\n";
        let token = AuthorizedToken::parse_from_authorize_output(valid).unwrap();
        assert!(token.expose().contains("\"access_token\":\"tok_123\""));
        assert!(!token.expose().contains('\n'));

        assert_eq!(
            AuthorizedToken::parse_from_authorize_output(b"no markers"),
            Err(AppOwnedConfigError::InvalidToken)
        );
        assert_eq!(
            AuthorizedToken::parse_from_authorize_output(
                b"Paste the following into your remote machine --->\n{\"token_type\":\"Bearer\"}\n<---End paste\n"
            ),
            Err(AppOwnedConfigError::InvalidToken)
        );
        assert_eq!(
            AuthorizedToken::parse_from_authorize_output(
                b"Paste the following into your remote machine --->\n{\"access_token\":\"\"}\n<---End paste\n"
            ),
            Err(AppOwnedConfigError::InvalidToken)
        );
    }

    #[test]
    fn validate_authorize_argv_prevents_flag_injection_and_secret_without_id() {
        let missing_id = OAuthAuthorizeRequest {
            backend: "drive".to_owned(),
            scope: Some("drive.readonly".to_owned()),
            client_id: None,
            client_secret: Some("sec".to_owned()),
        };
        assert_eq!(
            build_authorize_argv(&missing_id),
            Err(AppOwnedConfigError::InvalidOption)
        );

        let hyphen_secret = OAuthAuthorizeRequest {
            backend: "drive".to_owned(),
            scope: Some("drive.readonly".to_owned()),
            client_id: Some("cid_1".to_owned()),
            client_secret: Some("-sec_with_leading_dash".to_owned()),
        };
        let args = build_authorize_argv(&hyphen_secret).unwrap();
        assert_eq!(
            args,
            vec![
                "--config=",
                "authorize",
                "--drive-scope=drive.readonly",
                "--",
                "drive",
                "cid_1",
                "-sec_with_leading_dash",
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn authorize_oauth_strips_parent_rclone_env_and_parses_stdout_token() {
        use std::os::unix::fs::PermissionsExt as _;

        let root =
            std::env::temp_dir().join(format!("olyvo-app-owned-authorize-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let script = root.join("rclone");
        let args_file = root.join("args.txt");
        let env_file = root.join("env.txt");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nenv | grep '^RCLONE_' > '{}' || true\nprintf 'Paste the following into your remote machine --->\\n{{\"access_token\":\"tok_ok\",\"refresh_token\":\"ref_ok\"}}\\n<---End paste\\n'\nexit 0\n",
                args_file.display(),
                env_file.display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let owned = client(&script);
        let token = owned
            .authorize_oauth(
                &OAuthAuthorizeRequest {
                    backend: "drive".to_owned(),
                    scope: Some("drive.readonly".to_owned()),
                    client_id: None,
                    client_secret: None,
                },
                Duration::from_secs(5),
                &AtomicBool::new(false),
            )
            .unwrap();
        assert!(token.expose().contains("tok_ok"));
        let recorded = std::fs::read_to_string(&args_file).unwrap();
        assert_eq!(
            recorded.lines().collect::<Vec<_>>(),
            vec![
                "--config=",
                "authorize",
                "--drive-scope=drive.readonly",
                "--",
                "drive"
            ]
        );
        let env_leaked = std::fs::read_to_string(&env_file).unwrap();
        assert!(env_leaked.trim().is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn write_oauth_remote_walks_non_interactive_continue_and_rejects_auth_prompts() {
        use std::os::unix::fs::PermissionsExt as _;

        let root =
            std::env::temp_dir().join(format!("olyvo-app-owned-oauth-step-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let script = root.join("rclone");
        let log_file = root.join("calls.txt");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\ncase \"$*\" in\n  *\"--continue\"*\"choose_driveid\"*)\n    printf '{{\"State\":\"\",\"Option\":null,\"Error\":\"\",\"Result\":\"\"}}\\n'\n    ;;\n  *)\n    printf '{{\"State\":\"choose_driveid\",\"Option\":{{\"Name\":\"config_driveid\",\"DefaultStr\":\"drive-0\",\"Examples\":[{{\"Value\":\"drive-0\"}}]}},\"Error\":\"\",\"Result\":\"\"}}\\n'\n    ;;\nesac\nexit 0\n",
                log_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let owned = client(&script);
        owned
            .write_oauth_remote(
                &AppOwnedOAuthCreateRequest {
                    backend: "onedrive".to_owned(),
                    remote: "work_onedrive".to_owned(),
                    scope: None,
                    client_id: None,
                    client_secret: None,
                    token: AuthorizedToken::from_json(
                        r#"{"access_token":"tok_od","token_type":"Bearer"}"#,
                    )
                    .unwrap(),
                    reauth: false,
                },
                &AtomicBool::new(false),
            )
            .unwrap();

        let log = std::fs::read_to_string(&log_file).unwrap();
        let calls: Vec<&str> = log.lines().collect();
        assert_eq!(calls.len(), 2);
        assert!(calls[0].contains("config create work_onedrive onedrive"));
        assert!(calls[0].contains("config_refresh_token=false"));
        assert!(calls[0].contains("config_type=onedrive"));
        assert!(calls[1].contains("config update work_onedrive"));
        assert!(calls[1].contains("--continue --state choose_driveid --result drive-0"));

        // An unexpected config_refresh_token prompt must be rejected without continuing.
        std::fs::write(
            &script,
            "#!/bin/sh\nprintf '{\"State\":\"reprompt\",\"Option\":{\"Name\":\"config_refresh_token\",\"DefaultStr\":\"true\"},\"Error\":\"\"}\\n'\n",
        )
        .unwrap();
        let err = owned
            .write_oauth_remote(
                &AppOwnedOAuthCreateRequest {
                    backend: "onedrive".to_owned(),
                    remote: "work_onedrive".to_owned(),
                    scope: None,
                    client_id: None,
                    client_secret: None,
                    token: AuthorizedToken::from_json(r#"{"access_token":"tok_od"}"#).unwrap(),
                    reauth: false,
                },
                &AtomicBool::new(false),
            )
            .unwrap_err();
        assert_eq!(err, AppOwnedConfigError::CommandFailed(None));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn authorize_oauth_cancel_kills_and_reaps_child_and_removes_rclone_env() {
        use std::os::unix::fs::PermissionsExt as _;

        let root = std::env::temp_dir().join(format!(
            "olyvo-app-owned-auth-cancel-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let script = root.join("rclone");
        std::fs::write(&script, "#!/bin/sh\nsleep 10\nexit 0\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let cancel_trigger = cancel.clone();
        let owned = client(&script);
        let handle = std::thread::spawn(move || {
            owned.authorize_oauth(
                &OAuthAuthorizeRequest {
                    backend: "dropbox".to_owned(),
                    scope: None,
                    client_id: None,
                    client_secret: None,
                },
                Duration::from_secs(10),
                &cancel_trigger,
            )
        });
        std::thread::sleep(Duration::from_millis(80));
        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        let err = handle.join().unwrap().unwrap_err();
        assert_eq!(err, AppOwnedConfigError::Cancelled);
        let _ = std::fs::remove_dir_all(&root);
    }
}
