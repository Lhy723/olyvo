//! On-demand, read-only single-file hash inspection. No batch callers and no
//! raw stderr; callers must explicitly request each probe.

use super::{CloudPath, RcloneClient, RcloneFailure};
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

/// Provider-reported hashes for one file. An empty map means the backend did
/// not return a usable checksum; it never means the file was verified.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileFingerprint {
    pub hashes: BTreeMap<String, String>,
}

impl RcloneClient {
    /// Probes one file with the default non-cancellable token. Interactive UI
    /// callers should use [`Self::probe_file_hashes_cancellable`].
    pub fn probe_file_hashes(
        &self,
        path: &CloudPath,
        timeout: Duration,
    ) -> Result<FileFingerprint, RcloneFailure> {
        self.probe_file_hashes_cancellable(path, timeout, &AtomicBool::new(false))
    }

    /// Runs `rclone lsjson --hash --stat <remote:path>` with null stdin and no
    /// stderr forwarding. Cancellation and timeout kill and reap the child.
    pub fn probe_file_hashes_cancellable(
        &self,
        path: &CloudPath,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<FileFingerprint, RcloneFailure> {
        if cancel.load(Ordering::Relaxed) {
            return Err(RcloneFailure::Cancelled);
        }
        let target = path.as_rclone_arg();
        let config = self.location_config(path)?;
        let mut args = vec!["lsjson", "--hash", "--stat", &target];
        args.extend(config.as_deref());
        let raw = self.execute_bounded(&args, timeout, cancel)?;
        parse_fingerprint(&raw)
    }
}

fn parse_fingerprint(raw: &str) -> Result<FileFingerprint, RcloneFailure> {
    let value: serde_json::Value =
        serde_json::from_str(raw).map_err(|_| RcloneFailure::InvalidResponse)?;
    let row = match value {
        serde_json::Value::Array(mut rows) if rows.len() == 1 => rows.remove(0),
        serde_json::Value::Object(_) => value,
        _ => return Err(RcloneFailure::InvalidResponse),
    };
    let Some(value) = row.get("Hashes") else {
        return Ok(FileFingerprint::default());
    };
    let Some(object) = value.as_object() else {
        return Err(RcloneFailure::InvalidResponse);
    };
    let mut hashes = BTreeMap::new();
    for (algorithm, digest) in object {
        let Some(digest) = digest.as_str() else {
            continue;
        };
        let algorithm = algorithm.trim();
        let digest = digest.trim();
        if algorithm.is_empty()
            || algorithm.len() > 64
            || digest.is_empty()
            || digest.len() > 512
            || algorithm.chars().any(char::is_control)
            || digest.chars().any(char::is_control)
        {
            continue;
        }
        hashes.insert(algorithm.to_owned(), digest.to_owned());
    }
    Ok(FileFingerprint { hashes })
}

#[cfg(test)]
mod tests {
    use super::parse_fingerprint;
    use crate::{CloudPath, RcloneClient, RcloneFailure};
    use std::{
        fs,
        os::unix::fs::PermissionsExt as _,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        time::{Duration, Instant},
    };

    fn script(name: &str, body: &str) -> (RcloneClient, std::path::PathBuf) {
        let path = std::env::temp_dir().join(format!(
            "olyvo-fingerprint-{name}-{}-{}",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&path, permissions).unwrap();
        (RcloneClient::with_executable(path.clone()), path)
    }

    #[test]
    fn parses_multiple_algorithms_and_ignores_unusable_values() {
        let fingerprint = parse_fingerprint(
            r#"[{"Name":"a.txt","Hashes":{"SHA-256":"abc","MD5":"def","QuickXorHash":"ghi","bad":7,"":"x"}}]"#,
        )
        .unwrap();
        assert_eq!(fingerprint.hashes.len(), 3);
        assert_eq!(fingerprint.hashes["SHA-256"], "abc");
        assert_eq!(fingerprint.hashes["QuickXorHash"], "ghi");
        assert!(
            parse_fingerprint(r#"[{"Name":"a.txt"}]"#)
                .unwrap()
                .hashes
                .is_empty()
        );
        assert!(matches!(
            parse_fingerprint("not-json"),
            Err(RcloneFailure::InvalidResponse)
        ));
    }

    #[test]
    fn hash_probe_uses_read_only_stat_argv_and_never_forwards_stderr() {
        let (client, path) = script(
            "argv",
            r#"printf '%s\n' "$@" > "$0.args"
printf '%s' '[{"Name":"a.txt","Hashes":{"SHA-256":"abc"}}]'
printf '%s' 'PRIVATE-STDERR-SENTINEL' >&2"#,
        );
        let result = client
            .probe_file_hashes(
                &CloudPath::parse("drive:docs/a.txt").unwrap(),
                Duration::from_secs(2),
            )
            .unwrap();
        assert_eq!(result.hashes["SHA-256"], "abc");
        let args = fs::read_to_string(format!("{}.args", path.display())).unwrap();
        assert_eq!(args, "lsjson\n--hash\n--stat\ndrive:docs/a.txt\n");
        let _ = fs::remove_file(path);
    }

    #[test]
    fn hash_probe_times_out_and_cancellation_kills_and_reaps_the_child() {
        let (client, path) = script("timeout", "");
        let pid_path = path.with_extension("pid");
        fs::write(
            &path,
            format!(
                "#!/bin/sh\necho $$ > '{}'\nexec sleep 5\n",
                pid_path.display()
            ),
        )
        .unwrap();
        let started = Instant::now();
        let worker = std::thread::spawn(move || {
            client.probe_file_hashes(
                &CloudPath::parse("drive:a.txt").unwrap(),
                Duration::from_millis(500),
            )
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        while !pid_path.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let result = worker.join().unwrap();
        assert!(matches!(result, Err(RcloneFailure::TimedOut { .. })));
        assert!(started.elapsed() < Duration::from_secs(3));
        let pid = fs::read_to_string(&pid_path).unwrap();
        assert!(
            !std::process::Command::new("/bin/kill")
                .args(["-0", pid.trim()])
                .status()
                .unwrap()
                .success()
        );
        let _ = fs::remove_file(path);

        let (client, path) = script("cancel", "");
        let pid_path = path.with_extension("pid");
        fs::write(
            &path,
            format!(
                "#!/bin/sh\necho $$ > '{}'\nexec sleep 5\n",
                pid_path.display()
            ),
        )
        .unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let thread_cancel = Arc::clone(&cancel);
        let worker = std::thread::spawn(move || {
            client.probe_file_hashes_cancellable(
                &CloudPath::parse("drive:a.txt").unwrap(),
                Duration::from_secs(2),
                &thread_cancel,
            )
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        while !pid_path.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        cancel.store(true, Ordering::Relaxed);
        assert!(matches!(
            worker.join().unwrap(),
            Err(RcloneFailure::Cancelled)
        ));
        let pid = fs::read_to_string(&pid_path).unwrap();
        assert!(
            !std::process::Command::new("/bin/kill")
                .args(["-0", pid.trim()])
                .status()
                .unwrap()
                .success()
        );
        let _ = fs::remove_file(path);
    }
}
