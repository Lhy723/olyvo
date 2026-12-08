#![cfg(unix)]

mod support;

use olyvo_catalog::{
    CancelToken, CatalogError, CatalogErrorKind, EntryFlow, ListedEntry, ListingSource,
    ProbeOutcome, ScanLimits, ScanRequest,
};
use olyvo_catalog_rclone::RcloneListingSource;
use std::{error::Error, thread, time::Duration};
use support::{Shim, empty_stream, oversized_stream, slow_stream, stream_body};

fn request<'a>(account: &'a str, root: &'a str, cancel: CancelToken) -> ScanRequest<'a> {
    ScanRequest {
        account,
        root,
        limits: ScanLimits::default(),
        cancel,
    }
}

fn collect(
    source: &mut RcloneListingSource,
    request: &ScanRequest<'_>,
) -> (Result<(), CatalogError>, Vec<ListedEntry>) {
    let mut entries = Vec::new();
    let result = source.scan_recursive(request, &mut |entry| {
        entries.push(entry);
        EntryFlow::Continue
    });
    (result, entries)
}

/// The shim script is written immediately before it is spawned, so on a loaded
/// multi-threaded test binary a fork can inherit the write handle and make the
/// fresh script fail to exec (`ETXTBSY`); that surfaced as one
/// `CatalogErrorKind::Network` failure on an Ubuntu runner. Retrying the
/// spawn-proximal error keeps that race from failing the run without hiding a
/// real probe failure, which is returned immediately.
fn probe_retrying_spawn(
    source: &mut RcloneListingSource,
    account: &str,
) -> Result<ProbeOutcome, CatalogError> {
    let mut last_error = None;
    for attempt in 0..3 {
        match source.probe_account(account) {
            Ok(outcome) => return Ok(outcome),
            Err(error) if error.kind() == CatalogErrorKind::Network && attempt < 2 => {
                thread::sleep(Duration::from_millis(25));
                last_error = Some(error);
            }
            Err(error) => return Err(error),
        }
    }
    Err(last_error.expect("a retried error"))
}

#[test]
fn probe_reports_present_after_a_live_listing() {
    let shim = Shim::new("probe-present", &stream_body(&[], true, 0));
    let mut source = shim.source();
    assert_eq!(
        probe_retrying_spawn(&mut source, "acct").unwrap(),
        ProbeOutcome::Present
    );
    assert_eq!(shim.args(), vec!["lsjson", "--max-depth", "1", "acct:"]);
}

#[test]
fn probe_reports_missing_only_for_directory_or_file_not_found_exit_codes() {
    for code in [3, 4] {
        let shim = Shim::new(&format!("probe-missing-{code}"), &format!("exit {code}\n"));
        let mut source = shim.source();
        assert_eq!(
            source.probe_account("acct").unwrap(),
            ProbeOutcome::Missing,
            "exit {code}"
        );
    }
}

#[test]
fn probe_failures_are_errors_never_missing() {
    for code in [1, 2, 5, 6, 7, 11] {
        let shim = Shim::new(&format!("probe-error-{code}"), &format!("exit {code}\n"));
        let mut source = shim.source();
        let error = source.probe_account("acct").unwrap_err();
        assert_eq!(error.kind(), CatalogErrorKind::Network, "exit {code}");
    }

    let invalid = Shim::new("probe-invalid", "printf '{}\\n'\nexit 0\n");
    let mut source = invalid.source();
    assert_eq!(
        source.probe_account("acct").unwrap_err().kind(),
        CatalogErrorKind::InvalidResponse
    );

    let secret = Shim::new("probe-secret", "echo 'SECRET-TOKEN-123' >&2\nexit 7\n");
    let mut source = secret.source();
    let error = source.probe_account("acct").unwrap_err();
    for text in [error.to_string(), format!("{error:?}")] {
        assert!(!text.contains("SECRET-TOKEN-123"), "{text}");
    }

    let slow = Shim::new("probe-timeout", "exec sleep 2\n");
    let mut source = slow.source_with_timeout(Duration::from_millis(100));
    assert_eq!(
        source.probe_account("acct").unwrap_err().kind(),
        CatalogErrorKind::Network
    );

    let missing_binary = RcloneListingSource::with_executable("/nonexistent/olyvo-rclone");
    let mut source = missing_binary;
    assert_eq!(
        source.probe_account("acct").unwrap_err().kind(),
        CatalogErrorKind::Network,
        "a missing rclone must never prune indexed rows"
    );
}

