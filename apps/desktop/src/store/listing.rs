use super::SessionStore;
use crate::models::index_model::{IndexAction, IndexFailure};
use crate::models::search_model::{SearchRequestId, group_search_hits};
use crate::services::catalog::CatalogEvent;
use crate::session::{Command, Event, ListError, RecentRequestId};
use crate::store::StoreEvent;
use gpui_kit::{AppContext as _, Context};
use olyvo_domain::{CloudEntry, now_unix_secs_signed};
use olyvo_rclone::{RcloneClient, RcloneError};

impl SessionStore {
    /// Drains index-worker events. Called from the UI timer; never blocks.
    ///
    /// Several commands emit `Failed` and then a `Snapshot` in that order. A
    /// snapshot must never erase the failure message ("clear failed, data may
    /// still exist"), so failures are buffered and applied after every other
    /// event in this batch.
    pub(crate) fn poll_catalog(&mut self, cx: &mut Context<Self>) {
        let events = self.catalog.poll();
        if events.is_empty() {
            return;
        }
        let mut failures = Vec::new();
        for catalog_event in events {
            if let CatalogEvent::IndexCompacted(report) = catalog_event {
                cx.emit(StoreEvent::CatalogMaintenanceFinished(report));
                continue;
            }
            let Some(event) = session_event(catalog_event) else {
                continue;
            };
            if let Event::IndexFailure { action, failure } = &event {
                failures.push((*action, *failure));
                continue;
            }
            self.release_finished_search(&event);
            self.release_finished_recent(&event);
            let effects = self.apply_event_global(event);
            self.run_effects(effects, cx);
        }
        // Rare edge: two failing index actions in one batch. Their snapshots
        // are already applied above; failures are applied in arrival order, so
        // the last failure wins. A later action re-clears it via
        // `begin_index_action`, and the banner can always be dismissed.
        for (action, failure) in failures {
            let effects = self.apply_event_global(Event::IndexFailure { action, failure });
            self.run_effects(effects, cx);
        }
        self.schedule_search(cx);
        self.rearm_auto_index(cx);
        self.changed(cx);
    }

