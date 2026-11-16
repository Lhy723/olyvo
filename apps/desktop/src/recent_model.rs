//! Pure presentation model for the index-backed Recent surface.
//!
//! Every row here is a snapshot of a real indexed file. The catalog supplies
//! only filename metadata; this module adds day grouping and honest fallback
//! labels without inventing a timestamp, size or account. `Debug` is limited
//! to counts so a diagnostic dump can never print a filename or path.

use olyvo_catalog::{MAX_RECENT_FILES, RankTier, RecentFile, RecentFilesResponse, SearchHit};
use std::fmt;

/// Maximum rows rendered by Home and Recent. The catalog returns at most 200;
/// the UI shows fewer on Home and caps the Recent surface at 20 per day.
pub const RECENT_HOME_LIMIT: usize = 3;
pub const RECENT_UI_LIMIT: usize = 20;
pub const RECENT_DAY_CAP: usize = 20;

/// One recent row, carrying the catalog facts the search action path needs.
#[derive(Clone, PartialEq, Eq)]
pub struct RecentRow {
    pub account: String,
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub size_bytes: Option<u64>,
    pub modified_at: Option<i64>,
    pub indexed_at: i64,
}

impl RecentRow {
    pub fn from_file(file: RecentFile) -> Self {
        let name = file
            .path
            .rsplit('/')
            .find(|segment| !segment.is_empty())
            .unwrap_or("")
            .to_owned();
        Self {
            account: file.account,
            path: file.path,
            name,
            is_dir: file.is_dir,
            size_bytes: file.size_bytes,
            modified_at: file.modified_at,
            indexed_at: file.indexed_at,
        }
    }

    /// Effective time used for ordering and the day group. Never synthesized:
    /// the indexed-at fallback is real local metadata from the catalog.
    pub fn effective_at(&self) -> i64 {
        self.modified_at.unwrap_or(self.indexed_at)
    }

    pub fn used_indexed_fallback(&self) -> bool {
        self.modified_at.is_none()
    }

    /// The same minimal identity search actions use. The ids are unused by
    /// those actions, but filling them with row-local values keeps the adapter
    /// honest: only account/path/name/kind feed live revalidation.
    pub fn as_action_hit(&self) -> SearchHit {
        SearchHit {
            entry_id: 0,
            account_id: 0,
            account: self.account.clone(),
            path: self.path.clone(),
            name: self.name.clone(),
            is_dir: self.is_dir,
            size_bytes: self.size_bytes,
            modified_at: self.modified_at,
            indexed_at: self.indexed_at,
            tier: RankTier::Prefix,
        }
    }
}

impl fmt::Debug for RecentRow {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RecentRow")
            .field("account_len", &self.account.chars().count())
            .field("path_len", &self.path.chars().count())
            .field("name_len", &self.name.chars().count())
            .field("is_dir", &self.is_dir)
            .field("size_bytes", &self.size_bytes)
            .field("modified_at", &self.modified_at)
            .field("indexed_at", &self.indexed_at)
            .finish()
    }
}

/// One day section, newest first. Rows stay in catalog order inside a day.
#[derive(Clone, PartialEq, Eq)]
pub struct RecentDay {
    pub label: String,
    pub rows: Vec<RecentRow>,
}

impl fmt::Debug for RecentDay {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RecentDay")
            .field("label", &self.label)
            .field("rows", &self.rows.len())
            .finish()
    }
}

/// Recent presentation state after the catalog response is projected.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct RecentResults {
    pub days: Vec<RecentDay>,
    pub truncated: bool,
    pub partial: bool,
    pub stale: bool,
}

impl fmt::Debug for RecentResults {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RecentResults")
            .field("days", &self.days.len())
            .field(
                "rows",
                &self.days.iter().map(|day| day.rows.len()).sum::<usize>(),
            )
            .field("truncated", &self.truncated)
            .field("partial", &self.partial)
            .field("stale", &self.stale)
            .finish()
    }
}

impl RecentResults {
    pub fn is_empty(&self) -> bool {
        self.days.iter().all(|day| day.rows.is_empty())
    }

    #[cfg(test)]
    pub fn row_count(&self) -> usize {
        self.days.iter().map(|day| day.rows.len()).sum()
    }

    /// First row for action/render tests; no snapshot data is synthesized.
    #[cfg(test)]
    pub fn first_row(&self) -> Option<&RecentRow> {
        self.days.first()?.rows.first()
    }
}

