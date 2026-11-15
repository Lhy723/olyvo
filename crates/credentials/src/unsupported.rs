use crate::{
    CredentialAttributes, CredentialError, CredentialKey, CredentialRecord, CredentialStore,
    KeychainItemAttributes,
};

/// Non-macOS placeholder. There is no temporary plaintext store.
#[derive(Debug, Clone)]
pub struct KeychainStore {
    service: String,
}

impl KeychainStore {
    pub const DEFAULT_SERVICE: &'static str = crate::DEFAULT_SERVICE;

    pub fn new() -> Self {
        Self::with_service(Self::DEFAULT_SERVICE)
    }

    pub fn with_service(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
        }
    }

    pub fn service(&self) -> &str {
        &self.service
    }

    pub fn inspect(&self, _key: &CredentialKey) -> Result<KeychainItemAttributes, CredentialError> {
        Err(CredentialError::UnsupportedPlatform)
    }
}

impl Default for KeychainStore {
    fn default() -> Self {
        Self::new()
    }
}

impl CredentialStore for KeychainStore {
    fn save(&self, _record: CredentialRecord) -> Result<(), CredentialError> {
        Err(CredentialError::UnsupportedPlatform)
    }

    fn load(&self, _key: &CredentialKey) -> Result<Option<CredentialRecord>, CredentialError> {
        Err(CredentialError::UnsupportedPlatform)
    }

    fn delete(&self, _key: &CredentialKey) -> Result<(), CredentialError> {
        Err(CredentialError::UnsupportedPlatform)
    }

    fn list(&self) -> Result<Vec<CredentialAttributes>, CredentialError> {
        Err(CredentialError::UnsupportedPlatform)
    }

    fn probe_write(&self) -> Result<(), CredentialError> {
        Err(CredentialError::UnsupportedPlatform)
    }
}
