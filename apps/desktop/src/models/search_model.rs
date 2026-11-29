//! Pure search presentation model.
//!
//! Grouping, the result-action revalidation helpers and the user-facing notice
//! text live here so the reducer and the window can share them without a GPUI
//! dependency. No type in this module is logged: `Debug` implementations print
//! counts and enum tokens only, never an account query, filename or path.

use olyvo_catalog::{SearchHit, SearchResponse};
use olyvo_domain::{CloudEntry, CloudPath, CopyPreviewItem, DomainError, format_unix_utc_signed};
use std::fmt;
use std::time::Duration;

/// DESIGN.md search field: a query is sent only after the user stops typing.
pub const SEARCH_DEBOUNCE: Duration = Duration::from_millis(150);
/// Architecture: the UI caps each account group; the backend caps everything.
pub const SEARCH_GROUP_CAP: usize = 50;

/// One search attempt. Incremented for every query edit; stale results and
/// stale cancellations are dropped by the reducer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SearchRequestId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchStatus {
    Idle,
    Debouncing,
    Loading,
    Ready,
    Error,
}

/// Hits for one account, in backend rank order.
#[derive(Clone, PartialEq, Eq)]
pub struct SearchGroup {
    pub account: String,
    pub hits: Vec<SearchHit>,
    /// The account produced more hits than [`SEARCH_GROUP_CAP`].
    pub truncated: bool,
}

/// One response after grouping. `hit_count` counts every hit received before
/// the per-account caps were applied.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SearchResults {
    pub groups: Vec<SearchGroup>,
    pub hit_count: usize,
    pub truncated: bool,
    pub partial: bool,
    pub stale: bool,
    pub fallback_used: bool,
}

impl SearchResults {
    pub fn is_empty(&self) -> bool {
        self.hit_count == 0
    }
}

impl fmt::Debug for SearchGroup {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SearchGroup")
            .field("hits", &self.hits.len())
            .field("truncated", &self.truncated)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for SearchResults {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SearchResults")
            .field("groups", &self.groups.len())
            .field("hit_count", &self.hit_count)
            .field("truncated", &self.truncated)
            .field("partial", &self.partial)
            .field("stale", &self.stale)
            .field("fallback_used", &self.fallback_used)
            .finish_non_exhaustive()
    }
}

/// Groups one response by account, preserving the backend's rank order inside
/// each group and the first-seen order between groups.
pub fn group_search_hits(response: SearchResponse) -> SearchResults {
    let SearchResponse {
        hits,
        truncated,
        fallback_used,
        cancelled: _,
        partial,
        stale,
    } = response;
    let hit_count = hits.len();
    let mut groups: Vec<SearchGroup> = Vec::new();
    for hit in hits {
        let position = groups.iter().position(|group| group.account == hit.account);
        let group = match position {
            Some(position) => &mut groups[position],
            None => {
                groups.push(SearchGroup {
                    account: hit.account.clone(),
                    hits: Vec::new(),
                    truncated: false,
                });
                groups.last_mut().expect("group just pushed")
            }
        };
        if group.hits.len() < SEARCH_GROUP_CAP {
            group.hits.push(hit);
        } else {
            group.truncated = true;
        }
    }
    let group_truncated = groups.iter().any(|group| group.truncated);
    SearchResults {
        groups,
        hit_count,
        truncated: truncated || group_truncated,
        partial,
        stale,
        fallback_used,
    }
}

/// Result/action outcome that is not an error of the query itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchActionFailure {
    /// The indexed account key is not a legal rclone remote name (a corrupted
    /// index row, or a name carrying `:`/`/`/`\`, control characters,
    /// surrounding whitespace or a leading `-`), so no `CloudPath` can address
    /// it. Legal imported names — including spaces, `+`, `@` and non-ASCII —
    /// never produce this failure.
    UnsupportedAccount,
    /// The live listing no longer contains the hit.
    Missing,
    /// The item exists but changed file <-> folder since it was indexed.
    KindChanged,
}

impl SearchActionFailure {
    pub fn message(self) -> &'static str {
        match self {
            Self::UnsupportedAccount => {
                "这个账号的名称不是合法的 rclone 远程名（索引可能已损坏），无法打开或复制；请重新扫描该账号或清除索引。"
            }
            Self::Missing => "索引中的这个项目已不存在（已重新读取所在文件夹）。",
            Self::KindChanged => "这个项目在索引之后改变了类型（文件/文件夹），已停止操作。",
        }
    }
}

