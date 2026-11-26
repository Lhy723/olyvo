//! `SessionState` reducer: `apply(Command)` and `apply_event(Event)`.

use super::*;

use crate::infra::app_owned_meta::RemoteMeta;
use crate::infra::settings::BrowseViewMode;
use crate::models::accounts_model::{AccountProvider, AccountsCommand, AccountsState};
use crate::models::backend_config_model::ConfigPageState;
use crate::models::index_model::{
    IndexAction, IndexFailure, IndexPhase, IndexScan, IndexSnapshot, ScanOutcome, index_phase,
};
use crate::models::recent_model::{RECENT_UI_LIMIT, group_recent_files};
use crate::models::search_model::{SearchNotice, SearchRequestId, SearchStatus, hit_parent_path};
use crate::models::setup_model::{RcloneState, SetupCommand, SetupState};
use olyvo_catalog::SearchHit;
use olyvo_domain::{CloudPath, CopyPreviewItem};
use std::collections::{BTreeMap, BTreeSet};

impl SessionState {
    pub fn new(route: Route) -> Self {
        let (workspace_view, active_sheet) = route.to_arc_state();
        Self {
            route,
            workspace_view,
            active_sheet,
            sidebar_collapsed: false,
            folder_filter_open: false,
            pane_split_ratio: 0.5,
            pane_layout: PaneLayout::Single,
            active_pane: PaneId::Primary,
            panes: [
                PaneState::new("请选择云盘开始浏览"),
                PaneState::new("选择目标位置"),
            ],
            connection: Connection::Probing,
            remotes: Vec::new(),
            rclone_version: None,
            probe_request: None,
            next_request: 0,
            inspector_open: false,
            dock_expanded: false,
            transfer_snapshot: TransferSnapshot::default(),
            interrupted_dismissed: false,
            index: IndexSnapshot::default(),
            index_failure: None,
            scanning: None,
            last_scan: None,
            search: SearchState::default(),
            next_search: 0,
            recent: RecentState::default(),
            next_recent: 0,
            pending_reveal: None,
            accounts: AccountsState::default(),
            setup: SetupState::default(),
            config: ConfigPageState::default(),
            app_owned_remotes: BTreeSet::new(),
            verified_app_owned: BTreeSet::new(),
            failed_app_owned: BTreeSet::new(),
            app_owned_meta: BTreeMap::new(),
            verified_imported: BTreeSet::new(),
            failed_imported: BTreeSet::new(),
            quotas: BTreeMap::new(),
            quota_generation: 0,
            browse_view_mode: BrowseViewMode::List,
        }
    }

    #[allow(dead_code)]
    pub fn remote_quota(&self, raw_name: &str) -> &RemoteQuotaState {
        self.quotas
            .get(raw_name)
            .unwrap_or(&RemoteQuotaState::Unprobed)
    }

    #[allow(dead_code)]
    pub fn quota_generation(&self) -> u64 {
        self.quota_generation
    }

    #[allow(dead_code)]
    pub fn has_unprobed_quotas(&self) -> bool {
        self.sidebar_remotes().iter().any(|r| {
            !matches!(r.source, RemoteSource::ManagedOAuth)
                && matches!(self.remote_quota(&r.raw_name), RemoteQuotaState::Unprobed)
        })
    }

    fn eligible_probe_targets(
        &self,
        only_raw: Option<&str>,
        only_unprobed_quota: bool,
    ) -> Vec<RemoteProbeTarget> {
        self.sidebar_remotes()
            .into_iter()
            .filter(|r| !matches!(r.source, RemoteSource::ManagedOAuth))
            .filter(|r| only_raw.is_none_or(|target| r.raw_name == target))
            .filter(|r| {
                !only_unprobed_quota
                    || matches!(self.remote_quota(&r.raw_name), RemoteQuotaState::Unprobed)
            })
            .map(|r| {
                let remote_name = r
                    .raw_name
                    .strip_prefix("app/")
                    .unwrap_or(&r.raw_name)
                    .to_owned();
                RemoteProbeTarget {
                    raw_name: r.raw_name,
                    remote_name,
                    is_app_owned: r.is_app_owned,
                }
            })
            .collect()
    }

    #[allow(dead_code)]
    pub fn workspace_view(&self) -> WorkspaceView {
        self.workspace_view
    }

    #[allow(dead_code)]
    pub fn active_sheet(&self) -> ActiveSheet {
        self.active_sheet
    }

    #[allow(dead_code)]
    pub fn sidebar_collapsed(&self) -> bool {
        self.sidebar_collapsed
    }

    pub fn set_sidebar_collapsed(&mut self, collapsed: bool) {
        self.sidebar_collapsed = collapsed;
    }

    #[allow(dead_code)]
    pub fn folder_filter_open(&self) -> bool {
        self.folder_filter_open
    }

    #[allow(dead_code)]
    pub fn pane_split_ratio(&self) -> f32 {
        self.pane_split_ratio
    }

    #[allow(dead_code)]
    pub fn app_owned_meta(&self) -> &BTreeMap<String, RemoteMeta> {
        &self.app_owned_meta
    }

