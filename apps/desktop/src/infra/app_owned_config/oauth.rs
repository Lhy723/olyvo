use super::*;
use olyvo_rclone::{
    AUTHORIZE_TIMEOUT, AppOwnedConfigError, AppOwnedOAuthCreateRequest, OAuthAuthorizeRequest,
    RcloneFailure,
};
use std::sync::atomic::Ordering;

impl ConfigSink {
    /// Controlled Quick OAuth onboarding / re-authorization (ADR-0013):
    /// version check & conflict check -> `rclone --config= authorize` (respecting
    /// `cancel`) -> immutable `0600` backup -> non-interactive OAuth `config
    /// create/update` -> mode `0600` check -> live `lsjson` probe.
    pub fn authorize_and_probe_oauth(
        &self,
        request: &QuickOAuthWriteRequest,
        cancel: &AtomicBool,
    ) -> Result<(String, WriteOutcome), ConfigSinkError> {
        if cancel.load(Ordering::Relaxed) {
            return Err(ConfigSinkError::AuthorizeCancelled);
        }
        let client = self.client()?;
        if !matches!(request.backend.as_str(), "drive" | "onedrive" | "dropbox") {
            return Err(ConfigSinkError::InvalidDraft);
        }
        ensure_data_dir(&self.directory)?;
        let config_path = self.config_path();
        let before = read_snapshot(&config_path)?;
        let before_existed = before.is_some();

        let requested_remote = request
            .remote
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let remote = match (request.reauth, requested_remote) {
            (true, Some(name)) => {
                if !crate::views::add_cloud::valid_app_owned_remote_input(name)
                    || !contains_remote(before.as_deref(), name)
                {
                    return Err(ConfigSinkError::InvalidDraft);
                }
                name.to_owned()
            }
            (true, None) => return Err(ConfigSinkError::InvalidDraft),
            (false, Some(name)) => {
                if !crate::views::add_cloud::valid_app_owned_remote_input(name) {
                    return Err(ConfigSinkError::InvalidDraft);
                }
                if contains_remote(before.as_deref(), name) {
                    return Err(ConfigSinkError::RemoteConflict);
                }
                name.to_owned()
            }
            (false, None) => {
                suggest_oauth_remote_name(&request.backend, &section_headers(before.as_deref()))
            }
        };

        // Pre-check rclone >= 1.76.0 before opening a browser window.
        if let Err(err) = self.client.require_supported_version() {
            return Err(match err {
                RcloneFailure::NotFound => ConfigSinkError::RcloneMissing,
                RcloneFailure::UnsupportedVersion { .. } => ConfigSinkError::OldRcloneVersion,
                RcloneFailure::Cancelled => ConfigSinkError::AuthorizeCancelled,
                RcloneFailure::TimedOut { .. } => ConfigSinkError::AuthorizeTimedOut,
                _ => ConfigSinkError::AuthorizeFailed,
            });
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(ConfigSinkError::AuthorizeCancelled);
        }

        let token = client
            .authorize_oauth(
                &OAuthAuthorizeRequest {
                    backend: request.backend.clone(),
                    scope: request.scope.clone(),
                    client_id: request.client_id.clone(),
                    client_secret: request.client_secret.clone(),
                },
                AUTHORIZE_TIMEOUT,
                cancel,
            )
            .map_err(|error| match error {
                AppOwnedConfigError::Cancelled => ConfigSinkError::AuthorizeCancelled,
                AppOwnedConfigError::TimedOut => ConfigSinkError::AuthorizeTimedOut,
                AppOwnedConfigError::RcloneUnavailable => ConfigSinkError::RcloneMissing,
                AppOwnedConfigError::InvalidOption
                | AppOwnedConfigError::InvalidBackendName
                | AppOwnedConfigError::InvalidRemoteName => ConfigSinkError::InvalidDraft,
                _ => ConfigSinkError::AuthorizeFailed,
            })?;

        let current_before = read_snapshot(&config_path)?;
        if current_before.as_deref() != before.as_deref() {
            return Err(ConfigSinkError::UnexpectedChange);
        }
        let backup = match &current_before {
            Some(bytes) => Some(self.snapshot_backup(bytes)?),
            None => None,
        };
        let fail = |error| {
            self.rollback_or_cleanup(backup.as_deref(), before_existed, &config_path, error)
        };

        let oauth_request = AppOwnedOAuthCreateRequest {
            backend: request.backend.clone(),
            remote: remote.clone(),
            scope: request.scope.clone(),
            client_id: request.client_id.clone(),
            client_secret: request.client_secret.clone(),
            token,
            reauth: request.reauth,
        };
        if let Err(error) = client.write_oauth_remote(&oauth_request, cancel) {
            let mapped = match error {
                AppOwnedConfigError::Cancelled => ConfigSinkError::AuthorizeCancelled,
                AppOwnedConfigError::TimedOut => ConfigSinkError::AuthorizeTimedOut,
                other => map_adapter_error(other),
            };
            return Err(fail(mapped));
        }

        let after = read_snapshot(&config_path).map_err(fail)?;
        if after.is_none() || (!request.reauth && after.as_deref() == before.as_deref()) {
            return Err(fail(ConfigSinkError::UnexpectedChange));
        }

        client
            .probe(&remote, cancel)
            .map_err(|_| fail(ConfigSinkError::ProbeFailed))?;

        let existing_label = if request.reauth {
            crate::infra::app_owned_meta::load_remotes_meta(&self.directory)
                .get(&remote)
                .and_then(|meta| meta.label.clone())
        } else {
            None
        };
        let label = request.label.clone().or(existing_label);
        let _ = crate::infra::app_owned_meta::upsert_remote_meta(
            &self.directory,
            &remote,
            crate::infra::app_owned_meta::RemoteMeta {
                backend: request.backend.clone(),
                label,
            },
        );
        Ok((
            remote,
            WriteOutcome::Applied {
                backup: backup.clone(),
            },
        ))
    }
}
