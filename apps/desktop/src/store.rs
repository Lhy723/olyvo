//! GPUI wrapper around the pure session state. It owns the effect runner:
//! every command goes through the reducer, and the resulting probe/listing
//! requests run on the background executor with their request id attached, so
//! a late result for a superseded navigation is dropped by the reducer.
//!
//! The local index lives behind [`CatalogService`]: this store sends index
//! commands, drains service events on the UI timer and applies them as session
//! events. A search is sent only after the 150 ms debounce, and a new query
//! cancels the in-flight [`CancelToken`] before it starts another one.

use crate::catalog_service::{CatalogEvent, CatalogService};
use crate::search_model::{SEARCH_DEBOUNCE, SearchRequestId, group_search_hits};
use crate::session::{Command, Connection, Effect, Event, ListError, Route, SessionState};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;
use olyvo_catalog::CancelToken;
use olyvo_domain::CloudEntry;
use olyvo_rclone::{RcloneClient, RcloneError, RcloneProbe, RcloneStatus};
use std::collections::BTreeMap;

/// Emitted after every state change so views can repaint and the window can
/// persist the current route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StoreEvent {
    Changed,
}

pub(crate) struct SessionStore {
    state: SessionState,
    catalog: CatalogService,
    /// Cancellation tokens for searches that may still be running.
    search_tokens: BTreeMap<u64, CancelToken>,
    /// The one debounce timer alive for the current query generation.
    scheduled_search: Option<SearchRequestId>,
}

impl EventEmitter<StoreEvent> for SessionStore {}

impl SessionStore {
    pub(crate) fn new(initial_route: Route) -> Self {
        Self {
            state: SessionState::new(initial_route),
            catalog: CatalogService::new(olyvo_journal::default_data_dir()),
            search_tokens: BTreeMap::new(),
            scheduled_search: None,
        }
    }

    pub(crate) fn state(&self) -> &SessionState {
        &self.state
    }

    pub(crate) fn dispatch(&mut self, command: Command, cx: &mut Context<Self>) {
        let effects = self.state.apply(command);
        self.run_effects(effects, cx);
        self.schedule_search(cx);
        self.changed(cx);
    }

    /// Drains index-worker events. Called from the UI timer; never blocks.
    pub(crate) fn poll_catalog(&mut self, cx: &mut Context<Self>) {
        let events = self.catalog.poll();
        if events.is_empty() {
            return;
        }
        for catalog_event in events {
            let Some(event) = session_event(catalog_event) else {
                continue;
            };
            let effects = self.state.apply_event(event);
            self.run_effects(effects, cx);
        }
        self.schedule_search(cx);
        self.changed(cx);
    }

