//! Managed-account rclone calls (ADR-0009).
//!
//! This module is data-only with respect to credentials: it knows nothing about
//! the Keychain, OAuth refresh or a credential store. A caller such as O2/O5
//! obtains a short-lived access token, hands it over, and refreshes it itself
//! when an operation returns [`ManagedError::TokenExpired`] or
//! [`ManagedError::TokenUnavailable`]. The adapter never refreshes hidden.
//!
//! Every managed child process gets:
//!
//! - a cleared environment plus exactly `PATH`, `HOME`, `TMPDIR`;
//! - a generated, opaque remote `olyvo_<provider>_<id>` and
//!   `RCLONE_CONFIG_OLYVO_<P>_<ID>_*` variables;
//! - a token JSON containing only `access_token`, `token_type` and a real
//!   RFC 3339 `expiry` (the caller's expiry minus a 60-second safety window);
//! - `--config=` so rclone never reads or writes the user's config file.
//!
//! Refresh tokens never enter the child environment or argv. Google's public
//! desktop `client_secret` is the only non-bearer secret that may be injected;
//! it is required by rclone's Drive backend. Microsoft and Dropbox client
//! secrets are refused at construction time.

use crate::{
    Availability, BackendCapabilities, COPY_STATS_ARGS, CapabilityProbeError, CopyChildExit,
    CopyOutcome, CopyRequest, DEFAULT_TIMEOUT, MAX_CAPTURE_BYTES, MINIMUM_RCLONE_VERSION,
    MkdirOutcome, RcloneClient, RcloneFailure, RcloneVersion, RecursiveEntry, StorageAboutOutcome,
    StreamSummary, StreamingOptions, TransferProgress, UploadOutcome, about, capability, parse,
    process, run_copy_child, stream_recursive_listing_with_env,
};
use olyvo_domain::{CloudEntry, CloudPath, format_unix_utc};
use serde::Serialize;
use std::{
    collections::BTreeSet,
    error::Error,
    ffi::{OsStr, OsString},
    fmt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// Tokens expiring within this window are rejected instead of injected.
const TOKEN_SAFETY_WINDOW: Duration = Duration::from_secs(60);

const MANAGED_REMOTE_PREFIX: &str = "olyvo_";
const MAX_ACCOUNT_ID_BYTES: usize = 64;
const MAX_CLIENT_ID_BYTES: usize = 512;
const MAX_SECRET_BYTES: usize = 512;
const MAX_ACCESS_TOKEN_BYTES: usize = 16_384;
const MAX_REMOTE_NAME_BYTES: usize = 128;

/// Provider of a managed account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ManagedProvider {
    Google,
    OneDrive,
    Dropbox,
}

impl ManagedProvider {
    pub const ALL: [Self; 3] = [Self::Google, Self::OneDrive, Self::Dropbox];

    /// Stable provider token used in remote names and error messages.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Google => "google",
            Self::OneDrive => "onedrive",
            Self::Dropbox => "dropbox",
        }
    }

    /// rclone backend name (`RCLONE_CONFIG_*_TYPE`).
    pub const fn rclone_backend(self) -> &'static str {
        match self {
            Self::Google => "drive",
            Self::OneDrive => "onedrive",
            Self::Dropbox => "dropbox",
        }
    }

    /// Google's desktop client secret is public by design and rclone's Drive
    /// backend requires it. No other provider client secret may be injected.
    pub const fn allows_public_client_secret(self) -> bool {
        matches!(self, Self::Google)
    }
}

impl fmt::Display for ManagedProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Managed remote names are generated from an opaque account id and restricted
/// to `[a-z0-9_]`. They never contain provider emails or display names.
pub fn is_valid_managed_remote_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_REMOTE_NAME_BYTES
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

/// A short-lived access token together with its real expiry.
///
/// The token is never exposed through `Debug` or `Display`. It is only readable
/// inside this module when the child environment is built.
#[derive(Clone)]
pub struct ManagedAccessToken {
    access_token: String,
    expires_at: SystemTime,
}

impl ManagedAccessToken {
    pub fn new(
        access_token: impl Into<String>,
        expires_at: SystemTime,
    ) -> Result<Self, ManagedError> {
        let access_token = access_token.into();
        if access_token.is_empty()
            || access_token.len() > MAX_ACCESS_TOKEN_BYTES
            || access_token.chars().any(char::is_control)
            || access_token.chars().any(char::is_whitespace)
        {
            return Err(ManagedError::InvalidAccessToken(
                "access token must be non-empty, at most 16384 bytes, and contain no control or whitespace characters",
            ));
        }
        Ok(Self {
            access_token,
            expires_at,
        })
    }

    /// The provider-reported expiry. The injected JSON uses this minus
    /// [`TOKEN_SAFETY_WINDOW`].
    pub fn expires_at(&self) -> SystemTime {
        self.expires_at
    }

    fn json_expiry(&self, now: SystemTime) -> Option<SystemTime> {
        let adjusted = self.expires_at.checked_sub(TOKEN_SAFETY_WINDOW)?;
        (adjusted > now).then_some(adjusted)
    }
}

impl fmt::Debug for ManagedAccessToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ManagedAccessToken")
            .field("access_token", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// Data-only description of one managed account.
///
/// No refresh token, Keychain handle or OAuth client lives here. Construct with
/// [`ManagedAccount::new`] and the builder methods; validation happens before
/// any value can reach a child process.
#[derive(Clone)]
pub struct ManagedAccount {
    provider: ManagedProvider,
    account_id: String,
    remote_name: String,
    token: Option<ManagedAccessToken>,
    client_id: String,
    google_client_secret: Option<String>,
    drive_id: Option<String>,
    drive_type: Option<String>,
}

impl ManagedAccount {
    pub fn new(
        provider: ManagedProvider,
        account_id: impl Into<String>,
        client_id: impl Into<String>,
    ) -> Result<Self, ManagedError> {
        let account_id = account_id.into();
        validate_account_id(&account_id)?;
        let client_id = client_id.into();
        validate_credential_text("client id", &client_id, MAX_CLIENT_ID_BYTES)?;
        let remote_name = format!(
            "{MANAGED_REMOTE_PREFIX}{}_{}",
            provider.as_str(),
            account_id
        );
        debug_assert!(is_valid_managed_remote_name(&remote_name));
        Ok(Self {
            provider,
            account_id,
            remote_name,
            token: None,
            client_id,
            google_client_secret: None,
            drive_id: None,
            drive_type: None,
        })
    }

    pub fn with_access_token(
        mut self,
        access_token: impl Into<String>,
        expires_at: SystemTime,
    ) -> Result<Self, ManagedError> {
        self.token = Some(ManagedAccessToken::new(access_token, expires_at)?);
        Ok(self)
    }

    /// Google only. Microsoft/Dropbox client secrets are refused because they
    /// are bearer-equivalent secrets and rclone does not need them here.
    pub fn with_google_client_secret(
        mut self,
        client_secret: impl Into<String>,
    ) -> Result<Self, ManagedError> {
        if !self.provider.allows_public_client_secret() {
            return Err(ManagedError::ClientSecretNotAllowed {
                provider: self.provider,
            });
        }
        let client_secret = client_secret.into();
        validate_credential_text("client secret", &client_secret, MAX_SECRET_BYTES)?;
        self.google_client_secret = Some(client_secret);
        Ok(self)
    }

    /// OneDrive only. rclone accepts `drive_id` and `drive_type` together.
    pub fn with_onedrive_drive(
        mut self,
        drive_id: impl Into<String>,
        drive_type: impl Into<String>,
    ) -> Result<Self, ManagedError> {
        if self.provider != ManagedProvider::OneDrive {
            return Err(ManagedError::DriveOptionsNotAllowed {
                provider: self.provider,
            });
        }
        let drive_id = drive_id.into();
        let drive_type = drive_type.into();
        validate_credential_text("drive id", &drive_id, MAX_SECRET_BYTES)?;
        validate_credential_text("drive type", &drive_type, MAX_SECRET_BYTES)?;
        self.drive_id = Some(drive_id);
        self.drive_type = Some(drive_type);
        Ok(self)
    }

    pub fn provider(&self) -> ManagedProvider {
        self.provider
    }

    /// Opaque stable id; never an email or display name.
    pub fn account_id(&self) -> &str {
        &self.account_id
    }

    /// Generated remote name: `olyvo_<provider>_<id>`.
    pub fn remote_name(&self) -> &str {
        &self.remote_name
    }

    pub fn client_id(&self) -> &str {
        &self.client_id
    }

    pub fn access_token(&self) -> Option<&ManagedAccessToken> {
        self.token.as_ref()
    }
}

impl fmt::Debug for ManagedAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ManagedAccount")
            .field("provider", &self.provider)
            .field("remote", &self.remote_name)
            .field("access_token", &self.token.as_ref().map(|_| "<redacted>"))
            .field("client_id", &"<redacted>")
            .field(
                "google_client_secret",
                &self.google_client_secret.as_ref().map(|_| "<redacted>"),
            )
            .field("drive", &self.drive_id.is_some())
            .finish_non_exhaustive()
    }
}

/// Platform values that stay allowlisted in every managed child.
#[derive(Clone)]
pub struct ManagedEnvBuilder {
    path: OsString,
    home: OsString,
    tmp: OsString,
}

impl ManagedEnvBuilder {
    /// Production defaults: the fixed `/usr/bin:/bin` PATH, the user's `HOME`
    /// and `TMPDIR` (falling back to `/tmp`). Executable resolution happens
    /// before this environment is applied.
    pub fn from_process() -> Result<Self, ManagedError> {
        let home =
            std::env::var_os("HOME").ok_or(ManagedError::MissingPlatformEnvironment("HOME"))?;
        let tmp = std::env::var_os("TMPDIR").unwrap_or_else(|| OsString::from("/tmp"));
        Self::new("/usr/bin:/bin", home, tmp)
    }

    /// Explicit platform values for tests and controlled environments.
    /// Production callers should use [`Self::from_process`].
    pub fn new(
        path: impl Into<OsString>,
        home: impl Into<OsString>,
        tmp: impl Into<OsString>,
    ) -> Result<Self, ManagedError> {
        let path = path.into();
        let home = home.into();
        let tmp = tmp.into();
        validate_env_value("PATH", &path)?;
        validate_env_value("HOME", &home)?;
        validate_env_value("TMPDIR", &tmp)?;
        Ok(Self { path, home, tmp })
    }

