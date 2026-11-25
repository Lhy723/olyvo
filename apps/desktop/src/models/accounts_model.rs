//! Pure account and onboarding model for O5.
//!
//! O5 is an honest UI/state slice: this module never talks to a provider, a
//! Keychain or the network. A provider choice is an approved configuration
//! template, and an account is only `Connected` after a caller supplies a
//! successful live probe result. No access token, refresh token, client secret
//! or other secret type is representable here.
//!
//! OAuth, Keychain and managed-rclone work happens behind the injected gateway
//! (see `account_gateway`); this reducer only handles safe identifiers and
//! user-facing state.

use std::fmt;

/// The three providers with approved onboarding scopes in ADR-0009.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AccountProvider {
    Google,
    OneDrive,
    Dropbox,
}

impl AccountProvider {
    pub const ALL: [Self; 3] = [Self::Google, Self::OneDrive, Self::Dropbox];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Google => "google",
            Self::OneDrive => "onedrive",
            Self::Dropbox => "dropbox",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Google => "Google Drive",
            Self::OneDrive => "OneDrive",
            Self::Dropbox => "Dropbox",
        }
    }

    /// Stable managed remote prefix from ADR-0009 (`olyvo_<p>_<id>`).
    pub fn remote_prefix(self) -> &'static str {
        match self {
            Self::Google => "olyvo_google_",
            Self::OneDrive => "olyvo_onedrive_",
            Self::Dropbox => "olyvo_dropbox_",
        }
    }

    /// Readable, approved scope text for the consent screen. The full scope
    /// strings are kept in `olyvo-oauth`; the UI carries only display copy and
    /// the connector checks the underlying `ProviderConfig` scopes before a real
    /// browser flow is ever started.
    pub fn scope_summary(self) -> &'static str {
        match self {
            Self::Google => "只读浏览 Drive 文件；不能写入 Google Drive。",
            Self::OneDrive => "读取文件，并只把用户明确选择的文件写入复制目标；不能删除或移动。",
            Self::Dropbox => "读取文件，并只把用户明确选择的文件写入复制目标；不能删除或移动。",
        }
    }

    pub fn consent_detail(self) -> &'static str {
        match self {
            Self::Google => {
                "Google 仅请求 drive.readonly。Olyvo 没有 Google 写入范围，复制到 Google 仍需导入的 rclone 目标。"
            }
            Self::OneDrive => {
                "OneDrive 请求 Files.Read 与 Files.ReadWrite：写范围仅用于复制目标。删除、移动、覆盖由代码和 argv 强制禁止，不由 OAuth 范围保证。"
            }
            Self::Dropbox => {
                "Dropbox 请求 files.content.read 与 files.content.write：写范围仅用于复制目标。删除、移动、覆盖由代码和 argv 强制禁止，不由 OAuth 范围保证。"
            }
        }
    }
}

/// Consent copy shared by every provider (SECURITY.md "consent screen").
pub const CONSENT_NOTICE: &str = "Olyvo 没有服务器。刷新令牌仅存于本机受保护 Keychain，访问令牌只在内存中；断开连接会删除本机凭据并尽力在提供方撤销。卸载应用不会自动删除 Keychain 项。";
pub const NO_DELETE_NOTICE: &str = "Olyvo 只使用 copy/copyto 与 --ignore-existing：不会删除、移动、覆盖或同步任何文件；OneDrive/Dropbox 的宽泛写范围仅用于复制目标。";

/// Approved display scope strings. These are the exact approved tokens from
/// ADR-0009; the real `ProviderConfig::default_scopes()` remains the authority
/// for an actual authorization request.
#[allow(dead_code)]
pub fn approved_scopes(provider: AccountProvider) -> &'static [&'static str] {
    match provider {
        AccountProvider::Google => &["https://www.googleapis.com/auth/drive.readonly"],
        AccountProvider::OneDrive => &[
            "Files.Read",
            "Files.ReadWrite",
            "offline_access",
            "User.Read",
        ],
        AccountProvider::Dropbox => &[
            "account_info.read",
            "files.metadata.read",
            "files.content.read",
            "files.content.write",
        ],
    }
}

/// Whether a scope is in the approved set. Used by connector tests and by the
/// consent rendering test to prevent an unapproved write scope from appearing.
#[allow(dead_code)]
pub fn is_approved_scope(provider: AccountProvider, scope: &str) -> bool {
    approved_scopes(provider).contains(&scope)
}

/// A sign-in attempt currently visible in the UI. Never holds a token, code,
/// state or client secret; the service owns those opaquely.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OnboardingPhase {
    Idle,
    CheckingCredentialStore,
    WaitingForBrowser {
        provider: AccountProvider,
        email_hint: String,
    },
    Failed(OnboardingFailure),
    Connected {
        account_id: String,
        email: String,
    },
}

impl OnboardingPhase {
    pub fn is_waiting(&self) -> bool {
        matches!(self, Self::WaitingForBrowser { .. })
    }
}

