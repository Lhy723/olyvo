//! Window shell: sidebar, toolbar, route container, inspector, transfer dock
//! and status bar.
//!
//! All application state lives in [`SessionStore`]; this view dispatches
//! commands, renders the active route and owns only the durable transfer
//! journal/dialog wiring. The copy dialog is still the approval surface and is
//! handed a pre-resolved [`CopySelection`] through one narrow adapter.

use crate::account_gateway::PLACEHOLDER_NOTICE;
use crate::accounts_model::{
    AccountProvider, AccountsCommand, CONSENT_NOTICE, NO_DELETE_NOTICE, OnboardingFailure,
    OnboardingPhase,
};
use crate::backend_config_model::{CONFIG_PATH_NOTICE, CONFIG_SAFETY_NOTICE};
use crate::browse::BrowsePane;
use crate::browse::DownloadHandler;
use crate::copy_plan;
use crate::design::{
    CARD_MIN_WIDTH, DOCK_MAX_HEIGHT, INSPECTOR_WIDTH, SEARCH_MAX_WIDTH, SIDEBAR_WIDTH,
    TOOLBAR_HEIGHT, card_surface, tabular_figures,
};
use crate::download_dialog::{self, DownloadPanelHandle};
use crate::download_model::{DownloadFailure, download_from_live_entry, download_from_selection};
use crate::download_service::{DownloadId, DownloadService, DownloadSnapshot, DownloadState};
use crate::feedback::{receipt_failure, summary_label};
use crate::index_model::IndexFailure;
use crate::rclone_backend::RcloneBackend;
use crate::receipt;
use crate::recent_model::RECENT_HOME_LIMIT;
use crate::search as search_view;
use crate::search_model::{self, SearchNotice, SearchStatus};
use crate::session::{
    Command, Connection, FocusMovement, MAX_TABS, PaneId, PaneLayout, Route, TransferSnapshot,
};
use crate::settings::{self, TabSnapshot, UiPrefs};
use crate::setup_model::{
    BROKEN_NOTICE, CONFIG_URL, INSTALL_COMMAND, INSTALL_URL, PRIVACY_NOTICE, PROVIDER_HINT,
    SAFETY_NOTICE, SETUP_ADD_CLOUD_NOTICE, SETUP_MANUAL_IMPORT_NOTICE, SetupCommand, SetupStep,
    VERIFY_COMMAND,
};
use crate::store::SessionStore;
use crate::transfer_service::{
    self, TaskId, TaskSnapshot, TaskState, TransferRequest, TransferService,
};
use crate::transfers::{self, TransferHistory};
use crate::ui::{centered_panel, command_chip, format_modified, human_bytes, readonly_note};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, StyledExt as _,
    TitleBar, WindowExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex, h_resizable,
    input::{InputEvent, InputState},
    resizable_panel,
    sidebar::{Sidebar, SidebarGroup, SidebarMenuItem},
    spinner::Spinner,
    status_bar::StatusBar,
    tab::{Tab, TabBar},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_catalog::SearchHit;
use olyvo_domain::CloudPath;

use std::rc::Rc;
use std::time::{Duration, Instant};

/// Transfer events are drained at 2 Hz; elapsed time repaints at 1 Hz.
const TRANSFER_POLL_INTERVAL: Duration = Duration::from_millis(500);
/// Catalog events are drained faster so a warm search result lands well inside
/// the 200 ms budget after the 150 ms debounce.
const CATALOG_POLL_INTERVAL: Duration = Duration::from_millis(60);

pub(crate) struct OlyvoApp {
    store: Entity<SessionStore>,
    browse: [Entity<BrowsePane>; 2],
    controls: std::collections::BTreeMap<crate::session::TabId, TabControls>,
    active_controls: crate::session::TabId,
    /// Owns running copy tasks, their cancellation tokens and the journal.
    service: TransferService,
    /// Owns running download tasks; dialogs only observe and cancel them.
    downloads: DownloadService,
    /// The dialog currently showing a download, if any.
    download_panel: Option<(DownloadId, DownloadPanelHandle)>,
    history: TransferHistory,
    history_generation: u64,
    last_persisted_route: Route,
    /// Last observed window bounds. Kept because `on_app_quit` runs after the
    /// window is gone, so geometry must be remembered before that.
    last_bounds: Bounds<Pixels>,
    _subscriptions: Vec<Subscription>,
}

struct TabControls {
    search_input: Entity<InputState>,
    add_cloud: Entity<crate::add_cloud::AddCloudView>,
    _search_subscription: Subscription,
}

impl OlyvoApp {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>, prefs: UiPrefs) -> Self {
        let initial_route = prefs.route;
        let store = cx.new(|_| SessionStore::new(initial_route));
        store.update(cx, |store, cx| {
            Self::restore_tabs(store, &prefs, cx);
        });
        store.update(cx, |store, cx| store.dispatch(Command::Probe, cx));
        // Load the app-owned remote registry so remotes written in a previous
        // session are recognized for config-aware listing from startup.
        store.update(cx, |store, cx| {
            store.dispatch(
                Command::Config(crate::backend_config_model::ConfigCommand::RefreshManagedRemotes),
                cx,
            )
        });
        let primary_download: DownloadHandler = {
            let this = cx.entity().downgrade();
            Rc::new(move |parent, entry, window, cx| {
                let _ = this.update(cx, |app, cx| app.browse_download(parent, entry, window, cx));
            })
        };
        let secondary_download: DownloadHandler = {
            let this = cx.entity().downgrade();
            Rc::new(move |parent, entry, window, cx| {
                let _ = this.update(cx, |app, cx| app.browse_download(parent, entry, window, cx));
            })
        };
        let browse = [
            cx.new(|cx| {
                BrowsePane::new(
                    window,
                    cx,
                    PaneId::Primary,
                    store.clone(),
                    primary_download.clone(),
                )
            }),
            cx.new(|cx| {
                BrowsePane::new(
                    window,
                    cx,
                    PaneId::Secondary,
                    store.clone(),
                    secondary_download.clone(),
                )
            }),
        ];
        let active_controls = store.read(cx).active_tab_id();
        let controls = [(active_controls, Self::new_controls(&store, window, cx))].into();
        let route_subscription = cx.observe(&store, |this, store, cx| {
            let route = store.read(cx).state().route();
            if route != this.last_persisted_route {
                this.last_persisted_route = route;
                settings::save_route(route);
            }
            cx.notify();
        });

        let close_store = store.clone();
        window.on_window_should_close(cx, move |window, cx| {
            let bounds = window.bounds();
            let prefs = OlyvoApp::prefs_from_bounds_and_store(
                f32::from(bounds.size.width),
                f32::from(bounds.size.height),
                close_store.read(cx),
            );
            settings::save_ui_prefs(&prefs);
            true
        });

        let bounds_subscription = cx.observe_window_bounds(window, |this, window, _cx| {
            this.last_bounds = window.bounds();
        });
        // Cmd-Q terminates the app without `windowShouldClose:` on macOS, so
        // the quit path persists the last observed size and current route too.
        let quit_subscription = cx.on_app_quit(|this, cx| {
            this.persist_ui_prefs(cx);
            async {}
        });

