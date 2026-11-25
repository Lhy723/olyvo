//! Arc Floating Canvas theme tokens, WCAG-checked semantic palette, and root
//! vibrancy plugin.

#![allow(dead_code)]

pub(crate) mod palette;
pub(crate) mod root_plugin;
pub(crate) mod tokens;

#[allow(unused_imports)]
pub(crate) use palette::{
    CARD_MIN_WIDTH, DOCK_MAX_HEIGHT, INSPECTOR_WIDTH, MIN_PANE_WIDTH, Palette, SEARCH_MAX_WIDTH,
    SEARCH_MODAL_WIDTH, SIDEBAR_WIDTH, TOOLBAR_HEIGHT, apply_theme_tuning, card_surface,
    empty_state, tabular_figures, tune_theme,
};
#[allow(unused_imports)]
pub(crate) use root_plugin::{OlyvoRootPlugin, register_root_plugin};