    /// Build the child environment for one or more managed accounts.
    ///
    /// `now` is explicit so expiry behavior is deterministic in tests. A token
    /// that is missing, already expired or expires within 60 seconds yields a
    /// typed error before any child process starts.
    pub fn build(
        &self,
        accounts: &[&ManagedAccount],
        now: SystemTime,
    ) -> Result<ManagedEnvironment, ManagedError> {
        if accounts.is_empty() {
            return Err(ManagedError::InvalidAccount(
                "at least one managed account is required",
            ));
        }
        let mut seen = BTreeSet::new();
        let mut vars = self.base_vars();
        let mut remotes = Vec::with_capacity(accounts.len());
        for account in accounts {
            if !seen.insert(account.remote_name.clone()) {
                return Err(ManagedError::DuplicateRemote(account.remote_name.clone()));
            }
            let token = account
                .token
                .as_ref()
                .ok_or_else(|| ManagedError::TokenUnavailable {
                    remote: account.remote_name.clone(),
                })?;
            let expiry = token
                .json_expiry(now)
                .ok_or_else(|| ManagedError::TokenExpired {
                    remote: account.remote_name.clone(),
                })?;
            let expiry = unix_seconds(expiry).ok_or_else(|| ManagedError::TokenExpired {
                remote: account.remote_name.clone(),
            })?;
            let token_json = serde_json::to_string(&TokenJson {
                access_token: &token.access_token,
                token_type: "Bearer",
                expiry: &format_rfc3339(expiry),
            })
            .map_err(|_| ManagedError::TokenEncoding)?;

            let prefix = config_prefix(&account.remote_name);
            push_var(
                &mut vars,
                &prefix,
                "TYPE",
                account.provider.rclone_backend(),
            );
            push_var(&mut vars, &prefix, "TOKEN", token_json);
            push_var(&mut vars, &prefix, "CLIENT_ID", &account.client_id);
            if let Some(secret) = &account.google_client_secret {
                push_var(&mut vars, &prefix, "CLIENT_SECRET", secret);
            }
            if let Some(drive_id) = &account.drive_id {
                push_var(&mut vars, &prefix, "DRIVE_ID", drive_id);
            }
            if let Some(drive_type) = &account.drive_type {
                push_var(&mut vars, &prefix, "DRIVE_TYPE", drive_type);
            }
            remotes.push(account.remote_name.clone());
        }
        Ok(ManagedEnvironment { vars, remotes })
    }

    pub fn build_for(
        &self,
        account: &ManagedAccount,
        now: SystemTime,
    ) -> Result<ManagedEnvironment, ManagedError> {
        self.build(&[account], now)
    }

    pub(crate) fn base_vars(&self) -> Vec<(OsString, OsString)> {
        vec![
            (OsString::from("PATH"), self.path.clone()),
            (OsString::from("HOME"), self.home.clone()),
            (OsString::from("TMPDIR"), self.tmp.clone()),
        ]
    }
}

impl fmt::Debug for ManagedEnvBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ManagedEnvBuilder")
            .field("path", &self.path)
            .field("home", &"<set>")
            .field("tmp", &"<set>")
            .finish()
    }
}

/// A generated child environment. `Debug` prints variable names only.
pub struct ManagedEnvironment {
    vars: Vec<(OsString, OsString)>,
    remotes: Vec<String>,
}

impl ManagedEnvironment {
    /// Raw child environment. The values include the short-lived access token;
    /// never log, persist or render them.
    pub fn vars(&self) -> &[(OsString, OsString)] {
        &self.vars
    }

    /// One raw child value; same sensitivity warning as [`Self::vars`].
    pub fn var(&self, name: &str) -> Option<&OsStr> {
        self.vars
            .iter()
            .find(|(candidate, _)| candidate == OsStr::new(name))
            .map(|(_, value)| value.as_os_str())
    }

    pub fn remote_names(&self) -> &[String] {
        &self.remotes
    }
}

impl fmt::Debug for ManagedEnvironment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&OsStr> = self.vars.iter().map(|(name, _)| name.as_os_str()).collect();
        f.debug_struct("ManagedEnvironment")
            .field("vars", &names)
            .field("remotes", &self.remotes)
            .finish()
    }
}

/// Result of a live managed probe: the binary version and the remote root
/// listing returned by the provider. A probe is not a fake "connected" flag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedProbe {
    pub version: RcloneVersion,
    pub entries: Vec<CloudEntry>,
}

/// Prepared managed rclone session.
///
/// Preparation resolves the executable to an absolute path and checks
/// `rclone >= 1.76.0` before any account operation. Each operation rebuilds the
/// environment from the current token state, so a caller can replace an expired
/// token via [`ManagedRclone::set_access_token`] and retry exactly once.
pub struct ManagedRclone {
    executable: PathBuf,
    version: RcloneVersion,
    accounts: Vec<ManagedAccount>,
    env_builder: ManagedEnvBuilder,
}

impl fmt::Debug for ManagedRclone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let remotes: Vec<&str> = self
            .accounts
            .iter()
            .map(|account| account.remote_name.as_str())
            .collect();
        f.debug_struct("ManagedRclone")
            .field("version", &self.version)
            .field("remotes", &remotes)
            .finish_non_exhaustive()
    }
}

impl ManagedRclone {
    pub fn prepare(
        client: RcloneClient,
        accounts: Vec<ManagedAccount>,
    ) -> Result<Self, ManagedError> {
        let env_builder = ManagedEnvBuilder::from_process()?;
        Self::prepare_with_environment(client, accounts, env_builder)
    }

    pub fn prepare_with_environment(
        client: RcloneClient,
        accounts: Vec<ManagedAccount>,
        env_builder: ManagedEnvBuilder,
    ) -> Result<Self, ManagedError> {
        if accounts.is_empty() {
            return Err(ManagedError::InvalidAccount(
                "at least one managed account is required",
            ));
        }
        let mut seen = BTreeSet::new();
        for account in &accounts {
            if !seen.insert(account.remote_name.as_str()) {
                return Err(ManagedError::DuplicateRemote(account.remote_name.clone()));
            }
        }

        let executable = client.absolute_executable().map_err(ManagedError::Rclone)?;
        if !executable.is_absolute() {
            return Err(ManagedError::AbsolutePathRequired);
        }
        let base = env_builder.base_vars();
        let raw = process::run_capture_with_env(
            &executable,
            &["version", "--config="],
            Some(&base),
            DEFAULT_TIMEOUT,
            &AtomicBool::new(false),
            MAX_CAPTURE_BYTES,
        )?;
        let output = String::from_utf8(raw)
            .map_err(|_| ManagedError::Rclone(RcloneFailure::InvalidResponse))?;
        let version = parse::parse_rclone_version(&output).ok_or(ManagedError::InvalidVersion)?;
        if version < MINIMUM_RCLONE_VERSION {
            return Err(ManagedError::UnsupportedVersion {
                found: version,
                minimum: MINIMUM_RCLONE_VERSION,
            });
        }

        Ok(Self {
            executable,
            version,
            accounts,
            env_builder,
        })
    }

    /// Absolute path of the rclone binary used by every managed child.
    pub fn rclone_executable(&self) -> &Path {
        &self.executable
    }

    pub fn rclone_version(&self) -> RcloneVersion {
        self.version
    }

    pub fn remote_names(&self) -> impl Iterator<Item = &str> {
        self.accounts
            .iter()
            .map(|account| account.remote_name.as_str())
    }

    /// Replace the in-memory access token after the caller refreshes it.
    /// The adapter itself never refreshes and never reads a refresh token.
    pub fn set_access_token(
        &mut self,
        remote: &str,
        access_token: impl Into<String>,
        expires_at: SystemTime,
    ) -> Result<(), ManagedError> {
        let token = ManagedAccessToken::new(access_token, expires_at)?;
        let account = self
            .accounts
            .iter_mut()
            .find(|account| account.remote_name == remote)
            .ok_or_else(|| ManagedError::UnknownRemote(remote.to_owned()))?;
        account.token = Some(token);
        Ok(())
    }

