//! Pure session state: routes, panes, selection, layout and banners.
//!
//! Every transition is a plain function over domain values, so navigation,
//! multi-selection and stale-result handling are unit-tested without a window.
//! [`crate::store::SessionStore`] owns one of these and executes the effects.
//!
//! Split out of the former 4.8k-line `session.rs` without behaviour changes:
//! `types` holds the small value types, `pane` the per-pane navigation/filter/
//! selection logic, `commands` the command vocabulary, and `reducer` the
//! `SessionState::apply`/`apply_event` implementation. Private fields stay
//! reachable because every submodule is a descendant of this one.

use crate::infra::app_owned_meta::RemoteMeta;
use crate::infra::settings::{BrowseViewMode, TabSnapshot};
use crate::models::accounts_model::AccountsState;
use crate::models::backend_config_model::ConfigPageState;
use crate::models::index_model::{
    IndexAction, IndexFailure, IndexScan, IndexSnapshot, ScanOutcome,
};
use crate::models::setup_model::SetupState;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

mod commands;
mod pane;
mod reducer;
mod types;

pub use commands::*;
pub use pane::*;
pub use types::*;

#[derive(Debug, Clone)]
pub struct SessionState {
    route: Route,
    workspace_view: WorkspaceView,
    active_sheet: ActiveSheet,
    sidebar_collapsed: bool,
    sidebar_width: f32,
    folder_filter_open: bool,
    pane_split_ratio: f32,
    pane_layout: PaneLayout,
    active_pane: PaneId,
    panes: [PaneState; 2],
    connection: Connection,
    remotes: Vec<String>,
    rclone_version: Option<String>,
    probe_request: Option<ProbeId>,
    next_request: u64,
    inspector_open: bool,
    dock_expanded: bool,
    transfer_snapshot: TransferSnapshot,
    interrupted_dismissed: bool,
    index: IndexSnapshot,
    index_failure: Option<(IndexAction, IndexFailure)>,
    scanning: Option<IndexScan>,
    last_scan: Option<(String, ScanOutcome)>,
    search: SearchState,
    next_search: u64,
    recent: RecentState,
    next_recent: u64,
    pending_reveal: Option<PendingReveal>,
    accounts: AccountsState,
    setup: SetupState,
    config: ConfigPageState,
    /// Remotes that live only in the app-owned config. Used solely to choose
    /// the listing config scope; presence here is not "connected" evidence.
    app_owned_remotes: BTreeSet<String>,
    /// Subset of app-owned remotes with a successful live probe. Only these
    /// participate in the shell's connection state.
    verified_app_owned: BTreeSet<String>,
    /// App-owned remotes whose most recent live probe or listing failed.
    failed_app_owned: BTreeSet<String>,
    /// Non-secret companion metadata (`backend` and optional `label`) for app-owned remotes.
    app_owned_meta: BTreeMap<String, RemoteMeta>,
    /// Default/imported remotes with a successful live listing in this session.
    verified_imported: BTreeSet<String>,
    /// Default/imported remotes whose most recent live listing failed.
    failed_imported: BTreeSet<String>,
    /// Live `rclone about` storage quotas keyed by `SidebarRemote::raw_name`.
    quotas: BTreeMap<String, RemoteQuotaState>,
    quota_generation: u64,
    browse_view_mode: BrowseViewMode,
    /// Session-only closed-tab history. The front is the most recently closed
    /// snapshot; this is deliberately never serialized into `UiPrefs`.
    closed_tabs: VecDeque<TabSnapshot>,
}

/// Maximum number of open workbench tabs.
pub const MAX_TABS: usize = 8;

/// `⇧⌘T` remembers only this many closed tabs, independently of `MAX_TABS`.
pub const MAX_CLOSED_TABS: usize = 8;

/// Single-window page identity compatibility wrapper (always `TabId(0)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TabId(pub u64);

/// User-visible title derived from page state.
pub fn tab_title(state: &SessionState) -> String {
    if state.route == Route::Browse {
        match state.active().location() {
            Some(path) if path.is_root() => state.remote_display_name(path.remote()),
            Some(path) => path
                .relative_path()
                .rsplit('/')
                .next()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| state.remote_display_name(path.remote())),
            None => Route::Browse.label().to_owned(),
        }
    } else {
        state.route.label().to_owned()
    }
}

/// One workbench tab holding an independent browse/route session.
#[derive(Debug)]
pub struct TabState {
    id: TabId,
    pub(crate) state: SessionState,
}

impl TabState {
    pub fn new(initial_route: Route) -> Self {
        Self::with_id(TabId(0), initial_route)
    }

    pub fn with_id(id: TabId, initial_route: Route) -> Self {
        Self {
            id,
            state: SessionState::new(initial_route),
        }
    }

    pub fn id(&self) -> TabId {
        self.id
    }

    pub fn state(&self) -> &SessionState {
        &self.state
    }

    pub fn title(&self) -> String {
        tab_title(&self.state)
    }

    pub fn apply(&mut self, command: Command) -> Vec<Effect> {
        let mut effects = self.state.apply(command);
        self.stamp_effects(&mut effects);
        effects
    }

    pub fn apply_event(&mut self, event: Event) -> Vec<Effect> {
        let mut effects = self.state.apply_event(event);
        self.stamp_effects(&mut effects);
        effects
    }

    fn stamp_effects(&self, effects: &mut [Effect]) {
        for effect in effects {
            match effect {
                Effect::List { owner, .. }
                | Effect::Setup { owner, .. }
                | Effect::Config { owner, .. } => *owner = self.id,
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests;