    /// Synchronizes app-global connection, remote, quota, index, and sidebar
    /// state from another tab's [`SessionState`]. Used when creating a new tab
    /// or broadcasting global updates across open tabs.
    pub fn sync_shared_from(&mut self, other: &Self) {
        self.sidebar_collapsed = other.sidebar_collapsed;
        self.connection = other.connection.clone();
        self.remotes = other.remotes.clone();
        self.rclone_version = other.rclone_version.clone();
        self.transfer_snapshot = other.transfer_snapshot.clone();
        self.interrupted_dismissed = other.interrupted_dismissed;
        self.index = other.index.clone();
        self.index_failure = other.index_failure;
        self.scanning = other.scanning.clone();
        self.last_scan = other.last_scan.clone();
        self.recent = other.recent.clone();
        self.accounts = other.accounts.clone();
        self.setup = other.setup.clone();
        self.config = other.config.clone();
        self.app_owned_remotes = other.app_owned_remotes.clone();
        self.verified_app_owned = other.verified_app_owned.clone();
        self.failed_app_owned = other.failed_app_owned.clone();
        self.app_owned_meta = other.app_owned_meta.clone();
        self.verified_imported = other.verified_imported.clone();
        self.failed_imported = other.failed_imported.clone();
        self.quotas = other.quotas.clone();
        self.quota_generation = other.quota_generation;
        self.browse_view_mode = other.browse_view_mode;
    }

    pub fn remote_display_name(&self, raw_remote: &str) -> String {
        if let Some(name) = raw_remote.strip_prefix("app/") {
            return self
                .app_owned_meta
                .get(name)
                .and_then(|meta| meta.label.clone())
                .unwrap_or_else(|| name.to_owned());
        }
        raw_remote.to_owned()
    }

    pub fn set_app_owned_meta(&mut self, meta: BTreeMap<String, RemoteMeta>) {
        self.app_owned_meta = meta;
    }

    /// Every configured remote across OAuth, app-owned `rclone.conf`, and
    /// user-imported rclone remotes, with honest `ProbeStatus` (never
    /// `Connected` without a live probe or listing).
    pub fn sidebar_remotes(&self) -> Vec<SidebarRemote> {
        let mut items = Vec::new();
        let mut seen_default = BTreeSet::new();

        for account in &self.accounts.accounts {
            seen_default.insert(account.remote.as_str());
            let probe_status =
                if account.is_connected() || self.verified_imported.contains(&account.remote) {
                    ProbeStatus::Connected
                } else if account.needs_reauth
                    || matches!(
                        account.probe,
                        crate::models::accounts_model::ProbeStatus::Failed(_)
                            | crate::models::accounts_model::ProbeStatus::Missing
                    )
                    || self.failed_imported.contains(&account.remote)
                {
                    ProbeStatus::Failed
                } else {
                    ProbeStatus::Unprobed
                };
            items.push(SidebarRemote {
                raw_name: account.remote.clone(),
                display_name: account.display_name.clone(),
                backend: Some(account.provider.as_str().to_owned()),
                source: RemoteSource::ManagedOAuth,
                probe_status,
                is_app_owned: false,
            });
        }

        for name in &self.app_owned_remotes {
            let meta = self.app_owned_meta.get(name);
            let display_name = meta
                .and_then(|m| m.label.clone())
                .unwrap_or_else(|| name.clone());
            let backend = meta.map(|m| m.backend.clone());
            let probe_status = if self.verified_app_owned.contains(name) {
                ProbeStatus::Connected
            } else if self.failed_app_owned.contains(name) {
                ProbeStatus::Failed
            } else {
                ProbeStatus::Unprobed
            };
            items.push(SidebarRemote {
                raw_name: format!("app/{name}"),
                display_name,
                backend,
                source: RemoteSource::AppOwned,
                probe_status,
                is_app_owned: true,
            });
        }

        for remote in &self.remotes {
            if seen_default.contains(remote.as_str()) {
                continue;
            }
            let managed_provider = AccountProvider::ALL
                .into_iter()
                .find(|provider| remote.starts_with(provider.remote_prefix()));
            let (source, backend) = match managed_provider {
                Some(provider) => (
                    RemoteSource::ManagedOAuth,
                    Some(provider.as_str().to_owned()),
                ),
                None => (RemoteSource::Imported, None),
            };
            let probe_status = if self.verified_imported.contains(remote) {
                ProbeStatus::Connected
            } else if self.failed_imported.contains(remote) {
                ProbeStatus::Failed
            } else {
                ProbeStatus::Unprobed
            };
            items.push(SidebarRemote {
                raw_name: remote.clone(),
                display_name: remote.clone(),
                backend,
                source,
                probe_status,
                is_app_owned: false,
            });
        }

        items
    }

    pub fn configured_remote_count(&self) -> usize {
        self.sidebar_remotes().len()
    }

    /// True ONLY when 0 configured remotes exist across all 3 sources OR
    /// rclone is missing/broken.
    pub fn should_show_welcome(&self) -> bool {
        matches!(
            self.connection,
            Connection::MissingRclone | Connection::Broken(_)
        ) || self.configured_remote_count() == 0
    }

    /// Picks the initial remote to open lazily on startup: `preferred` if it
    /// matches a configured remote, otherwise the first configured remote.
    pub fn initial_remote_to_open(&self, preferred: Option<&str>) -> Option<String> {
        if self.should_show_welcome() {
            return None;
        }
        let remotes = self.sidebar_remotes();
        if let Some(pref) = preferred
            && let Some(found) = remotes
                .iter()
                .find(|r| r.raw_name == pref || r.display_name == pref)
        {
            return Some(found.raw_name.clone());
        }
        remotes.first().map(|r| r.raw_name.clone())
    }

    pub fn index_snapshot(&self) -> &IndexSnapshot {
        &self.index
    }

    /// Whether a successful live listing of one account's directory may be
    /// written back into the local index (G5 #2).
    ///
    /// Both opt-in switches must be on — a user who never enabled indexing (or
    /// only enabled it for other accounts) is never written to — and no full
    /// scan may be running for this account, because a browse write must not
    /// compete with the generation the scan is building.
    pub fn accepts_browse_upsert(&self, remote: &str) -> bool {
        if self
            .scanning
            .as_ref()
            .is_some_and(|scan| scan.remote == remote)
        {
            return false;
        }
        self.index.enabled
            && self.index.account(remote).is_some_and(|account| {
                account.enabled && account.status != olyvo_catalog::AccountStatus::Running
            })
    }

