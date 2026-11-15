//! Durable local transfer journal.
//!
//! Copy jobs are journaled as line-delimited JSON events under the per-user
//! application directory: a `Started` event is flushed to disk *before* the
//! first remote write and a `Finished` event when the job reaches a terminal
//! state. A restarted app can therefore tell the user which runs were
//! interrupted and re-attempt them safely.
//!
//! This crate does no network or rclone access and never stores file contents,
//! credentials or provider output. It has no GPUI dependency.

use olyvo_domain::{CopyRecord, JournalEvent, fold_journal};
use std::{
    ffi::OsString,
    fs::{self, OpenOptions},
    io::{self, Write as _},
    path::{Path, PathBuf},
};

/// Journal file name inside the Olyvo data directory.
pub const JOURNAL_FILE_NAME: &str = "transfers.jsonl";

/// Per-user Olyvo data directory, or `None` when the platform provides no home.
///
/// macOS: `~/Library/Application Support/Olyvo`; Linux/BSD:
/// `$XDG_DATA_HOME/olyvo` (falling back to `~/.local/share/olyvo`);
/// Windows: `%APPDATA%\Olyvo`.
pub fn default_data_dir() -> Option<PathBuf> {
    data_dir_from(
        std::env::var_os("HOME"),
        std::env::var_os("XDG_DATA_HOME"),
        std::env::var_os("APPDATA"),
        cfg!(target_os = "macos"),
        cfg!(windows),
    )
}

/// Pure platform path logic, separated from environment lookup for testing.
fn data_dir_from(
    home: Option<OsString>,
    xdg_data_home: Option<OsString>,
    appdata: Option<OsString>,
    is_macos: bool,
    is_windows: bool,
) -> Option<PathBuf> {
    if is_macos {
        let home = PathBuf::from(home?);
        return Some(
            home.join("Library")
                .join("Application Support")
                .join("Olyvo"),
        );
    }
    if is_windows {
        let appdata = PathBuf::from(appdata?);
        return Some(appdata.join("Olyvo"));
    }
    if let Some(xdg) = xdg_data_home.filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(xdg).join("olyvo"));
    }
    let home = PathBuf::from(home?);
    Some(home.join(".local").join("share").join("olyvo"))
}

/// One journal event that could not be read back, kept only as a count so the
/// UI can say "N 条记录无法读取" without printing untrusted content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct JournalLoadStats {
    pub events: usize,
    pub skipped_lines: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedJournal {
    pub events: Vec<JournalEvent>,
    pub stats: JournalLoadStats,
}

impl LoadedJournal {
    /// Folds the events into one record per copy run, in journal order.
    pub fn records(&self) -> Vec<CopyRecord> {
        fold_journal(self.events.iter().cloned())
    }

    /// Events that parsed as JSON but did not fold into a trustworthy record
    /// (unknown run ids, inconsistent item lists, invalid paths). Reported so a
    /// partially usable journal is never presented as complete.
    pub fn ignored_events(&self) -> usize {
        let consumed: usize = self
            .records()
            .iter()
            .map(|record| 1 + usize::from(record.finished_at.is_some()))
            .sum();
        self.stats.events.saturating_sub(consumed)
    }
}

/// Append-only journal file. Every append is flushed and synced so a crash
/// cannot hide a run that already touched the remote.
#[derive(Debug, Clone)]
pub struct TransferJournal {
    path: PathBuf,
}

impl TransferJournal {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Journal in the default per-user data directory, if one exists.
    pub fn open_default() -> Option<Self> {
        Some(Self::new(default_data_dir()?.join(JOURNAL_FILE_NAME)))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Appends one event and makes it durable before returning.
    pub fn append(&self, event: &JournalEvent) -> io::Result<()> {
        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let line = serde_json::to_string(event)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        debug_assert!(!line.contains('\n'), "journal events are single lines");
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        writeln!(file, "{line}")?;
        file.flush()?;
        // Durable before the caller proceeds with a remote write.
        file.sync_data()
    }

    /// Reads every event. Malformed lines are counted and skipped: a partially
    /// written tail must not make the whole journal unreadable.
    pub fn load(&self) -> io::Result<LoadedJournal> {
        let raw = match fs::read_to_string(&self.path) {
            Ok(raw) => raw,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(LoadedJournal {
                    events: Vec::new(),
                    stats: JournalLoadStats::default(),
                });
            }
            Err(error) => return Err(error),
        };
        let mut events = Vec::new();
        let mut skipped_lines = 0;
        for line in raw.lines() {
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str::<JournalEvent>(line) {
                Ok(event) => events.push(event),
                Err(_) => skipped_lines += 1,
            }
        }
        Ok(LoadedJournal {
            stats: JournalLoadStats {
                events: events.len(),
                skipped_lines,
            },
            events,
        })
    }

