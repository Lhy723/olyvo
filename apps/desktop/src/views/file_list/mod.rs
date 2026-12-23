//! Virtualized file list view powered by GPUI `uniform_list`.
//!
//! Pre-computes [`RowDisplayData`] whenever the pane's listing snapshot, sort,
//! or filter changes so paint frames perform zero string or timestamp formatting.

use crate::infra::settings::{BrowseViewMode, ListColumn, ListColumnWidths, RowDensity};
use crate::services::thumbnail_service::{
    ThumbnailEvent, ThumbnailState, ThumbnailStore, is_eligible_for_thumbnail,
};
use crate::session::{
    ActiveSheet, ClickModifiers, Command, FocusMovement, PaneId, PaneLayout, Sort, SortColumn,
    SortDirection, TabId,
};
use crate::store::{SessionStore, StoreEvent};
use crate::theme::{
    INSPECTOR_WIDTH,
    palette::{Palette, empty_state, tabular_figures},
};
use crate::views::file_list::miller_state::{MillerColumnRatios, MillerViewMemory};
use crate::views::format::{format_modified, selection_summary_label};
use crate::views::header::{DocFilter, doc_filter, set_doc_filter};
use gpui_kit::StatefulInteractiveElement as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    spinner::Spinner,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use olyvo_domain::{CloudEntry, CloudPath};
use std::{
    cell::Cell,
    collections::HashSet,
    ops::Range,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

pub(crate) const HOVER_DWELL_MS: u64 = crate::motion::HOVER_DWELL_MS;
pub(crate) const SPINNER_DELAY_MS: u64 = crate::motion::SPINNER_DELAY_MS;
const TYPE_AHEAD_RESET_MS: u64 = 750;
/// Placeholder list rows painted while a cold listing has no rows yet. A tall
/// pane only ever paints the visible slice, so this just has to exceed one
/// screenful at the largest row density.
const SKELETON_ROWS: usize = 16;
/// Placeholder grid cards, sized so the first painted rows cover the viewport.
const SKELETON_CARDS: usize = 32;

/// Whether the loading placeholder should stand in for the real rows.
///
/// `SPINNER_DELAY_MS` is a flash guard: a listing that answers within `300 ms`
/// paints nothing extra, so a fast directory never blinks a skeleton onto the
/// screen. A pane that is already painting cached rows (`has_prefill`) has real
/// content to show and never needs a placeholder either.
pub(crate) fn should_show_skeleton(
    loading_started_at: Option<Instant>,
    now: Instant,
    has_prefill: bool,
) -> bool {
    if has_prefill {
        return false;
    }
    loading_started_at.is_some_and(|started| {
        now.saturating_duration_since(started) >= Duration::from_millis(SPINNER_DELAY_MS)
    })
}

/// Whether a hover has lasted long enough to reveal its full-path tooltip.
/// `saturating_duration_since` keeps clock skew from producing a false ready.
pub(crate) fn hover_dwell_ready(started_at: Option<Instant>, now: Instant) -> bool {
    started_at.is_some_and(|started| {
        now.saturating_duration_since(started) >= Duration::from_millis(HOVER_DWELL_MS)
    })
}

/// Clipboard text for a multi-selection: one `remote:path` per line, in the
/// order the pane reports the selected rows.
///
/// `selection_entries_with_path` already returns the selected rows in visible
/// order, so this never re-sorts or de-duplicates them: whatever the user
/// pastes sees the same order as the rows on screen. Fewer than two joinable
/// rows is `None`, because a single path is what `⇧⌘C` already copies and the
/// menu entry exists only for a real multi-selection. A name that cannot be
/// joined to its folder is skipped rather than emitted as a partial path.
pub(crate) fn selected_paths_text(parent: &CloudPath, entries: &[CloudEntry]) -> Option<String> {
    let lines: Vec<String> = entries
        .iter()
        .filter_map(|entry| parent.join(&entry.name).ok())
        .map(|path| path.to_string())
        .collect();
    (lines.len() >= 2).then(|| lines.join("\n"))
}

pub(crate) type OpenFileHandler = Rc<dyn Fn(CloudPath, CloudEntry, &mut Window, &mut App)>;
pub(crate) type CopyRequestHandler = Rc<dyn Fn(PaneId, &mut Window, &mut App)>;
pub(crate) type InspectRequestHandler = Rc<dyn Fn(PaneId, &mut Window, &mut App)>;
pub(crate) type PasteRequestHandler = Rc<dyn Fn(PaneId, &mut Window, &mut App)>;
/// Receives the normalized local paths of an accepted Finder drop together
/// with the pane that was under the pointer.
pub(crate) type ExternalDropHandler = Rc<dyn Fn(Vec<PathBuf>, PaneId, &mut Window, &mut App)>;
/// Resolves dragged rows (cloud path, is directory) to local files that
/// already exist on disk. `None` means nothing can be offered to the platform
/// yet. Existence is the provider's responsibility: it must never return a
/// path that is not really on disk.
pub(crate) type LocalDragProvider = Rc<dyn Fn(&[(CloudPath, bool)]) -> Option<Vec<LocalDragFile>>>;
/// Called when a drag-out has no local files to offer, so the shell can
/// download the selected rows to a private temp run and reveal them instead of
/// faking a successful drag.
pub(crate) type DragOutRequestHandler = Rc<dyn Fn(Vec<(CloudPath, bool)>, &mut Window, &mut App)>;

struct ThumbBoxOptions {
    box_size: Pixels,
    corner: Pixels,
    fit: ObjectFit,
    reduce_motion: bool,
    retry_target: Option<(CloudPath, CloudEntry)>,
}

#[derive(Debug, Clone, Copy)]
struct ContextMenuState {
    row_ix: Option<usize>,
    position: Point<Pixels>,
}

/// One dwell timer serves both current rows and Miller ancestor paths. The
/// target identity prevents an old timer from opening a tooltip for a row that
/// has since been replaced by another path.
#[derive(Debug, Clone, PartialEq, Eq)]
enum HoverTarget {
    Row(usize),
    Path(CloudPath),
}

#[derive(Debug, Clone, Copy)]
struct MillerDragState {
    tab: TabId,
    divider: usize,
    start_x: f32,
    start_ratios: MillerColumnRatios,
}

#[derive(Debug, Clone, Copy)]
struct ListDividerDragState {
    column: ListColumn,
    start_x: f32,
    start_widths: ListColumnWidths,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SnapshotSignature {
    location: Option<CloudPath>,
    total_count: usize,
    visible_count: usize,
    filter: String,
    doc_filter: DocFilter,
    sort: Sort,
    first_name: Option<SharedString>,
    last_name: Option<SharedString>,
    is_loading: bool,
    has_error: bool,
}

mod context_menu;
mod render;
mod rows;

pub(crate) use rows::{
    RowDisplayData, build_row_display_data, find_type_ahead_match, project_rows,
    release_rows_on_tab_change, rows_need_rebuild,
};

#[allow(dead_code)]
pub(crate) struct FileListView {
    pane: PaneId,
    store: Entity<SessionStore>,
    thumbnails: Entity<ThumbnailStore>,
    scroll_handle: UniformListScrollHandle,
    focus_handle: FocusHandle,
    /// Keyboard focus for the Size and Modified column dividers, so arrow
    /// keys can resize a divider without touching the list's shortcuts.
    size_divider_focus: FocusHandle,
    modified_divider_focus: FocusHandle,
    row_density: RowDensity,
    /// Shared by both panes and by every List surface (header, rows, skeleton).
    list_column_widths: Entity<ListColumnWidths>,
    list_divider_drag: Option<ListDividerDragState>,
    /// Every row the session keeps after the keyword filter, in session order.
    /// Gallery and Miller columns paint straight from this slice, which is why
    /// it is never renumbered.
    rows: Rc<Vec<RowDisplayData>>,
    /// The kind chip's projection of `rows`: painted index -> index into `rows`
    /// (and into the pane's visible order). `None` while the chip is `全部`,
    /// where painting order is the identity and costs nothing.
    display: Option<Rc<Vec<usize>>>,
    active_tab: Option<TabId>,
    signature: Option<SnapshotSignature>,
    loading_started_at: Option<Instant>,
    hover_target: Option<HoverTarget>,
    dwell_ready_target: Option<HoverTarget>,
    hover_started_at: Option<Instant>,
    /// Process-local only: tab -> Miller column proportions. No settings write.
    miller_memory: MillerViewMemory,
    miller_drag: Option<MillerDragState>,
    miller_geometry: Rc<Cell<Option<Bounds<Pixels>>>>,
    type_ahead_buffer: String,
    type_ahead_last_at: Option<Instant>,
    context_menu: Option<ContextMenuState>,
    on_open_file: OpenFileHandler,
    on_rename_file: OpenFileHandler,
    on_copy_selected: CopyRequestHandler,
    on_inspect_selected: InspectRequestHandler,
    on_paste_here: PasteRequestHandler,
    on_external_drop: ExternalDropHandler,
    local_drag_provider: LocalDragProvider,
    on_drag_out_request: DragOutRequestHandler,
    /// True while Finder files are dragged over the pane; drives the overlay.
    external_drop_active: bool,
    external_drop_count: usize,
    /// Honest reason a drop was skipped, painted until the next drag or click.
    drop_notice: Option<DropRejection>,
    _subscriptions: Vec<Subscription>,
}

impl FileListView {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        pane: PaneId,
        store: Entity<SessionStore>,
        thumbnails: Entity<ThumbnailStore>,
        row_density: RowDensity,
        list_column_widths: Entity<ListColumnWidths>,
        on_open_file: OpenFileHandler,
        on_rename_file: OpenFileHandler,
        on_copy_selected: CopyRequestHandler,
        on_inspect_selected: InspectRequestHandler,
        on_paste_here: PasteRequestHandler,
        on_external_drop: ExternalDropHandler,
        local_drag_provider: LocalDragProvider,
        on_drag_out_request: DragOutRequestHandler,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        let size_divider_focus = cx.focus_handle();
        let modified_divider_focus = cx.focus_handle();
        let subscription = cx.subscribe(&store, |this, _store, _event: &StoreEvent, cx| {
            this.sync_from_store(cx);
        });
        let thumb_sub = cx.subscribe(&thumbnails, |this, _thumbs, _ev: &ThumbnailEvent, cx| {
            let mode = this.store.read(cx).state().browse_view_mode();
            if mode != BrowseViewMode::List {
                cx.notify();
            }
        });
        let list_width_sub = cx.observe(&list_column_widths, |_, _, cx| cx.notify());
        // Runs before GPUI resolves key bindings: the focused divider owns
        // plain/Shift Left/Right so resizing wins over EXPLORER_CONTEXT
        // selection actions, which are bound on the enclosing pane.
        let divider_view = cx.weak_entity();
        let divider_keys_sub = cx.intercept_keystrokes(move |event, window, cx| {
            let Some(view) = divider_view.upgrade() else {
                return;
            };
            let modifiers = &event.keystroke.modifiers;
            let focused = view.read(cx).focused_list_divider(window);
            let Some((column, delta)) =
                list_view::list_divider_key_step(event.keystroke.key.as_str(), modifiers, focused)
            else {
                return;
            };
            view.update(cx, |this, cx| {
                this.adjust_list_column_width(column, delta, cx);
            });
            cx.stop_propagation();
        });
        let mut view = Self {
            pane,
            store,
            thumbnails,
            scroll_handle: UniformListScrollHandle::default(),
            focus_handle,
            size_divider_focus,
            modified_divider_focus,
            row_density,
            list_column_widths,
            list_divider_drag: None,
            rows: Rc::new(Vec::new()),
            display: None,
            active_tab: None,
            signature: None,
            loading_started_at: None,
            hover_target: None,
            dwell_ready_target: None,
            hover_started_at: None,
            miller_memory: MillerViewMemory::default(),
            miller_drag: None,
            miller_geometry: Rc::new(Cell::new(None)),
            type_ahead_buffer: String::new(),
            type_ahead_last_at: None,
            context_menu: None,
            on_open_file,
            on_rename_file,
            on_copy_selected,
            on_inspect_selected,
            on_paste_here,
            on_external_drop,
            local_drag_provider,
            on_drag_out_request,
            external_drop_active: false,
            external_drop_count: 0,
            drop_notice: None,
            _subscriptions: vec![subscription, thumb_sub, list_width_sub, divider_keys_sub],
        };
        view.recompute_rows_if_needed(cx);
        view
    }

    pub(crate) fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus_handle.focus(window, cx);
    }

    /// Kept as public view API; the split removed its last in-tree caller.
    #[allow(dead_code)]
    pub(crate) fn is_focused(&self, window: &Window) -> bool {
        self.focus_handle.is_focused(window)
    }

    fn list_divider_focus(&self, column: ListColumn) -> &FocusHandle {
        match column {
            ListColumn::Size => &self.size_divider_focus,
            ListColumn::Modified => &self.modified_divider_focus,
        }
    }

    fn focused_list_divider(&self, window: &Window) -> Option<ListColumn> {
        if self.size_divider_focus.is_focused(window) {
            Some(ListColumn::Size)
        } else if self.modified_divider_focus.is_focused(window) {
            Some(ListColumn::Modified)
        } else {
            None
        }
    }

    pub(crate) fn set_row_density(&mut self, density: RowDensity, cx: &mut Context<Self>) {
        if self.row_density != density {
            self.row_density = density;
            cx.notify();
        }
    }

    /// Kept as public view API; callers read the field directly today.
    #[allow(dead_code)]
    pub(crate) fn row_density(&self) -> RowDensity {
        self.row_density
    }

    fn dispatch(&self, command: Command, cx: &mut Context<Self>) {
        self.store
            .update(cx, |store, cx| store.dispatch(command, cx));
    }

    fn sync_from_store(&mut self, cx: &mut Context<Self>) {
        let is_loading = self.store.read(cx).state().pane(self.pane).is_loading();
        if is_loading {
            if self.loading_started_at.is_none() {
                let started = Instant::now();
                self.loading_started_at = Some(started);
                // One timer, and it only asks for the frame that crosses the
                // deadline: the decision itself is `should_show_skeleton` in
                // `render`, so there is no second copy of the threshold.
                let delay = Duration::from_millis(SPINNER_DELAY_MS);
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(delay).await;
                    let _ = this.update(cx, |view, cx| {
                        if view.loading_started_at == Some(started) {
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
        } else {
            self.loading_started_at = None;
        }
        self.recompute_rows_if_needed(cx);
        cx.notify();
    }

    pub(crate) fn release_row_cache(&mut self, cx: &mut Context<Self>) {
        self.rows = Rc::new(Vec::new());
        self.display = None;
        self.active_tab = None;
        self.signature = None;
        self.hover_target = None;
        self.dwell_ready_target = None;
        self.hover_started_at = None;
        self.context_menu = None;
        cx.notify();
    }

    fn recompute_rows_if_needed(&mut self, cx: &App) {
        let tab = self.store.read(cx).active_tab_id();
        let tab_changed = release_rows_on_tab_change(
            tab,
            &mut self.active_tab,
            &mut self.rows,
            &mut self.display,
        );
        if tab_changed {
            self.signature = None;
            self.hover_target = None;
            self.dwell_ready_target = None;
            self.hover_started_at = None;
            self.miller_drag = None;
            self.list_divider_drag = None;
        }
        let state = self.store.read(cx).state();
        let pane = state.pane(self.pane);
        let visible_count = pane.rows_count();
        // `SharedString` keeps the signature cheap: typical names are inline,
        // so a re-sync no longer allocates two full `String`s just to compare.
        let first_name = pane
            .visible_row(0)
            .map(|entry| SharedString::from(entry.name.as_str()));
        let last_name = visible_count
            .checked_sub(1)
            .and_then(|ix| pane.visible_row(ix))
            .map(|entry| SharedString::from(entry.name.as_str()));
        let sig = SnapshotSignature {
            location: pane.location().cloned(),
            total_count: pane.total_count(),
            visible_count,
            filter: pane.filter().to_owned(),
            doc_filter: doc_filter(self.pane),
            sort: pane.sort(),
            first_name,
            last_name,
            is_loading: pane.is_loading(),
            has_error: pane.error().is_some(),
        };
        if !rows_need_rebuild(
            self.signature.as_ref() == Some(&sig),
            self.rows.len(),
            visible_count,
        ) {
            return;
        }
        let location_changed = self
            .signature
            .as_ref()
            .is_some_and(|prev| prev.location != sig.location);
        let chip = sig.doc_filter;
        self.signature = Some(sig);

        let session_rows: Vec<Option<&CloudEntry>> =
            (0..visible_count).map(|ix| pane.visible_row(ix)).collect();
        let mut built = Vec::with_capacity(visible_count);
        for entry in session_rows.iter().flatten() {
            built.push(build_row_display_data(entry));
        }
        self.rows = Rc::new(built);
        self.display = project_rows(chip, &session_rows).map(Rc::new);
        if location_changed {
            self.scroll_handle.scroll_to_item(0, ScrollStrategy::Top);
            self.hover_target = None;
            self.dwell_ready_target = None;
            self.hover_started_at = None;
        }
    }

    /// How many rows the active view paints (all of them while the chip is
    /// `全部`).
    fn display_len(&self) -> usize {
        self.display
            .as_ref()
            .map_or(self.rows.len(), |display| display.len())
    }

    /// Row data and session index for a painted index: the session index is
    /// what every `Command` addresses, the painted index is only for layout.
    fn display_row_ref(&self, display_ix: usize) -> Option<(&RowDisplayData, usize)> {
        let session_ix = match self.display.as_ref() {
            Some(display) => *display.get(display_ix)?,
            None => display_ix,
        };
        Some((self.rows.get(session_ix)?, session_ix))
    }

    /// Owned version of [`Self::display_row_ref`] for render closures.
    fn display_row(&self, display_ix: usize) -> Option<(RowDisplayData, usize)> {
        self.display_row_ref(display_ix)
            .map(|(row, session_ix)| (row.clone(), session_ix))
    }

    /// Painted position of a session row, or `None` when the chip hides it.
    /// `display` is ascending, so the lookup is a binary search.
    fn display_position(&self, session_ix: usize) -> Option<usize> {
        match self.display.as_ref() {
            Some(display) => display.binary_search(&session_ix).ok(),
            None => (session_ix < self.rows.len()).then_some(session_ix),
        }
    }

    /// Type-ahead over what is actually painted, returning a session index, so
    /// a chip never answers a keystroke with an invisible selection.
    fn find_type_ahead_in_display(&self, query: &str) -> Option<usize> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return None;
        }
        let prefix = (0..self.display_len())
            .filter_map(|display_ix| self.display_row_ref(display_ix))
            .find(|(row, _)| row.name.to_lowercase().starts_with(&needle));
        prefix
            .or_else(|| {
                (0..self.display_len())
                    .filter_map(|display_ix| self.display_row_ref(display_ix))
                    .find(|(row, _)| row.name.to_lowercase().contains(&needle))
            })
            .map(|(_, session_ix)| session_ix)
    }

    fn on_row_hover(&mut self, row_ix: usize, hovered: bool, cx: &mut Context<Self>) {
        self.on_hover_target(HoverTarget::Row(row_ix), hovered, cx);
    }

    fn on_path_hover(&mut self, path: CloudPath, hovered: bool, cx: &mut Context<Self>) {
        self.on_hover_target(HoverTarget::Path(path), hovered, cx);
    }

    fn on_hover_target(&mut self, target: HoverTarget, hovered: bool, cx: &mut Context<Self>) {
        if !hovered {
            if self.hover_target.as_ref() == Some(&target) {
                self.hover_target = None;
                self.dwell_ready_target = None;
                self.hover_started_at = None;
                cx.notify();
            }
            return;
        }
        if self.hover_target.as_ref() == Some(&target) {
            return;
        }
        self.hover_target = Some(target.clone());
        self.dwell_ready_target = None;
        let started_at = Instant::now();
        self.hover_started_at = Some(started_at);
        cx.notify();

        let dwell = Duration::from_millis(HOVER_DWELL_MS);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(dwell).await;
            let _ = this.update(cx, |view, cx| {
                if view.hover_target.as_ref() == Some(&target)
                    && view.hover_started_at == Some(started_at)
                    && hover_dwell_ready(Some(started_at), Instant::now())
                {
                    view.dwell_ready_target = Some(target);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn open_or_enter_row(&self, row_ix: usize, _window: &mut Window, cx: &mut Context<Self>) {
        let (location, entry) = {
            let state = self.store.read(cx).state();
            let pane = state.pane(self.pane);
            (pane.location().cloned(), pane.visible_row(row_ix).cloned())
        };
        let Some(entry) = entry else {
            return;
        };
        if entry.is_dir {
            self.dispatch(
                Command::ActivateRow {
                    pane: self.pane,
                    row: row_ix,
                },
                cx,
            );
        } else if let Some(parent) = location {
            self.dispatch(
                Command::ClickRow {
                    pane: self.pane,
                    row: row_ix,
                    modifiers: ClickModifiers {
                        command: false,
                        shift: false,
                    },
                },
                cx,
            );
            self.dispatch(Command::RequestPreview { parent, entry }, cx);
        }
    }

    fn download_open_row(&self, row_ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (location, entry) = {
            let state = self.store.read(cx).state();
            let pane = state.pane(self.pane);
            (pane.location().cloned(), pane.visible_row(row_ix).cloned())
        };
        if let (Some(parent), Some(entry)) = (location, entry)
            && !entry.is_dir
        {
            (self.on_open_file)(parent, entry, window, cx);
        }
    }

    /// Records that Finder files are over the pane, keeping the overlay's count
    /// in step without notifying on every pointer move.
    fn note_external_drag(&mut self, count: usize, cx: &mut Context<Self>) {
        if !self.external_drop_active || self.external_drop_count != count {
            self.external_drop_active = true;
            self.external_drop_count = count;
            self.drop_notice = None;
            cx.notify();
        }
    }

    fn clear_external_drag(&mut self, cx: &mut Context<Self>) {
        if self.external_drop_active || self.external_drop_count != 0 {
            self.external_drop_active = false;
            self.external_drop_count = 0;
            cx.notify();
        }
    }

    /// Routes an accepted Finder drop to the shell, or records an honest reason
    /// it was skipped. Only `ExternalPaths` reaches this method, so internal tab
    /// and pinned drags never enter the upload path.
    fn handle_external_drop(
        &mut self,
        raw: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.external_drop_active = false;
        self.external_drop_count = 0;
        let (has_open_folder, modal_active) = {
            let state = self.store.read(cx).state();
            (
                state.pane(self.pane).location().is_some(),
                state.active_sheet() != ActiveSheet::None || self.context_menu.is_some(),
            )
        };
        match drop_acceptance(has_open_folder, modal_active) {
            Ok(()) => {
                let paths = normalize_dropped_paths(raw);
                if paths.is_empty() {
                    self.drop_notice = Some(DropRejection::NoPaths);
                } else {
                    self.drop_notice = None;
                    (self.on_external_drop)(paths, self.pane, window, cx);
                }
            }
            Err(reason) => self.drop_notice = Some(reason),
        }
        cx.notify();
    }

    /// The whole-selection payload, computed once per render and shared by
    /// every selected row instead of re-scanning the pane per painted row.
    fn selection_drag_payload(&self, parent: &CloudPath, cx: &App) -> Option<Rc<CloudDragPayload>> {
        let entries = self
            .store
            .read(cx)
            .state()
            .pane(self.pane)
            .selected_entries();
        let items = selected_drag_items(parent, &entries);
        if items.is_empty() {
            return None;
        }
        let label = match entries.as_slice() {
            [entry] => SharedString::from(entry.name.as_str()),
            _ => SharedString::from(format!("已选 {} 项", items.len())),
        };
        Some(Rc::new(CloudDragPayload { items, label }))
    }

    /// The payload for one unselected row: a single join and no selection
    /// scan, so scrolling a large folder stays linear.
    fn row_drag_payload(
        &self,
        ix: usize,
        row: &RowDisplayData,
        parent: &CloudPath,
        cx: &App,
    ) -> Option<Rc<CloudDragPayload>> {
        let entry = self
            .store
            .read(cx)
            .state()
            .pane(self.pane)
            .visible_row(ix)
            .cloned()?;
        let items = selected_drag_items(parent, std::slice::from_ref(&entry));
        (!items.is_empty()).then(|| {
            Rc::new(CloudDragPayload {
                items,
                label: row.name.clone(),
            })
        })
    }

    /// Attaches the row drag and its drag-out resolver to one row/card element.
    /// The payload type is private to this view, so the tab bar and pinned
    /// sidebar keep their own internal drags untouched.
    fn with_row_drag<T>(&self, element: T, payload: Option<Rc<CloudDragPayload>>) -> T
    where
        T: gpui_kit::StatefulInteractiveElement,
    {
        let Some(payload) = payload else {
            return element;
        };
        let provider = self.local_drag_provider.clone();
        let request = self.on_drag_out_request.clone();
        element
            .on_drag(
                payload,
                |payload: &Rc<CloudDragPayload>, _offset, _window, cx| {
                    let preview = payload.preview();
                    cx.new(|_| preview)
                },
            )
            .external_drag_payload(move |payload: &Rc<CloudDragPayload>, window, cx| {
                let items = payload.items.clone();
                let local = (provider)(&items)
                    .map(normalize_local_drag_files)
                    .filter(|files| !files.is_empty());
                match local {
                    Some(files) => Some(ExternalDragPayload::Files(FileDragPaths::new(
                        files.into_iter().map(|file| (file.path, file.is_dir)),
                    ))),
                    None => {
                        // Nothing local exists to hand the platform: ask the
                        // shell for a download instead of faking a file drag.
                        (request)(items, window, cx);
                        None
                    }
                }
            })
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        let mods = &event.keystroke.modifiers;
        let cmd = mods.platform || mods.control;

        if cmd && !mods.alt {
            match key {
                "a" | "A" if !mods.shift => {
                    self.dispatch(Command::SelectAll { pane: self.pane }, cx);
                    return;
                }
                "c" | "C" if mods.shift => {
                    (self.on_copy_selected)(self.pane, window, cx);
                    return;
                }
                "c" | "C" if !mods.shift => {
                    let paths = {
                        let state = self.store.read(cx).state();
                        let pane = state.pane(self.pane);
                        pane.selection_entries_with_path()
                            .map(|(parent, entries)| {
                                entries
                                    .into_iter()
                                    .filter_map(|e| parent.join(&e.name).ok())
                                    .map(|p| p.to_string())
                                    .collect::<Vec<_>>()
                            })
                            .unwrap_or_default()
                    };
                    if !paths.is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(paths.join("\n")));
                    }
                    return;
                }
                "v" | "V" if !mods.shift => {
                    (self.on_copy_selected)(self.pane, window, cx);
                    return;
                }
                _ => {}
            }
        }

        let view_mode = self.store.read(cx).state().browse_view_mode();
        if view_mode == BrowseViewMode::MillerColumns && !mods.alt && !cmd {
            if key == "left" {
                self.dispatch(Command::NavigateUp { pane: self.pane }, cx);
                return;
            }
            if key == "right" {
                if let Some(focus_ix) = self.store.read(cx).state().pane(self.pane).focus_position()
                    && self.rows.get(focus_ix).is_some_and(|r| r.is_dir)
                {
                    self.open_or_enter_row(focus_ix, window, cx);
                }
                return;
            }
        }

        let movement = match key {
            "up" => Some(FocusMovement::Up),
            "down" => Some(FocusMovement::Down),
            "left"
                if matches!(
                    view_mode,
                    BrowseViewMode::CompactGrid
                        | BrowseViewMode::LargeGrid
                        | BrowseViewMode::Gallery
                ) =>
            {
                Some(FocusMovement::Up)
            }
            "right"
                if matches!(
                    view_mode,
                    BrowseViewMode::CompactGrid
                        | BrowseViewMode::LargeGrid
                        | BrowseViewMode::Gallery
                ) =>
            {
                Some(FocusMovement::Down)
            }
            "home" => Some(FocusMovement::Home),
            "end" => Some(FocusMovement::End),
            "pageup" => Some(FocusMovement::PageUp),
            "pagedown" => Some(FocusMovement::PageDown),
            _ => None,
        };
        if let Some(movement) = movement {
            self.dispatch(
                Command::MoveFocus {
                    pane: self.pane,
                    movement,
                    extend: mods.shift,
                },
                cx,
            );
            // A chip hides rows the session still walks over. Step on in the
            // same direction until the focus lands on a painted row, so an
            // arrow key never moves the highlight somewhere invisible. The
            // loop is bounded by the row count: at the end of the listing the
            // dispatch simply stops moving.
            if !mods.shift && self.display.is_some() {
                for _ in 0..self.rows.len() {
                    let Some(focus_ix) =
                        self.store.read(cx).state().pane(self.pane).focus_position()
                    else {
                        break;
                    };
                    if self.display_position(focus_ix).is_some() {
                        break;
                    }
                    self.dispatch(
                        Command::MoveFocus {
                            pane: self.pane,
                            movement,
                            extend: false,
                        },
                        cx,
                    );
                }
            }
            if let Some(focus_ix) = self.store.read(cx).state().pane(self.pane).focus_position()
                && let Some(painted_ix) = self.display_position(focus_ix)
            {
                self.scroll_handle
                    .scroll_to_item(painted_ix, ScrollStrategy::Nearest);
            }
            return;
        }

        match key {
            "enter" => {
                if let Some(focus_ix) = self.store.read(cx).state().pane(self.pane).focus_position()
                {
                    self.open_or_enter_row(focus_ix, window, cx);
                } else {
                    self.dispatch(Command::ActivateSelected { pane: self.pane }, cx);
                }
                return;
            }
            "backspace" => {
                self.dispatch(Command::NavigateUp { pane: self.pane }, cx);
                return;
            }
            "escape" => {
                self.drop_notice = None;
                self.clear_external_drag(cx);
                if self.context_menu.take().is_some() {
                    cx.notify();
                    return;
                }
                self.dispatch(Command::ClearSelection { pane: self.pane }, cx);
                return;
            }
            _ => {}
        }

        // Type-ahead jump on single printable character without modifiers.
        if !cmd
            && !mods.alt
            && key.chars().count() == 1
            && let Some(ch) = key.chars().next()
            && !ch.is_control()
        {
            let now = Instant::now();
            let expired = self.type_ahead_last_at.is_none_or(|last| {
                now.saturating_duration_since(last) > Duration::from_millis(TYPE_AHEAD_RESET_MS)
            });
            if expired {
                self.type_ahead_buffer.clear();
            }
            self.type_ahead_buffer.push(ch);
            self.type_ahead_last_at = Some(now);
            let target = match self.display.as_ref() {
                Some(_) => self.find_type_ahead_in_display(&self.type_ahead_buffer),
                None => find_type_ahead_match(&self.rows, &self.type_ahead_buffer),
            };
            if let Some(target_ix) = target {
                self.dispatch(
                    Command::ClickRow {
                        pane: self.pane,
                        row: target_ix,
                        modifiers: ClickModifiers {
                            command: false,
                            shift: false,
                        },
                    },
                    cx,
                );
                if let Some(painted_ix) = self.display_position(target_ix) {
                    self.scroll_handle
                        .scroll_to_item(painted_ix, ScrollStrategy::Nearest);
                }
            }
        }
    }
}

mod drop;
mod gallery_view;
mod grid_view;
mod list_view;
mod miller_state;
mod miller_view;

use drop::{
    CloudDragPayload, DropRejection, drop_acceptance, normalize_dropped_paths,
    normalize_local_drag_files, selected_drag_items,
};
pub(crate) use drop::{LocalDragFile, drag_out_requests};

#[cfg(test)]
mod tests;
