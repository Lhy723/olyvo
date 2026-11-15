use std::{
    fmt,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::{CredentialError, SecretString};

/// Versioned Keychain value schema. Bump only with a migration plan.
///
/// Migration policy:
///
/// - `schema:1` is the initial layout. Future builds must keep reading it (a
///   1→N migration), so existing Keychain entries survive upgrades.
/// - A record whose `schema` is not in [`SUPPORTED_SCHEMA_VERSIONS`] is
///   rejected with [`CredentialError::UnsupportedSchema`] before the rest of
///   the payload is interpreted. A newer version is never guessed at, and an
///   older/unknown version is never migrated implicitly.
/// - Fields are not added, removed or renamed inside a schema version:
///   unknown fields are rejected. A future build that writes schema 1 with an
///   extra field would make that record unreadable here, which is why the
///   version must be bumped and the migration made explicit.
pub const SCHEMA_VERSION: u32 = 1;

/// Schema versions this build can decode. Extend together with an explicit
/// migration from every still-supported older version.
pub const SUPPORTED_SCHEMA_VERSIONS: &[u32] = &[1];

/// Hard bound for a Keychain value. A valid record is at most ~40 KiB before
/// JSON escaping (16 KiB token + 16 KiB scopes + small metadata), so this
/// leaves room for escaping while refusing an unexpectedly huge blob.
const MAX_RECORD_BYTES: usize = 131_072;

const MAX_ACCOUNT_ID_BYTES: usize = 256;
const MAX_EMAIL_BYTES: usize = 320;
const MAX_CLIENT_ID_BYTES: usize = 512;
const MAX_SCOPE_BYTES: usize = 256;
const MAX_SCOPES: usize = 64;
const MAX_REFRESH_TOKEN_BYTES: usize = 16_384;
const MAX_EXTRA_BYTES: usize = 512;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Provider {
    Google,
    OneDrive,
    Dropbox,
}

impl Provider {
    pub const ALL: [Self; 3] = [Self::Google, Self::OneDrive, Self::Dropbox];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Google => "google",
            Self::OneDrive => "onedrive",
            Self::Dropbox => "dropbox",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|provider| provider.as_str() == value)
    }
}

impl fmt::Debug for Provider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Stable account identity. The service is fixed at `com.olyvo.credentials`;
/// the Keychain account attribute is `<provider>:<account_id>`.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CredentialKey {
    provider: Provider,
    account_id: String,
}

impl CredentialKey {
    pub fn new(provider: Provider, account_id: impl Into<String>) -> Result<Self, CredentialError> {
        let account_id = account_id.into();
        if account_id.is_empty()
            || account_id.len() > MAX_ACCOUNT_ID_BYTES
            || account_id.contains(':')
            || account_id.chars().any(char::is_control)
        {
            return Err(CredentialError::InvalidArgument(
                "account id must be non-empty, at most 256 bytes, and contain no ':' or control characters",
            ));
        }
        Ok(Self {
            provider,
            account_id,
        })
    }

    pub fn provider(&self) -> Provider {
        self.provider
    }

    pub fn account_id(&self) -> &str {
        &self.account_id
    }

    /// The Keychain `kSecAttrAccount` value.
    pub fn account(&self) -> String {
        format!("{}:{}", self.provider.as_str(), self.account_id)
    }
}

impl fmt::Debug for CredentialKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CredentialKey")
            .field("provider", &self.provider)
            .field("account_id", &"<redacted>")
            .finish()
    }
}

/// Provider-specific metadata persisted with the refresh token. No access
/// token is ever stored here.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderExtras {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drive_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drive_type: Option<String>,
}

impl fmt::Debug for ProviderExtras {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderExtras")
            .field("drive_id", &self.drive_id.as_ref().map(|_| "<redacted>"))
            .field("drive_type", &self.drive_type)
            .finish()
    }
}