/// Error classes from the O2/O3/O4 boundaries. Every variant carries only
/// safe identifiers/counts; no provider body, stderr, URL or token is kept.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OnboardingFailure {
    CredentialBlocked {
        status: Option<i32>,
    },
    CredentialUnavailable,
    ReauthorizationRequired,
    ConsentRequired {
        code: String,
    },
    NetworkRetryable,
    RcloneMissing,
    ProviderRejected {
        code: String,
    },
    InternalError,
    InvalidCallback {
        reason: &'static str,
    },
    MalformedCallback,
    BrowserUnavailable,
    Configuration,
    MissingClientId,
    MissingRedirectUri,
    /// This build was compiled without the `keychain-oauth` feature (ADR-0015).
    FeatureDisabled,
}

impl OnboardingFailure {
    /// Headline shown in an Alert.
    pub fn title(&self) -> &'static str {
        match self {
            Self::CredentialBlocked { .. } | Self::CredentialUnavailable => "凭据无法安全保存",
            Self::ReauthorizationRequired => "账号需要重新授权",
            Self::ConsentRequired { .. } => "需要额外同意或管理员批准",
            Self::NetworkRetryable => "网络暂时不可用",
            Self::RcloneMissing => "未检测到 rclone",
            Self::ProviderRejected { .. } => "提供方拒绝了授权请求",
            Self::InternalError => "Olyvo 内部错误",
            Self::InvalidCallback { .. } | Self::MalformedCallback => "授权回调被拒绝",
            Self::BrowserUnavailable => "无法打开系统浏览器",
            Self::Configuration
            | Self::MissingClientId
            | Self::MissingRedirectUri
            | Self::FeatureDisabled => "当前构建不能开始授权",
        }
    }

    /// What happened, without raw provider or system output.
    pub fn happened(&self) -> String {
        match self {
            Self::CredentialBlocked { status: Some(-34018) } => {
                crate::models::accounts_contract::SIGNED_BUILD_MESSAGE.to_owned()
            }
            Self::CredentialBlocked { status: Some(code) } => format!(
                "受保护 Keychain 写入探测失败（OSStatus {code}）。当前构建没有数据保护权限，因此没有打开浏览器，也没有保存任何凭据。"
            ),
            Self::CredentialBlocked { status: None } => {
                "受保护 Keychain 写入探测失败。当前构建没有数据保护权限，因此没有打开浏览器，也没有保存任何凭据。".to_owned()
            }
            Self::CredentialUnavailable => {
                "本机 Keychain 当前不可用或已锁定；没有写入任何凭据，也没有打开浏览器。".to_owned()
            }
            Self::ReauthorizationRequired => {
                "已保存的授权不再有效（invalid_grant / access_denied）。没有自动重试，也没有创建新凭据。".to_owned()
            }
            Self::ConsentRequired { code } => format!(
                "提供方要求额外同意或管理员批准（{code}）；账号未连接，未写入任何凭据。"
            ),
            Self::NetworkRetryable => {
                "连接提供方时网络超时或提供方暂时不可用；账号未连接，也没有写入任何凭据。".to_owned()
            }
            Self::RcloneMissing => {
                "本机没有可用的 rclone；无法完成 live probe，账号不能显示为已连接。".to_owned()
            }
            Self::ProviderRejected { code } => format!(
                "提供方拒绝了令牌请求（{code}）；账号未连接，未写入任何凭据。"
            ),
            Self::InternalError => {
                "Olyvo 本机授权流程发生内部错误；账号未连接，未写入任何凭据。".to_owned()
            }
            Self::MalformedCallback => {
                "回调内容不完整或无法识别；本地监听已关闭，没有交换授权码，也没有保存凭据。".to_owned()
            }
            Self::InvalidCallback { reason } => format!(
                "回调未通过校验（{reason}）；本地监听已关闭，没有交换授权码，也没有保存凭据。"
            ),
            Self::BrowserUnavailable => {
                "系统浏览器未能打开；没有发起授权，也没有写入任何凭据。".to_owned()
            }
            Self::Configuration => {
                "当前构建没有已批准的提供方客户端配置；没有发起授权，也没有写入任何凭据。".to_owned()
            }
            Self::MissingClientId => {
                crate::models::accounts_contract::MISSING_CLIENT_ID_MESSAGE.to_owned()
            }
            Self::MissingRedirectUri => {
                crate::models::accounts_contract::MISSING_REDIRECT_MESSAGE.to_owned()
            }
            Self::FeatureDisabled => crate::models::accounts_contract::FEATURE_DISABLED_MESSAGE.to_owned(),
        }
    }

    /// What state was preserved and what the user should do next.
    pub fn next_step(&self) -> &'static str {
        match self {
            Self::CredentialBlocked {
                status: Some(-34018),
            } => crate::models::accounts_contract::SIGNED_BUILD_NEXT,
            Self::CredentialBlocked { .. } => {
                "下一步：安装带有数据保护 Keychain entitlement 和匹配 provisioning profile 的签名 .app，然后重新打开账号页；当前没有 plaintext 回退。"
            }
            Self::CredentialUnavailable => {
                "下一步：解锁 Mac、确认当前用户登录会话可访问 Keychain，然后重试；不会写入明文文件。"
            }
            Self::ReauthorizationRequired => {
                "下一步：在该账号卡片点击“重新授权”；旧凭据不会被自动覆盖。"
            }
            Self::ConsentRequired { .. } => {
                "下一步：联系账号管理员批准所用权限，或使用被允许的账号重新授权。"
            }
            Self::NetworkRetryable => "下一步：检查网络后重试；重复点击不会覆盖已有账号。",
            Self::RcloneMissing => {
                "下一步：安装 rclone ≥ 1.76.0 后重新检测；在 live probe 成功前不能标记已连接。"
            }
            Self::ProviderRejected { .. } => {
                "下一步：检查提供方注册与权限配置后重试；不要手动填入客户端密钥。"
            }
            Self::InternalError => {
                "下一步：重启 Olyvo 后重试；如果没有改善，请报告此问题，不要手动修改凭据。"
            }
            Self::MalformedCallback => {
                "下一步：从 Olyvo 重新发起授权，不要复用浏览器中的旧回调链接。"
            }
            Self::InvalidCallback { .. } => "下一步：重新开始授权；不要复用浏览器中的回调链接。",
            Self::BrowserUnavailable => {
                "下一步：确认默认浏览器可用后重试；不会在应用内展示授权页。"
            }
            Self::Configuration => {
                "下一步：等待带有已批准客户端注册与签名渠道的构建；不要手动填入客户端密钥。"
            }
            Self::MissingClientId | Self::MissingRedirectUri => {
                crate::models::accounts_contract::CONFIG_NEXT
            }
            Self::FeatureDisabled => crate::models::accounts_contract::FEATURE_DISABLED_NEXT,
        }
    }

    pub fn retryable(&self) -> bool {
        matches!(
            self,
            Self::NetworkRetryable
                | Self::ReauthorizationRequired
                | Self::ConsentRequired { .. }
                | Self::InvalidCallback { .. }
                | Self::BrowserUnavailable
                | Self::ProviderRejected { .. }
                | Self::InternalError
                | Self::MalformedCallback
        )
    }
}

