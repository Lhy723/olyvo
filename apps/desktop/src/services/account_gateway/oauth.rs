use super::{AccountProvider, ConfigurationFailure, GatewayFailure};
use olyvo_oauth::{BrowserError, BrowserOpener, Provider, ProviderConfig, SecretString};
use std::{collections::BTreeMap, fmt, sync::Arc};

const CLIENT_ID_ENV: &str = "OLYVO_OAUTH_{PROVIDER}_CLIENT_ID";
const REDIRECT_URI_ENV: &str = "OLYVO_OAUTH_{PROVIDER}_REDIRECT_URI";
const FIXED_PORT_ENV: &str = "OLYVO_OAUTH_{PROVIDER}_PORT";
const GOOGLE_PUBLIC_SECRET_ENV: &str = "OLYVO_OAUTH_GOOGLE_CLIENT_SECRET";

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
pub fn parse_loopback_redirect(uri: &str) -> Result<Option<u16>, ConfigurationFailure> {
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

pub(super) fn load_settings() -> BTreeMap<AccountProvider, ProviderSettings> {
    AccountProvider::ALL
        .into_iter()
        .filter_map(|provider| {
            ProviderSettings::from_env(provider)
                .ok()
                .map(|s| (provider, s))
        })
        .collect()
}

pub(super) fn credential_provider(provider: AccountProvider) -> olyvo_credentials::Provider {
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

pub(super) fn provider_config(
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
