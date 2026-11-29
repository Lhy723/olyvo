//! Shared spacing and radius tokens.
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
