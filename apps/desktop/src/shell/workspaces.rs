//! Shell-owned workspace presets. The infrastructure store is only touched on
//! the background executor, and the single writer is an explicit click on
//! “保存当前工作区” — no timer, no autosave, no implicit capture of a session.

use super::*;
use crate::infra::workspaces::{MAX_WORKSPACE_NAME_CHARS, SaveOutcome, WorkspaceStore};
use crate::views::sidebar::WorkspaceIntent;

impl OlyvoApp {
    pub(super) fn load_workspaces(&mut self, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        self.sidebar.update(cx, |view, _| {
            view.set_workspace_handler(Rc::new(move |intent, _window, cx| {
                let this = this.clone();
                cx.defer(move |cx| {
                    let _ = this.update(cx, |app, cx| match intent {
                        WorkspaceIntent::Save => app.request_save_workspace(cx),
                        WorkspaceIntent::Open(id) => app.request_open_workspace(&id, cx),
                        WorkspaceIntent::Delete(id) => app.request_delete_workspace(id, cx),
                    });
                });
            }));
        });

        // Home's "快速继续" bar shares the same shell-owned intents: opening a
        // workspace restores its tabs/layout, opening a smart view reuses the
        // exact saved query in the command palette.
        let home_this = cx.entity().downgrade();
        self.home_view.update(cx, |view, _| {
            view.set_quick_continue_handler(Rc::new(move |intent, _window, cx| {
                let this = home_this.clone();
                cx.defer(move |cx| {
                    let _ = this.update(cx, |app, cx| match intent {
                        QuickContinueIntent::OpenWorkspace(id) => {
                            app.request_open_workspace(&id, cx);
                        }
                        QuickContinueIntent::OpenSavedSearch(query) => {
                            app.open_saved_search_from_quick_continue(query, cx);
                        }
                    });
                });
            }));
        });

        let Some(data_dir) = self.workspaces_data_dir.clone() else {
            self.workspaces_ready = true;
            self.workspaces_load_failed = true;
            self.workspace_notice = Some("无法定位本机数据目录，工作区预设不可用。");
            self.sync_workspace_views(cx);
            return;
        };
        let work = cx.background_spawn(async move { WorkspaceStore::load(&data_dir) });
        cx.spawn(async move |this, cx| {
            let store = work.await;
            let _ = this.update(cx, |app, cx| {
                app.workspaces = store.entries().to_vec();
                app.workspaces_load_failed = store.load_failed;
                app.workspaces_ready = true;
                app.sync_workspace_views(cx);
            });
        })
        .detach();
    }

    fn request_save_workspace(&mut self, cx: &mut Context<Self>) {
        if !self.workspaces_ready {
            self.workspace_notice = Some("工作区预设仍在读取，请稍后重试；当前会话未写入。");
            self.sync_workspace_views(cx);
            return;
        }
        if self.workspaces_busy {
            return;
        }
        let Some(data_dir) = self.workspaces_data_dir.clone() else {
            self.workspace_notice =
                Some("无法定位本机数据目录，当前工作区未写入。请检查存储权限后重试。");
            self.sync_workspace_views(cx);
            return;
        };
        // Only what a restore needs: the layout, each tab's route/folder and
        // which one is active. Selections, filters and search text stay out.
        let (pane_layout, tabs, active_index) = {
            let store = self.store.read(cx);
            let tabs = store
                .tabs()
                .iter()
                .map(|tab| tab.state().tab_snapshot())
                .collect::<Vec<TabSnapshot>>();
            (store.state().pane_layout(), tabs, store.active_tab_index())
        };
        let name = suggested_name(pane_layout, &tabs, active_index);
        self.workspaces_busy = true;
        self.workspace_notice = None;
        self.sync_workspace_views(cx);
        let entries = self.workspaces.clone();
        let work = cx.background_spawn(async move {
            let mut store = WorkspaceStore::with_entries(&data_dir, entries);
            let result = store.add(&name, pane_layout, &tabs, active_index);
            (store.entries().to_vec(), result)
        });
        cx.spawn(async move |this, cx| {
            let (entries, result) = work.await;
            let _ = this.update(cx, |app, cx| app.finish_save_workspace(entries, result, cx));
        })
        .detach();
    }

    fn finish_save_workspace(
        &mut self,
        entries: Vec<crate::infra::workspaces::Workspace>,
        result: std::io::Result<SaveOutcome>,
        cx: &mut Context<Self>,
    ) {
        self.workspaces_busy = false;
        match result {
            Ok(SaveOutcome::Added) => {
                self.workspaces = entries;
                self.workspaces_load_failed = false;
                self.workspace_notice =
                    Some("已把当前标签与布局保存到本机（仅路由与云端目录，不含凭据或搜索词）。");
            }
            Ok(SaveOutcome::Updated) => {
                self.workspaces = entries;
                self.workspaces_load_failed = false;
                self.workspace_notice = Some("同名工作区预设已更新为当前标签与布局。");
            }
            Ok(SaveOutcome::Unchanged) => {
                self.workspaces = entries;
                self.workspaces_load_failed = false;
                self.workspace_notice = Some("当前工作区与该预设一致，未重复写入。");
            }
            Ok(SaveOutcome::Full) => {
                self.workspace_notice =
                    Some("工作区预设最多保存 8 组。请先在侧栏删除一组，再保存当前工作区。");
            }
            Err(error) if error.kind() == std::io::ErrorKind::InvalidInput => {
                self.workspace_notice = Some("工作区名称或标签内容无效，当前工作区未写入。");
            }
            Err(_) => {
                self.workspace_notice =
                    Some("保存未成功，原有工作区预设未改变。请检查本机数据目录权限后重试。");
            }
        }
        self.sync_workspace_views(cx);
    }

