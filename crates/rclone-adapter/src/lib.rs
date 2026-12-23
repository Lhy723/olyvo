//! Safe rclone command adapter.
//! Copy and mkdir only; non-overwriting mutations; no shell; no raw secrets in
//! errors.

mod about;
mod app_owned;
mod backend_catalog;
mod capability;
mod discovery;
mod fingerprint;
mod managed;
mod parse;
mod process;
mod proxy;
mod upload;

pub use crate::discovery::{
    RcloneSource, ResolvedRclone, reset_rclone_executable_cache, resolve_rclone_executable,
};
pub use about::{AboutProbeError, StorageAboutOutcome, StorageQuota};
pub use app_owned::{
    APP_OWNED_CONFIG_FILE, AUTHORIZE_TIMEOUT, AppOwnedConfigError, AppOwnedConfigPath,
    AppOwnedConfigRequest, AppOwnedOAuthCreateRequest, AppOwnedRclone, AuthorizedToken,
    OAuthAuthorizeRequest,
};
pub use backend_catalog::{
    BackendCatalog, BackendOption, BackendOptionExample, BackendOptionType, BackendOverview,
    BackendSpec,
};
pub use capability::{
    Availability, BackendCapabilities, CapabilityProbeError, CaseSensitivity, HashKind,
};
pub use fingerprint::FileFingerprint;
pub use managed::{
    ManagedAccessToken, ManagedAccount, ManagedEnvBuilder, ManagedEnvironment, ManagedError,
    ManagedProbe, ManagedProvider, ManagedRclone,
};

use olyvo_domain::{CloudEntry, CloudPath};
pub use parse::{
    MAX_STATS_LINE_BYTES, MINIMUM_RCLONE_VERSION, RcloneVersion, RemoteListing, TransferProgress,
    parse_remote_listing,
};
pub use proxy::{ProxyConfig, set_proxy_config};
use std::{
    error::Error,
    ffi::OsString,
    fmt,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    time::{Duration, Instant},
};
pub use upload::{UploadBatchRequest, UploadOutcome, UploadRequest};

/// Default upper bound for probe and one-shot listing commands.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// Maximum bytes in one physical `lsjson -R` line, excluding the newline.
pub const MAX_STREAM_LINE_BYTES: usize = 64 * 1024;

pub(crate) const MAX_CAPTURE_BYTES: usize = 64 * 1024 * 1024;

/// Stats switches shared by both copy paths (one file, one batch).
///
/// `--use-json-log` makes rclone write one JSON object per line to stderr, so a
/// single reader can filter by field instead of trusting human text. Measured
/// against rclone 1.76.0: the counters live in a nested `stats` object next to
/// the rendered `msg`, `speed` is a float and `eta` is seconds (or `null`).
///
/// `--stats-log-level NOTICE` is required next to `--log-level NOTICE`: rclone
/// logs stats at INFO by default, so the NOTICE filter would otherwise drop
/// every stats line and leave a 500 MB copy with no byte rate at all.
const COPY_STATS_ARGS: [&str; 8] = [
    "--stats",
    "1s",
    "--stats-one-line",
    "--use-json-log",
    "--log-level",
    "NOTICE",
    "--stats-log-level",
    "NOTICE",
];

/// How long the tail of a finished child's stderr may still be read.
const STATS_TAIL_TIMEOUT: Duration = Duration::from_millis(500);

/// Poll interval of the copy wait loop.
const COPY_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// How one copy child finished.
enum CopyChildExit {
    /// Exit status plus the last numeric stats snapshot, if any.
    Exited {
        status: std::process::ExitStatus,
        progress: Option<TransferProgress>,
    },
    /// The child was killed and reaped because cancellation was requested.
    Cancelled,
}

#[derive(Debug)]
pub enum RcloneError {
    NotFound,
    CommandFailed(Option<i32>),
    Io(std::io::Error),
    InvalidResponse,
}
impl fmt::Display for RcloneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => write!(f, "rclone executable not found; install rclone >= 1.76.0"),
            Self::CommandFailed(code) => write!(
                f,
                "rclone returned non-zero exit status ({code:?}); no raw stderr was exposed"
            ),
            Self::Io(err) => write!(f, "unable to execute rclone: {}", err.kind()),
            Self::InvalidResponse => write!(f, "rclone returned unexpected data"),
        }
    }
}
impl Error for RcloneError {}

/// Typed failure for bounded and streaming operations.
///
/// [`RcloneError`] is kept as the legacy surface because callers match it
/// exhaustively. This richer enum adds timeouts, cancellation, output bounds
/// and version checks while still never carrying raw stderr.
#[derive(Debug)]
pub enum RcloneFailure {
    NotFound,
    CommandFailed(Option<i32>),
    Io(std::io::Error),
    InvalidResponse,
    TimedOut {
        after: Duration,
    },
    Cancelled,
    OutputTooLarge {
        limit: usize,
    },
    UnsupportedVersion {
        found: RcloneVersion,
        minimum: RcloneVersion,
    },
    /// A command references both a proxy-using remote and a bypassed remote.
    /// rclone has one proxy per process, so such a command is refused.
    ProxyPolicyConflict,
}
impl fmt::Display for RcloneFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => write!(f, "rclone executable not found; install rclone >= 1.76.0"),
            Self::CommandFailed(code) => write!(
                f,
                "rclone returned non-zero exit status ({code:?}); no raw stderr was exposed"
            ),
            Self::Io(err) => write!(f, "unable to execute rclone: {}", err.kind()),
            Self::InvalidResponse => write!(f, "rclone returned unexpected data"),
            Self::TimedOut { after } => write!(
                f,
                "rclone did not produce a result within {after:?}; no raw stderr was exposed"
            ),
            Self::Cancelled => write!(f, "rclone operation was cancelled"),
            Self::OutputTooLarge { limit } => {
                write!(f, "rclone output exceeded the {limit} byte limit")
            }
            Self::UnsupportedVersion { found, minimum } => {
                write!(f, "rclone {found} is older than the required {minimum}")
            }
            Self::ProxyPolicyConflict => write!(
                f,
                "this operation mixes remotes with different proxy settings; use the same proxy preference on both ends or change the global proxy mode"
            ),
        }
    }
}
impl Error for RcloneFailure {}

impl From<RcloneFailure> for RcloneError {
    fn from(failure: RcloneFailure) -> Self {
        match failure {
            RcloneFailure::NotFound => Self::NotFound,
            RcloneFailure::CommandFailed(code) => Self::CommandFailed(code),
            RcloneFailure::Io(err) => Self::Io(err),
            RcloneFailure::InvalidResponse => Self::InvalidResponse,
            RcloneFailure::TimedOut { .. }
            | RcloneFailure::Cancelled
            | RcloneFailure::OutputTooLarge { .. }
            | RcloneFailure::UnsupportedVersion { .. }
            | RcloneFailure::ProxyPolicyConflict => Self::CommandFailed(None),
        }
    }
}

/// Payload-reduction switches for a recursive `lsjson` stream.
///
/// Both default to `false`, which keeps the historical argv
/// (`lsjson -R <target>`) byte-for-byte identical. When enabled, the
/// corresponding flag is appended; nothing else about the stream changes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StreamingOptions {
    /// Append `--files-only`: rclone omits directory rows.
    pub files_only: bool,
    /// Append `--no-mimetype`: rclone skips per-object MIME detection.
    pub no_mimetype: bool,
}

#[derive(Debug, Clone)]
pub struct RcloneClient {
    executable: PathBuf,
    owned: Option<AppOwnedConfigPath>,
}
impl Default for RcloneClient {
    fn default() -> Self {
        Self::new()
    }
}
impl RcloneClient {
    /// Locates `rclone` once per process: bundled copy in a macOS `.app`
    /// first, then `PATH`, then the well-known install directories. A Finder
    /// launch inherits a minimal `PATH`, so the bundled copy is the only
    /// reliable source there.
    pub fn new() -> Self {
        Self {
            executable: crate::discovery::resolve_rclone_executable().path.clone(),
            owned: None,
        }
    }

    /// Primarily for tests and managed installs. Never accept an untrusted binary path.
    pub fn with_executable(executable: PathBuf) -> Self {
        Self {
            executable,
            owned: None,
        }
    }

    /// Allows qualified locations to address the one application configuration.
    /// Unqualified locations continue through the imported-rclone route.
    pub fn with_app_config(mut self, path: AppOwnedConfigPath) -> Self {
        self.owned = Some(path);
        self
    }

    fn location_config(&self, path: &CloudPath) -> Result<Option<String>, RcloneFailure> {
        if !path.is_app_owned() {
            return Ok(None);
        }
        let config = self.owned.as_ref().ok_or(RcloneFailure::InvalidResponse)?;
        let name = config
            .config_path()
            .to_str()
            .ok_or(RcloneFailure::InvalidResponse)?;
        Ok(Some(format!("--config={name}")))
    }

    /// Starts a read-only download to the caller's freshly reserved local path.
    pub fn start_download(
        &self,
        path: &CloudPath,
        target: &Path,
    ) -> Result<std::process::Child, RcloneFailure> {
        let target = target.to_str().ok_or(RcloneFailure::InvalidResponse)?;
        let source = path.as_rclone_arg();
        let config = self.location_config(path)?;
        let mut args = vec!["copyto", &source, target, "--ignore-existing", "--stats=0"];
        args.extend(config.as_deref());
        process::spawn_null_stdio(&self.executable, &args, None)
    }

