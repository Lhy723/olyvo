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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ListColumn {
    Size,
    Modified,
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

    /// Applies a pointer delta to one divider. Invalid pointer input is
    /// ignored, while the resulting width always passes through the same
    /// min/max guard as startup restoration.
    pub(crate) fn resized(self, column: ListColumn, delta: f32) -> Self {
        let current = Self::new(self.size, self.modified);
        if !delta.is_finite() {
            return current;
        }
        match column {
            ListColumn::Size => Self::new(
                shift_list_width(
                    current.size,
                    delta,
                    MIN_LIST_SIZE_COLUMN_WIDTH,
                    MAX_LIST_SIZE_COLUMN_WIDTH,
                ),
                current.modified,
            ),
            ListColumn::Modified => Self::new(
                current.size,
                shift_list_width(
                    current.modified,
                    delta,
                    MIN_LIST_MODIFIED_COLUMN_WIDTH,
                    MAX_LIST_MODIFIED_COLUMN_WIDTH,
                ),
            ),
        }
    }
}

fn shift_list_width(value: f32, delta: f32, min: f32, max: f32) -> f32 {
    // Widen before adding so even an extreme finite delta clamps to the
    // boundary instead of overflowing to infinity and taking the fallback.
    (f64::from(value) + f64::from(delta)).clamp(f64::from(min), f64::from(max)) as f32
}

fn clamp_list_width(value: f32, default: f32, min: f32, max: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        default
    }
}
