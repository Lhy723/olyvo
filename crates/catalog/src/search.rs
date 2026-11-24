//! Search over the local filename index.
//!
//! The FTS5 expression is built only from quoted phases and quoted prefixes in
//! [`crate::grams`]; raw input never reaches MATCH. A bounded, interruptible
//! `LIKE` pass covers single CJK characters, symbols/emoji, short terms and
//! low-hit ASCII queries that a token-prefix index cannot express. Every
//! candidate is verified against the normalized basename before ranking, so an
//! FTS prefix false positive never reaches the caller.

use crate::{
    CancelToken, Catalog, CatalogError,
    db::now_unix,
    grams::{NormalizedQuery, basename, like_contains_pattern, normalize},
};
use rusqlite::{
    Connection,
    types::Value,
    {ErrorCode, params, params_from_iter},
};
use std::{
    cmp::Ordering,
    collections::HashMap,
    sync::mpsc::{self, RecvTimeoutError},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

/// Maximum returned results, matching the presentation cap.
pub const MAX_RESULTS: usize = 200;
/// Maximum bm25 candidates re-ranked in Rust.
pub const MAX_CANDIDATES: usize = 500;
/// Hard ceiling for rows inspected by one `LIKE` pass.
pub const LIKE_SCAN_LIMIT: i64 = 20_000;
/// An account index older than this makes the result banner stale.
pub const STALE_ACCOUNT_AGE_SECS: i64 = 7 * 24 * 60 * 60;

/// One search execution's bounds and filters. Defaults are safe for the UI
/// path.
///
/// The filter fields are optional and ANDed together. They are applied inside
/// the candidate SQL (bound parameters only), never after the fact, so a filter
/// can neither hide rows behind `limit` nor turn a match into a miss.
#[derive(Debug, Clone)]
pub struct SearchOptions {
    pub limit: usize,
    pub candidate_limit: usize,
    /// Overall FTS/candidate budget; cancellation is also checked inside it.
    pub query_budget: Duration,
    /// Budget for one bounded `LIKE` pass.
    pub fallback_budget: Duration,
    pub cancel: CancelToken,
    /// Exact account (rclone remote) name.
    pub account: Option<String>,
    /// File extensions, case-insensitive and without the leading dot. Several
    /// values match any of them (`pdf` or `png`).
    pub extensions: Vec<String>,
    /// Smallest file size to keep; rows with an unknown size are dropped.
    pub min_bytes: Option<u64>,
    /// Largest file size to keep; rows with an unknown size are dropped.
    pub max_bytes: Option<u64>,
    /// Oldest modification time to keep (unix seconds, inclusive).
    pub modified_after: Option<i64>,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            limit: MAX_RESULTS,
            candidate_limit: MAX_CANDIDATES,
            query_budget: Duration::from_secs(2),
            fallback_budget: Duration::from_millis(100),
            cancel: CancelToken::new(),
            account: None,
            extensions: Vec::new(),
            min_bytes: None,
            max_bytes: None,
            modified_after: None,
        }
    }
}

impl SearchOptions {
    pub fn with_cancel(cancel: CancelToken) -> Self {
        Self {
            cancel,
            ..Self::default()
        }
    }

    /// Folds the tokens lifted from the query text into these options and
    /// normalizes the extension list.
    ///
    /// Fields and tokens describe the same dimensions, so they merge instead of
    /// replacing each other: extensions union, size and time bounds keep the
    /// stricter end, and an explicitly set `account` wins over `in:`.
    pub fn with_query_filters(&self, tokens: &[QueryFilterToken]) -> Self {
        let mut options = self.clone();
        for token in tokens {
            match &token.filter {
                QueryFilter::Account(account) => {
                    options.account.get_or_insert_with(|| account.clone());
                }
                QueryFilter::Extensions(extensions) => {
                    options.extensions.extend(extensions.iter().cloned())
                }
                QueryFilter::MinBytes(min) => {
                    options.min_bytes =
                        Some(options.min_bytes.map_or(*min, |current| current.max(*min)));
                }
                QueryFilter::MaxBytes(max) => {
                    options.max_bytes =
                        Some(options.max_bytes.map_or(*max, |current| current.min(*max)));
                }
                QueryFilter::ModifiedAfter { since, .. } => {
                    options.modified_after = Some(
                        options
                            .modified_after
                            .map_or(*since, |current| current.max(*since)),
                    );
                }
            }
        }
        options.extensions = normalize_extensions(std::mem::take(&mut options.extensions));
        options
    }

