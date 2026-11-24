//! Read-only storage insights over the local filename index (V3-5B).
//!
//! Three questions Home answers from the index alone, with zero network
//! requests and zero remote listings:
//!
//! - [`CatalogReader::type_breakdown`] — how the indexed bytes and rows split
//!   across [`FileKind`] (image / video / audio / document / archive / code /
//!   other);
//! - [`CatalogReader::largest_files`] — the biggest indexed files;
//! - [`CatalogReader::duplicate_candidates`] — rows that share a normalized
//!   name **and** a size.
//!
//! Every query is a pure read on an already-open read-only connection: no row
//! is inserted, changed or removed, no scan is started, no generation advances
//! and no database is created or migrated. [`Catalog::read_insights`] answers a
//! missing database or a disabled opt-in with [`StorageInsights::empty`]
//! instead of an error, because "nobody opted in yet" is a normal Home state.
//!
//! The duplicate list is for human inspection only. There is no dedupe, merge
//! or removal entry point in this module — not even one behind a flag — so the
//! v1 promise that Olyvo never removes remote data on its own is a property of
//! the code, not of the caller's discipline.
//!
//! Two SQL expressions keep the aggregation bounded and honest. Both derive a
//! substring with `rtrim(path, replace(path, separator, ''))`: the trim set is
//! every character of the path *except* the separator, so the scan stops on the
//! last separator.
//!
//! - the extension is what follows the last `.` (a name without a dot yields
//!   `''` and lands in [`FileKind::Other`]);
//! - the basename is what follows the last `/` (the whole path when it has no
//!   separator).
//!
//! SQLite groups by those expressions, so the index is never pulled into Rust
//! memory: only the distinct extensions (hundreds at most) and the bounded
//! result rows cross the boundary.
//!
//! There is no index on `size_bytes` and this read path deliberately does not
//! add one (that needs a schema migration). The two order-by queries therefore
//! sort a bounded top-k; if Home startup becomes a problem on a multi-million
//! row index, a covering index belongs in its own migration task.

use crate::{Catalog, CatalogError, CatalogErrorKind, CatalogReader, grams::basename};
use rusqlite::{Connection, params};
use std::{fmt, path::Path};

/// Rows [`CatalogReader::largest_files`] returns by default.
pub const DEFAULT_LARGEST_FILES: usize = 20;
/// Hard ceiling for [`CatalogReader::largest_files`].
pub const MAX_LARGEST_FILES: usize = 200;
/// Duplicate groups [`CatalogReader::duplicate_candidates`] returns by default.
pub const DEFAULT_DUPLICATE_GROUPS: usize = 20;
/// Hard ceiling for [`CatalogReader::duplicate_candidates`].
pub const MAX_DUPLICATE_GROUPS: usize = 200;
/// Copies reported per duplicate group; a group larger than this keeps its own
/// `truncated` flag so the count is never understated silently.
pub const MAX_DUPLICATE_COPIES: usize = 20;

/// How one indexed file's kind is bucketed for the size breakdown.
///
/// The buckets are stable tokens, not localized labels: the view owns the
/// wording and [`FileKind::token`] is what appears in a diagnostic line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FileKind {
    Image,
    Video,
    Audio,
    Document,
    Archive,
    Code,
    Other,
}

impl FileKind {
    /// Every kind, in the order the UI renders them.
    pub const ALL: [Self; 7] = [
        Self::Image,
        Self::Video,
        Self::Audio,
        Self::Document,
        Self::Archive,
        Self::Code,
        Self::Other,
    ];

