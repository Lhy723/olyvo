//! Arc Floating Canvas main shell (`OlyvoApp`).
//!
//! Coordinates the translucent left `SidebarView`, the `8px`-inset floating
//! workspace card(s) (Welcome gate, Single Browse + `WorkspaceHeaderView`,
//! ArcMD Split-Card Dual Pane with hover pill splitter, Recent, Transfers),
//! the optional `InspectorView`, signal-driven background service wakeups,
//! conditional 1s elapsed ticker, window appearance observation, and clean
//! preference persistence.

use crate::async_signal::AsyncSignal;
use crate::backend_config_model::ConfigCommand;
use crate::copy_plan;
use crate::destination_picker;
use crate::download_dialog::{self, DownloadPanelHandle};
use crate::download_model::{DownloadFailure, DownloadPlan, download_from_selection};
use crate::download_service::{DownloadId, DownloadService, DownloadSnapshot, DownloadState};
use crate::help;
use crate::rclone_backend::RcloneBackend;
use crate::receipt;
use crate::search::{self as search_view, HitActions, IndexActions};
use crate::search_model::{self, SearchNotice};
use crate::session::{
    ActiveSheet, Command, Connection, FocusMovement, PaneId, PaneLayout, Route, TransferSnapshot,
    WorkspaceView,
};
use crate::settings::{self, RowDensity, TabSnapshot, ThemePreference, UiPrefs};
use crate::store::{SessionStore, StoreEvent};
use crate::theme::{
    MIN_PANE_WIDTH, Palette, SEARCH_MODAL_WIDTH, SIDEBAR_WIDTH, apply_theme_tuning, tabular_figures,
};
use crate::transfer_service::{
    self, PollReport, TaskId, TaskSnapshot, TaskState, TransferRequest, TransferService,
};
use crate::transfers::{self, TransferHistory};
use crate::views::file_list::{
    CopyRequestHandler, FileListView, InspectRequestHandler, OpenFileHandler,
};
use crate::views::header::WorkspaceHeaderView;
use crate::views::inspector::InspectorView;
use crate::views::sidebar::SidebarView;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::sidebar::SidebarToggleButton;
use gpui_kit::component::{
    Icon, Sizable as _, StyledExt as _, Theme, ThemeMode, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_catalog::SearchHit;
use olyvo_domain::CloudPath;
use std::rc::Rc;
use std::time::{Duration, Instant};

const PANE_GAP_PX: f32 = 10.0;
const CANVAS_PADDING_PX: f32 = 8.0;
const ELAPSED_TICK_INTERVAL: Duration = Duration::from_secs(1);

/// True only while at least one transfer or download task is actively running.
/// When false, no periodic elapsed timer is kept alive on the window.
pub(crate) fn needs_elapsed_ticker(transfers_active: bool, downloads_active: bool) -> bool {
    transfers_active || downloads_active
}

/// Computes the clamped split ratio in `[min_ratio, 1.0 - min_ratio]` so
/// neither split card shrinks below `min_pane_width`.
pub(crate) fn compute_split_ratio(
    cursor_x: f32,
    container_left: f32,
    container_width: f32,
    min_pane_width: f32,
) -> f32 {
    let usable = (container_width - PANE_GAP_PX).max(1.0);
    if usable <= min_pane_width * 2.0 {
        return 0.5;
    }
    let min_ratio = (min_pane_width / usable).clamp(0.25, 0.48);
    let max_ratio = (1.0 - min_ratio).clamp(0.52, 0.75);
    let raw = (cursor_x - container_left) / container_width.max(1.0);
    if !raw.is_finite() {
        return 0.5;
    }
    raw.clamp(min_ratio, max_ratio)
}

pub(crate) fn resolve_dark_mode(pref: ThemePreference, window: &Window) -> bool {
    match pref {
        ThemePreference::Dark => true,
        ThemePreference::Light => false,
        ThemePreference::System => matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        ),
    }
}