    /// Convenience: load and fold in one step.
    pub fn records(&self) -> io::Result<(Vec<CopyRecord>, JournalLoadStats)> {
        let loaded = self.load()?;
        Ok((loaded.records(), loaded.stats))
    }
}

/// How long ago an event happened, in Chinese, without a timezone dependency.
///
/// The journal stores Unix seconds (timezone-free); the UI renders elapsed time
/// so a record never displays a misleading wall-clock hour.
pub fn elapsed_label(at: u64, now: u64) -> String {
    let elapsed = now.saturating_sub(at);
    match elapsed {
        0..=59 => "刚刚".to_owned(),
        60..=3599 => format!("{} 分钟前", elapsed / 60),
        3600..=86_399 => format!("{} 小时前", elapsed / 3600),
        86_400..=2_591_999 => format!("{} 天前", elapsed / 86_400),
        _ => "超过 30 天".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use olyvo_domain::{CloudPath, CopyItemStatus, TransferState};
    use std::sync::atomic::{AtomicU32, Ordering};

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "olyvo-journal-{}-{name}-{unique}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn started(id: &str, at: u64) -> JournalEvent {
        JournalEvent::started(
            id,
            at,
            &CloudPath::parse("drive:Projects").unwrap(),
            &CloudPath::parse("backup:Projects").unwrap(),
            &[("a.txt".to_owned(), false)],
        )
    }

    fn finished(id: &str, at: u64, state: TransferState, status: CopyItemStatus) -> JournalEvent {
        JournalEvent::finished(
            id,
            at,
            state,
            &[olyvo_domain::CopyJobItem {
                name: "a.txt".to_owned(),
                is_dir: false,
                status,
            }],
            Vec::new(),
        )
    }

    #[test]
    fn missing_journal_is_empty_not_an_error() {
        let dir = temp_dir("missing");
        let journal = TransferJournal::new(dir.join(JOURNAL_FILE_NAME));
        let loaded = journal.load().unwrap();
        assert!(loaded.events.is_empty());
        assert_eq!(loaded.stats, JournalLoadStats::default());
        assert!(!journal.path().exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn appends_persist_in_order_and_fold_into_records() {
        let dir = temp_dir("append");
        let journal = TransferJournal::new(dir.join("nested").join(JOURNAL_FILE_NAME));
        journal.append(&started("run-1", 100)).unwrap();
        journal
            .append(&finished(
                "run-1",
                140,
                TransferState::Completed,
                CopyItemStatus::Copied,
            ))
            .unwrap();
        journal.append(&started("run-2", 200)).unwrap();

        // Appending creates the parent directory on demand.
        assert!(journal.path().exists());
        let loaded = journal.load().unwrap();
        assert_eq!(loaded.stats.events, 3);
        assert_eq!(loaded.stats.skipped_lines, 0);

        let records = loaded.records();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].id, "run-1");
        assert_eq!(records[0].finished_at, Some(140));
        assert_eq!(records[1].id, "run-2");
        assert!(
            records[1].is_interrupted(),
            "unfinished run must stay visible"
        );
        assert!(records[1].is_resumable());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn malformed_lines_are_skipped_and_counted() {
        let dir = temp_dir("malformed");
        let path = dir.join(JOURNAL_FILE_NAME);
        fs::write(
            &path,
            format!(
                "{{\"event\":\"moved\"}}\nnot json at all\n\n{}\n{{\"event\":\"started\"",
                serde_json::to_string(&started("run-1", 100)).unwrap()
            ),
        )
        .unwrap();

        let journal = TransferJournal::new(&path);
        let loaded = journal.load().unwrap();
        assert_eq!(loaded.stats.events, 1);
        // The three broken lines are counted, the truncated tail included.
        assert_eq!(loaded.stats.skipped_lines, 3);
        let records = loaded.records();
        assert_eq!(records.len(), 1);
        assert!(records[0].is_interrupted());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_and_blank_files_load_as_empty() {
        let dir = temp_dir("blank");
        let path = dir.join(JOURNAL_FILE_NAME);
        fs::write(&path, "").unwrap();
        let journal = TransferJournal::new(&path);
        assert!(journal.load().unwrap().events.is_empty());

        fs::write(&path, "\n\n   \n").unwrap();
        let loaded = journal.load().unwrap();
        assert!(loaded.events.is_empty());
        assert_eq!(loaded.stats.skipped_lines, 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn journal_events_never_contain_newlines() {
        let dir = temp_dir("single-line");
        let journal = TransferJournal::new(dir.join(JOURNAL_FILE_NAME));
        journal.append(&started("run-1", 100)).unwrap();
        let raw = fs::read_to_string(journal.path()).unwrap();
        assert_eq!(raw.lines().count(), 1);
        assert!(raw.ends_with('\n'));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn data_dir_uses_platform_conventions() {
        let home = Some(OsString::from("/Users/example"));
        assert_eq!(
            data_dir_from(home.clone(), None, None, true, false).unwrap(),
            PathBuf::from("/Users/example/Library/Application Support/Olyvo")
        );

        assert_eq!(
            data_dir_from(
                home.clone(),
                Some(OsString::from("/data/xdg")),
                None,
                false,
                false
            )
            .unwrap(),
            PathBuf::from("/data/xdg/olyvo")
        );
        // An empty XDG_DATA_HOME falls back to the home directory.
        assert_eq!(
            data_dir_from(home.clone(), Some(OsString::from("")), None, false, false).unwrap(),
            PathBuf::from("/Users/example/.local/share/olyvo")
        );
        assert_eq!(
            data_dir_from(
                home,
                None,
                Some(OsString::from("C:\\Users\\example\\AppData\\Roaming")),
                false,
                true
            )
            .unwrap(),
            PathBuf::from("C:\\Users\\example\\AppData\\Roaming").join("Olyvo")
        );
        // No home directory means no journal location rather than a guess.
        assert_eq!(data_dir_from(None, None, None, true, false), None);
        assert_eq!(data_dir_from(None, None, None, false, false), None);
        assert_eq!(data_dir_from(None, None, None, false, true), None);
    }

    #[test]
    fn default_journal_path_ends_with_the_journal_name() {
        let Some(dir) = default_data_dir() else {
            return;
        };
        let journal = TransferJournal::open_default().unwrap();
        assert_eq!(journal.path(), dir.join(JOURNAL_FILE_NAME));
    }

    #[test]
    fn ignored_events_are_reported_separately_from_broken_lines() {
        let dir = temp_dir("ignored");
        let path = dir.join(JOURNAL_FILE_NAME);
        let mut lines = vec![serde_json::to_string(&started("run-1", 100)).unwrap()];
        // Valid JSON, but nothing it describes can be trusted.
        lines.push(
            serde_json::json!({
                "event": "finished",
                "id": "ghost",
                "at": 101,
                "state": "completed",
                "items": [],
            })
            .to_string(),
        );
        lines.push(
            serde_json::json!({
                "event": "started",
                "id": "run-bad",
                "at": 102,
                "source": "/etc/passwd",
                "destination": "backup:Projects",
                "items": [{"name": "passwd", "is_dir": false}],
            })
            .to_string(),
        );
        lines.push("not json".to_owned());
        fs::write(&path, lines.join("\n") + "\n").unwrap();

        let loaded = TransferJournal::new(&path).load().unwrap();
        assert_eq!(loaded.stats.events, 3);
        assert_eq!(loaded.stats.skipped_lines, 1);
        assert_eq!(loaded.records().len(), 1);
        assert_eq!(loaded.ignored_events(), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn elapsed_labels_are_monotonic_and_tolerate_future_events() {
        let now = 1_700_000_000;
        assert_eq!(elapsed_label(now, now), "刚刚");
        assert_eq!(elapsed_label(now - 59, now), "刚刚");
        assert_eq!(elapsed_label(now - 60, now), "1 分钟前");
        assert_eq!(elapsed_label(now - 3_599, now), "59 分钟前");
        assert_eq!(elapsed_label(now - 3_600, now), "1 小时前");
        assert_eq!(elapsed_label(now - 86_400, now), "1 天前");
        assert_eq!(elapsed_label(now - 30 * 86_400, now), "超过 30 天");
        // A clock that moved backwards must not panic or claim a negative age.
        assert_eq!(elapsed_label(now + 5_000, now), "刚刚");
    }
}
