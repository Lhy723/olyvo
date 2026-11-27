//! Optional, default-off idle index refresh. One timer represents the next
//! due account; there is no polling loop and no scan before both opt-ins.

use super::SessionStore;
use crate::infra::settings::AutoIndexRefreshInterval;
use crate::models::index_model::IndexSnapshot;
use gpui_kit::Context;
use olyvo_domain::now_unix_secs_signed;
use std::time::Duration;

const AUTO_INDEX_RETRY_DELAY_SECS: i64 = 5 * 60;

impl SessionStore {
    pub(crate) fn configure_auto_index(
        &mut self,
        interval: AutoIndexRefreshInterval,
        cx: &mut Context<Self>,
    ) {
        self.auto_index_refresh = interval;
        self.auto_index_retry_at = None;
        self.rearm_auto_index(cx);
    }

    pub(crate) fn auto_index_interval(&self) -> AutoIndexRefreshInterval {
        self.auto_index_refresh
    }

    pub(crate) fn set_auto_index_transfer_busy(&mut self, busy: bool, cx: &mut Context<Self>) {
        if self.auto_index_transfer_busy == busy {
            return;
        }
        self.auto_index_transfer_busy = busy;
        if !busy {
            self.rearm_auto_index(cx);
        }
    }

    pub(crate) fn cancel_auto_index(&mut self) {
        self.auto_index_generation = self.auto_index_generation.wrapping_add(1);
        self.auto_index_task = None;
    }

    pub(crate) fn rearm_auto_index(&mut self, cx: &mut Context<Self>) {
        self.cancel_auto_index();
        let Some(interval_secs) = self.auto_index_refresh.seconds() else {
            return;
        };
        if self.auto_index_transfer_busy || self.catalog.is_scanning() {
            return;
        }
        let now = now_unix_secs_signed();
        if let Some(retry_at) = self.auto_index_retry_at
            && retry_at > now
        {
            self.arm_auto_index(retry_at - now, cx);
            return;
        }
        let snapshot = self.state().index_snapshot().clone();
        let (due, next) = auto_index_plan(&snapshot, interval_secs, now);
        if !due.is_empty() {
            // A failed account keeps its old successful completion timestamp.
            // Delay the next gentle attempt instead of retrying in a tight loop.
            self.auto_index_retry_at = Some(now + AUTO_INDEX_RETRY_DELAY_SECS);
            self.catalog.start_scan_for(due);
            self.changed(cx);
            return;
        }
        if let Some(delay) = next {
            self.arm_auto_index(delay, cx);
        }
    }

    fn arm_auto_index(&mut self, delay_secs: i64, cx: &mut Context<Self>) {
        if delay_secs <= 0 {
            self.rearm_auto_index(cx);
            return;
        }
        let generation = self.auto_index_generation;
        self.auto_index_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_secs(delay_secs as u64))
                .await;
            let _ = this.update(cx, |store, cx| {
                store.auto_index_task = None;
                if store.auto_index_generation == generation {
                    store.rearm_auto_index(cx);
                }
            });
        }));
    }
}

/// Returns overdue opted-in accounts and the seconds until the next account is
/// due. Accounts with no successful scan timestamp are left to explicit scans.
pub(super) fn auto_index_plan(
    snapshot: &IndexSnapshot,
    interval_secs: u64,
    now: i64,
) -> (Vec<String>, Option<i64>) {
    if !snapshot.enabled {
        return (Vec::new(), None);
    }
    let mut due = Vec::new();
    let mut next = None;
    for account in snapshot.accounts.iter().filter(|account| account.enabled) {
        let Some(finished_at) = account.last_scan_finished_at else {
            continue;
        };
        let due_at = finished_at.saturating_add(interval_secs as i64);
        if now >= due_at {
            due.push(account.remote.clone());
        } else {
            next = Some(next.map_or(due_at - now, |current: i64| current.min(due_at - now)));
        }
    }
    (due, next)
}

pub(super) fn auto_index_allowed(
    interval: AutoIndexRefreshInterval,
    globally_enabled: bool,
    transfer_busy: bool,
    scanning: bool,
) -> bool {
    interval != AutoIndexRefreshInterval::Off && globally_enabled && !transfer_busy && !scanning
}

#[cfg(test)]
mod tests {
    use super::{auto_index_allowed, auto_index_plan};
    use crate::infra::settings::AutoIndexRefreshInterval;
    use crate::models::index_model::{IndexAccount, IndexSnapshot};
    use olyvo_catalog::AccountStatus;

    fn account(remote: &str, enabled: bool, finished_at: Option<i64>) -> IndexAccount {
        IndexAccount {
            remote: remote.to_owned(),
            enabled,
            status: AccountStatus::Complete,
            entry_count: 10,
            stale: false,
            last_scan_finished_at: finished_at,
            scan_error: None,
        }
    }

    #[test]
    fn default_off_and_disabled_global_index_never_plan_auto_refresh() {
        let snapshot = IndexSnapshot {
            enabled: true,
            accounts: vec![account("due", true, Some(0))],
            ..IndexSnapshot::default()
        };
        assert!(!auto_index_allowed(
            AutoIndexRefreshInterval::Off,
            true,
            false,
            false
        ));
        assert_eq!(auto_index_plan(&snapshot, 21_600, 30_000).0, ["due"]);
        let disabled = IndexSnapshot {
            enabled: false,
            ..snapshot
        };
        assert!(auto_index_plan(&disabled, 21_600, 30_000).0.is_empty());
    }

    #[test]
    fn only_enabled_overdue_accounts_are_due_and_future_accounts_set_one_timer() {
        let snapshot = IndexSnapshot {
            enabled: true,
            accounts: vec![
                account("due", true, Some(0)),
                account("fresh", true, Some(28_000)),
                account("disabled", false, Some(0)),
                account("never", true, None),
            ],
            ..IndexSnapshot::default()
        };
        let (due, next) = auto_index_plan(&snapshot, 21_600, 30_000);
        assert_eq!(due, ["due"]);
        assert_eq!(next, Some(19_600));
    }

    #[test]
    fn active_transfer_or_scan_defers_auto_refresh() {
        assert!(auto_index_allowed(
            AutoIndexRefreshInterval::Every6Hours,
            true,
            false,
            false
        ));
        assert!(!auto_index_allowed(
            AutoIndexRefreshInterval::Every6Hours,
            true,
            true,
            false
        ));
        assert!(!auto_index_allowed(
            AutoIndexRefreshInterval::Every6Hours,
            true,
            false,
            true
        ));
    }
}
