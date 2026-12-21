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
//!
//! Split out of the former 2.4k-line `backend_config_model.rs` without behaviour
//! changes: this file keeps the shared vocabulary and helpers, `quick_oauth` the
//! Quick OAuth phase machine and `universal` the form + sink state machines.
//! Private items stay reachable because every submodule is a descendant.

use crate::models::accounts_model::AccountProvider;
use olyvo_rclone::{BackendCatalog, BackendOption, BackendSpec};
use std::{collections::BTreeMap, fmt};

mod quick_oauth;
mod universal;

pub use quick_oauth::*;
pub use universal::*;

#[cfg(test)]
mod tests;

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
/// Defaults to FullDrive because copying into Drive, folder creation and
/// guarded rename/edit write-back are core workbench actions. Read-only
/// remains an explicit safer choice for accounts that only need browsing and
/// copying out of Drive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GoogleDriveScope {
    ReadOnly,
    DriveFile,
    #[default]
    FullDrive,
}

impl GoogleDriveScope {
    /// Most useful first so the default is also the leading choice.
    pub const ALL: [Self; 3] = [Self::FullDrive, Self::DriveFile, Self::ReadOnly];

    pub const fn as_scope_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "drive.readonly",
            Self::DriveFile => "drive.file",
            Self::FullDrive => "drive",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::FullDrive => "完整读写（推荐）",
            Self::DriveFile => "受限写入（仅本应用文件）",
            Self::ReadOnly => "仅浏览（安全）",
        }
    }

    /// Short badge shown on the provider card for the active Google scope.
    pub const fn badge(self) -> &'static str {
        match self {
            Self::FullDrive => "可读写",
            Self::DriveFile => "受限写入",
            Self::ReadOnly => "只读浏览",
        }
    }

    /// Concise capability explanation shown beside the scope choices and in
    /// the provider card. Explicitly states what the scope cannot do so a
    /// broader selection never reads as unrestricted cloud access.
    pub const fn summary(self) -> &'static str {
        match self {
            Self::FullDrive => {
                "浏览整个 Google Drive，并可作为复制目标、新建文件夹、重命名或编辑写回；不会删除、移动或覆盖。"
            }
            Self::DriveFile => {
                "仅访问 Olyvo 创建或你在 Google 选择器中授权的文件；可写入这些文件，但不能浏览整个 Drive。"
            }
            Self::ReadOnly => {
                "只读浏览、搜索、预览，并可作为跨云复制来源；不能写入 Google Drive、新建文件夹、重命名或编辑写回。"
            }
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

impl From<crate::infra::app_owned_config::ConfigSinkError> for ConfigSinkFailure {
    fn from(error: crate::infra::app_owned_config::ConfigSinkError) -> Self {
        use crate::infra::app_owned_config::ConfigSinkError as E;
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
