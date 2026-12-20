//! Command, effect and event vocabulary dispatched by the shell and views.

use super::*;

use crate::infra::app_owned_meta::RemoteMeta;
use crate::infra::settings::BrowseViewMode;
use crate::models::accounts_model::{AccountsCommand, AccountsEffect, ManagedAccount};
use crate::models::backend_config_model::{ConfigCommand, ConfigEffect};
use crate::models::index_model::{IndexAction, IndexFailure, IndexSnapshot, ScanOutcome};
use crate::models::search_model::{SearchNotice, SearchRequestId, SearchResults};
use crate::models::setup_model::{SetupCommand, SetupEffect};
use olyvo_catalog::SearchHit;
use olyvo_domain::{CloudEntry, CloudPath, DuplicateExportRow, ExportFormat, ExportRow};
use std::collections::BTreeMap;

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    SetRoute(Route),
    ToggleSidebar,
    SetFolderFilterOpen(bool),
    OpenSheet(ActiveSheet),
    CloseSheet,
    SetWorkspaceView(WorkspaceView),
    SetSplitRatio(f32),
    SetSidebarWidth(f32),
    SelectAccount(String),
    AppOwnedMetaLoaded(BTreeMap<String, RemoteMeta>),
    NewTab,
    NewTabAt(CloudPath),
    CloseTab {
        id: TabId,
    },
    DuplicateTab {
        id: TabId,
    },
    CloseOtherTabs {
        id: TabId,
    },
    CloseTabsToRight {
        id: TabId,
    },
    ReopenClosedTab,
    SelectTab {
        id: TabId,
    },
    MoveTab {
        id: TabId,
        to: usize,
    },
    SetPaneLayout(PaneLayout),
    SetActivePane(PaneId),
    Navigate {
        pane: PaneId,
        path: CloudPath,
    },
    NavigateUp {
        pane: PaneId,
    },
    GoBack {
        pane: PaneId,
    },
    GoForward {
        pane: PaneId,
    },
    Refresh {
        pane: PaneId,
    },
    ClickRow {
        pane: PaneId,
        row: usize,
        modifiers: ClickModifiers,
    },
    MoveFocus {
        pane: PaneId,
        movement: FocusMovement,
        extend: bool,
    },
    /// Grid views report their tiles-per-row so `Up`/`Down` step a whole row.
    SetGridColumns {
        pane: PaneId,
        columns: usize,
    },
    SelectAll {
        pane: PaneId,
    },
    ClearSelection {
        pane: PaneId,
    },
    ActivateSelected {
        pane: PaneId,
    },
    ActivateRow {
        pane: PaneId,
        row: usize,
    },
    SetFilter {
        pane: PaneId,
        filter: String,
    },
    SortBy {
        pane: PaneId,
        column: SortColumn,
    },
    ToggleInspector,
    SetInspector(bool),
    ToggleDock,
    SetSearchQuery(String),
    /// Opens the global palette with a structured query for Home drill-down.
    OpenSearchWithQuery(String),
    BeginSearch {
        request: SearchRequestId,
    },
    RetrySearch,
    SetSearchNotice(Option<SearchNotice>),
    RevealHit {
        pane: PaneId,
        hit: SearchHit,
    },
    /// Ask the shell to open the shared PreviewSheet for any view.
    RequestPreview {
        parent: CloudPath,
        entry: CloudEntry,
    },
    LoadRecent,
    DismissIndexFailure,
    Probe,
    SetTransferSnapshot(TransferSnapshot),
    DismissInterruptedBanner,
    Accounts(AccountsCommand),
    Setup(SetupCommand),
    Config(ConfigCommand),
    /// A setup-page result returning from a background effect. The store
    /// re-wraps the finished work with the effect's owning tab so the shell
    /// applies it there, never on whichever tab is active when it lands.
    SetupResult {
        owner: TabId,
        command: SetupCommand,
    },
    /// A config-page result returning from a background effect; routed home
    /// like [`Command::SetupResult`].
    ConfigResult {
        owner: TabId,
        command: ConfigCommand,
    },
    /// App-owned remotes observed in the app-owned config file (not evidence
    /// of connectivity). Drives listing scope only.
    AppOwnedRemotesLoaded(Vec<String>),
    /// Only dispatch after a successful live probe through app-owned config.
    AppOwnedVerified(String),
    AppOwnedRemoved(String),
    /// Live probe failed after a write (or a write failed after backup). The
    /// config may have been restored; connected evidence must be dropped while
    /// listing scope is kept so the remote can still be retried.
    AppOwnedProbeFailed(String),
    /// Register a remote as app-owned and immediately browse it. Used by the
    /// Accounts card so listing uses the explicit app-owned config path.
    OpenAppOwned {
        pane: PaneId,
        path: CloudPath,
    },
    SetShowHidden(bool),
    SetDefaultSort(Sort),
    SetBrowseViewMode(BrowseViewMode),
    RefreshQuotas {
        only_unprobed: bool,
    },
    RefreshRemoteQuota(String),
    ProbeAllRemotes,
    ProbeSingleRemote(String),
    /// Live, bounded health inspection of every configured account.
    HealthCheckAll,
    /// Ask the shell to open Add Cloud's display-label editor.
    RenameRemoteLabel {
        raw_name: String,
        backend: Option<String>,
    },
    /// Copy or save a privacy-safe listing snapshot selected by the user.
    ExportListing {
        rows: Vec<ExportRow>,
        format: ExportFormat,
        save: bool,
    },
    /// Save the Home duplicate-candidate report. The rows are already
    /// privacy-safe (`domain::DuplicateExportRow`); the shell owns the native
    /// save panel, the private `0600` write and the Finder toast.
    ExportDuplicateReport {
        rows: Vec<DuplicateExportRow>,
        format: ExportFormat,
    },
    /// Open the read-only compare card for an explicit pair routed from a
    /// duplicate candidate group, instead of the two-pane selection. The shell
    /// mounts the sheet from the pair this command carries.
    OpenFileCompare {
        pair: FileComparePair,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Probe {
        request: ProbeId,
    },
    List {
        owner: TabId,
        request: RequestId,
        path: CloudPath,
        scope: ConfigScope,
        allow_cache: bool,
    },
    Search {
        request: SearchRequestId,
        query: String,
    },
    CancelSearch {
        request: SearchRequestId,
    },
    Recent {
        request: RecentRequestId,
    },
    OpenPreview {
        parent: CloudPath,
        entry: CloudEntry,
    },
    ProbeQuotas {
        generation: u64,
        targets: Vec<RemoteProbeTarget>,
    },
    ProbeRemotes(Vec<RemoteProbeTarget>),
    HealthCheckAll,
    Accounts(AccountsEffect),
    Setup {
        owner: TabId,
        effect: SetupEffect,
    },
    Config {
        owner: TabId,
        effect: ConfigEffect,
    },
}

