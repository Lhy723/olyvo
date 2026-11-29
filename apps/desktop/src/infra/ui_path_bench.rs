//! P2-A UI-path benchmarks (ignored by default).
//!
//! ```text
//! cargo test --release -p olyvo-desktop --bin olyvo-desktop -- --ignored --nocapture ui_path
//! ```
//!
//! These cover the part of the Browse/Search UI path that is pure Rust: rebuilding
//! every row's display data after a listing/sort/filter change (the paint path
//! then performs zero string or timestamp formatting) and grouping one full page
//! of search hits. GPUI paint itself is **not** measured here — that still needs
//! a real window session and is recorded as unverified in the release checklist.
//!
//! Targets come from the P2-A brief: a 10k-entry directory must rebuild inside a
//! single 60 fps frame, and search grouping must stay far below the 150 ms
//! debounce window it sits behind.

use crate::models::search_model::group_search_hits;
use crate::views::file_list::{RowDisplayData, build_row_display_data};
use olyvo_catalog::{RankTier, SearchHit, SearchResponse};
use olyvo_domain::CloudEntry;
use std::time::{Duration, Instant};

const ROWS: usize = 10_000;
const HITS: usize = 250;
const ACCOUNTS: usize = 5;

fn entry(index: usize) -> CloudEntry {
    let is_dir = index.is_multiple_of(10);
    CloudEntry {
        name: if is_dir {
            format!("folder-{index:05}")
        } else if index.is_multiple_of(3) {
            format!("会议纪要-{index:05}.pdf")
        } else {
            format!("report-{index:05}.pdf")
        },
        is_dir,
        bytes: (!is_dir).then_some(((index as u64) * 37) % 1_003),
        mime_type: None,
        modified_at: Some("2024-01-02T03:04:05Z".to_owned()),
    }
}

fn hit(index: usize) -> SearchHit {
    let account = format!("account-{}", index % ACCOUNTS);
    SearchHit {
        entry_id: index as i64,
        account_id: (index % ACCOUNTS) as i64,
        account,
        path: format!("docs/report-{index:05}.pdf"),
        name: format!("report-{index:05}.pdf"),
        is_dir: false,
        size_bytes: Some(1024),
        modified_at: Some(1_700_000_000),
        indexed_at: 1_700_000_100,
        tier: RankTier::Prefix,
    }
}

fn response(hits: Vec<SearchHit>) -> SearchResponse {
    SearchResponse {
        hits,
        truncated: false,
        fallback_used: false,
        cancelled: false,
        partial: false,
        stale: false,
    }
}

/// 10k rows must rebuild their display data inside one 60 fps frame.
#[test]
#[ignore = "P2-A benchmark; run in release"]
fn ui_path_ten_thousand_rows_rebuild_display_data_within_one_frame() {
    let entries: Vec<CloudEntry> = (0..ROWS).map(entry).collect();
    // Warm-up: `SharedString` interning and the icon lookup tables.
    let warm: usize = entries.iter().map(build_row_display_data).count();
    assert_eq!(warm, ROWS);

    let started = Instant::now();
    let rows: Vec<RowDisplayData> = entries.iter().map(build_row_display_data).collect();
    let elapsed = started.elapsed();
    println!("ui_path: {ROWS} rows rebuilt in {elapsed:?}");
    assert_eq!(rows.len(), ROWS);

    if !cfg!(debug_assertions) {
        assert!(
            elapsed <= Duration::from_millis(16),
            "10k-row display data took {elapsed:?}, above one 60 fps frame (16 ms)"
        );
    }
}

/// Grouping a full result page must stay far below the 150 ms debounce.
#[test]
#[ignore = "P2-A benchmark; run in release"]
fn ui_path_grouping_a_full_result_page_stays_sub_millisecond() {
    let payload = || response((0..HITS).map(hit).collect());

    let warm = group_search_hits(payload());
    assert_eq!(warm.groups.len(), ACCOUNTS);
    assert_eq!(warm.hit_count, HITS);

    // Fixtures are allocated before the timer, so this measures grouping — not
    // the 250 `SearchHit`s' string allocations that the real pipeline performs
    // upstream of the debounce.
    let measured = payload();
    let started = Instant::now();
    let results = group_search_hits(measured);
    let elapsed = started.elapsed();
    println!(
        "ui_path: grouped {HITS} hits into {} accounts in {elapsed:?}",
        results.groups.len()
    );
    assert_eq!(results.hit_count, HITS);

    if !cfg!(debug_assertions) {
        assert!(
            elapsed <= Duration::from_millis(5),
            "grouping {HITS} hits took {elapsed:?}, above the 5 ms guard"
        );
    }
}
