//! Full-page 3-tab workspace view (`WorkspaceView::AddCloud`) for connecting
//! and managing cloud spaces:
//!
//! 1. `添加云盘` — cross-platform (macOS / Windows) app-owned OAuth for
//!    Google Drive (`drive.readonly`), OneDrive and Dropbox via controlled
//!    `rclone --config= authorize`, `0600` pre-write backup/rollback, and live
//!    root listing probe gating (ADR-0013).
//! 2. `全部协议` — schema-driven backend catalog search, templates,
//!    required/advanced fields, remote-name validation, optional friendly display
//!    label (persisted to `0600` `remotes_meta.json`), masked secret inputs, and
//!    ADR-0012 pre-write exposure confirmation with opt-in full-command reveal/copy.
//! 3. `已连接` — default management tab; configured remotes from `SessionState::sidebar_remotes()`
//!    with honest `ProbeStatus` badges, OAuth re-auth/disconnect, app-owned remote
//!    deletion, and user-confirmed `0600` config rollback (`RollbackState`).

use crate::infra::app_owned_config::suggest_oauth_remote_name;
use crate::infra::app_owned_meta::{RemoteMeta, load_remotes_meta, upsert_remote_meta};
use crate::models::accounts_model::{
    AccountProvider, AccountsCommand, NO_DELETE_NOTICE, approved_scopes,
};
use crate::models::backend_config_model::{
    COMMON_TEMPLATES, CONFIG_PATH_NOTICE, CatalogView, ConfigCommand, ConfigDraft, ConfigStatus,
    EXPOSURE_STORAGE_NOTICE, EXPOSURE_WARNING, FieldSection, OAUTH_APP_OWNED_NOTICE,
    OAUTH_DISK_ENCRYPTION_NOTICE, OptionId, QuickOAuthPhase, WRITE_ACTION_NOTICE,
    common_template_prefill, form_fields, provider_for_oauth_backend, retained_secret_values,
    valid_remote_name,
};
use crate::session::{
    Command, PaneId, ProbeStatus, RemoteSource, SessionState, SidebarRemote, WorkspaceView,
};
use crate::store::SessionStore;
use crate::theme::palette::{Palette, tabular_figures};
use crate::theme::tokens::{RADIUS_PILL, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XS};
use crate::views::components::{
    BadgeTone, NoticeTone, colored_badge, compact_section_card, empty_or_error_panel,
    inline_empty_state, inline_status_panel, notice_card, record_card, record_row_card,
    section_card, status_badge,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, StyledExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputContentType, InputEvent, InputState},
    spinner::Spinner,
    switch::Switch,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::{BTreeMap, BTreeSet};

const MAX_FRIENDLY_LABEL_LEN: usize = 128;

/// Footer disclosure kept accurate: imported remotes are discovered through a
/// read-only probe that consults the user's personal rclone config, and Olyvo
/// never modifies that config.
pub(crate) const ADD_CLOUD_FOOTER_PRIVACY: &str =
    "外部导入的 rclone 云盘只读 · 不会修改你的 rclone 配置";

/// Three segments of `AddCloudView`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum AddCloudTab {
    QuickOAuth,
    UniversalRclone,
    #[default]
    ConnectedAndRollback,
}

impl AddCloudTab {
    pub(crate) const ALL: [Self; 3] = [
        Self::ConnectedAndRollback,
        Self::QuickOAuth,
        Self::UniversalRclone,
    ];

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::QuickOAuth => "添加云盘",
            Self::UniversalRclone => "全部协议",
            Self::ConnectedAndRollback => "已连接",
        }
    }

    const fn icon(self) -> IconName {
        match self {
            Self::QuickOAuth => IconName::Cloud,
            Self::UniversalRclone => IconName::Boxes,
            Self::ConnectedAndRollback => IconName::Plug,
        }
    }
}

/// One field row inside the pre-write confirmation summary.
/// Secret rows store only `"已设置"` or `"未设置"`, never a raw secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConfirmationFieldRow {
    pub id: OptionId,
    pub label: String,
    pub display_value: String,
    pub secret: bool,
    pub is_set: bool,
}

