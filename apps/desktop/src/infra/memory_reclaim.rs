//! Idle-memory reclaim: the one pass that runs when the app goes Dock-only.
//!
//! Closing the last window keeps the process alive on macOS (document-style),
//! so everything the window had loaded stays resident until the user reopens it:
//! expired directory listings, cached thumbnail files, and SQLite's per
//! connection page cache. Nothing is on screen and the main thread is idle at
//! exactly that moment, which makes it the one safe place to release that memory
//! without touching a background worker or blocking a frame.
//!
//! The pass is deliberately lightweight and silent: it only drops state that is
//! already dead (listings past their TTL, failed thumbnails, thumbnail files
//! outside the directory the window would reopen) and asks SQLite to hand its
//! pages back. Nothing is logged — this is memory hygiene, not an event the user
//! asked for, and the reclaim path must not produce log lines while idle.
//!
//! `main.rs` owns *when* the Dock-only pass runs (the same
//! `on_window_closed` callback that maintains `LIVE_WINDOWS`, guarded so it
//! fires only when the count hits zero). The shell separately uses
//! [`IdleFocusGate`] for the lighter pass that runs once after five continuous
//! minutes without window focus, provided no transfer or catalog scan is
//! active. Both paths leave the session and its current view intact.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use gpui_kit::*;

use crate::shell::OlyvoApp;

/// Continuous unfocused time required before the mild reclaim pass may run.
pub(crate) const UNFOCUSED_RECLAIM_THRESHOLD: Duration = Duration::from_secs(5 * 60);

/// Pure one-shot gate for one continuous window-unfocused period.
///
/// The host supplies timestamps and the authoritative busy flag. A busy check
/// at the threshold defers the pass until a later idle check in the same
/// unfocused period; refocusing clears both the timestamp and the one-shot
/// latch. No wall-clock sleeps or host CPU measurements are needed to test it.
#[derive(Debug, Default)]
pub(crate) struct IdleFocusGate {
    unfocused_since: Option<Instant>,
    reclaimed: bool,
}

impl IdleFocusGate {
    /// Records a native activation change. Returns `true` only when a new
    /// continuous unfocused period starts and therefore needs a timer.
    pub(crate) fn set_focused(&mut self, focused: bool, now: Instant) -> bool {
        if focused {
            self.unfocused_since = None;
            self.reclaimed = false;
            return false;
        }
        if self.unfocused_since.is_some() {
            return false;
        }
        self.unfocused_since = Some(now);
        self.reclaimed = false;
        true
    }

    /// Consumes the one reclaim opportunity when the threshold has been reached
    /// and the host is idle. Repeated calls in the same period return `false`.
    pub(crate) fn try_take_reclaim(&mut self, now: Instant, idle: bool) -> bool {
        if !idle || self.reclaimed {
            return false;
        }
        let due = self.unfocused_since.is_some_and(|since| {
            now.saturating_duration_since(since) >= UNFOCUSED_RECLAIM_THRESHOLD
        });
        if due {
            // Latch before doing any work so re-entrant notifications cannot
            // schedule a second pass in this unfocused period.
            self.reclaimed = true;
        }
        due
    }
}

/// Window roots that may still hold reclaimable state.
///
/// A weak handle keeps this registry from extending the lifetime of a window
/// that is going away; the pass simply skips handles that no longer upgrade.
static IDLE_TARGETS: Mutex<Vec<WeakEntity<OlyvoApp>>> = Mutex::new(Vec::new());
static PREVIEW_TARGETS: Mutex<Vec<WeakEntity<crate::views::sheets::preview_sheet::PreviewSheet>>> =
    Mutex::new(Vec::new());

/// Registers a window root so the Dock-only pass can reach its caches. Called
/// once per window; dead roots from earlier windows are dropped first so the
/// registry stays one entry long in practice.
pub(crate) fn register_window(window: WeakEntity<OlyvoApp>) {
    let mut targets = IDLE_TARGETS
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    targets.retain(|target| target.upgrade().is_some());
    targets.push(window);
}

/// Registers an open preview without keeping its text/image buffers alive.
pub(crate) fn register_preview(
    preview: WeakEntity<crate::views::sheets::preview_sheet::PreviewSheet>,
) {
    let mut targets = PREVIEW_TARGETS
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    targets.retain(|target| target.upgrade().is_some());
    targets.push(preview);
}

