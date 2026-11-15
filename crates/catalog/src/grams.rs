//! NFKC normalization, writing-system run splitting and the CJK bigram grammar.
//!
//! Writes and queries share this module so an indexed name and a typed query
//! always produce compatible terms. Raw user text never enters an FTS5
//! expression: only quoted phrases and quoted prefix terms built here do.

use std::{collections::HashSet, fmt};
use unicode_normalization::UnicodeNormalization;

/// Maximum normalized query length, in characters. Longer input is truncated.
pub const MAX_QUERY_CHARS: usize = 64;

/// NFKC-normalize and lowercase text.
pub fn normalize(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    for character in input.nfkc() {
        for lowercase in character.to_lowercase() {
            output.push(lowercase);
        }
    }
    output
}

/// Normalized basename plus the space-separated grams stored in `entries_fts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameGrams {
    pub normalized: String,
    pub grams: String,
}

impl NameGrams {
    pub fn new(name: &str) -> Self {
        let normalized = normalize(name);
        let grams = index_grams(&normalized);
        Self { normalized, grams }
    }
}

/// Derives the display name from a remote-relative catalog path.
pub fn basename(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunKind {
    Cjk,
    Word,
}

#[derive(Debug)]
struct Run<'a> {
    kind: RunKind,
    text: &'a str,
}

/// Splits normalized text into CJK/kana/Hangul runs and alphanumeric word runs.
/// Punctuation, whitespace and emoji are boundaries and never enter the index.
fn split_runs(input: &str) -> Vec<Run<'_>> {
    let mut runs = Vec::new();
    let mut start: Option<(usize, RunKind)> = None;
    for (offset, character) in input.char_indices() {
        let kind = if is_cjk(character) {
            Some(RunKind::Cjk)
        } else if character.is_alphanumeric() {
            Some(RunKind::Word)
        } else {
            None
        };
        match (start, kind) {
            (Some((start_offset, current)), Some(next)) if current == next => {
                let _ = start_offset;
            }
            (Some((start_offset, current)), next) => {
                runs.push(Run {
                    kind: current,
                    text: &input[start_offset..offset],
                });
                start = next.map(|next| (offset, next));
            }
            (None, Some(next)) => start = Some((offset, next)),
            (None, None) => {}
        }
    }
    if let Some((start_offset, kind)) = start {
        runs.push(Run {
            kind,
            text: &input[start_offset..],
        });
    }
    runs
}

fn is_cjk(character: char) -> bool {
    matches!(character,
        '\u{3400}'..='\u{4DBF}'   // CJK unified ideographs extension A
        | '\u{4E00}'..='\u{9FFF}' // CJK unified ideographs
        | '\u{F900}'..='\u{FAFF}' // CJK compatibility ideographs
        | '\u{20000}'..='\u{2FA1F}' // extensions B-F and compatibility supplement
        | '\u{3040}'..='\u{309F}' // hiragana
        | '\u{30A0}'..='\u{30FF}' // katakana
        | '\u{31F0}'..='\u{31FF}' // katakana phonetic extensions
        | '\u{1B000}'..='\u{1B16F}' // kana supplement/extended
        | '\u{1100}'..='\u{11FF}' // hangul jamo
        | '\u{3130}'..='\u{318F}' // hangul compatibility jamo
        | '\u{A960}'..='\u{A97F}' // hangul jamo extended-A
        | '\u{AC00}'..='\u{D7AF}' // hangul syllables
        | '\u{D7B0}'..='\u{D7FF}' // hangul jamo extended-B
    )
}

fn bigrams(text: &str) -> Vec<String> {
    let characters: Vec<char> = text.chars().collect();
    characters
        .windows(2)
        .map(|pair| pair.iter().collect())
        .collect()
}

/// Grams stored for one normalized basename: every adjacent CJK bigram plus
/// whole alphanumeric word runs. Duplicate bigrams are preserved so phrase
/// adjacency keeps working for repeated text.
fn index_grams(normalized: &str) -> String {
    // Build the gram string directly; a 1M-row scan would otherwise allocate a
    // Vec per run plus one String per bigram.
    let mut grams = String::with_capacity(normalized.len() + 8);
    for run in split_runs(normalized) {
        match run.kind {
            RunKind::Cjk => {
                let characters: Vec<char> = run.text.chars().collect();
                for pair in characters.windows(2) {
                    if !grams.is_empty() {
                        grams.push(' ');
                    }
                    grams.extend(pair.iter());
                }
            }
            RunKind::Word => {
                if !grams.is_empty() {
                    grams.push(' ');
                }
                grams.push_str(run.text);
            }
        }
    }
    grams
}

