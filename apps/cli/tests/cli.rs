//! End-to-end tests for the read-only CLI.
//!
//! Every test runs the real binary with a throwaway `HOME` and a fake `rclone`
//! shell shim on `PATH`. The shim records its argv and writes config/token-like
//! sentinels to stderr, so the tests can prove that the CLI never forwards
//! rclone stderr, config content or tokens, and never invokes a mutating
//! subcommand.

#![cfg(unix)]

use olyvo_catalog::{
    CancelToken, Catalog, CatalogError, CatalogErrorKind, EntryFlow, ListedEntry, ListingSource,
    ProbeOutcome, ScanLimits, ScanRequest, ScanStatus,
};
use olyvo_domain::{CloudPath, CopyItemStatus, CopyJobItem, JournalEvent, TransferState};
use olyvo_journal::TransferJournal;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

const TOKEN_SENTINEL: &str = "OLYVO_TEST_TOKEN_5f1d9c";
const CONFIG_SENTINEL: &str = "OLYVO_TEST_CONFIG_2b7a4e";
const STDERR_SENTINEL: &str = "OLYVO_TEST_STDERR_9c3e11";

static SANDBOX_COUNTER: AtomicU32 = AtomicU32::new(0);

struct Sandbox {
    root: PathBuf,
    bin: PathBuf,
    home: PathBuf,
    data: PathBuf,
    args_log: PathBuf,
}

impl Sandbox {
    fn new(label: &str) -> Self {
        let unique = SANDBOX_COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "olyvo-cli-integration-{}-{label}-{unique}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let bin = root.join("bin");
        let home = root.join("home");
        let data = root.join("data");
        let args_log = root.join("rclone-args.log");
        for dir in [&bin, &home, &data] {
            fs::create_dir_all(dir).unwrap();
        }
        Self {
            root,
            bin,
            home,
            data,
            args_log,
        }
    }

