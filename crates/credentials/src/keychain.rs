use std::{
    ffi::c_void,
    ptr,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use core_foundation::{
    array::CFArray,
    base::{CFType, CFTypeRef, TCFType, ToVoid},
    boolean::CFBoolean,
    data::CFData,
    dictionary::{CFDictionary, CFMutableDictionary},
    string::{CFString, CFStringRef},
};
use security_framework_sys::{
    access_control::kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly,
    base::{errSecDuplicateItem, errSecItemNotFound, errSecSuccess},
    item::{
        kSecAttrAccessGroup, kSecAttrAccount, kSecAttrService, kSecAttrSynchronizable, kSecClass,
        kSecClassGenericPassword, kSecMatchLimit, kSecMatchLimitAll, kSecReturnAttributes,
        kSecReturnData, kSecUseDataProtectionKeychain, kSecValueData,
    },
    keychain_item::{SecItemAdd, SecItemCopyMatching, SecItemDelete, SecItemUpdate},
};
use zeroize::Zeroizing;

use crate::{
    Accessible, CredentialAttributes, CredentialError, CredentialKey, CredentialRecord,
    CredentialStore, KeychainItemAttributes, Provider, error::from_os_status,
};

type SecurityDict = CFMutableDictionary<*const c_void, *const c_void>;
type SecurityReadDict = CFDictionary<*const c_void, *const c_void>;

// These two documented Security.framework keys are not re-exported by the
// security-framework-sys version pinned here, so bind them directly.
#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    static kSecAttrAccessible: CFStringRef;
    static kSecMatchLimitOne: CFStringRef;
}

/// The write probe lives under a separate service so a crash between add and
/// delete can never surface as a fake account in [`CredentialStore::list`].
const PROBE_SERVICE_SUFFIX: &str = ".write-probe";
const PROBE_VALUE: &[u8] = b"olyvo-credentials-write-probe";
static PROBE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// macOS data-protection Keychain store.
///
/// Every query sets `kSecUseDataProtectionKeychain=true`; values are written
/// with `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`, are not
/// synchronizable, and never set `kSecAttrAccessGroup` (the default group).
#[derive(Debug, Clone)]
pub struct KeychainStore {
    service: String,
}

impl KeychainStore {
    pub const DEFAULT_SERVICE: &'static str = crate::DEFAULT_SERVICE;

    pub fn new() -> Self {
        Self::with_service(Self::DEFAULT_SERVICE)
    }

