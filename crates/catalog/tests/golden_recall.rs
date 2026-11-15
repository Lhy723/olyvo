mod support;

use olyvo_catalog::{SearchOptions, normalize};
use std::collections::BTreeSet;
use support::{TempDir, index_files};

const NAMES: &str = include_str!("fixtures/golden_names.txt");

fn fixture() -> Vec<&'static str> {
    NAMES
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect()
}

#[test]
fn golden_fixture_is_200_unique_names() {
    let names = fixture();
    assert_eq!(names.len(), 200);
    assert_eq!(names.iter().collect::<BTreeSet<_>>().len(), 200);
}

/// The LIKE-equivalent substring reference over the fixed fixture.
///
/// It is deliberately independent of the FTS grammar: normalize both sides,
/// split query punctuation into boundaries (so FTS syntax characters are data,
/// `%`/`_` stay literal and `a_b` means "a" and "b"), then require every
/// searchable fragment to appear as a plain substring. A punctuation-only term
/// (emoji, `*`, `(`) is matched literally.
fn expected_names(query: &str) -> BTreeSet<&'static str> {
    let normalized_query = normalize(query);
    let mut fragments: Vec<String> = Vec::new();
    let mut literals: Vec<String> = Vec::new();
    for term in normalized_query.split_whitespace() {
        let mut current = String::new();
        let mut has_alphanumeric = false;
        for character in term.chars() {
            if character.is_alphanumeric() {
                has_alphanumeric = true;
                current.push(character);
            } else if !current.is_empty() {
                fragments.push(std::mem::take(&mut current));
            }
        }
        if !current.is_empty() {
            fragments.push(current);
        }
        if !has_alphanumeric {
            literals.push(term.to_owned());
        }
    }
    let needles = if fragments.is_empty() {
        literals
    } else {
        fragments
    };

    fixture()
        .into_iter()
        .filter(|name| {
            let normalized_name = normalize(name);
            needles
                .iter()
                .all(|needle| normalized_name.contains(needle.as_str()))
        })
        .collect()
}

fn actual_names(catalog: &olyvo_catalog::Catalog, query: &str) -> (BTreeSet<String>, bool) {
    let response = catalog
        .search(query, &SearchOptions::default())
        .expect("search succeeds");
    assert!(
        !response.truncated,
        "fixture query {query:?} must not hit the result caps"
    );
    (
        response.hits.into_iter().map(|hit| hit.name).collect(),
        response.partial || response.stale,
    )
}

#[test]
fn golden_recall_equals_like_for_cjk_ascii_mixed_and_fallback_queries() {
    let dir = TempDir::new("golden-recall");
    let names = fixture();
    let (catalog, _source) = index_files(&dir, "drive", &names);

    let queries = [
        // Two- and three/four-character Chinese words, including mid-name hits.
        "会议纪要",
        "年度总结",
        "预算方案",
        "财务报表",
        "扫描件",
        "项目计划",
        "会议记录",
        "简历",
        "会议",
        "纪要",
        "报告",
        "年度",
        "总结",
        // Single CJK characters exercise the bounded LIKE fallback.
        "会",
        "报",
        "历",
        // ASCII token prefixes and a mid-token substring.
        "report",
        "annual",
        "meeting",
        "financial",
        "scan",
        "resume",
        "budget",
        "quarterly",
        "expense",
        "port",
        // Symbols, literals and case/NFKC normalization.
        "📄",
        "100%",
        "café",
        "CAFÉ",
        // Query terms that are also FTS5 syntax characters.
        "OR",
        "NEAR",
        "*",
        "(",
        ")",
        // Quoted and multi-term queries.
        "\"会议\"",
        "会议 纪要",
        "2024 报告",
        "年度 总结",
        "report*",
    ];

    for query in queries {
        let (actual, flags) = actual_names(&catalog, query);
        assert!(!flags, "a complete scan must not report partial/stale");
        let expected = expected_names(query);
        let actual: BTreeSet<String> = actual;
        let expected: BTreeSet<String> = expected.into_iter().map(str::to_owned).collect();
        assert_eq!(actual, expected, "recall mismatch for query {query:?}");
        assert!(
            expected.len() < 200,
            "query {query:?} must not saturate the result cap"
        );
    }
}

#[test]
fn normalization_matches_full_width_and_case_variants() {
    let dir = TempDir::new("golden-normalize");
    let names = ["ＡＢＣ报告.pdf", "abc-report.txt", "CAFÉ.txt", "café.txt"];
    let (catalog, _source) = index_files(&dir, "drive", &names);

    let response = catalog
        .search("abc", &SearchOptions::default())
        .expect("search");
    let mut hits: Vec<String> = response.hits.into_iter().map(|hit| hit.name).collect();
    hits.sort();
    assert_eq!(hits, ["abc-report.txt", "ＡＢＣ报告.pdf"]);

    let response = catalog
        .search("Café", &SearchOptions::default())
        .expect("search");
    let mut hits: Vec<String> = response.hits.into_iter().map(|hit| hit.name).collect();
    hits.sort();
    assert_eq!(hits, ["CAFÉ.txt", "café.txt"]);

    assert_eq!(normalize("ＡＢＣ"), "abc");
}

#[test]
fn punctuation_and_syntax_queries_are_data_and_never_error() {
    let dir = TempDir::new("golden-punctuation");
    let names = ["a_b-c.txt", "r*port.txt", "会议纪要.pdf", "report_2024.txt"];
    let (catalog, _source) = index_files(&dir, "drive", &names);

    for query in [
        "a_b",
        "r*port",
        "\"",
        "\"\"",
        "*",
        "-",
        "OR",
        "NEAR",
        "NOT",
        "(",
        ")",
        "a OR b",
        "会议\" OR \"纪要",
        "report*",
    ] {
        let response = catalog
            .search(query, &SearchOptions::default())
            .unwrap_or_else(|error| panic!("query {query:?} failed: {error}"));
        assert!(
            response.hits.len() <= olyvo_catalog::MAX_RESULTS,
            "result cap"
        );
    }

    let names_with_underscore: Vec<String> = catalog
        .search("a_b", &SearchOptions::default())
        .expect("search")
        .hits
        .into_iter()
        .map(|hit| hit.name)
        .collect();
    assert!(names_with_underscore.contains(&"a_b-c.txt".to_owned()));

    let literal_star: Vec<String> = catalog
        .search("*", &SearchOptions::default())
        .expect("search")
        .hits
        .into_iter()
        .map(|hit| hit.name)
        .collect();
    assert_eq!(literal_star, ["r*port.txt"]);
}
