//! Full-page 3-tab workspace view (`WorkspaceView::AddCloud`) for connecting
//! and managing cloud spaces:
//!
//! 1. `快捷连接 OAuth` — cross-platform (macOS / Windows) app-owned OAuth for
//!    Google Drive (`drive.readonly`), OneDrive and Dropbox via controlled
//!    `rclone --config= authorize`, `0600` pre-write backup/rollback, and live
//!    root listing probe gating (ADR-0013).
//! 2. `全部协议` — schema-driven backend catalog search, templates,
//!    required/advanced fields, remote-name validation, optional friendly display
//!    label (persisted to `0600` `remotes_meta.json`), masked secret inputs, and
//!    ADR-0012 pre-write exposure confirmation with opt-in full-command reveal/copy.
//! 3. `已连接与回滚` — configured remotes from `SessionState::sidebar_remotes()`
//!    with honest `ProbeStatus` badges, OAuth re-auth/disconnect, app-owned remote
//!    deletion, and user-confirmed `0600` config rollback (`RollbackState`).

use crate::accounts_model::{AccountProvider, AccountsCommand, NO_DELETE_NOTICE, approved_scopes};
use crate::app_owned_config::suggest_oauth_remote_name;
use crate::app_owned_meta::{RemoteMeta, load_remotes_meta, upsert_remote_meta};
use crate::backend_config_model::{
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
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, StyledExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputContentType, InputEvent, InputState},
    spinner::Spinner,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::{BTreeMap, BTreeSet};

const MAX_FRIENDLY_LABEL_LEN: usize = 128;

/// Three segments of `AddCloudView`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum AddCloudTab {
    #[default]
    QuickOAuth,
    UniversalRclone,
    ConnectedAndRollback,
}