/// Refresh token plus display metadata. Access tokens are intentionally absent.
pub struct CredentialRecord {
    key: CredentialKey,
    email: String,
    refresh_token: SecretString,
    scopes: Vec<String>,
    client_id: String,
    extras: ProviderExtras,
    created_at_unix: u64,
    updated_at_unix: u64,
}

impl CredentialRecord {
    pub fn new(
        key: CredentialKey,
        email: impl Into<String>,
        refresh_token: SecretString,
        scopes: Vec<String>,
        client_id: impl Into<String>,
    ) -> Result<Self, CredentialError> {
        let now = now_unix();
        let record = Self {
            key,
            email: email.into(),
            refresh_token,
            scopes,
            client_id: client_id.into(),
            extras: ProviderExtras::default(),
            created_at_unix: now,
            updated_at_unix: now,
        };
        record.validate()?;
        Ok(record)
    }

    pub fn with_extras(mut self, extras: ProviderExtras) -> Self {
        self.extras = extras;
        self
    }

    pub fn with_timestamps(mut self, created_at_unix: u64, updated_at_unix: u64) -> Self {
        self.created_at_unix = created_at_unix;
        self.updated_at_unix = updated_at_unix;
        self
    }

    pub fn key(&self) -> &CredentialKey {
        &self.key
    }

    pub fn email(&self) -> &str {
        &self.email
    }

    pub fn refresh_token(&self) -> &SecretString {
        &self.refresh_token
    }

    pub fn scopes(&self) -> &[String] {
        &self.scopes
    }

    pub fn client_id(&self) -> &str {
        &self.client_id
    }

    pub fn extras(&self) -> &ProviderExtras {
        &self.extras
    }

    pub fn created_at_unix(&self) -> u64 {
        self.created_at_unix
    }

    pub fn updated_at_unix(&self) -> u64 {
        self.updated_at_unix
    }

    /// Marks the record as modified without touching the creation time.
    pub fn touch(&mut self) {
        self.updated_at_unix = now_unix();
    }

    /// Internal copy for stores that hold records in memory. `SecretString`
    /// itself stays non-cloneable so application code cannot duplicate secrets.
    pub(crate) fn duplicate(&self) -> Self {
        Self {
            key: self.key.clone(),
            email: self.email.clone(),
            refresh_token: SecretString::from_static(self.refresh_token.expose()),
            scopes: self.scopes.clone(),
            client_id: self.client_id.clone(),
            extras: self.extras.clone(),
            created_at_unix: self.created_at_unix,
            updated_at_unix: self.updated_at_unix,
        }
    }

    /// Serializes the versioned Keychain value. The returned buffer is
    /// zeroized on drop and contains the refresh token, so never log it.
    pub fn to_json(&self) -> Result<Zeroizing<Vec<u8>>, CredentialError> {
        #[derive(Serialize)]
        struct RawRecordRef<'a> {
            schema: u32,
            provider: &'a str,
            account_id: &'a str,
            email: &'a str,
            refresh_token: &'a str,
            scopes: &'a [String],
            client_id: &'a str,
            extras: &'a ProviderExtras,
            created_at_unix: u64,
            updated_at_unix: u64,
        }

