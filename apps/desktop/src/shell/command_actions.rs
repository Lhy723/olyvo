use super::*;
use crate::models::command_actions::CommandAction;
use crate::views::export::rows_from_entries;
use crate::views::format::human_bytes;
use olyvo_domain::ExportFormat;

impl OlyvoApp {
    pub(super) fn execute_command_action(
        &mut self,
        action: CommandAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            CommandAction::ToggleTheme => {
                let preference = if Theme::global(cx).mode.is_dark() {
                    ThemePreference::Light
                } else {
                    ThemePreference::Dark
                };
                self.apply_theme_preference(preference, cx);
            }
            CommandAction::ToggleRowDensity => {
                let density = match self.row_density {
                    RowDensity::Comfortable => RowDensity::Compact,
                    RowDensity::Compact => RowDensity::Comfortable,
                };
                self.apply_row_density(density, cx);
            }
            CommandAction::NewTab => self.dispatch(Command::NewTab, cx),
            CommandAction::ReopenClosedTab => {
                self.dispatch(Command::ReopenClosedTab, cx);
            }
            CommandAction::ComparePanes => {
                let (layout, left, right) = {
                    let state = self.store.read(cx).state();
                    (
                        state.pane_layout(),
                        state.pane(PaneId::Primary).location().cloned(),
                        state.pane(PaneId::Secondary).location().cloned(),
                    )
                };
                if layout != PaneLayout::TwoPane {
                    self.dispatch(Command::SetWorkspaceView(WorkspaceView::Browse), cx);
                    self.dispatch(Command::SetPaneLayout(PaneLayout::TwoPane), cx);
                }
                if left.is_some() && right.is_some() {
                    self.open_folder_diff(window, cx);
                    return;
                }
                self.push_toast_kind(ToastKind::Error, "请先在左右两栏分别打开要对比的目录", cx);
            }
            CommandAction::CompareSelectedFiles => {
                // Same gate as the toolbar button and the sheet itself: one
                // *file* selected in each pane. Focusing the pane first keeps
                // Esc focus return pointing at the listing, not the palette.
                if self.store.read(cx).state().file_compare_pair().is_none() {
                    self.push_toast_kind(
                        ToastKind::Error,
                        "请先在左右两栏各选中一个文件（不能是文件夹）",
                        cx,
                    );
                } else {
                    let pane = self.store.read(cx).state().active_pane();
                    self.focus_pane(pane, window, cx);
                    self.open_file_compare(window, cx);
                    return;
                }
            }
            CommandAction::GoToPath => {
                // The sheet takes focus itself; refocusing the pane afterwards
                // would steal it back from the path input.
                self.open_go_to_path(window, cx);
                return;
            }
            CommandAction::ExportDirectoryCsv => {
                let (parent, rows) = {
                    let state = self.store.read(cx).state();
                    let pane = state.pane(state.active_pane());
                    let rows = pane.location().map_or_else(Vec::new, |parent| {
                        rows_from_entries(
                            parent,
                            (0..pane.rows_count()).filter_map(|index| pane.visible_row(index)),
                        )
                    });
                    (pane.location().cloned(), rows)
                };
                match parent {
                    Some(_) if rows.is_empty() => {
                        self.push_toast_kind(ToastKind::Error, "当前目录没有可导出的项目", cx)
                    }
                    Some(_) => {
                        // Same private `0600` write the toolbar menu uses; the
                        // save panel still asks for the target before anything
                        // is written, and an existing file is never replaced.
                        self.dispatch(
                            Command::ExportListing {
                                rows,
                                format: ExportFormat::Csv,
                                save: true,
                            },
                            cx,
                        );
                    }
                    None => self.push_toast_kind(ToastKind::Error, "请先打开一个云盘目录", cx),
                }
            }
            CommandAction::ClearThumbnailCache => {
                let (removed, freed) = self.thumbnails.update(cx, |store, cx| {
                    let outcome = store.clear_all();
                    cx.notify();
                    outcome
                });
                let text = if removed == 0 {
                    "缩略图缓存已是空的".to_owned()
                } else {
                    format!("已清空 {removed} 张缩略图缓存，释放 {}", human_bytes(freed))
                };
                self.push_toast_kind(ToastKind::Success, &text, cx);
            }
            CommandAction::RecheckAccounts => {
                self.dispatch(Command::HealthCheckAll, cx);
            }
            CommandAction::OpenSettings => self.open_settings(cx),
            CommandAction::OpenAddCloud => {
                self.dispatch(Command::SetWorkspaceView(WorkspaceView::AddCloud), cx);
            }
            CommandAction::ExportDiagnostics => {
                self.settings_view
                    .update(cx, |view, cx| view.export_diagnostics(cx));
            }
            CommandAction::CompactIndex => {
                self.settings_view
                    .update(cx, |view, cx| view.compact_index(cx));
            }
        }