    /// Filter predicates appended to both candidate queries.
    fn sql_filters(&self) -> SqlFilters {
        let mut clauses = String::new();
        let mut values = Vec::new();
        if let Some(account) = &self.account {
            clauses.push_str("\n    AND a.rclone_name = ?");
            values.push(Value::Text(account.clone()));
        }
        if !self.extensions.is_empty() {
            clauses.push_str("\n    AND (");
            for (position, extension) in self.extensions.iter().enumerate() {
                if position > 0 {
                    clauses.push_str(" OR ");
                }
                clauses.push_str("e.path LIKE ? ESCAPE '\\'");
                values.push(Value::Text(like_suffix_pattern(extension)));
            }
            clauses.push(')');
        }
        // A comparison against NULL is NULL, so rows with an unknown size or
        // modification time drop out of a filtered search instead of sneaking
        // past the bound as if they satisfied it.
        if let Some(min) = self.min_bytes {
            clauses.push_str("\n    AND e.size_bytes >= ?");
            values.push(Value::Integer(i64::try_from(min).unwrap_or(i64::MAX)));
        }
        if let Some(max) = self.max_bytes {
            clauses.push_str("\n    AND e.size_bytes <= ?");
            values.push(Value::Integer(i64::try_from(max).unwrap_or(i64::MAX)));
        }
        if let Some(after) = self.modified_after {
            clauses.push_str("\n    AND e.modified_at >= ?");
            values.push(Value::Integer(after));
        }
        SqlFilters { clauses, values }
    }
}

/// Bound predicates for the search filters, shared by both candidate queries.
struct SqlFilters {
    clauses: String,
    values: Vec<Value>,
}

/// One `key:value` filter lifted out of the query text.
///
/// Carriers: the ⌘K palette writes these tokens into the query when a chip is
/// toggled, while the CLI sets the matching [`SearchOptions`] fields directly.
/// Both land on the same SQL predicates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryFilterKey {
    /// `ext:pdf,png`
    Extensions,
    /// `size:>10mb`, `size:<1mb`
    Size,
    /// `in:<account>`
    Account,
    /// `after:7d`, `after:30d`
    After,
}

/// The value a single [`QueryFilterToken`] carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryFilter {
    Account(String),
    /// Lowercased, without the leading dot, in typed order.
    Extensions(Vec<String>),
    MinBytes(u64),
    MaxBytes(u64),
    /// Inclusive lower bound on `modified_at`, plus the day span it came from
    /// so the UI can label it `7 天内` again.
    ModifiedAfter {
        since: i64,
        days: u32,
    },
}

impl QueryFilter {
    pub fn key(&self) -> QueryFilterKey {
        match self {
            Self::Account(_) => QueryFilterKey::Account,
            Self::Extensions(_) => QueryFilterKey::Extensions,
            Self::MinBytes(_) | Self::MaxBytes(_) => QueryFilterKey::Size,
            Self::ModifiedAfter { .. } => QueryFilterKey::After,
        }
    }
}

/// A filter token exactly as it appeared in the query, plus its parsed value.
/// `raw` is what the palette removes when the user dismisses the pill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryFilterToken {
    pub raw: String,
    pub filter: QueryFilter,
}

impl QueryFilterToken {
    pub fn key(&self) -> QueryFilterKey {
        self.filter.key()
    }
}