/// Pure view model for the Tab 2 pre-write confirmation card.
///
/// Built without copying any raw secret values unless `command_exposed` is
/// explicitly requested by the user after reading the plaintext/ps exposure warning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConfirmationViewModel {
    pub backend: String,
    pub remote: String,
    pub friendly_label: Option<String>,
    pub target_notice: &'static str,
    pub exposure_warning: &'static str,
    pub storage_notice: &'static str,
    pub write_notice: &'static str,
    pub rows: Vec<ConfirmationFieldRow>,
    pub exposed_command: Option<String>,
}

impl ConfirmationViewModel {
    pub(crate) fn build(
        draft: &ConfigDraft,
        catalog: Option<&CatalogView>,
        friendly_label: Option<&str>,
        command_exposed: bool,
        secret_values: &BTreeMap<OptionId, String>,
    ) -> Self {
        let mut rows = Vec::new();
        let mut seen = BTreeSet::new();

        if let Some(spec) = catalog.and_then(|c| c.get(&draft.backend)) {
            for field in form_fields(spec, draft.advanced) {
                seen.insert(field.id.clone());
                if field.secret {
                    let is_set = draft.secret_is_set(&field.id);
                    rows.push(ConfirmationFieldRow {
                        label: field_label(&field.id),
                        id: field.id,
                        display_value: if is_set { "已设置" } else { "未设置" }.to_owned(),
                        secret: true,
                        is_set,
                    });
                } else if let Some(value) = draft.values.get(&field.id)
                    && !value.is_empty()
                {
                    rows.push(ConfirmationFieldRow {
                        label: field_label(&field.id),
                        id: field.id,
                        display_value: value.clone(),
                        secret: false,
                        is_set: true,
                    });
                }
            }
        }

        // Include any draft entries not covered above (e.g. if catalog was
        // temporarily unavailable or advanced was toggled after editing).
        for value in draft.confirmation_values() {
            if seen.insert(value.id.clone()) {
                rows.push(ConfirmationFieldRow {
                    label: field_label(&value.id),
                    id: value.id,
                    display_value: if value.secret {
                        if value.set {
                            "已设置".to_owned()
                        } else {
                            "未设置".to_owned()
                        }
                    } else {
                        value.display
                    },
                    secret: value.secret,
                    is_set: value.set,
                });
            }
        }

        let exposed_command = if command_exposed {
            let retained = retained_secret_values(catalog, draft, secret_values);
            draft.full_command(&retained).ok()
        } else {
            None
        };

        let clean_label = friendly_label
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        Self {
            backend: draft.backend.clone(),
            remote: draft.remote.clone(),
            friendly_label: clean_label,
            target_notice: CONFIG_PATH_NOTICE,
            exposure_warning: EXPOSURE_WARNING,
            storage_notice: EXPOSURE_STORAGE_NOTICE,
            write_notice: WRITE_ACTION_NOTICE,
            rows,
            exposed_command,
        }
    }

    /// Plain-text summary lines corresponding to every non-command text rendered
    /// in the confirmation view. Never contains secret values.
    #[cfg(test)]
    pub(crate) fn summary_lines(&self) -> Vec<String> {
        let mut lines = vec![
            format!("云盘类型：{} · 标识：{}", self.backend, self.remote),
            self.target_notice.to_owned(),
        ];
        if let Some(label) = &self.friendly_label {
            lines.push(format!("友好名称：{label}"));
        }
        for row in &self.rows {
            lines.push(format!("{}: {}", row.label, row.display_value));
        }
        lines.push(self.exposure_warning.to_owned());
        lines.push(self.storage_notice.to_owned());
        lines.push(self.write_notice.to_owned());
        lines
    }
}

/// Validates an app-owned remote name according to Olyvo + ADR-0012 rules.
pub(crate) fn valid_app_owned_remote_input(remote: &str) -> bool {
    !remote.starts_with("olyvo_") && valid_remote_name(remote)
}

/// Validates the optional friendly display label stored in `remotes_meta.json`.
pub(crate) fn validate_friendly_label(raw: &str) -> Result<Option<String>, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > MAX_FRIENDLY_LABEL_LEN {
        return Err("友好名称长度不能超过 128 个字节。");
    }
    if trimmed.chars().any(char::is_control) {
        return Err("友好名称不能包含控制字符。");
    }
    Ok(Some(trimmed.to_owned()))
}