    /// Stable identifier; never a filename and never a localized label.
    pub const fn token(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Video => "video",
            Self::Audio => "audio",
            Self::Document => "document",
            Self::Archive => "archive",
            Self::Code => "code",
            Self::Other => "other",
        }
    }

    /// Position inside [`FileKind::ALL`], so a lookup can fill one flat table.
    pub const fn index(self) -> usize {
        match self {
            Self::Image => 0,
            Self::Video => 1,
            Self::Audio => 2,
            Self::Document => 3,
            Self::Archive => 4,
            Self::Code => 5,
            Self::Other => 6,
        }
    }

    /// Kind of one extension, with or without the leading dot and in any case.
    ///
    /// An unknown extension, an empty one, or one that still carries a path
    /// separator (`.tar.gz` read from a path that had a dot in a folder name)
    /// is [`FileKind::Other`]: an unrecognized suffix is never rounded up into a
    /// kind the index cannot prove.
    pub fn from_extension(extension: &str) -> Self {
        let extension = extension
            .trim_start_matches('.')
            .trim_matches(|character: char| character.is_whitespace());
        if extension.is_empty() {
            return Self::Other;
        }
        EXTENSION_KINDS
            .iter()
            .find(|(known, _)| known.eq_ignore_ascii_case(extension))
            .map_or(Self::Other, |(_, kind)| *kind)
    }

    /// Kind of a file name. Only what follows the last dot counts, so a name
    /// without a dot (or with a trailing dot) is [`FileKind::Other`].
    pub fn from_name(name: &str) -> Self {
        name.rsplit_once('.').map_or(Self::Other, |(_, extension)| {
            Self::from_extension(extension)
        })
    }
}

/// The one extension → kind table in the crate, lowercase ASCII and without a
/// leading dot. [`FileKind::from_extension`] folds case, so `JPG`, `Jpg` and
/// `jpg` answer the same.
///
/// Deliberate collisions, so the table stays unambiguous: `ts` is TypeScript
/// (a source file in a synced drive) rather than MPEG transport stream, and
/// `key` is a keynote document rather than a key pair.
const EXTENSION_KINDS: &[(&str, FileKind)] = &[
    // Image
    ("arw", FileKind::Image),
    ("avif", FileKind::Image),
    ("bmp", FileKind::Image),
    ("cr2", FileKind::Image),
    ("dng", FileKind::Image),
    ("gif", FileKind::Image),
    ("heic", FileKind::Image),
    ("heif", FileKind::Image),
    ("ico", FileKind::Image),
    ("jpeg", FileKind::Image),
    ("jpg", FileKind::Image),
    ("nef", FileKind::Image),
    ("png", FileKind::Image),
    ("psd", FileKind::Image),
    ("raw", FileKind::Image),
    ("svg", FileKind::Image),
    ("tif", FileKind::Image),
    ("tiff", FileKind::Image),
    ("webp", FileKind::Image),
    // Video
    ("3gp", FileKind::Video),
    ("avi", FileKind::Video),
    ("flv", FileKind::Video),
    ("m4v", FileKind::Video),
    ("mkv", FileKind::Video),
    ("mov", FileKind::Video),
    ("mp4", FileKind::Video),
    ("mpeg", FileKind::Video),
    ("mpg", FileKind::Video),
    ("mts", FileKind::Video),
    ("webm", FileKind::Video),
    ("wmv", FileKind::Video),
    // Audio
    ("aac", FileKind::Audio),
    ("aif", FileKind::Audio),
    ("aiff", FileKind::Audio),
    ("alac", FileKind::Audio),
    ("flac", FileKind::Audio),
    ("m4a", FileKind::Audio),
    ("mp3", FileKind::Audio),
    ("ogg", FileKind::Audio),
    ("opus", FileKind::Audio),
    ("wav", FileKind::Audio),
    ("wma", FileKind::Audio),
    // Document
    ("csv", FileKind::Document),
    ("doc", FileKind::Document),
    ("docx", FileKind::Document),
    ("epub", FileKind::Document),
    ("key", FileKind::Document),
    ("log", FileKind::Document),
    ("md", FileKind::Document),
    ("numbers", FileKind::Document),
    ("odp", FileKind::Document),
    ("ods", FileKind::Document),
    ("odt", FileKind::Document),
    ("pages", FileKind::Document),
    ("pdf", FileKind::Document),
    ("ppt", FileKind::Document),
    ("pptx", FileKind::Document),
    ("rtf", FileKind::Document),
    ("tex", FileKind::Document),
    ("tsv", FileKind::Document),
    ("txt", FileKind::Document),
    ("xls", FileKind::Document),
    ("xlsx", FileKind::Document),
    // Archive
    ("7z", FileKind::Archive),
    ("bz2", FileKind::Archive),
    ("cab", FileKind::Archive),
    ("dmg", FileKind::Archive),
    ("gz", FileKind::Archive),
    ("iso", FileKind::Archive),
    ("rar", FileKind::Archive),
    ("tar", FileKind::Archive),
    ("tgz", FileKind::Archive),
    ("xz", FileKind::Archive),
    ("zip", FileKind::Archive),
    ("zst", FileKind::Archive),
    // Code
    ("bash", FileKind::Code),
    ("c", FileKind::Code),
    ("cc", FileKind::Code),
    ("cpp", FileKind::Code),
    ("cs", FileKind::Code),
    ("css", FileKind::Code),
    ("go", FileKind::Code),
    ("gradle", FileKind::Code),
    ("h", FileKind::Code),
    ("hpp", FileKind::Code),
    ("htm", FileKind::Code),
    ("html", FileKind::Code),
    ("ipynb", FileKind::Code),
    ("java", FileKind::Code),
    ("js", FileKind::Code),
    ("json", FileKind::Code),
    ("jsx", FileKind::Code),
    ("kt", FileKind::Code),
    ("less", FileKind::Code),
    ("lua", FileKind::Code),
    ("m", FileKind::Code),
    ("mm", FileKind::Code),
    ("php", FileKind::Code),
    ("pl", FileKind::Code),
    ("ps1", FileKind::Code),
    ("py", FileKind::Code),
    ("rb", FileKind::Code),
    ("rs", FileKind::Code),
    ("scala", FileKind::Code),
    ("scss", FileKind::Code),
    ("sh", FileKind::Code),
    ("sql", FileKind::Code),
    ("svelte", FileKind::Code),
    ("swift", FileKind::Code),
    ("toml", FileKind::Code),
    ("ts", FileKind::Code),
    ("tsx", FileKind::Code),
    ("vue", FileKind::Code),
    ("xml", FileKind::Code),
    ("yaml", FileKind::Code),
    ("yml", FileKind::Code),
    ("zsh", FileKind::Code),
];