impl fmt::Display for OnboardingFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.happened())
    }
}

/// Live probe evidence for one account. A stored credential is never enough:
/// only `Success` can produce a `Connected` card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeStatus {
    Never,
    Checking,
    Success {
        at_unix: u64,
    },
    Failed(OnboardingFailure),
    /// rclone reported no such remote. Only this outcome may trigger cleanup.
    Missing,
}

/// Display-only account card. It has no secret fields and no token accessor.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub struct ManagedAccount {
    pub account_id: String,
    pub provider: AccountProvider,
    pub display_name: String,
    pub remote: String,
    pub scope_summary: &'static str,
    pub probe: ProbeStatus,
    pub indexing_enabled: bool,
    pub needs_reauth: bool,
}

impl ManagedAccount {
    /// True only after a successful live probe; `needs_reauth` suppresses the
    /// connected badge after a later auth failure.
    pub fn is_connected(&self) -> bool {
        matches!(self.probe, ProbeStatus::Success { .. }) && !self.needs_reauth
    }

    pub fn probe_label(&self) -> &'static str {
        if self.needs_reauth {
            "需要重新授权"
        } else {
            match &self.probe {
                ProbeStatus::Never => "未验证：尚无 live probe",
                ProbeStatus::Checking => "正在 live probe…",
                ProbeStatus::Success { .. } => "已通过 live probe",
                ProbeStatus::Failed(OnboardingFailure::RcloneMissing) => "rclone 不可用，未验证",
                ProbeStatus::Failed(_) => "live probe 失败，未验证",
                ProbeStatus::Missing => "云端账号不存在，未连接",
            }
        }
    }
}

/// Pure reducer state. The reducer never starts a browser or writes a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountsState {
    pub accounts: Vec<ManagedAccount>,
    pub onboarding: OnboardingPhase,
    /// Set when the credential gate returned a blocked error; the browser must
    /// not open until a fresh gate check succeeds.
    pub browser_allowed: bool,
    pub selected_provider: Option<AccountProvider>,
    pub pending_email_hint: String,
    pub last_disconnect: Option<String>,
    /// Identity to reuse for the authorization started by a reauth request.
    /// Consumed on success; cleared on cancel/failure/new sign-in.
    pub reauth_identity: Option<crate::models::accounts_contract::AccountIdentity>,
}

impl Default for AccountsState {
    fn default() -> Self {
        Self {
            accounts: Vec::new(),
            onboarding: OnboardingPhase::Idle,
            browser_allowed: false,
            selected_provider: None,
            pending_email_hint: String::new(),
            last_disconnect: None,
            reauth_identity: None,
        }
    }
}

/// An account shell created from an existing local rclone/Keychain entry is
/// deliberately unverified: it is display data only, never connected evidence.
pub fn account_shell_from_remote(remote: &str) -> Option<ManagedAccount> {
    let provider = AccountProvider::ALL
        .into_iter()
        .find(|provider| remote.starts_with(provider.remote_prefix()))?;
    let account_id = remote
        .strip_prefix(provider.remote_prefix())
        .unwrap_or_default()
        .to_owned();
    if account_id.is_empty() {
        return None;
    }
    Some(ManagedAccount {
        account_id,
        provider,
        display_name: remote.to_owned(),
        remote: remote.to_owned(),
        scope_summary: provider.scope_summary(),
        probe: ProbeStatus::Never,
        indexing_enabled: false,
        needs_reauth: false,
    })
}