        // Drains service events and repaints while a task runs. This is the
        // only timer the service needs: item events wake it immediately, and
        // elapsed time advances once per second.
        let poll = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TRANSFER_POLL_INTERVAL).await;
                let update = this.update(cx, |app, cx| {
                    app.poll_transfers(cx);
                    app.poll_downloads(cx);
                });
                if update.is_err() {
                    break;
                }
            }
        });

        // The index worker answers through this poll: search results, scan
        // progress and status snapshots. 60 ms keeps a warm search inside the
        // presentation budget without touching the UI thread off-timer.
        let catalog_poll = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(CATALOG_POLL_INTERVAL).await;
                let update = this.update(cx, |app, cx| app.poll_catalog(cx));
                if update.is_err() {
                    break;
                }
            }
        });

        let mut app = Self {
            store,
            browse,
            active_controls,
            controls,
            service: TransferService::open_default(),
            downloads: DownloadService::new(),
            download_panel: None,
            history: TransferHistory::default(),
            history_generation: 0,
            last_persisted_route: initial_route,
            last_bounds: window.bounds(),
            _subscriptions: vec![route_subscription, bounds_subscription, quit_subscription],
        };
        poll.detach();
        catalog_poll.detach();
        app.refresh_history(cx);
        app
    }

    fn new_controls(
        store: &Entity<SessionStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> TabControls {
        let owner = store.read(cx).active_tab_id();
        let search_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("搜索所有云盘的文件名…")
                .default_value(store.read(cx).state().search().query().to_owned())
        });
        let add_cloud = cx.new(|cx| crate::add_cloud::AddCloudView::new(store.clone(), window, cx));
        let subscription = cx.subscribe_in(
            &search_input,
            window,
            move |this, input, event: &InputEvent, window, cx| {
                if this.store.read(cx).active_tab_id() != owner {
                    return;
                }
                match event {
                    InputEvent::Change => {
                        let value = input.read(cx).value().to_string();
                        if value != this.store.read(cx).state().search().query() {
                            this.dispatch(Command::SetSearchQuery(value), cx);
                        }
                    }
                    InputEvent::PressEnter { .. } => {
                        this.dispatch(Command::SetRoute(Route::Search), cx);
                        this.focus_search(window, cx);
                    }
                    _ => {}
                }
            },
        );
        TabControls {
            search_input,
            add_cloud,
            _search_subscription: subscription,
        }
    }

    fn sync_controls(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let active = store.active_tab_id();
        self.controls
            .retain(|id, _| store.tabs().iter().any(|tab| tab.id() == *id));
        if self.active_controls == active {
            return;
        }
        self.controls
            .entry(active)
            .or_insert_with(|| Self::new_controls(&self.store, window, cx));
        self.active_controls = active;
        if self.store.read(cx).state().route() == Route::Search {
            self.focus_search(window, cx);
        }
    }

    fn dispatch(&mut self, command: Command, cx: &mut Context<Self>) {
        self.store
            .update(cx, |store, cx| store.dispatch(command, cx));
    }

    /// Builds the persisted shape from a width, a height and the store's tab
    /// session, so the close hook (which only has the store read) and the
    /// quit path share one snapshooting rule.
    fn prefs_from_bounds_and_store(width: f32, height: f32, store: &SessionStore) -> UiPrefs {
        let tabs: Vec<TabSnapshot> = store
            .tabs()
            .iter()
            .map(|tab| {
                let state = tab.state();
                match state.route() {
                    Route::Browse => state
                        .pane(PaneId::Primary)
                        .location()
                        .map(TabSnapshot::from_browse)
                        .unwrap_or_else(|| TabSnapshot::from_route(Route::Browse)),
                    route => TabSnapshot::from_route(route),
                }
            })
            .collect();
        let active = store
            .tabs()
            .iter()
            .position(|tab| tab.id() == store.active_tab_id())
            .unwrap_or(0);
        UiPrefs::with_tabs(width, height, &tabs, active)
    }

    /// Writes the last observed window size plus every open tab (route and,
    /// for a tab left on Browse, its folder) and which tab was active. Called
    /// from both the close hook (fresh bounds) and app quit (remembered
    /// bounds); only routes and cloud paths enter the file, never secrets.
    fn persist_ui_prefs(&self, cx: &App) {
        let store = self.store.read(cx);
        let prefs = OlyvoApp::prefs_from_bounds_and_store(
            f32::from(self.last_bounds.size.width),
            f32::from(self.last_bounds.size.height),
            store,
        );
        settings::save_ui_prefs(&prefs);
    }

    /// Restores the persisted tab session: one `SessionState` per snapshot,
    /// with fresh runtime ids (TabId is never persisted), the Browse tabs back
    /// on their saved folder, and the saved active tab focused again. A
    /// snapshot that no longer parses still yields its tab at Browse root, so
    /// the count the user left is what they get back.
    fn restore_tabs(store: &mut SessionStore, prefs: &UiPrefs, cx: &mut Context<SessionStore>) {
        // Extra tabs reopen through the reducer so ids, ranges and the active
        // pointer stay in reducer-owned state (TabId is never persisted).
        for _ in prefs.tabs.iter().skip(1) {
            store.dispatch(Command::NewTab, cx);
        }
        let active_index = prefs.active_tab.min(prefs.tabs.len().saturating_sub(1));
        for (index, snapshot) in prefs.tabs.iter().enumerate() {
            let target = store.tabs().get(index).map(|tab| tab.id());
            let Some(id) = target else { continue };
            store.dispatch(Command::SelectTab { id }, cx);
            store.dispatch(Command::SetRoute(snapshot.route), cx);
            if snapshot.route == Route::Browse
                && let Some(path) = snapshot
                    .browse_path
                    .as_deref()
                    .and_then(|raw| CloudPath::parse(raw).ok())
            {
                store.dispatch(
                    Command::Navigate {
                        pane: PaneId::Primary,
                        path,
                    },
                    cx,
                );
            }
        }
        if let Some(id) = store.tabs().get(active_index).map(|tab| tab.id()) {
            store.dispatch(Command::SelectTab { id }, cx);
        }
    }

    fn active_pane(&self, cx: &App) -> PaneId {
        self.store.read(cx).state().active_pane()
    }

    fn focus_pane(&self, pane: PaneId, window: &mut Window, cx: &mut App) {
        self.browse[pane.index()].update(cx, |pane, cx| pane.focus_table(window, cx));
    }

    fn refresh_history(&mut self, cx: &mut Context<Self>) {
        self.history_generation = self.history_generation.wrapping_add(1);
        let generation = self.history_generation;
        let handle = self.service.journal_handle();
        let work = cx.background_spawn(async move { transfer_service::load_history(handle) });
        cx.spawn(async move |this, cx| {
            let history = work.await;
            let _ = this.update(cx, |app, cx| {
                if app.history_generation != generation {
                    return;
                }
                app.apply_history(history, cx);
            });
        })
        .detach();
    }

    fn apply_history(&mut self, history: TransferHistory, cx: &mut Context<Self>) {
        let snapshot = TransferSnapshot {
            total: history.records.len(),
            interrupted: history.interrupted_count(),
            resumable: history.resumable_count(),
            load_error: history.load_error.clone(),
            skipped_lines: history.skipped_lines,
            ignored_events: history.ignored_events,
            journal_path: history.journal_path.clone(),
        };
        self.history = history;
        self.dispatch(Command::SetTransferSnapshot(snapshot), cx);
    }

    /// Drains service events. Intermediate progress must repaint (item, phase
    /// and elapsed changes); a terminal task additionally refreshes the pane
    /// that still shows its destination (never a different folder the user
    /// navigated to) and reloads the journal in the background.
    fn poll_transfers(&mut self, cx: &mut Context<Self>) {
        let actions = poll_actions(self.service.poll(Instant::now()));
        if actions.refresh_history {
            self.refresh_history(cx);
            for destination in &actions.refresh_destinations {
                for pane in PaneId::ALL {
                    let shows_destination =
                        self.store.read(cx).state().pane(pane).location() == Some(destination);
                    if shows_destination {
                        self.dispatch(Command::Refresh { pane }, cx);
                    }
                }
            }
        }
        if actions.notify {
            cx.notify();
        }
    }

    fn dispatch_accounts(&mut self, command: AccountsCommand, cx: &mut Context<Self>) {
        self.dispatch(Command::Accounts(command), cx);
    }

    fn open_remote(&mut self, remote: String, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(path) = CloudPath::root(&remote) else {
            return;
        };
        let pane = self.active_pane(cx);
        self.dispatch(Command::SetRoute(Route::Browse), cx);
        self.dispatch(Command::Navigate { pane, path }, cx);
        self.focus_pane(pane, window, cx);
    }

    /// Cmd-K: the search field owns focus from every route.
    fn focus_search(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.controls[&self.active_controls]
            .search_input
            .update(cx, |input, cx| input.focus_handle(cx).focus(window, cx));
    }

    fn poll_catalog(&mut self, cx: &mut Context<Self>) {
        self.store.update(cx, |store, cx| store.poll_catalog(cx));
    }

    fn load_recent(&mut self, cx: &mut Context<Self>) {
        self.dispatch(Command::LoadRecent, cx);
    }

    fn enable_indexing(&mut self, cx: &mut Context<Self>) {
        self.store
            .update(cx, |store, cx| store.set_indexing_enabled(true, cx));
    }

    fn toggle_account_indexing(&mut self, remote: String, enabled: bool, cx: &mut Context<Self>) {
        self.store.update(cx, |store, cx| {
            store.set_account_indexing(remote, enabled, cx)
        });
    }

    fn start_index_scan(&mut self, cx: &mut Context<Self>) {
        self.store
            .update(cx, |store, cx| store.start_index_scan(cx));
    }

    fn cancel_index_scan(&mut self, cx: &mut Context<Self>) {
        self.store
            .update(cx, |store, cx| store.cancel_index_scan(cx));
    }

    /// Clearing during a scan stops the scan first; the worker then deletes
    /// the files instead of making the click wait for the listing to finish.
    fn clear_index(&mut self, cx: &mut Context<Self>) {
        self.store.update(cx, |store, cx| {
            store.cancel_index_scan(cx);
            store.clear_index(cx);
        });
    }

    fn disable_indexing(&mut self, cx: &mut Context<Self>) {
        self.store.update(cx, |store, cx| {
            store.cancel_index_scan(cx);
            store.set_indexing_enabled(false, cx);
        });
    }

    fn search_setup(&self, cx: &mut Context<Self>) -> Div {
        let state = self.store.read(cx).state();
        let remotes = state.visible_remotes();
        if remotes.is_empty() {
            return card("搜索云盘中的文件", cx)
                .child("连接云盘后，可以选择在本机索引哪些账号的文件名。")
                .child(
                    Button::new("search-add-first")
                        .primary()
                        .small()
                        .label("添加第一个云盘")
                        .on_click(
                            cx.listener(|this, _, window, cx| this.open_connection(window, cx)),
                        ),
                );
        }
        let mut panel = card("为云盘启用文件名搜索", cx)
            .child("索引保存在本机，只记录文件名、路径、大小和修改时间。选择账号后开始扫描，可在首页关闭或清除索引。");
        for remote in remotes {
            let name = olyvo_domain::account_label(&remote);
            panel = panel.child(
                Button::new(SharedString::from(format!("enable-search-{remote}")))
                    .primary()
                    .small()
                    .label(format!("为 {name} 启用文件名搜索"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.enable_indexing(cx);
                        this.toggle_account_indexing(remote.clone(), true, cx);
                        this.start_index_scan(cx);
                        this.focus_search(window, cx);
                    })),
            );
        }
        panel
    }

    fn open_connection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(
            self.store.read(cx).state().connection(),
            Connection::MissingRclone | Connection::Broken(_)
        ) {
            self.open_setup(cx);
        } else {
            self.open_add_cloud(window, cx);
        }
    }

    fn scan_handler(
        cx: &mut Context<Self>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let this = cx.entity().downgrade();
        move |_, _, cx| {
            let _ = this.update(cx, |app, cx| app.start_index_scan(cx));
        }
    }

    fn cancel_scan_handler(
        cx: &mut Context<Self>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let this = cx.entity().downgrade();
        move |_, _, cx| {
            let _ = this.update(cx, |app, cx| app.cancel_index_scan(cx));
        }
    }

    fn clear_index_handler(
        cx: &mut Context<Self>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let this = cx.entity().downgrade();
        move |_, _, cx| {
            let _ = this.update(cx, |app, cx| app.clear_index(cx));
        }
    }

    fn disable_index_handler(
        cx: &mut Context<Self>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let this = cx.entity().downgrade();
        move |_, _, cx| {
            let _ = this.update(cx, |app, cx| app.disable_indexing(cx));
        }
    }

    /// "Show in browse": the pane re-lists the parent folder; the reducer
    /// selects the name only from that fresh listing.
    fn search_reveal(&mut self, hit: SearchHit, window: &mut Window, cx: &mut Context<Self>) {
        self.dispatch(Command::SetRoute(Route::Browse), cx);
        self.dispatch(
            Command::RevealHit {
                pane: PaneId::Primary,
                hit,
            },
            cx,
        );
        self.focus_pane(PaneId::Primary, window, cx);
    }

    /// "Copy to the target pane": the parent folder is re-listed first and the
    /// request is built from that live entry, never from index metadata. The
    /// approval dialog and the transfer service still own the actual write.
    fn search_copy(&mut self, hit: SearchHit, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(source) = search_model::hit_parent_path(&hit) else {
            self.dispatch(
                Command::SetSearchNotice(Some(SearchNotice::Failure(
                    search_model::SearchActionFailure::UnsupportedAccount,
                ))),
                cx,
            );
            return;
        };
        let app = cx.entity().downgrade();
        self.choose_destination(source, window, cx, move |path, window, cx| {
            let _ = app.update(cx, |app, cx| {
                app.plan_search_copy(hit.clone(), path, window, cx)
            });
        });
    }

    fn plan_search_copy(
        &mut self,
        hit: SearchHit,
        destination: CloudPath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Ok(parent) = search_model::hit_parent_path(&hit) else {
            self.dispatch(
                Command::SetSearchNotice(Some(SearchNotice::Failure(
                    search_model::SearchActionFailure::UnsupportedAccount,
                ))),
                cx,
            );
            return;
        };
        let journal_available = self.service.journal_available();
        let this = cx.entity().downgrade();
        let work =
            cx.background_spawn(async move { crate::rclone_backend::list_location(&parent) });
        window
            .spawn(cx, async move |cx| {
                let result = work.await;
                let _ = cx.update(move |window, cx| {
                    let Some(app) = this.upgrade() else {
                        return;
                    };
                    app.update(cx, move |app, cx| {
                        let entries = match result {
                            Ok(entries) => entries,
                            Err(_) => {
                                app.dispatch(
                                    Command::SetSearchNotice(Some(SearchNotice::ListingFailed)),
                                    cx,
                                );
                                return;
                            }
                        };
                        match search_model::copy_plan_from_listing(&hit, &entries, &destination) {
                            Err(failure) => app.dispatch(
                                Command::SetSearchNotice(Some(SearchNotice::Failure(failure))),
                                cx,
                            ),
                            Ok(plan) => {
                                let request = TransferRequest {
                                    source: plan.source,
                                    destination: plan.destination,
                                    items: plan.items,
                                };
                                app.open_copy_plan(request, journal_available, window, cx);
                            }
                        }
                    });
                });
            })
            .detach();
    }

    /// Search/Recent download action. The parent folder is re-listed first;
    /// only a live file entry with a matching kind and known size can become
    /// a download plan. Cached index rows never authorize a copy.
    fn download_hit(&mut self, hit: SearchHit, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(parent) = search_model::hit_parent_path(&hit) else {
            self.show_download_failure(DownloadFailure::UnsupportedAccount, window, cx);
            return;
        };
        if hit.is_dir {
            self.show_download_failure(DownloadFailure::Directory, window, cx);
            return;
        }
        let this = cx.entity().downgrade();
        let work =
            cx.background_spawn(async move { crate::rclone_backend::list_location(&parent) });
        window
            .spawn(cx, async move |cx| {
                let result = work.await;
                let _ = cx.update(move |window, cx| {
                    let Some(app) = this.upgrade() else {
                        return;
                    };
                    app.update(cx, |app, cx| {
                        let entries = match result {
                            Ok(entries) => entries,
                            Err(_) => {
                                app.show_download_failure(
                                    DownloadFailure::ListingFailed,
                                    window,
                                    cx,
                                );
                                return;
                            }
                        };
                        match download_from_live_entry(&hit, &entries) {
                            Ok(plan) => app.start_download(plan, window, cx),
                            Err(failure) => app.show_download_failure(failure, window, cx),
                        }
                    });
                });
            })
            .detach();
    }

    /// Browse download action. The selection comes from the visible live
    /// listing, but it is still checked for kind before a worker is started.
    fn browse_download(
        &mut self,
        parent: CloudPath,
        entry: olyvo_domain::CloudEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match download_from_selection(&parent, &entry) {
            Ok(plan) => self.start_download(plan, window, cx),
            Err(failure) => self.show_download_failure(failure, window, cx),
        }
    }

    /// Starts the worker and opens the observed dialog. A failed start has no
    /// running task and shows the actionable template instead.
    fn start_download(
        &mut self,
        plan: crate::download_model::DownloadPlan,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.downloads.start(plan) {
            Ok(id) => {
                let snapshot = self
                    .downloads
                    .tasks()
                    .find(|task| task.id == id)
                    .expect("started download has a snapshot")
                    .clone();
                self.open_download_panel(id, snapshot, window, cx);
            }
            Err(failure) => self.show_download_failure(failure, window, cx),
        }
    }

    fn open_download_panel(
        &mut self,
        id: DownloadId,
        snapshot: DownloadSnapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cancel_owner = cx.entity().downgrade();
        let open_owner = cx.entity().downgrade();
        let handle = download_dialog::open_download_dialog(
            window,
            cx,
            snapshot,
            move |download_id, cx: &mut App| {
                let _ = cancel_owner.update(cx, |app, _| {
                    app.downloads.cancel(download_id);
                });
            },
            move |snapshot, window, cx| {
                let result = crate::download_model::DownloadResult {
                    name: snapshot.name.clone(),
                    path: snapshot.path.clone(),
                    bytes: snapshot.bytes,
                };
                let failure = crate::download_service::open_with_default_app(&result).err();
                if let Some(failure) = failure {
                    let id = snapshot.id;
                    let _ = open_owner.update(cx, |app, cx| {
                        app.record_download_failure(id, failure, window, cx);
                    });
                }
            },
        );
        self.download_panel = Some((id, handle));
    }

    /// An `open` failure is reported on the same still-open panel so the user
    /// can copy the exact temporary path shown there.
    fn record_download_failure(
        &mut self,
        id: DownloadId,
        failure: DownloadFailure,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The service snapshot is authoritative: later polls must not restore
        // the stale Finished state over this actionable failure.
        self.downloads.record_failure(id, failure);
        if let Some((panel_id, handle)) = &self.download_panel
            && *panel_id == id
            && let Some(snapshot) = self.downloads.tasks().find(|task| task.id == id)
        {
            download_dialog::update_panel(handle, snapshot.clone(), cx);
        }
        cx.notify();
    }

    /// Failures before a worker exists have no task to observe; a small
    /// informational dialog is enough and still uses the action vocabulary.
    fn show_download_failure(
        &self,
        failure: DownloadFailure,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = cx;
        let snapshot = DownloadSnapshot {
            id: 0,
            name: String::new(),
            state: DownloadState::Failed(failure),
            run_dir: std::path::PathBuf::new(),
            path: std::path::PathBuf::new(),
            bytes: None,
            copied_bytes: None,
            cancelling: false,
            elapsed_secs: 0,
            started: Instant::now(),
        };
        let handle = download_dialog::open_download_dialog(
            window,
            cx,
            snapshot,
            |_, _| {},
            move |_, _, _| {},
        );
        let _ = handle;
    }

    /// Drains download events, updates the observed panel and repaints while
    /// a copy runs. Called on the same timer as transfer polling.
    fn poll_downloads(&mut self, cx: &mut Context<Self>) {
        let report = self.downloads.poll(Instant::now());
        if report.changed {
            cx.notify();
        }
        if let Some((id, panel)) = &self.download_panel {
            if let Some(snapshot) = self.downloads.tasks().find(|task| task.id == *id) {
                download_dialog::update_panel(panel, snapshot.clone(), cx);
            }
            let finished = report.finished.iter().any(|task| task.id == *id);
            if finished && !self.downloads.tasks().any(|task| task.id == *id) {
                self.download_panel = None;
            }
        }
    }

    /// Read-only "copy path": writes the cloud path to the clipboard without a
    /// network or filesystem access.
    fn search_copy_path(&mut self, hit: SearchHit, cx: &mut Context<Self>) {
        match search_model::hit_cloud_path(&hit) {
            Ok(path) => {
                cx.write_to_clipboard(ClipboardItem::new_string(path.to_string()));
                self.dispatch(Command::SetSearchNotice(Some(SearchNotice::PathCopied)), cx);
            }
            Err(_) => self.dispatch(
                Command::SetSearchNotice(Some(SearchNotice::Failure(
                    search_model::SearchActionFailure::UnsupportedAccount,
                ))),
                cx,
            ),
        }
    }

    fn search_hit_actions(&self, cx: &mut Context<Self>) -> search_view::HitActions {
        let reveal = {
            let this = cx.entity().downgrade();
            Rc::new(move |hit: SearchHit, window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |app, cx| app.search_reveal(hit, window, cx));
            })
        };
        let copy = {
            let this = cx.entity().downgrade();
            Rc::new(move |hit: SearchHit, window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |app, cx| app.search_copy(hit, window, cx));
            })
        };
        let copy_path = {
            let this = cx.entity().downgrade();
            Rc::new(move |hit: SearchHit, _window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |app, cx| app.search_copy_path(hit, cx));
            })
        };
        let download = {
            let this = cx.entity().downgrade();
            Rc::new(move |hit: SearchHit, window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |app, cx| app.download_hit(hit, window, cx));
            })
        };
        search_view::HitActions {
            reveal,
            copy,
            copy_path,
            download,
        }
    }

    fn open_copy_plan(
        &mut self,
        request: TransferRequest,
        journal_available: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.entity().downgrade();
        copy_plan::open_copy_plan(
            window,
            cx,
            request,
            journal_available,
            move |approved, capabilities, _window, cx| {
                Self::start_approved(&this, approved, capabilities, cx)
            },
        );
    }

    /// Narrow copy adapter: the session resolves source, destination and items;
    /// the approval dialog shows the per-file plan and the app-owned service
    /// owns the run from approval onward.
    fn open_copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(selection) = self.store.read(cx).state().copy_selection() else {
            return;
        };
        let owner = cx.entity().downgrade();
        self.choose_destination(
            selection.source.clone(),
            window,
            cx,
            move |destination, window, cx| {
                let _ = owner.update(cx, |app, cx| {
                    let request = TransferRequest {
                        source: selection.source.clone(),
                        destination,
                        items: selection.items.clone(),
                    };
                    app.open_copy_plan(request, app.service.journal_available(), window, cx);
                });
            },
        );
    }

    fn choose_destination(
        &self,
        source: CloudPath,
        window: &mut Window,
        cx: &mut Context<Self>,
        choose: impl Fn(CloudPath, &mut Window, &mut App) + 'static,
    ) {
        let state = self.store.read(cx).state();
        crate::destination_picker::open(
            source,
            state.visible_remotes(),
            state.copy_destination().cloned(),
            window,
            cx,
            choose,
        );
    }

    fn start_approved(
        owner: &WeakEntity<Self>,
        approved: olyvo_transfer::ApprovedTransfer,
        capabilities: crate::transfer_service::TransferCapabilities,
        cx: &mut App,
    ) -> Result<(), SharedString> {
        let Some(app) = owner.upgrade() else {
            return Err(SharedString::from("窗口正在关闭，未开始复制。"));
        };
        app.update(cx, |app, cx| {
            let result = app
                .service
                .start_with_capabilities(approved, RcloneBackend::new(), Some(capabilities))
                .map(|_| ())
                .map_err(|failure| SharedString::from(failure.message()));
            cx.notify();
            result
        })
    }

    fn open_transfer_center(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        let history = self.history.clone();
        let journal_available = self.service.journal_available();
        transfers::open_transfer_center(window, cx, history, move |record, window, cx| {
            window.close_dialog(cx);
            let request = TransferRequest {
                source: record.source.clone(),
                destination: record.destination.clone(),
                items: transfers::retry_preview_items(&record),
            };
            let this = this.clone();
            copy_plan::open_copy_plan(
                window,
                cx,
                request,
                journal_available,
                move |approved, capabilities, _window, cx| {
                    Self::start_approved(&this, approved, capabilities, cx)
                },
            );
        });
    }

    /// Re-opens the approval dialog for a dock task. The request is built from
    /// the roots the user already approved, and planning re-lists the
    /// destination, so nothing is written from the receipt or stale history.
    fn retry_task(&mut self, task: TaskSnapshot, window: &mut Window, cx: &mut Context<Self>) {
        let Some(request) = retry_request_from_task(&task) else {
            return;
        };
        let journal_available = self.service.journal_available();
        self.open_copy_plan(request, journal_available, window, cx);
    }

    fn open_task_receipt(
        &mut self,
        task: TaskSnapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let owner = cx.entity().downgrade();
        let retry_task = task.clone();
        let retry: receipt::RetryHandler = Rc::new(move |window, cx| {
            let task = retry_task.clone();
            let _ = owner.update(cx, |app, cx| app.retry_task(task, window, cx));
        });
        receipt::open_receipt(window, cx, task, Some(retry));
    }

    /// Navigates to the destination folder; it never selects or opens an item
    /// from a cached listing.
    fn show_task_destination(
        &mut self,
        task: &TaskSnapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(Command::SetRoute(Route::Browse), cx);
        let pane = self.active_pane(cx);
        self.dispatch(
            Command::Navigate {
                pane,
                path: task.destination.clone(),
            },
            cx,
        );
        self.focus_pane(pane, window, cx);
    }

    /// Cmd-. cancels the most recent running task. It reports cancellation
    /// only when the engine confirms the child was killed and reaped.
    fn cancel_active_transfer(&mut self, cx: &mut Context<Self>) {
        let tasks: Vec<TaskSnapshot> = self.service.tasks().cloned().collect();
        if let Some(id) = cancel_candidate(&tasks) {
            self.service.cancel(id);
            cx.notify();
        }
    }

    fn retry_latest_transfer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tasks: Vec<TaskSnapshot> = self.service.tasks().cloned().collect();
        let Some(task) = retry_candidate(&tasks).cloned() else {
            return;
        };
        self.retry_task(task, window, cx);
    }

    fn route_title(&self, cx: &App) -> (SharedString, Option<SharedString>) {
        let state = self.store.read(cx).state();
        let route = state.route();
        let subtitle = match route {
            Route::Setup => Some(SharedString::from("首次配置与添加云盘")),
            Route::AddCloud => Some(SharedString::from(
                "全部 rclone 后端 · 本地草稿，不会自动写入",
            )),
            Route::Browse => state
                .active()
                .location()
                .map(|path| SharedString::from(path.to_string()))
                .or_else(|| Some(SharedString::from("从侧栏选择云盘"))),
            Route::Home => Some(SharedString::from("所有云盘，一个空间")),
            Route::Search => Some(SharedString::from("文件名搜索 · 结果按账号分组")),
            Route::Accounts => Some(SharedString::from("由本机 rclone 提供")),
            Route::Recent => Some(SharedString::from("索引最近文件与本地复制记录")),
            Route::Transfers => Some(SharedString::from("本地复制记录")),
            Route::Settings => Some(SharedString::from("外观与 rclone 环境")),
        };
        (SharedString::from(route.label()), subtitle)
    }

    /// The custom title bar hosts the in-app tab strip. The macOS traffic
    /// lights occupy the left 80 px; the tabs begin after them and the rest of
    /// the strip stays a drag handle. The product name lives once, in the
    /// sidebar header, so it is not repeated here.
    fn render_title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (tabs, active_id, at_cap) = {
            let store = self.store.read(cx);
            let tabs = store
                .tabs()
                .iter()
                .map(|tab| (tab.id(), tab.title()))
                .collect::<Vec<_>>();
            let active_id = store.active_tab_id();
            let at_cap = tabs.len() >= MAX_TABS;
            (tabs, active_id, at_cap)
        };
        let this = cx.entity().downgrade();

        let tab_strip = TabBar::new("olyvo-titlebar-tabs")
            .folder()
            .xsmall()
            .selected_index(
                tabs.iter()
                    .position(|(id, _)| *id == active_id)
                    .unwrap_or(0),
            )
            .max_width(px(180.))
            .on_click({
                let this = this.clone();
                move |ix, _, cx| {
                    let _ = this.upgrade().map(|app| {
                        app.update(cx, |app, cx| {
                            let id = app.store.read(cx).tabs().get(*ix).map(|tab| tab.id());
                            if let Some(id) = id {
                                app.dispatch(Command::SelectTab { id }, cx);
                            }
                        })
                    });
                }
            })
            .when_some(
                Some(
                    tabs.iter()
                        .map(|(id, title)| {
                            let this = this.clone();
                            let id = *id;
                            let is_active = id == active_id;
                            Tab::new().label(title.clone()).selected(is_active).when(
                                is_active || tabs.len() > 1,
                                |tab| {
                                    tab.suffix(
                                        Button::new(SharedString::from(format!(
                                            "tab-close-{id:?}"
                                        )))
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::X)
                                        .tooltip("关闭标签页")
                                        .on_click({
                                            let this = this.clone();
                                            move |_, _, cx| {
                                                let _ = this.upgrade().map(|app| {
                                                    app.update(cx, |app, cx| {
                                                        app.dispatch(Command::CloseTab { id }, cx);
                                                    })
                                                });
                                            }
                                        }),
                                    )
                                },
                            )
                        })
                        .collect::<Vec<_>>(),
                ),
                |bar, children| {
                    let mut bar = bar;
                    for child in children {
                        bar = bar.child(child);
                    }
                    bar
                },
            )
            .suffix(
                Button::new("tab-new")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Plus)
                    .disabled(at_cap)
                    .tooltip(if at_cap {
                        SharedString::from(format!("最多 {MAX_TABS} 个标签页"))
                    } else {
                        SharedString::from("新建标签页（⌘T）")
                    })
                    .on_click({
                        let this = this.clone();
                        move |_, _, cx| {
                            let _ = this.upgrade().map(|app| {
                                app.update(cx, |app, cx| {
                                    app.dispatch(Command::NewTab, cx);
                                })
                            });
                        }
                    }),
            );

        TitleBar::new().child(tab_strip)
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (route, remotes, active_remote, connection_hint) = {
            let state = self.store.read(cx).state();
            let active_remote = state
                .active()
                .location()
                .map(|path| path.remote().to_owned());
            let hint = match state.connection() {
                Connection::Probing => "正在检测...",
                Connection::Ready if state.visible_remotes().is_empty() => "尚未配置云盘",
                Connection::Ready => "",
                Connection::MissingRclone => "未检测到 rclone",
                Connection::Broken(_) => "rclone 暂不可用",
                Connection::NoRemotes => "尚未配置云盘",
            };
            (state.route(), state.visible_remotes(), active_remote, hint)
        };

        let mut nav = SidebarGroup::new("导航");
        nav = nav.child(
            SidebarMenuItem::new("添加云盘")
                .icon(Icon::new(IconName::WandSparkles).small())
                .active(matches!(route, Route::Setup | Route::AddCloud))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_connection(window, cx);
                })),
        );
        for (label, icon, destination) in NAV_ITEMS {
            nav = nav.child(
                SidebarMenuItem::new(label)
                    .icon(Icon::new(icon).small())
                    .active(route == destination)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.dispatch(Command::SetRoute(destination), cx);
                    })),
            );
        }

        let mut locations = SidebarGroup::new("存储位置");
        if !remotes.is_empty() {
            for remote in remotes {
                let active =
                    route == Route::Browse && active_remote.as_deref() == Some(remote.as_str());
                let name = remote.clone();
                locations = locations.child(
                    SidebarMenuItem::new(olyvo_domain::account_label(&remote))
                        .icon(Icon::new(IconName::Cloud).small())
                        .active(active)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_remote(name.clone(), window, cx);
                        })),
                );
            }
        } else {
            locations = locations.child(SidebarMenuItem::new(connection_hint).disable(true));
        }

        let (connection_label, connection_color) =
            crate::store::connection_label(self.store.read(cx).state().connection(), cx);

        Sidebar::new("olyvo-sidebar")
            .w(SIDEBAR_WIDTH)
            .collapsible(false)
            .header(
                v_flex()
                    .gap_1()
                    .child(div().text_lg().font_semibold().child("Olyvo"))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.sidebar_foreground.opacity(0.7))
                            .child("本地优先的多云盘空间"),
                    ),
            )
            .child(nav)
            .child(locations)
            .footer(
                v_flex()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.sidebar_foreground.opacity(0.7))
                            .child("复制不覆盖 · 不删除"),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(div().size(px(6.)).rounded_full().bg(connection_color))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.sidebar_foreground.opacity(0.8))
                                    .child(connection_label),
                            ),
                    ),
            )
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (route, layout, inspector_open, copy_state, busy, title, subtitle) = {
            let state = self.store.read(cx).state();
            (
                state.route(),
                state.pane_layout(),
                state.inspector_open(),
                state.copy_selection(),
                state.connection() == &Connection::Probing
                    || state.active().is_loading()
                    || state.pane(state.destination()).is_loading(),
                self.route_title(cx).0,
                self.route_title(cx).1,
            )
        };
        let copy_tooltip = match &copy_state {
            Ok(_) => SharedString::from("选择目标文件夹，然后预览要复制的项目"),
            Err(reason) => SharedString::from(reason.message()),
        };

        let mut copy_button = Button::new("toolbar-copy")
            .primary()
            .small()
            .icon(IconName::Copy)
            .label("复制到…")
            .disabled(copy_state.is_err())
            .tooltip(copy_tooltip);
        if copy_state.is_ok() {
            copy_button =
                copy_button.on_click(cx.listener(|this, _, window, cx| this.open_copy(window, cx)));
        }

        h_flex()
            .h(TOOLBAR_HEIGHT)
            .flex_shrink_0()
            .px_3()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(theme.border)
            .child(
                Icon::new(route_icon(route))
                    .small()
                    .text_color(theme.muted_foreground),
            )
            .child(div().text_sm().font_semibold().child(title))
            .when_some(subtitle, |this, subtitle| {
                this.child(
                    div()
                        .min_w_0()
                        .max_w(px(420.))
                        .truncate()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(subtitle),
                )
            })
            .when(busy, |this| this.child(Spinner::new().small()))
            .child(div().flex_1())
            .when(route == Route::Browse, |this| {
                this.child(
                    Button::new("toolbar-two-pane")
                        .ghost()
                        .small()
                        .icon(IconName::Columns2)
                        .label("双栏")
                        .selected(layout == PaneLayout::TwoPane)
                        .tooltip("双栏：选择复制目标；选择在切换布局后保留")
                        .on_click(cx.listener(|this, _, _, cx| this.on_action_toggle_two_pane(cx))),
                )
                .child(
                    Button::new("toolbar-inspector")
                        .ghost()
                        .small()
                        .icon(IconName::PanelRightOpen)
                        .label("详情")
                        .selected(inspector_open)
                        .tooltip("显示或隐藏详情面板")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dispatch(Command::ToggleInspector, cx);
                        })),
                )
                .child(copy_button)
            })
            .child(
                Button::new("toolbar-help")
                    .ghost()
                    .small()
                    .icon(IconName::BookOpen)
                    .label("帮助")
                    .on_click(cx.listener(|_, _, window, cx| crate::help::open_help(window, cx))),
            )
    }

    fn render_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let snapshot = {
            let state = self.store.read(cx).state();
            state.interrupted_banner().cloned()
        }?;
        Some(
            h_flex()
                .w_full()
                .flex_shrink_0()
                .p_3()
                .gap_2()
                .items_center()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(
                    Alert::warning(
                        "interrupted-transfers",
                        format!(
                            "上次有 {} 个复制任务被中断（应用在复制过程中退出）。已复制的项目可能已存在，重试会跳过同名文件，不会覆盖。",
                            snapshot.interrupted
                        ),
                    )
                    .title("有复制任务中断"),
                )
                .child(div().flex_1())
                .child(
                    Button::new("view-interrupted-transfers")
                        .small()
                        .label("查看记录")
                        .on_click(
                            cx.listener(|this, _, window, cx| this.open_transfer_center(window, cx)),
                        ),
                )
                .child(
                    Button::new("dismiss-interrupted-transfers")
                        .small()
                        .ghost()
                        .icon(IconName::X)
                        .tooltip("暂时隐藏；新的中断会再次提示")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dispatch(Command::DismissInterruptedBanner, cx);
                        })),
                )
                .into_any_element(),
        )
    }

    fn render_route(&mut self, cx: &mut Context<Self>) -> AnyElement {
        match self.store.read(cx).state().route() {
            Route::Browse => self.render_browse(cx),
            Route::Setup => self.render_setup(cx),
            Route::AddCloud => self.render_add_cloud(cx),
            Route::Home => self.render_home(cx),
            Route::Search => self.render_search(cx),
            Route::Accounts => self.render_accounts(cx),
            Route::Recent => self.render_recent(cx),
            Route::Transfers => self.render_transfers(cx),
            Route::Settings => self.render_settings(cx),
        }
    }

    fn render_browse(&self, cx: &mut Context<Self>) -> AnyElement {
        let connection = self.store.read(cx).state().connection().clone();
        match connection {
            Connection::Ready => self.render_panes(cx),
            Connection::Probing => self.render_probing(cx),
            Connection::MissingRclone | Connection::NoRemotes | Connection::Broken(_) => {
                self.render_setup(cx)
            }
        }
    }

    fn open_setup(&mut self, cx: &mut Context<Self>) {
        self.dispatch(Command::Setup(SetupCommand::Open), cx);
        self.dispatch(Command::SetRoute(Route::Setup), cx);
    }

    fn open_add_cloud(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.controls[&self.active_controls]
            .add_cloud
            .update(cx, |view, cx| view.open(window, cx));
        self.dispatch(Command::SetRoute(Route::AddCloud), cx);
    }

    fn render_add_cloud(&self, _cx: &mut Context<Self>) -> AnyElement {
        self.controls[&self.active_controls]
            .add_cloud
            .clone()
            .into_any_element()
    }

    fn dispatch_setup(&mut self, command: SetupCommand, cx: &mut Context<Self>) {
        self.dispatch(Command::Setup(command), cx);
    }

    fn setup_open_remote(&mut self, remote: String, window: &mut Window, cx: &mut Context<Self>) {
        self.open_remote(remote, window, cx);
    }

    fn setup_enable_indexing(&mut self, cx: &mut Context<Self>) {
        self.enable_indexing(cx);
    }

    fn render_panes(&self, cx: &mut Context<Self>) -> AnyElement {
        let (layout, inspector_open, active) = {
            let state = self.store.read(cx).state();
            (
                state.pane_layout(),
                state.inspector_open(),
                state.active_pane(),
            )
        };
        let primary = self.render_pane_slot(PaneId::Primary, active, layout, cx);
        let secondary = self.render_pane_slot(PaneId::Secondary, active, layout, cx);
        let panes: AnyElement = match layout {
            PaneLayout::Single => primary,
            PaneLayout::TwoPane => h_resizable("browse-split")
                .child(
                    resizable_panel()
                        .size_range(px(300.)..px(4000.))
                        .child(primary),
                )
                .child(
                    resizable_panel()
                        .size_range(px(300.)..px(4000.))
                        .child(secondary),
                )
                .into_any_element(),
        };

        h_flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(div().flex_1().min_w_0().h_full().child(panes))
            .when(inspector_open, |this| this.child(self.render_inspector(cx)))
            .into_any_element()
    }

    fn render_pane_slot(
        &self,
        pane: PaneId,
        active: PaneId,
        layout: PaneLayout,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let is_active = active == pane;
        div()
            .id(SharedString::from(format!("pane-slot-{}", pane.key())))
            .size_full()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .when(layout == PaneLayout::TwoPane, |this| {
                this.border_1().border_color(if is_active {
                    theme.primary
                } else {
                    theme.border
                })
            })
            .capture_any_mouse_down(cx.listener(move |this, _, _, cx| {
                this.dispatch(Command::SetActivePane(pane), cx);
            }))
            .child(self.browse[pane.index()].clone())
            .into_any_element()
    }

    fn render_inspector(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (selection, copy_state) = {
            let state = self.store.read(cx).state();
            (
                state
                    .active()
                    .selection_entries_with_path()
                    .map(|(path, entries)| (path.clone(), entries)),
                state.copy_selection(),
            )
        };
        let mut panel = v_flex()
            .id("inspector")
            .w(INSPECTOR_WIDTH)
            .h_full()
            .flex_shrink_0()
            .gap_3()
            .p_3()
            .overflow_y_scroll()
            .border_l_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .text_color(theme.foreground)
                            .child("详情"),
                    )
                    .child(
                        Button::new("inspector-close")
                            .ghost()
                            .compact()
                            .icon(IconName::X)
                            .tooltip("关闭详情")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dispatch(Command::SetInspector(false), cx);
                            })),
                    ),
            );

        match selection {
            Some((path, entries)) if entries.len() == 1 => {
                let entry = &entries[0];
                let type_value = if entry.is_dir {
                    SharedString::from("文件夹")
                } else {
                    match entry.mime_type.as_deref() {
                        Some(mime) if !mime.is_empty() => {
                            SharedString::from(format!("文件 · {mime}"))
                        }
                        _ => SharedString::from("文件"),
                    }
                };
                panel = panel
                    .child(detail_row(
                        "名称",
                        SharedString::from(entry.name.as_str()),
                        cx,
                    ))
                    .child(detail_row("类型", type_value, cx))
                    .child(detail_row(
                        "大小",
                        entry
                            .bytes
                            .map(human_bytes)
                            .unwrap_or_else(|| SharedString::from("—")),
                        cx,
                    ))
                    .child(detail_row(
                        "修改时间",
                        entry
                            .modified_at
                            .as_deref()
                            .map(format_modified)
                            .unwrap_or_else(|| SharedString::from("—")),
                        cx,
                    ))
                    .child(detail_row("位置", SharedString::from(path.to_string()), cx));
            }
            Some((path, entries)) if entries.len() > 1 => {
                let total = entries
                    .iter()
                    .try_fold(0_u64, |sum, entry| entry.bytes.map(|bytes| sum + bytes));
                panel = panel
                    .child(detail_row(
                        "已选择",
                        SharedString::from(format!("{} 项", entries.len())),
                        cx,
                    ))
                    .child(detail_row(
                        "名称",
                        SharedString::from(
                            entries
                                .iter()
                                .take(4)
                                .map(|entry| entry.name.as_str())
                                .collect::<Vec<_>>()
                                .join("、"),
                        ),
                        cx,
                    ))
                    .child(detail_row(
                        "合计大小",
                        total
                            .map(human_bytes)
                            .unwrap_or_else(|| SharedString::from("包含文件夹，大小未知")),
                        cx,
                    ))
                    .child(detail_row("位置", SharedString::from(path.to_string()), cx))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "复制将包含全部 {} 个选中项；同名文件会被跳过。",
                                entries.len()
                            )),
                    );
            }
            _ => {
                panel = panel.child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child("选择一个文件查看详情"),
                );
            }
        }

        let mut copy_button = Button::new("inspector-copy")
            .primary()
            .small()
            .icon(IconName::Copy)
            .label("复制到另一栏")
            .disabled(copy_state.is_err());
        match &copy_state {
            Ok(_) => {
                copy_button = copy_button
                    .on_click(cx.listener(|this, _, window, cx| this.open_copy(window, cx)));
            }
            Err(reason) => {
                copy_button = copy_button.tooltip(SharedString::from(reason.message()));
            }
        }
        if let Err(reason) = copy_state {
            panel = panel.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(SharedString::from(reason.message())),
            );
        }
        panel
            .child(copy_button)
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("复制只写入目标位置，同名文件默认跳过；不会覆盖、删除或移动任何文件。"),
            )
            .into_any_element()
    }

    fn render_home(&self, cx: &mut Context<Self>) -> AnyElement {
        let (
            connection,
            version,
            remotes,
            snapshot,
            phase,
            scanning,
            last_scan,
            index_failure,
            transfers_total,
            interrupted,
            active,
            search,
            recent,
        ) = {
            let state = self.store.read(cx).state();
            (
                crate::store::connection_label(state.connection(), cx).0,
                state
                    .rclone_version()
                    .map(SharedString::from)
                    .unwrap_or_else(|| SharedString::from("未检测到")),
                state.visible_remotes(),
                state.index_snapshot().clone(),
                state.index_phase(),
                state.scanning().cloned(),
                state
                    .last_scan()
                    .map(|(remote, outcome)| (remote.to_owned(), outcome)),
                state.index_failure(),
                state.transfer_snapshot().total,
                state.transfer_snapshot().interrupted,
                self.service.active_count(),
                state.search().clone(),
                state.recent().clone(),
            )
        };

        let mut page = page("home", "首页", "所有云盘，一个空间", cx)
            .child(search_view::hero_search_field(
                &self.controls[&self.active_controls].search_input,
                false,
                cx,
            ))
            .child(
                h_flex()
                    .w_full()
                    .justify_center()
                    .child(
                        h_flex()
                            .w_full()
                            .max_w(SEARCH_MAX_WIDTH)
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(
                                        "⌘K 随时聚焦搜索；输入文件名的一部分即可，中文两个字符也能搜索。",
                                    ),
                            )
                            .child(
                                Button::new("home-search")
                                    .ghost()
                                    .small()
                                    .icon(IconName::Search)
                                    .label("打开搜索")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.dispatch(Command::SetRoute(Route::Search), cx);
                                    })),
                            ),
                    ),
            );

        if snapshot.enabled && !search.query().trim().is_empty() {
            let (line, retry, show_results) = match search.status() {
                SearchStatus::Loading | SearchStatus::Debouncing => {
                    (Some("正在搜索…".to_owned()), false, false)
                }
                SearchStatus::Error => (
                    Some(
                        search
                            .error()
                            .map(|failure| failure.message().to_owned())
                            .unwrap_or_else(|| "搜索失败。".to_owned()),
                    ),
                    true,
                    false,
                ),
                SearchStatus::Ready => {
                    let results = search.results();
                    if results.is_none_or(|results| results.is_empty()) {
                        (Some("没有匹配的文件名。".to_owned()), false, false)
                    } else {
                        (
                            Some(format!(
                                "找到 {} 个匹配结果。",
                                results.map(|results| results.hit_count).unwrap_or(0)
                            )),
                            false,
                            true,
                        )
                    }
                }
                SearchStatus::Idle => (None, false, false),
            };
            if let Some(line) = line {
                let mut row = h_flex().w_full().gap_2().items_center().child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(SharedString::from(line)),
                );
                if retry {
                    row = row.child(
                        Button::new("home-search-retry")
                            .ghost()
                            .small()
                            .icon(IconName::RefreshCw)
                            .label("重试")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dispatch(Command::RetrySearch, cx);
                            })),
                    );
                }
                if show_results {
                    row = row.child(
                        Button::new("home-search-results")
                            .ghost()
                            .small()
                            .icon(IconName::Search)
                            .label("查看结果")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dispatch(Command::SetRoute(Route::Search), cx);
                            })),
                    );
                }
                page = page.child(row);
            }
        }

        if let Some((action, failure)) = index_failure {
            page = page.child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_center()
                    .child(
                        div().flex_1().min_w_0().child(
                            Alert::error(
                                "home-index-error",
                                SharedString::from(action.message(failure)),
                            )
                            .title("索引操作失败"),
                        ),
                    )
                    .child(
                        Button::new("home-index-error-dismiss")
                            .ghost()
                            .small()
                            .icon(IconName::X)
                            .label("知道了")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dispatch(Command::DismissIndexFailure, cx);
                            })),
                    ),
            );
        }

        if snapshot.enabled {
            let actions = search_view::IndexActions {
                scan: Rc::new(Self::scan_handler(cx)),
                cancel: Rc::new(Self::cancel_scan_handler(cx)),
                clear: Rc::new(Self::clear_index_handler(cx)),
                disable: Rc::new(Self::disable_index_handler(cx)),
            };
            page = page.child(search_view::index_status_panel(
                &snapshot,
                phase,
                scanning.as_ref(),
                last_scan
                    .as_ref()
                    .map(|(remote, outcome)| (remote.as_str(), *outcome)),
                cx,
                &actions,
            ));
        } else {
            page = page.child(self.search_setup(cx));
        }

        let mut accounts = card("账号与索引", cx);
        if remotes.is_empty() {
            accounts = accounts.child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child("已连接的云盘会显示在这里。"),
            );
            accounts = accounts.child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("home-recheck-empty")
                            .primary()
                            .small()
                            .icon(IconName::RefreshCw)
                            .label("重新检测")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dispatch(Command::Probe, cx);
                            })),
                    )
                    .child(
                        Button::new("home-open-setup")
                            .ghost()
                            .small()
                            .label("打开配置向导")
                            .on_click(cx.listener(|this, _, _, cx| this.open_setup(cx))),
                    ),
            );
        } else {
            for remote in remotes {
                let account = snapshot.account_or_default(&remote);
                let allow_toggle = snapshot.enabled && scanning.is_none();
                let enabled_now = account.enabled;
                let toggle_remote = remote.clone();
                let toggle_owner = cx.entity().downgrade();
                accounts = accounts.child(search_view::account_index_row(
                    &account,
                    allow_toggle,
                    cx,
                    move |_, _, cx: &mut App| {
                        let _ = toggle_owner.update(cx, |app, cx| {
                            app.toggle_account_indexing(toggle_remote.clone(), !enabled_now, cx)
                        });
                    },
                    {
                        let browse_remote = remote.clone();
                        let browse_owner = cx.entity().downgrade();
                        move |_, window: &mut Window, cx: &mut App| {
                            let _ = browse_owner.update(cx, |app, cx| {
                                app.open_remote(browse_remote.clone(), window, cx)
                            });
                        }
                    },
                ));
            }
        }
        page = page.child(accounts);

        if snapshot.enabled && matches!(recent.status(), crate::session::RecentStatus::Idle) {
            cx.spawn(async move |this, cx| {
                let _ = this.update(cx, |app, cx| app.load_recent(cx));
            })
            .detach();
        }
        let mut recent_files = card("最近修改的文件", cx);
        let recent_actions = self.search_hit_actions(cx);
        if snapshot.enabled {
            match recent.status() {
                crate::session::RecentStatus::Loading => {
                    recent_files = recent_files.child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .p_2()
                            .child(Spinner::new().small())
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(cx.theme().muted_foreground)
                                    .child("正在读取本地索引的最近文件…"),
                            ),
                    );
                }
                crate::session::RecentStatus::Error => {
                    let message = recent
                        .error()
                        .map(|failure| failure.message().to_owned())
                        .unwrap_or_else(|| "无法读取最近文件。".to_owned());
                    recent_files = recent_files
                        .child(Alert::error("home-recent-error", message).title("最近文件不可用"));
                }
                crate::session::RecentStatus::Ready => {
                    if let Some(results) = recent.results() {
                        recent_files = recent_files
                            .child(search_view::recent_flags(results, cx))
                            .child(search_view::recent_index_list(
                                results,
                                &recent_actions,
                                true,
                                cx,
                            ));
                    }
                }
                crate::session::RecentStatus::Idle => {}
            }
        } else {
            recent_files = recent_files.child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(
                        "索引关闭时不显示索引快照；下面的“最近复制”是本地复制记录，两者不会混合。",
                    ),
            );
        }
        page = page.child(recent_files);

        page = page.child(
            card("最近复制", cx)
                .child(search_view::recent_list(
                    &self.history.records,
                    RECENT_HOME_LIMIT,
                    cx,
                ))
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("home-recent")
                                .ghost()
                                .small()
                                .icon(IconName::Clock)
                                .label("查看最近")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dispatch(Command::SetRoute(Route::Recent), cx);
                                })),
                        )
                        .child(
                            Button::new("home-transfers")
                                .ghost()
                                .small()
                                .icon(IconName::ListChecks)
                                .label("传输记录")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_transfer_center(window, cx)
                                })),
                        ),
                ),
        );

        page = page.child(
            h_flex()
                .w_full()
                .items_start()
                .gap_4()
                .flex_wrap()
                .child(
                    card("rclone", cx)
                        .child(settings::info_row("状态", connection, cx))
                        .child(settings::info_row("版本", version, cx))
                        .child(
                            Button::new("home-recheck")
                                .ghost()
                                .small()
                                .icon(IconName::RefreshCw)
                                .label("重新检测")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dispatch(Command::Probe, cx);
                                })),
                        ),
                )
                .child(
                    card("传输", cx)
                        .child(settings::info_row(
                            "进行中",
                            SharedString::from(active.to_string()),
                            cx,
                        ))
                        .child(settings::info_row(
                            "记录",
                            SharedString::from(transfers_total.to_string()),
                            cx,
                        ))
                        .child(settings::info_row(
                            "中断",
                            SharedString::from(interrupted.to_string()),
                            cx,
                        )),
                ),
        );
        page.into_any_element()
    }

    fn render_search(&self, cx: &mut Context<Self>) -> AnyElement {
        let (snapshot, phase, scanning, search, notice) = {
            let state = self.store.read(cx).state();
            (
                state.index_snapshot().clone(),
                state.index_phase(),
                state.scanning().cloned(),
                state.search().clone(),
                state.search().notice(),
            )
        };
        let query_empty = search.query().trim().is_empty();
        let mut page = page("search", "搜索", "文件名搜索 · 结果按账号分组", cx)
            .child(search_view::hero_search_field(
                &self.controls[&self.active_controls].search_input,
                false,
                cx,
            ))
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(SharedString::from(format!(
                                "{} · {} 个文件 · {} 个账号已打开索引",
                                phase.label(),
                                snapshot.entries,
                                snapshot.enabled_count()
                            ))),
                    )
                    .child(
                        Button::new("search-index-home")
                            .ghost()
                            .small()
                            .icon(IconName::House)
                            .label("索引设置")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dispatch(Command::SetRoute(Route::Home), cx);
                            })),
                    ),
            );

        if !snapshot.enabled || snapshot.enabled_count() == 0 {
            page = page.child(self.search_setup(cx));
            if !query_empty {
                page = page.child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child("索引关闭时不会执行搜索，也不会为此列出任何云端目录。"),
                );
            }
            return page.into_any_element();
        }

        if let Some(scan) = &scanning {
            page = page.child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_center()
                    .child(
                        div().flex_1().min_w_0().child(
                            Alert::info(
                                "search-scanning",
                                format!(
                                    "正在更新 {}，已读取 {} 个文件。搜索显示已提交的索引结果。",
                                    scan.remote, scan.entries
                                ),
                            )
                            .title("正在建立索引"),
                        ),
                    )
                    .child(
                        Button::new("search-cancel-scan")
                            .small()
                            .danger()
                            .icon(IconName::X)
                            .label("停止索引")
                            .on_click(Self::cancel_scan_handler(cx)),
                    ),
            );
        }

        match search.status() {
            SearchStatus::Loading => {
                page = page.child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .p_4()
                        .child(Spinner::new().small())
                        .child(
                            div()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child("正在搜索本地索引…"),
                        ),
                );
            }
            SearchStatus::Debouncing => {
                page = page.child(
                    div()
                        .p_2()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child("输入中…"),
                );
            }
            SearchStatus::Error => {
                if let Some(failure) = search.error() {
                    page = page
                        .child(Alert::error("search-error", failure.message()).title("搜索失败"))
                        .child(
                            h_flex()
                                .w_full()
                                .gap_2()
                                .items_center()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child("搜索只读取本地索引；失败时没有访问云端，也没有写入任何文件。"),
                                )
                                .child(
                                    Button::new("search-error-retry")
                                        .ghost()
                                        .small()
                                        .icon(IconName::RefreshCw)
                                        .label("重试搜索")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.dispatch(Command::RetrySearch, cx);
                                        })),
                                ),
                        );
                    if failure == IndexFailure::NotOptedIn {
                        page = page.child(self.search_setup(cx));
                    }
                }
            }
            SearchStatus::Ready => {
                if let Some(results) = search.results() {
                    page = page.child(search_view::result_flags(results, cx)).child(
                        search_view::render_results(results, &self.search_hit_actions(cx), cx),
                    );
                }
            }
            SearchStatus::Idle => {
                page = page.child(
                    div()
                        .p_2()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child("输入文件名的一部分开始搜索。"),
                );
            }
        }
        if let Some(notice) = search_view::render_notice(notice, cx) {
            page = page.child(notice);
        }
        page.into_any_element()
    }

    fn render_recent(&self, cx: &mut Context<Self>) -> AnyElement {
        let (snapshot, phase, recent) = {
            let state = self.store.read(cx).state();
            (
                state.index_snapshot().clone(),
                state.index_phase(),
                state.recent().clone(),
            )
        };
        let actions = self.search_hit_actions(cx);
        if snapshot.enabled && matches!(recent.status(), crate::session::RecentStatus::Idle) {
            cx.spawn(async move |this, cx| {
                let _ = this.update(cx, |app, cx| app.load_recent(cx));
            })
            .detach();
        }
        let mut page = page("recent", "最近", "索引快照与本地复制记录", cx);
        if snapshot.enabled {
            let mut card_files = card("最近修改的文件", cx);
            match recent.status() {
                crate::session::RecentStatus::Loading => {
                    card_files = card_files.child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .p_2()
                            .child(Spinner::new().small())
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(cx.theme().muted_foreground)
                                    .child("正在读取本地索引的最近文件…"),
                            ),
                    );
                }
                crate::session::RecentStatus::Error => {
                    let message = recent
                        .error()
                        .map(|failure| failure.message().to_owned())
                        .unwrap_or_else(|| "无法读取最近文件。".to_owned());
                    card_files = card_files
                        .child(Alert::error("recent-index-error", message).title("最近文件不可用"));
                }
                crate::session::RecentStatus::Ready => {
                    if let Some(results) = recent.results() {
                        card_files = card_files
                            .child(search_view::recent_flags(results, cx))
                            .child(search_view::recent_index_list(results, &actions, false, cx));
                    }
                }
                crate::session::RecentStatus::Idle => {}
            }
            page = page.child(
                card_files.child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("recent-refresh")
                                .ghost()
                                .small()
                                .icon(IconName::RefreshCw)
                                .label("刷新快照")
                                .on_click(cx.listener(|this, _, _, cx| this.load_recent(cx))),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child("只读取本地索引；显示与复制前会重新读取云端文件夹。"),
                        ),
                ),
            );
        } else {
            page = page.child(self.search_setup(cx));
        }

        page.child(
            card("最近复制", cx)
                .child(search_view::recent_list(&self.history.records, 50, cx))
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("recent-home")
                                .ghost()
                                .small()
                                .icon(IconName::House)
                                .label("首页")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dispatch(Command::SetRoute(Route::Home), cx);
                                })),
                        )
                        .child(
                            Button::new("recent-search")
                                .ghost()
                                .small()
                                .icon(IconName::Search)
                                .label("搜索文件")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.dispatch(Command::SetRoute(Route::Search), cx);
                                    this.focus_search(window, cx);
                                })),
                        ),
                ),
        )
        .child(
            card("索引状态", cx)
                .child(settings::info_row(
                    "状态",
                    SharedString::from(phase.label()),
                    cx,
                ))
                .child(settings::info_row(
                    "已收录",
                    SharedString::from(format!("{} 个文件", snapshot.entries)),
                    cx,
                ))
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(if snapshot.enabled {
                            "最近修改来自本地索引快照；按天分组，索引关闭或清除后不再显示。"
                        } else {
                            "索引关闭时没有文件名级的最近列表；这里只显示真实的本地复制记录，不会伪造文件列表。"
                        }),
                ),
        )
        .into_any_element()
    }

    fn render_accounts(&self, cx: &mut Context<Self>) -> AnyElement {
        let (state, version, remotes) = {
            let state = self.store.read(cx).state();
            (
                state.accounts().clone(),
                state
                    .rclone_version()
                    .map(SharedString::from)
                    .unwrap_or_else(|| SharedString::from("未检测到")),
                state.remotes().to_vec(),
            )
        };
        let theme = cx.theme();
        let mut body = page(
            "accounts",
            "账号与登录",
            "真实 OAuth 接线已启用；仍需 provider client ID 与签名 Keychain 材料才能连接真实账号",
            cx,
        )
        .child(Alert::info("accounts-config-notice", PLACEHOLDER_NOTICE).title("OAuth 配置占位"))
        .child(
            Button::new("accounts-universal-add-cloud")
                .primary()
                .small()
                .icon(IconName::Cloud)
                .label("添加云端（通用 rclone 后端配置）")
                .on_click(cx.listener(|this, _, window, cx| this.open_add_cloud(window, cx))),
        )
        .child(
            Button::new("accounts-open-setup")
                .primary()
                .small()
                .icon(IconName::WandSparkles)
                .label("打开配置向导（导入已配置的 rclone 云盘）")
                .on_click(cx.listener(|this, _, _, cx| this.open_setup(cx))),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(NO_DELETE_NOTICE),
        );

        // Onboarding chooser and consent copy. Selecting a provider never opens
        // a browser by itself: the credential gate must pass first.
        let mut chooser = card("添加账号（真实 OAuth 接线）", cx);
        for provider in AccountProvider::ALL {
            let selected = state.selected_provider == Some(provider);
            let start_provider = provider;
            chooser = chooser.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_sm().font_semibold().child(provider.label()))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(provider.scope_summary()),
                            ),
                    )
                    .child(
                        Button::new(SharedString::from(format!(
                            "accounts-select-{}",
                            provider.as_str()
                        )))
                        .ghost()
                        .small()
                        .label(if selected { "已选择" } else { "选择" })
                        .selected(selected)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.dispatch_accounts(
                                AccountsCommand::SelectProvider(start_provider),
                                cx,
                            );
                        })),
                    ),
            );
        }
        let start_provider = state.selected_provider.unwrap_or(AccountProvider::Google);
        chooser = chooser
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(CONSENT_NOTICE),
            )
            .when_some(state.selected_provider, |this, provider| {
                this.child(div().text_xs().text_color(theme.foreground).child(format!(
                    "{}：{}",
                    provider.label(),
                    provider.consent_detail()
                )))
            })
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(
                        Button::new("accounts-start-onboarding")
                            .primary()
                            .small()
                            .label("开始添加（检查凭据存储）")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.dispatch_accounts(
                                    AccountsCommand::StartOnboarding {
                                        provider: start_provider,
                                        email_hint: String::new(),
                                    },
                                    cx,
                                );
                            })),
                    )
                    .child(
                        Button::new("accounts-cancel-onboarding")
                            .ghost()
                            .small()
                            .label("取消")
                            .disabled(!state.onboarding.is_waiting())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dispatch_accounts(AccountsCommand::CancelOnboarding, cx);
                            })),
                    ),
            );
        body = body.child(chooser);

        match &state.onboarding {
            OnboardingPhase::Idle => {}
            OnboardingPhase::CheckingCredentialStore => {
                body = body.child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(Spinner::new().small())
                        .child(div().text_sm().child("正在检查本机凭据存储…")),
                );
            }
            OnboardingPhase::WaitingForBrowser {
                provider,
                email_hint,
            } => {
                body = body.child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(Spinner::new().small())
                        .child(div().text_sm().child(format!(
                            "等待系统浏览器完成 {} 授权{}；不会在本机保存访问令牌。",
                            provider.label(),
                            if email_hint.trim().is_empty() {
                                String::new()
                            } else {
                                format!("（{email_hint}）")
                            }
                        )))
                        .child(
                            Button::new("accounts-waiting-retry")
                                .ghost()
                                .small()
                                .icon(IconName::RefreshCw)
                                .label("重试")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dispatch_accounts(AccountsCommand::RetryOnboarding, cx);
                                })),
                        )
                        .child(
                            Button::new("accounts-waiting-cancel")
                                .ghost()
                                .small()
                                .icon(IconName::X)
                                .label("取消")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dispatch_accounts(AccountsCommand::CancelOnboarding, cx);
                                })),
                        ),
                );
            }
            OnboardingPhase::Failed(failure) => {
                body = body.child(
                    v_flex()
                        .w_full()
                        .gap_1()
                        .child(
                            Alert::error("accounts-onboarding-error", failure.happened())
                                .title(failure.title()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(failure.next_step()),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .when(failure.retryable(), |this| {
                                    this.child(
                                        Button::new("accounts-error-retry")
                                            .small()
                                            .icon(IconName::RefreshCw)
                                            .label("重试")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.dispatch_accounts(
                                                    AccountsCommand::RetryOnboarding,
                                                    cx,
                                                );
                                            })),
                                    )
                                })
                                .child(
                                    Button::new("accounts-error-dismiss")
                                        .ghost()
                                        .small()
                                        .label("知道了")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.dispatch_accounts(
                                                AccountsCommand::DismissFailure,
                                                cx,
                                            );
                                        })),
                                ),
                        ),
                );
            }
            OnboardingPhase::Connected { email, .. } => {
                body = body.child(
                    Alert::info(
                        "accounts-onboarding-connected",
                        format!("{email} 的授权步骤完成，但必须等 live probe 成功后才算已连接。"),
                    )
                    .title("正在验证账号"),
                );
            }
        }

        let mut cards = card("账号卡片（live probe 决定状态）", cx);
        if let Some(remote) = &state.last_disconnect {
            cards = cards.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("账号生命周期结果：{remote}")),
            );
        }
        if let Some(failure) = account_error(&state) {
            cards = cards.child(
                div()
                    .text_xs()
                    .text_color(theme.danger)
                    .child(failure.happened()),
            );
        }
        if state.accounts.is_empty() {
            cards = cards.child(div().text_sm().text_color(theme.muted_foreground).child(
                "还没有 Olyvo 托管账号。本地 Keychain 条目或 rclone 配置本身都不算已连接。",
            ));
        }
        for account in state.accounts.iter() {
            let remote = account.remote.clone();
            let browse_remote = remote.clone();
            let reauth_remote = remote.clone();
            let reauth_account_id = account.account_id.clone();
            let disconnect_remote = remote.clone();
            let indexing_remote = remote.clone();
            let enabled = account.indexing_enabled;
            cards = cards
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_2()
                        .child(
                            Icon::new(if account.is_connected() {
                                IconName::CircleCheck
                            } else {
                                IconName::CircleDashed
                            })
                            .small()
                            .text_color(if account.is_connected() {
                                theme.success
                            } else {
                                theme.warning
                            }),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(div().text_sm().font_semibold().child(format!(
                                    "{} · {}",
                                    account.provider.label(),
                                    account.display_name
                                )))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(account.scope_summary),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(if account.is_connected() {
                                            theme.success
                                        } else {
                                            theme.warning
                                        })
                                        .child(account.probe_label()),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(format!("远程名 {}", account.remote)),
                                ),
                        )
                        .child(
                            Button::new(SharedString::from(format!("account-browse-{remote}")))
                                .ghost()
                                .small()
                                .label("浏览")
                                .disabled(!account.is_connected())
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_remote(browse_remote.clone(), window, cx);
                                })),
                        ),
                )
                .child(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .child(
                            Button::new(SharedString::from(format!("account-reauth-{remote}")))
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
                                })),
                        )
                        .child(
                            Button::new(SharedString::from(format!("account-disconnect-{remote}")))
                                .ghost()
                                .small()
                                .label("断开连接")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.dispatch_accounts(
                                        AccountsCommand::Disconnect {
                                            remote: disconnect_remote.clone(),
                                        },
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            Button::new(SharedString::from(format!("account-index-{remote}")))
                                .ghost()
                                .small()
                                .label(if enabled {
                                    "关闭索引"
                                } else {
                                    "开启索引"
                                })
                                .disabled(!account.is_connected())
                                .tooltip("索引为可选，默认关闭；仅记录文件名元数据")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let app = cx.entity();
                                    app.update(cx, |app, cx| {
                                        app.toggle_account_indexing(
                                            indexing_remote.clone(),
                                            !enabled,
                                            cx,
                                        );
                                    });
                                    this.dispatch_accounts(
                                        AccountsCommand::SetIndexing {
                                            remote: indexing_remote.clone(),
                                            enabled: !enabled,
                                        },
                                        cx,
                                    );
                                })),
                        ),
                );
        }
        body = body.child(cards);

        // ADR-0012 app-owned config remotes are deliberately separate from the
        // Olyvo-managed account cards above; they are never labeled as managed.
        let sink = self.store.read(cx).state().config().sink.clone();
        let mut config_remotes = card("应用独占配置 remote（非 Olyvo 托管账号）", cx)
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("来自 ~/Library/Application Support/Olyvo/rclone.conf；仅 live probe 成功才算已连接，不进入 OAuth/Keychain 账号列表。"),
            )
            .child(
                Button::new("accounts-refresh-config-remotes")
                    .ghost()
                    .small()
                    .label("刷新列表")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dispatch(crate::session::Command::Config(
                            crate::backend_config_model::ConfigCommand::RefreshManagedRemotes,
                        ), cx);
                    })),
            );
        if sink.remotes().is_empty() {
            config_remotes = config_remotes.child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("还没有应用独占 remote。"),
            );
        }
        for remote in sink.remotes() {
            let remote = remote.clone();
            let remote_id = remote.clone();
            let delete_remote = remote.clone();
            config_remotes = config_remotes.child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_center()
                    .child(div().flex_1().min_w_0().text_sm().child(remote.clone()))
                    .child(
                        Button::new(SharedString::from(format!(
                            "config-remote-browse-{remote_id}"
                        )))
                        .ghost()
                        .small()
                        .label("浏览")
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                let Ok(path) = CloudPath::root(&remote) else {
                                    return;
                                };
                                let pane = this.active_pane(cx);
                                this.dispatch(crate::session::Command::SetRoute(Route::Browse), cx);
                                this.dispatch(
                                    crate::session::Command::OpenAppOwned { pane, path },
                                    cx,
                                );
                                this.focus_pane(pane, window, cx);
                            },
                        )),
                    )
                    .child(
                        Button::new(SharedString::from(format!(
                            "config-remote-delete-{remote_id}"
                        )))
                        .ghost()
                        .small()
                        .label("删除")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.dispatch(
                                crate::session::Command::Config(
                                    crate::backend_config_model::ConfigCommand::AskDeleteRemote(
                                        delete_remote.clone(),
                                    ),
                                ),
                                cx,
                            );
                        })),
                    ),
            );
        }
        if let Some(pending) = sink.pending_delete() {
            let pending = pending.to_owned();
            config_remotes = config_remotes
                .child(
                    Alert::warning(
                        "config-remote-delete-confirm",
                        format!("确认删除应用独占 remote “{pending}”？写前会再次备份 0600 文件；不会触碰其他 remote 或你自己的 rclone 配置。"),
                    )
                    .title("删除确认"),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("config-remote-delete-yes")
                                .primary()
                                .small()
                                .label("确认删除")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dispatch(crate::session::Command::Config(
                                        crate::backend_config_model::ConfigCommand::DeleteRemote,
                                    ), cx);
                                })),
                        )
                        .child(
                            Button::new("config-remote-delete-no")
                                .ghost()
                                .small()
                                .label("取消")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dispatch(crate::session::Command::Config(
                                        crate::backend_config_model::ConfigCommand::CancelDeleteRemote,
                                    ), cx);
                                })),
                        ),
                );
        }
        if let Some(failure) = sink.failure() {
            config_remotes = config_remotes.child(
                Alert::error("config-remote-failure", failure.message()).title("配置操作未成功"),
            );
            if let Some(reason) = sink.rollback_reason() {
                config_remotes = config_remotes.child(
                    div()
                        .text_xs()
                        .text_color(theme.warning)
                        .child(format!("当前无法从备份恢复：{reason}。")),
                );
            }
            config_remotes = config_remotes
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("config-remote-rollback-ask")
                                .ghost()
                                .small()
                                .label("从 0600 备份恢复")
                                .disabled(!sink.rollback_available())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dispatch(crate::session::Command::Config(
                                        crate::backend_config_model::ConfigCommand::AskRollback,
                                    ), cx);
                                })),
                        )
                        .child(
                            Button::new("config-remote-failure-dismiss")
                                .ghost()
                                .small()
                                .label("知道了")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dispatch(crate::session::Command::Config(
                                        crate::backend_config_model::ConfigCommand::DismissSinkNotice,
                                    ), cx);
                                })),
                        ),
                );
        }
        if sink.pending_rollback() {
            config_remotes = config_remotes
                .child(
                    Alert::warning(
                        "config-remote-rollback-confirm",
                        "确认用上次 0600 备份覆盖应用独占配置？这会撤销最近一次写入或删除；不会触碰你自己的 rclone 配置。",
                    )
                    .title("回滚确认"),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("config-remote-rollback-yes")
                                .primary()
                                .small()
                                .label("确认回滚")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dispatch(crate::session::Command::Config(
                                        crate::backend_config_model::ConfigCommand::ConfirmRollback,
                                    ), cx);
                                })),
                        )
                        .child(
                            Button::new("config-remote-rollback-no")
                                .ghost()
                                .small()
                                .label("取消")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dispatch(crate::session::Command::Config(
                                        crate::backend_config_model::ConfigCommand::CancelRollback,
                                    ), cx);
                                })),
                        ),
                );
        }
        body = body.child(config_remotes);

        body.child(
            card("rclone 环境", cx)
                .child(settings::info_row("rclone 版本", version, cx))
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("accounts-recheck")
                                .ghost()
                                .small()
                                .icon(IconName::RefreshCw)
                                .label("重新检测")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dispatch(Command::Probe, cx);
                                })),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("本机 rclone 存储位置：{} 个", remotes.len())),
                        ),
                ),
        )
        .into_any_element()
    }

    fn render_transfers(&self, cx: &mut Context<Self>) -> AnyElement {
        let snapshot = {
            let state = self.store.read(cx).state();
            state.transfer_snapshot().clone()
        };
        let tasks: Vec<TaskSnapshot> = self.service.tasks().cloned().collect();
        let active = tasks.iter().filter(|task| task.is_running()).count();
        let mut body = page("transfers", "传输", "后台任务与本地复制记录", cx);
        if let Some(error) = &snapshot.load_error {
            body = body.child(
                Alert::error("transfers-load-error", SharedString::from(error.clone()))
                    .title("无法读取本地传输记录"),
            );
        }
        body = body
            .child(
                card("记录概览", cx)
                    .child(settings::info_row(
                        "进行中",
                        SharedString::from(active.to_string()),
                        cx,
                    ))
                    .child(settings::info_row(
                        "记录总数",
                        SharedString::from(snapshot.total.to_string()),
                        cx,
                    ))
                    .child(settings::info_row(
                        "已中断",
                        SharedString::from(snapshot.interrupted.to_string()),
                        cx,
                    ))
                    .child(settings::info_row(
                        "可重试",
                        SharedString::from(snapshot.resumable.to_string()),
                        cx,
                    ))
                    .when(snapshot.skipped_lines > 0, |this| {
                        this.child(settings::info_row(
                            "无法解析的行",
                            SharedString::from(snapshot.skipped_lines.to_string()),
                            cx,
                        ))
                    })
                    .when(snapshot.ignored_events > 0, |this| {
                        this.child(settings::info_row(
                            "不可信的内容",
                            SharedString::from(snapshot.ignored_events.to_string()),
                            cx,
                        ))
                    })
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("transfers-open")
                                    .primary()
                                    .small()
                                    .icon(IconName::ListChecks)
                                    .label("打开传输记录")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_transfer_center(window, cx)
                                    })),
                            )
                            .child(
                                Button::new("transfers-refresh")
                                    .ghost()
                                    .small()
                                    .icon(IconName::RefreshCw)
                                    .label("刷新记录")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.refresh_history(cx);
                                    })),
                            ),
                    ),
            )
            .child(
                card("传输队列", cx)
                    .child(settings::info_row(
                        "进行中",
                        SharedString::from(active.to_string()),
                        cx,
                    ))
                    .when(tasks.is_empty(), |this| {
                        this.child(
                            div()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child("当前没有进行中的任务。批准复制后，任务由后台传输服务持有；切换页面或关闭对话框都不会取消。"),
                        )
                    })
                    .when(!tasks.is_empty(), |this| {
                        let mut list = v_flex().w_full().gap_2();
                        for task in &tasks {
                            list = list.child(self.render_task_row(task, cx));
                        }
                        this.child(list)
                    })
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("复制只写入目标位置：同名跳过，不覆盖、不删除、不移动任何文件。"),
                    ),
            );
        if let Some(path) = &snapshot.journal_path {
            body = body.child(
                card("本地记录位置", cx).child(
                    div()
                        .w_full()
                        .min_w_0()
                        .truncate()
                        .px_2()
                        .py_1()
                        .rounded(cx.theme().radius)
                        .bg(cx.theme().muted)
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_xs()
                        .text_color(cx.theme().foreground)
                        .child(path.clone()),
                ),
            );
        }
        body.into_any_element()
    }

    fn render_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let (version, remote_count, connection) = {
            let state = self.store.read(cx).state();
            (
                state
                    .rclone_version()
                    .map(SharedString::from)
                    .unwrap_or_else(|| SharedString::from("未检测到")),
                state.remotes().len(),
                crate::store::connection_label(state.connection(), cx).0,
            )
        };
        page("settings", "设置", "外观与 rclone 环境", cx)
            .child(
                card("外观", cx)
                    .child(settings::theme_row(cx))
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("主题立即生效并保存在本地数据目录。"),
                    ),
            )
            .child(
                card("rclone 环境", cx)
                    .child(settings::info_row("状态", connection, cx))
                    .child(settings::info_row("版本", version, cx))
                    .child(settings::info_row(
                        "已配置云盘",
                        SharedString::from(remote_count.to_string()),
                        cx,
                    ))
                    .child(
                        Button::new("settings-recheck")
                            .small()
                            .icon(IconName::RefreshCw)
                            .label("重新检测")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dispatch(Command::Probe, cx);
                            })),
                    )
                    .child(
                        Button::new("settings-open-setup")
                            .primary()
                            .small()
                            .icon(IconName::WandSparkles)
                            .label("打开配置向导")
                            .on_click(cx.listener(|this, _, _, cx| this.open_setup(cx))),
                    ),
            )
            .child(
                card("窗口", cx).child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child("窗口大小与最后使用的页面会在关闭或退出应用时保存，下次启动时恢复（最小 960×600）。"),
                ),
            )
            .child(card("关于", cx).child(settings::about_text(cx)))
            .into_any_element()
    }

    fn render_setup(&self, cx: &mut Context<Self>) -> AnyElement {
        let (setup, probe_label) = {
            let state = self.store.read(cx).state();
            (
                state.setup().clone(),
                crate::store::connection_label(state.connection(), cx).0,
            )
        };
        let mut body = page(
            "setup-wizard",
            "设置向导",
            "检测环境 · 添加云盘 · 验证连接，三步完成首次配置",
            cx,
        );
        // Progress is derived from the real probe state, not a fake animation.
        let theme = cx.theme();
        let mut progress = h_flex().w_full().gap_2().items_center();
        for step in SetupStep::ALL {
            let active = step == setup.step;
            let done = step.index() < setup.step.index();
            let (label, color) = if active {
                ("●", theme.primary)
            } else if done {
                ("✓", theme.success)
            } else {
                ("○", theme.muted_foreground)
            };
            progress = progress.child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(div().text_xs().text_color(color).child(label))
                    .child(
                        div()
                            .text_xs()
                            .text_color(if active {
                                theme.foreground
                            } else {
                                theme.muted_foreground
                            })
                            .child(step.label()),
                    ),
            );
            if step != SetupStep::Verify {
                progress = progress.child(div().flex_1().h_px().bg(theme.border));
            }
        }
        body = body.child(progress);
        body = body.child(
            Button::new("setup-universal-add-cloud")
                .primary()
                .small()
                .icon(IconName::Cloud)
                .label("添加云端（全部 rclone 后端）")
                .on_click(cx.listener(|this, _, window, cx| this.open_add_cloud(window, cx))),
        );

        let version = setup
            .rclone
            .version()
            .map(SharedString::from)
            .unwrap_or_else(|| SharedString::from("未检测到"));
        let remotes = match &setup.rclone {
            crate::setup_model::RcloneState::Missing
            | crate::setup_model::RcloneState::Broken { .. }
            | crate::setup_model::RcloneState::Outdated { .. }
            | crate::setup_model::RcloneState::ReadyNoRemotes { .. } => None,
            crate::setup_model::RcloneState::HasRemotes { remotes, .. } => Some(remotes.clone()),
        };
        if let Some(remotes) = remotes {
            return self.render_setup_with_remotes(body, setup, remotes, version, probe_label, cx);
        }
        body = body.child(
            card("第一步：检测本机 rclone", cx)
                .child(settings::info_row("检测结果", probe_label, cx))
                .child(settings::info_row("版本", version, cx))
                .child(div().text_xs().text_color(theme.muted_foreground).child(
                    "Olyvo 使用本机 rclone 访问云盘。检测只读，不读取配置内容、不上传任何数据。",
                ))
                .child(
                    Button::new("setup-refresh-probe")
                        .small()
                        .icon(IconName::RefreshCw)
                        .label(if setup.probing {
                            "检测中…"
                        } else {
                            "重新检测"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dispatch_setup(SetupCommand::Refresh, cx)
                        })),
                ),
        );

        let needs_install = matches!(
            setup.rclone,
            crate::setup_model::RcloneState::Missing
                | crate::setup_model::RcloneState::Broken { .. }
                | crate::setup_model::RcloneState::Outdated { .. }
        );
        let step_card = if needs_install {
            self.render_setup_install(&setup, cx)
        } else {
            self.render_setup_configure(&setup, cx)
        };
        body.child(step_card)
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(SAFETY_NOTICE),
            )
            .into_any_element()
    }

    fn render_setup_install(
        &self,
        setup: &crate::setup_model::SetupState,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let outdated = matches!(
            setup.rclone,
            crate::setup_model::RcloneState::Outdated { .. }
        );
        let broken = matches!(setup.rclone, crate::setup_model::RcloneState::Broken { .. });
        let mut card_panel = card(
            if outdated {
                "第二步：升级 rclone"
            } else if broken {
                "第二步：排查 rclone 可用性"
            } else {
                "第二步：安装 rclone"
            },
            cx,
        )
        .child(
            div()
                .text_sm()
                .text_color(cx.theme().foreground)
                .child(if outdated {
                    "当前版本低于 Olyvo 要求的 v1.76.0，请先升级。应用不会自动下载或替换系统工具。"
                } else if broken {
                    BROKEN_NOTICE
                } else {
                    "在你的 Mac 上安装 rclone。应用不会自动下载安装，也不会修改系统配置。"
                }),
        )
        .child(command_chip(INSTALL_COMMAND, cx))
        .child(
            h_flex()
                .gap_2()
                .child(
                    Button::new("setup-copy-install")
                        .small()
                        .icon(IconName::Copy)
                        .label(if setup.copied == Some(INSTALL_COMMAND) {
                            "已复制"
                        } else {
                            "复制安装命令"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dispatch_setup(SetupCommand::CopyInstallCommand, cx)
                        })),
                )
                .child(
                    gpui_kit::component::link::Link::new("setup-install-link")
                        .href(INSTALL_URL)
                        .child("打开官方安装说明"),
                ),
        )
        .child(command_chip(VERIFY_COMMAND, cx))
        .child(
            Button::new("setup-copy-verify")
                .small()
                .icon(IconName::Copy)
                .label("复制验证命令")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.dispatch_setup(SetupCommand::CopyVerifyCommand, cx)
                })),
        )
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(PROVIDER_HINT),
        )
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(
                    "安装或升级后点击上方“重新检测”；若仍失败，可打开官方安装页查看其他安装方式。",
                ),
        );
        card_panel = card_panel.child(readonly_note(cx));
        card_panel.into_any_element()
    }

    fn render_setup_configure(
        &self,
        _setup: &crate::setup_model::SetupState,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut panel = card("第二步：添加云盘", cx)
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().foreground)
                    .child(SETUP_ADD_CLOUD_NOTICE),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(CONFIG_PATH_NOTICE),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(CONFIG_SAFETY_NOTICE),
            )
            .child(div().text_xs().text_color(cx.theme().muted_foreground).child(PROVIDER_HINT))
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child("添加完成后点击“重新检测”刷新云盘列表；只有接下来 live listing 成功的云盘才会显示已连接。"),
            );
        panel = panel.child(
            div()
                .mt_3()
                .pt_3()
                .border_t_1()
                .border_color(cx.theme().border)
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(SETUP_MANUAL_IMPORT_NOTICE),
                )
                .child(
                    gpui_kit::component::link::Link::new("setup-config-link")
                        .href(CONFIG_URL)
                        .child("查看 rclone 配置说明"),
                ),
        );
        panel.child(readonly_note(cx)).into_any_element()
    }

    fn render_setup_with_remotes(
        &self,
        body: Stateful<Div>,
        setup: crate::setup_model::SetupState,
        remotes: Vec<String>,
        version: SharedString,
        probe_label: SharedString,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let mut body = body.child(
            card("检测到已有云盘", cx)
                .child(settings::info_row("环境状态", probe_label, cx))
                .child(settings::info_row("版本", version, cx))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("列表来自 rclone 的只读检测；未经验证的云盘不会显示已连接。"),
                ),
        );
        for remote in &remotes {
            let selected = setup.selected_remote.as_deref() == Some(remote.as_str());
            let connected = selected && setup.connected();
            let status = if selected {
                match &setup.probe {
                    crate::setup_model::ProbeOutcome::Listing => "正在 live listing…",
                    crate::setup_model::ProbeOutcome::Listed => "live listing 成功 · 已连接",
                    crate::setup_model::ProbeOutcome::Failed(failure) => failure.title(),
                    crate::setup_model::ProbeOutcome::Never => "未验证",
                }
            } else {
                "未验证"
            };
            let status_color = if connected {
                theme.success
            } else {
                theme.muted_foreground
            };
            let id = SharedString::from(format!("setup-remote-{}", remote));
            let select_remote = remote.clone();
            body = body.child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_sm().font_semibold().child(remote.clone()))
                            .child(div().text_xs().text_color(status_color).child(status)),
                    )
                    .child(
                        Button::new(id)
                            .small()
                            .selected(selected)
                            .label(if selected {
                                "已选择"
                            } else {
                                "选择并验证"
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.dispatch_setup(
                                    SetupCommand::SelectRemote {
                                        remote: select_remote.clone(),
                                    },
                                    cx,
                                )
                            })),
                    ),
            );
        }
        if let Some(failure) = setup.probe.failure() {
            body = body
                .child(
                    Alert::error(
                        "setup-probe-failure",
                        format!("{} {}", failure.detail(), failure.next_step()),
                    )
                    .title(failure.title()),
                )
                .child(
                    Button::new("setup-retry-probe")
                        .small()
                        .icon(IconName::RefreshCw)
                        .label("重试 live listing")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dispatch_setup(SetupCommand::RetryProbe, cx)
                        })),
                );
        }
        if setup.connected() {
            let remote = setup.selected_remote.clone().unwrap_or_default();
            let browse_remote = remote.clone();
            body = body.child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(
                        Button::new("setup-start-browse")
                            .primary()
                            .small()
                            .icon(IconName::FolderOpen)
                            .label("开始浏览")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.setup_open_remote(browse_remote.clone(), window, cx)
                            })),
                    )
                    .child(
                        Button::new("setup-finish")
                            .ghost()
                            .small()
                            .label("完成，返回首页")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dispatch_setup(SetupCommand::Finish, cx);
                                this.dispatch(Command::SetRoute(Route::Home), cx);
                            })),
                    ),
            );
            if setup.indexing_cta_visible() {
                body = body.child(
                    card("可选：开启本机索引", cx)
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(PRIVACY_NOTICE),
                        )
                        .child(
                            Button::new("setup-enable-indexing")
                                .small()
                                .label("开启索引")
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.setup_enable_indexing(cx)),
                                ),
                        ),
                );
            }
        } else {
            body =
                body.child(div().text_xs().text_color(theme.muted_foreground).child(
                    "选择一个云盘后，Olyvo 会执行一次 live listing；成功后才显示“已连接”。",
                ));
        }
        body.child(
            Button::new("setup-back")
                .ghost()
                .small()
                .icon(IconName::ArrowLeft)
                .label("返回")
                .on_click(
                    cx.listener(|this, _, _, cx| this.dispatch_setup(SetupCommand::Back, cx)),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(SAFETY_NOTICE),
        )
        .into_any_element()
    }

    fn render_probing(&self, cx: &mut Context<Self>) -> AnyElement {
        centered_panel(
            v_flex()
                .items_center()
                .gap_3()
                .child(Spinner::new().large())
                .child(
                    div()
                        .text_color(cx.theme().foreground)
                        .child("正在检测本地 rclone ..."),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child("正在加载存储位置，请稍候..."),
                ),
        )
        .into_any_element()
    }

    fn render_dock(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let (expanded, snapshot) = {
            let state = self.store.read(cx).state();
            (state.dock_expanded(), state.transfer_snapshot().clone())
        };
        let tasks: Vec<TaskSnapshot> = self.service.tasks().cloned().collect();
        let active = tasks.iter().filter(|task| task.is_running()).count();
        let summary = dock_summary(&tasks, snapshot.interrupted);
        let header_row = h_flex()
            .w_full()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.muted)
            .child(
                Icon::new(IconName::ListChecks)
                    .small()
                    .text_color(theme.muted_foreground),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .font_semibold()
                    .text_color(theme.foreground)
                    .child("传输"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(summary),
            )
            .when(active > 0, |this| {
                this.child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(SharedString::from(format!("{active} 个后台继续"))),
                )
            })
            .child(
                Button::new("dock-records")
                    .ghost()
                    .small()
                    .icon(IconName::ListChecks)
                    .label("记录")
                    .tooltip("打开本地复制记录")
                    .on_click(
                        cx.listener(|this, _, window, cx| this.open_transfer_center(window, cx)),
                    ),
            )
            .child(
                Button::new("dock-toggle")
                    .ghost()
                    .small()
                    .icon(if expanded {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronUp
                    })
                    .label(if expanded { "收起" } else { "展开" })
                    .tooltip(if expanded {
                        "收起传输任务（⌘J）"
                    } else {
                        "展开传输任务（⌘J）"
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dispatch(Command::ToggleDock, cx);
                    })),
            );

        v_flex()
            .w_full()
            .flex_shrink_0()
            .child(header_row)
            .when(expanded, |this| {
                let mut list: Stateful<Div> = v_flex()
                    .id("dock-tasks")
                    .w_full()
                    .gap_2()
                    .p_3()
                    .max_h(DOCK_MAX_HEIGHT)
                    .overflow_y_scroll();
                if tasks.is_empty() {
                    list = list.child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child("当前没有进行中的任务。任务由后台传输服务持有；切换页面、跨路由或关闭对话框都不会取消。"),
                    );
                }
                for task in &tasks {
                    list = list.child(self.render_task_row(task, cx));
                }
                this.child(list)
            })
            .into_any_element()
    }

    /// One live task row, shared by the dock and the Transfers page.
    fn render_task_row(&self, task: &TaskSnapshot, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let (icon, color) = task_state_style(task.state, cx);
        let mut header = h_flex()
            .w_full()
            .min_w_0()
            .items_center()
            .gap_2()
            .child(Icon::new(icon).small().text_color(color))
            .child(
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(color)
                    .child(task.state.label()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(theme.mono_font_family.clone())
                    .text_xs()
                    .text_color(theme.foreground)
                    .child(SharedString::from(format!(
                        "{} → {}",
                        task.source, task.destination
                    ))),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("已用 {}s", task.elapsed_secs)),
            );
        let id = task.id;
        if task.is_running() {
            let label = if task.cancelling {
                "正在取消…"
            } else {
                "取消"
            };
            let mut cancel = Button::new(SharedString::from(format!("task-cancel-{id}")))
                .small()
                .danger()
                .icon(IconName::X)
                .label(label)
                .tooltip("取消当前传输（⌘.）；确认前会等待子进程被终止并回收")
                .disabled(task.cancelling);
            if !task.cancelling {
                cancel = cancel.on_click(cx.listener(move |this, _, _, cx| {
                    this.service.cancel(id);
                    cx.notify();
                }));
            }
            header = header.child(cancel);
        } else {
            if task.retry_affordance() {
                let retry = task.clone();
                header = header.child(
                    Button::new(SharedString::from(format!("task-retry-{id}")))
                        .small()
                        .icon(IconName::RefreshCw)
                        .label("重试")
                        .tooltip("重新读取目标位置并再次确认未完成项（⌘⇧R）")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.retry_task(retry.clone(), window, cx);
                        })),
                );
            }
            let receipt_task = task.clone();
            let destination_task = task.clone();
            let receipt_label = if task.state == TaskState::Completed {
                "回执"
            } else {
                "详情"
            };
            header = header
                .child(
                    Button::new(SharedString::from(format!("task-receipt-{id}")))
                        .small()
                        .icon(IconName::File)
                        .label(receipt_label)
                        .tooltip("逐项回执：状态、已保留的部分结果与失败原因")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_task_receipt(receipt_task.clone(), window, cx);
                        })),
                )
                .child(
                    Button::new(SharedString::from(format!("task-destination-{id}")))
                        .ghost()
                        .small()
                        .icon(IconName::FolderOpen)
                        .label("目标")
                        .tooltip("在浏览页打开目标文件夹")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.show_task_destination(&destination_task, window, cx);
                        })),
                );
        }

        let mut details = h_flex()
            .w_full()
            .min_w_0()
            .items_center()
            .gap_2()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(SharedString::from(if task.is_running() {
                format!("{} · {}", task.phase_label(), task.progress_label())
            } else {
                task.progress_label()
            }))
            .child("·")
            .child(SharedString::from(task.bytes_label()));
        if let Some(current) = &task.current_item {
            details = details.child("·").child(
                div()
                    .min_w_0()
                    .max_w(px(360.))
                    .truncate()
                    .font_family(theme.mono_font_family.clone())
                    .child(SharedString::from(format!("正在处理 {current}"))),
            );
        }

        let counts = task
            .receipt()
            .map(|receipt| summary_label(receipt.summary()))
            .unwrap_or_else(|| {
                format!(
                    "已复制 {} · 跳过 {} · 失败 {} · 待处理 {}",
                    task.copied, task.skipped, task.failed, task.pending
                )
            });
        let mut row = v_flex()
            .w_full()
            .min_w_0()
            .gap_1()
            .p_2()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .child(header)
            .child(details)
            .child(
                div()
                    .w_full()
                    .truncate()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(SharedString::from(task.capability_note())),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(SharedString::from(counts))
                    .when(task.is_terminal(), |this| {
                        this.child(SharedString::from(format!(
                            "校验：{}",
                            task.verification_label()
                        )))
                    }),
            );

        if let Some(receipt) = task.receipt()
            && !task.journal_failure_is_primary()
            && let Some(panel) = receipt_failure(receipt)
        {
            row = row
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.danger)
                        .child(panel.happened),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(panel.next_step),
                );
        }
        if let Some(message) = &task.journal_error {
            row = row.child(
                div()
                    .text_xs()
                    .text_color(theme.warning)
                    .child(SharedString::from(message.clone())),
            );
        }
        if task.checkpoint_failures > 0 {
            row = row.child(div().text_xs().text_color(theme.warning).child(format!(
                "{} 条逐项记录未能写入；最终状态仍由校验决定。",
                task.checkpoint_failures
            )));
        }
        for issue in task.issues.iter().take(3) {
            row = row.child(
                div()
                    .text_xs()
                    .text_color(theme.danger)
                    .child(SharedString::from(format!(
                        "{}：{}",
                        issue.path, issue.message
                    ))),
            );
        }
        row
    }

    fn render_status_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (connection, remote_count, selected, snapshot, loading) = {
            let state = self.store.read(cx).state();
            (
                state.connection().clone(),
                state.remotes().len(),
                state.active().selection().len(),
                state.transfer_snapshot().clone(),
                state.connection() == &Connection::Probing || state.active().is_loading(),
            )
        };
        let connection_text = match connection {
            Connection::Probing => SharedString::from("正在检测本地 rclone ..."),
            Connection::Ready => SharedString::from(format!("已连接 {remote_count} 个存储位置")),
            Connection::MissingRclone => SharedString::from("未检测到 rclone"),
            Connection::Broken(_) => SharedString::from("rclone 暂不可用"),
            Connection::NoRemotes => SharedString::from("尚未配置任何云盘"),
        };
        let transfer_text = if self.service.active_count() > 0 {
            SharedString::from(format!(
                "{} 个传输进行中 · 后台继续",
                self.service.active_count()
            ))
        } else if snapshot.interrupted > 0 {
            SharedString::from(format!("{} 个中断任务", snapshot.interrupted))
        } else if snapshot.total > 0 {
            SharedString::from(format!("{} 条传输记录", snapshot.total))
        } else {
            SharedString::from("无活动传输")
        };
        StatusBar::new()
            .left(
                h_flex()
                    .min_w_0()
                    .gap_2()
                    .items_center()
                    .when(loading, |this| this.child(Spinner::new().small()))
                    .child(div().min_w_0().truncate().child(connection_text)),
            )
            .right(
                h_flex()
                    .gap_3()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(transfer_text),
                    )
                    .when(selected > 0, |this| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("已选 {selected} 项")),
                        )
                    })
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Icon::new(IconName::Eye)
                                    .xsmall()
                                    .text_color(theme.muted_foreground),
                            )
                            .child("只读浏览 · 复制不覆盖"),
                    ),
            )
            .into_any_element()
    }

    fn on_action_toggle_inspector(
        &mut self,
        _: &crate::ToggleInspector,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(Command::ToggleInspector, cx);
    }

    fn on_action_toggle_two_pane(&mut self, cx: &mut Context<Self>) {
        let layout = self.store.read(cx).state().pane_layout().toggled();
        self.dispatch(Command::SetPaneLayout(layout), cx);
    }

    fn on_action_open_selected(
        &mut self,
        _: &crate::OpenSelected,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.store.read(cx).state().route() != Route::Browse {
            return;
        }
        let pane = self.active_pane(cx);
        self.dispatch(Command::ActivateSelected { pane }, cx);
    }

    fn on_action_navigate_up(
        &mut self,
        _: &crate::NavigateUp,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.store.read(cx).state().route() != Route::Browse {
            return;
        }
        let pane = self.active_pane(cx);
        self.dispatch(Command::NavigateUp { pane }, cx);
    }

    fn on_action_navigate_back(
        &mut self,
        _: &crate::NavigateBack,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.store.read(cx).state().route() != Route::Browse {
            return;
        }
        let pane = self.active_pane(cx);
        self.dispatch(Command::GoBack { pane }, cx);
    }

    fn on_action_navigate_forward(
        &mut self,
        _: &crate::NavigateForward,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.store.read(cx).state().route() != Route::Browse {
            return;
        }
        let pane = self.active_pane(cx);
        self.dispatch(Command::GoForward { pane }, cx);
    }

    fn on_action_refresh(
        &mut self,
        _: &crate::RefreshRemotes,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.store.read(cx).state().route() != Route::Browse {
            return;
        }
        let pane = self.active_pane(cx);
        self.dispatch(Command::Refresh { pane }, cx);
    }

    fn on_action_focus_primary(
        &mut self,
        _: &crate::FocusPrimaryPane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(Command::SetRoute(Route::Browse), cx);
        self.dispatch(Command::SetActivePane(PaneId::Primary), cx);
        self.focus_pane(PaneId::Primary, window, cx);
    }

    fn on_action_focus_secondary(
        &mut self,
        _: &crate::FocusSecondaryPane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(Command::SetRoute(Route::Browse), cx);
        self.dispatch(Command::SetPaneLayout(PaneLayout::TwoPane), cx);
        self.dispatch(Command::SetActivePane(PaneId::Secondary), cx);
        self.focus_pane(PaneId::Secondary, window, cx);
    }

    fn on_action_go_home(
        &mut self,
        _: &crate::GoHome,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(Command::SetRoute(Route::Home), cx);
    }

    fn on_action_go_browse(
        &mut self,
        _: &crate::GoBrowse,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(Command::SetRoute(Route::Browse), cx);
    }

    fn on_action_go_search(
        &mut self,
        _: &crate::GoSearch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(Command::SetRoute(Route::Search), cx);
        self.focus_search(window, cx);
    }

    /// Cmd-K from any route: open Search and put the caret in the field.
    fn on_action_focus_search(
        &mut self,
        _: &crate::FocusSearch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(Command::SetRoute(Route::Search), cx);
        self.focus_search(window, cx);
    }

    fn on_action_open_settings(
        &mut self,
        _: &crate::OpenSettings,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(Command::SetRoute(Route::Settings), cx);
    }

    fn on_action_toggle_dock(
        &mut self,
        _: &crate::ToggleDock,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(Command::ToggleDock, cx);
    }

    fn on_action_cancel_active_transfer(
        &mut self,
        _: &crate::CancelActiveTransfer,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_active_transfer(cx);
    }

    fn on_action_retry_transfer(
        &mut self,
        _: &crate::RetryTransfer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.retry_latest_transfer(window, cx);
    }

    /// Cmd-T from any route: a new tab that starts on Home (the reducer
    /// copies the shell facts, never the page state).
    fn on_action_new_tab(
        &mut self,
        _: &crate::NewTab,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(Command::NewTab, cx);
    }

    /// Cmd-W from any route: close the active tab without confirmation (the
    /// tab is memory-only session state); the last tab never closes.
    fn on_action_close_tab(
        &mut self,
        _: &crate::CloseTab,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.store.read(cx).active_tab_id();
        self.dispatch(Command::CloseTab { id }, cx);
    }

    fn on_action_focus_filter(
        &mut self,
        _: &crate::FocusFilter,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.store.read(cx).state().route() != Route::Browse {
            self.dispatch(Command::SetRoute(Route::Browse), cx);
        }
        let pane = self.active_pane(cx);
        self.browse[pane.index()].update(cx, |pane, cx| pane.focus_filter(window, cx));
    }

    fn extend_selection(
        &mut self,
        movement: FocusMovement,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.store.read(cx).state().route() != Route::Browse {
            return;
        }
        let pane = self.active_pane(cx);
        if !self.browse[pane.index()].read(cx).table_focused(window) {
            return;
        }
        cx.stop_propagation();
        self.dispatch(
            Command::MoveFocus {
                pane,
                movement,
                extend: true,
            },
            cx,
        );
    }

    fn on_action_select_all_rows(
        &mut self,
        _: &crate::SelectAllRows,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.store.read(cx).state().route() != Route::Browse {
            return;
        }
        let pane = self.active_pane(cx);
        if !self.browse[pane.index()].read(cx).table_focused(window) {
            return;
        }
        cx.stop_propagation();
        self.dispatch(Command::SelectAll { pane }, cx);
    }

    fn on_action_extend_selection_up(
        &mut self,
        _: &crate::ExtendSelectionUp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.extend_selection(FocusMovement::Up, window, cx);
    }

    fn on_action_extend_selection_down(
        &mut self,
        _: &crate::ExtendSelectionDown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.extend_selection(FocusMovement::Down, window, cx);
    }

    fn on_action_extend_selection_first(
        &mut self,
        _: &crate::ExtendSelectionFirst,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.extend_selection(FocusMovement::Home, window, cx);
    }

    fn on_action_extend_selection_last(
        &mut self,
        _: &crate::ExtendSelectionLast,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.extend_selection(FocusMovement::End, window, cx);
    }

    fn on_action_extend_selection_page_up(
        &mut self,
        _: &crate::ExtendSelectionPageUp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.extend_selection(FocusMovement::PageUp, window, cx);
    }

    fn on_action_extend_selection_page_down(
        &mut self,
        _: &crate::ExtendSelectionPageDown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.extend_selection(FocusMovement::PageDown, window, cx);
    }
}