/// Bytes and rows of one kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KindTotals {
    pub kind: FileKind,
    /// Rows of this kind. Directories are never counted: the MVP indexes files.
    pub files: u64,
    /// Sum of `size_bytes` over those rows; a row the provider reported no size
    /// for contributes `0` bytes but still counts as a file.
    pub bytes: u64,
}

/// The size breakdown across [`FileKind`], with the index honesty flags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeBreakdown {
    /// One entry per [`FileKind::ALL`], in that order and including kinds with
    /// no rows, so a caller can render a stable legend without guessing.
    pub kinds: Vec<KindTotals>,
    pub total_files: u64,
    pub total_bytes: u64,
    /// Some indexed account is running/partial/cancelled/error.
    pub partial: bool,
    /// An account with rows has never completed a scan, or is older than
    /// [`crate::STALE_ACCOUNT_AGE_SECS`].
    pub stale: bool,
}

impl TypeBreakdown {
    /// A breakdown with every kind at zero.
    pub fn empty() -> Self {
        Self {
            kinds: FileKind::ALL
                .iter()
                .map(|&kind| KindTotals {
                    kind,
                    files: 0,
                    bytes: 0,
                })
                .collect(),
            total_files: 0,
            total_bytes: 0,
            partial: false,
            stale: false,
        }
    }

    /// Totals for one kind; a missing kind reads as zero rather than panicking.
    pub fn totals(&self, kind: FileKind) -> KindTotals {
        self.kinds
            .iter()
            .copied()
            .find(|totals| totals.kind == kind)
            .unwrap_or(KindTotals {
                kind,
                files: 0,
                bytes: 0,
            })
    }
}

/// One of the biggest indexed files.
///
/// `account`, `path` and `name` are sensitive; the manual `Debug` implementation
/// prints lengths only, so a diagnostic line can never leak a filename.
#[derive(Clone, PartialEq, Eq)]
pub struct LargestFile {
    /// rclone remote name the row belongs to.
    pub account: String,
    /// Remote-relative path with `/` separators.
    pub path: String,
    /// Basename of `path`, the display name.
    pub name: String,
    /// Size the provider reported. Rows with an unknown size are not rankable
    /// and never appear here.
    pub size_bytes: u64,
    /// Provider modification time in Unix seconds, when reported.
    pub modified_at: Option<i64>,
}

impl fmt::Debug for LargestFile {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LargestFile")
            .field("account_len", &self.account.chars().count())
            .field("path_len", &self.path.chars().count())
            .field("name_len", &self.name.chars().count())
            .field("size_bytes", &self.size_bytes)
            .field("modified_at", &self.modified_at)
            .finish()
    }
}

