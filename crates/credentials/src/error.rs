use std::{error::Error, fmt};

/// `errSecMissingEntitlement` from `Security/SecBase.h`.
pub const ERR_SEC_MISSING_ENTITLEMENT: i32 = -34018;
/// `errSecInteractionNotAllowed` from `Security/SecBase.h`.
pub const ERR_SEC_INTERACTION_NOT_ALLOWED: i32 = -25308;
/// `errSecNotAvailable` from `Security/SecBase.h`.
pub const ERR_SEC_NOT_AVAILABLE: i32 = -25291;
/// `errSecAuthFailed` from `Security/SecBase.h`.
pub const ERR_SEC_AUTH_FAILED: i32 = -25293;
/// `errSecDuplicateItem` from `Security/SecBase.h`.
pub const ERR_SEC_DUPLICATE_ITEM: i32 = -25299;
/// `errSecItemNotFound` from `Security/SecBase.h`.
pub const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CredentialError {
    /// The process is not signed with the data-protection Keychain entitlement.
    MissingEntitlement,
    /// The Keychain is locked or the user denied access.
    InteractionNotAllowed,
    /// No Keychain is available in this session.
    NotAvailable,
    /// The Keychain rejected authentication.
    AuthFailed,
    /// An item already exists where the write path expected none.
    Duplicate,
    /// The requested item does not exist.
    ItemNotFound,
    /// The platform has no approved credential store.
    UnsupportedPlatform,
    /// A key, service, or record field failed validation.
    InvalidArgument(&'static str),
    /// Stored data is malformed or bound to another account.
    InvalidRecord(&'static str),
    /// The stored schema version is newer than this build.
    UnsupportedSchema(u32),
    /// An unexpected `OSStatus`; only the numeric code is retained.
    Keychain(i32),
    /// The record could not be encoded.
    Serialization,
}

impl CredentialError {
    /// True when the environment, not the code, prevents credential storage.
    ///
    /// Onboarding should show the error and stop before starting OAuth; a
    /// blocked store is never treated as "not signed in" and never falls back
    /// to a plaintext file.
    pub fn is_blocked(&self) -> bool {
        matches!(
            self,
            Self::MissingEntitlement
                | Self::InteractionNotAllowed
                | Self::NotAvailable
                | Self::UnsupportedPlatform
        )
    }

    /// True only for the unsigned/unbundled-build entitlement failure.
    pub fn is_missing_entitlement(&self) -> bool {
        matches!(self, Self::MissingEntitlement)
    }

    /// The raw `OSStatus`, when the error came from the system Keychain.
    pub fn status_code(&self) -> Option<i32> {
        match self {
            Self::MissingEntitlement => Some(ERR_SEC_MISSING_ENTITLEMENT),
            Self::InteractionNotAllowed => Some(ERR_SEC_INTERACTION_NOT_ALLOWED),
            Self::NotAvailable => Some(ERR_SEC_NOT_AVAILABLE),
            Self::AuthFailed => Some(ERR_SEC_AUTH_FAILED),
            Self::Duplicate => Some(ERR_SEC_DUPLICATE_ITEM),
            Self::ItemNotFound => Some(ERR_SEC_ITEM_NOT_FOUND),
            Self::Keychain(code) => Some(*code),
            _ => None,
        }
    }
}

impl fmt::Display for CredentialError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingEntitlement => write!(
                f,
                "the signed app lacks its data-protection Keychain entitlement; install and run \
                 the signed .app with a provisioning profile that grants the keychain access \
                 group, or credentials cannot be stored securely (there is no plaintext fallback)"
            ),
            Self::InteractionNotAllowed => write!(
                f,
                "the system Keychain is locked or access was denied; unlock the Mac, allow the \
                 signed app to access the Keychain, and retry"
            ),
            Self::NotAvailable => write!(
                f,
                "the system Keychain is not available in this session; sign in to the Mac and \
                 retry (credentials are never written to a plaintext fallback)"
            ),
            Self::AuthFailed => write!(
                f,
                "the system Keychain rejected authentication; unlock the Mac and retry"
            ),
            Self::Duplicate => write!(
                f,
                "a credential for this account already exists; save is add-or-update, so this \
                 indicates a Keychain race"
            ),
            Self::ItemNotFound => write!(f, "no credential exists for this account"),
            Self::UnsupportedPlatform => write!(
                f,
                "credential storage is not supported on this platform yet; no plaintext fallback \
                 is used"
            ),
            Self::InvalidArgument(message) => write!(f, "invalid credential argument: {message}"),
            Self::InvalidRecord(message) => {
                write!(f, "stored credential record is invalid: {message}")
            }
            Self::UnsupportedSchema(version) => write!(
                f,
                "the stored credential uses schema {version}, which this build does not read; \
                 nothing was modified — use a build that supports that schema (this build writes \
                 schema {}) rather than deleting the credential blindly",
                crate::SCHEMA_VERSION
            ),
            Self::Keychain(code) => write!(
                f,
                "the system Keychain returned error {code}; no credential was stored (there is no \
                 plaintext fallback)"
            ),
            Self::Serialization => write!(
                f,
                "the credential record could not be encoded; nothing was stored"
            ),
        }
    }
}