impl Render for OlyvoApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_controls(window, cx);
        let theme = cx.theme();
        // The window title follows the active tab (its derived page title), so
        // the AX tree and the platform window both describe what is on screen.
        let window_title = {
            let store = self.store.read(cx);
            let title = store
                .tabs()
                .iter()
                .find(|tab| tab.id() == store.active_tab_id())
                .map(|tab| tab.title())
                .unwrap_or_else(|| "Olyvo".to_owned());
            format!("{title} — Olyvo")
        };
        if window.window_title() != window_title {
            window.set_window_title(&window_title);
        }
        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(self.render_title_bar(cx))
            .child(
                div()
                    .size_full()
                    .flex()
                    .min_h_0()
                    .on_action(cx.listener(Self::on_action_new_tab))
                    .on_action(cx.listener(Self::on_action_close_tab))
                    .on_action(cx.listener(Self::on_action_focus_primary))
                    .on_action(cx.listener(Self::on_action_focus_secondary))
                    .on_action(cx.listener(Self::on_action_toggle_inspector))
                    .on_action(cx.listener(Self::on_action_toggle_dock))
                    .on_action(cx.listener(Self::on_action_cancel_active_transfer))
                    .on_action(cx.listener(Self::on_action_retry_transfer))
                    .on_action(cx.listener(Self::on_action_go_home))
                    .on_action(cx.listener(Self::on_action_go_browse))
                    .on_action(cx.listener(Self::on_action_go_search))
                    .on_action(cx.listener(Self::on_action_focus_search))
                    .on_action(cx.listener(Self::on_action_open_settings))
                    .on_action(cx.listener(Self::on_action_focus_filter))
                    .child(self.render_sidebar(cx))
                    .child(
                        v_flex()
                            .flex_1()
                            .h_full()
                            .min_w_0()
                            .on_action(cx.listener(Self::on_action_open_selected))
                            .on_action(cx.listener(Self::on_action_navigate_up))
                            .on_action(cx.listener(Self::on_action_navigate_back))
                            .on_action(cx.listener(Self::on_action_navigate_forward))
                            .on_action(cx.listener(Self::on_action_refresh))
                            .on_action(cx.listener(Self::on_action_select_all_rows))
                            .on_action(cx.listener(Self::on_action_extend_selection_up))
                            .on_action(cx.listener(Self::on_action_extend_selection_down))
                            .on_action(cx.listener(Self::on_action_extend_selection_first))
                            .on_action(cx.listener(Self::on_action_extend_selection_last))
                            .on_action(cx.listener(Self::on_action_extend_selection_page_up))
                            .on_action(cx.listener(Self::on_action_extend_selection_page_down))
                            .child(self.render_toolbar(cx))
                            .when_some(self.render_banner(cx), |this, banner| this.child(banner))
                            .child(self.render_route(cx))
                            .child(self.render_dock(cx))
                            .child(self.render_status_bar(cx)),
                    ),
            )
    }
}