    pub fn index_phase(&self) -> IndexPhase {
        index_phase(&self.index, self.scanning.is_some())
    }

    pub fn scanning(&self) -> Option<&IndexScan> {
        self.scanning.as_ref()
    }

    pub fn last_scan(&self) -> Option<(&str, ScanOutcome)> {
        self.last_scan
            .as_ref()
            .map(|(remote, outcome)| (remote.as_str(), *outcome))
    }

    pub fn index_failure(&self) -> Option<(IndexAction, IndexFailure)> {
        self.index_failure
    }

    pub fn search(&self) -> &SearchState {
        &self.search
    }

    pub fn recent(&self) -> &RecentState {
        &self.recent
    }

    pub fn accounts(&self) -> &AccountsState {
        &self.accounts
    }

    pub fn set_reauth_identity(
        &mut self,
        identity: crate::models::accounts_contract::AccountIdentity,
    ) {
        self.accounts.set_reauth_identity(identity);
    }

    pub fn setup(&self) -> &SetupState {
        &self.setup
    }

    pub fn config(&self) -> &ConfigPageState {
        &self.config
    }

    /// All remotes the shell may show as present (default-probed plus
    /// live-verified app-owned). Never includes merely configured remotes.
    pub fn visible_remotes(&self) -> Vec<String> {
        let mut remotes = self.remotes.clone();
        remotes.extend(
            self.verified_app_owned
                .iter()
                .map(|name| format!("app/{name}")),
        );
        remotes.sort();
        remotes.dedup();
        remotes
    }

    /// Every configured remote name (`raw_name`) visible in the sidebar across
    /// managed OAuth, app-owned `rclone.conf` (including unprobed `app/*`),
    /// and imported rclone remotes, deduplicated in sidebar order.
    pub fn configured_remote_names(&self) -> Vec<String> {
        let mut seen = BTreeSet::new();
        let mut names = Vec::new();
        for remote in self.sidebar_remotes() {
            if seen.insert(remote.raw_name.clone()) {
                names.push(remote.raw_name);
            }
        }
        names
    }

    /// Registers remotes found in the app-owned config for listing scope only.
    pub fn set_app_owned_remotes(&mut self, remotes: Vec<String>) {
        self.app_owned_remotes = remotes.into_iter().collect();
        self.verified_app_owned
            .retain(|remote| self.app_owned_remotes.contains(remote));
        self.failed_app_owned
            .retain(|remote| self.app_owned_remotes.contains(remote));
        self.apply_probe_state();
    }

    /// Only call after a successful live probe of an app-owned remote.
    pub fn verify_app_owned_remote(&mut self, remote: String) {
        self.app_owned_remotes.insert(remote.clone());
        self.failed_app_owned.remove(&remote);
        self.verified_app_owned.insert(remote);
        // A successful live probe is evidence of connectivity even if a prior
        // failure left the shell at NoRemotes.
        if matches!(self.connection, Connection::Probing | Connection::NoRemotes) {
            self.connection = Connection::Ready;
        }
        self.apply_probe_state();
    }

    /// Drop connected evidence for one remote while keeping its listing scope,
    /// so a failed probe cannot leave a stale "connected" label and the remote
    /// remains browsable/retryable with the app-owned config.
    pub fn unverify_app_owned_remote_keep_scope(&mut self, remote: &str) {
        self.verified_app_owned.remove(remote);
        self.failed_app_owned.insert(remote.to_owned());
        self.apply_probe_state();
    }

    pub fn unverify_app_owned_remote(&mut self, remote: &str) {
        self.app_owned_remotes.remove(remote);
        self.verified_app_owned.remove(remote);
        self.failed_app_owned.remove(remote);
        self.app_owned_meta.remove(remote);
        self.apply_probe_state();
    }

    pub fn config_scope(&self, path: &CloudPath) -> ConfigScope {
        if path.is_app_owned() {
            ConfigScope::AppOwned
        } else {
            ConfigScope::Default
        }
    }

    /// Whether a query may be sent to the catalog. The index must exist and
    /// indexing must be on; a disabled index never answers a search.
    pub fn can_search(&self) -> bool {
        self.index.available && self.index.enabled
    }

    /// The request the store's debounce timer must fire, if any.
    pub fn pending_search(&self) -> Option<SearchRequestId> {
        (self.search.status == SearchStatus::Debouncing)
            .then_some(self.search.request)
            .flatten()
    }

    /// The two-pane destination folder offered by the copy dialog.
    pub fn copy_destination(&self) -> Option<&CloudPath> {
        if self.pane_layout != PaneLayout::TwoPane {
            return None;
        }
        self.pane(self.destination()).location()
    }

    pub fn route(&self) -> Route {
        self.route
    }

    pub fn pane_layout(&self) -> PaneLayout {
        self.pane_layout
    }

    pub fn active_pane(&self) -> PaneId {
        self.active_pane
    }

    pub fn pane(&self, pane: PaneId) -> &PaneState {
        &self.panes[pane.index()]
    }

    pub fn active(&self) -> &PaneState {
        self.pane(self.active_pane)
    }

    pub fn destination(&self) -> PaneId {
        self.active_pane.other()
    }

    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    pub fn remotes(&self) -> &[String] {
        &self.remotes
    }

    pub fn rclone_version(&self) -> Option<&str> {
        self.rclone_version.as_deref()
    }

    pub fn inspector_open(&self) -> bool {
        self.inspector_open
    }

    pub fn dock_expanded(&self) -> bool {
        self.dock_expanded
    }