/// The bounded biggest-files answer plus the index honesty flags.
#[derive(Clone, PartialEq, Eq)]
pub struct LargestFiles {
    /// Biggest first; ties break by account then path so the list is stable.
    pub files: Vec<LargestFile>,
    /// More rankable rows exist beyond the requested limit.
    pub truncated: bool,
    pub partial: bool,
    pub stale: bool,
}

impl fmt::Debug for LargestFiles {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LargestFiles")
            .field("files", &self.files.len())
            .field("truncated", &self.truncated)
            .field("partial", &self.partial)
            .field("stale", &self.stale)
            .finish()
    }
}

/// One indexed row inside a duplicate group.
///
/// Sensitive like [`LargestFile`]: `Debug` prints lengths only.
#[derive(Clone, PartialEq, Eq)]
pub struct DuplicateCopy {
    pub account: String,
    pub path: String,
    pub name: String,
    pub modified_at: Option<i64>,
    /// Local time the row was last indexed, in Unix seconds.
    pub indexed_at: i64,
}

impl fmt::Debug for DuplicateCopy {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DuplicateCopy")
            .field("account_len", &self.account.chars().count())
            .field("path_len", &self.path.chars().count())
            .field("name_len", &self.name.chars().count())
            .field("modified_at", &self.modified_at)
            .field("indexed_at", &self.indexed_at)
            .finish()
    }
}

/// Rows that share a normalized name and a size, for human inspection only.
///
/// The same name with a different size, or the same size under a different
/// name, is not a candidate: only both together make a possible copy.
#[derive(Clone, PartialEq, Eq)]
pub struct DuplicateGroup {
    /// Normalized basename the copies share (NFKC + lowercase when the row
    /// needed it, ASCII-lowercase otherwise). Sensitive: it is a filename, so
    /// `Debug` prints only its length.
    pub normalized_name: String,
    pub size_bytes: u64,
    /// Copies of this group, bounded by [`MAX_DUPLICATE_COPIES`].
    pub copies: Vec<DuplicateCopy>,
    /// The group holds more copies than the ones listed here.
    pub truncated: bool,
}

impl fmt::Debug for DuplicateGroup {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DuplicateGroup")
            .field("normalized_name_len", &self.normalized_name.chars().count())
            .field("size_bytes", &self.size_bytes)
            .field("copies", &self.copies.len())
            .field("truncated", &self.truncated)
            .finish()
    }
}

/// The bounded duplicate-candidate answer plus the index honesty flags.
#[derive(Clone, PartialEq, Eq)]
pub struct DuplicateCandidates {
    /// Biggest groups first; ties break by normalized name.
    pub groups: Vec<DuplicateGroup>,
    /// More groups exist beyond the requested limit.
    pub truncated: bool,
    pub partial: bool,
    pub stale: bool,
}

impl fmt::Debug for DuplicateCandidates {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DuplicateCandidates")
            .field("groups", &self.groups.len())
            .field("truncated", &self.truncated)
            .field("partial", &self.partial)
            .field("stale", &self.stale)
            .finish()
    }
}

/// All three panels of the Home insights section, read from one revision.
///
/// `Debug` prints counts and flags only: no account, path or filename.
#[derive(Clone, PartialEq, Eq)]
pub struct StorageInsights {
    pub breakdown: TypeBreakdown,
    pub largest: LargestFiles,
    pub duplicates: DuplicateCandidates,
    /// `false` when the index is missing or indexing is off. The panels are
    /// then empty because nothing was read, not because the drives are empty,
    /// and the UI must say so instead of showing a clean zero.
    pub indexed: bool,
}

impl StorageInsights {
    /// An honest empty snapshot: no index, nothing read, nothing claimed.
    pub fn empty() -> Self {
        Self {
            breakdown: TypeBreakdown::empty(),
            largest: LargestFiles {
                files: Vec::new(),
                truncated: false,
                partial: false,
                stale: false,
            },
            duplicates: DuplicateCandidates {
                groups: Vec::new(),
                truncated: false,
                partial: false,
                stale: false,
            },
            indexed: false,
        }
    }

    /// Some indexed account is running/partial/cancelled/error.
    pub fn is_partial(&self) -> bool {
        self.breakdown.partial || self.largest.partial || self.duplicates.partial
    }

    /// An account with rows has never completed a scan, or its last completion
    /// is older than [`crate::STALE_ACCOUNT_AGE_SECS`].
    pub fn is_stale(&self) -> bool {
        self.breakdown.stale || self.largest.stale || self.duplicates.stale
    }