impl From<SetupEffect> for Effect {
    fn from(effect: SetupEffect) -> Self {
        Self::Setup {
            owner: TabId(0),
            effect,
        }
    }
}

impl From<ConfigEffect> for Effect {
    fn from(effect: ConfigEffect) -> Self {
        Self::Config {
            owner: TabId(0),
            effect,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    ProbeFinished {
        request: ProbeId,
        connection: Connection,
        version: Option<String>,
        remotes: Vec<String>,
    },
    DirectoryPrefilled {
        request: RequestId,
        entries: Vec<CloudEntry>,
        source: PrefillSource,
    },
    ListingFinished {
        request: RequestId,
        result: Result<Vec<CloudEntry>, ListError>,
    },
    IndexSnapshot(IndexSnapshot),
    ScanStarted {
        remote: String,
    },
    ScanProgress {
        entries: u64,
    },
    ScanFinished {
        remote: String,
        outcome: ScanOutcome,
    },
    SearchFinished {
        request: SearchRequestId,
        result: Result<SearchResults, IndexFailure>,
    },
    RecentFinished {
        request: RecentRequestId,
        result: Result<olyvo_catalog::RecentFilesResponse, IndexFailure>,
    },
    IndexCleared,
    IndexFailure {
        action: IndexAction,
        failure: IndexFailure,
    },
    #[allow(dead_code)]
    AccountsAccountsSeeded {
        accounts: Vec<ManagedAccount>,
    },
    QuotaFinished {
        generation: u64,
        raw_name: String,
        state: RemoteQuotaState,
    },
    RemoteReachabilityFinished {
        raw_name: String,
        is_app_owned: bool,
        ok: bool,
        missing_rclone: bool,
    },
}

/// Adapter from the account reducer's effects to the shell effect type.
impl From<AccountsEffect> for Effect {
    fn from(effect: AccountsEffect) -> Self {
        Effect::Accounts(effect)
    }
}