const NAV_ITEMS: [(&str, IconName, Route); 6] = [
    ("首页", IconName::House, Route::Home),
    ("搜索", IconName::Search, Route::Search),
    ("账号", IconName::Cloud, Route::Accounts),
    ("最近", IconName::Clock, Route::Recent),
    ("传输", IconName::ListChecks, Route::Transfers),
    ("设置", IconName::Settings, Route::Settings),
];

fn route_icon(route: Route) -> IconName {
    match route {
        Route::Home => IconName::House,
        Route::Search => IconName::Search,
        Route::Accounts => IconName::Cloud,
        Route::Recent => IconName::Clock,
        Route::Transfers => IconName::ListChecks,
        Route::Settings => IconName::Settings,
        Route::Browse => IconName::FolderOpen,
        Route::Setup => IconName::Settings,
        Route::AddCloud => IconName::Cloud,
    }
}

fn task_state_style(state: TaskState, cx: &App) -> (IconName, Hsla) {
    let theme = cx.theme();
    match state {
        TaskState::Running => (IconName::CircleDashed, theme.primary),
        TaskState::Completed => (IconName::CircleCheck, theme.success),
        TaskState::Failed => (IconName::CircleX, theme.danger),
        TaskState::Cancelled => (IconName::CircleMinus, theme.warning),
    }
}