/// Commands and events are plain values so every state transition is testable
/// without a window, a process, a socket or a Keychain.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountsCommand {
    SelectProvider(AccountProvider),
    StartOnboarding {
        provider: AccountProvider,
        email_hint: String,
    },
    CancelOnboarding,
    RetryOnboarding,
    CredentialGatePassed,
    CredentialGateFailed(OnboardingFailure),
    BrowserOpened,
    BrowserFailed,
    CallbackRejected {
        reason: &'static str,
    },
    Succeeded {
        account_id: String,
        email: String,
        remote: String,
    },
    Reauthorized {
        account_id: String,
        email: String,
        remote: String,
        probe_at_unix: u64,
    },
    Failed(OnboardingFailure),
    ProbeStarted {
        remote: String,
    },
    ProbeSucceeded {
        remote: String,
        at_unix: u64,
    },
    ProbeFailed {
        remote: String,
        failure: OnboardingFailure,
    },
    ProbeMissing {
        remote: String,
    },
    SetIndexing {
        remote: String,
        enabled: bool,
    },
    Reauth {
        remote: String,
        account_id: String,
    },
    Disconnect {
        remote: String,
    },
    Disconnected {
        remote: String,
        revoke: String,
    },
    DismissFailure,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountsEffect {
    CheckCredentialStore,
    OpenBrowser {
        provider: AccountProvider,
        email_hint: String,
    },
    ProbeLive {
        remote: String,
    },
    Reauth {
        remote: String,
        account_id: String,
    },
    Disconnect {
        remote: String,
        account_id: String,
    },
}