#[test]
fn invalid_accounts_are_rejected_before_spawning() {
    let shim = Shim::new("invalid-account", &empty_stream());
    let mut source = shim.source();
    for account in ["", "a:b", "a/b", "a\\b", "a\nb"] {
        assert_eq!(
            source.probe_account(account).unwrap_err().kind(),
            CatalogErrorKind::InvalidAccount,
            "{account:?}"
        );
    }
    // A leading `-` would be parsed by rclone as an option, and surrounding
    // whitespace would not round-trip through `CloudPath`'s `Display`.
    for account in ["-drive", " drive", "drive "] {
        assert_eq!(
            source.probe_account(account).unwrap_err().kind(),
            CatalogErrorKind::InvalidAccount,
            "{account:?}"
        );
    }
    assert!(
        !shim.spawned(),
        "an invalid account must never spawn rclone"
    );
}

#[test]
fn imported_remote_names_probe_instead_of_being_rejected() {
    let shim = Shim::new("imported-account", &empty_stream());
    let mut source = shim.source();
    for account in [
        "my drive",
        "work+backup",
        "me@home",
        "远程",
        "家庭 网盘+备份@corp",
    ] {
        assert_eq!(
            source.probe_account(account).unwrap(),
            ProbeOutcome::Present,
            "{account:?}"
        );
        assert!(
            shim.args().iter().any(|arg| arg == &format!("{account}:")),
            "{account:?} must reach rclone as one argv token"
        );
    }
    assert!(shim.spawned());
}

#[test]
fn list_directory_returns_direct_children_with_account_relative_paths() {
    let rows = [
        r#"{"Name":"a.txt","IsDir":false,"Size":10,"MimeType":"text/plain","ModTime":"2024-01-02T03:04:05.123456789Z"}"#,
        r#"{"Name":"sub","IsDir":true,"Size":96}"#,
        r#"{"Name":"文件 名.txt","IsDir":false,"Size":5,"ModTime":"2024-01-02T11:04:05+08:00"}"#,
    ];
    let shim = Shim::new("list-dir", &stream_body(&rows, true, 0));
    let mut source = shim.source();

    let root = source.list_directory("acct", "").unwrap();
    assert_eq!(
        root.iter()
            .map(|entry| entry.path.as_str())
            .collect::<Vec<_>>(),
        ["a.txt", "sub", "文件 名.txt"]
    );
    assert_eq!(root[0].size_bytes, Some(10));
    assert_eq!(root[0].modified_at, Some(1_704_164_645));
    assert!(root[1].is_dir);
    assert_eq!(root[1].size_bytes, None, "directories never carry bytes");
    assert_eq!(root[2].modified_at, Some(1_704_164_645));
    assert_eq!(shim.args(), vec!["lsjson", "--max-depth", "1", "acct:"]);

    let nested = source.list_directory("acct", "docs/会议").unwrap();
    assert_eq!(
        nested
            .iter()
            .map(|entry| entry.path.as_str())
            .collect::<Vec<_>>(),
        ["docs/会议/a.txt", "docs/会议/sub", "docs/会议/文件 名.txt"]
    );
    assert_eq!(
        shim.args(),
        vec!["lsjson", "--max-depth", "1", "acct:docs/会议"]
    );
}

