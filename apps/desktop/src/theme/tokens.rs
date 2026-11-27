//! Shared spacing, radius, typography and overlay-layer tokens.
//!
//! Views should use these constants instead of repeating magic numbers. Color
//! always comes from the active GPUI theme / [`Palette`](super::Palette).

use gpui_kit::Pixels;
use gpui_kit::px;

pub(crate) const SPACE_XS: Pixels = px(4.);
pub(crate) const SPACE_SM: Pixels = px(8.);
pub(crate) const SPACE_MD: Pixels = px(12.);
pub(crate) const SPACE_LG: Pixels = px(16.);

pub(crate) const RADIUS_SM: Pixels = px(6.);
pub(crate) const RADIUS_MD: Pixels = px(8.);
pub(crate) const RADIUS_LG: Pixels = px(12.);
pub(crate) const RADIUS_PILL: Pixels = px(999.);

pub(crate) const FONT_XS: Pixels = px(11.);
pub(crate) const FONT_SM: Pixels = px(12.);
pub(crate) const FONT_MD: Pixels = px(14.);

/// Breadcrumb/context popovers and other transient workspace layers.
pub(crate) const Z_POPOVER: u16 = 30;
/// Modal sheets and the command palette.
pub(crate) const Z_MODAL: u16 = 40;
/// Toasts stay above workspace content but below modal dialogs.
pub(crate) const Z_TOAST: u16 = 50;