        let pane = self.store.read(cx).state().active_pane();
        self.focus_pane(pane, window, cx);
    }

    pub(super) fn apply_theme_preference(
        &mut self,
        preference: ThemePreference,
        cx: &mut Context<Self>,
    ) {
        self.theme_pref = preference;
        settings::save_theme_pref_async(preference, cx.background_executor());
        match preference {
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
        let prefs = self.settings_initial_prefs();
        self.settings_view
            .update(cx, |view, cx| view.sync_prefs(prefs, cx));
        cx.refresh_windows();
        cx.notify();
    }

    pub(super) fn apply_typography(
        &mut self,
        typography: crate::theme::typography::TypographyPrefs,
        cx: &mut Context<Self>,
    ) {
        self.typography = typography;
        crate::theme::typography::install(cx, typography);
        crate::theme::apply_theme_tuning(cx);
        let settings_prefs = self.settings_initial_prefs();
        self.settings_view
            .update(cx, |view, cx| view.sync_prefs(settings_prefs, cx));
        let prefs = self.snapshot_prefs(cx);
        settings::save_ui_prefs_async(prefs, cx.background_executor());
        cx.refresh_windows();
        cx.notify();
    }

    pub(super) fn open_settings(&mut self, cx: &mut Context<Self>) {
        let prefs = self.settings_initial_prefs();
        self.settings_view.update(cx, |view, cx| {
            view.sync_prefs(prefs, cx);
            view.refresh_storage_stats(cx);
        });
        self.dispatch(Command::SetWorkspaceView(WorkspaceView::Settings), cx);
    }

    fn settings_initial_prefs(&self) -> SettingsInitialPrefs {
        SettingsInitialPrefs {
            theme_pref: self.theme_pref,
            row_density: self.row_density,
            motion_pref: self.motion_pref,
            typography: self.typography,
            startup_page: self.startup_page,
            default_layout: self.default_layout,
            probe_capabilities: self.probe_capabilities,
            capability_timeout_ms: self.capability_timeout_ms,
            transfer_bandwidth_limit: self.transfer_bandwidth_limit,
            auto_index_refresh: self.auto_index_refresh,
            auto_update_check: self.auto_update_check,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::focus_after_sheet_close;
    use crate::session::{ActiveSheet, Command, Route, SessionState};

    #[test]
    fn executing_from_command_search_closes_panel_and_restores_pane_focus() {
        let mut state = SessionState::new(Route::Browse);
        state.apply(Command::OpenSheet(ActiveSheet::CommandSearch));
        let pane = state.active_pane();
        assert_eq!(
            focus_after_sheet_close(ActiveSheet::CommandSearch, state.active_sheet(), pane),
            None
        );

        state.apply(Command::CloseSheet);
        assert_eq!(state.active_sheet(), ActiveSheet::None);
        assert_eq!(
            focus_after_sheet_close(ActiveSheet::CommandSearch, state.active_sheet(), pane),
            Some(pane)
        );
    }
}
