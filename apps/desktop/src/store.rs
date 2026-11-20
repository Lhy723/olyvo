//! GPUI wrapper around the pure session state. It owns the effect runner:
//! every command goes through the reducer, and the resulting probe/listing
//! requests run on the background executor with their request id attached, so
//! a late result for a superseded navigation is dropped by the reducer.
//!
//! The local index lives behind [`CatalogService`]: this store sends index
//! commands, drains service events on the UI timer and applies them as session
//! events. A search is sent only after the 150 ms debounce, and a new query
//! cancels the in-flight [`CancelToken`] before it starts another one.

use crate::accounts_model::AccountsCommand;
use crate::backend_config_model::{CatalogFailure, CatalogView, ConfigCommand};
use crate::catalog_service::{CatalogEvent, CatalogService};
use crate::recent_model::RECENT_UI_LIMIT;
use crate::search_model::{SEARCH_DEBOUNCE, SearchRequestId, group_search_hits};
use crate::session::{
    Command, Connection, Effect, Event, ListError, PaneId, RecentRequestId, RemoteProbeTarget,
    RemoteQuotaState, Route, SessionState, TabState, WorkspaceView,
};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;
use olyvo_catalog::CancelToken;
use olyvo_domain::CloudEntry;
use olyvo_rclone::{RcloneClient, RcloneError, RcloneProbe, RcloneStatus};
use std::{collections::BTreeMap, sync::Arc};

/// Emitted after every state change so views can repaint and the window can
/// persist the current route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StoreEvent {
    Changed,
}

pub(crate) struct SessionStore {
    /// Single-window Arc session state (wrapped in `TabState` for legacy
    /// caller compatibility while `app.rs` is retired).
    tab: TabState,
    last_remote: Option<String>,
    initial_remote_opened: bool,
    catalog: CatalogService,
    /// Cancellation tokens for searches that may still be running.
    search_tokens: BTreeMap<u64, CancelToken>,
    /// Cancellation tokens for recent reads that may still be running.
    recent_tokens: BTreeMap<u64, CancelToken>,
    /// The real OAuth/credential/managed-rclone gateway. All calls are blocking
    /// and run on the background executor; no token enters this store.
    accounts: Arc<dyn crate::account_gateway::AccountGateway>,
    /// The one debounce timer alive for the current query generation.
    scheduled_search: Option<SearchRequestId>,
}

impl EventEmitter<StoreEvent> for SessionStore {}

impl SessionStore {
    pub(crate) fn new(initial_route: Route) -> Self {
        let prefs = crate::settings::load_ui_prefs();
        let mut tab = TabState::new(initial_route);
        tab.state.set_sidebar_collapsed(prefs.sidebar_collapsed);
        Self {
            tab,
            last_remote: prefs.last_remote,
            initial_remote_opened: false,
            catalog: CatalogService::new(olyvo_journal::default_data_dir()),
            search_tokens: BTreeMap::new(),
            recent_tokens: BTreeMap::new(),
            accounts: Arc::new(crate::account_gateway::production_gateway()),
            scheduled_search: None,
        }
    }

    #[allow(dead_code)]
    pub(crate) fn from_prefs(prefs: &crate::settings::UiPrefs) -> Self {
        let mut tab = TabState::new(prefs.initial_route());
        tab.state.set_sidebar_collapsed(prefs.sidebar_collapsed);
        let _ = tab
            .state
            .apply(Command::SetPaneLayout(prefs.default_layout));
        let _ = tab
            .state
            .apply(Command::SetDefaultSort(prefs.default_sort()));
        let _ = tab.state.apply(Command::SetShowHidden(prefs.show_hidden));
        Self {
            tab,
            last_remote: prefs.last_remote.clone(),
            initial_remote_opened: false,
            catalog: CatalogService::new(olyvo_journal::default_data_dir()),
            search_tokens: BTreeMap::new(),
            recent_tokens: BTreeMap::new(),
            accounts: Arc::new(crate::account_gateway::production_gateway()),
            scheduled_search: None,
        }
    }

    pub(crate) fn state(&self) -> &SessionState {
        self.tab.state()
    }

    /// Single-element slice for legacy callers until `app.rs` is removed.
    pub(crate) fn tabs(&self) -> &[crate::session::TabState] {
        std::slice::from_ref(&self.tab)
    }

    /// Single-window identity (`TabId(0)`).
    pub(crate) fn active_tab_id(&self) -> crate::session::TabId {
        self.tab.id()
    }

    /// Attaches an async wakeup notifier fired whenever the background catalog
    /// emits a scan/search/recent event.
    pub(crate) fn set_catalog_notifier(&self, signal: crate::async_signal::SignalSender) {
        self.catalog.set_notifier(signal);
    }

    pub(crate) fn dispatch(&mut self, command: Command, cx: &mut Context<Self>) {
        if let Command::SelectAccount(remote) = &command {
            self.last_remote = Some(remote.clone());
            self.initial_remote_opened = true;
        }
        let effects = self.tab.state.apply(command);
        self.run_effects(effects, cx);
        self.schedule_search(cx);
        self.changed(cx);
    }

