//! Continuous window-unfocus tracking and the mild idle reclaim pass.
//!
//! GPUI delivers native macOS key-window activation changes through
//! `Context::observe_window_activation`. One background timer is armed for each
//! continuous unfocused period; service completion polls re-check the same gate
//! when the threshold arrived while work was still active. The pass never
//! changes session state, row caches, preview buffers or the current route.

use super::*;
use crate::infra::memory_reclaim::UNFOCUSED_RECLAIM_THRESHOLD;

impl OlyvoApp {
    pub(super) fn update_window_focus(&mut self, focused: bool, cx: &mut Context<Self>) {
        let now = Instant::now();
        if focused {
            self.focus_reclaim.set_focused(true, now);
            self.focus_reclaim_generation = self.focus_reclaim_generation.wrapping_add(1);
            self.focus_reclaim_task = None;
            return;
        }
        if !self.focus_reclaim.set_focused(false, now) {
            return;
        }

        self.focus_reclaim_generation = self.focus_reclaim_generation.wrapping_add(1);
        let generation = self.focus_reclaim_generation;
        self.focus_reclaim_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(UNFOCUSED_RECLAIM_THRESHOLD)
                .await;
            let _ = this.update(cx, |app, cx| {
                // A refocus followed by another blur invalidates the old timer.
                // It must not clear or fire the newer period's timer.
                if app.focus_reclaim_generation != generation {
                    return;
                }
                app.focus_reclaim_task = None;
                app.reclaim_unfocused_if_idle(cx);
            });
        }));
    }

    /// Re-checks a due unfocused period after the one-shot timer and after each
    /// transfer/download/catalog service poll. Busy work defers rather than
    /// cancels the opportunity, and the gate latches before any cache mutation.
    pub(super) fn reclaim_unfocused_if_idle(&mut self, cx: &mut Context<Self>) {
        let active_transfers = self
            .service
            .tasks()
            .any(|task| task.is_running() || task.is_queued());
        let active_downloads = self.downloads.tasks().any(|task| task.is_running());
        let scanning = self.store.read(cx).is_index_scanning();
        let idle = reclaim_is_idle(active_transfers, active_downloads, scanning);
        if !self.focus_reclaim.try_take_reclaim(Instant::now(), idle) {
            return;
        }

        // The opportunity is consumed. Cancel a still-pending threshold timer
        // when a service completion got there first.
        self.focus_reclaim_generation = self.focus_reclaim_generation.wrapping_add(1);
        self.focus_reclaim_task = None;
        let current_directory = {
            let state = self.store.read(cx).state();
            state.pane(state.active_pane()).location().cloned()
        };
        self.store.update(cx, |store, _| {
            store.reclaim_unfocused_memory(Instant::now(), current_directory.as_ref());
        });
        self.thumbnails
            .update(cx, |thumbnails, _| thumbnails.clear_failures());
    }
    /// Runs the idle reclaim pass: expired directory listings, the catalog
    /// reader's SQLite page cache, and every cached thumbnail that is neither
    /// in the active directory nor worth retrying.
    ///
    /// `main.rs` calls this from the window-closed callback once `LIVE_WINDOWS`
    /// reaches zero: nothing is on screen, so the only state worth keeping is
    /// what the window would show first when it reopens. Nothing is logged and
    /// nothing is scheduled — the pass only drops state and hands memory back.
    pub(crate) fn reclaim_idle_memory(&mut self, now: std::time::Instant, cx: &mut Context<Self>) {
        let active = self
            .store
            .update(cx, |store, _| store.reclaim_idle_memory(now));
        self.thumbnails
            .update(cx, |thumbs, _| thumbs.clear_inactive(active.as_ref()));
        for list in &self.file_lists {
            list.update(cx, |view, cx| view.release_row_cache(cx));
        }
    }
}

/// Pure activity predicate kept separate from service/GPUI polling.
fn reclaim_is_idle(
    active_or_queued_transfers: bool,
    active_downloads: bool,
    scanning: bool,
) -> bool {
    !active_or_queued_transfers && !active_downloads && !scanning
}

#[cfg(test)]
mod tests {
    use super::reclaim_is_idle;

    #[test]
    fn reclaim_requires_all_transfer_and_scan_work_to_be_idle() {
        assert!(reclaim_is_idle(false, false, false));
        assert!(!reclaim_is_idle(true, false, false));
        assert!(!reclaim_is_idle(false, true, false));
        assert!(!reclaim_is_idle(false, false, true));
        assert!(!reclaim_is_idle(true, true, true));
    }
}