fn sync_theme_for_window(pref: ThemePreference, window: &Window, cx: &mut App) {
    let target_dark = resolve_dark_mode(pref, window);
    if Theme::global(cx).mode.is_dark() != target_dark {
        let mode = if target_dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        };
        Theme::change(mode, None, cx);
        apply_theme_tuning(cx);
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct PollActions {
    pub notify: bool,
    pub refresh_history: bool,
    pub refresh_destinations: Vec<CloudPath>,
}

pub(crate) fn poll_actions(report: PollReport) -> PollActions {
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

fn cancel_candidate(tasks: &[TaskSnapshot]) -> Option<TaskId> {
    tasks
        .iter()
        .rev()
        .find(|task| task.is_running() && !task.cancelling)
        .map(|task| task.id)
}

fn retry_candidate(tasks: &[TaskSnapshot]) -> Option<&TaskSnapshot> {
    tasks.iter().rev().find(|task| task.retry_affordance())
}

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

pub(crate) struct OlyvoApp {
    store: Entity<SessionStore>,
    sidebar: Entity<SidebarView>,
    header: Entity<WorkspaceHeaderView>,
    file_lists: [Entity<FileListView>; 2],
    inspector: Entity<InspectorView>,
    legacy_add_cloud: Entity<crate::add_cloud::AddCloudView>,
    legacy_search_input: Entity<InputState>,
    service: TransferService,
    downloads: DownloadService,
    download_panel: Option<(DownloadId, DownloadPanelHandle)>,
    history: TransferHistory,
    history_generation: u64,
    theme_pref: ThemePreference,
    row_density: RowDensity,
    elapsed_ticker_running: bool,
    split_dragging: bool,
    last_bounds: Bounds<Pixels>,
    last_persisted_route: Route,
    _subscriptions: Vec<Subscription>,
    _async_tasks: Vec<Task<()>>,
}

impl OlyvoApp {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>, prefs: UiPrefs) -> Self {
        let theme_pref = settings::load_theme_pref();
        sync_theme_for_window(theme_pref, window, cx);

        let initial_route = prefs.route;
        let row_density = prefs.row_density;
        let store = cx.new(|_| SessionStore::from_prefs(&prefs));

        // Restore saved folder on Browse if present.
        if let Some(first_tab) = prefs
            .tabs
            .get(prefs.active_tab)
            .or_else(|| prefs.tabs.first())
            && first_tab.route == Route::Browse
            && let Some(path) = first_tab
                .browse_path
                .as_deref()
                .and_then(|raw| CloudPath::parse(raw).ok())
        {
            store.update(cx, |s, cx| {
                s.dispatch(
                    Command::Navigate {
                        pane: PaneId::Primary,
                        path,
                    },
                    cx,
                );
            });
        }

        store.update(cx, |s, cx| {
            s.dispatch(Command::Probe, cx);
            s.dispatch(Command::Config(ConfigCommand::RefreshManagedRemotes), cx);
        });

        let (transfer_tx, mut transfer_rx) = AsyncSignal::pair();
        let (download_tx, mut download_rx) = AsyncSignal::pair();
        let (catalog_tx, mut catalog_rx) = AsyncSignal::pair();
        store.read(cx).set_catalog_notifier(catalog_tx);

        let service = TransferService::open_default_with_signal(transfer_tx);
        let downloads = DownloadService::new_with_signal(download_tx);

        let sidebar = cx.new(|cx| SidebarView::new(store.clone(), cx));

        let weak_app = cx.entity().downgrade();
        let on_copy_to_other = {
            let this = weak_app.clone();
            Rc::new(move |window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |app, cx| app.open_copy_to_other_or_picker(window, cx));
            })
        };
        let header = cx
            .new(|cx| WorkspaceHeaderView::new(store.clone(), Some(on_copy_to_other), window, cx));

        let make_open_file = || -> OpenFileHandler {
            let this = weak_app.clone();
            Rc::new(move |parent, entry, window, cx| {
                let _ = this.update(cx, |app, cx| app.browse_download(parent, entry, window, cx));
            })
        };
        let make_copy_selected = || -> CopyRequestHandler {
            let this = weak_app.clone();
            Rc::new(move |pane, window, cx| {
                let _ = this.update(cx, |app, cx| {
                    app.dispatch(Command::SetActivePane(pane), cx);
                    app.open_copy(window, cx);
                });
            })
        };
        let make_inspect_selected = || -> InspectRequestHandler {
            let store = store.clone();
            Rc::new(move |pane, _window, cx| {
                store.update(cx, |s, cx| {
                    s.dispatch(Command::SetActivePane(pane), cx);
                    s.dispatch(Command::SetInspector(true), cx);
                });
            })
        };

        let file_lists = [
            cx.new(|cx| {
                FileListView::new(
                    PaneId::Primary,
                    store.clone(),
                    row_density,
                    make_open_file(),
                    make_copy_selected(),
                    make_inspect_selected(),
                    cx,
                )
            }),
            cx.new(|cx| {
                FileListView::new(
                    PaneId::Secondary,
                    store.clone(),
                    row_density,
                    make_open_file(),
                    make_copy_selected(),
                    make_inspect_selected(),
                    cx,
                )
            }),
        ];

        let inspector = {
            let on_dl = {
                let this = cx.entity().downgrade();
                Rc::new(move |parent, entry, window: &mut Window, cx: &mut App| {
                    let _ = this.update(cx, |app: &mut OlyvoApp, cx| {
                        app.browse_download(parent, entry, window, cx)
                    });
                })
            };
            let on_cp = {
                let this = cx.entity().downgrade();
                Rc::new(move |window: &mut Window, cx: &mut App| {
                    let _ = this.update(cx, |app: &mut OlyvoApp, cx| app.open_copy(window, cx));
                })
            };
            cx.new(|cx| InspectorView::new(store.clone(), on_dl, on_cp, cx))
        };

        let legacy_add_cloud =
            cx.new(|cx| crate::add_cloud::AddCloudView::new(store.clone(), window, cx));
        let legacy_search_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("搜索所有云盘的文件名…")
                .default_value(store.read(cx).state().search().query().to_owned())
        });

        let search_sub = cx.subscribe_in(
            &legacy_search_input,
            window,
            |this, input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = input.read(cx).value().to_string();
                    if value != this.store.read(cx).state().search().query() {
                        this.dispatch(Command::SetSearchQuery(value), cx);
                    }
                }
            },
        );

        let store_sub = cx.subscribe_in(
            &store,
            window,
            |this, store, _ev: &StoreEvent, window, cx| {
                store.update(cx, |s, cx| s.auto_open_initial_remote(cx));
                let state = store.read(cx).state();
                let route = state.route();
                let active_sheet = state.active_sheet();
                if route != this.last_persisted_route {
                    this.last_persisted_route = route;
                    let prefs = this.snapshot_prefs(cx);
                    settings::save_ui_prefs_async(prefs, cx.background_executor());
                }
                if active_sheet == ActiveSheet::Help {
                    store.update(cx, |s, cx| s.dispatch(Command::CloseSheet, cx));
                    help::open_help(window, cx);
                } else if active_sheet == ActiveSheet::CommandSearch {
                    let input = this.legacy_search_input.clone();
                    input.update(cx, |state, cx| state.focus(window, cx));
                }
                cx.notify();
            },
        );

        let appearance_sub = cx.observe_window_appearance(window, |this, window, cx| {
            if this.theme_pref == ThemePreference::System {
                sync_theme_for_window(this.theme_pref, window, cx);
                cx.notify();
            }
        });

        let close_store = store.clone();
        let close_density = row_density;
        window.on_window_should_close(cx, move |window, cx| {
            let bounds = window.bounds();
            let prefs = Self::prefs_from_bounds_and_store(
                f32::from(bounds.size.width),
                f32::from(bounds.size.height),
                close_density,
                close_store.read(cx),
            );
            settings::save_ui_prefs(&prefs);
            true
        });

        let bounds_sub = cx.observe_window_bounds(window, |this, window, _cx| {
            this.last_bounds = window.bounds();
        });

        let quit_sub = cx.on_app_quit(|this, cx| {
            let prefs = this.snapshot_prefs(cx);
            settings::save_ui_prefs(&prefs);
            async {}
        });

        // Signal-driven zero-idle async tasks.
        let transfer_task = cx.spawn(async move |this, cx| {
            loop {
                transfer_rx.notified().await;
                if this.update(cx, |app, cx| app.poll_transfers(cx)).is_err() {
                    break;
                }
            }
        });
        let download_task = cx.spawn(async move |this, cx| {
            loop {
                download_rx.notified().await;
                if this.update(cx, |app, cx| app.poll_downloads(cx)).is_err() {
                    break;
                }
            }
        });
        let catalog_task = cx.spawn(async move |this, cx| {
            loop {
                catalog_rx.notified().await;
                if this.update(cx, |app, cx| app.poll_catalog(cx)).is_err() {
                    break;
                }
            }
        });

        let mut app = Self {
            store,
            sidebar,
            header,
            file_lists,
            inspector,
            legacy_add_cloud,
            legacy_search_input,
            service,
            downloads,
            download_panel: None,
            history: TransferHistory::default(),
            history_generation: 0,
            theme_pref,
            row_density,
            elapsed_ticker_running: false,
            split_dragging: false,
            last_bounds: window.bounds(),
            last_persisted_route: initial_route,
            _subscriptions: vec![store_sub, search_sub, appearance_sub, bounds_sub, quit_sub],
            _async_tasks: vec![transfer_task, download_task, catalog_task],
        };
        app.refresh_history(cx);
        app
    }

    fn dispatch(&mut self, command: Command, cx: &mut Context<Self>) {
        self.store
            .update(cx, |store, cx| store.dispatch(command, cx));
    }

    fn active_pane(&self, cx: &App) -> PaneId {
        self.store.read(cx).state().active_pane()
    }

    fn focus_pane(&self, pane: PaneId, window: &mut Window, cx: &mut App) {
        let target = self.file_lists[pane.index()].clone();
        target.update(cx, |view, cx| view.focus(window, cx));
    }

    fn prefs_from_bounds_and_store(
        width: f32,
        height: f32,
        row_density: RowDensity,
        store: &SessionStore,
    ) -> UiPrefs {
        let state = store.state();
        let tab_snap = match state.route() {
            Route::Browse => state
                .pane(PaneId::Primary)
                .location()
                .map(TabSnapshot::from_browse)
                .unwrap_or_else(|| TabSnapshot::from_route(Route::Browse)),
            route => TabSnapshot::from_route(route),
        };
        let mut prefs = UiPrefs::with_tabs(width, height, &[tab_snap], 0);
        prefs.sidebar_collapsed = state.sidebar_collapsed();
        prefs.row_density = row_density;
        prefs.last_remote = state
            .pane(PaneId::Primary)
            .location()
            .map(|p| p.remote().to_owned());
        prefs
    }

    fn snapshot_prefs(&self, cx: &App) -> UiPrefs {
        Self::prefs_from_bounds_and_store(
            f32::from(self.last_bounds.size.width),
            f32::from(self.last_bounds.size.height),
            self.row_density,
            self.store.read(cx),
        )
    }

    fn sync_active_counts_and_ticker(&mut self, cx: &mut Context<Self>) {
        let transfers_active = self.service.active_count();
        let downloads_active = self.downloads.tasks().filter(|t| t.is_running()).count();
        let total_active = transfers_active + downloads_active;
        self.sidebar.update(cx, |sb, cx| {
            sb.set_active_tasks_count(total_active, cx);
        });

        if needs_elapsed_ticker(transfers_active > 0, downloads_active > 0)
            && !self.elapsed_ticker_running
        {
            self.elapsed_ticker_running = true;
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(ELAPSED_TICK_INTERVAL).await;
                    let keep_going = this.update(cx, |app, cx| {
                        app.poll_transfers(cx);
                        app.poll_downloads(cx);
                        let active_tx = app.service.active_count() > 0;
                        let active_dl = app.downloads.tasks().any(|t| t.is_running());
                        if !needs_elapsed_ticker(active_tx, active_dl) {
                            app.elapsed_ticker_running = false;
                            false
                        } else {
                            true
                        }
                    });
                    match keep_going {
                        Ok(true) => continue,
                        _ => break,
                    }
                }
            })
            .detach();
        }
    }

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
        self.sync_active_counts_and_ticker(cx);
        if actions.notify {
            cx.notify();
        }
    }

    fn poll_downloads(&mut self, cx: &mut Context<Self>) {
        let report = self.downloads.poll(Instant::now());
        if let Some((id, panel)) = &self.download_panel {
            if let Some(snapshot) = self.downloads.tasks().find(|task| task.id == *id) {
                download_dialog::update_panel(panel, snapshot.clone(), cx);
            }
            let finished = report.finished.iter().any(|task| task.id == *id);
            if finished && !self.downloads.tasks().any(|task| task.id == *id) {
                self.download_panel = None;
            }
        }
        self.sync_active_counts_and_ticker(cx);
        if report.changed {
            cx.notify();
        }
    }

    fn poll_catalog(&mut self, cx: &mut Context<Self>) {
        self.store.update(cx, |store, cx| store.poll_catalog(cx));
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
                let snapshot = TransferSnapshot {
                    total: history.records.len(),
                    interrupted: history.interrupted_count(),
                    resumable: history.resumable_count(),
                    load_error: history.load_error.clone(),
                    skipped_lines: history.skipped_lines,
                    ignored_events: history.ignored_events,
                    journal_path: history.journal_path.clone(),
                };
                app.history = history;
                app.dispatch(Command::SetTransferSnapshot(snapshot), cx);
            });
        })
        .detach();
    }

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

    fn start_download(&mut self, plan: DownloadPlan, window: &mut Window, cx: &mut Context<Self>) {
        match self.downloads.start(plan) {
            Ok(id) => {
                let snapshot = self
                    .downloads
                    .tasks()
                    .find(|task| task.id == id)
                    .expect("started download has a snapshot")
                    .clone();
                self.open_download_panel(id, snapshot, window, cx);
                self.sync_active_counts_and_ticker(cx);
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
                let _ = cancel_owner.update(cx, |app, cx| {
                    app.downloads.cancel(download_id);
                    cx.notify();
                });
            },
            move |snapshot, _window, cx| {
                let result = crate::download_model::DownloadResult {
                    name: snapshot.name.clone(),
                    path: snapshot.path.clone(),
                    bytes: snapshot.bytes,
                };
                let download_id = snapshot.id;
                let owner = open_owner.clone();
                let work = cx.background_spawn(async move {
                    crate::download_service::open_with_default_app(&result).err()
                });
                cx.spawn(async move |cx| {
                    if let Some(failure) = work.await {
                        let _ = owner.update(cx, |app, cx| {
                            app.downloads.record_failure(download_id, failure);
                            if let Some((panel_id, handle)) = &app.download_panel
                                && *panel_id == download_id
                                && let Some(snap) =
                                    app.downloads.tasks().find(|t| t.id == download_id)
                            {
                                download_dialog::update_panel(handle, snap.clone(), cx);
                            }
                            cx.notify();
                        });
                    }
                })
                .detach();
            },
        );
        self.download_panel = Some((id, handle));
    }

    fn show_download_failure(
        &self,
        failure: DownloadFailure,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
        let _ =
            download_dialog::open_download_dialog(window, cx, snapshot, |_, _| {}, |_, _, _| {});
    }

    fn open_copy_to_other_or_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.store.read(cx).state();
        if state.pane_layout() == PaneLayout::TwoPane
            && let Ok(selection) = state.copy_selection()
            && let Some(destination) = state.copy_destination().cloned()
            && destination.is_app_owned() == selection.source.is_app_owned()
        {
            let request = TransferRequest {
                source: selection.source,
                destination,
                items: selection.items,
            };
            self.open_copy_plan(request, self.service.journal_available(), window, cx);
            return;
        }
        self.open_copy(window, cx);
    }

    fn open_copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(selection) = self.store.read(cx).state().copy_selection() else {
            return;
        };
        let state = self.store.read(cx).state();
        let remotes = state.visible_remotes();
        let suggested = state.copy_destination().cloned();
        let owner = cx.entity().downgrade();
        destination_picker::open(
            selection.source.clone(),
            remotes,
            suggested,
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
                let Some(app) = this.upgrade() else {
                    return Err(SharedString::from("窗口正在关闭，未开始复制。"));
                };
                app.update(cx, |app, cx| {
                    let result = app
                        .service
                        .start_with_capabilities(approved, RcloneBackend::new(), Some(capabilities))
                        .map(|_| ())
                        .map_err(|failure| SharedString::from(failure.message()));
                    app.sync_active_counts_and_ticker(cx);
                    cx.notify();
                    result
                })
            },
        );
    }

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
        let retry = retry_request_from_task(&task).map(|request| {
            let this = cx.entity().downgrade();
            let journal_available = self.service.journal_available();
            Rc::new(move |window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |app, cx| {
                    app.open_copy_plan(request.clone(), journal_available, window, cx);
                });
            }) as receipt::RetryHandler
        });
        receipt::open_receipt(window, cx, task, retry);
    }

    fn search_reveal(&mut self, hit: SearchHit, window: &mut Window, cx: &mut Context<Self>) {
        self.dispatch(Command::CloseSheet, cx);
        self.dispatch(Command::SetWorkspaceView(WorkspaceView::Browse), cx);
        self.dispatch(
            Command::RevealHit {
                pane: PaneId::Primary,
                hit,
            },
            cx,
        );
        self.focus_pane(PaneId::Primary, window, cx);
    }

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
        let state = self.store.read(cx).state();
        let remotes = state.visible_remotes();
        let suggested = state.copy_destination().cloned();
        let app = cx.entity().downgrade();
        destination_picker::open(
            source.clone(),
            remotes,
            suggested,
            window,
            cx,
            move |dest, window, cx| {
                let _ = app.update(cx, |_app, cx| {
                    let hit = hit.clone();
                    let source = source.clone();
                    let source_for_list = source.clone();
                    let work = cx.background_spawn(async move {
                        crate::rclone_backend::list_location(&source_for_list)
                    });
                    let this = cx.entity().downgrade();
                    window
                        .spawn(cx, async move |cx| {
                            let res = work.await;
                            let _ = cx.update(move |window, cx| {
                                let Some(app) = this.upgrade() else {
                                    return;
                                };
                                app.update(cx, |app, cx| match res {
                                    Ok(entries) => {
                                        let Some(entry) =
                                            entries.into_iter().find(|e| e.name == hit.name)
                                        else {
                                            app.dispatch(
                                                Command::SetSearchNotice(Some(
                                                    SearchNotice::Failure(
                                                        search_model::SearchActionFailure::Missing,
                                                    ),
                                                )),
                                                cx,
                                            );
                                            return;
                                        };
                                        let request = TransferRequest {
                                            source: source.clone(),
                                            destination: dest.clone(),
                                            items: vec![olyvo_domain::CopyPreviewItem {
                                                name: entry.name,
                                                is_dir: entry.is_dir,
                                                bytes: entry.bytes,
                                            }],
                                        };
                                        app.dispatch(Command::CloseSheet, cx);
                                        app.open_copy_plan(
                                            request,
                                            app.service.journal_available(),
                                            window,
                                            cx,
                                        );
                                    }
                                    Err(_) => {
                                        app.dispatch(
                                            Command::SetSearchNotice(Some(SearchNotice::Failure(
                                                search_model::SearchActionFailure::Missing,
                                            ))),
                                            cx,
                                        );
                                    }
                                });
                            });
                        })
                        .detach();
                });
            },
        );
    }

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
        let parent_for_list = parent.clone();
        let work =
            cx.background_spawn(
                async move { crate::rclone_backend::list_location(&parent_for_list) },
            );
        window
            .spawn(cx, async move |cx| {
                let res = work.await;
                let _ = cx.update(move |window, cx| {
                    let Some(app) = this.upgrade() else {
                        return;
                    };
                    app.update(cx, |app, cx| match res {
                        Ok(entries) => {
                            let Some(entry) = entries.into_iter().find(|e| e.name == hit.name)
                            else {
                                app.show_download_failure(DownloadFailure::Missing, window, cx);
                                return;
                            };
                            app.browse_download(parent.clone(), entry, window, cx);
                        }
                        Err(_) => {
                            app.show_download_failure(DownloadFailure::ListingFailed, window, cx);
                        }
                    });
                });
            })
            .detach();
    }

    fn split_container_geometry(&self, sidebar_collapsed: bool) -> (f32, f32) {
        let left = if sidebar_collapsed {
            CANVAS_PADDING_PX
        } else {
            f32::from(SIDEBAR_WIDTH)
        };
        let win_width = f32::from(self.last_bounds.size.width).max(760.0);
        let width = (win_width - left - CANVAS_PADDING_PX).max(1.0);
        (left, width)
    }

    fn hit_actions(&self, cx: &Context<Self>) -> HitActions {
        HitActions {
            reveal: {
                let this = cx.entity().downgrade();
                Rc::new(move |hit, window, cx| {
                    let _ = this.update(cx, |app, cx| app.search_reveal(hit, window, cx));
                })
            },
            copy: {
                let this = cx.entity().downgrade();
                Rc::new(move |hit, window, cx| {
                    let _ = this.update(cx, |app, cx| app.search_copy(hit, window, cx));
                })
            },
            copy_path: {
                let this = cx.entity().downgrade();
                Rc::new(move |hit, _window, cx| {
                    let _ = this.update(cx, |app, cx| app.search_copy_path(hit, cx));
                })
            },
            download: {
                let this = cx.entity().downgrade();
                Rc::new(move |hit, window, cx| {
                    let _ = this.update(cx, |app, cx| app.download_hit(hit, window, cx));
                })
            },
        }
    }

    fn render_welcome_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let palette = Palette::current(cx);
        let state = self.store.read(cx).state();
        let conn = state.connection();
        let missing_rclone = matches!(conn, Connection::MissingRclone | Connection::Broken(_));
        let store_add = self.store.clone();
        let store_probe = self.store.clone();

        v_flex()
            .flex_1()
            .min_h_0()
            .rounded(px(12.))
            .bg(palette.card_bg)
            .border_1()
            .border_color(palette.border)
            .overflow_hidden()
            // Top 1px inner edge highlight
            .child(div().w_full().h(px(1.)).bg(palette.inset_highlight))
            .child(self.header.clone())
            .child(
                v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .p_8()
                    .gap_4()
                    .child(
                        div()
                            .size(px(56.))
                            .rounded(px(14.))
                            .bg(palette.accent_soft)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(Icon::new(IconName::Cloud).large().text_color(palette.accent_text)),
                    )
                    .child(
                        div()
                            .text_lg()
                            .font_semibold()
                            .text_color(palette.text)
                            .child(if missing_rclone {
                                "需要本地 rclone"
                            } else {
                                "连接你的第一个云盘"
                            }),
                    )
                    .child(
                        div()
                            .max_w(px(460.))
                            .text_center()
                            .text_sm()
                            .text_color(palette.text_muted)
                            .child(if missing_rclone {
                                "Olyvo 使用本机 rclone 只读浏览云端目录，并仅在显式确认后执行不覆盖复制。请先安装 rclone（>= 1.76.0）后重新检测。"
                            } else {
                                "所有浏览默认只读；跨盘复制必须经预览确认且绝不覆盖同名文件。现在添加一个网盘即可开始浏览和建立本机文件名索引。"
                            }),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .when(missing_rclone, |this| {
                                this.child(
                                    Button::new("welcome-reprobe")
                                        .primary()
                                        .icon(IconName::RefreshCw)
                                        .label("重新检测 rclone")
                                        .on_click(move |_, _, cx| {
                                            store_probe.update(cx, |s, cx| {
                                                s.dispatch(Command::Probe, cx);
                                            });
                                        }),
                                )
                            })
                            .child(
                                Button::new("welcome-add-cloud")
                                    .when(!missing_rclone, |b| b.primary())
                                    .icon(IconName::Plus)
                                    .label("添加网盘")
                                    .on_click(move |_, _, cx| {
                                        store_add.update(cx, |s, cx| {
                                            s.dispatch(
                                                Command::OpenSheet(ActiveSheet::AddCloud),
                                                cx,
                                            );
                                        });
                                    }),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_dual_pane_cards(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = Palette::current(cx);
        let state = self.store.read(cx).state();
        let active_pane = state.active_pane();
        let sidebar_collapsed = state.sidebar_collapsed();
        let split_ratio = state.pane_split_ratio();
        let inspector_open = state.inspector_open();
        let (container_left, container_width) = self.split_container_geometry(sidebar_collapsed);
        let min_pane_f32 = f32::from(MIN_PANE_WIDTH);
        let usable_width = (container_width - PANE_GAP_PX).max(min_pane_f32 * 2.0);
        let left_width = (usable_width * split_ratio).max(min_pane_f32);

        let left_header = self.header.read(cx).render_pane_card_header(
            self.header.clone(),
            PaneId::Primary,
            active_pane == PaneId::Primary,
            cx,
        );
        let right_header = self.header.read(cx).render_pane_card_header(
            self.header.clone(),
            PaneId::Secondary,
            active_pane == PaneId::Secondary,
            cx,
        );

        let left_active = active_pane == PaneId::Primary;
        let right_active = active_pane == PaneId::Secondary;
        let store_left = self.store.clone();
        let store_right = self.store.clone();
        let store_sidebar = self.store.clone();

        v_flex()
            .flex_1()
            .min_h_0()
            .gap(px(8.))
            .when(sidebar_collapsed, |this| {
                // Slim top window control & uncollapse bar when sidebar is hidden.
                this.child(
                    h_flex()
                        .w_full()
                        .h(px(34.))
                        .px_2()
                        .items_center()
                        .gap_2()
                        .rounded(px(10.))
                        .bg(palette.card_bg)
                        .border_1()
                        .border_color(palette.border)
                        .child(
                            div()
                                .id("dual-traffic-light-clearance")
                                .w(px(64.))
                                .h_full()
                                .window_control_area(WindowControlArea::Drag),
                        )
                        .child(
                            SidebarToggleButton::new()
                                .collapsed(true)
                                .accessibility_label("展开侧边栏")
                                .on_click(move |_, _, cx| {
                                    store_sidebar.update(cx, |s, cx| {
                                        s.dispatch(Command::ToggleSidebar, cx);
                                    });
                                }),
                        )
                        .child(
                            div()
                                .id("dual-drag-strip")
                                .flex_1()
                                .h_full()
                                .window_control_area(WindowControlArea::Drag),
                        ),
                )
            })
            .child(
                h_flex()
                    .id("arcmd-split-container")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _window, cx| {
                        if this.split_dragging {
                            let ratio = compute_split_ratio(
                                f32::from(ev.position.x),
                                container_left,
                                container_width,
                                min_pane_f32,
                            );
                            this.dispatch(Command::SetSplitRatio(ratio), cx);
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _ev: &MouseUpEvent, _window, _cx| {
                            this.split_dragging = false;
                        }),
                    )
                    .child(
                        // Primary split card
                        v_flex()
                            .id("arcmd-left-card")
                            .w(px(left_width))
                            .min_w(MIN_PANE_WIDTH)
                            .h_full()
                            .rounded(px(12.))
                            .bg(palette.card_bg)
                            .when(left_active, |d| d.border_2().border_color(palette.accent))
                            .when(!left_active, |d| {
                                d.border_1().border_color(palette.border).opacity(0.92)
                            })
                            .overflow_hidden()
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                if !left_active {
                                    store_left.update(cx, |s, cx| {
                                        s.dispatch(Command::SetActivePane(PaneId::Primary), cx);
                                    });
                                }
                            })
                            .child(div().w_full().h(px(1.)).bg(palette.inset_highlight))
                            .child(left_header)
                            .child(div().flex_1().min_h_0().child(self.file_lists[0].clone())),
                    )
                    .child(
                        // 10px vibrant gap with centered hover-fade drag handle pill
                        div()
                            .id("arcmd-split-handle")
                            .w(px(PANE_GAP_PX))
                            .h_full()
                            .flex_shrink_0()
                            .cursor_col_resize()
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, ev: &MouseDownEvent, _window, cx| {
                                    if ev.click_count == 2 {
                                        this.split_dragging = false;
                                        this.dispatch(Command::SetSplitRatio(0.5), cx);
                                    } else {
                                        this.split_dragging = true;
                                    }
                                }),
                            )
                            .child(
                                div()
                                    .w(px(4.))
                                    .h(px(38.))
                                    .rounded_full()
                                    .bg(palette.border_strong)
                                    .opacity(if self.split_dragging { 1.0 } else { 0.35 })
                                    .hover(|s| s.opacity(1.0)),
                            ),
                    )
                    .child(
                        // Secondary split card
                        v_flex()
                            .id("arcmd-right-card")
                            .flex_1()
                            .min_w(MIN_PANE_WIDTH)
                            .h_full()
                            .rounded(px(12.))
                            .bg(palette.card_bg)
                            .when(right_active, |d| d.border_2().border_color(palette.accent))
                            .when(!right_active, |d| {
                                d.border_1().border_color(palette.border).opacity(0.92)
                            })
                            .overflow_hidden()
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                if !right_active {
                                    store_right.update(cx, |s, cx| {
                                        s.dispatch(Command::SetActivePane(PaneId::Secondary), cx);
                                    });
                                }
                            })
                            .child(div().w_full().h(px(1.)).bg(palette.inset_highlight))
                            .child(right_header)
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_h_0()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .h_full()
                                            .child(self.file_lists[1].clone()),
                                    )
                                    .when(inspector_open, |this| {
                                        this.child(self.inspector.clone())
                                    }),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_recent_surface(&self, cx: &mut Context<Self>) -> AnyElement {
        let palette = Palette::current(cx);
        let state = self.store.read(cx).state();
        let recent = state.recent();
        let actions = self.hit_actions(cx);

        v_flex()
            .id("workspace-recent-surface")
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .p_5()
            .gap_4()
            .child(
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
                            .text_sm()
                            .font_semibold()
                            .text_color(palette.text)
                            .child("本地索引最近文件（独立来源）"),
                    )
                    .when_some(recent.results(), |this, results| {
                        this.child(search_view::recent_flags(results, cx))
                            .child(search_view::recent_index_list(results, &actions, false, cx))
                    })
                    .when(recent.results().is_none(), |this| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(palette.text_muted)
                                .child("尚未加载索引快照，或索引当前为空。"),
                        )
                    }),
            )
            .child(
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
                            .text_sm()
                            .font_semibold()
                            .text_color(palette.text)
                            .child("本机传输流水记录（独立来源）"),
                    )
                    .child(search_view::recent_list(&self.history.records, 25, cx)),
            )
            .into_any_element()
    }

    fn render_transfers_surface(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let palette = Palette::current(cx);
        let tasks: Vec<TaskSnapshot> = self.service.tasks().cloned().collect();
        let this = cx.entity().downgrade();

        v_flex()
            .id("workspace-transfers-surface")
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .p_5()
            .gap_4()
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .text_color(palette.text)
                            .child("当前会话任务"),
                    )
                    .child(
                        Button::new("transfers-open-journal-center")
                            .outline()
                            .small()
                            .label("查看历史明细")
                            .on_click(cx.listener(|this, _, window, cx| {
                                let owner = cx.entity().downgrade();
                                let history = this.history.clone();
                                let journal_available = this.service.journal_available();
                                transfers::open_transfer_center(
                                    window,
                                    cx,
                                    history,
                                    move |record, window, cx| {
                                        window.close_all_dialogs(cx);
                                        let request = TransferRequest {
                                            source: record.source.clone(),
                                            destination: record.destination.clone(),
                                            items: transfers::retry_preview_items(&record),
                                        };
                                        let _ = owner.update(cx, |app, cx| {
                                            app.open_copy_plan(
                                                request,
                                                journal_available,
                                                window,
                                                cx,
                                            );
                                        });
                                    },
                                );
                            })),
                    ),
            )
            .when(tasks.is_empty(), |this| {
                this.child(
                    div()
                        .p_4()
                        .rounded(px(10.))
                        .bg(palette.elevated_bg)
                        .border_1()
                        .border_color(palette.border)
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child("当前会话暂无活跃或刚结束的复制任务。"),
                )
            })
            .children(tasks.into_iter().map(|task| {
                let id = task.id;
                let can_cancel = task.is_running() && !task.cancelling;
                let can_retry = task.retry_affordance();
                let is_terminal = !task.is_running();
                let cancel_owner = this.clone();
                let receipt_task = task.clone();
                let receipt_owner = this.clone();
                let retry_task_val = task.clone();
                let retry_owner = this.clone();

                h_flex()
                    .id(SharedString::from(format!("tx-row-{id}")))
                    .w_full()
                    .p_3()
                    .rounded(px(10.))
                    .bg(palette.elevated_bg)
                    .border_1()
                    .border_color(palette.border)
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        v_flex()
                            .min_w_0()
                            .flex_1()
                            .gap_1()
                            .child(
                                div()
                                    .text_sm()
                                    .font_medium()
                                    .text_color(palette.text)
                                    .truncate()
                                    .child(format!("{} → {}", task.source, task.destination)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_features(tabular_figures())
                                    .text_color(palette.text_muted)
                                    .child(format!(
                                        "已复制 {} / {} · 跳过 {} · 失败 {} · {}s",
                                        task.copied,
                                        task.files_total,
                                        task.skipped,
                                        task.failed,
                                        task.elapsed_secs
                                    )),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .when(can_cancel, |row| {
                                row.child(
                                    Button::new(SharedString::from(format!("tx-cancel-{id}")))
                                        .ghost()
                                        .small()
                                        .label("取消")
                                        .on_click(move |_, _, cx| {
                                            let _ = cancel_owner.update(cx, |app, cx| {
                                                app.service.cancel(id);
                                                cx.notify();
                                            });
                                        }),
                                )
                            })
                            .when(is_terminal, |row| {
                                row.child(
                                    Button::new(SharedString::from(format!("tx-receipt-{id}")))
                                        .outline()
                                        .small()
                                        .label("回执")
                                        .on_click(move |_, window, cx| {
                                            let _ = receipt_owner.update(cx, |app, cx| {
                                                app.open_task_receipt(
                                                    receipt_task.clone(),
                                                    window,
                                                    cx,
                                                );
                                            });
                                        }),
                                )
                            })
                            .when(can_retry, |row| {
                                row.child(
                                    Button::new(SharedString::from(format!("tx-retry-{id}")))
                                        .primary()
                                        .small()
                                        .label("重试")
                                        .on_click(move |_, window, cx| {
                                            let _ = retry_owner.update(cx, |app, cx| {
                                                app.retry_task(retry_task_val.clone(), window, cx);
                                            });
                                        }),
                                )
                            }),
                    )
            }))
            .child(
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
                            .text_sm()
                            .font_semibold()
                            .text_color(palette.text)
                            .child("流水账本历史"),
                    )
                    .child(search_view::recent_list(&self.history.records, 25, cx)),
            )
            .into_any_element()
    }

    fn render_transfer_pill(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tasks: Vec<TaskSnapshot> = self.service.tasks().cloned().collect();
        let active = tasks.iter().filter(|t| t.is_running()).count();
        let active_dl = self.downloads.tasks().filter(|t| t.is_running()).count();
        if tasks.is_empty() && active_dl == 0 {
            return None;
        }
        let palette = Palette::current(cx);
        let store = self.store.clone();
        let latest_terminal = tasks.iter().rev().find(|t| !t.is_running()).cloned();
        let cancel_id = cancel_candidate(&tasks);
        let cancel_owner = cx.entity().downgrade();
        let receipt_owner = cx.entity().downgrade();

        let summary = if active + active_dl > 0 {
            format!("正在运行：{} 个复制 · {} 个下载", active, active_dl)
        } else if let Some(last) = &latest_terminal {
            let status = match last.state {
                TaskState::Completed => "完成",
                TaskState::Cancelled => "已取消",
                TaskState::Failed => "失败",
                TaskState::Running => "进行中",
            };
            format!(
                "最近复制（{status}）：{} → {}",
                last.source, last.destination
            )
        } else {
            "传输状态".to_owned()
        };

        Some(
            h_flex()
                .id("arc-transfer-status-pill")
                .w_full()
                .px_3()
                .py_2()
                .rounded(px(12.))
                .bg(palette.elevated_bg)
                .border_1()
                .border_color(palette.border)
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .text_xs()
                        .font_medium()
                        .font_features(tabular_figures())
                        .text_color(palette.text)
                        .truncate()
                        .child(summary),
                )
                .child(
                    h_flex()
                        .gap_1p5()
                        .when_some(cancel_id, |row, id| {
                            row.child(
                                Button::new("pill-cancel-tx")
                                    .ghost()
                                    .xsmall()
                                    .label("取消 (⌘.)")
                                    .on_click(move |_, _, cx| {
                                        let _ = cancel_owner.update(cx, |app, cx| {
                                            app.service.cancel(id);
                                            cx.notify();
                                        });
                                    }),
                            )
                        })
                        .when_some(latest_terminal, |row, task| {
                            row.child(
                                Button::new("pill-open-receipt")
                                    .outline()
                                    .xsmall()
                                    .label("查看回执")
                                    .on_click(move |_, window, cx| {
                                        let _ = receipt_owner.update(cx, |app, cx| {
                                            app.open_task_receipt(task.clone(), window, cx);
                                        });
                                    }),
                            )
                        })
                        .child(
                            Button::new("pill-open-transfers")
                                .ghost()
                                .xsmall()
                                .label("全部")
                                .on_click(move |_, _, cx| {
                                    store.update(cx, |s, cx| {
                                        s.dispatch(
                                            Command::SetWorkspaceView(WorkspaceView::Transfers),
                                            cx,
                                        );
                                    });
                                }),
                        ),
                )
                .into_any_element(),
        )
    }

    fn render_sheet_overlay(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let state = self.store.read(cx).state();
        let active_sheet = state.active_sheet();
        if active_sheet == ActiveSheet::None || active_sheet == ActiveSheet::Help {
            return None;
        }
        let palette = Palette::current(cx);
        let store_backdrop = self.store.clone();
        let store_close = self.store.clone();
        let store_esc = self.store.clone();

        let (title, width, body): (&'static str, f32, AnyElement) = match active_sheet {
            ActiveSheet::CommandSearch => {
                let search = state.search();
                let snapshot = state.index_snapshot();
                let scanning = state.scanning();
                let last_scan = state.last_scan();
                let phase = state.index_phase();
                let index_actions = IndexActions {
                    scan: {
                        let store = self.store.clone();
                        Rc::new(move |_, _, cx| {
                            store.update(cx, |s, cx| s.start_index_scan(cx));
                        })
                    },
                    cancel: {
                        let store = self.store.clone();
                        Rc::new(move |_, _, cx| {
                            store.update(cx, |s, cx| s.cancel_index_scan(cx));
                        })
                    },
                    clear: {
                        let store = self.store.clone();
                        Rc::new(move |_, _, cx| {
                            store.update(cx, |s, cx| s.clear_index(cx));
                        })
                    },
                    disable: {
                        let store = self.store.clone();
                        Rc::new(move |_, _, cx| {
                            store.update(cx, |s, cx| s.set_indexing_enabled(false, cx));
                        })
                    },
                };
                let hit_actions = self.hit_actions(cx);
                let mut content = v_flex()
                    .id("sheet-search-scroll")
                    .w_full()
                    .max_h(px(480.))
                    .overflow_y_scrollbar()
                    .gap_3()
                    .child(
                        Input::new(&self.legacy_search_input)
                            .cleanable(true)
                            .prefix(
                                Icon::new(IconName::Search)
                                    .small()
                                    .text_color(palette.text_muted),
                            ),
                    )
                    .child(search_view::index_status_panel(
                        snapshot,
                        phase,
                        scanning,
                        last_scan,
                        cx,
                        &index_actions,
                    ));
                if let Some(notice) = search_view::render_notice(search.notice(), cx) {
                    content = content.child(notice);
                }
                if let Some(results) = search.results() {
                    content = content
                        .child(search_view::result_flags(results, cx))
                        .child(search_view::render_results(results, &hit_actions, cx));
                }
                (
                    "全局命令与文件搜索 (⌘K)",
                    f32::from(SEARCH_MODAL_WIDTH),
                    content.into_any_element(),
                )
            }
            ActiveSheet::AddCloud => (
                "添加或配置云盘",
                700.0,
                div()
                    .id("sheet-add-cloud-scroll")
                    .w_full()
                    .max_h(px(540.))
                    .overflow_y_scrollbar()
                    .child(self.legacy_add_cloud.clone())
                    .into_any_element(),
            ),
            ActiveSheet::Settings => {
                let current_theme = self.theme_pref;
                let current_density = self.row_density;
                let content = v_flex()
                    .w_full()
                    .gap_4()
                    .child(
                        v_flex()
                            .gap_2()
                            .child(
                                div()
                                    .text_sm()
                                    .font_medium()
                                    .text_color(palette.text)
                                    .child("外观主题"),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .children([
                                        (ThemePreference::System, "跟随系统"),
                                        (ThemePreference::Dark, "深色"),
                                        (ThemePreference::Light, "浅色"),
                                    ].into_iter().map(|(pref, label)| {
                                        let active = current_theme == pref;
                                        Button::new(SharedString::from(format!("set-theme-{}", pref.key())))
                                            .when(active, |b| b.primary())
                                            .when(!active, |b| b.outline())
                                            .small()
                                            .label(label)
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.theme_pref = pref;
                                                settings::save_theme_pref_async(
                                                    pref,
                                                    cx.background_executor(),
                                                );
                                                sync_theme_for_window(pref, window, cx);
                                                cx.notify();
                                            }))
                                    })),
                            ),
                    )
                    .child(
                        v_flex()
                            .gap_2()
                            .child(
                                div()
                                    .text_sm()
                                    .font_medium()
                                    .text_color(palette.text)
                                    .child("文件列表行密度"),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .children([
                                        (RowDensity::Comfortable, "标准（36px）"),
                                        (RowDensity::Compact, "紧凑（28px）"),
                                    ].into_iter().map(|(density, label)| {
                                        let active = current_density == density;
                                        Button::new(SharedString::from(format!("set-density-{}", density.key())))
                                            .when(active, |b| b.primary())
                                            .when(!active, |b| b.outline())
                                            .small()
                                            .label(label)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.row_density = density;
                                                for list in &this.file_lists {
                                                    list.update(cx, |v, cx| v.set_row_density(density, cx));
                                                }
                                                let prefs = this.snapshot_prefs(cx);
                                                settings::save_ui_prefs_async(
                                                    prefs,
                                                    cx.background_executor(),
                                                );
                                                cx.notify();
                                            }))
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .p_3()
                            .rounded(px(8.))
                            .bg(palette.card_bg)
                            .border_1()
                            .border_color(palette.border)
                            .text_xs()
                            .text_color(palette.text_muted)
                            .child("安全边界：Olyvo 仅执行只读浏览与不覆盖复制（--ignore-existing），绝不修改用户的 ~/.config/rclone/rclone.conf。"),
                    );
                ("设置", 520.0, content.into_any_element())
            }
            ActiveSheet::None | ActiveSheet::Help => return None,
        };

        Some(
            div()
                .id("arc-sheet-backdrop")
                .absolute()
                .inset_0()
                .bg(palette.scrim)
                .flex()
                .items_center()
                .justify_center()
                .p_6()
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    store_backdrop.update(cx, |s, cx| s.dispatch(Command::CloseSheet, cx));
                })
                .on_key_down(move |ev: &KeyDownEvent, _window, cx| {
                    if ev.keystroke.key == "escape" {
                        store_esc.update(cx, |s, cx| s.dispatch(Command::CloseSheet, cx));
                    }
                })
                .child(
                    v_flex()
                        .id("arc-sheet-card")
                        .w(px(width))
                        .max_w_full()
                        .rounded(px(14.))
                        .bg(palette.elevated_bg)
                        .border_1()
                        .border_color(palette.border_strong)
                        .shadow_none()
                        .p_4()
                        .gap_3()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_semibold()
                                        .text_color(palette.text)
                                        .child(title),
                                )
                                .child(
                                    Button::new("arc-sheet-close")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::X)
                                        .tooltip("关闭 (Esc)")
                                        .on_click(move |_, _, cx| {
                                            store_close.update(cx, |s, cx| {
                                                s.dispatch(Command::CloseSheet, cx);
                                            });
                                        }),
                                ),
                        )
                        .child(body),
                )
                .into_any_element(),
        )
    }

    // Action handlers
    fn on_action_open_selected(
        &mut self,
        _: &crate::OpenSelected,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.store.read(cx).state().workspace_view() != WorkspaceView::Browse {
            return;
        }
        let pane = self.active_pane(cx);
        self.dispatch(Command::ActivateSelected { pane }, cx);
    }

    fn on_action_navigate_up(
        &mut self,
        _: &crate::NavigateUp,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.store.read(cx).state().workspace_view() != WorkspaceView::Browse {
            return;
        }
        let pane = self.active_pane(cx);
        self.dispatch(Command::NavigateUp { pane }, cx);
    }

    fn on_action_navigate_back(
        &mut self,
        _: &crate::NavigateBack,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.store.read(cx).state().workspace_view() != WorkspaceView::Browse {
            return;
        }
        let pane = self.active_pane(cx);
        self.dispatch(Command::GoBack { pane }, cx);
    }

    fn on_action_navigate_forward(
        &mut self,
        _: &crate::NavigateForward,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.store.read(cx).state().workspace_view() != WorkspaceView::Browse {
            return;
        }
        let pane = self.active_pane(cx);
        self.dispatch(Command::GoForward { pane }, cx);
    }

    fn on_action_refresh(
        &mut self,
        _: &crate::RefreshRemotes,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.store.read(cx).state().workspace_view() != WorkspaceView::Browse {
            return;
        }
        let pane = self.active_pane(cx);
        self.header
            .update(cx, |hdr, cx| hdr.trigger_refresh(pane, cx));
    }

    fn on_action_toggle_inspector(
        &mut self,
        _: &crate::ToggleInspector,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(Command::ToggleInspector, cx);
    }

    fn on_action_toggle_sidebar(
        &mut self,
        _: &crate::ToggleSidebar,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(Command::ToggleSidebar, cx);
        let prefs = self.snapshot_prefs(cx);
        settings::save_ui_prefs_async(prefs, cx.background_executor());
    }

    fn on_action_toggle_dock(
        &mut self,
        _: &crate::ToggleDock,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(Command::ToggleDock, cx);
    }

    fn on_action_cancel_transfer(
        &mut self,
        _: &crate::CancelActiveTransfer,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tasks: Vec<_> = self.service.tasks().cloned().collect();
        if let Some(id) = cancel_candidate(&tasks) {
            self.service.cancel(id);
            cx.notify();
        }
    }

    fn on_action_retry_transfer(
        &mut self,
        _: &crate::RetryTransfer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tasks: Vec<_> = self.service.tasks().cloned().collect();
        if let Some(task) = retry_candidate(&tasks).cloned() {
            self.retry_task(task, window, cx);
        }
    }

    fn on_action_go_home(&mut self, _: &crate::GoHome, _: &mut Window, cx: &mut Context<Self>) {
        self.dispatch(Command::SetWorkspaceView(WorkspaceView::Recent), cx);
    }

    fn on_action_go_browse(&mut self, _: &crate::GoBrowse, _: &mut Window, cx: &mut Context<Self>) {
        self.dispatch(Command::SetWorkspaceView(WorkspaceView::Browse), cx);
    }

    fn on_action_go_search(&mut self, _: &crate::GoSearch, _: &mut Window, cx: &mut Context<Self>) {
        self.dispatch(Command::OpenSheet(ActiveSheet::CommandSearch), cx);
    }

    fn on_action_focus_search(
        &mut self,
        _: &crate::FocusSearch,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(Command::OpenSheet(ActiveSheet::CommandSearch), cx);
    }

    fn on_action_show_help(
        &mut self,
        _: &crate::ShowHelp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        help::open_help(window, cx);
    }

    fn on_action_open_settings(
        &mut self,
        _: &crate::OpenSettings,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(Command::OpenSheet(ActiveSheet::Settings), cx);
    }

    fn on_action_focus_filter(
        &mut self,
        _: &crate::FocusFilter,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.store.read(cx).state().workspace_view() != WorkspaceView::Browse {
            return;
        }
        let pane = self.active_pane(cx);
        self.header
            .update(cx, |hdr, cx| hdr.focus_filter(pane, window, cx));
    }

    fn on_action_focus_primary(
        &mut self,
        _: &crate::FocusPrimaryPane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(Command::SetWorkspaceView(WorkspaceView::Browse), cx);
        self.dispatch(Command::SetActivePane(PaneId::Primary), cx);
        self.focus_pane(PaneId::Primary, window, cx);
    }

    fn on_action_focus_secondary(
        &mut self,
        _: &crate::FocusSecondaryPane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(Command::SetWorkspaceView(WorkspaceView::Browse), cx);
        self.dispatch(Command::SetPaneLayout(PaneLayout::TwoPane), cx);
        self.dispatch(Command::SetActivePane(PaneId::Secondary), cx);
        self.focus_pane(PaneId::Secondary, window, cx);
    }

    fn on_action_select_all(
        &mut self,
        _: &crate::SelectAllRows,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.active_pane(cx);
        self.dispatch(Command::SelectAll { pane }, cx);
    }

    fn on_action_extend_up(
        &mut self,
        _: &crate::ExtendSelectionUp,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.active_pane(cx);
        self.dispatch(
            Command::MoveFocus {
                pane,
                movement: FocusMovement::Up,
                extend: true,
            },
            cx,
        );
    }

    fn on_action_extend_down(
        &mut self,
        _: &crate::ExtendSelectionDown,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.active_pane(cx);
        self.dispatch(
            Command::MoveFocus {
                pane,
                movement: FocusMovement::Down,
                extend: true,
            },
            cx,
        );
    }

    fn on_action_extend_first(
        &mut self,
        _: &crate::ExtendSelectionFirst,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.active_pane(cx);
        self.dispatch(
            Command::MoveFocus {
                pane,
                movement: FocusMovement::Home,
                extend: true,
            },
            cx,
        );
    }

    fn on_action_extend_last(
        &mut self,
        _: &crate::ExtendSelectionLast,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.active_pane(cx);
        self.dispatch(
            Command::MoveFocus {
                pane,
                movement: FocusMovement::End,
                extend: true,
            },
            cx,
        );
    }

    fn on_action_extend_page_up(
        &mut self,
        _: &crate::ExtendSelectionPageUp,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.active_pane(cx);
        self.dispatch(
            Command::MoveFocus {
                pane,
                movement: FocusMovement::PageUp,
                extend: true,
            },
            cx,
        );
    }

    fn on_action_extend_page_down(
        &mut self,
        _: &crate::ExtendSelectionPageDown,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.active_pane(cx);
        self.dispatch(
            Command::MoveFocus {
                pane,
                movement: FocusMovement::PageDown,
                extend: true,
            },
            cx,
        );
    }
}

