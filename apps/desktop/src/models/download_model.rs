//! Pure rules for the read-only download/open flow.
//!
//! Every fact used here comes either from the user's indexed snapshot or, for
//! the final decision, from a fresh parent listing. A download never derives a
//! source from a cached row alone: [`download_from_live_entry`] refuses missing,
//! directory and changed-size entries before a copy process can be started.
//!
//! No type in this module logs account names, paths or rclone output.

use crate::models::search_model::{LiveEntry, find_live_entry};
use olyvo_catalog::SearchHit;
use olyvo_domain::{CloudEntry, CloudPath};
use std::{
    fmt, fs, io,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

/// User-visible download failure. Raw adapter errors are deliberately not a
/// variant: no stderr, path or token can reach the UI through this type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadFailure {
    UnsupportedAccount,
    Directory,
    Missing,
    KindChanged,
    SizeChanged,
    ListingFailed,
    TempDir,
    CopyFailed,
    Cancelled,
    OpenFailed,
}

impl DownloadFailure {
    pub fn message(self) -> &'static str {
        match self {
            Self::UnsupportedAccount => {
                "这个账号的名称不是合法的 rclone 远程名（索引可能已损坏），无法下载；请重新扫描该账号或清除索引。"
            }
            Self::Directory => "这是文件夹，不能直接下载并打开。请进入文件夹后选择单个文件。",
            Self::Missing => "重新读取云端文件夹后，没有找到这个文件；未开始下载。",
            Self::KindChanged => "这个文件在索引之后改变了类型（文件/文件夹）；未开始下载。",
            Self::SizeChanged => {
                "云端文件的大小与索引记录不一致，可能已经被替换；未开始下载。请重新搜索后重试。"
            }
            Self::ListingFailed => {
                "无法重新读取云端文件夹，未开始下载。请检查网络与账号授权后重试。"
            }
            Self::TempDir => {
                "无法创建私密临时目录，未开始下载。请检查系统临时目录权限与磁盘空间后重试。"
            }
            Self::CopyFailed => "下载没有完成。云端文件未被修改；请检查网络或账号授权后重试。",
            Self::Cancelled => {
                "已取消下载；复制进程已停止。未打开任何文件，已保留的临时文件不会自动删除。"
            }
            Self::OpenFailed => {
                "文件已下载到临时目录，但系统默认应用无法打开它。请从下方路径手动打开。"
            }
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::UnsupportedAccount
            | Self::Directory
            | Self::Missing
            | Self::KindChanged
            | Self::SizeChanged
            | Self::ListingFailed => "下载没有开始",
            Self::TempDir | Self::CopyFailed | Self::Cancelled => "下载未完成",
            Self::OpenFailed => "无法用默认应用打开",
        }
    }

    pub fn preserved(self) -> &'static str {
        match self {
            Self::OpenFailed => "已保留：下载的文件仍在临时目录；云端文件未被修改。",
            Self::Cancelled | Self::CopyFailed => {
                "已保留：云端文件未被修改；临时目录中的部分文件未被自动删除。"
            }
            _ => "已保留：没有写入任何云端或本地文件。",
        }
    }

    pub fn next_step(self) -> &'static str {
        match self {
            Self::Directory => "下一步：进入文件夹后选择一个文件。",
            Self::ListingFailed | Self::CopyFailed => "下一步：检查网络与账号授权后重新下载。",
            Self::Missing | Self::SizeChanged | Self::KindChanged => {
                "下一步：重新搜索并确认当前文件，再执行下载。"
            }
            Self::TempDir => "下一步：检查系统临时目录权限与磁盘空间后重试。",
            Self::Cancelled => "下一步：重新选择文件下载；需要时可手动删除旧临时目录。",
            Self::OpenFailed => "下一步：复制下方临时路径并在访达或应用中手动打开。",
            Self::UnsupportedAccount => "下一步：换一个受支持的账号，或在 rclone 中直接操作。",
        }
    }
}

impl fmt::Display for DownloadFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.message())
    }
}

