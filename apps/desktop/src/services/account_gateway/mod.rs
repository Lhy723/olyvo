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
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

use olyvo_credentials::{
    CredentialError, CredentialKey, CredentialRecord, CredentialStore, KeychainStore,
};
use olyvo_domain::now_unix_secs;
use olyvo_oauth::{
    AUTHORIZATION_TIMEOUT, HttpTransport, OAuthClient, REFRESH_SKEW, RevokeOutcome, SecretString,
    UreqTransport,
};
use olyvo_rclone::ManagedError;

pub(crate) use crate::models::accounts_contract::*;
use crate::models::accounts_model::{AccountProvider, OnboardingFailure};

mod helpers;
mod oauth;
mod probe;

#[cfg(test)]
mod tests;

pub(crate) use oauth::{BrowserHandle, ProviderSettings};
// Test-only surface: `parse_loopback_redirect` documents the accepted redirect
// shapes for the loopback listener, and only the gateway tests call it.
#[cfg(test)]
pub(crate) use oauth::parse_loopback_redirect;
pub(crate) use probe::{ManagedProbe, RealManagedProbe};

use self::helpers::{
    cache_lock, classify_credential, classify_managed, classify_oauth, display_email,
    generate_account_id, lock, seconds_since_epoch,
};
use self::oauth::{credential_provider, load_settings, provider_config};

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

struct ManagedProbeInput {
    provider: AccountProvider,
    token: SecretString,
    expires_at: SystemTime,
    client_id: String,
}

impl<T: HttpTransport> RealAccountGateway<T> {
    fn managed_probe_input(
        &self,
        remote: &str,
        account_id: &str,
    ) -> Result<ManagedProbeInput, OnboardingFailure> {
        let provider = AccountProvider::ALL
            .into_iter()
            .find(|provider| remote.starts_with(provider.remote_prefix()))
            .ok_or(OnboardingFailure::InvalidCallback {
                reason: "invalid remote name",
            })?;
        let key = CredentialKey::new(credential_provider(provider), account_id).map_err(|_| {
            OnboardingFailure::InvalidCallback {
                reason: "invalid account id",
            }
        })?;
        let record = self
            .credentials
            .load(&key)
            .map_err(|error| classify_credential(&error).onboarding())?
            .ok_or(OnboardingFailure::ReauthorizationRequired)?;
        let settings = self
            .settings
            .get(&provider)
            .ok_or(OnboardingFailure::MissingClientId)?;
        let fresh = self
            .access_for(provider, remote, &key, &record, settings)
            .map_err(|failure| failure.onboarding())?;
        Ok(ManagedProbeInput {
            provider,
            token: fresh.token,
            expires_at: fresh.expires_at,
            client_id: settings.client_id.clone(),
        })
    }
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
            probe_at_unix: now_unix_secs(),
        }
    }

    fn probe_live(&self, remote: &str, account_id: &str) -> ProbeOutcome {
        let input = match self.managed_probe_input(remote, account_id) {
            Ok(input) => input,
            Err(failure) => {
                return ProbeOutcome::Failed {
                    remote: remote.to_owned(),
                    failure,
                };
            }
        };
        if let Err(error) = self.probe.probe(
            remote,
            input.provider,
            account_id,
            input.token.expose(),
            input.expires_at,
            &input.client_id,
        ) {
            cache_lock(&self.access_cache).remove(remote);
            return ProbeOutcome::Failed {
                remote: remote.to_owned(),
                failure: classify_managed(&error).onboarding(),
            };
        }
        ProbeOutcome::Connected {
            remote: remote.to_owned(),
            at_unix: now_unix_secs(),
        }
    }

    fn probe_quota(&self, remote: &str, account_id: &str) -> ManagedQuotaOutcome {
        let input = match self.managed_probe_input(remote, account_id) {
            Ok(input) => input,
            Err(failure) => return ManagedQuotaOutcome::Failed(failure),
        };
        match self.probe.probe_quota(
            remote,
            input.provider,
            account_id,
            input.token.expose(),
            input.expires_at,
            &input.client_id,
        ) {
            Ok(olyvo_rclone::StorageAboutOutcome::Available(quota)) => {
                ManagedQuotaOutcome::Available(ManagedQuota {
                    used_bytes: quota.used_bytes,
                    total_bytes: quota.total_bytes,
                    free_bytes: quota.free_bytes,
                    other_bytes: quota.other_bytes,
                    trashed_bytes: quota.trashed_bytes,
                })
            }
            Ok(olyvo_rclone::StorageAboutOutcome::Unsupported) => ManagedQuotaOutcome::Unsupported,
            Err(olyvo_rclone::ManagedError::Rclone(olyvo_rclone::RcloneFailure::TimedOut {
                ..
            })) => ManagedQuotaOutcome::TimedOut,
            Err(error) => ManagedQuotaOutcome::Failed(classify_managed(&error).onboarding()),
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

/// Production gateway with the macOS data-protection Keychain store.
pub fn production_gateway() -> RealAccountGateway<UreqTransport> {
    RealAccountGateway::new(Box::new(KeychainStore::new()))
}