    /// Live probe of one managed remote: a root `lsjson` call, not just a
    /// local binary check. Success means rclone accepted the injected token and
    /// the provider answered.
    pub fn probe(
        &self,
        remote: &str,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<ManagedProbe, ManagedError> {
        let account = self.account_for(remote)?;
        let env = self.environment_for(&[account])?;
        let target = format!("{remote}:");
        let raw = self.run_lsjson(
            &["--max-depth", "1", target.as_str()],
            &env,
            timeout,
            cancel,
        )?;
        Ok(ManagedProbe {
            version: self.version,
            entries: raw,
        })
    }

    pub fn list_directory(
        &self,
        path: &CloudPath,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<Vec<CloudEntry>, ManagedError> {
        let account = self.account_for(path.remote())?;
        let env = self.environment_for(&[account])?;
        let target = path.as_rclone_arg();
        self.run_lsjson(
            &["--max-depth", "1", target.as_str()],
            &env,
            timeout,
            cancel,
        )
    }

    /// Copy one item without overwriting. Managed copies only target managed
    /// remotes in this session; source and destination may belong to different
    /// providers, in which case both accounts' variables are present.
    pub fn copy_item(
        &self,
        request: &CopyRequest,
        cancel: &AtomicBool,
    ) -> Result<CopyOutcome, ManagedError> {
        if cancel.load(Ordering::Relaxed) {
            return Ok(CopyOutcome::Cancelled);
        }
        let source_account = self.account_for(request.source.remote())?;
        let destination_account = self.account_for(request.destination.remote())?;
        let env = if source_account.remote_name == destination_account.remote_name {
            self.environment_for(&[source_account])?
        } else {
            self.environment_for(&[source_account, destination_account])?
        };

        let subcommand = if request.is_dir { "copy" } else { "copyto" };
        let source = request.source.as_rclone_arg();
        let destination = request.destination.as_rclone_arg();
        let mut child = process::spawn_null_stdio_with_env(
            &self.executable,
            &[
                subcommand,
                source.as_str(),
                destination.as_str(),
                "--ignore-existing",
                "--stats=0",
                "--config=",
            ],
            env.vars(),
        )?;

        loop {
            if cancel.load(Ordering::Relaxed) {
                process::kill_and_reap(&mut child);
                return Ok(CopyOutcome::Cancelled);
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    return if status.success() {
                        Ok(CopyOutcome::Copied { progress: None })
                    } else {
                        Err(ManagedError::Rclone(RcloneFailure::CommandFailed(
                            status.code(),
                        )))
                    };
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(100)),
                Err(err) => {
                    process::kill_and_reap(&mut child);
                    return Err(ManagedError::Rclone(RcloneFailure::Io(err)));
                }
            }
        }
    }

    /// Upload one local file to a managed remote without overwriting.
    ///
    /// Runs `rclone copyto <absolute local file> <remote path>
    /// --ignore-existing <stats flags> --config=` with the cleared,
    /// allowlisted environment. The short-lived token stays in the child
    /// environment and never enters argv. stdin/stdout are null and stderr is
    /// read only for numeric stats; a cancelled or timed-out child is killed
    /// and reaped before returning. As on the non-managed path, a successful
    /// exit does not distinguish a new write from an `--ignore-existing` skip.
    pub fn upload_file(
        &self,
        local_path: &Path,
        destination: &CloudPath,
        timeout: Duration,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(TransferProgress),
    ) -> Result<UploadOutcome, ManagedError> {
        if cancel.load(Ordering::Relaxed) {
            return Ok(UploadOutcome::Cancelled);
        }
        if !local_path.is_absolute() {
            return Err(ManagedError::AbsolutePathRequired);
        }
        let metadata = std::fs::metadata(local_path)
            .map_err(|error| ManagedError::Rclone(RcloneFailure::Io(error)))?;
        if !metadata.is_file() {
            return Err(ManagedError::Rclone(RcloneFailure::InvalidResponse));
        }
        let local = local_path
            .to_str()
            .ok_or(ManagedError::Rclone(RcloneFailure::InvalidResponse))?;
        let account = self.account_for(destination.remote())?;
        let env = self.environment_for(&[account])?;
        let destination_arg = destination.as_rclone_arg();
        let mut args = vec![
            "copyto",
            local,
            destination_arg.as_str(),
            "--ignore-existing",
        ];
        args.extend(COPY_STATS_ARGS);
        args.push("--config=");
        match run_copy_child(
            &self.executable,
            &args,
            Some(env.vars()),
            Some(timeout),
            cancel,
            on_progress,
        )? {
            CopyChildExit::Cancelled => Ok(UploadOutcome::Cancelled),
            CopyChildExit::Exited { status, progress } => {
                if status.success() {
                    Ok(UploadOutcome::Uploaded { progress })
                } else {
                    Err(ManagedError::Rclone(RcloneFailure::CommandFailed(
                        status.code(),
                    )))
                }
            }
        }
    }

    /// Create one directory in a managed remote without replacing anything.
    ///
    /// Runs `rclone mkdir <remote:path> --config=` with the cleared,
    /// allowlisted environment; the short-lived token stays in the child
    /// environment and never enters argv. rclone's `mkdir` is idempotent, so
    /// [`MkdirOutcome::Ensured`] means the directory exists afterwards, not
    /// that this call created it.
    ///
    /// This closes the empty-directory gap for managed copies: the desktop
    /// backend can route transfer's `ensure_directory` here once a managed
    /// session exists. A cancelled or timed-out child is killed and reaped.
    pub fn create_directory(
        &self,
        path: &CloudPath,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<MkdirOutcome, ManagedError> {
        if cancel.load(Ordering::Relaxed) {
            return Ok(MkdirOutcome::Cancelled);
        }
        let account = self.account_for(path.remote())?;
        let env = self.environment_for(&[account])?;
        let target = path.as_rclone_arg();
        match process::run_null_stdio(
            &self.executable,
            &["mkdir", target.as_str(), "--config="],
            Some(env.vars()),
            timeout,
            cancel,
        ) {
            Ok(_) => Ok(MkdirOutcome::Ensured),
            Err(RcloneFailure::Cancelled) => Ok(MkdirOutcome::Cancelled),
            Err(failure) => Err(ManagedError::Rclone(failure)),
        }
    }

    pub fn stream_recursive_listing<F>(
        &self,
        path: &CloudPath,
        timeout: Duration,
        cancel: &AtomicBool,
        on_entry: F,
    ) -> Result<StreamSummary, ManagedError>
    where
        F: FnMut(RecursiveEntry),
    {
        self.stream_recursive_listing_with_options(
            path,
            StreamingOptions::default(),
            timeout,
            cancel,
            on_entry,
        )
    }

    /// Managed [`RcloneClient::stream_recursive_listing_with_options`].
    ///
    /// `--config=` stays in its historical position; enabled options append
    /// their flags after it.
    pub fn stream_recursive_listing_with_options<F>(
        &self,
        path: &CloudPath,
        options: StreamingOptions,
        timeout: Duration,
        cancel: &AtomicBool,
        on_entry: F,
    ) -> Result<StreamSummary, ManagedError>
    where
        F: FnMut(RecursiveEntry),
    {
        let account = self.account_for(path.remote())?;
        let env = self.environment_for(&[account])?;
        let target = path.as_rclone_arg();
        let mut args = vec!["lsjson", "-R", target.as_str(), "--config="];
        if options.files_only {
            args.push("--files-only");
        }
        if options.no_mimetype {
            args.push("--no-mimetype");
        }
        stream_recursive_listing_with_env(
            &self.executable,
            &args,
            Some(env.vars()),
            timeout,
            cancel,
            on_entry,
        )
        .map_err(ManagedError::Rclone)
    }

    /// Probe explicit capabilities for a managed remote using the same cleared
    /// environment and `--config=` rule as every other managed call.
    pub fn probe_capabilities(
        &self,
        remote: &str,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<BackendCapabilities, ManagedError> {
        let account = self.account_for(remote)?;
        let env = self.environment_for(&[account])?;
        let target = format!("{remote}:");
        let mut args = capability::features_argv(&target).to_vec();
        args.push("--config=");
        let raw = process::run_capture_with_env(
            &self.executable,
            &args,
            Some(env.vars()),
            timeout,
            cancel,
            MAX_CAPTURE_BYTES,
        )?;
        let output = String::from_utf8(raw)
            .map_err(|_| ManagedError::Rclone(RcloneFailure::InvalidResponse))?;
        capability::parse_features_output(&output)
            .map_err(|failure| ManagedError::Capability(CapabilityProbeError::Rclone(failure)))
    }

    /// Read-only storage quota probe for a managed remote with cleared env
    /// and `--config=` isolation (short-lived access token only).
    pub fn probe_storage_about(
        &self,
        remote: &str,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<StorageAboutOutcome, ManagedError> {
        let caps = self.probe_capabilities(remote, timeout, cancel)?;
        if caps.about == Availability::Unsupported {
            return Ok(StorageAboutOutcome::Unsupported);
        }
        let account = self.account_for(remote)?;
        let env = self.environment_for(&[account])?;
        let target = format!("{remote}:");
        let mut args = about::about_argv(&target).to_vec();
        args.push("--config=");
        let raw = process::run_capture_with_env(
            &self.executable,
            &args,
            Some(env.vars()),
            timeout,
            cancel,
            MAX_CAPTURE_BYTES,
        )?;
        let output = String::from_utf8(raw)
            .map_err(|_| ManagedError::Rclone(RcloneFailure::InvalidResponse))?;
        about::parse_about_output(&output)
            .map_err(ManagedError::Rclone)
            .map(StorageAboutOutcome::Available)
    }

    fn account_for(&self, remote: &str) -> Result<&ManagedAccount, ManagedError> {
        self.accounts
            .iter()
            .find(|account| account.remote_name == remote)
            .ok_or_else(|| ManagedError::UnknownRemote(remote.to_owned()))
    }

    fn environment_for(
        &self,
        accounts: &[&ManagedAccount],
    ) -> Result<ManagedEnvironment, ManagedError> {
        self.env_builder.build(accounts, SystemTime::now())
    }

    fn run_lsjson(
        &self,
        path_args: &[&str],
        env: &ManagedEnvironment,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<Vec<CloudEntry>, ManagedError> {
        let mut args = vec!["lsjson"];
        args.extend_from_slice(path_args);
        args.push("--config=");
        let raw = process::run_capture_with_env(
            &self.executable,
            &args,
            Some(env.vars()),
            timeout,
            cancel,
            MAX_CAPTURE_BYTES,
        )?;
        let output = String::from_utf8(raw)
            .map_err(|_| ManagedError::Rclone(RcloneFailure::InvalidResponse))?;
        parse::parse_entries(&output).map_err(ManagedError::Rclone)
    }
}

/// Typed managed-call failure. No variant carries a token, client secret or
/// raw rclone stderr.
#[derive(Debug)]
pub enum ManagedError {
    InvalidAccount(&'static str),
    InvalidAccessToken(&'static str),
    ClientSecretNotAllowed {
        provider: ManagedProvider,
    },
    DriveOptionsNotAllowed {
        provider: ManagedProvider,
    },
    DuplicateRemote(String),
    UnknownRemote(String),
    TokenUnavailable {
        remote: String,
    },
    TokenExpired {
        remote: String,
    },
    MissingPlatformEnvironment(&'static str),
    InvalidEnvironmentVariable(&'static str),
    AbsolutePathRequired,
    InvalidVersion,
    UnsupportedVersion {
        found: RcloneVersion,
        minimum: RcloneVersion,
    },
    TokenEncoding,
    Capability(CapabilityProbeError),
    Rclone(RcloneFailure),
}

impl fmt::Display for ManagedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidAccount(detail) => write!(f, "managed account is invalid: {detail}"),
            Self::InvalidAccessToken(detail) => {
                write!(f, "managed access token is invalid: {detail}")
            }
            Self::ClientSecretNotAllowed { provider } => write!(
                f,
                "{provider} client secrets are not injected; only Google's public desktop client secret may be used"
            ),
            Self::DriveOptionsNotAllowed { provider } => write!(
                f,
                "drive id/type only apply to OneDrive accounts, not {provider}"
            ),
            Self::DuplicateRemote(remote) => {
                write!(f, "managed remote {remote} is listed more than once")
            }
            Self::UnknownRemote(remote) => write!(
                f,
                "managed remote {remote} is not part of this session; add the account first"
            ),
            Self::TokenUnavailable { remote } => write!(
                f,
                "no access token is available for managed remote {remote}; refresh the account, then retry"
            ),
            Self::TokenExpired { remote } => write!(
                f,
                "the access token for managed remote {remote} has expired or expires within 60 seconds; refresh it once, then retry"
            ),
            Self::MissingPlatformEnvironment(name) => write!(
                f,
                "the managed child environment requires {name}; it is not set"
            ),
            Self::InvalidEnvironmentVariable(name) => {
                write!(
                    f,
                    "the managed child environment value for {name} is invalid"
                )
            }
            Self::AbsolutePathRequired => write!(
                f,
                "managed rclone calls require an absolute rclone executable path"
            ),
            Self::InvalidVersion => {
                write!(f, "rclone returned an unrecognized version string")
            }
            Self::UnsupportedVersion { found, minimum } => {
                write!(f, "rclone {found} is older than the required {minimum}")
            }
            Self::TokenEncoding => {
                write!(
                    f,
                    "the managed access token could not be encoded for the child"
                )
            }
            Self::Capability(error) => error.fmt(f),
            Self::Rclone(failure) => failure.fmt(f),
        }
    }
}

impl Error for ManagedError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Rclone(failure) => Some(failure),
            Self::Capability(error) => Some(error),
            _ => None,
        }
    }
}

impl From<RcloneFailure> for ManagedError {
    fn from(failure: RcloneFailure) -> Self {
        Self::Rclone(failure)
    }
}

#[derive(Serialize)]
struct TokenJson<'a> {
    access_token: &'a str,
    token_type: &'static str,
    expiry: &'a str,
}

fn config_prefix(remote: &str) -> String {
    format!("RCLONE_CONFIG_{}_", remote.to_ascii_uppercase())
}

fn push_var(
    vars: &mut Vec<(OsString, OsString)>,
    prefix: &str,
    suffix: &str,
    value: impl AsRef<OsStr>,
) {
    vars.push((
        OsString::from(format!("{prefix}{suffix}")),
        value.as_ref().to_os_string(),
    ));
}

fn validate_account_id(account_id: &str) -> Result<(), ManagedError> {
    if account_id.is_empty() || account_id.len() > MAX_ACCOUNT_ID_BYTES {
        return Err(ManagedError::InvalidAccount(
            "account id must be non-empty and at most 64 bytes",
        ));
    }
    if !account_id
        .bytes()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
    {
        return Err(ManagedError::InvalidAccount(
            "account id may contain only a-z, 0-9 and _",
        ));
    }
    Ok(())
}

fn validate_credential_text(
    field: &'static str,
    value: &str,
    max_bytes: usize,
) -> Result<(), ManagedError> {
    if value.is_empty()
        || value.len() > max_bytes
        || value.chars().any(char::is_control)
        || value.chars().any(char::is_whitespace)
    {
        return Err(ManagedError::InvalidAccount(detail_for(field)));
    }
    Ok(())
}

fn detail_for(field: &'static str) -> &'static str {
    match field {
        "client id" => {
            "client id must be non-empty, at most 512 bytes, and contain no control or whitespace characters"
        }
        "client secret" => {
            "client secret must be non-empty, at most 512 bytes, and contain no control or whitespace characters"
        }
        "drive id" => {
            "drive id must be non-empty, at most 512 bytes, and contain no control or whitespace characters"
        }
        "drive type" => {
            "drive type must be non-empty, at most 512 bytes, and contain no control or whitespace characters"
        }
        _ => "a managed account field is invalid",
    }
}

fn validate_env_value(name: &'static str, value: &OsStr) -> Result<(), ManagedError> {
    if value.is_empty() || value.to_string_lossy().contains('\0') {
        return Err(ManagedError::InvalidEnvironmentVariable(name));
    }
    Ok(())
}

fn unix_seconds(time: SystemTime) -> Option<u64> {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_secs())
}

/// RFC 3339 UTC, second precision. rclone needs a real expiry, not a
/// far-future placeholder.
fn format_rfc3339(unix_seconds: u64) -> String {
    format_unix_utc(unix_seconds)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    const GOOGLE_TOKEN: &str = "sentinel-access-token-google";
    const GOOGLE_SECRET: &str = "sentinel-google-client-secret";
    const ONEDRIVE_TOKEN: &str = "sentinel-access-token-onedrive";
    const DROPBOX_TOKEN: &str = "sentinel-access-token-dropbox";
    const FIXED_NOW_SECS: u64 = 1_735_689_600;

    fn fixed_now() -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(FIXED_NOW_SECS)
    }

    fn builder() -> ManagedEnvBuilder {
        ManagedEnvBuilder::new(
            "/usr/bin:/bin",
            "/tmp/olyvo-managed-home",
            "/tmp/olyvo-managed-tmp",
        )
        .unwrap()
    }

    fn account(provider: ManagedProvider) -> ManagedAccount {
        ManagedAccount::new(provider, "acct_1", "public-client-id").unwrap()
    }

    fn google_account() -> ManagedAccount {
        account(ManagedProvider::Google)
            .with_access_token(GOOGLE_TOKEN, fixed_now() + Duration::from_secs(3_661))
            .unwrap()
            .with_google_client_secret(GOOGLE_SECRET)
            .unwrap()
    }

    fn live_account(provider: ManagedProvider) -> ManagedAccount {
        let token = match provider {
            ManagedProvider::Google => GOOGLE_TOKEN,
            ManagedProvider::OneDrive => ONEDRIVE_TOKEN,
            ManagedProvider::Dropbox => DROPBOX_TOKEN,
        };
        account(provider)
            .with_access_token(token, SystemTime::now() + Duration::from_secs(3_600))
            .unwrap()
    }

    fn env_map(env: &ManagedEnvironment) -> BTreeMap<String, String> {
        env.vars()
            .iter()
            .map(|(name, value)| {
                (
                    name.to_string_lossy().into_owned(),
                    value.to_string_lossy().into_owned(),
                )
            })
            .collect()
    }

    fn rclone_names(map: &BTreeMap<String, String>) -> BTreeSet<String> {
        map.keys()
            .filter(|name| name.starts_with("RCLONE"))
            .cloned()
            .collect()
    }

    fn expected_names(remote: &str, suffixes: &[&str]) -> BTreeSet<String> {
        let prefix = config_prefix(remote);
        suffixes
            .iter()
            .map(|suffix| format!("{prefix}{suffix}"))
            .collect()
    }

    fn token_name(remote: &str) -> String {
        format!("{}TOKEN", config_prefix(remote))
    }

    fn token_value(map: &BTreeMap<String, String>, remote: &str) -> serde_json::Value {
        let value = map
            .get(&token_name(remote))
            .unwrap_or_else(|| panic!("missing token for {remote}"));
        serde_json::from_str(value).expect("token JSON")
    }

    fn assert_token_payload(
        map: &BTreeMap<String, String>,
        remote: &str,
        token: &str,
        now: SystemTime,
    ) {
        let json = token_value(map, remote);
        let keys: BTreeSet<&str> = json
            .as_object()
            .expect("token object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            BTreeSet::from(["access_token", "expiry", "token_type"])
        );
        assert_eq!(json["access_token"].as_str(), Some(token));
        assert_eq!(json["token_type"].as_str(), Some("Bearer"));
        let expiry = json["expiry"].as_str().expect("expiry string");
        assert!(
            expiry > format_rfc3339(unix_seconds(now).unwrap()).as_str(),
            "expiry {expiry} must be in the future"
        );

        let dedicated = token_name(remote);
        for (name, value) in map {
            if name == &dedicated {
                assert!(value.contains(token));
            } else {
                assert!(
                    !value.contains(token),
                    "token leaked into child variable {name}"
                );
            }
        }
    }

    fn assert_value_only_in(map: &BTreeMap<String, String>, value: &str, expected: &str) {
        for (name, candidate) in map {
            if name == expected {
                assert!(
                    candidate.contains(value),
                    "expected {value} in child variable {name}"
                );
            } else {
                assert!(
                    !candidate.contains(value),
                    "managed secret leaked into child variable {name}"
                );
            }
        }
    }

    #[test]
    fn formats_rfc3339_instants() {
        assert_eq!(format_rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_rfc3339(FIXED_NOW_SECS), "2025-01-01T00:00:00Z");
        assert_eq!(format_rfc3339(1_709_164_800), "2024-02-29T00:00:00Z");
        assert_eq!(
            format_rfc3339(FIXED_NOW_SECS + 3_601),
            "2025-01-01T01:00:01Z"
        );
    }

    #[test]
    fn remote_names_are_opaque_and_use_the_generated_charset() {
        for provider in ManagedProvider::ALL {
            let account = account(provider);
            let remote = account.remote_name();
            assert_eq!(remote, format!("olyvo_{}_acct_1", provider.as_str()));
            assert!(is_valid_managed_remote_name(remote));
            assert!(
                remote
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            );
            assert!(!remote.contains('@'));
            assert!(!remote.contains(' '));
        }
        assert_eq!(ManagedProvider::Google.rclone_backend(), "drive");
        assert_eq!(ManagedProvider::OneDrive.rclone_backend(), "onedrive");
        assert_eq!(ManagedProvider::Dropbox.rclone_backend(), "dropbox");
    }

    #[test]
    fn invalid_account_ids_and_credentials_are_rejected() {
        for bad in ["", "Acct", "acct-1", "acct.1", "acct 1", "acct/1"] {
            assert!(
                ManagedAccount::new(ManagedProvider::Google, bad, "client").is_err(),
                "{bad:?} must be rejected"
            );
        }
        let too_long = "a".repeat(MAX_ACCOUNT_ID_BYTES + 1);
        assert!(ManagedAccount::new(ManagedProvider::Google, too_long, "client").is_err());
        assert!(ManagedAccount::new(ManagedProvider::Google, "acct_1", "").is_err());
        assert!(ManagedAccount::new(ManagedProvider::Google, "acct_1", "client id").is_err());
        assert!(
            account(ManagedProvider::Google)
                .with_access_token("", fixed_now())
                .is_err()
        );
        assert!(
            account(ManagedProvider::Google)
                .with_access_token("has space", fixed_now())
                .is_err()
        );
    }

    #[test]
    fn client_secret_is_google_only() {
        let google = account(ManagedProvider::Google)
            .with_google_client_secret(GOOGLE_SECRET)
            .unwrap();
        assert_eq!(google.google_client_secret.as_deref(), Some(GOOGLE_SECRET));

        for provider in [ManagedProvider::OneDrive, ManagedProvider::Dropbox] {
            match account(provider).with_google_client_secret("sentinel-provider-secret") {
                Err(ManagedError::ClientSecretNotAllowed { provider: found }) => {
                    assert_eq!(found, provider);
                }
                other => panic!("unexpected result for {provider}: {other:?}"),
            }
        }
        assert!(
            account(ManagedProvider::Google)
                .with_google_client_secret("")
                .is_err()
        );
    }

    #[test]
    fn drive_options_are_onedrive_only() {
        let onedrive = account(ManagedProvider::OneDrive)
            .with_onedrive_drive("drive-abc", "personal")
            .unwrap();
        assert_eq!(onedrive.drive_id.as_deref(), Some("drive-abc"));
        assert_eq!(onedrive.drive_type.as_deref(), Some("personal"));

        for provider in [ManagedProvider::Google, ManagedProvider::Dropbox] {
            match account(provider).with_onedrive_drive("drive-abc", "personal") {
                Err(ManagedError::DriveOptionsNotAllowed { provider: found }) => {
                    assert_eq!(found, provider);
                }
                other => panic!("unexpected result for {provider}: {other:?}"),
            }
        }
    }

    #[test]
    fn google_environment_is_exactly_allowlisted() {
        let account = google_account();
        let env = builder().build_for(&account, fixed_now()).unwrap();
        let map = env_map(&env);
        let expected = expected_names(
            "olyvo_google_acct_1",
            &["TYPE", "TOKEN", "CLIENT_ID", "CLIENT_SECRET"],
        );
        assert_eq!(rclone_names(&map), expected);
        assert_eq!(map.keys().cloned().collect::<BTreeSet<_>>(), {
            let mut names = expected.clone();
            names.extend(["PATH", "HOME", "TMPDIR"].map(str::to_owned));
            names
        });
        assert_eq!(map["PATH"], "/usr/bin:/bin");
        assert_eq!(map["HOME"], "/tmp/olyvo-managed-home");
        assert_eq!(map["TMPDIR"], "/tmp/olyvo-managed-tmp");
        assert_eq!(env.remote_names(), ["olyvo_google_acct_1"]);

        let prefix = config_prefix("olyvo_google_acct_1");
        assert_eq!(map[&format!("{prefix}TYPE")], "drive");
        assert_eq!(map[&format!("{prefix}CLIENT_ID")], "public-client-id");
        assert_eq!(map[&format!("{prefix}CLIENT_SECRET")], GOOGLE_SECRET);
        assert_value_only_in(&map, GOOGLE_SECRET, &format!("{prefix}CLIENT_SECRET"));
        assert_eq!(
            token_value(&map, "olyvo_google_acct_1")["expiry"].as_str(),
            Some("2025-01-01T01:00:01Z")
        );
        assert_token_payload(&map, "olyvo_google_acct_1", GOOGLE_TOKEN, fixed_now());

        for (name, value) in &map {
            assert!(!name.to_ascii_uppercase().contains("REFRESH"));
            assert!(!value.contains("refresh_token"));
        }
        assert!(!map.contains_key("RCLONE_CONFIG"));
        assert!(!map.contains_key("RCLONE_CONFIG_PASS"));
    }

    #[test]
    fn onedrive_environment_carries_drive_fields() {
        let account = account(ManagedProvider::OneDrive)
            .with_access_token(ONEDRIVE_TOKEN, fixed_now() + Duration::from_secs(3_600))
            .unwrap()
            .with_onedrive_drive("drive-abc", "personal")
            .unwrap();
        let env = builder().build_for(&account, fixed_now()).unwrap();
        let map = env_map(&env);
        let expected = expected_names(
            "olyvo_onedrive_acct_1",
            &["TYPE", "TOKEN", "CLIENT_ID", "DRIVE_ID", "DRIVE_TYPE"],
        );
        assert_eq!(rclone_names(&map), expected);

        let prefix = config_prefix("olyvo_onedrive_acct_1");
        assert_eq!(map[&format!("{prefix}TYPE")], "onedrive");
        assert_eq!(map[&format!("{prefix}DRIVE_ID")], "drive-abc");
        assert_eq!(map[&format!("{prefix}DRIVE_TYPE")], "personal");
        assert!(!map.keys().any(|name| name.ends_with("CLIENT_SECRET")));
        assert_token_payload(&map, "olyvo_onedrive_acct_1", ONEDRIVE_TOKEN, fixed_now());
    }

    #[test]
    fn dropbox_environment_carries_no_secret_or_drive_fields() {
        let account = account(ManagedProvider::Dropbox)
            .with_access_token(DROPBOX_TOKEN, fixed_now() + Duration::from_secs(3_600))
            .unwrap();
        let env = builder().build_for(&account, fixed_now()).unwrap();
        let map = env_map(&env);
        let expected = expected_names("olyvo_dropbox_acct_1", &["TYPE", "TOKEN", "CLIENT_ID"]);
        assert_eq!(rclone_names(&map), expected);
        assert!(!map.keys().any(|name| name.ends_with("CLIENT_SECRET")));
        assert!(!map.keys().any(|name| name.ends_with("DRIVE_ID")));
        assert!(!map.keys().any(|name| name.ends_with("DRIVE_TYPE")));
        assert_eq!(
            map[&format!("{}TYPE", config_prefix("olyvo_dropbox_acct_1"))],
            "dropbox"
        );
        assert_token_payload(&map, "olyvo_dropbox_acct_1", DROPBOX_TOKEN, fixed_now());
    }

    #[test]
    fn expired_and_unavailable_tokens_are_typed() {
        let now = fixed_now();
        let base = account(ManagedProvider::Google);
        match builder().build_for(&base, now) {
            Err(ManagedError::TokenUnavailable { remote }) => {
                assert_eq!(remote, "olyvo_google_acct_1");
            }
            other => panic!("expected TokenUnavailable, got {other:?}"),
        }

        for offset in [0_u64, 30, 59, 60] {
            let account = base
                .clone()
                .with_access_token("short-lived", now + Duration::from_secs(offset))
                .unwrap();
            match builder().build_for(&account, now) {
                Err(ManagedError::TokenExpired { remote }) => {
                    assert_eq!(remote, "olyvo_google_acct_1");
                }
                other => panic!("expected TokenExpired at offset {offset}, got {other:?}"),
            }
        }

        let account = base
            .with_access_token("valid", now + Duration::from_secs(61))
            .unwrap();
        let env = builder().build_for(&account, now).unwrap();
        assert_eq!(
            token_value(&env_map(&env), "olyvo_google_acct_1")["expiry"].as_str(),
            Some("2025-01-01T00:00:01Z")
        );
    }

    #[test]
    fn debug_never_exposes_credentials() {
        let account = google_account();
        let debug = format!("{account:?}");
        assert!(!debug.contains(GOOGLE_TOKEN));
        assert!(!debug.contains(GOOGLE_SECRET));
        assert!(!debug.contains("public-client-id"));
        assert!(debug.contains("<redacted>"));

        let token = ManagedAccessToken::new(GOOGLE_TOKEN, fixed_now()).unwrap();
        let debug = format!("{token:?}");
        assert!(!debug.contains(GOOGLE_TOKEN));
        assert!(debug.contains("<redacted>"));

        let env = builder().build_for(&google_account(), fixed_now()).unwrap();
        let debug = format!("{env:?}");
        assert!(!debug.contains(GOOGLE_TOKEN));
        assert!(!debug.contains(GOOGLE_SECRET));
    }

    #[test]
    fn duplicate_remote_is_rejected() {
        let first = google_account();
        let second = first.clone();
        match builder().build(&[&first, &second], fixed_now()) {
            Err(ManagedError::DuplicateRemote(remote)) => {
                assert_eq!(remote, "olyvo_google_acct_1");
            }
            other => panic!("expected DuplicateRemote, got {other:?}"),
        }
    }

    #[cfg(unix)]
    const DEFAULT_SHIM: &str = r#"if [ "$1" = version ]; then
  printenv > "$root/version-env.txt"
  echo 'rclone v1.76.0'
  exit 0
fi
echo "$1" >> "$root/calls.txt"
printf '%s\n' "$@" > "$root/args.txt"
printenv > "$root/env.txt"
case "$1" in
  lsjson)
    if [ "$2" = "-R" ]; then
      printf '[\n{"Path":"sub/a.txt","Name":"a.txt","IsDir":false,"Size":4},\n{"Path":"sub","Name":"sub","IsDir":true,"Size":0}\n]\n'
    else
      printf '[{"Name":"root.txt","IsDir":false,"Size":3}]\n'
    fi
    ;;
esac
exit 0
"#;