    /// The snapshot must be labelled "only from the current local index
    /// snapshot" instead of being presented as a complete picture.
    pub fn needs_snapshot_label(&self) -> bool {
        self.is_partial() || self.is_stale()
    }
}

impl fmt::Debug for StorageInsights {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("StorageInsights")
            .field("indexed", &self.indexed)
            .field("total_files", &self.breakdown.total_files)
            .field("total_bytes", &self.breakdown.total_bytes)
            .field("largest_files", &self.largest.files.len())
            .field("duplicate_groups", &self.duplicates.groups.len())
            .field("partial", &self.is_partial())
            .field("stale", &self.is_stale())
            .finish()
    }
}

/// `''` when the path has no dot, otherwise the lowercased text after the last
/// dot. See the module docs for why `rtrim` finds the last separator.
const EXTENSION_SQL: &str = "CASE WHEN instr(e.path, '.') = 0 THEN '' \
     ELSE lower(substr(e.path, length(rtrim(e.path, replace(e.path, '.', ''))) + 1)) END";

/// The text after the last `/` (the whole path when it has no separator).
const BASENAME_SQL: &str = "CASE WHEN instr(e.path, '/') = 0 THEN e.path \
     ELSE substr(e.path, length(rtrim(e.path, replace(e.path, '/', ''))) + 1) END";

impl Catalog {
    /// Reads the combined storage-insights snapshot from an **existing** index.
    ///
    /// A missing database or a disabled opt-in answers
    /// [`StorageInsights::empty`] instead of an error: "nobody opted in yet" is a
    /// normal Home state, not a failure. Nothing is created, migrated, repaired
    /// or written — the read goes through [`CatalogReader::snapshot`], which
    /// refuses to open anything it did not find already there.
    pub fn read_insights(data_dir: impl AsRef<Path>) -> Result<StorageInsights, CatalogError> {
        match CatalogReader::snapshot(data_dir.as_ref()) {
            Ok(reader) => reader.insights(),
            Err(error)
                if matches!(
                    error.kind(),
                    CatalogErrorKind::Missing | CatalogErrorKind::NotOptedIn
                ) =>
            {
                Ok(StorageInsights::empty())
            }
            Err(error) => Err(error),
        }
    }
}

impl CatalogReader {
    /// Total bytes and file count per kind, classified by extension.
    ///
    /// Kinds come from [`EXTENSION_KINDS`]; an unknown extension and a name
    /// without a dot are [`FileKind::Other`]. Directories are not counted.
    pub fn type_breakdown(&self) -> Result<TypeBreakdown, CatalogError> {
        let (partial, stale) = self.freshness_flags()?;
        read_type_breakdown(self.read(), partial, stale)
    }

    /// The biggest indexed files, biggest first.
    ///
    /// `limit` is clamped to [`MAX_LARGEST_FILES`] (`0` returns no rows but
    /// still reports the freshness flags). Rows the provider reported no size
    /// for cannot be ranked and are omitted instead of being shown as `0 B`.
    pub fn largest_files(&self, limit: usize) -> Result<LargestFiles, CatalogError> {
        let (partial, stale) = self.freshness_flags()?;
        read_largest_files(self.read(), limit, partial, stale)
    }

    /// Rows that share a normalized name **and** a size, for human inspection.
    ///
    /// This is the whole feature: it lists candidates and offers no removal,
    /// merge or dedupe path. `limit` is clamped to [`MAX_DUPLICATE_GROUPS`].
    pub fn duplicate_candidates(&self, limit: usize) -> Result<DuplicateCandidates, CatalogError> {
        let (partial, stale) = self.freshness_flags()?;
        read_duplicate_candidates(self.read(), limit, partial, stale)
    }

    /// Reads all three panels from one revision with a single freshness read.
    ///
    /// The flags are identical across the panels by construction, so Home can
    /// label the section once and still keep each panel's own marker.
    pub fn insights(&self) -> Result<StorageInsights, CatalogError> {
        let (partial, stale) = self.freshness_flags()?;
        Ok(StorageInsights {
            breakdown: read_type_breakdown(self.read(), partial, stale)?,
            largest: read_largest_files(self.read(), DEFAULT_LARGEST_FILES, partial, stale)?,
            duplicates: read_duplicate_candidates(
                self.read(),
                DEFAULT_DUPLICATE_GROUPS,
                partial,
                stale,
            )?,
            indexed: true,
        })
    }
}