    fn request_open_workspace(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(workspace) = self
            .workspaces
            .iter()
            .find(|workspace| workspace.id == id)
            .cloned()
        else {
            self.workspace_notice = Some("该工作区预设已不存在，当前标签未改变。");
            self.sync_workspace_views(cx);
            return;
        };
        self.store.update(cx, |store, cx| {
            store.restore_workspace(
                workspace.pane_layout,
                &workspace.tabs,
                workspace.active_index,
                cx,
            );
        });
        self.workspace_notice = Some("已切换到该工作区预设。");
        self.sync_workspace_views(cx);
    }

    fn request_delete_workspace(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.workspaces_ready || self.workspaces_busy {
            return;
        }
        if !self.workspaces.iter().any(|workspace| workspace.id == id) {
            self.workspace_notice = Some("该工作区预设已不存在，列表未改变。");
            self.sync_workspace_views(cx);
            return;
        }
        let Some(data_dir) = self.workspaces_data_dir.clone() else {
            self.workspace_notice = Some("无法定位本机数据目录，删除未执行；预设列表已保留。");
            self.sync_workspace_views(cx);
            return;
        };
        self.workspaces_busy = true;
        self.workspace_notice = None;
        self.sync_workspace_views(cx);
        let entries = self.workspaces.clone();
        let work = cx.background_spawn(async move {
            let mut store = WorkspaceStore::with_entries(&data_dir, entries);
            let result = store.remove(&id);
            (store.entries().to_vec(), result)
        });
        cx.spawn(async move |this, cx| {
            let (entries, result) = work.await;
            let _ = this.update(cx, |app, cx| {
                app.finish_delete_workspace(entries, result, cx)
            });
        })
        .detach();
    }

    fn finish_delete_workspace(
        &mut self,
        entries: Vec<crate::infra::workspaces::Workspace>,
        result: std::io::Result<bool>,
        cx: &mut Context<Self>,
    ) {
        self.workspaces_busy = false;
        match result {
            Ok(true) => {
                self.workspaces = entries;
                self.workspaces_load_failed = false;
                self.workspace_notice = None;
            }
            Ok(false) => self.workspace_notice = Some("该工作区预设已不存在，列表未改变。"),
            Err(_) => {
                self.workspace_notice =
                    Some("删除未成功，工作区预设列表已保留。请检查本机数据目录权限后重试。")
            }
        }
        self.sync_workspace_views(cx);
    }

    fn sync_workspace_views(&mut self, cx: &mut Context<Self>) {
        let entries = self.workspaces.clone();
        let busy = self.workspaces_busy;
        let load_failed = self.workspaces_load_failed;
        let notice = self.workspace_notice;
        self.home_view.update(cx, |view, cx| {
            view.set_quick_workspaces(entries.clone(), cx);
        });
        self.sidebar.update(cx, |view, cx| {
            view.set_workspaces(entries, busy, load_failed, cx);
            view.set_workspace_notice(notice, cx);
        });
    }
}

/// Label for the sidebar's "保存当前工作区" action: the active tab's folder (or
/// route), the tab count and the layout.
pub(super) fn suggested_name(
    pane_layout: PaneLayout,
    tabs: &[TabSnapshot],
    active_index: usize,
) -> String {
    let active = tabs.get(active_index).or_else(|| tabs.first());
    let mut name = active.map_or_else(|| Route::Browse.label().to_owned(), tab_label);
    if tabs.len() > 1 {
        name.push_str(&format!(" · {} 个标签", tabs.len()));
    }
    if pane_layout == PaneLayout::TwoPane {
        name.push_str(" · 双栏");
    }
    name.chars().take(MAX_WORKSPACE_NAME_CHARS).collect()
}

fn tab_label(snapshot: &TabSnapshot) -> String {
    if snapshot.route != Route::Browse {
        return snapshot.route.label().to_owned();
    }
    let Some(path) = snapshot
        .browse_path
        .as_deref()
        .and_then(|raw| CloudPath::parse(raw).ok())
    else {
        return Route::Browse.label().to_owned();
    };
    path.relative_path()
        .rsplit('/')
        .next()
        .filter(|segment| !segment.is_empty())
        .map_or_else(|| path.remote_name().to_owned(), str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::{suggested_name, tab_label};
    use crate::infra::settings::TabSnapshot;
    use crate::session::{PaneLayout, Route};
    use olyvo_domain::CloudPath;

    fn browse(raw: &str) -> TabSnapshot {
        TabSnapshot::from_browse(&CloudPath::parse(raw).unwrap())
    }

    #[test]
    fn names_describe_the_session_and_stay_bounded() {
        let two = [browse("app/onedrive:合同/2026"), browse("app/s3:logs")];
        assert_eq!(
            suggested_name(PaneLayout::TwoPane, &two, 0),
            "2026 · 2 个标签 · 双栏"
        );
        assert_eq!(
            suggested_name(PaneLayout::Single, &two, 9),
            "2026 · 2 个标签"
        );
        assert_eq!(
            suggested_name(
                PaneLayout::Single,
                &[TabSnapshot::from_route(Route::Transfers)],
                0
            ),
            "传输"
        );
        assert_eq!(
            suggested_name(
                PaneLayout::Single,
                &[TabSnapshot::from_route(Route::Browse)],
                0
            ),
            "浏览"
        );
        let long = vec![browse(&format!("app/onedrive:{}", "很长的名字".repeat(20))); 2];
        assert!(suggested_name(PaneLayout::Single, &long, 0).chars().count() <= 60);
        assert_eq!(tab_label(&browse("app/onedrive:")), "onedrive");
    }
}
