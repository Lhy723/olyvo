//! Startup hygiene for Olyvo-private temp directories abandoned by a dead run.
//!
//! A crash or a `SIGKILL` skips every `Drop` that would have removed a private
//! scratch directory, so thumbnail, preview and download leftovers accumulate
//! under the system temp directory. This module scans **only** direct children
//! of the temp directory whose names carry one of Olyvo's own prefixes, and
//! deletes a candidate only when every guard holds:
//!
//! 1. it is a real directory — a symbolic link is never followed or removed;
//! 2. it is a direct child of the temp directory;
//! 3. it is owned by the current user;
//! 4. the encoded PID is not this process, and `kill(pid, 0)` returns `ESRCH`.
//!
//! Accepted names — the shapes the codebase writes, plus the naming contract
//! any future creator must follow:
//!
//! - `olyvo-preview-{pid}-{stamp}`, `olyvo-preview-{tag}-{pid}-{stamp}`
//!   (`preview_sheet` writes the first; the tag segment is ignored)
//! - `olyvo-thumb-{tag?}-{pid}-{stamp}` or a bare `olyvo-thumb-{pid}`
//! - `olyvo-download-{millis}-{pid}-run-{seq}` (`download_model` writes this)
//!
//! A name that does not encode a PID is left alone. Nothing is logged: a path
//! must never reach a channel. The only output is the numeric
//! `(directories, bytes)` pair in [`last_sweep`], which `diagnostics` renders
//! without any path.

use std::{fs, path::Path, sync::Mutex};

const THUMB_PREFIX: &str = "olyvo-thumb-";
const PREVIEW_PREFIX: &str = "olyvo-preview-";
const DOWNLOAD_PREFIX: &str = "olyvo-download-";

/// `kill(pid, 0)` reports `ESRCH` for a PID no process owns on every Unix.
#[cfg(unix)]
const ESRCH: i32 = 3;

/// Numeric-only result of one sweep; no field can carry a name or a path.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct TempHygieneOutcome {
    pub removed_dirs: usize,
    pub freed_bytes: u64,
}

static LAST_SWEEP: Mutex<TempHygieneOutcome> = Mutex::new(TempHygieneOutcome {
    removed_dirs: 0,
    freed_bytes: 0,
});

/// Last completed sweep, for the redacted diagnostics export.
pub(crate) fn last_sweep() -> TempHygieneOutcome {
    *LAST_SWEEP.lock().unwrap_or_else(|error| error.into_inner())
}

/// Runs the sweep on a background thread; startup never waits for it.
pub(crate) fn start_background_sweep() {
    let _ = std::thread::Builder::new()
        .name("olyvo-temp-hygiene".to_owned())
        .spawn(|| {
            let outcome = sweep(&std::env::temp_dir());
            *LAST_SWEEP.lock().unwrap_or_else(|error| error.into_inner()) = outcome;
        });
}

/// Scans `temp_root` and removes the reclaimable leftovers.
pub(crate) fn sweep(temp_root: &Path) -> TempHygieneOutcome {
    sweep_with(
        temp_root,
        std::process::id(),
        pid_is_dead,
        is_owned_by_current_user,
    )
}

/// Injectable core: tests vary liveness and ownership without spawning
/// processes or staging a second user.
pub(crate) fn sweep_with<D, O>(
    temp_root: &Path,
    current_pid: u32,
    pid_dead: D,
    owned: O,
) -> TempHygieneOutcome
where
    D: Fn(u32) -> bool,
    O: Fn(&fs::Metadata) -> bool,
{
    let mut outcome = TempHygieneOutcome::default();
    let Ok(entries) = fs::read_dir(temp_root) else {
        return outcome;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.parent() != Some(temp_root) {
            continue;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let Some(pid) = encoded_pid(name) else {
            continue;
        };
        if pid == current_pid || !pid_dead(pid) {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        // `symlink_metadata` never follows: a link is skipped, not its target.
        if meta.file_type().is_symlink() || !meta.is_dir() || !owned(&meta) {
            continue;
        }
        let bytes = dir_bytes(&path);
        if fs::remove_dir_all(&path).is_ok() {
            outcome.removed_dirs += 1;
            outcome.freed_bytes = outcome.freed_bytes.saturating_add(bytes);
        }
    }
    outcome
}

/// Extracts the PID encoded in an Olyvo-private directory name, if any.
///
/// The preview/thumbnail shapes put the PID before a numeric stamp; the
/// download shape pins it between the millisecond stamp and `-run-`.
fn encoded_pid(name: &str) -> Option<u32> {
    if let Some(rest) = name.strip_prefix(DOWNLOAD_PREFIX) {
        let (head, sequence) = rest.rsplit_once("-run-")?;
        if sequence.is_empty() {
            return None;
        }
        let (millis, pid) = head.split_once('-')?;
        return if digits(millis) { parse_pid(pid) } else { None };
    }
    let rest = name
        .strip_prefix(PREVIEW_PREFIX)
        .or_else(|| name.strip_prefix(THUMB_PREFIX))?;
    let tokens: Vec<&str> = rest.split('-').filter(|token| !token.is_empty()).collect();
    // `<tag?>` then a numeric PID followed by its numeric stamp.
    for pair in tokens.windows(2) {
        if digits(pair[0]) && digits(pair[1]) {
            return parse_pid(pair[0]);
        }
    }
    // A single numeric segment is an unambiguous bare `{pid}`.
    match tokens.as_slice() {
        [only] if digits(only) => parse_pid(only),
        _ => None,
    }
}

fn digits(token: &str) -> bool {
    !token.is_empty() && token.bytes().all(|byte| byte.is_ascii_digit())
}

/// PIDs above `i32::MAX` are not real; rejecting them also keeps the `kill`
/// cast from ever turning into a negative (process-group) probe.
fn parse_pid(token: &str) -> Option<u32> {
    token
        .parse::<u32>()
        .ok()
        .filter(|&pid| pid > 0 && pid <= i32::MAX as u32)
}

/// Total regular-file bytes under `root`, without following symlinks.
fn dir_bytes(root: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(root) else {
        return 0;
    };
    let mut sum = 0u64;
    for entry in entries.flatten() {
        let Ok(meta) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_file() {
            sum = sum.saturating_add(meta.len());
        } else if meta.is_dir() {
            sum = sum.saturating_add(dir_bytes(&entry.path()));
        }
    }
    sum
}

#[cfg(unix)]
fn pid_is_dead(pid: u32) -> bool {
    // Signal 0 delivers nothing; it only probes. `EPERM` means the process
    // exists but is not ours, which is *alive* and must never be reclaimed.
    if unsafe { kill(pid as i32, 0) } == 0 {
        return false;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(ESRCH)
}

#[cfg(not(unix))]
fn pid_is_dead(_pid: u32) -> bool {
    false
}

#[cfg(unix)]
fn is_owned_by_current_user(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    meta.uid() == unsafe { getuid() }
}

#[cfg(not(unix))]
fn is_owned_by_current_user(_meta: &fs::Metadata) -> bool {
    false
}

#[cfg(unix)]
unsafe extern "C" {
    fn getuid() -> u32;
    fn kill(pid: i32, signal: i32) -> i32;
}

#[cfg(test)]
#[path = "temp_hygiene_tests.rs"]
mod tests;
