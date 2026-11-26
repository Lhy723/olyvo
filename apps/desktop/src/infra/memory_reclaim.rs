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
//! `main.rs` owns *when* the pass runs (the same `on_window_closed` callback
//! that maintains `LIVE_WINDOWS`, guarded so it fires only when the count hits
//! zero); this module owns the wiring from the app to the window's caches.

use std::sync::Mutex;
use std::time::Instant;

use gpui_kit::*;

use crate::shell::OlyvoApp;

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
}
