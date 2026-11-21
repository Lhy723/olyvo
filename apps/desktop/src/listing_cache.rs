//! Short-lived stale-while-revalidate (SWR) directory listing cache and
//! read-only catalog snapshot conversion for instant Browse navigation.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use olyvo_catalog::DirectorySnapshotEntry;
use olyvo_domain::{CloudEntry, CloudPath};

pub(crate) const MAX_CACHE_ENTRIES: usize = 128;
pub(crate) const DEFAULT_LISTING_TTL: Duration = Duration::from_secs(300);

#[derive(Debug, Clone)]
struct CachedDirectory {
    entries: Vec<CloudEntry>,
    cached_at: Instant,
    last_used: u64,
}

/// Bounded in-memory LRU cache of directory listings keyed by `CloudPath`.
/// Always revalidated in the background via `--no-mimetype` `lsjson`.
#[derive(Debug)]
pub(crate) struct DirListingCache {
    entries: HashMap<CloudPath, CachedDirectory>,
    max_entries: usize,
    ttl: Duration,
    tick: u64,
}

impl Default for DirListingCache {
    fn default() -> Self {
        Self::new(MAX_CACHE_ENTRIES, DEFAULT_LISTING_TTL)
    }
}

impl DirListingCache {
    pub(crate) fn new(max_entries: usize, ttl: Duration) -> Self {
        Self {
            entries: HashMap::new(),
            max_entries: max_entries.max(1),
            ttl,
            tick: 0,
        }
    }

    pub(crate) fn get(&mut self, path: &CloudPath, now: Instant) -> Option<Vec<CloudEntry>> {
        let expired = self
            .entries
            .get(path)
            .is_some_and(|item| now.saturating_duration_since(item.cached_at) > self.ttl);
        if expired {
            self.entries.remove(path);
            return None;
        }
        let tick = self.next_tick();
        let item = self.entries.get_mut(path)?;
        item.last_used = tick;
        Some(item.entries.clone())
    }

    /// Non-mutating cache peek (used by Miller Columns to render parent hierarchy).
    pub(crate) fn peek(&self, path: &CloudPath, now: Instant) -> Option<Vec<CloudEntry>> {
        let item = self.entries.get(path)?;
        if now.saturating_duration_since(item.cached_at) > self.ttl {
            return None;
        }
        Some(item.entries.clone())
    }

    pub(crate) fn insert(&mut self, path: CloudPath, entries: Vec<CloudEntry>, now: Instant) {
        if !self.entries.contains_key(&path) && self.entries.len() >= self.max_entries {
            self.evict_lru();
        }
        let tick = self.next_tick();
        self.entries.insert(
            path,
            CachedDirectory {
                entries,
                cached_at: now,
                last_used: tick,
            },
        );
    }

    pub(crate) fn invalidate_path(&mut self, path: &CloudPath) {
        self.entries.remove(path);
    }

    pub(crate) fn invalidate_remote(&mut self, remote_key: &str) {
        self.entries
            .retain(|path, _| path.remote() != remote_key && path.remote_name() != remote_key);
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.saturating_add(1);
        self.tick
    }

    fn evict_lru(&mut self) {
        if let Some(oldest_key) = self
            .entries
            .iter()
            .min_by_key(|(_, item)| item.last_used)
            .map(|(path, _)| path.clone())
        {
            self.entries.remove(&oldest_key);
        }
    }
}

pub(crate) fn snapshot_entries_to_cloud_entries(
    items: Vec<DirectorySnapshotEntry>,
) -> Vec<CloudEntry> {
    items
        .into_iter()
        .map(|item| CloudEntry {
            name: item.name,
            is_dir: item.is_dir,
            bytes: if item.is_dir { None } else { item.size_bytes },
            mime_type: item.is_dir.then(|| "inode/directory".to_owned()),
            modified_at: item.modified_at.map(unix_seconds_to_rfc3339),
        })
        .collect()
}

pub(crate) fn unix_seconds_to_rfc3339(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    let secs_of_day = seconds.rem_euclid(86_400);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    (year, month as u32, day as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, is_dir: bool) -> CloudEntry {
        CloudEntry {
            name: name.to_owned(),
            is_dir,
            bytes: if is_dir { None } else { Some(42) },
            mime_type: None,
            modified_at: None,
        }
    }

    #[test]
    fn evicts_least_recently_used_entry_at_capacity() {
        let mut cache = DirListingCache::new(2, Duration::from_secs(300));
        let now = Instant::now();
        let p1 = CloudPath::parse("drive:a").expect("path");
        let p2 = CloudPath::parse("drive:b").expect("path");
        let p3 = CloudPath::parse("drive:c").expect("path");

        cache.insert(p1.clone(), vec![entry("1.txt", false)], now);
        cache.insert(p2.clone(), vec![entry("2.txt", false)], now);
        // Touch p1 so p2 becomes least recently used.
        assert!(cache.get(&p1, now).is_some());
        cache.insert(p3.clone(), vec![entry("3.txt", false)], now);

        assert_eq!(cache.len(), 2);
        assert!(cache.get(&p1, now).is_some());
        assert!(cache.get(&p2, now).is_none());
        assert!(cache.get(&p3, now).is_some());
    }

    #[test]
    fn expires_entries_after_ttl_and_invalidates_targets() {
        let mut cache = DirListingCache::new(4, Duration::from_secs(10));
        let start = Instant::now();
        let p1 = CloudPath::parse("app/gd:docs").expect("path");
        let p2 = CloudPath::parse("onedrive:work").expect("path");

        cache.insert(p1.clone(), vec![entry("note.md", false)], start);
        cache.insert(p2.clone(), vec![entry("deck.pdf", false)], start);

        cache.invalidate_remote("gd");
        assert!(cache.get(&p1, start).is_none());
        assert!(cache.get(&p2, start).is_some());

        let expired_at = start + Duration::from_secs(11);
        assert!(cache.get(&p2, expired_at).is_none());
    }

    #[test]
    fn converts_catalog_snapshot_to_cloud_entries() {
        let items = vec![
            DirectorySnapshotEntry {
                name: "photos".to_owned(),
                is_dir: true,
                size_bytes: None,
                modified_at: None,
            },
            DirectorySnapshotEntry {
                name: "report.pdf".to_owned(),
                is_dir: false,
                size_bytes: Some(2048),
                modified_at: Some(1_700_000_000),
            },
        ];
        let entries = snapshot_entries_to_cloud_entries(items);
        assert_eq!(entries.len(), 2);
        assert!(entries[0].is_dir);
        assert_eq!(entries[0].bytes, None);
        assert!(!entries[1].is_dir);
        assert_eq!(entries[1].bytes, Some(2048));
        assert_eq!(
            entries[1].modified_at.as_deref(),
            Some("2023-11-14T22:13:20Z")
        );
    }
}