    /// Installs a `rclone` shim. It always records argv and emits sentinels on
    /// stderr before running `dispatch`.
    fn install_shim(&self, dispatch: &str) {
        use std::os::unix::fs::PermissionsExt;
        let script = format!(
            "#!/bin/sh\n\
             {{\n  echo '--- invocation ---'\n  for arg in \"$@\"; do printf '%s\\n' \"$arg\"; done\n}} >> \"$OLYVO_TEST_ARGS\"\n\
             printf '%s\\n' 'config: {CONFIG_SENTINEL}' >&2\n\
             printf '%s\\n' 'stderr: {STDERR_SENTINEL}' >&2\n\
             {dispatch}\n"
        );
        let path = self.bin.join("rclone");
        fs::write(&path, script).unwrap();
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&path, permissions).unwrap();
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_olyvo-cli"));
        command
            .env_clear()
            .env("HOME", &self.home)
            .env("XDG_DATA_HOME", &self.data)
            .env("OLYVO_TEST_ARGS", &self.args_log)
            .env("OLYVO_TEST_DISABLE_WELL_KNOWN_RCLONE", "1")
            .env("PATH", &self.bin);
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command().args(args).output().unwrap()
    }

    fn args(&self) -> Option<String> {
        fs::read_to_string(&self.args_log).ok()
    }

    fn olyvo_data_dir(&self) -> PathBuf {
        if cfg!(target_os = "macos") {
            self.home.join("Library/Application Support/Olyvo")
        } else {
            self.data.join("olyvo")
        }
    }

    fn journal_path(&self) -> PathBuf {
        self.olyvo_data_dir().join("transfers.jsonl")
    }

    fn catalog_path(&self) -> PathBuf {
        self.olyvo_data_dir().join("catalog.sqlite3")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn combined(output: &Output) -> String {
    format!("{}\n{}", stdout(output), stderr(output))
}

fn exit_code(output: &Output) -> i32 {
    output.status.code().expect("CLI terminated by signal")
}

fn assert_contains(text: &str, needles: &[&str]) {
    for needle in needles {
        assert!(
            text.contains(needle),
            "missing {needle:?} in output:\n{text}"
        );
    }
}

fn assert_no_secret_leak(output: &Output) {
    let text = combined(output);
    for sentinel in [CONFIG_SENTINEL, STDERR_SENTINEL, TOKEN_SENTINEL] {
        assert!(
            !text.contains(sentinel),
            "leaked {sentinel:?} in output:\n{text}"
        );
    }
}

/// Proves the CLI only asked rclone for read-only information.
fn assert_read_only_argv(log: &str) {
    for forbidden in ["config", "copy", "sync", "delete", "purge", "move"] {
        assert!(
            !log.contains(forbidden),
            "forbidden rclone argument {forbidden:?} in:\n{log}"
        );
    }
}

const CATALOG_REMOTE_SENTINEL: &str = "PRIVATE-REMOTE-SENTINEL";
const CATALOG_NAME_SENTINEL: &str = "PRIVATE-FILENAME-SENTINEL";

struct TestSource {
    files: Vec<String>,
    fail_after: Option<usize>,
}

impl ListingSource for TestSource {
    fn probe_account(&mut self, _account: &str) -> Result<ProbeOutcome, CatalogError> {
        Ok(ProbeOutcome::Present)
    }

    fn list_directory(
        &mut self,
        _account: &str,
        _directory: &str,
    ) -> Result<Vec<ListedEntry>, CatalogError> {
        Ok(Vec::new())
    }

    fn scan_recursive(
        &mut self,
        _request: &ScanRequest<'_>,
        visit: &mut dyn FnMut(ListedEntry) -> EntryFlow,
    ) -> Result<(), CatalogError> {
        for (index, file) in self.files.iter().enumerate() {
            if self.fail_after == Some(index) {
                return Err(CatalogError::new(CatalogErrorKind::Network));
            }
            let entry = ListedEntry::file(file.clone(), Some(1), Some(1_700_000_000));
            if visit(entry) == EntryFlow::Stop {
                break;
            }
        }
        Ok(())
    }
}

/// A source that delivers some rows and then reports an unreadable subtree,
/// which the catalog records as `Partial` (never `Error`).
struct PartialSource {
    files: Vec<String>,
}

impl ListingSource for PartialSource {
    fn probe_account(&mut self, _account: &str) -> Result<ProbeOutcome, CatalogError> {
        Ok(ProbeOutcome::Present)
    }

    fn list_directory(
        &mut self,
        _account: &str,
        _directory: &str,
    ) -> Result<Vec<ListedEntry>, CatalogError> {
        Ok(Vec::new())
    }

    fn scan_recursive(
        &mut self,
        _request: &ScanRequest<'_>,
        visit: &mut dyn FnMut(ListedEntry) -> EntryFlow,
    ) -> Result<(), CatalogError> {
        for file in &self.files {
            let entry = ListedEntry::file(file.clone(), Some(2_048), Some(1_700_000_000));
            if visit(entry) == EntryFlow::Stop {
                return Ok(());
            }
        }
        Err(CatalogError::new(CatalogErrorKind::SourcePartial))
    }
}

/// Seeds four accounts: complete, partial, failed and never-scanned. Account
/// names and indexed file names are sentinels so the CLI test can prove they
/// never appear in `catalog status` output.
fn seed_catalog(sandbox: &Sandbox) {
    let mut catalog = Catalog::open(sandbox.olyvo_data_dir()).expect("open catalog");
    catalog.set_indexing_enabled(true).expect("enable index");
    let accounts = ["complete", "partial", "failed", "never"]
        .map(|state| format!("{CATALOG_REMOTE_SENTINEL}-{state}"));
    for account in &accounts {
        catalog.register_account(account).expect("register");
    }
    for account in &accounts[..3] {
        catalog
            .set_account_enabled(account, true)
            .expect("enable account");
    }

    let cancel = CancelToken::new();
    let complete = catalog
        .scan_account(
            &accounts[0],
            &mut TestSource {
                files: vec![format!("{CATALOG_NAME_SENTINEL}-a.txt")],
                fail_after: None,
            },
            ScanLimits::default(),
            &cancel,
        )
        .expect("complete scan");
    assert_eq!(complete.status, ScanStatus::Complete);

    let partial = catalog
        .scan_account(
            &accounts[1],
            &mut TestSource {
                files: vec![
                    format!("{CATALOG_NAME_SENTINEL}-b.txt"),
                    "c.txt".to_owned(),
                    "d.txt".to_owned(),
                ],
                fail_after: None,
            },
            ScanLimits {
                max_entries: 1,
                ..ScanLimits::default()
            },
            &cancel,
        )
        .expect("partial scan");
    assert_eq!(partial.status, ScanStatus::Partial);

    let failed = catalog
        .scan_account(
            &accounts[2],
            &mut TestSource {
                files: vec![format!("{CATALOG_NAME_SENTINEL}-e.txt"), "f.txt".to_owned()],
                fail_after: Some(1),
            },
            ScanLimits::default(),
            &cancel,
        )
        .expect("failed scan returns a report");
    assert_eq!(failed.status, ScanStatus::Error);
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

fn data_dir_files(dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

const HEALTHY_SHIM: &str = r#"if [ "$1" = "version" ]; then
  echo "rclone v1.76.0"
  exit 0
fi
if [ "$1" = "listremotes" ]; then
  printf 'drive:\ns3:\n'
  exit 0
fi
exit 0"#;

#[test]
fn help_lists_read_only_commands() {
    let sandbox = Sandbox::new("help");
    let output = sandbox.run(&["help"]);
    assert_eq!(exit_code(&output), 0, "{}", combined(&output));
    assert_contains(
        &stdout(&output),
        &[
            "doctor",
            "remotes",
            "ls",
            "plan-copy",
            "catalog status",
            "本地索引",
            "transfers",
            "只读",
            "不打印 rclone 配置内容",
        ],
    );
    assert_no_secret_leak(&output);
    assert!(sandbox.args().is_none(), "help must not invoke rclone");
}

#[test]
fn no_arguments_prints_help() {
    let sandbox = Sandbox::new("no-args");
    let output = sandbox.run(&[]);
    assert_eq!(exit_code(&output), 0, "{}", combined(&output));
    assert_contains(&stdout(&output), &["Olyvo", "plan-copy"]);
    assert_no_secret_leak(&output);
}

#[test]
fn unknown_command_is_actionable_and_escaped() {
    let sandbox = Sandbox::new("unknown");
    let output = sandbox.run(&["frobnicate"]);
    assert_eq!(exit_code(&output), 1);
    assert_contains(&stderr(&output), &["不支持的命令", "frobnicate", "next:"]);
    assert_contains(&stdout(&output), &["plan-copy", "transfers"]);

    let injected = sandbox.run(&["bad\u{1b}[31m"]);
    assert_eq!(exit_code(&injected), 1);
    let text = stderr(&injected);
    assert!(!text.contains('\u{1b}'), "terminal escape leaked: {text:?}");
    assert_contains(&text, &["bad?[31m", "next:"]);
    assert_no_secret_leak(&injected);
}

#[test]
fn doctor_reports_a_healthy_environment_without_leaks() {
    let sandbox = Sandbox::new("doctor-ok");
    sandbox.install_shim(HEALTHY_SHIM);
    let output = sandbox.run(&["doctor"]);
    assert_eq!(exit_code(&output), 0, "{}", combined(&output));
    assert_contains(
        &stdout(&output),
        &[
            "rclone: rclone v1.76.0",
            "版本检查: 正常",
            "已配置云盘: 2",
            "状态: 正常",
        ],
    );
    assert_no_secret_leak(&output);
    let log = sandbox.args().expect("shim should record arguments");
    assert_contains(&log, &["version", "listremotes"]);
    assert_read_only_argv(&log);
}

#[test]
fn doctor_explains_a_missing_rclone() {
    let sandbox = Sandbox::new("doctor-missing");
    let output = sandbox.run(&["doctor"]);
    assert_eq!(exit_code(&output), 1);
    assert_contains(&stdout(&output), &["未找到 rclone", "1.76.0", "next:"]);
    assert_no_secret_leak(&output);
}

#[test]
fn doctor_rejects_an_old_rclone_version() {
    let sandbox = Sandbox::new("doctor-old");
    sandbox.install_shim(
        r#"if [ "$1" = "version" ]; then echo "rclone v1.60.1"; exit 0; fi
if [ "$1" = "listremotes" ]; then echo "drive:"; exit 0; fi
exit 0"#,
    );
    let output = sandbox.run(&["doctor"]);
    assert_eq!(exit_code(&output), 1);
    assert_contains(
        &stdout(&output),
        &["rclone v1.60.1", "版本过低", "1.76.0", "next:"],
    );
    assert_no_secret_leak(&output);
}

#[test]
fn doctor_does_not_claim_support_for_an_unparseable_version() {
    let sandbox = Sandbox::new("doctor-nightly");
    sandbox.install_shim(
        r#"if [ "$1" = "version" ]; then echo "rclone nightly"; exit 0; fi
if [ "$1" = "listremotes" ]; then echo "drive:"; exit 0; fi
exit 0"#,
    );
    let output = sandbox.run(&["doctor"]);
    assert_eq!(exit_code(&output), 1);
    assert_contains(&stdout(&output), &["无法解析版本号", "1.76.0", "next:"]);
    assert_no_secret_leak(&output);
}

#[test]
fn doctor_hints_about_remote_names_with_space_plus_or_at() {
    let sandbox = Sandbox::new("doctor-names");
    sandbox.install_shim(
        r#"if [ "$1" = "version" ]; then echo "rclone v1.76.0"; exit 0; fi
if [ "$1" = "listremotes" ]; then printf 'my drive:\nshare+x:\nmail@host:\n'; exit 0; fi
exit 0"#,
    );
    let output = sandbox.run(&["doctor"]);
    // Legal imported names are listed and are now addressable: doctor informs
    // about the characters instead of asking for a rename.
    assert_eq!(exit_code(&output), 0);
    assert_contains(&stdout(&output), &["空格", "+", "@", "无需重命名"]);
    assert_no_secret_leak(&output);
}

#[test]
fn doctor_explains_a_listremotes_failure_without_stderr() {
    let sandbox = Sandbox::new("doctor-list-fail");
    sandbox.install_shim(
        r#"if [ "$1" = "version" ]; then echo "rclone v1.76.0"; exit 0; fi
exit 7"#,
    );
    let output = sandbox.run(&["doctor"]);
    assert_eq!(exit_code(&output), 1);
    assert_contains(&stdout(&output), &["退出码 7", "配置损坏", "next:"]);
    assert_no_secret_leak(&output);
}

#[test]
fn doctor_explains_a_version_failure() {
    let sandbox = Sandbox::new("doctor-version-fail");
    sandbox.install_shim("exit 9");
    let output = sandbox.run(&["doctor"]);
    assert_eq!(exit_code(&output), 1);
    assert_contains(&stdout(&output), &["无法读取版本", "退出码 9", "next:"]);
    assert_no_secret_leak(&output);
}

#[test]
fn doctor_rejects_extra_arguments() {
    let sandbox = Sandbox::new("doctor-extra");
    let output = sandbox.run(&["doctor", "--verbose"]);
    assert_eq!(exit_code(&output), 1);
    assert_contains(&stderr(&output), &["不接受额外参数", "next:"]);
    assert_no_secret_leak(&output);
    assert!(sandbox.args().is_none(), "extra args must not reach rclone");
}

#[test]
fn remotes_lists_configured_remotes_read_only() {
    let sandbox = Sandbox::new("remotes");
    sandbox.install_shim(
        r#"if [ "$1" = "listremotes" ]; then printf 'drive:\ns3:\n'; exit 0; fi
exit 0"#,
    );
    let output = sandbox.run(&["remotes"]);
    assert_eq!(exit_code(&output), 0, "{}", combined(&output));
    assert_eq!(stdout(&output), "drive:\ns3:\n");
    assert_no_secret_leak(&output);
    let log = sandbox.args().expect("shim should record arguments");
    assert_contains(&log, &["listremotes"]);
    assert_read_only_argv(&log);
}

#[test]
fn remotes_explains_an_empty_configuration() {
    let sandbox = Sandbox::new("remotes-empty");
    sandbox.install_shim("exit 0");
    let output = sandbox.run(&["remotes"]);
    assert_eq!(exit_code(&output), 0, "{}", combined(&output));
    assert_contains(
        &stdout(&output),
        &["没有已配置的远程", "rclone config", "next:"],
    );
    assert_no_secret_leak(&output);
}

#[test]
fn remotes_explains_a_missing_rclone() {
    let sandbox = Sandbox::new("remotes-missing");
    let output = sandbox.run(&["remotes"]);
    assert_eq!(exit_code(&output), 1);
    assert_contains(&stdout(&output), &["未找到 rclone", "1.76.0", "next:"]);
    assert_no_secret_leak(&output);
}

#[test]
fn remotes_explains_a_failure_without_stderr() {
    let sandbox = Sandbox::new("remotes-fail");
    sandbox.install_shim("exit 3");
    let output = sandbox.run(&["remotes"]);
    assert_eq!(exit_code(&output), 1);
    assert_contains(
        &stdout(&output),
        &["无法列出已配置的云盘", "退出码 3", "配置不可读", "next:"],
    );
    assert_no_secret_leak(&output);
}

#[test]
fn ls_prints_entries_read_only() {
    let sandbox = Sandbox::new("ls");
    sandbox.install_shim(
        r#"if [ "$1" = "lsjson" ]; then
  printf '%s' '[{"Name":"Projects","IsDir":true,"Size":-1},{"Name":"brief.pdf","IsDir":false,"Size":10240}]'
  exit 0
fi
exit 0"#,
    );
    let output = sandbox.run(&["ls", "drive:Projects"]);
    assert_eq!(exit_code(&output), 0, "{}", combined(&output));
    assert_contains(
        &stdout(&output),
        &["DIR", "Projects", "FILE", "10240", "brief.pdf", "共 2 项"],
    );
    assert_no_secret_leak(&output);
    let log = sandbox.args().expect("shim should record arguments");
    assert_contains(&log, &["lsjson", "--max-depth", "1", "drive:Projects"]);
    assert_read_only_argv(&log);
}

#[test]
fn ls_escapes_control_characters_in_names() {
    let sandbox = Sandbox::new("ls-escapes");
    sandbox.install_shim(
        r#"if [ "$1" = "lsjson" ]; then
  printf '%s' '[{"Name":"evil\u001b[31mred","IsDir":false,"Size":1}]'
  exit 0
fi
exit 0"#,
    );
    let output = sandbox.run(&["ls", "drive:Projects"]);
    assert_eq!(exit_code(&output), 0, "{}", combined(&output));
    let text = stdout(&output);
    assert!(!text.contains('\u{1b}'), "terminal escape leaked: {text:?}");
    assert_contains(&text, &["evil?[31mred"]);
    assert_no_secret_leak(&output);
}

#[test]
fn ls_explains_an_unparseable_response_without_echoing_it() {
    let sandbox = Sandbox::new("ls-bad-json");
    sandbox.install_shim(&format!(
        r#"if [ "$1" = "lsjson" ]; then printf '%s' 'not-json {TOKEN_SENTINEL}'; exit 0; fi
exit 0"#
    ));
    let output = sandbox.run(&["ls", "drive:docs"]);
    assert_eq!(exit_code(&output), 1);
    assert_contains(
        &stdout(&output),
        &["无法读取目录", "无法使用的数据", "next:"],
    );
    assert_no_secret_leak(&output);
}

#[test]
fn ls_rejects_an_invalid_path_with_guidance() {
    let sandbox = Sandbox::new("ls-invalid-path");
    let output = sandbox.run(&["ls", "not-a-path"]);
    assert_eq!(exit_code(&output), 1);
    assert_contains(&stderr(&output), &["不是有效的云端路径", "远程名", "next:"]);
    assert_no_secret_leak(&output);
    assert!(
        sandbox.args().is_none(),
        "invalid input must not reach rclone"
    );
}

#[test]
fn ls_requires_a_path_argument() {
    let sandbox = Sandbox::new("ls-usage");
    let output = sandbox.run(&["ls"]);
    assert_eq!(exit_code(&output), 1);
    assert_contains(
        &stderr(&output),
        &["参数不正确", "用法: olyvo-cli ls", "next:"],
    );
    assert_no_secret_leak(&output);
}

const PREVIEW_SHIM: &str = r#"if [ "$1" = "lsjson" ]; then
  case "$4" in
    "drive:src")
      printf '%s' '[{"Name":"a.txt","IsDir":false,"Size":10},{"Name":"b.txt","IsDir":false,"Size":20},{"Name":"folder","IsDir":true,"Size":-1}]'
      ;;
    "s3:dst")
      printf '%s' '[{"Name":"b.txt","IsDir":false,"Size":20}]'
      ;;
    *) exit 6 ;;
  esac
  exit 0
