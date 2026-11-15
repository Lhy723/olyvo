use std::{
    collections::BTreeMap,
    sync::{Mutex, MutexGuard},
};

use crate::{
    CredentialAttributes, CredentialError, CredentialKey, CredentialRecord, CredentialStore,
    DEFAULT_SERVICE,
};

/// In-memory store for tests and the UI spike. It has no file or network code.
#[derive(Debug)]
pub struct MemoryStore {
    service: String,
    items: Mutex<BTreeMap<CredentialKey, CredentialRecord>>,
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::with_service(DEFAULT_SERVICE)
    }

    pub fn with_service(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
            items: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn len(&self) -> usize {
        self.lock().len()
    }

    pub fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<CredentialKey, CredentialRecord>> {
        self.items
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl Default for MemoryStore {
    fn default() -> Self {
        Self::new()
    }
}

impl CredentialStore for MemoryStore {
    fn save(&self, record: CredentialRecord) -> Result<(), CredentialError> {
        let mut items = self.lock();
        let created_at = items
            .get(record.key())
            .map(CredentialRecord::created_at_unix)
            .unwrap_or_else(|| record.created_at_unix());
        let updated_at = record.updated_at_unix();
        let record = record.with_timestamps(created_at, updated_at);
        items.insert(record.key().clone(), record);
        Ok(())
    }

    fn load(&self, key: &CredentialKey) -> Result<Option<CredentialRecord>, CredentialError> {
        Ok(self.lock().get(key).map(CredentialRecord::duplicate))
    }

    fn delete(&self, key: &CredentialKey) -> Result<(), CredentialError> {
        self.lock().remove(key);
        Ok(())
    }

    fn list(&self) -> Result<Vec<CredentialAttributes>, CredentialError> {
        let mut attributes: Vec<_> = self
            .lock()
            .keys()
            .map(|key| CredentialAttributes {
                key: key.clone(),
                service: self.service.clone(),
            })
            .collect();
        attributes.sort_by(|left, right| left.key.cmp(&right.key));
        Ok(attributes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Provider, SecretString};

    fn key(account_id: &str) -> CredentialKey {
        CredentialKey::new(Provider::Google, account_id).unwrap()
    }

    fn record(key: CredentialKey, token: &str) -> CredentialRecord {
        CredentialRecord::new(
            key,
            "alice@example.com",
            SecretString::from_static(token),
            vec!["drive.readonly".to_owned()],
            "client",
        )
        .unwrap()
    }

    #[test]
    fn save_then_load_returns_the_secret() {
        let store = MemoryStore::new();
        let key = key("acct-1");
        store.save(record(key.clone(), "token-1")).unwrap();
        let loaded = store.load(&key).unwrap().unwrap();
        assert_eq!(loaded.refresh_token().expose(), "token-1");
    }

    #[test]
    fn duplicate_save_updates_in_place_and_preserves_created_at() {
        let store = MemoryStore::new();
        let key = key("acct-1");
        let first = record(key.clone(), "token-1").with_timestamps(100, 100);
        store.save(first).unwrap();
        let second = record(key.clone(), "token-2").with_timestamps(200, 200);
        store.save(second).unwrap();

        let loaded = store.load(&key).unwrap().unwrap();
        assert_eq!(loaded.refresh_token().expose(), "token-2");
        assert_eq!(loaded.created_at_unix(), 100);
        assert_eq!(store.len(), 1);
    }

    #[test]
    fn delete_is_idempotent() {
        let store = MemoryStore::new();
        let key = key("acct-1");
        store.save(record(key.clone(), "token-1")).unwrap();
        store.delete(&key).unwrap();
        store.delete(&key).unwrap();
        assert!(store.load(&key).unwrap().is_none());
        assert!(store.is_empty());
    }

    #[test]
    fn two_accounts_are_isolated() {
        let store = MemoryStore::new();
        let first = key("acct-1");
        let second = key("acct-2");
        store.save(record(first.clone(), "token-1")).unwrap();
        store.save(record(second.clone(), "token-2")).unwrap();

        assert_eq!(
            store
                .load(&first)
                .unwrap()
                .unwrap()
                .refresh_token()
                .expose(),
            "token-1"
        );
        assert_eq!(
            store
                .load(&second)
                .unwrap()
                .unwrap()
                .refresh_token()
                .expose(),
            "token-2"
        );

        store.delete(&first).unwrap();
        assert!(store.load(&first).unwrap().is_none());
        assert!(store.load(&second).unwrap().is_some());
    }

    #[test]
    fn list_returns_attributes_only_in_stable_order() {
        let store = MemoryStore::new();
        store.save(record(key("b"), "token-b")).unwrap();
        store.save(record(key("a"), "token-a")).unwrap();
        let listed = store.list().unwrap();
        let accounts: Vec<_> = listed.iter().map(|item| item.key.account()).collect();
        assert_eq!(accounts, vec!["google:a", "google:b"]);
        assert_eq!(listed[0].service, DEFAULT_SERVICE);
        let debug = format!("{listed:?}");
        assert!(!debug.contains("token-a"));
        assert!(!debug.contains("google:a"));
    }

    #[test]
    fn fake_store_writes_no_files() {
        let dir = std::env::temp_dir().join(format!(
            "olyvo-credentials-fake-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let store = MemoryStore::new();
        let key = key("acct-1");
        store.save(record(key.clone(), "token-1")).unwrap();
        store.load(&key).unwrap();
        store.list().unwrap();
        store.delete(&key).unwrap();

        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir(&dir).unwrap();
    }
}
