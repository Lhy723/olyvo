use super::*;
use olyvo_rclone::AppOwnedConfigError;
use std::collections::BTreeMap;

/// Confirmed form values plus the raw secrets held by the view at the moment
/// of the explicit "写入并连接" action. `Debug` never prints secret values.
pub struct WriteRequest {
    pub confirmation: ConfigConfirmResult,
    pub secrets: BTreeMap<crate::models::backend_config_model::OptionId, String>,
}

impl fmt::Debug for WriteRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WriteRequest")
            .field("backend", &self.confirmation.backend)
            .field("remote", &self.confirmation.remote)
            .field("values", &self.confirmation.values.len())
            .field(
                "secrets",
                &self.confirmation.values.iter().filter(|v| v.secret).count(),
            )
            .finish_non_exhaustive()
    }
}

/// Input for controlled Quick OAuth authorization + app-owned persistence.
/// Optional `client_id` / `client_secret` are redacted in `Debug` and zeroized
/// on drop.
pub struct QuickOAuthWriteRequest {
    pub backend: String,
    pub remote: Option<String>,
    pub scope: Option<String>,
    pub label: Option<String>,
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub reauth: bool,
}

impl Drop for QuickOAuthWriteRequest {
    fn drop(&mut self) {
        zeroize_opt_string(&mut self.client_id);
        zeroize_opt_string(&mut self.client_secret);
    }
}

impl fmt::Debug for QuickOAuthWriteRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QuickOAuthWriteRequest")
            .field("backend", &self.backend)
            .field("remote", &self.remote)
            .field("scope", &self.scope)
            .field("has_label", &self.label.is_some())
            .field("has_client_id", &self.client_id.is_some())
            .field("has_client_secret", &self.client_secret.is_some())
            .field("reauth", &self.reauth)
            .finish()
    }
}

/// I/O result of a config change. No secret or config content is carried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteOutcome {
    Applied {
        /// Path of the immutable snapshot taken before this change, if any.
        backup: Option<PathBuf>,
    },
}

pub struct ConfigSink {
    pub(super) directory: PathBuf,
    pub(super) client: RcloneClient,
    pub(super) cancel: AtomicBool,
}

impl fmt::Debug for ConfigSink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConfigSink")
            .field("directory", &self.directory)
            .finish_non_exhaustive()
    }
}

/// Convert M45's masked confirmation into rclone `key=value` argv options.
/// Secret markers require a matching raw value supplied at confirmation time;
/// non-secret values cannot overwrite a secret-marked field.
pub(super) fn options_from(
    request: &WriteRequest,
) -> Result<Vec<(String, String)>, ConfigSinkError> {
    if request.confirmation.backend.is_empty() {
        return Err(ConfigSinkError::InvalidDraft);
    }
    let mut options = Vec::new();
    for value in &request.confirmation.values {
        let key = value.id.config_key();
        if !crate::models::backend_config_model::valid_remote_name(&request.confirmation.remote) {
            return Err(ConfigSinkError::InvalidDraft);
        }
        if value.secret {
            let secret = request
                .secrets
                .get(&value.id)
                .ok_or(ConfigSinkError::MissingSecret)?;
            if secret.is_empty() {
                return Err(ConfigSinkError::MissingSecret);
            }
            options.push((key, secret.clone()));
        } else {
            options.push((key, value.display.clone()));
        }
    }
    Ok(options)
}

pub(super) fn zeroize_opt_string(secret: &mut Option<String>) {
    if let Some(value) = secret.as_mut() {
        let mut bytes = std::mem::take(value).into_bytes();
        bytes.fill(0);
        std::hint::black_box(&bytes);
    }
}

pub(super) fn map_adapter_error(error: AppOwnedConfigError) -> ConfigSinkError {
    use AppOwnedConfigError as E;
    match error {
        E::InvalidPath(_) | E::InvalidRemoteName | E::InvalidBackendName | E::InvalidOption => {
            ConfigSinkError::InvalidDraft
        }
        E::InvalidToken => ConfigSinkError::AuthorizeFailed,
        E::RcloneUnavailable => ConfigSinkError::RcloneMissing,
        E::Cancelled => ConfigSinkError::AuthorizeCancelled,
        E::TimedOut => ConfigSinkError::AuthorizeTimedOut,
        E::Io("permission denied") => ConfigSinkError::PermissionDenied,
        E::CommandFailed(_) | E::Io(_) | E::ConcurrentModification => ConfigSinkError::WriteFailed,
    }
}

/// Lowest unused generation: count existing immutable snapshots. Backup files
/// are append-only, so the highest generation is always the most recent.
pub(super) fn next_backup_generation(dir: &Path) -> Result<u64, ConfigSinkError> {
    let entries = fs::read_dir(dir).map_err(|_| ConfigSinkError::BackupFailed)?;
    let mut max = 0_u64;
    for entry in entries {
        let entry = entry.map_err(|_| ConfigSinkError::BackupFailed)?;
        let name = entry.file_name();
        let lossy = name.to_string_lossy();
        let Some(rest) = lossy.strip_prefix(BACKUP_PREFIX) else {
            continue;
        };
        if let Ok(generation) = rest.parse::<u64>() {
            max = max.max(generation);
        }
    }
    Ok(max.saturating_add(1))
}
