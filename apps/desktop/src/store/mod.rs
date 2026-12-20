//! GPUI wrapper around the pure session state. It owns the effect runner:
//! every command goes through the reducer, and the resulting probe/listing
//! requests run on the background executor with their request id attached, so
//! a late result for a superseded navigation is dropped by the reducer.
//!
//! The local index lives behind [`CatalogService`]: this store sends index
//! commands, drains service events on the UI timer and applies them as session
//! events. A search is sent only after the 150 ms debounce, and a new query
//! cancels the in-flight [`CancelToken`] before it starts another one.

use crate::infra::settings::AutoIndexRefreshInterval;
use crate::models::index_model::IndexMaintenanceReport;
use crate::models::search_model::SearchRequestId;
use crate::services::catalog::CatalogService;
use crate::session::{
    ActiveSheet, Command, Effect, Event, PaneId, PaneLayout, Route, SessionState, TabState,
    WorkspaceView,
};
use gpui_kit::{Context, EventEmitter, Task};
use olyvo_catalog::CancelToken;
use olyvo_domain::CloudEntry;
use std::{collections::BTreeMap, sync::Arc};

mod auto_index;
mod config;
pub(crate) mod diff;
mod listing;
pub(crate) mod probes;
mod transfer;

pub(crate) use probes::{connection_label, connection_status_token};