    pub(crate) fn set_indexing_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.begin_index_action();
        self.catalog.set_indexing_enabled(enabled);
        if !enabled {
            self.cancel_auto_index();
        }
        self.changed(cx);
    }

    pub(crate) fn set_account_indexing(
        &mut self,
        remote: String,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        self.begin_index_action();
        self.catalog.set_account_enabled(remote, enabled);
        self.rearm_auto_index(cx);
        self.changed(cx);
    }

    pub(crate) fn start_index_scan(&mut self, cx: &mut Context<Self>) {
        self.begin_index_action();
        self.catalog.start_scan();
        self.changed(cx);
    }

    pub(crate) fn cancel_index_scan(&mut self, cx: &mut Context<Self>) {
        self.catalog.cancel_scan();
        self.changed(cx);
    }

    pub(crate) fn clear_index(&mut self, cx: &mut Context<Self>) {
        self.begin_index_action();
        self.catalog.clear_index();
        self.changed(cx);
    }

    /// Runs one user-requested orphan cleanup + VACUUM pass in the background.
    /// The configured account snapshot is captured now so a removed account can
    /// never be mistaken for an active one while the command waits in the queue.
    pub(crate) fn compact_index(&mut self, cx: &mut Context<Self>) {
        self.begin_index_action();
        if self.state().scanning().is_some() {
            let _ = self.apply_event_global(Event::IndexFailure {
                action: IndexAction::Compact,
                failure: IndexFailure::ScanRunning,
            });
            self.changed(cx);
            return;
        }
        let active_accounts = self.state().configured_remote_names();
        self.catalog.compact_index(active_accounts);
        self.changed(cx);
    }

    /// A new index action starts from a clean message: a previous failure stays
    /// visible until the user retries or dismisses it, never disappears merely
    /// because a snapshot arrived.
    fn begin_index_action(&mut self) {
        let _ = self.apply_command_global(Command::DismissIndexFailure);
    }

    pub(super) fn run_listing_effect(
        &mut self,
        owner: crate::session::TabId,
        request: crate::session::RequestId,
        path: olyvo_domain::CloudPath,
        scope: crate::session::ConfigScope,
        allow_cache: bool,
        cx: &mut Context<Self>,
    ) {
        if !allow_cache {
            self.listing_cache.invalidate_path(&path);
        } else if let Some(cached) = self.listing_cache.get(&path, std::time::Instant::now())
            && let Some(tab_idx) = self.tab_index_by_id(owner)
        {
            let _ = self.tabs[tab_idx].apply_event(Event::DirectoryPrefilled {
                request,
                entries: cached,
                source: crate::session::PrefillSource::MemoryCache,
            });
        } else if let Some(data_dir) = olyvo_journal::default_data_dir() {
            let catalog_remote = path.remote().to_owned();
            let catalog_dir = path.relative_path().to_owned();
            let prefill_work = cx.background_spawn(async move {
                let items = olyvo_catalog::Catalog::read_directory_snapshot(
                    &data_dir,
                    &catalog_remote,
                    &catalog_dir,
                )
                .ok()
                .flatten()?;
                Some(crate::infra::listing_cache::snapshot_entries_to_cloud_entries(items))
            });
            cx.spawn(async move |this, cx| {
                if let Some(entries) = prefill_work.await {
                    let _ = this.update(cx, |store, cx| {
                        store.finish_listing_prefill(
                            owner,
                            request,
                            entries,
                            crate::session::PrefillSource::CatalogIndex,
                            cx,
                        );
                    });
                }
            })
            .detach();
        }
        let list_path = path.clone();
        let work = cx.background_spawn(async move {
            match scope {
                crate::session::ConfigScope::Default => RcloneClient::new()
                    .list_directory_fast(
                        &list_path,
                        std::time::Duration::from_secs(30),
                        &std::sync::atomic::AtomicBool::new(false),
                    )
                    .map_err(olyvo_rclone::RcloneError::from)
                    .map_err(list_error_from_rclone),
                crate::session::ConfigScope::AppOwned => {
                    let Some(dir) = olyvo_journal::default_data_dir() else {
                        return Err(crate::session::ListError::AppOwnedConfig(
                            "无法确定应用数据目录",
                        ));
                    };
                    let sink =
                        crate::infra::app_owned_config::ConfigSink::new(dir, RcloneClient::new());
                    sink.list_directory_fast(&list_path)
                        .map_err(|error| crate::session::ListError::AppOwnedConfig(error.message()))
                }
            }
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |store, cx| {
                store.finish_listing(owner, request, path, result, cx);
            });
        })
        .detach();
    }

    pub(crate) fn cached_directory(
        &self,
        path: &olyvo_domain::CloudPath,
    ) -> Option<Vec<CloudEntry>> {
        self.listing_cache.peek(path, std::time::Instant::now())
    }

    pub(crate) fn listing_cache_stats(&self) -> (usize, usize) {
        self.listing_cache.stats()
    }

    pub(crate) fn invalidate_listing_cache_path(&mut self, path: &olyvo_domain::CloudPath) {
        self.listing_cache.invalidate_path(path);
    }

    pub(crate) fn invalidate_listing_cache_remote(&mut self, remote_key: &str) {
        self.listing_cache.invalidate_remote(remote_key);
    }

    /// One idle reclaim pass over the state this store owns: listings whose TTL
    /// ran out, and the catalog reader's SQLite page cache.
    ///
    /// Runs when the last window closed and the main thread is idle. Nothing is
    /// logged: this is memory hygiene, not an event the user asked for. Returns
    /// the directory the focused pane was showing, so the caller can keep that
    /// directory's thumbnails and drop the rest.
    pub(crate) fn reclaim_idle_memory(
        &mut self,
        now: std::time::Instant,
    ) -> Option<olyvo_domain::CloudPath> {
        self.listing_cache.prune_expired(now);
        self.catalog.shrink_memory();
        let state = self.state();
        state.pane(state.active_pane()).location().cloned()
    }

    /// Mild reclaim for a continuously unfocused window: release expired
    /// listings except the visible directory, then ask the catalog worker to
    /// shrink its existing read-only connection. No session state is changed.
    pub(crate) fn reclaim_unfocused_memory(
        &mut self,
        now: std::time::Instant,
        preserve: Option<&olyvo_domain::CloudPath>,
    ) {
        self.listing_cache.prune_expired_except(now, preserve);
        self.catalog.shrink_memory();
    }

    fn finish_listing_prefill(
        &mut self,
        owner: crate::session::TabId,
        request: crate::session::RequestId,
        entries: Vec<CloudEntry>,
        source: crate::session::PrefillSource,
        cx: &mut Context<Self>,
    ) {
        let Some(tab_idx) = self.tab_index_by_id(owner) else {
            return;
        };
        let _ = self.apply_event_in_tab(
            tab_idx,
            Event::DirectoryPrefilled {
                request,
                entries,
                source,
            },
        );
        self.changed(cx);
    }

    fn finish_listing(
        &mut self,
        owner: crate::session::TabId,
        request: crate::session::RequestId,
        path: olyvo_domain::CloudPath,
        result: Result<Vec<CloudEntry>, ListError>,
        cx: &mut Context<Self>,
    ) {
        if let Ok(entries) = &result {
            // G5 #2: hand the listing to the index worker before the rows are
            // moved into the cache.
            self.dispatch_browse_upsert(&path, entries);
            self.listing_cache
                .insert(path, entries.clone(), std::time::Instant::now());
        } else {
            self.listing_cache.invalidate_path(&path);
        }
        let Some(tab_idx) = self.tab_index_by_id(owner) else {
            return;
        };
        let effects = self.apply_event_in_tab(tab_idx, Event::ListingFinished { request, result });
        self.update_catalog_accounts();
        self.run_effects(effects, cx);
        self.changed(cx);
    }

    /// G5 #2: keeps the local index fresh for the directory the user is
    /// actually looking at.
    ///
    /// The listing that just painted the pane is handed to the catalog worker
    /// as a dropped command — browsing never waits for SQLite — and only when
    /// both opt-ins are on and no full scan is running for this account. The
    /// worker re-checks the switches against the database before writing, so a
    /// stale snapshot can only cause a skipped write, never an unwanted one.
    fn dispatch_browse_upsert(&self, path: &olyvo_domain::CloudPath, entries: &[CloudEntry]) {
        if !self.state().accepts_browse_upsert(path.remote()) {
            return;
        }
        self.catalog.upsert_directory(
            path.remote().to_owned(),
            path.relative_path().to_owned(),
            entries.to_vec(),
            now_unix_secs_signed(),
        );
    }

    pub(super) fn update_catalog_accounts(&self) {
        let remotes = self.state().configured_remote_names();
        self.catalog.set_known_remotes(remotes.clone());
        self.catalog.refresh_status(remotes);
    }
}