fi
exit 0"#;

#[test]
fn plan_copy_previews_files_folders_and_conflicts() {
    let sandbox = Sandbox::new("plan-preview");
    sandbox.install_shim(PREVIEW_SHIM);
    let output = sandbox.run(&["plan-copy", "drive:src", "s3:dst"]);
    assert_eq!(exit_code(&output), 0, "{}", combined(&output));
    let text = stdout(&output);
    assert_contains(
        &text,
        &[
            "只读预览: drive:src -> s3:dst",
            "2 个文件 · 1 个文件夹",
            "已知总大小: 未知",
            "冲突: 1 项",
            "跳过  b.txt",
            "同名,跳过",
            "不覆盖、不删除、不移动",
            "CLI 没有复制、删除或移动命令",
        ],
    );
    assert!(
        !text.contains("not implemented"),
        "stale v0.1 copy text is back:\n{text}"
    );
    assert_no_secret_leak(&output);
    let log = sandbox.args().expect("shim should record arguments");
    assert_contains(&log, &["lsjson", "drive:src", "s3:dst"]);
    assert_eq!(log.matches("lsjson").count(), 2, "unexpected argv:\n{log}");
    assert_read_only_argv(&log);
}

const FOLDER_DIFF_SHIM: &str = r#"if [ "$1" = "lsjson" ]; then
  case "$4" in
    "drive:left")
      printf '%s' '[{"Name":"only-left.txt","IsDir":false,"Size":10,"ModTime":"2026-01-01T00:00:00Z"},{"Name":"same.txt","IsDir":false,"Size":20,"ModTime":"2026-01-01T00:00:00Z"},{"Name":"mismatch.txt","IsDir":false,"Size":30,"ModTime":"2026-01-01T00:00:00Z"},{"Name":"=CMD()","IsDir":false,"Size":1},{"Name":"a|b.md","IsDir":false,"Size":2}]'
      ;;
    "s3:right")
      printf '%s' '[{"Name":"same.txt","IsDir":false,"Size":20,"ModTime":"2026-01-01T00:00:00Z"},{"Name":"mismatch.txt","IsDir":false,"Size":99,"ModTime":"2026-01-02T00:00:00Z"},{"Name":"only-right.txt","IsDir":false,"Size":40}]'
      ;;
    *) exit 6 ;;
  esac
  exit 0
