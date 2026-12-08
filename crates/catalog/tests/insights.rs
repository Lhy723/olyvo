//! Read-only storage insights (V3-5B).
//!
//! The three questions Home asks about the local index must answer from the
//! index alone: no scan, no provider call, no created or migrated database and
//! no write of any kind. A missing index or a disabled opt-in is an empty answer
//! (an honest "nothing was read"), never an error. The duplicate list is
//! inspection only — this file also asserts that the module has no write path at
//! all, not merely that today's call sites avoid one.

mod support;

use olyvo_catalog::{
    Catalog, CatalogReader, DEFAULT_LARGEST_FILES, DuplicateCandidates, FileKind, LargestFiles,
    ListedEntry, MAX_DUPLICATE_COPIES, MAX_DUPLICATE_GROUPS, MAX_LARGEST_FILES, ScanLimits,
    ScanStatus, StorageInsights,
};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use support::{FakeSource, TempDir, enable_account, scan, scan_default};

const MIB: u64 = 1024 * 1024;

fn reader(dir: &TempDir) -> CatalogReader {
    CatalogReader::snapshot(dir.path()).expect("read-only snapshot")
}

fn sidecar(database: &Path, suffix: &str) -> PathBuf {
    let mut name = database.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

fn file_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("read dir")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// `(account, path)` of every copy, so ordering is asserted without printing a
/// filename into an assertion message.
fn copy_paths(groups: &DuplicateCandidates) -> Vec<Vec<(&str, &str)>> {
    groups
        .groups
        .iter()
        .map(|group| {
            group
                .copies
                .iter()
                .map(|copy| (copy.account.as_str(), copy.path.as_str()))
                .collect()
        })
        .collect()
}

#[test]
fn an_empty_index_reports_every_kind_at_zero_and_claims_nothing() {
    let dir = TempDir::new("insights-empty");
    let mut catalog = Catalog::open(dir.path()).expect("open catalog");
    enable_account(&mut catalog, "drive");
    let mut source = FakeSource::new();
    source.set_entries("drive", Vec::new());
    assert_eq!(
        scan_default(&mut catalog, &mut source, "drive").status,
        ScanStatus::Complete
    );

    let snapshot = reader(&dir).insights().expect("insights");
    assert!(snapshot.indexed, "an opted-in index was read");
    assert!(
        !snapshot.needs_snapshot_label(),
        "a completed scan is fresh"
    );
    assert_eq!(snapshot.breakdown.total_files, 0);
    assert_eq!(snapshot.breakdown.total_bytes, 0);
    assert_eq!(snapshot.breakdown.kinds.len(), FileKind::ALL.len());
    for kind in FileKind::ALL {
        assert_eq!(snapshot.breakdown.totals(kind).files, 0, "{kind:?}");
        assert_eq!(snapshot.breakdown.totals(kind).bytes, 0, "{kind:?}");
    }
    assert!(snapshot.largest.files.is_empty());
    assert!(!snapshot.largest.truncated);
    assert!(snapshot.duplicates.groups.is_empty());
    assert!(!snapshot.duplicates.truncated);

    // The single-panel entry points agree with the combined snapshot.
    assert_eq!(
        reader(&dir).type_breakdown().expect("breakdown"),
        snapshot.breakdown
    );
    assert_eq!(
        reader(&dir)
            .largest_files(DEFAULT_LARGEST_FILES)
            .expect("largest"),
        snapshot.largest
    );
    assert_eq!(
        reader(&dir)
            .duplicate_candidates(MAX_DUPLICATE_GROUPS)
            .expect("duplicates")
            .groups
            .len(),
        0
    );
}

#[test]
fn a_missing_or_disabled_index_answers_empty_without_creating_a_database() {
    let dir = TempDir::new("insights-missing");
    // No catalog has ever been opened in this directory.
    let empty = Catalog::read_insights(dir.path()).expect("a missing index is not an error");
    assert!(!empty.indexed, "nothing was read, so nothing is claimed");
    assert_eq!(empty, StorageInsights::empty());
    assert_eq!(empty.breakdown.total_files, 0);
    assert!(
        !dir.path().join(olyvo_catalog::DATABASE_FILE_NAME).exists(),
        "read_insights must not create the database"
    );
    assert!(file_names(dir.path()).is_empty());

    // Indexing exists but the global opt-in is off.
    let catalog = Catalog::open(dir.path()).expect("open catalog");
    let disabled = Catalog::read_insights(dir.path()).expect("a disabled index is not an error");
    assert!(!disabled.indexed);
    assert_eq!(disabled, StorageInsights::empty());
    assert_eq!(catalog.index_stats().expect("stats").entries, 0);
}

#[test]
fn kinds_are_classified_by_extension_through_the_real_query() {
    let dir = TempDir::new("insights-kinds");
    let mut catalog = Catalog::open(dir.path()).expect("open catalog");
    enable_account(&mut catalog, "drive");
    let mut source = FakeSource::new();
    source.set_entries(
        "drive",
        vec![
            ListedEntry::file("a/holiday.JPG", Some(3 * MIB), Some(1_700_000_000)),
            ListedEntry::file("a/scan.png", Some(MIB), Some(1_700_000_000)),
            // Unknown extension: an honest `other`, never rounded up.
            ListedEntry::file("a/holiday.tiff", Some(5 * MIB), Some(1_700_000_000)),
            ListedEntry::file("b/clip.MP4", Some(40 * MIB), Some(1_700_000_000)),
            ListedEntry::file("b/voice.m4a", Some(2 * MIB), Some(1_700_000_000)),
            ListedEntry::file("c/report.pdf", Some(7 * MIB), Some(1_700_000_000)),
            ListedEntry::file("c/budget.xlsx", Some(MIB), Some(1_700_000_000)),
            ListedEntry::file("c/bundle.tar.gz", Some(9 * MIB), Some(1_700_000_000)),
            ListedEntry::file("d/main.RS", Some(MIB), Some(1_700_000_000)),
            ListedEntry::file("d/ideas.json", Some(MIB), Some(1_700_000_000)),
            // No dot at all, a dot only inside a folder, and an unknown
            // extension: all three are `other`.
            ListedEntry::file("d/README", Some(MIB), Some(1_700_000_000)),
            ListedEntry::file("dir.v2/notes", Some(2 * MIB), Some(1_700_000_000)),
            ListedEntry::file("d/archive.qzx", Some(4 * MIB), Some(1_700_000_000)),
            // A row whose provider-reported size is unknown still counts as a
            // file and contributes no bytes.
            ListedEntry::file("d/mystery.pdf", None, None),
        ],
    );
    assert_eq!(
        scan_default(&mut catalog, &mut source, "drive").status,
        ScanStatus::Complete
    );

    let breakdown = reader(&dir).type_breakdown().expect("breakdown");
    // Image: jpg (3) + png (1) + tiff (5).
    assert_eq!(breakdown.totals(FileKind::Image).files, 3);
    assert_eq!(breakdown.totals(FileKind::Image).bytes, 9 * MIB);
    assert_eq!(breakdown.totals(FileKind::Video).files, 1);
    assert_eq!(breakdown.totals(FileKind::Video).bytes, 40 * MIB);
    assert_eq!(breakdown.totals(FileKind::Audio).files, 1);
    assert_eq!(breakdown.totals(FileKind::Audio).bytes, 2 * MIB);
    // Document: pdf (7 + unknown size) + xlsx (1).
    assert_eq!(breakdown.totals(FileKind::Document).files, 3);
    assert_eq!(breakdown.totals(FileKind::Document).bytes, 8 * MIB);
    assert_eq!(breakdown.totals(FileKind::Archive).files, 1);
    assert_eq!(breakdown.totals(FileKind::Archive).bytes, 9 * MIB);
    assert_eq!(breakdown.totals(FileKind::Code).files, 2);
    assert_eq!(breakdown.totals(FileKind::Code).bytes, 2 * MIB);
    // Other: README, dir.v2/notes, archive.qzx.
    assert_eq!(breakdown.totals(FileKind::Other).files, 3);
    assert_eq!(breakdown.totals(FileKind::Other).bytes, 7 * MIB);

    assert_eq!(breakdown.total_files, 14);
    assert_eq!(breakdown.total_bytes, 77 * MIB);
    assert_eq!(
        breakdown
            .kinds
            .iter()
            .map(|totals| totals.files)
            .sum::<u64>(),
        breakdown.total_files
    );
    assert_eq!(
        breakdown
            .kinds
            .iter()
            .map(|totals| totals.bytes)
            .sum::<u64>(),
        breakdown.total_bytes
    );
    assert!(!breakdown.partial);
    assert!(!breakdown.stale);
}

#[test]
fn the_biggest_files_are_ranked_without_inventing_a_missing_size() {
    let dir = TempDir::new("insights-largest");
    let mut catalog = Catalog::open(dir.path()).expect("open catalog");
    enable_account(&mut catalog, "alpha");
    enable_account(&mut catalog, "beta");
    let mut source = FakeSource::new();
    source.set_entries(
        "alpha",
        vec![
            ListedEntry::file("small.bin", Some(MIB), Some(1_700_000_000)),
            ListedEntry::file("big.bin", Some(80 * MIB), Some(1_700_000_000)),
            ListedEntry::file("unknown.bin", None, None),
        ],
    );
    source.set_entries(
        "beta",
        vec![
            ListedEntry::file("same.bin", Some(80 * MIB), Some(1_700_000_000)),
            ListedEntry::file("mid.bin", Some(20 * MIB), Some(1_700_000_000)),
        ],
    );
    for account in ["alpha", "beta"] {
        assert_eq!(
            scan_default(&mut catalog, &mut source, account).status,
            ScanStatus::Complete
        );
    }

    let largest = reader(&dir).largest_files(10).expect("largest");
    let rows: Vec<(&str, &str, u64)> = largest
        .files
        .iter()
        .map(|file| (file.account.as_str(), file.path.as_str(), file.size_bytes))
        .collect();
    assert_eq!(
        rows,
        vec![
            // Equal sizes break to a stable account order, not arrival order.
            ("alpha", "big.bin", 80 * MIB),
            ("beta", "same.bin", 80 * MIB),
            ("beta", "mid.bin", 20 * MIB),
            ("alpha", "small.bin", MIB),
        ],
        "the row without a reported size is not rankable and must be absent"
    );
    assert_eq!(largest.files[0].name, "big.bin");
    assert_eq!(largest.files[0].modified_at, Some(1_700_000_000));
    assert!(!largest.truncated);
    assert!(!largest.partial);
    assert!(!largest.stale);

    let capped = reader(&dir).largest_files(2).expect("capped");
    assert_eq!(capped.files.len(), 2);
    assert!(
        capped.truncated,
        "two rankable rows remain beyond the limit"
    );

    let hard_capped = reader(&dir).largest_files(usize::MAX).expect("hard cap");
    assert_eq!(
        hard_capped.files.len(),
        MAX_LARGEST_FILES.min(4),
        "the limit is clamped to the hard cap"
    );
    assert_eq!(hard_capped.files.len(), 4);

    let none = reader(&dir).largest_files(0).expect("zero limit");
    assert_eq!(
        none,
        LargestFiles {
            files: Vec::new(),
            truncated: false,
            partial: false,
            stale: false,
        }
    );
}

#[test]
fn duplicate_candidates_need_both_the_name_and_the_size() {
    let dir = TempDir::new("insights-duplicates");
    let mut catalog = Catalog::open(dir.path()).expect("open catalog");
    enable_account(&mut catalog, "alpha");
    enable_account(&mut catalog, "beta");
    let mut source = FakeSource::new();
    source.set_entries(
        "alpha",
        vec![
            ListedEntry::file("docs/report.pdf", Some(5 * MIB), Some(1_700_000_000)),
            // Same name, different size: not a candidate.
            ListedEntry::file("old/report.pdf", Some(6 * MIB), Some(1_700_000_000)),
            // Same size, different name: not a candidate.
            ListedEntry::file("docs/summary.pdf", Some(5 * MIB), Some(1_700_000_000)),
            // Case/full-width fold to the same normalized name and size.
            ListedEntry::file("docs/会议纪要.pdf", Some(2 * MIB), Some(1_700_000_000)),
            ListedEntry::file("lonely.txt", Some(MIB), Some(1_700_000_000)),
            // A candidate pair whose size is unknown cannot be grouped.
            ListedEntry::file("docs/unknown-size.pdf", None, None),
        ],
    );
    source.set_entries(
        "beta",
        vec![
            ListedEntry::file("copy/report.pdf", Some(5 * MIB), Some(1_700_000_000)),
            ListedEntry::file("copy/REPORT.PDF", Some(5 * MIB), Some(1_700_000_000)),
            ListedEntry::file("backup/会议纪要.pdf", Some(2 * MIB), Some(1_700_000_000)),
            ListedEntry::file("backup/unknown-size.pdf", None, None),
        ],
    );
    for account in ["alpha", "beta"] {
        assert_eq!(
            scan_default(&mut catalog, &mut source, account).status,
            ScanStatus::Complete
        );
    }

    let duplicates = reader(&dir).duplicate_candidates(20).expect("duplicates");
    assert_eq!(
        copy_paths(&duplicates),
        vec![
            // Biggest group first: report.pdf at 5 MiB, three copies.
            vec![
                ("alpha", "docs/report.pdf"),
                ("beta", "copy/REPORT.PDF"),
                ("beta", "copy/report.pdf"),
            ],
            // Then the 2 MiB name-with-CJK group.
            vec![
                ("alpha", "docs/会议纪要.pdf"),
                ("beta", "backup/会议纪要.pdf"),
            ],
        ],
        "only rows sharing both a normalized name and a size may group"
    );
    assert_eq!(duplicates.groups[0].normalized_name, "report.pdf");
    assert_eq!(duplicates.groups[0].size_bytes, 5 * MIB);
    assert!(!duplicates.groups[0].truncated);
    assert_eq!(duplicates.groups[0].copies[0].name, "report.pdf");
    assert!(!duplicates.truncated);
    assert!(!duplicates.partial);
    assert!(!duplicates.stale);
    // Inspection only: the group carries metadata, never a verdict or a plan.
    assert!(
        duplicates
            .groups
            .iter()
            .all(|group| group.copies.len() >= 2)
    );
}

#[test]
fn a_huge_duplicate_group_is_bounded_and_says_so() {
    let dir = TempDir::new("insights-duplicate-cap");
    let mut catalog = Catalog::open(dir.path()).expect("open catalog");
    enable_account(&mut catalog, "drive");
    let copies = MAX_DUPLICATE_COPIES + 5;
    let mut source = FakeSource::new();
    source.set_entries(
        "drive",
        (0..copies)
            .map(|index| {
                ListedEntry::file(
                    format!("copy{index:03}/same.bin"),
                    Some(7 * MIB),
                    Some(1_700_000_000),
                )
            })
            .collect(),
    );
    assert_eq!(
        scan_default(&mut catalog, &mut source, "drive").status,
        ScanStatus::Complete
    );

    let duplicates = reader(&dir).duplicate_candidates(20).expect("duplicates");
    assert_eq!(duplicates.groups.len(), 1);
    let group = &duplicates.groups[0];
    assert_eq!(group.size_bytes, 7 * MIB);
    assert_eq!(group.copies.len(), MAX_DUPLICATE_COPIES);
    assert!(
        group.truncated,
        "a bounded group must say it holds more copies"
    );
}

#[test]
fn freshness_flags_are_the_same_ones_search_reports() {
    let dir = TempDir::new("insights-freshness");
    let mut catalog = Catalog::open(dir.path()).expect("open catalog");
    enable_account(&mut catalog, "drive");
    let mut source = FakeSource::new();
    source.set_entries(
        "drive",
        vec![
            ListedEntry::file("one.pdf", Some(MIB), Some(1_700_000_000)),
            ListedEntry::file("two.pdf", Some(2 * MIB), Some(1_700_000_000)),
        ],
    );
    // A limit that stops mid-scan leaves rows behind: partial, and never
    // completed, so stale as well.
    let report = scan(
        &mut catalog,
        &mut source,
        "drive",
        ScanLimits {
            max_entries: 1,
            ..ScanLimits::default()
        },
    );
    assert_eq!(report.status, ScanStatus::Partial);

    let snapshot = reader(&dir).insights().expect("insights");
    assert!(snapshot.is_partial(), "an interrupted scan is visible");
    assert!(snapshot.is_stale(), "no successful completion yet");
    assert!(snapshot.needs_snapshot_label());
    assert!(snapshot.breakdown.partial && snapshot.breakdown.stale);
    assert!(snapshot.largest.partial && snapshot.largest.stale);
    assert!(snapshot.duplicates.partial && snapshot.duplicates.stale);
    assert_eq!(
        snapshot.breakdown.total_files, 1,
        "partial results stay real rows"
    );

    let search = catalog
        .search("pdf", &olyvo_catalog::SearchOptions::default())
        .expect("search");
    assert!(search.partial && search.stale, "search uses the same flags");
}

#[test]
fn the_insights_read_is_pure_and_repeatable() {
    let dir = TempDir::new("insights-readonly");
    let mut catalog = Catalog::open(dir.path()).expect("open catalog");
    enable_account(&mut catalog, "drive");
    let mut source = FakeSource::new();
    source.set_entries(
        "drive",
        vec![
            ListedEntry::file("one.pdf", Some(MIB), Some(1_700_000_000)),
            ListedEntry::file("two.pdf", Some(MIB), Some(1_700_000_000)),
            ListedEntry::file("dir/three.png", Some(3 * MIB), Some(1_700_000_000)),
        ],
    );
    assert_eq!(
        scan_default(&mut catalog, &mut source, "drive").status,
        ScanStatus::Complete
    );

    let database = dir.path().join(olyvo_catalog::DATABASE_FILE_NAME);
    let before_database = fs::read(&database).expect("database");
    let before_wal = fs::read(sidecar(&database, "-wal")).ok();
    let before_files = file_names(dir.path());
    let before_entries = catalog.indexed_entries("drive").expect("entries");
    let before_stats = catalog.index_stats().expect("stats");

    let first = reader(&dir).insights().expect("first read");
    let second = reader(&dir).insights().expect("second read");
    assert_eq!(first, second, "repeated reads are deterministic");
    assert_eq!(first.breakdown.total_files, 3);

    assert_eq!(
        fs::read(&database).expect("database"),
        before_database,
        "insights must not write the database"
    );
    assert_eq!(
        fs::read(sidecar(&database, "-wal")).ok(),
        before_wal,
        "insights must not append to the WAL"
    );
    assert_eq!(
        file_names(dir.path()),
        before_files,
        "insights must not create files"
    );
    assert_eq!(
        catalog.indexed_entries("drive").expect("entries"),
        before_entries
    );
    assert_eq!(catalog.index_stats().expect("stats"), before_stats);
}

// A synthetic index big enough that an unbounded design (pulling every path
// into Rust, or re-sorting per row) would show up in the numbers below.
const LARGE_ROWS: usize = 20_000;

fn large_index() -> (TempDir, CatalogReader) {
    let dir = TempDir::new("insights-large");
    let mut catalog = Catalog::open(dir.path()).expect("open catalog");
    enable_account(&mut catalog, "drive");
    let mut source = FakeSource::new();
    source.generate("drive", LARGE_ROWS);
    assert_eq!(
        scan_default(&mut catalog, &mut source, "drive").status,
        ScanStatus::Complete
    );

    let reader = reader(&dir);
    // Warm the page cache once so a timing run measures the query, not a cold
    // first read of a freshly written database.
    reader.insights().expect("warmup");
    (dir, reader)
}

#[test]
fn a_large_index_answers_every_insight() {
    let (_dir, reader) = large_index();

    let breakdown = reader.type_breakdown().expect("breakdown");
    assert_eq!(breakdown.total_files, LARGE_ROWS as u64);
    assert!(!breakdown.partial);
    assert!(breakdown.totals(FileKind::Document).files > 0);

    // The aggregation is bounded whatever the index size: the caller gets a
    // top-k, never the whole table.
    let largest = reader
        .largest_files(DEFAULT_LARGEST_FILES)
        .expect("largest");
    assert_eq!(largest.files.len(), DEFAULT_LARGEST_FILES);
    assert!(largest.truncated);

    let duplicates = reader
        .duplicate_candidates(MAX_DUPLICATE_GROUPS)
        .expect("duplicates");
    assert!(duplicates.groups.len() <= MAX_DUPLICATE_GROUPS);
    assert!(
        duplicates
            .groups
            .iter()
            .all(|group| group.copies.len() <= MAX_DUPLICATE_COPIES)
    );

    reader.insights().expect("combined");
}

/// Acceptance budget for one insight query on a large index.
///
/// The 50 ms target is asserted on an optimized build; a debug build compiles
/// bundled SQLite without optimization, so it asserts a scaled budget (the same
/// convention `benchmark_1m.rs` uses) and still fails an unbounded design.
fn budget() -> Duration {
    if cfg!(debug_assertions) {
        Duration::from_millis(300)
    } else {
        Duration::from_millis(50)
    }
}

/// Wall-clock budgets are a manual check, not a CI test: on identical code the
/// same query measured 10 ms locally and 324 ms on a loaded runner, so a red CI
/// run here says nothing about the design. Run it explicitly:
/// `cargo test --release -p olyvo-catalog --test insights -- --ignored --nocapture`.
#[test]
#[ignore = "wall-clock budget; run on an idle machine, release for the 50 ms target"]
fn a_large_index_answers_every_insight_within_the_budget() {
    let (_dir, reader) = large_index();

    let mut samples: Vec<(&'static str, Duration)> = Vec::new();

    let started = Instant::now();
    reader.type_breakdown().expect("breakdown");
    samples.push(("type_breakdown", started.elapsed()));

    let started = Instant::now();
    reader
        .largest_files(DEFAULT_LARGEST_FILES)
        .expect("largest");
    samples.push(("largest_files", started.elapsed()));

    let started = Instant::now();
    reader
        .duplicate_candidates(MAX_DUPLICATE_GROUPS)
        .expect("duplicates");
    samples.push(("duplicate_candidates", started.elapsed()));

    let started = Instant::now();
    reader.insights().expect("combined");
    samples.push(("insights", started.elapsed()));

    for (label, elapsed) in &samples {
        assert!(
            *elapsed < budget(),
            "{label} took {elapsed:?} on {LARGE_ROWS} rows; the budget is {:?}",
            budget()
        );
    }
    let worst = samples
        .iter()
        .map(|(_, elapsed)| *elapsed)
        .max()
        .expect("four samples");
    println!(
        "insights: worst of {} queries on {LARGE_ROWS} rows took {worst:?} (budget {:?})",
        samples.len(),
        budget()
    );
}

#[test]
fn the_insights_module_has_no_statement_or_helper_that_could_write() {
    // The promise is "strictly read-only, no dedupe, not even behind a flag", so
    // it is asserted on the module source, not on today's call sites.
    let source = include_str!("../src/insights.rs");

    // rusqlite runs every statement that could change a row through one of
    // these; this module may only `prepare`/`query_map`/`query_row`.
    for entry_point in [
        ".execute(",
        ".execute_batch(",
        ".execute_named(",
        ".transaction(",
    ] {
        assert!(
            !source.contains(entry_point),
            "insights.rs must not call {entry_point}"
        );
    }

    // Statement text in either case, with whitespace folded so a wrapped SQL
    // string cannot slip past the check.
    let normalized = source
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    for statement in [
        "insert into",
        "delete from",
        "update entries",
        "update accounts",
        "update meta",
        "replace into",
        "drop table",
        "drop index",
        "attach database",
        "pragma journal",
    ] {
        assert!(
            !normalized.contains(statement),
            "insights.rs must not contain `{statement}`"
        );
    }

    // Nor may it expose a removal-shaped entry point: inspection only.
    for verb in ["remove", "dedupe", "purge", "delete"] {
        assert!(
            !source.contains(&format!("fn {verb}")),
            "insights.rs must not define a `{verb}` entry point"
        );
    }
}
