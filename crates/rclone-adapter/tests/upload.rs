//! Local-disk upload primitives (ADR-0018), driven through a shell shim.
//!
//! These tests observe the real argv and the real child lifetime: the only
//! subcommand is `copyto`/`copy`, `--ignore-existing` is always present, the
//! local path is passed as one literal argv element (never through a shell),
//! stats lines surface numeric progress, and cancellation or a deadline kills
//! and reaps the child.

use olyvo_domain::CloudPath;
use olyvo_rclone::{
    AppOwnedConfigPath, CopyBatchOutcome, RcloneClient, RcloneFailure, UploadBatchRequest,
    UploadOutcome, UploadRequest,
};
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
    let dir = std::env::temp_dir().join(format!("olyvo-upload-{tag}-{}", std::process::id()));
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

/// `ps -p <pid> -o stat=`; `None` means the process is gone.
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

/// Writes one spawn marker, every argv token, and the child pid, then runs
/// `trailing`.
fn shim_body(dir: &Path, trailing: &str) -> String {
    format!(
        "#!/bin/sh\n\
         echo spawn >> '{runs}'\n\
         for token in \"$@\"; do printf '%s\\n' \"$token\" >> '{args}'; done\n\
         echo $$ > '{pid}'\n\
         {trailing}",
        runs = dir.join("runs.log").display(),
        args = dir.join("args.log").display(),
        pid = dir.join("child.pid").display(),
        trailing = trailing,
    )
}

