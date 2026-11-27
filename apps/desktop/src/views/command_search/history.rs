//! Process-local search history. This module intentionally contains no file,
//! database, settings or journal access; dropping the overlay destroys it.

const MAX_SEARCH_HISTORY: usize = 8;

#[derive(Debug, Default)]
pub(super) struct SearchHistory {
    /// Newest first. Duplicates are moved to the front rather than appended.
    entries: Vec<String>,
    /// `None` means the user is editing a fresh/empty query.
    cursor: Option<usize>,
}

impl SearchHistory {
    pub(super) fn record(&mut self, query: &str) {
        let query = query.trim();
        if query.is_empty() {
            return;
        }
        self.entries.retain(|entry| entry != query);
        self.entries.insert(0, query.to_owned());
        self.entries.truncate(MAX_SEARCH_HISTORY);
        self.cursor = None;
    }

    /// ArrowUp: newest first, then progressively older entries.
    pub(super) fn previous(&mut self) -> Option<String> {
        if self.entries.is_empty() {
            return None;
        }
        let index = self.cursor.map_or(0, |cursor| {
            cursor.saturating_add(1).min(self.entries.len() - 1)
        });
        self.cursor = Some(index);
        self.entries.get(index).cloned()
    }

    /// ArrowDown: newer entries, then an empty query for fresh typing.
    pub(super) fn next(&mut self) -> Option<String> {
        let index = self.cursor?;
        if index == 0 {
            self.cursor = None;
            return Some(String::new());
        }
        let index = index - 1;
        self.cursor = Some(index);
        self.entries.get(index).cloned()
    }

    pub(super) fn reset_cursor(&mut self) {
        self.cursor = None;
    }
}

#[cfg(test)]
mod tests {
    use super::SearchHistory;

    #[test]
    fn history_deduplicates_and_keeps_only_the_eight_newest_queries() {
        let mut history = SearchHistory::default();
        for index in 0..12 {
            history.record(&format!("query-{index}"));
        }
        history.record("query-11");
        assert_eq!(history.previous().as_deref(), Some("query-11"));
        assert_eq!(history.previous().as_deref(), Some("query-10"));
        assert_eq!(history.previous().as_deref(), Some("query-9"));
        assert_eq!(history.previous().as_deref(), Some("query-8"));
        assert_eq!(history.previous().as_deref(), Some("query-7"));
        assert_eq!(history.previous().as_deref(), Some("query-6"));
        assert_eq!(history.previous().as_deref(), Some("query-5"));
        assert_eq!(history.previous().as_deref(), Some("query-4"));
        // Oldest entry is clamped; query-3 and older were evicted.
        assert_eq!(history.previous().as_deref(), Some("query-4"));
    }

    #[test]
    fn arrow_navigation_wraps_to_a_fresh_empty_query() {
        let mut history = SearchHistory::default();
        history.record("older");
        history.record("newest");
        assert_eq!(history.previous().as_deref(), Some("newest"));
        assert_eq!(history.previous().as_deref(), Some("older"));
        assert_eq!(history.next().as_deref(), Some("newest"));
        assert_eq!(history.next().as_deref(), Some(""));
        assert_eq!(history.next(), None);
        history.record("   ");
        assert_eq!(history.previous().as_deref(), Some("newest"));
        history.reset_cursor();
        assert_eq!(history.previous().as_deref(), Some("newest"));
    }

    #[test]
    fn history_module_has_no_file_io_surface() {
        let source = include_str!("history.rs");
        let implementation = source
            .split("#[cfg(test)]")
            .next()
            .expect("history implementation precedes tests");
        assert!(!implementation.contains("std::fs"));
        assert!(!implementation.contains("File::"));
        assert!(!implementation.contains("save_"));
        assert!(!implementation.contains("load_"));
    }
}
