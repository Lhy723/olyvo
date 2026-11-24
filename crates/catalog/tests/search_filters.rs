//! Multi-dimensional search filters (V3-5A).
//!
//! Every filter must be applied inside the candidate SQL: narrowing cannot cost
//! hits the caller asked for, `min > max` is an empty result rather than an
//! error, and a value that looks like SQL is only ever a bound parameter.

mod support;

use olyvo_catalog::{
    Catalog, ListedEntry, QueryFilter, QueryFilterKey, SearchOptions, SearchResponse,
    parse_query_filters, parse_size,
};
use std::time::{SystemTime, UNIX_EPOCH};
use support::{FakeSource, TempDir, enable_account, scan_default};

const MIB: u64 = 1024 * 1024;
const DAY: i64 = 86_400;
/// A fixed boundary for the inclusive `modified_after` case.
const BOUNDARY: i64 = 1_700_000_000;

/// Two accounts whose names all contain `report`, spread over the dimensions a
/// filter can narrow: extension, size, modification time and account.
fn fixture(dir: &TempDir) -> Catalog {
    let mut catalog = Catalog::open(dir.path()).expect("open catalog");
    for account in ["drive-a", "drive-b"] {
        enable_account(&mut catalog, account);
    }
    let mut source = FakeSource::new();
    source.set_entries(
        "drive-a",
        vec![
            ListedEntry::file("docs/report.pdf", Some(2 * MIB), Some(BOUNDARY - 3_000)),
            ListedEntry::file("docs/report.PNG", Some(20 * MIB), Some(BOUNDARY - 2_000)),
            ListedEntry::file("media/report.mp4", Some(200 * MIB), Some(BOUNDARY - 1_000)),
            ListedEntry::file("old/report.txt", Some(500 * 1024), Some(BOUNDARY - 4_000)),
            // Exactly on the boundary: an inclusive filter must keep it.
            ListedEntry::file("docs/report.pdf.bak", Some(9 * MIB), Some(BOUNDARY)),
            // Single CJK character, so the bounded LIKE path answers it.
            ListedEntry::file("notes/报名.pdf", Some(3 * MIB), Some(BOUNDARY - 5_000)),
        ],
    );
    source.set_entries(
        "drive-b",
        vec![
            ListedEntry::file("docs/report.docx", Some(30 * MIB), Some(BOUNDARY - 500)),
            ListedEntry::file("docs/report.pdf", Some(1_500), Some(BOUNDARY - 100)),
            // Unknown size and time: a size or time filter cannot vouch for it.
            ListedEntry::file("docs/report.unknown", None, None),
        ],
    );
    for account in ["drive-a", "drive-b"] {
        let report = scan_default(&mut catalog, &mut source, account);
        assert!(report.files_indexed > 0, "fixture must index rows");
    }
    catalog
}

fn search(catalog: &Catalog, query: &str, options: SearchOptions) -> SearchResponse {
    catalog
        .search(query, &options)
        .expect("a filter never turns into an error")
}