impl AddCloudTab {
    pub(crate) const ALL: [Self; 3] = [
        Self::QuickOAuth,
        Self::UniversalRclone,
        Self::ConnectedAndRollback,
    ];

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::QuickOAuth => "快捷连接 OAuth",
            Self::UniversalRclone => "全部 71 种协议",
            Self::ConnectedAndRollback => "已连接与回滚",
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
            format!("后端：{} · remote：{}", self.backend, self.remote),
            self.target_notice.to_owned(),
        ];
        if let Some(label) = &self.friendly_label {
            lines.push(format!("友好名称（仅存于 remotes_meta.json）：{label}"));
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
    all_types: bool,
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
            InputState::new(window, cx).placeholder("可选远端名（留空自动生成，如 google_drive）")
        });
        let quick_label_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("可选友好名称，例如：个人 Google Drive（仅存于 0600 元数据）")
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
                .placeholder("remote 名：小写字母、数字、下划线，例如 nas_home")
        });
        let label_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("可选友好名称，例如：家用 NAS（仅存于本机 0600 元数据）")
        });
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
            active_tab: AddCloudTab::QuickOAuth,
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
            all_types: true,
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

    fn render_quick_oauth_tab(
        &self,
        state: &SessionState,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let config = state.config();
        let quick = &config.quick_oauth;
        let active_provider = quick.provider;
        let authorizing = quick.is_authorizing();
        let mono = cx.theme().mono_font_family.clone();

        let provider_meta = |provider: AccountProvider| match provider {
            AccountProvider::Google => (
                "只读浏览",
                palette.success_soft,
                palette.success,
                "安全浏览与跨云复制读取",
            ),
            AccountProvider::OneDrive => (
                "可读写",
                palette.accent_soft,
                palette.accent_text,
                "支持读取与跨云复制写入",
            ),
            AccountProvider::Dropbox => (
                "可读写",
                palette.accent_soft,
                palette.accent_text,
                "支持读取与跨云复制写入",
            ),
        };

        let active_step: u8 = match &quick.phase {
            QuickOAuthPhase::Authorizing { .. }
            | QuickOAuthPhase::Connected { .. }
            | QuickOAuthPhase::Failed { .. } => 3,
            QuickOAuthPhase::Idle => 2,
        };

        let step_pill = |step_num: u8, title: &'static str| {
            let is_current = active_step == step_num;
            let is_done = active_step > step_num;
            h_flex()
                .items_center()
                .gap_1p5()
                .px_2p5()
                .py_1()
                .rounded(px(999.))
                .border_1()
                .border_color(if is_current {
                    palette.accent
                } else {
                    palette.border
                })
                .bg(if is_current {
                    palette.accent_soft
                } else {
                    palette.elevated_bg
                })
                .child(
                    div()
                        .size(px(18.))
                        .rounded(px(999.))
                        .bg(if is_current || is_done {
                            palette.accent
                        } else {
                            palette.hover_bg
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(11.))
                        .font_semibold()
                        .text_color(if is_current || is_done {
                            palette.accent_fg
                        } else {
                            palette.text_muted
                        })
                        .child(if is_done {
                            "✓".to_owned()
                        } else {
                            step_num.to_string()
                        }),
                )
                .child(
                    div()
                        .text_xs()
                        .font_medium()
                        .text_color(if is_current {
                            palette.text
                        } else {
                            palette.text_muted
                        })
                        .child(title),
                )
        };

        let step_bar = h_flex()
            .w_full()
            .items_center()
            .gap_2()
            .flex_wrap()
            .child(step_pill(1, "选择云盘"))
            .child(
                Icon::new(IconName::ChevronRight)
                    .xsmall()
                    .text_color(palette.text_subtle),
            )
            .child(step_pill(2, "命名与授权"))
            .child(
                Icon::new(IconName::ChevronRight)
                    .xsmall()
                    .text_color(palette.text_subtle),
            )
            .child(step_pill(3, "验证并开始浏览"));

        let mut selector_row = h_flex().w_full().gap_2p5();
        for provider in AccountProvider::ALL {
            let is_active = provider == active_provider;
            let (badge_label, badge_bg, badge_fg, role_desc) = provider_meta(provider);
            selector_row = selector_row.child(
                div()
                    .id(SharedString::from(format!(
                        "oauth-card-{}",
                        provider.as_str()
                    )))
                    .flex_1()
                    .min_w_0()
                    .p_3()
                    .rounded(px(10.))
                    .cursor_pointer()
                    .bg(if is_active {
                        palette.selected_bg
                    } else {
                        palette.elevated_bg
                    })
                    .border_1()
                    .border_color(if is_active {
                        palette.accent
                    } else {
                        palette.border
                    })
                    .when(!is_active, |d| {
                        d.hover(|s| s.border_color(palette.border_strong).bg(palette.hover_bg))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_oauth_provider(provider, cx);
                    }))
                    .child(
                        v_flex()
                            .w_full()
                            .gap_1p5()
                            .child(
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .child(Icon::new(IconName::Cloud).small().text_color(
                                        if is_active {
                                            palette.accent_text
                                        } else {
                                            palette.text_muted
                                        },
                                    ))
                                    .child(badge_chip(badge_label, badge_bg, badge_fg)),
                            )
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_semibold()
                                    .text_color(palette.text)
                                    .child(provider.label()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(palette.text_muted)
                                    .truncate()
                                    .child(role_desc),
                            ),
                    ),
            );
        }

        let is_expanded = self.expanded_scope_provider == Some(active_provider);
        let active_backend =
            crate::backend_config_model::oauth_backend_for_provider(active_provider);
        let suggested_remote = suggest_oauth_remote_name(active_backend, config.sink.remotes());
        let remote_trimmed = self.quick_remote_value.trim();
        let remote_invalid = !remote_trimmed.is_empty()
            && !valid_app_owned_remote_input(remote_trimmed)
            && quick.reauth_remote.is_none();
        let label_error = validate_friendly_label(&self.quick_label_value).err();
        let cid_trimmed = self.quick_client_id_value.trim();
        let csec_trimmed = self.quick_client_secret_value.trim();
        let missing_client_id_for_secret = !csec_trimmed.is_empty() && cid_trimmed.is_empty();
        let can_start = !authorizing
            && !remote_invalid
            && label_error.is_none()
            && !missing_client_id_for_secret;

        let step1_card = v_flex()
            .w_full()
            .gap_2p5()
            .p_3p5()
            .rounded(px(10.))
            .bg(palette.card_bg)
            .border_1()
            .border_color(palette.border)
            .child(
                div()
                    .text_xs()
                    .font_semibold()
                    .text_color(palette.text)
                    .child("第 1 步 · 选择要连接的云盘服务"),
            )
            .child(selector_row);

        let mut step2_card = v_flex()
            .w_full()
            .gap_3()
            .p_3p5()
            .rounded(px(10.))
            .bg(palette.elevated_bg)
            .border_1()
            .border_color(palette.border)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(palette.text)
                            .child(if quick.reauth_remote.is_some() {
                                format!("第 2 步 · 重新授权 {}", active_provider.label())
                            } else {
                                format!(
                                    "第 2 步 · 为 {} 起个名字并授权登录",
                                    active_provider.label()
                                )
                            }),
                    )
                    .child(
                        Button::new("oauth-toggle-advanced")
                            .ghost()
                            .xsmall()
                            .selected(self.show_oauth_advanced)
                            .icon(if self.show_oauth_advanced {
                                IconName::ChevronUp
                            } else {
                                IconName::ChevronDown
                            })
                            .label(if self.show_oauth_advanced {
                                "收起高级与安全选项"
                            } else {
                                "高级与安全说明"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_oauth_advanced = !this.show_oauth_advanced;
                                cx.notify();
                            })),
                    ),
            );

        if let Some(target_remote) = &quick.reauth_remote {
            step2_card = step2_card.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_2p5()
                    .py_2()
                    .rounded(px(8.))
                    .bg(palette.accent_soft)
                    .border_1()
                    .border_color(palette.accent)
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text)
                            .child(format!("重授权目标：{target_remote}（先备份再更新凭证）")),
                    )
                    .child(
                        Button::new("oauth-cancel-reauth-target")
                            .ghost()
                            .small()
                            .label("改为新增连接")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dispatch_config(
                                    ConfigCommand::CancelQuickOAuthReauthTarget,
                                    cx,
                                );
                            })),
                    ),
            );
        } else {
            step2_card = step2_card.child(
                v_flex()
                    .w_full()
                    .gap_1()
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .w(px(108.))
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(palette.text_muted)
                                    .child("显示名称（可选）"),
                            )
                            .child(div().flex_1().min_w_0().child(
                                Input::new(&self.quick_label_input).small().cleanable(true),
                            )),
                    )
                    .when_some(label_error, |col, msg| {
                        col.child(
                            div()
                                .pl(px(116.))
                                .text_xs()
                                .text_color(palette.danger)
                                .child(msg),
                        )
                    }),
            );
        }

        if active_provider == AccountProvider::Google {
            let mut scope_row = h_flex().w_full().flex_wrap().gap_1p5();
            for choice in crate::backend_config_model::GoogleDriveScope::ALL {
                let selected = quick.google_scope == choice;
                scope_row = scope_row.child(
                    Button::new(SharedString::from(format!(
                        "gdrive-scope-{}",
                        choice.scope_tag()
                    )))
                    .when(selected, |b| b.primary())
                    .when(!selected, |b| b.ghost())
                    .xsmall()
                    .disabled(authorizing)
                    .label(choice.label())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.dispatch_config(ConfigCommand::SetGoogleDriveScope(choice), cx);
                    })),
                );
            }
            step2_card = step2_card.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .w(px(108.))
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child("Google 权限"),
                    )
                    .child(div().flex_1().min_w_0().child(scope_row)),
            );
        }

        if self.show_oauth_advanced {
            step2_card = step2_card.child(
                v_flex()
                    .w_full()
                    .gap_2p5()
                    .p_3()
                    .rounded(px(8.))
                    .bg(palette.card_bg)
                    .border_1()
                    .border_color(palette.border)
                    .when(quick.reauth_remote.is_none(), |col| {
                        col.child(
                            v_flex()
                                .w_full()
                                .gap_1()
                                .child(
                                    h_flex()
                                        .w_full()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .w(px(108.))
                                                .flex_shrink_0()
                                                .text_xs()
                                                .text_color(palette.text_muted)
                                                .child("内部标识"),
                                        )
                                        .child(
                                            div().flex_1().min_w_0().child(
                                                Input::new(&self.quick_remote_input)
                                                    .small()
                                                    .cleanable(true),
                                            ),
                                        ),
                                )
                                .child(
                                    div()
                                        .pl(px(116.))
                                        .text_xs()
                                        .font_family(mono.clone())
                                        .text_color(if remote_invalid {
                                            palette.danger
                                        } else {
                                            palette.text_subtle
                                        })
                                        .child(if remote_invalid {
                                            "仅允许小写字母、数字和下划线（a-z0-9_），且不能以 olyvo_ 开头".to_owned()
                                        } else {
                                            format!("留空将自动使用：{suggested_remote}")
                                        }),
                                ),
                        )
                    })
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .child(
                                Button::new("oauth-toggle-custom-client")
                                    .ghost()
                                    .xsmall()
                                    .selected(self.show_custom_oauth_client)
                                    .label(if self.show_custom_oauth_client {
                                        "收起自定义 Client ID / Secret"
                                    } else {
                                        "填写自定义 Client ID / Secret"
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.show_custom_oauth_client =
                                            !this.show_custom_oauth_client;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new(SharedString::from(format!(
                                    "oauth-select-{}",
                                    active_provider.as_str()
                                )))
                                .ghost()
                                .xsmall()
                                .selected(is_expanded)
                                .label(if is_expanded {
                                    "收起 OAuth Scope"
                                } else {
                                    "查看 OAuth Scope"
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_scope_preview(active_provider, cx);
                                })),
                            ),
                    )
                    .when(self.show_custom_oauth_client, |col| {
                        col.child(
                            v_flex()
                                .w_full()
                                .gap_2()
                                .child(
                                    h_flex()
                                        .w_full()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .w(px(108.))
                                                .flex_shrink_0()
                                                .text_xs()
                                                .text_color(palette.text_muted)
                                                .child("Client ID"),
                                        )
                                        .child(
                                            div().flex_1().min_w_0().child(
                                                Input::new(&self.quick_client_id_input)
                                                    .small()
                                                    .cleanable(true),
                                            ),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .w_full()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .w(px(108.))
                                                .flex_shrink_0()
                                                .text_xs()
                                                .text_color(palette.text_muted)
                                                .child("Client Secret"),
                                        )
                                        .child(
                                            div().flex_1().min_w_0().child(
                                                Input::new(&self.quick_client_secret_input)
                                                    .small()
                                                    .mask_toggle(),
                                            ),
                                        ),
                                )
                                .when(missing_client_id_for_secret, |inner| {
                                    inner.child(
                                        div()
                                            .pl(px(116.))
                                            .text_xs()
                                            .text_color(palette.danger)
                                            .child("填写 Client Secret 时必须同时填写对应的 Client ID。"),
                                    )
                                }),
                        )
                    })
                    .when(is_expanded, |card| {
                        let scopes_to_show: Vec<&'static str> =
                            if active_provider == AccountProvider::Google {
                                vec![quick.google_scope.as_scope_str()]
                            } else {
                                approved_scopes(active_provider).to_vec()
                            };
                        let mut chips = h_flex().w_full().flex_wrap().gap_1p5();
                        for scope in scopes_to_show {
                            chips = chips.child(
                                div()
                                    .px_2()
                                    .py_0p5()
                                    .rounded(px(6.))
                                    .bg(palette.elevated_bg)
                                    .border_1()
                                    .border_color(palette.border)
                                    .text_xs()
                                    .font_family(mono.clone())
                                    .text_color(palette.accent_text)
                                    .child(scope),
                            );
                        }
                        card.child(chips)
                    })
                    .child(div().w_full().h(px(1.)).bg(palette.border))
                    .child(
                        v_flex()
                            .w_full()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_medium()
                                    .text_color(palette.text)
                                    .child(active_provider.scope_summary()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(palette.text_muted)
                                    .child(OAUTH_APP_OWNED_NOTICE),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(palette.text_muted)
                                    .child(OAUTH_DISK_ENCRYPTION_NOTICE),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(palette.text_muted)
                                    .child(NO_DELETE_NOTICE),
                            ),
                    ),
            );
        }

        step2_card = step2_card.child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.text_subtle)
                        .child("凭证仅保存于应用隔离的 0600 配置，绝不触碰你自己的 rclone.conf。"),
                )
                .child(
                    Button::new(SharedString::from(format!(
                        "oauth-connect-{}",
                        active_provider.as_str()
                    )))
                    .primary()
                    .disabled(!can_start)
                    .label(if quick.reauth_remote.is_some() {
                        format!("去浏览器重新授权 {}", active_provider.label())
                    } else {
                        format!("去浏览器授权并连接 {}", active_provider.label())
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.start_quick_oauth(active_provider, cx);
                    })),
                ),
        );

        let mut body = v_flex()
            .w_full()
            .gap_3()
            .child(step_bar)
            .child(step1_card)
            .child(step2_card);

        match &quick.phase {
            QuickOAuthPhase::Idle => {}
            QuickOAuthPhase::Authorizing {
                provider,
                remote,
                reauth,
            } => {
                let target_note = match remote.as_deref() {
                    Some(name) if *reauth => format!("（重授权 {name}）"),
                    Some(name) => format!("（标识：{name}）"),
                    None => String::new(),
                };
                body = body.child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .p_3p5()
                        .rounded(px(10.))
                        .bg(palette.card_bg)
                        .border_1()
                        .border_color(palette.accent)
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .items_center()
                                .gap_2()
                                .child(Spinner::new().small())
                                .child(div().min_w_0().text_xs().text_color(palette.text).child(
                                    format!(
                                        "第 3 步 · 请在系统浏览器中完成 {} 授权{target_note}…",
                                        provider.label(),
                                    ),
                                )),
                        )
                        .child(
                            Button::new("oauth-waiting-cancel")
                                .ghost()
                                .small()
                                .icon(IconName::X)
                                .label("取消")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dispatch_config(ConfigCommand::CancelQuickOAuth, cx);
                                })),
                        ),
                );
            }
            QuickOAuthPhase::Failed { provider, failure } => {
                let retry_provider = *provider;
                body = body.child(
                    v_flex()
                        .w_full()
                        .gap_2()
                        .p_3p5()
                        .rounded(px(10.))
                        .bg(palette.card_bg)
                        .border_1()
                        .border_color(palette.danger)
                        .child(
                            Alert::error("add-cloud-oauth-error", failure.message())
                                .title(format!("{} 授权未完成", provider.label())),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    Button::new("oauth-error-retry")
                                        .primary()
                                        .small()
                                        .icon(IconName::RefreshCw)
                                        .label("重试授权")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.start_quick_oauth(retry_provider, cx);
                                        })),
                                )
                                .child(
                                    Button::new("oauth-error-dismiss")
                                        .ghost()
                                        .small()
                                        .label("关闭提示")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.dispatch_config(
                                                ConfigCommand::DismissQuickOAuthNotice,
                                                cx,
                                            );
                                        })),
                                ),
                        ),
                );
            }
            QuickOAuthPhase::Connected { provider, remote } => {
                let browse_remote = remote.clone();
                body = body.child(
                    v_flex()
                        .w_full()
                        .gap_2p5()
                        .p_4()
                        .rounded(px(10.))
                        .bg(palette.card_bg)
                        .border_1()
                        .border_color(palette.success)
                        .child(
                            Alert::info(
                                "add-cloud-oauth-connected",
                                format!(
                                    "{}（标识：{remote}）已通过在线探测，随时可在文件浏览或跨云粘贴中使用。",
                                    provider.label(),
                                ),
                            )
                            .title("添加成功 · 云盘已就绪"),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    Button::new("oauth-connected-browse")
                                        .primary()
                                        .icon(IconName::FolderOpen)
                                        .label("立即浏览文件")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.open_app_owned_browse(&browse_remote, cx);
                                        })),
                                )
                                .child(
                                    Button::new("oauth-connected-list")
                                        .ghost()
                                        .label("去管理已连接云盘")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.set_tab(AddCloudTab::ConnectedAndRollback, cx);
                                        })),
                                )
                                .child(
                                    Button::new("oauth-connected-dismiss")
                                        .ghost()
                                        .label("继续添加其他")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.dispatch_config(
                                                ConfigCommand::DismissQuickOAuthNotice,
                                                cx,
                                            );
                                        })),
                                ),
                        ),
                );
            }
        }

        body.into_any_element()
    }

    fn render_universal_rclone_tab(
        &self,
        state: &SessionState,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let config = state.config();
        let toolbar = h_flex()
            .w_full()
            .items_center()
            .gap_2()
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&self.search_input)
                        .small()
                        .cleanable(true)
                        .prefix(
                            Icon::new(IconName::Search)
                                .small()
                                .text_color(palette.text_subtle),
                        ),
                ),
            )
            .child(
                Button::new("universal-reload")
                    .ghost()
                    .small()
                    .icon(IconName::RefreshCw)
                    .label("重新加载")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dispatch_config(ConfigCommand::Reload, cx);
                    })),
            )
            .child(
                Button::new("universal-reset")
                    .ghost()
                    .small()
                    .label("重置草稿")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.reset_universal(window, cx);
                    })),
            );

        let mut body = v_flex().w_full().gap_3();

        match config.catalog.status() {
            ConfigStatus::Idle => {
                body = body.child(toolbar).child(
                    v_flex()
                        .w_full()
                        .gap_2()
                        .p_4()
                        .rounded(px(10.))
                        .bg(palette.elevated_bg)
                        .border_1()
                        .border_color(palette.border)
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_semibold()
                                .text_color(palette.text)
                                .child("读取本机 rclone 支持的全部协议 schema"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.text_muted)
                                .child("列表、模板与表单字段均直接读取本机 `rclone config providers`（携带 `--config=` 空配置），绝不读取你的个人 rclone.conf。"),
                        )
                        .child(
                            h_flex().child(
                                Button::new("universal-load-catalog")
                                    .primary()
                                    .small()
                                    .label("加载后端列表")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.dispatch_config(ConfigCommand::Open, cx);
                                    })),
                            ),
                        ),
                );
            }
            ConfigStatus::Loading => {
                body = body.child(toolbar).child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_2()
                        .p_4()
                        .rounded(px(10.))
                        .bg(palette.elevated_bg)
                        .border_1()
                        .border_color(palette.border)
                        .child(Spinner::new().small())
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.text_muted)
                                .child("正在读取本机 rclone 的全部后端 schema…"),
                        ),
                );
            }
            ConfigStatus::Error => {
                let message = config
                    .catalog
                    .failure()
                    .map(|failure| failure.message())
                    .unwrap_or("无法读取后端列表。");
                body = body.child(toolbar).child(
                    Alert::error("universal-catalog-error", message).title("后端列表不可用"),
                );
            }
            ConfigStatus::Ready => match &config.draft {
                None => {
                    body = body
                        .child(toolbar)
                        .child(self.render_backend_catalog(state, palette, cx));
                }
                Some(draft) => {
                    if config.confirm {
                        body = body.child(self.render_confirmation(state, draft, palette, cx));
                    } else {
                        body = body.child(self.render_backend_form(state, draft, palette, cx));
                    }
                }
            },
        }

        body.into_any_element()
    }

    fn render_backend_catalog(
        &self,
        state: &SessionState,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let config = state.config();
        let total_backends = config
            .catalog
            .catalog()
            .map(|c| c.backends().len())
            .unwrap_or(0);
        let rows = config.catalog.rows();

        let mut container = v_flex().w_full().gap_4();

        if self.search_value.trim().is_empty()
            && let Some(catalog) = config.catalog.catalog()
        {
            let mut template_chips = h_flex().w_full().flex_wrap().gap_2();
            let mut has_templates = false;
            for template in COMMON_TEMPLATES {
                if catalog.get(template.backend).is_some() {
                    has_templates = true;
                    let backend = template.backend.to_owned();
                    template_chips = template_chips.child(
                        Button::new(SharedString::from(format!(
                            "template-chip-{}",
                            template.backend
                        )))
                        .small()
                        .label(format!("{} ({})", template.title, template.backend))
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.select_backend(backend.clone(), window, cx);
                            },
                        )),
                    );
                }
            }
            if has_templates {
                container = container.child(
                    v_flex()
                        .w_full()
                        .gap_2()
                        .p_4()
                        .rounded(px(12.))
                        .bg(palette.elevated_bg)
                        .border_1()
                        .border_color(palette.border)
                        .child(
                            div()
                                .text_xs()
                                .font_semibold()
                                .text_color(palette.text)
                                .child("常用模板快捷入口"),
                        )
                        .child(template_chips),
                );
            }
        }

        let header_row = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .font_features(tabular_figures())
                    .text_xs()
                    .font_semibold()
                    .text_color(palette.text_muted)
                    .child(if self.all_types || !self.search_value.trim().is_empty() {
                        format!(
                            "匹配 {} 个协议（本机 rclone 共支持 {} 种）",
                            rows.len(),
                            total_backends
                        )
                    } else {
                        format!("常用协议（共支持 {} 种）", total_backends)
                    }),
            )
            .when(self.search_value.trim().is_empty(), |row| {
                row.child(
                    Button::new("universal-toggle-all-types")
                        .ghost()
                        .small()
                        .label(if self.all_types {
                            "仅看常用 4 种"
                        } else {
                            "展开全部协议"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.all_types = !this.all_types;
                            cx.notify();
                        })),
                )
            });

        let mut list = v_flex()
            .w_full()
            .gap_1p5()
            .p_4()
            .rounded(px(12.))
            .bg(palette.elevated_bg)
            .border_1()
            .border_color(palette.border)
            .child(header_row);

        if rows.is_empty() {
            list = list.child(
                div()
                    .py_4()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child("没有匹配的协议。请换一个关键词，或清空搜索框浏览全部协议。"),
            );
        } else {
            let expanded = self.all_types || !self.search_value.trim().is_empty();
            let mut last_group = String::new();
            for row in rows {
                if !expanded && !matches!(row.name.as_str(), "webdav" | "s3" | "sftp" | "ftp") {
                    continue;
                }
                let group_label = row.group.label();
                if last_group != group_label {
                    last_group = group_label.clone();
                    list = list.child(
                        div()
                            .pt_2()
                            .pb_0p5()
                            .text_xs()
                            .font_semibold()
                            .text_color(palette.accent_text)
                            .child(group_label),
                    );
                }
                let backend = row.name.clone();
                let title = backend_title(&backend);
                list = list.child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .px_2p5()
                        .py_1p5()
                        .rounded(px(8.))
                        .bg(palette.card_bg)
                        .border_1()
                        .border_color(palette.border)
                        .hover(|s| s.bg(palette.hover_bg))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_0p5()
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap_1p5()
                                        .child(
                                            div()
                                                .text_size(px(13.))
                                                .font_semibold()
                                                .text_color(palette.text)
                                                .child(title),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(palette.text_subtle)
                                                .child(row.name.clone()),
                                        ),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_xs()
                                        .text_color(palette.text_muted)
                                        .child(row.description),
                                ),
                        )
                        .child(
                            Button::new(SharedString::from(format!(
                                "universal-select-{}",
                                row.name
                            )))
                            .small()
                            .label("配置")
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.select_backend(backend.clone(), window, cx);
                                },
                            )),
                        ),
                );
            }
        }

        container.child(list).into_any_element()
    }

    fn render_backend_form(
        &self,
        state: &SessionState,
        draft: &ConfigDraft,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let config = state.config();
        let has_template = COMMON_TEMPLATES.iter().any(|t| t.backend == draft.backend);
        let guidance = COMMON_TEMPLATES
            .iter()
            .find(|t| t.backend == draft.backend)
            .map(|t| t.guidance)
            .unwrap_or("按 schema 填写连接字段；高级或可选字段可在下方展开。");

        let mut form = v_flex()
            .w_full()
            .gap_4()
            .p_5()
            .rounded(px(12.))
            .bg(palette.elevated_bg)
            .border_1()
            .border_color(palette.border)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        Button::new("universal-back-list")
                            .ghost()
                            .small()
                            .icon(IconName::ArrowLeft)
                            .label("返回协议列表")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.back_to_backend_list(window, cx);
                            })),
                    )
                    .when(has_template, |row| {
                        let backend = draft.backend.clone();
                        row.child(
                            Button::new("universal-apply-template")
                                .ghost()
                                .small()
                                .label("应用常用模板引导")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.apply_template(&backend, cx);
                                })),
                        )
                    }),
            )
            .child(
                v_flex()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_semibold()
                                    .text_color(palette.text)
                                    .child(backend_title(&draft.backend)),
                            )
                            .child(badge_chip(
                                &draft.backend,
                                palette.accent_soft,
                                palette.accent_text,
                            )),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child(guidance),
                    ),
            )
            .when_some(provider_for_oauth_backend(&draft.backend), |panel, oauth_provider| {
                panel.child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .p_2p5()
                        .rounded(px(8.))
                        .bg(palette.accent_soft)
                        .border_1()
                        .border_color(palette.border)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .text_color(palette.text)
                                .child(format!(
                                    "{} 支持通过「快捷连接 OAuth」直接打开浏览器获取并保存令牌，无需手动填写高级 token JSON。",
                                    oauth_provider.label()
                                )),
                        )
                        .child(
                            Button::new("universal-jump-quick-oauth")
                                .small()
                                .label("切换到快捷连接")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.back_to_backend_list(window, cx);
                                    this.select_oauth_provider(oauth_provider, cx);
                                    this.set_tab(AddCloudTab::QuickOAuth, cx);
                                })),
                        ),
                )
            });

        // Remote name + validation
        let remote_valid = valid_app_owned_remote_input(&draft.remote);
        let remote_hint = if draft.remote.starts_with("olyvo_") {
            "remote 名不能以 olyvo_ 开头（olyvo_ 保留给 OAuth 托管账号）。"
        } else if remote_valid || !self.name_blurred {
            "使用小写字母、数字或下划线（a-z0-9_），例如 home_nas。"
        } else {
            "remote 名无效：仅允许小写字母、数字和下划线，且不能为空。"
        };
        let remote_hint_color =
            if draft.remote.starts_with("olyvo_") || (!remote_valid && self.name_blurred) {
                palette.danger
            } else {
                palette.text_muted
            };

        form = form.child(
            v_flex()
                .w_full()
                .gap_1()
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .w(px(200.))
                                .text_xs()
                                .font_medium()
                                .text_color(palette.text)
                                .child("remote 名称 *"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(&self.remote_input).small()),
                        ),
                )
                .child(
                    div()
                        .pl(px(212.))
                        .text_xs()
                        .text_color(remote_hint_color)
                        .child(remote_hint),
                ),
        );

        // Optional friendly display label (persisted to 0600 remotes_meta.json)
        let label_check = validate_friendly_label(&self.label_value);
        let label_error = label_check.as_ref().err().copied();
        form = form.child(
            v_flex()
                .w_full()
                .gap_1()
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .w(px(200.))
                                .text_xs()
                                .font_medium()
                                .text_color(palette.text)
                                .child("友好名称（可选）"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(&self.label_input).small().cleanable(true)),
                        ),
                )
                .child(
                    div()
                        .pl(px(212.))
                        .text_xs()
                        .text_color(if label_error.is_some() {
                            palette.danger
                        } else {
                            palette.text_subtle
                        })
                        .child(
                            label_error.unwrap_or(
                                "仅用于侧栏与列表展示，写入本机 0600 remotes_meta.json（不含任何凭据）。",
                            ),
                        ),
                ),
        );

        // Schema-driven fields
        if let Some(spec) = config.catalog.catalog().and_then(|c| c.get(&draft.backend)) {
            let fields = form_fields(spec, draft.advanced);
            let mut last_section: Option<FieldSection> = None;
            for field in fields {
                if last_section != Some(field.section) {
                    last_section = Some(field.section);
                    form = form.child(
                        div()
                            .pt_2()
                            .text_xs()
                            .font_semibold()
                            .text_color(palette.accent_text)
                            .child(field.section.label()),
                    );
                }
                let Some((input, _)) = self.fields.get(&field.id) else {
                    continue;
                };
                let editor = Input::new(input).small();
                let editor = if field.secret {
                    editor.content_type(InputContentType::Password)
                } else {
                    editor
                };
                let secret_status = if field.secret {
                    if draft.secret_is_set(&field.id) {
                        Some("已设置")
                    } else {
                        Some("未设置")
                    }
                } else {
                    None
                };
                let label_text = if field.required {
                    format!("{} *", field_label(&field.id))
                } else {
                    field_label(&field.id)
                };

                form = form.child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .w(px(200.))
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(palette.text)
                                .child(label_text),
                        )
                        .child(div().flex_1().min_w_0().child(editor))
                        .when_some(secret_status, |row, status| {
                            row.child(badge_chip(
                                status,
                                if status == "已设置" {
                                    palette.success_soft
                                } else {
                                    palette.hover_bg
                                },
                                if status == "已设置" {
                                    palette.success
                                } else {
                                    palette.text_subtle
                                },
                            ))
                        })
                        .when_some(field.help, |row, help| {
                            row.child(
                                Button::new(SharedString::from(format!(
                                    "universal-help-{}",
                                    field.id.config_key()
                                )))
                                .ghost()
                                .small()
                                .label("?")
                                .tooltip(help),
                            )
                        }),
                );
            }
        }

        let catalog_ready = config.catalog.catalog();
        let can_review = catalog_ready.is_some_and(|c| draft.can_confirm(c))
            && valid_app_owned_remote_input(&draft.remote)
            && label_check.is_ok();

        form = form.child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .pt_1()
                .child(
                    Button::new("universal-toggle-advanced")
                        .ghost()
                        .small()
                        .label(if draft.advanced {
                            "隐藏高级字段"
                        } else {
                            "显示高级字段"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dispatch_config(ConfigCommand::ToggleAdvanced, cx);
                        })),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .when(!can_review, |row| {
                            row.child(
                                div()
                                    .text_xs()
                                    .text_color(palette.text_muted)
                                    .child("请填写所有必填字段与合法 remote 名"),
                            )
                        })
                        .child(
                            Button::new("universal-review")
                                .primary()
                                .small()
                                .label("检查并确认")
                                .disabled(!can_review)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dispatch_config(ConfigCommand::BeginReview, cx);
                                })),
                        ),
                ),
        );

        form.into_any_element()
    }

    fn render_confirmation(
        &self,
        state: &SessionState,
        draft: &ConfigDraft,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let config = state.config();
        let mono = cx.theme().mono_font_family.clone();
        let vm = ConfirmationViewModel::build(
            draft,
            config.catalog.catalog(),
            Some(&self.label_value),
            config.command_exposed,
            &self.secret_values,
        );

        let mut panel = v_flex()
            .w_full()
            .gap_3()
            .p_3p5()
            .rounded(px(10.))
            .bg(palette.elevated_bg)
            .border_1()
            .border_color(palette.border)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_semibold()
                            .text_color(palette.text)
                            .child("写前安全确认"),
                    )
                    .child(
                        Button::new("universal-back-form")
                            .ghost()
                            .small()
                            .icon(IconName::ArrowLeft)
                            .label("返回修改")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.exposed_command = None;
                                this.copied_command_feedback = false;
                                this.dispatch_config(ConfigCommand::BackToForm, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .font_semibold()
                    .text_color(palette.text)
                    .child(format!("后端：{} · remote：{}", vm.backend, vm.remote)),
            )
            .when_some(vm.friendly_label.clone(), |col, label| {
                col.child(
                    div()
                        .text_xs()
                        .text_color(palette.accent_text)
                        .child(format!("友好名称（仅存于 remotes_meta.json）：{label}")),
                )
            })
            .child(
                div()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child(vm.target_notice),
            );

        let mut fields_box = v_flex()
            .w_full()
            .gap_1p5()
            .p_3()
            .rounded(px(8.))
            .bg(palette.card_bg)
            .border_1()
            .border_color(palette.border);
        for row in &vm.rows {
            fields_box = fields_box.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .w(px(210.))
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child(row.label.clone()),
                    )
                    .child(if row.secret {
                        badge_chip(
                            &row.display_value,
                            if row.is_set {
                                palette.success_soft
                            } else {
                                palette.hover_bg
                            },
                            if row.is_set {
                                palette.success
                            } else {
                                palette.text_subtle
                            },
                        )
                        .into_any_element()
                    } else {
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_right()
                            .text_xs()
                            .text_color(palette.text)
                            .child(SharedString::from(row.display_value.clone()))
                            .into_any_element()
                    }),
            );
        }
        panel = panel
            .child(fields_box)
            .child(
                Alert::warning("universal-exposure-warning", vm.exposure_warning)
                    .title("明文暴露警告"),
            )
            .child(
                h_flex().gap_2().child(
                    Button::new("universal-expose-command")
                        .ghost()
                        .small()
                        .label(if config.command_exposed {
                            "已显示完整命令"
                        } else {
                            "显式显示完整命令"
                        })
                        .on_click(cx.listener(|this, _, _, cx| this.expose_command(cx))),
                ),
            );

        if config.command_exposed
            && let Some(command) = self.exposed_command.clone().or(vm.exposed_command)
        {
            let copy_cmd = command.clone();
            panel = panel.child(
                v_flex()
                    .w_full()
                    .gap_2()
                    .p_3()
                    .rounded(px(8.))
                    .bg(palette.card_bg)
                    .border_1()
                    .border_color(palette.amber)
                    .child(
                        div()
                            .font_family(mono)
                            .text_xs()
                            .text_color(palette.text)
                            .child(command),
                    )
                    .child(
                        h_flex().gap_2().items_center().child(
                            Button::new("universal-copy-command")
                                .small()
                                .icon(IconName::Copy)
                                .label(if self.copied_command_feedback {
                                    "已复制（请注意清空剪贴板）"
                                } else {
                                    "复制完整命令（有暴露风险）"
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        copy_cmd.clone(),
                                    ));
                                    this.copied_command_feedback = true;
                                    cx.notify();
                                })),
                        ),
                    ),
            );
        }

        panel = panel
            .child(
                Alert::warning("universal-storage-warning", vm.storage_notice)
                    .title("明文存储、ps 参数暴露与 0600 备份提示"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child(vm.write_notice),
            )
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("universal-confirm-draft")
                            .primary()
                            .small()
                            .label(if config.confirmed.is_some() {
                                "草稿已确认"
                            } else {
                                "确认草稿"
                            })
                            .disabled(config.confirmed.is_some())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dispatch_config(ConfigCommand::Confirm, cx);
                            })),
                    )
                    .when_some(config.confirmed.clone(), |row, confirmed| {
                        let write_remote = confirmed.remote.clone();
                        let write_backend = confirmed.backend.clone();
                        row.child(
                            Button::new("universal-write-connect")
                                .primary()
                                .small()
                                .label(if config.sink.is_writing() {
                                    "写入并 live probe 中…"
                                } else {
                                    "写入并连接"
                                })
                                .disabled(config.sink.is_writing())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let Some(draft) =
                                        this.store.read(cx).state().config().draft.clone()
                                    else {
                                        return;
                                    };
                                    let catalog = this
                                        .store
                                        .read(cx)
                                        .state()
                                        .config()
                                        .catalog
                                        .catalog()
                                        .cloned();
                                    let secrets = retained_secret_values(
                                        catalog.as_ref(),
                                        &draft,
                                        &this.secret_values,
                                    );
                                    this.secret_values = secrets.clone();
                                    let label =
                                        validate_friendly_label(&this.label_value).ok().flatten();
                                    this.pending_write_meta =
                                        Some((write_remote.clone(), write_backend.clone(), label));
                                    let pairs: Vec<_> = secrets.into_iter().collect();
                                    this.dispatch_config(
                                        ConfigCommand::WriteAndConnect { secrets: pairs },
                                        cx,
                                    );
                                })),
                        )
                    }),
            );

        if let Some(failure) = config.sink.failure() {
            panel = panel.child(
                Alert::error("universal-sink-failure", failure.message()).title("写入未成功"),
            );
        }
        if let Some(success) = config.sink.success() {
            let browse_remote = format!("app/{success}");
            panel = panel.child(
                v_flex()
                    .w_full()
                    .gap_2()
                    .child(
                        Alert::success(
                            "universal-sink-success",
                            format!(
                                "{success} 已写入应用独占配置并通过 live probe，现在可安全浏览。"
                            ),
                        )
                        .title("连接已验证"),
                    )
                    .child(
                        h_flex().child(
                            Button::new("universal-browse-now")
                                .primary()
                                .small()
                                .icon(IconName::FolderOpen)
                                .label("立即浏览该云盘")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.clear_sensitive_transient_state();
                                    this.store.update(cx, |store, cx| {
                                        store.dispatch(
                                            Command::SelectAccount(browse_remote.clone()),
                                            cx,
                                        );
                                    });
                                })),
                        ),
                    ),
            );
        }

        panel.into_any_element()
    }

    fn render_connected_and_rollback_tab(
        &self,
        state: &SessionState,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let remotes = state.sidebar_remotes();
        let accounts = state.accounts();
        let sink = &state.config().sink;

        let mut body = v_flex().w_full().gap_3();

        if let Some(disconnect_note) = &accounts.last_disconnect {
            body = body.child(
                Alert::info(
                    "connected-last-disconnect",
                    SharedString::from(disconnect_note.clone()),
                )
                .title("OAuth 账号已断开"),
            );
        }
        if let Some(failure) = sink.failure() {
            body = body.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_2()
                    .child(
                        div().flex_1().min_w_0().child(
                            Alert::error("connected-sink-failure", failure.message())
                                .title("应用独占配置操作未成功"),
                        ),
                    )
                    .child(
                        Button::new("connected-sink-failure-dismiss")
                            .ghost()
                            .small()
                            .label("知道了")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dispatch_config(ConfigCommand::DismissSinkNotice, cx);
                            })),
                    ),
            );
        } else if let Some(success) = sink.success() {
            let msg = if success.is_empty() {
                "应用独占配置操作已完成。".to_owned()
            } else {
                format!("应用独占配置操作已完成：{success}")
            };
            body = body.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Alert::success("connected-sink-success", msg).title("操作成功")),
                    )
                    .child(
                        Button::new("connected-sink-success-dismiss")
                            .ghost()
                            .small()
                            .label("知道了")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dispatch_config(ConfigCommand::DismissSinkNotice, cx);
                            })),
                    ),
            );
        }

        // Remotes list
        let mut list_card = v_flex()
            .w_full()
            .gap_2()
            .p_3p5()
            .rounded(px(10.))
            .bg(palette.elevated_bg)
            .border_1()
            .border_color(palette.border)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_semibold()
                            .text_color(palette.text)
                            .child(format!("已配置云盘（{}）", remotes.len())),
                    )
                    .child(
                        Button::new("connected-refresh-all")
                            .ghost()
                            .small()
                            .icon(IconName::RefreshCw)
                            .label("刷新")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.store.update(cx, |store, cx| {
                                    store.dispatch(Command::Probe, cx);
                                    store.dispatch(
                                        Command::Config(ConfigCommand::RefreshManagedRemotes),
                                        cx,
                                    );
                                });
                            })),
                    ),
            );

        if remotes.is_empty() {
            list_card = list_card.child(
                div()
                    .py_3()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child("还没有任何已配置的云盘。请在「快捷连接 OAuth」或「全部 71 种协议」中添加，或在本机 rclone 中配置后刷新。"),
            );
        } else {
            for remote in &remotes {
                list_card = list_card.child(self.render_remote_row(remote, state, palette, cx));
            }
        }

        if let Some(pending_delete) = sink.pending_delete() {
            let pending_delete = pending_delete.to_owned();
            list_card = list_card.child(
                v_flex()
                    .w_full()
                    .gap_2()
                    .p_3()
                    .rounded(px(8.))
                    .bg(palette.danger_soft)
                    .border_1()
                    .border_color(palette.danger)
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(palette.text)
                            .child(format!("确认从应用独占配置删除「{pending_delete}」？")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child("删除前会生成 0600 备份快照；只会移除应用独占 rclone.conf 中的该条目，不会删除云端文件或用户个人的 rclone.conf。"),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("connected-delete-confirm")
                                    .small()
                                    .danger()
                                    .label("确认删除")
                                    .disabled(sink.is_writing())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.dispatch_config(ConfigCommand::DeleteRemote, cx);
                                    })),
                            )
                            .child(
                                Button::new("connected-delete-cancel")
                                    .ghost()
                                    .small()
                                    .label("取消")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.dispatch_config(
                                            ConfigCommand::CancelDeleteRemote,
                                            cx,
                                        );
                                    })),
                            ),
                    ),
            );
        }

        body = body.child(list_card);

        // App-owned config rollback card (`RollbackState`)
        let rollback_available = sink.rollback_available();
        let rollback_reason = sink.rollback_reason();
        let rollback_status_text = if rollback_available {
            "检测到可用的 0600 不可变写前备份快照。确认回滚将把 ~/Library/Application Support/Olyvo/rclone.conf 恢复至最近一次变更前的状态。"
        } else {
            rollback_reason
                .unwrap_or("暂无可恢复的 0600 备份快照（仅在应用独占配置被写入或删除前自动生成）。")
        };

        let mut rollback_card = v_flex()
            .w_full()
            .gap_2()
            .p_3p5()
            .rounded(px(10.))
            .bg(palette.elevated_bg)
            .border_1()
            .border_color(palette.border)
            .child(
                div()
                    .text_size(px(13.))
                    .font_semibold()
                    .text_color(palette.text)
                    .child("应用独占配置 0600 备份与回滚"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(if rollback_reason.is_some() {
                        palette.amber
                    } else {
                        palette.text_muted
                    })
                    .child(rollback_status_text),
            )
            .child(
                h_flex().gap_2().child(
                    Button::new("connected-rollback-ask")
                        .small()
                        .label("从 0600 备份回滚…")
                        .disabled(!rollback_available || sink.is_writing())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dispatch_config(ConfigCommand::AskRollback, cx);
                        })),
                ),
            );

        if sink.pending_rollback() {
            rollback_card = rollback_card.child(
                v_flex()
                    .w_full()
                    .gap_2()
                    .p_3()
                    .rounded(px(8.))
                    .bg(palette.amber_soft)
                    .border_1()
                    .border_color(palette.amber)
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(palette.text)
                            .child("确认用最新 0600 备份覆盖当前应用独占 rclone.conf？"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child("此操作仅还原 ~/Library/Application Support/Olyvo/rclone.conf，不会修改你的个人 ~/.config/rclone/rclone.conf 或任何云端数据。"),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("connected-rollback-confirm")
                                    .primary()
                                    .small()
                                    .label("确认回滚")
                                    .disabled(sink.is_writing())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.dispatch_config(ConfigCommand::ConfirmRollback, cx);
                                    })),
                            )
                            .child(
                                Button::new("connected-rollback-cancel")
                                    .ghost()
                                    .small()
                                    .label("取消")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.dispatch_config(ConfigCommand::CancelRollback, cx);
                                    })),
                            ),
                    ),
            );
        }

        body.child(rollback_card).into_any_element()
    }

    fn render_remote_row(
        &self,
        remote: &SidebarRemote,
        state: &SessionState,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let managed = state
            .accounts()
            .accounts
            .iter()
            .find(|a| a.remote == remote.raw_name);
        let needs_reauth = managed.is_some_and(|a| a.needs_reauth);

        let (probe_label, probe_bg, probe_fg) = match remote.probe_status {
            ProbeStatus::Connected => {
                ("已连接 (live probe)", palette.success_soft, palette.success)
            }
            ProbeStatus::Failed => (
                if needs_reauth {
                    "需要重新授权"
                } else {
                    "探测失败"
                },
                palette.danger_soft,
                palette.danger,
            ),
            ProbeStatus::Unprobed => ("未探测", palette.hover_bg, palette.text_muted),
        };

        let source_label = match remote.source {
            RemoteSource::ManagedOAuth => "OAuth 托管 (Keychain)",
            RemoteSource::AppOwned => "应用独占配置 (0600)",
            RemoteSource::Imported => "已导入 rclone 远端 (只读)",
        };

        let browse_raw = remote.raw_name.clone();
        let row_id = remote.raw_name.clone();

        let mut actions = h_flex().flex_shrink_0().items_center().gap_1p5().child(
            Button::new(SharedString::from(format!("connected-browse-{row_id}")))
                .ghost()
                .small()
                .icon(IconName::FolderOpen)
                .label("浏览")
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.clear_sensitive_transient_state();
                    this.store.update(cx, |store, cx| {
                        store.dispatch(Command::SelectAccount(browse_raw.clone()), cx);
                    });
                })),
        );

        match remote.source {
            RemoteSource::ManagedOAuth => {
                let reauth_remote = remote.raw_name.clone();
                let reauth_account_id = managed.map(|a| a.account_id.clone()).unwrap_or_default();
                let disconnect_remote = remote.raw_name.clone();
                actions = actions
                    .child(
                        Button::new(SharedString::from(format!("connected-reauth-{row_id}")))
                            .ghost()
                            .small()
                            .label("重新授权")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.dispatch_accounts(
                                    AccountsCommand::Reauth {
                                        remote: reauth_remote.clone(),
                                        account_id: reauth_account_id.clone(),
                                    },
                                    cx,
                                );
                                this.active_tab = AddCloudTab::QuickOAuth;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("connected-disconnect-{row_id}")))
                            .ghost()
                            .small()
                            .label("断开")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.dispatch_accounts(
                                    AccountsCommand::Disconnect {
                                        remote: disconnect_remote.clone(),
                                    },
                                    cx,
                                );
                            })),
                    );
            }
            RemoteSource::AppOwned => {
                let short_name = remote
                    .raw_name
                    .strip_prefix("app/")
                    .unwrap_or(&remote.raw_name)
                    .to_owned();
                let backend_for_label = state
                    .app_owned_meta()
                    .get(&short_name)
                    .map(|m| m.backend.clone())
                    .or_else(|| remote.backend.clone())
                    .unwrap_or_else(|| "custom".to_owned());
                let current_label = state
                    .app_owned_meta()
                    .get(&short_name)
                    .and_then(|m| m.label.clone())
                    .unwrap_or_default();
                let rename_remote = short_name.clone();
                let rename_backend = backend_for_label.clone();
                let rename_prefill = current_label.clone();
                actions = actions.child(
                    Button::new(SharedString::from(format!("connected-rename-{row_id}")))
                        .ghost()
                        .small()
                        .label("改名")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.editing_label_remote =
                                Some((rename_remote.clone(), rename_backend.clone()));
                            this.editing_label_value = rename_prefill.clone();
                            this.editing_label_input.update(cx, |input, cx| {
                                input.set_value(&rename_prefill, window, cx);
                            });
                            cx.notify();
                        })),
                );
                if let Some(backend) = remote
                    .backend
                    .as_deref()
                    .filter(|b| provider_for_oauth_backend(b).is_some())
                {
                    let reauth_backend = backend.to_owned();
                    let reauth_remote = short_name.clone();
                    actions = actions.child(
                        Button::new(SharedString::from(format!("connected-reauth-{row_id}")))
                            .ghost()
                            .small()
                            .label("重新授权")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.dispatch_config(
                                    ConfigCommand::BeginQuickOAuthReauth {
                                        backend: reauth_backend.clone(),
                                        remote: reauth_remote.clone(),
                                    },
                                    cx,
                                );
                                this.set_tab(AddCloudTab::QuickOAuth, cx);
                            })),
                    );
                }
                actions = actions.child(
                    Button::new(SharedString::from(format!("connected-delete-{row_id}")))
                        .ghost()
                        .small()
                        .icon(IconName::Trash)
                        .label("删除")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.dispatch_config(
                                ConfigCommand::AskDeleteRemote(short_name.clone()),
                                cx,
                            );
                        })),
                );
            }
            RemoteSource::Imported => {}
        }

        let editing_target = if remote.is_app_owned {
            let short_name = remote
                .raw_name
                .strip_prefix("app/")
                .unwrap_or(&remote.raw_name);
            self.editing_label_remote
                .as_ref()
                .filter(|(r, _)| r == short_name)
                .cloned()
        } else {
            None
        };

        let subtitle = match &remote.backend {
            Some(backend) => format!("{source_label} · {backend} · {}", remote.raw_name),
            None => format!("{source_label} · {}", remote.raw_name),
        };

        let mut card = v_flex()
            .w_full()
            .gap_2()
            .px_3()
            .py_2()
            .rounded(px(8.))
            .bg(palette.card_bg)
            .border_1()
            .border_color(palette.border)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(13.))
                                            .font_semibold()
                                            .text_color(palette.text)
                                            .child(SharedString::from(remote.display_name.clone())),
                                    )
                                    .child(badge_chip(probe_label, probe_bg, probe_fg)),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .text_color(palette.text_muted)
                                    .child(subtitle),
                            ),
                    )
                    .child(actions),
            );

        if let Some((edit_remote, edit_backend)) = editing_target {
            let parsed_label = validate_friendly_label(&self.editing_label_value);
            let error_msg = parsed_label.as_ref().err().cloned();
            let valid_label = parsed_label.ok();
            let save_disabled = valid_label.is_none();
            card =
                card.child(
                    v_flex()
                        .w_full()
                        .gap_1p5()
                        .pt_2()
                        .border_t_1()
                        .border_color(palette.border)
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .gap_2()
                                .child(
                                    div().flex_1().min_w_0().child(
                                        Input::new(&self.editing_label_input)
                                            .small()
                                            .cleanable(true),
                                    ),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "connected-rename-save-{row_id}"
                                    )))
                                    .primary()
                                    .small()
                                    .disabled(save_disabled)
                                    .label("保存")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(label) = valid_label.clone() {
                                            this.editing_label_remote = None;
                                            this.dispatch_config(
                                                ConfigCommand::UpdateRemoteLabel {
                                                    remote: edit_remote.clone(),
                                                    backend: edit_backend.clone(),
                                                    label,
                                                },
                                                cx,
                                            );
                                        }
                                    })),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "connected-rename-cancel-{row_id}"
                                    )))
                                    .ghost()
                                    .small()
                                    .label("取消")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.editing_label_remote = None;
                                        cx.notify();
                                    })),
                                ),
                        )
                        .when_some(error_msg, |col, msg| {
                            col.child(div().text_xs().text_color(palette.danger).child(msg))
                        }),
                );
        }

        card
    }
}