    /// Lazily auto-opens the user's last remote (or first configured remote)
    /// once on startup when browsing, without yanking away from `Home` or
    /// other workspace views.
    pub(crate) fn auto_open_initial_remote(&mut self, cx: &mut Context<Self>) {
        if !should_auto_open_initial_remote(
            self.state().workspace_view(),
            self.initial_remote_opened,
            self.state().pane(PaneId::Primary).location().is_some(),
        ) {
            return;
        }
        let Some(target) = self
            .state()
            .initial_remote_to_open(self.last_remote.as_deref())
        else {
            return;
        };
        self.initial_remote_opened = true;
        self.last_remote = Some(target.clone());
        let effects = self.tab.state.apply(Command::SelectAccount(target));
        self.run_effects(effects, cx);
    }

    /// Drains index-worker events. Called from the UI timer; never blocks.
    ///
    /// Several commands emit `Failed` and then a `Snapshot` in that order. A
    /// snapshot must never erase the failure message ("clear failed, data may
    /// still exist"), so failures are buffered and applied after every other
    /// event in this batch.
    pub(crate) fn poll_catalog(&mut self, cx: &mut Context<Self>) {
        let events = self.catalog.poll();
        if events.is_empty() {
            return;
        }
        let mut failures = Vec::new();
        for catalog_event in events {
            let Some(event) = session_event(catalog_event) else {
                continue;
            };
            if let Event::IndexFailure { action, failure } = &event {
                failures.push((*action, *failure));
                continue;
            }
            self.release_finished_search(&event);
            self.release_finished_recent(&event);
            let effects = self.tab.state.apply_event(event);
            self.run_effects(effects, cx);
        }
        // Rare edge: two failing index actions in one batch. Their snapshots
        // are already applied above; failures are applied in arrival order, so
        // the last failure wins. A later action re-clears it via
        // `begin_index_action`, and the banner can always be dismissed.
        for (action, failure) in failures {
            let effects = self
                .tab
                .state
                .apply_event(Event::IndexFailure { action, failure });
            self.run_effects(effects, cx);
        }
        self.schedule_search(cx);
        self.changed(cx);
    }

    /// Search/recent tokens live only while their request is in flight. A
    /// finished request releases its token; clearing the index cancels all.
    fn release_finished_search(&mut self, event: &Event) {
        match event {
            Event::SearchFinished { request, .. } => {
                remove_token(&mut self.search_tokens, request.0);
            }
            Event::IndexCleared => {
                cancel_tokens(&mut self.search_tokens);
            }
            _ => {}
        }
    }

    fn release_finished_recent(&mut self, event: &Event) {
        match event {
            Event::RecentFinished { request, .. } => {
                remove_token(&mut self.recent_tokens, request.0);
            }
            Event::IndexCleared => {
                cancel_tokens(&mut self.recent_tokens);
            }
            _ => {}
        }
    }

