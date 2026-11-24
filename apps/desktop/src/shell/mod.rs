//! Arc Floating Canvas main shell (`OlyvoApp`).
//!
//! Coordinates the translucent left `SidebarView`, the `8px`-inset floating
//! workspace card(s) (Welcome gate, Home Overview, Single Browse +
//! `WorkspaceHeaderView`, ArcMD Split-Card Dual Pane with hover pill splitter,
//! `RecentView`, `TransfersView`, `AddCloudView`, `SettingsView`), the optional
//! `InspectorView`, `TransferPillView`, `CommandSearchOverlay`, modal sheets
//! (`HelpSheet`, `CopySheet`, `ReceiptSheet`, `DownloadSheet`), signal-driven
//! background service wakeups, conditional 1s elapsed ticker, window appearance
//! observation, and clean preference persistence.

use crate::async_signal::AsyncSignal;
use crate::backend_config_model::ConfigCommand;
use crate::download_model::{DownloadFailure, DownloadPlan, download_from_selection};
use crate::download_service::{DownloadId, DownloadService, DownloadSnapshot, DownloadState};
use crate::motion::{MICRO_MS, OVERLAY_MS, effective_duration_ms, effective_reduce_motion};
use crate::rclone_backend::RcloneBackend;
use crate::session::{
    ActiveSheet, Command, Connection, FocusMovement, PaneId, PaneLayout, Route, TransferSnapshot,
    WorkspaceView,
};
use crate::settings::{
    self, MotionPreference, RowDensity, StartupPage, TabSnapshot, ThemePreference, UiPrefs,
    normalize_capability_timeout_ms,
};
use crate::store::{SessionStore, StoreEvent};
use crate::theme::{
    INSPECTOR_WIDTH, MIN_PANE_WIDTH, Palette, SIDEBAR_WIDTH, TOOLBAR_HEIGHT, apply_theme_tuning,
};
use crate::thumbnail_service::ThumbnailStore;
use crate::transfer_service::{
    self, PollReport, TaskId, TaskSnapshot, TransferCapabilities, TransferRequest, TransferService,
};
use crate::views::add_cloud::AddCloudView;
use crate::views::command_search::{
    CommandSearchOverlay, SearchCopyHandler, SearchDownloadHandler,
};
use crate::views::file_list::{
    CopyRequestHandler, FileListView, InspectRequestHandler, OpenFileHandler, PasteRequestHandler,
};
use crate::views::header::WorkspaceHeaderView;
use crate::views::home::HomeView;
use crate::views::inspector::InspectorView;
use crate::views::recent::{RecentRetryRecordHandler, RecentView};
use crate::views::settings_page::{SettingsCallbacks, SettingsInitialPrefs, SettingsView};
use crate::views::sheets::copy_sheet::{self, ApproveTransferHandler};
use crate::views::sheets::download_sheet::{self, DownloadSheetHandle};
use crate::views::sheets::help_sheet::HelpSheet;
use crate::views::sheets::preview_sheet;
use crate::views::sheets::receipt_sheet::{self, RetryHandler};
use crate::views::sheets::rename_sheet;
use crate::views::sidebar::SidebarView;
use crate::views::transfer_pill::TransferPillView;
use crate::views::transfers::{
    TransferHistory, TransferRetryRecordHandler, TransfersView, retry_preview_items,
};
use crate::views::window_drag::WindowDragHandle;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::sidebar::SidebarToggleButton;
use gpui_kit::component::{
    Disableable as _, Icon, Sizable as _, StyledExt as _, Theme, ThemeMode, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_domain::{CloudEntry, CloudPath, CopyPreviewItem};
use olyvo_transfer::ApprovedTransfer;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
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
    thumbnails: Entity<ThumbnailStore>,
    home_view: Entity<HomeView>,
    recent_view: Entity<RecentView>,
    transfers_view: Entity<TransfersView>,
    add_cloud_view: Entity<AddCloudView>,
    settings_view: Entity<SettingsView>,
    transfer_pill: Entity<TransferPillView>,
    command_search: Entity<CommandSearchOverlay>,
    help_sheet: Entity<HelpSheet>,
    service: TransferService,
    downloads: DownloadService,
    active_download_dirs: Arc<Mutex<BTreeSet<PathBuf>>>,
    download_sheet: Option<(DownloadId, DownloadSheetHandle)>,
    history: TransferHistory,
    history_generation: u64,
    theme_pref: ThemePreference,
    row_density: RowDensity,
    motion_pref: MotionPreference,
    startup_page: StartupPage,
    default_layout: PaneLayout,
    probe_capabilities: bool,
    capability_timeout_ms: u64,
    drag: WindowDragHandle,
    elapsed_ticker_running: bool,
    pill_expanded: bool,
    split_dragging: bool,
    last_bounds: Bounds<Pixels>,
    last_persisted_route: Route,
    last_persisted_tabs_sig: (
        usize,
        usize,
        Option<String>,
        crate::settings::BrowseViewMode,
    ),
    last_workspace_view: WorkspaceView,
    /// Last sheet seen by the store subscription, used to restore keyboard
    /// focus when the command palette closes.
    last_sheet: ActiveSheet,
    _subscriptions: Vec<Subscription>,
    _async_tasks: Vec<Task<()>>,
}

impl OlyvoApp {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>, prefs: UiPrefs) -> Self {
        let theme_pref = settings::load_theme_pref();
        sync_theme_for_window(theme_pref, window, cx);

        let initial_route = prefs.initial_route();
        let initial_view = initial_route.to_arc_state().0;
        let row_density = prefs.row_density;
        let motion_pref = prefs.motion_pref;
        let startup_page = prefs.startup_page;
        let default_layout = prefs.default_layout;
        let probe_capabilities = prefs.probe_capabilities;
        let capability_timeout_ms = normalize_capability_timeout_ms(prefs.capability_timeout_ms);
        let store = cx.new(|_| SessionStore::from_prefs(&prefs));