#[test]
fn list_directory_reports_missing_invalid_and_timed_out_listings() {
    let missing = Shim::new("list-missing", "exit 3\n");
    let mut source = missing.source();
    assert_eq!(
        source.list_directory("acct", "gone").unwrap_err().kind(),
        CatalogErrorKind::NotFound
    );

    for row in [
        r#"{"Name":"bad/name","IsDir":false,"Size":1}"#,
        r#"{"Name":"","IsDir":false,"Size":1}"#,
        r#"{"Name":"..","IsDir":false,"Size":1}"#,
    ] {
        let shim = Shim::new("list-bad-row", &stream_body(&[row], true, 0));
        let mut source = shim.source();
        assert_eq!(
            source.list_directory("acct", "").unwrap_err().kind(),
            CatalogErrorKind::InvalidResponse,
            "{row}"
        );
    }

    let invalid = Shim::new("list-invalid-json", "printf '{}\\n'\nexit 0\n");
    let mut source = invalid.source();
    assert_eq!(
        source.list_directory("acct", "").unwrap_err().kind(),
        CatalogErrorKind::InvalidResponse
    );

    let slow = Shim::new("list-timeout", "exec sleep 2\n");
    let mut source = slow.source_with_timeout(Duration::from_millis(100));
    assert_eq!(
        source.list_directory("acct", "").unwrap_err().kind(),
        CatalogErrorKind::Network
    );
}

#[test]
fn list_directory_passes_shell_metacharacters_as_one_argument() {
    let shim = Shim::new("list-no-shell", &empty_stream());
    let mut source = shim.source();
    let marker = shim.dir().join("pwned");
    let directory = format!("dir; touch {}", marker.display());
    assert!(
        source
            .list_directory("acct", &directory)
            .unwrap()
            .is_empty()
    );
    let args = shim.args();
    assert_eq!(args.len(), 4);
    assert_eq!(args[3], format!("acct:{directory}"));
    assert!(
        !marker.exists(),
        "the target must be one argv entry, never shell input"
    );
}

#[test]
fn scan_streams_files_filters_directories_and_parses_metadata() {
    let rows = [
        r#"{"Path":"a.txt","Name":"a.txt","IsDir":false,"Size":10,"MimeType":"text/plain","ModTime":"2024-01-02T03:04:05Z"}"#,
        r#"{"Path":"sub","Name":"sub","IsDir":true,"Size":96}"#,
        r#"{"Path":"sub/b u.txt","Name":"b u.txt","IsDir":false,"Size":20,"ModTime":"2024-01-02T03:04:05.999Z"}"#,
    ];
    let shim = Shim::new("scan-ok", &stream_body(&rows, true, 0));
    let mut source = shim.source();
    let (result, entries) = collect(&mut source, &request("acct", "", CancelToken::new()));
    result.unwrap();
    assert_eq!(
        entries
            .iter()
            .map(|entry| entry.path.as_str())
            .collect::<Vec<_>>(),
        ["a.txt", "sub/b u.txt"]
    );
    assert!(entries.iter().all(|entry| !entry.is_dir));
    assert_eq!(entries[0].size_bytes, Some(10));
    assert_eq!(entries[0].modified_at, Some(1_704_164_645));
    assert_eq!(entries[1].size_bytes, Some(20));
    assert_eq!(
        shim.args(),
        vec!["lsjson", "-R", "acct:", "--files-only", "--no-mimetype"],
        "the scan asks rclone to omit directory rows and MIME detection"
    );
}

#[test]
fn scan_accepts_an_empty_directory() {
    let shim = Shim::new("scan-empty", &empty_stream());
    let mut source = shim.source();
    let (result, entries) = collect(&mut source, &request("acct", "", CancelToken::new()));
    assert!(result.is_ok());
    assert!(entries.is_empty());
}

