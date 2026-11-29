//! Arc Floating Canvas theme tokens, WCAG-checked semantic palette, and root
//! vibrancy plugin.

pub(crate) mod palette;
pub(crate) mod root_plugin;
pub(crate) mod tokens;

pub(crate) use palette::{
    INSPECTOR_WIDTH, MIN_PANE_WIDTH, Palette, SIDEBAR_WIDTH, TOOLBAR_HEIGHT, apply_theme_tuning,
    tabular_figures,
};
pub(crate) use root_plugin::register_root_plugin;