/// Everything the worker needs, derived from the live listing. Cached size is
/// accepted only as a comparison fact; the copy source is the parent path and
/// the live name, never an index-supplied full path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadPlan {
    pub source: CloudPath,
    pub name: String,
    pub bytes: Option<u64>,
}

/// What the UI displays after a download. `path` is intentionally the real
/// local path: the mission requires an explicit, visible temporary location.
#[derive(Clone, PartialEq, Eq)]
pub struct DownloadResult {
    pub name: String,
    pub path: PathBuf,
    pub bytes: Option<u64>,
}

impl fmt::Debug for DownloadResult {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DownloadResult")
            .field("name_len", &self.name.chars().count())
            .field("has_path", &!self.path.as_os_str().is_empty())
            .field("bytes", &self.bytes)
            .finish_non_exhaustive()
    }
}

/// A plan for one indexed hit. Folders and rows whose cached size disagrees
/// with the live listing are refused before any process starts.
pub fn download_from_live_entry(
    hit: &SearchHit,
    entries: &[CloudEntry],
) -> Result<DownloadPlan, DownloadFailure> {
    if hit.is_dir {
        return Err(DownloadFailure::Directory);
    }
    let parent = hit_parent_path(hit)?;
    let live = match find_live_entry(entries, &hit.name, false) {
        LiveEntry::Found(entry) => entry,
        LiveEntry::Missing => return Err(DownloadFailure::Missing),
        LiveEntry::KindChanged => return Err(DownloadFailure::KindChanged),
    };
    if live.is_dir {
        return Err(DownloadFailure::KindChanged);
    }
    if let (Some(indexed), Some(current)) = (hit.size_bytes, live.bytes)
        && indexed != current
    {
        return Err(DownloadFailure::SizeChanged);
    }
    let source = parent
        .join(&live.name)
        .map_err(|_| DownloadFailure::UnsupportedAccount)?;
    Ok(DownloadPlan {
        source,
        // The worker owns the plan; the borrowed lookup keeps this the only
        // `String` clone on the path.
        name: live.name.clone(),
        bytes: live.bytes,
    })
}

/// "Download" on a Browse row already holds a live `CloudEntry`; it still gets
/// the same kind and local-name checks before reaching the worker.
pub fn download_from_selection(
    parent: &CloudPath,
    entry: &CloudEntry,
) -> Result<DownloadPlan, DownloadFailure> {
    if entry.is_dir {
        return Err(DownloadFailure::Directory);
    }
    let source = parent
        .join(&entry.name)
        .map_err(|_| DownloadFailure::UnsupportedAccount)?;
    Ok(DownloadPlan {
        source,
        name: entry.name.clone(),
        bytes: entry.bytes,
    })
}

/// Account-relative parent folder of a hit, as a `CloudPath`.
fn hit_parent_path(hit: &SearchHit) -> Result<CloudPath, DownloadFailure> {
    let mut path =
        CloudPath::root(&hit.account).map_err(|_| DownloadFailure::UnsupportedAccount)?;
    let parent = hit.path.rsplit_once('/').map_or("", |(parent, _)| parent);
    for segment in parent.split('/').filter(|segment| !segment.is_empty()) {
        path = path
            .join(segment)
            .map_err(|_| DownloadFailure::UnsupportedAccount)?;
    }
    Ok(path)
}

