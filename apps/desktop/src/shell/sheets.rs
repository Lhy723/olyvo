//! Modal sheet routing and lifecycle (`OlyvoApp`).
//!
//! `render_sheet_overlay` decides which sheet is on screen; the handlers
//! here open and close the copy / receipt / download / rename / preview
//! sheets and own the transfer-approval bridge they all share.

use super::*;
use gpui_kit::base::transition;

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

impl OlyvoApp {
    pub(super) fn browse_download(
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

    pub(super) fn browse_rename(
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

    /// `⌘⇧G`: jump straight to a typed `remote:path`, prefilled with the active
    /// pane's location. Building the sheet per invocation is what makes the
    /// prefill current; the input takes focus before the first frame renders.
    pub(super) fn open_go_to_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prefill = {
            let state = self.store.read(cx).state();
            state.pane(state.active_pane()).location().cloned()
        };
        let Some(prefill) = prefill else {
            return;
        };
        let store = self.store.clone();
        let sheet = cx.new(|cx| GoToPathSheet::new(store, prefill, window, cx));
        sheet.update(cx, |sheet, cx| sheet.focus_input(window, cx));
        self.go_to_path_sheet = Some(sheet);
        self.dispatch(Command::OpenSheet(ActiveSheet::GoToPath), cx);
    }

    pub(super) fn open_file_compare(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let pair = self.store.read(cx).state().file_compare_pair();
        let Some(pair) = pair else {
            return;
        };
        self.mount_file_compare(pair, cx);
        self.dispatch(Command::OpenSheet(ActiveSheet::FileCompare), cx);
    }

    /// Mounts the compare card for an explicit pair. The duplicate-candidate
    /// route reaches this through `Command::OpenFileCompare`, which already
    /// opened the sheet slot in the store; the pair is the only thing that
    /// route adds to the two-pane selection path.
    pub(super) fn mount_file_compare(&mut self, pair: FileComparePair, cx: &mut Context<Self>) {
        let sheet = build_file_compare_sheet(self.store.clone(), pair, cx);
        self.file_compare_sheet = Some(sheet);
    }

    pub(super) fn open_folder_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (left, right) = {
            let state = self.store.read(cx).state();
            (
                state.pane(PaneId::Primary).location().cloned(),
                state.pane(PaneId::Secondary).location().cloned(),
            )
        };
        let (Some(left), Some(right)) = (left, right) else {
            return;
        };
        let pane = self.store.read(cx).state().active_pane();
        self.focus_pane(pane, window, cx);
        let this = cx.entity().downgrade();
        let journal_available = self.service.journal_available();
        let on_copy: crate::views::folder_diff::FolderDiffCopyHandler =
            Rc::new(move |request, window, cx| {
                let _ = this.update(cx, |app, cx| {
                    app.open_copy_plan(request, journal_available, window, cx);
                });
            });
        crate::views::folder_diff::open_folder_diff_sheet(
            self.store.clone(),
            left,
            right,
            on_copy,
            window,
            cx,
        );
    }

    pub(super) fn browse_preview(
        &mut self,
        parent: CloudPath,
        entry: CloudEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if entry.is_dir {
            return;
        }
        let pane = self.store.read(cx).state().active_pane();
        self.focus_pane(pane, window, cx);
        let this = cx.entity().downgrade();
        let on_download: preview_sheet::PreviewDownloadHandler = {
            let this = this.clone();
            Rc::new(move |dl_parent, dl_entry, window, cx| {
                let _ = this.update(cx, |app, cx| {
                    app.browse_download(dl_parent, dl_entry, window, cx);
                });
            })
        };
        let on_written: preview_sheet::PreviewWrittenHandler = {
            let this = this.clone();
            Rc::new(move |mut_parent, _updated, cx| {
                let _ = this.update(cx, |app, cx| {
                    app.refresh_after_remote_mutation(&mut_parent, cx);
                });
            })
        };
        let on_notice: preview_sheet::PreviewNoticeHandler = {
            let this = this.clone();
            Rc::new(move |text, _window, cx| {
                let _ = this.update(cx, |app, cx| app.push_toast(text, cx));
            })
        };
        preview_sheet::open_preview_sheet(
            parent,
            entry,
            self.thumbnails.clone(),
            preview_sheet::PreviewCallbacks {
                on_download,
                on_written: Some(on_written),
                on_notice,
            },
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
            speed_bps: None,
            cancelling: false,
            elapsed_secs: 0,
            started: Instant::now(),
            audit_error: None,
        };
        let _ = download_sheet::open_download_sheet(snapshot, Rc::new(|_, _| {}), window, cx);
    }

    pub(super) fn show_health_check_summary(
        &mut self,
        summary: &crate::store::probes::HealthCheckSummary,
        cx: &mut Context<Self>,
    ) {
        let text = summary.toast_text();
        let Some(target) = summary.first_reauth() else {
            self.push_toast_kind(crate::views::toast::ToastKind::Success, &text, cx);
            return;
        };
        let remote = target.raw_name.clone();
        let account_id = target.account_id.clone();
        let store = self.store.clone();
        let app = cx.entity().downgrade();
        let handler: ToastActionHandler = Rc::new(move |_, cx| {
            let _ = app.update(cx, |app, cx| {
                store.update(cx, |store, cx| {
                    store.dispatch(Command::SetWorkspaceView(WorkspaceView::AddCloud), cx);
                    if !account_id.is_empty() {
                        store.dispatch(
                            Command::Accounts(
                                crate::models::accounts_model::AccountsCommand::Reauth {
                                    remote: remote.clone(),
                                    account_id: account_id.clone(),
                                },
                            ),
                            cx,
                        );
                    }
                });
                app.add_cloud_view.update(cx, |view, cx| {
                    view.set_tab(crate::views::add_cloud::AddCloudTab::QuickOAuth, cx);
                });
                cx.notify();
            });
        });
        self.push_toast_with_action(&text, "去重新授权", handler, cx);
    }

