use crate::session::TabId;
use crate::views::format::{format_modified_short, human_bytes, kind_icon_and_label};
use crate::views::header::DocFilter;
use gpui_kit::SharedString;
use gpui_kit::assets::IconName;
use olyvo_domain::CloudEntry;
use std::rc::Rc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RowDisplayData {
    pub name: SharedString,
    pub size_label: SharedString,
    pub modified_label: SharedString,
    pub is_dir: bool,
    pub kind_icon: IconName,
    pub kind_label: &'static str,
}

pub(crate) fn build_row_display_data(entry: &CloudEntry) -> RowDisplayData {
    let (kind_icon, kind_label) = kind_icon_and_label(entry);
    let size_label = if entry.is_dir {
        SharedString::from("—")
    } else {
        entry
            .bytes
            .map(human_bytes)
            .unwrap_or_else(|| SharedString::from("—"))
    };
    let modified_label = entry
        .modified_at
        .as_deref()
        .map(format_modified_short)
        .unwrap_or_else(|| SharedString::from("—"));
    RowDisplayData {
        // Borrow the name: `SharedString::from(&str)` copies straight into the
        // `SmolStr`, while `entry.name.clone()` first allocated a whole `String`
        // per row — 10k of them on a full-page rebuild.
        name: SharedString::from(entry.name.as_str()),
        size_label,
        modified_label,
        is_dir: entry.is_dir,
        kind_icon,
        kind_label,
    }
}

/// Pure projection of the pane's visible rows through the active kind chip:
/// returns the rows that survive, as indices into the pane's visible order.
///
/// Kept apart from [`DocFilter::matches`] so a test can assert the *order* and
/// the *indices* the view paints, not just the predicate. `None` entries (a
/// row the pane cannot resolve) are dropped, exactly like
/// [`build_row_display_data`] does.
pub(crate) fn project_rows(filter: DocFilter, rows: &[Option<&CloudEntry>]) -> Option<Vec<usize>> {
    (filter != DocFilter::All).then(|| filter.keep(rows))
}

/// Drops preformatted rows when the active tab changes. The lightweight
/// `CloudEntry` rows remain in `SessionState`/`DirListingCache`, so returning to
/// the tab rebuilds the same projection without a remote fetch.
pub(crate) fn release_rows_on_tab_change(
    tab: TabId,
    active_tab: &mut Option<TabId>,
    rows: &mut Rc<Vec<RowDisplayData>>,
    display: &mut Option<Rc<Vec<usize>>>,
) -> bool {
    if *active_tab == Some(tab) {
        return false;
    }
    *active_tab = Some(tab);
    *rows = Rc::new(Vec::new());
    *display = None;
    true
}

/// Whether the cached paint rows must be rebuilt even when the pane snapshot
/// looks unchanged. A tab switch clears the preformatted rows, so a matching
/// signature alone must never leave the view painting an empty cache.
pub(crate) fn rows_need_rebuild(
    signature_matches: bool,
    row_count: usize,
    visible_count: usize,
) -> bool {
    !signature_matches || (row_count == 0 && visible_count > 0)
}

/// Pure type-ahead matcher: finds the first row whose name starts with
/// `query` (case-insensitive), falling back to a substring match.
pub(crate) fn find_type_ahead_match(rows: &[RowDisplayData], query: &str) -> Option<usize> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return None;
    }
    // One pass and one folded copy per row instead of a second scan (and a
    // second allocation) for the substring fallback.
    let mut substring_match = None;
    for (index, row) in rows.iter().enumerate() {
        let folded = row.name.to_lowercase();
        if folded.starts_with(&needle) {
            return Some(index);
        }
        if substring_match.is_none() && folded.contains(&needle) {
            substring_match = Some(index);
        }
    }
    substring_match
}
