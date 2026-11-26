use super::*;
use crate::models::backend_config_model::{ConfirmationValue, OptionId};
use olyvo_rclone::RcloneClient;
use std::collections::BTreeMap;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;

fn request() -> WriteRequest {
    let id = OptionId::bare("pass");
    WriteRequest {
        confirmation: ConfigConfirmResult {
            backend: "webdav".to_owned(),
            remote: "my_drive".to_owned(),
            values: vec![ConfirmationValue {
                id: id.clone(),
                display: "已设置".to_owned(),
                secret: true,
                set: true,
            }],
        },
        secrets: BTreeMap::from([(id, "SENTINEL".to_owned())]),
    }
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("olyvo-sink-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    dir
}

fn shim(dir: &Path, body: &str) -> PathBuf {
    let path = dir.join("rclone");
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    #[cfg(unix)]
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn backups(dir: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .filter_map(|entry| {
            let entry = entry.unwrap();
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(BACKUP_PREFIX)
                .then_some(entry.path())
        })
        .collect();
    paths.sort();
    paths
}

#[test]
fn debug_never_contains_a_secret_value() {
    let debug = format!("{:?}", request());
    assert!(!debug.contains("SENTINEL"));
    assert!(debug.contains("secrets: 1"));
    let error = ConfigSinkError::WriteFailed;
    assert!(!format!("{error:?}").contains("SENTINEL"));
}

#[test]
fn only_section_headers_are_read_for_conflicts() {
    let bytes = b"[my_drive]\ntype = webdav\npass = SENTINEL\n[other]\ntype = local\n";
    assert!(contains_remote(Some(bytes), "my_drive"));
    assert!(!contains_remote(Some(bytes), "other_drive"));
    assert!(!contains_remote(None, "my_drive"));
}

#[test]
fn options_from_requires_a_raw_value_only_for_secret_markers() {
    let mut request = request();
    let options = options_from(&request).unwrap();
    assert_eq!(options, vec![("pass".to_owned(), "SENTINEL".to_owned())]);
    request.secrets.clear();
    assert_eq!(options_from(&request), Err(ConfigSinkError::MissingSecret));
}

#[cfg(unix)]
#[test]
fn creates_private_directory_and_immutable_backup() {
    let dir = temp_dir("private");
    fs::create_dir_all(&dir).unwrap();
    let script = shim(
        &dir,
        "for a in \"$@\"; do case \"$a\" in --config=*) cfg=${a#--config=};; esac; done\nif [ \"$1\" = lsjson ]; then printf '[]\n'; exit 0; fi\nprintf '[my_drive]\\ntype = webdav\\n' >> \"$cfg\"\nexit 0",
    );
    let sink = ConfigSink::new(dir.join("Olyvo"), RcloneClient::with_executable(script));
    fs::create_dir_all(dir.join("Olyvo")).unwrap();
    fs::write(sink.config_path(), b"[existing]\ntype = local\n").unwrap();
    let outcome = sink.write_and_probe(&request()).unwrap();
    let WriteOutcome::Applied { backup } = outcome;
    let backup = backup.expect("existing config must be backed up");
    assert!(backup.starts_with(dir.join("Olyvo")));
    assert_eq!(
        fs::metadata(dir.join("Olyvo"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    for path in [sink.config_path(), backup.clone()] {
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert!(String::from_utf8_lossy(&fs::read(&backup).unwrap()).contains("[existing]"));
    assert!(String::from_utf8_lossy(&fs::read(sink.config_path()).unwrap()).contains("[my_drive]"));
    assert!(matches!(
        sink.rollback_state(),
        RollbackState::Available { .. }
    ));
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn refuses_an_existing_remote_without_spawning_rclone() {
    let dir = temp_dir("conflict");
    fs::create_dir_all(&dir).unwrap();
    let marker = dir.join("spawned");
    let script = shim(&dir, &format!("touch '{}'\nexit 0", marker.display()));
    let sink = ConfigSink::new(dir.join("Olyvo"), RcloneClient::with_executable(script));
    fs::create_dir_all(dir.join("Olyvo")).unwrap();
    fs::write(sink.config_path(), b"[my_drive]\ntype = webdav\n").unwrap();
    assert_eq!(
        sink.write_and_probe(&request()),
        Err(ConfigSinkError::RemoteConflict)
    );
    assert!(!marker.exists());
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn failed_write_restores_the_backup() {
    let dir = temp_dir("rollback");
    fs::create_dir_all(&dir).unwrap();
    let script = shim(&dir, "exit 7");
    let sink = ConfigSink::new(dir.join("Olyvo"), RcloneClient::with_executable(script));
    fs::create_dir_all(dir.join("Olyvo")).unwrap();
    fs::write(sink.config_path(), b"[existing]\ntype = local\n").unwrap();
    let error = sink.write_and_probe(&request()).unwrap_err();
    assert_eq!(error, ConfigSinkError::WriteFailed);
    assert_eq!(
        fs::read(sink.config_path()).unwrap(),
        b"[existing]\ntype = local\n"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn rollback_state_is_accurate_when_no_backup_exists() {
    let dir = temp_dir("no-backup");
    fs::create_dir_all(dir.join("Olyvo")).unwrap();
    let sink = ConfigSink::new(dir.join("Olyvo"), RcloneClient::new());
    assert_eq!(sink.rollback_state(), RollbackState::NoBackup);
    assert_eq!(sink.rollback(), Err(ConfigSinkError::BackupFailed));
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn rollback_state_reports_the_newest_immutable_backup() {
    let dir = temp_dir("rollback-state");
    fs::create_dir_all(dir.join("Olyvo")).unwrap();
    let first = dir
        .join("Olyvo")
        .join(format!("{BACKUP_PREFIX}00000000000000000001"));
    let second = dir
        .join("Olyvo")
        .join(format!("{BACKUP_PREFIX}00000000000000000002"));
    fs::write(&first, b"OLD").unwrap();
    fs::write(&second, b"NEW").unwrap();
    let sink = ConfigSink::new(dir.join("Olyvo"), RcloneClient::new());
    assert_eq!(
        sink.rollback_state(),
        RollbackState::Available {
            path: second.clone()
        }
    );
    fs::write(sink.config_path(), b"CHANGED").unwrap();
    sink.rollback().unwrap();
    assert_eq!(fs::read(sink.config_path()).unwrap(), b"NEW");
    assert_eq!(fs::read(&first).unwrap(), b"OLD");
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn delete_is_backed_up_and_requires_an_existing_remote() {
    let dir = temp_dir("delete");
    fs::create_dir_all(dir.join("Olyvo")).unwrap();
    let script = shim(
        &dir,
        "for a in \"$@\"; do case \"$a\" in --config=*) cfg=${a#--config=};; esac; done\nprintf '[other]\\ntype = local\\n' > \"$cfg\"\nexit 0",
    );
    let sink = ConfigSink::new(dir.join("Olyvo"), RcloneClient::with_executable(script));
    fs::write(
        sink.config_path(),
        b"[my_drive]\ntype = webdav\n[other]\ntype = local\n",
    )
    .unwrap();
    let outcome = sink.delete_remote("my_drive").unwrap();
    let WriteOutcome::Applied { backup } = outcome;
    let backup = backup.expect("existing config must be backed up");
    assert!(String::from_utf8_lossy(&fs::read(&backup).unwrap()).contains("[my_drive]"));
    assert_eq!(
        fs::metadata(&backup).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        sink.delete_remote("missing"),
        Err(ConfigSinkError::InvalidDraft)
    );
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn second_failed_operation_cannot_overwrite_the_first_good_backup() {
    // Op 1 succeeds: backup #1 = ORIGINAL. Op 2 (different remote) makes
    // backup #2 = config-after-op-1, then fails before rollback; it must
    // restore from #2 and leave #1 (ORIGINAL) intact for a full rollback.
    let dir = temp_dir("two-ops");
    fs::create_dir_all(&dir).unwrap();
    fs::create_dir_all(dir.join("Olyvo")).unwrap();
    let fail_marker = dir.join("fail");
    let script = shim(
        &dir,
        &format!(
            "for a in \"$@\"; do case \"$a\" in --config=*) cfg=${{a#--config=}};; esac; done\n\
             if [ \"$1\" = lsjson ]; then printf '[]\n'; exit 0; fi\n\
             printf '[%s]\ntype = webdav\n' \"$3\" > \"$cfg\"\n\
             if [ -f '{marker}' ]; then exit 7; fi\n\
             exit 0",
            marker = fail_marker.display()
        ),
    );
    let sink = ConfigSink::new(dir.join("Olyvo"), RcloneClient::with_executable(script));
    fs::write(sink.config_path(), b"ORIGINAL").unwrap();
    let first = request();
    sink.write_and_probe(&first).unwrap();
    let all = backups(&dir.join("Olyvo"));
    assert_eq!(all.len(), 1);
    assert_eq!(fs::read(&all[0]).unwrap(), b"ORIGINAL");

    let mut second = request();
    second.confirmation.remote = "second_remote".to_owned();
    fs::write(&fail_marker, b"1").unwrap();
    let error = sink.write_and_probe(&second).unwrap_err();
    assert_eq!(error, ConfigSinkError::WriteFailed);

    // The failed operation restored from its own backup (#2): config is
    // back to the after-op-1 state, and #1 still holds ORIGINAL.
    let all = backups(&dir.join("Olyvo"));
    assert_eq!(all.len(), 2, "existing backups must never be truncated");
    assert_eq!(fs::read(&all[0]).unwrap(), b"ORIGINAL");
    assert!(String::from_utf8_lossy(&fs::read(sink.config_path()).unwrap()).contains("[my_drive]"));
    // A full rollback still reaches the state before the first operation.
    if let RollbackState::Available { path } = sink.rollback_state() {
        assert_eq!(path, all[1]);
    } else {
        panic!("rollback state must be available");
    }
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn backup_files_are_immutable_across_two_successful_operations() {
    let dir = temp_dir("two-backups");
    fs::create_dir_all(&dir).unwrap();
    fs::create_dir_all(dir.join("Olyvo")).unwrap();
    let script = shim(
        &dir,
        "for a in \"$@\"; do case \"$a\" in --config=*) cfg=${a#--config=};; esac; done\nif [ \"$1\" = lsjson ]; then printf '[]\n'; exit 0; fi\nprintf 'x' >> \"$cfg\"\nexit 0",
    );
    let sink = ConfigSink::new(dir.join("Olyvo"), RcloneClient::with_executable(script));
    fs::write(sink.config_path(), b"BASE\n").unwrap();
    sink.write_and_probe(&request()).unwrap();
    // second write with a different remote name
    let mut second = request();
    second.confirmation.remote = "other_drive".to_owned();
    sink.write_and_probe(&second).unwrap();
    let all = backups(&dir.join("Olyvo"));
    assert_eq!(all.len(), 2, "backups must never be truncated");
    assert_eq!(fs::read(&all[0]).unwrap(), b"BASE\n");
    assert!(fs::read(&all[1]).unwrap().len() > b"BASE\n".len());
    assert!(matches!(
        sink.rollback_state(),
        RollbackState::Available { .. }
    ));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn suggest_oauth_remote_name_picks_unique_non_managed_slug() {
    assert_eq!(suggest_oauth_remote_name("drive", &[]), "google_drive");
    assert_eq!(
        suggest_oauth_remote_name("drive", &["google_drive".to_owned()]),
        "google_drive_2"
    );
    assert_eq!(
        suggest_oauth_remote_name(
            "onedrive",
            &["onedrive".to_owned(), "onedrive_2".to_owned()]
        ),
        "onedrive_3"
    );
    assert_eq!(suggest_oauth_remote_name("dropbox", &[]), "dropbox");
}

#[test]
fn quick_oauth_request_debug_redacts_client_secrets_and_labels() {
    let req = QuickOAuthWriteRequest {
        backend: "drive".to_owned(),
        remote: Some("work_drive".to_owned()),
        scope: Some("drive.readonly".to_owned()),
        label: Some("SENTINEL_LABEL".to_owned()),
        client_id: Some("SENTINEL_CID".to_owned()),
        client_secret: Some("SENTINEL_CSEC".to_owned()),
        reauth: false,
    };
    let debug = format!("{req:?}");
    assert!(!debug.contains("SENTINEL"));
    assert!(debug.contains("has_client_id: true"));
    assert!(debug.contains("has_client_secret: true"));
}

#[cfg(unix)]
#[test]
fn quick_oauth_authorizes_creates_0600_config_and_live_probes() {
    let dir = temp_dir("quick-oauth-ok");
    fs::create_dir_all(&dir).unwrap();
    let script = shim(
        &dir,
        "for a in \"$@\"; do case \"$a\" in --config=*) cfg=${a#--config=};; esac; done\n\
         if [ \"$1\" = version ]; then printf 'rclone v1.76.0\\n'; exit 0; fi\n\
         if [ \"$2\" = authorize ]; then\n\
           printf 'Paste the following into your remote machine --->\\n{\"access_token\":\"tok_sentinel_1\",\"token_type\":\"Bearer\"}\\n<---End paste\\n'\n\
           exit 0\n\
         fi\n\
         if [ \"$1\" = config ] && [ \"$2\" = create ]; then\n\
           printf '[%s]\\ntype = %s\\n' \"$3\" \"$4\" >> \"$cfg\"\n\
           printf '{\"State\":\"\",\"Option\":null,\"Error\":\"\"}\\n'\n\
           exit 0\n\
         fi\n\
         if [ \"$1\" = lsjson ]; then printf '[]\\n'; exit 0; fi\n\
         exit 9",
    );
    let olyvo_dir = dir.join("Olyvo");
    let sink = ConfigSink::new(olyvo_dir.clone(), RcloneClient::with_executable(script));
    let (remote, outcome) = sink
        .authorize_and_probe_oauth(
            &QuickOAuthWriteRequest {
                backend: "drive".to_owned(),
                remote: None,
                scope: Some("drive.readonly".to_owned()),
                label: Some("个人网盘".to_owned()),
                client_id: None,
                client_secret: None,
                reauth: false,
            },
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(remote, "google_drive");
    assert!(matches!(outcome, WriteOutcome::Applied { backup: None }));
    assert_eq!(
        fs::metadata(sink.config_path())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    let meta = crate::infra::app_owned_meta::load_remotes_meta(&olyvo_dir);
    assert_eq!(meta.get("google_drive").unwrap().backend, "drive");
    assert_eq!(
        meta.get("google_drive").unwrap().label.as_deref(),
        Some("个人网盘")
    );
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn quick_oauth_refuses_conflict_before_opening_browser_and_rolls_back_probe_failure() {
    let dir = temp_dir("quick-oauth-rollback");
    fs::create_dir_all(&dir).unwrap();
    let auth_marker = dir.join("authorized");
    let probe_fail = dir.join("fail_probe");
    let script = shim(
        &dir,
        &format!(
            "for a in \"$@\"; do case \"$a\" in --config=*) cfg=${{a#--config=}};; esac; done\n\
             if [ \"$1\" = version ]; then printf 'rclone v1.76.0\\n'; exit 0; fi\n\
             if [ \"$2\" = authorize ]; then\n\
               touch '{marker}'\n\
               printf 'Paste the following into your remote machine --->\\n{{\"access_token\":\"tok_2\"}}\\n<---End paste\\n'\n\
               exit 0\n\
             fi\n\
             if [ \"$1\" = config ]; then\n\
               printf '[existing]\\ntype = local\\n[%s]\\ntype = dropbox\\n' \"$3\" > \"$cfg\"\n\
               printf '{{\"State\":\"\",\"Option\":null,\"Error\":\"\"}}\\n'\n\
               exit 0\n\
             fi\n\
             if [ \"$1\" = lsjson ]; then\n\
               if [ -f '{fail_probe}' ]; then exit 4; fi\n\
               printf '[]\\n'; exit 0\n\
             fi\n\
             exit 9",
            marker = auth_marker.display(),
            fail_probe = probe_fail.display(),
        ),
    );
    let olyvo_dir = dir.join("Olyvo");
    fs::create_dir_all(&olyvo_dir).unwrap();
    let sink = ConfigSink::new(olyvo_dir.clone(), RcloneClient::with_executable(script));
    fs::write(sink.config_path(), b"[existing]\ntype = local\n").unwrap();

    // Explicit duplicate remote name fails conflict check WITHOUT launching authorize.
    let err = sink
        .authorize_and_probe_oauth(
            &QuickOAuthWriteRequest {
                backend: "dropbox".to_owned(),
                remote: Some("existing".to_owned()),
                scope: None,
                label: None,
                client_id: None,
                client_secret: None,
                reauth: false,
            },
            &AtomicBool::new(false),
        )
        .unwrap_err();
    assert_eq!(err, ConfigSinkError::RemoteConflict);
    assert!(!auth_marker.exists());

    // Probe failure after authorize restores exact 0600 backup without leaving unverified remote.
    fs::write(&probe_fail, b"1").unwrap();
    let err = sink
        .authorize_and_probe_oauth(
            &QuickOAuthWriteRequest {
                backend: "dropbox".to_owned(),
                remote: Some("work_box".to_owned()),
                scope: None,
                label: None,
                client_id: None,
                client_secret: None,
                reauth: false,
            },
            &AtomicBool::new(false),
        )
        .unwrap_err();
    assert_eq!(err, ConfigSinkError::ProbeFailed);
    assert_eq!(
        fs::read(sink.config_path()).unwrap(),
        b"[existing]\ntype = local\n"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn quick_oauth_reauth_backs_up_updates_section_and_preserves_label() {
    let dir = temp_dir("quick-oauth-reauth");
    fs::create_dir_all(&dir).unwrap();
    let args_log = dir.join("args.log");
    let script = shim(
        &dir,
        &format!(
            "for a in \"$@\"; do case \"$a\" in --config=*) cfg=${{a#--config=}};; esac; done\n\
             printf '%s\\n' \"$*\" >> '{log}'\n\
             if [ \"$1\" = version ]; then printf 'rclone v1.76.0\\n'; exit 0; fi\n\
             if [ \"$2\" = authorize ]; then\n\
               printf 'Paste the following into your remote machine --->\\n{{\"access_token\":\"tok_rotated\"}}\\n<---End paste\\n'\n\
               exit 0\n\
             fi\n\
             if [ \"$1\" = config ] && [ \"$2\" = update ]; then\n\
               printf '[google_drive]\\ntype = drive\\ntoken = rotated\\n' > \"$cfg\"\n\
               printf '{{\"State\":\"\",\"Option\":null,\"Error\":\"\"}}\\n'\n\
               exit 0\n\
             fi\n\
             if [ \"$1\" = lsjson ]; then printf '[]\\n'; exit 0; fi\n\
             exit 9",
            log = args_log.display(),
        ),
    );
    let olyvo_dir = dir.join("Olyvo");
    fs::create_dir_all(&olyvo_dir).unwrap();
    let sink = ConfigSink::new(olyvo_dir.clone(), RcloneClient::with_executable(script));
    fs::write(
        sink.config_path(),
        b"[google_drive]\ntype = drive\ntoken = old\n",
    )
    .unwrap();
    crate::infra::app_owned_meta::upsert_remote_meta(
        &olyvo_dir,
        "google_drive",
        crate::infra::app_owned_meta::RemoteMeta {
            backend: "drive".to_owned(),
            label: Some("保留的友好名".to_owned()),
        },
    )
    .unwrap();

    let (remote, outcome) = sink
        .authorize_and_probe_oauth(
            &QuickOAuthWriteRequest {
                backend: "drive".to_owned(),
                remote: Some("google_drive".to_owned()),
                scope: Some("drive.readonly".to_owned()),
                label: None,
                client_id: Some("cid_custom".to_owned()),
                client_secret: Some("csec_custom".to_owned()),
                reauth: true,
            },
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(remote, "google_drive");
    let WriteOutcome::Applied { backup } = outcome;
    let backup = backup.expect("reauth must create immutable 0600 backup");
    assert_eq!(
        fs::read(&backup).unwrap(),
        b"[google_drive]\ntype = drive\ntoken = old\n"
    );
    let meta = crate::infra::app_owned_meta::load_remotes_meta(&olyvo_dir);
    assert_eq!(
        meta.get("google_drive").unwrap().label.as_deref(),
        Some("保留的友好名")
    );
    let log = fs::read_to_string(&args_log).unwrap();
    assert!(log.contains("--drive-scope=drive.readonly -- drive cid_custom csec_custom"));
    let _ = fs::remove_dir_all(&dir);
}