/// Byte multipliers for the size syntax, largest first so `find` cannot match
/// `b` for `mb` (the unit string is compared whole, not by prefix).
const SIZE_UNITS: [(&str, u64); 4] = [
    ("tb", 1024 * 1024 * 1024 * 1024),
    ("gb", 1024 * 1024 * 1024),
    ("mb", 1024 * 1024),
    ("kb", 1024),
];
/// Longest day span the `after:` syntax accepts, in days (ten years).
const MAX_AFTER_DAYS: i64 = 3_650;

/// Splits a query into the plain text and the `ext:`/`size:`/`in:`/`after:`
/// tokens that narrow it.
///
/// The returned text keeps the original whitespace of the non-filter parts and
/// still contains every token that did not parse, so unknown `key:value` input
/// stays an ordinary search term. Parsing happens before the FTS grammar, which
/// also keeps filter tokens out of [`crate::grams::MAX_QUERY_CHARS`] truncation.
pub fn parse_query_filters(input: &str) -> (String, Vec<QueryFilterToken>) {
    let now = now_unix();
    let mut keyword = String::with_capacity(input.len());
    let mut tokens = Vec::new();
    let mut cursor = 0;
    for (start, end) in token_spans(input) {
        let Some(filter) = parse_filter_token(&input[start..end], now) else {
            continue;
        };
        keyword.push_str(&input[cursor..start]);
        tokens.push(QueryFilterToken {
            raw: input[start..end].to_owned(),
            filter,
        });
        cursor = end;
    }
    keyword.push_str(&input[cursor..]);
    (keyword.trim().to_owned(), tokens)
}

/// Byte ranges of the whitespace-separated tokens, keeping a `"quoted value"`
/// (as in `in:"shared drive"`) in one piece.
fn token_spans(input: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut start: Option<usize> = None;
    let mut quoted = false;
    for (offset, character) in input.char_indices() {
        match character {
            '"' => {
                quoted = !quoted;
                start.get_or_insert(offset);
            }
            character if character.is_whitespace() && !quoted => {
                if let Some(from) = start.take() {
                    spans.push((from, offset));
                }
            }
            _ => {
                start.get_or_insert(offset);
            }
        }
    }
    if let Some(from) = start {
        spans.push((from, input.len()));
    }
    spans
}

fn parse_filter_token(raw: &str, now: i64) -> Option<QueryFilter> {
    let (key, value) = raw.split_once(':')?;
    let value = unquote(value).trim();
    if value.is_empty() {
        return None;
    }
    match key.trim().to_ascii_lowercase().as_str() {
        "ext" => {
            let extensions = collect_extensions(value);
            (!extensions.is_empty()).then_some(QueryFilter::Extensions(extensions))
        }
        "size" => parse_size_predicate(value),
        "in" => Some(QueryFilter::Account(value.to_owned())),
        "after" => parse_after_predicate(value, now),
        _ => None,
    }
}

fn unquote(value: &str) -> &str {
    let trimmed = value.trim();
    trimmed
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(trimmed)
}

/// `pdf, .PNG` -> `["pdf", "png"]`. Empty and whitespace-only entries vanish;
/// `..pdf` keeps its second dot because that is part of the name, not a prefix.
fn collect_extensions(value: &str) -> Vec<String> {
    let mut extensions: Vec<String> = Vec::new();
    for candidate in value.split(',') {
        let Some(extension) = normalize_extension(candidate) else {
            continue;
        };
        if !extensions.contains(&extension) {
            extensions.push(extension);
        }
    }
    extensions
}

fn normalize_extension(value: &str) -> Option<String> {
    let trimmed = unquote(value).trim_start_matches('.').trim();
    (!trimmed.is_empty()).then(|| trimmed.to_lowercase())
}

fn normalize_extensions(extensions: Vec<String>) -> Vec<String> {
    let mut normalized: Vec<String> = Vec::with_capacity(extensions.len());
    for extension in extensions {
        let Some(extension) = normalize_extension(&extension) else {
            continue;
        };
        if !normalized.contains(&extension) {
            normalized.push(extension);
        }
    }
    normalized
}

