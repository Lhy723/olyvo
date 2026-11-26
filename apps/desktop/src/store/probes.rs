use super::SessionStore;
use super::StoreEvent;
use crate::models::accounts_contract::{ManagedQuotaOutcome, ProbeOutcome};
use crate::models::accounts_model::{AccountsCommand, OnboardingFailure};
use crate::session::{
    Command, Connection, Event, RemoteProbeTarget, RemoteQuotaState, RemoteSource, SidebarRemote,
};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;
use olyvo_rclone::{AboutProbeError, RcloneClient, RcloneFailure, RcloneProbe, RcloneStatus};
use std::time::Duration;

pub(crate) const MAX_HEALTH_PROBE_CONCURRENCY: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HealthCheckStatus {
    Healthy,
    NeedsReauth,
    TimedOut,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReauthTarget {
    pub raw_name: String,
    pub account_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct HealthCheckSummary {
    pub healthy: usize,
    pub needs_reauth: usize,
    pub timed_out: usize,
    pub failed: usize,
    pub reauth_targets: Vec<ReauthTarget>,
}

impl HealthCheckSummary {
    fn record(&mut self, status: HealthCheckStatus, reauth: Option<ReauthTarget>) {
        match status {
            HealthCheckStatus::Healthy => self.healthy += 1,
            HealthCheckStatus::NeedsReauth => {
                self.needs_reauth += 1;
                if let Some(target) = reauth {
                    self.reauth_targets.push(target);
                }
            }
            HealthCheckStatus::TimedOut => self.timed_out += 1,
            HealthCheckStatus::Failed => self.failed += 1,
        }
    }

    pub(crate) fn toast_text(&self) -> String {
        let total = self.healthy + self.needs_reauth + self.timed_out + self.failed;
        if total == 0 {
            return "巡检完成：没有已配置云盘".to_owned();
        }
        format!(
            "巡检完成：{} 个正常，{} 个需重新授权，{} 个超时，{} 个失败",
            self.healthy, self.needs_reauth, self.timed_out, self.failed
        )
    }

    pub(crate) fn first_reauth(&self) -> Option<&ReauthTarget> {
        self.reauth_targets.first()
    }
}

#[derive(Clone)]
struct HealthJob {
    target: Option<RemoteProbeTarget>,
    managed_remote: Option<String>,
    account_id: String,
    needs_reauth_hint: bool,
}

struct HealthJobResult {
    status: HealthCheckStatus,
    reachability: Option<(bool, bool)>,
    quota: Option<RemoteQuotaState>,
    account_command: Option<AccountsCommand>,
    reauth: Option<ReauthTarget>,
}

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

    pub(super) fn run_health_check(&mut self, cx: &mut Context<Self>) {
        if self.health_check_running {
            return;
        }
        self.health_check_running = true;
        self.changed(cx);
        let state = self.state();
        let jobs: Vec<HealthJob> = state
            .sidebar_remotes()
            .into_iter()
            .map(|remote| health_job_for_remote(remote, state))
            .collect();
        let generation = state.quota_generation();
        let accounts = self.accounts.clone();
        cx.spawn(async move |this, cx| {
            let mut summary = HealthCheckSummary::default();
            for chunk in jobs.chunks(MAX_HEALTH_PROBE_CONCURRENCY) {
                let futures: Vec<_> = chunk
                    .iter()
                    .cloned()
                    .map(|job| {
                        let accounts = accounts.clone();
                        cx.background_spawn(async move {
                            let result = probe_health_job(job.clone(), accounts);
                            (job, result)
                        })
                    })
                    .collect();
                for future in futures {
                    let (job, result) = future.await;
                    let alive = this.update(cx, |store, cx| {
                        if let Some(command) = result.account_command {
                            let effects = store.apply_command_global(Command::Accounts(command));
                            store.run_effects(effects, cx);
                        }
                        if let Some(target) = &job.target {
                            let (ok, missing_rclone) =
                                result.reachability.unwrap_or((false, false));
                            let effects =
                                store.apply_event_global(Event::RemoteReachabilityFinished {
                                    raw_name: target.raw_name.clone(),
                                    is_app_owned: target.is_app_owned,
                                    ok,
                                    missing_rclone,
                                });
                            store.run_effects(effects, cx);
                        }
                        let raw_name = job
                            .target
                            .as_ref()
                            .map(|target| target.raw_name.clone())
                            .or_else(|| job.managed_remote.clone());
                        if let (Some(raw_name), Some(quota)) = (raw_name, result.quota) {
                            let effects = store.apply_event_global(Event::QuotaFinished {
                                generation,
                                raw_name,
                                state: quota,
                            });
                            store.run_effects(effects, cx);
                        }
                        summary.record(result.status, result.reauth);
                        store.changed(cx);
                    });
                    if alive.is_err() {
                        return;
                    }
                }
            }
            let _ = this.update(cx, |store, cx| {
                store.health_check_running = false;
                cx.emit(StoreEvent::HealthCheckFinished(summary));
                store.changed(cx);
            });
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

fn health_job_for_remote(remote: SidebarRemote, state: &crate::session::SessionState) -> HealthJob {
    if remote.source == RemoteSource::ManagedOAuth {
        let account = state
            .accounts()
            .accounts
            .iter()
            .find(|account| account.remote == remote.raw_name);
        return HealthJob {
            target: None,
            managed_remote: Some(remote.raw_name),
            account_id: account
                .map(|account| account.account_id.clone())
                .unwrap_or_default(),
            needs_reauth_hint: account.is_some_and(|account| account.needs_reauth),
        };
    }
    let remote_name = remote
        .raw_name
        .strip_prefix("app/")
        .unwrap_or(&remote.raw_name)
        .to_owned();
    HealthJob {
        target: Some(RemoteProbeTarget {
            raw_name: remote.raw_name,
            remote_name,
            is_app_owned: remote.is_app_owned,
        }),
        managed_remote: None,
        account_id: String::new(),
        needs_reauth_hint: false,
    }
}

fn probe_health_job(
    job: HealthJob,
    accounts: std::sync::Arc<dyn crate::models::accounts_contract::AccountGateway>,
) -> HealthJobResult {
    if let Some(remote) = job.managed_remote {
        let account_id = job.account_id;
        let outcome = accounts.probe_live(&remote, &account_id);
        let (mut status, command, mut reauth) = match outcome {
            ProbeOutcome::Connected { remote, at_unix } => (
                HealthCheckStatus::Healthy,
                Some(AccountsCommand::ProbeSucceeded { remote, at_unix }),
                None,
            ),
            ProbeOutcome::Failed { remote, failure } => {
                let status = if matches!(failure, OnboardingFailure::ReauthorizationRequired) {
                    HealthCheckStatus::NeedsReauth
                } else {
                    HealthCheckStatus::Failed
                };
                let reauth = (status == HealthCheckStatus::NeedsReauth).then(|| ReauthTarget {
                    raw_name: remote.clone(),
                    account_id: account_id.clone(),
                });
                (
                    status,
                    Some(AccountsCommand::ProbeFailed { remote, failure }),
                    reauth,
                )
            }
        };
        let (quota, quota_status) = managed_quota_state(accounts.probe_quota(&remote, &account_id));
        if status == HealthCheckStatus::Healthy {
            status = quota_status.unwrap_or(status);
        }
        if status == HealthCheckStatus::NeedsReauth && reauth.is_none() {
            reauth = Some(ReauthTarget {
                raw_name: remote,
                account_id,
            });
        }
        return HealthJobResult {
            status,
            reachability: None,
            quota: Some(quota),
            account_command: command,
            reauth,
        };
    }
    let Some(target) = job.target else {
        return HealthJobResult {
            status: HealthCheckStatus::Failed,
            reachability: None,
            quota: None,
            account_command: None,
            reauth: None,
        };
    };
    let reachability = probe_reachability_detailed(&target);
    let (ok, missing_rclone) = match reachability {
        Reachability::Ok => (true, false),
        Reachability::MissingRclone => (false, true),
        Reachability::TimedOut | Reachability::Failed => (false, false),
    };
    let (status, quota) = match reachability {
        Reachability::Ok => {
            let (state, timed_out) = probe_quota_detailed(&target);
            (
                if timed_out {
                    HealthCheckStatus::TimedOut
                } else {
                    HealthCheckStatus::Healthy
                },
                Some(state),
            )
        }
        Reachability::TimedOut => (HealthCheckStatus::TimedOut, None),
        Reachability::Failed if job.needs_reauth_hint => (HealthCheckStatus::NeedsReauth, None),
        Reachability::Failed | Reachability::MissingRclone => (HealthCheckStatus::Failed, None),
    };
    let reauth = (status == HealthCheckStatus::NeedsReauth).then(|| ReauthTarget {
        raw_name: target.raw_name.clone(),
        account_id: String::new(),
    });
    HealthJobResult {
        status,
        reachability: Some((ok, missing_rclone)),
        quota,
        account_command: None,
        reauth,
    }
}

fn managed_quota_state(
    outcome: ManagedQuotaOutcome,
) -> (RemoteQuotaState, Option<HealthCheckStatus>) {
    match outcome {
        ManagedQuotaOutcome::Available(quota) => (
            RemoteQuotaState::Available(olyvo_rclone::StorageQuota {
                used_bytes: quota.used_bytes,
                total_bytes: quota.total_bytes,
                free_bytes: quota.free_bytes,
                other_bytes: quota.other_bytes,
                trashed_bytes: quota.trashed_bytes,
            }),
            None,
        ),
        ManagedQuotaOutcome::Unsupported => (RemoteQuotaState::Unsupported, None),
        ManagedQuotaOutcome::TimedOut => (
            RemoteQuotaState::Unavailable,
            Some(HealthCheckStatus::TimedOut),
        ),
        ManagedQuotaOutcome::Failed(failure) => (
            RemoteQuotaState::Unavailable,
            matches!(failure, OnboardingFailure::ReauthorizationRequired)
                .then_some(HealthCheckStatus::NeedsReauth),
        ),
    }
}

fn client_for_target(target: &RemoteProbeTarget) -> Option<RcloneClient> {
    if target.is_app_owned {
        let dir = olyvo_journal::default_data_dir()?;
        let path = olyvo_rclone::AppOwnedConfigPath::new(dir).ok()?;
        Some(RcloneClient::new().with_app_config(path))
    } else {
        Some(RcloneClient::new())
    }
}

fn probe_quota_detailed(target: &RemoteProbeTarget) -> (RemoteQuotaState, bool) {
    let Some(client) = client_for_target(target) else {
        return (RemoteQuotaState::Unavailable, false);
    };
    let cancel = std::sync::atomic::AtomicBool::new(false);
    match client.probe_storage_about(&target.remote_name, Duration::from_secs(5), &cancel) {
        Ok(olyvo_rclone::StorageAboutOutcome::Available(quota)) => {
            (RemoteQuotaState::Available(quota), false)
        }
        Ok(olyvo_rclone::StorageAboutOutcome::Unsupported) => {
            (RemoteQuotaState::Unsupported, false)
        }
        Err(AboutProbeError::Rclone(RcloneFailure::TimedOut { .. })) => {
            (RemoteQuotaState::Unavailable, true)
        }
        Err(_) => (RemoteQuotaState::Unavailable, false),
    }
}

fn probe_single_quota(target: &RemoteProbeTarget) -> RemoteQuotaState {
    probe_quota_detailed(target).0
}

enum Reachability {
    Ok,
    Failed,
    TimedOut,
    MissingRclone,
}

fn probe_reachability_detailed(target: &RemoteProbeTarget) -> Reachability {
    let Some(client) = client_for_target(target) else {
        return Reachability::Failed;
    };
    let Ok(path) = olyvo_domain::CloudPath::root(&target.remote_name) else {
        return Reachability::Failed;
    };
    let path = if target.is_app_owned {
        path.in_app_config()
    } else {
        path
    };
    let cancel = std::sync::atomic::AtomicBool::new(false);
    match client.list_directory_bounded(&path, Duration::from_secs(6), &cancel) {
        Ok(_) => Reachability::Ok,
        Err(RcloneFailure::NotFound) => Reachability::MissingRclone,
        Err(RcloneFailure::TimedOut { .. }) => Reachability::TimedOut,
        Err(_) => Reachability::Failed,
    }
}

fn probe_single_reachability(target: &RemoteProbeTarget) -> (bool, bool) {
    if target.is_app_owned {
        let Some(dir) = olyvo_journal::default_data_dir() else {
            return (false, false);
        };
        let sink = crate::infra::app_owned_config::ConfigSink::new(dir, RcloneClient::new());
        let Ok(path) = olyvo_domain::CloudPath::root(&target.remote_name) else {
            return (false, false);
        };
        return match sink.list_directory(&path.in_app_config()) {
            Ok(_) => (true, false),
            Err(err) => (
                false,
                matches!(
                    err,
                    crate::infra::app_owned_config::ConfigSinkError::RcloneMissing
                ),
            ),
        };
    }
    match probe_reachability_detailed(target) {
        Reachability::Ok => (true, false),
        Reachability::MissingRclone => (false, true),
        Reachability::Failed | Reachability::TimedOut => (false, false),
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

#[cfg(test)]
mod tests {
    use super::{
        HealthCheckStatus, HealthCheckSummary, MAX_HEALTH_PROBE_CONCURRENCY, ReauthTarget,
        managed_quota_state,
    };
    use crate::models::accounts_contract::{ManagedQuota, ManagedQuotaOutcome};
    use crate::models::accounts_model::OnboardingFailure;
    use crate::session::RemoteQuotaState;

    #[test]
    fn mixed_health_summary_is_counted_without_leaking_remote_or_failure_text() {
        let mut summary = HealthCheckSummary::default();
        summary.record(HealthCheckStatus::Healthy, None);
        summary.record(HealthCheckStatus::Healthy, None);
        summary.record(
            HealthCheckStatus::NeedsReauth,
            Some(ReauthTarget {
                raw_name: "SENTINEL_REMOTE".to_owned(),
                account_id: "SENTINEL_ACCOUNT".to_owned(),
            }),
        );
        summary.record(HealthCheckStatus::TimedOut, None);
        summary.record(HealthCheckStatus::Failed, None);
        let text = summary.toast_text();
        assert!(text.contains("2 个正常"));
        assert!(text.contains("1 个需重新授权"));
        assert!(text.contains("1 个超时"));
        assert!(text.contains("1 个失败"));
        assert!(!text.contains("SENTINEL"));
        assert_eq!(summary.first_reauth().unwrap().raw_name, "SENTINEL_REMOTE");
        assert_eq!(MAX_HEALTH_PROBE_CONCURRENCY, 4);
    }

    #[test]
    fn managed_quota_mapping_keeps_numbers_and_classifies_timeout_or_reauth() {
        let (state, status) = managed_quota_state(ManagedQuotaOutcome::Available(ManagedQuota {
            used_bytes: Some(10),
            total_bytes: Some(100),
            free_bytes: Some(90),
            other_bytes: Some(2),
            trashed_bytes: Some(3),
        }));
        assert_eq!(status, None);
        let RemoteQuotaState::Available(quota) = state else {
            panic!("available quota expected");
        };
        assert_eq!(quota.used_bytes, Some(10));
        assert_eq!(quota.total_bytes, Some(100));
        assert_eq!(quota.other_bytes, Some(2));
        assert_eq!(quota.trashed_bytes, Some(3));
        assert_eq!(
            managed_quota_state(ManagedQuotaOutcome::TimedOut).1,
            Some(HealthCheckStatus::TimedOut)
        );
        assert_eq!(
            managed_quota_state(ManagedQuotaOutcome::Failed(
                OnboardingFailure::ReauthorizationRequired,
            ))
            .1,
            Some(HealthCheckStatus::NeedsReauth)
        );
    }
}
