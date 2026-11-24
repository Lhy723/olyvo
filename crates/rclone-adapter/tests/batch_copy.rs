//! Batched directory copy (finding F-A): one child per directory, not per file.
//!
//! These tests drive the adapter directly with a shell shim, so they observe
//! the real argv and the real child lifetime. They prove that N files cost one
//! child, that `--files-from` carries exactly the names the caller approved,
//! that the list file is removed afterwards, and that a cancelled batch kills
//! and reaps its child.

use olyvo_domain::CloudPath;
use olyvo_rclone::{CopyBatchOutcome, RcloneClient, RcloneError};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("olyvo-batch-copy-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn cloud(input: &str) -> CloudPath {
    CloudPath::parse(input).expect("valid cloud path")
}

fn write_shim(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

fn wait_for_file(path: &Path, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if path.exists() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

/// `ps -p <pid> -o stat=` — `None` means the process is gone.
fn process_state(pid: u32) -> Option<String> {
    let output = std::process::Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "stat="])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

fn read_pid(path: &Path) -> Option<u32> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// Records one line per spawn, every argv token, and the content of the
/// `--files-from` list file the caller handed over.
fn recording_shim(dir: &Path, trailing: &str) -> String {
    format!(
        "#!/bin/sh\n\
         echo spawn >> '{runs}'\n\
         for token in \"$@\"; do printf '%s\\n' \"$token\" >> '{args}'; done\n\
         prev=''\n\
         for token in \"$@\"; do\n\
         \x20 if [ \"$prev\" = '--files-from' ]; then\n\
         \x20   printf '%s' \"$token\" > '{listpath}'\n\
         \x20   if [ -f \"$token\" ]; then cp \"$token\" '{names}'; else echo MISSING > '{names}'; fi\n\
         \x20 fi\n\
         \x20 prev=\"$token\"\n\
         done\n\
         echo $$ > '{pid}'\n\
         {trailing}",
        runs = dir.join("runs.log").display(),
        args = dir.join("args.log").display(),
        listpath = dir.join("list-path.txt").display(),
        names = dir.join("names.txt").display(),
        pid = dir.join("child.pid").display(),
        trailing = trailing,
    )
}

fn files(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

#[test]
fn one_batch_spawns_one_child_and_passes_exactly_the_listed_names() {
    let dir = temp_dir("one-child");
    let shim = dir.join("rclone-shim");
    write_shim(&shim, &recording_shim(&dir, "exit 0\n"));
    let client = RcloneClient::with_executable(shim);

    let outcome = client
        .copy_batch_bounded(
            &cloud("one:dir"),
            &cloud("two:dir"),
            &files(&["a.txt", "b.txt", "c.txt"]),
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(
        outcome,
        CopyBatchOutcome::Completed { progress: None },
        "this shim prints no stats line, so no progress may be invented"
    );

    let runs = fs::read_to_string(dir.join("runs.log")).unwrap();
    assert_eq!(
        runs.matches("spawn").count(),
        1,
        "three files must cost exactly one child: {runs}"
    );

    let args: Vec<String> = fs::read_to_string(dir.join("args.log"))
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(args[0], "copy");
    assert_eq!(args[1], "one:dir");
    assert_eq!(args[2], "two:dir");
    assert!(
        args.iter().any(|arg| arg == "--ignore-existing"),
        "the batch must never overwrite: {args:?}"
    );
    // V3-2A: stats are structured JSON on stderr, never the human form.
    for expected in [
        "--stats",
        "1s",
        "--stats-one-line",
        "--use-json-log",
        "--log-level",
        "NOTICE",
        "--stats-log-level",
        "NOTICE",
    ] {
        assert!(
            args.iter().any(|arg| arg == expected),
            "the batch argv must carry {expected}: {args:?}"
        );
    }
    assert!(
        !args.iter().any(|arg| arg == "--stats=0"),
        "stats must not be disabled any more: {args:?}"
    );
    for forbidden in ["sync", "delete", "purge", "move", "moveto", "copyto"] {
        assert!(
            !args.iter().any(|arg| arg == forbidden),
            "{forbidden} must not run: {args:?}"
        );
    }

    let names = fs::read_to_string(dir.join("names.txt")).unwrap();
    assert_eq!(names, "a.txt\nb.txt\nc.txt\n", "--files-from content");

    // The list file is a transient; it must not survive the batch.
    let list_path = fs::read_to_string(dir.join("list-path.txt")).unwrap();
    assert!(!list_path.is_empty(), "the shim saw --files-from");
    assert!(
        !Path::new(&list_path).exists(),
        "the list file must be deleted: {list_path}"
    );

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_non_zero_exit_is_reported_as_a_failed_batch_not_an_error() {
    let dir = temp_dir("failed");
    let shim = dir.join("rclone-shim");
    write_shim(&shim, &recording_shim(&dir, "exit 3\n"));
    let client = RcloneClient::with_executable(shim);

    let outcome = client
        .copy_batch_bounded(
            &cloud("one:dir"),
            &cloud("two:dir"),
            &files(&["a.txt"]),
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(
        outcome,
        CopyBatchOutcome::Failed(Some(3)),
        "the caller must still be able to inspect what landed"
    );
    assert_eq!(
        fs::read_to_string(dir.join("runs.log"))
            .unwrap()
            .matches("spawn")
            .count(),
        1
    );

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn cancelling_a_batch_kills_and_reaps_the_child_and_removes_the_list() {
    let dir = temp_dir("cancel");
    let shim = dir.join("rclone-shim");
    write_shim(&shim, &recording_shim(&dir, "sleep 30\nexit 0\n"));
    let client = RcloneClient::with_executable(shim);

    let cancel = Arc::new(AtomicBool::new(false));
    let pid_path = dir.join("child.pid");
    let trigger = std::thread::spawn({
        let cancel = Arc::clone(&cancel);
        let pid_path = pid_path.clone();
        move || {
            assert!(
                wait_for_file(&pid_path, Duration::from_secs(5)),
                "the batch child never started"
            );
            std::thread::sleep(Duration::from_millis(150));
            let requested_at = Instant::now();
            cancel.store(true, Ordering::SeqCst);
            requested_at
        }
    });

    let outcome = client
        .copy_batch_bounded(
            &cloud("one:dir"),
            &cloud("two:dir"),
            &files(&["a.txt", "b.txt", "c.txt"]),
            &cancel,
        )
        .expect("a cancelled batch is not an error");
    let reaped_at = Instant::now();
    let cancel_requested_at = trigger.join().unwrap();

    assert_eq!(outcome, CopyBatchOutcome::Cancelled);
    let elapsed = reaped_at.saturating_duration_since(cancel_requested_at);
    assert!(
        elapsed < Duration::from_secs(1),
        "cancel took {elapsed:?}; the budget is < 1 s"
    );

    let pid = read_pid(&pid_path).expect("the shim wrote its pid");
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut state = process_state(pid);
    while matches!(&state, Some(text) if text.starts_with('Z')) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
        state = process_state(pid);
    }
    assert!(
        state.is_none(),
        "child {pid} survived the batch cancel: {state:?}"
    );

    let list_path = fs::read_to_string(dir.join("list-path.txt")).unwrap();
    assert!(
        !list_path.is_empty() && !Path::new(&list_path).exists(),
        "a cancelled batch must delete its list file: {list_path}"
    );

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_batch_refuses_names_that_leave_the_source_directory() {
    let dir = temp_dir("names");
    let shim = dir.join("rclone-shim");
    write_shim(&shim, &recording_shim(&dir, "exit 0\n"));
    let client = RcloneClient::with_executable(shim);

    for name in ["../escape.txt", "/absolute.txt", "nested/../../x", ""] {
        let error = client
            .copy_batch_bounded(
                &cloud("one:dir"),
                &cloud("two:dir"),
                &files(&[name]),
                &AtomicBool::new(false),
            )
            .unwrap_err();
        assert!(
            matches!(error, RcloneError::InvalidResponse),
            "{name:?} produced {error:?}"
        );
    }
    assert!(
        !dir.join("runs.log").exists(),
        "an invalid name must never reach a child"
    );

    let _ = fs::remove_dir_all(dir);
}
