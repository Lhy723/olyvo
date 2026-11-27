//! Bounded, lazy visible-only image thumbnail loader for Grid and Gallery views.
//!
//! Strictly on-demand during active user browsing:
//! - Never invoked by background Catalog indexing (`AGENTS.md` #9).
//! - Enforces a `20 MiB` max source file size limit and max `2` concurrent transfers.
//! - Downsamples every original through the system `sips` on a background thread
//!   (`-Z 512` JPEG `82`) so the cache holds display-sized files, not originals.
//! - Enforces a dual LRU cap: `MAX_CACHED_THUMBNAILS` entries and the
//!   user-selected [`ThumbnailCacheBudget`] of real bytes on disk; shrinking the
//!   budget evicts the oldest entries immediately.
//! - Uses a private `0700` temp directory + `0600` image cache files, cleaned on drop.

use crate::infra::settings::ThumbnailCacheBudget;
use gpui_kit::{AppContext as _, Context, EventEmitter};
use olyvo_domain::{CloudEntry, CloudPath};
use olyvo_rclone::{AppOwnedConfigPath, RcloneClient, RcloneFailure};
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub(crate) const MAX_THUMBNAIL_SOURCE_BYTES: u64 = 20 * 1024 * 1024;
const MAX_CACHED_THUMBNAILS: usize = 96;
const MAX_CONCURRENT_FETCHES: usize = 2;
const THUMB_FETCH_TIMEOUT: Duration = Duration::from_secs(45);
const MAX_THUMB_ATTEMPTS: u8 = 3;

/// System image tool. No new Cargo dependency: `sips` ships with macOS.
const SIPS_BINARY: &str = "/usr/bin/sips";
const SIPS_MAX_EDGE: &str = "512";
const SIPS_JPEG_QUALITY: &str = "82";
const SIPS_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ThumbnailState {
    Loading,
    Ready(PathBuf),
    Failed,
}

#[derive(Debug, Clone)]
struct CachedThumb {
    state: ThumbnailState,
    last_used: u64,
    attempts: u8,
    /// Real bytes of the file behind [`ThumbnailState::Ready`]; `0` otherwise.
    bytes: u64,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum ThumbnailEvent {
    Updated,
}

impl EventEmitter<ThumbnailEvent> for ThumbnailStore {}

pub(crate) struct ThumbnailStore {
    cache_dir: PathBuf,
    entries: HashMap<CloudPath, CachedThumb>,
    queue: VecDeque<CloudPath>,
    in_flight: usize,
    next_seq: u64,
    tick: u64,
    /// User-selected byte ceiling, persisted in `settings.txt`.
    budget: ThumbnailCacheBudget,
    shutdown: Arc<AtomicBool>,
}

impl Drop for ThumbnailStore {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        let _ = fs::remove_dir_all(&self.cache_dir);
    }
}

impl ThumbnailStore {
    /// Production store, honouring the persisted budget from a previous launch.
    pub(crate) fn new(budget: ThumbnailCacheBudget) -> Self {
        let dir = std::env::temp_dir().join(format!("olyvo-thumbs-{}", std::process::id()));
        Self::with_dir_and_budget(dir, budget)
    }

    pub(crate) fn with_dir(cache_dir: PathBuf) -> Self {
        Self::with_dir_and_budget(cache_dir, ThumbnailCacheBudget::default())
    }

    pub(crate) fn with_dir_and_budget(cache_dir: PathBuf, budget: ThumbnailCacheBudget) -> Self {
        let _ = olyvo_journal::ensure_data_dir(&cache_dir);
        Self {
            cache_dir,
            entries: HashMap::new(),
            queue: VecDeque::new(),
            in_flight: 0,
            next_seq: 0,
            tick: 0,
            budget,
            shutdown: Arc::new(AtomicBool::new(false)),
        }
    }

    /// The tier currently in force, as shown in Settings.
    pub(crate) fn budget(&self) -> ThumbnailCacheBudget {
        self.budget
    }

    /// Real byte ceiling implied by [`Self::budget`].
    pub(crate) fn max_cache_bytes(&self) -> u64 {
        self.budget.bytes()
    }

    /// Applies a new budget and enforces it at once, so lowering `64 MiB` to
    /// `32 MiB` evicts the least-recently-used entries in the same call instead
    /// of waiting for the next admission. Loading entries stay: their file does
    /// not exist yet, and their result is re-checked against the new ceiling
    /// when it is admitted.
    pub(crate) fn set_budget(&mut self, budget: ThumbnailCacheBudget) {
        if self.budget == budget {
            return;
        }
        self.budget = budget;
        self.enforce_caps();
    }

