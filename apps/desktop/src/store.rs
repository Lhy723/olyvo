//! GPUI wrapper around the pure session state. It owns the effect runner:
//! every command goes through the reducer, and the resulting probe/listing
//! requests run on the background executor with their request id attached, so
//! a late result for a superseded navigation is dropped by the reducer.
//!
//! The local index lives behind [`CatalogService`]: this store sends index
//! commands, drains service events on the UI timer and applies them as session
//! events. A search is sent only after the 150 ms debounce, and a new query
//! cancels the in-flight [`CancelToken`] before it starts another one.

use crate::models::accounts_model::AccountsCommand;
use crate::models::backend_config_model::{CatalogFailure, CatalogView, ConfigCommand};
use crate::models::recent_model::RECENT_UI_LIMIT;
use crate::models::search_model::{SEARCH_DEBOUNCE, SearchRequestId, group_search_hits};
use crate::services::catalog::{CatalogEvent, CatalogService};
use crate::session::{
    Command, Connection, Effect, Event, ListError, PaneId, RecentRequestId, RemoteProbeTarget,
    RemoteQuotaState, Route, SessionState, TabState, WorkspaceView,
};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;
use olyvo_catalog::CancelToken;
use olyvo_domain::{CloudEntry, now_unix_secs_signed};
use olyvo_rclone::{RcloneClient, RcloneError, RcloneProbe, RcloneStatus};
use std::{collections::BTreeMap, sync::Arc};

/// Emitted after every state change so views can repaint and the window can
/// persist the current route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StoreEvent {
    Changed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CopyClipboard {
    pub source: olyvo_domain::CloudPath,
    pub items: Vec<olyvo_domain::CopyPreviewItem>,
}

pub(crate) struct SessionStore {
    /// Open workbench tabs (`1..=MAX_TABS`).
    tabs: Vec<TabState>,
    active_tab: usize,
    next_tab_id: u64,
    last_remote: Option<String>,
    initial_remote_opened: bool,
    catalog: CatalogService,
    /// Cancellation tokens for searches that may still be running.
    search_tokens: BTreeMap<u64, CancelToken>,
    /// Cancellation tokens for recent reads that may still be running.
    recent_tokens: BTreeMap<u64, CancelToken>,
    /// The real OAuth/credential/managed-rclone gateway. All calls are blocking
    /// and run on the background executor; no token enters this store.
    accounts: Arc<dyn crate::models::accounts_contract::AccountGateway>,
    /// The one debounce timer alive for the current query generation.
    scheduled_search: Option<SearchRequestId>,
    /// Active cancellation flag for the running `rclone authorize` Quick OAuth
    /// task, if any. Flipped on cancel or `SessionStore` drop so no child stays
    /// bound to `127.0.0.1:53682`.
    quick_oauth_cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// Short-lived in-memory SWR cache for folder listings, always reconciled
    /// by background `--no-mimetype` listings.
    listing_cache: crate::infra::listing_cache::DirListingCache,
    /// Cross-tab / cross-pane session copy clipboard for `⌘C` / `⌘V` workflows.
    clipboard: Option<CopyClipboard>,
    /// UI-only effect drained by the shell after the store emits `Changed`.
    preview_request: Option<(olyvo_domain::CloudPath, CloudEntry)>,
}