    pub(crate) fn set_indexing_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.begin_index_action();
        self.catalog.set_indexing_enabled(enabled);
        self.changed(cx);
    }

    pub(crate) fn set_account_indexing(
        &mut self,
        remote: String,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        self.begin_index_action();
        self.catalog.set_account_enabled(remote, enabled);
        self.changed(cx);
    }

    pub(crate) fn start_index_scan(&mut self, cx: &mut Context<Self>) {
        self.begin_index_action();
        self.catalog.start_scan();
        self.changed(cx);
    }

    pub(crate) fn cancel_index_scan(&mut self, cx: &mut Context<Self>) {
        self.catalog.cancel_scan();
        self.changed(cx);
    }

    pub(crate) fn clear_index(&mut self, cx: &mut Context<Self>) {
        self.begin_index_action();
        self.catalog.clear_index();
        self.changed(cx);
    }

    /// A new index action starts from a clean message: a previous failure stays
    /// visible until the user retries or dismisses it, never disappears merely
    /// because a snapshot arrived.
    fn begin_index_action(&mut self) {
        let _ = self.tab.state.apply(Command::DismissIndexFailure);
    }

    fn run_effects(&mut self, effects: Vec<Effect>, cx: &mut Context<Self>) {
        for effect in effects {
            match effect {
                Effect::Probe { request } => {
                    let work = cx.background_spawn(async move { RcloneClient::new().probe() });
                    cx.spawn(async move |this, cx| {
                        let probe = work.await;
                        let _ = this.update(cx, |store, cx| {
                            store.finish_probe(request, probe, cx);
                        });
                    })
                    .detach();
                }
                Effect::List {
                    request,
                    path,
                    scope,
                } => {
                    let work = cx.background_spawn(async move {
                        match scope {
                            crate::session::ConfigScope::Default => RcloneClient::new()
                                .list_directory(&path)
                                .map_err(list_error_from_rclone),
                            crate::session::ConfigScope::AppOwned => {
                                let Some(dir) = olyvo_journal::default_data_dir() else {
                                    return Err(crate::session::ListError::AppOwnedConfig(
                                        "无法确定应用数据目录",
                                    ));
                                };
                                let sink = crate::app_owned_config::ConfigSink::new(
                                    dir,
                                    RcloneClient::new(),
                                );
                                sink.list_directory(&path).map_err(|error| {
                                    crate::session::ListError::AppOwnedConfig(error.message())
                                })
                            }
                        }
                    });
                    cx.spawn(async move |this, cx| {
                        let result = work.await;
                        let _ = this.update(cx, |store, cx| {
                            store.finish_listing(request, result, cx);
                        });
                    })
                    .detach();
                }
                Effect::Search { request, query } => {
                    let token = CancelToken::new();
                    self.search_tokens.insert(request.0, token.clone());
                    self.catalog.search(request.0, query, token);
                }
                Effect::CancelSearch { request } => {
                    if let Some(token) = self.search_tokens.remove(&request.0) {
                        token.cancel();
                    }
                }
                Effect::Recent { request } => {
                    let token = CancelToken::new();
                    self.recent_tokens.insert(request.0, token.clone());
                    self.catalog.recent(request.0, RECENT_UI_LIMIT, token);
                }
                Effect::Accounts(effect) => self.run_accounts_effect(effect, cx),
                Effect::Setup { owner, effect } => self.run_setup_effect(owner, effect, cx),
                Effect::Config { owner, effect } => self.run_config_effect(owner, effect, cx),
                Effect::ProbeQuotas {
                    generation,
                    targets,
                } => self.run_quota_probes(generation, targets, cx),
                Effect::ProbeRemotes(targets) => self.run_reachability_probes(targets, cx),
            }
        }
    }

    /// Runs one account effect on a background task. The gateway owns all
    /// OAuth, Keychain and managed-rclone calls; only safe command values come
    /// back to the reducer. The browser gate is still enforced here: no
    /// authorization may start unless a fresh credential-gate pass occurred.
    fn run_accounts_effect(
        &mut self,
        effect: crate::accounts_model::AccountsEffect,
        cx: &mut Context<Self>,
    ) {
        use crate::accounts_model::AccountsEffect;
        match effect {
            AccountsEffect::CheckCredentialStore => {
                let accounts = self.accounts.clone();
                let work = cx.background_spawn(async move { accounts.probe_credentials() });
                cx.spawn(async move |this, cx| {
                    let result = work.await;
                    let _ = this.update(cx, |store, cx| {
                        let command = crate::onboarding_service::credential_gate_command(result);
                        let effects = store.tab.state.apply(Command::Accounts(command));
                        store.run_effects(effects, cx);
                        store.changed(cx);
                    });
                })
                .detach();
            }
            AccountsEffect::OpenBrowser {
                provider,
                email_hint,
            } => {
                if !self.state().accounts().browser_permitted() {
                    let effects = self.tab.state.apply(Command::Accounts(
                        AccountsCommand::CredentialGateFailed(
                            crate::accounts_model::OnboardingFailure::CredentialUnavailable,
                        ),
                    ));
                    self.run_effects(effects, cx);
                    self.changed(cx);
                    return;
                }
                let existing = self.state().accounts().reauth_identity.clone();
                let is_reauth = existing.is_some();
                let accounts = self.accounts.clone();
                let work = cx.background_spawn(async move {
                    accounts.authorize(provider, &email_hint, existing)
                });
                cx.spawn(async move |this, cx| {
                    let outcome = work.await;
                    let _ = this.update(cx, |store, cx| {
                        let commands =
                            crate::onboarding_service::authorize_commands(outcome, is_reauth);
                        for command in commands {
                            let effects = store.tab.state.apply(Command::Accounts(command));
                            store.run_effects(effects, cx);
                        }
                        store.update_catalog_accounts();
                        store.changed(cx);
                    });
                })
                .detach();
            }
            AccountsEffect::Reauth { remote, account_id } => {
                // Remember which identity the fresh authorization must reuse.
                // No old-credential probe runs here: the new authorization's
                // own live probe is the only state-changing evidence.
                self.tab
                    .state
                    .set_reauth_identity(crate::account_gateway::AccountIdentity::new(
                        account_id, remote,
                    ));
                self.changed(cx);
            }
            AccountsEffect::ProbeLive { remote } => {
                self.probe_live_account(remote, cx);
            }
            AccountsEffect::Disconnect { remote, account_id } => {
                let accounts = self.accounts.clone();
                let disconnect_remote = remote.clone();
                let work = cx.background_spawn(async move {
                    accounts.disconnect(&disconnect_remote, &account_id)
                });
                cx.spawn(async move |this, cx| {
                    let outcome = work.await;
                    let _ = this.update(cx, |store, cx| {
                        let commands = crate::onboarding_service::disconnect_commands(outcome);
                        for command in commands {
                            let effects = store.tab.state.apply(Command::Accounts(command));
                            store.run_effects(effects, cx);
                        }
                        store.changed(cx);
                    });
                })
                .detach();
            }
        }
    }

    /// Loads the typed backend catalog off the UI thread. `--config=` inside
    /// M44's read-only command ensures the user's config is never touched.
    fn run_config_effect(
        &mut self,
        owner: crate::session::TabId,
        effect: crate::backend_config_model::ConfigEffect,
        cx: &mut Context<Self>,
    ) {
        use crate::backend_config_model::ConfigEffect;
        let ConfigEffect::LoadCatalog { generation } = effect else {
            let ConfigEffect::Sink(effect) = effect else {
                unreachable!();
            };
            self.run_config_sink_effect(owner, effect, cx);
            return;
        };
        let work = cx.background_spawn(async move {
            olyvo_rclone::RcloneClient::new().backend_catalog(
                olyvo_rclone::DEFAULT_TIMEOUT,
                &std::sync::atomic::AtomicBool::new(false),
            )
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |store, cx| {
                let command = match result {
                    Ok(catalog) => ConfigCommand::LoadSucceeded {
                        generation,
                        catalog: CatalogView::from_catalog(catalog),
                    },
                    Err(failure) => ConfigCommand::LoadFailed {
                        generation,
                        failure: map_catalog_failure(failure),
                    },
                };
                let effects = store
                    .tab
                    .state
                    .apply(Command::ConfigResult { owner, command });
                store.run_effects(effects, cx);
                store.changed(cx);
            });
        })
        .detach();
    }

    /// Runs one app-owned config write/delete/refresh off the UI thread. Only
    /// public values come back to the reducer; no secret, config value or
    /// stderr is retained in session state.
    fn run_config_sink_effect(
        &mut self,
        owner: crate::session::TabId,
        effect: crate::backend_config_model::ConfigSinkEffect,
        cx: &mut Context<Self>,
    ) {
        use crate::backend_config_model::{ConfigSinkEffect, ConfigSinkFailure};

        let dir = olyvo_journal::default_data_dir();
        let Some(directory) = dir else {
            let effects = self.tab.state.apply(Command::ConfigResult {
                owner,
                command: crate::backend_config_model::ConfigCommand::SinkFinished {
                    remote: String::new(),
                    result: Err(ConfigSinkFailure::PermissionDenied),
                },
            });
            self.run_effects(effects, cx);
            return;
        };

        match effect {
            ConfigSinkEffect::Rollback => {
                let work = cx.background_spawn(async move {
                    crate::app_owned_config::ConfigSink::new(
                        directory,
                        olyvo_rclone::RcloneClient::new(),
                    )
                    .rollback()
                    .map_err(ConfigSinkFailure::from)
                });
                cx.spawn(async move |this, cx| {
                    let result = work.await;
                    let _ = this.update(cx, |store, cx| {
                        let command = Command::ConfigResult {
                            owner,
                            command: crate::backend_config_model::ConfigCommand::SinkFinished {
                                remote: String::new(),
                                result,
                            },
                        };
                        let effects = store.tab.state.apply(command);
                        store.run_effects(effects, cx);
                        let refresh = store.tab.state.apply(crate::session::Command::Config(
                            crate::backend_config_model::ConfigCommand::RefreshManagedRemotes,
                        ));
                        store.run_effects(refresh, cx);
                        store.changed(cx);
                    });
                })
                .detach();
            }
            ConfigSinkEffect::RefreshRemotes => {
                let work = cx.background_spawn(async move {
                    let sink = crate::app_owned_config::ConfigSink::new(
                        directory.clone(),
                        olyvo_rclone::RcloneClient::new(),
                    );
                    let remotes = sink.list_remotes().unwrap_or_default();
                    let rollback = sink.rollback_state();
                    let meta = crate::app_owned_meta::load_remotes_meta(&directory);
                    (remotes, rollback, meta)
                });
                cx.spawn(async move |this, cx| {
                    let (remotes, rollback, meta) = work.await;
                    let _ = this.update(cx, |store, cx| {
                        let (rollback_available, rollback_reason) = rollback_availability(rollback);
                        let _ = store.tab.state.apply(Command::AppOwnedMetaLoaded(meta));
                        let command = crate::session::Command::Config(
                            crate::backend_config_model::ConfigCommand::SinkRemotesLoaded {
                                remotes: remotes.clone(),
                                rollback_available,
                                rollback_reason,
                            },
                        );
                        let effects = store.tab.state.apply(command);
                        store.run_effects(effects, cx);
                        let effects = store
                            .tab
                            .state
                            .apply(crate::session::Command::AppOwnedRemotesLoaded(remotes));
                        store.run_effects(effects, cx);
                        store.auto_open_initial_remote(cx);
                        store.update_catalog_accounts();
                        store.changed(cx);
                    });
                })
                .detach();
            }
            ConfigSinkEffect::Write {
                remote,
                backend,
                values,
                secrets,
            } => {
                let work_remote = remote.clone();
                let work = cx.background_spawn(async move {
                    let sink = crate::app_owned_config::ConfigSink::new(
                        directory,
                        olyvo_rclone::RcloneClient::new(),
                    );
                    let mut secret_map = std::collections::BTreeMap::new();
                    for (id, value) in secrets {
                        secret_map.insert(id, value);
                    }
                    sink.write_and_probe(&crate::app_owned_config::WriteRequest {
                        confirmation: crate::backend_config_model::ConfigConfirmResult {
                            backend,
                            remote: work_remote,
                            values,
                        },
                        secrets: secret_map,
                    })
                    .map(|_| ())
                    .map_err(ConfigSinkFailure::from)
                });
                cx.spawn(async move |this, cx| {
                    let result = work.await;
                    let _ = this.update(cx, |store, cx| {
                        let succeeded = result.is_ok();
                        let verified_remote = remote.clone();
                        let command = Command::ConfigResult {
                            owner,
                            command: crate::backend_config_model::ConfigCommand::SinkFinished {
                                remote,
                                result,
                            },
                        };
                        let effects = store.tab.state.apply(command);
                        store.run_effects(effects, cx);
                        let refresh = store.tab.state.apply(crate::session::Command::Config(
                            crate::backend_config_model::ConfigCommand::RefreshManagedRemotes,
                        ));
                        store.run_effects(refresh, cx);
                        // Do NOT run the default-config probe: it never sees
                        // app-only remotes and would reset their connection.
                        // write_and_probe already did a live lsjson through the
                        // app-owned config; only that evidence verifies state.
                        if succeeded {
                            let effects = store
                                .tab
                                .state
                                .apply(crate::session::Command::AppOwnedVerified(verified_remote));
                            store.run_effects(effects, cx);
                            store.update_catalog_accounts();
                        } else {
                            // Any failed write (including a failed live probe
                            // whose config was rolled back) must drop stale
                            // connected evidence for this remote.
                            let effects = store.tab.state.apply(
                                crate::session::Command::AppOwnedProbeFailed(verified_remote),
                            );
                            store.run_effects(effects, cx);
                        }
                        store.changed(cx);
                    });
                })
                .detach();
            }
            ConfigSinkEffect::Delete { remote } => {
                let work_remote = remote.clone();
                let work = cx.background_spawn(async move {
                    crate::app_owned_config::ConfigSink::new(
                        directory,
                        olyvo_rclone::RcloneClient::new(),
                    )
                    .delete_remote(&work_remote)
                    .map(|_| ())
                    .map_err(ConfigSinkFailure::from)
                });
                cx.spawn(async move |this, cx| {
                    let result = work.await;
                    let _ = this.update(cx, |store, cx| {
                        let removed_remote = remote.clone();
                        let command = Command::ConfigResult {
                            owner,
                            command: crate::backend_config_model::ConfigCommand::SinkFinished {
                                remote,
                                result,
                            },
                        };
                        let effects = store.tab.state.apply(command);
                        store.run_effects(effects, cx);
                        let refresh = store.tab.state.apply(crate::session::Command::Config(
                            crate::backend_config_model::ConfigCommand::RefreshManagedRemotes,
                        ));
                        store.run_effects(refresh, cx);
                        let effects = store
                            .tab
                            .state
                            .apply(crate::session::Command::AppOwnedRemoved(removed_remote));
                        store.run_effects(effects, cx);
                        store.update_catalog_accounts();
                        store.changed(cx);
                    });
                })
                .detach();
            }
        }
    }

    fn run_quota_probes(
        &mut self,
        generation: u64,
        targets: Vec<RemoteProbeTarget>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            for chunk in targets.chunks(4) {
                let futures: Vec<_> = chunk
                    .iter()
                    .cloned()
                    .map(|target| {
                        cx.background_spawn(async move {
                            let state = probe_single_quota(&target);
                            (target.raw_name, state)
                        })
                    })
                    .collect();
                for fut in futures {
                    let (raw_name, state) = fut.await;
                    let alive = this.update(cx, |store, cx| {
                        let effects = store.tab.state.apply_event(Event::QuotaFinished {
                            generation,
                            raw_name,
                            state,
                        });
                        store.run_effects(effects, cx);
                        store.changed(cx);
                    });
                    if alive.is_err() {
                        return;
                    }
                }
            }
        })
        .detach();
    }

    fn run_reachability_probes(&mut self, targets: Vec<RemoteProbeTarget>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            for chunk in targets.chunks(4) {
                let futures: Vec<_> = chunk
                    .iter()
                    .cloned()
                    .map(|target| {
                        cx.background_spawn(async move {
                            let (ok, missing_rclone) = probe_single_reachability(&target);
                            (target.raw_name, target.is_app_owned, ok, missing_rclone)
                        })
                    })
                    .collect();
                for fut in futures {
                    let (raw_name, is_app_owned, ok, missing_rclone) = fut.await;
                    let alive = this.update(cx, |store, cx| {
                        let effects =
                            store
                                .tab
                                .state
                                .apply_event(Event::RemoteReachabilityFinished {
                                    raw_name,
                                    is_app_owned,
                                    ok,
                                    missing_rclone,
                                });
                        store.run_effects(effects, cx);
                        store.changed(cx);
                    });
                    if alive.is_err() {
                        return;
                    }
                }
            }
        })
        .detach();
    }

    fn probe_live_account(&mut self, remote: String, cx: &mut Context<Self>) {
        let account_id = self
            .state()
            .accounts()
            .accounts
            .iter()
            .find(|account| account.remote == remote)
            .map(|account| account.account_id.clone())
            .unwrap_or_default();
        let started = self
            .tab
            .state
            .apply(Command::Accounts(AccountsCommand::ProbeStarted {
                remote: remote.clone(),
            }));
        self.run_effects(started, cx);
        let accounts = self.accounts.clone();
        let work = cx.background_spawn(async move { accounts.probe_live(&remote, &account_id) });
        cx.spawn(async move |this, cx| {
            let outcome = work.await;
            let _ = this.update(cx, |store, cx| {
                let command = crate::onboarding_service::probe_command(outcome);
                let effects = store.tab.state.apply(Command::Accounts(command));
                store.run_effects(effects, cx);
                store.changed(cx);
            });
        })
        .detach();
    }

    /// Runs the wizard's side effects. Refresh reuses the same read-only
    /// rclone probe as the shell; live listing decides connection state.
    fn run_setup_effect(
        &mut self,
        owner: crate::session::TabId,
        effect: crate::setup_model::SetupEffect,
        cx: &mut Context<Self>,
    ) {
        use crate::setup_model::{ProbeFailure, SetupCommand, SetupEffect};
        match effect {
            SetupEffect::Refresh => {
                // Reuse the shell's canonical probe/effect path; its result
                // updates both `Connection` and the wizard's `RcloneState`.
                self.dispatch(Command::Probe, cx);
            }
            SetupEffect::CopyCommand(command) => {
                cx.write_to_clipboard(ClipboardItem::new_string(command.to_owned()));
            }
            SetupEffect::LiveList { remote, generation } => {
                let path = match olyvo_domain::CloudPath::root(&remote) {
                    Ok(path) => path,
                    Err(_) => {
                        let effects = self.tab.state.apply(Command::SetupResult {
                            owner,
                            command: SetupCommand::ProbeFailed {
                                failure: ProbeFailure::Unknown,
                                generation,
                            },
                        });
                        self.run_effects(effects, cx);
                        return;
                    }
                };
                let work =
                    cx.background_spawn(async move { RcloneClient::new().list_directory(&path) });
                cx.spawn(async move |this, cx| {
                    let result = work.await;
                    let _ = this.update(cx, move |store, cx| {
                        let failure = match result {
                            Ok(_) => None,
                            Err(RcloneError::NotFound | RcloneError::Io(_)) => {
                                Some(ProbeFailure::RcloneUnavailable)
                            }
                            Err(RcloneError::CommandFailed(_)) => {
                                // Classify without reading any stderr; the adapter
                                // never exposes provider output here.
                                Some(ProbeFailure::Authentication)
                            }
                            Err(RcloneError::InvalidResponse) => Some(ProbeFailure::Network),
                        };
                        let command = match failure {
                            None => SetupCommand::ProbeSucceeded { generation },
                            Some(failure) => SetupCommand::ProbeFailed {
                                failure,
                                generation,
                            },
                        };
                        let effects = store
                            .tab
                            .state
                            .apply(Command::SetupResult { owner, command });
                        store.run_effects(effects, cx);
                        store.changed(cx);
                    });
                })
                .detach();
            }
        }
    }

    /// Starts the one debounce timer for the current query generation. The
    /// reducer drops the request if the query changes before it fires.
    fn schedule_search(&mut self, cx: &mut Context<Self>) {
        let Some(request) = self.tab.state.pending_search() else {
            return;
        };
        if self.scheduled_search == Some(request) {
            return;
        }
        self.scheduled_search = Some(request);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_DEBOUNCE).await;
            let _ = this.update(cx, |store, cx| store.fire_search(request, cx));
        })
        .detach();
    }

    fn fire_search(&mut self, request: SearchRequestId, cx: &mut Context<Self>) {
        if self.scheduled_search == Some(request) {
            self.scheduled_search = None;
        }
        let effects = self.tab.state.apply(Command::BeginSearch { request });
        self.run_effects(effects, cx);
        self.changed(cx);
    }

    fn changed(&self, cx: &mut Context<Self>) {
        cx.notify();
        cx.emit(StoreEvent::Changed);
    }

    fn finish_probe(
        &mut self,
        request: crate::session::ProbeId,
        probe: RcloneProbe,
        cx: &mut Context<Self>,
    ) {
        let connection = match probe.status {
            RcloneStatus::Ready if probe.remotes.is_empty() => Connection::NoRemotes,
            RcloneStatus::Ready => Connection::Ready,
            RcloneStatus::ExecutableMissing => Connection::MissingRclone,
            RcloneStatus::CommandFailed(code) => Connection::Broken(code),
        };
        let remotes = probe.remotes.clone();
        // Seed managed remotes as unverified account shells without launching
        // concurrent live probes across all accounts at startup; lazy
        // `auto_open_initial_remote()` lists only the active initial remote.
        for remote in &remotes {
            let _ = self.tab.state.seed_account_shell(remote);
        }
        let effects = self.tab.state.apply_event(Event::ProbeFinished {
            request,
            connection,
            version: probe.version,
            remotes: probe.remotes,
        });
        self.run_effects(effects, cx);
        self.auto_open_initial_remote(cx);
        // The account list is display data for the index cards; the worker
        // only stores it and never creates a database from it.
        self.update_catalog_accounts();
        self.changed(cx);
    }

    fn update_catalog_accounts(&self) {
        let remotes = self.state().configured_remote_names();
        self.catalog.set_known_remotes(remotes.clone());
        self.catalog.refresh_status(remotes);
    }

    fn finish_listing(
        &mut self,
        request: crate::session::RequestId,
        result: Result<Vec<CloudEntry>, ListError>,
        cx: &mut Context<Self>,
    ) {
        let effects = self
            .tab
            .state
            .apply_event(Event::ListingFinished { request, result });
        self.update_catalog_accounts();
        self.run_effects(effects, cx);
        self.changed(cx);
    }
}

