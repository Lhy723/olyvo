//! Dependency-free account gateway contract.
//!
//! ADR-0015 makes ADR-0013 (app-owned `rclone authorize` + `0600`
//! `rclone.conf`) the only v1 desktop OAuth path. The Keychain/`olyvo-oauth`
//! implementation therefore lives behind the opt-in `keychain-oauth` Cargo
//! feature; this module keeps the types the shell needs — outcomes, typed
//! failures, the [`AccountGateway`] seam and the fixed user-facing strings —
//! free of `olyvo-credentials`/`olyvo-oauth`, so the default build compiles
//! without either crate.
//!
//! With the feature off, `production_gateway` returns a `DisabledAccountGateway`
//! that answers every call with a typed `ConfigurationFailure::FeatureDisabled`
//! instead of pretending to connect.

use crate::models::accounts_model::{AccountProvider, OnboardingFailure};

/// Placeholder notice shown for legacy env-based managed OAuth mode.
#[allow(dead_code)]
pub const PLACEHOLDER_NOTICE: &str = "OAuth 客户端配置占位：尚未配置 OAuth client ID；请提供 provider 应用注册信息。当前不会打开浏览器，也不会保存凭据。";
pub const MISSING_CLIENT_ID_MESSAGE: &str =
    "尚未配置 OAuth client ID；请提供 provider 应用注册信息。没有打开浏览器，也没有保存凭据。";
pub const MISSING_REDIRECT_MESSAGE: &str = "尚未配置与此应用注册一致的 redirect URI；请提供 provider 应用注册信息。没有打开浏览器，也没有保存凭据。";
pub const SIGNED_BUILD_MESSAGE: &str = "受保护 Keychain 写入探测失败（OSStatus -34018）。当前构建没有数据保护权限，因此没有打开浏览器，也没有保存任何凭据。";
pub const SIGNED_BUILD_NEXT: &str = "下一步：安装带有数据保护 Keychain entitlement 和匹配 provisioning profile 的签名 .app，然后重新打开账号页；当前没有 plaintext 回退。";
pub const CONFIG_NEXT: &str = "下一步：为所选提供方配置已批准的 client ID 与注册一致的 redirect URI；不要手动填入客户端密钥。";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(feature = "keychain-oauth"), allow(dead_code))]
pub enum ConfigurationFailure {
    MissingClientId,
    MissingRedirectUri,
    /// This build was compiled without the `keychain-oauth` feature (ADR-0015).
    #[cfg_attr(feature = "keychain-oauth", allow(dead_code))]
    FeatureDisabled,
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
#[cfg_attr(not(feature = "keychain-oauth"), allow(dead_code))]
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
            Self::Configuration(ConfigurationFailure::FeatureDisabled) => {
                OnboardingFailure::FeatureDisabled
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
            Self::Configuration(ConfigurationFailure::FeatureDisabled) => {
                FEATURE_DISABLED_MESSAGE.to_owned()
            }
            Self::Credential(failure) | Self::OAuth(failure) | Self::Managed(failure) => {
                failure.happened()
            }
        }
    }

    pub fn next_step(&self) -> &'static str {
        match self {
            Self::Configuration(ConfigurationFailure::FeatureDisabled) => FEATURE_DISABLED_NEXT,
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
#[cfg_attr(not(feature = "keychain-oauth"), allow(dead_code))]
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
#[cfg_attr(not(feature = "keychain-oauth"), allow(dead_code))]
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
pub struct ManagedQuota {
    pub used_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
    pub free_bytes: Option<u64>,
    pub other_bytes: Option<u64>,
    pub trashed_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManagedQuotaOutcome {
    Available(ManagedQuota),
    Unsupported,
    TimedOut,
    Failed(OnboardingFailure),
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(feature = "keychain-oauth"), allow(dead_code))]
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
    /// Read-only managed `rclone about`; gateways without quota support report
    /// `Unsupported` rather than inventing capacity.
    fn probe_quota(&self, _remote: &str, _account_id: &str) -> ManagedQuotaOutcome {
        ManagedQuotaOutcome::Unsupported
    }
    fn disconnect(&self, remote: &str, account_id: &str) -> DisconnectOutcome;
}

/// User-facing text for a build compiled without `keychain-oauth`.
pub const FEATURE_DISABLED_MESSAGE: &str = "当前构建未启用 Keychain OAuth（ADR-0015）；桌面端 OAuth 由 ADR-0013 的「应用独占配置 + 快捷连接」提供，此入口不会打开浏览器，也不会保存任何凭据。";
/// Next step for a build compiled without `keychain-oauth`.
pub const FEATURE_DISABLED_NEXT: &str = "下一步：使用「添加网盘 → 快捷连接」完成 OAuth；只有带 provisioning profile 的签名构建才需要启用 `keychain-oauth` feature。";

/// The gateway this build uses.
///
/// `keychain-oauth` selects the real Keychain/`olyvo-oauth` implementation;
/// the default build returns a typed disabled stub so the Accounts route stays
/// honest without compiling the blocked path.
pub fn production_gateway() -> std::sync::Arc<dyn AccountGateway> {
    #[cfg(feature = "keychain-oauth")]
    {
        std::sync::Arc::new(crate::services::account_gateway::production_gateway())
    }
    #[cfg(not(feature = "keychain-oauth"))]
    {
        std::sync::Arc::new(DisabledAccountGateway)
    }
}

/// Stub gateway for builds without the `keychain-oauth` feature.
#[cfg(not(feature = "keychain-oauth"))]
#[derive(Debug, Clone, Copy, Default)]
pub struct DisabledAccountGateway;

#[cfg(not(feature = "keychain-oauth"))]
impl AccountGateway for DisabledAccountGateway {
    fn probe_credentials(&self) -> Result<(), GatewayFailure> {
        Err(GatewayFailure::Configuration(
            ConfigurationFailure::FeatureDisabled,
        ))
    }

    fn authorize(
        &self,
        _provider: AccountProvider,
        _email_hint: &str,
        _existing: Option<AccountIdentity>,
    ) -> AuthorizeOutcome {
        AuthorizeOutcome::Failed {
            step: GatewayStep::CredentialGate,
            failure: GatewayFailure::Configuration(ConfigurationFailure::FeatureDisabled),
        }
    }

    fn probe_live(&self, remote: &str, _account_id: &str) -> ProbeOutcome {
        ProbeOutcome::Failed {
            remote: remote.to_owned(),
            failure: OnboardingFailure::FeatureDisabled,
        }
    }

    fn disconnect(&self, remote: &str, _account_id: &str) -> DisconnectOutcome {
        DisconnectOutcome::Failed {
            remote: remote.to_owned(),
            failure: OnboardingFailure::FeatureDisabled,
        }
    }
}