    /// Empties the cache: every remembered thumbnail, every queued fetch and
    /// every file behind them.
    ///
    /// The private directory itself is kept and re-narrowed to `0700`, so the
    /// next fetch has a place to land and the permission contract of the cache
    /// directory is unchanged by clearing it. Returns `(removed files, bytes)`
    /// — the same pair [`Self::stats`] reports — so the caller's confirmation
    /// matches what actually occupied the disk. In-flight fetches are left to
    /// finish; their result is deleted because its entry is gone.
    pub(crate) fn clear_all(&mut self) -> (usize, u64) {
        let (removed, freed) = self.stats();
        self.queue.clear();
        for (_, cached) in self.entries.drain() {
            if let ThumbnailState::Ready(local_path) = cached.state {
                let _ = fs::remove_file(local_path);
            }
        }
        let _ = olyvo_journal::ensure_data_dir(&self.cache_dir);
        (removed, freed)
    }

    pub(crate) fn state_for(&self, path: &CloudPath) -> Option<&ThumbnailState> {
        self.entries.get(path).map(|entry| &entry.state)
    }

    pub(crate) fn request_visible(
        &mut self,
        parent: &CloudPath,
        entry: &CloudEntry,
        cx: &mut Context<Self>,
    ) {
        if !is_eligible_for_thumbnail(entry) {
            return;
        }
        let Ok(file_path) = parent.join(&entry.name) else {
            return;
        };
        if let Some(existing) = self.entries.get_mut(&file_path) {
            self.tick = self.tick.saturating_add(1);
            existing.last_used = self.tick;
            if let ThumbnailState::Ready(local) = &existing.state
                && !local.is_file()
            {
                existing.state = ThumbnailState::Loading;
                existing.attempts = 0;
                existing.bytes = 0;
                self.queue.push_back(file_path);
                self.pump_queue(cx);
            }
            return;
        }
        self.tick = self.tick.saturating_add(1);
        self.entries.insert(
            file_path.clone(),
            CachedThumb {
                state: ThumbnailState::Loading,
                last_used: self.tick,
                attempts: 0,
                bytes: 0,
            },
        );
        self.enforce_caps();
        self.queue.push_back(file_path);
        self.pump_queue(cx);
    }

    pub(crate) fn retry_failed(
        &mut self,
        parent: &CloudPath,
        entry: &CloudEntry,
        cx: &mut Context<Self>,
    ) {
        if !is_eligible_for_thumbnail(entry) {
            return;
        }
        let Ok(file_path) = parent.join(&entry.name) else {
            return;
        };
        let should_retry = self
            .entries
            .get(&file_path)
            .is_none_or(|cached| matches!(cached.state, ThumbnailState::Failed));
        if !should_retry {
            return;
        }
        self.tick = self.tick.saturating_add(1);
        self.entries.insert(
            file_path.clone(),
            CachedThumb {
                state: ThumbnailState::Loading,
                last_used: self.tick,
                attempts: 0,
                bytes: 0,
            },
        );
        self.enforce_caps();
        self.queue.push_back(file_path);
        self.pump_queue(cx);
        cx.notify();
    }

    pub(crate) fn clear_failures(&mut self) {
        self.entries
            .retain(|_, v| !matches!(v.state, ThumbnailState::Failed));
    }

    /// Drops every failed entry and every cached file that does not belong to
    /// `active_parent`, deleting the files behind the ready ones.
    ///
    /// Used by the idle reclaim pass when the app goes Dock-only: no grid or
    /// gallery is on screen, so a failure would not be shown again this session
    /// and an image outside the directory the window would reopen is dead
    /// weight. `active_parent` is `None` when no pane has a directory, which
    /// drops every cached file. Queued and in-flight fetches are left alone —
    /// they are bounded by the LRU caps, and a fetch whose entry is dropped here
    /// deletes its own file when it finishes.
    pub(crate) fn clear_inactive(&mut self, active_parent: Option<&CloudPath>) {
        let doomed: Vec<CloudPath> = self
            .entries
            .iter()
            .filter(|(file_path, entry)| {
                matches!(entry.state, ThumbnailState::Failed)
                    || !active_parent.is_some_and(|parent| &file_path.parent() == parent)
            })
            .map(|(file_path, _)| file_path.clone())
            .collect();
        for file_path in doomed {
            if let Some(removed) = self.entries.remove(&file_path)
                && let ThumbnailState::Ready(local) = removed.state
            {
                let _ = fs::remove_file(local);
            }
        }
    }

