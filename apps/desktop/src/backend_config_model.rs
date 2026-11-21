//! Pure state machine for the universal "添加云端" page.
//!
//! The catalog is schema metadata from `rclone config providers`; this module
//! never spawns a process. Draft values are in-memory only. Secret option values
//! are deliberately **not** representable in the draft: they become a set/unset
//! flag, and a redacted preview is the only text stored in confirmation state.
//! A full command is assembled on demand by [`ConfigDraft::full_command`] from
//! values held by the view's masked inputs, after an explicit exposure warning.
//!
//! M46 / ADR-0013 consumption interface: [`ConfigPageState::confirmed`] is
//! produced only after `BeginReview` + `Confirm`, and `QuickOAuthState`
//! orchestrates controlled `rclone --config= authorize` onboarding/reauth
//! targeting the same app-owned `0600` config sink (`ConfigSink`). Neither raw
//! secrets nor tokens enter persistent session state.

use crate::accounts_model::AccountProvider;
use olyvo_rclone::{BackendCatalog, BackendOption, BackendSpec};
use std::{collections::BTreeMap, fmt};

/// Friendly title, required-field guidance and non-secret prefill values for a
/// common backend. Template keys are intersected with the real schema before a
/// value is ever written into a draft.
pub struct CommonTemplate {
    pub backend: &'static str,
    pub title: &'static str,
    pub guidance: &'static str,
    pub values: &'static [(&'static str, &'static str)],
}

/// Friendly titles, guidance and template values for the common backends.
/// Template values are intentionally only non-secret option keys.
pub const COMMON_TEMPLATES: [CommonTemplate; 7] = [
    CommonTemplate {
        backend: "local",
        title: "本机文件夹",
        guidance: "填写本机路径（path）后添加。",
        values: &[],
    },
    CommonTemplate {
        backend: "alias",
        title: "别名 / 快捷方式",
        guidance: "填写要指向的远端（remote）后添加。",
        values: &[],
    },
    CommonTemplate {
        backend: "webdav",
        title: "WebDAV",
        guidance: "填写地址（url）、用户名（user）和密码（pass）。",
        values: &[],
    },
    CommonTemplate {
        backend: "ftp",
        title: "FTP",
        guidance: "填写主机（host）、用户名（user）和密码（pass）。",
        values: &[],
    },
    CommonTemplate {
        backend: "sftp",
        title: "SFTP / SSH",
        guidance: "填写主机（host）、用户名（user）；密钥或密码按需设置。",
        values: &[],
    },
    CommonTemplate {
        backend: "s3",
        title: "S3 兼容对象存储",
        guidance: "填写 provider、access_key_id 和 secret_access_key。",
        values: &[("provider", "AWS S3")],
    },
    CommonTemplate {
        backend: "crypt",
        title: "加密层（crypt）",
        guidance: "填写要包装的 remote，以及 password / password2。",
        values: &[],
    },
];

pub const EXPOSURE_WARNING: &str = "完整命令包含明文密钥，可能留在屏幕、剪贴板历史或其他进程的 ps 输出中。只有在确认周围无人观看、且之后会清空剪贴板时再显示或复制。";
pub const CONFIG_PATH_NOTICE: &str = "写入目标：应用独占的 ~/Library/Application Support/Olyvo/rclone.conf（Windows 为 %APPDATA%\\Olyvo\\rclone.conf；目录 0700、文件 0600，写前备份 0600）。不会读取或修改你自己的 rclone 配置。";
pub const EXPOSURE_STORAGE_NOTICE: &str = "此操作会把密钥以明文存入应用独占配置，启动后无需再输密码，也建议开启系统全盘加密（FileVault / BitLocker）。rclone 参数可能被同用户进程通过 ps 看到；旧密钥可能留在备份中。";
pub const WRITE_ACTION_NOTICE: &str =
    "写入后只有 live probe 成功才会显示已连接并进入浏览；失败会分类说明已保留的状态和下一步。";
pub const CONFIG_SAFETY_NOTICE: &str = "不会读取或修改你自己的 rclone 配置；不会启用 RC、sync、delete、move 或覆盖。OAuth 仅通过受控的 --config= rclone authorize 写入应用独占 0600 配置。";
pub const OAUTH_APP_OWNED_NOTICE: &str = "与 rclone 一致的跨平台免密方案：OAuth 令牌以受限权限（0600）保存在 Olyvo 应用独占配置（macOS Application Support / Windows AppData）中，之后启动无需再输入密码，也绝不修改你自己的 ~/.config/rclone/rclone.conf。";
pub const OAUTH_DISK_ENCRYPTION_NOTICE: &str = "安全建议：建议开启系统全盘加密（macOS FileVault / Windows BitLocker）；令牌与 client_secret 绝不写入日志、索引或诊断导出。";

pub fn oauth_backend_for_provider(provider: AccountProvider) -> &'static str {
    match provider {
        AccountProvider::Google => "drive",
        AccountProvider::OneDrive => "onedrive",
        AccountProvider::Dropbox => "dropbox",
    }
}

/// User-selected Google Drive OAuth scope tier in Quick OAuth (ADR-0014).
/// Defaults strictly to [`Self::ReadOnly`] so write scopes require opt-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GoogleDriveScope {
    #[default]
    ReadOnly,
    DriveFile,
    FullDrive,
}

impl GoogleDriveScope {
    pub const ALL: [Self; 3] = [Self::ReadOnly, Self::DriveFile, Self::FullDrive];

    pub const fn as_scope_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "drive.readonly",
            Self::DriveFile => "drive.file",
            Self::FullDrive => "drive",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::ReadOnly => "仅只读浏览 (推荐)",
            Self::DriveFile => "仅本应用新建/编辑文件",
            Self::FullDrive => "完全读写与重命名",
        }
    }

    pub const fn scope_tag(self) -> &'static str {
        self.as_scope_str()
    }
}

pub fn oauth_scope_for_provider(provider: AccountProvider) -> Option<&'static str> {
    oauth_scope_for_provider_choice(provider, GoogleDriveScope::default())
}

pub fn oauth_scope_for_provider_choice(
    provider: AccountProvider,
    google_scope: GoogleDriveScope,
) -> Option<&'static str> {
    match provider {
        AccountProvider::Google => Some(google_scope.as_scope_str()),
        AccountProvider::OneDrive | AccountProvider::Dropbox => None,
    }
}

pub fn provider_for_oauth_backend(backend: &str) -> Option<AccountProvider> {
    match backend {
        "drive" => Some(AccountProvider::Google),
        "onedrive" => Some(AccountProvider::OneDrive),
        "dropbox" => Some(AccountProvider::Dropbox),
        _ => None,
    }
}

/// Desktop-owned view over the adapter's typed catalog. Keeping a local view
/// makes the model testable from plain `BackendSpec` values while the real data
/// still comes only from M44's typed parser.
#[derive(Debug, Clone, PartialEq)]
pub struct CatalogView {
    backends: Vec<BackendSpec>,
}

impl Eq for CatalogView {}

impl CatalogView {
    pub fn from_catalog(catalog: BackendCatalog) -> Self {
        Self {
            backends: catalog.into_backends(),
        }
    }

    #[cfg(test)]
    pub fn from_specs(backends: Vec<BackendSpec>) -> Self {
        Self { backends }
    }

    pub fn backends(&self) -> &[BackendSpec] {
        &self.backends
    }

    pub fn get(&self, name: &str) -> Option<&BackendSpec> {
        self.backends.iter().find(|backend| backend.name == name)
    }
}

/// Stable identity for one schema option. `Provider` is part of the identity
/// because real rclone repeats keys such as `password` across provider variants.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct OptionId {
    pub provider: Option<String>,
    pub key: String,
}

impl OptionId {
    pub fn new(option: &BackendOption) -> Self {
        Self {
            provider: option.provider.clone(),
            key: option.key.clone(),
        }
    }

    pub fn bare(key: &str) -> Self {
        Self {
            provider: None,
            key: key.to_owned(),
        }
    }

    /// Config key passed to rclone. Options without a provider use the bare key.
    pub fn config_key(&self) -> String {
        match &self.provider {
            Some(provider) if !provider.is_empty() => format!("{}_{}", provider, self.key),
            _ => self.key.clone(),
        }
    }