fn names(response: &SearchResponse) -> Vec<String> {
    let mut names: Vec<String> = response.hits.iter().map(|hit| hit.name.clone()).collect();
    names.sort();
    names
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

#[test]
fn the_unfiltered_search_sees_the_whole_fixture() {
    let dir = TempDir::new("search-filter-all");
    let catalog = fixture(&dir);
    let all = names(&search(&catalog, "report", SearchOptions::default()));
    assert_eq!(all.len(), 8, "fixture rows: {all:?}");
}

#[test]
fn each_filter_alone_narrows_the_same_result_set() {
    let dir = TempDir::new("search-filter-each");
    let catalog = fixture(&dir);
    let with = |account: Option<&str>, extensions: &[&str], extra: SearchOptions| {
        let response = search(
            &catalog,
            "report",
            SearchOptions {
                account: account.map(ToOwned::to_owned),
                extensions: extensions.iter().map(|ext| (*ext).to_owned()).collect(),
                ..extra
            },
        );
        names(&response)
    };

    // Account.
    assert_eq!(
        with(Some("drive-b"), &[], SearchOptions::default()),
        ["report.docx", "report.pdf", "report.unknown"]
    );
    assert_eq!(
        with(Some("drive-a"), &[], SearchOptions::default()).len(),
        5
    );

    // Extension, alone and as a set (any-of).
    assert_eq!(
        with(None, &["pdf"], SearchOptions::default()),
        ["report.pdf", "report.pdf"]
    );
    assert_eq!(
        with(None, &["png", "mp4"], SearchOptions::default()),
        ["report.PNG", "report.mp4"]
    );

    // Size. A row with no size is never inside a size window.
    assert_eq!(
        with(
            None,
            &[],
            SearchOptions {
                min_bytes: Some(10 * MIB),
                ..SearchOptions::default()
            }
        ),
        ["report.PNG", "report.docx", "report.mp4"]
    );
    assert_eq!(
        with(
            None,
            &[],
            SearchOptions {
                max_bytes: Some(2 * MIB),
                ..SearchOptions::default()
            }
        ),
        ["report.pdf", "report.pdf", "report.txt"]
    );

    // Modification time, inclusive of the bound.
    assert_eq!(
        with(
            None,
            &[],
            SearchOptions {
                modified_after: Some(BOUNDARY - 1_000),
                ..SearchOptions::default()
            }
        ),
        ["report.docx", "report.mp4", "report.pdf", "report.pdf.bak"]
    );
}

#[test]
fn filters_combine_and_tighten_each_other() {
    let dir = TempDir::new("search-filter-combined");
    let catalog = fixture(&dir);

    let combined = search(
        &catalog,
        "report",
        SearchOptions {
            extensions: vec!["pdf".to_owned(), "png".to_owned()],
            min_bytes: Some(MIB),
            modified_after: Some(BOUNDARY - 3_000),
            ..SearchOptions::default()
        },
    );
    assert_eq!(names(&combined), ["report.PNG", "report.pdf"]);

    // Adding the account dimension keeps only that account's row.
    let narrowed = search(
        &catalog,
        "report",
        SearchOptions {
            account: Some("drive-b".to_owned()),
            extensions: vec!["pdf".to_owned(), "png".to_owned()],
            min_bytes: Some(MIB),
            modified_after: Some(BOUNDARY - 3_000),
            ..SearchOptions::default()
        },
    );
    assert!(narrowed.hits.is_empty(), "drive-b has no pdf above 1 MiB");
}

#[test]
fn an_impossible_size_window_is_empty_rather_than_an_error() {
    let dir = TempDir::new("search-filter-inverted");
    let catalog = fixture(&dir);
    let response = search(
        &catalog,
        "report",
        SearchOptions {
            min_bytes: Some(100 * MIB),
            max_bytes: Some(MIB),
            ..SearchOptions::default()
        },
    );
    assert!(response.hits.is_empty());
    assert!(!response.truncated);
    assert!(!response.cancelled);
}

#[test]
fn a_filter_that_matches_nothing_returns_an_empty_response() {
    let dir = TempDir::new("search-filter-empty");
    let catalog = fixture(&dir);
    let response = search(
        &catalog,
        "report",
        SearchOptions {
            extensions: vec!["mkv".to_owned()],
            ..SearchOptions::default()
        },
    );
    assert!(response.hits.is_empty());
    assert!(!response.truncated);
    // The same index still answers an unfiltered search.
    assert_eq!(
        names(&search(&catalog, "report", SearchOptions::default())).len(),
        8
    );
}

#[test]
fn extension_matching_ignores_case_and_a_leading_dot() {
    let dir = TempDir::new("search-filter-case");
    let catalog = fixture(&dir);
    for extension in ["pdf", "PDF", "Pdf", ".pdf", ".PDF"] {
        let response = search(
            &catalog,
            "report",
            SearchOptions {
                extensions: vec![extension.to_owned()],
                ..SearchOptions::default()
            },
        );
        assert_eq!(
            names(&response),
            ["report.pdf", "report.pdf"],
            "extension {extension:?} must match case-insensitively"
        );
    }
    // Only the last segment is an extension: `report.pdf.bak` keeps `bak`.
    let backup = search(
        &catalog,
        "report",
        SearchOptions {
            extensions: vec!["BAK".to_owned()],
            ..SearchOptions::default()
        },
    );
    assert_eq!(names(&backup), ["report.pdf.bak"]);
}

#[test]
fn modified_after_is_inclusive_of_the_boundary() {
    let dir = TempDir::new("search-filter-boundary");
    let catalog = fixture(&dir);
    let at = search(
        &catalog,
        "report",
        SearchOptions {
            modified_after: Some(BOUNDARY),
            ..SearchOptions::default()
        },
    );
    assert_eq!(names(&at), ["report.pdf.bak"]);

    let after = search(
        &catalog,
        "report",
        SearchOptions {
            modified_after: Some(BOUNDARY + 1),
            ..SearchOptions::default()
        },
    );
    assert!(after.hits.is_empty(), "one second later excludes the row");
}

#[test]
fn a_filtered_search_still_fills_the_requested_limit() {
    let dir = TempDir::new("search-filter-limit");
    let mut catalog = Catalog::open(dir.path()).expect("open catalog");
    enable_account(&mut catalog, "drive");
    let mut source = FakeSource::new();
    let rows: Vec<ListedEntry> = (0..24)
        .flat_map(|index| {
            [
                ListedEntry::file(
                    format!("bulk/report_{index:02}.pdf"),
                    Some((index as u64 + 1) * MIB),
                    Some(BOUNDARY - index),
                ),
                // A decoy the extension filter must exclude.
                ListedEntry::file(
                    format!("bulk/notes_{index:02}.png"),
                    Some(MIB),
                    Some(BOUNDARY - index),
                ),
            ]
        })
        .collect();
    source.set_entries("drive", rows);
    let report = scan_default(&mut catalog, &mut source, "drive");
    assert_eq!(report.files_indexed, 48);

    let response = search(
        &catalog,
        "report",
        SearchOptions {
            limit: 10,
            extensions: vec!["pdf".to_owned()],
            ..SearchOptions::default()
        },
    );
    assert_eq!(
        response.hits.len(),
        10,
        "a filter must not shrink the requested page"
    );
    assert!(response.truncated, "more pdf rows match than were returned");
    assert!(response.hits.iter().all(|hit| hit.name.ends_with(".pdf")));
}

#[test]
fn injection_shaped_values_are_literal_and_change_nothing() {
    let dir = TempDir::new("search-filter-injection");
    let catalog = fixture(&dir);
    let payload = "'; DROP TABLE entries; --";

    let response = search(
        &catalog,
        "report",
        SearchOptions {
            extensions: vec![payload.to_owned()],
            account: Some(payload.to_owned()),
            ..SearchOptions::default()
        },
    );
    assert!(response.hits.is_empty());

    // The same payload through the query syntax stays a literal extension.
    let via_syntax = search(
        &catalog,
        &format!("report ext:\"{payload}\""),
        SearchOptions::default(),
    );
    assert!(via_syntax.hits.is_empty());

    // Nothing was dropped: the index still answers the full fixture.
    assert_eq!(
        names(&search(&catalog, "report", SearchOptions::default())).len(),
        8,
        "the index must be untouched"
    );
}

#[test]
fn filters_apply_to_the_bounded_like_path_too() {
    let dir = TempDir::new("search-filter-like");
    let catalog = fixture(&dir);
    // `报` is a single CJK character, answered by the bounded LIKE fallback.
    let all = search(&catalog, "报", SearchOptions::default());
    assert_eq!(names(&all), ["报名.pdf"]);
    assert!(all.fallback_used);

    let narrowed = search(
        &catalog,
        "报",
        SearchOptions {
            extensions: vec!["pdf".to_owned()],
            min_bytes: Some(MIB),
            ..SearchOptions::default()
        },
    );
    assert_eq!(names(&narrowed), ["报名.pdf"]);
    assert!(narrowed.fallback_used);

    let excluded = search(
        &catalog,
        "报",
        SearchOptions {
            extensions: vec!["png".to_owned()],
            ..SearchOptions::default()
        },
    );
    assert!(excluded.hits.is_empty());
}

#[test]
fn query_syntax_matches_the_equivalent_options() {
    let dir = TempDir::new("search-filter-syntax");
    let catalog = fixture(&dir);

    let via_syntax = search(&catalog, "report ext:pdf", SearchOptions::default());
    let via_options = search(
        &catalog,
        "report",
        SearchOptions {
            extensions: vec!["pdf".to_owned()],
            ..SearchOptions::default()
        },
    );
    assert_eq!(names(&via_syntax), names(&via_options));
    assert_eq!(names(&via_syntax), ["report.pdf", "report.pdf"]);

    let via_syntax = search(&catalog, "report in:drive-b", SearchOptions::default());
    assert_eq!(
        names(&via_syntax),
        ["report.docx", "report.pdf", "report.unknown"]
    );

    let via_syntax = search(&catalog, "report size:>10mb", SearchOptions::default());
    assert_eq!(
        names(&via_syntax),
        ["report.PNG", "report.docx", "report.mp4"]
    );

    let via_syntax = search(&catalog, "report size:<1mb", SearchOptions::default());
    assert_eq!(names(&via_syntax), ["report.pdf", "report.txt"]);

    // Fields and tokens describing the same dimension both still apply.
    let both = search(
        &catalog,
        "report ext:png",
        SearchOptions {
            extensions: vec!["pdf".to_owned()],
            ..SearchOptions::default()
        },
    );
    assert_eq!(names(&both), ["report.PNG", "report.pdf", "report.pdf"]);
}

#[test]
fn the_after_syntax_uses_a_window_relative_to_now() {
    let dir = TempDir::new("search-filter-after");
    let mut catalog = Catalog::open(dir.path()).expect("open catalog");
    enable_account(&mut catalog, "drive");
    let now = now_unix();
    let mut source = FakeSource::new();
    source.set_entries(
        "drive",
        vec![
            ListedEntry::file("a/report_hour.pdf", Some(MIB), Some(now - 3_600)),
            ListedEntry::file("a/report_week.pdf", Some(MIB), Some(now - 5 * DAY)),
            ListedEntry::file("a/report_month.pdf", Some(MIB), Some(now - 20 * DAY)),
            ListedEntry::file("a/report_year.pdf", Some(MIB), Some(now - 200 * DAY)),
        ],
    );
    let report = scan_default(&mut catalog, &mut source, "drive");
    assert_eq!(report.files_indexed, 4);

    assert_eq!(
        names(&search(
            &catalog,
            "report after:1d",
            SearchOptions::default()
        )),
        ["report_hour.pdf"]
    );
    assert_eq!(
        names(&search(
            &catalog,
            "report after:7d",
            SearchOptions::default()
        )),
        ["report_hour.pdf", "report_week.pdf"]
    );
    assert_eq!(
        names(&search(
            &catalog,
            "report after:30d",
            SearchOptions::default()
        )),
        ["report_hour.pdf", "report_month.pdf", "report_week.pdf"]
    );
    assert_eq!(
        names(&search(
            &catalog,
            "report after:3650d",
            SearchOptions::default()
        ))
        .len(),
        4
    );
}

#[test]
fn unknown_or_malformed_tokens_stay_plain_query_text() {
    let dir = TempDir::new("search-filter-syntax-plain");
    let catalog = fixture(&dir);

    // Unknown keys are ordinary terms, so the query no longer matches.
    let unknown = search(&catalog, "report foo:bar", SearchOptions::default());
    assert!(unknown.hits.is_empty());
    let (keyword, tokens) = parse_query_filters("report foo:bar");
    assert_eq!(keyword, "report foo:bar");
    assert!(tokens.is_empty());

    // A known key with an unparsable value is also just text.
    for query in [
        "report size:huge",
        "report after:0d",
        "report after:soon",
        "report ext:",
        "report in:",
    ] {
        let (keyword, tokens) = parse_query_filters(query);
        assert_eq!(keyword, query, "{query:?} must stay plain");
        assert!(tokens.is_empty(), "{query:?} must not become a filter");
    }
}

#[test]
fn filter_tokens_carry_their_raw_text_for_pill_removal() {
    let (keyword, tokens) =
        parse_query_filters("季度 报告 ext:pdf,PNG size:>10mb in:\"shared drive\" after:7d");
    assert_eq!(keyword, "季度 报告");
    assert_eq!(tokens.len(), 4);
    assert_eq!(tokens[0].raw, "ext:pdf,PNG");
    assert_eq!(
        tokens[0].filter,
        QueryFilter::Extensions(vec!["pdf".to_owned(), "png".to_owned()])
    );
    assert_eq!(tokens[0].key(), QueryFilterKey::Extensions);
    assert_eq!(tokens[1].raw, "size:>10mb");
    assert_eq!(tokens[1].filter, QueryFilter::MinBytes(10 * MIB));
    assert_eq!(tokens[1].key(), QueryFilterKey::Size);
    assert_eq!(tokens[2].raw, "in:\"shared drive\"");
    assert_eq!(
        tokens[2].filter,
        QueryFilter::Account("shared drive".to_owned())
    );
    assert_eq!(tokens[2].key(), QueryFilterKey::Account);
    match &tokens[3].filter {
        QueryFilter::ModifiedAfter { since, days } => {
            assert_eq!(*days, 7);
            assert!(*since > 0);
        }
        other => panic!("unexpected filter: {other:?}"),
    }
    assert_eq!(tokens[3].key(), QueryFilterKey::After);

    // `size:<` reads as an upper bound, `size:10mb` as a lower bound.
    let (_, upper) = parse_query_filters("size:<1mb");
    assert_eq!(upper[0].filter, QueryFilter::MaxBytes(MIB));
    let (_, bare) = parse_query_filters("size:10mb");
    assert_eq!(bare[0].filter, QueryFilter::MinBytes(10 * MIB));
    // Keys are case-insensitive.
    let (_, upper_case) = parse_query_filters("EXT:PDF");
    assert_eq!(
        upper_case[0].filter,
        QueryFilter::Extensions(vec!["pdf".to_owned()])
    );
}

#[test]
fn size_parsing_is_shared_with_the_cli() {
    assert_eq!(parse_size("10mb"), Some(10 * MIB));
    assert_eq!(parse_size("10MB"), Some(10 * MIB));
    assert_eq!(parse_size("1.5gb"), Some(1536 * MIB));
    assert_eq!(parse_size("512kb"), Some(512 * 1024));
    assert_eq!(parse_size("2048"), Some(2048));
    assert_eq!(parse_size("900b"), Some(900));
    assert_eq!(parse_size("mb"), None);
    assert_eq!(parse_size("10xb"), None);
    assert_eq!(parse_size(""), None);
    assert_eq!(parse_size("-1mb"), None);
}
