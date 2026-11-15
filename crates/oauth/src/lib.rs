//! OAuth 2.0 protocol for Olyvo's public clients.
//!
//! This crate owns the parts of the sign-in flow that must be identical for
//! every provider and testable without an account:
//!
//! - provider configuration and the approved scope set (Google read-only,
//!   OneDrive and Dropbox copy-destination scopes; ADR-0009);
//! - PKCE S256, a 256-bit `state`, and a one-shot `127.0.0.1:0` loopback
//!   listener with a five-minute timeout, Host/state/path checks and a
//!   CSP-locked callback page;
//! - authorization-code exchange, refresh, and best-effort revoke.
//!
//! It deliberately does **not**:
//!
//! - store tokens. Refresh tokens belong to the caller's credential store.
//!   [`RefreshedTokenSet::commit`] and [`AuthorizationGrant::commit`] only
//!   release the access token after the persistence closure ran, which is what
//!   keeps Microsoft's rotated refresh token from being dropped;
//! - depend on `olyvo-credentials`, rclone, GPUI or any UI framework, so the
//!   whole protocol is testable with an in-memory [`HttpTransport`];
//! - log. Tokens, authorization headers, response bodies and authorization
//!   URLs are redacted by type; errors retain only a sanitized provider error
//!   code.
//!
//! Every test is offline: token endpoints are a mock transport and the only
//! sockets are loopback connections made by the tests themselves.

mod authorization;
mod client;
mod entropy;
mod error;
mod http;
mod json;
mod pkce;
mod provider;
mod secret;
mod state;
mod token;

pub use authorization::{
    AUTHORIZATION_TIMEOUT, BrowserError, BrowserOpener, CALLBACK_PATH, CompletedAuthorization,
    PendingAuthorization,
};
pub use client::{MICROSOFT_REVOKE_GUIDANCE, OAuthClient, RevokeOutcome};
pub use error::{OAuthError, ProviderErrorCode};
pub use http::{
    HttpResponse, HttpTransport, MAX_RESPONSE_BYTES, REQUEST_TIMEOUT, TransportError, USER_AGENT,
    UreqTransport,
};
pub use pkce::{PkceVerifier, s256_challenge};
pub use provider::{ConfigError, Provider, ProviderConfig, Revocation, TEST_CLIENT_ID};
pub use secret::SecretString;
pub use state::State;
pub use token::{
    AccessToken, AuthorizationGrant, AuthorizedSession, PersistFailure, RefreshedTokenSet,
};

/// Refresh an access token ten minutes before it expires (ADR-0009).
pub const REFRESH_SKEW: std::time::Duration = std::time::Duration::from_secs(600);