/// Map rollback state to UI availability. Only an actually restorable
/// snapshot enables rollback; an `Unavailable` state yields a fixed,
/// secret-free reason token that the UI can show.
fn rollback_availability(
    state: crate::app_owned_config::RollbackState,
) -> (bool, Option<&'static str>) {
    use crate::app_owned_config::RollbackState;
    match state {
        RollbackState::Available { .. } => (true, None),
        RollbackState::NoBackup => (false, None),
        RollbackState::Unavailable { reason } => (false, Some(reason)),
    }
}

fn list_error_from_rclone(error: RcloneError) -> ListError {
    match error {
        RcloneError::NotFound => ListError::NotFound,
        RcloneError::CommandFailed(code) => ListError::CommandFailed(code),
        RcloneError::Io(error) => ListError::Io(error.kind().to_string()),
        RcloneError::InvalidResponse => ListError::InvalidResponse,
    }
}

fn map_catalog_failure(failure: olyvo_rclone::RcloneFailure) -> CatalogFailure {
    use olyvo_rclone::RcloneFailure as F;
    match failure {
        F::NotFound => CatalogFailure::RcloneUnavailable,
        F::CommandFailed(_) | F::UnsupportedVersion { .. } => CatalogFailure::CommandFailed,
        F::Io(_) => CatalogFailure::RcloneUnavailable,
        F::InvalidResponse => CatalogFailure::InvalidResponse,
        F::TimedOut { .. } => CatalogFailure::TimedOut,
        F::Cancelled => CatalogFailure::Cancelled,
        F::OutputTooLarge { .. } => CatalogFailure::OutputTooLarge,
    }
}

