//! Credential storage boundary for Olyvo.
//!
//! The only supported production backend is the macOS data-protection Keychain.
//! There is deliberately no plaintext fallback: an unavailable Keychain or a
//! missing entitlement is an actionable error, never a file, environment file
//! or settings entry.
//!
//! The [`CredentialStore::probe_write`] gate lets onboarding verify that a
//! credential can be persisted *before* the browser flow starts, and
//! [`CredentialStore::list`] returns identity attributes only — reading a
//! secret requires an explicit [`CredentialStore::load`].

mod error;
mod fake;
#[cfg(target_os = "macos")]
mod keychain;
mod record;
mod secret;
mod store;
#[cfg(not(target_os = "macos"))]
mod unsupported;

pub use error::CredentialError;
pub use fake::MemoryStore;
pub use record::{
    Accessible, CredentialAttributes, CredentialKey, CredentialRecord, KeychainItemAttributes,
    Provider, ProviderExtras, SCHEMA_VERSION, SUPPORTED_SCHEMA_VERSIONS,
};
pub use secret::SecretString;
pub use store::CredentialStore;

#[cfg(target_os = "macos")]
pub use keychain::KeychainStore;
#[cfg(not(target_os = "macos"))]
pub use unsupported::KeychainStore;

/// Keychain service shared by every managed account.
pub const DEFAULT_SERVICE: &str = "com.olyvo.credentials";
