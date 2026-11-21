//! Bounded, lazy visible-only image thumbnail loader for Grid and Gallery views.
//!
//! Strictly on-demand during active user browsing:
//! - Never invoked by background Catalog indexing (`AGENTS.md` #9).
//! - Enforces a `20 MiB` max file size limit and max `3` concurrent transfers.
//! - Uses private `0700` temp directory + `0600` image cache files, cleaned on drop.

use gpui_kit::{AppContext as _, Context, EventEmitter};
use olyvo_domain::{CloudEntry, CloudPath};
use olyvo_rclone::{AppOwnedConfigPath, RcloneClient, RcloneFailure};
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub(crate) const MAX_THUMBNAIL_SOURCE_BYTES: u64 = 20 * 1024 * 1024;
const MAX_CACHED_THUMBNAILS: usize = 96;
const MAX_CONCURRENT_FETCHES: usize = 2;
const THUMB_FETCH_TIMEOUT: Duration = Duration::from_secs(45);
const MAX_THUMB_ATTEMPTS: u8 = 3;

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
    shutdown: Arc<AtomicBool>,
}

impl Drop for ThumbnailStore {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        let _ = fs::remove_dir_all(&self.cache_dir);
    }
}

impl ThumbnailStore {
    pub(crate) fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("olyvo-thumbs-{}", std::process::id()));
        Self::with_dir(dir)
    }

    pub(crate) fn with_dir(cache_dir: PathBuf) -> Self {
        let _ = ensure_private_dir(&cache_dir);
        Self {
            cache_dir,
            entries: HashMap::new(),
            queue: VecDeque::new(),
            in_flight: 0,
            next_seq: 0,
            tick: 0,
            shutdown: Arc::new(AtomicBool::new(false)),
        }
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
                self.queue.push_back(file_path);
                self.pump_queue(cx);
            }
            return;
        }
        self.evict_if_full();
        self.tick = self.tick.saturating_add(1);
        self.entries.insert(
            file_path.clone(),
            CachedThumb {
                state: ThumbnailState::Loading,
                last_used: self.tick,
                attempts: 0,
            },
        );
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
        self.evict_if_full();
        self.tick = self.tick.saturating_add(1);
        self.entries.insert(
            file_path.clone(),
            CachedThumb {
                state: ThumbnailState::Loading,
                last_used: self.tick,
                attempts: 0,
            },
        );
        self.queue.push_back(file_path);
        self.pump_queue(cx);
        cx.notify();
    }

    pub(crate) fn clear_failures(&mut self) {
        self.entries
            .retain(|_, v| !matches!(v.state, ThumbnailState::Failed));
    }

    fn pump_queue(&mut self, cx: &mut Context<Self>) {
        while self.in_flight < MAX_CONCURRENT_FETCHES {
            let Some(path) = self.queue.pop_front() else {
                break;
            };
            self.in_flight += 1;
            self.next_seq = self.next_seq.saturating_add(1);
            let ext = path
                .relative_path()
                .rsplit_once('.')
                .map(|(_, e)| e.to_ascii_lowercase())
                .filter(|e| e.chars().all(|c| c.is_ascii_alphanumeric()))
                .unwrap_or_else(|| "img".to_owned());
            let target = self
                .cache_dir
                .join(format!("thumb_{}.{}", self.next_seq, ext));
            let cache_dir = self.cache_dir.clone();
            let cancel = Arc::clone(&self.shutdown);
            let fetch_path = path.clone();

            let work = cx.background_spawn(async move {
                fetch_single_thumbnail(&fetch_path, &cache_dir, &target, &cancel)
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

    fn finish_fetch(&mut self, path: CloudPath, outcome: Option<PathBuf>, cx: &mut Context<Self>) {
        self.in_flight = self.in_flight.saturating_sub(1);
        self.tick = self.tick.saturating_add(1);
        let mut requeue = false;
        if let Some(entry) = self.entries.get_mut(&path) {
            entry.attempts = entry.attempts.saturating_add(1);
            entry.last_used = self.tick;
            match outcome {
                Some(local_path) => {
                    entry.state = ThumbnailState::Ready(local_path);
                }
                None if entry.attempts < MAX_THUMB_ATTEMPTS => {
                    entry.state = ThumbnailState::Loading;
                    requeue = true;
                }
                None => {
                    entry.state = ThumbnailState::Failed;
                }
            }
        }
        if requeue {
            self.queue.push_back(path);
        }
        self.pump_queue(cx);
        cx.emit(ThumbnailEvent::Updated);
        cx.notify();
    }

    fn evict_if_full(&mut self) {
        while self.entries.len() >= MAX_CACHED_THUMBNAILS {
            let oldest = self
                .entries
                .iter()
                .filter(|(_, v)| !matches!(v.state, ThumbnailState::Loading))
                .min_by_key(|(_, v)| v.last_used)
                .map(|(k, _)| k.clone());
            let Some(key) = oldest else {
                break;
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

fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn fetch_single_thumbnail(
    path: &CloudPath,
    cache_dir: &Path,
    target: &Path,
    shutdown: &AtomicBool,
) -> Option<PathBuf> {
    if shutdown.load(Ordering::Relaxed) {
        return None;
    }
    ensure_private_dir(cache_dir).ok()?;
    let client = if path.is_app_owned() {
        let data_dir = olyvo_journal::default_data_dir()?;
        let owned = AppOwnedConfigPath::new(data_dir).ok()?;
        RcloneClient::new().with_app_config(owned)
    } else {
        RcloneClient::new()
    };

    let mut child = client.start_download(path, target).ok()?;
    let deadline = Instant::now() + THUMB_FETCH_TIMEOUT;
    loop {
        if shutdown.load(Ordering::Relaxed) || Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let _ = fs::remove_file(target);
            return None;
        }
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) | Err(_) => {
                let _ = fs::remove_file(target);
                return None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(40)),
        }
    }

    if let Ok(meta) = fs::metadata(target)
        && meta.is_file()
        && meta.len() > 0
        && olyvo_journal::ensure_private_file_mode(target).is_ok()
    {
        Some(target.to_path_buf())
    } else {
        let _ = fs::remove_file(target);
        None
    }
}

#[allow(dead_code)]
fn _assert_rclone_failure_type(_: RcloneFailure) {}

#[cfg(test)]
mod tests {
    use super::{MAX_THUMBNAIL_SOURCE_BYTES, ThumbnailStore, is_eligible_for_thumbnail};
    use olyvo_domain::CloudEntry;

    fn file(name: &str, is_dir: bool, bytes: Option<u64>) -> CloudEntry {
        CloudEntry {
            name: name.to_owned(),
            is_dir,
            bytes,
            mime_type: None,
            modified_at: None,
        }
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
        let dir = std::env::temp_dir().join(format!("olyvo-thumb-clear-{}", std::process::id()));
        let mut store = ThumbnailStore::with_dir(dir.clone());
        let p_ready = olyvo_domain::CloudPath::parse("drive:a.png").unwrap();
        let p_failed = olyvo_domain::CloudPath::parse("drive:b.png").unwrap();
        let p_loading = olyvo_domain::CloudPath::parse("drive:c.png").unwrap();
        store.entries.insert(
            p_ready.clone(),
            super::CachedThumb {
                state: super::ThumbnailState::Ready(dir.join("a.png")),
                last_used: 1,
                attempts: 1,
            },
        );
        store.entries.insert(
            p_failed.clone(),
            super::CachedThumb {
                state: super::ThumbnailState::Failed,
                last_used: 2,
                attempts: 3,
            },
        );
        store.entries.insert(
            p_loading.clone(),
            super::CachedThumb {
                state: super::ThumbnailState::Loading,
                last_used: 3,
                attempts: 0,
            },
        );

        store.clear_failures();
        assert!(store.state_for(&p_ready).is_some());
        assert!(store.state_for(&p_loading).is_some());
        assert!(store.state_for(&p_failed).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