fn should_auto_open_initial_remote(
    view: WorkspaceView,
    already_opened: bool,
    has_location: bool,
) -> bool {
    view == WorkspaceView::Browse && !already_opened && !has_location
}

fn probe_single_quota(target: &RemoteProbeTarget) -> RemoteQuotaState {
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let timeout = std::time::Duration::from_secs(5);
    let client = if target.is_app_owned {
        let Some(dir) = olyvo_journal::default_data_dir() else {
            return RemoteQuotaState::Unavailable;
        };
        let Ok(path) = olyvo_rclone::AppOwnedConfigPath::new(dir) else {
            return RemoteQuotaState::Unavailable;
        };
        RcloneClient::new().with_app_config(path)
    } else {
        RcloneClient::new()
    };

    match client.probe_storage_about(&target.remote_name, timeout, &cancel) {
        Ok(olyvo_rclone::StorageAboutOutcome::Available(quota)) => {
            RemoteQuotaState::Available(quota)
        }
        Ok(olyvo_rclone::StorageAboutOutcome::Unsupported) => RemoteQuotaState::Unsupported,
        Err(_) => RemoteQuotaState::Unavailable,
    }
}

fn probe_single_reachability(target: &RemoteProbeTarget) -> (bool, bool) {
    let Ok(path) = olyvo_domain::CloudPath::root(&target.remote_name) else {
        return (false, false);
    };
    if target.is_app_owned {
        let Some(dir) = olyvo_journal::default_data_dir() else {
            return (false, false);
        };
        let sink = crate::app_owned_config::ConfigSink::new(dir, RcloneClient::new());
        match sink.list_directory(&path.in_app_config()) {
            Ok(_) => (true, false),
            Err(err) => (
                false,
                matches!(err, crate::app_owned_config::ConfigSinkError::RcloneMissing),
            ),
        }
    } else {
        let cancel = std::sync::atomic::AtomicBool::new(false);
        match RcloneClient::new().list_directory_bounded(
            &path,
            std::time::Duration::from_secs(6),
            &cancel,
        ) {
            Ok(_) => (true, false),
            Err(olyvo_rclone::RcloneFailure::NotFound) => (false, true),
            Err(_) => (false, false),
        }
    }
}