impl Error for CredentialError {}

#[cfg(target_os = "macos")]
pub(crate) fn from_os_status(status: i32) -> CredentialError {
    match status {
        ERR_SEC_MISSING_ENTITLEMENT => CredentialError::MissingEntitlement,
        ERR_SEC_INTERACTION_NOT_ALLOWED => CredentialError::InteractionNotAllowed,
        ERR_SEC_NOT_AVAILABLE => CredentialError::NotAvailable,
        ERR_SEC_AUTH_FAILED => CredentialError::AuthFailed,
        ERR_SEC_DUPLICATE_ITEM => CredentialError::Duplicate,
        ERR_SEC_ITEM_NOT_FOUND => CredentialError::ItemNotFound,
        other => CredentialError::Keychain(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocked_errors_are_actionable_and_secret_free() {
        for error in [
            CredentialError::MissingEntitlement,
            CredentialError::InteractionNotAllowed,
            CredentialError::NotAvailable,
            CredentialError::UnsupportedPlatform,
        ] {
            assert!(error.is_blocked());
            let message = error.to_string();
            assert!(message.len() > 20);
            assert!(!message.contains("sentinel-token"));
        }
    }

    #[test]
    fn missing_entitlement_is_actionable_and_names_the_signed_build() {
        let error = CredentialError::MissingEntitlement;
        assert!(error.is_missing_entitlement());
        assert!(!CredentialError::NotAvailable.is_missing_entitlement());
        let message = error.to_string();
        assert!(message.contains("signed .app"));
        assert!(message.contains("provisioning profile"));
        assert!(message.contains("keychain access group"));
        assert!(message.contains("no plaintext fallback"));
        assert_eq!(error.status_code(), Some(ERR_SEC_MISSING_ENTITLEMENT));
    }

    #[test]
    fn unsupported_schema_names_the_version_and_preserves_the_record() {
        let message = CredentialError::UnsupportedSchema(2).to_string();
        assert!(message.contains("schema 2"));
        assert!(message.contains("nothing was modified"));
        assert!(message.contains("rather than deleting"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn os_status_mapping_keeps_not_found_distinct_from_unavailable() {
        assert_eq!(
            from_os_status(ERR_SEC_ITEM_NOT_FOUND),
            CredentialError::ItemNotFound
        );
        assert_eq!(
            from_os_status(ERR_SEC_MISSING_ENTITLEMENT),
            CredentialError::MissingEntitlement
        );
        assert_eq!(
            from_os_status(ERR_SEC_NOT_AVAILABLE),
            CredentialError::NotAvailable
        );
        assert_eq!(
            from_os_status(-12345),
            CredentialError::Keychain(-12345),
            "unknown codes keep only the numeric status"
        );
    }

    #[test]
    fn keychain_codes_are_preserved_without_extra_data() {
        let error = CredentialError::Keychain(-12345);
        assert_eq!(error.status_code(), Some(-12345));
        assert!(error.to_string().contains("-12345"));
    }
}
