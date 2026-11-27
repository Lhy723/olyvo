//! Per-pane navigation, filtering, sorting and selection state.

use super::*;

/// Rows moved by Page Up / Page Down in the table.
pub(super) const PAGE_ROWS: usize = 10;

use olyvo_domain::{CloudEntry, CloudPath};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Listing {
    Idle,
    Loading,
    Loaded,
    Failed,
}

/// One browse pane. Both panes are owned by the session even in single-pane
/// layout, so switching layouts never loses a path or a selection.
#[derive(Debug, Clone)]
pub struct PaneState {
    pub(super) location: Option<CloudPath>,
    pub(super) back: Vec<CloudPath>,
    pub(super) forward: Vec<CloudPath>,
    pub(super) listing: Listing,
    pub(super) prefilled_from: Option<PrefillSource>,
    /// Tiles per row in the current grid view; `1` for list/miller.
    pub(super) grid_columns: usize,
    pub(super) entries: Vec<CloudEntry>,
    pub(super) visible: Vec<usize>,
    pub(super) filter: String,
    pub(super) show_hidden: bool,
    pub(super) sort: Sort,
    pub(super) selection: Selection,
    pub(super) request: Option<RequestId>,
    pub(super) error: Option<PaneError>,
    pub(super) status: String,
}

impl PaneState {
    pub(super) fn new(status: &str) -> Self {
        Self {
            location: None,
            back: Vec::new(),
            forward: Vec::new(),
            listing: Listing::Idle,
            prefilled_from: None,
            grid_columns: 1,
            entries: Vec::new(),
            visible: Vec::new(),
            filter: String::new(),
            show_hidden: true,
            sort: Sort::default(),
            selection: Selection::default(),
            request: None,
            error: None,
            status: status.to_owned(),
        }
    }

    pub fn location(&self) -> Option<&CloudPath> {
        self.location.as_ref()
    }

    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    pub fn is_loading(&self) -> bool {
        self.listing == Listing::Loading
    }