fn session_event(event: CatalogEvent) -> Option<Event> {
    Some(match event {
        CatalogEvent::Snapshot(snapshot) => Event::IndexSnapshot(snapshot),
        CatalogEvent::ScanStarted { remote } => Event::ScanStarted { remote },
        CatalogEvent::ScanProgress { entries } => Event::ScanProgress { entries },
        CatalogEvent::ScanFinished { remote, outcome } => Event::ScanFinished { remote, outcome },
        CatalogEvent::SearchFinished { request, result } => Event::SearchFinished {
            request: SearchRequestId(request),
            result: result.map(group_search_hits),
        },
        CatalogEvent::RecentFinished { request, result } => Event::RecentFinished {
            request: RecentRequestId(request),
            result,
        },
        CatalogEvent::IndexCleared => Event::IndexCleared,
        CatalogEvent::Failed { action, failure } => Event::IndexFailure { action, failure },
    })
}

/// Removes the token of a finished request.
fn remove_token(tokens: &mut BTreeMap<u64, CancelToken>, request: u64) {
    tokens.remove(&request);
}

/// Cancels and forgets every in-flight token; used when the index is cleared.
fn cancel_tokens(tokens: &mut BTreeMap<u64, CancelToken>) {
    for token in tokens.values() {
        token.cancel();
    }
    tokens.clear();
}