    /// A test/spike override. Production code uses `new()`.
    pub fn with_service(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
        }
    }

    pub fn service(&self) -> &str {
        &self.service
    }

    /// Reads only the item attributes (never the secret) for the signed spike.
    pub fn inspect(&self, key: &CredentialKey) -> Result<KeychainItemAttributes, CredentialError> {
        let mut query = self.identity_query(key)?;
        add_bool(&mut query, unsafe { kSecReturnAttributes }, true);
        add_sys(&mut query, unsafe { kSecMatchLimit }, unsafe {
            kSecMatchLimitOne
        });

        let mut result: CFTypeRef = ptr::null();
        let status = unsafe { SecItemCopyMatching(query.as_concrete_TypeRef(), &mut result) };
        if status != errSecSuccess {
            return Err(from_os_status(status));
        }
        if result.is_null() {
            return Err(CredentialError::InvalidRecord(
                "the Keychain returned no attributes",
            ));
        }
        let value = unsafe { CFType::wrap_under_create_rule(result) };
        let dict = value
            .downcast::<SecurityReadDict>()
            .ok_or(CredentialError::InvalidRecord(
                "the Keychain returned a non-dictionary attribute set",
            ))?;
        self.parse_item_attributes(&dict)
    }

    fn validate_service(service: &str) -> Result<(), CredentialError> {
        if service.is_empty() || service.chars().any(char::is_control) {
            return Err(CredentialError::InvalidArgument(
                "Keychain service name must be non-empty and contain no control characters",
            ));
        }
        Ok(())
    }

    fn identity_query(&self, key: &CredentialKey) -> Result<SecurityDict, CredentialError> {
        Self::validate_service(&self.service)?;
        let mut query = new_dict();
        add_sys(&mut query, unsafe { kSecClass }, unsafe {
            kSecClassGenericPassword
        });
        add_str(&mut query, unsafe { kSecAttrService }, &self.service);
        add_str(&mut query, unsafe { kSecAttrAccount }, &key.account());
        add_bool(&mut query, unsafe { kSecUseDataProtectionKeychain }, true);
        Ok(query)
    }

    /// Attributes-only list query. `kSecReturnData` is deliberately absent:
    /// listing must never ask the Keychain for the refresh token.
    fn list_query(&self) -> Result<SecurityDict, CredentialError> {
        Self::validate_service(&self.service)?;
        let mut query = new_dict();
        add_sys(&mut query, unsafe { kSecClass }, unsafe {
            kSecClassGenericPassword
        });
        add_str(&mut query, unsafe { kSecAttrService }, &self.service);
        add_bool(&mut query, unsafe { kSecUseDataProtectionKeychain }, true);
        add_bool(&mut query, unsafe { kSecReturnAttributes }, true);
        add_sys(&mut query, unsafe { kSecMatchLimit }, unsafe {
            kSecMatchLimitAll
        });
        Ok(query)
    }

    fn probe_store(&self) -> Result<Self, CredentialError> {
        Self::validate_service(&self.service)?;
        let service = format!("{}{}", self.service, PROBE_SERVICE_SUFFIX);
        Self::validate_service(&service)?;
        Ok(Self { service })
    }

    fn probe_key() -> Result<CredentialKey, CredentialError> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        let counter = PROBE_COUNTER.fetch_add(1, Ordering::Relaxed);
        // The provider is irrelevant: the probe item lives in a service that
        // list never queries. The account id only has to be unique/valid.
        CredentialKey::new(
            Provider::Google,
            format!("probe-{}-{nanos}-{counter}", std::process::id()),
        )
    }

    fn add_dictionary(
        &self,
        key: &CredentialKey,
        value: &[u8],
    ) -> Result<SecurityDict, CredentialError> {
        let mut dict = self.identity_query(key)?;
        add_data(&mut dict, unsafe { kSecValueData }, value);
        add_sys(&mut dict, unsafe { kSecAttrAccessible }, unsafe {
            kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        });
        add_bool(&mut dict, unsafe { kSecAttrSynchronizable }, false);
        Ok(dict)
    }

    fn update_dictionary(&self, value: &[u8]) -> SecurityDict {
        // Only the secret value changes on update. The accessibility and
        // non-synchronizable attributes are fixed by the add path and are
        // re-inspected by the spike after a duplicate save.
        let mut dict = new_dict();
        add_data(&mut dict, unsafe { kSecValueData }, value);
        dict
    }

    fn parse_item_attributes(
        &self,
        dict: &SecurityReadDict,
    ) -> Result<KeychainItemAttributes, CredentialError> {
        let service = string_attr(dict, unsafe { kSecAttrService }).ok_or(
            CredentialError::InvalidRecord("the Keychain item has no service attribute"),
        )?;
        let account = string_attr(dict, unsafe { kSecAttrAccount }).ok_or(
            CredentialError::InvalidRecord("the Keychain item has no account attribute"),
        )?;
        let accessible = match string_attr(dict, unsafe { kSecAttrAccessible }) {
            Some(value) => {
                let expected = unsafe {
                    CFString::wrap_under_get_rule(kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly)
                };
                if CFString::new(&value) == expected {
                    Accessible::AfterFirstUnlockThisDeviceOnly
                } else {
                    Accessible::Other(value)
                }
            }
            None => Accessible::Missing,
        };
        Ok(KeychainItemAttributes {
            service,
            account,
            accessible,
            synchronizable: bool_attr(dict, unsafe { kSecAttrSynchronizable }).unwrap_or(false),
            access_group: string_attr(dict, unsafe { kSecAttrAccessGroup }),
        })
    }
}

