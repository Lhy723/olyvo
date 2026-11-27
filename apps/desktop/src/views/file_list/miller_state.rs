//! Pure, process-local state for Miller column layout.
//!
//! Widths are ratios rather than pixels so a pane can resize without losing
//! the user's chosen proportions. The state intentionally has no persistence:
//! it lives as long as the file-list view and is keyed by workbench tab.

use crate::session::TabId;
use std::collections::{BTreeMap, BTreeSet};

/// Every ancestor column keeps at least this share of the row.
pub(crate) const MIN_MILLER_ANCESTOR_RATIO: f32 = 0.20;
/// The current directory always keeps at least this share of the row.
pub(crate) const MIN_MILLER_CURRENT_RATIO: f32 = 0.30;
/// Two ancestors may occupy at most this much of the row.
pub(crate) const MAX_MILLER_ANCESTOR_TOTAL: f32 = 1.0 - MIN_MILLER_CURRENT_RATIO;

/// Width shares for the two optional ancestor columns. The current column is
/// always the remainder, so the three visible widths sum to one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct MillerColumnRatios {
    ancestors: [f32; 2],
}

impl Default for MillerColumnRatios {
    fn default() -> Self {
        Self {
            ancestors: [0.25, 0.25],
        }
    }
}

impl MillerColumnRatios {
    /// Sanitizes and clamps both stored shares. Non-finite input falls back to
    /// that column's default instead of poisoning layout with NaN.
    #[cfg(test)]
    pub(crate) fn new(ancestors: [f32; 2]) -> Self {
        let mut ratios = Self::default();
        ratios.set_ancestor_ratio(0, ancestors[0]);
        ratios.set_ancestor_ratio(1, ancestors[1]);
        ratios
    }

    pub(crate) fn ancestor_ratio(&self, index: usize) -> f32 {
        self.ancestors.get(index).copied().unwrap_or(0.0)
    }

    /// Width of the current-directory column when `ancestor_count` ancestor
    /// columns are visible (the view shows at most two).
    pub(crate) fn current_ratio(&self, ancestor_count: usize) -> f32 {
        let used = self
            .ancestors
            .iter()
            .take(ancestor_count.min(self.ancestors.len()))
            .sum::<f32>();
        1.0 - used
    }

    /// Moves one divider by a pointer delta measured against the row width.
    /// The other divider stays fixed and the current column never falls below
    /// [`MIN_MILLER_CURRENT_RATIO`].
    pub(crate) fn drag_ancestor_ratio(
        &mut self,
        index: usize,
        start_x: f32,
        cursor_x: f32,
        container_width: f32,
    ) -> bool {
        if index >= self.ancestors.len()
            || !start_x.is_finite()
            || !cursor_x.is_finite()
            || !container_width.is_finite()
            || container_width <= 0.0
        {
            return false;
        }
        let raw = self.ancestor_ratio(index) + (cursor_x - start_x) / container_width;
        self.set_ancestor_ratio(index, raw)
    }

    /// Clamps one ancestor share while preserving the other share. Returns
    /// whether the stored layout changed.
    pub(crate) fn set_ancestor_ratio(&mut self, index: usize, ratio: f32) -> bool {
        if index >= self.ancestors.len() {
            return false;
        }
        let other = self.ancestors[1 - index];
        let slot = &mut self.ancestors[index];
        let fallback = Self::default().ancestors[index];
        let requested = if ratio.is_finite() { ratio } else { fallback };
        let max = (MAX_MILLER_ANCESTOR_TOTAL - other).max(MIN_MILLER_ANCESTOR_RATIO);
        let clamped = requested.clamp(MIN_MILLER_ANCESTOR_RATIO, max);
        if (*slot - clamped).abs() <= f32::EPSILON {
            return false;
        }
        *slot = clamped;
        true
    }
}

/// Per-tab Miller layout memory. View-mode changes do not touch this map, so
/// returning from List/Grid/Gallery to Miller restores the same proportions.
#[derive(Debug, Default)]
pub(crate) struct MillerViewMemory {
    ratios_by_tab: BTreeMap<TabId, MillerColumnRatios>,
}