impl From<DomainError> for SearchActionFailure {
    fn from(_: DomainError) -> Self {
        Self::UnsupportedAccount
    }
}

/// User-facing line under the search results. No query or path is included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchNotice {
    Failure(SearchActionFailure),
    ListingFailed,
    PathCopied,
}

impl SearchNotice {
    pub fn message(self) -> &'static str {
        match self {
            Self::Failure(failure) => failure.message(),
            Self::ListingFailed => {
                "无法重新读取云端文件夹，未开始复制。请检查网络与账号授权后重试。"
            }
            Self::PathCopied => "已将云端路径复制到剪贴板。",
        }
    }
}

/// A copy request built from a **live** listing, never from index metadata.
#[derive(Clone, PartialEq, Eq)]
pub struct SearchCopyPlan {
    pub source: CloudPath,
    pub destination: CloudPath,
    pub items: Vec<CopyPreviewItem>,
}

impl fmt::Debug for SearchCopyPlan {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SearchCopyPlan")
            .field("items", &self.items.len())
            .finish_non_exhaustive()
    }
}

/// The live listing lookup result for one indexed hit.
///
/// The found entry is borrowed from the listing: the lookup is a hot path after
/// a search action, and cloning the whole `CloudEntry` (name, MIME and
/// modification `String`s) just to read three fields was wasted work. Callers
/// that must own the entry clone it once, explicitly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveEntry<'a> {
    Found(&'a CloudEntry),
    Missing,
    KindChanged,
}

/// Matches the indexed hit against a fresh directory listing. Existence and
/// kind are the only facts taken from the listing; size/time come from the
/// live entry, not from the index.
pub fn find_live_entry<'a>(
    entries: &'a [CloudEntry],
    name: &str,
    expected_dir: bool,
) -> LiveEntry<'a> {
    match entries.iter().find(|entry| entry.name == name) {
        None => LiveEntry::Missing,
        Some(entry) if entry.is_dir != expected_dir => LiveEntry::KindChanged,
        Some(entry) => LiveEntry::Found(entry),
    }
}

/// Account-relative parent folder of a hit, as a `CloudPath`.
pub fn hit_parent_path(hit: &SearchHit) -> Result<CloudPath, DomainError> {
    let mut path = CloudPath::root(&hit.account)?;
    let parent = hit.path.rsplit_once('/').map_or("", |(parent, _)| parent);
    for segment in parent.split('/').filter(|segment| !segment.is_empty()) {
        path = path.join(segment)?;
    }
    Ok(path)
}

/// Full `CloudPath` of a hit, used by the read-only "copy path" action.
pub fn hit_cloud_path(hit: &SearchHit) -> Result<CloudPath, DomainError> {
    hit_parent_path(hit)?.join(&hit.name)
}

/// Read-only preview identity for index-backed rows. Directories still reveal
/// in Browse; files can open the shared PreviewSheet without a view-owned shell
/// callback. Metadata is only a starting hint — PreviewSheet reads live bytes.
pub fn preview_from_hit(hit: &SearchHit) -> Option<(CloudPath, CloudEntry)> {
    if hit.is_dir {
        return None;
    }
    let parent = hit_parent_path(hit).ok()?;
    Some((
        parent,
        CloudEntry {
            name: hit.name.clone(),
            is_dir: false,
            bytes: hit.size_bytes,
            mime_type: None,
            modified_at: hit.modified_at.map(format_unix_utc_signed),
        },
    ))
}

/// Builds the copy request from a fresh listing of the hit's parent folder.
/// The index supplies only the account and the name to look up; every field
/// the transfer sees comes from the live listing.
pub fn copy_plan_from_listing(
    hit: &SearchHit,
    entries: &[CloudEntry],
    destination: &CloudPath,
) -> Result<SearchCopyPlan, SearchActionFailure> {
    let source = hit_parent_path(hit)?;
    let entry = match find_live_entry(entries, &hit.name, hit.is_dir) {
        LiveEntry::Found(entry) => entry,
        LiveEntry::Missing => return Err(SearchActionFailure::Missing),
        LiveEntry::KindChanged => return Err(SearchActionFailure::KindChanged),
    };
    Ok(SearchCopyPlan {
        source,
        destination: destination.clone(),
        items: vec![CopyPreviewItem {
            // The plan owns its items, so this one clone is required; the
            // borrowed lookup means it is the only one.
            name: entry.name.clone(),
            is_dir: entry.is_dir,
            bytes: entry.bytes,
        }],
    })
}

