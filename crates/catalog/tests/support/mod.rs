#![allow(dead_code)]

use olyvo_catalog::{
    CancelToken, Catalog, CatalogError, CatalogErrorKind, EntryFlow, ListedEntry, ListingSource,
    ProbeOutcome, ScanLimits, ScanRequest,
};
use std::{
    collections::{HashMap, HashSet},
    env, fs,
    path::{Path, PathBuf},
    process,
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::Duration,
};

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// Minimal temporary directory that needs no extra test dependency.
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new(label: &str) -> Self {
        let counter = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path =
            env::temp_dir().join(format!("olyvo-catalog-{label}-{}-{counter}", process::id()));
        fs::create_dir_all(&path).expect("create temp dir");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o700));
        }
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        #[cfg(unix)]
        make_directories_writable(&self.path);
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[cfg(unix)]
fn make_directories_writable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(metadata) = fs::symlink_metadata(path) {
        if metadata.is_dir() {
            for entry in fs::read_dir(path).into_iter().flatten().flatten() {
                make_directories_writable(&entry.path());
            }
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
        } else if metadata.file_type().is_file() {
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
        }
    }
}

#[derive(Default, Clone)]
struct FakeAccount {
    entries: Vec<ListedEntry>,
    generated: Option<usize>,
}

#[derive(Default)]
pub struct FakeSource {
    accounts: HashMap<String, FakeAccount>,
    scan_failures: HashMap<String, (usize, CatalogErrorKind)>,
    failed_directories: HashSet<(String, String)>,
    probe_failures: HashSet<String>,
    missing_accounts: HashSet<String>,
    pub scan_calls: usize,
    pub list_calls: usize,
    pub probe_calls: usize,
    pub listed: Vec<(String, String)>,
    pub per_entry_delay: Option<Duration>,
    pub panic_after: Option<usize>,
}

impl FakeSource {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_account(&mut self, account: &str) {
        self.accounts
            .insert(account.to_owned(), FakeAccount::default());
    }

    pub fn set_files(&mut self, account: &str, files: &[&str]) {
        let entries = files
            .iter()
            .map(|path| ListedEntry::file(*path, Some(1), Some(1_700_000_000)))
            .collect();
        self.accounts.insert(
            account.to_owned(),
            FakeAccount {
                entries,
                generated: None,
            },
        );
    }

    pub fn set_entries(&mut self, account: &str, entries: Vec<ListedEntry>) {
        self.accounts.insert(
            account.to_owned(),
            FakeAccount {
                entries,
                generated: None,
            },
        );
    }

    /// Lazily generates `count` unique entries without allocating the tree.
    pub fn generate(&mut self, account: &str, count: usize) {
        self.accounts.insert(
            account.to_owned(),
            FakeAccount {
                entries: Vec::new(),
                generated: Some(count),
            },
        );
    }

    pub fn fail_scan(&mut self, account: &str, after: usize, kind: CatalogErrorKind) {
        self.scan_failures.insert(account.to_owned(), (after, kind));
    }

    pub fn fail_directory(&mut self, account: &str, directory: &str) {
        self.failed_directories
            .insert((account.to_owned(), directory.to_owned()));
    }

    pub fn fail_probe(&mut self, account: &str) {
        self.probe_failures.insert(account.to_owned());
    }

    pub fn mark_missing(&mut self, account: &str) {
        self.missing_accounts.insert(account.to_owned());
    }

    fn entries_for_scan(&self, account: &str) -> Vec<ListedEntry> {
        self.accounts
            .get(account)
            .map(|entry| entry.entries.clone())
            .unwrap_or_default()
    }
}

fn generated_entry(index: usize) -> ListedEntry {
    const STEMS: [&str; 12] = [
        "会议纪要",
        "年度报告",
        "预算方案",
        "财务报表",
        "扫描件",
        "简历",
        "项目计划",
        "会议记录",
        "旅行照片",
        "合同草案",
        "invoice",
        "notes",
    ];
    const QUALIFIERS: [&str; 5] = ["", "_final", "_v2", "-2024", "_backup"];
    const KINDS: [&str; 6] = ["pdf", "docx", "xlsx", "png", "txt", "pptx"];
    let stem = STEMS[index % STEMS.len()];
    let qualifier = QUALIFIERS[(index / STEMS.len()) % QUALIFIERS.len()];
    let kind = KINDS[(index / (STEMS.len() * QUALIFIERS.len())) % KINDS.len()];
    ListedEntry::file(
        format!(
            "dir{:02}/{stem}_file{index:06}{qualifier}.{kind}",
            index % 100
        ),
        Some((index % 9_000) as u64),
        Some(1_700_000_000 + (index % 100_000) as i64),
    )
}

