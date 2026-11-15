use std::{error::Error, fmt};

use crate::SecretString;

/// Placeholder client id for tests, local spikes and UI work. It is not a real
/// registration and can never authorize an account.
pub const TEST_CLIENT_ID: &str = "olyvo-test-client-id";

/// The only approved Google scope (ADR-0009): read-only Drive. Google write
/// scopes remain unapproved.
pub const GOOGLE_DRIVE_READONLY: &str = "https://www.googleapis.com/auth/drive.readonly";

const GOOGLE_SCOPES: &[&str] = &[GOOGLE_DRIVE_READONLY];
const ONEDRIVE_SCOPES: &[&str] = &[
    "Files.Read",
    "Files.ReadWrite",
    "offline_access",
    "User.Read",
];
const DROPBOX_SCOPES: &[&str] = &[
    "account_info.read",
    "files.metadata.read",
    "files.content.read",
    "files.content.write",
];

const MAX_CLIENT_ID_BYTES: usize = 512;
const MAX_SCOPE_BYTES: usize = 256;
const MAX_SCOPES: usize = 32;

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
        Self::ALL.into_iter().find(|p| p.as_str() == value)
    }

    pub fn authorization_endpoint(self) -> &'static str {
        match self {
            Self::Google => "https://accounts.google.com/o/oauth2/v2/auth",
            Self::OneDrive => "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
            Self::Dropbox => "https://www.dropbox.com/oauth2/authorize",
        }
    }

    pub fn token_endpoint(self) -> &'static str {
        match self {
            Self::Google => "https://oauth2.googleapis.com/token",
            Self::OneDrive => "https://login.microsoftonline.com/common/oauth2/v2.0/token",
            Self::Dropbox => "https://api.dropboxapi.com/oauth2/token",
        }
    }

    pub fn revoke_endpoint(self) -> Option<&'static str> {
        match self {
            Self::Google => Some("https://oauth2.googleapis.com/revoke"),
            Self::OneDrive => None,
            Self::Dropbox => Some("https://api.dropboxapi.com/2/auth/token/revoke"),
        }
    }

    pub fn revocation(self) -> Revocation {
        match self {
            Self::Google => Revocation::FormToken,
            Self::OneDrive => Revocation::LocalDeleteOnly,
            Self::Dropbox => Revocation::Bearer,
        }
    }

    /// Microsoft rotates the refresh token on every refresh and requires the
    /// new value to replace the old one. Google and Dropbox may omit it, in
    /// which case the stored value stays valid.
    pub fn rotates_refresh_token(self) -> bool {
        matches!(self, Self::OneDrive)
    }

    pub fn default_scopes(self) -> &'static [&'static str] {
        match self {
            Self::Google => GOOGLE_SCOPES,
            Self::OneDrive => ONEDRIVE_SCOPES,
            Self::Dropbox => DROPBOX_SCOPES,
        }
    }

    /// Extra authorization query parameters a provider needs for a refresh
    /// token. Microsoft's `offline_access` is a scope instead.
    pub fn authorization_params(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Google => &[("access_type", "offline")],
            Self::OneDrive => &[],
            Self::Dropbox => &[("token_access_type", "offline")],
        }
    }

    fn is_approved_scope(self, scope: &str) -> bool {
        self.default_scopes().contains(&scope)
    }
}

impl fmt::Debug for Provider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Display for Provider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// How the provider revokes a token. Microsoft has no public per-app revoke
/// endpoint, so disconnecting there deletes the local credential and points
/// the user at the account privacy page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Revocation {
    FormToken,
    Bearer,
    LocalDeleteOnly,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    EmptyClientId,
    ClientIdTooLong,
    InvalidClientId,
    EmptyClientSecret,
    EmptyScopes,
    TooManyScopes,
    InvalidScope,
    UnapprovedScope {
        provider: Provider,
        scope: String,
    },
    /// Microsoft native apps must not use a client secret and Dropbox uses
    /// PKCE without one; only Google's public desktop secret is accepted.
    SecretNotAllowed(Provider),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyClientId => f.write_str("the client id is empty"),
            Self::ClientIdTooLong => write!(
                f,
                "the client id is longer than {MAX_CLIENT_ID_BYTES} bytes"
            ),
            Self::InvalidClientId => f.write_str(
                "the client id contains whitespace, control characters or non-ASCII characters",
            ),
            Self::EmptyClientSecret => f.write_str("the client secret is empty"),
            Self::EmptyScopes => f.write_str("at least one scope is required"),
            Self::TooManyScopes => write!(f, "more than {MAX_SCOPES} scopes were requested"),
            Self::InvalidScope => write!(
                f,
                "a scope is empty, longer than {MAX_SCOPE_BYTES} bytes, or contains whitespace"
            ),
            Self::UnapprovedScope { provider, scope } => write!(
                f,
                "'{scope}' is not an approved {provider} scope; adding a scope needs a human \
                 approval and a code change"
            ),
            Self::SecretNotAllowed(provider) => write!(
                f,
                "{provider} must not use a client secret: it is a public client and Olyvo \
                 authenticates it with PKCE"
            ),
        }
    }
}