#[cfg(test)]
mod tests {
    // Explicit imports only: sibling GPUI modules must not shadow `#[test]`.
    use super::{
        LiveEntry, SEARCH_GROUP_CAP, SearchActionFailure, SearchNotice, SearchResults,
        copy_plan_from_listing, find_live_entry, group_search_hits, hit_cloud_path,
        hit_parent_path, preview_from_hit,
    };
    use olyvo_catalog::{RankTier, SearchHit, SearchResponse};
    use olyvo_domain::{CloudEntry, CloudPath};

    fn hit(account: &str, path: &str, is_dir: bool) -> SearchHit {
        SearchHit {
            entry_id: 1,
            account_id: 1,
            account: account.to_owned(),
            path: path.to_owned(),
            name: path.rsplit('/').next().unwrap_or(path).to_owned(),
            is_dir,
            size_bytes: Some(10),
            modified_at: Some(100),
            indexed_at: 100,
            tier: RankTier::Prefix,
        }
    }

    fn response(hits: Vec<SearchHit>, truncated: bool) -> SearchResponse {
        SearchResponse {
            hits,
            truncated,
            fallback_used: false,
            cancelled: false,
            partial: false,
            stale: false,
        }
    }

    fn entry(name: &str, is_dir: bool, bytes: Option<u64>) -> CloudEntry {
        CloudEntry {
            name: name.to_owned(),
            is_dir,
            bytes,
            mime_type: None,
            modified_at: None,
        }
    }

    #[test]
    fn preview_from_hit_uses_parent_and_never_previews_directories() {
        let file = hit("drive", "docs/report.pdf", false);
        let (parent, entry) = preview_from_hit(&file).expect("file preview");
        assert_eq!(parent.to_string(), "drive:docs");
        assert_eq!(entry.name, "report.pdf");
        assert_eq!(entry.bytes, Some(10));
        assert!(preview_from_hit(&hit("drive", "docs", true)).is_none());
    }

    #[test]
    fn results_group_by_account_and_keep_rank_order() {
        let results = group_search_hits(response(
            vec![
                hit("drive", "docs/report.pdf", false),
                hit("backup", "report.pdf", false),
                hit("drive", "report.pdf", false),
            ],
            false,
        ));
        assert_eq!(results.groups.len(), 2);
        assert_eq!(results.groups[0].account, "drive");
        assert_eq!(results.groups[0].hits.len(), 2);
        assert_eq!(results.groups[1].account, "backup");
        assert_eq!(results.hit_count, 3);
        assert!(!results.truncated);
    }

    #[test]
    fn each_account_group_is_capped_and_marked_truncated() {
        let hits: Vec<SearchHit> = (0..SEARCH_GROUP_CAP + 3)
            .map(|index| hit("drive", &format!("file-{index}.txt"), false))
            .collect();
        let results = group_search_hits(response(hits, false));
        assert_eq!(results.groups.len(), 1);
        assert_eq!(results.groups[0].hits.len(), SEARCH_GROUP_CAP);
        assert!(results.groups[0].truncated);
        assert!(results.truncated);
        assert_eq!(results.hit_count, SEARCH_GROUP_CAP + 3);
    }

    #[test]
    fn backend_truncation_survives_grouping() {
        let results = group_search_hits(response(vec![hit("drive", "a.txt", false)], true));
        assert!(results.truncated);
    }

    #[test]
    fn parent_and_full_paths_are_account_relative() {
        let file = hit("drive", "docs/2024/report.pdf", false);
        assert_eq!(
            hit_parent_path(&file).unwrap().to_string(),
            "drive:docs/2024"
        );
        assert_eq!(
            hit_cloud_path(&file).unwrap().to_string(),
            "drive:docs/2024/report.pdf"
        );

        let root_child = hit("drive", "report.pdf", false);
        assert_eq!(hit_parent_path(&root_child).unwrap().to_string(), "drive:");
        assert_eq!(
            hit_cloud_path(&root_child).unwrap().to_string(),
            "drive:report.pdf"
        );
    }

    #[test]
    fn imported_remote_names_resolve_to_actionable_paths() {
        // Imported remotes may legally contain spaces, `+`, `@` and Unicode;
        // a hit on such an account must still resolve to a real `CloudPath`.
        let spaced = hit("my drive", "report.pdf", false);
        assert_eq!(
            hit_parent_path(&spaced).unwrap().to_string(),
            "my drive:",
            "a root-level hit sits on the account root"
        );
        let nested = hit("user+work@corp", "报告.pdf", false);
        assert_eq!(
            hit_cloud_path(&nested).unwrap().to_string(),
            "user+work@corp:报告.pdf"
        );
    }

