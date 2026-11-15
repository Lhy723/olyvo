//! GPUI wrapper around the pure session state. It owns the effect runner:
//! every command goes through the reducer, and the resulting probe/listing
//! requests run on the background executor with their request id attached, so
//! a late result for a superseded navigation is dropped by the reducer.

use crate::session::{Command, Connection, Effect, Event, ListError, Route, SessionState};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;
use olyvo_domain::CloudEntry;
use olyvo_rclone::{RcloneClient, RcloneError, RcloneProbe, RcloneStatus};

/// Emitted after every state change so views can repaint and the window can
/// persist the current route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StoreEvent {
    Changed,
}

pub(crate) struct SessionStore {
    state: SessionState,
}

impl EventEmitter<StoreEvent> for SessionStore {}

impl SessionStore {
    pub(crate) fn new(initial_route: Route) -> Self {
        Self {
            state: SessionState::new(initial_route),
        }
    }

    pub(crate) fn state(&self) -> &SessionState {
        &self.state
    }

    pub(crate) fn dispatch(&mut self, command: Command, cx: &mut Context<Self>) {
        let effects = self.state.apply(command);
        self.run_effects(effects, cx);
        cx.notify();
        cx.emit(StoreEvent::Changed);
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
            }
        }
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
        let effects = self.state.apply_event(Event::ProbeFinished {
            request,
            connection,
            version: probe.version,
            remotes: probe.remotes,
        });
        self.run_effects(effects, cx);
        cx.notify();
        cx.emit(StoreEvent::Changed);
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
        cx.notify();
        cx.emit(StoreEvent::Changed);
    }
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