#[test]
fn scan_rejects_invalid_json_rows_and_leaks_nothing() {
    let valid = r#"{"Path":"ok.txt","Name":"ok.txt","IsDir":false,"Size":1}"#;
    let invalid = r#"{"Path":"Private/会议纪要.pdf"}"#;
    let body = format!(
        "echo 'SECRET-TOKEN-123' >&2\n{}",
        stream_body(&[invalid, valid], true, 0)
    );
    let shim = Shim::new("scan-invalid-json", &body);
    let mut source = shim.source();
    let (result, entries) = collect(&mut source, &request("acct", "", CancelToken::new()));
    let error = result.unwrap_err();
    assert_eq!(error.kind(), CatalogErrorKind::InvalidResponse);
    assert_eq!(entries.len(), 1, "valid rows before the skip are delivered");
    for text in [
        error.to_string(),
        format!("{error:?}"),
        error.source().map(ToString::to_string).unwrap_or_default(),
    ] {
        assert!(!text.contains("SECRET-TOKEN-123"), "{text}");
        assert!(!text.contains("Private"), "{text}");
        assert!(!text.contains("会议纪要"), "{text}");
    }
    for argument in shim.args() {
        assert!(!argument.contains("TOKEN"), "{argument}");
        assert!(!argument.contains("--config"), "{argument}");
    }
}

#[test]
fn scan_rejects_truncated_streams_after_rows() {
    let row = r#"{"Path":"a.txt","Name":"a.txt","IsDir":false,"Size":1}"#;
    let shim = Shim::new("scan-truncated", &stream_body(&[row], false, 0));
    let mut source = shim.source();
    let (result, entries) = collect(&mut source, &request("acct", "", CancelToken::new()));
    assert_eq!(
        result.unwrap_err().kind(),
        CatalogErrorKind::InvalidResponse
    );
    assert_eq!(entries.len(), 1);
}

#[test]
fn scan_rejects_oversized_lines() {
    let shim = Shim::new("scan-oversized", &oversized_stream());
    let mut source = shim.source();
    let (result, entries) = collect(&mut source, &request("acct", "", CancelToken::new()));
    assert_eq!(
        result.unwrap_err().kind(),
        CatalogErrorKind::InvalidResponse
    );
    assert!(entries.is_empty());
}

#[test]
fn scan_reports_non_zero_exits_without_raw_stderr() {
    let row = r#"{"Path":"a.txt","Name":"a.txt","IsDir":false,"Size":1}"#;
    let network = Shim::new(
        "scan-exit-5",
        &format!(
            "echo 'SECRET-TOKEN-123' >&2\n{}",
            stream_body(&[row], true, 5)
        ),
    );
    let mut source = network.source();
    let (result, entries) = collect(&mut source, &request("acct", "", CancelToken::new()));
    let error = result.unwrap_err();
    // Rows were streamed before the non-zero exit, so the adapter reports a
    // partial source instead of a network failure (the catalog keeps the rows).
    assert_eq!(error.kind(), CatalogErrorKind::SourcePartial);
    assert_eq!(entries.len(), 1);
    assert!(!error.to_string().contains("SECRET-TOKEN-123"));
    assert!(!format!("{error:?}").contains("SECRET-TOKEN-123"));

    // No rows at all: the failure stays a typed error, never "partial".
    let empty_failure = Shim::new("scan-exit-1-empty", &stream_body(&[], true, 1));
    let mut source = empty_failure.source();
    let (result, entries) = collect(&mut source, &request("acct", "", CancelToken::new()));
    assert_eq!(result.unwrap_err().kind(), CatalogErrorKind::Network);
    assert!(entries.is_empty());

    let missing = Shim::new("scan-exit-3", &stream_body(&[], true, 3));
    let mut source = missing.source();
    let (result, _) = collect(&mut source, &request("acct", "", CancelToken::new()));
    assert_eq!(result.unwrap_err().kind(), CatalogErrorKind::NotFound);
}