fi
exit 0"#;

#[test]
fn hash_prints_provider_algorithms_read_only_and_reports_unsupported() {
    let sandbox = Sandbox::new("hash");
    sandbox.install_shim(
        r#"if [ "$1" = "lsjson" ]; then
  printf '%s' '[{"Name":"a.txt","Hashes":{"SHA-256":"abc123","MD5":"def456"}}]'
  exit 0
fi
exit 1"#,
    );
    let output = sandbox.run(&["hash", "drive:docs/a.txt"]);
    assert_eq!(exit_code(&output), 0, "{}", combined(&output));
    assert_contains(
        &stdout(&output),
        &["只读云端哈希", "SHA-256: abc123", "MD5: def456"],
    );
    assert_no_secret_leak(&output);
    let log = sandbox.args().expect("shim should record arguments");
    assert_contains(&log, &["lsjson", "--hash", "--stat", "drive:docs/a.txt"]);
    assert_read_only_argv(&log);

    let unsupported = Sandbox::new("hash-unsupported");
    unsupported.install_shim(
        r#"if [ "$1" = "lsjson" ]; then printf '%s' '[{"Name":"a.txt"}]'; exit 0; fi
exit 1"#,
    );
    let output = unsupported.run(&["hash", "drive:a.txt"]);
    assert_eq!(exit_code(&output), 1);
    assert_contains(
        &stdout(&output),
        &["未提供可用校验和", "无法判断内容是否一致"],
    );
    assert_no_secret_leak(&output);
}

#[test]
fn about_prints_real_capacity_and_reports_unsupported() {
    let sandbox = Sandbox::new("about");
    sandbox.install_shim(
        r#"if [ "$1" = "backend" ]; then
  printf '%s' '{"Features":{"About":true}}'
  exit 0
fi
if [ "$1" = "about" ]; then
  printf '%s' '{"total":2000,"used":500,"free":1500}'
  exit 0
fi
exit 1"#,
    );
    let output = sandbox.run(&["about", "drive"]);
    assert_eq!(exit_code(&output), 0, "{}", combined(&output));
    assert_contains(
        &stdout(&output),
        &["已用", "总容量", "剩余", "使用率: 25.0%"],
    );
    assert_no_secret_leak(&output);
    let log = sandbox.args().expect("shim should record arguments");
    assert_contains(&log, &["backend", "about"]);
    assert_read_only_argv(&log);

    let unsupported = Sandbox::new("about-unsupported");
    unsupported.install_shim(
        r#"if [ "$1" = "backend" ]; then printf '%s' '{"Features":{"About":false}}'; exit 0; fi
exit 1"#,
    );
    let output = unsupported.run(&["about", "drive"]);
    assert_eq!(exit_code(&output), 1);
    assert_contains(&stdout(&output), &["未提供容量接口", "不会猜测容量"]);
    assert_no_secret_leak(&output);
}

#[test]
fn hash_and_about_reject_invalid_paths_before_spawning() {
    let sandbox = Sandbox::new("hash-about-invalid");
    for args in [
        vec!["hash", "not-a-path"],
        vec!["about", "bad:remote"],
        vec!["about", "bad/name"],
    ] {
        let output = sandbox.run(&args);
        assert_eq!(exit_code(&output), 1, "args={args:?}");
        assert_no_secret_leak(&output);
    }
    assert!(
        sandbox.args().is_none(),
        "invalid input must not reach rclone"
    );
}