    /// Seeds one cache slot. Test-only: every production path fills the cache
    /// from a real fetch, which needs a GPUI context and an rclone child.
    #[cfg(test)]
    pub(crate) fn seed_for_tests(&mut self, file_path: CloudPath, state: ThumbnailState) {
        self.tick = self.tick.saturating_add(1);
        self.entries.insert(
            file_path,
            CachedThumb {
                state,
                last_used: self.tick,
                attempts: 1,
                bytes: 0,
            },
        );
    }

    /// `(thumbnails really on disk, their real bytes)`.
    ///
    /// Loading placeholders and failures own no file, so they are left out: the
    /// number Settings prints and the diagnostic export ships is what actually
    /// occupies the cache, and it always matches the byte count beside it.
    pub(crate) fn stats(&self) -> (usize, u64) {
        let ready = self
            .entries
            .values()
            .filter(|entry| matches!(entry.state, ThumbnailState::Ready(_)))
            .count();
        (ready, self.total_bytes())
    }

    #[cfg(test)]
    pub(crate) fn cached_len(&self) -> usize {
        self.entries.len()
    }

    /// Drops queued-but-not-started fetches whose parent is not `active_parent`.
    ///
    /// Called when the active pane changes directory and when the browse view
    /// leaves Grid/Gallery (`None` then clears the queue). In-flight fetches are
    /// left alone: killing them mid-transfer buys nothing and their results are
    /// still bounded by the LRU caps. Dropped entries are removed from the cache
    /// map so a later visit re-requests them instead of showing a spinner that
    /// can never resolve.
    pub(crate) fn cancel_outside(&mut self, active_parent: Option<&CloudPath>) {
        if self.queue.is_empty() {
            return;
        }
        let mut kept = VecDeque::with_capacity(self.queue.len());
        while let Some(path) = self.queue.pop_front() {
            let keep = active_parent.is_some_and(|parent| &path.parent() == parent);
            if keep {
                kept.push_back(path);
            } else {
                self.entries.remove(&path);
            }
        }
        self.queue = kept;
    }

    fn pump_queue(&mut self, cx: &mut Context<Self>) {
        while self.in_flight < MAX_CONCURRENT_FETCHES {
            let Some(path) = self.queue.pop_front() else {
                break;
            };
            self.in_flight += 1;
            self.next_seq = self.next_seq.saturating_add(1);
            let seq = self.next_seq;
            let ext = path
                .relative_path()
                .rsplit_once('.')
                .map(|(_, e)| e.to_ascii_lowercase())
                .filter(|e| e.chars().all(|c| c.is_ascii_alphanumeric()))
                .unwrap_or_else(|| "img".to_owned());
            // The download lands in `source_*`; a successful `sips` pass replaces
            // it with the small `thumb_*.jpg`. When `sips` fails the original
            // keeps its own extension so the UI can still decode it.
            let original = self.cache_dir.join(format!("source_{seq}.{ext}"));
            let thumbnail = self.cache_dir.join(format!("thumb_{seq}.jpg"));
            let cache_dir = self.cache_dir.clone();
            let cancel = Arc::clone(&self.shutdown);
            let fetch_path = path.clone();

            let work = cx.background_spawn(async move {
                fetch_single_thumbnail(&fetch_path, &cache_dir, &original, &thumbnail, &cancel)
            });
            cx.spawn(async move |this, cx| {
                let outcome = work.await;
                let _ = this.update(cx, |store, cx| {
                    store.finish_fetch(path, outcome, cx);
                });
            })
            .detach();
        }
    }

    fn finish_fetch(
        &mut self,
        path: CloudPath,
        outcome: Option<(PathBuf, u64)>,
        cx: &mut Context<Self>,
    ) {
        self.in_flight = self.in_flight.saturating_sub(1);
        self.tick = self.tick.saturating_add(1);

        // A result whose entry disappeared while the fetch ran must not leave a
        // file behind in the cache directory.
        let resolved = match outcome {
            Some((local, bytes)) if self.entries.contains_key(&path) => Some((local, bytes)),
            Some((local, _)) => {
                let _ = fs::remove_file(local);
                None
            }
            None => None,
        };

        let mut requeue = false;
        if let Some(entry) = self.entries.get_mut(&path) {
            entry.attempts = entry.attempts.saturating_add(1);
            entry.last_used = self.tick;
            if resolved.is_none() {
                if entry.attempts < MAX_THUMB_ATTEMPTS {
                    entry.state = ThumbnailState::Loading;
                    requeue = true;
                } else {
                    entry.state = ThumbnailState::Failed;
                    entry.bytes = 0;
                }
            }
        }
        if let Some((local_path, bytes)) = resolved {
            self.admit_ready(&path, local_path, bytes);
        }
        if requeue {
            self.queue.push_back(path);
        }
        self.pump_queue(cx);
        cx.emit(ThumbnailEvent::Updated);
        cx.notify();
    }

