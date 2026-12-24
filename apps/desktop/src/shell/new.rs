//! `OlyvoApp` construction (`OlyvoApp::new`).
//!
//! Opens the `SessionStore` from `UiPrefs` (restoring the persisted tab
//! snapshot), starts `TransferService` / `DownloadService` / `UploadService`
//! with their wakeup signals, builds every child view entity and the callbacks
//! that route back into the shell, then wires the store/appearance/bounds/quit
//! subscriptions and the transfer/download/upload/catalog pollers. Finishes by
//! handing keyboard focus to the active pane so global shortcuts work on a
//! fresh window.

use super::*;
use crate::infra::diagnostics;

impl OlyvoApp {
    /// `pub(crate)` rather than `pub(super)`: the only caller is
    /// `main.rs`, which sits at the crate root — above this module — so a
    /// `pub(super)` (visible in `shell`) constructor is unreachable (E0624).
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>, prefs: UiPrefs) -> Self {
        let boot_unix_ms = crate::models::activity_history::boot_wall_clock_ms();
        let settings_started = std::time::Instant::now();
        let app_settings = settings::load_app_settings();
        diagnostics::add_settings_load_ms(settings_started.elapsed());
        let saved_searches_data_dir = olyvo_journal::default_data_dir();
        let workspaces_data_dir = olyvo_journal::default_data_dir();
        let theme_pref = app_settings.theme;
        let list_column_widths = cx.new(|_| app_settings.list_column_widths);
        sync_theme_for_window(theme_pref, window, cx);

        let initial_route = prefs.initial_route();
        let initial_view = initial_route.to_arc_state().0;
        let row_density = prefs.row_density;
        let motion_pref = prefs.motion_pref;
        let typography = prefs.typography;
        crate::theme::typography::install(cx, typography);
        sync_theme_for_window(theme_pref, window, cx);
        crate::theme::apply_theme_tuning(cx);
        let startup_page = prefs.startup_page;
        let default_layout = prefs.default_layout;
        let auto_update_check = prefs.auto_update_check;
        let probe_capabilities = prefs.probe_capabilities;
        let capability_timeout_ms = normalize_capability_timeout_ms(prefs.capability_timeout_ms);
        let store = cx.new(|_| SessionStore::from_prefs(&prefs));

        for (ix, tab_snap) in prefs.tabs.iter().take(crate::session::MAX_TABS).enumerate() {
            if tab_snap.route != Route::Browse {
                continue;
            }
            let tab_id = crate::session::TabId(ix as u64);
            for (pane, raw) in [
                (PaneId::Primary, tab_snap.browse_path.as_deref()),
                (PaneId::Secondary, tab_snap.secondary_browse_path.as_deref()),
            ] {
                let Some(path) = raw.and_then(|raw| CloudPath::parse(raw).ok()) else {
                    continue;
                };
                store.update(cx, |s, cx| {
                    s.dispatch_in_tab(tab_id, Command::Navigate { pane, path }, cx);
                });
            }
            // Navigate focuses the pane it opens, so hand the keyboard back to
            // the left pane exactly as a single-pane restore would.
            if tab_snap.secondary_browse_path.is_some() {
                store.update(cx, |s, cx| {
                    s.dispatch_in_tab(tab_id, Command::SetActivePane(PaneId::Primary), cx);
                });
            }
        }

        diagnostics::record_first_probe_ms(diagnostics::process_uptime());
        store.update(cx, |s, cx| {
            s.dispatch(Command::Probe, cx);
            s.dispatch(Command::Config(ConfigCommand::RefreshManagedRemotes), cx);
        });

        let (transfer_tx, mut transfer_rx) = AsyncSignal::pair();
        let (download_tx, mut download_rx) = AsyncSignal::pair();
        let (upload_tx, mut upload_rx) = AsyncSignal::pair();
        let (catalog_tx, mut catalog_rx) = AsyncSignal::pair();
        store.read(cx).set_catalog_notifier(catalog_tx);

        let journal_started = std::time::Instant::now();
        let service = TransferService::open_default_with_signal(transfer_tx);
        diagnostics::record_journal_fold_ms(journal_started.elapsed());
        let downloads = match crate::services::download_audit::DownloadAudit::open_default() {
            Some(audit) => DownloadService::new_audited_with_signal(download_tx, Arc::new(audit)),
            None => DownloadService::new_with_signal(download_tx),
        };
        let uploads = UploadService::open_default();
        uploads.set_notifier(upload_tx);

        let sidebar = cx.new(|cx| SidebarView::new(store.clone(), cx));
        // Pinned folders live in the shell, which owns the persisted store; the
        // sidebar only renders a snapshot and reports intents back.
        let pinned_store = Rc::new(std::cell::RefCell::new(
            crate::infra::pinned::PinnedStore::load(
                &olyvo_journal::default_data_dir().unwrap_or_default(),
            ),
        ));
        {
            let sidebar_for_pins = sidebar.clone();
            let store_for_pins = store.clone();
            let pins = pinned_store.clone();
            sidebar.update(cx, |view, cx| {
                view.set_pinned(pins.borrow().entries().to_vec(), cx);
                view.set_pin_handler(Rc::new(move |intent, window, cx| {
                    let mut store = pins.borrow_mut();
                    match intent {
                        crate::views::sidebar::PinIntent::PinActivePane => {
                            let state = store_for_pins.read(cx).state();
                            let pane = state.active_pane();
                            if let Some(location) = state.pane(pane).location().cloned() {
                                let _ = store.add(location, None);
                            }
                        }
                        crate::views::sidebar::PinIntent::Unpin(path) => {
                            let _ = store.remove(&path);
                        }
                        crate::views::sidebar::PinIntent::Rename { path, title } => {
                            drop(store);
                            let pins_for_rename = pins.clone();
                            let sidebar_for_rename = sidebar_for_pins.clone();
                            crate::views::sheets::sidebar_rename_sheet::open_sidebar_rename_sheet(
                                "重命名常用位置",
                                "别名只保存在本机，目录不会移动",
                                &title,
                                crate::infra::pinned::MAX_ALIAS_CHARS,
                                Rc::new(move |new_title, _window, cx| {
                                    let mut store = pins_for_rename.borrow_mut();
                                    let _ = store.rename(&path, &new_title);
                                    let snapshot = store.entries().to_vec();
                                    drop(store);
                                    sidebar_for_rename.update(cx, |view, cx| {
                                        view.set_pinned(snapshot, cx);
                                    });
                                }),
                                window,
                                cx,
                            );
                            return;
                        }
                        crate::views::sidebar::PinIntent::MoveUp(path) => {
                            let _ = store.move_up(&path);
                        }
                        crate::views::sidebar::PinIntent::MoveDown(path) => {
                            let _ = store.move_down(&path);
                        }
                    }
                    let snapshot = store.entries().to_vec();
                    drop(store);
                    sidebar_for_pins.update(cx, |view, cx| view.set_pinned(snapshot, cx));
                }));
            });
        }
        let weak_app = cx.entity().downgrade();

        let on_copy_to_other = {
            let this = weak_app.clone();
            Rc::new(move |window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |app, cx| app.open_copy_to_other_or_picker(window, cx));
            })
        };
        let on_compare_folders = {
            let this = weak_app.clone();
            Rc::new(move |window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |app, cx| app.open_folder_diff(window, cx));
            })
        };
        let on_compare_files = {
            let this = weak_app.clone();
            Rc::new(move |window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |app, cx| app.open_file_compare(window, cx));
            })
        };
        let header = cx.new(|cx| {
            WorkspaceHeaderView::new(
                store.clone(),
                Some(on_copy_to_other),
                Some(on_compare_folders),
                Some(on_compare_files),
                window,
                cx,
            )
        });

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
        // A Finder drop on a remote pane opens the upload approval sheet;
        // planning is read-only and nothing uploads until the user confirms.
        let make_external_drop = || -> ExternalDropHandler {
            let this = weak_app.clone();
            Rc::new(move |paths, pane, window, cx| {
                let _ = this.update(cx, |app, cx| {
                    app.dispatch(Command::SetActivePane(pane), cx);
                    app.open_upload_sheet_for_pane_drop(pane, paths, window, cx);
                });
            })
        };
        let drag_out_cache: Rc<RefCell<HashMap<CloudPath, PathBuf>>> =
            Rc::new(RefCell::new(HashMap::new()));
        // A second drag over rows downloaded earlier in this run offers the
        // real local files immediately. Existence is re-checked on disk so a
        // stale cache entry can never become a fake local path; that check is
        // a bounded metadata stat (one per dragged row, capped with the drag
        // payload) over paths this run itself downloaded, with no content
        // read and no path outside the private run directories touched.
        let make_local_drag_provider = || -> LocalDragProvider {
            let cache = drag_out_cache.clone();
            Rc::new(move |items: &[(CloudPath, bool)]| {
                let files = crate::services::download_service::complete_drag_files(
                    items,
                    &cache.borrow(),
                    |path| path.is_file(),
                )?;
                Some(
                    files
                        .into_iter()
                        .map(|file| crate::views::file_list::LocalDragFile {
                            path: file.path,
                            is_dir: false,
                        })
                        .collect(),
                )
            })
        };
        // Dragging a row out with nothing local starts the bounded download;
        // the shell reveals the files and reports honestly when it finishes.
        let make_drag_out_request = || -> DragOutRequestHandler {
            let this = weak_app.clone();
            Rc::new(move |items, window, cx| {
                let _ = this.update(cx, |app, cx| {
                    app.begin_drag_out_download(items, window, cx);
                });
            })
        };

        let thumbnail_budget = app_settings.thumbnail_cache_budget;
        let thumbnails = cx.new(|_| ThumbnailStore::new(thumbnail_budget));

        let file_lists = [
            cx.new(|cx| {
                FileListView::new(
                    PaneId::Primary,
                    store.clone(),
                    thumbnails.clone(),
                    row_density,
                    list_column_widths.clone(),
                    make_open_file(),
                    make_rename_file(),
                    make_copy_selected(),
                    make_inspect_selected(),
                    make_paste_here(),
                    make_external_drop(),
                    make_local_drag_provider(),
                    make_drag_out_request(),
                    cx,
                )
            }),
            cx.new(|cx| {
                FileListView::new(
                    PaneId::Secondary,
                    store.clone(),
                    thumbnails.clone(),
                    row_density,
                    list_column_widths.clone(),
                    make_open_file(),
                    make_rename_file(),
                    make_copy_selected(),
                    make_inspect_selected(),
                    make_paste_here(),
                    make_external_drop(),
                    make_local_drag_provider(),
                    make_drag_out_request(),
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
            let notice_app = weak_app.clone();
            let on_notice: crate::views::components::FingerprintNoticeHandler = {
                let this = weak_app.clone();
                Rc::new(move |text, _window, cx| {
                    let _ = this.update(cx, |app, cx| app.push_toast(text, cx));
                })
            };
            let on_copy_path = {
                let this = notice_app.clone();
                Rc::new(move |cx: &mut App| {
                    let _ = this.update(cx, |app, cx| app.push_toast("已复制云端路径", cx));
                })
            };
            cx.new(|cx| {
                InspectorView::new(
                    store.clone(),
                    thumbs,
                    crate::views::inspector::InspectorActions {
                        on_preview,
                        on_download: on_dl,
                        on_rename,
                        on_copy: on_cp,
                        on_notice,
                        on_copy_path,
                    },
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
        let make_prioritize = || {
            let this = weak_app.clone();
            Rc::new(move |id: TaskId, cx: &mut App| {
                // Like cancel, this callback originates in a borrowed child
                // view. Defer the service reorder and same-entity snapshot
                // refresh until that listener has returned.
                let this = this.clone();
                cx.defer(move |cx| {
                    let _ = this.update(cx, |app, cx| {
                        if app.service.prioritize(id) {
                            app.sync_transfer_views(cx);
                            cx.notify();
                        }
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
        let make_retry_failed_task = || {
            let this = weak_app.clone();
            Rc::new(move |id: TaskId, window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |app, cx| {
                    let task = app.service.tasks().find(|task| task.id == id).cloned();
                    if let Some(task) = task {
                        app.retry_failed_task(task, window, cx);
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

        let activity_cancel_for_transfers: ActivityCancelHandler = {
            let this = weak_app.clone();
            Rc::new(move |key: ActivityKey, cx: &mut App| {
                // Like the pill, the click listener still borrows
                // `TransfersView`, and cancelling calls `sync_transfer_views`
                // (or `sync_active_counts_and_ticker`) on that same entity.
                // Defer one turn so the view borrow is released first.
                let this = this.clone();
                cx.defer(move |cx| {
                    let _ = this.update(cx, |app, cx| {
                        app.cancel_activity(&key, cx);
                    });
                });
            })
        };
        let activity_retry_for_transfers: ActivityRetryHandler = {
            let this = weak_app.clone();
            Rc::new(move |key: ActivityKey, window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |app, cx| {
                    app.retry_activity(&key, window, cx);
                });
            })
        };

        let transfers_view = cx.new(|cx| {
            TransfersView::new(
                TransferHandlers {
                    cancel: make_cancel(),
                    prioritize: make_prioritize(),
                    retry_task: make_retry_task(),
                    retry_failed_task: make_retry_failed_task(),
                    open_receipt: make_open_receipt(),
                    retry_record: retry_record_for_transfers,
                    cancel_activity: activity_cancel_for_transfers,
                    retry_activity: activity_retry_for_transfers,
                },
                window,
                cx,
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
            // Pill handlers route by unified ActivityKey (kind + id). The
            // cancel callback runs inside a child-view listener that still
            // holds the pill entity borrowed, so it defers one turn before the
            // shell cancels and re-syncs the same entity.
            let cancel_activity: PillCancelHandler = {
                let this = weak_app.clone();
                Rc::new(move |key: ActivityKey, cx: &mut App| {
                    let this = this.clone();
                    cx.defer(move |cx| {
                        let _ = this.update(cx, |app, cx| {
                            app.cancel_activity(&key, cx);
                        });
                    });
                })
            };
            let retry_activity: PillRetryHandler = {
                let this = weak_app.clone();
                Rc::new(move |key: ActivityKey, window: &mut Window, cx: &mut App| {
                    let _ = this.update(cx, |app, cx| {
                        app.retry_activity(&key, window, cx);
                    });
                })
            };
            let open_activity_receipt: PillOpenReceiptHandler = {
                let this = weak_app.clone();
                Rc::new(move |key: ActivityKey, window: &mut Window, cx: &mut App| {
                    let _ = this.update(cx, |app, cx| {
                        app.open_activity_receipt(&key, window, cx);
                    });
                })
            };
            TransferPillView::new(
                cancel_activity,
                retry_activity,
                open_activity_receipt,
                open_history,
            )
        });

        let toast_host = cx.new(|_| ToastHost::new());

        let on_save_saved_search: SavedSearchHandler = {
            let this = weak_app.clone();
            Rc::new(move |title, query, _window, cx| {
                let this = this.clone();
                cx.defer(move |cx| {
                    let _ = this.update(cx, |app, cx| {
                        app.request_save_saved_search(title, query, cx);
                    });
                });
            })
        };
        let on_command: CommandActionHandler = {
            let this = weak_app.clone();
            Rc::new(move |action, window, cx| {
                let _ = this.update(cx, |app, cx| {
                    app.execute_command_action(action, window, cx);
                });
            })
        };
        let command_search = cx.new(|cx| {
            let mut overlay = CommandSearchOverlay::new(
                store.clone(),
                on_command,
                on_save_saved_search,
                search_copy,
                search_download,
                window,
                cx,
            );
            overlay.set_motion_pref(motion_pref, cx);
            overlay
        });
        let home_view = cx.new(|cx| HomeView::new(store.clone(), cx));
        let add_cloud_view = cx.new(|cx| AddCloudView::new(store.clone(), window, cx));
        let active_download_dirs = Arc::new(Mutex::new(BTreeSet::new()));
        let update_service = cx.new(|_| UpdateService::new());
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
                            app.apply_theme_preference(pref, cx);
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
                            app.toast_host
                                .update(cx, |t, cx| t.set_motion_pref(pref, cx));
                            app.command_search
                                .update(cx, |s, cx| s.set_motion_pref(pref, cx));
                            app.settings_view
                                .update(cx, |view, cx| view.set_motion_pref(pref, cx));
                            save_prefs(app, cx);
                            cx.notify();
                        });
                    })
                },
                on_change_typography: {
                    let this = weak_app.clone();
                    Rc::new(
                        move |typography: crate::theme::typography::TypographyPrefs,
                              cx: &mut App| {
                            let _ = this.update(cx, |app, cx| {
                                app.apply_typography(typography, cx);
                            });
                        },
                    )
                },
                on_change_density: {
                    let this = weak_app.clone();
                    Rc::new(move |density: RowDensity, cx: &mut App| {
                        let _ = this.update(cx, |app, cx| app.apply_row_density(density, cx));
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
                on_change_bandwidth: {
                    let this = weak_app.clone();
                    Rc::new(
                        move |limit: crate::infra::settings::TransferBandwidthLimit,
                              cx: &mut App| {
                            let _ = this.update(cx, |app, cx| {
                                app.transfer_bandwidth_limit = limit;
                                app.status_bar
                                    .update(cx, |view, cx| view.set_bandwidth_limit(limit, cx));
                                save_prefs(app, cx);
                                cx.notify();
                            });
                        },
                    )
                },
                on_change_auto_index: {
                    let this = weak_app.clone();
                    Rc::new(
                        move |interval: crate::infra::settings::AutoIndexRefreshInterval,
                              cx: &mut App| {
                            let _ = this.update(cx, |app, cx| {
                                app.auto_index_refresh = interval;
                                app.store.update(cx, |store, cx| {
                                    store.configure_auto_index(interval, cx);
                                });
                                save_prefs(app, cx);
                                cx.notify();
                            });
                        },
                    )
                },
                on_change_thumbnail_budget: {
                    let this = weak_app.clone();
                    Rc::new(move |budget: ThumbnailCacheBudget, cx: &mut App| {
                        // The store applies (and enforces) the tier immediately;
                        // the file write is background-only.
                        let _ = this.update(cx, |app, cx| {
                            app.thumbnails.update(cx, |store, cx| {
                                store.set_budget(budget);
                                cx.notify();
                            });
                            settings::save_thumbnail_cache_budget_async(
                                budget,
                                cx.background_executor(),
                            );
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
                on_change_auto_update_check: {
                    let this = weak_app.clone();
                    let update_service = update_service.clone();
                    Rc::new(move |enabled: bool, cx: &mut App| {
                        let _ = this.update(cx, |app, cx| {
                            app.auto_update_check = enabled;
                            save_prefs(app, cx);
                            cx.notify();
                        });
                        update_service.update(cx, |service, cx| {
                            service.set_auto_check(enabled);
                            cx.notify();
                        });
                    })
                },
            };
            cx.new(|cx| {
                let mut view = SettingsView::new(
                    store.clone(),
                    thumbnails.clone(),
                    update_service.clone(),
                    SettingsInitialPrefs {
                        theme_pref,
                        row_density,
                        motion_pref,
                        typography,
                        startup_page,
                        default_layout,
                        probe_capabilities,
                        capability_timeout_ms,
                        transfer_bandwidth_limit: prefs.transfer_bandwidth_limit,
                        auto_index_refresh: prefs.auto_index_refresh,
                        auto_update_check,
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
        let status_bar = cx.new(|cx| {
            StatusBarView::new(
                store.clone(),
                transfer_pill.clone(),
                prefs.transfer_bandwidth_limit,
                cx,
            )
        });
        let help_sheet = cx.new(|cx| HelpSheet::new(store.clone(), window, cx));

        let store_sub = cx.subscribe_in(
            &store,
            window,
            |this, store, ev: &StoreEvent, window, cx| {
                if let StoreEvent::HealthCheckFinished(summary) = ev {
                    this.show_health_check_summary(summary, cx);
                }
                if let Some((parent, entry)) =
                    store.update(cx, |store, _| store.take_preview_request())
                {
                    this.browse_preview(parent, entry, window, cx);
                }
                if let Some(query) = store.update(cx, |store, _| store.take_search_request()) {
                    this.command_search
                        .update(cx, |search, cx| search.open_with_query(query, window, cx));
                }
                if let Some((raw_name, backend)) =
                    store.update(cx, |store, _| store.take_rename_request())
                {
                    this.add_cloud_view.update(cx, |view, cx| {
                        view.begin_rename_remote(raw_name, backend, window, cx);
                    });
                }
                if let Some((rows, format, save)) =
                    store.update(cx, |store, _| store.take_export_request())
                {
                    this.export_listing(rows, format, save, cx);
                }
                if let Some((rows, format)) =
                    store.update(cx, |store, _| store.take_duplicate_report_request())
                {
                    this.export_duplicate_report(rows, format, cx);
                }
                if let Some(pair) = store.update(cx, |store, _| store.take_file_compare_request()) {
                    // `Command::OpenFileCompare` already switched the store to
                    // `ActiveSheet::FileCompare`; only the pair was missing.
                    this.mount_file_compare(pair, cx);
                }
                store.update(cx, |s, cx| s.auto_open_initial_remote(cx));
                // Closing the palette removes the only focused element; without
                // returning focus to the pane, global shortcuts (⌘K, Space, F2,
                // ⌘T…) stop dispatching until the user clicks somewhere.
                let sheet = store.read(cx).state().active_sheet();
                let pane = store.read(cx).state().active_pane();
                if let Some(pane) = focus_after_sheet_close(this.last_sheet, sheet, pane) {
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
                this.sync_thumbnail_queue(cx);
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

        let activation_sub = cx.observe_window_activation(window, |this, window, cx| {
            this.update_window_focus(window.is_window_active(), cx);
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
        let upload_task = cx.spawn(async move |this, cx| {
            loop {
                upload_rx.notified().await;
                if this.update(cx, |app, cx| app.poll_uploads(cx)).is_err() {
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
        toast_host.update(cx, |t, cx| t.set_motion_pref(motion_pref, cx));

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
            update_service,
            transfer_pill,
            status_bar,
            toast_host,
            command_search,
            help_sheet,
            go_to_path_sheet: None,
            file_compare_sheet: None,
            service,
            downloads,
            uploads,
            upload_approvals: HashMap::new(),
            active_download_dirs,
            download_sheet: None,
            drag_out_cache,
            drag_out_runs: Vec::new(),
            history: TransferHistory::default(),
            stored_history: StoredActivityHistory::default(),
            boot_unix_ms,
            history_generation: 0,
            theme_pref,
            row_density,
            motion_pref,
            typography,
            startup_page,
            default_layout,
            probe_capabilities,
            capability_timeout_ms,
            transfer_bandwidth_limit: prefs.transfer_bandwidth_limit,
            auto_index_refresh: prefs.auto_index_refresh,
            auto_update_check,
            saved_searches: Vec::new(),
            saved_searches_data_dir,
            saved_searches_ready: false,
            saved_searches_busy: false,
            saved_searches_load_failed: false,
            saved_search_notice: None,
            workspaces: Vec::new(),
            workspaces_data_dir,
            workspaces_ready: false,
            workspaces_busy: false,
            workspaces_load_failed: false,
            workspace_notice: None,
            drag: WindowDragHandle::new(),
            elapsed_ticker_running: false,
            focus_reclaim: crate::infra::memory_reclaim::IdleFocusGate::default(),
            focus_reclaim_task: None,
            focus_reclaim_generation: 0,
            split_dragging: false,
            sidebar_resizing: false,
            tab_reorder_shifts: Vec::new(),
            tab_reorder_generation: 0,
            tab_bounds: Vec::new(),
            tab_dragging: None,
            last_bounds: window.bounds(),
            last_persisted_route: initial_route,
            last_persisted_tabs_sig: (0, 1, None, prefs.browse_view_mode),
            last_workspace_view: initial_view,
            thumb_scope: None,
            last_sheet: ActiveSheet::None,
            _subscriptions: vec![
                store_sub,
                appearance_sub,
                activation_sub,
                bounds_sub,
                quit_sub,
            ],
            _async_tasks: vec![transfer_task, download_task, upload_task, catalog_task],
        };
        app.load_saved_searches(cx);
        app.load_workspaces(cx);
        app.store.update(cx, |store, cx| {
            store.configure_auto_index(prefs.auto_index_refresh, cx);
        });
        app.update_service.update(cx, |service, cx| {
            service.auto_check_on_launch(auto_update_check, cx);
        });
        app.update_window_focus(window.is_window_active(), cx);
        app.refresh_history(cx);
        // A fresh window has no focused element; without this, global
        // shortcuts (⌘K first of all) are dropped until the user clicks.
        app.focus_pane(app.store.read(cx).state().active_pane(), window, cx);
        app
    }
}