        let bytes = serde_json::to_vec(&RawRecordRef {
            schema: SCHEMA_VERSION,
            provider: self.key.provider().as_str(),
            account_id: self.key.account_id(),
            email: &self.email,
            refresh_token: self.refresh_token.expose(),
            scopes: &self.scopes,
            client_id: &self.client_id,
            extras: &self.extras,
            created_at_unix: self.created_at_unix,
            updated_at_unix: self.updated_at_unix,
        })
        .map_err(|_| CredentialError::Serialization)?;
        Ok(Zeroizing::new(bytes))
    }

    /// Parses a Keychain value and rejects records bound to another account.
    ///
    /// The schema number is read before the rest of the payload so a record
    /// written by a newer build is reported as `UnsupportedSchema`, even when
    /// its fields no longer match this build's layout. Only the versions in
    /// [`SUPPORTED_SCHEMA_VERSIONS`] are decoded; schema-1 records additionally
    /// reject unknown fields so a stray access token cannot be accepted.
    pub fn from_json(value: &[u8], expected_key: &CredentialKey) -> Result<Self, CredentialError> {
        if value.len() > MAX_RECORD_BYTES {
            return Err(CredentialError::InvalidRecord(
                "credential record exceeds the maximum size",
            ));
        }

        #[derive(Deserialize)]
        struct SchemaProbe {
            schema: u32,
        }

        let probe: SchemaProbe = serde_json::from_slice(value)
            .map_err(|_| CredentialError::InvalidRecord("credential JSON is malformed"))?;
        if !SUPPORTED_SCHEMA_VERSIONS.contains(&probe.schema) {
            return Err(CredentialError::UnsupportedSchema(probe.schema));
        }

        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct RawRecord {
            schema: u32,
            provider: String,
            account_id: String,
            email: String,
            refresh_token: String,
            scopes: Vec<String>,
            client_id: String,
            #[serde(default)]
            extras: ProviderExtras,
            created_at_unix: u64,
            updated_at_unix: u64,
        }

        let raw: RawRecord = serde_json::from_slice(value)
            .map_err(|_| CredentialError::InvalidRecord("credential JSON is malformed"))?;
        // Defense in depth: `RawRecord` describes the schema-1 layout. A build
        // that adds another supported version must add its decoder here.
        if raw.schema != SCHEMA_VERSION {
            return Err(CredentialError::UnsupportedSchema(raw.schema));
        }

        let provider = Provider::parse(&raw.provider)
            .ok_or(CredentialError::InvalidRecord("unknown provider"))?;
        let key = CredentialKey::new(provider, raw.account_id)
            .map_err(|_| CredentialError::InvalidRecord("invalid account id"))?;
        if &key != expected_key {
            return Err(CredentialError::InvalidRecord(
                "credential does not match the requested account",
            ));
        }

        let record = Self {
            key,
            email: raw.email,
            refresh_token: SecretString::new(raw.refresh_token),
            scopes: raw.scopes,
            client_id: raw.client_id,
            extras: raw.extras,
            created_at_unix: raw.created_at_unix,
            updated_at_unix: raw.updated_at_unix,
        };
        record.validate()?;
        Ok(record)
    }

    fn validate(&self) -> Result<(), CredentialError> {
        validate_text("email", &self.email, MAX_EMAIL_BYTES)?;
        validate_text("client id", &self.client_id, MAX_CLIENT_ID_BYTES)?;
        if self.refresh_token.is_empty() || self.refresh_token.len() > MAX_REFRESH_TOKEN_BYTES {
            return Err(CredentialError::InvalidArgument(
                "refresh token must be non-empty and at most 16384 bytes",
            ));
        }
        if self.scopes.len() > MAX_SCOPES {
            return Err(CredentialError::InvalidArgument(
                "at most 64 scopes may be stored",
            ));
        }
        for scope in &self.scopes {
            validate_text("scope", scope, MAX_SCOPE_BYTES)?;
        }
        if let Some(drive_id) = &self.extras.drive_id {
            validate_text("drive id", drive_id, MAX_EXTRA_BYTES)?;
        }
        if let Some(drive_type) = &self.extras.drive_type {
            validate_text("drive type", drive_type, MAX_EXTRA_BYTES)?;
        }
        Ok(())
    }
}

impl fmt::Debug for CredentialRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CredentialRecord")
            .field("provider", &self.key.provider())
            .field("account", &"<redacted>")
            .field("email", &"<redacted>")
            .field("refresh_token", &"<redacted>")
            .field("scope_count", &self.scopes.len())
            .field("client_id", &"<redacted>")
            .field("created_at_unix", &self.created_at_unix)
            .field("updated_at_unix", &self.updated_at_unix)
            .finish_non_exhaustive()
    }
}

/// Account identity returned by `list`; never includes secret data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialAttributes {
    pub key: CredentialKey,
    pub service: String,
}