/// Parses `10mb`, `1.5gb`, `512kb`, `900b` or a bare byte count.
///
/// Shared with the CLI so `--min-size 10mb` and `size:>10mb` can never drift
/// apart. A unitless number is bytes; `b` is accepted as an explicit suffix.
pub fn parse_size(text: &str) -> Option<u64> {
    let text = text.trim();
    let split = text
        .find(|character: char| !(character.is_ascii_digit() || character == '.'))
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let value: f64 = number.parse().ok()?;
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    let unit = unit.trim().to_ascii_lowercase();
    let multiplier = if unit.is_empty() || unit == "b" {
        1
    } else {
        SIZE_UNITS
            .iter()
            .find(|(name, _)| *name == unit)
            .map(|(_, multiplier)| *multiplier)?
    };
    let bytes = value * multiplier as f64;
    (bytes >= 0.0 && bytes <= u64::MAX as f64).then_some(bytes.round() as u64)
}

fn parse_size_predicate(value: &str) -> Option<QueryFilter> {
    let value = value.trim();
    if let Some(rest) = value.strip_prefix(">=") {
        return parse_size(rest).map(QueryFilter::MinBytes);
    }
    if let Some(rest) = value.strip_prefix("<=") {
        return parse_size(rest).map(QueryFilter::MaxBytes);
    }
    if let Some(rest) = value.strip_prefix('>') {
        return parse_size(rest).map(QueryFilter::MinBytes);
    }
    if let Some(rest) = value.strip_prefix('<') {
        return parse_size(rest).map(QueryFilter::MaxBytes);
    }
    // A bare size reads as a lower bound: `size:10mb` is "bigger than 10 MB".
    parse_size(value).map(QueryFilter::MinBytes)
}

fn parse_after_predicate(value: &str, now: i64) -> Option<QueryFilter> {
    let text = value.trim().to_ascii_lowercase();
    let split = text
        .find(|character: char| !character.is_ascii_digit())
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let amount: i64 = number.parse().ok()?;
    let days = match unit.trim() {
        "" | "d" => amount,
        "w" => amount.checked_mul(7)?,
        _ => return None,
    };
    if days <= 0 || days > MAX_AFTER_DAYS {
        return None;
    }
    let seconds = days.checked_mul(86_400)?;
    Some(QueryFilter::ModifiedAfter {
        since: now.saturating_sub(seconds),
        days: u32::try_from(days).ok()?,
    })
}

/// Match quality used for the Rust-side re-rank.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RankTier {
    Exact,
    Prefix,
    TokenPrefix,
    Substring,
}

impl RankTier {
    fn rank(self) -> u8 {
        match self {
            Self::Exact => 0,
            Self::Prefix => 1,
            Self::TokenPrefix => 2,
            Self::Substring => 3,
        }
    }
}

/// One verified search result. `path`/`name` are sensitive; never log them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub entry_id: i64,
    pub account_id: i64,
    pub account: String,
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub size_bytes: Option<u64>,
    pub modified_at: Option<i64>,
    pub indexed_at: i64,
    pub tier: RankTier,
}

/// Search outcome plus the flags the UI needs for stale/partial banners.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchResponse {
    pub hits: Vec<SearchHit>,
    /// The candidate cap, result cap, LIKE row cap or a budget stopped the
    /// scan, so this list may be incomplete.
    pub truncated: bool,
    /// At least one bounded `LIKE` pass ran.
    pub fallback_used: bool,
    /// The caller cancelled; rows already collected are still returned.
    pub cancelled: bool,
    /// Some indexed account is running/partial/cancelled/error.
    pub partial: bool,
    /// An account with rows has never completed a scan, or is older than
    /// [`STALE_ACCOUNT_AGE_SECS`].
    pub stale: bool,
}

impl SearchResponse {
    fn empty() -> Self {
        Self {
            hits: Vec::new(),
            truncated: false,
            fallback_used: false,
            cancelled: false,
            partial: false,
            stale: false,
        }
    }
}