    fn approve_transfer_handler(&self, cx: &Context<Self>) -> ApproveTransferHandler {
        let this = cx.entity().downgrade();
        Rc::new(
            move |approved: ApprovedTransfer,
                  capabilities: TransferCapabilities,
                  bandwidth_limit: crate::infra::settings::TransferBandwidthLimit,
                  _window: &mut Window,
                  cx: &mut App| {
                let Some(app) = this.upgrade() else {
                    return Err(SharedString::from("窗口正在关闭，未开始复制。"));
                };
                app.update(cx, |app, cx| {
                    let result = app
                        .service
                        .start_with_capabilities_and_bandwidth(
                            approved,
                            RcloneBackend::new(),
                            Some(capabilities),
                            bandwidth_limit,
                        )
                        .map(|_| ())
                        .map_err(|failure| SharedString::from(failure.message()));
                    app.sync_active_counts_and_ticker(cx);
                    cx.notify();
                    result
                })
            },
        )
    }

    pub(super) fn open_copy_to_other_or_picker(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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

    pub(super) fn open_copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    pub(super) fn open_copy_for_entry(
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

    pub(super) fn paste_clipboard_into_pane(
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

    pub(super) fn open_copy_plan(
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

    pub(super) fn retry_task(
        &mut self,
        task: TaskSnapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(request) = retry_request_from_task(&task) else {
            return;
        };
        let journal_available = self.service.journal_available();
        self.open_copy_plan(request, journal_available, window, cx);
    }

    pub(super) fn retry_failed_task(
        &mut self,
        task: TaskSnapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = task.failed_retry_items();
        if items.is_empty() {
            return;
        }
        let journal_available = self.service.journal_available();
        self.open_copy_plan(
            TransferRequest {
                source: task.source.clone(),
                destination: task.destination.clone(),
                items,
            },
            journal_available,
            window,
            cx,
        );
    }

    pub(super) fn open_task_receipt(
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
        let failed_items = task.failed_retry_items();
        let retry_failed = (!failed_items.is_empty()).then(|| {
            let this = cx.entity().downgrade();
            let journal_available = self.service.journal_available();
            let request = TransferRequest {
                source: task.source.clone(),
                destination: task.destination.clone(),
                items: failed_items,
            };
            Rc::new(move |window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |app, cx| {
                    app.open_copy_plan(request.clone(), journal_available, window, cx);
                });
            }) as RetryHandler
        });
        // The receipt export goes through the shell's save-panel + private-write
        // path, so the sheet never touches the filesystem itself.
        let export = {
            let this = cx.entity().downgrade();
            Rc::new(
                move |rows: Vec<olyvo_domain::ReceiptExportRow>,
                      format: olyvo_domain::ExportFormat,
                      cx: &mut App| {
                    let _ = this.update(cx, |app, cx| app.export_receipt(rows, format, cx));
                },
            ) as ReceiptExportHandler
        };
        receipt_sheet::open_receipt_sheet(task, retry, retry_failed, Some(export), window, cx);
    }

    pub(super) fn render_sheet_overlay(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let active_sheet = self.store.read(cx).state().active_sheet();
        let palette = Palette::current(cx);
        let reduce_motion = effective_reduce_motion(self.motion_pref, cx.reduce_motion());
        // Sampled on every frame — including while no sheet is open — so opening
        // interpolates from transparent instead of adopting its target on the
        // first frame that renders the sheet. Under Reduce Motion the policy is
        // zero-length, so this resolves to exactly `1.0` in one frame and no
        // animation callback survives to fade the modal in.
        //
        // Every sheet this overlay can mount shares the one channel: any sheet
        // that is not `None` or the palette (`CommandSearch`) targets `1.0`, so a
        // new sheet cannot open without the entrance. `FolderDiff` cannot ride
        // this wrapper because it opens inside a dialog; it samples the same
        // `overlay_transition` in its own `render`, so the whole app keeps one
        // modal curve and duration.
        let appear = transition(
            "arc-sheet-appear",
            if matches!(active_sheet, ActiveSheet::None | ActiveSheet::CommandSearch) {
                0.0_f32
            } else {
                1.0_f32
            },
            overlay_transition(reduce_motion),
            window,
            cx,
        );
        let content: AnyElement = match active_sheet {
            ActiveSheet::Help => self.help_sheet.clone().into_any_element(),
            ActiveSheet::GoToPath => {
                let sheet = self.go_to_path_sheet.as_ref()?;
                sheet.clone().into_any_element()
            }
            ActiveSheet::FileCompare => {
                let sheet = self.file_compare_sheet.as_ref()?;
                sheet.clone().into_any_element()
            }
            ActiveSheet::None | ActiveSheet::CommandSearch => return None,
        };
        let store_backdrop = self.store.clone();
        let store_esc = self.store.clone();
        let modal_el: AnyElement = div()
            .id("arc-sheet-modal-host")
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .child(content)
            .opacity(appear)
            .mt(px((1.0 - appear) * 10.0))
            .into_any_element();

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
}