/// Small helper so shell code can show the probe version without importing
/// the whole session module.
pub(crate) fn connection_label(connection: &Connection, cx: &App) -> (SharedString, Hsla) {
    let theme = cx.theme();
    match connection {
        Connection::Probing => (SharedString::from("正在检测 rclone"), theme.warning),
        Connection::Ready => (SharedString::from("已连接"), theme.success),
        Connection::MissingRclone => (SharedString::from("未检测到 rclone"), theme.danger),
        Connection::Broken(_) => (SharedString::from("rclone 不可用"), theme.danger),
        Connection::NoRemotes => (SharedString::from("尚未配置云盘"), theme.warning),
    }
}

#[cfg(test)]
mod tests {
    // Explicit imports only: a glob import would bring GPUI's test macro into
    // scope and shadow the standard `#[test]` attribute.
    use super::{cancel_tokens, remove_token};
    use olyvo_catalog::CancelToken;
    use std::collections::BTreeMap;

    #[test]
    fn a_finished_search_releases_only_its_token() {
        let mut tokens = BTreeMap::new();
        let finished = CancelToken::new();
        let running = CancelToken::new();
        tokens.insert(1, finished.clone());
        tokens.insert(2, running.clone());

        remove_token(&mut tokens, 1);

        assert_eq!(tokens.len(), 1);
        assert!(tokens.contains_key(&2));
        assert!(!finished.is_cancelled());
        assert!(!running.is_cancelled());
    }