struct Candidate {
    entry_id: i64,
    account_id: i64,
    account: String,
    path: String,
    name: String,
    normalized_name: String,
    is_dir: bool,
    size_bytes: Option<u64>,
    modified_at: Option<i64>,
    indexed_at: i64,
    tier: RankTier,
}

impl Catalog {
    pub fn search(
        &self,
        query: &str,
        options: &SearchOptions,
    ) -> Result<SearchResponse, CatalogError> {
        self.reader.search(query, options)
    }
}

impl crate::CatalogReader {
    /// Searches the local index. Never triggers a scan, refresh or network
    /// request.
    pub fn search(
        &self,
        query: &str,
        options: &SearchOptions,
    ) -> Result<SearchResponse, CatalogError> {
        // Filter tokens are lifted first: they never reach the FTS grammar, and
        // the caller's own filter fields merge with them into one set of SQL
        // predicates.
        let (keyword, tokens) = parse_query_filters(query);
        let options = options.with_query_filters(&tokens);
        let parsed = NormalizedQuery::parse(&keyword);
        if parsed.is_empty() || options.limit == 0 {
            return Ok(SearchResponse::empty());
        }
        let limit = options.limit.min(MAX_RESULTS);
        let candidate_limit = options
            .candidate_limit
            .clamp(limit, MAX_CANDIDATES.max(limit));
        let cancel = &options.cancel;
        let filters = options.sql_filters();

        let (partial, stale) = self.freshness_flags()?;
        if cancel.is_cancelled() {
            return Ok(SearchResponse {
                cancelled: true,
                partial,
                stale,
                ..SearchResponse::empty()
            });
        }

        let mut truncated = false;
        let mut fallback_used = false;
        let mut candidates: Vec<Candidate> = Vec::new();

        if let Some(matcher) = parsed.fts_matcher() {
            let (rows, hit_cap, was_interrupted) = self.fts_candidates(
                matcher,
                parsed.fallback_terms(),
                candidate_limit,
                options.query_budget,
                cancel,
                &filters,
            )?;
            truncated |= hit_cap || was_interrupted;
            candidates.extend(rows);
        }

        let has_matcher = parsed.fts_matcher().is_some();
        if !has_matcher && !parsed.fallback_terms().is_empty() {
            fallback_used = true;
            let (rows, hit_cap, was_interrupted) = self.like_candidates(
                parsed.fallback_terms(),
                options.fallback_budget,
                cancel,
                &filters,
            )?;
            truncated |= hit_cap || was_interrupted;
            candidates.extend(rows);
        } else if has_matcher
            && !parsed.supplement_terms().is_empty()
            && candidates.len() < limit
            && !cancel.is_cancelled()
        {
            // Token-prefix matching cannot see a substring in the middle of a
            // word; when the candidate set is below the display cap, supplement
            // it with a bounded substring pass over the whole query terms.
            fallback_used = true;
            let (rows, hit_cap, was_interrupted) = self.like_candidates(
                parsed.fragments(),
                options.fallback_budget,
                cancel,
                &filters,
            )?;
            truncated |= hit_cap || was_interrupted;
            candidates.extend(rows);
        }

        let mut unique: HashMap<i64, Candidate> = HashMap::with_capacity(candidates.len());
        for candidate in candidates {
            unique.entry(candidate.entry_id).or_insert(candidate);
        }
        let mut verified: Vec<Candidate> = unique
            .into_values()
            .filter(|candidate| {
                parsed
                    .fragments()
                    .iter()
                    .all(|fragment| candidate.normalized_name.contains(fragment))
            })
            .collect();
        for candidate in &mut verified {
            candidate.tier = tier_for(parsed.fragments(), &candidate.normalized_name);
        }
        let total = verified.len();
        verified.sort_by(compare_candidates);
        verified.truncate(limit);

        let hits = verified
            .into_iter()
            .map(|candidate| SearchHit {
                tier: candidate.tier,
                entry_id: candidate.entry_id,
                account_id: candidate.account_id,
                account: candidate.account,
                path: candidate.path,
                name: candidate.name,
                is_dir: candidate.is_dir,
                size_bytes: candidate.size_bytes,
                modified_at: candidate.modified_at,
                indexed_at: candidate.indexed_at,
            })
            .collect();

        Ok(SearchResponse {
            hits,
            truncated: truncated || total > limit,
            fallback_used,
            cancelled: cancel.is_cancelled(),
            partial,
            stale,
        })
    }

