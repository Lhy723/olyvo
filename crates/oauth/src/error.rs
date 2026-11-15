use std::{error::Error, fmt};

use crate::ConfigError;

/// A provider-supplied OAuth error code, reduced to a safe identifier.
///
/// The raw response body and `error_description` are never retained: only a
/// short lowercase `[a-z0-9_]` token survives. Anything else becomes
/// `unknown_error`, so a provider (or a proxy) cannot inject log text, tokens
/// or URLs through an error field.
#[derive(Clone, PartialEq, Eq)]
pub struct ProviderErrorCode(String);

impl ProviderErrorCode {
    pub(crate) fn sanitize(raw: &str) -> Self {
        let candidate = raw.trim();
        let valid = !candidate.is_empty()
            && candidate.len() <= 64
            && candidate
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_');
        if valid {
            Self(candidate.to_ascii_lowercase())
        } else {
            Self("unknown_error".to_owned())
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ProviderErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.0, f)
    }
}

impl fmt::Display for ProviderErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OAuthError {
    /// The operating system did not provide secure random bytes.
    Entropy,
    /// The provider configuration is incomplete or outside the approved set.
    Config(ConfigError),
    /// A fixed endpoint or page in this crate failed to build. Never user data.
    Internal(&'static str),
    /// The loopback listener could not bind to 127.0.0.1.
    ListenerUnavailable,
    /// The system browser could not be opened.
    BrowserUnavailable,
    /// No callback arrived within the authorization timeout.
    AuthorizationTimeout,
    /// A callback carried a `state` value that does not belong to this request.
    /// The listener keeps waiting for the real callback; this error is reported
    /// only if the timeout expires without one.
    StateMismatch,
    /// The authorization server returned an error instead of a code.
    AuthorizationDenied { error: ProviderErrorCode },
    /// The callback request is not a valid OAuth redirect.
    MalformedCallback(&'static str),
    /// The provider did not answer within the request timeout.
    TransportTimeout,
    /// The provider could not be reached.
    TransportFailure,
    /// The token endpoint answered with a provider error code.
    TokenEndpoint {
        status: u16,
        error: ProviderErrorCode,
    },
    /// The token endpoint is rate-limited or temporarily unavailable.
    TokenEndpointUnavailable { status: u16 },
    /// The grant is no longer valid; the user has to sign in again.
    ReauthorizationRequired,
    /// The provider needs an additional consent or an administrator action.
    ConsentRequired { error: ProviderErrorCode },
    /// The provider rejected Olyvo's client id or client secret.
    InvalidClient,
    /// The provider rejected the requested scope.
    ScopeRejected,
    /// The token response is not a valid OAuth token response.
    InvalidTokenResponse(&'static str),
    /// The response token type is not Bearer.
    UnsupportedTokenType,
    /// A completed authorization was exchanged with another provider's config.
    ProviderMismatch,
    /// The revoke endpoint rejected the request.
    RevokeRejected { status: u16 },
}

impl OAuthError {
    /// True when the stored grant is unusable and the account must be
    /// connected again. Callers must not retry these automatically.
    pub fn requires_reauthorization(&self) -> bool {
        matches!(
            self,
            Self::ReauthorizationRequired | Self::ConsentRequired { .. }
        )
    }

    /// True when repeating the same request may succeed (network trouble or a
    /// temporary provider outage), never true for a rejected grant.
    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            Self::TransportTimeout | Self::TransportFailure | Self::TokenEndpointUnavailable { .. }
        )
    }
}

impl fmt::Display for OAuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Entropy => f.write_str(
                "the operating system did not provide secure random bytes; sign-in cannot start \
                 safely — restart Olyvo and try again",
            ),
            Self::Config(error) => write!(f, "the OAuth configuration is invalid: {error}"),
            Self::Internal(detail) => write!(f, "internal OAuth error ({detail}); restart Olyvo"),
            Self::ListenerUnavailable => f.write_str(
                "Olyvo could not start the local sign-in listener on 127.0.0.1; check that local \
                 networking is allowed and try again",
            ),
            Self::BrowserUnavailable => f.write_str(
                "the system browser could not be opened; open the sign-in page manually and try \
                 again",
            ),
            Self::AuthorizationTimeout => f.write_str(
                "no sign-in response arrived before the authorization timeout; nothing was \
                 connected — start the sign-in again",
            ),
            Self::StateMismatch => f.write_str(
                "a sign-in response did not match this request and was rejected; nothing was \
                 connected — start the sign-in again",
            ),
            Self::AuthorizationDenied { error } => write!(
                f,
                "the provider did not grant access ({error}); nothing was connected — try again \
                 and allow the requested access"
            ),
            Self::MalformedCallback(reason) => write!(
                f,
                "the sign-in response was incomplete ({reason}); nothing was connected — try again"
            ),
            Self::TransportTimeout => f.write_str(
                "the provider did not respond in time; check the network connection and try again",
            ),
            Self::TransportFailure => f.write_str(
                "Olyvo could not reach the provider; check the network connection and try again",
            ),
            Self::TokenEndpoint { status, error } => write!(
                f,
                "the provider rejected the token request with {error} (HTTP {status}); nothing \
                 was saved — check the account and try again"
            ),
            Self::TokenEndpointUnavailable { status } => write!(
                f,
                "the provider is temporarily unavailable (HTTP {status}); wait a moment and try \
                 again"
            ),
            Self::ReauthorizationRequired => {
                f.write_str("the saved sign-in is no longer valid; sign in to this account again")
            }
            Self::ConsentRequired { error } => write!(
                f,
                "the provider needs additional consent or an administrator approval ({error}); \
                 ask the account administrator or sign in with an allowed account"
            ),
            Self::InvalidClient => f.write_str(
                "the provider rejected Olyvo's client configuration; this build is not \
                 registered for this provider — install the signed build",
            ),
            Self::ScopeRejected => f.write_str(
                "the provider rejected the requested permissions; the account cannot be connected \
                 with the current approval",
            ),
            Self::InvalidTokenResponse(reason) => write!(
                f,
                "the provider returned an unexpected token response ({reason}); nothing was \
                 saved — try again"
            ),
            Self::UnsupportedTokenType => f.write_str(
                "the provider returned a token type Olyvo cannot use; nothing was saved — try \
                 again",
            ),
            Self::ProviderMismatch => f.write_str(
                "internal error: the sign-in response belongs to another provider; restart the \
                 sign-in",
            ),
            Self::RevokeRejected { status } => write!(
                f,
                "the provider did not confirm the revocation (HTTP {status}); the local credential \
                 was not kept, revoke access on the provider's website as well"
            ),
        }
    }
}

