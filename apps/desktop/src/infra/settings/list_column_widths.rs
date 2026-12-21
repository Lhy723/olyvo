//! List trailing-column widths (`ListColumnWidths`), split out of
//! `infra/settings.rs`.
//!
//! The parent module owns the on-disk preference files and grew past the
//! `1,200`-line implementation cap when the thumbnail cache budget landed, so
//! this self-contained geometry block moved here. It is re-exported from
//! `settings`, which stays the single import path for the views. Pure values:
//! no I/O, no GPUI, no state.

/// Default List trailing-column widths, in physical pixels.
pub(crate) const DEFAULT_LIST_SIZE_COLUMN_WIDTH: f32 = 104.;
pub(crate) const DEFAULT_LIST_MODIFIED_COLUMN_WIDTH: f32 = 148.;
/// Fixed safety bounds keep pointer deltas and corrupted settings from
/// producing extreme layout widths. Values outside these bounds are clamped
/// on load and while dragging; non-finite values fall back to the defaults.
pub(crate) const MIN_LIST_SIZE_COLUMN_WIDTH: f32 = 64.;
pub(crate) const MAX_LIST_SIZE_COLUMN_WIDTH: f32 = 320.;
pub(crate) const MIN_LIST_MODIFIED_COLUMN_WIDTH: f32 = 96.;
pub(crate) const MAX_LIST_MODIFIED_COLUMN_WIDTH: f32 = 480.;
/// Keyboard steps move the divider by the same boundary delta as a pointer:
/// a plain arrow key nudges `8px`, Shift moves `32px`.
pub(crate) const LIST_COLUMN_KEYBOARD_STEP: f32 = 8.;
pub(crate) const LIST_COLUMN_KEYBOARD_COARSE_STEP: f32 = 32.;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ListColumn {
    Size,
    Modified,
}

impl ListColumn {
    /// Human-readable column name shared by tooltips and accessible labels.
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Size => "大小",
            Self::Modified => "修改时间",
        }
    }
}

/// One shared width pair for the List header, real rows and loading skeleton.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ListColumnWidths {
    pub(crate) size: f32,
    pub(crate) modified: f32,
}

impl Default for ListColumnWidths {
    fn default() -> Self {
        Self {
            size: DEFAULT_LIST_SIZE_COLUMN_WIDTH,
            modified: DEFAULT_LIST_MODIFIED_COLUMN_WIDTH,
        }
    }
}

impl ListColumnWidths {
    /// Clamps persisted or caller-supplied pixel values. NaN and infinities
    /// use the corresponding default rather than leaking into GPUI layout.
    pub(crate) fn new(size: f32, modified: f32) -> Self {
        Self {
            size: clamp_list_width(
                size,
                DEFAULT_LIST_SIZE_COLUMN_WIDTH,
                MIN_LIST_SIZE_COLUMN_WIDTH,
                MAX_LIST_SIZE_COLUMN_WIDTH,
            ),
            modified: clamp_list_width(
                modified,
                DEFAULT_LIST_MODIFIED_COLUMN_WIDTH,
                MIN_LIST_MODIFIED_COLUMN_WIDTH,
                MAX_LIST_MODIFIED_COLUMN_WIDTH,
            ),
        }
    }

    /// Width of one trailing column, already clamped to its bounds.
    pub(crate) fn width(self, column: ListColumn) -> f32 {
        match column {
            ListColumn::Size => self.size,
            ListColumn::Modified => self.modified,
        }
    }

    /// Applies a horizontal divider movement to one column. Every divider sits
    /// on the left edge of its trailing fixed-width column, so moving the
    /// boundary right (`+delta`) narrows that column by `delta`, and moving it
    /// left (`-delta`) widens it by `delta`: the boundary tracks the pointer
    /// 1:1. Invalid input is ignored, while the resulting width always passes
    /// through the same min/max guard as startup restoration.
    pub(crate) fn resized(self, column: ListColumn, boundary_delta: f32) -> Self {
        let current = Self::new(self.size, self.modified);
        if !boundary_delta.is_finite() {
            return current;
        }
        match column {
            ListColumn::Size => Self::new(
                shift_list_width(
                    current.size,
                    -boundary_delta,
                    MIN_LIST_SIZE_COLUMN_WIDTH,
                    MAX_LIST_SIZE_COLUMN_WIDTH,
                ),
                current.modified,
            ),
            ListColumn::Modified => Self::new(
                current.size,
                shift_list_width(
                    current.modified,
                    -boundary_delta,
                    MIN_LIST_MODIFIED_COLUMN_WIDTH,
                    MAX_LIST_MODIFIED_COLUMN_WIDTH,
                ),
            ),
        }
    }

    /// Restores only `column` to its default width, keeping the other column's
    /// custom width (still clamped like every other write).
    pub(crate) fn reset_column(self, column: ListColumn) -> Self {
        match column {
            ListColumn::Size => Self::new(DEFAULT_LIST_SIZE_COLUMN_WIDTH, self.modified),
            ListColumn::Modified => Self::new(self.size, DEFAULT_LIST_MODIFIED_COLUMN_WIDTH),
        }
    }

    /// Boundary movement for a plain arrow key: Left moves the divider left
    /// (widening the trailing column), Right moves it right (narrowing it).
    /// Shift selects the coarse step; every other key returns `None`.
    pub(crate) fn keyboard_boundary_delta(key: &str, shift: bool) -> Option<f32> {
        let step = if shift {
            LIST_COLUMN_KEYBOARD_COARSE_STEP
        } else {
            LIST_COLUMN_KEYBOARD_STEP
        };
        match key {
            "left" => Some(-step),
            "right" => Some(step),
            _ => None,
        }
    }
}

fn shift_list_width(value: f32, width_delta: f32, min: f32, max: f32) -> f32 {
    // Widen before adding so even an extreme finite delta clamps to the
    // boundary instead of overflowing to infinity and taking the fallback.
    (f64::from(value) + f64::from(width_delta)).clamp(f64::from(min), f64::from(max)) as f32
}

fn clamp_list_width(value: f32, default: f32, min: f32, max: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        default
    }
}