/// Keeps a remote basename safe as a local file name. Remote names may contain
/// characters macOS disallows (`/`), so those become `_`; no path segment or
/// control character from a remote can escape the run directory.
pub fn safe_local_name(name: &str) -> String {
    let trimmed = name.trim();
    let mut output: String = trimmed
        .chars()
        .map(|character| match character {
            '/' | '\\' | ':' | '\0' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .take(120)
        .collect();
    if output.is_empty() {
        output.push_str("download");
    }
    while output.ends_with(['.', ' ']) {
        output.pop();
    }
    if output.is_empty() {
        output.push_str("download");
    }
    output
}

/// A unique directory for one user action, created privately (`0700` on Unix).
/// The timestamp, process id and a process-local atomic counter make collisions
/// with other runs and app instances practically impossible; `fs::create_dir`
/// fails on a collision, so an existing path is an error rather than an overwrite.
pub fn create_run_dir(base: &Path) -> Result<PathBuf, DownloadFailure> {
    create_run_dir_at(base, SystemTime::now(), next_sequence())
}

fn create_run_dir_at(
    base: &Path,
    now: SystemTime,
    sequence: u64,
) -> Result<PathBuf, DownloadFailure> {
    let millis = now
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let candidate = base.join(format!(
        "olyvo-download-{millis}-{}-run-{sequence}",
        process_id()
    ));
    fs::create_dir(&candidate).map_err(|_| DownloadFailure::TempDir)?;
    restrict_private_dir(&candidate).map_err(|_| DownloadFailure::TempDir)?;
    Ok(candidate)
}

#[cfg(unix)]
fn restrict_private_dir(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = fs::metadata(path)?.permissions();
    permissions.set_mode(0o700);
    fs::set_permissions(path, permissions)
}

#[cfg(not(unix))]
fn restrict_private_dir(_path: &Path) -> io::Result<()> {
    Ok(())
}

fn process_id() -> u32 {
    std::process::id()
}

static RUN_SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Test-only constructor with an injectable clock/sequence; never used by the
/// app, so a generated path cannot be predicted from outside the process.
#[cfg(test)]
fn run_dir_name(now: SystemTime, sequence: u64) -> String {
    let millis = now
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    format!("olyvo-download-{millis}-{}-run-{sequence}", process_id())
}

fn next_sequence() -> u64 {
    RUN_SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
}

/// Local destination for one item. The run directory is new, and the worker
/// checks that this path is absent before spawning `copyto --ignore-existing`;
/// an unexpected collision is refused rather than overwritten.
pub fn destination_in(run_dir: &Path, name: &str) -> PathBuf {
    run_dir.join(safe_local_name(name))
}

/// One-line policy shown in the download panel. No automatic deletion is
/// performed beyond the bounded cleanup of *empty* run directories at quit;
/// downloaded files stay available until the user removes them.
pub const CLEANUP_NOTICE: &str = "下载保存在本次运行的私密临时目录；退出 Olyvo 时只自动清理空目录，文件不会被永久镜像或自动删除，可随时手动移除。";

#[cfg(test)]
mod tests {
    use super::{
        DownloadFailure, DownloadPlan, create_run_dir_at, destination_in, download_from_live_entry,
        download_from_selection, run_dir_name, safe_local_name,
    };
    use olyvo_catalog::{RankTier, SearchHit};
    use olyvo_domain::{CloudEntry, CloudPath};
    use std::time::{Duration, UNIX_EPOCH};

    fn hit(name: &str, is_dir: bool, size: Option<u64>) -> SearchHit {
        SearchHit {
            entry_id: 1,
            account_id: 1,
            account: "drive".to_owned(),
            path: format!("docs/{name}"),
            name: name.to_owned(),
            is_dir,
            size_bytes: size,
            modified_at: Some(100),
            indexed_at: 100,
            tier: RankTier::Prefix,
        }
    }

    fn entry(name: &str, is_dir: bool, bytes: Option<u64>) -> CloudEntry {
        CloudEntry {
            name: name.to_owned(),
            is_dir,
            bytes,
            mime_type: None,
            modified_at: None,
        }
    }

    #[test]
    fn a_live_entry_decides_existence_kind_and_size() {
        let indexed = hit("report.pdf", false, Some(10));
        assert_eq!(
            download_from_live_entry(&indexed, &[]).unwrap_err(),
            DownloadFailure::Missing
        );
        assert_eq!(
            download_from_live_entry(&indexed, &[entry("report.pdf", true, Some(10))]).unwrap_err(),
            DownloadFailure::KindChanged
        );
        assert_eq!(
            download_from_live_entry(&indexed, &[entry("report.pdf", false, Some(11))])
                .unwrap_err(),
            DownloadFailure::SizeChanged
        );
        assert_eq!(
            download_from_live_entry(&indexed, &[entry("report.pdf", false, Some(10))]).unwrap(),
            DownloadPlan {
                source: CloudPath::parse("drive:docs/report.pdf").unwrap(),
                name: "report.pdf".to_owned(),
                bytes: Some(10),
            }
        );
    }

    #[test]
    fn folder_rows_are_refused_before_a_listing_is_needed() {
        let folder = hit("docs", true, None);
        assert_eq!(
            download_from_live_entry(&folder, &[]).unwrap_err(),
            DownloadFailure::Directory
        );
        let selected = CloudPath::parse("drive:docs").unwrap();
        assert_eq!(
            download_from_selection(&selected, &entry("photos", true, None)).unwrap_err(),
            DownloadFailure::Directory
        );
    }

    #[test]
    fn imported_accounts_download_and_malformed_accounts_stay_actionable() {
        // Legal imported names (spaces/`+`/`@`/Unicode) are addressable now.
        let spaced = SearchHit {
            account: "my drive".to_owned(),
            ..hit("report.pdf", false, Some(1))
        };
        let plan =
            download_from_live_entry(&spaced, &[entry("report.pdf", false, Some(1))]).unwrap();
        assert_eq!(plan.source.to_string(), "my drive:docs/report.pdf");

        // A malformed indexed account key still fails with a typed, redacted
        // reason instead of a panic or an empty path.
        let malformed = SearchHit {
            account: "bad:name".to_owned(),
            ..hit("report.pdf", false, Some(1))
        };
        assert_eq!(
            download_from_live_entry(&malformed, &[entry("report.pdf", false, Some(1))])
                .unwrap_err(),
            DownloadFailure::UnsupportedAccount
        );
    }

    #[test]
    fn a_selection_uses_the_live_entry_name_and_size() {
        let parent = CloudPath::parse("drive:docs").unwrap();
        let plan = download_from_selection(&parent, &entry("report.pdf", false, Some(20))).unwrap();
        assert_eq!(plan.source.to_string(), "drive:docs/report.pdf");
        assert_eq!(plan.bytes, Some(20));
        let indexed = hit("report.pdf", false, Some(20));
        assert_eq!(
            download_from_live_entry(&indexed, &[entry("report.pdf", false, Some(20))]).unwrap(),
            plan
        );
    }

    #[test]
    fn remote_names_cannot_escape_the_run_directory() {
        assert_eq!(safe_local_name("../../secret.txt"), ".._.._secret.txt");
        assert_eq!(safe_local_name("a/b:c"), "a_b_c");
        assert!(destination_in(std::path::Path::new("/tmp/run"), "a/b").starts_with("/tmp/run"));
        assert_eq!(safe_local_name("  "), "download");
    }

    #[test]
    fn run_directories_are_unique_and_private() {
        let base = std::env::temp_dir().join(format!(
            "olyvo-download-model-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let now = UNIX_EPOCH + Duration::from_millis(1_700_000_000_000);
        let first = create_run_dir_at(&base, now, 7).unwrap();
        let second = create_run_dir_at(&base, now, 8).unwrap();
        assert_ne!(first, second);
        assert!(first.is_dir() && second.is_dir());
        assert!(first.to_string_lossy().contains(&run_dir_name(now, 7)));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&first).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700);
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn failures_are_actionable_without_stderr_or_paths() {
        for failure in [
            DownloadFailure::UnsupportedAccount,
            DownloadFailure::Directory,
            DownloadFailure::Missing,
            DownloadFailure::KindChanged,
            DownloadFailure::SizeChanged,
            DownloadFailure::ListingFailed,
            DownloadFailure::TempDir,
            DownloadFailure::CopyFailed,
            DownloadFailure::Cancelled,
            DownloadFailure::OpenFailed,
        ] {
            assert!(!failure.message().is_empty());
            assert!(!failure.title().is_empty());
            assert!(!failure.preserved().is_empty());
            assert!(failure.next_step().starts_with("下一步"));
            assert!(!failure.message().contains("stderr"));
            assert!(!failure.message().contains("secret"));
        }
    }
}