        for (ix, tab_snap) in prefs.tabs.iter().take(crate::session::MAX_TABS).enumerate() {
            if tab_snap.route == Route::Browse
                && let Some(path) = tab_snap
                    .browse_path
                    .as_deref()
                    .and_then(|raw| CloudPath::parse(raw).ok())
            {
                let tab_id = crate::session::TabId(ix as u64);
                store.update(cx, |s, cx| {
                    s.dispatch_in_tab(
                        tab_id,
                        Command::Navigate {
                            pane: PaneId::Primary,
                            path,
                        },
                        cx,
                    );
                });
            }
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
        let make_preview_file = || -> OpenFileHandler {
            let this = weak_app.clone();
            Rc::new(move |parent, entry, window, cx| {
                let _ = this.update(cx, |app, cx| app.browse_preview(parent, entry, window, cx));
            })
        };
        let make_rename_file = || -> OpenFileHandler {
            let this = weak_app.clone();
            Rc::new(move |parent, entry, window, cx| {
                let _ = this.update(cx, |app, cx| app.browse_rename(parent, entry, window, cx));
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
        let make_paste_here = || -> PasteRequestHandler {
            let this = weak_app.clone();
            Rc::new(move |pane, window, cx| {
                let _ = this.update(cx, |app, cx| {
                    app.dispatch(Command::SetActivePane(pane), cx);
                    app.paste_clipboard_into_pane(pane, window, cx);
                });
            })
        };

        let thumbnails = cx.new(|_| ThumbnailStore::new());

        let file_lists = [
            cx.new(|cx| {
                FileListView::new(
                    PaneId::Primary,
                    store.clone(),
                    thumbnails.clone(),
                    row_density,
                    make_open_file(),
                    make_preview_file(),
                    make_rename_file(),
                    make_copy_selected(),
                    make_inspect_selected(),
                    make_paste_here(),
                    cx,
                )
            }),
            cx.new(|cx| {
                FileListView::new(
                    PaneId::Secondary,
                    store.clone(),
                    thumbnails.clone(),
                    row_density,
                    make_open_file(),
                    make_preview_file(),
                    make_rename_file(),
                    make_copy_selected(),
                    make_inspect_selected(),
                    make_paste_here(),
                    cx,
                )
            }),
        ];

        let inspector = {
            let on_preview = make_preview_file();
            let on_dl = make_open_file();
            let on_rename = make_rename_file();
            let on_cp = {
                let this = weak_app.clone();
                Rc::new(move |window: &mut Window, cx: &mut App| {
                    let _ = this.update(cx, |app, cx| app.open_copy(window, cx));
                })
            };
            let thumbs = thumbnails.clone();
            cx.new(|cx| {
                InspectorView::new(
                    store.clone(),
                    thumbs,
                    on_preview,
                    on_dl,
                    on_rename,
                    on_cp,
                    cx,
                )
            })
        };

        let search_copy: SearchCopyHandler = {
            let this = weak_app.clone();
            Rc::new(move |parent, entry, window, cx| {
                let _ = this.update(cx, |app, cx| {
                    app.open_copy_for_entry(parent, entry, window, cx)
                });
            })
        };
        let search_download: SearchDownloadHandler = {
            let this = weak_app.clone();
            Rc::new(move |parent, entry, window, cx| {
                let _ = this.update(cx, |app, cx| app.browse_download(parent, entry, window, cx));
            })
        };
        let retry_record_for_recent: RecentRetryRecordHandler = {
            let this = weak_app.clone();
            Rc::new(move |record, window, cx| {
                let _ = this.update(cx, |app, cx| {
                    let request = TransferRequest {
                        source: record.source.clone(),
                        destination: record.destination.clone(),
                        items: retry_preview_items(&record),
                    };
                    app.open_copy_plan(request, app.service.journal_available(), window, cx);
                });
            })
        };
        let retry_record_for_transfers: TransferRetryRecordHandler = {
            let this = weak_app.clone();
            Rc::new(move |record, window, cx| {
                let _ = this.update(cx, |app, cx| {
                    let request = TransferRequest {
                        source: record.source.clone(),
                        destination: record.destination.clone(),
                        items: retry_preview_items(&record),
                    };
                    app.open_copy_plan(request, app.service.journal_available(), window, cx);
                });
            })
        };

        let recent_view = cx.new(|cx| {
            RecentView::new(
                store.clone(),
                search_copy.clone(),
                search_download.clone(),
                retry_record_for_recent,
                cx,
            )
        });

        let make_cancel = || {
            let this = weak_app.clone();
            Rc::new(move |id: TaskId, cx: &mut App| {
                // The cancel button lives inside a child view entity
                // (`TransfersView` / `TransferPill`). Its listener still holds
                // that entity borrowed, and `sync_transfer_views` updates the
                // same entity, so doing it synchronously re-enters the borrow
                // and aborts the process. Defer one turn: the task is marked
                // cancelling first, then the views refresh with the entity free.
                let this = this.clone();
                cx.defer(move |cx| {
                    let _ = this.update(cx, |app, cx| {
                        app.service.cancel(id);
                        app.sync_transfer_views(cx);
                        cx.notify();
                    });
                });
            })
        };
        let make_retry_task = || {
            let this = weak_app.clone();
            Rc::new(move |id: TaskId, window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |app, cx| {
                    let task = app.service.tasks().find(|t| t.id == id).cloned();
                    if let Some(task) = task {
                        app.retry_task(task, window, cx);
                    }
                });
            })
        };
        let make_open_receipt = || {
            let this = weak_app.clone();
            Rc::new(
                move |task: TaskSnapshot, window: &mut Window, cx: &mut App| {
                    let _ = this.update(cx, |app, cx| app.open_task_receipt(task, window, cx));
                },
            )
        };

        let transfers_view = cx.new(|_| {
            TransfersView::new(
                make_cancel(),
                make_retry_task(),
                make_open_receipt(),
                retry_record_for_transfers,
            )
        });

        let transfer_pill = cx.new(|_| {
            let open_history = {
                let store = store.clone();
                Rc::new(move |_window: &mut Window, cx: &mut App| {
                    store.update(cx, |s, cx| {
                        s.dispatch(Command::SetWorkspaceView(WorkspaceView::Transfers), cx);
                    });
                })
            };
            TransferPillView::new(
                make_cancel(),
                make_retry_task(),
                make_open_receipt(),
                open_history,
            )
        });

        let command_search = cx.new(|cx| {
            let mut overlay =
                CommandSearchOverlay::new(store.clone(), search_copy, search_download, window, cx);
            overlay.set_motion_pref(motion_pref, cx);
            overlay
        });
        let home_view = cx.new(|cx| HomeView::new(store.clone(), cx));
        let add_cloud_view = cx.new(|cx| AddCloudView::new(store.clone(), window, cx));
        let active_download_dirs = Arc::new(Mutex::new(BTreeSet::new()));
        let settings_view = {
            let save_prefs = |app: &OlyvoApp, cx: &mut App| {
                let prefs = app.snapshot_prefs(cx);
                settings::save_ui_prefs_async(prefs, cx.background_executor());
            };
            let callbacks = SettingsCallbacks {
                on_change_theme: {
                    let this = weak_app.clone();
                    Rc::new(move |pref: ThemePreference, cx: &mut App| {
                        let _ = this.update(cx, |app, cx| {
                            app.theme_pref = pref;
                            settings::save_theme_pref_async(pref, cx.background_executor());
                            match pref {
                                ThemePreference::Dark => {
                                    Theme::change(ThemeMode::Dark, None, cx);
                                    apply_theme_tuning(cx);
                                    settings::save_theme_mode(ThemeMode::Dark);
                                }
                                ThemePreference::Light => {
                                    Theme::change(ThemeMode::Light, None, cx);
                                    apply_theme_tuning(cx);
                                    settings::save_theme_mode(ThemeMode::Light);
                                }
                                ThemePreference::System => {}
                            }
                            cx.refresh_windows();
                            cx.notify();
                        });
                    })
                },
                on_change_motion: {
                    let this = weak_app.clone();
                    Rc::new(move |pref: MotionPreference, cx: &mut App| {
                        let _ = this.update(cx, |app, cx| {
                            app.motion_pref = pref;
                            app.header.update(cx, |h, cx| h.set_motion_pref(pref, cx));
                            app.transfer_pill
                                .update(cx, |p, cx| p.set_motion_pref(pref, cx));
                            app.command_search
                                .update(cx, |s, cx| s.set_motion_pref(pref, cx));
                            save_prefs(app, cx);
                            cx.notify();
                        });
                    })
                },
                on_change_density: {
                    let this = weak_app.clone();
                    Rc::new(move |density: RowDensity, cx: &mut App| {
                        let _ = this.update(cx, |app, cx| {
                            app.row_density = density;
                            for list in &app.file_lists {
                                list.update(cx, |v, cx| v.set_row_density(density, cx));
                            }
                            save_prefs(app, cx);
                            cx.notify();
                        });
                    })
                },
                on_change_default_layout: {
                    let this = weak_app.clone();
                    let store = store.clone();
                    Rc::new(move |layout: PaneLayout, cx: &mut App| {
                        let _ = this.update(cx, |app, cx| {
                            app.default_layout = layout;
                            save_prefs(app, cx);
                            cx.notify();
                        });
                        store.update(cx, |s, cx| s.dispatch(Command::SetPaneLayout(layout), cx));
                    })
                },
                on_change_startup_page: {
                    let this = weak_app.clone();
                    Rc::new(move |page: StartupPage, cx: &mut App| {
                        let _ = this.update(cx, |app, cx| {
                            app.startup_page = page;
                            save_prefs(app, cx);
                            cx.notify();
                        });
                    })
                },
                on_browse_defaults_changed: {
                    let this = weak_app.clone();
                    Rc::new(move |cx: &mut App| {
                        let _ = this.update(cx, |app, cx| {
                            save_prefs(app, cx);
                            cx.notify();
                        });
                    })
                },
                on_change_capability_probe: {
                    let this = weak_app.clone();
                    Rc::new(move |enabled: bool, timeout_ms: u64, cx: &mut App| {
                        let _ = this.update(cx, |app, cx| {
                            app.probe_capabilities = enabled;
                            app.capability_timeout_ms = normalize_capability_timeout_ms(timeout_ms);
                            save_prefs(app, cx);
                            cx.notify();
                        });
                    })
                },
                active_download_dirs: {
                    let dirs = Arc::clone(&active_download_dirs);
                    Rc::new(move |_cx: &App| -> BTreeSet<PathBuf> {
                        dirs.lock().map(|g| g.clone()).unwrap_or_default()
                    })
                },
            };
            cx.new(|cx| {
                let mut view = SettingsView::new(
                    store.clone(),
                    SettingsInitialPrefs {
                        theme_pref,
                        row_density,
                        motion_pref,
                        startup_page,
                        default_layout,
                        probe_capabilities,
                        capability_timeout_ms,
                    },
                    callbacks,
                    cx,
                );
                if initial_view == WorkspaceView::Settings {
                    view.refresh_storage_stats(cx);
                }
                view
            })
        };
        let help_sheet = cx.new(|_| HelpSheet::new(store.clone()));

        let store_sub = cx.subscribe_in(
            &store,
            window,
            |this, store, _ev: &StoreEvent, window, cx| {
                store.update(cx, |s, cx| s.auto_open_initial_remote(cx));
                // Closing the palette removes the only focused element; without
                // returning focus to the pane, global shortcuts (⌘K, Space, F2,
                // ⌘T…) stop dispatching until the user clicks somewhere.
                let sheet = store.read(cx).state().active_sheet();
                if this.last_sheet == ActiveSheet::CommandSearch && sheet == ActiveSheet::None {
                    let pane = store.read(cx).state().active_pane();
                    this.focus_pane(pane, window, cx);
                }
                this.last_sheet = sheet;
                let (route, next_view, ready_unprobed) = {
                    let state = store.read(cx).state();
                    (
                        state.route(),
                        state.workspace_view(),
                        matches!(state.connection(), Connection::Ready)
                            && state.has_unprobed_quotas(),
                    )
                };
                if this.last_workspace_view == WorkspaceView::AddCloud
                    && next_view != WorkspaceView::AddCloud
                {
                    this.add_cloud_view
                        .update(cx, |v, _| v.clear_sensitive_transient_state());
                }
                if next_view != this.last_workspace_view && next_view == WorkspaceView::Settings {
                    this.settings_view
                        .update(cx, |v, cx| v.refresh_storage_stats(cx));
                }
                if next_view == WorkspaceView::Home && ready_unprobed {
                    store.update(cx, |s, cx| {
                        s.dispatch(
                            Command::RefreshQuotas {
                                only_unprobed: true,
                            },
                            cx,
                        );
                    });
                }
                this.last_workspace_view = next_view;
                let tabs_sig = {
                    let s = store.read(cx);
                    (
                        s.active_tab_index(),
                        s.tabs().len(),
                        s.state()
                            .pane(PaneId::Primary)
                            .location()
                            .map(ToString::to_string),
                        s.state().browse_view_mode(),
                    )
                };
                if route != this.last_persisted_route || tabs_sig != this.last_persisted_tabs_sig {
                    this.last_persisted_route = route;
                    this.last_persisted_tabs_sig = tabs_sig;
                    let prefs = this.snapshot_prefs(cx);
                    settings::save_ui_prefs_async(prefs, cx.background_executor());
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

        let weak_close = weak_app;
        let close_store = store.clone();
        let close_density = row_density;
        window.on_window_should_close(cx, move |window, cx| {
            let bounds = window.bounds();
            let prefs = weak_close
                .read_with(cx, |app, cx| {
                    let mut p = app.snapshot_prefs(cx);
                    p.width = f32::from(bounds.size.width);
                    p.height = f32::from(bounds.size.height);
                    p
                })
                .unwrap_or_else(|_| {
                    Self::prefs_from_bounds_and_store(
                        f32::from(bounds.size.width),
                        f32::from(bounds.size.height),
                        close_density,
                        close_store.read(cx),
                    )
                });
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

        header.update(cx, |h, cx| h.set_motion_pref(motion_pref, cx));
        transfer_pill.update(cx, |p, cx| p.set_motion_pref(motion_pref, cx));

        let mut app = Self {
            store,
            sidebar,
            header,
            file_lists,
            inspector,
            thumbnails,
            home_view,
            recent_view,
            transfers_view,
            add_cloud_view,
            settings_view,
            transfer_pill,
            command_search,
            help_sheet,
            service,
            downloads,
            active_download_dirs,
            download_sheet: None,
            history: TransferHistory::default(),
            history_generation: 0,
            theme_pref,
            row_density,
            motion_pref,
            startup_page,
            default_layout,
            probe_capabilities,
            capability_timeout_ms,
            drag: WindowDragHandle::new(),
            elapsed_ticker_running: false,
            pill_expanded: false,
            split_dragging: false,
            last_bounds: window.bounds(),
            last_persisted_route: initial_route,
            last_persisted_tabs_sig: (0, 1, None, prefs.browse_view_mode),
            last_workspace_view: initial_view,
            last_sheet: ActiveSheet::None,
            _subscriptions: vec![store_sub, appearance_sub, bounds_sub, quit_sub],
            _async_tasks: vec![transfer_task, download_task, catalog_task],
        };
        app.refresh_history(cx);
        // A fresh window has no focused element; without this, global
        // shortcuts (⌘K first of all) are dropped until the user clicks.
        app.focus_pane(app.store.read(cx).state().active_pane(), window, cx);
        app
    }

    fn dispatch(&mut self, command: Command, cx: &mut Context<Self>) {
        if matches!(&command, Command::Refresh { .. }) {
            self.thumbnails.update(cx, |thumbs, _| {
                thumbs.clear_failures();
            });
        }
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
        let tab_snaps: Vec<TabSnapshot> = store
            .tabs()
            .iter()
            .map(|tab| match tab.state().route() {
                Route::Browse => tab
                    .state()
                    .pane(PaneId::Primary)
                    .location()
                    .map(TabSnapshot::from_browse)
                    .unwrap_or_else(|| TabSnapshot::from_route(Route::Browse)),
                route => TabSnapshot::from_route(route),
            })
            .collect();
        let mut prefs = UiPrefs::with_tabs(width, height, &tab_snaps, store.active_tab_index());
        prefs.sidebar_collapsed = state.sidebar_collapsed();
        prefs.row_density = row_density;
        prefs.last_remote = state
            .pane(PaneId::Primary)
            .location()
            .map(|p| p.remote().to_owned());
        let pane_primary = state.pane(PaneId::Primary);
        prefs.show_hidden = pane_primary.show_hidden();
        prefs.default_sort_col = pane_primary.sort().column;
        prefs.default_sort_dir = pane_primary.sort().direction;
        prefs.browse_view_mode = state.browse_view_mode();
        prefs
    }

    fn snapshot_prefs(&self, cx: &App) -> UiPrefs {
        let mut prefs = Self::prefs_from_bounds_and_store(
            f32::from(self.last_bounds.size.width),
            f32::from(self.last_bounds.size.height),
            self.row_density,
            self.store.read(cx),
        );
        prefs.startup_page = self.startup_page;
        prefs.default_layout = self.default_layout;
        prefs.motion_pref = self.motion_pref;
        prefs.probe_capabilities = self.probe_capabilities;
        prefs.capability_timeout_ms = self.capability_timeout_ms;
        prefs
    }

    fn sync_transfer_views(&mut self, cx: &mut Context<Self>) {
        let tasks: Vec<TaskSnapshot> = self.service.tasks().cloned().collect();
        let active_count = tasks.iter().filter(|t| t.is_running()).count();
        let interrupted_count = self.history.interrupted_count();
        let history_for_home = self.history.clone();
        self.transfers_view.update(cx, |view, cx| {
            view.set_snapshots(tasks.clone(), self.history.clone(), cx);
        });
        self.transfer_pill.update(cx, |view, cx| {
            view.sync(tasks, interrupted_count, cx);
        });
        self.home_view.update(cx, |view, cx| {
            view.set_transfer_summary(active_count, history_for_home, cx);
        });
    }

    fn sync_active_counts_and_ticker(&mut self, cx: &mut Context<Self>) {
        if let Ok(mut guard) = self.active_download_dirs.lock() {
            *guard = self
                .downloads
                .tasks()
                .filter(|t| t.is_running())
                .map(|t| t.run_dir.clone())
                .collect();
        }
        let transfers_active = self.service.active_count();
        let downloads_active = self.downloads.tasks().filter(|t| t.is_running()).count();
        let total_active = transfers_active + downloads_active;
        self.sidebar.update(cx, |sb, cx| {
            sb.set_active_tasks_count(total_active, cx);
        });
        self.sync_transfer_views(cx);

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
            self.store.update(cx, |store, _| {
                for destination in &actions.refresh_destinations {
                    store.invalidate_listing_cache_path(destination);
                }
            });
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
        if let Some((id, handle)) = &self.download_sheet {
            if let Some(snapshot) = self.downloads.tasks().find(|task| task.id == *id) {
                handle.update(snapshot.clone(), cx);
            }
            let finished = report.finished.iter().any(|task| task.id == *id);
            if finished && !self.downloads.tasks().any(|task| task.id == *id) {
                self.download_sheet = None;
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
                app.history = history.clone();
                app.recent_view.update(cx, |view, cx| {
                    view.set_history(history, cx);
                });
                app.sync_transfer_views(cx);
                app.dispatch(Command::SetTransferSnapshot(snapshot), cx);
            });
        })
        .detach();
    }

    fn browse_download(
        &mut self,
        parent: CloudPath,
        entry: CloudEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match download_from_selection(&parent, &entry) {
            Ok(plan) => self.start_download(plan, window, cx),
            Err(failure) => self.show_download_failure(failure, window, cx),
        }
    }

    fn refresh_after_remote_mutation(&mut self, parent: &CloudPath, cx: &mut Context<Self>) {
        self.store.update(cx, |store, cx| {
            store.invalidate_listing_cache_path(parent);
            let active_pane = store.state().active_pane();
            let refresh_primary = store.state().pane(PaneId::Primary).location() == Some(parent);
            let refresh_secondary =
                store.state().pane(PaneId::Secondary).location() == Some(parent);
            if refresh_primary {
                store.dispatch(
                    Command::Refresh {
                        pane: PaneId::Primary,
                    },
                    cx,
                );
            }
            if refresh_secondary {
                store.dispatch(
                    Command::Refresh {
                        pane: PaneId::Secondary,
                    },
                    cx,
                );
            }
            if !refresh_primary && !refresh_secondary {
                store.dispatch(Command::Refresh { pane: active_pane }, cx);
            }
        });
        self.refresh_history(cx);
    }

    fn browse_rename(
        &mut self,
        parent: CloudPath,
        entry: CloudEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.entity().downgrade();
        let on_renamed: rename_sheet::RenameCompletedHandler =
            Rc::new(move |mut_parent, _updated, _window, cx| {
                let _ = this.update(cx, |app, cx| {
                    app.refresh_after_remote_mutation(&mut_parent, cx);
                });
            });
        rename_sheet::open_rename_sheet(parent, entry, on_renamed, window, cx);
    }

    fn browse_preview(
        &mut self,
        parent: CloudPath,
        entry: CloudEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if entry.is_dir {
            return;
        }
        let this = cx.entity().downgrade();
        let on_download: preview_sheet::PreviewDownloadHandler = {
            let this = this.clone();
            Rc::new(move |dl_parent, dl_entry, window, cx| {
                let _ = this.update(cx, |app, cx| {
                    app.browse_download(dl_parent, dl_entry, window, cx);
                });
            })
        };
        let on_written: preview_sheet::PreviewWrittenHandler =
            Rc::new(move |mut_parent, _updated, cx| {
                let _ = this.update(cx, |app, cx| {
                    app.refresh_after_remote_mutation(&mut_parent, cx);
                });
            });
        preview_sheet::open_preview_sheet(
            parent,
            entry,
            self.thumbnails.clone(),
            on_download,
            Some(on_written),
            window,
            cx,
        );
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
        let handle = download_sheet::open_download_sheet(
            snapshot,
            Rc::new(move |download_id, cx: &mut App| {
                let _ = cancel_owner.update(cx, |app, cx| {
                    app.downloads.cancel(download_id);
                    app.sync_active_counts_and_ticker(cx);
                    cx.notify();
                });
            }),
            window,
            cx,
        );
        self.download_sheet = Some((id, handle));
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
        let _ = download_sheet::open_download_sheet(snapshot, Rc::new(|_, _| {}), window, cx);
    }

    fn approve_transfer_handler(&self, cx: &Context<Self>) -> ApproveTransferHandler {
        let this = cx.entity().downgrade();
        Rc::new(
            move |approved: ApprovedTransfer,
                  capabilities: TransferCapabilities,
                  _window: &mut Window,
                  cx: &mut App| {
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
        )
    }

    fn open_copy_to_other_or_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.store.read(cx).state();
        let Ok(selection) = state.copy_selection() else {
            return;
        };
        let prefill = if state.pane_layout() == PaneLayout::TwoPane {
            state.copy_destination().cloned()
        } else {
            None
        };
        let remotes = state.configured_remote_names();
        let journal_available = self.service.journal_available();
        let on_approve = self.approve_transfer_handler(cx);
        copy_sheet::open_copy_sheet(
            selection.source,
            selection.items,
            remotes,
            prefill,
            journal_available,
            on_approve,
            window,
            cx,
        );
    }

    fn open_copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.store.read(cx).state();
        let Ok(selection) = state.copy_selection() else {
            return;
        };
        let remotes = state.configured_remote_names();
        let prefill = if state.pane_layout() == PaneLayout::TwoPane {
            state.copy_destination().cloned()
        } else {
            None
        };
        let journal_available = self.service.journal_available();
        let on_approve = self.approve_transfer_handler(cx);
        copy_sheet::open_copy_sheet(
            selection.source,
            selection.items,
            remotes,
            prefill,
            journal_available,
            on_approve,
            window,
            cx,
        );
    }

    fn open_copy_for_entry(
        &mut self,
        source: CloudPath,
        entry: CloudEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.store.read(cx).state();
        let remotes = state.configured_remote_names();
        let journal_available = self.service.journal_available();
        let on_approve = self.approve_transfer_handler(cx);
        let item = CopyPreviewItem {
            name: entry.name,
            is_dir: entry.is_dir,
            bytes: entry.bytes,
        };
        copy_sheet::open_copy_sheet(
            source,
            vec![item],
            remotes,
            None,
            journal_available,
            on_approve,
            window,
            cx,
        );
    }

    fn paste_clipboard_into_pane(
        &mut self,
        pane: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (clip, destination, remotes) = {
            let store = self.store.read(cx);
            let Some((clip, destination)) = store.paste_target_for_pane(pane) else {
                return;
            };
            (clip, destination, store.state().configured_remote_names())
        };
        let journal_available = self.service.journal_available();
        let on_approve = self.approve_transfer_handler(cx);
        copy_sheet::open_copy_sheet(
            clip.source,
            clip.items,
            remotes,
            Some(destination),
            journal_available,
            on_approve,
            window,
            cx,
        );
    }

    fn open_copy_plan(
        &mut self,
        request: TransferRequest,
        journal_available: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let remotes = self.store.read(cx).state().configured_remote_names();
        let on_approve = self.approve_transfer_handler(cx);
        copy_sheet::open_copy_sheet(
            request.source,
            request.items,
            remotes,
            Some(request.destination),
            journal_available,
            on_approve,
            window,
            cx,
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
            }) as RetryHandler
        });
        receipt_sheet::open_receipt_sheet(task, retry, window, cx);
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
            .child(div().w_full().h(px(1.)).bg(palette.inset_highlight))
            .child(
                self.header
                    .clone()
                    .cached(StyleRefinement::default().w_full().h(TOOLBAR_HEIGHT)),
            )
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
                            .child(
                                Icon::new(IconName::Cloud)
                                    .large()
                                    .text_color(palette.accent_text),
                            ),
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
                                                Command::SetWorkspaceView(WorkspaceView::AddCloud),
                                                cx,
                                            );
                                        });
                                    }),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_dual_pane_cards(&mut self, cx: &mut Context<Self>) -> AnyElement {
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

        v_flex()
            .flex_1()
            .min_h_0()
            .gap(px(8.))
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
                            .child(div().mx(px(12.)).h(px(1.)).bg(palette.inset_highlight))
                            .child(left_header)
                            .child(
                                div().flex_1().min_h_0().w_full().child(
                                    self.file_lists[0]
                                        .clone()
                                        .cached(StyleRefinement::default().size_full()),
                                ),
                            ),
                    )
                    .child(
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
                            .child(div().mx(px(12.)).h(px(1.)).bg(palette.inset_highlight))
                            .child(right_header)
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_h_0()
                                    .child(
                                        div().flex_1().min_w_0().h_full().child(
                                            self.file_lists[1]
                                                .clone()
                                                .cached(StyleRefinement::default().size_full()),
                                        ),
                                    )
                                    .when(inspector_open, |this| {
                                        this.child(self.inspector.clone().cached(
                                            StyleRefinement::default().w(INSPECTOR_WIDTH).h_full(),
                                        ))
                                    }),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_tab_bar(&self, sidebar_collapsed: bool, cx: &mut Context<Self>) -> AnyElement {
        let palette = Palette::current(cx);
        let reduce_motion = effective_reduce_motion(self.motion_pref, cx.reduce_motion());
        let tab_anim_dur = effective_duration_ms(MICRO_MS, reduce_motion);
        let (tabs, active_id): (Vec<(crate::session::TabId, SharedString, IconName)>, _) = {
            let store = self.store.read(cx);
            let active_id = store.active_tab_id();
            let list = store
                .tabs()
                .iter()
                .map(|tab| {
                    let state = tab.state();
                    let icon = match state.workspace_view() {
                        WorkspaceView::Home => IconName::LayoutDashboard,
                        WorkspaceView::Browse => {
                            if state.active().location().is_some_and(|p| !p.is_root()) {
                                IconName::FolderOpen
                            } else {
                                IconName::Cloud
                            }
                        }
                        WorkspaceView::Recent => IconName::Clock,
                        WorkspaceView::Transfers => IconName::ListChecks,
                        WorkspaceView::AddCloud => IconName::Plus,
                        WorkspaceView::Settings => IconName::Settings,
                    };
                    (tab.id(), SharedString::from(tab.title()), icon)
                })
                .collect();
            (list, active_id)
        };
        let can_close = tabs.len() > 1;
        let can_add = tabs.len() < crate::session::MAX_TABS;
        let store_sidebar = self.store.clone();
        let store_new = self.store.clone();

        h_flex()
            .id("workspace-tab-bar")
            .w_full()
            .h(px(36.))
            .flex_shrink_0()
            .items_center()
            .gap_1p5()
            .when(sidebar_collapsed, |this| {
                this.child(
                    div()
                        .id("tabbar-traffic-light-clearance")
                        .w(px(68.))
                        .h_full()
                        .flex_shrink_0()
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
            })
            .children(tabs.into_iter().map(|(tab_id, title, icon)| {
                let selected = tab_id == active_id;
                let store_select = self.store.clone();
                let store_close = self.store.clone();
                let store_mid = self.store.clone();
                let pill = h_flex()
                    .id(("workspace-tab", tab_id.0))
                    .h(px(28.))
                    .max_w(px(184.))
                    .min_w(px(84.))
                    .pl_2p5()
                    .pr_1p5()
                    .gap_1p5()
                    .items_center()
                    .rounded(px(8.))
                    .cursor_pointer()
                    .border_1()
                    .border_color(if selected {
                        palette.border_strong
                    } else {
                        palette.border
                    })
                    .bg(if selected {
                        palette.card_bg
                    } else {
                        palette.hover_bg
                    })
                    .when(!selected, |pill| pill.hover(|s| s.bg(palette.selected_bg)))
                    .on_click(move |_, _, cx| {
                        store_select.update(cx, |s, cx| {
                            s.dispatch(Command::SelectTab { id: tab_id }, cx);
                        });
                    })
                    .on_mouse_down(MouseButton::Middle, move |_, _, cx| {
                        if can_close {
                            store_mid.update(cx, |s, cx| {
                                s.dispatch(Command::CloseTab { id: tab_id }, cx);
                            });
                        }
                    })
                    .child(Icon::new(icon).xsmall().text_color(if selected {
                        palette.accent_text
                    } else {
                        palette.text_muted
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .font_medium()
                            .truncate()
                            .text_color(if selected {
                                palette.text
                            } else {
                                palette.text_muted
                            })
                            .child(title),
                    )
                    .when(can_close, |pill| {
                        pill.child(
                            Button::new(("workspace-tab-close", tab_id.0))
                                .ghost()
                                .xsmall()
                                .icon(IconName::X)
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    store_close.update(cx, |s, cx| {
                                        s.dispatch(Command::CloseTab { id: tab_id }, cx);
                                    });
                                }),
                        )
                    });
                if tab_anim_dur > Duration::ZERO {
                    pill.with_animation(
                        SharedString::from(format!("tab-enter-{}", tab_id.0)),
                        gpui_kit::Animation::new(tab_anim_dur)
                            .with_easing(gpui_kit::ease_out_quint()),
                        |el, d| el.opacity(d.clamp(0.0, 1.0)),
                    )
                    .into_any_element()
                } else {
                    pill.into_any_element()
                }
            }))
            .child(
                Button::new("workspace-new-tab-btn")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Plus)
                    .disabled(!can_add)
                    .on_click(move |_, _, cx| {
                        store_new.update(cx, |s, cx| {
                            s.dispatch(Command::NewTab, cx);
                        });
                    }),
            )
            .child(
                self.drag.attach(
                    div()
                        .id("workspace-tabbar-drag-spacer")
                        .flex_1()
                        .h_full()
                        .window_control_area(WindowControlArea::Drag),
                ),
            )
            .into_any_element()
    }

    fn render_sheet_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let active_sheet = self.store.read(cx).state().active_sheet();
        let content: AnyElement = match active_sheet {
            ActiveSheet::Help => self.help_sheet.clone().into_any_element(),
            ActiveSheet::None | ActiveSheet::CommandSearch => return None,
        };
        let palette = Palette::current(cx);
        let reduce_motion = effective_reduce_motion(self.motion_pref, cx.reduce_motion());
        let modal_dur = effective_duration_ms(OVERLAY_MS, reduce_motion);
        let store_backdrop = self.store.clone();
        let store_esc = self.store.clone();
        let host = div()
            .id("arc-sheet-modal-host")
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .child(content);
        let modal_el: AnyElement = if modal_dur > Duration::ZERO {
            host.with_animation(
                "arc-sheet-modal-enter",
                gpui_kit::Animation::new(modal_dur).with_easing(gpui_kit::ease_out_quint()),
                |el, delta| {
                    let d = delta.clamp(0.0, 1.0);
                    el.opacity(d).mt(px((1.0 - d) * 10.0))
                },
            )
            .into_any_element()
        } else {
            host.into_any_element()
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
                .child(modal_el)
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
        self.thumbnails
            .update(cx, |thumbs, _| thumbs.clear_failures());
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

    fn on_action_new_tab(&mut self, _: &crate::NewTab, _: &mut Window, cx: &mut Context<Self>) {
        self.dispatch(Command::NewTab, cx);
    }

    fn on_action_close_tab(&mut self, _: &crate::CloseTab, _: &mut Window, cx: &mut Context<Self>) {
        let active_id = self.store.read(cx).active_tab_id();
        self.dispatch(Command::CloseTab { id: active_id }, cx);
    }

    /// Cmd-Q. GPUI installs no application menu, so the standard macOS quit
    /// shortcut has to be an explicit action; without it the process could
    /// never be quit while a window was focused.
    fn on_action_quit(&mut self, _: &crate::QuitApp, _: &mut Window, cx: &mut Context<Self>) {
        cx.quit();
    }

    fn on_action_toggle_dock(
        &mut self,
        _: &crate::ToggleDock,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pill_expanded = !self.pill_expanded;
        let expanded = self.pill_expanded;
        self.transfer_pill.update(cx, |pill, cx| {
            pill.set_expanded(expanded, cx);
        });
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
            self.sync_transfer_views(cx);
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
        self.dispatch(Command::SetWorkspaceView(WorkspaceView::Home), cx);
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(Command::OpenSheet(ActiveSheet::CommandSearch), cx);
        self.command_search.update(cx, |overlay, cx| {
            overlay.focus_input(window, cx);
        });
    }

    fn on_action_show_help(&mut self, _: &crate::ShowHelp, _: &mut Window, cx: &mut Context<Self>) {
        self.dispatch(Command::OpenSheet(ActiveSheet::Help), cx);
    }

    fn on_action_open_settings(
        &mut self,
        _: &crate::OpenSettings,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prefs = SettingsInitialPrefs {
            theme_pref: self.theme_pref,
            row_density: self.row_density,
            motion_pref: self.motion_pref,
            startup_page: self.startup_page,
            default_layout: self.default_layout,
            probe_capabilities: self.probe_capabilities,
            capability_timeout_ms: self.capability_timeout_ms,
        };
        self.settings_view.update(cx, |view, cx| {
            view.sync_prefs(prefs, cx);
            view.refresh_storage_stats(cx);
        });
        self.dispatch(Command::SetWorkspaceView(WorkspaceView::Settings), cx);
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

    fn on_action_preview_selected(
        &mut self,
        _: &crate::PreviewSelected,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = {
            let state = self.store.read(cx).state();
            let pane = state.active();
            let loc = pane.location().cloned();
            let sel = pane.selected_entries();
            loc.and_then(|path| {
                sel.into_iter()
                    .find(|e| !e.is_dir)
                    .map(|entry| (path, entry))
            })
        };
        if let Some((parent, entry)) = target {
            self.browse_preview(parent, entry, window, cx);
        }
    }

    fn on_action_rename_selected(
        &mut self,
        _: &crate::RenameSelected,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = {
            let state = self.store.read(cx).state();
            let pane = state.active();
            let loc = pane.location().cloned();
            let mut sel = pane.selected_entries();
            if sel.len() == 1 {
                loc.map(|path| (path, sel.remove(0)))
            } else {
                None
            }
        };
        if let Some((parent, entry)) = target {
            self.browse_rename(parent, entry, window, cx);
        }
    }

    fn on_action_copy_selection(
        &mut self,
        _: &crate::CopySelection,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.store.update(cx, |store, cx| {
            let _ = store.copy_active_selection_to_clipboard(cx);
        });
    }

    fn on_action_paste_items(
        &mut self,
        _: &crate::PasteItems,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.active_pane(cx);
        self.paste_clipboard_into_pane(pane, window, cx);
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
        sync_theme_for_window(self.theme_pref, window, cx);
        let palette = Palette::current(cx);
        let active_tab_id = self.store.read(cx).active_tab_id();
        let state = self.store.read(cx).state();
        let sidebar_collapsed = state.sidebar_collapsed();
        let show_welcome = state.should_show_welcome();
        let workspace_view = state.workspace_view();
        let pane_layout = state.pane_layout();
        let active_pane = state.active_pane();
        let inspector_open = state.inspector_open();
        let pill_visible = self.transfer_pill.read(cx).is_visible();
        let reduce_motion = effective_reduce_motion(self.motion_pref, cx.reduce_motion());
        let route_dur = effective_duration_ms(OVERLAY_MS, reduce_motion);
        let micro_dur = effective_duration_ms(MICRO_MS, reduce_motion);

        let main_surface: AnyElement = if show_welcome && workspace_view == WorkspaceView::Browse {
            self.render_welcome_card(cx)
        } else if workspace_view == WorkspaceView::Browse && pane_layout == PaneLayout::TwoPane {
            self.render_dual_pane_cards(cx)
        } else {
            let raw_body: AnyElement = match workspace_view {
                WorkspaceView::Home => v_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        self.home_view
                            .clone()
                            .cached(StyleRefinement::default().flex_1().size_full()),
                    )
                    .into_any_element(),
                WorkspaceView::Browse => h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        div().flex_1().min_w_0().h_full().child(
                            self.file_lists[active_pane.index()]
                                .clone()
                                .cached(StyleRefinement::default().size_full()),
                        ),
                    )
                    .when(inspector_open, |this| {
                        let inspector_el = self
                            .inspector
                            .clone()
                            .cached(StyleRefinement::default().w(INSPECTOR_WIDTH).h_full());
                        let panel = div()
                            .id(SharedString::from(format!(
                                "inspector-drawer-shell-{}",
                                active_pane.key()
                            )))
                            .w(INSPECTOR_WIDTH)
                            .h_full()
                            .flex_shrink_0()
                            .child(inspector_el);
                        if micro_dur > Duration::ZERO {
                            this.child(
                                panel.with_animation(
                                    SharedString::from(format!(
                                        "inspector-slide-{}",
                                        active_pane.key()
                                    )),
                                    gpui_kit::Animation::new(micro_dur)
                                        .with_easing(gpui_kit::ease_out_quint()),
                                    |el, delta| {
                                        let d = delta.clamp(0.0, 1.0);
                                        el.opacity(d).ml(px((1.0 - d) * 12.0))
                                    },
                                ),
                            )
                        } else {
                            this.child(panel)
                        }
                    })
                    .into_any_element(),
                WorkspaceView::Recent => v_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        self.recent_view
                            .clone()
                            .cached(StyleRefinement::default().flex_1().size_full()),
                    )
                    .into_any_element(),
                WorkspaceView::Transfers => v_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        self.transfers_view
                            .clone()
                            .cached(StyleRefinement::default().flex_1().size_full()),
                    )
                    .into_any_element(),
                WorkspaceView::AddCloud => v_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        self.add_cloud_view
                            .clone()
                            .cached(StyleRefinement::default().flex_1().size_full()),
                    )
                    .into_any_element(),
                WorkspaceView::Settings => v_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        self.settings_view
                            .clone()
                            .cached(StyleRefinement::default().flex_1().size_full()),
                    )
                    .into_any_element(),
            };
            let animated_body: AnyElement = if route_dur > Duration::ZERO {
                div()
                    .id(SharedString::from(format!(
                        "ws-stage-{workspace_view:?}-{}",
                        active_tab_id.0
                    )))
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(raw_body)
                    .with_animation(
                        SharedString::from(format!(
                            "ws-anim-{workspace_view:?}-{}",
                            active_tab_id.0
                        )),
                        gpui_kit::Animation::new(route_dur).with_easing(gpui_kit::ease_out_quint()),
                        |el, delta| {
                            let d = delta.clamp(0.0, 1.0);
                            el.opacity(0.45 + 0.55 * d).pt(px((1.0 - d) * 4.0))
                        },
                    )
                    .into_any_element()
            } else {
                raw_body
            };

            v_flex()
                .flex_1()
                .min_h_0()
                .rounded(px(12.))
                .bg(palette.card_bg)
                .border_1()
                .border_color(palette.border)
                .overflow_hidden()
                .child(div().mx(px(12.)).h(px(1.)).bg(palette.inset_highlight))
                .child(
                    self.header
                        .clone()
                        .cached(StyleRefinement::default().w_full().h(TOOLBAR_HEIGHT)),
                )
                .child(animated_body)
                .into_any_element()
        };

        let sheet_overlay = self.render_sheet_overlay(cx);

        div()
            .id("olyvo-arc-root")
            .size_full()
            .relative()
            .bg(palette.sidebar_bg)
            .text_color(palette.text)
            .on_action(cx.listener(Self::on_action_open_selected))
            .on_action(cx.listener(Self::on_action_navigate_up))
            .on_action(cx.listener(Self::on_action_navigate_back))
            .on_action(cx.listener(Self::on_action_navigate_forward))
            .on_action(cx.listener(Self::on_action_refresh))
            .on_action(cx.listener(Self::on_action_toggle_inspector))
            .on_action(cx.listener(Self::on_action_toggle_sidebar))
            .on_action(cx.listener(Self::on_action_new_tab))
            .on_action(cx.listener(Self::on_action_close_tab))
            .on_action(cx.listener(Self::on_action_quit))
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
            .on_action(cx.listener(Self::on_action_preview_selected))
            .on_action(cx.listener(Self::on_action_rename_selected))
            .on_action(cx.listener(Self::on_action_copy_selection))
            .on_action(cx.listener(Self::on_action_paste_items))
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
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .px(px(CANVAS_PADDING_PX))
                            .pb(px(CANVAS_PADDING_PX))
                            .when(!sidebar_collapsed, |d| d.pl(px(0.)))
                            .child(self.render_tab_bar(sidebar_collapsed, cx))
                            .child(main_surface)
                            .when(pill_visible, |this| {
                                this.child(
                                    div()
                                        .absolute()
                                        .right(px(16.))
                                        .bottom(px(16.))
                                        .child(self.transfer_pill.clone()),
                                )
                            }),
                    ),
            )
            .child(self.command_search.clone())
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
        assert_eq!(compute_split_ratio(100.0, 0.0, 500.0, min_pane), 0.5);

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
                cancel_reap_ms: None,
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
