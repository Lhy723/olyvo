use super::SessionStore;
use crate::session::{Connection, Event, RemoteProbeTarget, RemoteQuotaState};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;
use olyvo_rclone::{RcloneClient, RcloneProbe, RcloneStatus};

impl SessionStore {
    pub(super) fn run_probe(&mut self, request: crate::session::ProbeId, cx: &mut Context<Self>) {
        let work = cx.background_spawn(async move { RcloneClient::new().probe() });
        cx.spawn(async move |this, cx| {
            let probe = work.await;
            let _ = this.update(cx, |store, cx| {
                store.finish_probe(request, probe, cx);
            });
        })
        .detach();
    }

    pub(super) fn run_quota_probes(
        &mut self,
        generation: u64,
        targets: Vec<RemoteProbeTarget>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            for chunk in targets.chunks(4) {
                let futures: Vec<_> = chunk
                    .iter()
                    .cloned()
                    .map(|target| {
                        cx.background_spawn(async move {
                            let state = probe_single_quota(&target);
                            (target.raw_name, state)
                        })
                    })
                    .collect();
                for fut in futures {
                    let (raw_name, state) = fut.await;
                    let alive = this.update(cx, |store, cx| {
                        let effects = store.apply_event_global(Event::QuotaFinished {
                            generation,
                            raw_name,
                            state,
                        });
                        store.run_effects(effects, cx);
                        store.changed(cx);
                    });
                    if alive.is_err() {
                        return;
                    }
                }
            }
        })
        .detach();
    }

    pub(super) fn run_reachability_probes(
        &mut self,
        targets: Vec<RemoteProbeTarget>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            for chunk in targets.chunks(4) {
                let futures: Vec<_> = chunk
                    .iter()
                    .cloned()
                    .map(|target| {
                        cx.background_spawn(async move {
                            let (ok, missing_rclone) = probe_single_reachability(&target);
                            (target.raw_name, target.is_app_owned, ok, missing_rclone)
                        })
                    })
                    .collect();
                for fut in futures {
                    let (raw_name, is_app_owned, ok, missing_rclone) = fut.await;
                    let alive = this.update(cx, |store, cx| {
                        let effects = store.apply_event_global(Event::RemoteReachabilityFinished {
                            raw_name,
                            is_app_owned,
                            ok,
                            missing_rclone,
                        });
                        store.run_effects(effects, cx);
                        store.changed(cx);
                    });
                    if alive.is_err() {
                        return;
                    }
                }
            }
        })
        .detach();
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
        // Seed managed remotes as unverified account shells without launching
        // concurrent live probes across all accounts at startup; lazy
        // `auto_open_initial_remote()` lists only the active initial remote.
        for tab in &mut self.tabs {
            for remote in &remotes {
                let _ = tab.state.seed_account_shell(remote);
            }
        }
        let effects = self.apply_event_global(Event::ProbeFinished {
            request,
            connection,
            version: probe.version,
            remotes: probe.remotes,
        });
        self.run_effects(effects, cx);
        self.auto_open_initial_remote(cx);
        // The account list is display data for the index cards; the worker
        // only stores it and never creates a database from it.
        self.update_catalog_accounts();
        self.changed(cx);
    }
}

fn probe_single_quota(target: &RemoteProbeTarget) -> RemoteQuotaState {
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let timeout = std::time::Duration::from_secs(5);
    let client = if target.is_app_owned {
        let Some(dir) = olyvo_journal::default_data_dir() else {
            return RemoteQuotaState::Unavailable;
        };
        let Ok(path) = olyvo_rclone::AppOwnedConfigPath::new(dir) else {
            return RemoteQuotaState::Unavailable;
        };
        RcloneClient::new().with_app_config(path)
    } else {
        RcloneClient::new()
    };

    match client.probe_storage_about(&target.remote_name, timeout, &cancel) {
        Ok(olyvo_rclone::StorageAboutOutcome::Available(quota)) => {
            RemoteQuotaState::Available(quota)
        }
        Ok(olyvo_rclone::StorageAboutOutcome::Unsupported) => RemoteQuotaState::Unsupported,
        Err(_) => RemoteQuotaState::Unavailable,
    }
}

fn probe_single_reachability(target: &RemoteProbeTarget) -> (bool, bool) {
    let Ok(path) = olyvo_domain::CloudPath::root(&target.remote_name) else {
        return (false, false);
    };
    if target.is_app_owned {
        let Some(dir) = olyvo_journal::default_data_dir() else {
            return (false, false);
        };
        let sink = crate::infra::app_owned_config::ConfigSink::new(dir, RcloneClient::new());
        match sink.list_directory(&path.in_app_config()) {
            Ok(_) => (true, false),
            Err(err) => (
                false,
                matches!(
                    err,
                    crate::infra::app_owned_config::ConfigSinkError::RcloneMissing
                ),
            ),
        }
    } else {
        let cancel = std::sync::atomic::AtomicBool::new(false);
        match RcloneClient::new().list_directory_bounded(
            &path,
            std::time::Duration::from_secs(6),
            &cancel,
        ) {
            Ok(_) => (true, false),
            Err(olyvo_rclone::RcloneFailure::NotFound) => (false, true),
            Err(_) => (false, false),
        }
    }
}

/// Fixed status vocabulary for the redacted diagnostics export.
///
/// Only these literals can reach the export; the connection state never carries
/// a provider, path or account string.
pub(crate) fn connection_status_token(connection: &Connection) -> &'static str {
    match connection {
        Connection::Probing => "正在检测 rclone",
        Connection::Ready => "已连接",
        Connection::MissingRclone => "未检测到 rclone",
        Connection::Broken(_) => "rclone 不可用",
        Connection::NoRemotes => "尚未配置云盘",
    }
}

pub(crate) fn connection_label(connection: &Connection, cx: &App) -> (SharedString, Hsla) {
    let theme = cx.theme();
    let color = match connection {
        Connection::Probing | Connection::NoRemotes => theme.warning,
        Connection::Ready => theme.success,
        Connection::MissingRclone | Connection::Broken(_) => theme.danger,
    };
    (
        SharedString::from(connection_status_token(connection)),
        color,
    )
}