    /// Index freshness flags shared by search and the recent-files view.
    pub(crate) fn freshness_flags(&self) -> Result<(bool, bool), CatalogError> {
        let partial: bool = self.read().query_row(
            "SELECT EXISTS(
                 SELECT 1 FROM accounts
                 WHERE entry_count > 0
                   AND scan_status NOT IN ('complete', 'never')
             )",
            [],
            |row| row.get(0),
        )?;
        let stale_threshold = now_unix().saturating_sub(STALE_ACCOUNT_AGE_SECS);
        let stale: bool = self.read().query_row(
            "SELECT EXISTS(
                 SELECT 1 FROM accounts
                 WHERE entry_count > 0
                   AND (last_scan_finished_at IS NULL OR last_scan_finished_at < ?1)
             )",
            params![stale_threshold],
            |row| row.get(0),
        )?;
        Ok((partial, stale))
    }

    fn fts_candidates(
        &self,
        matcher: &str,
        fallback_terms: &[String],
        candidate_limit: usize,
        budget: Duration,
        cancel: &CancelToken,
        filters: &SqlFilters,
    ) -> Result<(Vec<Candidate>, bool, bool), CatalogError> {
        let mut sql = String::from(
            "SELECT e.id, e.account_id, a.rclone_name, e.path, e.is_dir,
                    e.size_bytes, e.modified_at, e.indexed_at
             FROM entries_fts
             JOIN entries e ON e.id = entries_fts.rowid
             JOIN accounts a ON a.id = e.account_id
             WHERE entries_fts MATCH ?",
        );
        let mut values = vec![Value::Text(matcher.to_owned())];
        for term in fallback_terms {
            push_like_predicate(&mut sql, &mut values, term);
        }
        // Filters precede LIMIT so the cap counts matching rows, not rows that
        // a later pass would have discarded.
        sql.push_str(&filters.clauses);
        values.extend(filters.values.iter().cloned());
        sql.push_str("\n ORDER BY bm25(entries_fts) LIMIT ?");
        values.push(Value::Integer((candidate_limit as i64).saturating_add(1)));

        let guard = InterruptGuard::new(self.read(), cancel, budget);
        let mut statement = self.read().prepare(&sql)?;
        let mut rows = match statement.query(params_from_iter(values.iter())) {
            Ok(rows) => rows,
            Err(error) if is_interrupted(&error) => {
                drop(guard);
                consume_pending_interrupt(self.read());
                return Ok((Vec::new(), false, true));
            }
            Err(error) => return Err(error.into()),
        };
        let mut candidates = Vec::new();
        let mut interrupted = false;
        loop {
            match rows.next() {
                Ok(Some(row)) => candidates.push(map_candidate(row)?),
                Ok(None) => break,
                Err(error) if is_interrupted(&error) => {
                    interrupted = true;
                    break;
                }
                Err(error) => return Err(error.into()),
            }
        }
        let hit_cap = candidates.len() > candidate_limit;
        candidates.truncate(candidate_limit);
        drop(rows);
        drop(statement);
        drop(guard);
        consume_pending_interrupt(self.read());
        Ok((candidates, hit_cap, interrupted))
    }

    fn like_candidates(
        &self,
        terms: &[String],
        budget: Duration,
        cancel: &CancelToken,
        filters: &SqlFilters,
    ) -> Result<(Vec<Candidate>, bool, bool), CatalogError> {
        let mut sql = String::from(
            "SELECT e.id, e.account_id, a.rclone_name, e.path, e.is_dir,
                    e.size_bytes, e.modified_at, e.indexed_at
             FROM entries e
             JOIN accounts a ON a.id = e.account_id
             WHERE 1 = 1",
        );
        let mut values = Vec::with_capacity(terms.len() + 1);
        for term in terms {
            push_like_predicate(&mut sql, &mut values, term);
        }
        sql.push_str(&filters.clauses);
        values.extend(filters.values.iter().cloned());
        sql.push_str("\n LIMIT ?");
        values.push(Value::Integer(LIKE_SCAN_LIMIT.saturating_add(1)));

        let guard = InterruptGuard::new(self.read(), cancel, budget);
        let mut statement = self.read().prepare(&sql)?;
        let mut rows = match statement.query(params_from_iter(values.iter())) {
            Ok(rows) => rows,
            Err(error) if is_interrupted(&error) => {
                drop(guard);
                consume_pending_interrupt(self.read());
                return Ok((Vec::new(), false, true));
            }
            Err(error) => return Err(error.into()),
        };
        let mut candidates = Vec::new();
        let mut interrupted = false;
        loop {
            match rows.next() {
                Ok(Some(row)) => candidates.push(map_candidate(row)?),
                Ok(None) => break,
                Err(error) if is_interrupted(&error) => {
                    interrupted = true;
                    break;
                }
                Err(error) => return Err(error.into()),
            }
        }
        let hit_cap = candidates.len() as i64 > LIKE_SCAN_LIMIT;
        if hit_cap {
            candidates.truncate(LIKE_SCAN_LIMIT as usize);
        }
        drop(rows);
        drop(statement);
        drop(guard);
        consume_pending_interrupt(self.read());
        Ok((candidates, hit_cap, interrupted))
    }
}

