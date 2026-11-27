//! Pure, current-directory comparison model. No I/O and no overwrite policy:
//! callers may copy only the explicitly single-sided file projections.

use crate::{CloudEntry, CloudPath};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderDiffEntry {
    OnlyInLeft(CloudEntry),
    OnlyInRight(CloudEntry),
    SizeMismatch {
        left: CloudEntry,
        right: CloudEntry,
        size_differs: bool,
        modified_differs: bool,
    },
    Identical {
        left: CloudEntry,
        right: CloudEntry,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderCopyPlan {
    pub source: CloudPath,
    pub destination: CloudPath,
    pub items: Vec<crate::CopyPreviewItem>,
}

/// Result of comparing the strongest hash algorithm supported by both sides.
/// Algorithm names are canonicalized; hash digests are compared without ASCII
/// case sensitivity. Unknown algorithms never count as common evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HashComparison {
    ContentMatches(String),
    ContentDiffers(String),
    NoCommonAlgorithm,
}

/// Compares provider-reported hashes without I/O. The strongest common
/// algorithm wins: SHA-256, then MD5, then QuickXorHash. Empty digests are not
/// usable evidence and are ignored.
pub fn compare_hash_maps(
    left: &BTreeMap<String, String>,
    right: &BTreeMap<String, String>,
) -> HashComparison {
    for algorithm in ["SHA-256", "MD5", "QuickXorHash"] {
        let Some(left_hash) = hash_value(left, algorithm) else {
            continue;
        };
        let Some(right_hash) = hash_value(right, algorithm) else {
            continue;
        };
        return if left_hash.eq_ignore_ascii_case(right_hash) {
            HashComparison::ContentMatches(algorithm.to_owned())
        } else {
            HashComparison::ContentDiffers(algorithm.to_owned())
        };
    }
    HashComparison::NoCommonAlgorithm
}

fn hash_value<'a>(hashes: &'a BTreeMap<String, String>, algorithm: &str) -> Option<&'a str> {
    hashes.iter().find_map(|(name, digest)| {
        let digest = digest.trim();
        (!digest.is_empty() && name.trim().eq_ignore_ascii_case(algorithm)).then_some(digest)
    })
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FolderDiffSummary {
    pub entries: Vec<FolderDiffEntry>,
    pub only_left: usize,
    pub only_right: usize,
    pub mismatched: usize,
    pub identical: usize,
}

impl FolderDiffSummary {
    pub fn only_left_files(&self) -> Vec<CloudEntry> {
        self.entries
            .iter()
            .filter_map(|entry| match entry {
                FolderDiffEntry::OnlyInLeft(entry) if !entry.is_dir => Some(entry.clone()),
                _ => None,
            })
            .collect()
    }

    pub fn only_right_files(&self) -> Vec<CloudEntry> {
        self.entries
            .iter()
            .filter_map(|entry| match entry {
                FolderDiffEntry::OnlyInRight(entry) if !entry.is_dir => Some(entry.clone()),
                _ => None,
            })
            .collect()
    }

    /// Safe non-overwriting copy request for one direction. Same-name mismatches
    /// and directories are deliberately excluded.
    pub fn copy_request(
        &self,
        left: &CloudPath,
        right: &CloudPath,
        left_to_right: bool,
    ) -> Option<FolderCopyPlan> {
        let entries = if left_to_right {
            self.only_left_files()
        } else {
            self.only_right_files()
        };
        if entries.is_empty() {
            return None;
        }
        Some(FolderCopyPlan {
            source: if left_to_right {
                left.clone()
            } else {
                right.clone()
            },
            destination: if left_to_right {
                right.clone()
            } else {
                left.clone()
            },
            items: entries
                .into_iter()
                .map(|entry| crate::CopyPreviewItem {
                    name: entry.name,
                    is_dir: false,
                    bytes: entry.bytes,
                })
                .collect(),
        })
    }
}