impl Render for AddCloudView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::current(cx);
        let state = self.store.read(cx).state().clone();
        self.prepare_fields(&state, window, cx);

        let hero_header = h_flex()
            .w_full()
            .items_start()
            .justify_between()
            .gap_4()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(20.))
                            .font_semibold()
                            .text_color(palette.text)
                            .child("添加与管理云盘"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(palette.text_muted)
                            .child("快速连接常用 OAuth 云盘，或配置 rclone 支持的全部存储协议；所有写入只针对 Olyvo 应用独占配置，绝不触碰个人全局配置。"),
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

        let mut tabs_bar = h_flex()
            .w_full()
            .gap_1p5()
            .p_1()
            .rounded(px(11.))
            .bg(palette.elevated_bg)
            .border_1()
            .border_color(palette.border);
        for tab in AddCloudTab::ALL {
            let active = self.active_tab == tab;
            tabs_bar = tabs_bar.child(
                div()
                    .id(SharedString::from(format!("add-cloud-tab-{}", tab.label())))
                    .flex_1()
                    .h(px(34.))
                    .px_3()
                    .rounded(px(8.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_sm()
                    .when(active, |d| {
                        d.bg(palette.card_bg)
                            .border_1()
                            .border_color(palette.border_strong)
                            .font_semibold()
                            .text_color(palette.text)
                    })
                    .when(!active, |d| {
                        d.font_medium()
                            .text_color(palette.text_muted)
                            .hover(|s| s.bg(palette.hover_bg).text_color(palette.text))
                    })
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
            .pt_3()
            .border_t_1()
            .border_color(palette.border)
            .child(
                div()
                    .text_xs()
                    .text_color(palette.text_subtle)
                    .child("绝不读取或修改你的个人 ~/.config/rclone/rclone.conf · 任何外部已导入云盘在此仅作只读连接展示"),
            );

        div()
            .id("add-cloud-page-scroll")
            .size_full()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(980.))
                    .mx_auto()
                    .px_6()
                    .py_5()
                    .gap_5()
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

fn badge_chip(label: &str, bg: Hsla, fg: Hsla) -> Div {
    div()
        .flex_shrink_0()
        .px_2()
        .py_0p5()
        .rounded(px(999.))
        .bg(bg)
        .text_size(px(11.))
        .font_medium()
        .text_color(fg)
        .child(SharedString::from(label.to_owned()))
}

#[cfg(test)]
mod tests {
    // Explicit imports only: parent `gpui_kit::*` glob must not shadow `#[test]`.
    use super::{
        ConfirmationViewModel, next_expanded_scope_provider, valid_app_owned_remote_input,
        validate_friendly_label,
    };
    use crate::accounts_model::AccountProvider;
    use crate::backend_config_model::{CatalogView, ConfigDraft, OptionId};
    use olyvo_rclone::{BackendOption, BackendOptionType, BackendSpec};
    use std::collections::BTreeMap;

    fn make_option(key: &str, required: bool, is_password: bool, sensitive: bool) -> BackendOption {
        BackendOption {
            key: key.to_owned(),
            provider: None,
            kind: BackendOptionType::String,
            required,
            is_password,
            sensitive,
            advanced: false,
            hide: 0,
            default: None,
            examples: Vec::new(),
            help: None,
        }
    }

    #[test]
    fn add_cloud_confirmation_masks_secrets_and_redacts_sentinel() {
        const SENTINEL_PASS: &str = "OLYVO_SENTINEL_PASSWORD_9F3A";
        const SENTINEL_TOKEN: &str = "OLYVO_SENTINEL_BEARER_8C1E";

        let catalog = CatalogView::from_specs(vec![BackendSpec {
            name: "webdav".to_owned(),
            description: "WebDAV".to_owned(),
            prefix: "webdav".to_owned(),
            aliases: Vec::new(),
            hidden: false,
            overview: None,
            options: vec![
                make_option("url", true, false, false),
                make_option("user", false, false, false),
                make_option("pass", true, true, false),
                make_option("bearer_token", false, false, true),
            ],
        }]);

        let url_id = OptionId::bare("url");
        let user_id = OptionId::bare("user");
        let pass_id = OptionId::bare("pass");
        let token_id = OptionId::bare("bearer_token");

        let mut draft = ConfigDraft::new("webdav");
        draft.remote = "home_nas".to_owned();
        draft.set_value(url_id, "https://nas.example.invalid/dav".to_owned());
        draft.set_value(user_id, "alice".to_owned());
        draft.mark_secret_set(pass_id.clone());
        // Leave `bearer_token` unset in draft to verify `"未设置"` masking too.

        let mut secret_values = BTreeMap::new();
        secret_values.insert(pass_id.clone(), SENTINEL_PASS.to_owned());
        secret_values.insert(token_id.clone(), SENTINEL_TOKEN.to_owned());

        let vm = ConfirmationViewModel::build(
            &draft,
            Some(&catalog),
            Some("家用 NAS"),
            false,
            &secret_values,
        );

        let pass_row = vm
            .rows
            .iter()
            .find(|r| r.id == pass_id)
            .expect("pass field row must be present");
        assert!(pass_row.secret);
        assert!(pass_row.is_set);
        assert_eq!(pass_row.display_value, "已设置");

        let token_row = vm
            .rows
            .iter()
            .find(|r| r.id == token_id)
            .expect("sensitive bearer_token row must be present");
        assert!(token_row.secret);
        assert!(!token_row.is_set);
        assert_eq!(token_row.display_value, "未设置");

        assert!(vm.exposed_command.is_none());

        let summary = vm.summary_lines().join("\n");
        assert!(summary.contains("已设置"));
        assert!(summary.contains("未设置"));
        assert!(summary.contains("~/Library/Application Support/Olyvo/rclone.conf"));
        assert!(summary.contains("家用 NAS"));
        assert!(!summary.contains(SENTINEL_PASS));
        assert!(!summary.contains(SENTINEL_TOKEN));

        let debug_repr = format!("{vm:?}");
        assert!(!debug_repr.contains(SENTINEL_PASS));
        assert!(!debug_repr.contains(SENTINEL_TOKEN));

        // Even when full command is explicitly exposed after warning, the field
        // summary rows and summary lines still keep secrets masked as "已设置".
        let exposed_vm = ConfirmationViewModel::build(
            &draft,
            Some(&catalog),
            Some("家用 NAS"),
            true,
            &secret_values,
        );
        let exposed_summary = exposed_vm.summary_lines().join("\n");
        assert!(exposed_summary.contains("已设置"));
        assert!(!exposed_summary.contains(SENTINEL_PASS));
        assert!(!exposed_summary.contains(SENTINEL_TOKEN));
        let cmd = exposed_vm
            .exposed_command
            .expect("explicit command exposure should assemble quoted command");
        assert!(cmd.contains(SENTINEL_PASS));
        assert!(!cmd.contains(SENTINEL_TOKEN));
    }

    #[test]
    fn remote_and_friendly_label_validation_enforces_safety_rules() {
        assert!(valid_app_owned_remote_input("home_nas_1"));
        assert!(!valid_app_owned_remote_input("olyvo_google_1"));
        assert!(!valid_app_owned_remote_input("Home-NAS"));
        assert!(!valid_app_owned_remote_input(""));

        assert_eq!(validate_friendly_label("   "), Ok(None));
        assert_eq!(
            validate_friendly_label("  家用 NAS  "),
            Ok(Some("家用 NAS".to_owned()))
        );
        assert!(validate_friendly_label("bad\nlabel").is_err());
        assert!(validate_friendly_label(&"a".repeat(129)).is_err());
    }

    #[test]
    fn scope_preview_toggle_switches_between_collapsed_and_expanded_providers() {
        let opened = next_expanded_scope_provider(None, AccountProvider::Google);
        assert_eq!(opened, Some(AccountProvider::Google));

        let closed = next_expanded_scope_provider(opened, AccountProvider::Google);
        assert_eq!(closed, None);

        let switched = next_expanded_scope_provider(opened, AccountProvider::OneDrive);
        assert_eq!(switched, Some(AccountProvider::OneDrive));
    }
}
