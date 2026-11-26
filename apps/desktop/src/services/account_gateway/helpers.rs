use super::*;
use olyvo_oauth::OAuthError;
use olyvo_rclone::RcloneFailure;
use std::{sync::MutexGuard, time::UNIX_EPOCH};

pub(super) fn classify_credential(error: &CredentialError) -> GatewayFailure {
    let failure = if error.is_missing_entitlement() {
        OnboardingFailure::CredentialBlocked {
            status: error.status_code(),
        }
    } else {
        OnboardingFailure::CredentialUnavailable
    };
    GatewayFailure::Credential(failure)
}

pub(super) fn classify_oauth(error: &OAuthError) -> GatewayFailure {
    let failure = match error {
        OAuthError::ReauthorizationRequired | OAuthError::AuthorizationDenied { .. } => {
            OnboardingFailure::ReauthorizationRequired
        }
        OAuthError::ConsentRequired { error } => OnboardingFailure::ConsentRequired {
            code: error.as_str().to_owned(),
        },
        OAuthError::TransportTimeout
        | OAuthError::TransportFailure
        | OAuthError::TokenEndpointUnavailable { .. }
        | OAuthError::AuthorizationTimeout
        | OAuthError::ListenerUnavailable => OnboardingFailure::NetworkRetryable,
        OAuthError::StateMismatch => OnboardingFailure::InvalidCallback {
            reason: "state mismatch",
        },
        OAuthError::MalformedCallback(_) => OnboardingFailure::MalformedCallback,
        OAuthError::BrowserUnavailable => OnboardingFailure::BrowserUnavailable,
        OAuthError::Config(_) | OAuthError::InvalidClient | OAuthError::ScopeRejected => {
            OnboardingFailure::Configuration
        }
        OAuthError::InvalidTokenResponse(reason) => OnboardingFailure::ProviderRejected {
            code: (*reason).to_owned(),
        },
        OAuthError::TokenEndpoint { error, .. } => OnboardingFailure::ProviderRejected {
            code: error.as_str().to_owned(),
        },
        OAuthError::UnsupportedTokenType | OAuthError::ProviderMismatch => {
            OnboardingFailure::ProviderRejected {
                code: "unexpected_token_response".to_owned(),
            }
        }
        OAuthError::Entropy | OAuthError::Internal(_) | OAuthError::RevokeRejected { .. } => {
            OnboardingFailure::InternalError
        }
    };
    GatewayFailure::OAuth(failure)
}

pub(super) fn classify_managed(error: &ManagedError) -> GatewayFailure {
    let failure = match error {
        ManagedError::Rclone(RcloneFailure::NotFound)
        | ManagedError::Rclone(RcloneFailure::Io(_)) => OnboardingFailure::RcloneMissing,
        ManagedError::TokenExpired { .. }
        | ManagedError::TokenUnavailable { .. }
        | ManagedError::Rclone(RcloneFailure::CommandFailed(Some(401))) => {
            OnboardingFailure::ReauthorizationRequired
        }
        _ => OnboardingFailure::NetworkRetryable,
    };
    GatewayFailure::Managed(failure)
}

/// Generates a stable, opaque id using OS randomness exposed through the OAuth
/// protocol crate's PKCE generator. Lowercase/digits only, so it is also a
/// valid managed remote suffix; no email or display name enters the name.
pub(super) fn generate_account_id() -> Result<String, OAuthError> {
    let verifier = olyvo_oauth::PkceVerifier::generate()?;
    let exposed = verifier.verifier().expose();
    let id: String = exposed
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .take(24)
        .collect();
    if id.is_empty() {
        Err(OAuthError::Entropy)
    } else {
        Ok(id)
    }
}

pub(super) fn display_email(
    provider: AccountProvider,
    email_hint: &str,
    account_id: &str,
) -> String {
    let hint = email_hint.trim();
    if !hint.is_empty() && !hint.contains(char::is_whitespace) && hint.contains('@') {
        hint.to_owned()
    } else {
        format!("{account_id}@{}.invalid", provider.as_str())
    }
}

pub(super) fn seconds_since_epoch(time: SystemTime) -> Option<u64> {
    time.duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs())
}

pub(super) fn lock(map: &Mutex<()>) -> MutexGuard<'_, ()> {
    map.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(super) fn cache_lock(
    map: &Mutex<BTreeMap<String, CachedAccess>>,
) -> MutexGuard<'_, BTreeMap<String, CachedAccess>> {
    map.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}
