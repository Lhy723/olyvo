use super::*;
use crate::models::command_actions::CommandAction;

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
            startup_page: self.startup_page,
            default_layout: self.default_layout,
            probe_capabilities: self.probe_capabilities,
            capability_timeout_ms: self.capability_timeout_ms,
            transfer_bandwidth_limit: self.transfer_bandwidth_limit,
            auto_index_refresh: self.auto_index_refresh,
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