    /// Records a resolved thumbnail and re-applies both caps.
    ///
    /// A single file larger than the whole byte budget is rejected outright: it
    /// is marked unavailable and evicted from disk, because admitting it would
    /// wipe every other thumbnail and still leave no room for a second one.
    fn admit_ready(&mut self, path: &CloudPath, local_path: PathBuf, bytes: u64) {
        self.tick = self.tick.saturating_add(1);
        if bytes > self.max_cache_bytes() {
            let _ = fs::remove_file(&local_path);
            self.entries.insert(
                path.clone(),
                CachedThumb {
                    state: ThumbnailState::Failed,
                    last_used: self.tick,
                    attempts: MAX_THUMB_ATTEMPTS,
                    bytes: 0,
                },
            );
            // The rejected entry costs no bytes, so only the count cap can be
            // affected and the rest of the cache stays exactly as it was.
            if self.entries.len() > MAX_CACHED_THUMBNAILS {
                self.enforce_caps();
            }
            return;
        }
        let previous = self.entries.insert(
            path.clone(),
            CachedThumb {
                state: ThumbnailState::Ready(local_path.clone()),
                last_used: self.tick,
                attempts: 1,
                bytes,
            },
        );
        if let Some(CachedThumb {
            state: ThumbnailState::Ready(stale),
            ..
        }) = previous
            && stale != local_path
        {
            let _ = fs::remove_file(stale);
        }
        self.enforce_caps();
    }

    fn total_bytes(&self) -> u64 {
        self.entries.values().map(|entry| entry.bytes).sum()
    }

    /// Evicts least-recently-used entries until both caps hold. Loading entries
    /// are never evicted: their file is not written yet.
    fn enforce_caps(&mut self) {
        loop {
            let over_count = self.entries.len() > MAX_CACHED_THUMBNAILS;
            let over_bytes = self.total_bytes() > self.max_cache_bytes();
            if !over_count && !over_bytes {
                return;
            }
            let oldest = self
                .entries
                .iter()
                .filter(|(_, v)| !matches!(v.state, ThumbnailState::Loading))
                .min_by_key(|(_, v)| v.last_used)
                .map(|(k, _)| k.clone());
            let Some(key) = oldest else {
                return;
            };
            if let Some(removed) = self.entries.remove(&key)
                && let ThumbnailState::Ready(local_path) = removed.state
            {
                let _ = fs::remove_file(local_path);
            }
        }
    }
}

pub(crate) fn is_eligible_for_thumbnail(entry: &CloudEntry) -> bool {
    if entry.is_dir {
        return false;
    }
    if entry.bytes.is_some_and(|b| b > MAX_THUMBNAIL_SOURCE_BYTES) {
        return false;
    }
    crate::views::format::is_thumbnail_image_name(&entry.name)
}

/// Byte count of an existing non-empty regular file, narrowed to `0600`.
///
/// Returns `None` for a missing, empty or unreadable path. Never builds an error
/// string: the caller only needs the yes/no answer and remote paths must not
/// reach logs.
fn private_file_len(path: &Path) -> Option<u64> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 {
        return None;
    }
    olyvo_journal::ensure_private_file_mode(path).ok()?;
    Some(meta.len())
}

fn remove_partial(original: &Path, thumbnail: &Path) {
    let _ = fs::remove_file(original);
    let _ = fs::remove_file(thumbnail);
}

fn fetch_single_thumbnail(
    path: &CloudPath,
    cache_dir: &Path,
    original: &Path,
    thumbnail: &Path,
    shutdown: &AtomicBool,
) -> Option<(PathBuf, u64)> {
    if shutdown.load(Ordering::Relaxed) {
        return None;
    }
    olyvo_journal::ensure_data_dir(cache_dir).ok()?;
    let client = if path.is_app_owned() {
        let data_dir = olyvo_journal::default_data_dir()?;
        let owned = AppOwnedConfigPath::new(data_dir).ok()?;
        RcloneClient::new().with_app_config(owned)
    } else {
        RcloneClient::new()
    };

    let mut child = match client.start_download(path, original) {
        Ok(child) => child,
        Err(_) => {
            remove_partial(original, thumbnail);
            return None;
        }
    };
    let deadline = Instant::now() + THUMB_FETCH_TIMEOUT;
    loop {
        if shutdown.load(Ordering::Relaxed) || Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            remove_partial(original, thumbnail);
            return None;
        }
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) | Err(_) => {
                remove_partial(original, thumbnail);
                return None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(40)),
        }
    }

    if private_file_len(original).is_none() {
        remove_partial(original, thumbnail);
        return None;
    }
    downsample_or_keep_original(original, thumbnail)
}

