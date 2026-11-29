//! Shell-owned saved-search persistence. The infrastructure store is mutated
//! on the background executor; only bounded snapshots return to GPUI entities.

use super::*;
use crate::infra::saved_searches::{SaveOutcome, SavedSearchStore};
use crate::views::sidebar::SavedSearchIntent;

impl OlyvoApp {
    pub(super) fn load_saved_searches(&mut self, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        self.sidebar.update(cx, |view, _| {
            view.set_saved_search_handler(Rc::new(move |intent, window, cx| {
                if let SavedSearchIntent::Rename { id, title } = intent {
                    let _ = this.update(cx, |app, cx| {
                        app.request_rename_saved_search(id, title, window, cx);
                    });
                    return;
                }
                let this = this.clone();
                cx.defer(move |cx| {
                    let _ = this.update(cx, |app, cx| match intent {
                        SavedSearchIntent::Open(query) => {
                            app.saved_search_notice = None;
                            app.sync_saved_search_views(cx);
                            app.dispatch(Command::OpenSearchWithQuery(query), cx);
                        }
                        SavedSearchIntent::Delete(id) => {
                            app.request_delete_saved_search(id, cx);
                        }
                        SavedSearchIntent::Rename { .. } => {}
                        SavedSearchIntent::MoveUp(id) => {
                            app.request_move_saved_search(id, true, cx);
                        }
                        SavedSearchIntent::MoveDown(id) => {
                            app.request_move_saved_search(id, false, cx);
                        }
                    });
                });
            }));
        });

        let Some(data_dir) = self.saved_searches_data_dir.clone() else {
            self.saved_searches_ready = true;
            self.saved_searches_load_failed = true;
            self.sync_saved_search_views(cx);
            return;
        };
        let work = cx.background_spawn(async move { SavedSearchStore::load(&data_dir) });
        cx.spawn(async move |this, cx| {
            let store = work.await;
            let _ = this.update(cx, |app, cx| {
                app.saved_searches = store.entries().to_vec();
                app.saved_searches_load_failed = store.load_failed;
                app.saved_searches_ready = true;
                app.sync_saved_search_views(cx);
            });
        })
        .detach();
    }

    /// Opens a smart view from the Home "快速继续" bar: same exact-query
    /// dispatch as the sidebar, with the stale notice cleared first.
    pub(super) fn open_saved_search_from_quick_continue(
        &mut self,
        query: String,
        cx: &mut Context<Self>,
    ) {
        self.saved_search_notice = None;
        self.sync_saved_search_views(cx);
        self.dispatch(Command::OpenSearchWithQuery(query), cx);
    }

    pub(super) fn request_save_saved_search(
        &mut self,
        title: String,
        query: String,
        cx: &mut Context<Self>,
    ) {
        if !self.saved_searches_ready {
            self.finish_command_search_save(
                false,
                "智能视图列表仍在读取，请稍后重试；当前查询未写入。",
                cx,
            );
            return;
        }
        if self.saved_searches_busy {
            return;
        }
        let Some(data_dir) = self.saved_searches_data_dir.clone() else {
            self.finish_command_search_save(
                false,
                "无法定位本机数据目录，当前查询未写入。请检查应用存储权限后重试。",
                cx,
            );
            return;
        };
        self.saved_searches_busy = true;
        self.saved_search_notice = None;
        self.sync_saved_search_views(cx);
        let entries = self.saved_searches.clone();
        let work = cx.background_spawn(async move {
            let mut store = SavedSearchStore::with_entries(&data_dir, entries);
            let result = store.add(&title, &query);
            (store.entries().to_vec(), result)
        });
        cx.spawn(async move |this, cx| {
            let (entries, result) = work.await;
            let _ = this.update(cx, |app, cx| {
                app.finish_save_saved_search(entries, result, cx)
            });
        })
        .detach();
    }

    fn finish_command_search_save(
        &mut self,
        success: bool,
        message: &'static str,
        cx: &mut Context<Self>,
    ) {
        self.command_search.update(cx, |view, cx| {
            view.finish_saved_search_save(success, message, cx);
        });
    }

    fn finish_save_saved_search(
        &mut self,
        entries: Vec<crate::infra::saved_searches::SavedSearch>,
        result: std::io::Result<SaveOutcome>,
        cx: &mut Context<Self>,
    ) {
        self.saved_searches_busy = false;
        match result {
            Ok(SaveOutcome::Added) => {
                self.saved_searches = entries;
                self.saved_searches_load_failed = false;
                self.finish_command_search_save(
                    true,
                    "已保存到本机侧栏；普通搜索历史仍仅保留在内存中。",
                    cx,
                );
            }
            Ok(SaveOutcome::Duplicate) => {
                self.saved_searches = entries;
                self.finish_command_search_save(true, "相同查询已有智能视图，未重复写入。", cx);
            }
            Ok(SaveOutcome::Full) => self.finish_command_search_save(
                false,
                "智能视图最多保存 12 项。请先在侧栏删除一项，再保存当前查询；原列表未改变。",
                cx,
            ),
            Err(error) if error.kind() == std::io::ErrorKind::InvalidInput => {
                self.finish_command_search_save(
                    false,
                    "查询或标题过长或包含控制字符，当前查询未写入。请缩短后重试。",
                    cx,
                );
            }
            Err(_) => self.finish_command_search_save(
                false,
                "保存未成功，原有智能视图未改变。请检查本机数据目录权限后重试。",
                cx,
            ),
        }
        self.sync_saved_search_views(cx);
    }