impl Default for KeychainStore {
    fn default() -> Self {
        Self::new()
    }
}

impl CredentialStore for KeychainStore {
    fn save(&self, record: CredentialRecord) -> Result<(), CredentialError> {
        let key = record.key().clone();
        let value = record.to_json()?;

        let query = self.identity_query(&key)?;
        let update = self.update_dictionary(&value);
        let status =
            unsafe { SecItemUpdate(query.as_concrete_TypeRef(), update.as_concrete_TypeRef()) };
        if status == errSecSuccess {
            return Ok(());
        }
        if status != errSecItemNotFound {
            return Err(from_os_status(status));
        }

        let add = self.add_dictionary(&key, &value)?;
        let add_status = unsafe { SecItemAdd(add.as_concrete_TypeRef(), ptr::null_mut()) };
        if add_status == errSecSuccess {
            return Ok(());
        }
        if add_status != errSecDuplicateItem {
            return Err(from_os_status(add_status));
        }

        // The item appeared between update and add; retry update once.
        let query = self.identity_query(&key)?;
        let update = self.update_dictionary(&value);
        let retry =
            unsafe { SecItemUpdate(query.as_concrete_TypeRef(), update.as_concrete_TypeRef()) };
        if retry == errSecSuccess {
            Ok(())
        } else {
            Err(from_os_status(retry))
        }
    }

    fn load(&self, key: &CredentialKey) -> Result<Option<CredentialRecord>, CredentialError> {
        let mut query = self.identity_query(key)?;
        add_bool(&mut query, unsafe { kSecReturnData }, true);
        add_sys(&mut query, unsafe { kSecMatchLimit }, unsafe {
            kSecMatchLimitOne
        });

        let mut result: CFTypeRef = ptr::null();
        let status = unsafe { SecItemCopyMatching(query.as_concrete_TypeRef(), &mut result) };
        match classify_load_status(status)? {
            LoadStatus::NotFound => return Ok(None),
            LoadStatus::Found => {}
        }
        if result.is_null() {
            return Err(CredentialError::InvalidRecord(
                "the Keychain returned no credential data",
            ));
        }

        let value = unsafe { CFType::wrap_under_create_rule(result) };
        let data = value
            .downcast::<CFData>()
            .ok_or(CredentialError::InvalidRecord(
                "the Keychain returned a non-data credential",
            ))?;
        let bytes = Zeroizing::new(data.bytes().to_vec());
        CredentialRecord::from_json(bytes.as_slice(), key).map(Some)
    }

    fn delete(&self, key: &CredentialKey) -> Result<(), CredentialError> {
        let query = self.identity_query(key)?;
        let status = unsafe { SecItemDelete(query.as_concrete_TypeRef()) };
        if status == errSecSuccess || status == errSecItemNotFound {
            Ok(())
        } else {
            Err(from_os_status(status))
        }
    }

    fn list(&self) -> Result<Vec<CredentialAttributes>, CredentialError> {
        let query = self.list_query()?;

        let mut result: CFTypeRef = ptr::null();
        let status = unsafe { SecItemCopyMatching(query.as_concrete_TypeRef(), &mut result) };
        if status == errSecItemNotFound {
            return Ok(Vec::new());
        }
        if status != errSecSuccess {
            return Err(from_os_status(status));
        }
        if result.is_null() {
            return Ok(Vec::new());
        }

        let value = unsafe { CFType::wrap_under_create_rule(result) };
        let array =
            value
                .downcast::<CFArray<*const c_void>>()
                .ok_or(CredentialError::InvalidRecord(
                    "the Keychain returned an unexpected list payload",
                ))?;
        let mut items = Vec::with_capacity(array.len().max(0) as usize);
        for item in array.iter() {
            let item = unsafe { CFType::wrap_under_get_rule(*item as CFTypeRef) };
            let dict =
                item.downcast::<SecurityReadDict>()
                    .ok_or(CredentialError::InvalidRecord(
                        "the Keychain returned a non-dictionary item",
                    ))?;
            let attributes = self.parse_item_attributes(&dict)?;
            if attributes.service != self.service {
                return Err(CredentialError::InvalidRecord(
                    "a credential item has an unexpected service attribute",
                ));
            }
            items.push(CredentialAttributes {
                key: key_from_account(&attributes.account)?,
                service: attributes.service,
            });
        }
        items.sort_by(|left, right| left.key.cmp(&right.key));
        Ok(items)
    }