    pub fn label(&self) -> String {
        match &self.provider {
            Some(provider) if !provider.is_empty() => format!("{} ({})", self.key, provider),
            _ => self.key.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FieldSection {
    Required,
    Standard,
    Provider,
    Advanced,
    Hidden,
}

impl FieldSection {
    pub fn label(self) -> &'static str {
        match self {
            Self::Required => "必填",
            Self::Standard => "常用",
            Self::Provider => "provider 专用",
            Self::Advanced => "高级",
            Self::Hidden => "隐藏字段",
        }
    }
}

fn section(option: &BackendOption) -> FieldSection {
    if option.required {
        FieldSection::Required
    } else if option.hide > 0 {
        FieldSection::Hidden
    } else if option.advanced {
        FieldSection::Advanced
    } else if option.provider.is_some() {
        FieldSection::Provider
    } else {
        FieldSection::Standard
    }
}

/// A field ready to render. `default`/`examples` are placeholders only: an
/// untouched field has no value and is never written into the draft.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormField {
    pub id: OptionId,
    pub section: FieldSection,
    pub help: Option<String>,
    pub kind: String,
    pub placeholder: Option<String>,
    pub example: Option<String>,
    pub required: bool,
    pub secret: bool,
}

impl FormField {
    pub fn from_option(option: &BackendOption, advanced: bool) -> Option<Self> {
        let section = section(option);
        if !advanced && matches!(section, FieldSection::Advanced | FieldSection::Hidden) {
            return None;
        }
        let secret = option.is_secret();
        Some(Self {
            id: OptionId::new(option),
            section,
            help: option.help.clone(),
            kind: option.kind.to_string(),
            // Secret schema metadata carries no default/example; enforce the
            // invariant at this boundary too.
            placeholder: if secret { None } else { option.default.clone() },
            example: if secret {
                None
            } else {
                option.examples.first().map(|example| example.value.clone())
            },
            required: option.required,
            secret,
        })
    }
}

/// Fields for one selected backend in display order, honouring advanced mode.
pub fn form_fields(backend: &BackendSpec, advanced: bool) -> Vec<FormField> {
    let mut fields: Vec<FormField> = backend
        .options
        .iter()
        .filter_map(|option| FormField::from_option(option, advanced))
        .collect();
    fields.sort_by(|left, right| {
        left.section
            .cmp(&right.section)
            .then_with(|| left.id.cmp(&right.id))
    });
    fields
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendGroup {
    Common,
    Tier(Option<String>),
    Virtual,
    Alias,
    Hidden,
}

impl BackendGroup {
    pub fn label(&self) -> String {
        match self {
            Self::Common => "常用".to_owned(),
            Self::Tier(Some(tier)) => format!("{tier} 后端"),
            Self::Tier(None) => "按层级".to_owned(),
            Self::Virtual => "虚拟后端".to_owned(),
            Self::Alias => "别名 / 链接".to_owned(),
            Self::Hidden => "隐藏后端".to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendRow {
    pub name: String,
    pub description: String,
    pub group: BackendGroup,
    pub common: bool,
}

fn is_common(name: &str) -> bool {
    COMMON_TEMPLATES
        .iter()
        .any(|template| template.backend == name)
}

fn backend_matches(backend: &BackendSpec, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let query = query.to_lowercase();
    backend.name.to_lowercase().contains(&query)
        || backend.description.to_lowercase().contains(&query)
        || backend.prefix.to_lowercase().contains(&query)
        || backend
            .aliases
            .iter()
            .any(|alias| alias.to_lowercase().contains(&query))
}

/// Groups backends for display: common templates lead, then a Tier group per
/// distinct tier, then virtual/alias/hidden buckets. Every row names a real
/// catalog backend; templates never invent a backend.
pub fn group_backends(catalog: &CatalogView, query: &str) -> Vec<BackendRow> {
    let filtered: Vec<&BackendSpec> = catalog
        .backends()
        .iter()
        .filter(|backend| backend_matches(backend, query))
        .collect();
    let mut rows = Vec::new();
    // Common entries follow the whitelist order rather than rclone's catalog
    // order, so "local"/"alias" etc. stay in the familiar guided sequence.
    for template in COMMON_TEMPLATES {
        if let Some(backend) = filtered
            .iter()
            .copied()
            .find(|b| b.name == template.backend)
        {
            rows.push(row(backend, BackendGroup::Common, true));
        }
    }
    let mut tier_order: Vec<Option<String>> = Vec::new();
    for backend in filtered.iter().copied().filter(|b| !is_common(&b.name)) {
        let tier = backend
            .overview
            .as_ref()
            .and_then(|overview| overview.tier.clone());
        if !tier_order.contains(&tier) {
            tier_order.push(tier.clone());
        }
    }
    for tier in tier_order {
        for backend in filtered.iter().copied().filter(|b| !is_common(&b.name)) {
            let this_tier = backend
                .overview
                .as_ref()
                .and_then(|overview| overview.tier.clone());
            if this_tier != tier {
                continue;
            }
            let virtual_backend = backend
                .overview
                .as_ref()
                .and_then(|overview| overview.virtual_backend)
                .unwrap_or(false);
            let group = if virtual_backend {
                BackendGroup::Virtual
            } else if backend.name.contains("alias") {
                BackendGroup::Alias
            } else if backend.hidden {
                BackendGroup::Hidden
            } else {
                BackendGroup::Tier(tier.clone())
            };
            rows.push(row(backend, group, false));
        }
    }
    rows
}

fn row(backend: &BackendSpec, group: BackendGroup, common: bool) -> BackendRow {
    BackendRow {
        name: backend.name.clone(),
        description: backend.description.clone(),
        group,
        common,
    }
}

/// Olyvo-generated remote names use a deliberately narrow grammar.
pub fn valid_remote_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

/// POSIX shell single-quote escaping for the opt-in displayed command. A single
/// quote is written as `'\''`, so the copied command is one argv token even for
/// spaces, `$`, `;` and quotes. Nothing is executed by this module.
pub fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// In-memory draft for one remote. Secret values are absent by design;
/// `secrets_set` records only whether the user supplied each masked field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigDraft {
    pub backend: String,
    pub remote: String,
    pub values: BTreeMap<OptionId, String>,
    pub secrets_set: Vec<OptionId>,
    pub advanced: bool,
}

impl ConfigDraft {
    pub fn new(backend: impl Into<String>) -> Self {
        Self {
            backend: backend.into(),
            remote: String::new(),
            values: BTreeMap::new(),
            secrets_set: Vec::new(),
            advanced: false,
        }
    }

    pub fn set_value(&mut self, id: OptionId, value: String) {
        if value.is_empty() {
            self.values.remove(&id);
        } else {
            self.values.insert(id, value);
        }
    }

    /// Records a secret field as set. The value itself is never retained.
    pub fn mark_secret_set(&mut self, id: OptionId) {
        if !self.secrets_set.contains(&id) {
            self.secrets_set.push(id);
        }
    }

    pub fn clear_secret(&mut self, id: OptionId) {
        self.secrets_set.retain(|candidate| candidate != &id);
    }

    pub fn secret_is_set(&self, id: &OptionId) -> bool {
        self.secrets_set.contains(id)
    }

    /// Non-secret required fields need a value; secret required fields are
    /// satisfied by the set flag alone.
    pub fn missing_required(&self, catalog: &CatalogView) -> Vec<OptionId> {
        let Some(backend) = catalog.get(&self.backend) else {
            return Vec::new();
        };
        backend
            .options
            .iter()
            .filter(|option| option.required)
            .filter(|option| {
                let id = OptionId::new(option);
                if option.is_secret() {
                    !self.secret_is_set(&id)
                } else {
                    self.values
                        .get(&id)
                        .is_none_or(|value| value.trim().is_empty())
                }
            })
            .map(OptionId::new)
            .collect()
    }

    pub fn can_confirm(&self, catalog: &CatalogView) -> bool {
        valid_remote_name(&self.remote) && self.missing_required(catalog).is_empty()
    }

    /// Safe values for the confirmation page. Secret entries carry only a
    /// `set` flag and never a value or partial value.
    pub fn confirmation_values(&self) -> Vec<ConfirmationValue> {
        let mut values: Vec<ConfirmationValue> = self
            .values
            .iter()
            .map(|(id, value)| ConfirmationValue {
                id: id.clone(),
                display: value.clone(),
                secret: false,
                set: true,
            })
            .collect();
        for id in &self.secrets_set {
            values.push(ConfirmationValue {
                id: id.clone(),
                display: "已设置".to_owned(),
                secret: true,
                set: true,
            });
        }
        values.sort_by(|left, right| left.id.cmp(&right.id));
        values
    }

    /// Builds the full command only when explicitly requested. `secret_values`
    /// is supplied by the caller at that moment (from masked inputs), so the
    /// draft and confirmation state never own raw secrets.
    pub fn full_command(
        &self,
        secret_values: &BTreeMap<OptionId, String>,
    ) -> Result<String, FullCommandError> {
        if !valid_remote_name(&self.remote) || self.backend.is_empty() {
            return Err(FullCommandError::InvalidDraft);
        }
        let mut pairs: Vec<(String, String)> = self
            .values
            .iter()
            .map(|(id, value)| (id.config_key(), value.clone()))
            .collect();
        for id in &self.secrets_set {
            let value = secret_values
                .get(id)
                .filter(|value| !value.is_empty())
                .ok_or(FullCommandError::MissingSecret)?;
            pairs.push((id.config_key(), value.clone()));
        }
        pairs.sort_by(|left, right| left.0.cmp(&right.0));
        let mut command = format!(
            "rclone config create {} {}",
            shell_quote(&self.remote),
            shell_quote(&self.backend)
        );
        for (key, value) in pairs {
            command.push_str(&format!(" {}={}", shell_quote(&key), shell_quote(&value)));
        }
        Ok(command)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmationValue {
    pub id: OptionId,
    pub display: String,
    pub secret: bool,
    pub set: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FullCommandError {
    InvalidDraft,
    MissingSecret,
}

/// Result of an explicit confirmation. M46 consumes this value; it contains no
/// secret values and cannot itself write a config file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigConfirmResult {
    pub backend: String,
    pub remote: String,
    pub values: Vec<ConfirmationValue>,
}

/// Intersect a declared template's non-secret option keys with one real backend
/// schema. Unknown keys and keys marked secret are reported as skipped and are
/// never written into the draft. The option identity includes its provider.
pub fn template_prefill(
    catalog: &CatalogView,
    backend: &str,
    template: &[(&str, &str)],
) -> Result<(BTreeMap<OptionId, String>, Vec<OptionId>), TemplateError> {
    let Some(spec) = catalog.get(backend) else {
        return Err(TemplateError::UnknownBackend);
    };
    let mut values = BTreeMap::new();
    let mut skipped = Vec::new();
    for (key, value) in template {
        let option = spec
            .options
            .iter()
            .find(|option| option.key == *key && !option.is_secret());
        match option {
            Some(option) => {
                values.insert(OptionId::new(option), (*value).to_owned());
            }
            None => skipped.push(OptionId::bare(key)),
        }
    }
    Ok((values, skipped))
}

/// Prefill the declared common template for a backend. Keys are checked against
/// the loaded schema; secrets and unknown keys are never inserted.
pub fn common_template_prefill(
    catalog: &CatalogView,
    backend: &str,
) -> Result<(BTreeMap<OptionId, String>, Vec<OptionId>), TemplateError> {
    let template = COMMON_TEMPLATES
        .iter()
        .find(|template| template.backend == backend)
        .ok_or(TemplateError::UnknownBackend)?;
    template_prefill(catalog, backend, template.values)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TemplateError {
    UnknownBackend,
}

/// Keep only raw secret values whose draft flag is still set and whose current
/// schema identity is still secret. This prevents stale raw text surviving an
/// unset action or a provider/schema reclassification.
pub fn retained_secret_values(
    catalog: Option<&CatalogView>,
    draft: &ConfigDraft,
    raw: &BTreeMap<OptionId, String>,
) -> BTreeMap<OptionId, String> {
    let mut retained = BTreeMap::new();
    for (id, value) in raw {
        if !draft.secret_is_set(id) {
            continue;
        }
        let still_secret = catalog
            .and_then(|catalog| catalog.get(&draft.backend))
            .and_then(|spec| {
                spec.options
                    .iter()
                    .find(|option| OptionId::new(option) == *id)
            })
            .is_some_and(|option| option.is_secret());
        if still_secret {
            retained.insert(id.clone(), value.clone());
        }
    }
    retained
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigStatus {
    Idle,
    Loading,
    Ready,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogFailure {
    RcloneUnavailable,
    CommandFailed,
    InvalidResponse,
    TimedOut,
    Cancelled,
    OutputTooLarge,
}

impl CatalogFailure {
    pub fn message(self) -> &'static str {
        match self {
            Self::RcloneUnavailable => {
                "没有找到 rclone。请先安装 rclone 1.76.0 或更高版本，然后重试。"
            }
            Self::CommandFailed => {
                "读取后端列表失败。请检查 rclone 是否可用，然后重试；当前没有写入任何配置。"
            }
            Self::InvalidResponse => {
                "rclone 返回了无法识别的后端信息。请确认版本不低于 1.76.0 后重试。"
            }
            Self::TimedOut => "读取后端列表超时。请稍后重试；当前没有写入任何配置。",
            Self::Cancelled => "读取已取消，后端列表没有更新。",
            Self::OutputTooLarge => {
                "后端信息超出可处理大小。请升级 rclone 或重试；当前没有写入任何配置。"
            }
        }
    }
}

/// Pure catalog-loading state. Results carry a generation and are dropped when
/// a newer load has started.
#[derive(Debug, Clone, PartialEq)]
pub struct BackendCatalogState {
    status: ConfigStatus,
    catalog: Option<CatalogView>,
    failure: Option<CatalogFailure>,
    generation: u64,
    query: String,
}

impl Default for BackendCatalogState {
    fn default() -> Self {
        Self {
            status: ConfigStatus::Idle,
            catalog: None,
            failure: None,
            generation: 0,
            query: String::new(),
        }
    }
}

impl BackendCatalogState {
    pub fn status(&self) -> ConfigStatus {
        self.status
    }

    pub fn catalog(&self) -> Option<&CatalogView> {
        self.catalog.as_ref()
    }

    pub fn failure(&self) -> Option<CatalogFailure> {
        self.failure
    }

    pub fn begin_load(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.status = ConfigStatus::Loading;
        self.failure = None;
        self.generation
    }

    pub fn apply_loaded(&mut self, generation: u64, catalog: CatalogView) -> bool {
        if generation != self.generation || self.status != ConfigStatus::Loading {
            return false;
        }
        self.catalog = Some(catalog);
        self.status = ConfigStatus::Ready;
        self.failure = None;
        true
    }

    pub fn apply_failed(&mut self, generation: u64, failure: CatalogFailure) -> bool {
        if generation != self.generation || self.status != ConfigStatus::Loading {
            return false;
        }
        self.status = ConfigStatus::Error;
        self.failure = Some(failure);
        true
    }

    pub fn set_query(&mut self, query: String) {
        self.query = query;
    }

    pub fn rows(&self) -> Vec<BackendRow> {
        self.catalog
            .as_ref()
            .map(|catalog| group_backends(catalog, &self.query))
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum QuickOAuthPhase {
    #[default]
    Idle,
    Authorizing {
        provider: AccountProvider,
        remote: Option<String>,
        reauth: bool,
    },
    Connected {
        provider: AccountProvider,
        remote: String,
    },
    Failed {
        provider: AccountProvider,
        failure: ConfigSinkFailure,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickOAuthState {
    pub provider: AccountProvider,
    pub google_scope: GoogleDriveScope,
    pub reauth_remote: Option<String>,
    pub phase: QuickOAuthPhase,
}

impl Default for QuickOAuthState {
    fn default() -> Self {
        Self {
            provider: AccountProvider::Google,
            google_scope: GoogleDriveScope::default(),
            reauth_remote: None,
            phase: QuickOAuthPhase::Idle,
        }
    }
}

impl QuickOAuthState {
    pub fn is_authorizing(&self) -> bool {
        matches!(self.phase, QuickOAuthPhase::Authorizing { .. })
    }
}

/// Page-level state: catalog, one draft, Quick OAuth status, and sink state.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ConfigPageState {
    pub catalog: BackendCatalogState,
    pub draft: Option<ConfigDraft>,
    pub confirm: bool,
    pub command_exposed: bool,
    pub confirmed: Option<ConfigConfirmResult>,
    pub sink: ConfigSinkState,
    pub quick_oauth: QuickOAuthState,
}

#[derive(Clone, PartialEq, Eq)]
pub enum ConfigCommand {
    Open,
    Reload,
    LoadSucceeded {
        generation: u64,
        catalog: CatalogView,
    },
    LoadFailed {
        generation: u64,
        failure: CatalogFailure,
    },
    SetQuery(String),
    SelectBackend(String),
    /// Back to the backend list page: drops the in-memory draft (and with it
    /// the confirm/expose state) while keeping the loaded catalog and query.
    /// A no-op when no draft exists.
    DeselectBackend,
    ApplyTemplate {
        backend: String,
        values: BTreeMap<OptionId, String>,
    },
    SetRemote(String),
    SetValue {
        id: OptionId,
        value: String,
    },
    SetSecret {
        id: OptionId,
        set: bool,
    },
    ToggleAdvanced,
    BeginReview,
    BackToForm,
    ExposeCommand,
    Confirm,
    WriteAndConnect {
        secrets: Vec<(OptionId, String)>,
    },
    SelectQuickOAuthProvider(AccountProvider),
    SetGoogleDriveScope(GoogleDriveScope),
    BeginQuickOAuthReauth {
        backend: String,
        remote: String,
    },
    CancelQuickOAuthReauthTarget,
    StartQuickOAuth {
        provider: AccountProvider,
        remote: Option<String>,
        label: Option<String>,
        client_id: Option<String>,
        client_secret: Option<String>,
        reauth: bool,
    },
    CancelQuickOAuth,
    DismissQuickOAuthNotice,
    QuickOAuthFinished {
        provider: AccountProvider,
        result: Result<String, ConfigSinkFailure>,
    },
    RefreshManagedRemotes,
    AskDeleteRemote(String),
    CancelDeleteRemote,
    DeleteRemote,
    UpdateRemoteLabel {
        remote: String,
        backend: String,
        label: Option<String>,
    },
    DismissSinkNotice,
    AskRollback,
    ConfirmRollback,
    CancelRollback,
    SinkFinished {
        remote: String,
        result: Result<(), ConfigSinkFailure>,
    },
    SinkRemotesLoaded {
        remotes: Vec<String>,
        rollback_available: bool,
        rollback_reason: Option<&'static str>,
    },
    Reset,
}

impl fmt::Debug for ConfigCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Open => f.write_str("Open"),
            Self::Reload => f.write_str("Reload"),
            Self::LoadSucceeded { generation, .. } => f
                .debug_struct("LoadSucceeded")
                .field("generation", generation)
                .finish_non_exhaustive(),
            Self::LoadFailed {
                generation,
                failure,
            } => f
                .debug_struct("LoadFailed")
                .field("generation", generation)
                .field("failure", failure)
                .finish(),
            Self::SetQuery(query) => f.debug_tuple("SetQuery").field(query).finish(),
            Self::SelectBackend(backend) => f.debug_tuple("SelectBackend").field(backend).finish(),
            Self::DeselectBackend => f.write_str("DeselectBackend"),
            Self::ApplyTemplate { backend, values } => f
                .debug_struct("ApplyTemplate")
                .field("backend", backend)
                .field("values", &values.len())
                .finish(),
            Self::SetRemote(remote) => f.debug_tuple("SetRemote").field(remote).finish(),
            Self::SetValue { id, .. } => f
                .debug_struct("SetValue")
                .field("id", id)
                .finish_non_exhaustive(),
            Self::SetSecret { id, set } => f
                .debug_struct("SetSecret")
                .field("id", id)
                .field("set", set)
                .finish(),
            Self::ToggleAdvanced => f.write_str("ToggleAdvanced"),
            Self::BeginReview => f.write_str("BeginReview"),
            Self::BackToForm => f.write_str("BackToForm"),
            Self::ExposeCommand => f.write_str("ExposeCommand"),
            Self::Confirm => f.write_str("Confirm"),
            Self::WriteAndConnect { secrets } => f
                .debug_struct("WriteAndConnect")
                .field("secrets", &secrets.len())
                .finish(),
            Self::SelectQuickOAuthProvider(provider) => f
                .debug_tuple("SelectQuickOAuthProvider")
                .field(provider)
                .finish(),
            Self::SetGoogleDriveScope(scope) => {
                f.debug_tuple("SetGoogleDriveScope").field(scope).finish()
            }
            Self::BeginQuickOAuthReauth { backend, remote } => f
                .debug_struct("BeginQuickOAuthReauth")
                .field("backend", backend)
                .field("remote", remote)
                .finish(),
            Self::CancelQuickOAuthReauthTarget => f.write_str("CancelQuickOAuthReauthTarget"),
            Self::StartQuickOAuth {
                provider,
                remote,
                label,
                client_id,
                client_secret,
                reauth,
            } => f
                .debug_struct("StartQuickOAuth")
                .field("provider", provider)
                .field("remote", remote)
                .field("has_label", &label.is_some())
                .field("has_client_id", &client_id.is_some())
                .field("has_client_secret", &client_secret.is_some())
                .field("reauth", reauth)
                .finish(),
            Self::CancelQuickOAuth => f.write_str("CancelQuickOAuth"),
            Self::DismissQuickOAuthNotice => f.write_str("DismissQuickOAuthNotice"),
            Self::QuickOAuthFinished { provider, result } => f
                .debug_struct("QuickOAuthFinished")
                .field("provider", provider)
                .field("result", result)
                .finish(),
            Self::RefreshManagedRemotes => f.write_str("RefreshManagedRemotes"),
            Self::AskDeleteRemote(remote) => {
                f.debug_tuple("AskDeleteRemote").field(remote).finish()
            }
            Self::CancelDeleteRemote => f.write_str("CancelDeleteRemote"),
            Self::DeleteRemote => f.write_str("DeleteRemote"),
            Self::UpdateRemoteLabel {
                remote, backend, ..
            } => f
                .debug_struct("UpdateRemoteLabel")
                .field("remote", remote)
                .field("backend", backend)
                .finish_non_exhaustive(),
            Self::DismissSinkNotice => f.write_str("DismissSinkNotice"),
            Self::AskRollback => f.write_str("AskRollback"),
            Self::ConfirmRollback => f.write_str("ConfirmRollback"),
            Self::CancelRollback => f.write_str("CancelRollback"),
            Self::SinkFinished { remote, result } => f
                .debug_struct("SinkFinished")
                .field("remote", remote)
                .field("result", result)
                .finish(),
            Self::SinkRemotesLoaded {
                remotes,
                rollback_available,
                rollback_reason,
            } => f
                .debug_struct("SinkRemotesLoaded")
                .field("remotes", remotes)
                .field("rollback_available", rollback_available)
                .field("rollback_reason", rollback_reason)
                .finish(),
            Self::Reset => f.write_str("Reset"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigEffect {
    LoadCatalog { generation: u64 },
    Sink(ConfigSinkEffect),
}

impl From<ConfigSinkEffect> for ConfigEffect {
    fn from(effect: ConfigSinkEffect) -> Self {
        Self::Sink(effect)
    }
}

impl ConfigPageState {
    pub fn apply(&mut self, command: ConfigCommand) -> Vec<ConfigEffect> {
        match command {
            ConfigCommand::Open | ConfigCommand::Reload => {
                self.confirm = false;
                self.command_exposed = false;
                self.confirmed = None;
                vec![ConfigEffect::LoadCatalog {
                    generation: self.catalog.begin_load(),
                }]
            }
            ConfigCommand::LoadSucceeded {
                generation,
                catalog,
            } => {
                self.catalog.apply_loaded(generation, catalog);
                Vec::new()
            }
            ConfigCommand::LoadFailed {
                generation,
                failure,
            } => {
                self.catalog.apply_failed(generation, failure);
                Vec::new()
            }
            ConfigCommand::SetQuery(query) => {
                self.catalog.set_query(query);
                Vec::new()
            }
            ConfigCommand::SelectBackend(backend) => {
                if self
                    .catalog
                    .catalog()
                    .is_some_and(|catalog| catalog.get(&backend).is_some())
                {
                    self.draft = Some(ConfigDraft::new(backend));
                    self.confirm = false;
                    self.command_exposed = false;
                    self.confirmed = None;
                }
                Vec::new()
            }
            ConfigCommand::DeselectBackend => {
                self.draft = None;
                self.confirm = false;
                self.command_exposed = false;
                self.confirmed = None;
                Vec::new()
            }
            ConfigCommand::ApplyTemplate { backend, values } => {
                if let Some(draft) = &mut self.draft
                    && draft.backend == backend
                {
                    for (id, value) in values {
                        draft.set_value(id, value);
                    }
                    self.confirmed = None;
                }
                Vec::new()
            }
            ConfigCommand::SetRemote(remote) => {
                if let Some(draft) = &mut self.draft {
                    draft.remote = remote;
                    self.confirmed = None;
                }
                Vec::new()
            }
            ConfigCommand::SetValue { id, value } => {
                let secret = self.option_is_secret(&id);
                if let Some(draft) = &mut self.draft
                    && !secret
                {
                    draft.set_value(id, value);
                    self.confirmed = None;
                }
                Vec::new()
            }
            ConfigCommand::SetSecret { id, set } => {
                let secret = self.option_is_secret(&id);
                if let Some(draft) = &mut self.draft
                    && secret
                {
                    if set {
                        draft.mark_secret_set(id);
                    } else {
                        draft.clear_secret(id);
                    }
                    self.confirmed = None;
                }
                Vec::new()
            }
            ConfigCommand::ToggleAdvanced => {
                if let Some(draft) = &mut self.draft {
                    draft.advanced = !draft.advanced;
                    self.confirmed = None;
                }
                Vec::new()
            }
            ConfigCommand::BeginReview => {
                if let (Some(draft), Some(catalog)) = (&self.draft, self.catalog.catalog())
                    && draft.can_confirm(catalog)
                {
                    self.confirm = true;
                    self.command_exposed = false;
                    self.confirmed = None;
                }
                Vec::new()
            }
            ConfigCommand::BackToForm => {
                self.confirm = false;
                self.command_exposed = false;
                self.confirmed = None;
                Vec::new()
            }
            ConfigCommand::ExposeCommand => {
                if self.confirm {
                    self.command_exposed = true;
                }
                Vec::new()
            }
            ConfigCommand::Confirm => {
                if let (Some(draft), Some(catalog)) = (&self.draft, self.catalog.catalog())
                    && self.confirm
                    && draft.can_confirm(catalog)
                {
                    self.confirmed = Some(ConfigConfirmResult {
                        backend: draft.backend.clone(),
                        remote: draft.remote.clone(),
                        values: draft.confirmation_values(),
                    });
                }
                Vec::new()
            }
            ConfigCommand::WriteAndConnect { secrets } => {
                if let Some(confirmed) = self.confirmed.clone() {
                    self.sink.begin_write();
                    vec![ConfigEffect::Sink(ConfigSinkEffect::Write {
                        remote: confirmed.remote,
                        backend: confirmed.backend,
                        values: confirmed.values,
                        secrets,
                    })]
                } else {
                    Vec::new()
                }
            }
            ConfigCommand::SelectQuickOAuthProvider(provider) => {
                if !self.quick_oauth.is_authorizing() {
                    self.quick_oauth.provider = provider;
                    self.quick_oauth.reauth_remote = None;
                    if !matches!(self.quick_oauth.phase, QuickOAuthPhase::Idle) {
                        self.quick_oauth.phase = QuickOAuthPhase::Idle;
                    }
                }
                Vec::new()
            }
            ConfigCommand::SetGoogleDriveScope(scope) => {
                if !self.quick_oauth.is_authorizing() {
                    self.quick_oauth.google_scope = scope;
                }
                Vec::new()
            }
            ConfigCommand::BeginQuickOAuthReauth { backend, remote } => {
                if !self.quick_oauth.is_authorizing()
                    && let Some(provider) = provider_for_oauth_backend(&backend)
                {
                    self.quick_oauth.provider = provider;
                    self.quick_oauth.reauth_remote = Some(remote);
                    self.quick_oauth.phase = QuickOAuthPhase::Idle;
                }
                Vec::new()
            }
            ConfigCommand::CancelQuickOAuthReauthTarget => {
                if !self.quick_oauth.is_authorizing() {
                    self.quick_oauth.reauth_remote = None;
                }
                Vec::new()
            }
            ConfigCommand::StartQuickOAuth {
                provider,
                remote,
                label,
                client_id,
                client_secret,
                reauth,
            } => {
                if self.quick_oauth.is_authorizing() {
                    return Vec::new();
                }
                self.quick_oauth.provider = provider;
                let scope =
                    oauth_scope_for_provider_choice(provider, self.quick_oauth.google_scope)
                        .map(str::to_owned);
                self.quick_oauth.phase = QuickOAuthPhase::Authorizing {
                    provider,
                    remote: remote.clone(),
                    reauth,
                };
                vec![ConfigEffect::Sink(ConfigSinkEffect::AuthorizeQuickOAuth {
                    provider,
                    remote,
                    scope,
                    label,
                    client_id,
                    client_secret,
                    reauth,
                })]
            }
            ConfigCommand::CancelQuickOAuth => {
                self.quick_oauth.phase = QuickOAuthPhase::Idle;
                vec![ConfigEffect::Sink(ConfigSinkEffect::CancelQuickOAuth)]
            }
            ConfigCommand::DismissQuickOAuthNotice => {
                if !self.quick_oauth.is_authorizing() {
                    self.quick_oauth.phase = QuickOAuthPhase::Idle;
                }
                Vec::new()
            }
            ConfigCommand::QuickOAuthFinished { provider, result } => {
                if self.quick_oauth.is_authorizing() {
                    match result {
                        Ok(remote) => {
                            self.quick_oauth.reauth_remote = None;
                            self.quick_oauth.phase = QuickOAuthPhase::Connected {
                                provider,
                                remote: remote.clone(),
                            };
                            self.sink.finish_write(remote, Ok(()));
                        }
                        Err(failure) => {
                            self.quick_oauth.phase = QuickOAuthPhase::Failed { provider, failure };
                        }
                    }
                }
                Vec::new()
            }
            ConfigCommand::RefreshManagedRemotes => {
                vec![ConfigEffect::Sink(ConfigSinkEffect::RefreshRemotes)]
            }
            ConfigCommand::AskDeleteRemote(remote) => {
                self.sink.ask_delete(remote);
                Vec::new()
            }
            ConfigCommand::CancelDeleteRemote => {
                self.sink.cancel_delete();
                Vec::new()
            }
            ConfigCommand::DeleteRemote => {
                if let Some(remote) = self.sink.pending_delete().map(str::to_owned) {
                    self.sink.begin_write();
                    self.sink.cancel_delete();
                    vec![ConfigEffect::Sink(ConfigSinkEffect::Delete { remote })]
                } else {
                    Vec::new()
                }
            }
            ConfigCommand::UpdateRemoteLabel {
                remote,
                backend,
                label,
            } => {
                self.sink.begin_write();
                vec![ConfigEffect::Sink(ConfigSinkEffect::UpdateLabel {
                    remote,
                    backend,
                    label,
                })]
            }
            ConfigCommand::DismissSinkNotice => {
                self.sink.clear_notice();
                Vec::new()
            }
            ConfigCommand::AskRollback => {
                // Never offer a rollback that cannot actually be performed.
                if self.sink.rollback_available() {
                    self.sink.ask_rollback();
                }
                Vec::new()
            }
            ConfigCommand::CancelRollback => {
                self.sink.cancel_rollback();
                Vec::new()
            }
            ConfigCommand::ConfirmRollback => {
                self.sink.begin_rollback();
                vec![ConfigEffect::Sink(ConfigSinkEffect::Rollback)]
            }
            ConfigCommand::SinkFinished { remote, result } => {
                self.sink.finish_write(remote, result);
                Vec::new()
            }
            ConfigCommand::SinkRemotesLoaded {
                remotes,
                rollback_available,
                rollback_reason,
            } => {
                self.sink.set_remotes(remotes);
                self.sink
                    .set_rollback_availability(rollback_available, rollback_reason);
                Vec::new()
            }
            ConfigCommand::Reset => {
                *self = Self::default();
                Vec::new()
            }
        }
    }

    fn option_is_secret(&self, id: &OptionId) -> bool {
        let backend = self
            .draft
            .as_ref()
            .map(|draft| draft.backend.as_str())
            .unwrap_or_default();
        self.catalog
            .catalog()
            .and_then(|catalog| catalog.get(backend))
            .and_then(|spec| {
                spec.options
                    .iter()
                    .find(|option| OptionId::new(option) == *id)
            })
            .is_some_and(|option| option.is_secret())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use olyvo_rclone::{BackendOption, BackendOptionType, BackendOverview};

    fn option(
        key: &str,
        provider: Option<&str>,
        required: bool,
        secret: bool,
        advanced: bool,
    ) -> BackendOption {
        BackendOption {
            key: key.to_owned(),
            provider: provider.map(str::to_owned),
            kind: BackendOptionType::String,
            required,
            is_password: secret,
            sensitive: false,
            advanced,
            hide: 0,
            default: if secret {
                None
            } else {
                Some("default".to_owned())
            },
            examples: if secret {
                Vec::new()
            } else {
                vec![olyvo_rclone::BackendOptionExample {
                    value: "example".to_owned(),
                    help: None,
                }]
            },
            help: None,
        }
    }

    fn backend(name: &str, options: Vec<BackendOption>) -> BackendSpec {
        BackendSpec {
            name: name.to_owned(),
            description: format!("{name} description"),
            prefix: name.to_owned(),
            aliases: Vec::new(),
            hidden: false,
            overview: None,
            options,
        }
    }

    fn catalog(specs: Vec<BackendSpec>) -> CatalogView {
        CatalogView::from_specs(specs)
    }

    fn overview(tier: Option<&str>, virtual_backend: Option<bool>) -> BackendOverview {
        BackendOverview {
            backend: None,
            name: None,
            tier: tier.map(str::to_owned),
            maintainers: None,
            features_score: None,
            integration_tests: None,
            data_integrity: None,
            performance: None,
            adoption: None,
            docs: None,
            security: None,
            virtual_backend,
            remote: None,
            features: Vec::new(),
            hashes: Vec::new(),
            precision: None,
        }
    }

    #[test]
    fn search_matches_name_description_prefix_and_aliases() {
        let mut webdav = backend("webdav", Vec::new());
        webdav.description = "Remote WebDAV service".to_owned();
        webdav.prefix = "wd".to_owned();
        webdav.aliases = vec!["dav-legacy".to_owned()];
        let catalog = catalog(vec![webdav]);
        for query in ["WEB", "service", "WD", "legacy"] {
            assert_eq!(group_backends(&catalog, query).len(), 1, "{query}");
        }
        assert!(group_backends(&catalog, "missing").is_empty());
    }

    #[test]
    fn common_backends_lead_and_groups_are_stable() {
        let local = backend("local", Vec::new());
        let mut drive = backend("drive", Vec::new());
        drive.overview = Some(overview(Some("Tier 1"), None));
        let mut union = backend("union", Vec::new());
        union.overview = Some(overview(None, Some(true)));
        let rows = group_backends(&catalog(vec![drive, union, local]), "");
        assert_eq!(rows[0].name, "local");
        assert_eq!(rows[0].group, BackendGroup::Common);
        assert!(rows.iter().any(|row| row.group == BackendGroup::Virtual));
        assert!(
            rows.iter()
                .any(|row| matches!(row.group, BackendGroup::Tier(_)))
        );
    }

    #[test]
    fn catalog_load_uses_a_generation_guard() {
        let mut state = BackendCatalogState::default();
        let first = state.begin_load();
        let second = state.begin_load();
        assert_ne!(first, second);
        let fresh = catalog(vec![backend("local", Vec::new())]);
        assert!(!state.apply_loaded(first, fresh.clone()));
        assert_eq!(state.status(), ConfigStatus::Loading);
        assert!(state.apply_loaded(second, fresh));
        assert_eq!(state.status(), ConfigStatus::Ready);
        assert_eq!(state.rows().len(), 1);

        let third = state.begin_load();
        assert!(!state.apply_failed(second, CatalogFailure::CommandFailed));
        assert!(state.apply_failed(third, CatalogFailure::TimedOut));
        assert_eq!(state.failure(), Some(CatalogFailure::TimedOut));
    }

    #[test]
    fn secret_fields_are_masked_and_never_prefilled() {
        let secret = option("pass", None, true, true, false);
        let field = FormField::from_option(&secret, false).unwrap();
        assert!(field.secret);
        assert!(field.placeholder.is_none());
        assert!(field.example.is_none());
        let advanced = option("chunk", None, false, false, true);
        assert!(FormField::from_option(&advanced, false).is_none());
        assert!(FormField::from_option(&advanced, true).is_some());
        let regular = option("url", None, true, false, false);
        let field = FormField::from_option(&regular, false).unwrap();
        assert_eq!(field.placeholder.as_deref(), Some("default"));
    }

    #[test]
    fn provider_same_key_fields_keep_distinct_identities() {
        let first = option("password", Some("koofr"), false, true, false);
        let second = option("password", Some("koofrnet"), false, true, false);
        assert_ne!(OptionId::new(&first), OptionId::new(&second));
        assert_eq!(OptionId::new(&first).config_key(), "koofr_password");
        assert_eq!(OptionId::new(&second).config_key(), "koofrnet_password");
    }

    #[test]
    fn required_validation_and_remote_name_validation() {
        let catalog = catalog(vec![backend(
            "webdav",
            vec![
                option("url", None, true, false, false),
                option("pass", None, true, true, false),
            ],
        )]);
        let mut draft = ConfigDraft::new("webdav");
        draft.remote = "WebDAV".to_owned();
        assert!(!valid_remote_name(&draft.remote));
        assert_eq!(draft.missing_required(&catalog).len(), 2);
        draft.remote = "web_dav1".to_owned();
        let url = OptionId::new(&catalog.get("webdav").unwrap().options[0]);
        let pass = OptionId::new(&catalog.get("webdav").unwrap().options[1]);
        draft.set_value(url, "https://x".to_owned());
        draft.mark_secret_set(pass);
        assert!(draft.can_confirm(&catalog));
        for invalid in ["", "Upper", "has-dash", "has.dot", "中文"] {
            assert!(!valid_remote_name(invalid), "{invalid}");
        }
        assert!(valid_remote_name("a_b9"));
    }

    #[test]
    fn template_prefill_only_uses_real_option_keys_and_non_secret_fields() {
        let catalog = catalog(vec![backend(
            "webdav",
            vec![
                option("url", None, true, false, false),
                option("pass", None, true, true, false),
            ],
        )]);
        let (values, skipped) = template_prefill(
            &catalog,
            "webdav",
            &[
                ("url", "https://example.invalid"),
                ("pass", "SENTINEL"),
                ("bogus", "x"),
            ],
        )
        .unwrap();
        assert_eq!(values.len(), 1);
        assert_eq!(skipped.len(), 2);
        assert!(values.values().all(|value| !value.contains("SENTINEL")));
        assert_eq!(
            template_prefill(&catalog, "missing", &[]),
            Err(TemplateError::UnknownBackend)
        );
    }

    #[test]
    fn confirmation_masks_secrets_and_full_command_is_opt_in() {
        let catalog = catalog(vec![backend(
            "webdav",
            vec![
                option("url", None, true, false, false),
                option("pass", None, true, true, false),
            ],
        )]);
        let mut state = ConfigPageState::default();
        let generation = state.catalog.begin_load();
        state.apply(ConfigCommand::LoadSucceeded {
            generation,
            catalog: catalog.clone(),
        });
        let url = OptionId::new(&catalog.get("webdav").unwrap().options[0]);
        let pass = OptionId::new(&catalog.get("webdav").unwrap().options[1]);
        state.apply(ConfigCommand::SelectBackend("webdav".to_owned()));
        state.apply(ConfigCommand::SetRemote("my_drive".to_owned()));
        state.apply(ConfigCommand::SetValue {
            id: url,
            value: "https://example.invalid".to_owned(),
        });
        state.apply(ConfigCommand::SetSecret {
            id: pass.clone(),
            set: true,
        });
        state.apply(ConfigCommand::BeginReview);
        assert!(state.confirm);
        assert!(!state.command_exposed);
        let values = state.draft.as_ref().unwrap().confirmation_values();
        assert!(
            values
                .iter()
                .any(|value| value.id == pass && value.display == "已设置")
        );
        state.apply(ConfigCommand::Confirm);
        let confirmed = state.confirmed.clone().unwrap();
        assert!(format!("{confirmed:?}").contains("已设置"));

        let draft = state.draft.clone().unwrap();
        let mut secrets = BTreeMap::new();
        secrets.insert(pass, "SENTINEL".to_owned());
        let command = draft.full_command(&secrets).unwrap();
        assert!(command.contains("SENTINEL"));
        assert!(!format!("{draft:?}").contains("SENTINEL"));
        assert!(draft.full_command(&BTreeMap::new()).is_err());
        state.apply(ConfigCommand::ExposeCommand);
        assert!(state.command_exposed);
        state.apply(ConfigCommand::BackToForm);
        assert!(!state.confirm && !state.command_exposed);
    }

    #[test]
    fn common_template_prefill_uses_declared_non_secret_keys() {
        let catalog = catalog(vec![backend(
            "s3",
            vec![
                option("provider", None, false, false, false),
                option("access_key_id", None, false, false, false),
                option("secret_access_key", None, false, true, false),
            ],
        )]);
        let (values, skipped) = common_template_prefill(&catalog, "s3").unwrap();
        assert_eq!(values.len(), 1);
        assert_eq!(values.values().next().map(String::as_str), Some("AWS S3"));
        assert_eq!(skipped.len(), 0);
        // Unknown templates are rejected from the production path too.
        assert_eq!(
            common_template_prefill(&catalog, "missing"),
            Err(TemplateError::UnknownBackend)
        );
    }

    #[test]
    fn confirmed_handoff_is_invalidated_by_edits_and_review() {
        let catalog = catalog(vec![backend(
            "webdav",
            vec![option("url", None, true, false, false)],
        )]);
        let mut state = ConfigPageState::default();
        let generation = state.catalog.begin_load();
        state.apply(ConfigCommand::LoadSucceeded {
            generation,
            catalog,
        });
        let url = OptionId::bare("url");
        state.apply(ConfigCommand::SelectBackend("webdav".to_owned()));
        state.apply(ConfigCommand::SetRemote("my_drive".to_owned()));
        state.apply(ConfigCommand::SetValue {
            id: url.clone(),
            value: "https://example.invalid".to_owned(),
        });
        state.apply(ConfigCommand::BeginReview);
        state.apply(ConfigCommand::Confirm);
        assert!(state.confirmed.is_some());

        state.apply(ConfigCommand::BackToForm);
        assert!(state.confirmed.is_none());
        state.apply(ConfigCommand::BeginReview);
        state.apply(ConfigCommand::Confirm);
        assert!(state.confirmed.is_some());
        state.apply(ConfigCommand::SetValue {
            id: url,
            value: "https://changed.invalid".to_owned(),
        });
        assert!(state.confirmed.is_none());
        assert!(
            state
                .draft
                .as_ref()
                .unwrap()
                .values
                .values()
                .any(|value| value == "https://changed.invalid")
        );
    }

    #[test]
    fn deselect_backend_clears_draft_and_keeps_ready_catalog() {
        let catalog = catalog(vec![backend(
            "webdav",
            vec![option("url", None, true, false, false)],
        )]);
        let mut state = ConfigPageState::default();
        let generation = state.catalog.begin_load();
        state.apply(ConfigCommand::LoadSucceeded {
            generation,
            catalog,
        });
        state.apply(ConfigCommand::SetQuery("dav".to_owned()));
        state.apply(ConfigCommand::SelectBackend("webdav".to_owned()));
        assert!(state.draft.is_some());

        state.apply(ConfigCommand::DeselectBackend);
        assert!(state.draft.is_none());
        assert!(!state.confirm);
        assert!(!state.command_exposed);
        assert!(state.confirmed.is_none());
        assert_eq!(state.catalog.status(), ConfigStatus::Ready);
        assert!(state.catalog.catalog().is_some());
        assert_eq!(state.catalog.rows().len(), 1);

        // A second DeselectBackend without a draft is a no-op.
        state.apply(ConfigCommand::DeselectBackend);
        assert!(state.draft.is_none());
        assert_eq!(state.catalog.status(), ConfigStatus::Ready);
        assert_eq!(state.catalog.rows().len(), 1);
    }

    #[test]
    fn deselect_backend_from_confirmation_clears_review_state() {
        let catalog = catalog(vec![backend(
            "webdav",
            vec![option("url", None, true, false, false)],
        )]);
        let mut state = ConfigPageState::default();
        let generation = state.catalog.begin_load();
        state.apply(ConfigCommand::LoadSucceeded {
            generation,
            catalog,
        });
        state.apply(ConfigCommand::SelectBackend("webdav".to_owned()));
        state.apply(ConfigCommand::SetRemote("my_drive".to_owned()));
        state.apply(ConfigCommand::SetValue {
            id: OptionId::bare("url"),
            value: "https://example.invalid".to_owned(),
        });
        state.apply(ConfigCommand::BeginReview);
        state.apply(ConfigCommand::Confirm);
        assert!(state.confirm);
        assert!(state.confirmed.is_some());

        state.apply(ConfigCommand::DeselectBackend);
        assert!(!state.confirm);
        assert!(!state.command_exposed);
        assert!(state.confirmed.is_none());
        assert!(state.draft.is_none());
        assert_eq!(state.catalog.status(), ConfigStatus::Ready);

        // The M45→M46 handoff constraint still holds: confirmed can only be
        // produced by Confirm after BeginReview on a fresh draft.
        state.apply(ConfigCommand::SelectBackend("webdav".to_owned()));
        assert!(state.confirmed.is_none());
        state.apply(ConfigCommand::Confirm);
        assert!(state.confirmed.is_none());
    }

    #[test]
    fn full_command_is_shell_quoted_for_ordinary_values() {
        let draft = ConfigDraft {
            backend: "webdav".to_owned(),
            remote: "my_drive".to_owned(),
            values: BTreeMap::from([(
                OptionId::bare("url"),
                "https://example.invalid/dav?a=1&b=2".to_owned(),
            )]),
            secrets_set: vec![OptionId::bare("pass")],
            advanced: false,
        };
        let secrets = BTreeMap::from([(OptionId::bare("pass"), "p a's$s;quote\"".to_owned())]);
        let command = draft.full_command(&secrets).unwrap();
        assert!(command.contains("'https://example.invalid/dav?a=1&b=2'"));
        assert!(command.contains(&shell_quote("p a's$s;quote\"")));
        assert_eq!(shell_quote("a'b"), "'a'\\''b'");
    }

    #[test]
    fn retained_secrets_drop_unset_and_reclassified_values() {
        let secret_catalog = catalog(vec![backend(
            "webdav",
            vec![option("pass", None, false, true, false)],
        )]);
        let mut draft = ConfigDraft::new("webdav");
        let id = OptionId::bare("pass");
        draft.mark_secret_set(id.clone());
        let raw = BTreeMap::from([(id.clone(), "SENTINEL".to_owned())]);
        assert_eq!(
            retained_secret_values(Some(&secret_catalog), &draft, &raw).len(),
            1
        );

        draft.clear_secret(id.clone());
        assert!(retained_secret_values(Some(&secret_catalog), &draft, &raw).is_empty());

        draft.mark_secret_set(id.clone());
        // Rebuild the schema so the same key is no longer a secret field.
        let reclassified = catalog(vec![backend(
            "webdav",
            vec![option("pass", None, false, false, false)],
        )]);
        assert!(retained_secret_values(Some(&reclassified), &draft, &raw).is_empty());
    }

    #[test]
    fn secret_value_cannot_be_written_through_set_value() {
        let catalog = catalog(vec![backend(
            "crypt",
            vec![option("password", None, false, true, false)],
        )]);
        let mut state = ConfigPageState::default();
        let generation = state.catalog.begin_load();
        state.apply(ConfigCommand::LoadSucceeded {
            generation,
            catalog,
        });
        state.apply(ConfigCommand::SelectBackend("crypt".to_owned()));
        let id = OptionId::bare("password");
        state.apply(ConfigCommand::SetValue {
            id,
            value: "SENTINEL".to_owned(),
        });
        assert!(state.draft.as_ref().unwrap().values.is_empty());
        assert!(!format!("{:?}", state.draft).contains("SENTINEL"));
    }

    #[test]
    fn sink_handoff_uses_only_public_values() {
        let catalog = catalog(vec![backend(
            "webdav",
            vec![
                option("url", None, true, false, false),
                option("pass", None, true, true, false),
            ],
        )]);
        let mut state = ConfigPageState::default();
        let generation = state.catalog.begin_load();
        state.apply(ConfigCommand::LoadSucceeded {
            generation,
            catalog,
        });
        let url = OptionId::bare("url");
        let pass = OptionId::bare("pass");
        state.apply(ConfigCommand::SelectBackend("webdav".to_owned()));
        state.apply(ConfigCommand::SetRemote("my_drive".to_owned()));
        state.apply(ConfigCommand::SetValue {
            id: url,
            value: "https://example.invalid".to_owned(),
        });
        state.apply(ConfigCommand::SetSecret {
            id: pass.clone(),
            set: true,
        });
        state.apply(ConfigCommand::BeginReview);
        state.apply(ConfigCommand::Confirm);
        let effects = state.apply(ConfigCommand::WriteAndConnect {
            secrets: vec![(pass, "SENTINEL".to_owned())],
        });
        assert!(state.sink.is_writing());
        assert!(!format!("{state:?}").contains("SENTINEL"));
        assert!(!format!("{effects:?}").contains("SENTINEL"));
        state.apply(ConfigCommand::SinkFinished {
            remote: "my_drive".to_owned(),
            result: Err(ConfigSinkFailure::RemoteConflict),
        });
        assert!(!state.sink.is_writing());
        assert_eq!(
            state.sink.failure(),
            Some(ConfigSinkFailure::RemoteConflict)
        );
        state.apply(ConfigCommand::SinkRemotesLoaded {
            remotes: vec!["my_drive".to_owned()],
            rollback_available: true,
            rollback_reason: None,
        });
        assert_eq!(state.sink.remotes(), ["my_drive"]);
        state.apply(ConfigCommand::AskDeleteRemote("my_drive".to_owned()));
        assert_eq!(state.sink.pending_delete(), Some("my_drive"));
        let effects = state.apply(ConfigCommand::DeleteRemote);
        assert!(matches!(
            &effects[0],
            ConfigEffect::Sink(ConfigSinkEffect::Delete { remote }) if remote == "my_drive"
        ));
    }
}

/// Outcome categories for the app-owned config sink. No secret, config value,
/// raw stderr or user-supplied path is representable here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigSinkFailure {
    InvalidDraft,
    RemoteConflict,
    MissingSecret,
    RcloneMissing,
    OldRcloneVersion,
    AuthorizeFailed,
    AuthorizeTimedOut,
    AuthorizeCancelled,
    BackupFailed,
    WriteFailed,
    RollbackFailed,
    PermissionDenied,
    UnexpectedChange,
    ProbeFailed,
}

impl ConfigSinkFailure {
    pub fn message(self) -> &'static str {
        match self {
            Self::InvalidDraft => {
                "配置无效或 remote 名冲突检查失败。请返回修改后重试；没有写入任何文件。"
            }
            Self::RemoteConflict => {
                "同名 remote 已存在于应用独占配置中，Olyvo 不会覆盖。请换个名字，或先在账号页删除旧 remote。"
            }
            Self::MissingSecret => {
                "密钥值缺失。请重新填写标记为已设置的字段后重试；没有写入任何文件。"
            }
            Self::RcloneMissing => {
                "没有找到 rclone。请先安装 rclone 1.76.0 或更高版本；配置未改动。"
            }
            Self::OldRcloneVersion => {
                "本机 rclone 版本低于 1.76.0，请先升级；没有打开浏览器，配置未改动。"
            }
            Self::AuthorizeFailed => {
                "浏览器 OAuth 授权失败或未返回有效令牌，已取消写入；原配置保持不变。请检查网络、账号权限或自定义 Client ID 后重试。"
            }
            Self::AuthorizeTimedOut => {
                "等待浏览器完成授权超时，已停止回调监听；没有写入任何文件，可点击重试。"
            }
            Self::AuthorizeCancelled => "已取消浏览器授权并停止本地回调监听；原配置未改动。",
            Self::BackupFailed => {
                "写前备份失败，已停止写入。原配置保持不变；请检查目录权限与磁盘空间。"
            }
            Self::WriteFailed => "rclone 拒绝写入，原配置已从备份恢复。请检查字段后重试。",
            Self::RollbackFailed => {
                "写入失败且自动恢复也失败了。请保留应用数据目录并联系支持，不要删除备份文件。"
            }
            Self::PermissionDenied => {
                "没有权限访问应用独占配置目录（macOS ~/Library/Application Support/Olyvo 或 Windows %APPDATA%\\Olyvo）；原配置保持不变。"
            }
            Self::UnexpectedChange => {
                "配置在写入期间发生变化，已停止操作。请重试；如反复出现请检查其他程序是否同时修改文件。"
            }
            Self::ProbeFailed => {
                "配置写入后 live probe 未通过，已回滚原配置，因此不会显示为已连接。请检查网络与凭据后重试。"
            }
        }
    }
}

impl From<crate::app_owned_config::ConfigSinkError> for ConfigSinkFailure {
    fn from(error: crate::app_owned_config::ConfigSinkError) -> Self {
        use crate::app_owned_config::ConfigSinkError as E;
        match error {
            E::InvalidDraft => Self::InvalidDraft,
            E::RemoteConflict => Self::RemoteConflict,
            E::MissingSecret => Self::MissingSecret,
            E::RcloneMissing => Self::RcloneMissing,
            E::OldRcloneVersion => Self::OldRcloneVersion,
            E::AuthorizeFailed => Self::AuthorizeFailed,
            E::AuthorizeTimedOut => Self::AuthorizeTimedOut,
            E::AuthorizeCancelled => Self::AuthorizeCancelled,
            E::BackupFailed => Self::BackupFailed,
            E::WriteFailed => Self::WriteFailed,
            E::RollbackFailed => Self::RollbackFailed,
            E::PermissionDenied => Self::PermissionDenied,
            E::UnexpectedChange => Self::UnexpectedChange,
            E::ProbeFailed => Self::ProbeFailed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConfigSinkState {
    writing: bool,
    failure: Option<ConfigSinkFailure>,
    success: Option<String>,
    remotes: Vec<String>,
    pending_delete: Option<String>,
    pending_rollback: bool,
    /// Whether an immutable backup exists. Never shown as available without
    /// adapter-confirmed evidence.
    rollback_available: bool,
    /// Fixed, secret-free reason token when rollback is unavailable.
    rollback_reason: Option<&'static str>,
}

impl ConfigSinkState {
    pub fn is_writing(&self) -> bool {
        self.writing
    }

    pub fn failure(&self) -> Option<ConfigSinkFailure> {
        self.failure
    }

    pub fn success(&self) -> Option<&str> {
        self.success.as_deref()
    }

    pub fn remotes(&self) -> &[String] {
        &self.remotes
    }

    pub fn pending_delete(&self) -> Option<&str> {
        self.pending_delete.as_deref()
    }

    pub fn pending_rollback(&self) -> bool {
        self.pending_rollback
    }

    pub fn rollback_available(&self) -> bool {
        self.rollback_available
    }

    pub fn set_rollback_availability(&mut self, available: bool, reason: Option<&'static str>) {
        self.rollback_available = available;
        self.rollback_reason = if available { None } else { reason };
    }

    pub fn rollback_reason(&self) -> Option<&'static str> {
        self.rollback_reason
    }

    pub fn begin_write(&mut self) {
        self.writing = true;
        self.failure = None;
        self.success = None;
    }

    pub fn finish_write(&mut self, remote: String, result: Result<(), ConfigSinkFailure>) {
        self.writing = false;
        match result {
            Ok(()) => {
                self.failure = None;
                self.success = Some(remote);
            }
            Err(failure) => {
                self.failure = Some(failure);
                self.success = None;
            }
        }
    }

    pub fn set_remotes(&mut self, remotes: Vec<String>) {
        self.remotes = remotes;
    }

    pub fn ask_delete(&mut self, remote: String) {
        self.pending_delete = Some(remote);
    }

    pub fn cancel_delete(&mut self) {
        self.pending_delete = None;
    }

    pub fn clear_notice(&mut self) {
        self.failure = None;
        self.success = None;
    }

    pub fn ask_rollback(&mut self) {
        self.pending_rollback = true;
    }

    pub fn cancel_rollback(&mut self) {
        self.pending_rollback = false;
    }

    pub fn begin_rollback(&mut self) {
        self.pending_rollback = false;
        self.writing = true;
        self.failure = None;
        self.success = None;
    }
}

/// Effects carrying only public values. Raw secrets are passed to the store's
/// background task by the view at dispatch time, never stored in session state.
#[derive(Clone, PartialEq, Eq)]
pub enum ConfigSinkEffect {
    Rollback,
    Write {
        remote: String,
        backend: String,
        values: Vec<ConfirmationValue>,
        secrets: Vec<(OptionId, String)>,
    },
    AuthorizeQuickOAuth {
        provider: AccountProvider,
        remote: Option<String>,
        scope: Option<String>,
        label: Option<String>,
        client_id: Option<String>,
        client_secret: Option<String>,
        reauth: bool,
    },
    CancelQuickOAuth,
    Delete {
        remote: String,
    },
    UpdateLabel {
        remote: String,
        backend: String,
        label: Option<String>,
    },
    RefreshRemotes,
}

impl fmt::Debug for ConfigSinkEffect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rollback => f.write_str("Rollback"),
            Self::Write {
                remote,
                backend,
                values,
                secrets,
            } => f
                .debug_struct("Write")
                .field("remote", remote)
                .field("backend", backend)
                .field("values", &values.len())
                .field("secrets", &secrets.len())
                .finish_non_exhaustive(),
            Self::AuthorizeQuickOAuth {
                provider,
                remote,
                scope,
                label,
                client_id,
                client_secret,
                reauth,
            } => f
                .debug_struct("AuthorizeQuickOAuth")
                .field("provider", provider)
                .field("remote", remote)
                .field("scope", scope)
                .field("has_label", &label.is_some())
                .field("has_client_id", &client_id.is_some())
                .field("has_client_secret", &client_secret.is_some())
                .field("reauth", reauth)
                .finish(),
            Self::CancelQuickOAuth => f.write_str("CancelQuickOAuth"),
            Self::Delete { remote } => f.debug_tuple("Delete").field(remote).finish(),
            Self::UpdateLabel {
                remote,
                backend,
                label,
            } => f
                .debug_struct("UpdateLabel")
                .field("remote", remote)
                .field("backend", backend)
                .field("has_label", &label.is_some())
                .finish(),
            Self::RefreshRemotes => f.write_str("RefreshRemotes"),
        }
    }
}

#[cfg(test)]
mod rollback_availability_tests {
    use super::{
        ConfigCommand, ConfigEffect, ConfigPageState, ConfigSinkEffect, ConfigSinkFailure,
        GoogleDriveScope, QuickOAuthPhase,
    };
    use crate::accounts_model::AccountProvider;

    #[test]
    fn rollback_is_offered_only_for_available_state_with_a_reason_token() {
        let mut state = ConfigPageState::default();

        // NoBackup: rollback must not be offered, and there is no reason token.
        state.apply(ConfigCommand::SinkRemotesLoaded {
            remotes: Vec::new(),
            rollback_available: false,
            rollback_reason: None,
        });
        assert!(!state.sink.rollback_available());
        assert_eq!(state.sink.rollback_reason(), None);
        state.apply(ConfigCommand::AskRollback);
        assert!(!state.sink.pending_rollback());

        // Available: rollback may be offered; no error reason is shown.
        state.apply(ConfigCommand::SinkRemotesLoaded {
            remotes: Vec::new(),
            rollback_available: true,
            rollback_reason: None,
        });
        assert!(state.sink.rollback_available());
        assert_eq!(state.sink.rollback_reason(), None);
        state.apply(ConfigCommand::AskRollback);
        assert!(state.sink.pending_rollback());

        // Unavailable: even though a backup path may exist, rollback must be
        // disabled and the fixed reason token surfaced to the UI.
        state.apply(ConfigCommand::CancelRollback);
        state.apply(ConfigCommand::SinkRemotesLoaded {
            remotes: Vec::new(),
            rollback_available: false,
            rollback_reason: Some("backup directory unreadable"),
        });
        assert!(!state.sink.rollback_available());
        assert_eq!(
            state.sink.rollback_reason(),
            Some("backup directory unreadable")
        );
        state.apply(ConfigCommand::AskRollback);
        assert!(!state.sink.pending_rollback());
    }

    #[test]
    fn quick_oauth_commands_redact_secrets_and_track_cancel_reauth_lifecycle() {
        let mut state = ConfigPageState::default();
        let cmd = ConfigCommand::StartQuickOAuth {
            provider: AccountProvider::OneDrive,
            remote: Some("work_od".to_owned()),
            label: Some("SENTINEL_LABEL".to_owned()),
            client_id: Some("SENTINEL_CID".to_owned()),
            client_secret: Some("SENTINEL_SEC".to_owned()),
            reauth: false,
        };
        let cmd_dbg = format!("{cmd:?}");
        assert!(!cmd_dbg.contains("SENTINEL"));

        let effects = state.apply(cmd);
        assert_eq!(effects.len(), 1);
        let eff_dbg = format!("{effects:?}");
        assert!(!eff_dbg.contains("SENTINEL"));
        assert!(state.quick_oauth.is_authorizing());

        // Duplicate start while authorizing is ignored.
        assert!(
            state
                .apply(ConfigCommand::StartQuickOAuth {
                    provider: AccountProvider::Dropbox,
                    remote: None,
                    label: None,
                    client_id: None,
                    client_secret: None,
                    reauth: false,
                })
                .is_empty()
        );

        // Cancelling resets phase and emits CancelQuickOAuth effect.
        let cancel_effects = state.apply(ConfigCommand::CancelQuickOAuth);
        assert_eq!(
            cancel_effects,
            vec![ConfigEffect::Sink(ConfigSinkEffect::CancelQuickOAuth)]
        );
        assert!(!state.quick_oauth.is_authorizing());

        // Reauth targets existing remote and clears on success.
        state.apply(ConfigCommand::BeginQuickOAuthReauth {
            backend: "dropbox".to_owned(),
            remote: "team_box".to_owned(),
        });
        assert_eq!(state.quick_oauth.provider, AccountProvider::Dropbox);
        assert_eq!(state.quick_oauth.reauth_remote.as_deref(), Some("team_box"));

        state.apply(ConfigCommand::StartQuickOAuth {
            provider: AccountProvider::Dropbox,
            remote: Some("team_box".to_owned()),
            label: None,
            client_id: None,
            client_secret: None,
            reauth: true,
        });
        state.apply(ConfigCommand::QuickOAuthFinished {
            provider: AccountProvider::Dropbox,
            result: Ok("team_box".to_owned()),
        });
        assert_eq!(state.quick_oauth.reauth_remote, None);
        assert_eq!(
            state.quick_oauth.phase,
            QuickOAuthPhase::Connected {
                provider: AccountProvider::Dropbox,
                remote: "team_box".to_owned(),
            }
        );

        // Failure state transitions cleanly.
        state.apply(ConfigCommand::StartQuickOAuth {
            provider: AccountProvider::Google,
            remote: None,
            label: None,
            client_id: None,
            client_secret: None,
            reauth: false,
        });
        state.apply(ConfigCommand::QuickOAuthFinished {
            provider: AccountProvider::Google,
            result: Err(ConfigSinkFailure::ProbeFailed),
        });
        assert_eq!(
            state.quick_oauth.phase,
            QuickOAuthPhase::Failed {
                provider: AccountProvider::Google,
                failure: ConfigSinkFailure::ProbeFailed,
            }
        );
    }

    #[test]
    fn update_remote_label_emits_meta_effect_with_redacted_debug() {
        let mut state = ConfigPageState::default();
        let cmd = ConfigCommand::UpdateRemoteLabel {
            remote: "google_drive".to_owned(),
            backend: "drive".to_owned(),
            label: Some("个人网盘".to_owned()),
        };
        assert!(!format!("{cmd:?}").contains("个人网盘"));

        let effects = state.apply(cmd);
        assert!(state.sink.is_writing());
        assert_eq!(
            effects,
            vec![ConfigEffect::Sink(ConfigSinkEffect::UpdateLabel {
                remote: "google_drive".to_owned(),
                backend: "drive".to_owned(),
                label: Some("个人网盘".to_owned()),
            })]
        );
        assert!(!format!("{effects:?}").contains("个人网盘"));

        state.apply(ConfigCommand::SinkFinished {
            remote: "google_drive".to_owned(),
            result: Ok(()),
        });
        assert!(!state.sink.is_writing());
        assert_eq!(state.sink.success(), Some("google_drive"));
    }

    #[test]
    fn google_drive_scope_defaults_to_readonly_and_supports_explicit_opt_in() {
        let mut state = ConfigPageState::default();
        assert_eq!(state.quick_oauth.google_scope, GoogleDriveScope::ReadOnly);

        state.apply(ConfigCommand::SetGoogleDriveScope(
            GoogleDriveScope::FullDrive,
        ));
        let effects = state.apply(ConfigCommand::StartQuickOAuth {
            provider: AccountProvider::Google,
            remote: None,
            label: None,
            client_id: None,
            client_secret: None,
            reauth: false,
        });
        assert_eq!(
            effects,
            vec![ConfigEffect::Sink(ConfigSinkEffect::AuthorizeQuickOAuth {
                provider: AccountProvider::Google,
                remote: None,
                scope: Some("drive".to_owned()),
                label: None,
                client_id: None,
                client_secret: None,
                reauth: false,
            })]
        );
    }
}
