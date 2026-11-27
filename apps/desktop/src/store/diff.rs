//! Bounded, read-only recursive Folder Diff loading. The adapter owns child
//! cancellation and kill+reap; this module owns the item/time budgets and the
//! honest partial-result flag.

use crate::infra::rclone_backend::location_client;
use olyvo_domain::{
    CloudPath, RecursiveFolderDiffSummary, RelativeDiffFile, compare_relative_files,
};
use olyvo_rclone::{RcloneClient, RcloneFailure, StreamingOptions};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

pub(crate) const MAX_RECURSIVE_DIFF_ITEMS: usize = 5_000;
pub(crate) const RECURSIVE_DIFF_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RecursiveDiffFailure {
    Cancelled,
    Failed,
}

struct SideScan {
    files: Vec<RelativeDiffFile>,
    truncated: bool,
}

fn scan_side(
    client: &RcloneClient,
    path: &CloudPath,
    cancel: &AtomicBool,
    deadline: Instant,
) -> Result<SideScan, RecursiveDiffFailure> {
    if cancel.load(Ordering::Relaxed) {
        return Err(RecursiveDiffFailure::Cancelled);
    }
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Ok(SideScan {
            files: Vec::new(),
            truncated: true,
        });
    }
    let mut files = Vec::new();
    let mut limit_hit = false;
    let result = client.stream_recursive_listing_with_options(
        path,
        StreamingOptions {
            files_only: true,
            no_mimetype: true,
        },
        remaining,
        cancel,
        |entry| {
            if entry.is_dir || files.len() >= MAX_RECURSIVE_DIFF_ITEMS || Instant::now() >= deadline
            {
                limit_hit = true;
                cancel.store(true, Ordering::Relaxed);
                return;
            }
            files.push(RelativeDiffFile {
                relative_path: entry.path,
                bytes: entry.bytes,
                modified_at: entry.modified_at,
            });
        },
    );
    match result {
        Ok(summary) => Ok(SideScan {
            files,
            truncated: summary.skipped_lines > 0,
        }),
        Err(RcloneFailure::TimedOut { .. }) => Ok(SideScan {
            files,
            truncated: true,
        }),
        Err(RcloneFailure::Cancelled) if limit_hit => Ok(SideScan {
            files,
            truncated: true,
        }),
        Err(RcloneFailure::Cancelled) => Err(RecursiveDiffFailure::Cancelled),
        Err(_) => Err(RecursiveDiffFailure::Failed),
    }
}

pub(crate) fn load_recursive_diff_with_client(
    client: RcloneClient,
    left: &CloudPath,
    right: &CloudPath,
    cancel: &AtomicBool,
) -> Result<RecursiveFolderDiffSummary, RecursiveDiffFailure> {
    let deadline = Instant::now() + RECURSIVE_DIFF_TIMEOUT;
    let left_scan = scan_side(&client, left, cancel, deadline)?;
    let mut truncated = left_scan.truncated;
    let right_scan = if truncated || cancel.load(Ordering::Relaxed) {
        SideScan {
            files: Vec::new(),
            truncated: true,
        }
    } else {
        let scan = scan_side(&client, right, cancel, deadline)?;
        truncated |= scan.truncated;
        scan
    };
    Ok(compare_relative_files(
        &left_scan.files,
        &right_scan.files,
        truncated,
    ))
}

pub(crate) fn load_recursive_diff(
    left: &CloudPath,
    right: &CloudPath,
    cancel: &AtomicBool,
) -> Result<RecursiveFolderDiffSummary, RecursiveDiffFailure> {
    load_recursive_diff_with_client(location_client(RcloneClient::new()), left, right, cancel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use olyvo_domain::CloudPath;
    use std::{fs, os::unix::fs::PermissionsExt as _, sync::Arc, thread, time::Duration};

    #[test]
    fn recursive_loader_uses_files_only_no_mimetype_and_safe_relative_paths() {
        let dir =
            std::env::temp_dir().join(format!("olyvo-recursive-diff-argv-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let script = dir.join("rclone");
        let args_file = dir.join("args");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nprintf '[\\n{{\"Path\":\"sub/a.txt\",\"Name\":\"a.txt\",\"IsDir\":false,\"Size\":1,\"ModTime\":\"2026-01-01T00:00:00Z\"}}\\n]\\n'\n",
                args_file.display()
            ),
        )
        .unwrap();
        let mut permissions = fs::metadata(&script).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&script, permissions).unwrap();
        let left = CloudPath::parse("drive:a").unwrap();
        let right = CloudPath::parse("backup:b").unwrap();
        let summary = load_recursive_diff_with_client(
            RcloneClient::with_executable(script),
            &left,
            &right,
            &AtomicBool::new(false),
        )
        .unwrap();
        let args = fs::read_to_string(&args_file).unwrap();
        assert!(args.lines().any(|line| line == "--files-only"));
        assert!(args.lines().any(|line| line == "--no-mimetype"));
        assert_eq!(summary.identical, 1, "{summary:?}");
        assert!(summary.entries.iter().all(|entry| match entry {
            olyvo_domain::RecursiveDiffEntry::Identical(file) => file.relative_path == "sub/a.txt",
            _ => false,
        }));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancelling_recursive_diff_kills_and_reaps_the_child() {
        let dir = std::env::temp_dir().join(format!(
            "olyvo-recursive-diff-cancel-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let script = dir.join("rclone");
        let pid_file = dir.join("pid");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\necho $$ > '{}'\nprintf '[\\n{{\"Path\":\"a.txt\",\"Name\":\"a.txt\",\"IsDir\":false,\"Size\":1}}\\n'\nwhile [ ! -f '{}/release' ]; do sleep 0.01; done\nprintf ']\\n'\n",
                pid_file.display(),
                dir.display()
            ),
        )
        .unwrap();
        let mut permissions = fs::metadata(&script).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&script, permissions).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let worker = thread::spawn(move || {
            load_recursive_diff_with_client(
                RcloneClient::with_executable(script),
                &CloudPath::parse("drive:a").unwrap(),
                &CloudPath::parse("backup:b").unwrap(),
                &worker_cancel,
            )
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        let pid = loop {
            if let Ok(contents) = fs::read_to_string(&pid_file)
                && let Ok(pid) = contents.trim().parse::<i32>()
            {
                break pid;
            }
            if Instant::now() >= deadline {
                panic!("child did not publish a pid before the test deadline");
            }
            thread::sleep(Duration::from_millis(5));
        };
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(worker.join().unwrap(), Err(RecursiveDiffFailure::Cancelled));
        // `kill(pid, 0)` fails once the child has been reaped.
        let mut reaped = false;
        while Instant::now() < deadline {
            let alive = std::process::Command::new("kill")
                .args(["-0", &pid.to_string()])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|status| status.success());
            if !alive {
                reaped = true;
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!(reaped, "cancelled recursive child must be reaped");
        let _ = fs::remove_dir_all(&dir);
    }
}