fn args(dir: &Path) -> Vec<String> {
    fs::read_to_string(dir.join("args.log"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn spawns(dir: &Path) -> usize {
    fs::read_to_string(dir.join("runs.log"))
        .unwrap_or_default()
        .lines()
        .count()
}

fn request(local: &Path, destination: CloudPath) -> UploadRequest {
    UploadRequest {
        local_path: local.to_path_buf(),
        destination,
        bandwidth_limit_kib: None,
    }
}

#[cfg(unix)]
#[test]
fn upload_runs_copyto_with_ignore_existing_and_reports_stats() {
    let dir = temp_dir("argv");
    let local = dir.join("报告 final.txt");
    fs::write(&local, b"hello").unwrap();
    let shim = dir.join("rclone-shim");
    let stats = r#"{"level":"notice","msg":"  1.2 MiB / 3.4 MiB, 35%, 500 KiB/s, ETA 4s","stats":{"bytes":1258291,"totalBytes":3565158,"speed":512000,"eta":4}}"#;
    write_shim(
        &shim,
        &shim_body(&dir, &format!("echo '{stats}' >&2\nexit 0\n")),
    );
    let client = RcloneClient::with_executable(shim);
    let mut snapshots = Vec::new();
    let outcome = client
        .upload_file_reporting(
            &UploadRequest {
                bandwidth_limit_kib: Some(128),
                ..request(&local, cloud("one:backup/docs/a.txt"))
            },
            Duration::from_secs(5),
            &AtomicBool::new(false),
            &mut |progress| snapshots.push(progress),
        )
        .unwrap();

    let args = args(&dir);
    assert_eq!(args[0], "copyto");
    assert_eq!(args[1], local.to_str().unwrap());
    assert_eq!(args[2], "one:backup/docs/a.txt");
    assert_eq!(args[3], "--ignore-existing");
    assert!(args.windows(2).any(|pair| pair == ["--bwlimit", "128K"]));
    assert!(args.iter().any(|arg| arg == "--use-json-log"));
    assert!(!args.iter().any(|arg| arg == "--config"), "no app config");
    assert!(!args.iter().any(|arg| matches!(
        arg.as_str(),
        "sync" | "delete" | "purge" | "move" | "moveto" | "rc"
    )));

    match outcome {
        UploadOutcome::Uploaded { progress } => {
            let progress = progress.expect("the stats line was parsed");
            assert_eq!(progress.bytes, 1_258_291);
            assert_eq!(progress.total_bytes, 3_565_158);
        }
        UploadOutcome::Cancelled => panic!("upload was not cancelled"),
    }
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0].speed_bps, 512_000);
    assert_eq!(snapshots[0].eta_secs, Some(4));
}

#[cfg(unix)]
#[test]
fn upload_passes_hostile_names_as_single_argv_tokens_without_a_shell() {
    let dir = temp_dir("no-shell");
    let name = "a b $(touch pwned) 'quoted'.txt";
    let local = dir.join(name);
    fs::write(&local, b"x").unwrap();
    let shim = dir.join("rclone-shim");
    write_shim(&shim, &shim_body(&dir, "exit 0\n"));
    let client = RcloneClient::with_executable(shim);
    client
        .upload_file_bounded(
            &request(&local, cloud("one:a.txt")),
            Duration::from_secs(5),
            &AtomicBool::new(false),
        )
        .unwrap();
    let args = args(&dir);
    assert_eq!(args[1], local.to_str().unwrap());
    assert!(!dir.join("pwned").exists(), "the name was never executed");
}

#[cfg(unix)]
#[test]
fn app_owned_destination_pins_the_config_and_unqualified_app_owned_is_refused() {
    let dir = temp_dir("config");
    let local = dir.join("a.txt");
    fs::write(&local, b"x").unwrap();
    let shim = dir.join("rclone-shim");
    write_shim(&shim, &shim_body(&dir, "exit 0\n"));
    let config_dir = dir.join("Olyvo");
    fs::create_dir_all(&config_dir).unwrap();
    let owned = AppOwnedConfigPath::new(config_dir.clone()).unwrap();
    let client = RcloneClient::with_executable(shim.clone()).with_app_config(owned);
    client
        .upload_file_bounded(
            &request(&local, cloud("one:a.txt").in_app_config()),
            Duration::from_secs(5),
            &AtomicBool::new(false),
        )
        .unwrap();
    let expected = format!("--config={}", config_dir.join("rclone.conf").display());
    assert!(args(&dir).contains(&expected));

    let unqualified = RcloneClient::with_executable(shim);
    let result = unqualified.upload_file_bounded(
        &request(&local, cloud("one:a.txt").in_app_config()),
        Duration::from_secs(5),
        &AtomicBool::new(false),
    );
    assert!(matches!(result, Err(RcloneFailure::InvalidResponse)));
    assert_eq!(spawns(&dir), 1, "the refused call never spawned");
}

#[cfg(unix)]
#[test]
fn relative_or_missing_local_paths_are_refused_before_spawn() {
    let dir = temp_dir("invalid");
    let shim = dir.join("rclone-shim");
    write_shim(&shim, &shim_body(&dir, "exit 0\n"));
    let client = RcloneClient::with_executable(shim);
    let relative = client.upload_file_bounded(
        &request(Path::new("relative.txt"), cloud("one:a.txt")),
        Duration::from_secs(5),
        &AtomicBool::new(false),
    );
    assert!(matches!(relative, Err(RcloneFailure::InvalidResponse)));
    let missing = client.upload_file_bounded(
        &request(&dir.join("missing.txt"), cloud("one:a.txt")),
        Duration::from_secs(5),
        &AtomicBool::new(false),
    );
    assert!(matches!(missing, Err(RcloneFailure::Io(_))));
    assert_eq!(spawns(&dir), 0);
}

#[cfg(unix)]
#[test]
fn non_zero_exit_is_a_typed_failure_without_stderr() {
    let dir = temp_dir("exit");
    let local = dir.join("a.txt");
    fs::write(&local, b"x").unwrap();
    let shim = dir.join("rclone-shim");
    write_shim(
        &shim,
        &shim_body(&dir, "echo 'secret-token leaked?' >&2\nexit 7\n"),
    );
    let client = RcloneClient::with_executable(shim);
    let error = client
        .upload_file_bounded(
            &request(&local, cloud("one:a.txt")),
            Duration::from_secs(5),
            &AtomicBool::new(false),
        )
        .unwrap_err();
    match error {
        RcloneFailure::CommandFailed(code) => assert_eq!(code, Some(7)),
        other => panic!("expected CommandFailed, got {other:?}"),
    }
    assert!(!format!("{error:?}").contains("secret-token"));
}

#[cfg(unix)]
#[test]
fn cancel_kills_and_reaps_the_upload_child() {
    let dir = temp_dir("cancel");
    let local = dir.join("a.txt");
    fs::write(&local, b"x").unwrap();
    let shim = dir.join("rclone-shim");
    write_shim(&shim, &shim_body(&dir, "sleep 30\nexit 0\n"));
    let client = RcloneClient::with_executable(shim);
    let cancel = Arc::new(AtomicBool::new(false));
    let pid_path = dir.join("child.pid");
    let trigger = {
        let cancel = Arc::clone(&cancel);
        move || {
            assert!(wait_for_file(&pid_path, Duration::from_secs(5)));
            std::thread::sleep(Duration::from_millis(100));
            let at = Instant::now();
            cancel.store(true, Ordering::SeqCst);
            at
        }
    };
    let handle = std::thread::spawn(trigger);
    let outcome = client
        .upload_file_bounded(
            &request(&local, cloud("one:a.txt")),
            Duration::from_secs(60),
            &cancel,
        )
        .unwrap();
    let reaped_at = Instant::now();
    let requested_at = handle.join().unwrap();
    assert_eq!(outcome, UploadOutcome::Cancelled);
    assert!(reaped_at.saturating_duration_since(requested_at) < Duration::from_secs(1));
    let pid = read_pid(&dir.join("child.pid")).unwrap();
    assert!(
        process_state(pid).is_none_or(|state| state.starts_with('Z')),
        "the child was reaped"
    );
}

#[cfg(unix)]
#[test]
fn timeout_kills_the_child_and_reports_the_deadline() {
    let dir = temp_dir("timeout");
    let local = dir.join("a.txt");
    fs::write(&local, b"x").unwrap();
    let shim = dir.join("rclone-shim");
    write_shim(&shim, &shim_body(&dir, "sleep 30\nexit 0\n"));
    let client = RcloneClient::with_executable(shim);
    let started = Instant::now();
    let error = client
        .upload_file_bounded(
            &request(&local, cloud("one:a.txt")),
            Duration::from_millis(300),
            &AtomicBool::new(false),
        )
        .unwrap_err();
    assert!(matches!(error, RcloneFailure::TimedOut { .. }));
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[cfg(unix)]
#[test]
fn batch_upload_uses_copy_with_the_exact_file_list_and_removes_it() {
    let dir = temp_dir("batch");
    let root = dir.join("local");
    fs::create_dir_all(root.join("sub")).unwrap();
    fs::write(root.join("a.txt"), b"a").unwrap();
    fs::write(root.join("sub/b.txt"), b"b").unwrap();
    let shim = dir.join("rclone-shim");
    write_shim(
        &shim,
        &shim_body(
            &dir,
            &format!(
                "prev=''\nfor token in \"$@\"; do\n if [ \"$prev\" = '--files-from' ]; then cp \"$token\" '{}'; fi\n prev=\"$token\"\ndone\nexit 0\n",
                dir.join("names.txt").display()
            ),
        ),
    );
    let client = RcloneClient::with_executable(shim);
    let outcome = client
        .upload_batch_reporting(
            &UploadBatchRequest {
                local_root: root.clone(),
                destination: cloud("one:backup"),
                files: vec!["a.txt".to_owned(), "sub/b.txt".to_owned()],
                bandwidth_limit_kib: None,
            },
            Duration::from_secs(5),
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap();
    assert!(matches!(outcome, CopyBatchOutcome::Completed { .. }));
    let args = args(&dir);
    assert_eq!(args[0], "copy");
    assert_eq!(args[1], root.to_str().unwrap());
    assert_eq!(args[2], "one:backup");
    assert!(args.contains(&"--ignore-existing".to_owned()));
    assert_eq!(
        fs::read_to_string(dir.join("names.txt")).unwrap(),
        "a.txt\nsub/b.txt\n"
    );
    let list_index = args.iter().position(|arg| arg == "--files-from").unwrap();
    let list_path = PathBuf::from(&args[list_index + 1]);
    assert!(!list_path.exists(), "the list file was removed");
}