pub(crate) fn next_expanded_scope_provider(
    current: Option<AccountProvider>,
    target: AccountProvider,
) -> Option<AccountProvider> {
    if current == Some(target) {
        None
    } else {
        Some(target)
    }
}

pub(crate) struct AddCloudView {
    store: Entity<SessionStore>,
    active_tab: AddCloudTab,
    expanded_scope_provider: Option<AccountProvider>,
    show_oauth_advanced: bool,
    show_custom_oauth_client: bool,
    quick_remote_input: Entity<InputState>,
    quick_remote_value: String,
    quick_label_input: Entity<InputState>,
    quick_label_value: String,
    quick_client_id_input: Entity<InputState>,
    quick_client_id_value: String,
    quick_client_secret_input: Entity<InputState>,
    quick_client_secret_value: String,
    search_input: Entity<InputState>,
    remote_input: Entity<InputState>,
    label_input: Entity<InputState>,
    fields: BTreeMap<OptionId, (Entity<InputState>, Subscription)>,
    name_blurred: bool,
    search_value: String,
    remote_value: String,
    label_value: String,
    /// Masked secret values retained only for explicit opt-in command reveal
    /// and the confirmed `WriteAndConnect` handoff. Never enters `SessionState`.
    secret_values: BTreeMap<OptionId, String>,
    exposed_command: Option<String>,
    pending_write_meta: Option<(String, String, Option<String>)>,
    copied_command_feedback: bool,
    editing_label_remote: Option<(String, String)>,
    editing_label_input: Entity<InputState>,
    editing_label_value: String,
    _subscriptions: Vec<Subscription>,
}