/// Security attributes of one stored Keychain item, for the signed spike.
#[derive(Clone, PartialEq, Eq)]
pub struct KeychainItemAttributes {
    pub service: String,
    pub account: String,
    pub accessible: Accessible,
    pub synchronizable: bool,
    pub access_group: Option<String>,
}

impl fmt::Debug for KeychainItemAttributes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeychainItemAttributes")
            .field("service", &self.service)
            .field("account", &"<redacted>")
            .field("accessible", &self.accessible)
            .field("synchronizable", &self.synchronizable)
            .field(
                "access_group",
                &self.access_group.as_ref().map(|_| "<present>"),
            )
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Accessible {
    AfterFirstUnlockThisDeviceOnly,
    Other(String),
    Missing,
}

fn validate_text(
    field: &'static str,
    value: &str,
    max_bytes: usize,
) -> Result<(), CredentialError> {
    if value.is_empty() || value.len() > max_bytes || value.chars().any(char::is_control) {
        return Err(CredentialError::InvalidArgument(match field {
            "email" => {
                "email must be non-empty, at most 320 bytes, and contain no control characters"
            }
            "client id" => {
                "client id must be non-empty, at most 512 bytes, and contain no control characters"
            }
            "scope" => {
                "a scope must be non-empty, at most 256 bytes, and contain no control characters"
            }
            "drive id" => {
                "drive id must be non-empty, at most 512 bytes, and contain no control characters"
            }
            "drive type" => {
                "drive type must be non-empty, at most 512 bytes, and contain no control characters"
            }
            _ => "a credential field is invalid",
        }));
    }
    Ok(())
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SENTINEL: &str = "sentinel-refresh-token-4c1d";

    fn key(provider: Provider, account_id: &str) -> CredentialKey {
        CredentialKey::new(provider, account_id).unwrap()
    }

    fn record(key: CredentialKey) -> CredentialRecord {
        CredentialRecord::new(
            key,
            "alice@example.com",
            SecretString::from_static(SENTINEL),
            vec!["drive.readonly".to_owned()],
            "public-client-id",
        )
        .unwrap()
    }

    #[test]
    fn json_is_versioned_and_roundtrips_the_secret() {
        let key = key(Provider::Google, "acct-1");
        let original = record(key.clone());
        let json = original.to_json().unwrap();

        let value: serde_json::Value = serde_json::from_slice(&json).unwrap();
        assert_eq!(value["schema"], SCHEMA_VERSION);
        assert_eq!(value["refresh_token"], SENTINEL);
        assert!(
            value.get("access_token").is_none(),
            "access tokens must never be persisted"
        );

        let parsed = CredentialRecord::from_json(&json, &key).unwrap();
        assert_eq!(parsed.refresh_token().expose(), SENTINEL);
        assert_eq!(parsed.key(), &key);
        assert_eq!(parsed.email(), "alice@example.com");
        assert_eq!(parsed.created_at_unix(), original.created_at_unix());
    }

    #[test]
    fn debug_and_display_redact_every_identity_field() {
        let record = record(key(Provider::Google, "acct-sentinel-id"));
        let debug = format!("{record:?}");
        assert!(!debug.contains(SENTINEL));
        assert!(!debug.contains("alice@example.com"));
        assert!(!debug.contains("acct-sentinel-id"));
        assert!(debug.contains("<redacted>"));
        assert_eq!(format!("{}", record.refresh_token()), "<redacted>");
    }

    #[test]
    fn parsing_rejects_a_record_bound_to_another_account() {
        let json = record(key(Provider::Google, "acct-1")).to_json().unwrap();
        let other = key(Provider::Dropbox, "acct-1");
        assert_eq!(
            CredentialRecord::from_json(&json, &other).unwrap_err(),
            CredentialError::InvalidRecord("credential does not match the requested account")
        );
    }

    #[test]
    fn schema_policy_reads_only_the_registered_versions() {
        assert!(SUPPORTED_SCHEMA_VERSIONS.contains(&SCHEMA_VERSION));
        assert_eq!(SUPPORTED_SCHEMA_VERSIONS, &[1]);

        let key = key(Provider::Google, "acct-1");
        let bytes = record(key.clone()).to_json().unwrap();
        assert!(CredentialRecord::from_json(&bytes, &key).is_ok());

        let mut newer: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        newer["schema"] = serde_json::json!(2);
        // A future layout may drop fields this build knows and add ones it
        // does not. The schema must still be reported before the payload is
        // interpreted, rather than surfacing as "malformed".
        newer.as_object_mut().unwrap().remove("scopes");
        newer["future_field"] = serde_json::json!("not understood by this build");
        let newer = serde_json::to_vec(&newer).unwrap();
        assert_eq!(
            CredentialRecord::from_json(&newer, &key).unwrap_err(),
            CredentialError::UnsupportedSchema(2)
        );

        let mut older: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        older["schema"] = serde_json::json!(0);
        let older = serde_json::to_vec(&older).unwrap();
        assert_eq!(
            CredentialRecord::from_json(&older, &key).unwrap_err(),
            CredentialError::UnsupportedSchema(0)
        );
    }

    #[test]
    fn schema_one_unknown_fields_are_rejected_until_an_explicit_migration() {
        let mut value: serde_json::Value =
            serde_json::from_slice(&record(key(Provider::Google, "acct-1")).to_json().unwrap())
                .unwrap();
        value["access_token"] = serde_json::json!("must-never-be-stored");
        let bytes = serde_json::to_vec(&value).unwrap();
        assert_eq!(
            CredentialRecord::from_json(&bytes, &key(Provider::Google, "acct-1")).unwrap_err(),
            CredentialError::InvalidRecord("credential JSON is malformed")
        );
    }

    #[test]
    fn an_oversized_record_is_rejected_before_parsing() {
        let key = key(Provider::Google, "acct-1");
        let bytes = vec![b' '; MAX_RECORD_BYTES + 1];
        assert_eq!(
            CredentialRecord::from_json(&bytes, &key).unwrap_err(),
            CredentialError::InvalidRecord("credential record exceeds the maximum size")
        );
    }

    #[test]
    fn key_debug_redacts_the_account_id() {
        let key = key(Provider::Google, "acct-sentinel-id");
        let debug = format!("{key:?}");
        assert!(!debug.contains("acct-sentinel-id"));
        assert!(debug.contains("google"));
        assert!(debug.contains("<redacted>"));
    }

    #[test]
    fn provider_extras_debug_redacts_the_drive_id() {
        let extras = ProviderExtras {
            drive_id: Some("sentinel-drive-id".to_owned()),
            drive_type: Some("personal".to_owned()),
        };
        let debug = format!("{extras:?}");
        assert!(!debug.contains("sentinel-drive-id"));
        assert!(debug.contains("personal"));
    }

    #[test]
    fn empty_refresh_token_is_rejected() {
        let result = CredentialRecord::new(
            key(Provider::Google, "acct-1"),
            "alice@example.com",
            SecretString::new(String::new()),
            vec!["drive.readonly".to_owned()],
            "client",
        );
        assert!(matches!(result, Err(CredentialError::InvalidArgument(_))));
    }

    #[test]
    fn key_rejects_ambiguous_or_empty_account_ids() {
        assert!(CredentialKey::new(Provider::Google, "").is_err());
        assert!(CredentialKey::new(Provider::Google, "a:b").is_err());
        assert!(CredentialKey::new(Provider::Google, "a\nb").is_err());
        assert_eq!(
            key(Provider::OneDrive, "drive-1").account(),
            "onedrive:drive-1"
        );
    }

    #[test]
    fn provider_extras_roundtrip() {
        let key = key(Provider::OneDrive, "acct-1");
        let record = record(key.clone()).with_extras(ProviderExtras {
            drive_id: Some("drive-abc".to_owned()),
            drive_type: Some("personal".to_owned()),
        });
        let parsed = CredentialRecord::from_json(&record.to_json().unwrap(), &key).unwrap();
        assert_eq!(parsed.extras(), record.extras());
    }
}