#[test]
fn folder_diff_renders_text_csv_and_markdown_without_writes_or_leaks() {
    for format in ["text", "csv", "markdown"] {
        let sandbox = Sandbox::new(&format!("folder-diff-{format}"));
        sandbox.install_shim(FOLDER_DIFF_SHIM);
        let output =
            sandbox.run(["folder-diff", "drive:left", "s3:right", "--format", format].as_slice());
        assert_eq!(exit_code(&output), 0, "{}", combined(&output));
        let text = stdout(&output);
        match format {
            "text" => assert_contains(
                &text,
                &[
                    "只读目录对比",
                    "仅左侧: 3",
                    "仅右侧: 1",
                    "元数据不同: 1",
                    "一致: 1",
                    "未复制、覆盖、删除或移动",
                ],
            ),
            "csv" => {
                assert_contains(
                    &text,
                    &[
                        "文件名,相对路径,类型,大小,修改时间",
                        "only-left.txt",
                        "'=CMD()",
                    ],
                );
            }
            "markdown" => {
                assert_contains(
                    &text,
                    &["| 文件名 | 相对路径 |", "a\\|b.md", "only-right.txt"],
                );
            }
            _ => unreachable!(),
        }
        assert_no_secret_leak(&output);
        let log = sandbox.args().expect("shim should record arguments");
        assert_contains(&log, &["lsjson", "drive:left", "s3:right"]);
        assert_eq!(log.matches("lsjson").count(), 2, "unexpected argv:\n{log}");
        assert_read_only_argv(&log);
    }
}

#[test]
fn folder_diff_rejects_invalid_paths_before_listing() {
    let sandbox = Sandbox::new("folder-diff-invalid");
    let output = sandbox.run(&["folder-diff", "not-a-path", "drive:right"]);
    assert_eq!(exit_code(&output), 1);
    assert_contains(&stderr(&output), &["不是有效的云端路径", "next:"]);
    assert_no_secret_leak(&output);
    assert!(
        sandbox.args().is_none(),
        "invalid input must not reach rclone"
    );
}

#[test]
fn plan_copy_rejects_identical_paths_before_listing() {
    let sandbox = Sandbox::new("plan-identical");
    let output = sandbox.run(&["plan-copy", "drive:src", "drive:src"]);
    assert_eq!(exit_code(&output), 1);
    assert_contains(&stdout(&output), &["源和目标相同", "next:", "未复制"]);
    assert_no_secret_leak(&output);
    assert!(sandbox.args().is_none(), "must reject before listing");
}

#[test]
fn plan_copy_rejects_a_destination_inside_the_source() {
    let sandbox = Sandbox::new("plan-recursive");
    let output = sandbox.run(&["plan-copy", "drive:src", "drive:src/sub"]);
    assert_eq!(exit_code(&output), 1);
    assert_contains(&stdout(&output), &["目标位于源目录内部", "next:", "未复制"]);
    assert_no_secret_leak(&output);
    assert!(sandbox.args().is_none(), "must reject before listing");
}

#[test]
fn plan_copy_rejects_a_destination_that_is_a_source_subfolder() {
    let sandbox = Sandbox::new("plan-root-child");
    sandbox.install_shim(
        r#"if [ "$1" = "lsjson" ]; then
  case "$4" in
    "drive:") printf '%s' '[{"Name":"sub","IsDir":true,"Size":-1}]' ;;
    "drive:sub") printf '[]' ;;
    *) exit 6 ;;
  esac
  exit 0
fi
exit 0"#,
    );
    let output = sandbox.run(&["plan-copy", "drive:", "drive:sub"]);
    assert_eq!(exit_code(&output), 1);
    assert_contains(&stdout(&output), &["目标与源目录中的子目录重叠", "next:"]);
    assert_no_secret_leak(&output);
}

#[test]
fn plan_copy_explains_a_source_listing_failure() {
    let sandbox = Sandbox::new("plan-source-fail");
    sandbox.install_shim(
        r#"if [ "$1" = "lsjson" ]; then exit 5; fi
exit 0"#,
    );
    let output = sandbox.run(&["plan-copy", "drive:src", "s3:dst"]);
    assert_eq!(exit_code(&output), 1);
    assert_contains(
        &stdout(&output),
        &["无法读取源目录", "退出码 5", "单个文件", "next:"],
    );
    assert_no_secret_leak(&output);
}

#[test]
fn plan_copy_refuses_a_preview_without_the_destination_listing() {
    let sandbox = Sandbox::new("plan-destination-fail");
    sandbox.install_shim(
        r#"if [ "$1" = "lsjson" ]; then
  case "$4" in
    "drive:src") printf '%s' '[{"Name":"a.txt","IsDir":false,"Size":10}]' ;;
    *) exit 6 ;;
  esac
  exit 0
fi
exit 0"#,
    );
    let output = sandbox.run(&["plan-copy", "drive:src", "s3:dst"]);
    assert_eq!(exit_code(&output), 1);
    assert_contains(
        &stdout(&output),
        &[
            "无法读取目标目录",
            "不生成可能误导的预览",
            "next:",
            "未复制",
        ],
    );
    assert_no_secret_leak(&output);
}

#[test]
fn plan_copy_reports_an_empty_source() {
    let sandbox = Sandbox::new("plan-empty");
    sandbox.install_shim(
        r#"if [ "$1" = "lsjson" ]; then printf '[]'; exit 0; fi
exit 0"#,
    );
    let output = sandbox.run(&["plan-copy", "drive:src", "s3:dst"]);
    assert_eq!(exit_code(&output), 0, "{}", combined(&output));
    assert_contains(
        &stdout(&output),
        &["只读预览", "源目录为空", "未复制、覆盖、删除或移动任何文件"],
    );
    assert_no_secret_leak(&output);
}

#[test]
fn plan_copy_requires_two_arguments() {
    let sandbox = Sandbox::new("plan-usage");
    let output = sandbox.run(&["plan-copy", "drive:src"]);
    assert_eq!(exit_code(&output), 1);
    assert_contains(
        &stderr(&output),
        &["参数不正确", "用法: olyvo-cli plan-copy", "next:"],
    );
    assert_no_secret_leak(&output);
}

fn append_raw_journal(path: &Path, line: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    writeln!(file, "{line}").unwrap();
}

fn seed_mixed_journal(sandbox: &Sandbox) -> PathBuf {
    let path = sandbox.journal_path();
    let journal = TransferJournal::new(path.clone());
    let source = CloudPath::parse("drive:docs").unwrap();
    let destination = CloudPath::parse("s3:backup").unwrap();
    journal
        .append(&JournalEvent::started(
            "run-done",
            1_700_000_000,
            &source,
            &destination,
            &[("a.txt".to_owned(), false)],
        ))
        .unwrap();
    journal
        .append(&JournalEvent::finished(
            "run-done",
            1_700_000_010,
            TransferState::Completed,
            &[CopyJobItem {
                name: "a.txt".to_owned(),
                is_dir: false,
                status: CopyItemStatus::Copied,
            }],
            Vec::new(),
        ))
        .unwrap();
    journal
        .append(&JournalEvent::started(
            "run-open",
            1_700_000_020,
            &source,
            &destination,
            &[("b.txt".to_owned(), false)],
        ))
        .unwrap();
    append_raw_journal(&path, TOKEN_SENTINEL);
    path
}