/// Turns the downloaded original into the smallest thing that can still be
/// displayed: the `sips` JPEG when the tool succeeds, the untouched original
/// otherwise. Either way exactly one file survives and its real byte count is
/// returned so the store can police its budget.
fn downsample_or_keep_original(original: &Path, thumbnail: &Path) -> Option<(PathBuf, u64)> {
    let original_bytes = private_file_len(original)?;
    if let Some(bytes) = run_sips_downsample(original, thumbnail) {
        let _ = fs::remove_file(original);
        return Some((thumbnail.to_path_buf(), bytes));
    }
    // `sips` failed (unsupported type, non-zero exit, missing binary): keep the
    // original so the tile can still show something, and leave no temp behind.
    let _ = fs::remove_file(thumbnail);
    Some((original.to_path_buf(), original_bytes))
}

/// Runs the system `sips` on the caller's background thread.
///
/// Returns the produced byte count only when `sips` exits `0` and the output is
/// a non-empty `0600` regular file. Stdio is muted, so neither the remote name
/// nor the local temp path can appear in a log or an error string.
fn run_sips_downsample(original: &Path, thumbnail: &Path) -> Option<u64> {
    let mut child = Command::new(SIPS_BINARY)
        .arg("-Z")
        .arg(SIPS_MAX_EDGE)
        .arg("--setProperty")
        .arg("format")
        .arg("jpeg")
        .arg("--setProperty")
        .arg("formatOptions")
        .arg(SIPS_JPEG_QUALITY)
        .arg(original)
        .arg("--out")
        .arg(thumbnail)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;

    let deadline = Instant::now() + SIPS_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) | Err(_) => {
                let _ = fs::remove_file(thumbnail);
                return None;
            }
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = fs::remove_file(thumbnail);
                return None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    private_file_len(thumbnail)
}

#[allow(dead_code)]
fn _assert_rclone_failure_type(_: RcloneFailure) {}

#[cfg(test)]
mod tests {
    use super::{
        CachedThumb, MAX_CACHED_THUMBNAILS, MAX_THUMBNAIL_SOURCE_BYTES, SIPS_BINARY,
        ThumbnailState, ThumbnailStore, downsample_or_keep_original, is_eligible_for_thumbnail,
    };
    use crate::infra::settings::ThumbnailCacheBudget;
    use olyvo_domain::{CloudEntry, CloudPath};
    use std::fs;
    use std::path::{Path, PathBuf};

    /// Smallest valid PNG (1×1, transparent) so `sips` has something to decode
    /// without any network access or image crate.
    const TINY_PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    fn file(name: &str, is_dir: bool, bytes: Option<u64>) -> CloudEntry {
        CloudEntry {
            name: name.to_owned(),
            is_dir,
            bytes,
            mime_type: None,
            modified_at: None,
        }
    }