/// Runs the reclaim pass on every window root that is still alive.
///
/// Callers must already know the app is idle (last window closed); the pass does
/// no scheduling of its own and never blocks on a worker.
pub(crate) fn reclaim_idle_memory(cx: &mut App) {
    let now = Instant::now();
    // Copy the handles out before updating: an entity update may re-enter app
    // code, and holding the lock across it would deadlock the next registration.
    let targets: Vec<WeakEntity<OlyvoApp>> = {
        let mut targets = IDLE_TARGETS
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        targets.retain(|target| target.upgrade().is_some());
        targets.clone()
    };
    for target in targets {
        // A root released between the two steps has nothing left to free.
        let _ = target.update(cx, |app, cx| app.reclaim_idle_memory(now, cx));
    }
    let previews: Vec<WeakEntity<crate::views::sheets::preview_sheet::PreviewSheet>> = {
        let mut targets = PREVIEW_TARGETS
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        targets.retain(|target| target.upgrade().is_some());
        targets.clone()
    };
    for preview in previews {
        let _ = preview.update(cx, |sheet, cx| sheet.release_for_reclaim(cx));
    }
}

#[cfg(test)]
mod tests {
    // Explicit imports only: the parent's `gpui_kit::*` glob would otherwise
    // shadow the standard `#[test]` attribute with GPUI's test macro.
    use super::{IdleFocusGate, UNFOCUSED_RECLAIM_THRESHOLD};
    use crate::infra::listing_cache::{DirListingCache, MAX_CACHE_ENTRIES};
    use crate::services::thumbnail_service::{ThumbnailState, ThumbnailStore};
    use olyvo_domain::{CloudEntry, CloudPath};
    use std::fs;
    use std::time::{Duration, Instant};

    fn entry(name: &str) -> CloudEntry {
        CloudEntry {
            name: name.to_owned(),
            is_dir: false,
            bytes: Some(42),
            mime_type: None,
            modified_at: None,
        }
    }