#[test]
fn transfers_reports_an_empty_journal() {
    let sandbox = Sandbox::new("transfers-empty");
    let output = sandbox.run(&["transfers"]);
    assert_eq!(exit_code(&output), 0, "{}", combined(&output));
    assert_contains(
        &stdout(&output),
        &[
            "Olyvo 本地复制记录",
            "日志文件:",
            "记录: 0 条(还没有复制记录)",
        ],
    );
    assert_no_secret_leak(&output);
}

#[test]
fn transfers_summarizes_runs_and_explains_unusable_lines() {
    let sandbox = Sandbox::new("transfers-mixed");
    seed_mixed_journal(&sandbox);
    let output = sandbox.run(&["transfers"]);
    assert_eq!(exit_code(&output), 0, "{}", combined(&output));
    let text = stdout(&output);
    assert_contains(
        &text,
        &[
            "1 行无法解析",
            "记录: 2 条(其中 1 条中断)",
            "[已完成]",
            "[已中断]",
            "已复制 1 · 跳过 0 · 失败 0 · 待处理 0",
            "已复制 0 · 跳过 0 · 失败 0 · 待处理 1 · 可重试",
            "next: 1 条记录可以在桌面端",
        ],
    );
    assert!(
        !text.contains(TOKEN_SENTINEL),
        "corrupt journal content was echoed:\n{text}"
    );
    assert_no_secret_leak(&output);
}

#[test]
fn transfers_explains_an_unusable_journal() {
    let sandbox = Sandbox::new("transfers-unusable");
    let path = sandbox.journal_path();
    append_raw_journal(&path, "not-json");
    append_raw_journal(
        &path,
        r#"{"event":"finished","id":"ghost","at":1,"state":"completed","items":[]}"#,
    );
    let output = sandbox.run(&["transfers"]);
    assert_eq!(exit_code(&output), 0, "{}", combined(&output));
    assert_contains(
        &stdout(&output),
        &[
            "1 行无法解析",
            "1 条事件无法归入可信记录",
            "记录: 0 条可用记录(1 行无法解析,1 条事件不可信)",
            "next:",
        ],
    );
    assert_no_secret_leak(&output);
}

#[test]
fn transfers_explains_an_unreadable_journal() {
    let sandbox = Sandbox::new("transfers-unreadable");
    fs::create_dir_all(sandbox.journal_path()).unwrap();
    let output = sandbox.run(&["transfers"]);
    assert_eq!(exit_code(&output), 1);
    assert_contains(&stdout(&output), &["无法读取本地日志", "next:"]);
    assert_no_secret_leak(&output);
}

#[test]
fn transfers_requires_a_data_directory() {
    let sandbox = Sandbox::new("transfers-no-home");
    let output = sandbox
        .command()
        .env_remove("HOME")
        .env_remove("XDG_DATA_HOME")
        .env_remove("APPDATA")
        .args(["transfers"])
        .output()
        .unwrap();
    assert_eq!(exit_code(&output), 1);
    assert_contains(&stdout(&output), &["无法定位本地数据目录", "HOME", "next:"]);
    assert_no_secret_leak(&output);
}

/// Unix seconds for fixtures that need a modification time relative to "now".
fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

/// Rows with a real size and modification time, so a fixture can be narrowed
/// by extension, size or age instead of only by name.
struct RichSource {
    files: Vec<(&'static str, u64, i64)>,
}

impl ListingSource for RichSource {
    fn probe_account(&mut self, _account: &str) -> Result<ProbeOutcome, CatalogError> {
        Ok(ProbeOutcome::Present)
    }

    fn list_directory(
        &mut self,
        _account: &str,
        _directory: &str,
    ) -> Result<Vec<ListedEntry>, CatalogError> {
        Ok(Vec::new())
    }