impl Render for OlyvoApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::current(cx);
        let state = self.store.read(cx).state();
        let sidebar_collapsed = state.sidebar_collapsed();
        let show_welcome = state.should_show_welcome();
        let workspace_view = state.workspace_view();
        let pane_layout = state.pane_layout();
        let active_pane = state.active_pane();
        let inspector_open = state.inspector_open();

        let main_surface: AnyElement = if show_welcome {
            self.render_welcome_card(cx)
        } else if workspace_view == WorkspaceView::Browse && pane_layout == PaneLayout::TwoPane {
            self.render_dual_pane_cards(window, cx)
        } else {
            let body: AnyElement = match workspace_view {
                WorkspaceView::Browse => h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(self.file_lists[active_pane.index()].clone()),
                    )
                    .when(inspector_open, |this| this.child(self.inspector.clone()))
                    .into_any_element(),
                WorkspaceView::Recent => self.render_recent_surface(cx),
                WorkspaceView::Transfers => self.render_transfers_surface(cx),
            };

            v_flex()
                .flex_1()
                .min_h_0()
                .rounded(px(12.))
                .bg(palette.card_bg)
                .border_1()
                .border_color(palette.border)
                .overflow_hidden()
                .child(div().w_full().h(px(1.)).bg(palette.inset_highlight))
                .child(self.header.clone())
                .child(body)
                .into_any_element()
        };

        let transfer_pill = self.render_transfer_pill(cx);
        let sheet_overlay = self.render_sheet_overlay(cx);

        div()
            .id("olyvo-arc-root")
            .size_full()
            .relative()
            .bg(transparent_black())
            .text_color(palette.text)
            .on_action(cx.listener(Self::on_action_open_selected))
            .on_action(cx.listener(Self::on_action_navigate_up))
            .on_action(cx.listener(Self::on_action_navigate_back))
            .on_action(cx.listener(Self::on_action_navigate_forward))
            .on_action(cx.listener(Self::on_action_refresh))
            .on_action(cx.listener(Self::on_action_toggle_inspector))
            .on_action(cx.listener(Self::on_action_toggle_sidebar))
            .on_action(cx.listener(Self::on_action_toggle_dock))
            .on_action(cx.listener(Self::on_action_cancel_transfer))
            .on_action(cx.listener(Self::on_action_retry_transfer))
            .on_action(cx.listener(Self::on_action_go_home))
            .on_action(cx.listener(Self::on_action_go_browse))
            .on_action(cx.listener(Self::on_action_go_search))
            .on_action(cx.listener(Self::on_action_focus_search))
            .on_action(cx.listener(Self::on_action_show_help))
            .on_action(cx.listener(Self::on_action_open_settings))
            .on_action(cx.listener(Self::on_action_focus_filter))
            .on_action(cx.listener(Self::on_action_focus_primary))
            .on_action(cx.listener(Self::on_action_focus_secondary))
            .on_action(cx.listener(Self::on_action_select_all))
            .on_action(cx.listener(Self::on_action_extend_up))
            .on_action(cx.listener(Self::on_action_extend_down))
            .on_action(cx.listener(Self::on_action_extend_first))
            .on_action(cx.listener(Self::on_action_extend_last))
            .on_action(cx.listener(Self::on_action_extend_page_up))
            .on_action(cx.listener(Self::on_action_extend_page_down))
            .child(
                h_flex()
                    .size_full()
                    .overflow_hidden()
                    .child(self.sidebar.clone())
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .p(px(CANVAS_PADDING_PX))
                            .when(!sidebar_collapsed, |d| d.pl(px(0.)))
                            .gap(px(CANVAS_PADDING_PX))
                            .child(main_surface)
                            .when_some(transfer_pill, |this, pill| this.child(pill)),
                    ),
            )
            .when_some(sheet_overlay, |this, overlay| this.child(overlay))
    }
}