fn dock_summary(tasks: &[TaskSnapshot], interrupted: usize) -> String {
    let active = tasks.iter().filter(|task| task.is_running()).count();
    let ended = tasks.len() - active;
    if active > 0 {
        if ended > 0 {
            format!("{active} 个进行中 · {ended} 个已结束")
        } else {
            format!("{active} 个进行中")
        }
    } else if ended > 0 {
        format!("{ended} 个已结束")
    } else if interrupted > 0 {
        format!("{interrupted} 个中断记录")
    } else {
        "暂无进行中的传输".to_owned()
    }
}

/// Most recent running task that can still be cancelled. A task already
/// waiting for the child to be reaped is not cancelled twice.
fn cancel_candidate(tasks: &[TaskSnapshot]) -> Option<TaskId> {
    tasks
        .iter()
        .rev()
        .find(|task| task.is_running() && !task.cancelling)
        .map(|task| task.id)
}

/// Most recent terminal run that still has something safe to retry.
fn retry_candidate(tasks: &[TaskSnapshot]) -> Option<&TaskSnapshot> {
    tasks.iter().rev().find(|task| task.retry_affordance())
}

/// Retry request from the roots the user approved. The receipt or the journal
/// is never used as proof of a write; the approval dialog re-lists the
/// destination before anything is copied.
fn retry_request_from_task(task: &TaskSnapshot) -> Option<TransferRequest> {
    if !task.retry_affordance() {
        return None;
    }
    Some(TransferRequest {
        source: task.source.clone(),
        destination: task.destination.clone(),
        items: task.roots.clone(),
    })
}