    /// Bounded read of the first `max_bytes` of a remote file (`rclone cat
    /// --offset 0 --count N`) for text previews and image/media header parsing.
    pub fn read_head_bytes(
        &self,
        path: &CloudPath,
        max_bytes: usize,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<Vec<u8>, RcloneFailure> {
        let target = path.as_rclone_arg();
        let config = self.location_config(path)?;
        let count_str = max_bytes.max(1).to_string();
        let mut args = vec!["cat", "--offset", "0", "--count", &count_str, &target];
        args.extend(config.as_deref());
        process::run_capture(&self.executable, &args, timeout, cancel, max_bytes.max(1))
    }

    /// Probe only the explicit capabilities reported by `rclone backend
    /// features <remote>: --json`.
    ///
    /// When configured with an [`AppOwnedConfigPath`], `--config=<path>` is
    /// included so app-owned remotes are probed without touching user configs.
    pub fn probe_capabilities(
        &self,
        remote: &str,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<BackendCapabilities, CapabilityProbeError> {
        capability::validate_remote_name(remote)?;
        let target = format!("{remote}:");
        let mut args = capability::features_argv(&target).to_vec();
        let config_arg;
        if let Some(owned) = &self.owned {
            let path_str = owned
                .config_path()
                .to_str()
                .ok_or(RcloneFailure::InvalidResponse)?;
            config_arg = format!("--config={path_str}");
            args.push(&config_arg);
        }
        let raw = self.execute_bounded(&args, timeout, cancel)?;
        Ok(capability::parse_features_output(&raw)?)
    }

    /// Bounded, cancellable capability probe for a [`CloudPath`].
    ///
    /// Extracts the remote name and checks if it is app-owned. App-owned
    /// locations require an [`AppOwnedConfigPath`] and probe with
    /// `--config=<path>`. Unmanaged locations probe without `--config=`.
    pub fn probe_capabilities_for_path(
        &self,
        path: &CloudPath,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<BackendCapabilities, CapabilityProbeError> {
        let remote = path.remote_name();
        if path.is_app_owned() {
            if self.owned.is_none() {
                return Err(CapabilityProbeError::Rclone(RcloneFailure::InvalidResponse));
            }
            self.probe_capabilities(remote, timeout, cancel)
        } else {
            let unmanaged = Self {
                executable: self.executable.clone(),
                owned: None,
            };
            unmanaged.probe_capabilities(remote, timeout, cancel)
        }
    }

    /// Read-only storage quota probe (`rclone backend features` + `rclone about --json`).
    ///
    /// Backends that report `Features.About == false` return
    /// [`StorageAboutOutcome::Unsupported`] without needing stderr inspection.
    pub fn probe_storage_about(
        &self,
        remote: &str,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<StorageAboutOutcome, AboutProbeError> {
        let (_, outcome) = self.probe_storage_about_with_capabilities(remote, timeout, cancel)?;
        Ok(outcome)
    }

    /// Probes backend capabilities and storage quota together in one bounded pass.
    pub fn probe_storage_about_with_capabilities(
        &self,
        remote: &str,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<(BackendCapabilities, StorageAboutOutcome), AboutProbeError> {
        about::validate_remote_name(remote)?;
        let caps = self.probe_capabilities(remote, timeout, cancel)?;
        if caps.about == Availability::Unsupported {
            return Ok((caps, StorageAboutOutcome::Unsupported));
        }
        let target = format!("{remote}:");
        let mut args = about::about_argv(&target).to_vec();
        let config_arg;
        if let Some(owned) = &self.owned {
            let path_str = owned
                .config_path()
                .to_str()
                .ok_or(RcloneFailure::InvalidResponse)?;
            config_arg = format!("--config={path_str}");
            args.push(&config_arg);
        }
        let raw = self.execute_bounded(&args, timeout, cancel)?;
        let quota = about::parse_about_output(&raw)?;
        Ok((caps, StorageAboutOutcome::Available(quota)))
    }

    /// Read the complete backend schema with `--config=` so no user config is
    /// read or written. Output is captured with a bounded timeout and can be
    /// cancelled; stderr is discarded at the pipe level and never reaches the
    /// typed error.
    pub fn backend_catalog(
        &self,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<BackendCatalog, RcloneFailure> {
        let raw = self.execute_bounded(&backend_catalog::catalog_argv(), timeout, cancel)?;
        backend_catalog::parse_backend_catalog(&raw)
    }

    fn execute(&self, args: &[&str]) -> Result<String, RcloneError> {
        self.execute_bounded(args, DEFAULT_TIMEOUT, &AtomicBool::new(false))
            .map_err(RcloneError::from)
    }

    fn execute_bounded(
        &self,
        args: &[&str],
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<String, RcloneFailure> {
        let bytes =
            process::run_capture(&self.executable, args, timeout, cancel, MAX_CAPTURE_BYTES)?;
        String::from_utf8(bytes).map_err(|_| RcloneFailure::InvalidResponse)
    }

    pub fn version(&self) -> Result<String, RcloneError> {
        let output = self.execute(&["version"])?;
        output
            .lines()
            .next()
            .map(str::to_owned)
            .ok_or(RcloneError::InvalidResponse)
    }

    /// List remotes, returning only the accepted names.
    ///
    /// Malformed rows are skipped; use [`Self::list_remotes_report`] to see how
    /// many were skipped. An all-malformed response is still rejected.
    pub fn list_remotes(&self) -> Result<Vec<String>, RcloneError> {
        Ok(self.list_remotes_report()?.remotes)
    }

    /// List remotes together with the malformed-row count.
    pub fn list_remotes_report(&self) -> Result<RemoteListing, RcloneError> {
        self.list_remotes_bounded(DEFAULT_TIMEOUT, &AtomicBool::new(false))
            .map_err(RcloneError::from)
    }

    /// Bounded, cancellable remote listing with per-row skip counting.
    pub fn list_remotes_bounded(
        &self,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<RemoteListing, RcloneFailure> {
        let raw = self.execute_bounded(&["listremotes"], timeout, cancel)?;
        let listing = parse::parse_remote_listing(&raw);
        if listing.remotes.is_empty() && listing.skipped > 0 {
            return Err(RcloneFailure::InvalidResponse);
        }
        Ok(listing)
    }

    pub fn list_directory(&self, path: &CloudPath) -> Result<Vec<CloudEntry>, RcloneError> {
        self.list_directory_bounded(path, DEFAULT_TIMEOUT, &AtomicBool::new(false))
            .map_err(RcloneError::from)
    }

    /// Fast one-directory listing passing `--no-mimetype` so remote backends
    /// skip per-object MIME probing during interactive Browse navigation.
    pub fn list_directory_fast(
        &self,
        path: &CloudPath,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<Vec<CloudEntry>, RcloneFailure> {
        self.list_directory_with_options(path, true, timeout, cancel)
    }

    /// Bounded, cancellable one-directory listing.
    pub fn list_directory_bounded(
        &self,
        path: &CloudPath,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<Vec<CloudEntry>, RcloneFailure> {
        self.list_directory_with_options(path, false, timeout, cancel)
    }

    fn list_directory_with_options(
        &self,
        path: &CloudPath,
        no_mimetype: bool,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<Vec<CloudEntry>, RcloneFailure> {
        let target = path.as_rclone_arg();
        let config = self.location_config(path)?;
        let mut args = vec!["lsjson", "--max-depth", "1"];
        if no_mimetype {
            args.push("--no-mimetype");
        }
        args.push(&target);
        args.extend(config.as_deref());
        let raw = self.execute_bounded(&args, timeout, cancel)?;
        parse::parse_entries(&raw)
    }

    /// Copy one item without overwriting. Never deletes or moves anything.
    ///
    /// stdin and stdout stay null: rclone's own output may contain paths or
    /// credentials. stderr is piped only to read the JSON stats stream, and
    /// [`Self::copy_item_reporting`] surfaces those numbers while the copy runs.
    pub fn copy_item(
        &self,
        request: &CopyRequest,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<CopyOutcome, RcloneError> {
        self.copy_item_reporting(request, cancel, &mut |_| {})
    }

    /// [`Self::copy_item`] with live numeric progress.
    ///
    /// `on_progress` receives one snapshot per stats line rclone prints (about
    /// once a second), and the outcome carries the last one. Only `bytes`,
    /// `totalBytes`, `speed` and `eta` survive: every other line - paths,
    /// tokens, notices, errors - is dropped without being stored or displayed.
    pub fn copy_item_reporting(
        &self,
        request: &CopyRequest,
        cancel: &std::sync::atomic::AtomicBool,
        on_progress: &mut dyn FnMut(TransferProgress),
    ) -> Result<CopyOutcome, RcloneError> {
        if cancel.load(Ordering::Relaxed) {
            return Ok(CopyOutcome::Cancelled);
        }
        validate_bandwidth_limit(request.bandwidth_limit_kib)?;
        let subcommand = if request.is_dir { "copy" } else { "copyto" };
        let source = request.source.as_rclone_arg();
        let destination = request.destination.as_rclone_arg();
        if request.source.is_app_owned() != request.destination.is_app_owned() {
            return Err(RcloneError::InvalidResponse);
        }
        let config = self.location_config(&request.source)?;
        let mut args = vec![subcommand, &source, &destination, "--ignore-existing"];
        let bandwidth_arg = request.bandwidth_limit_kib.map(|kib| format!("{kib}K"));
        if let Some(arg) = &bandwidth_arg {
            args.extend(["--bwlimit", arg.as_str()]);
        }
        args.extend(COPY_STATS_ARGS);
        args.extend(config.as_deref());
        match run_copy_child(&self.executable, &args, None, None, cancel, on_progress)? {
            CopyChildExit::Cancelled => Ok(CopyOutcome::Cancelled),
            CopyChildExit::Exited { status, progress } => {
                if status.success() {
                    Ok(CopyOutcome::Copied { progress })
                } else {
                    Err(RcloneError::CommandFailed(status.code()))
                }
            }
        }
    }

    /// Copies several files from one source directory into one destination
    /// directory with a single child process.
    ///
    /// `files` are paths relative to `source`; they are written to a `0600`
    /// list file that the child reads through `--files-from`, so the batch can
    /// only ever see the names it was given. The argv is
    /// `copy <source> <destination> --ignore-existing <stats flags>
    /// --files-from <list>`: non-overwriting, no shell, null stdin/stdout,
    /// stats-only stderr, and the list file is deleted on every exit path.
    ///
    /// A non-zero exit is [`CopyBatchOutcome::Failed`] rather than an error,
    /// because the caller must still inspect the destination to learn which
    /// files landed. A cancelled or failed-to-spawn child is killed and reaped
    /// before this returns.
    pub fn copy_batch_bounded(
        &self,
        source: &CloudPath,
        destination: &CloudPath,
        files: &[String],
        cancel: &AtomicBool,
    ) -> Result<CopyBatchOutcome, RcloneError> {
        self.copy_batch_bounded_reporting(source, destination, files, cancel, &mut |_| {})
    }

    /// [`Self::copy_batch_bounded`] with live numeric progress.
    ///
    /// A batch runs one child, so the snapshot covers the whole batch: it is a
    /// throughput reading, never a per-file result.
    pub fn copy_batch_bounded_reporting(
        &self,
        source: &CloudPath,
        destination: &CloudPath,
        files: &[String],
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(TransferProgress),
    ) -> Result<CopyBatchOutcome, RcloneError> {
        self.copy_batch_bounded_reporting_with_bandwidth(
            source,
            destination,
            files,
            cancel,
            None,
            on_progress,
        )
    }

    /// Batched copy with an optional structured bandwidth limit.
    pub fn copy_batch_bounded_reporting_with_bandwidth(
        &self,
        source: &CloudPath,
        destination: &CloudPath,
        files: &[String],
        cancel: &AtomicBool,
        bandwidth_limit_kib: Option<u32>,
        on_progress: &mut dyn FnMut(TransferProgress),
    ) -> Result<CopyBatchOutcome, RcloneError> {
        validate_bandwidth_limit(bandwidth_limit_kib)?;
        if cancel.load(Ordering::Relaxed) {
            return Ok(CopyBatchOutcome::Cancelled);
        }
        if source.is_app_owned() != destination.is_app_owned() || files.is_empty() {
            return Err(RcloneError::InvalidResponse);
        }
        if files.iter().any(|name| !is_transferable_name(name)) {
            return Err(RcloneError::InvalidResponse);
        }
        let config = self.location_config(source)?;
        let source_arg = source.as_rclone_arg();
        let destination_arg = destination.as_rclone_arg();
        // The guard removes the list file on every return path, including a
        // cancelled child and a spawn failure.
        let list = FileList::write(files)?;
        let list_arg = list.path.to_str().ok_or(RcloneError::InvalidResponse)?;
        let mut args = vec![
            "copy",
            &source_arg,
            &destination_arg,
            "--ignore-existing",
            "--files-from",
            list_arg,
        ];
        let bandwidth_arg = bandwidth_limit_kib.map(|kib| format!("{kib}K"));
        if let Some(arg) = &bandwidth_arg {
            args.extend(["--bwlimit", arg.as_str()]);
        }
        args.extend(COPY_STATS_ARGS);
        args.extend(config.as_deref());
        match run_copy_child(&self.executable, &args, None, None, cancel, on_progress)? {
            CopyChildExit::Cancelled => Ok(CopyBatchOutcome::Cancelled),
            CopyChildExit::Exited { status, progress } => Ok(if status.success() {
                CopyBatchOutcome::Completed { progress }
            } else {
                CopyBatchOutcome::Failed(status.code())
            }),
        }
    }

    /// Create one remote directory without deleting or replacing anything.
    ///
    /// Runs `rclone mkdir <remote:path>` with an argument vector (never a
    /// shell) and null stdio; a stalled child is killed and reaped. rclone's
    /// `mkdir` is idempotent, so [`MkdirOutcome::Ensured`] means the directory
    /// exists afterwards, not that this call created it. A caller that needs
    /// created-versus-existing state must `stat` first.
    ///
    /// This fills the gap that transfer's `ensure_directory` reported as
    /// unsupported: the desktop backend can call
    /// [`Self::create_directory_bounded`] (to keep cancellation) so planned
    /// empty folders are actually created, while file contents keep flowing
    /// through [`Self::copy_item`].
    pub fn create_directory(&self, path: &CloudPath) -> Result<MkdirOutcome, RcloneError> {
        self.create_directory_bounded(path, DEFAULT_TIMEOUT, &AtomicBool::new(false))
            .map_err(RcloneError::from)
    }

    /// Bounded, cancellable [`Self::create_directory`].
    ///
    /// A cancelled or timed-out child is killed and reaped before returning;
    /// cancellation is reported as [`MkdirOutcome::Cancelled`], matching
    /// [`Self::copy_item`].
    pub fn create_directory_bounded(
        &self,
        path: &CloudPath,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<MkdirOutcome, RcloneFailure> {
        if cancel.load(Ordering::Relaxed) {
            return Ok(MkdirOutcome::Cancelled);
        }
        let target = path.as_rclone_arg();
        let config = self.location_config(path)?;
        let mut args = vec!["mkdir", target.as_str()];
        args.extend(config.as_deref());
        match process::run_null_stdio(&self.executable, &args, None, timeout, cancel) {
            Ok(_) => Ok(MkdirOutcome::Ensured),
            Err(RcloneFailure::Cancelled) => Ok(MkdirOutcome::Cancelled),
            Err(failure) => Err(failure),
        }
    }

    /// ADR-0014 guarded same-remote rename (`rclone moveto <src> <dst> --no-traverse`).
    ///
    /// Cross-remote moves are refused before spawning. Callers must perform a
    /// live collision check (and folder atomicity prompt when needed) beforehand.
    pub fn move_item_bounded(
        &self,
        source: &CloudPath,
        destination: &CloudPath,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<MoveOutcome, RcloneFailure> {
        if source.remote() != destination.remote()
            || source.is_app_owned() != destination.is_app_owned()
            || source == destination
        {
            return Err(RcloneFailure::InvalidResponse);
        }
        if cancel.load(Ordering::Relaxed) {
            return Ok(MoveOutcome::Cancelled);
        }
        let src_arg = source.as_rclone_arg();
        let dst_arg = destination.as_rclone_arg();
        let config = self.location_config(source)?;
        let mut args = vec![
            "moveto",
            src_arg.as_str(),
            dst_arg.as_str(),
            "--no-traverse",
        ];
        args.extend(config.as_deref());
        match process::run_null_stdio(&self.executable, &args, None, timeout, cancel) {
            Ok(_) => Ok(MoveOutcome::Moved),
            Err(RcloneFailure::Cancelled) => Ok(MoveOutcome::Cancelled),
            Err(failure) => Err(failure),
        }
    }

    /// ADR-0014 optimistic-locking edit write-back (`rclone copyto <local> <dst> --stats=0`).
    ///
    /// Callers MUST verify the unchanged remote baseline and save a local
    /// `.olyvo-edit-backup` snapshot before invoking this method.
    pub fn write_file_from_local_bounded(
        &self,
        local_path: &Path,
        destination: &CloudPath,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<WriteBackOutcome, RcloneFailure> {
        if cancel.load(Ordering::Relaxed) {
            return Ok(WriteBackOutcome::Cancelled);
        }
        let local_str = local_path.to_str().ok_or(RcloneFailure::InvalidResponse)?;
        let dst_arg = destination.as_rclone_arg();
        let config = self.location_config(destination)?;
        let mut args = vec!["copyto", local_str, dst_arg.as_str(), "--stats=0"];
        args.extend(config.as_deref());
        match process::run_null_stdio(&self.executable, &args, None, timeout, cancel) {
            Ok(_) => Ok(WriteBackOutcome::Written),
            Err(RcloneFailure::Cancelled) => Ok(WriteBackOutcome::Cancelled),
            Err(failure) => Err(failure),
        }
    }

    /// Best-effort environment snapshot. Never exposes stderr or config contents.
    pub fn probe(&self) -> RcloneProbe {
        self.probe_with_timeout(DEFAULT_TIMEOUT, &AtomicBool::new(false))
    }

    /// Bounded, cancellable probe. Each command gets its own `timeout`.
    pub fn probe_with_timeout(&self, timeout: Duration, cancel: &AtomicBool) -> RcloneProbe {
        let version = match self.execute_bounded(&["version"], timeout, cancel) {
            Ok(output) => match output.lines().next() {
                Some(line) => line.to_owned(),
                None => {
                    return RcloneProbe {
                        status: RcloneStatus::CommandFailed(None),
                        version: None,
                        remotes: Vec::new(),
                    };
                }
            },
            Err(failure) => {
                return RcloneProbe {
                    status: status_from_failure(&failure),
                    version: None,
                    remotes: Vec::new(),
                };
            }
        };
        // Remotes are only reported once both commands succeed: Ready means the
        // environment is fully usable, not just that a binary exists.
        match self.list_remotes_bounded(timeout, cancel) {
            Ok(listing) => RcloneProbe {
                status: RcloneStatus::Ready,
                version: Some(version),
                remotes: listing.remotes,
            },
            Err(failure) => RcloneProbe {
                status: status_from_failure(&failure),
                version: Some(version),
                remotes: Vec::new(),
            },
        }
    }

    /// Resolve the configured executable to an absolute path without a shell.
    ///
    /// A bare name is searched on `PATH`; a relative path with a separator is
    /// resolved against the current directory. The result is only returned when
    /// the target is an executable regular file.
    pub fn absolute_executable(&self) -> Result<PathBuf, RcloneFailure> {
        if self.executable.is_absolute() {
            return is_executable_file(&self.executable)
                .then_some(self.executable.clone())
                .ok_or(RcloneFailure::NotFound);
        }
        if self.executable.components().count() > 1 {
            let candidate = std::env::current_dir()
                .map_err(RcloneFailure::Io)?
                .join(&self.executable);
            return is_executable_file(&candidate)
                .then_some(candidate)
                .ok_or(RcloneFailure::NotFound);
        }
        let path = std::env::var_os("PATH").ok_or(RcloneFailure::NotFound)?;
        find_executable_in(&self.executable, std::env::split_paths(&path))
            .ok_or(RcloneFailure::NotFound)
    }

    /// Check that the installed rclone is at least [`MINIMUM_RCLONE_VERSION`].
    pub fn require_supported_version(&self) -> Result<RcloneVersion, RcloneFailure> {
        let raw = self.execute_bounded(&["version"], DEFAULT_TIMEOUT, &AtomicBool::new(false))?;
        let found = parse::parse_rclone_version(&raw).ok_or(RcloneFailure::InvalidResponse)?;
        if found < MINIMUM_RCLONE_VERSION {
            Err(RcloneFailure::UnsupportedVersion {
                found,
                minimum: MINIMUM_RCLONE_VERSION,
            })
        } else {
            Ok(found)
        }
    }

    /// Stream `rclone lsjson -R` line by line.
    ///
    /// The whole stdout is never buffered: one physical line is read at a time
    /// and callers receive each parsed row through `on_entry`. Lines longer than
    /// [`MAX_STREAM_LINE_BYTES`] are drained and counted as skipped. Invalid
    /// JSON rows are skipped and counted as well; callers must inspect
    /// [`StreamSummary::skipped_lines`] before trusting a scan.
    ///
    /// `timeout` bounds the wait *between* lines (a stall timeout), so a large
    /// but progressing listing is not cut off. Cancellation is checked at least
    /// every 50 ms and before every row; a cancelled or timed-out child is
    /// killed and reaped before this returns. A non-zero exit status is an error
    /// even if some rows were already delivered, and so is a stream that ends
    /// without both the opening `[` and the closing `]`: a truncated scan is
    /// never reported as a complete one.
    pub fn stream_recursive_listing<F>(
        &self,
        path: &CloudPath,
        timeout: Duration,
        cancel: &AtomicBool,
        on_entry: F,
    ) -> Result<StreamSummary, RcloneFailure>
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

    /// [`Self::stream_recursive_listing`] with optional payload-reduction
    /// flags.
    ///
    /// [`StreamingOptions::default`] produces exactly the argv of the plain
    /// method; each enabled option only appends its flag. Line bounds,
    /// cancellation, the stall timeout, envelope validation and kill-and-reap
    /// are unchanged.
    pub fn stream_recursive_listing_with_options<F>(
        &self,
        path: &CloudPath,
        options: StreamingOptions,
        timeout: Duration,
        cancel: &AtomicBool,
        on_entry: F,
    ) -> Result<StreamSummary, RcloneFailure>
    where
        F: FnMut(RecursiveEntry),
    {
        let target = path.as_rclone_arg();
        let config = self.location_config(path)?;
        let mut args = streaming_argv(&target, options);
        args.extend(config.as_deref());
        stream_recursive_listing_with_env(&self.executable, &args, None, timeout, cancel, on_entry)
    }
}

/// Base streaming argv plus the flags enabled in `options`, in a fixed order.
pub(crate) fn streaming_argv(target: &str, options: StreamingOptions) -> Vec<&str> {
    let mut args = vec!["lsjson", "-R", target];
    if options.files_only {
        args.push("--files-only");
    }
    if options.no_mimetype {
        args.push("--no-mimetype");
    }
    args
}

/// Runs one copy child to completion, forwarding numeric stats and nothing else.
///
/// stderr is piped and drained by this waiting thread: rclone writes one JSON
/// object per line there, and every line is filtered by
/// [`parse::parse_stats_line_bytes`] so human text, paths and errors never leave
/// this function. Lines longer than [`MAX_STATS_LINE_BYTES`] are skipped whole,
/// and a truncated object simply fails to parse. A cancelled child is killed and
/// reaped before this returns.
fn run_copy_child(
    executable: &Path,
    args: &[&str],
    env: Option<&[(OsString, OsString)]>,
    timeout: Option<Duration>,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(TransferProgress),
) -> Result<CopyChildExit, RcloneFailure> {
    if cancel.load(Ordering::Relaxed) {
        return Ok(CopyChildExit::Cancelled);
    }
    let deadline = timeout.map(|timeout| Instant::now() + timeout);
    let mut child = process::spawn_stats_stderr(executable, args, env)?;
    let Some(stderr) = child.stderr.take() else {
        process::kill_and_reap(&mut child);
        return Err(RcloneFailure::InvalidResponse);
    };
    let (lines, reader) = process::spawn_line_reader(stderr, MAX_STATS_LINE_BYTES);
    let mut last: Option<TransferProgress> = None;

    // Drains every line the reader already forwarded, optionally waiting up to
    // `block_until` for the tail after the child exited.
    let collect = |lines: &mpsc::Receiver<process::StreamEvent>,
                   last: &mut Option<TransferProgress>,
                   on_progress: &mut dyn FnMut(TransferProgress),
                   block_until: Option<Instant>| {
        loop {
            let received = match block_until {
                Some(deadline) => {
                    let wait = deadline.saturating_duration_since(Instant::now());
                    if wait.is_zero() {
                        return;
                    }
                    lines.recv_timeout(wait.min(Duration::from_millis(20)))
                }
                None => match lines.try_recv() {
                    Ok(event) => Ok(event),
                    Err(mpsc::TryRecvError::Empty | mpsc::TryRecvError::Disconnected) => return,
                },
            };
            match received {
                Ok(process::StreamEvent::Line(line)) => {
                    if let Some(snapshot) = parse::parse_stats_line_bytes(&line) {
                        *last = Some(snapshot);
                        on_progress(snapshot);
                    }
                }
                // An overlong or unreadable line is dropped whole: neither can
                // be a stats object this adapter is willing to trust.
                Ok(process::StreamEvent::TooLong | process::StreamEvent::Failed(_)) => {}
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    };

    loop {
        collect(&lines, &mut last, on_progress, None);
        if cancel.load(Ordering::Relaxed) {
            process::kill_and_reap(&mut child);
            release_reader(lines, reader);
            return Ok(CopyChildExit::Cancelled);
        }
        if let Some(deadline) = deadline
            && Instant::now() >= deadline
        {
            process::kill_and_reap(&mut child);
            release_reader(lines, reader);
            return Err(RcloneFailure::TimedOut {
                after: timeout.unwrap_or_default(),
            });
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                // The child closed stderr at exit; read the tail so the final
                // snapshot is not lost to the poll interval.
                collect(
                    &lines,
                    &mut last,
                    on_progress,
                    Some(Instant::now() + STATS_TAIL_TIMEOUT),
                );
                release_reader(lines, reader);
                return Ok(CopyChildExit::Exited {
                    status,
                    progress: last,
                });
            }
            Ok(None) => std::thread::sleep(COPY_POLL_INTERVAL),
            Err(err) => {
                process::kill_and_reap(&mut child);
                release_reader(lines, reader);
                return Err(RcloneFailure::Io(err));
            }
        }
    }
}

/// Releases the stderr reader without ever blocking the caller.
///
/// Dropping the receiver makes the reader's next `send` fail, so it stops by
/// itself. It is only joined once it has already finished: a killed child can
/// leave a descendant holding the pipe open, and joining would then stall the
/// copy - and the cancellation report - for as long as that descendant lives.
/// A leftover reader thread exits as soon as the last writer closes the pipe.
fn release_reader(
    lines: mpsc::Receiver<process::StreamEvent>,
    reader: std::thread::JoinHandle<()>,
) {
    drop(lines);
    if reader.is_finished() {
        let _ = reader.join();
    }
}

pub(crate) fn stream_recursive_listing_with_env<F>(
    executable: &Path,
    args: &[&str],
    env: Option<&[(OsString, OsString)]>,
    timeout: Duration,
    cancel: &AtomicBool,
    mut on_entry: F,
) -> Result<StreamSummary, RcloneFailure>
where
    F: FnMut(RecursiveEntry),
{
    if cancel.load(Ordering::Relaxed) {
        return Err(RcloneFailure::Cancelled);
    }
    let mut child = process::spawn_with_env(executable, args, env)?;
    let Some(stdout) = child.stdout.take() else {
        process::kill_and_reap(&mut child);
        return Err(RcloneFailure::InvalidResponse);
    };
    let (lines, reader) = process::spawn_line_reader(stdout, MAX_STREAM_LINE_BYTES);
    let mut summary = StreamSummary::default();
    let mut state = StreamState::default();
    let mut last_activity = Instant::now();

    loop {
        if cancel.load(Ordering::Relaxed) {
            process::kill_and_reap(&mut child);
            drop(lines);
            let _ = reader.join();
            return Err(RcloneFailure::Cancelled);
        }
        match lines.recv_timeout(process::STREAM_POLL_INTERVAL) {
            Ok(process::StreamEvent::Line(line)) => {
                last_activity = Instant::now();
                state.consume(&line, &mut summary, &mut on_entry);
            }
            Ok(process::StreamEvent::TooLong) => {
                last_activity = Instant::now();
                summary.skipped_lines += 1;
            }
            Ok(process::StreamEvent::Failed(err)) => {
                process::kill_and_reap(&mut child);
                drop(lines);
                let _ = reader.join();
                return Err(RcloneFailure::Io(err));
            }
            Err(RecvTimeoutError::Timeout) => {
                if last_activity.elapsed() >= timeout {
                    process::kill_and_reap(&mut child);
                    drop(lines);
                    let _ = reader.join();
                    return Err(RcloneFailure::TimedOut { after: timeout });
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                let status = process::wait_bounded(&mut child, timeout, cancel);
                drop(lines);
                let _ = reader.join();
                let status = status?;
                if !status.success() {
                    return Err(RcloneFailure::CommandFailed(status.code()));
                }
                if !state.saw_open || !state.closed {
                    return Err(RcloneFailure::InvalidResponse);
                }
                return Ok(summary);
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyRequest {
    pub source: CloudPath,
    pub destination: CloudPath,
    pub is_dir: bool,
    /// `None` means unlimited. Some values are emitted as structured
    /// `--bwlimit <N>K`; zero and out-of-range values are rejected.
    pub bandwidth_limit_kib: Option<u32>,
}

fn validate_bandwidth_limit(limit: Option<u32>) -> Result<(), RcloneError> {
    match limit {
        None => Ok(()),
        Some(value) if (1..=1024 * 1024).contains(&value) => Ok(()),
        Some(_) => Err(RcloneError::InvalidResponse),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyOutcome {
    /// The child exited successfully.
    ///
    /// `progress` is the last stats snapshot it reported, parsed field by field:
    /// `None` when rclone never printed one. It is evidence of throughput, never
    /// of completion - verification decides that.
    Copied {
        progress: Option<TransferProgress>,
    },
    Cancelled,
}

impl CopyOutcome {
    /// The last stats snapshot the child reported, if any.
    pub fn progress(self) -> Option<TransferProgress> {
        match self {
            Self::Copied { progress } => progress,
            Self::Cancelled => None,
        }
    }
}

/// Outcome of one batched, non-overwriting directory copy.
///
/// A successful exit is not per-file evidence: rclone only reports that the
/// child finished. The caller must list the destination to learn which of the
/// requested files actually landed, and must treat anything it cannot see as
/// failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyBatchOutcome {
    /// The child exited successfully; per-file results still need confirming.
    ///
    /// `progress` covers the whole batch child (its own byte counters), so it is
    /// a live throughput reading, not a per-file result.
    Completed { progress: Option<TransferProgress> },
    /// The child exited non-zero after possibly writing some of the files.
    Failed(Option<i32>),
    /// No child ran, or a running child was killed and reaped.
    Cancelled,
}

impl CopyBatchOutcome {
    /// The last stats snapshot the child reported, if any.
    pub fn progress(self) -> Option<TransferProgress> {
        match self {
            Self::Completed { progress } => progress,
            Self::Failed(_) | Self::Cancelled => None,
        }
    }
}

/// Outcome of one ADR-0014 guarded same-remote rename (`rclone moveto`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveOutcome {
    Moved,
    Cancelled,
}

/// Outcome of one ADR-0014 optimistic-locking edit write-back (`rclone copyto`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteBackOutcome {
    Written,
    Cancelled,
}

/// A source-relative name that may appear in a `--files-from` list.
///
/// The list is a safety boundary, so anything ambiguous is refused: an empty
/// name, an absolute or backslash path, a `.`/`..` segment, or a control
/// character that would split or end a line.
fn is_transferable_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('/')
        && !name.contains('\\')
        && !name.chars().any(char::is_control)
        && !name
            .split('/')
            .any(|segment| segment.is_empty() || matches!(segment, "." | ".."))
}

/// The `0600` list file handed to one batch child.
///
/// The file is deleted by `Drop`, so cancel, spawn failure and a non-zero exit
/// all clean up without a second code path. It lives in the system temporary
/// directory and holds only source-relative names, never credentials or local
/// paths of the user's files.
struct FileList {
    path: PathBuf,
}

impl FileList {
    fn write(files: &[String]) -> Result<Self, RcloneError> {
        static LIST_COUNTER: AtomicU64 = AtomicU64::new(0);
        let sequence = LIST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.subsec_nanos());
        let path = std::env::temp_dir().join(format!(
            "olyvo-rclone-batch-{}-{nanos:09}-{sequence}.txt",
            std::process::id()
        ));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&path).map_err(RcloneError::Io)?;
        let mut body = String::new();
        for name in files {
            body.push_str(name);
            body.push('\n');
        }
        use std::io::Write;
        if let Err(err) = file.write_all(body.as_bytes()) {
            let _ = std::fs::remove_file(&path);
            return Err(RcloneError::Io(err));
        }
        drop(file);
        Ok(Self { path })
    }
}

impl Drop for FileList {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Outcome of one non-destructive directory creation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MkdirOutcome {
    /// `rclone mkdir` succeeded and the directory exists afterwards.
    ///
    /// rclone's `mkdir` is idempotent: this does not claim the directory was
    /// newly created. A caller that needs created-versus-existing state must
    /// check for the directory first.
    Ensured,
    /// No child was started, or a running child was killed and reaped.
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RcloneStatus {
    Ready,
    ExecutableMissing,
    CommandFailed(Option<i32>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RcloneProbe {
    pub status: RcloneStatus,
    pub version: Option<String>,
    pub remotes: Vec<String>,
}

/// One row from a recursive `lsjson -R` listing.
///
/// `path` is the remote-relative path including the name, exactly as rclone
/// reported it. Directories always carry no byte count: some backends report a
/// non-negative `Size` for them, and that number is discarded rather than
/// exposed as if it were file content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecursiveEntry {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub bytes: Option<u64>,
    pub mime_type: Option<String>,
    pub modified_at: Option<String>,
}

/// Counters for one streaming scan.
///
/// A non-zero `skipped_lines` means the scan is incomplete and must not be
/// treated as a full listing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StreamSummary {
    pub entries: usize,
    pub skipped_lines: usize,
}

#[derive(Default)]
struct StreamState {
    saw_open: bool,
    closed: bool,
}

impl StreamState {
    fn consume<F>(&mut self, line: &[u8], summary: &mut StreamSummary, on_entry: &mut F)
    where
        F: FnMut(RecursiveEntry),
    {
        let Ok(text) = std::str::from_utf8(line) else {
            summary.skipped_lines += 1;
            return;
        };
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        if text == "[" {
            self.saw_open = true;
            return;
        }
        if text == "]" {
            self.closed = true;
            return;
        }
        let text = text.strip_suffix(',').unwrap_or(text).trim_end();
        if !self.saw_open || self.closed {
            summary.skipped_lines += 1;
            return;
        }
        match parse::parse_recursive_entry(text) {
            Some(entry) => {
                summary.entries += 1;
                on_entry(entry);
            }
            None => summary.skipped_lines += 1,
        }
    }
}

fn status_from_failure(failure: &RcloneFailure) -> RcloneStatus {
    match failure {
        RcloneFailure::NotFound => RcloneStatus::ExecutableMissing,
        RcloneFailure::CommandFailed(code) => RcloneStatus::CommandFailed(*code),
        _ => RcloneStatus::CommandFailed(None),
    }
}

fn find_executable_in(
    executable: &Path,
    directories: impl IntoIterator<Item = PathBuf>,
) -> Option<PathBuf> {
    let names = executable_names(executable);
    for directory in directories {
        for name in &names {
            let candidate = directory.join(name);
            if is_executable_file(&candidate) {
                return Some(std::path::absolute(&candidate).unwrap_or(candidate));
            }
        }
    }
    None
}

fn executable_names(executable: &Path) -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        let mut names = vec![executable.to_path_buf()];
        if executable.extension().is_none() {
            names.push(executable.with_extension("exe"));
            names.push(executable.with_extension("cmd"));
            names.push(executable.with_extension("bat"));
        }
        names
    }
    #[cfg(not(windows))]
    {
        vec![executable.to_path_buf()]
    }
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn parses_remotes() {
        let listing = parse::parse_remote_listing("drive:\ns3:\n");
        assert_eq!(listing.remotes, vec!["drive".to_owned(), "s3".to_owned()]);
        assert_eq!(listing.skipped, 0);
        let listing = parse::parse_remote_listing("my drive:\nplus+name:\nat@host:\n");
        assert_eq!(
            listing.remotes,
            vec![
                "my drive".to_owned(),
                "plus+name".to_owned(),
                "at@host".to_owned()
            ]
        );
        assert_eq!(listing.skipped, 0);
    }

    #[test]
    fn parses_lsjson() {
        let sample = r#"[{"Name":"docs","IsDir":true,"Size":-1},{"Name":"file.txt","IsDir":false,"Size":42,"MimeType":"text/plain"}]"#;
        let result = parse::parse_entries(sample).unwrap();
        assert_eq!(result[0].bytes, None);
        assert_eq!(result[1].bytes, Some(42));
        assert_eq!(result[1].mime_type.as_deref(), Some("text/plain"));
    }

    #[test]
    fn directories_never_carry_bytes() {
        // Real rclone (v1.76.0, local backend) reports a non-negative Size for
        // directories. Both parse paths must discard it.
        let sample = r#"[{"Name":"local-dir","IsDir":true,"Size":96},{"Name":"remote-dir","IsDir":true,"Size":-1},{"Name":"file.txt","IsDir":false,"Size":42}]"#;
        let entries = parse::parse_entries(sample).unwrap();
        assert!(entries[0].is_dir);
        assert_eq!(entries[0].bytes, None);
        assert!(entries[1].is_dir);
        assert_eq!(entries[1].bytes, None);
        assert_eq!(entries[2].bytes, Some(42));

        let dir =
            parse::parse_recursive_entry(r#"{"Path":"sub","Name":"sub","IsDir":true,"Size":96}"#)
                .unwrap();
        assert!(dir.is_dir);
        assert_eq!(dir.bytes, None);
        let file = parse::parse_recursive_entry(
            r#"{"Path":"sub/a.txt","Name":"a.txt","IsDir":false,"Size":7}"#,
        )
        .unwrap();
        assert_eq!(file.bytes, Some(7));
    }

    #[test]
    fn rejects_invalid_json() {
        assert!(parse::parse_entries("{}").is_err());
    }

    #[test]
    fn malformed_remote_output_is_rejected() {
        let listing = parse::parse_remote_listing("some text\n");
        assert!(listing.remotes.is_empty());
        assert_eq!(listing.skipped, 1);
    }

    #[test]
    fn probe_reports_missing_executable() {
        let client =
            RcloneClient::with_executable(std::path::PathBuf::from("olyvo-nonexistent-rclone"));
        let probe = client.probe();
        assert_eq!(probe.status, RcloneStatus::ExecutableMissing);
        assert_eq!(probe.version, None);
        assert!(probe.remotes.is_empty());
    }

    #[test]
    fn probe_reports_command_failure() {
        let client = RcloneClient::with_executable(std::path::PathBuf::from("/usr/bin/false"));
        let probe = client.probe();
        assert_eq!(probe.status, RcloneStatus::CommandFailed(Some(1)));
        assert_eq!(probe.version, None);
        assert!(probe.remotes.is_empty());
    }

    #[test]
    fn probe_reports_version_without_valid_remotes() {
        // `/bin/echo version` yields a version line, but `listremotes` echoes
        // "listremotes", which is not a valid remote list: the probe keeps the
        // version and reports CommandFailed(None) rather than Ready.
        let client = RcloneClient::with_executable(std::path::PathBuf::from("/bin/echo"));
        let probe = client.probe();
        assert_eq!(probe.version.as_deref(), Some("version"));
        assert_eq!(probe.status, RcloneStatus::CommandFailed(None));
        assert!(probe.remotes.is_empty());
    }

    #[cfg(unix)]
    fn probe_script(name: &str, body: &str) -> (RcloneClient, std::path::PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let dir_name = format!("olyvo-rclone-probe-{}-{name}", std::process::id());
        let dir = std::env::temp_dir().join(dir_name);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rclone");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&path, permissions).unwrap();
        (RcloneClient::with_executable(path.clone()), path)
    }

    #[cfg(unix)]
    fn cleanup_script(path: &std::path::Path) {
        let _ = std::fs::remove_file(path);
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir(dir);
        }
    }

    #[cfg(unix)]
    #[test]
    fn probe_ready_with_remotes() {
        let (client, script) = probe_script("ready-with-remotes", "echo 'a:'");
        let probe = client.probe();
        assert_eq!(probe.status, RcloneStatus::Ready);
        assert!(probe.version.is_some());
        assert_eq!(probe.remotes, vec!["a".to_owned()]);
        cleanup_script(&script);
    }

    #[cfg(unix)]
    #[test]
    fn probe_ready_with_empty_remotes() {
        // `probe()` asks for a version first and treats empty output as
        // InvalidResponse, so the script answers `version` and prints nothing
        // for `listremotes`: an empty account must still probe as Ready.
        let (client, script) = probe_script(
            "ready-empty-remotes",
            "if [ \"$1\" = version ]; then echo 'rclone v1.76.0'; else exit 0; fi",
        );
        let probe = client.probe();
        assert_eq!(probe.status, RcloneStatus::Ready);
        assert!(probe.version.is_some());
        assert!(probe.remotes.is_empty());
        cleanup_script(&script);
    }

    #[cfg(unix)]
    fn copy_script(
        name: &str,
        body: &str,
    ) -> (RcloneClient, std::path::PathBuf, std::path::PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let dir_name = format!("olyvo-rclone-copy-{}-{name}", std::process::id());
        let dir = std::env::temp_dir().join(dir_name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let args_file = dir.join("args.txt");
        let path = dir.join("rclone");
        let body = body.replace("{args}", args_file.to_str().unwrap());
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&path, permissions).unwrap();
        (RcloneClient::with_executable(path.clone()), path, args_file)
    }

    #[cfg(unix)]
    fn cleanup_copy_script(script: &std::path::Path, args_file: &std::path::Path) {
        let _ = std::fs::remove_file(args_file);
        cleanup_script(script);
    }

    fn file_copy_request() -> CopyRequest {
        CopyRequest {
            source: CloudPath::parse("drive:docs/a.txt").unwrap(),
            destination: CloudPath::parse("drive:backup/a.txt").unwrap(),
            is_dir: false,
            bandwidth_limit_kib: None,
        }
    }

    #[cfg(unix)]
    #[test]
    fn copy_item_file_uses_copyto_without_forbidden_commands() {
        let (client, script, args_file) =
            copy_script("file-args", "printf '%s\\n' \"$@\" > '{args}'\nexit 0");
        let outcome = client
            .copy_item(&file_copy_request(), &AtomicBool::new(false))
            .unwrap();
        assert_eq!(outcome, CopyOutcome::Copied { progress: None });
        let recorded = std::fs::read_to_string(&args_file).unwrap();
        let lines: Vec<&str> = recorded.lines().collect();
        assert_eq!(lines.first(), Some(&"copyto"));
        assert!(lines.contains(&"drive:docs/a.txt"));
        assert!(lines.contains(&"drive:backup/a.txt"));
        assert!(lines.contains(&"--ignore-existing"));
        // V3-2A: structured stats replace the old `--stats=0`. `--stats-log-level`
        // is required because rclone logs stats at INFO by default, which the
        // NOTICE filter would otherwise drop (verified against rclone 1.76.0).
        for expected in [
            "--stats",
            "1s",
            "--stats-one-line",
            "--use-json-log",
            "--log-level",
            "NOTICE",
            "--stats-log-level",
            "NOTICE",
        ] {
            assert!(lines.contains(&expected), "missing {expected}: {recorded}");
        }
        assert!(
            !recorded.contains("--stats=0"),
            "stats must not be disabled any more: {recorded}"
        );
        let forbidden = vec![
            String::from("sync"),
            String::from("delete"),
            String::from("move"),
        ];
        for command in forbidden {
            assert!(!recorded.contains(&command));
        }
        cleanup_copy_script(&script, &args_file);
    }

    #[cfg(unix)]
    #[test]
    fn copy_argv_emits_only_valid_structured_bandwidth_limits() {
        let (client, script, args_file) =
            copy_script("bwlimit-args", "printf '%s\\n' \"$@\" > '{args}'\nexit 0");
        let mut request = file_copy_request();
        client.copy_item(&request, &AtomicBool::new(false)).unwrap();
        let unlimited = std::fs::read_to_string(&args_file).unwrap();
        assert!(!unlimited.contains("--bwlimit"));

        request.bandwidth_limit_kib = Some(2048);
        client.copy_item(&request, &AtomicBool::new(false)).unwrap();
        let limited = std::fs::read_to_string(&args_file).unwrap();
        let lines: Vec<&str> = limited.lines().collect();
        let index = lines.iter().position(|line| *line == "--bwlimit").unwrap();
        assert_eq!(lines[index + 1], "2048K");
        assert_eq!(lines[0], "copyto");
        assert!(lines.contains(&"--ignore-existing"));

        for invalid in [0, 1024 * 1024 + 1] {
            request.bandwidth_limit_kib = Some(invalid);
            assert!(matches!(
                client.copy_item(&request, &AtomicBool::new(false)),
                Err(RcloneError::InvalidResponse)
            ));
            assert_eq!(
                std::fs::read_to_string(&args_file).unwrap(),
                limited,
                "invalid values must not spawn a child"
            );
        }
        cleanup_copy_script(&script, &args_file);
    }

    #[cfg(unix)]
    #[test]
    fn batch_copy_argv_keeps_files_from_and_adds_exact_limit() {
        let (client, script, args_file) = copy_script(
            "batch-bwlimit-args",
            "printf '%s\\n' \"$@\" > '{args}'\nexit 0",
        );
        let files = vec!["a.txt".to_owned(), "b.txt".to_owned()];
        let outcome = client
            .copy_batch_bounded_reporting_with_bandwidth(
                &CloudPath::parse("drive:docs").unwrap(),
                &CloudPath::parse("drive:backup/docs").unwrap(),
                &files,
                &AtomicBool::new(false),
                Some(512),
                &mut |_| {},
            )
            .unwrap();
        assert!(matches!(outcome, CopyBatchOutcome::Completed { .. }));
        let recorded = std::fs::read_to_string(&args_file).unwrap();
        let lines: Vec<&str> = recorded.lines().collect();
        assert_eq!(lines[0], "copy");
        assert!(lines.windows(2).any(|pair| pair == ["--bwlimit", "512K"]));
        assert!(lines.contains(&"--files-from"));
        assert!(lines.contains(&"--ignore-existing"));
        cleanup_copy_script(&script, &args_file);
    }

    /// A fake child that prints `lines` to stderr and exits with `exit_code`.
    ///
    /// The here-document keeps JSON quoting out of shell parsing, so the shim
    /// sees exactly the bytes a real rclone log line would produce.
    #[cfg(unix)]
    fn stats_shim(
        name: &str,
        lines: &[String],
        exit_code: i32,
    ) -> (RcloneClient, std::path::PathBuf, std::path::PathBuf) {
        let mut body = String::from("cat >&2 <<'OLYVO_STATS'\n");
        for line in lines {
            body.push_str(line);
            body.push('\n');
        }
        body.push_str("OLYVO_STATS\n");
        body.push_str(&format!("exit {exit_code}"));
        copy_script(name, &body)
    }

    /// One `--use-json-log --stats-one-line` object in rclone 1.76.0's shape:
    /// counters nested under `stats`, `speed` a float, `eta` seconds or null.
    fn stats_json(message: &str, bytes: u64, total: u64, speed: f64, eta: &str) -> String {
        format!(
            "{{\"time\":\"2026-11-24T18:43:14.328797+08:00\",\"level\":\"notice\",\
             \"msg\":\"{message}\",\"stats\":{{\"bytes\":{bytes},\"elapsedTime\":1.0,\"eta\":{eta},\
             \"speed\":{speed},\"totalBytes\":{total},\"transfers\":1,\
             \"transferring\":[{{\"bytes\":{bytes},\"name\":\"SENTINEL-PATH/secret.bin\"}}]}},\
             \"source\":\"accounting/stats.go:554\"}}"
        )
    }

    #[cfg(unix)]
    #[test]
    fn copy_item_keeps_only_numeric_stats_and_drops_hostile_lines() {
        let first = stats_json(
            "   12.4 MiB / 50.2 MiB, 25%, 4.2 MiB/s, ETA 9s\\n",
            13_002_342,
            52_637_696,
            4_404_019.5,
            "9",
        );
        // Same byte counts, but nothing measured yet: speed 0 and a null ETA.
        let second = stats_json(
            "   50.2 MiB / 50.2 MiB, 100%, 0 B/s, ETA -\\n",
            52_637_696,
            52_637_696,
            0.0,
            "null",
        );
        let mut long_line = String::new();
        long_line.push_str(&"Z".repeat(10 * 1024));
        long_line.push_str("SENTINEL-PATH/inside-a-10KiB-line");
        let lines = vec![
            // Level/notice line a real rclone also prints.
            "{\"time\":\"2026-11-24T18:43:13+08:00\",\"level\":\"notice\",\
             \"msg\":\"Config file not found - using defaults\"}"
                .to_owned(),
            first,
            // Human text naming a path and a token: must never be stored.
            "NOTICE: SENTINEL-PATH/secret.bin: Copied (new) token=ya29.SENTINEL-TOKEN".to_owned(),
            long_line,
            // A stats envelope cut mid-object.
            "{\"level\":\"notice\",\"msg\":\"1 MiB / 2 MiB, 50%, ETA 1s\",\"stats\":{\"bytes\":7,"
                .to_owned(),
            second,
        ];
        let (client, script, args_file) = stats_shim("stats-mixed", &lines, 0);

        let mut seen = Vec::new();
        let outcome = client
            .copy_item_reporting(&file_copy_request(), &AtomicBool::new(false), &mut |p| {
                seen.push(p)
            })
            .unwrap();

        // Only the two well-formed stats lines survived, in order.
        assert_eq!(
            seen,
            vec![
                TransferProgress {
                    bytes: 13_002_342,
                    total_bytes: 52_637_696,
                    speed_bps: 4_404_019,
                    eta_secs: Some(9),
                },
                TransferProgress {
                    bytes: 52_637_696,
                    total_bytes: 52_637_696,
                    speed_bps: 0,
                    eta_secs: None,
                },
            ]
        );
        // The outcome keeps the last snapshot it saw.
        assert_eq!(outcome.progress(), seen.last().copied());
        // Nothing derived from the hostile lines exists anywhere in the value.
        let rendered = format!("{outcome:?}");
        for leaked in [
            "SENTINEL",
            "ya29",
            "secret.bin",
            "Config file",
            "Copied (new)",
        ] {
            assert!(!rendered.contains(leaked), "{leaked} leaked: {rendered}");
        }
        cleanup_copy_script(&script, &args_file);
    }

    #[cfg(unix)]
    #[test]
    fn a_failing_child_never_puts_stderr_text_into_the_error() {
        let lines = [
            "NOTICE: SENTINEL-PATH/secret.bin: Failed to copy: token=ya29.SENTINEL-TOKEN"
                .to_owned(),
            stats_json(
                "   1 MiB / 2 MiB, 50%, 1 MiB/s, ETA 1s\\n",
                1,
                2,
                1024.0,
                "1",
            ),
        ];
        let (client, script, args_file) = stats_shim("stats-failure", &lines, 4);
        let error = client
            .copy_item(&file_copy_request(), &AtomicBool::new(false))
            .unwrap_err();
        assert!(matches!(error, RcloneError::CommandFailed(Some(4))));
        for text in [format!("{error:?}"), error.to_string()] {
            for leaked in ["SENTINEL", "ya29", "secret.bin"] {
                assert!(!text.contains(leaked), "{leaked} leaked: {text}");
            }
        }
        cleanup_copy_script(&script, &args_file);
    }

    #[cfg(unix)]
    #[test]
    fn bytes_equal_to_total_bytes_never_reads_as_complete_before_verification() {
        // rclone reports 100% as soon as the child finished writing, which is
        // before the destination is verified: the live fraction stays below 1.
        let (client, script, args_file) = stats_shim(
            "stats-complete",
            &[stats_json(
                "   40 MiB / 40 MiB, 100%, 5 MiB/s, ETA 0s\\n",
                41_943_040,
                41_943_040,
                5_242_880.0,
                "0",
            )],
            0,
        );
        let mut fractions = Vec::new();
        let outcome = client
            .copy_item_reporting(&file_copy_request(), &AtomicBool::new(false), &mut |p| {
                fractions.push(p.progress_fraction())
            })
            .unwrap();
        let progress = outcome.progress().expect("a stats line was printed");
        assert_eq!(progress.bytes, progress.total_bytes);
        assert_eq!(progress.progress_fraction(), Some(0.99));
        assert_eq!(fractions, vec![Some(0.99)]);
        assert!(
            progress
                .progress_fraction()
                .is_some_and(|fraction| fraction < 1.0),
            "a running copy must never read as 100%"
        );
        cleanup_copy_script(&script, &args_file);
    }

    #[test]
    fn a_stats_line_without_a_total_reports_no_fraction() {
        let line = stats_json("0 B / 0 B, -, 0 B/s, ETA -\\n", 0, 0, 0.0, "null");
        let progress = parse::parse_stats_line(&line).expect("still a stats line");
        assert_eq!(progress.total_bytes, 0);
        assert_eq!(progress.progress_fraction(), None);
    }

    #[test]
    fn stats_parsing_rejects_anything_that_is_not_a_numeric_stats_object() {
        assert!(parse::parse_stats_line("").is_none());
        assert!(parse::parse_stats_line("SENTINEL-PATH/file.bin").is_none());
        assert!(parse::parse_stats_line(r#"{"msg":"no numbers here"}"#).is_none());
        // A stats-shaped message without both byte counts is not a reading.
        assert!(
            parse::parse_stats_line(r#"{"msg":"1 MiB / 2 MiB, 50%, ETA 1s","stats":{"bytes":7}}"#)
                .is_none()
        );
        // Over the 4 KiB cap the line is refused before any JSON parsing.
        let oversized = format!(
            "{{\"msg\":\"1 MiB / 2 MiB, ETA 1s\",\"stats\":{{\"bytes\":1,\"totalBytes\":2}}{}",
            " ".repeat(MAX_STATS_LINE_BYTES)
        );
        assert!(parse::parse_stats_line(&oversized).is_none());
        // Invalid UTF-8 never becomes a reading either.
        assert!(parse::parse_stats_line_bytes(&[0xff, 0xfe, 0x41]).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn read_head_bytes_uses_bounded_cat_offset_and_count() {
        let (client, script, args_file) = copy_script(
            "cat-head",
            "printf '%s\\n' \"$@\" > '{args}'\nprintf 'PNGDATA'",
        );
        let path = CloudPath::parse("drive:photos/pic.png").unwrap();
        let bytes = client
            .read_head_bytes(&path, 65_536, DEFAULT_TIMEOUT, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(bytes, b"PNGDATA");
        let recorded = std::fs::read_to_string(&args_file).unwrap();
        let lines: Vec<&str> = recorded.lines().collect();
        assert_eq!(
            lines,
            vec![
                "cat",
                "--offset",
                "0",
                "--count",
                "65536",
                "drive:photos/pic.png"
            ]
        );
        cleanup_copy_script(&script, &args_file);
    }

    #[cfg(unix)]
    #[test]
    fn copy_item_dir_uses_copy() {
        let (client, script, args_file) =
            copy_script("dir-args", "printf '%s\\n' \"$@\" > '{args}'\nexit 0");
        let request = CopyRequest {
            source: CloudPath::parse("drive:docs").unwrap(),
            destination: CloudPath::parse("drive:backup/docs").unwrap(),
            is_dir: true,
            bandwidth_limit_kib: None,
        };
        let outcome = client.copy_item(&request, &AtomicBool::new(false)).unwrap();
        assert_eq!(outcome, CopyOutcome::Copied { progress: None });
        let recorded = std::fs::read_to_string(&args_file).unwrap();
        let lines: Vec<&str> = recorded.lines().collect();
        assert_eq!(lines.first(), Some(&"copy"));
        assert!(!lines.contains(&"copyto"));
        assert!(lines.contains(&"--ignore-existing"));
        cleanup_copy_script(&script, &args_file);
    }

    #[cfg(unix)]
    #[test]
    fn copy_item_reports_non_zero_exit() {
        let (client, script, args_file) = copy_script("failure", "exit 3");
        let result = client.copy_item(&file_copy_request(), &AtomicBool::new(false));
        assert!(matches!(result, Err(RcloneError::CommandFailed(Some(3)))));
        cleanup_copy_script(&script, &args_file);
    }

    #[cfg(unix)]
    #[test]
    fn copy_item_skips_spawn_when_precancelled() {
        let (client, script, args_file) =
            copy_script("precancelled", "printf '%s\\n' \"$@\" > '{args}'\nexit 0");
        let outcome = client
            .copy_item(&file_copy_request(), &AtomicBool::new(true))
            .unwrap();
        assert_eq!(outcome, CopyOutcome::Cancelled);
        assert!(!args_file.exists());
        cleanup_copy_script(&script, &args_file);
    }

    #[test]
    fn copy_item_reports_missing_executable() {
        let client = RcloneClient::with_executable(std::path::PathBuf::from(
            "olyvo-nonexistent-rclone-copy",
        ));
        let result = client.copy_item(&file_copy_request(), &AtomicBool::new(false));
        assert!(matches!(result, Err(RcloneError::NotFound)));
    }

    #[cfg(unix)]
    fn directory_path() -> CloudPath {
        CloudPath::parse("drive:backup/empty dir").unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn create_directory_passes_only_the_target_path() {
        let (client, script, args_file) =
            copy_script("mkdir-args", "printf '%s\\n' \"$@\" > '{args}'\nexit 0");
        let outcome = client.create_directory(&directory_path()).unwrap();
        assert_eq!(outcome, MkdirOutcome::Ensured);
        let recorded = std::fs::read_to_string(&args_file).unwrap();
        // Exactly the subcommand and one path: no flag, no second path, and
        // unmanaged calls never pass a config location.
        assert_eq!(
            recorded.lines().collect::<Vec<_>>(),
            vec!["mkdir", "drive:backup/empty dir"]
        );
        for forbidden in [
            "sync",
            "delete",
            "move",
            "purge",
            "copy",
            "--config",
            "--rc",
            "authorize",
        ] {
            assert!(
                !recorded.contains(forbidden),
                "mkdir argv must not contain {forbidden}: {recorded}"
            );
        }
        cleanup_copy_script(&script, &args_file);
    }

    #[cfg(unix)]
    #[test]
    fn create_directory_reports_non_zero_exit_without_stderr() {
        let (client, script, args_file) = copy_script(
            "mkdir-exit",
            "printf '%s\\n' \"$@\" > '{args}'\necho 'SECRET-STDERR' >&2\nexit 4",
        );
        let error = client.create_directory(&directory_path()).unwrap_err();
        assert!(matches!(error, RcloneError::CommandFailed(Some(4))));
        assert!(!error.to_string().contains("SECRET-STDERR"));
        cleanup_copy_script(&script, &args_file);
    }

    #[cfg(unix)]
    #[test]
    fn create_directory_skips_spawn_when_precancelled() {
        let (client, script, args_file) = copy_script(
            "mkdir-precancel",
            "printf '%s\\n' \"$@\" > '{args}'\nexit 0",
        );
        let outcome = client
            .create_directory_bounded(
                &directory_path(),
                Duration::from_secs(2),
                &AtomicBool::new(true),
            )
            .unwrap();
        assert_eq!(outcome, MkdirOutcome::Cancelled);
        assert!(!args_file.exists());
        cleanup_copy_script(&script, &args_file);
    }

    #[cfg(unix)]
    #[test]
    fn create_directory_times_out_and_reaps_the_child() {
        let (client, script) = probe_script("mkdir-timeout", "exec sleep 0.3");
        let result = client.create_directory_bounded(
            &directory_path(),
            Duration::from_millis(50),
            &AtomicBool::new(false),
        );
        assert!(matches!(result, Err(RcloneFailure::TimedOut { .. })));
        cleanup_script(&script);
    }

    #[cfg(unix)]
    #[test]
    fn create_directory_cancel_kills_a_running_child() {
        let (client, _script, args_file) = copy_script(
            "mkdir-cancel",
            "printf '%s\\n' \"$@\" > '{args}'\ndir=$(dirname '{args}')\ntouch \"$dir/started\"\nsleep 2\ntouch \"$dir/finished\"\nexit 0",
        );
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let worker = {
            let client = client.clone();
            let cancel = std::sync::Arc::clone(&cancel);
            std::thread::spawn(move || {
                client.create_directory_bounded(
                    &CloudPath::parse("drive:backup/empty dir").unwrap(),
                    Duration::from_secs(10),
                    &cancel,
                )
            })
        };
        let dir = args_file.parent().unwrap().to_path_buf();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !dir.join("started").exists() {
            assert!(Instant::now() < deadline, "mkdir shim never started");
            std::thread::sleep(Duration::from_millis(10));
        }
        cancel.store(true, Ordering::Relaxed);
        let result = worker.join().unwrap();
        assert!(matches!(result, Ok(MkdirOutcome::Cancelled)));
        assert!(
            !dir.join("finished").exists(),
            "the cancelled child must be killed before returning"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn create_directory_reports_missing_executable() {
        let client = RcloneClient::with_executable(std::path::PathBuf::from(
            "olyvo-nonexistent-rclone-mkdir",
        ));
        let result = client.create_directory(&CloudPath::parse("drive:backup").unwrap());
        assert!(matches!(result, Err(RcloneError::NotFound)));
    }

    #[test]
    fn remote_names_preserve_unicode_and_skip_malformed_rows() {
        let raw =
            "my drive:\r\nplus+name:\nat@host:\n远程:\n  \n:\nbad\u{7f}name:\nname:with:colon:\n";
        let listing = parse::parse_remote_listing(raw);
        assert_eq!(
            listing.remotes,
            vec!["my drive", "plus+name", "at@host", "远程"]
        );
        assert_eq!(listing.skipped, 4);
    }

    #[cfg(unix)]
    #[test]
    fn list_remotes_accepts_legal_names_and_counts_bad_rows() {
        let (client, script) = probe_script(
            "legal-remotes",
            "printf 'my drive:\\nplus+name:\\nat@host:\\n远程:\\nmalformed row\\n'",
        );
        let listing = client
            .list_remotes_bounded(Duration::from_secs(2), &AtomicBool::new(false))
            .unwrap();
        assert_eq!(
            listing.remotes,
            vec!["my drive", "plus+name", "at@host", "远程"]
        );
        assert_eq!(listing.skipped, 1);
        cleanup_script(&script);
    }

    #[cfg(unix)]
    #[test]
    fn probe_accepts_legal_remote_names() {
        let (client, script) = probe_script(
            "probe-legal-remotes",
            "if [ \"$1\" = version ]; then echo 'rclone v1.76.0'; else printf 'my drive:\\nplus+name:\\nat@host:\\n'; fi",
        );
        let probe = client.probe();
        assert_eq!(probe.status, RcloneStatus::Ready);
        assert_eq!(probe.remotes, vec!["my drive", "plus+name", "at@host"]);
        cleanup_script(&script);
    }

    #[cfg(unix)]
    #[test]
    fn probe_skips_malformed_remotes_instead_of_failing() {
        let (client, script) = probe_script(
            "probe-mixed-remotes",
            "if [ \"$1\" = version ]; then echo 'rclone v1.76.0'; else printf 'good:\\nnot a remote\\n'; fi",
        );
        let probe = client.probe();
        assert_eq!(probe.status, RcloneStatus::Ready);
        assert_eq!(probe.remotes, vec!["good"]);
        cleanup_script(&script);
    }

    #[cfg(unix)]
    #[test]
    fn list_remotes_rejects_all_malformed_rows() {
        let (client, script) = probe_script("all-bad-remotes", "printf 'some text\\n'");
        let result = client.list_remotes_bounded(Duration::from_secs(2), &AtomicBool::new(false));
        assert!(matches!(result, Err(RcloneFailure::InvalidResponse)));
        cleanup_script(&script);
    }

    #[cfg(unix)]
    #[test]
    fn list_remotes_times_out() {
        let (client, script) = probe_script("list-timeout", "exec sleep 0.3");
        let result =
            client.list_remotes_bounded(Duration::from_millis(50), &AtomicBool::new(false));
        assert!(matches!(result, Err(RcloneFailure::TimedOut { .. })));
        cleanup_script(&script);
    }

    #[cfg(unix)]
    #[test]
    fn probe_timeout_reports_command_failure() {
        let (client, script) = probe_script("probe-timeout", "exec sleep 0.3");
        let probe = client.probe_with_timeout(Duration::from_millis(50), &AtomicBool::new(false));
        assert_eq!(probe.status, RcloneStatus::CommandFailed(None));
        assert!(probe.version.is_none());
        cleanup_script(&script);
    }

    #[cfg(unix)]
    #[test]
    fn list_remotes_precancelled_does_not_spawn() {
        let (client, script, args_file) = copy_script(
            "list-precancelled",
            "printf '%s\\n' \"$@\" > '{args}'\nexit 0",
        );
        let result = client.list_remotes_bounded(Duration::from_secs(2), &AtomicBool::new(true));
        assert!(matches!(result, Err(RcloneFailure::Cancelled)));
        assert!(!args_file.exists());
        cleanup_copy_script(&script, &args_file);
    }

    #[cfg(unix)]
    #[test]
    fn list_remotes_reports_exit_code_without_exposing_stderr() {
        let (client, script) = probe_script("list-exit-secret", "echo 'SECRET-TOKEN' >&2\nexit 3");
        let error = client
            .list_remotes_bounded(Duration::from_secs(2), &AtomicBool::new(false))
            .unwrap_err();
        assert!(matches!(error, RcloneFailure::CommandFailed(Some(3))));
        let message = error.to_string();
        assert!(!message.contains("SECRET-TOKEN"));
        cleanup_script(&script);
    }

    #[cfg(unix)]
    #[test]
    fn list_directory_reports_invalid_json() {
        let (client, script) = probe_script("list-invalid-json", "echo '{}'");
        let path = CloudPath::parse("drive:root").unwrap();
        let result =
            client.list_directory_bounded(&path, Duration::from_secs(2), &AtomicBool::new(false));
        assert!(matches!(result, Err(RcloneFailure::InvalidResponse)));
        cleanup_script(&script);
    }

    #[cfg(unix)]
    #[test]
    fn list_directory_passes_paths_with_spaces_as_one_argument() {
        let (client, script, args_file) =
            copy_script("list-args", "printf '%s\\n' \"$@\" > '{args}'\necho '[]'");
        let path = CloudPath::parse("drive:my folder").unwrap();
        let entries = client
            .list_directory_bounded(&path, Duration::from_secs(2), &AtomicBool::new(false))
            .unwrap();
        assert!(entries.is_empty());
        let recorded = std::fs::read_to_string(&args_file).unwrap();
        assert_eq!(
            recorded.lines().collect::<Vec<_>>(),
            vec!["lsjson", "--max-depth", "1", "drive:my folder"]
        );
        let fast = client
            .list_directory_fast(&path, Duration::from_secs(2), &AtomicBool::new(false))
            .unwrap();
        assert!(fast.is_empty());
        let recorded_fast = std::fs::read_to_string(&args_file).unwrap();
        assert_eq!(
            recorded_fast.lines().collect::<Vec<_>>(),
            vec![
                "lsjson",
                "--max-depth",
                "1",
                "--no-mimetype",
                "drive:my folder"
            ]
        );
        cleanup_copy_script(&script, &args_file);
    }

    #[cfg(unix)]
    fn stream_body(output: &str, exit_code: i32) -> String {
        format!(
            "printf '%s\\n' \"$@\" > '{{args}}'\ncat <<'OLYVO_STREAM'\n{}\nOLYVO_STREAM\nexit {exit_code}",
            output.trim_end_matches('\n')
        )
    }

    #[cfg(unix)]
    #[test]
    fn stream_recursive_listing_yields_entries_and_preserves_argv() {
        let output = "[\n{\"Path\":\"a.txt\",\"Name\":\"a.txt\",\"Size\":1,\"MimeType\":\"text/plain\",\"IsDir\":false},\n{\"Path\":\"sub\",\"Name\":\"sub\",\"Size\":96,\"IsDir\":true},\n{\"Path\":\"sub/b.txt\",\"Name\":\"b.txt\",\"Size\":2,\"IsDir\":false}\n]";
        let (client, script, args_file) = copy_script("stream-ok", &stream_body(output, 0));
        let path = CloudPath::parse("drive:my folder/file name.txt").unwrap();
        let cancel = AtomicBool::new(false);
        let mut entries = Vec::new();
        let summary = client
            .stream_recursive_listing(&path, Duration::from_secs(2), &cancel, |entry| {
                entries.push(entry);
            })
            .unwrap();
        assert_eq!(
            summary,
            StreamSummary {
                entries: 3,
                skipped_lines: 0
            }
        );
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].path, "a.txt");
        assert_eq!(entries[0].bytes, Some(1));
        assert!(!entries[0].is_dir);
        assert!(entries[1].is_dir);
        assert_eq!(entries[1].bytes, None);
        assert_eq!(entries[2].path, "sub/b.txt");
        let recorded = std::fs::read_to_string(&args_file).unwrap();
        assert_eq!(
            recorded.lines().collect::<Vec<_>>(),
            vec!["lsjson", "-R", "drive:my folder/file name.txt"]
        );
        cleanup_copy_script(&script, &args_file);
    }

    #[cfg(unix)]
    #[test]
    fn stream_recursive_listing_with_options_appends_only_requested_flags() {
        let output = "[\n{\"Path\":\"a.txt\",\"Name\":\"a.txt\",\"IsDir\":false,\"Size\":1}\n]";
        let cases = [
            (
                StreamingOptions::default(),
                vec!["lsjson", "-R", "drive:root"],
            ),
            (
                StreamingOptions {
                    files_only: true,
                    no_mimetype: false,
                },
                vec!["lsjson", "-R", "drive:root", "--files-only"],
            ),
            (
                StreamingOptions {
                    files_only: false,
                    no_mimetype: true,
                },
                vec!["lsjson", "-R", "drive:root", "--no-mimetype"],
            ),
            (
                StreamingOptions {
                    files_only: true,
                    no_mimetype: true,
                },
                vec![
                    "lsjson",
                    "-R",
                    "drive:root",
                    "--files-only",
                    "--no-mimetype",
                ],
            ),
        ];
        for (index, (options, expected)) in cases.iter().enumerate() {
            let (client, script, args_file) =
                copy_script(&format!("stream-options-{index}"), &stream_body(output, 0));
            let path = CloudPath::parse("drive:root").unwrap();
            let summary = client
                .stream_recursive_listing_with_options(
                    &path,
                    *options,
                    Duration::from_secs(2),
                    &AtomicBool::new(false),
                    |_entry| {},
                )
                .unwrap();
            assert_eq!(
                summary,
                StreamSummary {
                    entries: 1,
                    skipped_lines: 0
                }
            );
            let recorded = std::fs::read_to_string(&args_file).unwrap();
            assert_eq!(recorded.lines().collect::<Vec<_>>(), *expected);
            cleanup_copy_script(&script, &args_file);
        }
    }

    #[cfg(unix)]
    #[test]
    fn stream_recursive_listing_cancels_after_the_first_row() {
        let output = "[\n{\"Path\":\"a\",\"Name\":\"a\",\"IsDir\":false,\"Size\":1},\n{\"Path\":\"b\",\"Name\":\"b\",\"IsDir\":false,\"Size\":2},\n{\"Path\":\"c\",\"Name\":\"c\",\"IsDir\":false,\"Size\":3}\n]";
        let (client, script, args_file) = copy_script("stream-cancel", &stream_body(output, 0));
        let path = CloudPath::parse("drive:root").unwrap();
        let cancel = AtomicBool::new(false);
        let mut seen = 0_usize;
        let result =
            client.stream_recursive_listing(&path, Duration::from_secs(2), &cancel, |_entry| {
                seen += 1;
                cancel.store(true, Ordering::Relaxed);
            });
        assert!(matches!(result, Err(RcloneFailure::Cancelled)));
        assert_eq!(seen, 1);
        cleanup_copy_script(&script, &args_file);
    }

    #[cfg(unix)]
    #[test]
    fn stream_recursive_listing_reports_non_zero_exit_after_rows() {
        let output = "[\n{\"Path\":\"a\",\"Name\":\"a\",\"IsDir\":false,\"Size\":1}\n]";
        let (client, script, args_file) = copy_script("stream-exit", &stream_body(output, 5));
        let path = CloudPath::parse("drive:root").unwrap();
        let mut seen = 0_usize;
        let result = client.stream_recursive_listing(
            &path,
            Duration::from_secs(2),
            &AtomicBool::new(false),
            |_entry| seen += 1,
        );
        assert!(matches!(result, Err(RcloneFailure::CommandFailed(Some(5)))));
        assert_eq!(seen, 1);
        cleanup_copy_script(&script, &args_file);
    }

    #[cfg(unix)]
    #[test]
    fn stream_recursive_listing_skips_invalid_json_rows() {
        let output = "[\nnot json\n{\"Name\":\"missing-path\",\"IsDir\":false}\n{\"Path\":\"ok\",\"Name\":\"ok\",\"IsDir\":false,\"Size\":1}\n]";
        let (client, script, args_file) =
            copy_script("stream-invalid-json", &stream_body(output, 0));
        let path = CloudPath::parse("drive:root").unwrap();
        let summary = client
            .stream_recursive_listing(
                &path,
                Duration::from_secs(2),
                &AtomicBool::new(false),
                |_entry| {},
            )
            .unwrap();
        assert_eq!(
            summary,
            StreamSummary {
                entries: 1,
                skipped_lines: 2
            }
        );
        cleanup_copy_script(&script, &args_file);
    }

    #[cfg(unix)]
    #[test]
    fn stream_recursive_listing_skips_oversized_lines_and_continues() {
        let oversized = "x".repeat(MAX_STREAM_LINE_BYTES + 1);
        let output = format!(
            "[\n{oversized}\n{{\"Path\":\"ok\",\"Name\":\"ok\",\"IsDir\":false,\"Size\":1}}\n]"
        );
        let (client, script, args_file) = copy_script("stream-oversized", &stream_body(&output, 0));
        let path = CloudPath::parse("drive:root").unwrap();
        let summary = client
            .stream_recursive_listing(
                &path,
                Duration::from_secs(2),
                &AtomicBool::new(false),
                |_entry| {},
            )
            .unwrap();
        assert_eq!(
            summary,
            StreamSummary {
                entries: 1,
                skipped_lines: 1
            }
        );
        cleanup_copy_script(&script, &args_file);
    }

    #[cfg(unix)]
    #[test]
    fn stream_recursive_listing_times_out_without_output() {
        let (client, script) = probe_script("stream-timeout", "exec sleep 0.3");
        let path = CloudPath::parse("drive:root").unwrap();
        let result = client.stream_recursive_listing(
            &path,
            Duration::from_millis(50),
            &AtomicBool::new(false),
            |_entry| {},
        );
        assert!(matches!(result, Err(RcloneFailure::TimedOut { .. })));
        cleanup_script(&script);
    }

    #[cfg(unix)]
    #[test]
    fn stream_recursive_listing_rejects_output_without_array_envelope() {
        let (client, script, args_file) =
            copy_script("stream-no-array", &stream_body("not an array", 0));
        let path = CloudPath::parse("drive:root").unwrap();
        let result = client.stream_recursive_listing(
            &path,
            Duration::from_secs(2),
            &AtomicBool::new(false),
            |_entry| {},
        );
        assert!(matches!(result, Err(RcloneFailure::InvalidResponse)));
        cleanup_copy_script(&script, &args_file);
    }

    #[cfg(unix)]
    #[test]
    fn stream_recursive_listing_accepts_empty_directory() {
        // Real rclone emits `[\n]\n` for an empty directory.
        let (client, script, args_file) = copy_script("stream-empty-dir", &stream_body("[\n]", 0));
        let path = CloudPath::parse("drive:empty").unwrap();
        let summary = client
            .stream_recursive_listing(
                &path,
                Duration::from_secs(2),
                &AtomicBool::new(false),
                |_entry| {},
            )
            .unwrap();
        assert_eq!(summary, StreamSummary::default());
        cleanup_copy_script(&script, &args_file);
    }

    #[cfg(unix)]
    #[test]
    fn stream_recursive_listing_rejects_truncated_stream_after_rows() {
        // The closing `]` never arrives; without the envelope check this would
        // look like a complete one-row scan.
        let output = "[\n{\"Path\":\"a\",\"Name\":\"a\",\"IsDir\":false,\"Size\":1}";
        let (client, script, args_file) = copy_script("stream-truncated", &stream_body(output, 0));
        let path = CloudPath::parse("drive:root").unwrap();
        let mut seen = 0_usize;
        let result = client.stream_recursive_listing(
            &path,
            Duration::from_secs(2),
            &AtomicBool::new(false),
            |_entry| seen += 1,
        );
        assert!(matches!(result, Err(RcloneFailure::InvalidResponse)));
        assert_eq!(seen, 1);
        cleanup_copy_script(&script, &args_file);
    }

    #[cfg(unix)]
    #[test]
    fn stream_recursive_listing_rejects_only_opening_bracket() {
        let (client, script, args_file) = copy_script("stream-open-only", &stream_body("[", 0));
        let path = CloudPath::parse("drive:root").unwrap();
        let result = client.stream_recursive_listing(
            &path,
            Duration::from_secs(2),
            &AtomicBool::new(false),
            |_entry| {},
        );
        assert!(matches!(result, Err(RcloneFailure::InvalidResponse)));
        cleanup_copy_script(&script, &args_file);
    }

    #[cfg(unix)]
    #[test]
    fn stream_recursive_listing_precancelled_does_not_spawn() {
        let (client, script, args_file) = copy_script("stream-precancel", &stream_body("[]", 0));
        let path = CloudPath::parse("drive:root").unwrap();
        let result = client.stream_recursive_listing(
            &path,
            Duration::from_secs(2),
            &AtomicBool::new(true),
            |_entry| {},
        );
        assert!(matches!(result, Err(RcloneFailure::Cancelled)));
        assert!(!args_file.exists());
        cleanup_copy_script(&script, &args_file);
    }

    #[test]
    fn bounded_line_reader_enforces_limit_and_drains() {
        use std::io::BufReader;

        let mut accepted = vec![b'x'; MAX_STREAM_LINE_BYTES];
        accepted.push(b'\n');
        let mut reader = BufReader::new(accepted.as_slice());
        match process::read_bounded_line(&mut reader, MAX_STREAM_LINE_BYTES).unwrap() {
            process::LineRead::Line(line) => assert_eq!(line.len(), MAX_STREAM_LINE_BYTES),
            _ => panic!("expected an accepted line"),
        }
        assert!(matches!(
            process::read_bounded_line(&mut reader, MAX_STREAM_LINE_BYTES).unwrap(),
            process::LineRead::Eof
        ));

        let mut oversized = vec![b'x'; MAX_STREAM_LINE_BYTES + 1];
        oversized.extend_from_slice(b"\nnext\n");
        let mut reader = BufReader::new(oversized.as_slice());
        assert!(matches!(
            process::read_bounded_line(&mut reader, MAX_STREAM_LINE_BYTES).unwrap(),
            process::LineRead::TooLong
        ));
        match process::read_bounded_line(&mut reader, MAX_STREAM_LINE_BYTES).unwrap() {
            process::LineRead::Line(line) => assert_eq!(line, b"next"),
            _ => panic!("expected the line after an oversized one"),
        }
    }

    #[test]
    fn parses_rclone_versions() {
        assert_eq!(
            parse::parse_rclone_version("rclone v1.76.0"),
            Some(RcloneVersion::new(1, 76, 0))
        );
        assert_eq!(
            parse::parse_rclone_version("rclone v1.76.0-DEV"),
            Some(RcloneVersion::new(1, 76, 0))
        );
        assert_eq!(
            parse::parse_rclone_version("rclone v1.76"),
            Some(RcloneVersion::new(1, 76, 0))
        );
        assert_eq!(
            parse::parse_rclone_version("rclone v2.0.0"),
            Some(RcloneVersion::new(2, 0, 0))
        );
        assert_eq!(parse::parse_rclone_version("rclone version"), None);
        assert_eq!(parse::parse_rclone_version(""), None);
    }

    #[test]
    fn minimum_version_is_1_76_0() {
        assert!(RcloneVersion::new(1, 75, 9) < MINIMUM_RCLONE_VERSION);
        assert!(RcloneVersion::new(1, 76, 0) >= MINIMUM_RCLONE_VERSION);
        assert!(RcloneVersion::new(2, 0, 0) >= MINIMUM_RCLONE_VERSION);
    }

    #[cfg(unix)]
    #[test]
    fn require_supported_version_accepts_minimum() {
        let (client, script) = probe_script("version-min", "echo 'rclone v1.76.0'");
        assert_eq!(
            client.require_supported_version().unwrap(),
            RcloneVersion::new(1, 76, 0)
        );
        cleanup_script(&script);
    }

    #[cfg(unix)]
    #[test]
    fn require_supported_version_rejects_old_rclone() {
        let (client, script) = probe_script("version-old", "echo 'rclone v1.65.2'");
        match client.require_supported_version() {
            Err(RcloneFailure::UnsupportedVersion { found, minimum }) => {
                assert_eq!(found, RcloneVersion::new(1, 65, 2));
                assert_eq!(minimum, MINIMUM_RCLONE_VERSION);
            }
            other => panic!("unexpected result: {other:?}"),
        }
        cleanup_script(&script);
    }

    #[cfg(unix)]
    #[test]
    fn absolute_executable_resolves_configured_path() {
        let (client, script) = probe_script("absolute-exe", "exit 0");
        assert_eq!(client.absolute_executable().unwrap(), script);
        cleanup_script(&script);
    }

    #[test]
    fn absolute_executable_reports_missing_binary() {
        let client = RcloneClient::with_executable(std::path::PathBuf::from(
            "olyvo-nonexistent-rclone-absolute",
        ));
        assert!(matches!(
            client.absolute_executable(),
            Err(RcloneFailure::NotFound)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn finds_executable_on_search_path() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!("olyvo-rclone-path-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let executable = dir.join("rclone");
        std::fs::write(&executable, "#!/bin/sh\nexit 0\n").unwrap();
        let mut permissions = std::fs::metadata(&executable).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&executable, permissions).unwrap();
        assert_eq!(
            find_executable_in(Path::new("rclone"), [dir.clone()]),
            Some(executable)
        );
        std::fs::write(dir.join("notes"), "").unwrap();
        assert_eq!(find_executable_in(Path::new("notes"), [dir.clone()]), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn move_item_rejects_cross_remote_and_executes_same_remote_moveto() {
        let dir = std::env::temp_dir().join(format!("olyvo-rclone-move-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let args_file = dir.join("args.txt");
        let script = dir.join("rclone");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n",
                args_file.display()
            ),
        )
        .unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&script).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&script, perms).unwrap();
        }
        let client = RcloneClient::with_executable(script);

        // Cross-remote moveto is refused without spawning.
        let src = CloudPath::parse("drive:docs/a.txt").unwrap();
        let foreign = CloudPath::parse("dropbox:docs/b.txt").unwrap();
        assert!(matches!(
            client.move_item_bounded(&src, &foreign, DEFAULT_TIMEOUT, &AtomicBool::new(false)),
            Err(RcloneFailure::InvalidResponse)
        ));
        assert!(!args_file.exists());

        // Same-remote moveto uses `moveto <src> <dst> --no-traverse`.
        let dst = CloudPath::parse("drive:docs/renamed.txt").unwrap();
        assert_eq!(
            client
                .move_item_bounded(&src, &dst, DEFAULT_TIMEOUT, &AtomicBool::new(false))
                .unwrap(),
            MoveOutcome::Moved
        );
        let recorded = std::fs::read_to_string(&args_file).unwrap();
        assert_eq!(
            recorded.lines().collect::<Vec<_>>(),
            vec![
                "moveto",
                "drive:docs/a.txt",
                "drive:docs/renamed.txt",
                "--no-traverse",
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn write_file_from_local_passes_copyto_with_app_owned_config() {
        let dir = std::env::temp_dir().join(format!("olyvo-rclone-wb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let data_dir = dir.join("Olyvo");
        std::fs::create_dir_all(&data_dir).unwrap();
        let args_file = dir.join("args.txt");
        let local_file = dir.join("edited.txt");
        std::fs::write(&local_file, "updated content").unwrap();
        let script = dir.join("rclone");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n",
                args_file.display()
            ),
        )
        .unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&script).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&script, perms).unwrap();
        }
        let app_cfg = AppOwnedConfigPath::new(data_dir).unwrap();
        let client = RcloneClient::with_executable(script).with_app_config(app_cfg.clone());
        let dst = CloudPath::parse("app/mydrive:notes/todo.md").unwrap();
        assert_eq!(
            client
                .write_file_from_local_bounded(
                    &local_file,
                    &dst,
                    DEFAULT_TIMEOUT,
                    &AtomicBool::new(false)
                )
                .unwrap(),
            WriteBackOutcome::Written
        );
        let recorded = std::fs::read_to_string(&args_file).unwrap();
        let expected_cfg = format!("--config={}", app_cfg.config_path().display());
        assert_eq!(
            recorded.lines().collect::<Vec<_>>(),
            vec![
                "copyto",
                local_file.to_str().unwrap(),
                "mydrive:notes/todo.md",
                "--stats=0",
                expected_cfg.as_str(),
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