    pub(crate) fn browse_view_mode(&self) -> BrowseViewMode {
        self.browse_view_mode
    }

    pub fn transfer_snapshot(&self) -> &TransferSnapshot {
        &self.transfer_snapshot
    }

    pub fn interrupted_banner(&self) -> Option<&TransferSnapshot> {
        (self.transfer_snapshot.interrupted > 0 && !self.interrupted_dismissed)
            .then_some(&self.transfer_snapshot)
    }

    /// Whether the active pane can offer "copy to the other pane" right now.
    pub fn copy_selection(&self) -> Result<CopySelection, CopyUnavailable> {
        let source = self.active();
        let source_path = source
            .location()
            .cloned()
            .ok_or(CopyUnavailable::NotBrowsing)?;
        let entries = source.selected_entries();
        if entries.is_empty() {
            return Err(CopyUnavailable::NoSelection);
        }
        let items = entries
            .into_iter()
            .map(|entry| CopyPreviewItem {
                name: entry.name,
                is_dir: entry.is_dir,
                bytes: entry.bytes,
            })
            .collect();
        Ok(CopySelection {
            source: source_path,
            items,
        })
    }

    pub fn apply(&mut self, command: Command) -> Vec<Effect> {
        let mut effects = match command {
            Command::NewTab
            | Command::NewTabAt(_)
            | Command::CloseTab { .. }
            | Command::SelectTab { .. } => Vec::new(),
            Command::SetupResult { command, .. } => self.apply_setup_command(command),
            Command::ConfigResult { command, .. } => self
                .config
                .apply(command)
                .into_iter()
                .map(Effect::from)
                .collect(),
            Command::SetRoute(route) => {
                self.route = route;
                let (view, sheet) = route.to_arc_state();
                self.workspace_view = view;
                self.active_sheet = sheet;
                Vec::new()
            }
            Command::ToggleSidebar => {
                self.sidebar_collapsed = !self.sidebar_collapsed;
                Vec::new()
            }
            Command::SetBrowseViewMode(mode) => {
                self.browse_view_mode = mode;
                Vec::new()
            }
            Command::SetFolderFilterOpen(open) => {
                self.folder_filter_open = open;
                Vec::new()
            }
            Command::OpenSheet(sheet) => {
                self.active_sheet = sheet;
                Vec::new()
            }
            Command::CloseSheet => {
                self.active_sheet = ActiveSheet::None;
                Vec::new()
            }
            Command::SetWorkspaceView(view) => {
                self.workspace_view = view;
                self.active_sheet = ActiveSheet::None;
                self.route = match view {
                    WorkspaceView::Home => Route::Home,
                    WorkspaceView::Browse => Route::Browse,
                    WorkspaceView::Recent => Route::Recent,
                    WorkspaceView::Transfers => Route::Transfers,
                    WorkspaceView::AddCloud => Route::AddCloud,
                    WorkspaceView::Settings => Route::Settings,
                };
                Vec::new()
            }
            Command::SetShowHidden(show) => {
                for pane in &mut self.panes {
                    pane.set_show_hidden(show);
                }
                Vec::new()
            }
            Command::SetDefaultSort(sort) => {
                for pane in &mut self.panes {
                    pane.set_sort(sort);
                }
                Vec::new()
            }
            Command::RefreshQuotas { only_unprobed } => {
                let targets = self.eligible_probe_targets(None, only_unprobed);
                if targets.is_empty() {
                    return Vec::new();
                }
                self.quota_generation = self.quota_generation.wrapping_add(1);
                let generation = self.quota_generation;
                for target in &targets {
                    self.quotas
                        .insert(target.raw_name.clone(), RemoteQuotaState::Probing);
                }
                vec![Effect::ProbeQuotas {
                    generation,
                    targets,
                }]
            }
            Command::RefreshRemoteQuota(raw_name) => {
                let targets = self.eligible_probe_targets(Some(&raw_name), false);
                if targets.is_empty() {
                    return Vec::new();
                }
                self.quota_generation = self.quota_generation.wrapping_add(1);
                let generation = self.quota_generation;
                for target in &targets {
                    self.quotas
                        .insert(target.raw_name.clone(), RemoteQuotaState::Probing);
                }
                vec![Effect::ProbeQuotas {
                    generation,
                    targets,
                }]
            }
            Command::ProbeAllRemotes => {
                let targets = self.eligible_probe_targets(None, false);
                if targets.is_empty() {
                    return Vec::new();
                }
                vec![Effect::ProbeRemotes(targets)]
            }
            Command::ProbeSingleRemote(raw_name) => {
                let targets = self.eligible_probe_targets(Some(&raw_name), false);
                if targets.is_empty() {
                    return Vec::new();
                }
                vec![Effect::ProbeRemotes(targets)]
            }
            Command::SetSplitRatio(ratio) => {
                self.pane_split_ratio = if ratio.is_finite() {
                    ratio.clamp(0.25, 0.75)
                } else {
                    0.5
                };
                Vec::new()
            }
            Command::SelectAccount(raw_remote) => {
                self.workspace_view = WorkspaceView::Browse;
                self.route = Route::Browse;
                self.active_sheet = ActiveSheet::None;
                let pane = self.active_pane;
                if let Some(short) = raw_remote.strip_prefix("app/") {
                    match CloudPath::root(short) {
                        Ok(path) => {
                            self.app_owned_remotes.insert(short.to_owned());
                            self.navigate(pane, path.in_app_config())
                        }
                        Err(_) => Vec::new(),
                    }
                } else if self.app_owned_remotes.contains(&raw_remote)
                    && !self.remotes.contains(&raw_remote)
                {
                    match CloudPath::root(&raw_remote) {
                        Ok(path) => self.navigate(pane, path.in_app_config()),
                        Err(_) => Vec::new(),
                    }
                } else {
                    match CloudPath::root(&raw_remote) {
                        Ok(path) => self.navigate(pane, path),
                        Err(_) => Vec::new(),
                    }
                }
            }
            Command::AppOwnedMetaLoaded(meta) => {
                self.set_app_owned_meta(meta);
                Vec::new()
            }
            Command::SetPaneLayout(layout) => {
                self.pane_layout = layout;
                if layout == PaneLayout::Single {
                    self.active_pane = PaneId::Primary;
                }
                Vec::new()
            }
            Command::SetActivePane(pane) => {
                self.active_pane = match self.pane_layout {
                    PaneLayout::Single => PaneId::Primary,
                    PaneLayout::TwoPane => pane,
                };
                Vec::new()
            }
            Command::Navigate { pane, path } => self.navigate(pane, path),
            Command::NavigateUp { pane } => match self.pane(pane).up_path() {
                Some(parent) => self.navigate(pane, parent),
                None => Vec::new(),
            },
            Command::GoBack { pane } => self.go_back(pane),
            Command::GoForward { pane } => self.go_forward(pane),
            Command::Refresh { pane } => {
                let request = self.issue_request(pane);
                self.panes[pane.index()]
                    .refresh(request)
                    .into_iter()
                    .collect()
            }
            Command::ClickRow {
                pane,
                row,
                modifiers,
            } => {
                self.activate_pane(pane);
                self.panes[pane.index()].click_row(row, modifiers);
                Vec::new()
            }
            Command::MoveFocus {
                pane,
                movement,
                extend,
            } => {
                self.activate_pane(pane);
                self.panes[pane.index()].move_focus(movement, extend);
                Vec::new()
            }
            Command::SetGridColumns { pane, columns } => {
                self.panes[pane.index()].set_grid_columns(columns);
                Vec::new()
            }
            Command::SelectAll { pane } => {
                self.activate_pane(pane);
                self.panes[pane.index()].select_all();
                Vec::new()
            }
            Command::ClearSelection { pane } => {
                self.panes[pane.index()].clear_selection();
                Vec::new()
            }
            Command::ActivateSelected { pane } => self.activate_selected(pane),
            Command::ActivateRow { pane, row } => {
                self.activate_pane(pane);
                match self.panes[pane.index()].activate_row(row) {
                    Some(path) => self.navigate(pane, path),
                    None => Vec::new(),
                }
            }
            Command::SetFilter { pane, filter } => {
                self.panes[pane.index()].set_filter(filter);
                Vec::new()
            }
            Command::SortBy { pane, column } => {
                self.panes[pane.index()].sort_by(column);
                Vec::new()
            }
            Command::ToggleInspector => {
                self.inspector_open = !self.inspector_open;
                Vec::new()
            }
            Command::SetInspector(open) => {
                self.inspector_open = open;
                Vec::new()
            }
            Command::ToggleDock => {
                self.dock_expanded = !self.dock_expanded;
                Vec::new()
            }
            Command::SetSearchQuery(query) => self.set_search_query(query),
            Command::BeginSearch { request } => self.begin_search(request),
            Command::RetrySearch => self.retry_search(),
            Command::SetSearchNotice(notice) => {
                self.search.notice = notice;
                Vec::new()
            }
            Command::RevealHit { pane, hit } => self.reveal_hit(pane, hit),
            Command::RequestPreview { parent, entry } => {
                if entry.is_dir {
                    Vec::new()
                } else {
                    vec![Effect::OpenPreview { parent, entry }]
                }
            }
            Command::LoadRecent => self.load_recent(),
            Command::DismissIndexFailure => {
                self.index_failure = None;
                Vec::new()
            }
            Command::Probe => self.probe(),
            Command::SetTransferSnapshot(snapshot) => {
                if snapshot.interrupted == 0 {
                    self.interrupted_dismissed = false;
                }
                self.transfer_snapshot = snapshot;
                Vec::new()
            }
            Command::DismissInterruptedBanner => {
                self.interrupted_dismissed = true;
                Vec::new()
            }
            Command::Accounts(command) => self.apply_accounts_command(command),
            Command::Setup(command) => self.apply_setup_command(command),
            Command::Config(command) => self
                .config
                .apply(command)
                .into_iter()
                .map(Effect::from)
                .collect(),
            Command::AppOwnedRemotesLoaded(remotes) => {
                self.set_app_owned_remotes(remotes);
                Vec::new()
            }
            Command::AppOwnedVerified(remote) => {
                self.verify_app_owned_remote(remote);
                Vec::new()
            }
            Command::AppOwnedRemoved(remote) => {
                self.unverify_app_owned_remote(&remote);
                Vec::new()
            }
            Command::AppOwnedProbeFailed(remote) => {
                self.unverify_app_owned_remote_keep_scope(&remote);
                Vec::new()
            }
            Command::OpenAppOwned { pane, path } => {
                self.app_owned_remotes.insert(path.remote_name().to_owned());
                self.navigate(pane, path.in_app_config())
            }
        };
        // Stamp the correct config scope on every list effect after state
        // updates, so navigation, refresh, back/forward and reveal all use the
        // same app-owned config path for a remote that lives only there.
        for effect in &mut effects {
            if let Effect::List { path, scope, .. } = effect {
                *scope = self.config_scope(path);
            }
        }
        effects
    }