impl AddCloudView {
    pub(crate) fn new(
        store: Entity<SessionStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let quick_remote_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("可选云盘名称（留空自动生成，如 google_drive）")
        });
        let quick_label_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("可选友好名称，例如：个人 Google Drive")
        });
        let quick_client_id_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("留空默认使用 rclone 内置客户端；可填自定义桌面 Client ID")
        });
        let quick_client_secret_input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("可选自定义 Client Secret（绝不写入日志或会话历史）")
        });
        let search_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("按名称、描述、prefix、别名搜索（全部 rclone 协议）…")
        });
        let remote_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("云盘名称：小写字母、数字、下划线，例如 nas_home")
        });
        let label_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("可选友好名称，例如：家用 NAS"));
        let editing_label_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("输入新的显示名称（留空则恢复默认标识）")
        });

        let quick_remote_sub = cx.subscribe_in(
            &quick_remote_input,
            window,
            |this, input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = input.read(cx).value().to_string();
                    if value != this.quick_remote_value {
                        this.quick_remote_value = value;
                        cx.notify();
                    }
                }
            },
        );
        let quick_label_sub = cx.subscribe_in(
            &quick_label_input,
            window,
            |this, input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = input.read(cx).value().to_string();
                    if value != this.quick_label_value {
                        this.quick_label_value = value;
                        cx.notify();
                    }
                }
            },
        );
        let quick_client_id_sub = cx.subscribe_in(
            &quick_client_id_input,
            window,
            |this, input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = input.read(cx).value().to_string();
                    if value != this.quick_client_id_value {
                        this.quick_client_id_value = value;
                        cx.notify();
                    }
                }
            },
        );
        let quick_client_secret_sub = cx.subscribe_in(
            &quick_client_secret_input,
            window,
            |this, input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = input.read(cx).value().to_string();
                    if value != this.quick_client_secret_value {
                        this.quick_client_secret_value = value;
                        cx.notify();
                    }
                }
            },
        );
        let search_sub = cx.subscribe_in(
            &search_input,
            window,
            |this, input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = input.read(cx).value().to_string();
                    if value != this.search_value {
                        this.search_value = value.clone();
                        this.dispatch_config(ConfigCommand::SetQuery(value), cx);
                    }
                }
            },
        );
        let remote_sub = cx.subscribe_in(
            &remote_input,
            window,
            |this, input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Blur) && !this.remote_value.is_empty() {
                    this.name_blurred = true;
                    cx.notify();
                }
                if matches!(event, InputEvent::Change) {
                    let value = input.read(cx).value().to_string();
                    if value != this.remote_value {
                        this.remote_value = value.clone();
                        this.exposed_command = None;
                        this.copied_command_feedback = false;
                        this.dispatch_config(ConfigCommand::SetRemote(value), cx);
                    }
                }
            },
        );
        let label_sub = cx.subscribe_in(
            &label_input,
            window,
            |this, input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = input.read(cx).value().to_string();
                    if value != this.label_value {
                        this.label_value = value;
                        cx.notify();
                    }
                }
            },
        );
        let editing_label_sub = cx.subscribe_in(
            &editing_label_input,
            window,
            |this, input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = input.read(cx).value().to_string();
                    if value != this.editing_label_value {
                        this.editing_label_value = value;
                        cx.notify();
                    }
                }
            },
        );
        let store_sub = cx.observe(&store, |this, store, cx| {
            this.handle_store_update(&store, cx);
        });

        // Keep app-owned remote list and rollback status fresh when opening the page.
        store.update(cx, |store, cx| {
            store.dispatch(Command::Config(ConfigCommand::RefreshManagedRemotes), cx);
        });

        Self {
            store,
            // The page is the cloud manager first; adding is an explicit tab.
            active_tab: AddCloudTab::ConnectedAndRollback,
            expanded_scope_provider: None,
            show_oauth_advanced: false,
            show_custom_oauth_client: false,
            quick_remote_input,
            quick_remote_value: String::new(),
            quick_label_input,
            quick_label_value: String::new(),
            quick_client_id_input,
            quick_client_id_value: String::new(),
            quick_client_secret_input,
            quick_client_secret_value: String::new(),
            search_input,
            remote_input,
            label_input,
            fields: BTreeMap::new(),
            name_blurred: false,
            search_value: String::new(),
            remote_value: String::new(),
            label_value: String::new(),
            secret_values: BTreeMap::new(),
            exposed_command: None,
            pending_write_meta: None,
            copied_command_feedback: false,
            editing_label_remote: None,
            editing_label_input,
            editing_label_value: String::new(),
            _subscriptions: vec![
                quick_remote_sub,
                quick_label_sub,
                quick_client_id_sub,
                quick_client_secret_sub,
                search_sub,
                remote_sub,
                label_sub,
                editing_label_sub,
                store_sub,
            ],
        }
    }

    pub(crate) fn begin_rename_remote(
        &mut self,
        raw_name: String,
        backend: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let short_name = raw_name
            .strip_prefix("app/")
            .unwrap_or(&raw_name)
            .to_owned();
        let state = self.store.read(cx).state().clone();
        let current_label = state
            .app_owned_meta()
            .get(&short_name)
            .and_then(|meta| meta.label.clone())
            .unwrap_or_default();
        self.editing_label_remote =
            Some((short_name, backend.unwrap_or_else(|| "custom".to_owned())));
        self.editing_label_value = current_label.clone();
        self.editing_label_input.update(cx, |input, cx| {
            input.set_value(&current_label, window, cx);
        });
        self.set_tab(AddCloudTab::ConnectedAndRollback, cx);
    }

    pub(crate) fn set_tab(&mut self, tab: AddCloudTab, cx: &mut Context<Self>) {
        self.active_tab = tab;
        match tab {
            AddCloudTab::QuickOAuth => {}
            AddCloudTab::UniversalRclone => {
                if self.store.read(cx).state().config().catalog.status() == ConfigStatus::Idle {
                    self.dispatch_config(ConfigCommand::Open, cx);
                }
            }
            AddCloudTab::ConnectedAndRollback => {
                self.dispatch_config(ConfigCommand::RefreshManagedRemotes, cx);
            }
        }
        cx.notify();
    }

    fn handle_store_update(&mut self, store: &Entity<SessionStore>, cx: &mut Context<Self>) {
        if let Some((pending_remote, _, _)) = &self.pending_write_meta {
            let sink = &store.read(cx).state().config().sink;
            if !sink.is_writing() {
                if sink.success() == Some(pending_remote.as_str()) {
                    if let Some((remote, backend, label)) = self.pending_write_meta.take()
                        && label.is_some()
                    {
                        self.persist_friendly_label(remote, backend, label, cx);
                    }
                } else if sink.failure().is_some() {
                    self.pending_write_meta = None;
                }
            }
        }
        if matches!(
            store.read(cx).state().config().quick_oauth.phase,
            QuickOAuthPhase::Connected { .. }
        ) {
            self.quick_client_secret_value.clear();
        }
        cx.notify();
    }

    fn persist_friendly_label(
        &mut self,
        remote: String,
        backend: String,
        label: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(dir) = olyvo_journal::default_data_dir() else {
            return;
        };
        let meta = RemoteMeta { backend, label };
        let work = cx.background_spawn(async move {
            let _ = upsert_remote_meta(&dir, &remote, meta);
            load_remotes_meta(&dir)
        });
        cx.spawn(async move |this, cx| {
            let loaded = work.await;
            let _ = this.update(cx, |sheet, cx| {
                sheet.store.update(cx, |store, cx| {
                    store.dispatch(Command::AppOwnedMetaLoaded(loaded), cx);
                });
            });
        })
        .detach();
    }

    fn dispatch_config(&mut self, command: ConfigCommand, cx: &mut Context<Self>) {
        self.store
            .update(cx, |store, cx| store.dispatch(Command::Config(command), cx));
    }

    fn dispatch_accounts(&mut self, command: AccountsCommand, cx: &mut Context<Self>) {
        self.store.update(cx, |store, cx| {
            store.dispatch(Command::Accounts(command), cx)
        });
    }

    pub(crate) fn clear_sensitive_transient_state(&mut self) {
        self.expanded_scope_provider = None;
        self.show_custom_oauth_client = false;
        self.quick_client_secret_value.clear();
        self.exposed_command = None;
        self.copied_command_feedback = false;
        self.secret_values.clear();
    }

    fn return_home(&mut self, cx: &mut Context<Self>) {
        self.clear_sensitive_transient_state();
        self.store.update(cx, |store, cx| {
            store.dispatch(Command::SetWorkspaceView(WorkspaceView::Home), cx);
        });
    }

    fn select_backend(&mut self, backend: String, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_form(window, cx);
        self.dispatch_config(ConfigCommand::SelectBackend(backend), cx);
    }

    fn clear_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.fields.clear();
        self.secret_values.clear();
        self.exposed_command = None;
        self.copied_command_feedback = false;
        self.pending_write_meta = None;
        self.name_blurred = false;
        self.remote_value.clear();
        self.label_value.clear();
        self.remote_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.label_input
            .update(cx, |input, cx| input.set_value("", window, cx));
    }

    fn back_to_backend_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_form(window, cx);
        self.dispatch_config(ConfigCommand::DeselectBackend, cx);
    }

    fn reset_universal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_form(window, cx);
        self.search_value.clear();
        self.search_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.dispatch_config(ConfigCommand::DeselectBackend, cx);
        self.dispatch_config(ConfigCommand::SetQuery(String::new()), cx);
    }

    fn prepare_fields(
        &mut self,
        state: &SessionState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.quick_client_secret_value.is_empty()
            && !self.quick_client_secret_input.read(cx).value().is_empty()
        {
            self.quick_client_secret_input
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
        let config = state.config();
        let Some(draft) = &config.draft else {
            self.fields.clear();
            return;
        };
        let Some(spec) = config.catalog.catalog().and_then(|c| c.get(&draft.backend)) else {
            return;
        };
        for field in form_fields(spec, draft.advanced) {
            let id = field.id;
            if self.fields.contains_key(&id) {
                continue;
            }
            let secret = field.secret;
            let value = if secret {
                self.secret_values.get(&id)
            } else {
                draft.values.get(&id)
            }
            .cloned()
            .unwrap_or_default();
            let placeholder = if secret {
                format!("{}（保密输入）", field_label(&id))
            } else if let Some(example) = &field.example {
                format!("例如：{example}")
            } else if let Some(default) = &field.placeholder {
                format!("默认：{default}")
            } else {
                field_label(&id)
            };
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(secret)
                    .placeholder(placeholder)
                    .default_value(value)
            });
            let key = id.clone();
            let sub = cx.subscribe_in(
                &input,
                window,
                move |this, input, event: &InputEvent, _, cx| {
                    if !matches!(event, InputEvent::Change) {
                        return;
                    }
                    let value = input.read(cx).value().to_string();
                    this.exposed_command = None;
                    this.copied_command_feedback = false;
                    if secret {
                        let set = !value.is_empty();
                        if set {
                            this.secret_values.insert(key.clone(), value);
                        } else {
                            this.secret_values.remove(&key);
                        }
                        this.dispatch_config(
                            ConfigCommand::SetSecret {
                                id: key.clone(),
                                set,
                            },
                            cx,
                        );
                    } else {
                        this.dispatch_config(
                            ConfigCommand::SetValue {
                                id: key.clone(),
                                value,
                            },
                            cx,
                        );
                    }
                },
            );
            self.fields.insert(id, (input, sub));
        }
    }

    fn apply_template(&mut self, backend: &str, cx: &mut Context<Self>) {
        let values = {
            let state = self.store.read(cx).state();
            let Some(catalog) = state.config().catalog.catalog() else {
                return;
            };
            match common_template_prefill(catalog, backend) {
                Ok((values, _skipped)) => values,
                Err(_) => return,
            }
        };
        self.fields.clear();
        self.dispatch_config(
            ConfigCommand::ApplyTemplate {
                backend: backend.to_owned(),
                values,
            },
            cx,
        );
    }

    fn expose_command(&mut self, cx: &mut Context<Self>) {
        let state = self.store.read(cx).state();
        let Some(draft) = state.config().draft.clone() else {
            return;
        };
        let catalog = state.config().catalog.catalog();
        let secrets = retained_secret_values(catalog, &draft, &self.secret_values);
        self.secret_values = secrets.clone();
        let Ok(command) = draft.full_command(&secrets) else {
            return;
        };
        self.exposed_command = Some(command);
        self.copied_command_feedback = false;
        self.dispatch_config(ConfigCommand::ExposeCommand, cx);
    }

    fn select_oauth_provider(&mut self, provider: AccountProvider, cx: &mut Context<Self>) {
        if self.expanded_scope_provider.is_some() {
            self.expanded_scope_provider = Some(provider);
        }
        self.dispatch_config(ConfigCommand::SelectQuickOAuthProvider(provider), cx);
    }

    fn toggle_scope_preview(&mut self, provider: AccountProvider, cx: &mut Context<Self>) {
        let next = next_expanded_scope_provider(self.expanded_scope_provider, provider);
        self.expanded_scope_provider = next;
        if next.is_some() {
            self.dispatch_config(ConfigCommand::SelectQuickOAuthProvider(provider), cx);
        } else {
            cx.notify();
        }
    }

    fn start_quick_oauth(&mut self, provider: AccountProvider, cx: &mut Context<Self>) {
        let reauth_remote = self
            .store
            .read(cx)
            .state()
            .config()
            .quick_oauth
            .reauth_remote
            .clone();
        let reauth = reauth_remote.is_some();
        let remote = match reauth_remote {
            Some(target) => Some(target),
            None => {
                let trimmed = self.quick_remote_value.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            }
        };
        let label = validate_friendly_label(&self.quick_label_value)
            .ok()
            .flatten();
        let client_id = {
            let trimmed = self.quick_client_id_value.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        };
        let client_secret = {
            let trimmed = self.quick_client_secret_value.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        };
        self.dispatch_config(
            ConfigCommand::StartQuickOAuth {
                provider,
                remote,
                label,
                client_id,
                client_secret,
                reauth,
            },
            cx,
        );
    }

    fn open_app_owned_browse(&mut self, remote: &str, cx: &mut Context<Self>) {
        let Ok(path) = olyvo_domain::CloudPath::root(remote) else {
            return;
        };
        self.clear_sensitive_transient_state();
        self.store.update(cx, |store, cx| {
            store.dispatch(
                Command::OpenAppOwned {
                    pane: PaneId::Primary,
                    path,
                },
                cx,
            );
            store.dispatch(Command::SetWorkspaceView(WorkspaceView::Browse), cx);
        });
    }
}