/// Projects a catalog response into bounded day groups. The catalog has
/// already limited total rows to `MAX_RECENT_FILES`; each day is additionally
/// capped at `RECENT_DAY_CAP`, and the total view at `RECENT_UI_LIMIT`.
pub fn group_recent_files(response: RecentFilesResponse, ui_limit: usize) -> RecentResults {
    let ui_limit = ui_limit.min(RECENT_UI_LIMIT).min(MAX_RECENT_FILES);
    let truncated = response.truncated;
    let total = response.files.len();
    let mut days: Vec<RecentDay> = Vec::new();
    let mut shown = 0;
    for file in response.files {
        if shown >= ui_limit {
            break;
        }
        let row = RecentRow::from_file(file);
        let label = day_label(row.effective_at());
        let group = if let Some(position) = days.iter().position(|day| day.label == label) {
            &mut days[position]
        } else {
            days.push(RecentDay {
                label,
                rows: Vec::new(),
            });
            days.last_mut().expect("day just pushed")
        };
        if group.rows.len() < RECENT_DAY_CAP {
            group.rows.push(row);
            shown += 1;
        }
    }
    RecentResults {
        days,
        truncated: truncated || total > shown,
        partial: response.partial,
        stale: response.stale,
    }
}

/// UTC day label; the catalog stores Unix seconds and std has no local offset.
fn day_label(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02} UTC")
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

    fn file(account: &str, path: &str, modified_at: Option<i64>, indexed_at: i64) -> RecentFile {
        RecentFile {
            account: account.to_owned(),
            path: path.to_owned(),
            is_dir: false,
            size_bytes: Some(10),
            modified_at,
            indexed_at,
        }
    }

    #[test]
    fn groups_by_utc_day_and_preserves_catalog_order() {
        let result = group_recent_files(
            RecentFilesResponse {
                files: vec![
                    file("drive", "docs/a.txt", Some(1_700_000_000), 1_700_000_001),
                    file("backup", "b.txt", Some(1_700_000_100), 1_700_000_101),
                    file("drive", "old.txt", Some(1_699_913_600), 1_699_913_601),
                ],
                truncated: false,
                partial: false,
                stale: false,
            },
            RECENT_UI_LIMIT,
        );
        assert_eq!(result.days.len(), 2);
        assert_eq!(result.days[0].label, "2023-11-14 UTC");
        assert_eq!(result.days[0].rows.len(), 2);
        assert_eq!(result.days[0].rows[0].account, "drive");
        assert_eq!(result.days[0].rows[1].account, "backup");
        assert_eq!(result.days[1].label, "2023-11-13 UTC");
    }

    #[test]
    fn missing_modified_time_uses_the_real_indexed_time() {
        let result = group_recent_files(
            RecentFilesResponse {
                files: vec![file("drive", "docs/undated.txt", None, 1_700_000_500)],
                truncated: false,
                partial: false,
                stale: false,
            },
            RECENT_UI_LIMIT,
        );
        let row = &result.days[0].rows[0];
        assert_eq!(row.name, "undated.txt");
        assert_eq!(row.effective_at(), 1_700_000_500);
        assert!(row.used_indexed_fallback());
        assert_eq!(row.modified_at, None);
    }

    #[test]
    fn flags_and_limits_are_reported_without_padding() {
        let files: Vec<_> = (0..25)
            .map(|index| file("drive", &format!("f-{index}.txt"), Some(1_700_000_000), 1))
            .collect();
        let result = group_recent_files(
            RecentFilesResponse {
                files,
                truncated: true,
                partial: true,
                stale: true,
            },
            RECENT_UI_LIMIT,
        );
        assert_eq!(result.row_count(), RECENT_UI_LIMIT);
        assert!(result.truncated);
        assert!(result.partial);
        assert!(result.stale);

        let empty = group_recent_files(
            RecentFilesResponse {
                files: Vec::new(),
                truncated: false,
                partial: false,
                stale: false,
            },
            RECENT_UI_LIMIT,
        );
        assert!(empty.is_empty());
    }

    #[test]
    fn debug_omits_account_name_and_path() {
        let row = RecentRow::from_file(file(
            "PRIVATE-ACCOUNT-SENTINEL",
            "PRIVATE/PATH-SENTINEL/文件.txt",
            None,
            1,
        ));
        for text in [format!("{row:?}"), format!("{row:#?}")] {
            assert!(!text.contains("PRIVATE-ACCOUNT-SENTINEL"));
            assert!(!text.contains("PRIVATE/PATH-SENTINEL"));
            assert!(!text.contains("文件"));
        }
        let results = RecentResults {
            days: vec![RecentDay {
                label: "2023-11-14 UTC".to_owned(),
                rows: vec![row],
            }],
            truncated: false,
            partial: false,
            stale: false,
        };
        let debug = format!("{results:?}");
        assert!(!debug.contains("PRIVATE"));
        assert!(!debug.contains("文件"));
        assert!(debug.contains("rows"));
    }
}