/// Effects of one poll tick, separated from GPUI so the "changed but not
/// finished" path has a regression test: intermediate progress (an item, a
/// phase or the elapsed second) must request a repaint, not only a terminal
/// task.
#[derive(Debug, Default, PartialEq, Eq)]
struct PollActions {
    notify: bool,
    refresh_history: bool,
    refresh_destinations: Vec<CloudPath>,
}

fn poll_actions(report: transfer_service::PollReport) -> PollActions {
    PollActions {
        notify: report.changed,
        refresh_history: !report.finished.is_empty(),
        refresh_destinations: report
            .finished
            .into_iter()
            .map(|task| task.destination)
            .collect(),
    }
}

fn account_error(state: &crate::accounts_model::AccountsState) -> Option<&OnboardingFailure> {
    match &state.onboarding {
        OnboardingPhase::Failed(failure) => Some(failure),
        _ => None,
    }
}

fn page(id: &'static str, title: &'static str, subtitle: &'static str, cx: &App) -> Stateful<Div> {
    v_flex()
        .id(id)
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scroll()
        .p_6()
        .gap_4()
        .child(
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_lg()
                        .font_semibold()
                        .text_color(cx.theme().foreground)
                        .child(title),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(subtitle),
                ),
        )
}

fn card(title: &'static str, cx: &App) -> Div {
    let theme = cx.theme();
    v_flex()
        .flex_1()
        .min_w(CARD_MIN_WIDTH)
        .gap_3()
        .p_4()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(theme.border)
        .bg(card_surface(theme))
        .child(
            div()
                .text_sm()
                .font_semibold()
                .text_color(theme.foreground)
                .child(title),
        )
}