impl Render for AddCloudView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::current(cx);
        let state = self.store.read(cx).state().clone();
        self.prepare_fields(&state, window, cx);

        let hero_header = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_4()
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .size(px(38.))
                            .rounded(px(11.))
                            .border_1()
                            .border_color(palette.border)
                            .bg(palette.accent_soft)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Icon::new(IconName::Cloud)
                                    .small()
                                    .text_color(palette.accent_text),
                            ),
                    )
                    .child(
                        v_flex()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_size(px(22.))
                                    .font_semibold()
                                    .text_color(palette.text)
                                    .child("云盘管理"),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(palette.text_muted)
                                    .child("管理已有连接，或添加新的 OAuth 云盘与 rclone 协议。"),
                            ),
                    ),
            )
            .child(
                Button::new("add-cloud-page-back-home")
                    .ghost()
                    .small()
                    .icon(IconName::ArrowLeft)
                    .label("返回首页")
                    .on_click(cx.listener(|this, _, _, cx| this.return_home(cx))),
            );

        // A quiet underline nav keeps the three destinations legible without
        // turning them into three full-width cards above the actual work.
        let mut tabs_bar = h_flex()
            .w_full()
            .items_center()
            .gap_1()
            .border_b_1()
            .border_color(palette.border);
        for tab in AddCloudTab::ALL {
            let active = self.active_tab == tab;
            tabs_bar = tabs_bar.child(
                h_flex()
                    .id(SharedString::from(format!("add-cloud-tab-{}", tab.label())))
                    .h(px(38.))
                    .px_3()
                    .gap_1p5()
                    .items_center()
                    .cursor_pointer()
                    .border_b_1()
                    .border_color(if active {
                        palette.accent
                    } else {
                        transparent_black()
                    })
                    .text_sm()
                    .when(active, |d| d.font_semibold().text_color(palette.text))
                    .when(!active, |d| {
                        d.font_medium()
                            .text_color(palette.text_muted)
                            .hover(|s| s.text_color(palette.text).bg(palette.hover_bg))
                    })
                    .child(Icon::new(tab.icon()).small().text_color(if active {
                        palette.accent_text
                    } else {
                        palette.text_subtle
                    }))
                    .child(tab.label())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_tab(tab, cx);
                    })),
            );
        }

        let content = match self.active_tab {
            AddCloudTab::QuickOAuth => self.render_quick_oauth_tab(&state, &palette, cx),
            AddCloudTab::UniversalRclone => self.render_universal_rclone_tab(&state, &palette, cx),
            AddCloudTab::ConnectedAndRollback => {
                self.render_connected_and_rollback_tab(&state, &palette, cx)
            }
        };

        let footer_note = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_4()
            .pt_3()
            .border_t_1()
            .border_color(palette.border)
            .child(
                h_flex()
                    .items_center()
                    .gap_1p5()
                    .child(
                        Icon::new(IconName::ShieldCheck)
                            .xsmall()
                            .text_color(palette.text_subtle),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_subtle)
                            .child(ADD_CLOUD_FOOTER_PRIVACY),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(palette.text_subtle)
                    .child("Olyvo 云盘配置 · 仅保存于本机"),
            );

        div()
            .id("add-cloud-page-scroll")
            .size_full()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(1040.))
                    .mx_auto()
                    .px_6()
                    .py_5()
                    .gap_4()
                    .child(hero_header)
                    .child(tabs_bar)
                    .child(content)
                    .child(footer_note),
            )
    }
}

fn backend_title(backend: &str) -> String {
    COMMON_TEMPLATES
        .iter()
        .find(|template| template.backend == backend)
        .map(|template| template.title.to_owned())
        .unwrap_or_else(|| backend.to_owned())
}

fn field_label(id: &OptionId) -> String {
    if id.provider.is_some() {
        return id.label();
    }
    match id.key.as_str() {
        "url" => "服务器地址 (url)".into(),
        "host" => "主机地址 (host)".into(),
        "user" => "用户名 (user)".into(),
        "pass" | "password" => "密码 (pass)".into(),
        _ => id.label(),
    }
}

mod manage;
mod quick_oauth;
mod universal;

#[cfg(test)]
mod tests;