/// Compares exact, case-sensitive direct-child names. Unknown sizes are never
/// identical, even when both sides lack a size.
pub fn compare_directories(left: &[CloudEntry], right: &[CloudEntry]) -> FolderDiffSummary {
    let left: BTreeMap<&str, &CloudEntry> = left
        .iter()
        .map(|entry| (entry.name.as_str(), entry))
        .collect();
    let right: BTreeMap<&str, &CloudEntry> = right
        .iter()
        .map(|entry| (entry.name.as_str(), entry))
        .collect();
    let mut names: Vec<&str> = left.keys().copied().collect();
    names.extend(right.keys().copied());
    names.sort_unstable();
    names.dedup();

    let mut summary = FolderDiffSummary::default();
    for name in names {
        let entry = match (left.get(name), right.get(name)) {
            (Some(left), None) => {
                summary.only_left += 1;
                FolderDiffEntry::OnlyInLeft((*left).clone())
            }
            (None, Some(right)) => {
                summary.only_right += 1;
                FolderDiffEntry::OnlyInRight((*right).clone())
            }
            (Some(left), Some(right)) => {
                let size_differs = left.bytes != right.bytes;
                let modified_differs = left.modified_at != right.modified_at;
                if left.bytes.is_none() || right.bytes.is_none() || size_differs || modified_differs
                {
                    summary.mismatched += 1;
                    FolderDiffEntry::SizeMismatch {
                        left: (*left).clone(),
                        right: (*right).clone(),
                        size_differs,
                        modified_differs,
                    }
                } else {
                    summary.identical += 1;
                    FolderDiffEntry::Identical {
                        left: (*left).clone(),
                        right: (*right).clone(),
                    }
                }
            }
            (None, None) => unreachable!("name came from one of the maps"),
        };
        summary.entries.push(entry);
    }
    summary
}