/// Matches either the raw account-relative path or the sparse normalized
/// basename. The raw path covers names normalization leaves unchanged; the
/// normalized key covers full-width/compatibility/case variants. The Rust
/// verifier then requires every fragment in the basename itself.
fn push_like_predicate(sql: &mut String, values: &mut Vec<Value>, term: &str) {
    sql.push_str(" AND (e.path LIKE ? ESCAPE '\\' OR e.normalized_name LIKE ? ESCAPE '\\')");
    let pattern = like_contains_pattern(term);
    values.push(Value::Text(pattern.clone()));
    values.push(Value::Text(pattern));
}

/// `LIKE ... ESCAPE '\'` pattern matching a path that ends in `.<extension>`.
///
/// SQLite's default `LIKE` folds ASCII case, so `%.pdf` matches `Scan.PDF`
/// while the extension itself stays a bound parameter: a value shaped like
/// `'; DROP TABLE entries; --` is a literal pattern that matches nothing.
fn like_suffix_pattern(extension: &str) -> String {
    let mut pattern = String::with_capacity(extension.len() + 3);
    pattern.push_str("%.");
    for character in extension.chars() {
        match character {
            '\\' | '%' | '_' => {
                pattern.push('\\');
                pattern.push(character);
            }
            _ => pattern.push(character),
        }
    }
    pattern
}

fn map_candidate(row: &rusqlite::Row<'_>) -> rusqlite::Result<Candidate> {
    let path: String = row.get(3)?;
    let name = basename(&path).to_owned();
    let normalized_name = normalize(&name);
    Ok(Candidate {
        entry_id: row.get(0)?,
        account_id: row.get(1)?,
        account: row.get(2)?,
        path,
        name,
        normalized_name,
        is_dir: row.get::<_, i64>(4)? != 0,
        size_bytes: row
            .get::<_, Option<i64>>(5)?
            .and_then(|value| u64::try_from(value).ok()),
        modified_at: row.get(6)?,
        indexed_at: row.get(7)?,
        tier: RankTier::Substring,
    })
}

fn compare_candidates(left: &Candidate, right: &Candidate) -> Ordering {
    left.tier
        .rank()
        .cmp(&right.tier.rank())
        .then_with(|| match (left.modified_at, right.modified_at) {
            (Some(left_modified), Some(right_modified)) => right_modified.cmp(&left_modified),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        })
        .then_with(|| left.path.cmp(&right.path))
}