    #[cfg(unix)]
    struct Shim {
        root: PathBuf,
    }

    #[cfg(unix)]
    impl Shim {
        fn new(name: &str, body: &str) -> Self {
            use std::os::unix::fs::PermissionsExt;

            let root =
                std::env::temp_dir().join(format!("olyvo-managed-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(root.join("bin")).unwrap();
            std::fs::create_dir_all(root.join("home")).unwrap();
            std::fs::create_dir_all(root.join("tmp")).unwrap();
            let script = root.join("bin/rclone");
            std::fs::write(
                &script,
                format!("#!/bin/sh\nroot='{}'\n{body}", root.display()),
            )
            .unwrap();
            let mut permissions = std::fs::metadata(&script).unwrap().permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(&script, permissions).unwrap();
            Self { root }
        }

        fn default(name: &str) -> Self {
            Self::new(name, DEFAULT_SHIM)
        }

        fn path(&self, name: &str) -> PathBuf {
            self.root.join(name)
        }

        fn builder(&self) -> ManagedEnvBuilder {
            ManagedEnvBuilder::new("/usr/bin:/bin", self.path("home"), self.path("tmp")).unwrap()
        }

        fn prepare(&self, accounts: Vec<ManagedAccount>) -> Result<ManagedRclone, ManagedError> {
            ManagedRclone::prepare_with_environment(
                RcloneClient::with_executable(self.path("bin/rclone")),
                accounts,
                self.builder(),
            )
        }

        fn read(&self, name: &str) -> Option<String> {
            std::fs::read_to_string(self.path(name)).ok()
        }

        fn args(&self) -> Vec<String> {
            self.read("args.txt")
                .unwrap_or_default()
                .lines()
                .map(str::to_owned)
                .collect()
        }

        fn env(&self) -> BTreeMap<String, String> {
            self.read("env.txt")
                .map(|text| parse_env(&text))
                .unwrap_or_default()
        }

        fn calls(&self) -> Vec<String> {
            self.read("calls.txt")
                .unwrap_or_default()
                .lines()
                .map(str::to_owned)
                .collect()
        }
    }

    #[cfg(unix)]
    impl Drop for Shim {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[cfg(unix)]
    fn parse_env(text: &str) -> BTreeMap<String, String> {
        text.lines()
            .filter_map(|line| {
                line.split_once('=')
                    .map(|(name, value)| (name.to_owned(), value.to_owned()))
            })
            .collect()
    }

    #[cfg(unix)]
    fn assert_allowlisted(map: &BTreeMap<String, String>, expected: &BTreeSet<String>) {
        let shell_vars = ["PWD", "SHLVL", "_", "OLDPWD"];
        for name in map.keys() {
            assert!(
                expected.contains(name)
                    || shell_vars.contains(&name.as_str())
                    || ["PATH", "HOME", "TMPDIR"].contains(&name.as_str()),
                "unexpected inherited child variable {name}"
            );
        }
        for name in ["PATH", "HOME", "TMPDIR"] {
            assert!(map.contains_key(name), "missing allowlisted {name}");
        }
        assert_eq!(rclone_names(map), *expected);
        for (name, value) in map {
            assert!(!name.to_ascii_uppercase().contains("REFRESH"));
            assert!(!value.contains("refresh_token"));
        }
    }

    #[cfg(unix)]
    fn assert_argv_safe(args: &[String], token: &str, secret: Option<&str>) {
        assert!(!args.is_empty());
        assert!(
            [
                "version", "lsjson", "mkdir", "copy", "copyto", "backend", "about"
            ]
            .contains(&args[0].as_str()),
            "unexpected subcommand {}",
            args[0]
        );
        assert!(
            args.iter().any(|arg| arg == "--config="),
            "--config= is required"
        );
        assert!(
            !args
                .iter()
                .any(|arg| arg.starts_with("--config=") && arg != "--config="),
            "--config must never point at a file"
        );
        for arg in args {
            assert!(!arg.contains(token), "token in argv");
            if let Some(secret) = secret {
                assert!(!arg.contains(secret), "client secret in argv");
            }
            assert!(!arg.contains("refresh_token"));
            assert!(!arg.contains("rclone.conf"));
        }
        for forbidden in [
            "--rc",
            "--rc-addr",
            "authorize",
            "config",
            "sync",
            "delete",
            "move",
            "purge",
        ] {
            assert!(
                !args.iter().any(|arg| arg == forbidden),
                "forbidden argv token {forbidden}"
            );
        }
    }

    #[cfg(unix)]
    fn walk(dir: &Path, files: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, files);
            } else {
                files.push(path);
            }
        }
    }