impl AccountsState {
    pub fn apply(&mut self, command: AccountsCommand) -> Vec<AccountsEffect> {
        match command {
            AccountsCommand::SelectProvider(provider) => {
                self.selected_provider = Some(provider);
                Vec::new()
            }
            AccountsCommand::StartOnboarding {
                provider,
                email_hint,
            } => {
                self.selected_provider = Some(provider);
                self.pending_email_hint = email_hint;
                self.browser_allowed = false;
                self.reauth_identity = None;
                self.onboarding = OnboardingPhase::CheckingCredentialStore;
                vec![AccountsEffect::CheckCredentialStore]
            }
            AccountsCommand::CredentialGatePassed => {
                self.browser_allowed = true;
                if matches!(self.onboarding, OnboardingPhase::CheckingCredentialStore) {
                    self.onboarding = OnboardingPhase::Idle;
                    let Some(provider) = self.selected_provider else {
                        return Vec::new();
                    };
                    let email_hint = self.pending_email_hint.clone();
                    return vec![AccountsEffect::OpenBrowser {
                        provider,
                        email_hint,
                    }];
                }
                Vec::new()
            }
            AccountsCommand::CredentialGateFailed(failure) => {
                self.browser_allowed = false;
                self.reauth_identity = None;
                self.onboarding = OnboardingPhase::Failed(failure.clone());
                Vec::new()
            }
            AccountsCommand::BrowserOpened => {
                if !self.browser_permitted() {
                    return Vec::new();
                }
                if let Some(provider) = self.selected_provider {
                    self.onboarding = OnboardingPhase::WaitingForBrowser {
                        provider,
                        email_hint: self.pending_email_hint.clone(),
                    };
                }
                Vec::new()
            }
            AccountsCommand::BrowserFailed => {
                self.browser_allowed = false;
                self.onboarding = OnboardingPhase::Failed(OnboardingFailure::BrowserUnavailable);
                Vec::new()
            }
            AccountsCommand::CallbackRejected { reason } => {
                self.browser_allowed = false;
                self.onboarding =
                    OnboardingPhase::Failed(OnboardingFailure::InvalidCallback { reason });
                Vec::new()
            }
            AccountsCommand::Succeeded {
                account_id,
                email,
                remote,
            } => {
                self.browser_allowed = false;
                self.onboarding = OnboardingPhase::Connected {
                    account_id: account_id.clone(),
                    email: email.clone(),
                };
                // Freshly authorized is *not* connected: the live probe decides.
                // Reauth updates the existing card in place; a new sign-in seeds
                // one unverified shell and requests ProbeLive.
                let effects = self.seed_account_shell(&remote);
                if let Some(account) = self.accounts.iter_mut().find(|a| a.remote == remote) {
                    account.account_id = account_id;
                    account.display_name = email;
                }
                self.reauth_identity = None;
                effects
            }
            AccountsCommand::Reauthorized {
                account_id,
                email,
                remote,
                probe_at_unix,
            } => {
                self.browser_allowed = false;
                self.onboarding = OnboardingPhase::Connected {
                    account_id: account_id.clone(),
                    email: email.clone(),
                };
                let was_reauth = self.reauth_identity.take();
                let account = self.accounts.iter_mut().find(|a| {
                    a.remote == remote
                        || was_reauth.as_ref().is_some_and(|id| a.remote == id.remote)
                });
                if let Some(account) = account {
                    account.account_id = account_id;
                    account.display_name = email;
                    account.needs_reauth = false;
                    // The gateway already completed the managed live probe
                    // before returning success; use that evidence directly.
                    account.probe = ProbeStatus::Success {
                        at_unix: probe_at_unix,
                    };
                }
                Vec::new()
            }
            AccountsCommand::Failed(failure) => {
                // A failure invalidates any previously granted browser
                // permission. Even retryable failures must go through a fresh
                // `CredentialGatePassed`; no OpenBrowser is emitted here.
                self.browser_allowed = false;
                self.reauth_identity = None;
                self.onboarding = OnboardingPhase::Failed(failure);
                Vec::new()
            }
            AccountsCommand::CancelOnboarding => {
                self.browser_allowed = false;
                self.reauth_identity = None;
                self.onboarding = OnboardingPhase::Idle;
                Vec::new()
            }
            AccountsCommand::RetryOnboarding => {
                if self.selected_provider.is_none() {
                    return Vec::new();
                }
                self.browser_allowed = false;
                self.reauth_identity = None;
                self.onboarding = OnboardingPhase::CheckingCredentialStore;
                vec![AccountsEffect::CheckCredentialStore]
            }
            AccountsCommand::ProbeStarted { remote } => {
                self.set_probe(remote, ProbeStatus::Checking);
                Vec::new()
            }
            AccountsCommand::ProbeSucceeded { remote, at_unix } => {
                self.set_probe(remote.clone(), ProbeStatus::Success { at_unix });
                if let Some(account) = self.accounts.iter_mut().find(|a| a.remote == remote) {
                    account.needs_reauth = false;
                }
                Vec::new()
            }
            AccountsCommand::ProbeFailed { remote, failure } => {
                self.set_probe(remote.clone(), ProbeStatus::Failed(failure.clone()));
                if failure == OnboardingFailure::ReauthorizationRequired
                    && let Some(account) = self.accounts.iter_mut().find(|a| a.remote == remote)
                {
                    account.needs_reauth = true;
                }
                Vec::new()
            }
            AccountsCommand::ProbeMissing { remote } => {
                self.set_probe(remote, ProbeStatus::Missing);
                Vec::new()
            }
            AccountsCommand::SetIndexing { remote, enabled } => {
                if let Some(account) = self.accounts.iter_mut().find(|a| a.remote == remote) {
                    account.indexing_enabled = enabled;
                }
                Vec::new()
            }
            AccountsCommand::Reauth { remote, .. } => {
                let Some(account) = self.accounts.iter().find(|a| a.remote == remote) else {
                    return Vec::new();
                };
                let provider = account.provider;
                let account_id = account.account_id.clone();
                self.pending_email_hint = account.display_name.clone();
                self.selected_provider = Some(provider);
                self.browser_allowed = false;
                self.onboarding = OnboardingPhase::CheckingCredentialStore;
                // Reauth asks for a fresh gate check only. The existing identity
                // is threaded through so the browser flow updates this account
                // instead of creating a duplicate shell.
                vec![
                    AccountsEffect::CheckCredentialStore,
                    AccountsEffect::Reauth {
                        remote: remote.clone(),
                        account_id,
                    },
                ]
            }
            AccountsCommand::Disconnect { remote } => {
                let account_id = self
                    .accounts
                    .iter()
                    .find(|a| a.remote == remote)
                    .map(|a| a.account_id.clone())
                    .unwrap_or_default();
                self.accounts.retain(|account| account.remote != remote);
                vec![AccountsEffect::Disconnect {
                    remote: remote.clone(),
                    account_id,
                }]
            }
            AccountsCommand::Disconnected { remote, revoke } => {
                self.last_disconnect = Some(format!("{remote}：{revoke}"));
                Vec::new()
            }
            AccountsCommand::DismissFailure => {
                if matches!(self.onboarding, OnboardingPhase::Failed(_)) {
                    self.onboarding = OnboardingPhase::Idle;
                }
                Vec::new()
            }
        }
    }

    pub fn set_reauth_identity(
        &mut self,
        identity: crate::models::accounts_contract::AccountIdentity,
    ) {
        self.reauth_identity = Some(identity);
    }

    /// Browser opening is only allowed after a successful credential gate;
    /// never called from a `Failed(CredentialBlocked)` state.
    pub fn browser_permitted(&self) -> bool {
        self.browser_allowed
    }

    /// Creates an unverified shell for a managed remote and requests one live
    /// probe. Existing shells keep their current probe state; they are never
    /// promoted from a local entry alone.
    pub fn seed_account_shell(&mut self, remote: &str) -> Vec<AccountsEffect> {
        if self.accounts.iter().any(|a| a.remote == remote) {
            return Vec::new();
        }
        match account_shell_from_remote(remote) {
            Some(account) => {
                let remote = account.remote.clone();
                self.accounts.push(account);
                vec![AccountsEffect::ProbeLive { remote }]
            }
            None => Vec::new(),
        }
    }