#[test]
fn scan_times_out_on_a_stalled_child() {
    let shim = Shim::new("scan-timeout", "exec sleep 2\n");
    let mut source = shim.source_with_timeout(Duration::from_millis(100));
    let started = std::time::Instant::now();
    let (result, _) = collect(&mut source, &request("acct", "", CancelToken::new()));
    assert_eq!(result.unwrap_err().kind(), CatalogErrorKind::Network);
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn scan_precancelled_does_not_spawn() {
    let shim = Shim::new("scan-precancel", &empty_stream());
    let mut source = shim.source();
    let cancel = CancelToken::new();
    cancel.cancel();
    let (result, entries) = collect(&mut source, &request("acct", "", cancel));
    assert_eq!(result.unwrap_err().kind(), CatalogErrorKind::Cancelled);
    assert!(entries.is_empty());
    assert!(!shim.spawned());
}

#[test]
fn scan_cancels_externally_and_reaps_the_child() {
    let shim = Shim::new("scan-cancel", &slow_stream(1_000));
    let mut source = shim.source();
    let cancel = CancelToken::new();
    let cancel_from_thread = cancel.clone();
    let pid_path = shim.pid_path().to_path_buf();
    let trigger = thread::spawn(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !pid_path.exists() && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        thread::sleep(Duration::from_millis(100));
        cancel_from_thread.cancel();
    });
    let started = std::time::Instant::now();
    let (result, _) = collect(&mut source, &request("acct", "", cancel));
    trigger.join().unwrap();
    assert_eq!(result.unwrap_err().kind(), CatalogErrorKind::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(
        shim.wait_until_dead(Duration::from_secs(2)),
        "the cancelled child must be killed and reaped"
    );
}

#[test]
fn scan_cancels_per_row_through_the_request_token() {
    let shim = Shim::new("scan-row-cancel", &slow_stream(1_000));
    let mut source = shim.source();
    let cancel = CancelToken::new();
    let cancel_from_visit = cancel.clone();
    let mut visited = 0_usize;
    let result = source.scan_recursive(&request("acct", "", cancel), &mut |_entry| {
        visited += 1;
        cancel_from_visit.cancel();
        EntryFlow::Continue
    });
    assert_eq!(result.unwrap_err().kind(), CatalogErrorKind::Cancelled);
    assert_eq!(visited, 1);
    assert!(shim.wait_until_dead(Duration::from_secs(2)));
}

#[test]
fn scan_stops_on_a_visitor_and_reaps_the_child() {
    let shim = Shim::new("scan-visitor-stop", &slow_stream(1_000));
    let mut source = shim.source();
    let mut visited = 0_usize;
    let result = source.scan_recursive(&request("acct", "", CancelToken::new()), &mut |_entry| {
        visited += 1;
        if visited == 3 {
            EntryFlow::Stop
        } else {
            EntryFlow::Continue
        }
    });
    assert!(result.is_ok(), "a visitor limit is not a source failure");
    assert_eq!(visited, 3);
    assert!(
        shim.wait_until_dead(Duration::from_secs(2)),
        "a visitor stop must still kill and reap the child"
    );
}

#[test]
fn scan_prefixes_the_request_root_and_keeps_the_target_as_one_argument() {
    let row = r#"{"Path":"a.txt","Name":"a.txt","IsDir":false,"Size":1}"#;
    let shim = Shim::new("scan-root", &stream_body(&[row], true, 0));
    let mut source = shim.source();
    let marker = shim.dir().join("pwned");
    let root = format!("docs; touch {}", marker.display());
    let (result, entries) = collect(&mut source, &request("acct", &root, CancelToken::new()));
    result.unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].path, format!("{root}/a.txt"));
    let args = shim.args();
    assert_eq!(args.len(), 5);
    assert_eq!(args[2], format!("acct:{root}"));
    assert_eq!(args[3], "--files-only");
    assert_eq!(args[4], "--no-mimetype");
    assert!(
        !marker.exists(),
        "the target must be one argv entry, never shell input"
    );
}