    #[test]
    fn clearing_the_index_cancels_every_remaining_token() {
        let mut tokens = BTreeMap::new();
        let first = CancelToken::new();
        let second = CancelToken::new();
        tokens.insert(1, first.clone());
        tokens.insert(2, second.clone());

        cancel_tokens(&mut tokens);

        assert!(tokens.is_empty());
        assert!(first.is_cancelled());
        assert!(second.is_cancelled());
    }
    #[test]
    fn rollback_availability_maps_all_three_states() {
        use super::rollback_availability;
        use crate::app_owned_config::RollbackState;

        let available = RollbackState::Available {
            path: std::path::PathBuf::from("/tmp/Olyvo/rclone.conf.olyvo-backup.1"),
        };
        assert_eq!(rollback_availability(available), (true, None));
        assert_eq!(
            rollback_availability(RollbackState::NoBackup),
            (false, None)
        );
        assert_eq!(
            rollback_availability(RollbackState::Unavailable {
                reason: "backup directory unreadable"
            }),
            (false, Some("backup directory unreadable"))
        );
    }

    #[test]
    fn auto_open_runs_lazily_only_in_browse_view() {
        use super::should_auto_open_initial_remote;
        use crate::session::WorkspaceView;

        assert!(!should_auto_open_initial_remote(
            WorkspaceView::Home,
            false,
            false
        ));
        assert!(!should_auto_open_initial_remote(
            WorkspaceView::Settings,
            false,
            false
        ));
        assert!(!should_auto_open_initial_remote(
            WorkspaceView::AddCloud,
            false,
            false
        ));
        assert!(should_auto_open_initial_remote(
            WorkspaceView::Browse,
            false,
            false
        ));
        assert!(!should_auto_open_initial_remote(
            WorkspaceView::Browse,
            true,
            false
        ));
        assert!(!should_auto_open_initial_remote(
            WorkspaceView::Browse,
            false,
            true
        ));
    }
}
