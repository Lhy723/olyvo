//! ADR-0014 guarded cloud mutations: `SafeRename` (`rclone moveto --no-traverse`)
//! and optimistic-locking `SafeEditWriteBack` (`rclone copyto --stats=0` after
//! baseline verification and private `.olyvo-edit-backup` snapshot).

#![allow(dead_code)]

use olyvo_domain::{
    CloudEntry, CloudPath, CopyItemStatus, JournalEvent, JournalItem, TransferState,
};
use olyvo_journal::{TransferJournal, ensure_data_dir, ensure_private_file_mode};
use olyvo_rclone::{
    AppOwnedConfigPath, Availability, CaseSensitivity, MoveOutcome, RcloneClient, RcloneFailure,
    WriteBackOutcome as AdapterWriteBackOutcome,
};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const SAFE_OP_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) fn make_client_for_path(path: &CloudPath) -> Result<RcloneClient, String> {
    if path.is_app_owned() {
        let data_dir = olyvo_journal::default_data_dir()
            .ok_or_else(|| "无法定位应用数据目录，未修改远端文件。".to_owned())?;
        let owned = AppOwnedConfigPath::new(data_dir)
            .map_err(|_| "无法初始化应用独占配置路径，未修改远端文件。".to_owned())?;
        Ok(RcloneClient::new().with_app_config(owned))
    } else {
        Ok(RcloneClient::new())
    }
}

fn unix_now_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn next_op_id(prefix: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("{prefix}-{nanos}-{}", std::process::id())
}

fn validate_entry_name_common(candidate: &str) -> Result<String, &'static str> {
    let trimmed = candidate.trim();
    if trimmed.is_empty() {
        return Err("名称不能为空。");
    }
    if trimmed == "." || trimmed == ".." {
        return Err("名称不能为 . 或 ..。");
    }
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains('\0') {
        return Err("名称不能包含斜杠（/ 或 \\）或控制字符。");
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err("名称不能包含控制字符。");
    }
    Ok(trimmed.to_owned())
}

/// Validates a new single-segment name for `SafeRename`.
pub(crate) fn validate_new_entry_name(
    current_name: &str,
    candidate: &str,
) -> Result<String, &'static str> {
    let valid = validate_entry_name_common(candidate)?;
    if valid == current_name {
        return Err("新名称与当前名称相同。");
    }
    Ok(valid)
}