fn detail_row(label: &'static str, value: SharedString, cx: &App) -> Div {
    h_flex()
        .w_full()
        .min_w_0()
        .items_start()
        .justify_between()
        .gap_2()
        .child(
            div()
                .flex_shrink_0()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(label),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_right()
                .text_sm()
                .font_features(tabular_figures())
                .text_color(cx.theme().foreground)
                .child(value),
        )
}

#[cfg(test)]
mod tests {
    // Explicit import only: the parent's `gpui_kit::*` glob would shadow the
    // standard `#[test]` attribute with GPUI's test macro.
    use super::{
        PollActions, cancel_candidate, dock_summary, poll_actions, retry_candidate,
        retry_request_from_task,
    };
    use crate::transfer_service::{PollReport, TaskSnapshot, TaskState};
    use olyvo_domain::{CloudPath, CopyPreviewItem, VerificationLevel};

    fn task(id: u64, state: TaskState) -> TaskSnapshot {
        TaskSnapshot {
            id,
            run_id: format!("run-{id}"),
            source: CloudPath::parse("drive:src").unwrap(),
            destination: CloudPath::parse("backup:docs").unwrap(),
            state,
            phase: None,
            files_total: 1,
            dirs_total: 0,
            copied: usize::from(state == TaskState::Completed),
            skipped: 0,
            failed: 0,
            pending: 0,
            bytes_total: Some(5),
            bytes_copied: Some(5),
            current_item: None,
            cancelling: false,
            elapsed_secs: 1,
            issues: Vec::new(),
            journal_error: None,
            checkpoint_failures: 0,
            verification: VerificationLevel::Size,
            capabilities: crate::transfer_service::TransferCapabilities::default(),
            roots: vec![CopyPreviewItem {
                name: "src".to_owned(),
                is_dir: false,
                bytes: Some(5),
            }],
            receipt: None,
        }
    }