fn read_type_breakdown(
    connection: &Connection,
    partial: bool,
    stale: bool,
) -> Result<TypeBreakdown, CatalogError> {
    let sql = format!(
        "SELECT {EXTENSION_SQL} AS extension, COUNT(*), COALESCE(SUM(e.size_bytes), 0)
         FROM entries e
         WHERE e.is_dir = 0
         GROUP BY extension"
    );
    let mut statement = connection.prepare(&sql)?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, i64>(2)?,
        ))
    })?;
    let mut breakdown = TypeBreakdown::empty();
    for row in rows {
        let (extension, files, bytes) = row?;
        let files = u64::try_from(files).unwrap_or(0);
        let bytes = u64::try_from(bytes).unwrap_or(0);
        let slot = &mut breakdown.kinds[FileKind::from_extension(&extension).index()];
        slot.files = slot.files.saturating_add(files);
        slot.bytes = slot.bytes.saturating_add(bytes);
        breakdown.total_files = breakdown.total_files.saturating_add(files);
        breakdown.total_bytes = breakdown.total_bytes.saturating_add(bytes);
    }
    breakdown.partial = partial;
    breakdown.stale = stale;
    Ok(breakdown)
}

fn read_largest_files(
    connection: &Connection,
    limit: usize,
    partial: bool,
    stale: bool,
) -> Result<LargestFiles, CatalogError> {
    let limit = limit.min(MAX_LARGEST_FILES);
    let mut answer = LargestFiles {
        files: Vec::new(),
        truncated: false,
        partial,
        stale,
    };
    if limit == 0 {
        return Ok(answer);
    }

    let mut statement = connection.prepare(
        "SELECT a.rclone_name, e.path, e.size_bytes, e.modified_at
         FROM entries e
         JOIN accounts a ON a.id = e.account_id
         WHERE e.is_dir = 0 AND e.size_bytes IS NOT NULL
         ORDER BY e.size_bytes DESC, a.rclone_name ASC, e.path ASC
         LIMIT ?1",
    )?;
    let rows = statement.query_map(params![(limit as i64).saturating_add(1)], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<i64>>(2)?,
            row.get::<_, Option<i64>>(3)?,
        ))
    })?;
    for row in rows {
        let (account, path, size_bytes, modified_at) = row?;
        // `WHERE size_bytes IS NOT NULL` already filtered, but a value that is
        // not a valid `u64` must still never be shown as a size.
        let Some(size_bytes) = size_bytes.and_then(|value| u64::try_from(value).ok()) else {
            continue;
        };
        answer.files.push(LargestFile {
            account,
            name: basename(&path).to_owned(),
            path,
            size_bytes,
            modified_at,
        });
    }
    answer.truncated = answer.files.len() > limit;
    answer.files.truncate(limit);
    Ok(answer)
}