#[cfg(test)]
mod tests {
    use super::{PollActions, compute_split_ratio, needs_elapsed_ticker, poll_actions};
    use crate::theme::MIN_PANE_WIDTH;
    use crate::transfer_service::{PollReport, TaskSnapshot, TaskState, TransferCapabilities};
    use olyvo_domain::{CloudPath, VerificationLevel};

    #[test]
    fn idle_elapsed_timer_is_disabled_when_no_active_tasks() {
        assert!(!needs_elapsed_ticker(false, false));
        assert!(needs_elapsed_ticker(true, false));
        assert!(needs_elapsed_ticker(false, true));
        assert!(needs_elapsed_ticker(true, true));
    }

    #[test]
    fn split_ratio_clamps_to_safe_pane_bounds() {
        let min_pane = f32::from(MIN_PANE_WIDTH);
        // When window is too narrow for two MIN_PANE_WIDTH cards, keep 0.5.
        assert_eq!(compute_split_ratio(100.0, 0.0, 500.0, min_pane), 0.5);

        // In a 1010px container (usable = 1000px, min_pane = 320px),
        // valid ratios sit inside [0.32, 0.68].
        let far_left = compute_split_ratio(20.0, 0.0, 1010.0, min_pane);
        assert!((far_left - 0.32).abs() < 0.001, "got {far_left}");

        let far_right = compute_split_ratio(990.0, 0.0, 1010.0, min_pane);
        assert!((far_right - 0.68).abs() < 0.001, "got {far_right}");

        let center = compute_split_ratio(505.0, 0.0, 1010.0, min_pane);
        assert!((center - 0.5).abs() < 0.001, "got {center}");
    }

    #[test]
    fn poll_actions_reports_changes_and_finished_destinations() {
        let dest = CloudPath::parse("backup:docs").unwrap();
        let report = PollReport {
            changed: true,
            finished: vec![TaskSnapshot {
                id: 1,
                run_id: "run-1".into(),
                source: CloudPath::parse("drive:src").unwrap(),
                destination: dest.clone(),
                state: TaskState::Completed,
                phase: None,
                files_total: 1,
                dirs_total: 0,
                copied: 1,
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
                capabilities: TransferCapabilities::default(),
                roots: Vec::new(),
                receipt: None,
            }],
        };
        let actions = poll_actions(report);
        assert_eq!(
            actions,
            PollActions {
                notify: true,
                refresh_history: true,
                refresh_destinations: vec![dest],
            }
        );
    }
}