/// Emitted after every state change so views can repaint and the window can
/// persist the current route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StoreEvent {
    Changed,
    HealthCheckFinished(probes::HealthCheckSummary),
    CatalogMaintenanceFinished(IndexMaintenanceReport),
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
    auto_index_refresh: AutoIndexRefreshInterval,
    auto_index_generation: u64,
    auto_index_task: Option<Task<()>>,
    auto_index_transfer_busy: bool,
    auto_index_retry_at: Option<i64>,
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
    /// UI-only palette open request carrying a structured query.
    search_request: Option<String>,
    rename_request: Option<(String, Option<String>)>,
    export_request: Option<(
        Vec<olyvo_domain::ExportRow>,
        olyvo_domain::ExportFormat,
        bool,
    )>,
    /// Duplicate-candidate report the shell must save through its private
    /// export path. Set by `Command::ExportDuplicateReport`.
    duplicate_report_request: Option<(
        Vec<olyvo_domain::DuplicateExportRow>,
        olyvo_domain::ExportFormat,
    )>,
    /// Explicit compare pair routed from a duplicate group. Set by
    /// `Command::OpenFileCompare`, drained by the shell, which then mounts the
    /// card instead of reading the two-pane selection.
    file_compare_request: Option<crate::session::FileComparePair>,
    /// Prevents overlapping all-account inspections and their Toast summaries.
    health_check_running: bool,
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
            auto_index_refresh: prefs.auto_index_refresh,
            auto_index_generation: 0,
            auto_index_task: None,
            auto_index_transfer_busy: false,
            auto_index_retry_at: None,
            quick_oauth_cancel: None,
            listing_cache: crate::infra::listing_cache::DirListingCache::default(),
            clipboard: None,
            preview_request: None,
            search_request: None,
            rename_request: None,
            export_request: None,
            duplicate_report_request: None,
            file_compare_request: None,
            health_check_running: false,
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
            auto_index_refresh: prefs.auto_index_refresh,
            auto_index_generation: 0,
            auto_index_task: None,
            auto_index_transfer_busy: false,
            auto_index_retry_at: None,
            quick_oauth_cancel: None,
            listing_cache: crate::infra::listing_cache::DirListingCache::default(),
            clipboard: None,
            preview_request: None,
            search_request: None,
            rename_request: None,
            export_request: None,
            duplicate_report_request: None,
            file_compare_request: None,
            health_check_running: false,
        }
    }

    fn configure_tab_from_prefs(tab: &mut TabState, prefs: &crate::infra::settings::UiPrefs) {
        tab.state.set_sidebar_collapsed(prefs.sidebar_collapsed);
        let _ = tab.apply(Command::SetSidebarWidth(prefs.sidebar_width));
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

    pub(crate) fn take_search_request(&mut self) -> Option<String> {
        self.search_request.take()
    }

    pub(crate) fn take_rename_request(&mut self) -> Option<(String, Option<String>)> {
        self.rename_request.take()
    }

    pub(crate) fn take_export_request(
        &mut self,
    ) -> Option<(
        Vec<olyvo_domain::ExportRow>,
        olyvo_domain::ExportFormat,
        bool,
    )> {
        self.export_request.take()
    }

    pub(crate) fn take_duplicate_report_request(
        &mut self,
    ) -> Option<(
        Vec<olyvo_domain::DuplicateExportRow>,
        olyvo_domain::ExportFormat,
    )> {
        self.duplicate_report_request.take()
    }

    pub(crate) fn take_file_compare_request(&mut self) -> Option<crate::session::FileComparePair> {
        self.file_compare_request.take()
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

    pub(crate) fn health_check_running(&self) -> bool {
        self.health_check_running
    }

    pub(crate) fn is_index_scanning(&self) -> bool {
        self.catalog.is_scanning()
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

    fn open_tab_from_snapshot(
        &mut self,
        snapshot: crate::infra::settings::TabSnapshot,
    ) -> Vec<Effect> {
        let id = crate::session::TabId(self.next_tab_id);
        self.next_tab_id = self.next_tab_id.saturating_add(1);
        let source_state = self.state().clone();
        let mut tab = TabState::with_id(id, snapshot.route);
        tab.state.sync_shared_from(&source_state);
        let pane_sort = source_state.active().sort();
        let show_hidden = source_state.active().show_hidden();
        let layout = source_state.pane_layout();
        let _ = tab.apply(Command::SetPaneLayout(layout));
        let _ = tab.apply(Command::SetDefaultSort(pane_sort));
        let _ = tab.apply(Command::SetShowHidden(show_hidden));

        let effects = apply_snapshot_location(&mut tab, &snapshot, layout);
        self.tabs.push(tab);
        self.active_tab = self.tabs.len() - 1;
        self.sync_shared_from_index(self.active_tab);
        effects
    }

    /// Replaces the open tab set with a saved workspace preset. Only an
    /// explicit user click reaches this path; `MAX_TABS` and the active index
    /// are enforced again here so a hand-edited preset cannot widen them.
    pub(crate) fn restore_workspace(
        &mut self,
        pane_layout: PaneLayout,
        snapshots: &[crate::infra::settings::TabSnapshot],
        active_index: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(effects) = self.apply_workspace_restore(pane_layout, snapshots, active_index)
        else {
            return;
        };
        self.run_effects(effects, cx);
        self.changed(cx);
    }

    /// Pure half of [`Self::restore_workspace`]: rebuilds the tabs and returns
    /// the listing effects, so the restored shape is unit-tested without a
    /// window. `None` means the preset had nothing restorable.
    pub(crate) fn apply_workspace_restore(
        &mut self,
        pane_layout: PaneLayout,
        snapshots: &[crate::infra::settings::TabSnapshot],
        active_index: usize,
    ) -> Option<Vec<Effect>> {
        let shared = self.state().clone();
        let sort = shared.active().sort();
        let show_hidden = shared.active().show_hidden();
        let mut rebuilt = Vec::with_capacity(snapshots.len().min(crate::session::MAX_TABS));
        let mut effects = Vec::new();
        for snapshot in snapshots.iter().take(crate::session::MAX_TABS) {
            let id = crate::session::TabId(self.next_tab_id);
            self.next_tab_id = self.next_tab_id.saturating_add(1);
            let mut tab = TabState::with_id(id, snapshot.route);
            tab.state.sync_shared_from(&shared);
            let _ = tab.apply(Command::SetPaneLayout(pane_layout));
            let _ = tab.apply(Command::SetDefaultSort(sort));
            let _ = tab.apply(Command::SetShowHidden(show_hidden));
            effects.extend(apply_snapshot_location(&mut tab, snapshot, pane_layout));
            rebuilt.push(tab);
        }
        if rebuilt.is_empty() {
            return None;
        }
        self.tabs = rebuilt;
        self.active_tab = active_index.min(self.tabs.len() - 1);
        self.last_remote = self
            .state()
            .pane(PaneId::Primary)
            .location()
            .map(|path| path.remote().to_owned());
        Some(effects)
    }

    fn remember_closed_tabs(&mut self, snapshots: &[crate::infra::settings::TabSnapshot]) {
        for tab in &mut self.tabs {
            tab.state.push_closed_tabs(snapshots);
        }
    }

    pub(crate) fn apply_store_command(&mut self, command: Command) -> Vec<Effect> {
        match command {
            Command::ExportListing { rows, format, save } => {
                self.export_request = Some((rows, format, save));
                Vec::new()
            }
            Command::ExportDuplicateReport { rows, format } => {
                self.duplicate_report_request = Some((rows, format));
                Vec::new()
            }
            Command::OpenFileCompare { pair } => {
                self.file_compare_request = Some(pair);
                self.apply_command_in_tab(
                    self.active_tab,
                    Command::OpenSheet(ActiveSheet::FileCompare),
                )
            }
            Command::RenameRemoteLabel { raw_name, backend } => {
                self.rename_request = Some((raw_name, backend));
                self.apply_command_global(Command::SetWorkspaceView(WorkspaceView::AddCloud))
            }
            Command::OpenSearchWithQuery(query) => {
                self.search_request = Some(query.clone());
                let mut effects = self.apply_command_global(Command::SetSearchQuery(query));
                effects.extend(
                    self.apply_command_global(Command::OpenSheet(ActiveSheet::CommandSearch)),
                );
                effects
            }
            Command::NewTab => self.open_new_tab(None),
            Command::NewTabAt(path) => self.open_new_tab(Some(path)),
            Command::CloseTab { id } => {
                if self.tabs.len() > 1
                    && let Some(idx) = self.tab_index_by_id(id)
                {
                    let snapshot = self.tabs.remove(idx).state.tab_snapshot();
                    self.remember_closed_tabs(std::slice::from_ref(&snapshot));
                    if idx < self.active_tab {
                        self.active_tab -= 1;
                    } else if self.active_tab >= self.tabs.len() {
                        self.active_tab = self.tabs.len() - 1;
                    }
                }
                Vec::new()
            }
            Command::DuplicateTab { id } => {
                if self.tabs.len() >= crate::session::MAX_TABS {
                    return Vec::new();
                }
                let snapshot = self
                    .tabs
                    .iter()
                    .find(|tab| tab.id() == id)
                    .map(|tab| tab.state.tab_snapshot());
                let Some(snapshot) = snapshot else {
                    return Vec::new();
                };
                self.open_tab_from_snapshot(snapshot)
            }
            Command::CloseOtherTabs { id } => {
                let Some(idx) = self.tab_index_by_id(id) else {
                    return Vec::new();
                };
                if self.tabs.len() == 1 {
                    return Vec::new();
                }
                let snapshots: Vec<_> = self
                    .tabs
                    .iter()
                    .enumerate()
                    .filter(|(tab_idx, _)| *tab_idx != idx)
                    .map(|(_, tab)| tab.state.tab_snapshot())
                    .collect();
                self.tabs.retain(|tab| tab.id() == id);
                self.active_tab = 0;
                self.remember_closed_tabs(&snapshots);
                Vec::new()
            }
            Command::CloseTabsToRight { id } => {
                let Some(idx) = self.tab_index_by_id(id) else {
                    return Vec::new();
                };
                if idx + 1 == self.tabs.len() {
                    return Vec::new();
                }
                let snapshots: Vec<_> = self.tabs[idx + 1..]
                    .iter()
                    .map(|tab| tab.state.tab_snapshot())
                    .collect();
                self.tabs.truncate(idx + 1);
                self.active_tab = idx;
                self.remember_closed_tabs(&snapshots);
                Vec::new()
            }
            Command::ReopenClosedTab => {
                if self.tabs.len() >= crate::session::MAX_TABS
                    || self.state().closed_tabs().is_empty()
                {
                    return Vec::new();
                }
                let Some(snapshot) = self.tabs[self.active_tab].state.pop_closed_tab() else {
                    return Vec::new();
                };
                self.open_tab_from_snapshot(snapshot)
            }
            Command::SelectTab { id } => {
                if let Some(idx) = self.tab_index_by_id(id) {
                    self.active_tab = idx;
                }
                Vec::new()
            }
            Command::MoveTab { id, to } => {
                let Some(from) = self.tab_index_by_id(id) else {
                    return Vec::new();
                };
                let to = to.min(self.tabs.len().saturating_sub(1));
                if from != to {
                    let active_id = self.active_tab_id();
                    let tab = self.tabs.remove(from);
                    self.tabs.insert(to, tab);
                    self.active_tab = self
                        .tabs
                        .iter()
                        .position(|tab| tab.id() == active_id)
                        .unwrap_or(to.min(self.tabs.len().saturating_sub(1)));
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

    fn run_effects(&mut self, effects: Vec<Effect>, cx: &mut Context<Self>) {
        for effect in effects {
            match effect {
                Effect::Probe { request } => self.run_probe(request, cx),
                Effect::List {
                    owner,
                    request,
                    path,
                    scope,
                    allow_cache,
                } => self.run_listing_effect(owner, request, path, scope, allow_cache, cx),
                Effect::Search { request, query } => self.run_search_effect(request, query),
                Effect::CancelSearch { request } => self.cancel_search(request),
                Effect::Recent { request } => self.run_recent_effect(request),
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
                Effect::HealthCheckAll => self.run_health_check(cx),
            }
        }
    }

    fn changed(&self, cx: &mut Context<Self>) {
        cx.notify();
        cx.emit(StoreEvent::Changed);
    }
}

fn should_auto_open_initial_remote(
    view: WorkspaceView,
    already_opened: bool,
    has_location: bool,
) -> bool {
    view == WorkspaceView::Browse && !already_opened && !has_location
}

/// Navigates a freshly built tab to the folders its snapshot remembers and
/// returns the listing effects.
///
/// The right pane is only navigated in [`PaneLayout::TwoPane`], because that is
/// the only layout where a second folder is visible; the path stays in the
/// snapshot otherwise rather than spawning an unseen listing. Keyboard focus
/// returns to the primary pane, so a restored two-pane preset behaves exactly
/// like the single-pane restore it extends.
fn apply_snapshot_location(
    tab: &mut TabState,
    snapshot: &crate::infra::settings::TabSnapshot,
    pane_layout: PaneLayout,
) -> Vec<Effect> {
    if snapshot.route != Route::Browse {
        return Vec::new();
    }
    let parse = |raw: Option<&str>| raw.and_then(|raw| olyvo_domain::CloudPath::parse(raw).ok());
    let mut effects = Vec::new();
    if let Some(path) = parse(snapshot.browse_path.as_deref()) {
        effects.extend(tab.apply(Command::Navigate {
            pane: PaneId::Primary,
            path,
        }));
    }
    if pane_layout == PaneLayout::TwoPane
        && let Some(path) = parse(snapshot.secondary_browse_path.as_deref())
    {
        effects.extend(tab.apply(Command::Navigate {
            pane: PaneId::Secondary,
            path,
        }));
        let _ = tab.apply(Command::SetActivePane(PaneId::Primary));
    }
    effects
}

#[cfg(test)]
mod tests {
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
    fn workspace_restore_rebuilds_dual_pane_and_multi_tab_within_the_cap() {
        use crate::infra::settings::TabSnapshot;
        use crate::session::{PaneId, PaneLayout, Route};

        let prefs = crate::infra::settings::UiPrefs {
            tabs: vec![TabSnapshot::from_route(Route::Home)],
            ..Default::default()
        };
        let mut store = super::SessionStore::from_prefs(&prefs);
        assert_eq!(store.tabs().len(), 1);
        assert_eq!(store.state().pane_layout(), PaneLayout::Single);

        // Two Browse tabs plus a Transfers tab, dual pane, second tab active.
        let design = olyvo_domain::CloudPath::parse("app/onedrive:工作/设计").expect("path");
        let logs = olyvo_domain::CloudPath::parse("app/s3:logs").expect("path");
        let snapshots = vec![
            TabSnapshot::from_browse(&design),
            TabSnapshot::from_browse(&logs),
            TabSnapshot::from_route(Route::Transfers),
        ];
        let effects = store
            .apply_workspace_restore(PaneLayout::TwoPane, &snapshots, 1)
            .expect("restorable preset");

        // One live listing per Browse tab, each owned by its own tab.
        assert_eq!(effects.len(), 2);
        for (effect, expected) in effects.iter().zip([&design, &logs]) {
            let crate::session::Effect::List {
                owner,
                request,
                path,
                ..
            } = effect.clone()
            else {
                panic!("a restored Browse tab must request its listing");
            };
            assert_eq!(&path, expected);
            let owner_idx = store.tab_index_by_id(owner).expect("owner tab");
            assert_eq!(
                store.tabs()[owner_idx]
                    .state()
                    .pane(PaneId::Primary)
                    .location(),
                Some(expected)
            );
            assert!(request.sequence > 0);
        }

        assert_eq!(store.tabs().len(), 3);
        assert_eq!(store.active_tab_index(), 1);
        assert_eq!(store.state().pane_layout(), PaneLayout::TwoPane);
        assert_eq!(store.state().route(), Route::Browse);
        assert_eq!(
            store
                .state()
                .pane(PaneId::Primary)
                .location()
                .map(ToString::to_string),
            Some(logs.to_string())
        );
        assert_eq!(store.tabs()[2].state().route(), Route::Transfers);

        // A preset with more tabs than the shell allows is truncated, and a
        // single-tab preset leaves exactly one tab behind.
        let many = vec![TabSnapshot::from_browse(&design); crate::session::MAX_TABS + 3];
        let effects = store
            .apply_workspace_restore(PaneLayout::Single, &many, 99)
            .expect("restorable preset");
        assert_eq!(store.tabs().len(), crate::session::MAX_TABS);
        assert_eq!(store.active_tab_index(), crate::session::MAX_TABS - 1);
        assert_eq!(effects.len(), crate::session::MAX_TABS);
        assert_eq!(store.state().pane_layout(), PaneLayout::Single);

        assert!(
            store
                .apply_workspace_restore(PaneLayout::Single, &[], 0)
                .is_none()
        );
        assert_eq!(
            store.tabs().len(),
            crate::session::MAX_TABS,
            "an empty preset changes nothing"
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