    fn scratch_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "olyvo-thumb-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    fn path(raw: &str) -> CloudPath {
        CloudPath::parse(raw).unwrap()
    }

    fn sips_available() -> bool {
        Path::new(SIPS_BINARY).is_file()
    }

    #[test]
    fn eligibility_checks_kind_directory_and_size_cap() {
        assert!(is_eligible_for_thumbnail(&file(
            "vacation.JPG",
            false,
            Some(512_000)
        )));
        assert!(is_eligible_for_thumbnail(&file("hero.webp", false, None)));
        assert!(!is_eligible_for_thumbnail(&file("album", true, None)));
        assert!(!is_eligible_for_thumbnail(&file(
            "huge.png",
            false,
            Some(MAX_THUMBNAIL_SOURCE_BYTES + 1)
        )));
        assert!(!is_eligible_for_thumbnail(&file(
            "notes.pdf",
            false,
            Some(1024)
        )));
    }

    #[test]
    fn store_drop_removes_private_temp_directory() {
        let dir = std::env::temp_dir().join(format!(
            "olyvo-thumb-unit-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        {
            let store = ThumbnailStore::with_dir(dir.clone());
            assert!(store.cache_dir.exists());
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o700);
            }
        }
        assert!(!dir.exists());
    }

    #[test]
    fn clear_failures_keeps_ready_and_loading_entries_intact() {
        let dir = scratch_dir("clear");
        let mut store = ThumbnailStore::with_dir(dir.clone());
        let p_ready = path("drive:a.png");
        let p_failed = path("drive:b.png");
        let p_loading = path("drive:c.png");
        store.entries.insert(
            p_ready.clone(),
            CachedThumb {
                state: ThumbnailState::Ready(dir.join("a.png")),
                last_used: 1,
                attempts: 1,
                bytes: 1024,
            },
        );
        store.entries.insert(
            p_failed.clone(),
            CachedThumb {
                state: ThumbnailState::Failed,
                last_used: 2,
                attempts: 3,
                bytes: 0,
            },
        );
        store.entries.insert(
            p_loading.clone(),
            CachedThumb {
                state: ThumbnailState::Loading,
                last_used: 3,
                attempts: 0,
                bytes: 0,
            },
        );

        store.clear_failures();
        assert!(store.state_for(&p_ready).is_some());
        assert!(store.state_for(&p_loading).is_some());
        assert!(store.state_for(&p_failed).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clear_inactive_keeps_only_the_active_directory_and_never_a_failure() {
        let dir = scratch_dir("inactive");
        let mut store = ThumbnailStore::with_dir(dir.clone());
        let docs = path("drive:docs");
        let (active, active_file) = admit(&mut store, "drive:docs/keep.jpg", 4096);
        let (inactive, inactive_file) = admit(&mut store, "drive:photos/drop.jpg", 4096);
        // A failed entry inside the active directory still goes: the idle pass
        // exists to forget failures.
        let failed = path("drive:docs/broken.jpg");
        store.seed_for_tests(failed.clone(), ThumbnailState::Failed);
        let pending = path("drive:music/queued.jpg");
        store.seed_for_tests(pending.clone(), ThumbnailState::Loading);

        store.clear_inactive(Some(&docs));

        assert_eq!(
            store.state_for(&active),
            Some(&ThumbnailState::Ready(active_file.clone()))
        );
        assert!(active_file.exists(), "the active directory keeps its file");
        assert!(store.state_for(&inactive).is_none());
        assert!(
            !inactive_file.exists(),
            "an inactive cached file is deleted"
        );
        assert!(store.state_for(&failed).is_none());
        assert!(store.state_for(&pending).is_none());
        assert_eq!(store.cached_len(), 1);

        // No directory at all: nothing can be active, so nothing is kept.
        store.clear_inactive(None);
        assert_eq!(store.cached_len(), 0);
        assert!(!active_file.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Creates a file of exactly `bytes` (sparse, so the test stays cheap).
    fn sized_file(path: &Path, bytes: u64) -> PathBuf {
        let file = fs::File::create(path).unwrap();
        file.set_len(bytes).unwrap();
        path.to_path_buf()
    }

    /// Feeds resolved thumbnails through the production admission path so the
    /// eviction under test is the real one, not a test-only re-implementation.
    /// Returns the entry key and the file it points at.
    fn admit(store: &mut ThumbnailStore, raw: &str, bytes: u64) -> (CloudPath, PathBuf) {
        let p = path(raw);
        let flat = p.relative_path().replace('/', "_");
        let local = sized_file(&store.cache_dir.join(format!("{flat}.jpg")), bytes);
        store.admit_ready(&p, local.clone(), bytes);
        (p, local)
    }

    #[test]
    fn byte_budget_eviction_evicts_oldest_first_and_respects_both_caps() {
        let dir = scratch_dir("budget");
        let mut store = ThumbnailStore::with_dir(dir.clone());
        let max_cache_bytes = store.max_cache_bytes();

        // Three 24 MiB entries: 72 MiB overflows the 64 MiB budget by 8 MiB.
        let (a, a_file) = admit(&mut store, "drive:a.jpg", 24 * 1024 * 1024);
        let (b, b_file) = admit(&mut store, "drive:b.jpg", 24 * 1024 * 1024);
        let (c, c_file) = admit(&mut store, "drive:c.jpg", 24 * 1024 * 1024);
        assert!(store.state_for(&a).is_none(), "oldest entry must go first");
        assert!(!a_file.exists(), "the evicted file must leave the temp dir");
        assert!(store.state_for(&b).is_some());
        assert!(store.state_for(&c).is_some());
        assert!(b_file.exists());
        assert!(c_file.exists());
        assert!(store.total_bytes() <= max_cache_bytes);

        // A fourth one repeats the same rule against the new LRU order.
        let (d, d_file) = admit(&mut store, "drive:d.jpg", 24 * 1024 * 1024);
        assert!(store.state_for(&b).is_none());
        assert!(!b_file.exists());
        assert!(store.state_for(&c).is_some());
        assert!(store.state_for(&d).is_some());
        assert!(store.total_bytes() <= max_cache_bytes);

        // The entry cap still holds on its own with tiny files.
        for ix in 0..(MAX_CACHED_THUMBNAILS + 4) {
            let _ = admit(&mut store, &format!("drive:small{ix}.jpg"), 1);
        }
        assert!(store.entries.len() <= MAX_CACHED_THUMBNAILS);
        assert!(store.total_bytes() <= max_cache_bytes);
        assert!(store.state_for(&d).is_none(), "38 inserts later d is stale");
        assert!(!d_file.exists());
        // Nothing evicted is left behind on disk either.
        let on_disk = fs::read_dir(&store.cache_dir).unwrap().count();
        assert_eq!(on_disk, store.entries.len());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn oversize_entry_is_rejected_without_clearing_cache() {
        let dir = scratch_dir("oversize");
        let mut store = ThumbnailStore::with_dir(dir.clone());
        let (a, a_file) = admit(&mut store, "drive:keep_a.jpg", 4096);
        let (b, b_file) = admit(&mut store, "drive:keep_b.jpg", 8192);
        assert_eq!(store.total_bytes(), 12_288);

        let oversize = store.max_cache_bytes() + 1;
        let (huge, huge_file) = admit(&mut store, "drive:huge.jpg", oversize);

        assert_eq!(store.state_for(&huge), Some(&ThumbnailState::Failed));
        assert!(
            !huge_file.exists(),
            "the rejected file is removed, not cached"
        );
        assert!(store.state_for(&a).is_some(), "cache must not be cleared");
        assert!(store.state_for(&b).is_some(), "cache must not be cleared");
        assert!(a_file.exists());
        assert!(b_file.exists());
        assert_eq!(store.total_bytes(), 12_288);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lowering_the_budget_to_32_mib_evicts_the_oldest_entry_immediately() {
        let dir = scratch_dir("budget-shrink");
        let mut store = ThumbnailStore::with_dir(dir.clone());
        assert_eq!(store.budget(), ThumbnailCacheBudget::Default64MiB);
        assert_eq!(store.max_cache_bytes(), 64 * 1024 * 1024);

        // Three 16 MiB entries: 48 MiB fits the 64 MiB tier but not 32 MiB.
        let (a, a_file) = admit(&mut store, "drive:oldest.jpg", 16 * 1024 * 1024);
        let (b, b_file) = admit(&mut store, "drive:middle.jpg", 16 * 1024 * 1024);
        let (c, c_file) = admit(&mut store, "drive:newest.jpg", 16 * 1024 * 1024);
        assert_eq!(store.entries.len(), 3);
        assert_eq!(store.total_bytes(), 48 * 1024 * 1024);
        assert_eq!(store.stats(), (3, 48 * 1024 * 1024));

        store.set_budget(ThumbnailCacheBudget::Small32MiB);

        // The eviction happens inside `set_budget`, not on a later admission.
        assert_eq!(store.max_cache_bytes(), 32 * 1024 * 1024);
        assert!(
            store.state_for(&a).is_none(),
            "the least recently used entry goes first"
        );
        assert!(
            !a_file.exists(),
            "the evicted file leaves the cache directory"
        );
        assert!(store.state_for(&b).is_some());
        assert!(store.state_for(&c).is_some());
        assert!(b_file.exists());
        assert!(c_file.exists());
        assert_eq!(store.total_bytes(), 32 * 1024 * 1024);
        assert_eq!(store.stats(), (2, 32 * 1024 * 1024));
        assert!(store.total_bytes() <= store.max_cache_bytes());
        assert_eq!(
            fs::read_dir(&store.cache_dir).unwrap().count(),
            store.entries.len(),
            "nothing evicted is left behind on disk"
        );

        // Raising the tier again evicts nothing.
        store.set_budget(ThumbnailCacheBudget::Large128MiB);
        assert_eq!(store.max_cache_bytes(), 128 * 1024 * 1024);
        assert_eq!(store.entries.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clear_all_empties_the_directory_and_keeps_it_private() {
        let dir = scratch_dir("clear-all");
        let mut store = ThumbnailStore::with_dir(dir.clone());
        let (a, a_file) = admit(&mut store, "drive:a.jpg", 4096);
        let (b, b_file) = admit(&mut store, "drive:b.jpg", 8192);
        let failed = path("drive:broken.jpg");
        store.seed_for_tests(failed.clone(), ThumbnailState::Failed);
        let queued = queue_entry(&mut store, "drive:c/queued.jpg");

        let (removed, freed) = store.clear_all();

        assert_eq!(removed, 2, "only thumbnails with a file count");
        assert_eq!(freed, 12_288);
        assert_eq!(store.cached_len(), 0);
        assert_eq!(store.total_bytes(), 0);
        assert_eq!(store.stats(), (0, 0), "no file is left to count");
        assert!(store.state_for(&a).is_none());
        assert!(store.state_for(&b).is_none());
        assert!(store.state_for(&failed).is_none());
        assert!(store.state_for(&queued).is_none());
        assert!(
            store.queue.is_empty(),
            "a queued fetch must not refill a cleared cache"
        );
        assert!(!a_file.exists());
        assert!(!b_file.exists());
        assert!(store.cache_dir.exists(), "the private directory is kept");
        assert_eq!(fs::read_dir(&store.cache_dir).unwrap().count(), 0);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(&store.cache_dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "clearing must not widen the cache directory");
        }

        // Still usable afterwards: the next admission lands in the same dir.
        let (next, next_file) = admit(&mut store, "drive:next.jpg", 1024);
        assert!(store.state_for(&next).is_some());
        assert!(next_file.exists());
        assert_eq!(store.total_bytes(), 1024);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn queue_entry(store: &mut ThumbnailStore, raw: &str) -> CloudPath {
        let p = path(raw);
        store.tick = store.tick.saturating_add(1);
        store.entries.insert(
            p.clone(),
            CachedThumb {
                state: ThumbnailState::Loading,
                last_used: store.tick,
                attempts: 0,
                bytes: 0,
            },
        );
        store.queue.push_back(p.clone());
        p
    }

    #[test]
    fn cancel_outside_keeps_only_active_directory() {
        let dir = scratch_dir("cancel-one");
        let mut store = ThumbnailStore::with_dir(dir.clone());
        let a1 = queue_entry(&mut store, "drive:a/one.jpg");
        let a2 = queue_entry(&mut store, "drive:a/two.jpg");
        let b1 = queue_entry(&mut store, "drive:b/one.jpg");
        let b2 = queue_entry(&mut store, "drive:b/two.jpg");

        store.cancel_outside(Some(&path("drive:a")));

        assert_eq!(store.queue.len(), 2);
        assert!(store.queue.contains(&a1));
        assert!(store.queue.contains(&a2));
        assert!(
            store.state_for(&b1).is_none(),
            "dropped fetch is re-requestable"
        );
        assert!(store.state_for(&b2).is_none());
        assert!(store.state_for(&a1).is_some());

        // Unrelated directories never touch the kept entries.
        store.cancel_outside(Some(&path("drive:c")));
        assert!(store.queue.is_empty());
        assert!(store.state_for(&a1).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancel_outside_none_clears_queue() {
        let dir = scratch_dir("cancel-none");
        let mut store = ThumbnailStore::with_dir(dir.clone());
        queue_entry(&mut store, "drive:a/one.jpg");
        queue_entry(&mut store, "drive:b/two.jpg");
        let (ready, ready_file) = admit(&mut store, "drive:a/ready.jpg", 2048);

        store.cancel_outside(None);

        assert!(store.queue.is_empty());
        assert_eq!(store.entries.len(), 1, "only resolved entries survive");
        assert!(store.state_for(&ready).is_some(), "resolved stays cached");
        assert!(ready_file.exists(), "cancelling fetches keeps cached files");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn downsample_failure_keeps_original_and_removes_temp_file() {
        let dir = scratch_dir("sips-fail");
        let original = dir.join("source.png");
        let thumbnail = dir.join("thumb.jpg");
        let payload = b"not an image at all";
        fs::write(&original, payload).unwrap();
        olyvo_journal::ensure_private_file_mode(&original).unwrap();

        let kept = downsample_or_keep_original(&original, &thumbnail)
            .expect("the original must survive a sips failure");

        assert_eq!(kept.0, original);
        assert_eq!(kept.1, payload.len() as u64);
        assert!(
            original.exists(),
            "never lose the ability to show something"
        );
        assert!(!thumbnail.exists(), "no temp output may be left behind");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn downsample_replaces_original_with_private_jpeg() {
        if !sips_available() {
            // Honest skip: the downsampling path needs the macOS system tool.
            return;
        }
        let dir = scratch_dir("sips-ok");
        let original = dir.join("source.png");
        let thumbnail = dir.join("thumb.jpg");
        fs::write(&original, TINY_PNG).unwrap();
        olyvo_journal::ensure_private_file_mode(&original).unwrap();

        let kept = downsample_or_keep_original(&original, &thumbnail).expect("sips must succeed");

        assert_eq!(kept.0, thumbnail, "the JPEG replaces the original");
        assert_eq!(fs::metadata(&kept.0).unwrap().len(), kept.1);
        assert!(kept.1 > 0);
        assert!(!original.exists(), "the full-size original is deleted");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(&kept.0).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "produced thumb must stay owner-only");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