fn list_error_from_rclone(error: RcloneError) -> ListError {
    match error {
        RcloneError::NotFound => ListError::NotFound,
        RcloneError::CommandFailed(code) => ListError::CommandFailed(code),
        RcloneError::Io(error) => ListError::Io(error.kind().to_string()),
        RcloneError::InvalidResponse => ListError::InvalidResponse,
    }
}

fn session_event(event: CatalogEvent) -> Option<Event> {
    Some(match event {
        CatalogEvent::Snapshot(snapshot) => Event::IndexSnapshot(snapshot),
        CatalogEvent::ScanStarted { remote } => Event::ScanStarted { remote },
        CatalogEvent::ScanProgress { entries } => Event::ScanProgress { entries },
        CatalogEvent::ScanFinished { remote, outcome } => Event::ScanFinished { remote, outcome },
        CatalogEvent::SearchFinished { request, result } => Event::SearchFinished {
            request: SearchRequestId(request),
            result: result.map(group_search_hits),
        },
        CatalogEvent::RecentFinished { request, result } => Event::RecentFinished {
            request: RecentRequestId(request),
            result,
        },
        CatalogEvent::IndexCleared => Event::IndexCleared,
        // Consumed by `poll_catalog` as a StoreEvent so Settings can show its Toast.
        CatalogEvent::IndexCompacted(_) => return None,
        CatalogEvent::Failed { action, failure } => Event::IndexFailure { action, failure },
    })
}