impl ListingSource for FakeSource {
    fn probe_account(&mut self, account: &str) -> Result<ProbeOutcome, CatalogError> {
        self.probe_calls += 1;
        if self.probe_failures.contains(account) {
            return Err(CatalogError::new(CatalogErrorKind::Network));
        }
        if self.missing_accounts.contains(account) {
            return Ok(ProbeOutcome::Missing);
        }
        if self.accounts.contains_key(account) || self.missing_accounts.contains(account) {
            return Ok(ProbeOutcome::Present);
        }
        Err(CatalogError::new(CatalogErrorKind::NotFound))
    }

    fn list_directory(
        &mut self,
        account: &str,
        directory: &str,
    ) -> Result<Vec<ListedEntry>, CatalogError> {
        self.list_calls += 1;
        self.listed.push((account.to_owned(), directory.to_owned()));
        if self
            .failed_directories
            .contains(&(account.to_owned(), directory.to_owned()))
        {
            return Err(CatalogError::new(CatalogErrorKind::Network));
        }
        let Some(fake) = self.accounts.get(account) else {
            return Err(CatalogError::new(CatalogErrorKind::NotFound));
        };
        if fake.generated.is_some() {
            return Ok(Vec::new());
        }
        Ok(fake
            .entries
            .iter()
            .filter(|entry| direct_child(&entry.path, directory).is_some())
            .cloned()
            .collect())
    }

    fn scan_recursive(
        &mut self,
        request: &ScanRequest<'_>,
        visit: &mut dyn FnMut(ListedEntry) -> EntryFlow,
    ) -> Result<(), CatalogError> {
        self.scan_calls += 1;
        let failure = self.scan_failures.get(request.account).copied();
        let fake = self.accounts.get(request.account).cloned();
        let Some(fake) = fake else {
            return Err(CatalogError::new(CatalogErrorKind::NotFound));
        };

        let mut index = 0_usize;
        loop {
            if request.cancel.is_cancelled() {
                break;
            }
            if let Some((after, kind)) = failure
                && index >= after
            {
                return Err(CatalogError::new(kind));
            }
            if self.panic_after == Some(index) {
                panic!("fake source crash");
            }
            let entry = match fake.generated {
                Some(count) => {
                    if index >= count {
                        break;
                    }
                    generated_entry(index)
                }
                None => match fake.entries.get(index) {
                    Some(entry) => entry.clone(),
                    None => break,
                },
            };
            index += 1;
            if let Some(delay) = self.per_entry_delay {
                thread::sleep(delay);
            }
            if visit(entry) == EntryFlow::Stop {
                break;
            }
        }
        Ok(())
    }
}

fn direct_child<'a>(path: &'a str, directory: &str) -> Option<&'a str> {
    if directory.is_empty() {
        (!path.contains('/')).then_some(path)
    } else {
        let remainder = path.strip_prefix(directory)?.strip_prefix('/')?;
        (!remainder.is_empty() && !remainder.contains('/')).then_some(remainder)
    }
}

pub fn enable_account(catalog: &mut Catalog, account: &str) {
    catalog
        .set_indexing_enabled(true)
        .expect("enable global index");
    catalog.register_account(account).expect("register account");
    catalog
        .set_account_enabled(account, true)
        .expect("enable account");
}

pub fn scan(
    catalog: &mut Catalog,
    source: &mut FakeSource,
    account: &str,
    limits: ScanLimits,
) -> olyvo_catalog::ScanReport {
    let cancel = CancelToken::new();
    catalog
        .scan_account(account, source, limits, &cancel)
        .expect("scan succeeds")
}

pub fn scan_default(
    catalog: &mut Catalog,
    source: &mut FakeSource,
    account: &str,
) -> olyvo_catalog::ScanReport {
    scan(catalog, source, account, ScanLimits::default())
}

pub fn index_files(dir: &TempDir, account: &str, files: &[&str]) -> (Catalog, FakeSource) {
    let mut catalog = Catalog::open(dir.path()).expect("open catalog");
    enable_account(&mut catalog, account);
    let mut source = FakeSource::new();
    source.set_files(account, files);
    let report = scan_default(&mut catalog, &mut source, account);
    assert_eq!(report.status, olyvo_catalog::ScanStatus::Complete);
    (catalog, source)
}
