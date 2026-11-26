//! Cancel latency against a real child process (V2-A2).
//!
//! `TransferService::cancel` must tear down the rclone child in well under a
//! second. The kill + reap happens in the adapter, so this test drives the
//! adapter directly with a shim that ignores SIGTERM-free exits and simply
//! sleeps: only an explicit kill can end it.

use olyvo_domain::CloudPath;
use olyvo_rclone::{CopyOutcome, CopyRequest, RcloneClient};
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
    let dir =
        std::env::temp_dir().join(format!("olyvo-cancel-latency-{tag}-{}", std::process::id()));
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

/// `ps -p <pid> -o stat=` — empty means the process is gone; a leading `Z`
/// means it was left as a zombie.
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

#[test]
fn cancelling_a_hung_child_reaps_it_in_well_under_a_second() {
    let dir = temp_dir("hung");
    let pid_path = dir.join("child.pid");
    let shim = dir.join("rclone-shim");
    // A child that only dies when killed: it ignores nothing explicitly, but
    // `sleep` never checks the cancel flag, so only the adapter's kill ends it.
    write_shim(
        &shim,
        &format!(
            "#!/bin/sh\necho $$ > '{}'\nsleep 30\nexit 0\n",
            pid_path.display()
        ),
    );

    let client = RcloneClient::with_executable(shim);
    let cancel = Arc::new(AtomicBool::new(false));
    let request = CopyRequest {
        source: cloud("one:a.txt"),
        destination: cloud("two:a.txt"),
        is_dir: false,
        bandwidth_limit_kib: None,
    };

    let cancel_from_thread = Arc::clone(&cancel);
    let trigger = std::thread::spawn({
        let pid_path = pid_path.clone();
        move || {
            assert!(
                wait_for_file(&pid_path, Duration::from_secs(5)),
                "the shim never started"
            );
            std::thread::sleep(Duration::from_millis(150));
            let requested_at = Instant::now();
            cancel_from_thread.store(true, Ordering::SeqCst);
            requested_at
        }
    });

    let outcome = client
        .copy_item(&request, &cancel)
        .expect("a cancelled copy is not an error");
    let reaped_at = Instant::now();
    let cancel_requested_at = trigger.join().unwrap();

    assert_eq!(outcome, CopyOutcome::Cancelled);

    let elapsed = reaped_at.saturating_duration_since(cancel_requested_at);
    assert!(
        elapsed < Duration::from_millis(1000),
        "cancel took {elapsed:?}; the budget is < 1 s"
    );

    let pid = read_pid(&pid_path).expect("the shim wrote its pid");
    // `ps` needs a moment after the reap.
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut state = process_state(pid);
    while matches!(&state, Some(text) if text.starts_with('Z')) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
        state = process_state(pid);
    }
    assert!(
        state.is_none(),
        "child {pid} survived the cancel: {state:?}"
    );

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn cancelling_before_the_spawn_never_starts_a_child() {
    let dir = temp_dir("precancel");
    let pid_path = dir.join("child.pid");
    let shim = dir.join("rclone-shim");
    write_shim(
        &shim,
        &format!(
            "#!/bin/sh\necho $$ > '{}'\nsleep 30\nexit 0\n",
            pid_path.display()
        ),
    );

    let client = RcloneClient::with_executable(shim);
    let cancel = AtomicBool::new(true);
    let request = CopyRequest {
        source: cloud("one:a.txt"),
        destination: cloud("two:a.txt"),
        is_dir: false,
        bandwidth_limit_kib: None,
    };

    let started = Instant::now();
    let outcome = client
        .copy_item(&request, &cancel)
        .expect("a pre-cancelled copy is not an error");
    assert_eq!(outcome, CopyOutcome::Cancelled);
    assert!(started.elapsed() < Duration::from_millis(500));
    assert!(
        !pid_path.exists(),
        "a pre-cancelled request must not spawn rclone at all"
    );

    let _ = fs::remove_dir_all(dir);
}