impl MillerViewMemory {
    pub(crate) fn ratios(&self, tab: TabId) -> MillerColumnRatios {
        self.ratios_by_tab.get(&tab).copied().unwrap_or_default()
    }

    pub(crate) fn set_ratios(&mut self, tab: TabId, ratios: MillerColumnRatios) -> bool {
        if self.ratios(tab) == ratios {
            return false;
        }
        self.ratios_by_tab.insert(tab, ratios);
        true
    }

    /// Closed tabs must not leave layout entries behind. Called on Miller
    /// renders with the store's current open-tab set.
    pub(crate) fn retain_open_tabs(&mut self, open_tabs: impl IntoIterator<Item = TabId>) {
        let open: BTreeSet<_> = open_tabs.into_iter().collect();
        self.ratios_by_tab.retain(|tab, _| open.contains(tab));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ancestor_drags_clamp_without_starving_the_current_column() {
        let mut ratios = MillerColumnRatios::default();
        assert!(ratios.drag_ancestor_ratio(0, 100.0, 180.0, 800.0));
        assert_eq!(ratios.ancestor_ratio(0), 0.35);
        assert_eq!(ratios.ancestor_ratio(1), 0.25);
        assert!((ratios.current_ratio(2) - 0.40).abs() < 1e-6);

        assert!(ratios.drag_ancestor_ratio(0, 100.0, -10_000.0, 800.0));
        assert_eq!(ratios.ancestor_ratio(0), MIN_MILLER_ANCESTOR_RATIO);
        assert_eq!(ratios.ancestor_ratio(1), 0.25);
        assert!(ratios.current_ratio(2) > MIN_MILLER_CURRENT_RATIO);

        ratios = MillerColumnRatios::default();
        assert!(ratios.drag_ancestor_ratio(0, 100.0, 10_000.0, 800.0));
        assert_eq!(ratios.ancestor_ratio(0), 0.45);
        assert_eq!(ratios.ancestor_ratio(1), 0.25);
        assert_eq!(ratios.current_ratio(2), MIN_MILLER_CURRENT_RATIO);
        assert!(!ratios.drag_ancestor_ratio(1, 100.0, 10_000.0, 800.0));

        ratios = MillerColumnRatios::default();
        assert!(ratios.drag_ancestor_ratio(1, 100.0, 10_000.0, 800.0));
        assert_eq!(ratios.ancestor_ratio(0), 0.25);
        assert_eq!(ratios.ancestor_ratio(1), 0.45);
        assert_eq!(ratios.current_ratio(2), MIN_MILLER_CURRENT_RATIO);

        assert!(!ratios.drag_ancestor_ratio(0, 100.0, f32::NAN, 800.0));
        assert!(!ratios.drag_ancestor_ratio(0, 100.0, 200.0, 0.0));
        assert_eq!(ratios.ancestor_ratio(0), 0.25);
    }

    #[test]
    fn non_finite_restored_ratios_fall_back_to_safe_defaults() {
        let ratios = MillerColumnRatios::new([f32::INFINITY, f32::NEG_INFINITY]);
        assert_eq!(ratios, MillerColumnRatios::default());
        assert_eq!(ratios.current_ratio(0), 1.0);
        assert_eq!(ratios.current_ratio(1), 0.75);
    }

    #[test]
    fn ratios_restore_when_returning_to_a_tab_and_closed_tabs_are_forgotten() {
        let first = TabId(1);
        let second = TabId(2);
        let mut memory = MillerViewMemory::default();
        let first_layout = MillerColumnRatios::new([0.31, 0.22]);
        let second_layout = MillerColumnRatios::new([0.24, 0.34]);

        assert!(memory.set_ratios(first, first_layout));
        assert!(memory.set_ratios(second, second_layout));
        assert_eq!(memory.ratios(first), first_layout);
        assert_eq!(memory.ratios(second), second_layout);

        // A view-mode round trip re-renders and prunes, but must not reset an
        // open tab's layout.
        memory.retain_open_tabs([first, second]);
        assert_eq!(memory.ratios(first), first_layout);
        assert_eq!(memory.ratios(second), second_layout);

        memory.retain_open_tabs([first]);
        assert_eq!(memory.ratios(first), first_layout);
        assert_eq!(memory.ratios(second), MillerColumnRatios::default());
    }
}