    pub(crate) fn set_indexing_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.catalog.set_indexing_enabled(enabled);
        self.changed(cx);
    }

    pub(crate) fn set_account_indexing(
        &mut self,
        remote: String,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        self.catalog.set_account_enabled(remote, enabled);
        self.changed(cx);
    }

    pub(crate) fn start_index_scan(&mut self, cx: &mut Context<Self>) {
        self.catalog.start_scan();
        self.changed(cx);
    }

    pub(crate) fn cancel_index_scan(&mut self, cx: &mut Context<Self>) {
        self.catalog.cancel_scan();
        self.changed(cx);
    }

    pub(crate) fn clear_index(&mut self, cx: &mut Context<Self>) {
        self.catalog.clear_index();
        self.changed(cx);
    }

    fn run_effects(&mut self, effects: Vec<Effect>, cx: &mut Context<Self>) {
        for effect in effects {
            match effect {
                Effect::Probe { request } => {
                    let work = cx.background_spawn(async move { RcloneClient::new().probe() });
                    cx.spawn(async move |this, cx| {
                        let probe = work.await;
                        let _ = this.update(cx, |store, cx| {
                            store.finish_probe(request, probe, cx);
                        });
                    })
                    .detach();
                }
                Effect::List { request, path } => {
                    let work = cx
                        .background_spawn(async move { RcloneClient::new().list_directory(&path) });
                    cx.spawn(async move |this, cx| {
                        let result = work.await;
                        let _ = this.update(cx, |store, cx| {
                            store.finish_listing(request, result, cx);
                        });
                    })
                    .detach();
                }
                Effect::Search { request, query } => {
                    let token = CancelToken::new();
                    self.search_tokens.insert(request.0, token.clone());
                    self.catalog.search(request.0, query, token);
                }
                Effect::CancelSearch { request } => {
                    if let Some(token) = self.search_tokens.remove(&request.0) {
                        token.cancel();
                    }
                }
            }
        }
    }

    /// Starts the one debounce timer for the current query generation. The
    /// reducer drops the request if the query changes before it fires.
    fn schedule_search(&mut self, cx: &mut Context<Self>) {
        let Some(request) = self.state.pending_search() else {
            return;
        };
        if self.scheduled_search == Some(request) {
            return;
        }
        self.scheduled_search = Some(request);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_DEBOUNCE).await;
            let _ = this.update(cx, |store, cx| store.fire_search(request, cx));
        })
        .detach();
    }

    fn fire_search(&mut self, request: SearchRequestId, cx: &mut Context<Self>) {
        if self.scheduled_search == Some(request) {
            self.scheduled_search = None;
        }
        let effects = self.state.apply(Command::BeginSearch { request });
        self.run_effects(effects, cx);
        self.changed(cx);
    }

    fn changed(&self, cx: &mut Context<Self>) {
        cx.notify();
        cx.emit(StoreEvent::Changed);
    }

    fn finish_probe(
        &mut self,
        request: crate::session::ProbeId,
        probe: RcloneProbe,
        cx: &mut Context<Self>,
    ) {
        let connection = match probe.status {
            RcloneStatus::Ready if probe.remotes.is_empty() => Connection::NoRemotes,
            RcloneStatus::Ready => Connection::Ready,
            RcloneStatus::ExecutableMissing => Connection::MissingRclone,
            RcloneStatus::CommandFailed(code) => Connection::Broken(code),
        };
        let remotes = probe.remotes.clone();
        let effects = self.state.apply_event(Event::ProbeFinished {
            request,
            connection,
            version: probe.version,
            remotes: probe.remotes,
        });
        self.run_effects(effects, cx);
        // The account list is display data for the index cards; the worker
        // only stores it and never creates a database from it.
        self.catalog.set_known_remotes(remotes.clone());
        self.catalog.refresh_status(remotes);
        self.changed(cx);
    }

    fn finish_listing(
        &mut self,
        request: crate::session::RequestId,
        result: Result<Vec<CloudEntry>, RcloneError>,
        cx: &mut Context<Self>,
    ) {
        let result = result.map_err(|error| match error {
            RcloneError::NotFound => ListError::NotFound,
            RcloneError::CommandFailed(code) => ListError::CommandFailed(code),
            RcloneError::Io(error) => ListError::Io(error.kind().to_string()),
            RcloneError::InvalidResponse => ListError::InvalidResponse,
        });
        let effects = self
            .state
            .apply_event(Event::ListingFinished { request, result });
        self.run_effects(effects, cx);
        self.changed(cx);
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
        CatalogEvent::IndexCleared => Event::IndexCleared,
        CatalogEvent::Failed { action, failure } => Event::IndexFailure { action, failure },
    })
}

/// Small helper so shell code can show the probe version without importing
/// the whole session module.
pub(crate) fn connection_label(connection: &Connection, cx: &App) -> (SharedString, Hsla) {
    let theme = cx.theme();
    match connection {
        Connection::Probing => (SharedString::from("正在检测 rclone"), theme.warning),
        Connection::Ready => (SharedString::from("已连接"), theme.success),
        Connection::MissingRclone => (SharedString::from("未检测到 rclone"), theme.danger),
        Connection::Broken(_) => (SharedString::from("rclone 不可用"), theme.danger),
        Connection::NoRemotes => (SharedString::from("尚未配置云盘"), theme.warning),
    }
}