    fn cache_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "olyvo-reclaim-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos())
        ));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    /// The pass as `OlyvoApp::reclaim_idle_memory` runs it: expired listings
    /// first, then the thumbnail cache, keeping only the directory the window
    /// would reopen.
    #[test]
    fn idle_pass_empties_expired_listings_and_thumbnail_failures_only() {
        let now = Instant::now();
        let mut listings = DirListingCache::new(MAX_CACHE_ENTRIES, Duration::from_secs(300));
        let stale = CloudPath::parse("drive:stale").expect("path");
        listings.insert(
            stale.clone(),
            vec![entry("old.txt"), entry("older.txt")],
            now - Duration::from_secs(600),
        );

        let thumb_dir = cache_dir();
        let mut thumbnails = ThumbnailStore::with_dir(thumb_dir.clone());
        let active_parent = CloudPath::parse("drive:docs").expect("path");
        let active = CloudPath::parse("drive:docs/keep.jpg").expect("path");
        let active_file = thumb_dir.join("keep.jpg");
        fs::write(&active_file, b"thumb").expect("seed thumbnail");
        thumbnails.seed_for_tests(active.clone(), ThumbnailState::Ready(active_file.clone()));
        let failed = CloudPath::parse("drive:docs/broken.jpg").expect("path");
        thumbnails.seed_for_tests(failed.clone(), ThumbnailState::Failed);
        let elsewhere = CloudPath::parse("drive:photos/drop.jpg").expect("path");
        let elsewhere_file = thumb_dir.join("drop.jpg");
        fs::write(&elsewhere_file, b"thumb").expect("seed thumbnail");
        thumbnails.seed_for_tests(
            elsewhere.clone(),
            ThumbnailState::Ready(elsewhere_file.clone()),
        );

        listings.prune_expired(now);
        thumbnails.clear_inactive(Some(&active_parent));

        assert_eq!(listings.len(), 0, "expired listings must be gone");
        assert_eq!(listings.total_entries(), 0);
        assert!(!listings.contains(&stale));
        assert!(thumbnails.state_for(&failed).is_none());
        assert!(thumbnails.state_for(&elsewhere).is_none());
        assert!(!elsewhere_file.exists(), "the inactive file is deleted");
        // The directory the window would reopen keeps its thumbnail.
        assert!(matches!(
            thumbnails.state_for(&active),
            Some(ThumbnailState::Ready(_))
        ));
        assert!(active_file.exists());
        let _ = fs::remove_dir_all(&thumb_dir);
    }

    #[test]
    fn focus_gate_waits_for_continuous_unfocus_and_fires_once() {
        assert_eq!(UNFOCUSED_RECLAIM_THRESHOLD, Duration::from_secs(300));
        let start = Instant::now();
        let mut gate = IdleFocusGate::default();
        assert!(gate.set_focused(false, start), "a new blur arms one timer");
        assert!(
            !gate.set_focused(false, start + Duration::from_secs(60)),
            "duplicate native events must not restart continuous time"
        );
        assert!(!gate.try_take_reclaim(
            start + UNFOCUSED_RECLAIM_THRESHOLD - Duration::from_nanos(1),
            true,
        ));
        assert!(gate.try_take_reclaim(start + UNFOCUSED_RECLAIM_THRESHOLD, true));
        assert!(!gate.try_take_reclaim(
            start + UNFOCUSED_RECLAIM_THRESHOLD + Duration::from_secs(3600),
            true,
        ));

        let refocus = start + Duration::from_secs(3601);
        gate.set_focused(true, refocus);
        let next_blur = refocus + Duration::from_secs(1);
        assert!(gate.set_focused(false, next_blur));
        assert!(gate.try_take_reclaim(next_blur + UNFOCUSED_RECLAIM_THRESHOLD, true));
    }

    #[test]
    fn focus_gate_defers_busy_threshold_until_the_same_period_is_idle() {
        let start = Instant::now();
        let mut gate = IdleFocusGate::default();
        gate.set_focused(false, start);
        let threshold = start + UNFOCUSED_RECLAIM_THRESHOLD;

        assert!(!gate.try_take_reclaim(threshold, false));
        assert!(
            gate.try_take_reclaim(threshold + Duration::from_secs(1), true),
            "task completion should reclaim without requiring another refocus"
        );
        assert!(!gate.try_take_reclaim(threshold + Duration::from_secs(2), true));
    }

    #[test]
    fn focus_regain_resets_the_timer_and_one_shot_latch() {
        let start = Instant::now();
        let mut gate = IdleFocusGate::default();
        gate.set_focused(false, start);
        gate.set_focused(true, start + Duration::from_secs(240));
        assert!(!gate.try_take_reclaim(start + UNFOCUSED_RECLAIM_THRESHOLD, true));

        let second_blur = start + Duration::from_secs(360);
        assert!(gate.set_focused(false, second_blur));
        assert!(!gate.try_take_reclaim(
            second_blur + UNFOCUSED_RECLAIM_THRESHOLD - Duration::from_secs(1),
            true,
        ));
        assert!(gate.try_take_reclaim(second_blur + UNFOCUSED_RECLAIM_THRESHOLD, true));
    }

    /// The unfocused pass is deliberately milder than Dock-only reclaim: it
    /// preserves the visible directory and every ready/loading thumbnail,
    /// removing only expired listings elsewhere and failed thumbnail records.
    #[test]
    fn unfocused_pass_preserves_view_state_and_drops_only_dead_records() {
        let now = Instant::now();
        let mut listings = DirListingCache::new(MAX_CACHE_ENTRIES, Duration::from_secs(10));
        let current = CloudPath::parse("drive:docs").expect("path");
        let stale = CloudPath::parse("drive:photos").expect("path");
        let fresh = CloudPath::parse("drive:music").expect("path");
        listings.insert(
            current.clone(),
            vec![entry("keep.txt")],
            now - Duration::from_secs(60),
        );
        listings.insert(
            stale.clone(),
            vec![entry("drop.txt")],
            now - Duration::from_secs(60),
        );
        listings.insert(fresh.clone(), vec![entry("warm.txt")], now);

        let thumb_dir = cache_dir();
        let mut thumbnails = ThumbnailStore::with_dir(thumb_dir.clone());
        let ready = CloudPath::parse("drive:docs/keep.jpg").expect("path");
        let ready_file = thumb_dir.join("keep.jpg");
        fs::write(&ready_file, b"thumb").expect("seed thumbnail");
        thumbnails.seed_for_tests(ready.clone(), ThumbnailState::Ready(ready_file.clone()));
        let loading = CloudPath::parse("drive:docs/loading.jpg").expect("path");
        thumbnails.seed_for_tests(loading.clone(), ThumbnailState::Loading);
        let failed = CloudPath::parse("drive:docs/broken.jpg").expect("path");
        thumbnails.seed_for_tests(failed.clone(), ThumbnailState::Failed);

        listings.prune_expired_except(now, Some(&current));
        thumbnails.clear_failures();

        assert!(listings.contains(&current));
        assert!(!listings.contains(&stale));
        assert!(listings.contains(&fresh));
        assert_eq!(listings.total_entries(), 2);
        assert!(thumbnails.state_for(&failed).is_none());
        assert!(matches!(
            thumbnails.state_for(&loading),
            Some(ThumbnailState::Loading)
        ));
        assert_eq!(
            thumbnails.state_for(&ready),
            Some(&ThumbnailState::Ready(ready_file.clone()))
        );
        assert!(
            ready_file.exists(),
            "mild reclaim must not delete thumbnail files"
        );
        let _ = fs::remove_dir_all(&thumb_dir);
    }
}
