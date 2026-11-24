//! Universal "添加云端" form state machine and the app-owned config sink.
//!
//! `ConfigPageState::apply` maps one [`ConfigCommand`] to state changes plus
//! the effects the store must run; `ConfigSinkState` tracks one in-flight
//! write/delete/rollback and its secret-free notice.

use super::*;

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
