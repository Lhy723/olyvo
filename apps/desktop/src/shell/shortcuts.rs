//! Global action handlers (`OlyvoApp::on_action_*`).
//!
//! Key bindings themselves stay registered where they were: on the app in
//! `main.rs` and on the root element in `impl Render for OlyvoApp`. This
//! module owns only what each action does, plus the two candidates the
//! cancel/retry shortcuts scan for.

use super::*;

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

/// `1..=8` select their positional tab when it exists; `9` always selects the
/// last tab. No tab count means no selection.
pub(super) fn tab_index_for_digit(digit: u8, tab_count: usize) -> Option<usize> {
    match digit {
        1..=8 => {
            let index = usize::from(digit - 1);
            (index < tab_count).then_some(index)
        }
        9 => tab_count.checked_sub(1),
        _ => None,
    }
}

impl OlyvoApp {
    // Action handlers
    pub(super) fn on_action_open_selected(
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

    pub(super) fn on_action_navigate_up(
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

    pub(super) fn on_action_navigate_back(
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

    pub(super) fn on_action_navigate_forward(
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

    pub(super) fn on_action_refresh(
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

    pub(super) fn on_action_toggle_inspector(
        &mut self,
        _: &crate::ToggleInspector,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(Command::ToggleInspector, cx);
    }

    pub(super) fn on_action_toggle_sidebar(
        &mut self,
        _: &crate::ToggleSidebar,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(Command::ToggleSidebar, cx);
        let prefs = self.snapshot_prefs(cx);
        settings::save_ui_prefs_async(prefs, cx.background_executor());
    }

    pub(super) fn on_action_new_tab(
        &mut self,
        _: &crate::NewTab,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(Command::NewTab, cx);
    }

    pub(super) fn on_action_close_tab(
        &mut self,
        _: &crate::CloseTab,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active_id = self.store.read(cx).active_tab_id();
        self.dispatch(Command::CloseTab { id: active_id }, cx);
    }

    pub(super) fn on_action_reopen_closed_tab(
        &mut self,
        _: &crate::ReopenClosedTab,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(Command::ReopenClosedTab, cx);
    }

    fn select_tab_digit(&mut self, digit: u8, cx: &mut Context<Self>) {
        let selected = {
            let store = self.store.read(cx);
            let tabs = store.tabs();
            tab_index_for_digit(digit, tabs.len()).map(|index| tabs[index].id())
        };
        let Some(id) = selected else {
            return;
        };
        self.dispatch(Command::SelectTab { id }, cx);
    }

    pub(super) fn on_action_select_tab_1(
        &mut self,
        _: &crate::SelectTab1,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_tab_digit(1, cx);
    }
    pub(super) fn on_action_select_tab_2(
        &mut self,
        _: &crate::SelectTab2,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_tab_digit(2, cx);
    }
    pub(super) fn on_action_select_tab_3(
        &mut self,
        _: &crate::SelectTab3,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_tab_digit(3, cx);
    }
    pub(super) fn on_action_select_tab_4(
        &mut self,
        _: &crate::SelectTab4,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_tab_digit(4, cx);
    }
    pub(super) fn on_action_select_tab_5(
        &mut self,
        _: &crate::SelectTab5,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_tab_digit(5, cx);
    }
    pub(super) fn on_action_select_tab_6(
        &mut self,
        _: &crate::SelectTab6,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_tab_digit(6, cx);
    }
    pub(super) fn on_action_select_tab_7(
        &mut self,
        _: &crate::SelectTab7,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_tab_digit(7, cx);
    }
    pub(super) fn on_action_select_tab_8(
        &mut self,
        _: &crate::SelectTab8,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_tab_digit(8, cx);
    }
    pub(super) fn on_action_select_tab_9(
        &mut self,
        _: &crate::SelectTab9,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_tab_digit(9, cx);
    }

    /// Cmd-Q. GPUI installs no application menu, so the standard macOS quit
    /// shortcut has to be an explicit action; without it the process could
    /// never be quit while a window was focused.
    pub(super) fn on_action_quit(
        &mut self,
        _: &crate::QuitApp,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.quit();
    }

    pub(super) fn on_action_toggle_dock(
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

    pub(super) fn on_action_cancel_transfer(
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

    pub(super) fn on_action_retry_transfer(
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

    pub(super) fn on_action_go_home(
        &mut self,
        _: &crate::GoHome,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(Command::SetWorkspaceView(WorkspaceView::Home), cx);
    }

    pub(super) fn on_action_go_browse(
        &mut self,
        _: &crate::GoBrowse,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(Command::SetWorkspaceView(WorkspaceView::Browse), cx);
    }

    pub(super) fn on_action_go_search(
        &mut self,
        _: &crate::GoSearch,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(Command::OpenSheet(ActiveSheet::CommandSearch), cx);
    }

    pub(super) fn on_action_focus_search(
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

    pub(super) fn on_action_show_help(
        &mut self,
        _: &crate::ShowHelp,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(Command::OpenSheet(ActiveSheet::Help), cx);
    }

    pub(super) fn on_action_go_to_path(
        &mut self,
        _: &crate::GoToPath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_go_to_path(window, cx);
    }

    pub(super) fn on_action_open_settings(
        &mut self,
        _: &crate::OpenSettings,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_settings(cx);
    }

    pub(super) fn on_action_focus_filter(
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

    pub(super) fn on_action_focus_primary(
        &mut self,
        _: &crate::FocusPrimaryPane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch(Command::SetWorkspaceView(WorkspaceView::Browse), cx);
        self.dispatch(Command::SetActivePane(PaneId::Primary), cx);
        self.focus_pane(PaneId::Primary, window, cx);
    }

    pub(super) fn on_action_focus_secondary(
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

    pub(super) fn on_action_select_all(
        &mut self,
        _: &crate::SelectAllRows,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.active_pane(cx);
        self.dispatch(Command::SelectAll { pane }, cx);
    }

    pub(super) fn on_action_preview_selected(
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

    pub(super) fn on_action_rename_selected(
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

    pub(super) fn on_action_copy_selection(
        &mut self,
        _: &crate::CopySelection,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.store.update(cx, |store, cx| {
            let _ = store.copy_active_selection_to_clipboard(cx);
        });
    }

    pub(super) fn on_action_copy_cloud_path(
        &mut self,
        _: &crate::CopyCloudPath,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let copied = {
            let state = self.store.read(cx).state();
            state
                .active()
                .selection_entries_with_path()
                .map(|(parent, entries)| {
                    entries
                        .iter()
                        .filter_map(|entry| parent.join(&entry.name).ok())
                        .map(|path| path.to_string())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        };
        if copied.is_empty() {
            return;
        }
        let count = copied.len();
        cx.write_to_clipboard(ClipboardItem::new_string(copied.join("\n")));
        self.push_toast(
            &if count == 1 {
                "已复制云端路径".to_owned()
            } else {
                format!("已复制 {count} 个云端路径")
            },
            cx,
        );
    }

    /// `⌘⌥1/⌘⌥2/⌘⌥3` sort the active pane. A repeated digit flips the
    /// direction, because `Command::SortBy` routes through `Sort::toggled` — the
    /// same rule the column headers and the toolbar chips use.
    fn sort_active_pane(&mut self, column: SortColumn, cx: &mut Context<Self>) {
        if self.store.read(cx).state().workspace_view() != WorkspaceView::Browse {
            return;
        }
        let pane = self.active_pane(cx);
        self.dispatch(Command::SortBy { pane, column }, cx);
    }

    pub(super) fn on_action_sort_by_name(
        &mut self,
        _: &crate::SortByName,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sort_active_pane(SortColumn::Name, cx);
    }

    pub(super) fn on_action_sort_by_size(
        &mut self,
        _: &crate::SortBySize,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sort_active_pane(SortColumn::Size, cx);
    }

    pub(super) fn on_action_sort_by_modified(
        &mut self,
        _: &crate::SortByModified,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sort_active_pane(SortColumn::Modified, cx);
    }

    pub(super) fn on_action_paste_items(
        &mut self,
        _: &crate::PasteItems,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.active_pane(cx);
        self.paste_clipboard_into_pane(pane, window, cx);
    }

    pub(super) fn on_action_extend_up(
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

    pub(super) fn on_action_select_left(
        &mut self,
        _: &crate::SelectLeft,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.active_pane(cx);
        self.dispatch(
            Command::MoveFocus {
                pane,
                movement: FocusMovement::Left,
                extend: false,
            },
            cx,
        );
    }

    pub(super) fn on_action_select_right(
        &mut self,
        _: &crate::SelectRight,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.active_pane(cx);
        self.dispatch(
            Command::MoveFocus {
                pane,
                movement: FocusMovement::Right,
                extend: false,
            },
            cx,
        );
    }

    pub(super) fn on_action_extend_left(
        &mut self,
        _: &crate::ExtendSelectionLeft,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.active_pane(cx);
        self.dispatch(
            Command::MoveFocus {
                pane,
                movement: FocusMovement::Left,
                extend: true,
            },
            cx,
        );
    }

    pub(super) fn on_action_extend_right(
        &mut self,
        _: &crate::ExtendSelectionRight,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.active_pane(cx);
        self.dispatch(
            Command::MoveFocus {
                pane,
                movement: FocusMovement::Right,
                extend: true,
            },
            cx,
        );
    }

    pub(super) fn on_action_extend_down(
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

    pub(super) fn on_action_extend_first(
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

    pub(super) fn on_action_extend_last(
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

    pub(super) fn on_action_extend_page_up(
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

    pub(super) fn on_action_extend_page_down(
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
