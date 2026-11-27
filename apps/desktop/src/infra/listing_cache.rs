//! Short-lived stale-while-revalidate (SWR) directory listing cache and
//! read-only catalog snapshot conversion for instant Browse navigation.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use olyvo_catalog::DirectorySnapshotEntry;
use olyvo_domain::{CloudEntry, CloudPath, format_unix_utc_signed};

pub(crate) const MAX_CACHE_ENTRIES: usize = 128;
/// Rows the cache may hold across *all* cached directories. The directory cap
/// alone bounds nothing useful: 128 listings of a million rows each would park
/// millions of `CloudEntry`s in memory. 50k rows is far more than the few
/// directories a session navigates between, and it keeps the worst case to a
/// few MB.
pub(crate) const MAX_TOTAL_ENTRIES: usize = 50_000;
pub(crate) const DEFAULT_LISTING_TTL: Duration = Duration::from_secs(300);

#[derive(Debug, Clone)]
struct CachedDirectory {
    entries: Vec<CloudEntry>,
    cached_at: Instant,
    last_used: u64,
}

/// Bounded in-memory LRU cache of directory listings keyed by `CloudPath`.
/// Always revalidated in the background via `--no-mimetype` `lsjson`.
///
/// Two budgets apply, whichever is hit first: [`MAX_CACHE_ENTRIES`] directories
/// and `max_total_entries` rows overall. `total_entries` is the running sum, so
/// eviction never has to walk the map to discover the memory it holds.
#[derive(Debug)]
pub(crate) struct DirListingCache {
    entries: HashMap<CloudPath, CachedDirectory>,
    max_entries: usize,
    max_total_entries: usize,
    /// Sum of `entries.len()` over every cached directory.
    total_entries: usize,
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
            max_total_entries: MAX_TOTAL_ENTRIES,
            total_entries: 0,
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
            self.remove(path);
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
        // A directory whose own listing is larger than the whole row budget is
        // refused rather than cached: admitting it would evict every hot
        // directory to make room for one listing that still blows the budget,
        // and the next navigation would refill the cache immediately. Saying
        // "not cached" only costs that one directory a re-listing on the next
        // visit, and the other directories keep their prefetch. Any stale copy
        // of this same directory is dropped so a later peek cannot serve rows
        // the source has since outgrown.
        if entries.len() > self.max_total_entries {
            self.remove(&path);
            return;
        }
        // Replacing an entry removes its old rows from the budget first, so the
        // running total can never double-count a directory being refreshed.
        self.remove(&path);
        let tick = self.next_tick();
        self.total_entries = self.total_entries.saturating_add(entries.len());
        self.entries.insert(
            path,
            CachedDirectory {
                entries,
                cached_at: now,
                last_used: tick,
            },
        );
        self.enforce_budgets();
    }

    pub(crate) fn invalidate_path(&mut self, path: &CloudPath) {
        self.remove(path);
    }

    pub(crate) fn invalidate_remote(&mut self, remote_key: &str) {
        self.entries
            .retain(|path, _| path.remote() != remote_key && path.remote_name() != remote_key);
        self.total_entries = self.entries.values().map(|item| item.entries.len()).sum();
    }

    /// Drops every listing whose TTL ran out, releasing its rows.
    ///
    /// `get`/`peek` already hide expired entries; this only reclaims the memory
    /// of directories nobody navigates back into. The idle pass that runs when
    /// the app goes Dock-only calls it, so nothing is logged here.
    pub(crate) fn prune_expired(&mut self, now: Instant) {
        self.prune_expired_except(now, None);
    }

    /// Drops expired listings while retaining one live view's directory.
    ///
    /// The unfocused idle pass must not evict the directory the user is looking
    /// at, even when its cache entry has aged past the normal lookup TTL. Other
    /// fresh entries stay warm; only expired rows are released.
    pub(crate) fn prune_expired_except(&mut self, now: Instant, preserve: Option<&CloudPath>) {
        let ttl = self.ttl;
        self.entries.retain(|path, item| {
            preserve == Some(path) || now.saturating_duration_since(item.cached_at) <= ttl
        });
        self.total_entries = self.entries.values().map(|item| item.entries.len()).sum();
    }

    pub(crate) fn stats(&self) -> (usize, usize) {
        (self.entries.len(), self.total_entries)
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    /// Rows held across every cached directory; the number the budget caps.
    #[cfg(test)]
    pub(crate) fn total_entries(&self) -> usize {
        self.total_entries
    }

    #[cfg(test)]
    pub(crate) fn contains(&self, path: &CloudPath) -> bool {
        self.entries.contains_key(path)
    }

    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.saturating_add(1);
        self.tick
    }

    /// Evicts least-recently-used directories until both budgets hold. The
    /// just-inserted directory has the newest `last_used`, so it survives unless
    /// it is the only entry.
    fn enforce_budgets(&mut self) {
        while !self.entries.is_empty()
            && (self.entries.len() > self.max_entries
                || self.total_entries > self.max_total_entries)
        {
            self.evict_lru();
        }
    }

    fn evict_lru(&mut self) {
        if let Some(oldest_key) = self
            .entries
            .iter()
            .min_by_key(|(_, item)| item.last_used)
            .map(|(path, _)| path.clone())
        {
            self.remove(&oldest_key);
        }
    }

    /// The one place an entry leaves the map, so `total_entries` can never drift
    /// away from the rows actually held.
    fn remove(&mut self, path: &CloudPath) -> Option<CachedDirectory> {
        let removed = self.entries.remove(path)?;
        self.total_entries = self.total_entries.saturating_sub(removed.entries.len());
        Some(removed)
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
            modified_at: item.modified_at.map(format_unix_utc_signed),
        })
        .collect()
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

    fn many_entries(count: usize) -> Vec<CloudEntry> {
        (0..count)
            .map(|index| entry(&format!("row-{index}.txt"), false))
            .collect()
    }

    fn dir_path(name: &str) -> CloudPath {
        CloudPath::parse(&format!("drive:{name}")).expect("path")
    }

    #[test]
    fn total_entry_budget_evicts_the_oldest_directories() {
        let mut cache = DirListingCache::new(MAX_CACHE_ENTRIES, Duration::from_secs(300));
        let now = Instant::now();
        let mut paths = Vec::new();
        for index in 0..6 {
            let path = dir_path(&format!("dir{index}"));
            cache.insert(path.clone(), many_entries(10_000), now);
            paths.push(path);
            // The cap holds after every single insert, not only at the end.
            assert!(
                cache.total_entries() <= MAX_TOTAL_ENTRIES,
                "{} rows exceeded the budget after insert {index}",
                cache.total_entries()
            );
        }

        // 6 x 10k = 60k rows: exactly one directory had to go, and it is the
        // least recently used one.
        assert_eq!(cache.len(), 5);
        assert_eq!(cache.total_entries(), 50_000);
        assert!(
            !cache.contains(&paths[0]),
            "oldest directory must be evicted"
        );
        for path in &paths[1..] {
            assert!(cache.contains(path), "{path:?} must survive");
        }
        assert!(cache.get(&paths[0], now).is_none());
    }

    #[test]
    fn an_oversized_directory_is_refused_without_evicting_anything() {
        let mut cache = DirListingCache::new(MAX_CACHE_ENTRIES, Duration::from_secs(300));
        let now = Instant::now();
        let hot = dir_path("hot");
        let warm = dir_path("warm");
        let huge = dir_path("huge");
        cache.insert(hot.clone(), many_entries(10), now);
        cache.insert(warm.clone(), many_entries(10), now);

        cache.insert(huge.clone(), many_entries(60_000), now);

        // Caching it would have meant flushing both hot directories for one
        // listing that still overflows, so "not cached" is the answer.
        assert!(!cache.contains(&huge));
        assert!(cache.get(&huge, now).is_none());
        assert!(cache.contains(&hot));
        assert!(cache.contains(&warm));
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.total_entries(), 20);
    }

    #[test]
    fn pruning_expired_listings_releases_their_rows() {
        let mut cache = DirListingCache::new(MAX_CACHE_ENTRIES, Duration::from_secs(10));
        let start = Instant::now();
        cache.insert(dir_path("stale"), many_entries(7), start);
        cache.insert(
            dir_path("fresh"),
            many_entries(5),
            start + Duration::from_secs(6),
        );
        assert_eq!(cache.total_entries(), 12);

        // 12 s after start: "stale" is past its 10 s TTL, "fresh" (6 s old) is not.
        cache.prune_expired(start + Duration::from_secs(12));

        assert_eq!(cache.len(), 1);
        assert!(cache.contains(&dir_path("fresh")));
        assert!(!cache.contains(&dir_path("stale")));
        assert_eq!(cache.total_entries(), 5);
    }

    #[test]
    fn unfocused_prune_preserves_the_current_directory_even_when_expired() {
        let mut cache = DirListingCache::new(MAX_CACHE_ENTRIES, Duration::from_secs(10));
        let start = Instant::now();
        let current = dir_path("current");
        let stale = dir_path("stale");
        let fresh = dir_path("fresh");
        cache.insert(current.clone(), many_entries(3), start);
        cache.insert(stale.clone(), many_entries(7), start);
        cache.insert(
            fresh.clone(),
            many_entries(5),
            start + Duration::from_secs(6),
        );

        cache.prune_expired_except(start + Duration::from_secs(12), Some(&current));

        assert_eq!(cache.len(), 2);
        assert!(cache.contains(&current), "the visible directory must stay");
        assert!(
            !cache.contains(&stale),
            "other expired rows must be released"
        );
        assert!(cache.contains(&fresh), "fresh directories stay warm");
        assert_eq!(cache.total_entries(), 8);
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