    fn request_rename_saved_search(
        &mut self,
        id: String,
        current_title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.entity().downgrade();
        let on_submit: crate::views::sheets::sidebar_rename_sheet::RenameSubmitHandler =
            Rc::new(move |title, _window, cx| {
                let _ = this.update(cx, |app, cx| {
                    app.rename_saved_search_now(id.clone(), title, cx);
                });
            });
        crate::views::sheets::sidebar_rename_sheet::open_sidebar_rename_sheet(
            "重命名智能视图",
            "名称只会保存在本机；查询条件不会改变",
            &current_title,
            crate::infra::saved_searches::MAX_TITLE_CHARS,
            on_submit,
            window,
            cx,
        );
    }

    fn rename_saved_search_now(&mut self, id: String, title: String, cx: &mut Context<Self>) {
        if !self.saved_searches_ready || self.saved_searches_busy {
            return;
        }
        let Some(data_dir) = self.saved_searches_data_dir.clone() else {
            self.saved_search_notice = Some("无法定位本机数据目录，重命名未执行。");
            self.sync_saved_search_views(cx);
            return;
        };
        self.saved_searches_busy = true;
        self.sync_saved_search_views(cx);
        let entries = self.saved_searches.clone();
        let work = cx.background_spawn(async move {
            let mut store = SavedSearchStore::with_entries(&data_dir, entries);
            let result = store.rename(&id, &title);
            (store.entries().to_vec(), result)
        });
        cx.spawn(async move |this, cx| {
            let (entries, result) = work.await;
            let _ = this.update(cx, |app, cx| {
                app.saved_searches_busy = false;
                match result {
                    Ok(crate::infra::RenameOutcome::Renamed) => {
                        app.saved_searches = entries;
                        app.saved_search_notice = None;
                    }
                    Ok(crate::infra::RenameOutcome::Duplicate) => {
                        app.saved_search_notice = Some("同名智能视图已存在，名称未改变。");
                    }
                    Ok(crate::infra::RenameOutcome::Invalid) => {
                        app.saved_search_notice = Some("名称不合法，重命名未执行。");
                    }
                    Ok(crate::infra::RenameOutcome::NotFound) => {
                        app.saved_search_notice = Some("该智能视图已不存在，列表未改变。");
                    }
                    Err(_) => {
                        app.saved_search_notice = Some("重命名未成功，原列表已保留。");
                    }
                }
                app.sync_saved_search_views(cx);
            });
        })
        .detach();
    }

    fn request_move_saved_search(&mut self, id: String, up: bool, cx: &mut Context<Self>) {
        if !self.saved_searches_ready || self.saved_searches_busy {
            return;
        }
        let Some(data_dir) = self.saved_searches_data_dir.clone() else {
            return;
        };
        self.saved_searches_busy = true;
        let entries = self.saved_searches.clone();
        let work = cx.background_spawn(async move {
            let mut store = SavedSearchStore::with_entries(&data_dir, entries);
            let result = if up {
                store.move_up(&id)
            } else {
                store.move_down(&id)
            };
            (store.entries().to_vec(), result)
        });
        cx.spawn(async move |this, cx| {
            let (entries, result) = work.await;
            let _ = this.update(cx, |app, cx| {
                app.saved_searches_busy = false;
                if result.is_ok() {
                    app.saved_searches = entries;
                }
                app.sync_saved_search_views(cx);
            });
        })
        .detach();
    }

    fn request_delete_saved_search(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.saved_searches_ready || self.saved_searches_busy {
            return;
        }
        if !self.saved_searches.iter().any(|entry| entry.id == id) {
            self.saved_search_notice = Some("该智能视图已不存在，列表未改变。");
            self.sync_saved_search_views(cx);
            return;
        }
        let Some(data_dir) = self.saved_searches_data_dir.clone() else {
            self.saved_search_notice =
                Some("无法定位本机数据目录，删除未执行；列表已保留。请检查存储权限后重试。");
            self.sync_saved_search_views(cx);
            return;
        };
        self.saved_searches_busy = true;
        self.saved_search_notice = None;
        self.sync_saved_search_views(cx);
        let entries = self.saved_searches.clone();
        let work = cx.background_spawn(async move {
            let mut store = SavedSearchStore::with_entries(&data_dir, entries);
            let result = store.remove(&id);
            (store.entries().to_vec(), result)
        });
        cx.spawn(async move |this, cx| {
            let (entries, result) = work.await;
            let _ = this.update(cx, |app, cx| {
                app.finish_delete_saved_search(entries, result, cx)
            });
        })
        .detach();
    }

    fn finish_delete_saved_search(
        &mut self,
        entries: Vec<crate::infra::saved_searches::SavedSearch>,
        result: std::io::Result<bool>,
        cx: &mut Context<Self>,
    ) {
        self.saved_searches_busy = false;
        match result {
            Ok(true) => {
                self.saved_searches = entries;
                self.saved_searches_load_failed = false;
                self.saved_search_notice = None;
            }
            Ok(false) => self.saved_search_notice = Some("该智能视图已不存在，列表未改变。"),
            Err(_) => {
                self.saved_search_notice =
                    Some("删除未成功，智能视图列表已保留。请检查本机数据目录权限后重试。")
            }
        }
        self.sync_saved_search_views(cx);
    }

    fn sync_saved_search_views(&mut self, cx: &mut Context<Self>) {
        let entries = self.saved_searches.clone();
        self.home_view.update(cx, |view, cx| {
            view.set_quick_saved_searches(entries.clone(), cx);
        });
        self.sidebar.update(cx, |view, cx| {
            view.set_saved_searches(
                entries.clone(),
                self.saved_searches_busy,
                self.saved_searches_load_failed,
                cx,
            );
            view.set_saved_search_notice(self.saved_search_notice, cx);
        });
        self.command_search.update(cx, |view, cx| {
            view.set_saved_searches(
                entries,
                self.saved_searches_ready,
                self.saved_searches_busy,
                cx,
            );
        });
    }
}