    fn terminal_task(destination: &str) -> TaskSnapshot {
        let mut task = task(7, TaskState::Completed);
        task.destination = CloudPath::parse(destination).unwrap();
        task
    }

    #[test]
    fn intermediate_progress_requests_a_repaint() {
        // Regression for the P1 review finding: a running task with no terminal
        // event must still repaint, otherwise the dock freezes at approval time.
        let actions = poll_actions(PollReport {
            changed: true,
            finished: Vec::new(),
        });
        assert_eq!(
            actions,
            PollActions {
                notify: true,
                refresh_history: false,
                refresh_destinations: Vec::new(),
            }
        );
    }

    #[test]
    fn an_idle_poll_does_not_repaint() {
        let actions = poll_actions(PollReport::default());
        assert!(!actions.notify);
        assert!(!actions.refresh_history);
        assert!(actions.refresh_destinations.is_empty());
    }

    #[test]
    fn a_terminal_task_repaints_and_refreshes_its_destination() {
        let actions = poll_actions(PollReport {
            changed: true,
            finished: vec![terminal_task("backup:docs")],
        });
        assert!(actions.notify);
        assert!(actions.refresh_history);
        assert_eq!(
            actions.refresh_destinations,
            vec![CloudPath::parse("backup:docs").unwrap()]
        );
    }

    #[test]
    fn dock_summary_counts_running_ended_and_interrupted_runs() {
        let mut running = task(1, TaskState::Running);
        running.cancelling = true;
        let completed = task(2, TaskState::Completed);
        assert_eq!(
            dock_summary(&[running.clone(), completed.clone()], 0),
            "1 个进行中 · 1 个已结束"
        );
        assert_eq!(dock_summary(&[running], 0), "1 个进行中");
        assert_eq!(dock_summary(&[completed], 0), "1 个已结束");
        assert_eq!(dock_summary(&[], 3), "3 个中断记录");
        assert_eq!(dock_summary(&[], 0), "暂无进行中的传输");
    }

    #[test]
    fn cancel_picks_the_latest_running_task_that_is_not_already_cancelling() {
        let running = task(1, TaskState::Running);
        let mut cancelling = task(2, TaskState::Running);
        cancelling.cancelling = true;
        let completed = task(3, TaskState::Completed);
        assert_eq!(
            cancel_candidate(&[running.clone(), cancelling, completed]),
            Some(1)
        );
        assert_eq!(cancel_candidate(std::slice::from_ref(&running)), Some(1));
        assert_eq!(cancel_candidate(&[task(4, TaskState::Completed)]), None);
    }

    #[test]
    fn retry_skips_completed_and_running_runs_and_uses_approved_roots() {
        let completed = task(1, TaskState::Completed);
        let running = task(2, TaskState::Running);
        let failed = task(3, TaskState::Failed);
        let tasks = [completed, running, failed];
        let candidate = retry_candidate(&tasks).expect("failed run is retryable");
        assert_eq!(candidate.id, 3);

        let request = retry_request_from_task(candidate).expect("retry request");
        assert_eq!(request.source.to_string(), "drive:src");
        assert_eq!(request.destination.to_string(), "backup:docs");
        assert_eq!(request.items.len(), 1);
        assert_eq!(request.items[0].name, "src");

        assert!(retry_candidate(&tasks[..2]).is_none());
        let mut no_roots = task(4, TaskState::Failed);
        no_roots.roots.clear();
        assert!(retry_request_from_task(&no_roots).is_none());
    }
}