impl Drop for SessionStore {
    fn drop(&mut self) {
        if let Some(cancel) = self.quick_oauth_cancel.take() {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

impl EventEmitter<StoreEvent> for SessionStore {}

impl SessionStore {
    #[allow(dead_code)]
    pub(crate) fn new(initial_route: Route) -> Self {
        let prefs = crate::infra::settings::load_ui_prefs();
        let mut tab = TabState::with_id(crate::session::TabId(0), initial_route);
        tab.state.set_sidebar_collapsed(prefs.sidebar_collapsed);
        Self {
            tabs: vec![tab],
            active_tab: 0,
            next_tab_id: 1,
            last_remote: prefs.last_remote,
            initial_remote_opened: false,
            catalog: CatalogService::new(olyvo_journal::default_data_dir()),
            search_tokens: BTreeMap::new(),
            recent_tokens: BTreeMap::new(),
            accounts: crate::models::accounts_contract::production_gateway(),
            scheduled_search: None,
            quick_oauth_cancel: None,
            listing_cache: crate::infra::listing_cache::DirListingCache::default(),
            clipboard: None,
            preview_request: None,
        }
    }

    pub(crate) fn from_prefs(prefs: &crate::infra::settings::UiPrefs) -> Self {
        let mut tabs = Vec::new();
        for (ix, snap) in prefs.tabs.iter().take(crate::session::MAX_TABS).enumerate() {
            let mut tab = TabState::with_id(crate::session::TabId(ix as u64), snap.route);
            Self::configure_tab_from_prefs(&mut tab, prefs);
            tabs.push(tab);
        }
        if tabs.is_empty() {
            let mut tab = TabState::with_id(crate::session::TabId(0), prefs.initial_route());
            Self::configure_tab_from_prefs(&mut tab, prefs);
            tabs.push(tab);
        }
        let active_tab = prefs.active_tab.min(tabs.len().saturating_sub(1));
        let next_tab_id = tabs.len() as u64;
        Self {
            tabs,
            active_tab,
            next_tab_id,
            last_remote: prefs.last_remote.clone(),
            initial_remote_opened: false,
            catalog: CatalogService::new(olyvo_journal::default_data_dir()),
            search_tokens: BTreeMap::new(),
            recent_tokens: BTreeMap::new(),
            accounts: crate::models::accounts_contract::production_gateway(),
            scheduled_search: None,
            quick_oauth_cancel: None,
            listing_cache: crate::infra::listing_cache::DirListingCache::default(),
            clipboard: None,
            preview_request: None,
        }
    }

    fn configure_tab_from_prefs(tab: &mut TabState, prefs: &crate::infra::settings::UiPrefs) {
        tab.state.set_sidebar_collapsed(prefs.sidebar_collapsed);
        let _ = tab.apply(Command::SetPaneLayout(prefs.default_layout));
        let _ = tab.apply(Command::SetDefaultSort(prefs.default_sort()));
        let _ = tab.apply(Command::SetShowHidden(prefs.show_hidden));
        let _ = tab.apply(Command::SetBrowseViewMode(prefs.browse_view_mode));
    }

    fn active_tab(&self) -> &TabState {
        &self.tabs[self.active_tab]
    }

    pub(crate) fn state(&self) -> &SessionState {
        self.active_tab().state()
    }

    pub(crate) fn take_preview_request(&mut self) -> Option<(olyvo_domain::CloudPath, CloudEntry)> {
        self.preview_request.take()
    }

    pub(crate) fn tabs(&self) -> &[crate::session::TabState] {
        &self.tabs
    }

    pub(crate) fn active_tab_index(&self) -> usize {
        self.active_tab
    }

    pub(crate) fn active_tab_id(&self) -> crate::session::TabId {
        self.active_tab().id()
    }

    pub(crate) fn clipboard(&self) -> Option<&CopyClipboard> {
        self.clipboard.as_ref()
    }

    pub(crate) fn copy_active_selection(&mut self) -> bool {
        let Ok(selection) = self.state().copy_selection() else {
            return false;
        };
        self.clipboard = Some(CopyClipboard {
            source: selection.source,
            items: selection.items,
        });
        true
    }

    pub(crate) fn copy_active_selection_to_clipboard(&mut self, cx: &mut Context<Self>) -> bool {
        let copied = self.copy_active_selection();
        if copied {
            self.changed(cx);
        }
        copied
    }

    pub(crate) fn clear_clipboard(&mut self, cx: &mut Context<Self>) {
        if self.clipboard.take().is_some() {
            self.changed(cx);
        }
    }

    pub(crate) fn paste_target_for_pane(
        &self,
        pane: PaneId,
    ) -> Option<(CopyClipboard, olyvo_domain::CloudPath)> {
        let clip = self.clipboard.clone()?;
        let dest = self.state().pane(pane).location()?.clone();
        Some((clip, dest))
    }

    fn tab_index_by_id(&self, id: crate::session::TabId) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.id() == id)
    }

    fn sync_shared_from_index(&mut self, source_idx: usize) {
        let Some(snapshot) = self.tabs.get(source_idx).map(|tab| tab.state.clone()) else {
            return;
        };
        for (idx, tab) in self.tabs.iter_mut().enumerate() {
            if idx != source_idx {
                tab.state.sync_shared_from(&snapshot);
            }
        }
    }

    fn apply_command_in_tab(&mut self, tab_idx: usize, command: Command) -> Vec<Effect> {
        let effects = self.tabs[tab_idx].apply(command);
        self.sync_shared_from_index(tab_idx);
        effects
    }

    fn apply_event_in_tab(&mut self, tab_idx: usize, event: Event) -> Vec<Effect> {
        let effects = self.tabs[tab_idx].apply_event(event);
        self.sync_shared_from_index(tab_idx);
        effects
    }

    fn apply_command_global(&mut self, command: Command) -> Vec<Effect> {
        let active = self.active_tab;
        let mut out = Vec::new();
        for (idx, tab) in self.tabs.iter_mut().enumerate() {
            let effects = tab.apply(command.clone());
            if idx == active {
                out = effects;
            }
        }
        self.sync_shared_from_index(active);
        out
    }

    fn apply_event_global(&mut self, event: Event) -> Vec<Effect> {
        let active = self.active_tab;
        let mut out = Vec::new();
        for (idx, tab) in self.tabs.iter_mut().enumerate() {
            let effects = tab.apply_event(event.clone());
            if idx == active {
                out = effects;
            }
        }
        self.sync_shared_from_index(active);
        out
    }

    fn open_new_tab(&mut self, target_path: Option<olyvo_domain::CloudPath>) -> Vec<Effect> {
        if self.tabs.len() >= crate::session::MAX_TABS {
            if let Some(path) = target_path
                && let Some(existing_idx) = self
                    .tabs
                    .iter()
                    .position(|tab| tab.state.active().location() == Some(&path))
            {
                self.active_tab = existing_idx;
            }
            return Vec::new();
        }
        let id = crate::session::TabId(self.next_tab_id);
        self.next_tab_id = self.next_tab_id.saturating_add(1);
        let source_state = self.state().clone();
        let inherit_location = target_path.or_else(|| source_state.active().location().cloned());

        let mut tab = TabState::with_id(id, Route::Browse);
        tab.state.sync_shared_from(&source_state);
        let pane_sort = source_state.active().sort();
        let show_hidden = source_state.active().show_hidden();
        let layout = source_state.pane_layout();
        let _ = tab.apply(Command::SetPaneLayout(layout));
        let _ = tab.apply(Command::SetDefaultSort(pane_sort));
        let _ = tab.apply(Command::SetShowHidden(show_hidden));
        self.tabs.push(tab);
        self.active_tab = self.tabs.len() - 1;

        if let Some(path) = inherit_location {
            self.apply_command_in_tab(
                self.active_tab,
                Command::Navigate {
                    pane: PaneId::Primary,
                    path,
                },
            )
        } else {
            Vec::new()
        }
    }

    pub(crate) fn apply_store_command(&mut self, command: Command) -> Vec<Effect> {
        match command {
            Command::NewTab => self.open_new_tab(None),
            Command::NewTabAt(path) => self.open_new_tab(Some(path)),
            Command::CloseTab { id } => {
                if self.tabs.len() > 1
                    && let Some(idx) = self.tab_index_by_id(id)
                {
                    self.tabs.remove(idx);
                    if idx < self.active_tab {
                        self.active_tab -= 1;
                    } else if self.active_tab >= self.tabs.len() {
                        self.active_tab = self.tabs.len() - 1;
                    }
                }
                Vec::new()
            }
            Command::SelectTab { id } => {
                if let Some(idx) = self.tab_index_by_id(id) {
                    self.active_tab = idx;
                }
                Vec::new()
            }
            Command::SetupResult { owner, command } => {
                let idx = self.tab_index_by_id(owner).unwrap_or(self.active_tab);
                self.apply_command_in_tab(idx, Command::SetupResult { owner, command })
            }
            Command::ConfigResult { owner, command } => {
                let idx = self.tab_index_by_id(owner).unwrap_or(self.active_tab);
                self.apply_command_in_tab(idx, Command::ConfigResult { owner, command })
            }
            Command::ToggleSidebar
            | Command::SetShowHidden(_)
            | Command::SetDefaultSort(_)
            | Command::SetBrowseViewMode(_)
            | Command::AppOwnedRemotesLoaded(_)
            | Command::AppOwnedMetaLoaded(_)
            | Command::AppOwnedVerified(_)
            | Command::AppOwnedRemoved(_)
            | Command::AppOwnedProbeFailed(_)
            | Command::DismissIndexFailure
            | Command::DismissInterruptedBanner
            | Command::SetTransferSnapshot(_)
            | Command::Probe
            | Command::RefreshQuotas { .. }
            | Command::RefreshRemoteQuota(_)
            | Command::ProbeAllRemotes
            | Command::ProbeSingleRemote(_) => self.apply_command_global(command),
            Command::SelectAccount(remote) => {
                self.last_remote = Some(remote.clone());
                self.initial_remote_opened = true;
                self.apply_command_in_tab(self.active_tab, Command::SelectAccount(remote))
            }
            other => self.apply_command_in_tab(self.active_tab, other),
        }
    }

    /// Attaches an async wakeup notifier fired whenever the background catalog
    /// emits a scan/search/recent event.
    pub(crate) fn set_catalog_notifier(&self, signal: crate::infra::async_signal::SignalSender) {
        self.catalog.set_notifier(signal);
    }

    pub(crate) fn dispatch(&mut self, command: Command, cx: &mut Context<Self>) {
        let effects = self.apply_store_command(command);
        self.run_effects(effects, cx);
        self.schedule_search(cx);
        self.changed(cx);
    }

    pub(crate) fn dispatch_in_tab(
        &mut self,
        tab_id: crate::session::TabId,
        command: Command,
        cx: &mut Context<Self>,
    ) {
        let Some(idx) = self.tab_index_by_id(tab_id) else {
            return;
        };
        let effects = self.apply_command_in_tab(idx, command);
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
        let effects = self.apply_command_in_tab(self.active_tab, Command::SelectAccount(target));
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
            let effects = self.apply_event_global(event);
            self.run_effects(effects, cx);
        }
        // Rare edge: two failing index actions in one batch. Their snapshots
        // are already applied above; failures are applied in arrival order, so
        // the last failure wins. A later action re-clears it via
        // `begin_index_action`, and the banner can always be dismissed.
        for (action, failure) in failures {
            let effects = self.apply_event_global(Event::IndexFailure { action, failure });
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
        let _ = self.apply_command_global(Command::DismissIndexFailure);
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
                    owner,
                    request,
                    path,
                    scope,
                    allow_cache,
                } => {
                    if !allow_cache {
                        self.listing_cache.invalidate_path(&path);
                    } else if let Some(cached) =
                        self.listing_cache.get(&path, std::time::Instant::now())
                        && let Some(tab_idx) = self.tab_index_by_id(owner)
                    {
                        let _ = self.tabs[tab_idx].apply_event(Event::DirectoryPrefilled {
                            request,
                            entries: cached,
                            source: crate::session::PrefillSource::MemoryCache,
                        });
                    } else if let Some(data_dir) = olyvo_journal::default_data_dir() {
                        let catalog_remote = path.remote().to_owned();
                        let catalog_dir = path.relative_path().to_owned();
                        let prefill_work = cx.background_spawn(async move {
                            let items = olyvo_catalog::Catalog::read_directory_snapshot(
                                &data_dir,
                                &catalog_remote,
                                &catalog_dir,
                            )
                            .ok()
                            .flatten()?;
                            Some(
                                crate::infra::listing_cache::snapshot_entries_to_cloud_entries(
                                    items,
                                ),
                            )
                        });
                        cx.spawn(async move |this, cx| {
                            if let Some(entries) = prefill_work.await {
                                let _ = this.update(cx, |store, cx| {
                                    store.finish_listing_prefill(
                                        owner,
                                        request,
                                        entries,
                                        crate::session::PrefillSource::CatalogIndex,
                                        cx,
                                    );
                                });
                            }
                        })
                        .detach();
                    }
                    let list_path = path.clone();
                    let work = cx.background_spawn(async move {
                        match scope {
                            crate::session::ConfigScope::Default => RcloneClient::new()
                                .list_directory_fast(
                                    &list_path,
                                    std::time::Duration::from_secs(30),
                                    &std::sync::atomic::AtomicBool::new(false),
                                )
                                .map_err(olyvo_rclone::RcloneError::from)
                                .map_err(list_error_from_rclone),
                            crate::session::ConfigScope::AppOwned => {
                                let Some(dir) = olyvo_journal::default_data_dir() else {
                                    return Err(crate::session::ListError::AppOwnedConfig(
                                        "无法确定应用数据目录",
                                    ));
                                };
                                let sink = crate::infra::app_owned_config::ConfigSink::new(
                                    dir,
                                    RcloneClient::new(),
                                );
                                sink.list_directory_fast(&list_path).map_err(|error| {
                                    crate::session::ListError::AppOwnedConfig(error.message())
                                })
                            }
                        }
                    });
                    cx.spawn(async move |this, cx| {
                        let result = work.await;
                        let _ = this.update(cx, |store, cx| {
                            store.finish_listing(owner, request, path, result, cx);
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
                Effect::OpenPreview { parent, entry } => {
                    self.preview_request = Some((parent, entry));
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
        effect: crate::models::accounts_model::AccountsEffect,
        cx: &mut Context<Self>,
    ) {
        use crate::models::accounts_model::AccountsEffect;
        match effect {
            AccountsEffect::CheckCredentialStore => {
                let accounts = self.accounts.clone();
                let work = cx.background_spawn(async move { accounts.probe_credentials() });
                cx.spawn(async move |this, cx| {
                    let result = work.await;
                    let _ = this.update(cx, |store, cx| {
                        let command =
                            crate::services::onboarding_service::credential_gate_command(result);
                        let effects = store.apply_command_global(Command::Accounts(command));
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
                    let effects = self.apply_command_global(Command::Accounts(
                        AccountsCommand::CredentialGateFailed(
                            crate::models::accounts_model::OnboardingFailure::CredentialUnavailable,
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
                        let commands = crate::services::onboarding_service::authorize_commands(
                            outcome, is_reauth,
                        );
                        for command in commands {
                            let effects = store.apply_command_global(Command::Accounts(command));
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
                let identity =
                    crate::models::accounts_contract::AccountIdentity::new(account_id, remote);
                for tab in &mut self.tabs {
                    tab.state.set_reauth_identity(identity.clone());
                }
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
                        let commands =
                            crate::services::onboarding_service::disconnect_commands(outcome);
                        for command in commands {
                            let effects = store.apply_command_global(Command::Accounts(command));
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
        effect: crate::models::backend_config_model::ConfigEffect,
        cx: &mut Context<Self>,
    ) {
        use crate::models::backend_config_model::ConfigEffect;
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
                let effects = store.apply_store_command(Command::ConfigResult { owner, command });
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
        effect: crate::models::backend_config_model::ConfigSinkEffect,
        cx: &mut Context<Self>,
    ) {
        use crate::models::backend_config_model::{ConfigSinkEffect, ConfigSinkFailure};

        if matches!(effect, ConfigSinkEffect::CancelQuickOAuth) {
            if let Some(cancel) = self.quick_oauth_cancel.take() {
                cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            return;
        }

        let dir = olyvo_journal::default_data_dir();
        let Some(directory) = dir else {
            let command = match effect {
                ConfigSinkEffect::AuthorizeQuickOAuth { provider, .. } => {
                    crate::models::backend_config_model::ConfigCommand::QuickOAuthFinished {
                        provider,
                        result: Err(ConfigSinkFailure::PermissionDenied),
                    }
                }
                _ => crate::models::backend_config_model::ConfigCommand::SinkFinished {
                    remote: String::new(),
                    result: Err(ConfigSinkFailure::PermissionDenied),
                },
            };
            let effects = self.apply_store_command(Command::ConfigResult { owner, command });
            self.run_effects(effects, cx);
            return;
        };

        match effect {
            ConfigSinkEffect::Rollback => {
                let work = cx.background_spawn(async move {
                    crate::infra::app_owned_config::ConfigSink::new(
                        directory,
                        olyvo_rclone::RcloneClient::new(),
                    )
                    .rollback()
                    .map_err(ConfigSinkFailure::from)
                });
                cx.spawn(async move |this, cx| {
                    let result = work.await;
                    let _ = this.update(cx, |store, cx| {
                        store.listing_cache = crate::infra::listing_cache::DirListingCache::default();
                        let command = Command::ConfigResult {
                            owner,
                            command: crate::models::backend_config_model::ConfigCommand::SinkFinished {
                                remote: String::new(),
                                result,
                            },
                        };
                        let effects = store.apply_store_command(command);
                        store.run_effects(effects, cx);
                        let owner_idx = store.tab_index_by_id(owner).unwrap_or(store.active_tab);
                        let refresh = store.apply_command_in_tab(
                            owner_idx,
                            crate::session::Command::Config(
                                crate::models::backend_config_model::ConfigCommand::RefreshManagedRemotes,
                            ),
                        );
                        store.run_effects(refresh, cx);
                        store.changed(cx);
                    });
                })
                .detach();
            }
            ConfigSinkEffect::RefreshRemotes => {
                let work = cx.background_spawn(async move {
                    let sink = crate::infra::app_owned_config::ConfigSink::new(
                        directory.clone(),
                        olyvo_rclone::RcloneClient::new(),
                    );
                    let remotes = sink.list_remotes().unwrap_or_default();
                    let rollback = sink.rollback_state();
                    let meta = crate::infra::app_owned_meta::load_remotes_meta(&directory);
                    (remotes, rollback, meta)
                });
                cx.spawn(async move |this, cx| {
                    let (remotes, rollback, meta) = work.await;
                    let _ = this.update(cx, |store, cx| {
                        let (rollback_available, rollback_reason) = rollback_availability(rollback);
                        let _ = store.apply_command_global(Command::AppOwnedMetaLoaded(meta));
                        let owner_idx = store.tab_index_by_id(owner).unwrap_or(store.active_tab);
                        let command = crate::session::Command::Config(
                            crate::models::backend_config_model::ConfigCommand::SinkRemotesLoaded {
                                remotes: remotes.clone(),
                                rollback_available,
                                rollback_reason,
                            },
                        );
                        let effects = store.apply_command_in_tab(owner_idx, command);
                        store.run_effects(effects, cx);
                        let effects = store.apply_command_global(
                            crate::session::Command::AppOwnedRemotesLoaded(remotes),
                        );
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
                    let sink = crate::infra::app_owned_config::ConfigSink::new(
                        directory,
                        olyvo_rclone::RcloneClient::new(),
                    );
                    let mut secret_map = std::collections::BTreeMap::new();
                    for (id, value) in secrets {
                        secret_map.insert(id, value);
                    }
                    sink.write_and_probe(&crate::infra::app_owned_config::WriteRequest {
                        confirmation: crate::models::backend_config_model::ConfigConfirmResult {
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
                        store.invalidate_listing_cache_remote(&verified_remote);
                        let command = Command::ConfigResult {
                            owner,
                            command: crate::models::backend_config_model::ConfigCommand::SinkFinished {
                                remote,
                                result,
                            },
                        };
                        let effects = store.apply_store_command(command);
                        store.run_effects(effects, cx);
                        let owner_idx = store.tab_index_by_id(owner).unwrap_or(store.active_tab);
                        let refresh = store.apply_command_in_tab(
                            owner_idx,
                            crate::session::Command::Config(
                                crate::models::backend_config_model::ConfigCommand::RefreshManagedRemotes,
                            ),
                        );
                        store.run_effects(refresh, cx);
                        if succeeded {
                            let effects = store.apply_command_global(
                                crate::session::Command::AppOwnedVerified(verified_remote),
                            );
                            store.run_effects(effects, cx);
                            store.update_catalog_accounts();
                        } else {
                            let effects = store.apply_command_global(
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
                    crate::infra::app_owned_config::ConfigSink::new(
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
                        if result.is_ok() {
                            store.invalidate_listing_cache_remote(&removed_remote);
                        }
                        let command = Command::ConfigResult {
                            owner,
                            command: crate::models::backend_config_model::ConfigCommand::SinkFinished {
                                remote,
                                result,
                            },
                        };
                        let effects = store.apply_store_command(command);
                        store.run_effects(effects, cx);
                        let owner_idx = store.tab_index_by_id(owner).unwrap_or(store.active_tab);
                        let refresh = store.apply_command_in_tab(
                            owner_idx,
                            crate::session::Command::Config(
                                crate::models::backend_config_model::ConfigCommand::RefreshManagedRemotes,
                            ),
                        );
                        store.run_effects(refresh, cx);
                        let effects = store.apply_command_global(
                            crate::session::Command::AppOwnedRemoved(removed_remote),
                        );
                        store.run_effects(effects, cx);
                        store.update_catalog_accounts();
                        store.changed(cx);
                    });
                })
                .detach();
            }
            ConfigSinkEffect::UpdateLabel {
                remote,
                backend,
                label,
            } => {
                let work_remote = remote.clone();
                let work = cx.background_spawn(async move {
                    let meta = crate::infra::app_owned_meta::RemoteMeta { backend, label };
                    crate::infra::app_owned_meta::upsert_remote_meta(
                        &directory,
                        &work_remote,
                        meta,
                    )
                    .map_err(|err| match err.kind() {
                        std::io::ErrorKind::InvalidInput => ConfigSinkFailure::InvalidDraft,
                        std::io::ErrorKind::PermissionDenied => ConfigSinkFailure::PermissionDenied,
                        _ => ConfigSinkFailure::WriteFailed,
                    })?;
                    Ok::<_, ConfigSinkFailure>(crate::infra::app_owned_meta::load_remotes_meta(
                        &directory,
                    ))
                });
                cx.spawn(async move |this, cx| {
                    let result = work.await;
                    let _ = this.update(cx, |store, cx| {
                        let finish_result = match result {
                            Ok(meta) => {
                                let _ =
                                    store.apply_command_global(Command::AppOwnedMetaLoaded(meta));
                                Ok(())
                            }
                            Err(failure) => Err(failure),
                        };
                        let command = Command::ConfigResult {
                            owner,
                            command:
                                crate::models::backend_config_model::ConfigCommand::SinkFinished {
                                    remote,
                                    result: finish_result,
                                },
                        };
                        let effects = store.apply_store_command(command);
                        store.run_effects(effects, cx);
                        store.changed(cx);
                    });
                })
                .detach();
            }
            ConfigSinkEffect::AuthorizeQuickOAuth {
                provider,
                remote,
                scope,
                label,
                client_id,
                client_secret,
                reauth,
            } => {
                if let Some(prev) = self.quick_oauth_cancel.take() {
                    prev.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
                self.quick_oauth_cancel = Some(cancel.clone());
                let task_cancel = cancel.clone();
                let backend =
                    crate::models::backend_config_model::oauth_backend_for_provider(provider)
                        .to_owned();
                let scope = scope.or_else(|| {
                    crate::models::backend_config_model::oauth_scope_for_provider(provider)
                        .map(str::to_owned)
                });
                let reauth_target = if reauth { remote.clone() } else { None };
                let work = cx.background_spawn(async move {
                    let sink = crate::infra::app_owned_config::ConfigSink::new(
                        directory,
                        olyvo_rclone::RcloneClient::new(),
                    );
                    let request = crate::infra::app_owned_config::QuickOAuthWriteRequest {
                        backend,
                        remote,
                        scope,
                        label,
                        client_id,
                        client_secret,
                        reauth,
                    };
                    sink.authorize_and_probe_oauth(&request, &task_cancel)
                        .map(|(resolved_remote, _)| resolved_remote)
                        .map_err(ConfigSinkFailure::from)
                });
                cx.spawn(async move |this, cx| {
                    let result = work.await;
                    let _ = this.update(cx, |store, cx| {
                        let is_current = store
                            .quick_oauth_cancel
                            .as_ref()
                            .is_some_and(|current| Arc::ptr_eq(current, &cancel));
                        if !is_current {
                            return;
                        }
                        store.quick_oauth_cancel = None;
                        let verified_remote = result.as_ref().ok().cloned();
                        if let Some(name) = &verified_remote {
                            store.invalidate_listing_cache_remote(name);
                        }
                        let command = Command::ConfigResult {
                            owner,
                            command:
                                crate::models::backend_config_model::ConfigCommand::QuickOAuthFinished {
                                    provider,
                                    result,
                                },
                        };
                        let effects = store.apply_store_command(command);
                        store.run_effects(effects, cx);
                        let owner_idx = store.tab_index_by_id(owner).unwrap_or(store.active_tab);
                        let refresh = store.apply_command_in_tab(
                            owner_idx,
                            crate::session::Command::Config(
                                crate::models::backend_config_model::ConfigCommand::RefreshManagedRemotes,
                            ),
                        );
                        store.run_effects(refresh, cx);
                        if let Some(verified_remote) = verified_remote {
                            let app_remote = format!("app/{verified_remote}");
                            let effects = store.apply_command_global(
                                crate::session::Command::AppOwnedVerified(verified_remote),
                            );
                            store.run_effects(effects, cx);
                            let quota_effects = store.apply_command_global(
                                crate::session::Command::RefreshRemoteQuota(app_remote),
                            );
                            store.run_effects(quota_effects, cx);
                            store.update_catalog_accounts();
                        } else if let Some(target) = reauth_target {
                            let effects = store.apply_command_global(
                                crate::session::Command::AppOwnedProbeFailed(target),
                            );
                            store.run_effects(effects, cx);
                        }
                        store.changed(cx);
                    });
                })
                .detach();
            }
            ConfigSinkEffect::CancelQuickOAuth => {}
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
                        let effects = store.apply_event_global(Event::QuotaFinished {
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
                        let effects = store.apply_event_global(Event::RemoteReachabilityFinished {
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
        let started = self.apply_command_global(Command::Accounts(AccountsCommand::ProbeStarted {
            remote: remote.clone(),
        }));
        self.run_effects(started, cx);
        let accounts = self.accounts.clone();
        let work = cx.background_spawn(async move { accounts.probe_live(&remote, &account_id) });
        cx.spawn(async move |this, cx| {
            let outcome = work.await;
            let _ = this.update(cx, |store, cx| {
                let command = crate::services::onboarding_service::probe_command(outcome);
                let effects = store.apply_command_global(Command::Accounts(command));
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
        effect: crate::models::setup_model::SetupEffect,
        cx: &mut Context<Self>,
    ) {
        use crate::models::setup_model::{ProbeFailure, SetupCommand, SetupEffect};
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
                        let effects = self.apply_store_command(Command::SetupResult {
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
                        let effects =
                            store.apply_store_command(Command::SetupResult { owner, command });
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
        let Some(request) = self.state().pending_search() else {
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
        let effects = self.apply_command_global(Command::BeginSearch { request });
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
        for tab in &mut self.tabs {
            for remote in &remotes {
                let _ = tab.state.seed_account_shell(remote);
            }
        }
        let effects = self.apply_event_global(Event::ProbeFinished {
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

    pub(crate) fn cached_directory(
        &self,
        path: &olyvo_domain::CloudPath,
    ) -> Option<Vec<CloudEntry>> {
        self.listing_cache.peek(path, std::time::Instant::now())
    }

    pub(crate) fn listing_cache_stats(&self) -> (usize, usize) {
        self.listing_cache.stats()
    }

    pub(crate) fn invalidate_listing_cache_path(&mut self, path: &olyvo_domain::CloudPath) {
        self.listing_cache.invalidate_path(path);
    }

    pub(crate) fn invalidate_listing_cache_remote(&mut self, remote_key: &str) {
        self.listing_cache.invalidate_remote(remote_key);
    }

    /// One idle reclaim pass over the state this store owns: listings whose TTL
    /// ran out, and the catalog reader's SQLite page cache.
    ///
    /// Runs when the last window closed and the main thread is idle. Nothing is
    /// logged: this is memory hygiene, not an event the user asked for. Returns
    /// the directory the focused pane was showing, so the caller can keep that
    /// directory's thumbnails and drop the rest.
    pub(crate) fn reclaim_idle_memory(
        &mut self,
        now: std::time::Instant,
    ) -> Option<olyvo_domain::CloudPath> {
        self.listing_cache.prune_expired(now);
        self.catalog.shrink_memory();
        let state = self.state();
        state.pane(state.active_pane()).location().cloned()
    }

    fn finish_listing_prefill(
        &mut self,
        owner: crate::session::TabId,
        request: crate::session::RequestId,
        entries: Vec<CloudEntry>,
        source: crate::session::PrefillSource,
        cx: &mut Context<Self>,
    ) {
        let Some(tab_idx) = self.tab_index_by_id(owner) else {
            return;
        };
        let _ = self.apply_event_in_tab(
            tab_idx,
            Event::DirectoryPrefilled {
                request,
                entries,
                source,
            },
        );
        self.changed(cx);
    }

    fn finish_listing(
        &mut self,
        owner: crate::session::TabId,
        request: crate::session::RequestId,
        path: olyvo_domain::CloudPath,
        result: Result<Vec<CloudEntry>, ListError>,
        cx: &mut Context<Self>,
    ) {
        if let Ok(entries) = &result {
            // G5 #2: hand the listing to the index worker before the rows are
            // moved into the cache.
            self.dispatch_browse_upsert(&path, entries);
            self.listing_cache
                .insert(path, entries.clone(), std::time::Instant::now());
        } else {
            self.listing_cache.invalidate_path(&path);
        }
        let Some(tab_idx) = self.tab_index_by_id(owner) else {
            return;
        };
        let effects = self.apply_event_in_tab(tab_idx, Event::ListingFinished { request, result });
        self.update_catalog_accounts();
        self.run_effects(effects, cx);
        self.changed(cx);
    }

    /// G5 #2: keeps the local index fresh for the directory the user is
    /// actually looking at.
    ///
    /// The listing that just painted the pane is handed to the catalog worker
    /// as a dropped command — browsing never waits for SQLite — and only when
    /// both opt-ins are on and no full scan is running for this account. The
    /// worker re-checks the switches against the database before writing, so a
    /// stale snapshot can only cause a skipped write, never an unwanted one.
    fn dispatch_browse_upsert(&self, path: &olyvo_domain::CloudPath, entries: &[CloudEntry]) {
        if !self.state().accepts_browse_upsert(path.remote()) {
            return;
        }
        self.catalog.upsert_directory(
            path.remote().to_owned(),
            path.relative_path().to_owned(),
            entries.to_vec(),
            now_unix_secs_signed(),
        );
    }
}

/// Map rollback state to UI availability. Only an actually restorable
/// snapshot enables rollback; an `Unavailable` state yields a fixed,
/// secret-free reason token that the UI can show.
fn rollback_availability(
    state: crate::infra::app_owned_config::RollbackState,
) -> (bool, Option<&'static str>) {
    use crate::infra::app_owned_config::RollbackState;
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
        let sink = crate::infra::app_owned_config::ConfigSink::new(dir, RcloneClient::new());
        match sink.list_directory(&path.in_app_config()) {
            Ok(_) => (true, false),
            Err(err) => (
                false,
                matches!(
                    err,
                    crate::infra::app_owned_config::ConfigSinkError::RcloneMissing
                ),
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

/// Fixed status vocabulary for the redacted diagnostics export.
///
/// Only these literals can reach the export; the connection state never carries
/// a provider, path or account string.
pub(crate) fn connection_status_token(connection: &Connection) -> &'static str {
    match connection {
        Connection::Probing => "正在检测 rclone",
        Connection::Ready => "已连接",
        Connection::MissingRclone => "未检测到 rclone",
        Connection::Broken(_) => "rclone 不可用",
        Connection::NoRemotes => "尚未配置云盘",
    }
}

pub(crate) fn connection_label(connection: &Connection, cx: &App) -> (SharedString, Hsla) {
    let theme = cx.theme();
    let color = match connection {
        Connection::Probing | Connection::NoRemotes => theme.warning,
        Connection::Ready => theme.success,
        Connection::MissingRclone | Connection::Broken(_) => theme.danger,
    };
    (
        SharedString::from(connection_status_token(connection)),
        color,
    )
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
        use crate::infra::app_owned_config::RollbackState;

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

    #[test]
    fn multi_tab_lifecycle_caps_at_max_preserves_last_tab_and_isolates_owner_lists() {
        use crate::session::Route;
        let prefs = crate::infra::settings::UiPrefs {
            tabs: vec![
                crate::infra::settings::TabSnapshot::from_route(Route::Browse),
                crate::infra::settings::TabSnapshot::from_route(Route::Transfers),
            ],
            active_tab: 1,
            ..Default::default()
        };
        let mut store = super::SessionStore::from_prefs(&prefs);
        assert_eq!(store.tabs().len(), 2);
        assert_eq!(store.active_tab_index(), 1);
        assert_eq!(store.state().route(), Route::Transfers);

        // Selecting a tab updates active state.
        let first_id = store.tabs()[0].id();
        store.apply_store_command(crate::session::Command::SelectTab { id: first_id });
        assert_eq!(store.active_tab_index(), 0);
        assert_eq!(store.state().route(), Route::Browse);

        // Open new tabs up to MAX_TABS.
        let docs = olyvo_domain::CloudPath::parse("drive:docs").expect("path");
        for _ in 0..10 {
            store.apply_store_command(crate::session::Command::NewTabAt(docs.clone()));
        }
        assert_eq!(store.tabs().len(), crate::session::MAX_TABS);

        // Closing down to 1 tab never removes the last remaining tab.
        while store.tabs().len() > 1 {
            let id = store.tabs()[0].id();
            store.apply_store_command(crate::session::Command::CloseTab { id });
        }
        assert_eq!(store.tabs().len(), 1);
        let remaining = store.tabs()[0].id();
        store.apply_store_command(crate::session::Command::CloseTab { id: remaining });
        assert_eq!(store.tabs().len(), 1);

        // Opening another tab gives independent listing ownership.
        let pics = olyvo_domain::CloudPath::parse("drive:pics").expect("path");
        let effects = store.apply_store_command(crate::session::Command::NewTabAt(pics));
        assert_eq!(store.tabs().len(), 2);
        assert_eq!(store.active_tab_index(), 1);
        let crate::session::Effect::List { owner, request, .. } = effects[0].clone() else {
            panic!("NewTabAt must emit List");
        };
        assert_eq!(owner, store.tabs()[1].id());
        let owner_idx = store.tab_index_by_id(owner).expect("owner tab");
        store.apply_event_in_tab(
            owner_idx,
            crate::session::Event::ListingFinished {
                request,
                result: Ok(vec![olyvo_domain::CloudEntry {
                    name: "photo.jpg".into(),
                    is_dir: false,
                    bytes: Some(128),
                    mime_type: None,
                    modified_at: None,
                }]),
            },
        );
        assert_eq!(
            store.tabs()[1]
                .state()
                .pane(crate::session::PaneId::Primary)
                .visible_names(),
            vec!["photo.jpg".to_owned()]
        );
        assert!(
            store.tabs()[0]
                .state()
                .pane(crate::session::PaneId::Primary)
                .visible_names()
                .is_empty()
        );
    }

    #[test]
    fn copy_clipboard_captures_selection_and_resolves_cross_tab_paste_target() {
        use crate::session::{ClickModifiers, Command, PaneId, Route};

        let mut store = super::SessionStore::new(Route::Browse);
        let src_dir = olyvo_domain::CloudPath::parse("drive_a:photos").expect("src");
        let effects = store.apply_store_command(Command::Navigate {
            pane: PaneId::Primary,
            path: src_dir.clone(),
        });
        let crate::session::Effect::List { request, .. } = effects[0].clone() else {
            panic!("list expected");
        };
        store.apply_event_in_tab(
            0,
            crate::session::Event::ListingFinished {
                request,
                result: Ok(vec![olyvo_domain::CloudEntry {
                    name: "img.jpg".into(),
                    is_dir: false,
                    bytes: Some(512),
                    mime_type: None,
                    modified_at: None,
                }]),
            },
        );
        store.apply_store_command(Command::ClickRow {
            pane: PaneId::Primary,
            row: 0,
            modifiers: ClickModifiers {
                command: false,
                shift: false,
            },
        });

        assert!(store.copy_active_selection());
        let dst_dir = olyvo_domain::CloudPath::parse("onedrive_b:archive").expect("dst");
        store.apply_store_command(Command::NewTabAt(dst_dir.clone()));

        let (clip, target) = store
            .paste_target_for_pane(PaneId::Primary)
            .expect("paste target available in destination tab");
        assert_eq!(clip.source, src_dir);
        assert_eq!(clip.items.len(), 1);
        assert_eq!(clip.items[0].name, "img.jpg");
        assert_eq!(target, dst_dir);
    }
}