    pub fn apply_event(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::ProbeFinished {
                request,
                connection,
                version,
                remotes,
            } => {
                if self.probe_request != Some(request) {
                    return Vec::new();
                }
                self.probe_request = None;
                self.connection = connection.clone();
                self.rclone_version = version.clone();
                self.remotes = remotes.clone();
                self.verified_imported
                    .retain(|remote| self.remotes.contains(remote));
                self.failed_imported
                    .retain(|remote| self.remotes.contains(remote));
                let known: BTreeSet<String> = self
                    .sidebar_remotes()
                    .into_iter()
                    .map(|r| r.raw_name)
                    .collect();
                self.quotas.retain(|name, _| known.contains(name));
                if connection == Connection::NoRemotes && !self.verified_app_owned.is_empty() {
                    self.connection = Connection::Ready;
                }
                self.apply_probe_state();
                let setup_state = RcloneState::from_probe(
                    version,
                    remotes,
                    connection == Connection::MissingRclone,
                    matches!(connection, Connection::Broken(_)),
                );
                let effects = self.setup.apply_probe(setup_state);
                effects.into_iter().map(Effect::from).collect()
            }
            Event::DirectoryPrefilled {
                request,
                entries,
                source,
            } => {
                let index = request.pane.index();
                self.panes[index].apply_prefill(request, entries, source);
                Vec::new()
            }
            Event::ListingFinished { request, result } => {
                let index = request.pane.index();
                // A reveal is only completed by the live listing it requested;
                // a superseded navigation drops it without selecting anything.
                let applied = self.panes[index].request == Some(request);
                if !applied {
                    if self
                        .pending_reveal
                        .as_ref()
                        .is_some_and(|reveal| reveal.request == request)
                    {
                        self.pending_reveal = None;
                    }
                    return Vec::new();
                }
                let listed_path = self.panes[index].location.clone();
                match result {
                    Ok(entries) => {
                        self.panes[index].apply_listing(request, entries);
                        if let Some(path) = &listed_path {
                            if path.is_app_owned() {
                                let name = path.remote_name().to_owned();
                                self.app_owned_remotes.insert(name.clone());
                                self.failed_app_owned.remove(&name);
                                self.verified_app_owned.insert(name);
                            } else {
                                let name = path.remote().to_owned();
                                self.failed_imported.remove(&name);
                                self.verified_imported.insert(name.clone());
                                if let Some(account) =
                                    self.accounts.accounts.iter_mut().find(|a| a.remote == name)
                                {
                                    account.probe =
                                        crate::models::accounts_model::ProbeStatus::Success {
                                            at_unix: 1,
                                        };
                                    account.needs_reauth = false;
                                }
                            }
                        }
                        if matches!(self.connection, Connection::Probing | Connection::NoRemotes) {
                            self.connection = Connection::Ready;
                        }
                        self.finish_reveal(request);
                    }
                    Err(error) => {
                        let missing = self.panes[index].apply_listing_error(request, error);
                        if let Some(path) = &listed_path {
                            if path.is_app_owned() {
                                let name = path.remote_name().to_owned();
                                self.verified_app_owned.remove(&name);
                                self.failed_app_owned.insert(name);
                            } else {
                                let name = path.remote().to_owned();
                                self.verified_imported.remove(&name);
                                self.failed_imported.insert(name);
                            }
                        }
                        if missing {
                            self.connection = Connection::MissingRclone;
                            self.remotes.clear();
                        }
                        if self
                            .pending_reveal
                            .as_ref()
                            .is_some_and(|reveal| reveal.request == request)
                        {
                            self.pending_reveal = None;
                        }
                    }
                }
                Vec::new()
            }
            Event::IndexSnapshot(snapshot) => self.apply_index_snapshot(snapshot),
            Event::ScanStarted { remote } => {
                self.scanning = Some(IndexScan { remote, entries: 0 });
                Vec::new()
            }
            Event::ScanProgress { entries } => {
                if let Some(scan) = &mut self.scanning {
                    scan.entries = entries;
                }
                Vec::new()
            }
            Event::ScanFinished { remote, outcome } => {
                self.scanning = None;
                self.last_scan = Some((remote, outcome));
                Vec::new()
            }
            Event::SearchFinished { request, result } => {
                if self.search.request != Some(request)
                    || self.search.status != SearchStatus::Loading
                {
                    return Vec::new();
                }
                match result {
                    Ok(results) => {
                        self.search.status = SearchStatus::Ready;
                        self.search.results = Some(results);
                        self.search.error = None;
                    }
                    Err(failure) => {
                        self.search.status = SearchStatus::Error;
                        self.search.results = None;
                        self.search.error = Some(failure);
                    }
                }
                Vec::new()
            }
            Event::RecentFinished { request, result } => {
                if self.recent.request != Some(request)
                    || self.recent.status != RecentStatus::Loading
                {
                    return Vec::new();
                }
                match result {
                    Ok(response) => {
                        self.recent.status = RecentStatus::Ready;
                        self.recent.results = Some(group_recent_files(response, RECENT_UI_LIMIT));
                        self.recent.error = None;
                    }
                    Err(failure) => {
                        self.recent.status = RecentStatus::Error;
                        self.recent.results = None;
                        self.recent.error = Some(failure);
                    }
                }
                Vec::new()
            }
            Event::IndexCleared => {
                self.index = IndexSnapshot::default();
                self.index_failure = None;
                self.scanning = None;
                self.last_scan = None;
                self.search.results = None;
                self.search.error = None;
                self.search.status = SearchStatus::Idle;
                self.search.request = None;
                self.recent = RecentState::default();
                Vec::new()
            }
            Event::IndexFailure { action, failure } => {
                self.index_failure = Some((action, failure));
                Vec::new()
            }
            Event::AccountsAccountsSeeded { accounts } => {
                // seeding only adds display shells, never a connected badge.
                for account in accounts {
                    if !self
                        .accounts
                        .accounts
                        .iter()
                        .any(|a| a.remote == account.remote)
                    {
                        self.accounts.accounts.push(account);
                    }
                }
                Vec::new()
            }
            Event::QuotaFinished {
                generation,
                raw_name,
                state,
            } => {
                if generation == self.quota_generation {
                    self.quotas.insert(raw_name, state);
                }
                Vec::new()
            }
            Event::RemoteReachabilityFinished {
                raw_name,
                is_app_owned,
                ok,
                missing_rclone,
            } => {
                if missing_rclone {
                    self.connection = Connection::MissingRclone;
                    self.remotes.clear();
                    self.quotas.clear();
                    return Vec::new();
                }
                let short = raw_name
                    .strip_prefix("app/")
                    .unwrap_or(&raw_name)
                    .to_owned();
                if is_app_owned {
                    self.app_owned_remotes.insert(short.clone());
                    if ok {
                        self.failed_app_owned.remove(&short);
                        self.verified_app_owned.insert(short);
                    } else {
                        self.verified_app_owned.remove(&short);
                        self.failed_app_owned.insert(short);
                    }
                } else if ok {
                    self.failed_imported.remove(&raw_name);
                    self.verified_imported.insert(raw_name);
                } else {
                    self.verified_imported.remove(&raw_name);
                    self.failed_imported.insert(raw_name);
                }
                if ok && matches!(self.connection, Connection::Probing | Connection::NoRemotes) {
                    self.connection = Connection::Ready;
                }
                Vec::new()
            }
        }
    }

    /// Seeds a local managed remote as an unverified account shell. This is
    /// display data only; the returned effect requests a live probe, and no
    /// local entry can set `ProbeStatus::Success`.
    pub fn seed_account_shell(&mut self, remote: &str) -> Vec<Effect> {
        self.accounts
            .seed_account_shell(remote)
            .into_iter()
            .map(Effect::from)
            .collect()
    }

    fn apply_accounts_command(&mut self, command: AccountsCommand) -> Vec<Effect> {
        self.accounts
            .apply(command)
            .into_iter()
            .map(Effect::from)
            .collect()
    }

    fn set_search_query(&mut self, query: String) -> Vec<Effect> {
        if self.search.query == query {
            return Vec::new();
        }
        let cancel = (self.search.status == SearchStatus::Loading)
            .then_some(self.search.request)
            .flatten();
        let empty = query.trim().is_empty();
        let request = if empty {
            None
        } else {
            self.next_search = self.next_search.wrapping_add(1);
            Some(SearchRequestId(self.next_search))
        };
        self.search = SearchState {
            query,
            status: if empty {
                SearchStatus::Idle
            } else {
                SearchStatus::Debouncing
            },
            request,
            results: None,
            error: None,
            notice: None,
        };
        cancel
            .map(|request| Effect::CancelSearch { request })
            .into_iter()
            .collect()
    }

    /// Starts a new search generation. The store schedules the 150 ms debounce
    /// for the returned id.
    fn arm_search(&mut self) -> Option<SearchRequestId> {
        if self.search.query.trim().is_empty() {
            return None;
        }
        self.next_search = self.next_search.wrapping_add(1);
        Some(SearchRequestId(self.next_search))
    }

    fn retry_search(&mut self) -> Vec<Effect> {
        if self.search.query.trim().is_empty()
            || matches!(
                self.search.status,
                SearchStatus::Loading | SearchStatus::Debouncing
            )
            || !self.can_search()
        {
            return Vec::new();
        }
        let request = self.arm_search();
        self.search.request = request;
        self.search.status = if request.is_some() {
            SearchStatus::Debouncing
        } else {
            SearchStatus::Idle
        };
        self.search.error = None;
        self.search.notice = None;
        Vec::new()
    }

    fn begin_search(&mut self, request: SearchRequestId) -> Vec<Effect> {
        if self.search.status != SearchStatus::Debouncing || self.search.request != Some(request) {
            return Vec::new();
        }
        if !self.can_search() {
            // Index off: the view shows the privacy CTA instead of a query.
            self.search.status = SearchStatus::Idle;
            self.search.request = None;
            return Vec::new();
        }
        self.search.status = SearchStatus::Loading;
        self.search.error = None;
        vec![Effect::Search {
            request,
            query: self.search.query.clone(),
        }]
    }

    fn apply_setup_command(&mut self, command: SetupCommand) -> Vec<Effect> {
        let is_open = matches!(command, SetupCommand::Open);
        let effects = self.setup.apply(command);
        // Keep the wizard's environment view in sync with the canonical probe
        // result; selection and live-probe state remain owned by SetupState.
        if is_open {
            let connection = self.connection.clone();
            let rclone = RcloneState::from_probe(
                self.rclone_version.clone(),
                self.remotes.clone(),
                connection == Connection::MissingRclone,
                matches!(connection, Connection::Broken(_)),
            );
            let synced = self.setup.apply_probe(rclone);
            debug_assert!(synced.is_empty());
        }
        effects.into_iter().map(Effect::from).collect()
    }

    fn apply_index_snapshot(&mut self, snapshot: IndexSnapshot) -> Vec<Effect> {
        let was_ready = self.can_search();
        let was_enabled = self.index.enabled;
        self.index = snapshot;
        // A snapshot says nothing about whether the previous user action
        // succeeded: several commands emit `Failed` and then a snapshot. The
        // failure is cleared by an explicit dismissal or by starting a new
        // index action, never by a snapshot in the same batch.
        let mut effects = Vec::new();
        if !was_ready
            && self.can_search()
            && !self.search.query.trim().is_empty()
            && matches!(self.search.status, SearchStatus::Idle)
        {
            let request = self.arm_search();
            self.search.request = request;
            self.search.status = SearchStatus::Debouncing;
        }
        // A newly enabled index can answer Recent; a disabled one must drop
        // its snapshot so no stale index rows are shown as current.
        if !was_enabled && self.index.enabled {
            effects.extend(self.load_recent());
        } else if was_enabled && !self.index.enabled {
            self.recent = RecentState::default();
        }
        effects
    }

    fn load_recent(&mut self) -> Vec<Effect> {
        if !self.can_search() {
            return Vec::new();
        }
        self.next_recent = self.next_recent.wrapping_add(1);
        let request = RecentRequestId(self.next_recent);
        self.recent = RecentState {
            status: RecentStatus::Loading,
            request: Some(request),
            results: None,
            error: None,
        };
        vec![Effect::Recent { request }]
    }

    /// Navigates the pane to the hit's parent folder and remembers the name to
    /// select **after** the live listing arrives. Nothing is selected from the
    /// index.
    fn reveal_hit(&mut self, pane: PaneId, hit: SearchHit) -> Vec<Effect> {
        let Ok(parent) = hit_parent_path(&hit) else {
            self.search.notice = Some(SearchNotice::Failure(
                crate::models::search_model::SearchActionFailure::UnsupportedAccount,
            ));
            return Vec::new();
        };
        let name = hit.name.clone();
        let effects = self.navigate(pane, parent);
        if let Some(Effect::List { request, .. }) = effects.first() {
            self.pending_reveal = Some(PendingReveal {
                pane,
                request: *request,
                name,
            });
        }
        effects
    }

    fn finish_reveal(&mut self, request: RequestId) {
        let Some(reveal) = self.pending_reveal.clone() else {
            return;
        };
        if reveal.request != request {
            return;
        }
        self.pending_reveal = None;
        let pane = &mut self.panes[reveal.pane.index()];
        if pane.select_name(&reveal.name) {
            pane.status = format!("已定位「{}」（已重新读取当前文件夹）", reveal.name);
        } else {
            pane.status = "索引中的这个项目已不存在；已显示重新读取的文件夹。".to_owned();
        }
    }

    fn activate_pane(&mut self, pane: PaneId) {
        if self.pane_layout == PaneLayout::TwoPane {
            self.active_pane = pane;
        } else {
            self.active_pane = PaneId::Primary;
        }
    }

    fn navigate(&mut self, pane: PaneId, path: CloudPath) -> Vec<Effect> {
        self.activate_pane(pane);
        let request = self.issue_request(pane);
        if self.connection == Connection::Probing {
            self.connection = Connection::Ready;
        }
        vec![self.panes[pane.index()].start_navigation(path, request)]
    }

    fn go_back(&mut self, pane: PaneId) -> Vec<Effect> {
        let request = self.issue_request(pane);
        self.panes[pane.index()]
            .go_back(request)
            .into_iter()
            .collect()
    }

    fn go_forward(&mut self, pane: PaneId) -> Vec<Effect> {
        let request = self.issue_request(pane);
        self.panes[pane.index()]
            .go_forward(request)
            .into_iter()
            .collect()
    }

    fn activate_selected(&mut self, pane: PaneId) -> Vec<Effect> {
        match self.panes[pane.index()].activate_selected() {
            Some(path) => self.navigate(pane, path),
            None => Vec::new(),
        }
    }

    fn issue_request(&mut self, pane: PaneId) -> RequestId {
        self.next_request = self.next_request.wrapping_add(1);
        RequestId {
            pane,
            sequence: self.next_request,
        }
    }

    fn probe(&mut self) -> Vec<Effect> {
        self.next_request = self.next_request.wrapping_add(1);
        let request = ProbeId(self.next_request);
        self.probe_request = Some(request);
        self.connection = Connection::Probing;
        vec![Effect::Probe { request }]
    }

    fn known_browsable_remotes(&self) -> Vec<String> {
        let mut remotes = self.remotes.clone();
        remotes.extend(
            self.app_owned_remotes
                .iter()
                .map(|name| format!("app/{name}")),
        );
        remotes.extend(self.accounts.accounts.iter().map(|a| a.remote.clone()));
        remotes.sort();
        remotes.dedup();
        remotes
    }

    fn apply_probe_state(&mut self) {
        match &self.connection {
            Connection::Ready => {
                let known = self.known_browsable_remotes();
                for pane in PaneId::ALL {
                    let state = &mut self.panes[pane.index()];
                    if state.remote_missing(&known) {
                        state.reset();
                    }
                }
                let visible = self.visible_remotes();
                if visible.is_empty() {
                    self.connection = Connection::NoRemotes;
                    if self.configured_remote_count() == 0 {
                        self.reset_panes("尚未配置任何云盘");
                    }
                } else {
                    let status = format!("已连接 {} 个存储位置", visible.len());
                    self.set_idle_pane_status(&status);
                }
            }
            Connection::NoRemotes => {
                let known = self.known_browsable_remotes();
                for pane in PaneId::ALL {
                    let state = &mut self.panes[pane.index()];
                    if state.remote_missing(&known) {
                        state.reset();
                    }
                }
                if self.configured_remote_count() == 0 {
                    self.reset_panes("尚未配置任何云盘");
                }
            }
            Connection::MissingRclone => self.reset_panes("未检测到 rclone"),
            Connection::Broken(_) => self.reset_panes("rclone 命令执行失败"),
            Connection::Probing => {}
        }
    }

    fn reset_panes(&mut self, status: &str) {
        for pane in PaneId::ALL {
            let state = &mut self.panes[pane.index()];
            state.reset();
            state.status = status.to_owned();
        }
    }

    fn set_idle_pane_status(&mut self, status: &str) {
        for pane in PaneId::ALL {
            let state = &mut self.panes[pane.index()];
            if state.location.is_none() {
                state.status = status.to_owned();
            }
        }
    }
}