/// A query split into safe FTS5 terms and bounded `LIKE` fallback fragments.
///
/// The struct intentionally does not implement `Debug`: query text is user
/// input and must not end up in a log line.
#[derive(Clone, PartialEq, Eq)]
pub struct NormalizedQuery {
    normalized: String,
    fragments: Vec<String>,
    fts_matcher: Option<String>,
    fallback_terms: Vec<String>,
    supplement_terms: Vec<String>,
}

impl fmt::Debug for NormalizedQuery {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("NormalizedQuery")
            .field("fragments", &self.fragments.len())
            .field("fallback_terms", &self.fallback_terms.len())
            .finish_non_exhaustive()
    }
}

impl NormalizedQuery {
    pub fn parse(input: &str) -> Self {
        let mut normalized: String = normalize(input)
            .chars()
            .filter(|character| !character.is_control())
            .collect();
        normalized = normalized.trim().to_owned();
        if normalized.chars().count() > MAX_QUERY_CHARS {
            normalized = normalized.chars().take(MAX_QUERY_CHARS).collect();
            normalized = normalized.trim_end().to_owned();
        }

        let terms: Vec<String> = normalized
            .split_whitespace()
            .map(ToOwned::to_owned)
            .collect();
        if terms.is_empty() {
            return Self {
                normalized,
                fragments: Vec::new(),
                fts_matcher: None,
                fallback_terms: Vec::new(),
                supplement_terms: Vec::new(),
            };
        }

        let mut fragments: Vec<String> = Vec::new();
        let mut seen_fragments: HashSet<String> = HashSet::new();
        let mut clauses: Vec<String> = Vec::new();
        let mut seen_clauses: HashSet<String> = HashSet::new();
        let mut fallback_terms: Vec<String> = Vec::new();
        let mut seen_fallback: HashSet<String> = HashSet::new();
        let mut supplement_terms: Vec<String> = Vec::new();
        let mut seen_supplement: HashSet<String> = HashSet::new();

        for term in &terms {
            let runs = split_runs(term);
            if runs.is_empty() {
                if seen_fallback.insert(term.clone()) {
                    fallback_terms.push(term.clone());
                }
                continue;
            }
            for run in runs {
                push_unique(run.text, &mut fragments, &mut seen_fragments);
                match run.kind {
                    RunKind::Cjk if run.text.chars().count() >= 2 => {
                        let phrase = quote_fts(&bigrams(run.text).join(" "));
                        if seen_clauses.insert(phrase.clone()) {
                            clauses.push(phrase);
                        }
                    }
                    RunKind::Cjk => {
                        push_unique(run.text, &mut fallback_terms, &mut seen_fallback);
                    }
                    RunKind::Word if run.text.chars().count() >= 2 => {
                        let prefix = format!("{}*", quote_fts(run.text));
                        if seen_clauses.insert(prefix.clone()) {
                            clauses.push(prefix);
                        }
                        push_unique(run.text, &mut supplement_terms, &mut seen_supplement);
                    }
                    RunKind::Word => {
                        push_unique(run.text, &mut fallback_terms, &mut seen_fallback);
                    }
                }
            }
        }

        Self {
            normalized,
            fragments,
            fts_matcher: (!clauses.is_empty()).then(|| clauses.join(" AND ")),
            fallback_terms,
            supplement_terms,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.fragments.is_empty() && self.fallback_terms.is_empty()
    }

    /// Normalized query text, used for ranking and diagnostics. Callers must
    /// never write it to a log or the database.
    pub fn normalized(&self) -> &str {
        &self.normalized
    }

    /// Searchable run fragments used by the Rust verifier and the LIKE
    /// supplement. Punctuation is a boundary, never part of a fragment.
    pub(crate) fn fragments(&self) -> &[String] {
        &self.fragments
    }

    pub(crate) fn fts_matcher(&self) -> Option<&str> {
        self.fts_matcher.as_deref()
    }

    pub(crate) fn fallback_terms(&self) -> &[String] {
        &self.fallback_terms
    }

    pub(crate) fn supplement_terms(&self) -> &[String] {
        &self.supplement_terms
    }
}

fn push_unique(value: &str, values: &mut Vec<String>, seen: &mut HashSet<String>) {
    if seen.insert(value.to_owned()) {
        values.push(value.to_owned());
    }
}

/// FTS5 string literal. Doubling quotes keeps user text as data even if a
/// future caller passes a run containing one.
fn quote_fts(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}

/// `LIKE ... ESCAPE '\'` pattern for a basename substring search.
pub(crate) fn like_contains_pattern(term: &str) -> String {
    let mut pattern = String::with_capacity(term.len() + 4);
    pattern.push('%');
    for character in term.chars() {
        match character {
            '\\' | '%' | '_' => {
                pattern.push('\\');
                pattern.push(character);
            }
            _ => pattern.push(character),
        }
    }
    pattern.push('%');
    pattern
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nfkc_and_lowercase() {
        assert_eq!(normalize("ＡＢＣ　１２３"), "abc 123");
        assert_eq!(normalize("Ｒｅｐｏｒｔ"), "report");
        assert_eq!(normalize("ﬁle"), "file");
        assert_eq!(normalize("㍿"), "株式会社");
        assert_eq!(normalize("ÄÖÜ"), "äöü");
    }

    #[test]
    fn cjk_bigrams_cover_han_kana_and_hangul() {
        assert_eq!(NameGrams::new("会议纪要").grams, "会议 议纪 纪要");
        assert_eq!(NameGrams::new("ひらがな").grams, "ひら らが がな");
        assert_eq!(NameGrams::new("カタカナ").grams, "カタ タカ カナ");
        assert_eq!(NameGrams::new("한국어").grams, "한국 국어");
        assert_eq!(NameGrams::new("会").grams, "");
        assert_eq!(NameGrams::new("会议").grams, "会议");
    }

    #[test]
    fn mixed_runs_and_punctuation_boundaries() {
        assert_eq!(
            NameGrams::new("2024年度_report-最终版.pdf").grams,
            "2024 年度 report 最终 终版 pdf"
        );
        assert_eq!(NameGrams::new("a_b").grams, "a b");
        assert_eq!(NameGrams::new("📄报告.txt").grams, "报告 txt");
        assert_eq!(NameGrams::new("   ").grams, "");
    }

    #[test]
    fn long_repeated_cjk_bigrams_keep_adjacency() {
        assert_eq!(NameGrams::new("会议会议").grams, "会议 议会 会议");
    }

    #[test]
    fn query_builds_quoted_phrases_and_prefixes() {
        let query = NormalizedQuery::parse("会议纪要");
        assert_eq!(query.fts_matcher(), Some("\"会议 议纪 纪要\""));
        assert!(query.fallback_terms().is_empty());

        let query = NormalizedQuery::parse("Report");
        assert_eq!(query.fts_matcher(), Some("\"report\"*"));
        assert_eq!(query.supplement_terms(), ["report"]);

        let query = NormalizedQuery::parse("报告2024");
        assert_eq!(query.fts_matcher(), Some("\"报告\" AND \"2024\"*"));
    }

    #[test]
    fn single_characters_and_symbols_use_fallback() {
        let query = NormalizedQuery::parse("会");
        assert_eq!(query.fts_matcher(), None);
        assert_eq!(query.fallback_terms(), ["会"]);

        let query = NormalizedQuery::parse("📄");
        assert_eq!(query.fts_matcher(), None);
        assert_eq!(query.fallback_terms(), ["📄"]);

        let query = NormalizedQuery::parse("a");
        assert_eq!(query.fts_matcher(), None);
        assert_eq!(query.fallback_terms(), ["a"]);
    }

    #[test]
    fn fts_syntax_is_data_not_syntax() {
        for input in [
            "\"",
            "\"会议\"",
            "*",
            "OR",
            "NOT",
            "NEAR",
            "(",
            ")",
            "a-b",
            "a%b",
            "a_b",
            "report OR delete",
            "会议 NEAR 纪要",
        ] {
            let query = NormalizedQuery::parse(input);
            if let Some(matcher) = query.fts_matcher() {
                assert!(
                    !matcher.contains(" OR ")
                        && !matcher.contains(" NOT ")
                        && !matcher.contains(" NEAR ")
                        && !matcher.contains('('),
                    "unsafe matcher for {input:?}: {matcher}"
                );
                assert!(matcher.split(" AND ").all(|clause| {
                    clause.starts_with('"') && (clause.ends_with('"') || clause.ends_with("\"*"))
                }));
            }
        }
        let query = NormalizedQuery::parse("\"会议\"");
        assert_eq!(query.fts_matcher(), Some("\"会议\""));
        assert_eq!(query.fragments(), ["会议"]);
    }

    #[test]
    fn query_truncation_and_control_characters() {
        let long = "会".repeat(100);
        let query = NormalizedQuery::parse(&long);
        assert_eq!(query.normalized().chars().count(), MAX_QUERY_CHARS);
        assert!(!query.is_empty());

        let query = NormalizedQuery::parse("会\u{0000}议");
        assert_eq!(query.normalized(), "会议");

        let query = NormalizedQuery::parse("   ");
        assert!(query.is_empty());
        assert_eq!(query.fts_matcher(), None);
    }

    #[test]
    fn like_patterns_escape_wildcards() {
        assert_eq!(like_contains_pattern("100%"), "%100\\%%");
        assert_eq!(like_contains_pattern("a_b"), "%a\\_b%");
        assert_eq!(like_contains_pattern("a\\b"), "%a\\\\b%");
    }

    #[test]
    fn query_debug_is_redacted() {
        let query = NormalizedQuery::parse("绝密文件");
        let debug = format!("{query:?}");
        assert!(!debug.contains("绝密"));
    }
}