    fn scan_recursive(
        &mut self,
        _request: &ScanRequest<'_>,
        visit: &mut dyn FnMut(ListedEntry) -> EntryFlow,
    ) -> Result<(), CatalogError> {
        for (path, size, modified) in &self.files {
            let entry = ListedEntry::file(*path, Some(*size), Some(*modified));
            if visit(entry) == EntryFlow::Stop {
                break;
            }
        }
        Ok(())
    }
}

/// Two accounts: `drive-a` complete (Chinese + English names) and `drive-b`
/// partial, which also makes the index stale.
///
/// The `归档/季度报告*` rows exist so the filter tests can narrow one fixture
/// across extension, size and age without changing what the keyword searches
/// above see.
fn seed_search_catalog(sandbox: &Sandbox) {
    let mut catalog = Catalog::open(sandbox.olyvo_data_dir()).expect("open catalog");
    catalog.set_indexing_enabled(true).expect("enable index");
    for account in ["drive-a", "drive-b"] {
        catalog.register_account(account).expect("register");
        catalog
            .set_account_enabled(account, true)
            .expect("enable account");
    }
    let cancel = CancelToken::new();
    let now = now_unix();
    const MIB: u64 = 1024 * 1024;
    let complete = catalog
        .scan_account(
            "drive-a",
            &mut RichSource {
                files: vec![
                    ("图片/微信图片_2026.jpg", 1, 1_700_000_000),
                    ("docs/report-2026.pdf", 1, 1_700_000_000),
                    // Recent, large, and one of each kind the filters cover.
                    ("归档/季度报告_2026.pdf", 15 * MIB, now - 2 * 86_400),
                    ("归档/季度报告_截图.png", 12 * MIB, now - 10 * 86_400),
                    ("归档/季度报告_b.docx", 2 * MIB, now - 60 * 86_400),
                ],
            },
            ScanLimits::default(),
            &cancel,
        )
        .expect("complete scan");
    assert_eq!(complete.status, ScanStatus::Complete);
    let partial = catalog
        .scan_account(
            "drive-b",
            // Rows land, then a subtree cannot be listed: a partial index.
            &mut PartialSource {
                files: vec![
                    "图片/微信图片_2026_b.jpg".to_owned(),
                    "图片/微信图片_2026_c.jpg".to_owned(),
                ],
            },
            ScanLimits::default(),
            &cancel,
        )
        .expect("partial scan");
    assert_eq!(partial.status, ScanStatus::Partial);
}

#[test]
fn catalog_search_without_an_index_exits_with_a_hint_and_creates_nothing() {
    let sandbox = Sandbox::new("catalog-search-missing");
    let output = sandbox.run(&["catalog", "search", "图片"]);
    assert_eq!(exit_code(&output), 1);
    assert_contains(
        &stdout(&output),
        &[
            "Olyvo 本地索引搜索(只读",
            "查询: 图片",
            "数据库不存在",
            "next:",
            "不会创建或迁移索引",
        ],
    );
    assert!(
        !sandbox.catalog_path().exists(),
        "search must not create the index"
    );
    assert!(
        sandbox.args().is_none(),
        "catalog search must not invoke rclone"
    );
    assert_no_secret_leak(&output);
}

#[test]
fn catalog_search_finds_chinese_and_english_names_read_only() {
    let sandbox = Sandbox::new("catalog-search-hits");
    seed_search_catalog(&sandbox);
    let database = sandbox.catalog_path();
    let before_bytes = fs::read(&database).expect("snapshot database");
    let before_files = data_dir_files(&sandbox.olyvo_data_dir());

    let chinese = sandbox.run(&["catalog", "search", "图片"]);
    assert_eq!(exit_code(&chinese), 0, "{}", combined(&chinese));
    let text = stdout(&chinese);
    assert_contains(
        &text,
        &[
            "命中: 3 个 · 账号: 2 个",
            "[drive-a] 1 个",
            "[drive-b] 2 个",
            "图片/微信图片_2026.jpg",
            "图片/微信图片_2026_b.jpg",
            "KB",
        ],
    );

    let english = sandbox.run(&["catalog", "search", "report"]);
    assert_eq!(exit_code(&english), 0, "{}", combined(&english));
    assert_contains(&stdout(&english), &["命中: 1 个", "docs/report-2026.pdf"]);

    assert_eq!(
        fs::read(&database).expect("unchanged database"),
        before_bytes,
        "search must not write the database"
    );
    assert_eq!(
        data_dir_files(&sandbox.olyvo_data_dir()),
        before_files,
        "search must not create sidecars"
    );
    assert!(
        sandbox.args().is_none(),
        "catalog search must not invoke rclone"
    );
    assert_no_secret_leak(&chinese);
}

#[test]
fn catalog_search_filters_by_account_and_reports_partial_indexes() {
    let sandbox = Sandbox::new("catalog-search-filter");
    seed_search_catalog(&sandbox);

    let filtered = sandbox.run(&["catalog", "search", "图片", "--account", "drive-b"]);
    assert_eq!(exit_code(&filtered), 0, "{}", combined(&filtered));
    let text = stdout(&filtered);
    assert_contains(
        &text,
        &[
            "账号: drive-b",
            "命中: 2 个 · 账号: 1 个",
            "微信图片_2026_b.jpg",
            "微信图片_2026_c.jpg",
        ],
    );
    assert!(
        !text.contains("微信图片_2026.jpg"),
        "the account filter must exclude other accounts:\n{text}"
    );

    // drive-b never finished a scan, so the index is both partial and stale.
    assert_contains(&text, &["警告:", "partial", "stale"]);

    let limited = sandbox.run(&["catalog", "search", "微信", "--limit", "1"]);
    assert_eq!(exit_code(&limited), 0, "{}", combined(&limited));
    assert_contains(&stdout(&limited), &["命中: 1 个", "truncated"]);
}

#[test]
fn catalog_search_rejects_bad_arguments() {
    let sandbox = Sandbox::new("catalog-search-args");
    let missing = sandbox.run(&["catalog", "search"]);
    assert_eq!(exit_code(&missing), 1);
    assert_contains(&stderr(&missing), &["参数不正确", "用法:"]);

    let bad_limit = sandbox.run(&["catalog", "search", "图片", "--limit", "0"]);
    assert_eq!(exit_code(&bad_limit), 1);
    assert_contains(&stderr(&bad_limit), &["--limit"]);

    let unknown = sandbox.run(&["catalog", "search", "图片", "--nope"]);
    assert_eq!(exit_code(&unknown), 1);
    assert_contains(&stderr(&unknown), &["未知选项"]);
}

#[test]
fn catalog_search_narrows_by_extension_size_and_age() {
    let sandbox = Sandbox::new("catalog-search-filters");
    seed_search_catalog(&sandbox);
    let database = sandbox.catalog_path();
    let before_bytes = fs::read(&database).expect("snapshot database");

    let all = sandbox.run(&["catalog", "search", "报告"]);
    assert_eq!(exit_code(&all), 0, "{}", combined(&all));
    assert_contains(
        &stdout(&all),
        &["命中: 3 个", "筛选: 无(全部结果)", "季度报告_2026.pdf"],
    );

    // Extension: case-insensitive and dot-free, and it excludes the siblings.
    let pdf = sandbox.run(&["catalog", "search", "报告", "--ext", ".PDF"]);
    assert_eq!(exit_code(&pdf), 0, "{}", combined(&pdf));
    let text = stdout(&pdf);
    assert_contains(
        &text,
        &["命中: 1 个", "季度报告_2026.pdf", "筛选: 扩展名 pdf"],
    );
    assert!(
        !text.contains("季度报告_截图.png") && !text.contains("季度报告_b.docx"),
        "the extension filter must exclude other kinds:\n{text}"
    );

    // Size floor: only the two large rows survive.
    let big = sandbox.run(&["catalog", "search", "报告", "--min-size", "10mb"]);
    assert_eq!(exit_code(&big), 0, "{}", combined(&big));
    let text = stdout(&big);
    assert_contains(
        &text,
        &[
            "命中: 2 个",
            "季度报告_2026.pdf",
            "季度报告_截图.png",
            "大小 ≥ 10.0 MB",
        ],
    );
    assert!(
        !text.contains("季度报告_b.docx"),
        "the size floor must drop the small row:\n{text}"
    );

    // Age: one row is two days old, one ten and one sixty.
    let week = sandbox.run(&["catalog", "search", "报告", "--days", "7"]);
    assert_eq!(exit_code(&week), 0, "{}", combined(&week));
    assert_contains(
        &stdout(&week),
        &["命中: 1 个", "季度报告_2026.pdf", "7 天内"],
    );

    // Filters combine and each appears on the single 筛选 line.
    let combined_filters = sandbox.run(&[
        "catalog",
        "search",
        "报告",
        "--ext",
        "pdf",
        "--min-size",
        "10mb",
        "--days",
        "30",
    ]);
    assert_eq!(
        exit_code(&combined_filters),
        0,
        "{}",
        combined(&combined_filters)
    );
    let text = stdout(&combined_filters);
    assert_contains(
        &text,
        &[
            "命中: 1 个",
            "季度报告_2026.pdf",
            "扩展名 pdf",
            "大小 ≥ 10.0 MB",
            "30 天内",
        ],
    );

    // Harmless: nothing is written, and a filter that matches nothing is 0 hits.
    let nothing = sandbox.run(&["catalog", "search", "报告", "--ext", "mkv"]);
    assert_eq!(exit_code(&nothing), 0, "{}", combined(&nothing));
    assert_contains(&stdout(&nothing), &["命中: 0 个"]);

    assert_eq!(
        fs::read(&database).expect("unchanged database"),
        before_bytes,
        "filtered search must not write the database"
    );
    assert!(
        sandbox.args().is_none(),
        "catalog search must not invoke rclone"
    );
    assert_no_secret_leak(&all);
}

#[test]
fn catalog_search_rejects_bad_filter_values() {
    let sandbox = Sandbox::new("catalog-search-bad-filters");

    for (args, hint) in [
        (
            vec!["catalog", "search", "图片", "--min-size", "ten"],
            "--min-size",
        ),
        (
            vec!["catalog", "search", "图片", "--min-size", "10xb"],
            "--min-size",
        ),
        (vec!["catalog", "search", "图片", "--days", "0"], "--days"),
        (
            vec!["catalog", "search", "图片", "--days", "soon"],
            "--days",
        ),
        (vec!["catalog", "search", "图片", "--ext", ","], "--ext"),
        (
            vec!["catalog", "search", "图片", "--account", "  "],
            "--account",
        ),
    ] {
        let output = sandbox.run(&args);
        assert_eq!(exit_code(&output), 1, "args: {args:?}");
        assert_contains(&stderr(&output), &[hint, "需要", "next:"]);
        // A rejected value must not have created or read an index.
        assert!(!sandbox.catalog_path().exists(), "args: {args:?}");
    }

    // A flag without its value is a usage error, not a silent default.
    let missing = sandbox.run(&["catalog", "search", "图片", "--ext"]);
    assert_eq!(exit_code(&missing), 1);
    assert_contains(&stderr(&missing), &["参数不正确", "用法:"]);
}

#[test]
fn catalog_status_reports_a_missing_index_without_creating_it() {
    let sandbox = Sandbox::new("catalog-missing");
    let output = sandbox.run(&["catalog", "status"]);
    assert_eq!(exit_code(&output), 0, "{}", combined(&output));
    assert_contains(
        &stdout(&output),
        &[
            "Olyvo 本地索引状态(只读",
            "不访问网络或 rclone",
            "数据库: 不存在(0 字节;尚未创建)",
            "全局索引: 未启用(默认关闭)",
            "账号: 0 个",
            "next:",
            "不会创建或迁移索引",
        ],
    );
    assert!(
        !sandbox.catalog_path().exists(),
        "status must not create the index"
    );
    assert_no_secret_leak(&output);
    assert!(
        sandbox.args().is_none(),
        "catalog status must not invoke rclone"
    );
}

#[test]
fn catalog_status_reports_mixed_states_without_names_or_writes() {
    let sandbox = Sandbox::new("catalog-mixed");
    seed_catalog(&sandbox);
    let database = sandbox.catalog_path();
    let before_bytes = fs::read(&database).expect("snapshot database");
    let before_files = data_dir_files(&sandbox.olyvo_data_dir());

    let output = sandbox.run(&["catalog", "status"]);
    assert_eq!(exit_code(&output), 0, "{}", combined(&output));
    let text = stdout(&output);
    assert_contains(
        &text,
        &[
            "数据库: 存在",
            "全局索引: 已启用",
            "账号: 4 个(已启用 3)",
            "扫描状态: 未扫描 1 · 扫描中 0 · 已完成 1 · 部分 1 · 已取消 0 · 错误 1",
            "已索引文件: 3 个 · 刷新队列目录: 3 个",
            "最近扫描开始:",
            "最近成功完成:",
            "陈旧: 是(2 个已索引账号",
            "部分索引: 是(2 个已索引账号",
            "不打印文件名、路径或查询内容",
        ],
    );
    assert!(
        !text.contains(CATALOG_REMOTE_SENTINEL),
        "remote names leaked:\n{text}"
    );
    assert!(
        !text.contains(CATALOG_NAME_SENTINEL),
        "indexed names leaked:\n{text}"
    );
    assert_eq!(
        fs::read(&database).expect("unchanged database"),
        before_bytes,
        "catalog status must not write the database"
    );
    assert_eq!(
        data_dir_files(&sandbox.olyvo_data_dir()),
        before_files,
        "catalog status must not create sidecars"
    );
    assert!(!sidecar(&database, "-wal").exists());
    assert!(!sidecar(&database, "-shm").exists());
    assert_no_secret_leak(&output);
    assert!(
        sandbox.args().is_none(),
        "catalog status must not invoke rclone"
    );
}

#[test]
fn catalog_status_explains_a_corrupt_index_without_repairing_it() {
    let sandbox = Sandbox::new("catalog-corrupt");
    fs::create_dir_all(sandbox.olyvo_data_dir()).unwrap();
    let database = sandbox.catalog_path();
    fs::write(&database, b"not a SQLite database PRIVATE-SENTINEL").unwrap();
    let before = fs::read(&database).unwrap();

    let output = sandbox.run(&["catalog", "status"]);
    assert_eq!(exit_code(&output), 1);
    assert_contains(
        &stdout(&output),
        &["无法读取", "可能已损坏", "next:", "未自动删除或重建索引"],
    );
    assert_eq!(fs::read(&database).unwrap(), before);
    assert!(!sidecar(&database, "-wal").exists());
    assert!(!sidecar(&database, "-shm").exists());
    assert_no_secret_leak(&output);
    assert!(
        sandbox.args().is_none(),
        "catalog status must not invoke rclone"
    );
}

#[test]
fn catalog_rejects_missing_or_unknown_subcommands() {
    let sandbox = Sandbox::new("catalog-usage");
    let output = sandbox.run(&["catalog"]);
    assert_eq!(exit_code(&output), 1);
    assert_contains(
        &stderr(&output),
        &["参数不正确", "olyvo-cli catalog status", "next:"],
    );

    // `catalog search` is a real subcommand now; a missing query is a usage
    // error, and only an unknown verb reaches the "unsupported" branch.
    let output = sandbox.run(&["catalog", "search"]);
    assert_eq!(exit_code(&output), 1);
    assert_contains(&stderr(&output), &["参数不正确", "catalog search", "next:"]);

    let output = sandbox.run(&["catalog", "purge"]);
    assert_eq!(exit_code(&output), 1);
    assert_contains(
        &stderr(&output),
        &["不支持的 catalog 子命令", "purge", "next:"],
    );

    let output = sandbox.run(&["catalog", "status", "extra"]);
    assert_eq!(exit_code(&output), 1);
    assert_contains(&stderr(&output), &["不接受额外参数", "next:"]);
    assert_no_secret_leak(&output);
    assert!(
        sandbox.args().is_none(),
        "catalog command must not invoke rclone"
    );
}

#[test]
fn catalog_status_requires_a_data_directory() {
    let sandbox = Sandbox::new("catalog-no-home");
    let output = sandbox
        .command()
        .env_remove("HOME")
        .env_remove("XDG_DATA_HOME")
        .env_remove("APPDATA")
        .args(["catalog", "status"])
        .output()
        .unwrap();
    assert_eq!(exit_code(&output), 1);
    assert_contains(&stdout(&output), &["无法定位本地数据目录", "HOME", "next:"]);
    assert_no_secret_leak(&output);
}
