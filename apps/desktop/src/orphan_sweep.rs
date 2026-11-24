//! Cleans up rclone children orphaned by a previous crash.
//!
//! A cancelled or finished copy kills and reaps its child, but `SIGKILL` on the
//! app gives no chance to do that: the in-flight `rclone copy`/`copyto` is
//! reparented to `launchd` and keeps uploading its current file. Measured on a
//! forced kill, it finished one file and exited — bounded, but it still writes
//! after the user believes the app is gone, and a retry can race it.
//!
//! At startup we therefore look for exactly those leftovers: a process that
//!
//! 1. is reparented to `init` (`ppid == 1`),
//! 2. runs the Olyvo-managed rclone, and
//! 3. carries `--config=<app-owned rclone.conf>` in its argv,
//!
//! and terminate it. A user's own rclone (different config or not orphaned) is
//! never touched. Nothing is logged: a PID or path must not reach a channel.

use std::{path::Path, process::Command};

/// Selects the PIDs to terminate from one `ps` line per process.
///
/// Kept pure so the matching rules are testable without spawning processes.
/// `command` is the raw argv string; `config_flag` is the exact
/// `--config=<path>` token that identifies the app-owned config.
pub(crate) fn orphan_pids(ps_output: &str, expected_config: &Path) -> Vec<u32> {
    let mut victims = Vec::new();
    for line in ps_output.lines() {
        let Some((pid, ppid, command)) = split_fields(line) else {
            continue;
        };
        // Only true orphans: a live app still owns its children.
        if ppid != 1 {
            continue;
        }
        if !uses_config(command, expected_config) {
            continue;
        }
        // Never touch anything that is not an rclone invocation.
        let program = command.split_whitespace().next().unwrap_or_default();
        if program.rsplit('/').next() != Some("rclone") {
            continue;
        }
        victims.push(pid);
    }
    victims
}

/// True when the argv carries `--config=<the app-owned config>`.
///
/// The value is compared canonically, so a differently-cased path on a
/// case-insensitive filesystem, or a symlinked temp path, still matches the same
/// file. The app always appends the flag last, so the remainder is the value.
fn uses_config(command: &str, expected: &Path) -> bool {
    let Some(rest) = command.split("--config=").nth(1) else {
        return false;
    };
    let value = rest.split(" --").next().unwrap_or(rest).trim();
    if value.is_empty() {
        return false;
    }
    match (Path::new(value).canonicalize(), expected.canonicalize()) {
        (Ok(actual), Ok(wanted)) => actual == wanted,
        _ => value == expected.to_string_lossy(),
    }
}

/// Splits `ps -axo pid=,ppid=,command=` output, where the command keeps its
/// internal spacing (the app config path contains a space).
fn split_fields(line: &str) -> Option<(u32, u32, &str)> {
    let mut bounds = [0usize; 3];
    let mut cursor = 0;
    for (field, bound) in bounds.iter_mut().enumerate() {
        while cursor < line.len() && line.as_bytes()[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor >= line.len() {
            return None;
        }
        *bound = cursor;
        if field == 2 {
            break;
        }
        while cursor < line.len() && !line.as_bytes()[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
    }
    let pid = line[bounds[0]..].split_whitespace().next()?.parse().ok()?;
    let ppid = line[bounds[1]..].split_whitespace().next()?.parse().ok()?;
    Some((pid, ppid, &line[bounds[2]..]))
}

/// Terminates leftovers from a previous instance and returns how many were
/// killed. Best effort: a failure here must never block startup.
pub(crate) fn sweep_orphaned_children() -> usize {
    let Some(config) = olyvo_journal::default_data_dir().map(|dir| dir.join("rclone.conf")) else {
        return 0;
    };
    let Ok(output) = Command::new("ps")
        .args(["-axo", "pid=,ppid=,command="])
        .output()
    else {
        return 0;
    };
    if !output.status.success() {
        return 0;
    }
    let listing = String::from_utf8_lossy(&output.stdout);
    let victims = orphan_pids(&listing, &config);
    let mut killed = 0;
    for pid in victims {
        // SIGTERM first: rclone flushes and exits; a stuck child is then killed.
        if Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status()
            .is_ok_and(|status| status.success())
        {
            killed += 1;
        }
    }
    if killed > 0 {
        // Give the children a moment to exit before the first copy can start.
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    killed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config_path() -> &'static Path {
        Path::new("/Users/someone/Library/Application Support/Olyvo/rclone.conf")
    }

    fn line(pid: u32, ppid: u32, command: &str) -> String {
        format!("{pid:>6} {ppid:>6} {command}\n")
    }

    #[test]
    fn only_orphaned_app_owned_rclone_is_selected() {
        let listing = [
            // orphan + bundled rclone + our config -> yes
            line(
                101,
                1,
                "/Applications/Olyvo.app/Contents/Resources/rclone copyto drive:a backup:a --ignore-existing --config=/Users/someone/Library/Application Support/Olyvo/rclone.conf",
            ),
            // still parented by a running app -> no
            line(
                102,
                500,
                "/Applications/Olyvo.app/Contents/Resources/rclone copyto drive:a backup:a --config=/Users/someone/Library/Application Support/Olyvo/rclone.conf",
            ),
            // the user's own rclone with their own config -> no
            line(103, 1, "/opt/homebrew/bin/rclone sync /tmp drive: --config=/Users/someone/.config/rclone/rclone.conf"),
            // orphan but not rclone -> no
            line(104, 1, "/usr/bin/some-other-tool --config=/Users/someone/Library/Application Support/Olyvo/rclone.conf"),
        ]
        .concat();

        assert_eq!(orphan_pids(&listing, config_path()), vec![101]);
    }

    #[test]
    fn an_empty_listing_selects_nothing() {
        assert!(orphan_pids("", config_path()).is_empty());
        assert!(orphan_pids("\n\n", config_path()).is_empty());
    }

    #[test]
    fn a_different_config_is_never_matched() {
        let listing = line(
            201,
            1,
            "/Applications/Olyvo.app/Contents/Resources/rclone copyto a: b: --config=/tmp/other.conf",
        );
        assert!(orphan_pids(&listing, config_path()).is_empty());
    }
}
