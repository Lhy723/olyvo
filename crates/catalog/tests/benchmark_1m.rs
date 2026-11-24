//! Test-only 1M-name benchmark (G2 evidence). Ignored by default:
//!
//! ```text
//! cargo test --release -p olyvo-catalog --test benchmark_1m -- --ignored --nocapture
//! ```
//!
//! The test prints scan throughput, database size and query latencies and
//! asserts the ADR-0010/architecture targets only in release builds; a debug
//! build prints the numbers because bundled SQLite is not optimized there.

mod support;

use olyvo_catalog::{CancelToken, Catalog, ScanLimits, ScanStatus, SearchOptions, SearchResponse};
use std::{
    fs,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use support::{FakeSource, TempDir, enable_account};

const NAMES: usize = 1_000_000;
const SEARCH_RUNS: usize = 20;

fn p95(mut samples: Vec<Duration>) -> Duration {
    samples.sort_unstable();
    let index = (samples.len() * 95).div_ceil(100).saturating_sub(1);
    samples[index.min(samples.len() - 1)]
}

fn measure_p95(catalog: &Catalog, query: &str) -> Duration {
    for _ in 0..3 {
        catalog
            .search(query, &SearchOptions::default())
            .expect("warmup search");
    }
    let samples: Vec<Duration> = (0..SEARCH_RUNS)
        .map(|_| {
            let started = Instant::now();
            let response: SearchResponse = catalog
                .search(query, &SearchOptions::default())
                .expect("search");
            let elapsed = started.elapsed();
            assert!(
                !response.hits.is_empty(),
                "benchmark query must match indexed rows"
            );
            elapsed
        })
        .collect();
    p95(samples)
}

/// V3-5A: the same p95 budget with the multi-dimensional filters on, so a
/// filter can never turn a ranked candidate scan into a table scan.
fn measure_filtered_p95(catalog: &Catalog, query: &str) -> Duration {
    let options = || SearchOptions {
        extensions: vec!["pdf".to_owned(), "docx".to_owned()],
        min_bytes: Some(1),
        modified_after: Some(1_700_000_000),
        ..SearchOptions::default()
    };
    for _ in 0..3 {
        catalog
            .search(query, &options())
            .expect("warmup filtered search");
    }
    let samples: Vec<Duration> = (0..SEARCH_RUNS)
        .map(|_| {
            let started = Instant::now();
            let response: SearchResponse =
                catalog.search(query, &options()).expect("filtered search");
            let elapsed = started.elapsed();
            assert!(
                !response.hits.is_empty(),
                "filtered benchmark query must match indexed rows"
            );
            elapsed
        })
        .collect();
    p95(samples)
}

fn database_bytes(catalog: &Catalog) -> u64 {
    let database = catalog.database_path();
    let mut total = fs::metadata(database).map_or(0, |metadata| metadata.len());
    for suffix in ["-wal", "-shm"] {
        let mut path = database.as_os_str().to_os_string();
        path.push(suffix);
        total += fs::metadata(path).map_or(0, |metadata| metadata.len());
    }
    total
}

#[test]
#[ignore = "1M-name benchmark; run explicitly in release"]
fn one_million_names_scan_and_search() {
    let dir = TempDir::new("bench-1m");
    let mut catalog = Catalog::open(dir.path()).expect("open");
    enable_account(&mut catalog, "drive");
    let mut source = FakeSource::new();
    source.generate("drive", NAMES);

    let scan_started = Instant::now();
    let report = catalog
        .scan_account(
            "drive",
            &mut source,
            ScanLimits {
                max_entries: NAMES as u64 + 1,
                ..ScanLimits::default()
            },
            &CancelToken::new(),
        )
        .expect("scan");
    let scan_elapsed = scan_started.elapsed();
    assert_eq!(report.status, ScanStatus::Complete);
    assert_eq!(report.files_indexed, NAMES as u64);

    let bytes = database_bytes(&catalog);
    let rows_per_second = NAMES as f64 / scan_elapsed.as_secs_f64();
    println!(
        "scan: {NAMES} rows in {scan_elapsed:?} ({rows_per_second:.0} rows/s); \
         database {:.1} MiB",
        bytes as f64 / (1024.0 * 1024.0)
    );

    let mut worst_p95 = Duration::ZERO;
    for query in ["会议纪要", "年度报告", "报告", "invoice", "会议", "会"] {
        let latency = measure_p95(&catalog, query);
        worst_p95 = worst_p95.max(latency);
        println!("query p95 {query:?}: {latency:?}");
    }

    // The same budget with the filters on: extensions, a size floor and a
    // modification window narrow the candidate SQL, not a post-pass.
    let mut worst_filtered_p95 = Duration::ZERO;
    for query in ["会议纪要", "报告", "invoice"] {
        let latency = measure_filtered_p95(&catalog, query);
        worst_filtered_p95 = worst_filtered_p95.max(latency);
        println!("filtered query p95 {query:?}: {latency:?}");
    }

    // In-flight cancellation of a bounded fallback pass that scans the table.
    let (sender, receiver) = mpsc::channel();
    let cancel = CancelToken::new();
    let cancel_in_worker = cancel.clone();
    let worker = thread::spawn(move || {
        let response = catalog
            .search(
                "zzzz",
                &SearchOptions {
                    fallback_budget: Duration::from_secs(30),
                    cancel: cancel_in_worker,
                    ..SearchOptions::default()
                },
            )
            .expect("search");
        let _ = sender.send(response);
    });
    thread::sleep(Duration::from_millis(20));
    let cancel_started = Instant::now();
    cancel.cancel();
    let _response = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("a cancelled search must return promptly");
    let cancel_latency = cancel_started.elapsed();
    worker.join().expect("worker");
    println!("in-flight cancel latency: {cancel_latency:?}");

    if cfg!(debug_assertions) {
        println!("debug build: G2 targets are printed, not asserted; use --release");
    } else {
        assert!(
            rows_per_second >= 50_000.0,
            "scan throughput {rows_per_second:.0} rows/s is below 50k/s"
        );
        assert!(
            bytes <= 250 * 1024 * 1024,
            "database size {bytes} exceeds the 250 MB ceiling"
        );
        assert!(
            worst_p95 <= Duration::from_millis(120),
            "worst query p95 {worst_p95:?} exceeds 120 ms at 1M"
        );
        assert!(
            worst_filtered_p95 <= Duration::from_millis(120),
            "worst filtered query p95 {worst_filtered_p95:?} exceeds 120 ms at 1M"
        );
        assert!(
            cancel_latency <= Duration::from_millis(100),
            "query cancellation took {cancel_latency:?}, above 100 ms"
        );
    }
}
