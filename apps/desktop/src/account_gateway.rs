//! Real OAuth + credential + managed-rclone wiring for desktop onboarding.
//!
//! Everything with a token, a provider response or a child process lives behind
//! [`AccountGateway`]. The GPUI thread only sees [`AuthorizeOutcome`],
//! [`ProbeOutcome`] and [`DisconnectOutcome`] values built from safe
//! identifiers and classified failures. Tests inject an in-memory HTTP
//! transport, a scripted browser, a fake credential store and a fake probe.

use std::{
    collections::BTreeMap,
    fmt,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use olyvo_credentials::{
    CredentialError, CredentialKey, CredentialRecord, CredentialStore, KeychainStore,
};
use olyvo_oauth::{
    AUTHORIZATION_TIMEOUT, BrowserError, BrowserOpener, HttpTransport, OAuthClient, OAuthError,
    Provider, ProviderConfig, REFRESH_SKEW, RevokeOutcome, SecretString, UreqTransport,
};
use olyvo_rclone::{
    ManagedAccount, ManagedError, ManagedProvider, ManagedRclone, RcloneClient, RcloneFailure,
};

use crate::accounts_model::{AccountProvider, OnboardingFailure};

const CLIENT_ID_ENV: &str = "OLYVO_OAUTH_{PROVIDER}_CLIENT_ID";
const REDIRECT_URI_ENV: &str = "OLYVO_OAUTH_{PROVIDER}_REDIRECT_URI";
const FIXED_PORT_ENV: &str = "OLYVO_OAUTH_{PROVIDER}_PORT";
const GOOGLE_PUBLIC_SECRET_ENV: &str = "OLYVO_OAUTH_GOOGLE_CLIENT_SECRET";

/// Placeholder notice shown before any browser flow. A real client id is
/// required before authorization can start.
pub const PLACEHOLDER_NOTICE: &str = "OAuth 客户端配置占位：尚未配置 OAuth client ID；请提供 provider 应用注册信息。当前不会打开浏览器，也不会保存凭据。";
pub const MISSING_CLIENT_ID_MESSAGE: &str =
    "尚未配置 OAuth client ID；请提供 provider 应用注册信息。没有打开浏览器，也没有保存凭据。";
pub const MISSING_REDIRECT_MESSAGE: &str = "尚未配置与此应用注册一致的 redirect URI；请提供 provider 应用注册信息。没有打开浏览器，也没有保存凭据。";
pub const SIGNED_BUILD_MESSAGE: &str = "受保护 Keychain 写入探测失败（OSStatus -34018）。当前构建没有数据保护权限，因此没有打开浏览器，也没有保存任何凭据。";
pub const SIGNED_BUILD_NEXT: &str = "下一步：安装带有数据保护 Keychain entitlement 和匹配 provisioning profile 的签名 .app，然后重新打开账号页；当前没有 plaintext 回退。";
pub const CONFIG_NEXT: &str = "下一步：为所选提供方配置已批准的 client ID 与注册一致的 redirect URI；不要手动填入客户端密钥。";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigurationFailure {
    MissingClientId,
    MissingRedirectUri,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum GatewayStep {
    CredentialGate,
    Browser,
    Persistence,
    LiveProbe,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GatewayFailure {
    Configuration(ConfigurationFailure),
    Credential(OnboardingFailure),
    OAuth(OnboardingFailure),
    Managed(OnboardingFailure),
}

#[allow(dead_code)]
impl GatewayFailure {
    pub fn onboarding(&self) -> OnboardingFailure {
        match self {
            Self::Configuration(ConfigurationFailure::MissingClientId) => {
                OnboardingFailure::MissingClientId
            }
            Self::Configuration(ConfigurationFailure::MissingRedirectUri) => {
                OnboardingFailure::MissingRedirectUri
            }
            Self::Credential(failure) | Self::OAuth(failure) | Self::Managed(failure) => {
                failure.clone()
            }
        }
    }

    /// Safe, user-facing text. Never includes a provider body, URL, token or
    /// subprocess output.
    pub fn happened(&self) -> String {
        match self {
            Self::Configuration(ConfigurationFailure::MissingClientId) => {
                MISSING_CLIENT_ID_MESSAGE.to_owned()
            }
            Self::Configuration(ConfigurationFailure::MissingRedirectUri) => {
                MISSING_REDIRECT_MESSAGE.to_owned()
            }
            Self::Credential(failure) | Self::OAuth(failure) | Self::Managed(failure) => {
                failure.happened()
            }
        }
    }

    pub fn next_step(&self) -> &'static str {
        match self {
            Self::Configuration(_) => CONFIG_NEXT,
            Self::Credential(OnboardingFailure::CredentialBlocked {
                status: Some(-34018),
            }) => SIGNED_BUILD_NEXT,
            Self::Credential(failure) | Self::OAuth(failure) | Self::Managed(failure) => {
                failure.next_step()
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthorizeOutcome {
    Succeeded {
        account_id: String,
        email: String,
        remote: String,
        expires_at_unix: Option<u64>,
        /// Recorded after the managed live probe succeeded. This is the only
        /// evidence the reducer needs to mark an existing account connected.
        probe_at_unix: u64,
    },
    Failed {
        step: GatewayStep,
        failure: GatewayFailure,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeOutcome {
    Connected {
        remote: String,
        at_unix: u64,
    },
    Failed {
        remote: String,
        failure: OnboardingFailure,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisconnectOutcome {
    Removed {
        remote: String,
        local_deleted: bool,
        revoke: String,
    },
    Failed {
        remote: String,
        failure: OnboardingFailure,
    },
}

/// Provider configuration from the local process environment. No value is
/// ever printed or logged. The loopback port is derived from the registered
/// redirect URI so the URI sent by the browser matches the listener exactly.
#[derive(Clone, PartialEq, Eq)]
pub struct ProviderSettings {
    pub client_id: String,
    pub redirect_uri: String,
    pub loopback_port: Option<u16>,
    pub google_public_client_secret: Option<String>,
}

impl fmt::Debug for ProviderSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderSettings")
            .field("client_id", &"<redacted>")
            .field("redirect_uri", &self.redirect_uri)
            .field("loopback_port", &self.loopback_port)
            .field("google_public_client_secret", &"<redacted>")
            .finish()
    }
}

impl ProviderSettings {
    /// Reads configuration without ever logging it. An absent or placeholder
    /// client id is a configuration failure, never a silent test registration.
    pub fn from_env(provider: AccountProvider) -> Result<Self, ConfigurationFailure> {
        let prefix = provider.as_str().to_ascii_uppercase();
        let client_id = std::env::var(CLIENT_ID_ENV.replace("{PROVIDER}", &prefix))
            .unwrap_or_default()
            .trim()
            .to_owned();
        if client_id.is_empty() || client_id == olyvo_oauth::TEST_CLIENT_ID {
            return Err(ConfigurationFailure::MissingClientId);
        }
        let redirect_uri = std::env::var(REDIRECT_URI_ENV.replace("{PROVIDER}", &prefix))
            .unwrap_or_default()
            .trim()
            .to_owned();
        let uri_port = parse_loopback_redirect(&redirect_uri)?;
        let explicit_port = std::env::var(FIXED_PORT_ENV.replace("{PROVIDER}", &prefix))
            .ok()
            .and_then(|value| value.trim().parse::<u16>().ok())
            .filter(|port| *port != 0);
        let loopback_port = match (uri_port, explicit_port) {
            (Some(uri), Some(env)) if uri != env => {
                return Err(ConfigurationFailure::MissingRedirectUri);
            }
            (Some(port), _) | (_, Some(port)) => Some(port),
            (None, None) if provider == AccountProvider::Dropbox => {
                return Err(ConfigurationFailure::MissingRedirectUri);
            }
            (None, None) => None,
        };
        let google_public_client_secret = if provider == AccountProvider::Google {
            std::env::var(GOOGLE_PUBLIC_SECRET_ENV)
                .ok()
                .and_then(non_empty)
        } else {
            None
        };
        Ok(Self {
            client_id,
            redirect_uri,
            loopback_port,
            google_public_client_secret,
        })
    }
}

fn non_empty(value: String) -> Option<String> {
    let value = value.trim().to_owned();
    (!value.is_empty()).then_some(value)
}

/// Accepts only the loopback redirect URI shape built by `olyvo-oauth`:
/// `http://127.0.0.1[:port]/callback`. A foreign host, scheme, path or port
/// cannot be registered here. Returns the fixed port, if present.
fn parse_loopback_redirect(uri: &str) -> Result<Option<u16>, ConfigurationFailure> {
    let rest = uri
        .strip_prefix("http://127.0.0.1")
        .ok_or(ConfigurationFailure::MissingRedirectUri)?;
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    if path != "callback" {
        return Err(ConfigurationFailure::MissingRedirectUri);
    }
    if authority.is_empty() {
        return Ok(None);
    }
    let port = authority
        .strip_prefix(':')
        .ok_or(ConfigurationFailure::MissingRedirectUri)?;
    let port = port
        .parse::<u16>()
        .map_err(|_| ConfigurationFailure::MissingRedirectUri)?;
    Ok((port != 0).then_some(port))
}

/// Sized wrapper so the generic OAuth client can accept an injected opener.
pub trait BrowserHandleTrait: BrowserOpener + Send + Sync {}

impl<T: BrowserOpener + Send + Sync> BrowserHandleTrait for T {}

pub struct BrowserHandle(Box<dyn BrowserHandleTrait>);

#[allow(dead_code)]
impl BrowserHandle {
    pub fn new<B: BrowserOpener + Send + Sync + 'static>(browser: B) -> Arc<Self> {
        Arc::new(Self(Box::new(browser)))
    }

    pub fn system() -> Self {
        Self(Box::new(SystemBrowser))
    }
}

impl BrowserOpener for BrowserHandle {
    fn open(&self, authorize_url: &str) -> Result<(), BrowserError> {
        self.0.open(authorize_url)
    }
}

impl fmt::Debug for BrowserHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("BrowserHandle(<redacted>)")
    }
}

/// Opens the system browser without a shell. The URL contains `state`, so it
/// is never logged or echoed to the UI.
struct SystemBrowser;

impl BrowserOpener for SystemBrowser {
    fn open(&self, authorize_url: &str) -> Result<(), BrowserError> {
        let status = std::process::Command::new("/usr/bin/open")
            .arg(authorize_url)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map_err(|_| BrowserError)?;
        if status.success() {
            Ok(())
        } else {
            Err(BrowserError)
        }
    }
}

/// Stable identity for one authorization. New sign-ins pass `None`; a
/// re-authorization passes the existing opaque id and generated remote so the
/// refresh token is updated in place without creating a duplicate account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountIdentity {
    pub account_id: String,
    pub remote: String,
}

impl AccountIdentity {
    pub fn new(account_id: impl Into<String>, remote: impl Into<String>) -> Self {
        Self {
            account_id: account_id.into(),
            remote: remote.into(),
        }
    }
}

/// The only seam the desktop app needs. Every method blocks and is called on
/// a background executor by [`crate::store::SessionStore`].
pub trait AccountGateway: Send + Sync {
    fn probe_credentials(&self) -> Result<(), GatewayFailure>;
    fn authorize(
        &self,
        provider: AccountProvider,
        email_hint: &str,
        existing: Option<AccountIdentity>,
    ) -> AuthorizeOutcome;
    fn probe_live(&self, remote: &str, account_id: &str) -> ProbeOutcome;
    fn disconnect(&self, remote: &str, account_id: &str) -> DisconnectOutcome;
}

struct CachedAccess {
    token: SecretString,
    expires_at: SystemTime,
}

impl fmt::Debug for CachedAccess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CachedAccess")
            .field("token", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// Production gateway. The access-token cache is process memory only; the
/// refresh token exists in the Keychain and in a temporary local variable.
pub struct RealAccountGateway<T: HttpTransport> {
    oauth: OAuthClient<T>,
    browser: Arc<BrowserHandle>,
    credentials: Box<dyn CredentialStore>,
    probe: Box<dyn ManagedProbe>,
    settings: BTreeMap<AccountProvider, ProviderSettings>,
    authorization_timeout: Duration,
    refresh_lock: Mutex<()>,
    access_cache: Mutex<BTreeMap<String, CachedAccess>>,
}

impl<T: HttpTransport> fmt::Debug for RealAccountGateway<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RealAccountGateway")
            .field("providers", &self.settings.len())
            .field(
                "cached_remotes",
                &self.access_cache.lock().map(|c| c.len()).unwrap_or(0),
            )
            .finish_non_exhaustive()
    }
}

impl RealAccountGateway<UreqTransport> {
    /// Production constructor using the data-protection Keychain and the
    /// system browser. No token is read at construction time.
    pub fn new(credentials: Box<dyn CredentialStore>) -> Self {
        Self::with_all(
            UreqTransport::new(),
            credentials,
            load_settings(),
            Box::new(RealManagedProbe),
            Arc::new(BrowserHandle::system()),
            AUTHORIZATION_TIMEOUT,
        )
    }
}

impl<T: HttpTransport> RealAccountGateway<T> {
    pub fn with_all(
        transport: T,
        credentials: Box<dyn CredentialStore>,
        settings: BTreeMap<AccountProvider, ProviderSettings>,
        probe: Box<dyn ManagedProbe>,
        browser: Arc<BrowserHandle>,
        authorization_timeout: Duration,
    ) -> Self {
        Self {
            oauth: OAuthClient::new(transport),
            browser,
            credentials,
            probe,
            settings,
            authorization_timeout,
            refresh_lock: Mutex::new(()),
            access_cache: Mutex::new(BTreeMap::new()),
        }
    }

    /// Test constructor that injects the HTTP transport as well.
    #[cfg(test)]
    pub fn with_transport(
        transport: T,
        credentials: Box<dyn CredentialStore>,
        settings: BTreeMap<AccountProvider, ProviderSettings>,
        probe: Box<dyn ManagedProbe>,
        browser: Arc<BrowserHandle>,
    ) -> Self {
        Self::with_all(
            transport,
            credentials,
            settings,
            probe,
            browser,
            Duration::from_secs(2),
        )
    }
}

fn load_settings() -> BTreeMap<AccountProvider, ProviderSettings> {
    AccountProvider::ALL
        .into_iter()
        .filter_map(|provider| {
            ProviderSettings::from_env(provider)
                .ok()
                .map(|s| (provider, s))
        })
        .collect()
}

fn credential_provider(provider: AccountProvider) -> olyvo_credentials::Provider {
    match provider {
        AccountProvider::Google => olyvo_credentials::Provider::Google,
        AccountProvider::OneDrive => olyvo_credentials::Provider::OneDrive,
        AccountProvider::Dropbox => olyvo_credentials::Provider::Dropbox,
    }
}

fn oauth_provider(provider: AccountProvider) -> Provider {
    match provider {
        AccountProvider::Google => Provider::Google,
        AccountProvider::OneDrive => Provider::OneDrive,
        AccountProvider::Dropbox => Provider::Dropbox,
    }
}

fn managed_provider(provider: AccountProvider) -> ManagedProvider {
    match provider {
        AccountProvider::Google => ManagedProvider::Google,
        AccountProvider::OneDrive => ManagedProvider::OneDrive,
        AccountProvider::Dropbox => ManagedProvider::Dropbox,
    }
}

fn provider_config(
    provider: AccountProvider,
    settings: &ProviderSettings,
) -> Result<ProviderConfig, GatewayFailure> {
    let mut config = ProviderConfig::new(oauth_provider(provider), settings.client_id.clone())
        .map_err(|_| GatewayFailure::Configuration(ConfigurationFailure::MissingClientId))?;
    if provider == AccountProvider::Google
        && let Some(secret) = &settings.google_public_client_secret
    {
        config = config
            .with_client_secret(SecretString::from_static(secret))
            .map_err(|_| GatewayFailure::Configuration(ConfigurationFailure::MissingClientId))?;
    }
    Ok(config)
}

fn classify_credential(error: &CredentialError) -> GatewayFailure {
    let failure = if error.is_missing_entitlement() {
        OnboardingFailure::CredentialBlocked {
            status: error.status_code(),
        }
    } else {
        OnboardingFailure::CredentialUnavailable
    };
    GatewayFailure::Credential(failure)
}

fn classify_oauth(error: &OAuthError) -> GatewayFailure {
    let failure = match error {
        OAuthError::ReauthorizationRequired | OAuthError::AuthorizationDenied { .. } => {
            OnboardingFailure::ReauthorizationRequired
        }
        OAuthError::ConsentRequired { error } => OnboardingFailure::ConsentRequired {
            code: error.as_str().to_owned(),
        },
        OAuthError::TransportTimeout
        | OAuthError::TransportFailure
        | OAuthError::TokenEndpointUnavailable { .. }
        | OAuthError::AuthorizationTimeout
        | OAuthError::ListenerUnavailable => OnboardingFailure::NetworkRetryable,
        OAuthError::StateMismatch => OnboardingFailure::InvalidCallback {
            reason: "state mismatch",
        },
        OAuthError::MalformedCallback(_) => OnboardingFailure::MalformedCallback,
        OAuthError::BrowserUnavailable => OnboardingFailure::BrowserUnavailable,
        OAuthError::Config(_) | OAuthError::InvalidClient | OAuthError::ScopeRejected => {
            OnboardingFailure::Configuration
        }
        OAuthError::InvalidTokenResponse(reason) => OnboardingFailure::ProviderRejected {
            code: (*reason).to_owned(),
        },
        OAuthError::TokenEndpoint { error, .. } => OnboardingFailure::ProviderRejected {
            code: error.as_str().to_owned(),
        },
        OAuthError::UnsupportedTokenType | OAuthError::ProviderMismatch => {
            OnboardingFailure::ProviderRejected {
                code: "unexpected_token_response".to_owned(),
            }
        }
        OAuthError::Entropy | OAuthError::Internal(_) | OAuthError::RevokeRejected { .. } => {
            OnboardingFailure::InternalError
        }
    };
    GatewayFailure::OAuth(failure)
}

fn classify_managed(error: &ManagedError) -> GatewayFailure {
    let failure = match error {
        ManagedError::Rclone(RcloneFailure::NotFound)
        | ManagedError::Rclone(RcloneFailure::Io(_)) => OnboardingFailure::RcloneMissing,
        ManagedError::TokenExpired { .. }
        | ManagedError::TokenUnavailable { .. }
        | ManagedError::Rclone(RcloneFailure::CommandFailed(Some(401))) => {
            OnboardingFailure::ReauthorizationRequired
        }
        _ => OnboardingFailure::NetworkRetryable,
    };
    GatewayFailure::Managed(failure)
}

/// Generates a stable, opaque id using OS randomness exposed through the OAuth
/// protocol crate's PKCE generator. Lowercase/digits only, so it is also a
/// valid managed remote suffix; no email or display name enters the name.
fn generate_account_id() -> Result<String, OAuthError> {
    let verifier = olyvo_oauth::PkceVerifier::generate()?;
    let exposed = verifier.verifier().expose();
    let id: String = exposed
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .take(24)
        .collect();
    if id.is_empty() {
        Err(OAuthError::Entropy)
    } else {
        Ok(id)
    }
}

fn display_email(provider: AccountProvider, email_hint: &str, account_id: &str) -> String {
    let hint = email_hint.trim();
    if !hint.is_empty() && !hint.contains(char::is_whitespace) && hint.contains('@') {
        hint.to_owned()
    } else {
        format!("{account_id}@{}.invalid", provider.as_str())
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default()
}

fn seconds_since_epoch(time: SystemTime) -> Option<u64> {
    time.duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs())
}

fn lock(map: &Mutex<()>) -> MutexGuard<'_, ()> {
    map.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn cache_lock(
    map: &Mutex<BTreeMap<String, CachedAccess>>,
) -> MutexGuard<'_, BTreeMap<String, CachedAccess>> {
    map.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl<T: HttpTransport> AccountGateway for RealAccountGateway<T> {
    fn probe_credentials(&self) -> Result<(), GatewayFailure> {
        self.credentials
            .probe_write()
            .map_err(|error| classify_credential(&error))
    }

    fn authorize(
        &self,
        provider: AccountProvider,
        email_hint: &str,
        existing: Option<AccountIdentity>,
    ) -> AuthorizeOutcome {
        let settings = match self.settings.get(&provider) {
            Some(settings) => settings,
            None => {
                let failure = match ProviderSettings::from_env(provider) {
                    Err(ConfigurationFailure::MissingClientId) => {
                        GatewayFailure::Configuration(ConfigurationFailure::MissingClientId)
                    }
                    _ => GatewayFailure::Configuration(ConfigurationFailure::MissingRedirectUri),
                };
                return AuthorizeOutcome::Failed {
                    step: GatewayStep::Browser,
                    failure,
                };
            }
        };
        let config = match provider_config(provider, settings) {
            Ok(config) => config,
            Err(failure) => {
                return AuthorizeOutcome::Failed {
                    step: GatewayStep::Browser,
                    failure,
                };
            }
        };

        let grant = {
            let result = settings.loopback_port.map_or_else(
                || {
                    self.oauth.authorize_with_timeout(
                        &config,
                        self.browser.as_ref(),
                        self.authorization_timeout,
                    )
                },
                |port| {
                    self.oauth.authorize_with_port(
                        &config,
                        self.browser.as_ref(),
                        self.authorization_timeout,
                        port,
                    )
                },
            );
            match result {
                Ok(grant) => grant,
                Err(error) => {
                    return AuthorizeOutcome::Failed {
                        step: GatewayStep::Browser,
                        failure: classify_oauth(&error),
                    };
                }
            }
        };

        let account_id = if let Some(identity) = &existing {
            identity.account_id.clone()
        } else {
            match generate_account_id() {
                Ok(id) => id,
                Err(error) => {
                    return AuthorizeOutcome::Failed {
                        step: GatewayStep::Persistence,
                        failure: classify_oauth(&error),
                    };
                }
            }
        };
        if !grant.has_refresh_token() {
            return AuthorizeOutcome::Failed {
                step: GatewayStep::Persistence,
                failure: GatewayFailure::Credential(OnboardingFailure::ReauthorizationRequired),
            };
        }
        let key = match CredentialKey::new(credential_provider(provider), account_id.clone()) {
            Ok(key) => key,
            Err(_) => {
                return AuthorizeOutcome::Failed {
                    step: GatewayStep::Persistence,
                    failure: GatewayFailure::Credential(OnboardingFailure::CredentialUnavailable),
                };
            }
        };
        let email = display_email(provider, email_hint, &account_id);
        let scopes = grant.scope().to_vec();
        let client_id = settings.client_id.clone();
        let persist = |refresh_token: Option<&SecretString>| -> Result<(), CredentialError> {
            let Some(refresh_token) = refresh_token else {
                return Err(CredentialError::InvalidArgument(
                    "the provider did not return a refresh token",
                ));
            };
            let record = CredentialRecord::new(
                key.clone(),
                email.clone(),
                olyvo_credentials::SecretString::from_static(refresh_token.expose()),
                scopes.clone(),
                client_id.clone(),
            )?;
            self.credentials.save(record)
        };
        let expires_at_unix = grant.expires_at().and_then(seconds_since_epoch);
        let access_expires = grant
            .expires_at()
            .unwrap_or_else(|| SystemTime::now() + Duration::from_secs(3600));
        // The access token is only released by `commit`, after the refresh
        // token has been written to the Keychain. If the write fails, the
        // session is dropped: no half-connected account and no plaintext file.
        let session = match grant.commit(persist) {
            Ok(session) => session,
            Err(_) => {
                return AuthorizeOutcome::Failed {
                    step: GatewayStep::Persistence,
                    failure: GatewayFailure::Credential(OnboardingFailure::CredentialUnavailable),
                };
            }
        };
        if !session.has_refresh_token() {
            return AuthorizeOutcome::Failed {
                step: GatewayStep::Persistence,
                failure: GatewayFailure::Credential(OnboardingFailure::CredentialUnavailable),
            };
        }
        let remote = if let Some(identity) = &existing {
            identity.remote.clone()
        } else {
            format!("{}{}", provider.remote_prefix(), account_id)
        };
        let access_token = SecretString::from_static(session.access_token().token().expose());
        cache_lock(&self.access_cache).insert(
            remote.clone(),
            CachedAccess {
                token: access_token,
                expires_at: access_expires,
            },
        );
        if let Err(error) = self.probe.probe(
            &remote,
            provider,
            &account_id,
            session.access_token().token().expose(),
            access_expires,
            &settings.client_id,
        ) {
            cache_lock(&self.access_cache).remove(&remote);
            return AuthorizeOutcome::Failed {
                step: GatewayStep::LiveProbe,
                failure: classify_managed(&error),
            };
        }

        AuthorizeOutcome::Succeeded {
            account_id,
            email,
            remote,
            expires_at_unix,
            probe_at_unix: unix_now(),
        }
    }

    fn probe_live(&self, remote: &str, account_id: &str) -> ProbeOutcome {
        let provider = AccountProvider::ALL
            .into_iter()
            .find(|provider| remote.starts_with(provider.remote_prefix()));
        let Some(provider) = provider else {
            return ProbeOutcome::Failed {
                remote: remote.to_owned(),
                failure: OnboardingFailure::InvalidCallback {
                    reason: "invalid remote name",
                },
            };
        };
        let key = match CredentialKey::new(credential_provider(provider), account_id) {
            Ok(key) => key,
            Err(_) => {
                return ProbeOutcome::Failed {
                    remote: remote.to_owned(),
                    failure: OnboardingFailure::InvalidCallback {
                        reason: "invalid account id",
                    },
                };
            }
        };
        let record = match self.credentials.load(&key) {
            Ok(Some(record)) => record,
            Ok(None) => {
                return ProbeOutcome::Failed {
                    remote: remote.to_owned(),
                    failure: OnboardingFailure::ReauthorizationRequired,
                };
            }
            Err(error) => {
                return ProbeOutcome::Failed {
                    remote: remote.to_owned(),
                    failure: classify_credential(&error).onboarding(),
                };
            }
        };
        let settings = match self.settings.get(&provider) {
            Some(settings) => settings,
            None => {
                return ProbeOutcome::Failed {
                    remote: remote.to_owned(),
                    failure: OnboardingFailure::MissingClientId,
                };
            }
        };
        let fresh = match self.access_for(provider, remote, &key, &record, settings) {
            Ok(fresh) => fresh,
            Err(failure) => {
                return ProbeOutcome::Failed {
                    remote: remote.to_owned(),
                    failure: failure.onboarding(),
                };
            }
        };
        if let Err(error) = self.probe.probe(
            remote,
            provider,
            account_id,
            fresh.token.expose(),
            fresh.expires_at,
            &settings.client_id,
        ) {
            cache_lock(&self.access_cache).remove(remote);
            return ProbeOutcome::Failed {
                remote: remote.to_owned(),
                failure: classify_managed(&error).onboarding(),
            };
        }
        ProbeOutcome::Connected {
            remote: remote.to_owned(),
            at_unix: unix_now(),
        }
    }

    fn disconnect(&self, remote: &str, account_id: &str) -> DisconnectOutcome {
        let provider = AccountProvider::ALL
            .into_iter()
            .find(|provider| remote.starts_with(provider.remote_prefix()));
        let Some(provider) = provider else {
            return DisconnectOutcome::Failed {
                remote: remote.to_owned(),
                failure: OnboardingFailure::InvalidCallback {
                    reason: "invalid remote name",
                },
            };
        };
        let key = match CredentialKey::new(credential_provider(provider), account_id) {
            Ok(key) => key,
            Err(_) => {
                return DisconnectOutcome::Failed {
                    remote: remote.to_owned(),
                    failure: OnboardingFailure::InvalidCallback {
                        reason: "invalid account id",
                    },
                };
            }
        };
        // Read first for best-effort revoke, then delete local access. The
        // Keychain deletion is the enforced step and happens before revoke.
        let stored = self.credentials.load(&key).ok().flatten();
        if let Err(error) = self.credentials.delete(&key) {
            return DisconnectOutcome::Failed {
                remote: remote.to_owned(),
                failure: classify_credential(&error).onboarding(),
            };
        }
        cache_lock(&self.access_cache).remove(remote);
        let revoke = match stored {
            Some(record) => self.revoke_best_effort(provider, &record),
            None => "本机凭据已删除；本机没有可撤销的刷新令牌".to_owned(),
        };
        DisconnectOutcome::Removed {
            remote: remote.to_owned(),
            local_deleted: true,
            revoke,
        }
    }
}

impl<T: HttpTransport> RealAccountGateway<T> {
    /// Uses the in-memory access token from authorization when it is still
    /// valid; otherwise refreshes once. Rotated refresh tokens are persisted
    /// by `commit` before the new access token is used. The mutex makes refresh
    /// single-flight per gateway, so two accounts cannot rotate concurrently.
    fn access_for(
        &self,
        provider: AccountProvider,
        remote: &str,
        key: &CredentialKey,
        record: &CredentialRecord,
        settings: &ProviderSettings,
    ) -> Result<CachedAccess, GatewayFailure> {
        {
            let cache = cache_lock(&self.access_cache);
            if let Some(cached) = cache.get(remote)
                && cached.expires_at > SystemTime::now() + REFRESH_SKEW
            {
                return Ok(CachedAccess {
                    token: SecretString::from_static(cached.token.expose()),
                    expires_at: cached.expires_at,
                });
            }
        }
        let _guard = lock(&self.refresh_lock);
        let config = provider_config(provider, settings)?;
        let stored_refresh = SecretString::from_static(record.refresh_token().expose());
        let set = self
            .oauth
            .refresh(&config, &stored_refresh)
            .map_err(|error| classify_oauth(&error))?;
        let refreshed = set
            .commit(|rotated| {
                if let Some(token) = rotated {
                    let updated = CredentialRecord::new(
                        key.clone(),
                        record.email(),
                        olyvo_credentials::SecretString::from_static(token.expose()),
                        record.scopes().to_vec(),
                        record.client_id(),
                    )?
                    .with_extras(record.extras().clone())
                    .with_timestamps(record.created_at_unix(), record.updated_at_unix());
                    self.credentials.save(updated)?;
                }
                Ok::<(), CredentialError>(())
            })
            .map_err(|_| GatewayFailure::Credential(OnboardingFailure::CredentialUnavailable))?;
        let cached = CachedAccess {
            token: SecretString::from_static(refreshed.token().expose()),
            expires_at: refreshed
                .expires_at()
                .unwrap_or_else(|| SystemTime::now() + Duration::from_secs(3600)),
        };
        cache_lock(&self.access_cache).insert(
            remote.to_owned(),
            CachedAccess {
                token: SecretString::from_static(cached.token.expose()),
                expires_at: cached.expires_at,
            },
        );
        Ok(cached)
    }

    fn revoke_best_effort(&self, provider: AccountProvider, record: &CredentialRecord) -> String {
        let Some(settings) = self.settings.get(&provider) else {
            return "本机凭据已删除；当前构建未配置提供方，无法撤销".to_owned();
        };
        let Ok(config) = provider_config(provider, settings) else {
            return "本机凭据已删除；当前构建未配置提供方，无法撤销".to_owned();
        };
        let stored_refresh = SecretString::from_static(record.refresh_token().expose());
        match self.oauth.revoke(&config, &stored_refresh) {
            Ok(RevokeOutcome::Revoked) | Ok(RevokeOutcome::AlreadyInvalid) => {
                "提供方已撤销该授权".to_owned()
            }
            Ok(RevokeOutcome::Unsupported { .. }) => {
                "本机凭据已删除；提供方无逐应用撤销接口，请到提供方账户页检查".to_owned()
            }
            Err(_) => "本机凭据已删除；提供方撤销未完成，请到提供方账户页检查".to_owned(),
        }
    }
}

/// Seam for a live managed probe. Only a success may produce a connected card.
pub trait ManagedProbe: Send + Sync {
    fn probe(
        &self,
        remote: &str,
        provider: AccountProvider,
        account_id: &str,
        access_token: &str,
        expires_at: SystemTime,
        client_id: &str,
    ) -> Result<(), ManagedError>;
}

struct RealManagedProbe;

impl ManagedProbe for RealManagedProbe {
    fn probe(
        &self,
        remote: &str,
        provider: AccountProvider,
        account_id: &str,
        access_token: &str,
        expires_at: SystemTime,
        client_id: &str,
    ) -> Result<(), ManagedError> {
        let account = ManagedAccount::new(managed_provider(provider), account_id, client_id)?
            .with_access_token(access_token, expires_at)?;
        let managed = ManagedRclone::prepare(RcloneClient::new(), vec![account])?;
        managed.probe(
            remote,
            Duration::from_secs(30),
            &std::sync::atomic::AtomicBool::new(false),
        )?;
        Ok(())
    }
}

/// Production gateway with the macOS data-protection Keychain store.
pub fn production_gateway() -> RealAccountGateway<UreqTransport> {
    RealAccountGateway::new(Box::new(KeychainStore::new()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use olyvo_credentials::MemoryStore;
    use olyvo_oauth::{BrowserError, HttpResponse, TransportError};
    use std::{
        collections::VecDeque,
        io::{Read, Write},
        net::{SocketAddr, TcpStream},
        sync::Mutex as StdMutex,
        thread,
    };

    const ACCESS_SENTINEL: &str = "sentinel-access-9c31";
    const REFRESH_SENTINEL: &str = "sentinel-refresh-2b8d";
    const ROTATED_SENTINEL: &str = "sentinel-rotated-7e14";

    type RecordedRequest = (String, Vec<(String, String)>, Option<String>);

    #[derive(Clone, Default)]
    struct MockHttp {
        responses: Arc<StdMutex<VecDeque<Result<HttpResponse, TransportError>>>>,
        requests: Arc<StdMutex<Vec<RecordedRequest>>>,
    }

    impl MockHttp {
        fn reply(&self, status: u16, body: &str) {
            self.responses
                .lock()
                .unwrap()
                .push_back(Ok(HttpResponse::new(status, body.to_owned())));
        }

        fn fail(&self, error: TransportError) {
            self.responses.lock().unwrap().push_back(Err(error));
        }

        fn fields(&self) -> Vec<RecordedRequest> {
            self.requests.lock().unwrap().clone()
        }
    }

    impl HttpTransport for MockHttp {
        fn post_form(
            &self,
            url: &str,
            form: &[(&str, &str)],
            bearer: Option<&str>,
        ) -> Result<HttpResponse, TransportError> {
            self.requests.lock().unwrap().push((
                url.to_owned(),
                form.iter()
                    .map(|(key, value)| (key.to_string(), value.to_string()))
                    .collect(),
                bearer.map(str::to_owned),
            ));
            self.responses
                .lock()
                .unwrap()
                .pop_front()
                .expect("queued mock response")
        }
    }

    /// Records the authorization URL and immediately posts one loopback
    /// callback using the state generated by the protocol crate.
    struct CallbackBrowser {
        mode: CallbackMode,
        seen: Arc<StdMutex<Vec<String>>>,
    }

    #[derive(Clone, Copy)]
    #[allow(dead_code)]
    enum CallbackMode {
        Valid,
        StateMismatch,
        Denied,
        Noop,
    }

    impl BrowserOpener for CallbackBrowser {
        fn open(&self, authorize_url: &str) -> Result<(), BrowserError> {
            self.seen.lock().unwrap().push(authorize_url.to_owned());
            if matches!(self.mode, CallbackMode::Noop) {
                return Ok(());
            }
            let query = authorize_url
                .split_once('?')
                .map(|(_, q)| q)
                .ok_or(BrowserError)?;
            let decode = |raw: &str| -> String {
                let bytes = raw.as_bytes();
                let mut out = Vec::with_capacity(raw.len());
                let mut i = 0;
                while i < bytes.len() {
                    if bytes[i] == b'%'
                        && i + 2 < bytes.len()
                        && let Ok(byte) = u8::from_str_radix(&raw[i + 1..i + 3], 16)
                    {
                        out.push(byte);
                        i += 3;
                        continue;
                    }
                    out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
                    i += 1;
                }
                String::from_utf8(out).unwrap_or_default()
            };
            let get = |name: &str| -> Option<String> {
                query
                    .split('&')
                    .filter_map(|pair| pair.split_once('='))
                    .find(|(key, _)| decode(key) == name)
                    .map(|(_, value)| decode(value))
            };
            let redirect = get("redirect_uri").ok_or(BrowserError)?;
            let state = get("state").ok_or(BrowserError)?;
            let state = match self.mode {
                CallbackMode::StateMismatch => "mismatched-state".to_owned(),
                _ => state,
            };
            let rest = redirect.strip_prefix("http://").ok_or(BrowserError)?;
            let host = rest.split('/').next().unwrap_or_default().to_owned();
            let address: SocketAddr = host.parse().map_err(|_| BrowserError)?;
            let query = match self.mode {
                CallbackMode::Denied => format!("state={state}&error=access_denied"),
                _ => format!("state={state}&code=callback-code"),
            };
            thread::spawn(move || {
                let request = format!("GET /callback?{query} HTTP/1.1\r\nHost: {host}\r\n\r\n");
                let mut stream = match TcpStream::connect(address) {
                    Ok(stream) => stream,
                    Err(_) => return,
                };
                let _ = stream.write_all(request.as_bytes());
                let mut response = String::new();
                let _ = stream.read_to_string(&mut response);
            });
            Ok(())
        }
    }

    #[derive(Clone, Default)]
    struct BrokenStore {
        error: Option<CredentialError>,
    }

    impl CredentialStore for BrokenStore {
        fn save(&self, _: CredentialRecord) -> Result<(), CredentialError> {
            Err(self
                .error
                .clone()
                .unwrap_or(CredentialError::MissingEntitlement))
        }
        fn load(&self, _: &CredentialKey) -> Result<Option<CredentialRecord>, CredentialError> {
            Ok(None)
        }
        fn delete(&self, _: &CredentialKey) -> Result<(), CredentialError> {
            Ok(())
        }
        fn list(&self) -> Result<Vec<olyvo_credentials::CredentialAttributes>, CredentialError> {
            Ok(Vec::new())
        }
        fn probe_write(&self) -> Result<(), CredentialError> {
            Err(self
                .error
                .clone()
                .unwrap_or(CredentialError::MissingEntitlement))
        }
    }

    /// Test double that shares one in-memory store with the assertion side.
    struct SharedStore(Arc<MemoryStore>);

    impl CredentialStore for SharedStore {
        fn save(&self, record: CredentialRecord) -> Result<(), CredentialError> {
            self.0.save(record)
        }
        fn load(&self, key: &CredentialKey) -> Result<Option<CredentialRecord>, CredentialError> {
            self.0.load(key)
        }
        fn delete(&self, key: &CredentialKey) -> Result<(), CredentialError> {
            self.0.delete(key)
        }
        fn list(&self) -> Result<Vec<olyvo_credentials::CredentialAttributes>, CredentialError> {
            self.0.list()
        }
        fn probe_write(&self) -> Result<(), CredentialError> {
            self.0.probe_write()
        }
    }

    #[derive(Clone, Default)]
    struct RecordingProbe {
        calls: Arc<StdMutex<Vec<(String, String)>>>,
        failures: Arc<StdMutex<VecDeque<ManagedError>>>,
    }

    impl ManagedProbe for RecordingProbe {
        fn probe(
            &self,
            remote: &str,
            _: AccountProvider,
            _: &str,
            access_token: &str,
            _: SystemTime,
            client_id: &str,
        ) -> Result<(), ManagedError> {
            self.calls
                .lock()
                .unwrap()
                .push((remote.to_owned(), format!("{access_token}|{client_id}")));
            match self.failures.lock().unwrap().pop_front() {
                Some(error) => Err(error),
                None => Ok(()),
            }
        }
    }

    fn settings() -> BTreeMap<AccountProvider, ProviderSettings> {
        let mut settings = BTreeMap::new();
        for provider in AccountProvider::ALL {
            settings.insert(
                provider,
                ProviderSettings {
                    client_id: format!("registered-client-{}", provider.as_str()),
                    redirect_uri: "http://127.0.0.1:49152/callback".to_owned(),
                    loopback_port: Some(49152),
                    google_public_client_secret: None,
                },
            );
        }
        settings
    }

    fn settings_on_port(port: u16) -> BTreeMap<AccountProvider, ProviderSettings> {
        let mut cfg = settings();
        for value in cfg.values_mut() {
            value.redirect_uri = format!("http://127.0.0.1:{port}/callback");
            value.loopback_port = Some(port);
        }
        cfg
    }

    fn success_body() -> String {
        format!(
            r#"{{"access_token":"{ACCESS_SENTINEL}","token_type":"Bearer","expires_in":3600,"refresh_token":"{REFRESH_SENTINEL}","scope":"scope.one"}}"#
        )
    }

    type TestGateway = RealAccountGateway<MockHttp>;

    fn gateway(
        http: MockHttp,
        credentials: Box<dyn CredentialStore>,
        probe: RecordingProbe,
        browser: CallbackBrowser,
    ) -> TestGateway {
        RealAccountGateway::with_transport(
            http,
            credentials,
            settings(),
            Box::new(probe),
            BrowserHandle::new(browser),
        )
    }

    #[test]
    fn happy_path_persists_refresh_before_access_and_probes_live() {
        let http = MockHttp::default();
        http.reply(200, &success_body());
        let probe = RecordingProbe::default();
        let seen = Arc::new(StdMutex::new(Vec::new()));
        let browser = CallbackBrowser {
            mode: CallbackMode::Valid,
            seen: seen.clone(),
        };
        let store_view = Arc::new(MemoryStore::new());
        let gw = RealAccountGateway::with_transport(
            http.clone(),
            Box::new(SharedStore(store_view.clone())),
            settings_on_port(49160),
            Box::new(probe.clone()),
            BrowserHandle::new(browser),
        );
        let outcome = gw.authorize(AccountProvider::Google, "user@example.com", None);
        let AuthorizeOutcome::Succeeded {
            ref remote,
            ref email,
            ..
        } = outcome
        else {
            panic!("expected success: {outcome:?}");
        };
        assert_eq!(email, "user@example.com");
        assert!(remote.starts_with("olyvo_google_"));
        let account_id = remote.strip_prefix("olyvo_google_").unwrap();
        assert_eq!(
            store_view
                .refresh_for(olyvo_credentials::Provider::Google, account_id)
                .as_deref(),
            Some(REFRESH_SENTINEL)
        );
        assert_eq!(probe.calls.lock().unwrap().len(), 1);
        assert_eq!(probe.calls.lock().unwrap()[0].0, *remote);
        assert!(probe.calls.lock().unwrap()[0].1.contains(ACCESS_SENTINEL));
        assert!(!probe.calls.lock().unwrap()[0].1.contains(REFRESH_SENTINEL));
        let url = &seen.lock().unwrap()[0];
        assert!(url.contains("code_challenge_method=S256"));
        assert!(url.contains("drive.readonly"));
        assert!(!url.contains("drive/file"));
        assert!(
            url.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A49160%2Fcallback"),
            "the browser redirect must use the registered fixed port: {url}"
        );
        let rendered = format!("{outcome:?} {http:?} {probe:?}");
        assert!(!rendered.contains(REFRESH_SENTINEL));
    }

    #[test]
    fn missing_client_id_and_redirect_never_open_a_browser() {
        let mut cfg = settings();
        cfg.remove(&AccountProvider::Google);
        let http = MockHttp::default();
        let seen = Arc::new(StdMutex::new(Vec::new()));
        let browser = CallbackBrowser {
            mode: CallbackMode::Valid,
            seen: seen.clone(),
        };
        let gw = RealAccountGateway::with_transport(
            http,
            Box::new(MemoryStore::new()),
            cfg,
            Box::new(RecordingProbe::default()),
            BrowserHandle::new(browser),
        );
        let outcome = gw.authorize(AccountProvider::Google, "user@example.com", None);
        assert!(matches!(
            outcome,
            AuthorizeOutcome::Failed {
                failure: GatewayFailure::Configuration(ConfigurationFailure::MissingClientId),
                ..
            }
        ));
        assert!(seen.lock().unwrap().is_empty());
    }

    #[test]
    fn state_mismatch_is_reported_without_exchanging_a_code() {
        let http = MockHttp::default();
        let gw = RealAccountGateway::with_transport(
            http.clone(),
            Box::new(MemoryStore::new()),
            settings_on_port(49161),
            Box::new(RecordingProbe::default()),
            BrowserHandle::new(CallbackBrowser {
                mode: CallbackMode::StateMismatch,
                seen: Arc::new(StdMutex::new(Vec::new())),
            }),
        );
        let outcome = gw.authorize(AccountProvider::Dropbox, "", None);
        assert!(
            matches!(
                outcome,
                AuthorizeOutcome::Failed {
                    failure: GatewayFailure::OAuth(OnboardingFailure::InvalidCallback { .. }),
                    ..
                }
            ),
            "unexpected outcome: {outcome:?}"
        );
        assert!(http.fields().is_empty());
    }

    #[test]
    fn invalid_grant_and_consent_errors_are_classified() {
        for (body, expected) in [
            (r#"{"error":"invalid_grant"}"#, "reauth"),
            (r#"{"error":"consent_required"}"#, "consent"),
        ] {
            let http = MockHttp::default();
            http.reply(400, body);
            let port = if expected == "reauth" { 49162 } else { 49163 };
            let gw = RealAccountGateway::with_transport(
                http,
                Box::new(MemoryStore::new()),
                settings_on_port(port),
                Box::new(RecordingProbe::default()),
                BrowserHandle::new(CallbackBrowser {
                    mode: CallbackMode::Valid,
                    seen: Arc::new(StdMutex::new(Vec::new())),
                }),
            );
            let outcome = gw.authorize(AccountProvider::OneDrive, "", None);
            match expected {
                "reauth" => assert!(matches!(
                    outcome,
                    AuthorizeOutcome::Failed {
                        failure: GatewayFailure::OAuth(OnboardingFailure::ReauthorizationRequired),
                        ..
                    }
                )),
                _ => assert!(matches!(
                    outcome,
                    AuthorizeOutcome::Failed {
                        failure: GatewayFailure::OAuth(OnboardingFailure::ConsentRequired { .. }),
                        ..
                    }
                )),
            }
        }
    }

    #[test]
    fn network_failures_are_retryable() {
        let http = MockHttp::default();
        http.fail(TransportError::Timeout);
        let gw = gateway(
            http,
            Box::new(MemoryStore::new()),
            RecordingProbe::default(),
            CallbackBrowser {
                mode: CallbackMode::Valid,
                seen: Arc::new(StdMutex::new(Vec::new())),
            },
        );
        let outcome = gw.authorize(AccountProvider::Google, "", None);
        assert!(matches!(
            outcome,
            AuthorizeOutcome::Failed {
                failure: GatewayFailure::OAuth(OnboardingFailure::NetworkRetryable),
                ..
            }
        ));
    }

    #[test]
    fn keychain_block_never_opens_a_browser() {
        let gw = RealAccountGateway::with_transport(
            MockHttp::default(),
            Box::new(BrokenStore::default()),
            settings_on_port(49164),
            Box::new(RecordingProbe::default()),
            BrowserHandle::new(CallbackBrowser {
                mode: CallbackMode::Valid,
                seen: Arc::new(StdMutex::new(Vec::new())),
            }),
        );
        let failure = gw.probe_credentials().unwrap_err();
        assert_eq!(
            failure.onboarding(),
            OnboardingFailure::CredentialBlocked {
                status: Some(-34018)
            }
        );
        assert!(failure.happened().contains("-34018"));
        assert!(failure.happened().contains("没有打开浏览器"));
        assert!(failure.next_step().contains("provisioning profile"));
    }

    #[test]
    fn persistence_failure_drops_the_access_token() {
        let http = MockHttp::default();
        http.reply(200, &success_body());
        let probe = RecordingProbe::default();
        let gw = RealAccountGateway::with_transport(
            http,
            Box::new(BrokenStore::default()),
            settings_on_port(49164),
            Box::new(probe.clone()),
            BrowserHandle::new(CallbackBrowser {
                mode: CallbackMode::Valid,
                seen: Arc::new(StdMutex::new(Vec::new())),
            }),
        );
        let outcome = gw.authorize(AccountProvider::Google, "", None);
        assert!(
            matches!(
                outcome,
                AuthorizeOutcome::Failed {
                    step: GatewayStep::Persistence,
                    ..
                }
            ),
            "unexpected outcome: {outcome:?}"
        );
        assert!(probe.calls.lock().unwrap().is_empty());
        assert!(!format!("{outcome:?}").contains(ACCESS_SENTINEL));
        assert!(!format!("{outcome:?}").contains(REFRESH_SENTINEL));
    }

    #[test]
    fn live_probe_failure_keeps_the_refresh_token_but_does_not_connect() {
        let http = MockHttp::default();
        http.reply(200, &success_body());
        let probe = RecordingProbe::default();
        probe
            .failures
            .lock()
            .unwrap()
            .push_back(ManagedError::TokenUnavailable {
                remote: "olyvo_google_account".to_owned(),
            });
        let gw = RealAccountGateway::with_transport(
            http,
            Box::new(MemoryStore::new()),
            settings_on_port(49165),
            Box::new(probe),
            BrowserHandle::new(CallbackBrowser {
                mode: CallbackMode::Valid,
                seen: Arc::new(StdMutex::new(Vec::new())),
            }),
        );
        let outcome = gw.authorize(AccountProvider::Google, "", None);
        assert!(
            matches!(
                outcome,
                AuthorizeOutcome::Failed {
                    step: GatewayStep::LiveProbe,
                    ..
                }
            ),
            "unexpected outcome: {outcome:?}"
        );
    }

    #[test]
    fn disconnect_deletes_locally_then_revokes_best_effort() {
        let http = MockHttp::default();
        http.reply(200, "{}");
        let store = MemoryStore::new();
        let key = CredentialKey::new(olyvo_credentials::Provider::Google, "acct_1").unwrap();
        store
            .save(
                CredentialRecord::new(
                    key,
                    "user@example.com",
                    olyvo_credentials::SecretString::from_static(REFRESH_SENTINEL),
                    vec!["scope.one".to_owned()],
                    "registered-client-google",
                )
                .unwrap(),
            )
            .unwrap();
        let gw = gateway(
            http.clone(),
            Box::new(store),
            RecordingProbe::default(),
            CallbackBrowser {
                mode: CallbackMode::Noop,
                seen: Arc::new(StdMutex::new(Vec::new())),
            },
        );
        let outcome = gw.disconnect("olyvo_google_acct_1", "acct_1");
        assert!(matches!(outcome, DisconnectOutcome::Removed { .. }));
        assert!(
            http.fields().iter().any(|(_, form, bearer)| {
                form.iter()
                    .any(|(key, value)| key == "token" && value == REFRESH_SENTINEL)
                    || bearer.as_deref() == Some(REFRESH_SENTINEL)
            }),
            "no revoke request carried the stored token"
        );
        assert!(format!("{outcome:?}").contains("撤销"));
        assert!(!format!("{outcome:?}").contains(REFRESH_SENTINEL));
    }

    #[test]
    fn refresh_persists_a_rotated_token_before_the_new_access_token_is_used() {
        let http = MockHttp::default();
        http.reply(
            200,
            &format!(
                r#"{{"access_token":"{ACCESS_SENTINEL}","token_type":"Bearer","expires_in":3600,"refresh_token":"{ROTATED_SENTINEL}"}}"#
            ),
        );
        let store_view = Arc::new(MemoryStore::new());
        let store = SharedStore(store_view.clone());
        let key = CredentialKey::new(olyvo_credentials::Provider::OneDrive, "acct_1").unwrap();
        store
            .save(
                CredentialRecord::new(
                    key,
                    "user@example.com",
                    olyvo_credentials::SecretString::from_static(REFRESH_SENTINEL),
                    vec!["Files.Read".to_owned()],
                    "registered-client-onedrive",
                )
                .unwrap(),
            )
            .unwrap();
        let probe = RecordingProbe::default();
        let http_view = http.clone();
        let gw = RealAccountGateway::with_transport(
            http,
            Box::new(store),
            settings(),
            Box::new(probe.clone()),
            BrowserHandle::new(CallbackBrowser {
                mode: CallbackMode::Noop,
                seen: Arc::new(StdMutex::new(Vec::new())),
            }),
        );
        let outcome = gw.probe_live("olyvo_onedrive_acct_1", "acct_1");
        assert!(
            matches!(
                outcome,
                ProbeOutcome::Connected { ref remote, .. } if remote == "olyvo_onedrive_acct_1"
            ),
            "unexpected outcome: {outcome:?}"
        );
        let requests = http_view.fields();
        assert_eq!(
            requests[0].0,
            olyvo_oauth::Provider::OneDrive.token_endpoint()
        );
        assert!(
            requests[0]
                .1
                .iter()
                .any(|(key, value)| key == "refresh_token" && value == REFRESH_SENTINEL)
        );
        assert_eq!(
            store_view
                .refresh_for(olyvo_credentials::Provider::OneDrive, "acct_1")
                .as_deref(),
            Some(ROTATED_SENTINEL)
        );
        assert!(probe.calls.lock().unwrap()[0].1.contains(ACCESS_SENTINEL));
        assert!(!probe.calls.lock().unwrap()[0].1.contains(ROTATED_SENTINEL));
    }

    #[test]
    fn invalid_account_input_never_calls_the_provider() {
        let http = MockHttp::default();
        let gw = gateway(
            http.clone(),
            Box::new(MemoryStore::new()),
            RecordingProbe::default(),
            CallbackBrowser {
                mode: CallbackMode::Noop,
                seen: Arc::new(StdMutex::new(Vec::new())),
            },
        );
        let outcome = gw.probe_live("drive:root", "acct_1");
        assert!(matches!(
            outcome,
            ProbeOutcome::Failed {
                failure: OnboardingFailure::InvalidCallback { .. },
                ..
            }
        ));
        assert!(http.fields().is_empty());
    }

    #[test]
    fn redirect_uri_validation_rejects_foreign_and_mismatched_values() {
        for uri in [
            "https://example.com/callback",
            "http://localhost:49152/callback",
            "http://127.0.0.1:49152/other",
            "http://127.0.0.1:abc/callback",
        ] {
            assert!(parse_loopback_redirect(uri).is_err(), "accepted {uri}");
        }
        assert_eq!(
            parse_loopback_redirect("http://127.0.0.1:49152/callback"),
            Ok(Some(49152))
        );
        assert_eq!(
            parse_loopback_redirect("http://127.0.0.1/callback"),
            Ok(None)
        );
    }

    #[test]
    fn secrets_and_configuration_are_redacted_in_debug() {
        let cache = CachedAccess {
            token: SecretString::from_static(ACCESS_SENTINEL),
            expires_at: SystemTime::now(),
        };
        assert!(!format!("{cache:?}").contains(ACCESS_SENTINEL));
        let settings = settings();
        for value in settings.values() {
            assert!(!format!("{value:?}").contains(&value.client_id));
        }
    }

    #[test]
    fn sentinels_never_leak_through_outcome_debug() {
        let outcome = AuthorizeOutcome::Failed {
            step: GatewayStep::Browser,
            failure: GatewayFailure::OAuth(OnboardingFailure::ProviderRejected {
                code: "unknown_error".to_owned(),
            }),
        };
        let rendered = format!("{outcome:?}");
        assert!(!rendered.contains(ACCESS_SENTINEL));
        assert!(!rendered.contains(REFRESH_SENTINEL));
    }

    #[test]
    fn reauth_reuses_account_id_remote_and_updates_the_same_credential() {
        let http = MockHttp::default();
        http.reply(200, &success_body());
        let store_view = Arc::new(MemoryStore::new());
        let old_key =
            CredentialKey::new(olyvo_credentials::Provider::Google, "existing_id").unwrap();
        store_view
            .save(
                CredentialRecord::new(
                    old_key,
                    "old@example.com",
                    olyvo_credentials::SecretString::from_static("old-refresh-token"),
                    vec!["scope.one".to_owned()],
                    "registered-client-google",
                )
                .unwrap(),
            )
            .unwrap();
        let probe = RecordingProbe::default();
        let gw = RealAccountGateway::with_transport(
            http,
            Box::new(SharedStore(store_view.clone())),
            settings_on_port(49166),
            Box::new(probe.clone()),
            BrowserHandle::new(CallbackBrowser {
                mode: CallbackMode::Valid,
                seen: Arc::new(StdMutex::new(Vec::new())),
            }),
        );
        let identity = AccountIdentity::new("existing_id", "olyvo_google_existing_id");
        let outcome = gw.authorize(AccountProvider::Google, "new@example.com", Some(identity));
        let AuthorizeOutcome::Succeeded {
            account_id, remote, ..
        } = outcome
        else {
            panic!("expected success: {outcome:?}");
        };
        assert_eq!(account_id, "existing_id");
        assert_eq!(remote, "olyvo_google_existing_id");
        assert_eq!(
            store_view
                .refresh_for(olyvo_credentials::Provider::Google, "existing_id")
                .as_deref(),
            Some(REFRESH_SENTINEL)
        );
        assert_eq!(
            store_view.list().unwrap().len(),
            1,
            "reauth must not copy credentials"
        );
        assert!(probe.calls.lock().unwrap()[0].0 == remote);
    }

    #[test]
    fn cached_access_token_is_reused_by_later_probes() {
        let http = MockHttp::default();
        http.reply(
            200,
            &format!(
                r#"{{"access_token":"{ACCESS_SENTINEL}","token_type":"Bearer","expires_in":3600,"refresh_token":"{ROTATED_SENTINEL}"}}"#
            ),
        );
        let store_view = Arc::new(MemoryStore::new());
        let key = CredentialKey::new(olyvo_credentials::Provider::Google, "cache_acct").unwrap();
        store_view
            .save(
                CredentialRecord::new(
                    key,
                    "user@example.com",
                    olyvo_credentials::SecretString::from_static(REFRESH_SENTINEL),
                    vec!["scope.one".to_owned()],
                    "registered-client-google",
                )
                .unwrap(),
            )
            .unwrap();
        let probe = RecordingProbe::default();
        let gw = RealAccountGateway::with_transport(
            http.clone(),
            Box::new(SharedStore(store_view.clone())),
            settings(),
            Box::new(probe.clone()),
            BrowserHandle::new(CallbackBrowser {
                mode: CallbackMode::Noop,
                seen: Arc::new(StdMutex::new(Vec::new())),
            }),
        );
        for _ in 0..3 {
            let outcome = gw.probe_live("olyvo_google_cache_acct", "cache_acct");
            assert!(
                matches!(outcome, ProbeOutcome::Connected { .. }),
                "unexpected outcome: {outcome:?}"
            );
        }
        assert_eq!(
            http.fields().len(),
            1,
            "cached token must avoid repeat refreshes"
        );
        assert_eq!(store_view.list().unwrap().len(), 1);
    }

    #[test]
    fn internal_and_malformed_callback_errors_do_not_blame_the_provider() {
        for (error, expected) in [
            (OAuthError::Entropy, "Olyvo 本机授权流程发生内部错误"),
            (
                OAuthError::Internal("loopback"),
                "Olyvo 本机授权流程发生内部错误",
            ),
            (
                OAuthError::RevokeRejected { status: 503 },
                "Olyvo 本机授权流程发生内部错误",
            ),
            (
                OAuthError::MalformedCallback("missing code"),
                "回调内容不完整或无法识别",
            ),
        ] {
            let failure = classify_oauth(&error).onboarding();
            assert!(failure.happened().contains(expected), "{error:?}");
            assert!(!failure.happened().contains("提供方拒绝了令牌请求"));
        }
    }

    impl std::fmt::Debug for MockHttp {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("MockHttp")
                .field("responses", &self.responses.lock().unwrap().len())
                .field("requests", &self.requests.lock().unwrap().len())
                .finish()
        }
    }

    impl std::fmt::Debug for RecordingProbe {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("RecordingProbe")
                .field("calls", &self.calls.lock().unwrap().len())
                .finish()
        }
    }

    trait RefreshFor {
        fn refresh_for(
            &self,
            provider: olyvo_credentials::Provider,
            account_id: &str,
        ) -> Option<String>;
    }

    impl RefreshFor for MemoryStore {
        fn refresh_for(
            &self,
            provider: olyvo_credentials::Provider,
            account_id: &str,
        ) -> Option<String> {
            let key = CredentialKey::new(provider, account_id).ok()?;
            self.load(&key)
                .ok()
                .flatten()
                .map(|record| record.refresh_token().expose().to_owned())
        }
    }
}