impl Error for ConfigError {}

/// Immutable provider configuration for one account flow.
///
/// The struct holds no access or refresh token. `client_secret` exists only for
/// Google, whose public desktop client requires a non-confidential secret at
/// the token endpoint; it is not a security boundary.
pub struct ProviderConfig {
    provider: Provider,
    client_id: String,
    scopes: Vec<String>,
    client_secret: Option<SecretString>,
}

impl ProviderConfig {
    /// A configuration with the approved default scope set for `provider`.
    pub fn new(provider: Provider, client_id: impl Into<String>) -> Result<Self, ConfigError> {
        let client_id = client_id.into();
        validate_client_id(&client_id)?;
        Ok(Self {
            provider,
            client_id,
            scopes: provider
                .default_scopes()
                .iter()
                .map(|scope| (*scope).to_owned())
                .collect(),
            client_secret: None,
        })
    }

    /// Test/demo configuration with a placeholder client id. Connects to no
    /// real account and must never be used for a production build.
    pub fn placeholder(provider: Provider) -> Self {
        Self {
            provider,
            client_id: TEST_CLIENT_ID.to_owned(),
            scopes: provider
                .default_scopes()
                .iter()
                .map(|scope| (*scope).to_owned())
                .collect(),
            client_secret: None,
        }
    }

    pub fn with_scopes<S: Into<String>>(
        mut self,
        scopes: impl IntoIterator<Item = S>,
    ) -> Result<Self, ConfigError> {
        let scopes = scopes.into_iter().map(Into::into).collect::<Vec<_>>();
        validate_scopes(self.provider, &scopes)?;
        self.scopes = scopes;
        Ok(self)
    }

    pub fn with_client_secret(mut self, secret: SecretString) -> Result<Self, ConfigError> {
        if !matches!(self.provider, Provider::Google) {
            return Err(ConfigError::SecretNotAllowed(self.provider));
        }
        if secret.is_empty() {
            return Err(ConfigError::EmptyClientSecret);
        }
        self.client_secret = Some(secret);
        Ok(self)
    }

    pub fn provider(&self) -> Provider {
        self.provider
    }

    pub fn client_id(&self) -> &str {
        &self.client_id
    }

    pub fn scopes(&self) -> &[String] {
        &self.scopes
    }

    pub fn client_secret(&self) -> Option<&SecretString> {
        self.client_secret.as_ref()
    }

    /// The space-delimited `scope` parameter used by authorization and token
    /// requests.
    pub fn scope_parameter(&self) -> String {
        self.scopes.join(" ")
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        validate_client_id(&self.client_id)?;
        validate_scopes(self.provider, &self.scopes)?;
        if self.client_secret.is_some() && !matches!(self.provider, Provider::Google) {
            return Err(ConfigError::SecretNotAllowed(self.provider));
        }
        Ok(())
    }
}

impl fmt::Debug for ProviderConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderConfig")
            .field("provider", &self.provider)
            .field("client_id", &self.client_id)
            .field("scopes", &self.scopes)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

fn validate_client_id(client_id: &str) -> Result<(), ConfigError> {
    if client_id.is_empty() {
        return Err(ConfigError::EmptyClientId);
    }
    if client_id.len() > MAX_CLIENT_ID_BYTES {
        return Err(ConfigError::ClientIdTooLong);
    }
    if !client_id
        .bytes()
        .all(|byte| byte.is_ascii_graphic() && byte != b'"' && byte != b'\'')
    {
        return Err(ConfigError::InvalidClientId);
    }
    Ok(())
}