    fn set_probe(&mut self, remote: String, probe: ProbeStatus) {
        if let Some(account) = self.accounts.iter_mut().find(|a| a.remote == remote) {
            account.probe = probe;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approved_scopes_match_adr_0009() {
        assert_eq!(approved_scopes(AccountProvider::Google).len(), 1);
        assert!(is_approved_scope(
            AccountProvider::Google,
            "https://www.googleapis.com/auth/drive.readonly"
        ));
        assert!(!is_approved_scope(
            AccountProvider::Google,
            "https://www.googleapis.com/auth/drive"
        ));
        for provider in [AccountProvider::OneDrive, AccountProvider::Dropbox] {
            assert!(
                is_approved_scope(provider, "files.content.write")
                    || is_approved_scope(provider, "Files.ReadWrite")
            );
        }
    }

    #[test]
    fn blocked_credential_gate_never_allows_a_browser() {
        let mut state = AccountsState::default();
        state.apply(AccountsCommand::StartOnboarding {
            provider: AccountProvider::OneDrive,
            email_hint: "user@example.com".to_owned(),
        });
        let effects = state.apply(AccountsCommand::CredentialGateFailed(
            OnboardingFailure::CredentialBlocked {
                status: Some(-34018),
            },
        ));
        assert!(effects.is_empty());
        assert!(!state.browser_allowed);
        assert!(matches!(
            state.onboarding,
            OnboardingPhase::Failed(OnboardingFailure::CredentialBlocked {
                status: Some(-34018)
            })
        ));
        let message = match &state.onboarding {
            OnboardingPhase::Failed(failure) => failure.happened(),
            other => panic!("expected failure, got {other:?}"),
        };
        assert!(message.contains("-34018"));
        assert!(message.contains("没有打开浏览器"));
        assert!(!message.contains("user@example.com"));
    }

    #[test]
    fn reauth_and_retry_never_emit_browser_without_a_fresh_gate_pass() {
        let remote = "olyvo_google_acct-1".to_owned();
        let mut state = AccountsState::default();
        let shell = state.seed_account_shell(&remote);
        assert_eq!(
            shell,
            vec![AccountsEffect::ProbeLive {
                remote: remote.clone()
            }]
        );
        assert_eq!(state.accounts.len(), 1);
        assert!(!state.accounts[0].is_connected());
        assert_eq!(state.accounts[0].probe_label(), "未验证：尚无 live probe");

        let reauth = state.apply(AccountsCommand::Reauth {
            remote: remote.clone(),
            account_id: "acct-1".to_owned(),
        });
        assert_eq!(
            reauth,
            vec![
                AccountsEffect::CheckCredentialStore,
                AccountsEffect::Reauth {
                    remote: remote.clone(),
                    account_id: "acct-1".to_owned(),
                }
            ]
        );
        assert!(
            !reauth
                .iter()
                .any(|effect| matches!(effect, AccountsEffect::OpenBrowser { .. }))
        );

        state.apply(AccountsCommand::CredentialGateFailed(
            OnboardingFailure::CredentialBlocked {
                status: Some(-34018),
            },
        ));
        let retry = state.apply(AccountsCommand::RetryOnboarding);
        assert_eq!(retry, vec![AccountsEffect::CheckCredentialStore]);
        assert!(
            !retry
                .iter()
                .any(|effect| matches!(effect, AccountsEffect::OpenBrowser { .. }))
        );

        let passed = state.apply(AccountsCommand::CredentialGatePassed);
        assert_eq!(
            passed,
            vec![AccountsEffect::OpenBrowser {
                provider: AccountProvider::Google,
                email_hint: "olyvo_google_acct-1".to_owned()
            }]
        );
    }

    #[test]
    fn a_retryable_failure_never_emits_browser_directly() {
        let mut state = AccountsState::default();
        state.apply(AccountsCommand::SelectProvider(AccountProvider::OneDrive));
        state.apply(AccountsCommand::StartOnboarding {
            provider: AccountProvider::OneDrive,
            email_hint: "user@example.com".to_owned(),
        });
        state.apply(AccountsCommand::CredentialGateFailed(
            OnboardingFailure::NetworkRetryable,
        ));
        let retry = state.apply(AccountsCommand::RetryOnboarding);
        assert_eq!(retry, vec![AccountsEffect::CheckCredentialStore]);
        assert!(
            !retry
                .iter()
                .any(|effect| matches!(effect, AccountsEffect::OpenBrowser { .. }))
        );
    }

    #[test]
    fn a_new_account_is_not_connected_until_live_probe_succeeds() {
        let mut state = AccountsState::default();
        state.apply(AccountsCommand::CredentialGatePassed);
        state.apply(AccountsCommand::Succeeded {
            account_id: "acct-1".to_owned(),
            email: "user@example.com".to_owned(),
            remote: "olyvo_google_acct-1".to_owned(),
        });
        assert!(!state.accounts[0].is_connected());
        assert_eq!(state.accounts[0].probe_label(), "未验证：尚无 live probe");
        state.apply(AccountsCommand::ProbeSucceeded {
            remote: "olyvo_google_acct-1".to_owned(),
            at_unix: 42,
        });
        assert!(state.accounts[0].is_connected());
        assert_eq!(state.accounts[0].probe_label(), "已通过 live probe");
    }

    #[test]
    fn invalid_grant_marks_needs_reauth_and_probe_missing_never_disconnects() {
        let mut state = AccountsState::default();
        state.apply(AccountsCommand::Succeeded {
            account_id: "acct-1".to_owned(),
            email: "user@example.com".to_owned(),
            remote: "olyvo_onedrive_acct-1".to_owned(),
        });
        state.apply(AccountsCommand::ProbeSucceeded {
            remote: "olyvo_onedrive_acct-1".to_owned(),
            at_unix: 1,
        });
        let effects = state.apply(AccountsCommand::ProbeFailed {
            remote: "olyvo_onedrive_acct-1".to_owned(),
            failure: OnboardingFailure::ReauthorizationRequired,
        });
        assert!(effects.is_empty());
        assert!(!state.accounts[0].is_connected());
        assert_eq!(state.accounts[0].probe_label(), "需要重新授权");
        state.apply(AccountsCommand::ProbeMissing {
            remote: "olyvo_onedrive_acct-1".to_owned(),
        });
        assert_eq!(state.accounts.len(), 1, "probe must not delete an account");
        assert!(!state.accounts[0].is_connected());
    }

    #[test]
    fn reauth_and_disconnect_are_explicit_effects() {
        let mut state = AccountsState::default();
        state.apply(AccountsCommand::Succeeded {
            account_id: "acct-1".to_owned(),
            email: "user@example.com".to_owned(),
            remote: "olyvo_dropbox_acct-1".to_owned(),
        });
        if let Some(account) = state
            .accounts
            .iter_mut()
            .find(|account| account.remote == "olyvo_dropbox_acct-1")
        {
            account.account_id = "acct-1".to_owned();
        }
        let reauth = state.apply(AccountsCommand::Reauth {
            remote: "olyvo_dropbox_acct-1".to_owned(),
            account_id: "acct-1".to_owned(),
        });
        assert!(reauth.contains(&AccountsEffect::CheckCredentialStore));
        assert!(reauth.contains(&AccountsEffect::Reauth {
            remote: "olyvo_dropbox_acct-1".to_owned(),
            account_id: "acct-1".to_owned(),
        }));
        let disconnect = state.apply(AccountsCommand::Disconnect {
            remote: "olyvo_dropbox_acct-1".to_owned(),
        });
        assert_eq!(
            disconnect,
            vec![AccountsEffect::Disconnect {
                remote: "olyvo_dropbox_acct-1".to_owned(),
                account_id: "acct-1".to_owned(),
            }]
        );
        assert!(state.accounts.is_empty());
    }

    #[test]
    fn reauthorized_updates_existing_card_without_seeding_a_new_shell() {
        let mut state = AccountsState::default();
        state.apply(AccountsCommand::Succeeded {
            account_id: "acct-1".to_owned(),
            email: "old@example.com".to_owned(),
            remote: "olyvo_google_acct-1".to_owned(),
        });
        state.apply(AccountsCommand::ProbeSucceeded {
            remote: "olyvo_google_acct-1".to_owned(),
            at_unix: 1,
        });
        state.set_reauth_identity(crate::models::accounts_contract::AccountIdentity::new(
            "acct-1",
            "olyvo_google_acct-1",
        ));
        let effects = state.apply(AccountsCommand::Reauthorized {
            account_id: "acct-1".to_owned(),
            email: "new@example.com".to_owned(),
            remote: "olyvo_google_acct-1".to_owned(),
            probe_at_unix: 42,
        });
        assert!(effects.is_empty(), "reauth must not seed a new live probe");
        assert_eq!(state.accounts.len(), 1);
        assert_eq!(state.accounts[0].remote, "olyvo_google_acct-1");
        assert_eq!(state.accounts[0].display_name, "new@example.com");
        assert!(state.reauth_identity.is_none());
    }

    #[test]
    fn reauthorized_connects_an_account_that_needed_reauth() {
        let mut state = AccountsState::default();
        state.apply(AccountsCommand::Succeeded {
            account_id: "acct-1".to_owned(),
            email: "old@example.com".to_owned(),
            remote: "olyvo_google_acct-1".to_owned(),
        });
        state.apply(AccountsCommand::ProbeFailed {
            remote: "olyvo_google_acct-1".to_owned(),
            failure: OnboardingFailure::ReauthorizationRequired,
        });
        assert!(!state.accounts[0].is_connected());
        assert!(state.accounts[0].needs_reauth);
        state.set_reauth_identity(crate::models::accounts_contract::AccountIdentity::new(
            "acct-1",
            "olyvo_google_acct-1",
        ));
        let effects = state.apply(AccountsCommand::Reauthorized {
            account_id: "acct-1".to_owned(),
            email: "new@example.com".to_owned(),
            remote: "olyvo_google_acct-1".to_owned(),
            probe_at_unix: 99,
        });
        assert!(effects.is_empty(), "no second probe should be emitted");
        assert_eq!(state.accounts.len(), 1);
        assert_eq!(state.accounts[0].remote, "olyvo_google_acct-1");
        assert!(state.accounts[0].is_connected());
        assert!(!state.accounts[0].needs_reauth);
        assert_ne!(state.accounts[0].probe_label(), "正在 live probe…");
        assert_eq!(state.accounts[0].probe_label(), "已通过 live probe");
    }

    #[test]
    fn reauth_gate_failure_and_retry_clear_the_stale_identity() {
        let mut state = AccountsState::default();
        state.apply(AccountsCommand::Succeeded {
            account_id: "acct-1".to_owned(),
            email: "user@example.com".to_owned(),
            remote: "olyvo_google_acct-1".to_owned(),
        });
        let effects = state.apply(AccountsCommand::Reauth {
            remote: "olyvo_google_acct-1".to_owned(),
            account_id: "acct-1".to_owned(),
        });
        assert!(effects.contains(&AccountsEffect::CheckCredentialStore));
        assert!(effects.contains(&AccountsEffect::Reauth {
            remote: "olyvo_google_acct-1".to_owned(),
            account_id: "acct-1".to_owned(),
        }));
        // SessionStore applies the Reauth effect by storing this identity.
        state.set_reauth_identity(crate::models::accounts_contract::AccountIdentity::new(
            "acct-1",
            "olyvo_google_acct-1",
        ));
        assert!(state.reauth_identity.is_some());
        state.apply(AccountsCommand::CredentialGateFailed(
            OnboardingFailure::CredentialBlocked {
                status: Some(-34018),
            },
        ));
        assert!(state.reauth_identity.is_none());
        let retry = state.apply(AccountsCommand::RetryOnboarding);
        assert_eq!(retry, vec![AccountsEffect::CheckCredentialStore]);
        assert!(state.reauth_identity.is_none());
        let browser = state.apply(AccountsCommand::CredentialGatePassed);
        assert_eq!(
            browser,
            vec![AccountsEffect::OpenBrowser {
                provider: AccountProvider::Google,
                email_hint: "user@example.com".to_owned(),
            }]
        );
        assert!(
            state.reauth_identity.is_none(),
            "retry after a blocked gate must not remain a reauthorization"
        );
    }

    #[test]
    fn error_templates_cover_all_required_classes_without_raw_output() {
        let sentinel = "sentinel-provider-body-8d2c";
        let cases = [
            OnboardingFailure::CredentialBlocked {
                status: Some(-34018),
            },
            OnboardingFailure::CredentialUnavailable,
            OnboardingFailure::ReauthorizationRequired,
            OnboardingFailure::ConsentRequired {
                code: "admin_policy_enforced".to_owned(),
            },
            OnboardingFailure::NetworkRetryable,
            OnboardingFailure::RcloneMissing,
            OnboardingFailure::InvalidCallback {
                reason: "state mismatch",
            },
            OnboardingFailure::BrowserUnavailable,
            OnboardingFailure::Configuration,
        ];
        for failure in cases {
            let rendered = format!(
                "{} {} {} {:?}",
                failure.title(),
                failure.happened(),
                failure.next_step(),
                failure
            );
            assert!(!rendered.is_empty());
            assert!(!rendered.contains(sentinel));
            assert!(!rendered.contains("stderr"));
            assert!(!rendered.contains("HTTP/"));
        }
    }

    #[test]
    fn callback_and_state_errors_map_without_a_secret() {
        let mut state = AccountsState::default();
        let effects = state.apply(AccountsCommand::CallbackRejected {
            reason: "state mismatch",
        });
        assert!(effects.is_empty());
        assert!(matches!(
            state.onboarding,
            OnboardingPhase::Failed(OnboardingFailure::InvalidCallback {
                reason: "state mismatch"
            })
        ));
        let message = match &state.onboarding {
            OnboardingPhase::Failed(failure) => failure.happened(),
            other => panic!("expected failure, got {other:?}"),
        };
        assert!(message.contains("state mismatch"));
        assert!(!message.contains("code="));
        assert!(!message.contains("state="));
    }

    #[test]
    fn a_passed_gate_emits_browser_effect_but_blocked_does_not() {
        let mut state = AccountsState::default();
        state.apply(AccountsCommand::SelectProvider(AccountProvider::Dropbox));
        state.apply(AccountsCommand::StartOnboarding {
            provider: AccountProvider::Dropbox,
            email_hint: "user@example.com".to_owned(),
        });
        let pass = state.apply(AccountsCommand::CredentialGatePassed);
        assert_eq!(
            pass,
            vec![AccountsEffect::OpenBrowser {
                provider: AccountProvider::Dropbox,
                email_hint: "user@example.com".to_owned()
            }]
        );
        assert!(state.browser_allowed);
        state.apply(AccountsCommand::BrowserOpened);
        assert!(matches!(
            state.onboarding,
            OnboardingPhase::WaitingForBrowser { .. }
        ));
        assert!(state.onboarding.is_waiting());

        let mut blocked = AccountsState::default();
        blocked.apply(AccountsCommand::StartOnboarding {
            provider: AccountProvider::Google,
            email_hint: "user@example.com".to_owned(),
        });
        let effects = blocked.apply(AccountsCommand::CredentialGateFailed(
            OnboardingFailure::CredentialBlocked {
                status: Some(-34018),
            },
        ));
        assert!(effects.is_empty());
        assert!(!blocked.browser_allowed);
    }

    #[test]
    fn view_model_has_no_secret_fields_or_accessors() {
        let source = include_str!("accounts_model.rs");
        let production = source.split("#[cfg(test)]").next().unwrap_or(source);
        for forbidden in [
            "AccessToken",
            "SecretString",
            "refresh_token",
            "client_secret",
            "authorization_code",
            "expose()",
        ] {
            assert!(
                !production.contains(forbidden),
                "view model mentions {forbidden}"
            );
        }
    }
}