    #[test]
    fn live_listing_decides_existence_and_kind() {
        let entries = vec![
            entry("report.pdf", false, Some(99)),
            entry("docs", true, None),
        ];
        assert!(matches!(
            find_live_entry(&entries, "report.pdf", false),
            LiveEntry::Found(entry) if entry.bytes == Some(99)
        ));
        assert_eq!(
            find_live_entry(&entries, "gone.pdf", false),
            LiveEntry::Missing
        );
        assert_eq!(
            find_live_entry(&entries, "report.pdf", true),
            LiveEntry::KindChanged
        );
    }

    #[test]
    fn copy_plan_uses_the_live_entry_not_the_index_size() {
        let indexed = hit("drive", "docs/report.pdf", false);
        let live = vec![entry("report.pdf", false, Some(4096))];
        let destination = CloudPath::parse("backup:inbox").unwrap();
        let plan = copy_plan_from_listing(&indexed, &live, &destination).unwrap();
        assert_eq!(plan.source.to_string(), "drive:docs");
        assert_eq!(plan.destination, destination);
        assert_eq!(plan.items.len(), 1);
        assert_eq!(plan.items[0].name, "report.pdf");
        assert_eq!(plan.items[0].bytes, Some(4096));
    }

    #[test]
    fn copy_plan_builds_for_imported_remote_names() {
        // End-to-end: a hit on a legal imported name resolves to a source
        // folder, and the cross-cloud plan keeps both names intact.
        let indexed = hit("user+work@corp 家庭", "报告/预算.pdf", false);
        let live = vec![entry("预算.pdf", false, Some(2048))];
        let destination = CloudPath::parse("backup drive:收件箱").unwrap();
        let plan = copy_plan_from_listing(&indexed, &live, &destination).unwrap();
        assert_eq!(plan.source.to_string(), "user+work@corp 家庭:报告");
        assert_eq!(plan.destination.to_string(), "backup drive:收件箱");
        assert_eq!(plan.items.len(), 1);
        assert_eq!(plan.items[0].name, "预算.pdf");
        assert_eq!(plan.items[0].bytes, Some(2048));
    }

    #[test]
    fn copy_plan_stops_when_the_live_listing_disagrees() {
        let indexed = hit("drive", "docs/report.pdf", false);
        let destination = CloudPath::parse("backup:inbox").unwrap();
        assert_eq!(
            copy_plan_from_listing(&indexed, &[], &destination).unwrap_err(),
            SearchActionFailure::Missing
        );
        let changed = vec![entry("report.pdf", true, None)];
        assert_eq!(
            copy_plan_from_listing(&indexed, &changed, &destination).unwrap_err(),
            SearchActionFailure::KindChanged
        );
    }

    #[test]
    fn search_debug_output_contains_counts_only() {
        let results = group_search_hits(response(
            vec![hit("PRIVATE-ACCOUNT", "Secret/会议纪要.pdf", false)],
            false,
        ));
        let debug = format!("{results:?}");
        assert!(!debug.contains("会议纪要"));
        assert!(!debug.contains("Secret"));
        assert!(!debug.contains("PRIVATE-ACCOUNT"));
        assert!(debug.contains("hit_count"));

        let plan = copy_plan_from_listing(
            &hit("drive", "docs/report.pdf", false),
            &[entry("report.pdf", false, Some(1))],
            &CloudPath::parse("backup:inbox").unwrap(),
        )
        .unwrap();
        let debug = format!("{plan:?}");
        assert!(!debug.contains("report"));
        assert!(!debug.contains("docs"));
    }

    #[test]
    fn notices_are_actionable_and_never_echo_the_query() {
        for notice in [
            SearchNotice::ListingFailed,
            SearchNotice::PathCopied,
            SearchNotice::Failure(SearchActionFailure::Missing),
            SearchNotice::Failure(SearchActionFailure::KindChanged),
            SearchNotice::Failure(SearchActionFailure::UnsupportedAccount),
        ] {
            let message = notice.message();
            assert!(!message.is_empty());
            assert!(!message.contains("会议纪要"));
        }
        assert!(matches!(SearchResults::default(), results if results.is_empty()));
    }
}