fn validate_scopes(provider: Provider, scopes: &[String]) -> Result<(), ConfigError> {
    if scopes.is_empty() {
        return Err(ConfigError::EmptyScopes);
    }
    if scopes.len() > MAX_SCOPES {
        return Err(ConfigError::TooManyScopes);
    }
    for scope in scopes {
        if scope.is_empty()
            || scope.len() > MAX_SCOPE_BYTES
            || !scope
                .bytes()
                .all(|byte| byte.is_ascii_graphic() && byte != b'"' && byte != b'\'')
        {
            return Err(ConfigError::InvalidScope);
        }
        if !provider.is_approved_scope(scope) {
            return Err(ConfigError::UnapprovedScope {
                provider,
                scope: scope.clone(),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET_SENTINEL: &str = "sentinel-client-secret-8b2f";

    #[test]
    fn provider_tokens_are_stable() {
        assert_eq!(Provider::Google.as_str(), "google");
        assert_eq!(Provider::parse("onedrive"), Some(Provider::OneDrive));
        assert_eq!(Provider::parse("OneDrive"), None);
        for provider in Provider::ALL {
            assert_eq!(Provider::parse(provider.as_str()), Some(provider));
            assert_eq!(format!("{provider:?}"), provider.as_str());
        }
    }

    #[test]
    fn default_config_carries_the_approved_scopes() {
        let google = ProviderConfig::new(Provider::Google, TEST_CLIENT_ID).unwrap();
        assert_eq!(google.scopes(), [GOOGLE_DRIVE_READONLY]);
        assert_eq!(google.scope_parameter(), GOOGLE_DRIVE_READONLY);

        let onedrive = ProviderConfig::new(Provider::OneDrive, TEST_CLIENT_ID).unwrap();
        assert!(onedrive.scopes().iter().any(|s| s == "offline_access"));

        let dropbox = ProviderConfig::new(Provider::Dropbox, TEST_CLIENT_ID).unwrap();
        assert!(dropbox.scopes().iter().any(|s| s == "files.content.write"));
    }

    #[test]
    fn unapproved_scopes_are_rejected() {
        let error = ProviderConfig::new(Provider::Google, TEST_CLIENT_ID)
            .unwrap()
            .with_scopes(["https://www.googleapis.com/auth/drive"])
            .unwrap_err();
        assert!(matches!(
            error,
            ConfigError::UnapprovedScope {
                provider: Provider::Google,
                ..
            }
        ));
        assert!(format!("{error}").contains("drive"));
    }

    #[test]
    fn client_secret_is_google_only_and_redacted() {
        let google = ProviderConfig::new(Provider::Google, TEST_CLIENT_ID)
            .unwrap()
            .with_client_secret(SecretString::from_static(SECRET_SENTINEL))
            .unwrap();
        assert!(google.client_secret().is_some());
        assert!(!format!("{google:?}").contains(SECRET_SENTINEL));

        for provider in [Provider::OneDrive, Provider::Dropbox] {
            let error = ProviderConfig::new(provider, TEST_CLIENT_ID)
                .unwrap()
                .with_client_secret(SecretString::from_static(SECRET_SENTINEL))
                .unwrap_err();
            assert_eq!(error, ConfigError::SecretNotAllowed(provider));
        }
    }

    #[test]
    fn invalid_client_ids_are_rejected() {
        assert_eq!(
            ProviderConfig::new(Provider::Google, "").unwrap_err(),
            ConfigError::EmptyClientId
        );
        assert_eq!(
            ProviderConfig::new(Provider::Google, "two words").unwrap_err(),
            ConfigError::InvalidClientId
        );
        assert_eq!(
            ProviderConfig::new(Provider::Google, "x".repeat(MAX_CLIENT_ID_BYTES + 1)).unwrap_err(),
            ConfigError::ClientIdTooLong
        );
    }

    #[test]
    fn empty_scopes_are_rejected() {
        let error = ProviderConfig::new(Provider::Google, TEST_CLIENT_ID)
            .unwrap()
            .with_scopes(Vec::<String>::new())
            .unwrap_err();
        assert_eq!(error, ConfigError::EmptyScopes);
    }

    #[test]
    fn placeholder_configs_validate() {
        for provider in Provider::ALL {
            let config = ProviderConfig::placeholder(provider);
            assert!(config.validate().is_ok());
            assert_eq!(config.client_id(), TEST_CLIENT_ID);
            assert!(config.client_secret().is_none());
        }
    }

    #[test]
    fn authorization_params_match_provider_rules() {
        assert_eq!(
            Provider::Google.authorization_params(),
            [("access_type", "offline")]
        );
        assert_eq!(
            Provider::Dropbox.authorization_params(),
            [("token_access_type", "offline")]
        );
        assert!(Provider::OneDrive.authorization_params().is_empty());
        assert!(Provider::OneDrive.rotates_refresh_token());
        assert!(!Provider::Google.rotates_refresh_token());
        assert!(!Provider::Dropbox.rotates_refresh_token());
    }
}
