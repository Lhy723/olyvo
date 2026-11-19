//! App-owned rclone config operations (ADR-0012).
//!
//! This is a narrow exception to the managed-account rule: only the explicit
//! app-owned path under Olyvo's data directory may be passed to `--config=`.
//! Secrets may enter argv here by owner approval, but no argv, stderr or config
//! content is logged or exposed through typed errors. `RCLONE_CONFIG` and the
//! user's config are never read.

use crate::{DEFAULT_TIMEOUT, MAX_CAPTURE_BYTES, RcloneClient, RcloneFailure, parse, process};
use olyvo_domain::{CloudEntry, CloudPath};
use std::{
    error::Error,
    fmt,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

/// Only this file name under Olyvo's data directory is writable by this path.
pub const APP_OWNED_CONFIG_FILE: &str = "rclone.conf";

/// Failure from an app-owned config operation. Never carries a secret, config
/// content, raw stderr or an arbitrary file path supplied by the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppOwnedConfigError {
    InvalidPath(&'static str),
    InvalidRemoteName,
    InvalidBackendName,
    InvalidOption,
    RcloneUnavailable,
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
            Self::InvalidOption => write!(f, "config option name is not valid"),
            Self::RcloneUnavailable => {
                write!(f, "rclone was not found; install rclone >= 1.76.0 first")
            }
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
            RcloneFailure::TimedOut { .. } => Self::CommandFailed(None),
            RcloneFailure::Cancelled => Self::CommandFailed(None),
            RcloneFailure::OutputTooLarge { .. } => Self::CommandFailed(None),
            RcloneFailure::UnsupportedVersion { .. } => Self::CommandFailed(None),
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
        if data_dir.file_name().and_then(|name| name.to_str()) != Some("Olyvo") {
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
        if !valid_token(path.remote_name()) {
            return Err(AppOwnedConfigError::InvalidRemoteName);
        }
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
}
