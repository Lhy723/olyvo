use olyvo_credentials::{
    Accessible, CredentialError, CredentialKey, CredentialRecord, CredentialStore, KeychainStore,
    Provider, SecretString,
};
use rand::RngCore;

use crate::report::StepReport;

const SERVICE_PREFIX: &str = "com.olyvo.credentials.spike";
const SCOPE: &str = "drive.readonly";
const CLIENT_ID: &str = "olyvo-spike-public-client";

pub fn run() -> StepReport {
    let suffix = format!("{:016x}", rand::rng().next_u64());
    let service = format!("{SERVICE_PREFIX}.{suffix}");
    let store = KeychainStore::with_service(service.clone());
    let key = match CredentialKey::new(Provider::Google, format!("spike-{suffix}")) {
        Ok(key) => key,
        Err(error) => return StepReport::fail("keychain", error.to_string()),
    };
    let sentinel = format!("spike-refresh-token-{suffix}");
    let record = match CredentialRecord::new(
        key.clone(),
        "spike@example.invalid",
        SecretString::from_static(&sentinel),
        vec![SCOPE.to_owned()],
        CLIENT_ID,
    ) {
        Ok(record) => record,
        Err(error) => return StepReport::fail("keychain", error.to_string()),
    };

    if let Err(error) = store.save(record) {
        let _ = store.delete(&key);
        return failure_report(error);
    }

    let result = verify(&store, &key, &sentinel, &service);
    let _ = store.delete(&key);
    match result {
        Ok(detail) => StepReport::pass("keychain", detail),
        Err(Failure::Blocked(error)) => failure_report(error),
        Err(Failure::Failed(detail)) => StepReport::fail("keychain", detail),
    }
}

fn verify(
    store: &KeychainStore,
    key: &CredentialKey,
    sentinel: &str,
    service: &str,
) -> Result<String, Failure> {
    let loaded = store
        .load(key)?
        .ok_or_else(|| Failure::Failed("the saved credential could not be read back".to_owned()))?;
    if loaded.refresh_token().expose() != sentinel {
        return Err(Failure::Failed(
            "the read-back refresh token did not match the saved value".to_owned(),
        ));
    }
    if format!("{loaded:?}").contains(sentinel) {
        return Err(Failure::Failed(
            "CredentialRecord Debug output leaked the credential value".to_owned(),
        ));
    }

    let attributes = store.inspect(key)?;
    if attributes.service != service {
        return Err(Failure::Failed(
            "the stored Keychain item has the wrong service attribute".to_owned(),
        ));
    }
    if attributes.account != key.account() {
        return Err(Failure::Failed(
            "the stored Keychain item has the wrong account attribute".to_owned(),
        ));
    }
    if attributes.accessible != Accessible::AfterFirstUnlockThisDeviceOnly {
        return Err(Failure::Failed(format!(
            "the stored item accessibility is {:?}, expected AfterFirstUnlockThisDeviceOnly",
            attributes.accessible
        )));
    }
    if attributes.synchronizable {
        return Err(Failure::Failed(
            "the stored item is synchronizable; it must be device-local".to_owned(),
        ));
    }

    let listed = store.list()?;
    if listed.len() != 1 || &listed[0].key != key {
        return Err(Failure::Failed(
            "list-attributes did not return exactly the saved account".to_owned(),
        ));
    }

    let rotated = format!("{sentinel}-rotated");
    let updated = CredentialRecord::new(
        key.clone(),
        "spike@example.invalid",
        SecretString::from_static(&rotated),
        vec![SCOPE.to_owned()],
        CLIENT_ID,
    )?;
    store.save(updated)?;
    let reloaded = store
        .load(key)?
        .ok_or_else(|| Failure::Failed("the updated credential disappeared".to_owned()))?;
    if reloaded.refresh_token().expose() != rotated {
        return Err(Failure::Failed(
            "the duplicate-account save did not update the existing item".to_owned(),
        ));
    }
    if store.list()?.len() != 1 {
        return Err(Failure::Failed(
            "the duplicate-account save created a second item".to_owned(),
        ));
    }
    let attributes_after = store.inspect(key)?;
    if attributes_after.accessible != Accessible::AfterFirstUnlockThisDeviceOnly
        || attributes_after.synchronizable
    {
        return Err(Failure::Failed(
            "the duplicate-account save changed the security attributes".to_owned(),
        ));
    }

    store.delete(key)?;
    store.delete(key)?;
    if store.load(key)?.is_some() {
        return Err(Failure::Failed(
            "the credential still loads after an idempotent delete".to_owned(),
        ));
    }
    if !store.list()?.is_empty() {
        return Err(Failure::Failed(
            "list-attributes still returns the account after delete".to_owned(),
        ));
    }

    Ok(format!(
        "roundtrip ok; accessible=AfterFirstUnlockThisDeviceOnly; synchronizable=false; \
         access_group={}; update=in-place; delete=idempotent",
        if attributes.access_group.is_some() {
            "present (default)"
        } else {
            "absent (default)"
        }
    ))
}

fn failure_report(error: CredentialError) -> StepReport {
    let code = error
        .status_code()
        .map(|code| code.to_string())
        .unwrap_or_else(|| "n/a".to_owned());
    let detail = format!("{error} [OSStatus {code}]");
    if error.is_blocked() {
        StepReport::blocked("keychain", detail)
    } else {
        StepReport::fail("keychain", detail)
    }
}

enum Failure {
    Blocked(CredentialError),
    Failed(String),
}

impl From<CredentialError> for Failure {
    fn from(error: CredentialError) -> Self {
        if error.is_blocked() {
            Self::Blocked(error)
        } else {
            Self::Failed(error.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::Status;

    #[test]
    fn missing_entitlement_is_blocked_and_actionable() {
        let report = failure_report(CredentialError::MissingEntitlement);
        assert_eq!(report.status, Status::Blocked);
        assert!(report.detail.contains("-34018"));
        assert!(report.detail.contains("provisioning profile"));
        assert!(!report.detail.contains("spike-refresh-token-"));
    }

    #[test]
    fn unexpected_keychain_error_is_a_failure() {
        let report = failure_report(CredentialError::Keychain(-25291));
        assert_eq!(report.status, Status::Fail);
        assert!(report.detail.contains("-25291"));
    }

    #[test]
    fn run_never_echoes_the_generated_secret() {
        let report = run();
        assert!(!report.detail.contains("spike-refresh-token-"));
    }
}