/// One file from a recursive read-only listing. `relative_path` is remote
/// relative and case-sensitive; it never contains a local absolute path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelativeDiffFile {
    pub relative_path: String,
    pub bytes: Option<u64>,
    pub modified_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecursiveDiffEntry {
    OnlyInLeft(RelativeDiffFile),
    OnlyInRight(RelativeDiffFile),
    MetadataMismatch {
        left: RelativeDiffFile,
        right: RelativeDiffFile,
        size_differs: bool,
        modified_differs: bool,
    },
    Identical(RelativeDiffFile),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecursiveFolderDiffSummary {
    pub entries: Vec<RecursiveDiffEntry>,
    pub only_left: usize,
    pub only_right: usize,
    pub mismatched: usize,
    pub identical: usize,
    /// True when either side hit the item/time budget. Partial results are
    /// useful, but callers must never label them a complete comparison.
    pub truncated: bool,
}

impl RecursiveFolderDiffSummary {
    pub fn copy_request(
        &self,
        left: &CloudPath,
        right: &CloudPath,
        left_to_right: bool,
    ) -> Option<FolderCopyPlan> {
        let items: Vec<crate::CopyPreviewItem> = self
            .entries
            .iter()
            .filter_map(|entry| match (entry, left_to_right) {
                (RecursiveDiffEntry::OnlyInLeft(file), true)
                | (RecursiveDiffEntry::OnlyInRight(file), false) => Some(crate::CopyPreviewItem {
                    name: file.relative_path.clone(),
                    is_dir: false,
                    bytes: file.bytes,
                }),
                _ => None,
            })
            .collect();
        (!items.is_empty()).then(|| FolderCopyPlan {
            source: if left_to_right {
                left.clone()
            } else {
                right.clone()
            },
            destination: if left_to_right {
                right.clone()
            } else {
                left.clone()
            },
            items,
        })
    }
}

/// Compares files by exact relative path. Directories are intentionally not
/// accepted: recursive listings use `--files-only`, and a directory must never
/// become a single-file copy item.
pub fn compare_relative_files(
    left: &[RelativeDiffFile],
    right: &[RelativeDiffFile],
    truncated: bool,
) -> RecursiveFolderDiffSummary {
    let left: BTreeMap<&str, &RelativeDiffFile> = left
        .iter()
        .map(|file| (file.relative_path.as_str(), file))
        .collect();
    let right: BTreeMap<&str, &RelativeDiffFile> = right
        .iter()
        .map(|file| (file.relative_path.as_str(), file))
        .collect();
    let mut paths: Vec<&str> = left.keys().copied().collect();
    paths.extend(right.keys().copied());
    paths.sort_unstable();
    paths.dedup();
    let mut summary = RecursiveFolderDiffSummary {
        truncated,
        ..RecursiveFolderDiffSummary::default()
    };
    for path in paths {
        let entry = match (left.get(path), right.get(path)) {
            (Some(left), None) => {
                summary.only_left += 1;
                RecursiveDiffEntry::OnlyInLeft((*left).clone())
            }
            (None, Some(right)) => {
                summary.only_right += 1;
                RecursiveDiffEntry::OnlyInRight((*right).clone())
            }
            (Some(left), Some(right)) => {
                let size_differs = left.bytes != right.bytes;
                let modified_differs = left.modified_at != right.modified_at;
                if left.bytes.is_none() || right.bytes.is_none() || size_differs || modified_differs
                {
                    summary.mismatched += 1;
                    RecursiveDiffEntry::MetadataMismatch {
                        left: (*left).clone(),
                        right: (*right).clone(),
                        size_differs,
                        modified_differs,
                    }
                } else {
                    summary.identical += 1;
                    RecursiveDiffEntry::Identical((*left).clone())
                }
            }
            (None, None) => unreachable!("path came from one of the maps"),
        };
        summary.entries.push(entry);
    }
    summary
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, bytes: Option<u64>, modified_at: Option<&str>) -> CloudEntry {
        CloudEntry {
            name: name.into(),
            is_dir: false,
            bytes,
            mime_type: None,
            modified_at: modified_at.map(str::to_owned),
        }
    }

    fn hashes(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
        entries
            .iter()
            .map(|(algorithm, digest)| ((*algorithm).to_owned(), (*digest).to_owned()))
            .collect()
    }

    #[test]
    fn hash_comparison_prefers_sha256_over_weaker_common_algorithms() {
        let left = hashes(&[
            ("SHA-256", "same"),
            ("MD5", "left"),
            ("QuickXorHash", "left"),
        ]);
        let right = hashes(&[
            ("SHA-256", "same"),
            ("MD5", "right"),
            ("QuickXorHash", "right"),
        ]);
        assert_eq!(
            compare_hash_maps(&left, &right),
            HashComparison::ContentMatches("SHA-256".to_owned())
        );
    }

    #[test]
    fn hash_comparison_normalizes_algorithm_and_digest_case() {
        let left = hashes(&[("sha-256", "AbCdEf"), ("MD5", "different")]);
        let right = hashes(&[("SHA-256", "aBcDeF"), ("md5", "DIFFERENT")]);
        assert_eq!(
            compare_hash_maps(&left, &right),
            HashComparison::ContentMatches("SHA-256".to_owned())
        );
        assert_eq!(
            compare_hash_maps(
                &hashes(&[("QuickXorHash", "AbCd")]),
                &hashes(&[("quickxorhash", "aBcD")]),
            ),
            HashComparison::ContentMatches("QuickXorHash".to_owned())
        );
    }

    #[test]
    fn hash_comparison_reports_content_differs_with_strongest_common_algorithm() {
        let left = hashes(&[("MD5", "AbCd"), ("QuickXorHash", "same")]);
        let right = hashes(&[("md5", "aBcE"), ("quickxorhash", "same")]);
        assert_eq!(
            compare_hash_maps(&left, &right),
            HashComparison::ContentDiffers("MD5".to_owned())
        );
    }

    #[test]
    fn hash_comparison_reports_no_common_algorithm_without_usable_evidence() {
        let left = hashes(&[("SHA-256", "left"), ("QuickXorHash", "")]);
        let right = hashes(&[("MD5", "right"), ("QuickXorHash", "   ")]);
        assert_eq!(
            compare_hash_maps(&left, &right),
            HashComparison::NoCommonAlgorithm
        );
        assert_eq!(
            compare_hash_maps(&BTreeMap::new(), &BTreeMap::new()),
            HashComparison::NoCommonAlgorithm
        );
    }

    #[test]
    fn same_name_metadata_and_case_differences_are_explicit() {
        let summary = compare_directories(
            &[
                entry("same.txt", Some(1), Some("2026-01-01")),
                entry("size.txt", Some(1), None),
                entry("Case.txt", Some(1), None),
            ],
            &[
                entry("same.txt", Some(1), Some("2026-01-02")),
                entry("size.txt", Some(2), None),
                entry("case.txt", Some(1), None),
            ],
        );
        assert_eq!(summary.mismatched, 2);
        assert_eq!(summary.only_left, 1);
        assert_eq!(summary.only_right, 1);
        assert_eq!(summary.only_left_files()[0].name, "Case.txt");
        assert_eq!(summary.only_right_files()[0].name, "case.txt");
    }

    #[test]
    fn unknown_size_is_never_identical_and_copy_plan_is_single_sided() {
        let summary = compare_directories(
            &[
                entry("unknown.txt", None, None),
                entry("left.txt", Some(1), None),
            ],
            &[
                entry("unknown.txt", None, None),
                entry("right.txt", Some(2), None),
            ],
        );
        assert_eq!(summary.mismatched, 1);
        assert_eq!(summary.identical, 0);
        let left = CloudPath::parse("drive:a").unwrap();
        let right = CloudPath::parse("backup:b").unwrap();
        let request = summary.copy_request(&left, &right, true).unwrap();
        assert_eq!(request.source, left);
        assert_eq!(request.destination, right);
        assert_eq!(request.items.len(), 1);
        assert_eq!(request.items[0].name, "left.txt");
        let reverse = summary.copy_request(&left, &right, false).unwrap();
        assert_eq!(reverse.items[0].name, "right.txt");
    }

    #[test]
    fn recursive_diff_uses_relative_paths_and_marks_partial_results() {
        let file = |path: &str, bytes: Option<u64>, modified: Option<&str>| RelativeDiffFile {
            relative_path: path.to_owned(),
            bytes,
            modified_at: modified.map(str::to_owned),
        };
        let summary = compare_relative_files(
            &[
                file("sub/left.txt", Some(1), None),
                file("same.txt", Some(4), Some("2026-01-01")),
            ],
            &[
                file("sub/right.txt", Some(2), None),
                file("same.txt", Some(5), Some("2026-01-01")),
            ],
            true,
        );
        assert!(summary.truncated);
        assert_eq!(summary.only_left, 1);
        assert_eq!(summary.only_right, 1);
        assert_eq!(summary.mismatched, 1);
        let left = CloudPath::parse("drive:a").unwrap();
        let right = CloudPath::parse("backup:b").unwrap();
        let plan = summary.copy_request(&left, &right, true).unwrap();
        assert_eq!(plan.items[0].name, "sub/left.txt");
        assert_eq!(plan.items.len(), 1, "same-name mismatches are never copied");
    }

    #[test]
    fn empty_directories_have_no_copy_plan() {
        let summary = compare_directories(&[], &[]);
        assert_eq!(summary.entries.len(), 0);
        let left = CloudPath::parse("drive:a").unwrap();
        let right = CloudPath::parse("backup:b").unwrap();
        assert!(summary.copy_request(&left, &right, true).is_none());
    }
}
