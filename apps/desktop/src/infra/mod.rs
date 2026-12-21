//! Local persistence, caches, process utilities and diagnostics infrastructure.

pub(crate) mod app_owned_config;
pub(crate) mod app_owned_meta;
pub(crate) mod async_signal;
pub(crate) mod diagnostics;
pub(crate) mod fingerprint;
#[allow(dead_code)]
pub(crate) mod list_export;
pub(crate) mod listing_cache;
#[allow(dead_code)]
pub(crate) mod media_meta;
pub(crate) mod memory_reclaim;
pub(crate) mod orphan_sweep;
pub(crate) mod pinned;
pub(crate) mod private_fs;
pub(crate) mod proxy;
pub(crate) mod rclone_backend;
pub(crate) mod safe_write;
pub(crate) mod saved_searches;
#[allow(dead_code)]
pub(crate) mod settings;
pub(crate) mod temp_hygiene;
#[cfg(test)]
pub(crate) mod ui_path_bench;
pub(crate) mod workspaces;

/// What one inline rename of a user-authored sidebar entry did.
///
/// Both private lists ([`pinned`] aliases and [`saved_searches`] titles) share
/// this vocabulary so the shell can answer with the same honest sentence no
/// matter which list refused the change. A refusal never touches the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RenameOutcome {
    Renamed,
    /// No entry carries that id (or path) any more.
    NotFound,
    /// Another entry already shows that exact name.
    Duplicate,
    /// Empty, over-long, or carrying control characters.
    Invalid,
}

/// Trims user-authored private text and rejects what must never be stored:
/// an empty name, more than `max_chars` characters, or a control character.
///
/// Shared by the saved-search and pinned-folder stores so a rename and an add
/// accept exactly the same names.
pub(crate) fn clean_private_text(raw: &str, max_chars: usize) -> Option<String> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()
        && trimmed.chars().count() <= max_chars
        && !trimmed.chars().any(char::is_control))
    .then(|| trimmed.to_owned())
}