impl Error for OAuthError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Config(error) => Some(error),
            _ => None,
        }
    }
}

impl From<ConfigError> for OAuthError {
    fn from(error: ConfigError) -> Self {
        Self::Config(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SENTINEL: &str = "sentinel-2b7d";

    #[test]
    fn provider_error_codes_are_sanitized() {
        assert_eq!(
            ProviderErrorCode::sanitize("invalid_grant").as_str(),
            "invalid_grant"
        );
        assert_eq!(
            ProviderErrorCode::sanitize("  INVALID_GRANT ").as_str(),
            "invalid_grant"
        );
        let long = "x".repeat(65);
        for hostile in [
            "invalid grant",
            "invalid-grant",
            "token secret-2b7d",
            "<script>alert(1)</script>",
            long.as_str(),
            "",
        ] {
            let code = ProviderErrorCode::sanitize(hostile);
            assert_eq!(code.as_str(), "unknown_error");
            assert!(!format!("{code:?}").contains(SENTINEL));
        }
    }

    #[test]
    fn errors_never_carry_the_sentinel() {
        let error = OAuthError::TokenEndpoint {
            status: 400,
            error: ProviderErrorCode::sanitize(SENTINEL),
        };
        let rendered = format!("{error} {error:?}");
        assert!(!rendered.contains(SENTINEL));
    }

    #[test]
    fn classification_helpers_are_explicit() {
        assert!(OAuthError::ReauthorizationRequired.requires_reauthorization());
        assert!(!OAuthError::ReauthorizationRequired.is_retryable());
        assert!(OAuthError::TransportTimeout.is_retryable());
        assert!(!OAuthError::StateMismatch.requires_reauthorization());
    }
}