fn tier_for(terms: &[String], normalized_name: &str) -> RankTier {
    let Some(query) = terms.first() else {
        return RankTier::Substring;
    };
    if normalized_name == query {
        RankTier::Exact
    } else if normalized_name.starts_with(query) {
        RankTier::Prefix
    } else if normalized_name
        .split(|character: char| !character.is_alphanumeric())
        .any(|token| !token.is_empty() && token.starts_with(query))
    {
        RankTier::TokenPrefix
    } else {
        RankTier::Substring
    }
}

fn is_interrupted(error: &rusqlite::Error) -> bool {
    matches!(
        error,
        rusqlite::Error::SqliteFailure(code, _) if code.code == ErrorCode::OperationInterrupted
    )
}

/// Stops an in-flight SQLite statement when the caller cancels or the budget
/// expires. `Drop` always stops and joins the watcher so no later query on the
/// connection can be interrupted by a stale deadline.
struct InterruptGuard {
    finish: Option<mpsc::Sender<()>>,
    watcher: Option<JoinHandle<()>>,
}

impl InterruptGuard {
    fn new(connection: &Connection, cancel: &CancelToken, budget: Duration) -> Self {
        let handle = connection.get_interrupt_handle();
        let cancel = cancel.clone();
        let (finish, finished) = mpsc::channel();
        let deadline = Instant::now() + budget;
        let watcher = thread::spawn(move || {
            loop {
                match finished.recv_timeout(Duration::from_millis(5)) {
                    Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
                    Err(RecvTimeoutError::Timeout) => {
                        if cancel.is_cancelled() || Instant::now() >= deadline {
                            handle.interrupt();
                            break;
                        }
                    }
                }
            }
        });
        Self {
            finish: Some(finish),
            watcher: Some(watcher),
        }
    }
}

impl Drop for InterruptGuard {
    fn drop(&mut self) {
        if let Some(finish) = self.finish.take() {
            let _ = finish.send(());
        }
        if let Some(watcher) = self.watcher.take() {
            let _ = watcher.join();
        }
    }
}

/// Consumes a pending interrupt issued just after a statement finished, so the
/// next query on the connection is not aborted by a stale deadline.
fn consume_pending_interrupt(connection: &Connection) {
    let _ = connection.execute_batch("SELECT 1;");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiers_order_exact_prefix_token_then_substring() {
        let terms = vec!["report".to_owned()];
        assert_eq!(tier_for(&terms, "report"), RankTier::Exact);
        assert_eq!(tier_for(&terms, "report.pdf"), RankTier::Prefix);
        assert_eq!(tier_for(&terms, "2024-report.pdf"), RankTier::TokenPrefix);
        assert_eq!(tier_for(&terms, "myreport.pdf"), RankTier::Substring);

        let chinese = vec!["会议".to_owned()];
        assert_eq!(tier_for(&chinese, "会议纪要"), RankTier::Prefix);
        assert_eq!(tier_for(&chinese, "年度会议纪要"), RankTier::Substring);
    }

    #[test]
    fn rank_tiers_are_ordered() {
        assert!(RankTier::Exact < RankTier::Prefix);
        assert!(RankTier::Prefix < RankTier::TokenPrefix);
        assert!(RankTier::TokenPrefix < RankTier::Substring);
    }

    #[test]
    fn candidate_ordering_is_path_only_for_stability() {
        let candidate = |path: &str| Candidate {
            entry_id: 1,
            account_id: 1,
            account: "a".to_owned(),
            path: path.to_owned(),
            name: basename(path).to_owned(),
            normalized_name: normalize(basename(path)),
            is_dir: false,
            size_bytes: None,
            modified_at: None,
            indexed_at: 0,
            tier: RankTier::Substring,
        };
        assert_eq!(
            compare_candidates(&candidate("a"), &candidate("b")),
            Ordering::Less
        );
    }
}