    /// Honest label while the rows shown came from a cache/index snapshot and
    /// the live listing has not arrived yet. `None` once the live listing wins.
    pub fn prefill_notice(&self) -> Option<&'static str> {
        self.prefilled_from.map(PrefillSource::status_suffix)
    }

    #[allow(dead_code)]
    pub fn pending_request(&self) -> Option<RequestId> {
        self.request
    }

    pub fn error(&self) -> Option<&PaneError> {
        self.error.as_ref()
    }

    pub fn filter(&self) -> &str {
        &self.filter
    }

    pub fn sort(&self) -> Sort {
        self.sort
    }

    pub fn status(&self) -> &str {
        &self.status
    }

    pub fn selection(&self) -> &Selection {
        &self.selection
    }

    pub fn total_count(&self) -> usize {
        self.base_visible_count()
    }

    pub(super) fn base_visible_count(&self) -> usize {
        if self.show_hidden {
            self.entries.len()
        } else {
            self.entries
                .iter()
                .filter(|entry| !entry.name.starts_with('.'))
                .count()
        }
    }

    #[allow(dead_code)]
    pub fn show_hidden(&self) -> bool {
        self.show_hidden
    }

    pub fn set_show_hidden(&mut self, show: bool) {
        if self.show_hidden == show {
            return;
        }
        self.show_hidden = show;
        self.recompute_visible();
        if self.listing == Listing::Loaded {
            self.status = counts_status(self.rows_count(), self.base_visible_count(), &self.filter);
        }
    }

    pub fn set_sort(&mut self, sort: Sort) {
        if self.sort == sort {
            return;
        }
        self.sort = sort;
        sort_entries(&mut self.entries, self.sort);
        self.recompute_visible();
    }

    pub fn rows_count(&self) -> usize {
        self.visible.len()
    }

    pub fn visible_row(&self, row_ix: usize) -> Option<&CloudEntry> {
        self.visible
            .get(row_ix)
            .and_then(|entry_ix| self.entries.get(*entry_ix))
    }

    pub fn visible_position_of(&self, name: &str) -> Option<usize> {
        self.visible
            .iter()
            .position(|entry_ix| self.entries[*entry_ix].name == name)
    }

    /// Selects one visible entry by name. Used by the search "show in browse"
    /// action after the folder's live listing arrived; a name the live listing
    /// no longer contains is never selected.
    pub fn select_name(&mut self, name: &str) -> bool {
        if self.visible_position_of(name).is_none() {
            return false;
        }
        self.selection.select_single(name);
        true
    }

    pub fn focus_position(&self) -> Option<usize> {
        self.selection
            .focus()
            .and_then(|name| self.visible_position_of(name))
    }

    /// Selected entries in visible order, so copy plans are deterministic.
    pub fn selected_entries(&self) -> Vec<CloudEntry> {
        self.visible
            .iter()
            .map(|entry_ix| &self.entries[*entry_ix])
            .filter(|entry| self.selection.contains(&entry.name))
            .cloned()
            .collect()
    }

    /// Selected entries plus their folder. `None` until a folder is open.
    pub fn selection_entries_with_path(&self) -> Option<(&CloudPath, Vec<CloudEntry>)> {
        Some((self.location.as_ref()?, self.selected_entries()))
    }

    /// The selection as a single file, if it is exactly one non-folder row.
    ///
    /// Folder rows, an empty selection and a multi-row selection all yield
    /// `None`: the file compare card compares two files, never a folder.
    pub fn selection_file_target(&self) -> Option<FileCompareTarget> {
        let (parent, entries) = self.selection_entries_with_path()?;
        match entries.as_slice() {
            [entry] if !entry.is_dir => Some(FileCompareTarget {
                parent: parent.clone(),
                entry: entry.clone(),
            }),
            _ => None,
        }
    }

    pub fn visible_names(&self) -> Vec<String> {
        self.visible
            .iter()
            .map(|entry_ix| self.entries[*entry_ix].name.clone())
            .collect()
    }

    pub(super) fn start_navigation(&mut self, path: CloudPath, request: RequestId) -> Effect {
        if let Some(current) = &self.location
            && current != &path
        {
            self.back.push(current.clone());
            self.forward.clear();
        }
        self.load(path, request)
    }

    pub(super) fn load(&mut self, path: CloudPath, request: RequestId) -> Effect {
        self.load_with_cache_policy(path, request, true)
    }

    pub(super) fn load_with_cache_policy(
        &mut self,
        path: CloudPath,
        request: RequestId,
        allow_cache: bool,
    ) -> Effect {
        let effect = Effect::List {
            owner: TabId(0),
            request,
            path: path.clone(),
            scope: ConfigScope::default(),
            allow_cache,
        };
        self.location = Some(path.clone());
        self.listing = Listing::Loading;
        self.prefilled_from = None;
        self.request = Some(request);
        self.entries.clear();
        self.visible.clear();
        self.filter.clear();
        self.selection.clear();
        self.error = None;
        self.status = format!("正在读取 {path} ...");
        effect
    }

    pub(super) fn refresh(&mut self, request: RequestId) -> Option<Effect> {
        self.location
            .clone()
            .map(|path| self.load_with_cache_policy(path, request, false))
    }

    pub(super) fn go_back(&mut self, request: RequestId) -> Option<Effect> {
        let previous = self.back.pop()?;
        if let Some(current) = self.location.replace(previous.clone()) {
            self.forward.push(current);
        }
        Some(self.load(previous, request))
    }

    pub(super) fn go_forward(&mut self, request: RequestId) -> Option<Effect> {
        let next = self.forward.pop()?;
        if let Some(current) = self.location.replace(next.clone()) {
            self.back.push(current);
        }
        Some(self.load(next, request))
    }

    pub(super) fn up_path(&self) -> Option<CloudPath> {
        self.location
            .as_ref()
            .filter(|path| !path.is_root())
            .map(CloudPath::parent)
    }

    pub(super) fn apply_prefill(
        &mut self,
        request: RequestId,
        entries: Vec<CloudEntry>,
        source: PrefillSource,
    ) {
        // Stale or already-resolved listings must never be overwritten by a slower cache/index prefill.
        if self.request != Some(request) || self.listing != Listing::Loading {
            return;
        }
        if source == PrefillSource::CatalogIndex
            && self.prefilled_from == Some(PrefillSource::MemoryCache)
        {
            return;
        }
        self.prefilled_from = Some(source);
        self.entries = entries;
        sort_entries(&mut self.entries, self.sort);
        self.recompute_visible();
        self.selection.clear();
        self.status = format!(
            "{} · {}",
            counts_status(self.rows_count(), self.base_visible_count(), &self.filter),
            source.status_suffix()
        );
    }

    pub(super) fn apply_listing(&mut self, request: RequestId, entries: Vec<CloudEntry>) {
        if self.request != Some(request) {
            return;
        }
        let was_prefilled = self.prefilled_from.take().is_some();
        self.request = None;
        self.listing = Listing::Loaded;
        self.error = None;
        self.entries = entries;
        sort_entries(&mut self.entries, self.sort);
        self.recompute_visible();
        if !was_prefilled || self.selection.rows.is_empty() {
            self.selection.clear();
        } else {
            let names: Vec<String> = self.visible_names();
            self.selection.retain_visible(&names);
        }
        self.status = counts_status(self.rows_count(), self.base_visible_count(), &self.filter);
    }

    pub(super) fn apply_listing_error(&mut self, request: RequestId, error: ListError) -> bool {
        if self.request != Some(request) {
            return false;
        }
        self.request = None;
        self.prefilled_from = None;
        self.listing = Listing::Failed;
        self.entries.clear();
        self.visible.clear();
        self.selection.clear();
        let Some(path) = self.location.clone() else {
            return false;
        };
        self.status = error.message(&path);
        self.error = Some(PaneError {
            path,
            message: self.status.clone(),
        });
        matches!(error, ListError::NotFound)
    }

    pub(super) fn reset(&mut self) {
        self.location = None;
        self.back.clear();
        self.forward.clear();
        self.listing = Listing::Idle;
        self.prefilled_from = None;
        self.entries.clear();
        self.visible.clear();
        self.filter.clear();
        self.selection.clear();
        self.request = None;
        self.error = None;
        self.status = "请选择云盘开始浏览".to_owned();
    }

    pub(super) fn recompute_visible(&mut self) {
        let filter = self.filter.to_lowercase();
        let show_hidden = self.show_hidden;
        self.visible = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                (show_hidden || !entry.name.starts_with('.'))
                    && (filter.is_empty() || entry.name.to_lowercase().contains(&filter))
            })
            .map(|(entry_ix, _)| entry_ix)
            .collect();
        let names = self.visible_names();
        self.selection.retain_visible(&names);
    }

    pub(super) fn click_row(&mut self, row_ix: usize, modifiers: ClickModifiers) {
        let Some(entry_name) = self.visible_row(row_ix).map(|entry| entry.name.clone()) else {
            return;
        };
        let names = self.visible_names();
        if modifiers.shift {
            let anchor = self.selection.anchor.clone();
            self.selection
                .select_range(&names, anchor.as_deref(), &entry_name);
        } else if modifiers.command {
            self.selection.toggle(&entry_name);
        } else {
            self.selection.select_single(&entry_name);
        }
        self.status = selection_status(&self.selection);
    }

    /// Grid views report how many tiles share a row so `Up`/`Down` can step a
    /// whole row instead of one tile. A list keeps `1`, which makes vertical
    /// movement identical to before.
    pub(crate) fn grid_columns(&self) -> usize {
        self.grid_columns
    }

    pub(crate) fn set_grid_columns(&mut self, columns: usize) {
        self.grid_columns = columns.max(1);
    }

    fn focus_step(&self) -> usize {
        self.grid_columns.max(1)
    }

    pub(super) fn move_focus(&mut self, movement: FocusMovement, extend: bool) {
        if self.visible.is_empty() {
            return;
        }
        let last = self.visible.len() - 1;
        let step = self.focus_step();
        let current = self
            .selection
            .focus()
            .and_then(|name| self.visible_position_of(name));
        let target = match (movement, current) {
            (FocusMovement::Down, Some(row)) => (row + step).min(last),
            (FocusMovement::Down, None) => 0,
            (FocusMovement::Up, Some(row)) => row.saturating_sub(step),
            (FocusMovement::Up, None) => last,
            (FocusMovement::Left, Some(row)) => row.saturating_sub(1),
            (FocusMovement::Left, None) => last,
            (FocusMovement::Right, Some(row)) => (row + 1).min(last),
            (FocusMovement::Right, None) => 0,
            (FocusMovement::Home, _) => 0,
            (FocusMovement::End, _) => last,
            (FocusMovement::PageDown, Some(row)) => (row + PAGE_ROWS).min(last),
            (FocusMovement::PageDown, None) => 0,
            (FocusMovement::PageUp, Some(row)) => row.saturating_sub(PAGE_ROWS),
            (FocusMovement::PageUp, None) => last,
        };
        let Some(name) = self.visible_row(target).map(|entry| entry.name.clone()) else {
            return;
        };
        if extend {
            let names = self.visible_names();
            let anchor = self.selection.anchor.clone();
            self.selection
                .select_range(&names, anchor.as_deref(), &name);
        } else {
            self.selection.select_single(&name);
        }
        self.status = selection_status(&self.selection);
    }

    pub(super) fn select_all(&mut self) {
        let names = self.visible_names();
        if names.is_empty() {
            return;
        }
        self.selection.rows = names.iter().cloned().collect();
        if self.selection.anchor.is_none() {
            self.selection.anchor = names.first().cloned();
        }
        if self.selection.focus.is_none() {
            self.selection.focus = names.last().cloned();
        }
        self.status = format!("已选择 {} 项", self.selection.len());
    }

    pub(super) fn clear_selection(&mut self) {
        self.selection.clear();
        self.status = counts_status(self.rows_count(), self.base_visible_count(), &self.filter);
    }

    /// Opens a folder row, or explains why a file cannot be opened yet.
    pub(super) fn activate_row(&mut self, row_ix: usize) -> Option<CloudPath> {
        let entry = self.visible_row(row_ix)?.clone();
        self.selection.select_single(&entry.name);
        if !entry.is_dir {
            self.status = format!("已选中：{}（下载将在后续里程碑实现）", entry.name);
            return None;
        }
        let path = self.location.as_ref()?.join(&entry.name).ok()?;
        self.status = format!("已选中：{}", entry.name);
        Some(path)
    }

    pub(super) fn activate_selected(&mut self) -> Option<CloudPath> {
        let row = self
            .selection
            .focus()
            .and_then(|name| self.visible_position_of(name))
            .or_else(|| {
                self.selection
                    .rows()
                    .iter()
                    .next()
                    .and_then(|name| self.visible_position_of(name))
            })?;
        self.activate_row(row)
    }

    pub(super) fn set_filter(&mut self, filter: String) {
        if self.filter == filter {
            return;
        }
        self.filter = filter;
        self.recompute_visible();
        self.status = counts_status(self.rows_count(), self.base_visible_count(), &self.filter);
    }

    pub(super) fn sort_by(&mut self, column: SortColumn) {
        self.sort = self.sort.toggled(column);
        sort_entries(&mut self.entries, self.sort);
        self.recompute_visible();
    }

    pub(super) fn remote_missing(&self, remotes: &[String]) -> bool {
        self.location
            .as_ref()
            .is_some_and(|path| !remotes.iter().any(|remote| remote == path.remote()))
    }
}