/// Checks whether `new_name` collides with an existing entry in the live listing.
pub(crate) fn check_name_collision(
    existing: &[CloudEntry],
    current_name: Option<&str>,
    new_name: &str,
    case_sensitivity: Option<CaseSensitivity>,
) -> Result<(), String> {
    let exact = existing
        .iter()
        .any(|entry| Some(entry.name.as_str()) != current_name && entry.name == new_name);
    if exact {
        return Err(format!(
            "目标目录已存在同名项目“{new_name}”，已阻止重命名以防覆盖。"
        ));
    }

    let case_fold_other = existing.iter().any(|entry| {
        Some(entry.name.as_str()) != current_name
            && entry.name.to_lowercase() == new_name.to_lowercase()
    });
    if case_fold_other {
        return Err(match case_sensitivity {
            Some(CaseSensitivity::Insensitive) => {
                format!("目标云盘不区分大小写，目录中已存在相近名称“{new_name}”，已阻止覆盖。")
            }
            Some(CaseSensitivity::Sensitive) => return Ok(()),
            None => format!(
                "未能确认云盘大小写规则且目录中已存在相近名称“{new_name}”，为防止误覆盖已阻止重命名。"
            ),
        });
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RenamePreflight {
    pub parent: CloudPath,
    pub entry: CloudEntry,
    pub new_name: String,
    pub non_atomic_dir_warning: Option<String>,
}

pub(crate) fn preflight_rename(
    parent: &CloudPath,
    entry: &CloudEntry,
    candidate: &str,
    cancel: &AtomicBool,
) -> Result<RenamePreflight, String> {
    let client = make_client_for_path(parent)?;
    preflight_rename_with_client(&client, parent, entry, candidate, cancel)
}

pub(crate) fn preflight_rename_with_client(
    client: &RcloneClient,
    parent: &CloudPath,
    entry: &CloudEntry,
    candidate: &str,
    cancel: &AtomicBool,
) -> Result<RenamePreflight, String> {
    let new_name = validate_new_entry_name(&entry.name, candidate).map_err(str::to_owned)?;
    parent
        .join(&new_name)
        .map_err(|_| "目标文件名不符合云端路径规范。".to_owned())?;

    let existing = client
        .list_directory_fast(parent, SAFE_OP_TIMEOUT, cancel)
        .map_err(|err| {
            format_rclone_failure("重命名预检读取目录失败，未改动任何云端文件。", &err)
        })?;

    if !existing.iter().any(|item| item.name == entry.name) {
        return Err(format!(
            "云端当前目录下已找不到“{}”，请刷新后重试。",
            entry.name
        ));
    }

    let caps = client
        .probe_capabilities_for_path(parent, Duration::from_secs(6), cancel)
        .ok();
    let case_sensitivity = caps.and_then(|c| c.case_sensitivity);

    check_name_collision(&existing, Some(&entry.name), &new_name, case_sensitivity)?;

    let non_atomic_dir_warning = if entry.is_dir {
        match caps.map(|c| c.dir_move) {
            Some(Availability::Supported) => None,
            Some(Availability::Unsupported) => Some(
                "当前云盘不支持服务端原子目录重命名（DirMove=false），底层将逐文件复制后删除原文件；大目录耗时较长且中断可能留下半迁移状态。"
                    .to_owned(),
            ),
            Some(Availability::Unknown) | None => Some(
                "未能确认当前云盘是否支持服务端原子目录重命名；在对象存储/部分 WebDAV 上目录重命名可能退化为复制后删除。"
                    .to_owned(),
            ),
        }
    } else {
        None
    };

    Ok(RenamePreflight {
        parent: parent.clone(),
        entry: entry.clone(),
        new_name,
        non_atomic_dir_warning,
    })
}

pub(crate) fn execute_rename(
    preflight: &RenamePreflight,
    cancel: &AtomicBool,
) -> Result<CloudEntry, String> {
    let client = make_client_for_path(&preflight.parent)?;
    let journal = TransferJournal::open_default();
    execute_rename_with_client(&client, preflight, journal.as_ref(), cancel)
}

pub(crate) fn execute_rename_with_client(
    client: &RcloneClient,
    preflight: &RenamePreflight,
    journal: Option<&TransferJournal>,
    cancel: &AtomicBool,
) -> Result<CloudEntry, String> {
    let source = preflight
        .parent
        .join(&preflight.entry.name)
        .map_err(|_| "源路径无效，无法执行重命名。".to_owned())?;
    let destination = preflight
        .parent
        .join(&preflight.new_name)
        .map_err(|_| "目标路径无效，无法执行重命名。".to_owned())?;

    let op_id = next_op_id("rename");
    if let Some(j) = journal {
        let started = JournalEvent::Started {
            id: op_id.clone(),
            at: unix_now_seconds(),
            source: source.to_string(),
            destination: destination.to_string(),
            items: vec![JournalItem {
                name: preflight.new_name.clone(),
                is_dir: preflight.entry.is_dir,
                status: CopyItemStatus::Pending,
            }],
        };
        j.append(&started).map_err(|_| {
            "无法写入本地审计日志（transfers.jsonl），为保证安全已阻止修改云端文件。".to_owned()
        })?;
    }

    let result = client.move_item_bounded(&source, &destination, SAFE_OP_TIMEOUT, cancel);
    match result {
        Ok(MoveOutcome::Moved) => {
            if let Some(j) = journal {
                let _ = j.append(&JournalEvent::Finished {
                    id: op_id,
                    at: unix_now_seconds(),
                    state: TransferState::Completed,
                    items: vec![JournalItem {
                        name: preflight.new_name.clone(),
                        is_dir: preflight.entry.is_dir,
                        status: CopyItemStatus::Copied,
                    }],
                    verification_issues: Vec::new(),
                });
            }
            let mut updated = preflight.entry.clone();
            updated.name = preflight.new_name.clone();
            Ok(updated)
        }
        Ok(MoveOutcome::Cancelled) => {
            if let Some(j) = journal {
                let _ = j.append(&JournalEvent::Finished {
                    id: op_id,
                    at: unix_now_seconds(),
                    state: TransferState::Cancelled,
                    items: vec![JournalItem {
                        name: preflight.new_name.clone(),
                        is_dir: preflight.entry.is_dir,
                        status: CopyItemStatus::Pending,
                    }],
                    verification_issues: Vec::new(),
                });
            }
            Err("已取消重命名。".to_owned())
        }
        Err(failure) => {
            if let Some(j) = journal {
                let _ = j.append(&JournalEvent::Finished {
                    id: op_id,
                    at: unix_now_seconds(),
                    state: TransferState::Failed,
                    items: vec![JournalItem {
                        name: preflight.new_name.clone(),
                        is_dir: preflight.entry.is_dir,
                        status: CopyItemStatus::Failed,
                    }],
                    verification_issues: Vec::new(),
                });
            }
            Err(format_mutation_failure(
                "重命名失败，请刷新目录确认当前状态。",
                &preflight.parent,
                &failure,
            ))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EditBaseline {
    pub parent: CloudPath,
    pub entry_name: String,
    pub original_bytes: Option<u64>,
    pub original_modified_at: Option<String>,
    pub backup_path: Option<PathBuf>,
}

#[derive(Debug)]
pub(crate) struct EditBackup {
    pub dir: PathBuf,
    pub path: PathBuf,
}

pub(crate) fn create_edit_backup(
    entry_name: &str,
    original_text: &str,
) -> Result<EditBackup, String> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!("olyvo-edit-{}-{stamp}", std::process::id()));
    ensure_data_dir(&dir)
        .map_err(|_| "无法创建 0700 私密编辑备份目录，未进入编辑模式。".to_owned())?;
    let clean = entry_name.replace(['/', '\\', '\0'], "_");
    let backup_path = dir.join(format!("{clean}.olyvo-edit-backup"));
    fs::write(&backup_path, original_text.as_bytes())
        .map_err(|_| "无法写入本地编辑前备份文件，未进入编辑模式。".to_owned())?;
    ensure_private_file_mode(&backup_path)
        .map_err(|_| "无法收紧本地备份文件权限为 0600，未进入编辑模式。".to_owned())?;
    Ok(EditBackup {
        dir,
        path: backup_path,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WriteBackResult {
    Saved(CloudEntry),
    Conflict {
        reason: String,
        remote_entry: Option<CloudEntry>,
    },
}

pub(crate) fn execute_edit_write_back(
    baseline: &EditBaseline,
    edited_text: &str,
    save_as_name: Option<&str>,
    cancel: &AtomicBool,
) -> Result<WriteBackResult, String> {
    let client = make_client_for_path(&baseline.parent)?;
    let journal = TransferJournal::open_default();
    execute_edit_write_back_with_client(
        &client,
        baseline,
        edited_text,
        save_as_name,
        journal.as_ref(),
        cancel,
    )
}

pub(crate) fn execute_edit_write_back_with_client(
    client: &RcloneClient,
    baseline: &EditBaseline,
    edited_text: &str,
    save_as_name: Option<&str>,
    journal: Option<&TransferJournal>,
    cancel: &AtomicBool,
) -> Result<WriteBackResult, String> {
    let target_name = if let Some(alt) = save_as_name {
        validate_entry_name_common(alt).map_err(str::to_owned)?
    } else {
        baseline.entry_name.clone()
    };
    let destination = baseline
        .parent
        .join(&target_name)
        .map_err(|_| "目标文件名不符合云端路径规范，未修改远端文件。".to_owned())?;

    // Fresh live listing before any upload (optimistic lock + collision check).
    let live_entries = client
        .list_directory_fast(&baseline.parent, SAFE_OP_TIMEOUT, cancel)
        .map_err(|err| {
            format_rclone_failure("写回前校验远端版本失败，您的本地编辑未丢失。", &err)
        })?;

    if save_as_name.is_some() {
        let caps = client
            .probe_capabilities_for_path(&baseline.parent, Duration::from_secs(6), cancel)
            .ok();
        let case_sensitivity = caps.and_then(|c| c.case_sensitivity);
        check_name_collision(&live_entries, None, &target_name, case_sensitivity)?;
    } else {
        let Some(current) = live_entries
            .iter()
            .find(|item| !item.is_dir && item.name == baseline.entry_name)
        else {
            return Ok(WriteBackResult::Conflict {
                reason: "打开编辑后，云端原文件已被删除或移动；为防止误建/覆盖，已中止写回。"
                    .to_owned(),
                remote_entry: None,
            });
        };
        if current.bytes != baseline.original_bytes
            || current.modified_at != baseline.original_modified_at
        {
            return Ok(WriteBackResult::Conflict {
                reason: "打开编辑后，云端文件已被其他设备/客户端修改；已阻止覆盖，请选择「另存为新文件名」或放弃写回（本地备份已保留）。"
                    .to_owned(),
                remote_entry: Some(current.clone()),
            });
        }
    }

    // Write staged content to a private 0700/0600 file.
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let stage_dir =
        std::env::temp_dir().join(format!("olyvo-stage-{}-{stamp}", std::process::id()));
    ensure_data_dir(&stage_dir)
        .map_err(|_| "无法创建 0700 暂存目录，未修改远端文件。".to_owned())?;
    let clean_name = target_name.replace(['/', '\\', '\0'], "_");
    let stage_path = stage_dir.join(clean_name);
    if fs::write(&stage_path, edited_text.as_bytes()).is_err()
        || ensure_private_file_mode(&stage_path).is_err()
    {
        let _ = fs::remove_dir_all(&stage_dir);
        return Err("无法安全写入 0600 本地暂存文件，未修改远端文件。".to_owned());
    }
    let staged_len = edited_text.len() as u64;

    let op_id = next_op_id("edit");
    if let Some(j) = journal {
        let started = JournalEvent::Started {
            id: op_id.clone(),
            at: unix_now_seconds(),
            source: destination.to_string(),
            destination: destination.to_string(),
            items: vec![JournalItem {
                name: target_name.clone(),
                is_dir: false,
                status: CopyItemStatus::Pending,
            }],
        };
        if j.append(&started).is_err() {
            let _ = fs::remove_dir_all(&stage_dir);
            return Err("无法写入本地审计日志，为保证安全已阻止写回云端。".to_owned());
        }
    }

    let write_res =
        client.write_file_from_local_bounded(&stage_path, &destination, SAFE_OP_TIMEOUT, cancel);
    let _ = fs::remove_dir_all(&stage_dir);

    match write_res {
        Ok(AdapterWriteBackOutcome::Written) => {
            let verified_entries = client
                .list_directory_fast(&baseline.parent, SAFE_OP_TIMEOUT, cancel)
                .ok();
            let updated_entry = verified_entries
                .as_ref()
                .and_then(|rows| rows.iter().find(|r| r.name == target_name).cloned())
                .unwrap_or(CloudEntry {
                    name: target_name.clone(),
                    is_dir: false,
                    bytes: Some(staged_len),
                    mime_type: None,
                    modified_at: None,
                });
            let size_ok = updated_entry.bytes == Some(staged_len);
            if let Some(j) = journal {
                let issues = if size_ok {
                    Vec::new()
                } else {
                    vec![format!(
                        "{target_name}（已写入，但远端返回大小与本地 {staged_len} 字节不一致或未知）"
                    )]
                };
                let _ = j.append(&JournalEvent::Finished {
                    id: op_id,
                    at: unix_now_seconds(),
                    state: TransferState::Completed,
                    items: vec![JournalItem {
                        name: target_name,
                        is_dir: false,
                        status: CopyItemStatus::Copied,
                    }],
                    verification_issues: issues,
                });
            }
            Ok(WriteBackResult::Saved(updated_entry))
        }
        Ok(AdapterWriteBackOutcome::Cancelled) => {
            if let Some(j) = journal {
                let _ = j.append(&JournalEvent::Finished {
                    id: op_id,
                    at: unix_now_seconds(),
                    state: TransferState::Cancelled,
                    items: vec![JournalItem {
                        name: target_name,
                        is_dir: false,
                        status: CopyItemStatus::Pending,
                    }],
                    verification_issues: Vec::new(),
                });
            }
            Err("已取消写回；您的编辑仍在窗口与本地备份中。".to_owned())
        }
        Err(failure) => {
            if let Some(j) = journal {
                let _ = j.append(&JournalEvent::Finished {
                    id: op_id,
                    at: unix_now_seconds(),
                    state: TransferState::Failed,
                    items: vec![JournalItem {
                        name: target_name,
                        is_dir: false,
                        status: CopyItemStatus::Failed,
                    }],
                    verification_issues: Vec::new(),
                });
            }
            Err(format_mutation_failure(
                "写回云端失败；您的本地备份与当前编辑文本均已保留。",
                &baseline.parent,
                &failure,
            ))
        }
    }
}

fn format_rclone_failure(prefix: &str, failure: &RcloneFailure) -> String {
    match failure {
        RcloneFailure::NotFound => {
            "未找到 rclone 可执行文件（需 >= 1.76.0），未修改云端。".to_owned()
        }
        RcloneFailure::TimedOut { .. } => format!("{prefix}（操作超时）"),
        RcloneFailure::Cancelled => "操作已取消，未修改云端。".to_owned(),
        _ => prefix.to_owned(),
    }
}

fn format_mutation_failure(prefix: &str, parent: &CloudPath, failure: &RcloneFailure) -> String {
    match failure {
        RcloneFailure::CommandFailed(_)
            if parent.remote_name().contains("google")
                || parent.remote_name().contains("drive") =>
        {
            format!(
                "{prefix} 若该 Google Drive 使用的是只读（drive.readonly）授权，请前往「添加/管理云盘 → 已连接与回滚 → 重新授权」升级为可写权限（drive 或 drive.file）。"
            )
        }
        _ => format_rclone_failure(prefix, failure),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    fn test_entry(
        name: &str,
        is_dir: bool,
        bytes: Option<u64>,
        modified_at: Option<&str>,
    ) -> CloudEntry {
        CloudEntry {
            name: name.to_owned(),
            is_dir,
            bytes,
            mime_type: None,
            modified_at: modified_at.map(str::to_owned),
        }
    }

    #[test]
    fn validates_rename_names_and_blocks_case_or_exact_collisions() {
        assert!(validate_new_entry_name("a.txt", "").is_err());
        assert!(validate_new_entry_name("a.txt", "a.txt").is_err());
        assert!(validate_new_entry_name("a.txt", "../b.txt").is_err());
        assert!(validate_new_entry_name("a.txt", "sub/b.txt").is_err());
        assert_eq!(
            validate_new_entry_name("a.txt", "  b.txt  ").unwrap(),
            "b.txt"
        );

        let entries = vec![
            test_entry("a.txt", false, Some(10), None),
            test_entry("README.md", false, Some(20), None),
        ];
        assert!(check_name_collision(&entries, Some("a.txt"), "README.md", None).is_err());
        assert!(
            check_name_collision(
                &entries,
                Some("a.txt"),
                "readme.md",
                Some(CaseSensitivity::Insensitive)
            )
            .is_err()
        );
        assert!(
            check_name_collision(
                &entries,
                Some("a.txt"),
                "readme.md",
                Some(CaseSensitivity::Sensitive)
            )
            .is_ok()
        );
        // Same-entry case-only rename does not falsely collide with itself.
        assert!(
            check_name_collision(
                &entries,
                Some("a.txt"),
                "A.txt",
                Some(CaseSensitivity::Insensitive)
            )
            .is_ok()
        );
    }

    #[cfg(unix)]
    #[test]
    fn rename_preflight_warns_non_atomic_dir_and_executes_with_journal_audit() {
        let dir = std::env::temp_dir().join(format!("olyvo-safe-rename-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let args_log = dir.join("calls.log");
        let script = dir.join("rclone");
        let shim_body = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\n\
            if [ \"$1\" = \"lsjson\" ]; then\n\
              printf '[{{\"Name\":\"docs\",\"IsDir\":true,\"Size\":-1,\"ModTime\":\"2026-11-20T00:00:00Z\"}}]'\n\
              exit 0\n\
            fi\n\
            if [ \"$1\" = \"backend\" ]; then\n\
              printf '{{\"Features\":{{\"DirMove\":false,\"CaseInsensitive\":true}}}}'\n\
              exit 0\n\
            fi\n\
            exit 0\n",
            args_log.display()
        );
        fs::write(&script, shim_body).unwrap();
        let mut perms = fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).unwrap();

        let client = RcloneClient::with_executable(script);
        let parent = CloudPath::root("s3_demo").unwrap();
        let entry = test_entry("docs", true, None, Some("2026-11-20T00:00:00Z"));
        let cancel = AtomicBool::new(false);

        let preflight =
            preflight_rename_with_client(&client, &parent, &entry, "archive_docs", &cancel)
                .expect("preflight");
        assert!(
            preflight.non_atomic_dir_warning.is_some(),
            "DirMove=false must emit non-atomic folder warning"
        );

        let journal_path = dir.join("transfers.jsonl");
        let journal = TransferJournal::new(&journal_path);
        let updated = execute_rename_with_client(&client, &preflight, Some(&journal), &cancel)
            .expect("execute rename");
        assert_eq!(updated.name, "archive_docs");

        let log = fs::read_to_string(&args_log).unwrap();
        assert!(log.contains("moveto s3_demo:docs s3_demo:archive_docs --no-traverse"));
        let loaded = TransferJournal::new(&journal_path).load().unwrap();
        assert_eq!(loaded.records().len(), 1);
        assert!(loaded.records()[0].id.starts_with("rename-"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn edit_write_back_blocks_concurrent_remote_change_and_saves_when_unchanged() {
        let dir = std::env::temp_dir().join(format!("olyvo-safe-edit-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let calls_log = dir.join("calls.log");
        let size_flag = dir.join("remote_size.txt");
        fs::write(&size_flag, "99").unwrap();
        let script = dir.join("rclone");
        let shim_body = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\n\
            if [ \"$1\" = \"lsjson\" ]; then\n\
              SZ=$(cat '{}')\n\
              printf '[{{\"Name\":\"note.md\",\"IsDir\":false,\"Size\":%s,\"ModTime\":\"2026-11-20T01:00:00Z\"}}]' \"$SZ\"\n\
              exit 0\n\
            fi\n\
            exit 0\n",
            calls_log.display(),
            size_flag.display()
        );
        fs::write(&script, shim_body).unwrap();
        let mut perms = fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).unwrap();

        let backup = create_edit_backup("note.md", "original text").unwrap();
        assert_eq!(
            fs::metadata(&backup.path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let parent = CloudPath::root("demo_drive").unwrap();
        let baseline = EditBaseline {
            parent: parent.clone(),
            entry_name: "note.md".to_owned(),
            original_bytes: Some(13),
            original_modified_at: Some("2026-11-20T01:00:00Z".to_owned()),
            backup_path: Some(backup.path.clone()),
        };

        let client = RcloneClient::with_executable(script);
        let journal = TransferJournal::new(dir.join("transfers.jsonl"));
        let cancel = AtomicBool::new(false);

        // Remote size is 99 vs baseline 13 -> Conflict, NO copyto spawned.
        let res = execute_edit_write_back_with_client(
            &client,
            &baseline,
            "new edited text!",
            None,
            Some(&journal),
            &cancel,
        )
        .unwrap();
        assert!(matches!(res, WriteBackResult::Conflict { .. }));
        assert!(!fs::read_to_string(&calls_log).unwrap().contains("copyto"));

        // Match baseline (13 bytes) -> writes back & verifies.
        fs::write(&size_flag, "16").unwrap();
        let matching_baseline = EditBaseline {
            original_bytes: Some(16),
            ..baseline.clone()
        };
        let saved = execute_edit_write_back_with_client(
            &client,
            &matching_baseline,
            "new edited text!",
            None,
            Some(&journal),
            &cancel,
        )
        .unwrap();
        assert!(matches!(saved, WriteBackResult::Saved(_)));
        assert!(fs::read_to_string(&calls_log).unwrap().contains("copyto"));

        let _ = fs::remove_dir_all(&backup.dir);
        let _ = fs::remove_dir_all(&dir);
    }
}