    #[cfg(unix)]
    fn assert_no_config_or_token_files(shim: &Shim, token: &str) {
        let mut files = Vec::new();
        walk(&shim.root, &mut files);
        assert!(
            !files
                .iter()
                .any(|file| file.file_name().is_some_and(|name| name == "rclone.conf")),
            "rclone wrote a config file"
        );
        for directory in ["home", "tmp"] {
            let mut written = Vec::new();
            walk(&shim.path(directory), &mut written);
            assert!(
                written.is_empty(),
                "rclone wrote unexpected files into {directory}: {written:?}"
            );
        }
        for file in &files {
            if file.file_name().is_some_and(|name| name == "env.txt") {
                continue;
            }
            let bytes = std::fs::read(file).unwrap();
            assert!(
                !bytes
                    .windows(token.len())
                    .any(|window| window == token.as_bytes()),
                "token written to {}",
                file.display()
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn prepare_requires_an_absolute_supported_rclone() {
        let shim = Shim::new("old-version", "echo 'rclone v1.65.2'\nexit 0");
        match shim.prepare(vec![live_account(ManagedProvider::Google)]) {
            Err(ManagedError::UnsupportedVersion { found, minimum }) => {
                assert_eq!(found, RcloneVersion::new(1, 65, 2));
                assert_eq!(minimum, MINIMUM_RCLONE_VERSION);
            }
            other => panic!("expected UnsupportedVersion, got {other:?}"),
        }

        let missing = ManagedRclone::prepare(
            RcloneClient::with_executable(PathBuf::from("/olyvo-missing/rclone")),
            vec![live_account(ManagedProvider::Google)],
        );
        assert!(matches!(
            missing,
            Err(ManagedError::Rclone(RcloneFailure::NotFound))
        ));

        let shim = Shim::default("absolute-version");
        let managed = shim
            .prepare(vec![live_account(ManagedProvider::Google)])
            .unwrap();
        assert!(managed.rclone_executable().is_absolute());
        assert_eq!(managed.rclone_version(), RcloneVersion::new(1, 76, 0));
    }

    #[cfg(unix)]
    #[test]
    fn version_check_runs_without_credentials() {
        let shim = Shim::default("version-env");
        let account = live_account(ManagedProvider::Google)
            .with_google_client_secret(GOOGLE_SECRET)
            .unwrap();
        shim.prepare(vec![account]).unwrap();
        let text = shim.read("version-env.txt").unwrap();
        let map = parse_env(&text);
        assert!(
            !map.keys().any(|name| name.starts_with("RCLONE")),
            "version must not receive managed config variables"
        );
        assert!(!text.contains(GOOGLE_TOKEN));
        assert!(!text.contains(GOOGLE_SECRET));
        assert_eq!(map["PATH"], "/usr/bin:/bin");
        assert_eq!(map["HOME"], shim.path("home").to_str().unwrap());
        assert_eq!(map["TMPDIR"], shim.path("tmp").to_str().unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn managed_list_uses_env_only_config() {
        let shim = Shim::default("list");
        let managed = shim
            .prepare(vec![live_account(ManagedProvider::Google)])
            .unwrap();
        let path = CloudPath::parse("olyvo_google_acct_1:docs").unwrap();
        let entries = managed
            .list_directory(&path, Duration::from_secs(2), &AtomicBool::new(false))
            .unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "root.txt");
        assert_eq!(
            shim.args(),
            vec![
                "lsjson",
                "--max-depth",
                "1",
                "olyvo_google_acct_1:docs",
                "--config="
            ]
        );
        let map = shim.env();
        let expected = expected_names("olyvo_google_acct_1", &["TYPE", "TOKEN", "CLIENT_ID"]);
        assert_allowlisted(&map, &expected);
        assert_token_payload(&map, "olyvo_google_acct_1", GOOGLE_TOKEN, SystemTime::now());
        assert_argv_safe(&shim.args(), GOOGLE_TOKEN, None);
        assert_no_config_or_token_files(&shim, GOOGLE_TOKEN);
        assert_eq!(shim.calls(), ["lsjson"]);
    }

    #[cfg(unix)]
    #[test]
    fn managed_probe_is_a_live_root_listing() {
        let shim = Shim::default("probe");
        let managed = shim
            .prepare(vec![live_account(ManagedProvider::Google)])
            .unwrap();
        let probe = managed
            .probe(
                "olyvo_google_acct_1",
                Duration::from_secs(2),
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(probe.version, RcloneVersion::new(1, 76, 0));
        assert_eq!(probe.entries.len(), 1);
        assert_eq!(probe.entries[0].name, "root.txt");
        assert_eq!(
            shim.args(),
            vec![
                "lsjson",
                "--max-depth",
                "1",
                "olyvo_google_acct_1:",
                "--config="
            ]
        );
        let map = shim.env();
        assert_eq!(
            rclone_names(&map),
            expected_names("olyvo_google_acct_1", &["TYPE", "TOKEN", "CLIENT_ID"])
        );
        assert_token_payload(&map, "olyvo_google_acct_1", GOOGLE_TOKEN, SystemTime::now());
        assert_argv_safe(&shim.args(), GOOGLE_TOKEN, None);
        assert_eq!(shim.calls(), ["lsjson"]);
    }

    #[cfg(unix)]
    #[test]
    fn managed_stream_injects_env_and_parses_entries() {
        let shim = Shim::default("stream");
        let managed = shim
            .prepare(vec![live_account(ManagedProvider::Google)])
            .unwrap();
        let path = CloudPath::parse("olyvo_google_acct_1:root").unwrap();
        let mut seen = Vec::new();
        let summary = managed
            .stream_recursive_listing(
                &path,
                Duration::from_secs(2),
                &AtomicBool::new(false),
                |entry| seen.push(entry),
            )
            .unwrap();
        assert_eq!(
            summary,
            StreamSummary {
                entries: 2,
                skipped_lines: 0
            }
        );
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].path, "sub/a.txt");
        assert_eq!(
            shim.args(),
            vec!["lsjson", "-R", "olyvo_google_acct_1:root", "--config="]
        );
        let map = shim.env();
        assert_eq!(
            rclone_names(&map),
            expected_names("olyvo_google_acct_1", &["TYPE", "TOKEN", "CLIENT_ID"])
        );
        assert_token_payload(&map, "olyvo_google_acct_1", GOOGLE_TOKEN, SystemTime::now());
        assert_argv_safe(&shim.args(), GOOGLE_TOKEN, None);
        assert_eq!(shim.calls(), ["lsjson"]);
    }

    #[cfg(unix)]
    #[test]
    fn managed_stream_with_options_appends_flags_after_config() {
        let shim = Shim::default("stream-options");
        let managed = shim
            .prepare(vec![live_account(ManagedProvider::Google)])
            .unwrap();
        let path = CloudPath::parse("olyvo_google_acct_1:root").unwrap();
        let summary = managed
            .stream_recursive_listing_with_options(
                &path,
                StreamingOptions {
                    files_only: true,
                    no_mimetype: true,
                },
                Duration::from_secs(2),
                &AtomicBool::new(false),
                |_entry| {},
            )
            .unwrap();
        assert_eq!(
            summary,
            StreamSummary {
                entries: 2,
                skipped_lines: 0
            }
        );
        assert_eq!(
            shim.args(),
            vec![
                "lsjson",
                "-R",
                "olyvo_google_acct_1:root",
                "--config=",
                "--files-only",
                "--no-mimetype"
            ]
        );
        assert_argv_safe(&shim.args(), GOOGLE_TOKEN, None);
        assert_no_config_or_token_files(&shim, GOOGLE_TOKEN);
    }

    #[cfg(unix)]
    fn copy_request(is_dir: bool) -> CopyRequest {
        let source = if is_dir {
            "olyvo_google_acct_1:docs"
        } else {
            "olyvo_google_acct_1:docs/a.txt"
        };
        let destination = if is_dir {
            "olyvo_google_acct_1:backup/docs"
        } else {
            "olyvo_google_acct_1:backup/a.txt"
        };
        CopyRequest {
            source: CloudPath::parse(source).unwrap(),
            destination: CloudPath::parse(destination).unwrap(),
            is_dir,
            bandwidth_limit_kib: None,
        }
    }

    #[cfg(unix)]
    #[test]
    fn managed_copy_file_uses_copyto_and_null_streams() {
        let shim = Shim::default("copy-file");
        let managed = shim
            .prepare(vec![live_account(ManagedProvider::Google)])
            .unwrap();
        let outcome = managed
            .copy_item(&copy_request(false), &AtomicBool::new(false))
            .unwrap();
        assert_eq!(outcome, CopyOutcome::Copied { progress: None });
        assert_eq!(
            shim.args(),
            vec![
                "copyto",
                "olyvo_google_acct_1:docs/a.txt",
                "olyvo_google_acct_1:backup/a.txt",
                "--ignore-existing",
                "--stats=0",
                "--config="
            ]
        );
        assert_argv_safe(&shim.args(), GOOGLE_TOKEN, None);
        let map = shim.env();
        assert_allowlisted(
            &map,
            &expected_names("olyvo_google_acct_1", &["TYPE", "TOKEN", "CLIENT_ID"]),
        );
        assert_token_payload(&map, "olyvo_google_acct_1", GOOGLE_TOKEN, SystemTime::now());
        assert_no_config_or_token_files(&shim, GOOGLE_TOKEN);
        assert_eq!(shim.calls(), ["copyto"]);
    }

    #[cfg(unix)]
    #[test]
    fn managed_copy_dir_uses_copy() {
        let shim = Shim::default("copy-dir");
        let managed = shim
            .prepare(vec![live_account(ManagedProvider::Google)])
            .unwrap();
        let outcome = managed
            .copy_item(&copy_request(true), &AtomicBool::new(false))
            .unwrap();
        assert_eq!(outcome, CopyOutcome::Copied { progress: None });
        let args = shim.args();
        assert_eq!(
            args,
            vec![
                "copy",
                "olyvo_google_acct_1:docs",
                "olyvo_google_acct_1:backup/docs",
                "--ignore-existing",
                "--stats=0",
                "--config="
            ]
        );
        assert_argv_safe(&args, GOOGLE_TOKEN, None);
        assert_eq!(shim.calls(), ["copy"]);
    }

    #[cfg(unix)]
    #[test]
    fn managed_upload_uses_copyto_stats_and_env_only_config() {
        let shim = Shim::default("upload-file");
        let local = shim.path("local.txt");
        std::fs::write(&local, b"hello").unwrap();
        let managed = shim
            .prepare(vec![live_account(ManagedProvider::Google)])
            .unwrap();
        let destination = CloudPath::parse("olyvo_google_acct_1:backup/docs/a.txt").unwrap();
        let outcome = managed
            .upload_file(
                &local,
                &destination,
                Duration::from_secs(5),
                &AtomicBool::new(false),
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(outcome, UploadOutcome::Uploaded { progress: None });

        let mut expected = vec![
            "copyto".to_owned(),
            local.to_str().unwrap().to_owned(),
            "olyvo_google_acct_1:backup/docs/a.txt".to_owned(),
            "--ignore-existing".to_owned(),
        ];
        expected.extend(
            [
                "--stats",
                "1s",
                "--stats-one-line",
                "--use-json-log",
                "--log-level",
                "NOTICE",
                "--stats-log-level",
                "NOTICE",
            ]
            .map(str::to_owned),
        );
        expected.push("--config=".to_owned());
        assert_eq!(shim.args(), expected);
        assert_argv_safe(&shim.args(), GOOGLE_TOKEN, None);
        assert_allowlisted(
            &shim.env(),
            &expected_names("olyvo_google_acct_1", &["TYPE", "TOKEN", "CLIENT_ID"]),
        );
        assert_eq!(shim.calls(), ["copyto"]);
    }

    #[cfg(unix)]
    #[test]
    fn managed_upload_refuses_relative_or_missing_local_paths_without_spawn() {
        let shim = Shim::default("upload-invalid");
        let managed = shim
            .prepare(vec![live_account(ManagedProvider::Google)])
            .unwrap();
        let destination = CloudPath::parse("olyvo_google_acct_1:backup/a.txt").unwrap();
        let relative = managed.upload_file(
            Path::new("relative.txt"),
            &destination,
            Duration::from_secs(5),
            &AtomicBool::new(false),
            &mut |_| {},
        );
        assert!(matches!(relative, Err(ManagedError::AbsolutePathRequired)));
        let missing = managed.upload_file(
            &shim.path("does-not-exist.txt"),
            &destination,
            Duration::from_secs(5),
            &AtomicBool::new(false),
            &mut |_| {},
        );
        assert!(matches!(
            missing,
            Err(ManagedError::Rclone(RcloneFailure::Io(_)))
        ));
        assert!(shim.calls().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn managed_mkdir_uses_env_only_config() {
        let shim = Shim::default("mkdir");
        let managed = shim
            .prepare(vec![live_account(ManagedProvider::Google)])
            .unwrap();
        let path = CloudPath::parse("olyvo_google_acct_1:backup/empty dir").unwrap();
        let outcome = managed
            .create_directory(&path, Duration::from_secs(2), &AtomicBool::new(false))
            .unwrap();
        assert_eq!(outcome, MkdirOutcome::Ensured);
        assert_eq!(
            shim.args(),
            vec!["mkdir", "olyvo_google_acct_1:backup/empty dir", "--config="]
        );
        assert_argv_safe(&shim.args(), GOOGLE_TOKEN, None);
        let map = shim.env();
        assert_allowlisted(
            &map,
            &expected_names("olyvo_google_acct_1", &["TYPE", "TOKEN", "CLIENT_ID"]),
        );
        assert_token_payload(&map, "olyvo_google_acct_1", GOOGLE_TOKEN, SystemTime::now());
        assert_no_config_or_token_files(&shim, GOOGLE_TOKEN);
        assert_eq!(shim.calls(), ["mkdir"]);
    }

    #[cfg(unix)]
    #[test]
    fn managed_mkdir_reports_exit_code_without_stderr() {
        let shim = Shim::new(
            "mkdir-exit",
            "if [ \"$1\" = version ]; then echo 'rclone v1.76.0'; exit 0; fi\n\
             printf '%s\\n' \"$@\" > \"$root/args.txt\"\n\
             echo 'SECRET-STDERR' >&2\n\
             exit 3",
        );
        let managed = shim
            .prepare(vec![live_account(ManagedProvider::Google)])
            .unwrap();
        let path = CloudPath::parse("olyvo_google_acct_1:backup/empty").unwrap();
        let error = managed
            .create_directory(&path, Duration::from_secs(2), &AtomicBool::new(false))
            .unwrap_err();
        assert!(matches!(
            error,
            ManagedError::Rclone(RcloneFailure::CommandFailed(Some(3)))
        ));
        assert!(!error.to_string().contains("SECRET-STDERR"));
        assert_argv_safe(&shim.args(), GOOGLE_TOKEN, None);
    }

    #[cfg(unix)]
    #[test]
    fn managed_mkdir_precancelled_does_not_spawn() {
        let shim = Shim::default("mkdir-precancel");
        let managed = shim
            .prepare(vec![live_account(ManagedProvider::Google)])
            .unwrap();
        let path = CloudPath::parse("olyvo_google_acct_1:backup/empty").unwrap();
        let outcome = managed
            .create_directory(&path, Duration::from_secs(2), &AtomicBool::new(true))
            .unwrap();
        assert_eq!(outcome, MkdirOutcome::Cancelled);
        assert!(shim.calls().is_empty());
        assert!(!shim.path("args.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn managed_mkdir_times_out() {
        let shim = Shim::new(
            "mkdir-timeout",
            "if [ \"$1\" = version ]; then echo 'rclone v1.76.0'; exit 0; fi\nexec sleep 0.3",
        );
        let managed = shim
            .prepare(vec![live_account(ManagedProvider::Google)])
            .unwrap();
        let path = CloudPath::parse("olyvo_google_acct_1:backup/empty").unwrap();
        let error = managed
            .create_directory(&path, Duration::from_millis(50), &AtomicBool::new(false))
            .unwrap_err();
        assert!(matches!(
            error,
            ManagedError::Rclone(RcloneFailure::TimedOut { .. })
        ));
    }

    #[cfg(unix)]
    #[test]
    fn cross_cloud_copy_injects_both_managed_remotes() {
        let shim = Shim::default("cross-cloud");
        let google = live_account(ManagedProvider::Google)
            .with_google_client_secret(GOOGLE_SECRET)
            .unwrap();
        let dropbox = live_account(ManagedProvider::Dropbox);
        let managed = shim.prepare(vec![google, dropbox]).unwrap();
        let request = CopyRequest {
            source: CloudPath::parse("olyvo_google_acct_1:docs/a.txt").unwrap(),
            destination: CloudPath::parse("olyvo_dropbox_acct_1:backup/a.txt").unwrap(),
            is_dir: false,
            bandwidth_limit_kib: None,
        };
        let outcome = managed
            .copy_item(&request, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(outcome, CopyOutcome::Copied { progress: None });

        let mut expected = expected_names(
            "olyvo_google_acct_1",
            &["TYPE", "TOKEN", "CLIENT_ID", "CLIENT_SECRET"],
        );
        expected.extend(expected_names(
            "olyvo_dropbox_acct_1",
            &["TYPE", "TOKEN", "CLIENT_ID"],
        ));
        let map = shim.env();
        assert_allowlisted(&map, &expected);
        assert_token_payload(&map, "olyvo_google_acct_1", GOOGLE_TOKEN, SystemTime::now());
        assert_token_payload(
            &map,
            "olyvo_dropbox_acct_1",
            DROPBOX_TOKEN,
            SystemTime::now(),
        );
        assert_eq!(
            map[&format!("{}CLIENT_SECRET", config_prefix("olyvo_google_acct_1"))],
            GOOGLE_SECRET
        );
        assert_value_only_in(
            &map,
            GOOGLE_SECRET,
            &format!("{}CLIENT_SECRET", config_prefix("olyvo_google_acct_1")),
        );
        assert!(
            !map.keys()
                .any(|name| name.ends_with("CLIENT_SECRET") && name.contains("DROPBOX")),
            "Dropbox must never receive a client secret"
        );
        assert_argv_safe(&shim.args(), GOOGLE_TOKEN, Some(GOOGLE_SECRET));
        assert_eq!(shim.calls(), ["copyto"]);
    }

    #[cfg(unix)]
    #[test]
    fn expired_token_fails_before_spawn_and_caller_retry_runs_once() {
        let shim = Shim::default("expired-retry");
        let expired = account(ManagedProvider::Google)
            .with_access_token(GOOGLE_TOKEN, SystemTime::now() + Duration::from_secs(30))
            .unwrap();
        let mut managed = shim.prepare(vec![expired]).unwrap();

        match managed.copy_item(&copy_request(false), &AtomicBool::new(false)) {
            Err(ManagedError::TokenExpired { remote }) => {
                assert_eq!(remote, "olyvo_google_acct_1");
            }
            other => panic!("expected TokenExpired, got {other:?}"),
        }
        assert!(!shim.path("args.txt").exists());
        assert!(shim.calls().is_empty());

        managed
            .set_access_token(
                "olyvo_google_acct_1",
                GOOGLE_TOKEN,
                SystemTime::now() + Duration::from_secs(3_600),
            )
            .unwrap();
        let outcome = managed
            .copy_item(&copy_request(false), &AtomicBool::new(false))
            .unwrap();
        assert_eq!(outcome, CopyOutcome::Copied { progress: None });
        assert_eq!(shim.calls(), ["copyto"]);
        assert_token_payload(
            &shim.env(),
            "olyvo_google_acct_1",
            GOOGLE_TOKEN,
            SystemTime::now(),
        );
    }

    #[cfg(unix)]
    #[test]
    fn unavailable_token_is_typed_without_spawn() {
        let shim = Shim::default("unavailable");
        let managed = shim
            .prepare(vec![account(ManagedProvider::Google)])
            .unwrap();
        let path = CloudPath::parse("olyvo_google_acct_1:docs").unwrap();
        match managed.list_directory(&path, Duration::from_secs(2), &AtomicBool::new(false)) {
            Err(ManagedError::TokenUnavailable { remote }) => {
                assert_eq!(remote, "olyvo_google_acct_1");
            }
            other => panic!("expected TokenUnavailable, got {other:?}"),
        }
        assert!(!shim.path("args.txt").exists());
        assert!(shim.calls().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn unknown_and_duplicate_remotes_are_rejected_before_spawn() {
        let shim = Shim::default("unknown-remote");
        let account = live_account(ManagedProvider::Google);
        let mut managed = shim.prepare(vec![account.clone()]).unwrap();

        let foreign = CloudPath::parse("drive:docs").unwrap();
        match managed.list_directory(&foreign, Duration::from_secs(2), &AtomicBool::new(false)) {
            Err(ManagedError::UnknownRemote(remote)) => assert_eq!(remote, "drive"),
            other => panic!("expected UnknownRemote, got {other:?}"),
        }
        match managed.create_directory(&foreign, Duration::from_secs(2), &AtomicBool::new(false)) {
            Err(ManagedError::UnknownRemote(remote)) => assert_eq!(remote, "drive"),
            other => panic!("expected UnknownRemote, got {other:?}"),
        }
        let mut request = copy_request(false);
        request.destination = CloudPath::parse("drive:backup/a.txt").unwrap();
        match managed.copy_item(&request, &AtomicBool::new(false)) {
            Err(ManagedError::UnknownRemote(remote)) => assert_eq!(remote, "drive"),
            other => panic!("expected UnknownRemote, got {other:?}"),
        }
        assert!(!shim.path("args.txt").exists());

        match managed.set_access_token("olyvo_missing", GOOGLE_TOKEN, SystemTime::now()) {
            Err(ManagedError::UnknownRemote(remote)) => assert_eq!(remote, "olyvo_missing"),
            other => panic!("expected UnknownRemote, got {other:?}"),
        }

        let shim = Shim::default("duplicate-remote");
        match shim.prepare(vec![account.clone(), account]) {
            Err(ManagedError::DuplicateRemote(remote)) => {
                assert_eq!(remote, "olyvo_google_acct_1");
            }
            other => panic!("expected DuplicateRemote, got {other:?}"),
        }
        assert!(!shim.path("version-env.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn managed_copy_reports_exit_code_without_stderr() {
        let shim = Shim::new(
            "copy-exit",
            "if [ \"$1\" = version ]; then echo 'rclone v1.76.0'; exit 0; fi\n\
             printf '%s\\n' \"$@\" > \"$root/args.txt\"\n\
             echo 'SECRET-STDERR' >&2\n\
             exit 3",
        );
        let managed = shim
            .prepare(vec![live_account(ManagedProvider::Google)])
            .unwrap();
        let error = managed
            .copy_item(&copy_request(false), &AtomicBool::new(false))
            .unwrap_err();
        assert!(matches!(
            error,
            ManagedError::Rclone(RcloneFailure::CommandFailed(Some(3)))
        ));
        assert!(!error.to_string().contains("SECRET-STDERR"));
        assert_argv_safe(&shim.args(), GOOGLE_TOKEN, None);
    }

    #[cfg(unix)]
    #[test]
    fn managed_operations_write_no_config_files() {
        let shim = Shim::default("no-config");
        let managed = shim
            .prepare(vec![live_account(ManagedProvider::Google)])
            .unwrap();
        let path = CloudPath::parse("olyvo_google_acct_1:docs").unwrap();
        let _ = managed
            .list_directory(&path, Duration::from_secs(2), &AtomicBool::new(false))
            .unwrap();
        let stream_path = CloudPath::parse("olyvo_google_acct_1:root").unwrap();
        let _ = managed
            .stream_recursive_listing(
                &stream_path,
                Duration::from_secs(2),
                &AtomicBool::new(false),
                |_entry| {},
            )
            .unwrap();
        let _ = managed
            .copy_item(&copy_request(false), &AtomicBool::new(false))
            .unwrap();
        assert_eq!(shim.calls(), ["lsjson", "lsjson", "copyto"]);
        assert_no_config_or_token_files(&shim, GOOGLE_TOKEN);
    }

    #[cfg(unix)]
    const CAPABILITY_FEATURES: &str = r#"{"Hashes":["md5","sha256"],"Precision":1,"Features":{"Copy":true,"CaseInsensitive":true,"Versioning":true}}"#;

    #[cfg(unix)]
    #[test]
    fn managed_capability_probe_uses_allowlisted_env_and_reports_only_observed_features() {
        let shim = Shim::new(
            "capability-supported",
            &format!(
                "if [ \"$1\" = version ]; then echo 'rclone v1.76.0'; exit 0; fi\n\
                 echo \"$1\" >> \"$root/calls.txt\"\n\
                 printf '%s\\n' \"$@\" > \"$root/args.txt\"\n\
                 printenv > \"$root/env.txt\"\n\
                 printf '%s' '{CAPABILITY_FEATURES}'\n\
                 exit 0"
            ),
        );
        let managed = shim
            .prepare(vec![live_account(ManagedProvider::Google)])
            .unwrap();
        let capabilities = managed
            .probe_capabilities(
                "olyvo_google_acct_1",
                Duration::from_secs(2),
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(capabilities.hash, crate::HashKind::Sha256);
        assert_eq!(
            capabilities.server_side_copy,
            crate::Availability::Supported
        );
        assert_eq!(
            capabilities.case_sensitivity,
            Some(crate::CaseSensitivity::Insensitive)
        );
        assert_eq!(capabilities.mod_time, crate::Availability::Supported);
        assert_eq!(capabilities.versioning, crate::Availability::Supported);
        assert_eq!(
            shim.args(),
            vec![
                "backend",
                "features",
                "olyvo_google_acct_1:",
                "--json",
                "--config="
            ]
        );
        let map = shim.env();
        assert_allowlisted(
            &map,
            &expected_names("olyvo_google_acct_1", &["TYPE", "TOKEN", "CLIENT_ID"]),
        );
        assert_token_payload(&map, "olyvo_google_acct_1", GOOGLE_TOKEN, SystemTime::now());
        assert_argv_safe(&shim.args(), GOOGLE_TOKEN, None);
        assert_no_config_or_token_files(&shim, GOOGLE_TOKEN);
        assert_eq!(shim.calls(), ["backend"]);
    }

    #[cfg(unix)]
    #[test]
    fn managed_capability_probe_failure_does_not_claim_capabilities() {
        let shim = Shim::new(
            "capability-failed",
            "if [ \"$1\" = version ]; then echo 'rclone v1.76.0'; exit 0; fi\n\
             printf '%s\\n' \"$@\" > \"$root/args.txt\"\n\
             echo 'SECRET-STDERR-CAPABILITY' >&2\n\
             exit 1",
        );
        let managed = shim
            .prepare(vec![live_account(ManagedProvider::Google)])
            .unwrap();
        let error = managed
            .probe_capabilities(
                "olyvo_google_acct_1",
                Duration::from_secs(2),
                &AtomicBool::new(false),
            )
            .unwrap_err();
        assert!(matches!(
            error,
            ManagedError::Rclone(RcloneFailure::CommandFailed(Some(1)))
        ));
        assert!(!error.to_string().contains("SECRET-STDERR-CAPABILITY"));
        assert_eq!(
            crate::BackendCapabilities::default().hash,
            crate::HashKind::None
        );
        assert_eq!(
            crate::BackendCapabilities::default().server_side_copy,
            crate::Availability::Unknown
        );
        assert_argv_safe(&shim.args(), GOOGLE_TOKEN, None);
        assert!(!shim.path("env.txt").exists());
        assert_no_config_or_token_files(&shim, GOOGLE_TOKEN);
    }

    #[cfg(unix)]
    #[test]
    fn managed_capability_probe_rejects_unknown_remote_before_spawn() {
        let shim = Shim::default("capability-unknown-remote");
        let managed = shim
            .prepare(vec![live_account(ManagedProvider::Google)])
            .unwrap();
        let error = managed
            .probe_capabilities("drive", Duration::from_secs(2), &AtomicBool::new(false))
            .unwrap_err();
        assert!(matches!(error, ManagedError::UnknownRemote(remote) if remote == "drive"));
        assert!(shim.calls().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn managed_storage_about_uses_cleared_env_and_parses_quota() {
        let shim = Shim::new(
            "about-ok",
            "if [ \"$1\" = version ]; then echo 'rclone v1.76.0'; exit 0; fi\n\
             printf '%s\\n' \"$1\" >> \"$root/calls.txt\"\n\
             printf '%s\\n' \"$@\" > \"$root/args.txt\"\n\
             env > \"$root/env.txt\"\n\
             if [ \"$1\" = backend ]; then echo '{\"Features\":{\"About\":true}}'; exit 0; fi\n\
             if [ \"$1\" = about ]; then echo '{\"total\":4096,\"used\":1024,\"free\":3072}'; exit 0; fi\n\
             exit 1",
        );
        let managed = shim
            .prepare(vec![live_account(ManagedProvider::Google)])
            .unwrap();
        let outcome = managed
            .probe_storage_about(
                "olyvo_google_acct_1",
                Duration::from_secs(2),
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(
            outcome,
            crate::StorageAboutOutcome::Available(crate::StorageQuota {
                total_bytes: Some(4096),
                used_bytes: Some(1024),
                free_bytes: Some(3072),
                trashed_bytes: None,
                other_bytes: None,
            })
        );
        assert_eq!(
            shim.args(),
            vec!["about", "olyvo_google_acct_1:", "--json", "--config="]
        );
        assert_argv_safe(&shim.args(), GOOGLE_TOKEN, None);
        assert_no_config_or_token_files(&shim, GOOGLE_TOKEN);
        assert_eq!(shim.calls(), ["backend", "about"]);
    }
}