    fn probe_write(&self) -> Result<(), CredentialError> {
        // Add and delete a disposable, non-secret item so onboarding learns
        // whether this process may persist credentials before the browser
        // flow starts. The probe uses a separate service and a unique account,
        // so it can never be listed as a managed account.
        let store = self.probe_store()?;
        let key = Self::probe_key()?;

        let add = store.add_dictionary(&key, PROBE_VALUE)?;
        let add_status = unsafe { SecItemAdd(add.as_concrete_TypeRef(), ptr::null_mut()) };
        if add_status != errSecSuccess {
            return Err(from_os_status(add_status));
        }

        let delete = store.identity_query(&key)?;
        let delete_status = unsafe { SecItemDelete(delete.as_concrete_TypeRef()) };
        if delete_status == errSecSuccess || delete_status == errSecItemNotFound {
            Ok(())
        } else {
            Err(from_os_status(delete_status))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoadStatus {
    Found,
    NotFound,
}

/// Maps a `SecItemCopyMatching` status for a single account.
///
/// Only `errSecItemNotFound` means “no entry”. A missing entitlement, locked
/// Keychain or unavailable store stays an error so a caller can never report
/// a blocked environment as a signed-out account.
fn classify_load_status(status: i32) -> Result<LoadStatus, CredentialError> {
    if status == errSecSuccess {
        Ok(LoadStatus::Found)
    } else if status == errSecItemNotFound {
        Ok(LoadStatus::NotFound)
    } else {
        Err(from_os_status(status))
    }
}

fn new_dict() -> SecurityDict {
    CFMutableDictionary::from_CFType_pairs(&[])
}

fn add_sys(dict: &mut SecurityDict, key: CFStringRef, value: CFStringRef) {
    dict.add(&key.to_void(), &value.to_void());
}

fn add_str(dict: &mut SecurityDict, key: CFStringRef, value: &str) {
    let value = CFString::new(value);
    dict.add(&key.to_void(), &value.to_void());
}

fn add_bool(dict: &mut SecurityDict, key: CFStringRef, value: bool) {
    dict.add(&key.to_void(), &CFBoolean::from(value).to_void());
}

fn add_data(dict: &mut SecurityDict, key: CFStringRef, value: &[u8]) {
    let value = CFData::from_buffer(value);
    dict.add(&key.to_void(), &value.to_void());
}

fn string_attr(dict: &SecurityReadDict, key: CFStringRef) -> Option<String> {
    let value = *dict.find(key.to_void())?;
    let value = unsafe { CFType::wrap_under_get_rule(value as CFTypeRef) };
    value.downcast::<CFString>().map(|value| value.to_string())
}

fn bool_attr(dict: &SecurityReadDict, key: CFStringRef) -> Option<bool> {
    let value = *dict.find(key.to_void())?;
    let value = unsafe { CFType::wrap_under_get_rule(value as CFTypeRef) };
    value.downcast::<CFBoolean>().map(bool::from)
}

fn key_from_account(account: &str) -> Result<CredentialKey, CredentialError> {
    let (provider, account_id) = account
        .split_once(':')
        .ok_or(CredentialError::InvalidRecord(
            "a credential item has an unexpected account attribute",
        ))?;
    let provider = Provider::parse(provider).ok_or(CredentialError::InvalidRecord(
        "a credential item has an unexpected account attribute",
    ))?;
    CredentialKey::new(provider, account_id).map_err(|_| {
        CredentialError::InvalidRecord("a credential item has an unexpected account attribute")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DEFAULT_SERVICE, SecretString};

    const SENTINEL: &str = "sentinel-keychain-token-7b3e";

    fn key() -> CredentialKey {
        CredentialKey::new(Provider::Google, "acct-inspect").unwrap()
    }

    fn record(key: CredentialKey, sentinel: &str) -> CredentialRecord {
        CredentialRecord::new(
            key,
            "spike@example.invalid",
            SecretString::from_static(sentinel),
            vec!["drive.readonly".to_owned()],
            "public-client",
        )
        .unwrap()
    }

    fn unique_suffix() -> String {
        format!(
            "{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        )
    }

    #[test]
    fn add_dictionary_has_the_required_security_attributes() {
        let store = KeychainStore::with_service("com.olyvo.credentials.test");
        let key = key();
        let dict = store.add_dictionary(&key, b"value").unwrap();
        let read = unsafe { SecurityReadDict::wrap_under_get_rule(dict.as_concrete_TypeRef()) };

        assert_eq!(
            string_attr(&read, unsafe { kSecAttrService }).as_deref(),
            Some("com.olyvo.credentials.test")
        );
        assert_eq!(
            string_attr(&read, unsafe { kSecAttrAccount }).as_deref(),
            Some("google:acct-inspect")
        );
        assert_eq!(
            bool_attr(&read, unsafe { kSecUseDataProtectionKeychain }),
            Some(true)
        );
        assert_eq!(
            bool_attr(&read, unsafe { kSecAttrSynchronizable }),
            Some(false)
        );
        assert_eq!(
            bool_attr(&read, unsafe { kSecReturnData }),
            None,
            "the add path must not request data"
        );

        let class = string_attr(&read, unsafe { kSecClass }).unwrap();
        assert_eq!(CFString::new(&class), unsafe {
            CFString::wrap_under_get_rule(kSecClassGenericPassword)
        });
        let accessible = string_attr(&read, unsafe { kSecAttrAccessible }).unwrap();
        assert_eq!(CFString::new(&accessible), unsafe {
            CFString::wrap_under_get_rule(kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly)
        });
        assert!(
            read.find(unsafe { kSecAttrAccessGroup }.to_void())
                .is_none(),
            "the default access group must not be replaced"
        );

        let value_ptr = *read.find(unsafe { kSecValueData }.to_void()).unwrap();
        let value = unsafe { CFType::wrap_under_get_rule(value_ptr as CFTypeRef) };
        let value = value.downcast::<CFData>().unwrap();
        assert_eq!(value.bytes(), b"value");
    }

    #[test]
    fn service_name_is_validated_before_any_keychain_call() {
        let store = KeychainStore::with_service("");
        for error in [
            store.load(&key()).unwrap_err(),
            store.list().unwrap_err(),
            store.probe_write().unwrap_err(),
        ] {
            assert!(matches!(error, CredentialError::InvalidArgument(_)));
        }
    }

    #[test]
    fn list_query_requests_attributes_but_never_the_secret() {
        let store = KeychainStore::with_service(DEFAULT_SERVICE);
        let query = store.list_query().unwrap();
        let read = unsafe { SecurityReadDict::wrap_under_get_rule(query.as_concrete_TypeRef()) };

        assert_eq!(
            string_attr(&read, unsafe { kSecAttrService }).as_deref(),
            Some(DEFAULT_SERVICE)
        );
        assert_eq!(
            bool_attr(&read, unsafe { kSecReturnAttributes }),
            Some(true)
        );
        assert_eq!(
            bool_attr(&read, unsafe { kSecReturnData }),
            None,
            "list must never request the refresh-token data"
        );
        assert_eq!(
            bool_attr(&read, unsafe { kSecUseDataProtectionKeychain }),
            Some(true)
        );

        let class = string_attr(&read, unsafe { kSecClass }).unwrap();
        assert_eq!(CFString::new(&class), unsafe {
            CFString::wrap_under_get_rule(kSecClassGenericPassword)
        });
        let limit = string_attr(&read, unsafe { kSecMatchLimit }).unwrap();
        let expected_limit = unsafe { CFString::wrap_under_get_rule(kSecMatchLimitAll) };
        assert_eq!(limit, expected_limit.to_string());
        assert!(
            read.find(unsafe { kSecAttrAccount }.to_void()).is_none(),
            "list must not narrow to one account"
        );
    }

    #[test]
    fn load_status_distinguishes_missing_from_entitlement_failures() {
        assert_eq!(
            classify_load_status(errSecSuccess).unwrap(),
            LoadStatus::Found
        );
        assert_eq!(
            classify_load_status(errSecItemNotFound).unwrap(),
            LoadStatus::NotFound
        );
        for (status, expected) in [
            (
                crate::error::ERR_SEC_MISSING_ENTITLEMENT,
                CredentialError::MissingEntitlement,
            ),
            (
                crate::error::ERR_SEC_NOT_AVAILABLE,
                CredentialError::NotAvailable,
            ),
            (
                crate::error::ERR_SEC_INTERACTION_NOT_ALLOWED,
                CredentialError::InteractionNotAllowed,
            ),
            (
                crate::error::ERR_SEC_AUTH_FAILED,
                CredentialError::AuthFailed,
            ),
        ] {
            assert_eq!(classify_load_status(status).unwrap_err(), expected);
        }
    }

    #[test]
    fn probe_uses_a_separate_service_and_unique_accounts() {
        let store = KeychainStore::with_service("com.olyvo.credentials.test");
        let probe = store.probe_store().unwrap();
        assert_eq!(
            probe.service(),
            "com.olyvo.credentials.test.write-probe",
            "probe items must never appear in the managed-account service"
        );

        let first = KeychainStore::probe_key().unwrap();
        let second = KeychainStore::probe_key().unwrap();
        assert_ne!(first, second);
        assert!(first.account().starts_with("google:probe-"));
        assert!(!first.account_id().contains(':'));
    }

    #[test]
    fn key_from_account_rejects_items_outside_the_managed_namespace() {
        assert_eq!(
            key_from_account("google:acct-1").unwrap(),
            CredentialKey::new(Provider::Google, "acct-1").unwrap()
        );
        for account in [
            "acct-1",
            "unknown:acct-1",
            "google:",
            "google:a:b",
            "google:a\nb",
        ] {
            assert!(
                matches!(
                    key_from_account(account),
                    Err(CredentialError::InvalidRecord(_))
                ),
                "account {account:?} must be rejected"
            );
        }
    }

    #[test]
    fn live_keychain_is_blocked_with_an_actionable_error_or_roundtrips() {
        let suffix = unique_suffix();
        let service = format!("com.olyvo.credentials.test.{suffix}");
        let store = KeychainStore::with_service(service.clone());
        let key = CredentialKey::new(Provider::Google, format!("acct-{suffix}")).unwrap();

        match store.probe_write() {
            Ok(()) => {}
            Err(error) if error.is_blocked() => {
                let message = error.to_string();
                assert!(!message.contains(SENTINEL));
                if error.is_missing_entitlement() {
                    assert!(message.contains("provisioning profile"));
                    assert_eq!(error.status_code(), Some(-34018));
                }
                match store.load(&key) {
                    Ok(None) => {}
                    Err(load_error) if load_error.is_blocked() => {}
                    other => panic!("unexpected load after a blocked probe: {other:?}"),
                }
                match store.save(record(key.clone(), SENTINEL)) {
                    Err(save_error) if save_error.is_blocked() => {}
                    other => panic!("unexpected save after a blocked probe: {other:?}"),
                }
                match store.delete(&key) {
                    Ok(()) => {}
                    Err(delete_error) if delete_error.is_blocked() => {}
                    other => panic!("unexpected delete after a blocked probe: {other:?}"),
                }
                return;
            }
            Err(error) => panic!("unexpected write-probe error: {error}"),
        }

        assert!(
            store.list().unwrap().is_empty(),
            "the write probe must not create a managed account"
        );
        assert_eq!(
            store.inspect(&key).unwrap_err(),
            CredentialError::ItemNotFound,
            "the test account must not exist before save"
        );

        let cleanup = DeleteOnDrop {
            store: &store,
            key: key.clone(),
        };
        store.save(record(key.clone(), SENTINEL)).unwrap();
        let loaded = store.load(&key).unwrap().unwrap();
        assert_eq!(loaded.refresh_token().expose(), SENTINEL);
        assert!(!format!("{loaded:?}").contains(SENTINEL));

        let attributes = store.inspect(&key).unwrap();
        assert_eq!(attributes.service, service);
        assert_eq!(attributes.account, key.account());
        assert_eq!(
            attributes.accessible,
            Accessible::AfterFirstUnlockThisDeviceOnly
        );
        assert!(!attributes.synchronizable);

        let listed = store.list().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].key, key);
        assert_eq!(listed[0].service, service);
        assert!(
            !format!("{listed:?}").contains(SENTINEL),
            "list attributes must never carry the refresh token"
        );

        let second = CredentialRecord::new(
            key.clone(),
            "spike@example.invalid",
            SecretString::from_static("sentinel-keychain-token-2"),
            vec!["drive.readonly".to_owned()],
            "public-client",
        )
        .unwrap()
        .with_timestamps(loaded.created_at_unix(), loaded.updated_at_unix());
        store.save(second).unwrap();
        let updated = store.load(&key).unwrap().unwrap();
        assert_eq!(
            updated.refresh_token().expose(),
            "sentinel-keychain-token-2"
        );
        let attributes = store.inspect(&key).unwrap();
        assert_eq!(
            attributes.accessible,
            Accessible::AfterFirstUnlockThisDeviceOnly
        );
        assert!(!attributes.synchronizable);
        assert_eq!(store.list().unwrap().len(), 1);

        let second_key =
            CredentialKey::new(Provider::Google, format!("acct-{suffix}-other")).unwrap();
        let second_cleanup = DeleteOnDrop {
            store: &store,
            key: second_key.clone(),
        };
        let other = CredentialRecord::new(
            second_key.clone(),
            "other@example.invalid",
            SecretString::from_static("sentinel-keychain-token-3"),
            vec!["drive.readonly".to_owned()],
            "public-client",
        )
        .unwrap();
        store.save(other).unwrap();
        assert_eq!(
            store
                .load(&second_key)
                .unwrap()
                .unwrap()
                .refresh_token()
                .expose(),
            "sentinel-keychain-token-3"
        );
        assert_eq!(
            store.load(&key).unwrap().unwrap().refresh_token().expose(),
            "sentinel-keychain-token-2"
        );
        assert_eq!(store.list().unwrap().len(), 2);
        store.probe_write().unwrap();
        assert_eq!(
            store.list().unwrap().len(),
            2,
            "a write probe with real accounts present must not change list"
        );

        store.delete(&key).unwrap();
        store.delete(&key).unwrap();
        assert!(store.load(&key).unwrap().is_none());
        assert_eq!(
            store
                .load(&second_key)
                .unwrap()
                .unwrap()
                .refresh_token()
                .expose(),
            "sentinel-keychain-token-3"
        );
        assert_eq!(store.list().unwrap().len(), 1);

        store.delete(&second_key).unwrap();
        store.delete(&second_key).unwrap();
        assert!(store.list().unwrap().is_empty());
        drop(second_cleanup);
        drop(cleanup);
    }

    struct DeleteOnDrop<'a> {
        store: &'a dyn CredentialStore,
        key: CredentialKey,
    }

    impl Drop for DeleteOnDrop<'_> {
        fn drop(&mut self) {
            let _ = self.store.delete(&self.key);
        }
    }

    #[test]
    fn default_service_constant_is_the_documented_contract() {
        assert_eq!(KeychainStore::new().service(), DEFAULT_SERVICE);
        assert_eq!(DEFAULT_SERVICE, "com.olyvo.credentials");
    }
}