fn selection_status(selection: &Selection) -> String {
    if selection.len() > 1 {
        format!("已选中 {} 项", selection.len())
    } else if let Some(name) = selection.rows().iter().next() {
        format!("已选中：{name}")
    } else {
        "未选择项目".to_owned()
    }
}

fn counts_status(visible: usize, total: usize, filter: &str) -> String {
    if filter.is_empty() {
        format!("{total} 个项目")
    } else {
        format!("{visible} / {total} 个项目")
    }
}

fn size_key(entry: &CloudEntry) -> u64 {
    entry.bytes.unwrap_or(0)
}

fn sort_entries(entries: &mut [CloudEntry], sort: Sort) {
    entries.sort_by(|a, b| {
        // DESIGN.md: folders sort first by default, then the chosen column.
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| match (sort.column, sort.direction) {
                (SortColumn::Name, SortDirection::Ascending) => {
                    a.name.to_lowercase().cmp(&b.name.to_lowercase())
                }
                (SortColumn::Name, SortDirection::Descending) => {
                    b.name.to_lowercase().cmp(&a.name.to_lowercase())
                }
                (SortColumn::Size, direction) => {
                    let ordering = size_key(a).cmp(&size_key(b));
                    match direction {
                        SortDirection::Ascending => ordering,
                        SortDirection::Descending => ordering.reverse(),
                    }
                }
                (SortColumn::Modified, direction) => {
                    let ordering = a
                        .modified_at
                        .as_deref()
                        .unwrap_or("")
                        .cmp(b.modified_at.as_deref().unwrap_or(""));
                    match direction {
                        SortDirection::Ascending => ordering,
                        SortDirection::Descending => ordering.reverse(),
                    }
                }
            })
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
}