fn read_duplicate_candidates(
    connection: &Connection,
    limit: usize,
    partial: bool,
    stale: bool,
) -> Result<DuplicateCandidates, CatalogError> {
    let limit = limit.min(MAX_DUPLICATE_GROUPS);
    let mut answer = DuplicateCandidates {
        groups: Vec::new(),
        truncated: false,
        partial,
        stale,
    };
    if limit == 0 {
        return Ok(answer);
    }

    // `COALESCE(normalized_name, lower(basename))`: the stored key is sparse
    // (only rows whose NFKC/lowercase form differs carry one), so an unchanged
    // ASCII name falls back to its own lowercased basename. Both sides agree
    // for ASCII, and a non-ASCII or full-width name already has a stored key.
    let sql = format!(
        "WITH base AS (
             SELECT a.rclone_name AS account, e.path AS path,
                    e.normalized_name AS normalized_name,
                    {BASENAME_SQL} AS name,
                    e.size_bytes AS size_bytes, e.modified_at AS modified_at,
                    e.indexed_at AS indexed_at
             FROM entries e
             JOIN accounts a ON a.id = e.account_id
             WHERE e.is_dir = 0 AND e.size_bytes IS NOT NULL
         ),
         named AS (
             SELECT account, path, name,
                    COALESCE(normalized_name, lower(name)) AS key_name,
                    size_bytes, modified_at, indexed_at
             FROM base
             WHERE name <> ''
         ),
         grouped AS (
             SELECT key_name, size_bytes, COUNT(*) AS copies
             FROM named
             GROUP BY key_name, size_bytes
             HAVING COUNT(*) > 1
             ORDER BY size_bytes DESC, key_name ASC
             LIMIT ?1
         ),
         ranked AS (
             SELECT g.key_name AS key_name, g.size_bytes AS size_bytes,
                    g.copies AS copies, n.account AS account, n.path AS path,
                    n.name AS name, n.modified_at AS modified_at,
                    n.indexed_at AS indexed_at,
                    ROW_NUMBER() OVER (
                        PARTITION BY g.key_name, g.size_bytes
                        ORDER BY n.account ASC, n.path ASC
                    ) AS position
             FROM grouped g
             JOIN named n
               ON n.key_name = g.key_name AND n.size_bytes = g.size_bytes
         )
         SELECT key_name, size_bytes, copies, account, path, name, modified_at, indexed_at
         FROM ranked
         WHERE position <= ?2
         ORDER BY size_bytes DESC, key_name ASC, account ASC, path ASC"
    );
    let mut statement = connection.prepare(&sql)?;
    let rows = statement.query_map(
        params![
            (limit as i64).saturating_add(1),
            MAX_DUPLICATE_COPIES as i64
        ],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, Option<i64>>(6)?,
                row.get::<_, i64>(7)?,
            ))
        },
    )?;
    for row in rows {
        let (key_name, size_bytes, copies, account, path, name, modified_at, indexed_at) = row?;
        let Some(size_bytes) = u64::try_from(size_bytes).ok() else {
            continue;
        };
        let copy = DuplicateCopy {
            account,
            path,
            name,
            modified_at,
            indexed_at,
        };
        match answer.groups.last_mut() {
            Some(group) if group.normalized_name == key_name && group.size_bytes == size_bytes => {
                group.copies.push(copy);
            }
            _ => answer.groups.push(DuplicateGroup {
                truncated: u64::try_from(copies).unwrap_or(0) > MAX_DUPLICATE_COPIES as u64,
                normalized_name: key_name,
                size_bytes,
                copies: vec![copy],
            }),
        }
    }
    answer.truncated = answer.groups.len() > limit;
    answer.groups.truncate(limit);
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classification_table_is_the_single_place_and_has_no_collisions() {
        let mut seen: Vec<(&str, FileKind)> = Vec::new();
        for (extension, kind) in EXTENSION_KINDS {
            assert_eq!(
                extension.to_ascii_lowercase(),
                *extension,
                "{extension} must be stored lowercase"
            );
            assert!(
                !extension.starts_with('.'),
                "{extension} must not carry a leading dot"
            );
            assert!(
                !extension.contains('.') && !extension.contains('/'),
                "{extension} must be one bare extension"
            );
            assert!(
                !seen.iter().any(|(known, _)| known == extension),
                "{extension} is listed twice; a kind table must be a function"
            );
            assert!(
                !matches!(kind, FileKind::Other),
                "{extension} maps to Other; unknown extensions are the fallback, not a table row"
            );
            seen.push((extension, *kind));
        }
        for kind in FileKind::ALL {
            if kind == FileKind::Other {
                continue;
            }
            assert!(
                EXTENSION_KINDS.iter().any(|(_, listed)| *listed == kind),
                "{} has no extension in the table",
                kind.token()
            );
        }
        assert_eq!(FileKind::ALL.len(), 7);
        for (position, kind) in FileKind::ALL.iter().enumerate() {
            assert_eq!(kind.index(), position, "{} index drift", kind.token());
        }
    }

    #[test]
    fn classification_is_case_insensitive_and_honest_about_unknowns() {
        let cases = [
            ("holiday.JPG", FileKind::Image),
            ("holiday.jPeG", FileKind::Image),
            ("scan.png", FileKind::Image),
            ("clip.MP4", FileKind::Video),
            ("voice.M4A", FileKind::Audio),
            ("report.pdf", FileKind::Document),
            ("budget.XLSX", FileKind::Document),
            ("bundle.tar.gz", FileKind::Archive),
            ("main.RS", FileKind::Code),
            ("ideas.json", FileKind::Code),
            // Unknown extension, no extension, trailing dot, dot only in a
            // folder or a file name: all of them are honestly "other".
            ("archive.qzx", FileKind::Other),
            ("README", FileKind::Other),
            ("trailing.", FileKind::Other),
            ("dir.v2/README", FileKind::Other),
            ("s3cret", FileKind::Other),
            ("", FileKind::Other),
        ];
        for (name, expected) in cases {
            assert_eq!(FileKind::from_name(name), expected, "{name}");
        }
        assert_eq!(FileKind::from_extension(""), FileKind::Other);
        assert_eq!(FileKind::from_extension("."), FileKind::Other);
        assert_eq!(FileKind::from_extension(".PDF"), FileKind::Document);
        assert_eq!(FileKind::from_extension("pdf."), FileKind::Other);
        assert_eq!(FileKind::from_extension("tar.gz"), FileKind::Other);
        assert_eq!(FileKind::token(FileKind::Document), "document");
    }

    #[test]
    fn a_breakdown_without_rows_still_lists_every_kind() {
        let breakdown = TypeBreakdown::empty();
        assert_eq!(breakdown.kinds.len(), FileKind::ALL.len());
        assert_eq!(breakdown.total_files, 0);
        assert_eq!(breakdown.total_bytes, 0);
        for (position, kind) in FileKind::ALL.iter().enumerate() {
            assert_eq!(breakdown.kinds[position].kind, *kind);
            assert_eq!(breakdown.totals(*kind).files, 0);
        }
        assert!(!breakdown.partial && !breakdown.stale);
    }

    #[test]
    fn insight_debug_output_never_prints_a_name_or_a_path() {
        let file = LargestFile {
            account: "PRIVATE-ACCOUNT-SENTINEL".to_owned(),
            path: "PRIVATE-PATH-SENTINEL/会议纪要.pdf".to_owned(),
            name: "会议纪要.pdf".to_owned(),
            size_bytes: 42,
            modified_at: Some(1_700_000_000),
        };
        let copy = DuplicateCopy {
            account: "PRIVATE-ACCOUNT-SENTINEL".to_owned(),
            path: "PRIVATE-PATH-SENTINEL/会议纪要副本.pdf".to_owned(),
            name: "会议纪要副本.pdf".to_owned(),
            modified_at: None,
            indexed_at: 1_700_000_001,
        };
        let group = DuplicateGroup {
            normalized_name: "PRIVATE-NAME-SENTINEL".to_owned(),
            size_bytes: 42,
            copies: vec![copy],
            truncated: false,
        };
        let breakdown = TypeBreakdown {
            kinds: vec![KindTotals {
                kind: FileKind::Document,
                files: 1,
                bytes: 42,
            }],
            total_files: 1,
            total_bytes: 42,
            partial: true,
            stale: true,
        };
        let largest = LargestFiles {
            files: vec![file.clone()],
            truncated: false,
            partial: true,
            stale: true,
        };
        let duplicates = DuplicateCandidates {
            groups: vec![group.clone()],
            truncated: false,
            partial: true,
            stale: true,
        };
        let snapshot = StorageInsights {
            breakdown: breakdown.clone(),
            largest: largest.clone(),
            duplicates: duplicates.clone(),
            indexed: true,
        };

        let mut texts = vec![
            format!("{file:?}"),
            format!("{file:#?}"),
            format!("{group:?}"),
            format!("{group:#?}"),
            format!("{largest:?}"),
            format!("{duplicates:?}"),
            format!("{breakdown:?}"),
            format!("{snapshot:?}"),
            format!("{snapshot:#?}"),
        ];
        texts.push(format!("{:?}", group.copies[0]));
        for text in texts {
            for sentinel in [
                "PRIVATE-ACCOUNT-SENTINEL",
                "PRIVATE-PATH-SENTINEL",
                "PRIVATE-NAME-SENTINEL",
                "会议纪要",
            ] {
                assert!(!text.contains(sentinel), "{sentinel} leaked in {text}");
            }
        }

        // An empty snapshot must be describable without inventing data.
        let empty = StorageInsights::empty();
        assert!(!empty.indexed);
        assert!(!empty.needs_snapshot_label());
        assert!(snapshot.needs_snapshot_label());
        assert_eq!(
            format!("{empty:?}"),
            "StorageInsights { indexed: false, total_files: 0, total_bytes: 0, \
             largest_files: 0, duplicate_groups: 0, partial: false, stale: false }"
        );
    }
}
