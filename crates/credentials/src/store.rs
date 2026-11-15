use crate::{CredentialAttributes, CredentialError, CredentialKey, CredentialRecord};

/// The credential storage contract.
///
/// Implementations must never fall back to a plaintext file. `save` is
/// add-or-update: an existing record for the same provider/account is updated
/// in place. `delete` is idempotent on a missing item.
///
/// `load` returns `Ok(None)` only when the store is reachable and the item
/// genuinely does not exist. An unavailable Keychain, a missing entitlement or
/// any other environment failure is an `Err`; callers must not collapse it
/// into “not signed in”.
pub trait CredentialStore: Send + Sync {
    fn save(&self, record: CredentialRecord) -> Result<(), CredentialError>;
    fn load(&self, key: &CredentialKey) -> Result<Option<CredentialRecord>, CredentialError>;
    fn delete(&self, key: &CredentialKey) -> Result<(), CredentialError>;
    /// Attributes only; the secret data is never returned by `list`.
    ///
    /// The returned identity is enough to group accounts and choose a key for
    /// [`CredentialStore::load`]. Display metadata (email/scopes) requires an
    /// explicit load; no caller may treat list output as proof that a secret
    /// is readable.
    fn list(&self) -> Result<Vec<CredentialAttributes>, CredentialError>;

    /// The onboarding write gate.
    ///
    /// Verifies that this process can persist credentials **before** the OAuth
    /// browser flow stores a real refresh token. The production implementation
    /// writes and deletes a disposable, non-secret probe item; it must leave no
    /// account visible through [`CredentialStore::list`].
    ///
    /// `Ok(())` means a subsequent `save` is permitted by the environment.
    /// `Err(error)` is shown to the user and onboarding stops:
    /// [`CredentialError::is_blocked`] distinguishes environment problems
    /// (missing entitlement, locked/unavailable Keychain, unsupported platform)
    /// from a code defect. There is no plaintext fallback.
    fn probe_write(&self) -> Result<(), CredentialError>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Provider;

    /// Minimal store double: every operation reports the same environment error.
    struct BlockedStore(CredentialError);

    impl CredentialStore for BlockedStore {
        fn save(&self, _record: CredentialRecord) -> Result<(), CredentialError> {
            Err(self.0.clone())
        }

        fn load(&self, _key: &CredentialKey) -> Result<Option<CredentialRecord>, CredentialError> {
            Err(self.0.clone())
        }

        fn delete(&self, _key: &CredentialKey) -> Result<(), CredentialError> {
            Err(self.0.clone())
        }

        fn list(&self) -> Result<Vec<CredentialAttributes>, CredentialError> {
            Err(self.0.clone())
        }

        fn probe_write(&self) -> Result<(), CredentialError> {
            Err(self.0.clone())
        }
    }

    #[test]
    fn the_onboarding_gate_surfaces_a_missing_entitlement() {
        let store = BlockedStore(CredentialError::MissingEntitlement);
        let error = store.probe_write().unwrap_err();
        assert!(error.is_blocked());
        assert!(error.is_missing_entitlement());
        assert!(error.to_string().contains("provisioning profile"));
    }

    #[test]
    fn a_blocked_store_is_not_reported_as_a_missing_account() {
        let store = BlockedStore(CredentialError::MissingEntitlement);
        let key = CredentialKey::new(Provider::Google, "acct-1").unwrap();
        assert_eq!(
            store.load(&key).unwrap_err(),
            CredentialError::MissingEntitlement,
            "an environment failure must never become Ok(None)"
        );
    }
}
