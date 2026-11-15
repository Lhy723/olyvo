use crate::{CredentialAttributes, CredentialError, CredentialKey, CredentialRecord};

/// The credential storage contract.
///
/// Implementations must never fall back to a plaintext file. `save` is
/// add-or-update: an existing record for the same provider/account is updated
/// in place. `delete` is idempotent on a missing item.
pub trait CredentialStore: Send + Sync {
    fn save(&self, record: CredentialRecord) -> Result<(), CredentialError>;
    fn load(&self, key: &CredentialKey) -> Result<Option<CredentialRecord>, CredentialError>;
    fn delete(&self, key: &CredentialKey) -> Result<(), CredentialError>;
    /// Attributes only; the secret data is never returned by `list`.
    fn list(&self) -> Result<Vec<CredentialAttributes>, CredentialError>;
}
