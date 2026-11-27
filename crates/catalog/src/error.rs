//! Catalog error model.
//!
//! Errors carry an enum kind and an optional source for programmatic
//! inspection. `Display` and `Debug` deliberately contain no query text,
//! filename, path or provider output, so an error may be logged as-is.

use std::{error::Error, fmt, io};

/// Why a catalog operation failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogErrorKind {
    /// The local index database has not been created yet.
    Missing,
    /// Local storage or another I/O operation failed.
    Io,
    /// The data directory or database could not be read/written due to permissions.
    Permission,
    /// SQLite rejected a statement or the database is locked/corrupt.
    Database,
    /// The file is not an Olyvo catalog, or its schema is inconsistent.
    Schema,
    /// The index was created by a newer Olyvo version.
    UnsupportedVersion,
    /// The account is not registered in the local index.
    AccountNotFound,
    /// The remote name is empty, contains a separator or control characters.
    InvalidAccount,
    /// Global indexing or the account opt-in is off; no listing was attempted.
    NotOptedIn,
    /// The operation was cancelled; committed data is retained and nothing is deleted.
    Cancelled,
    /// A scan still owns index rows, so maintenance must wait until it finishes.
    ScanRunning,
    /// The provider rejected the credentials.
    Auth,
    /// The provider quota or rate limit was hit.
    Quota,
    /// Network/transport failure while listing.
    Network,
    /// The remote or object no longer exists.
    NotFound,
    /// A listing response was malformed.
    InvalidResponse,
    /// A listing row was rejected by local path validation.
    InvalidEntry,
    /// A configured scan/refresh limit was reached; the result is partial.
    Limit,
    /// The listing stream produced usable rows, then the source failed on a
    /// subtree it could not read (for example a provider-locked folder such as
    /// OneDrive's Personal Vault). Rows are kept and the account becomes
    /// `partial`; this is never a complete generation.
    SourcePartial,
    /// The local index files could not be deleted; data may still be present.
    ClearFailed,
}

impl CatalogErrorKind {
    /// Stable, redacted token suitable for logs and for `accounts.scan_error`.
    pub fn as_token(self) -> &'static str {
        match self {
            Self::Auth => "auth",
            Self::Quota => "quota",
            Self::Network => "network",
            Self::NotFound => "not_found",
            Self::InvalidResponse | Self::InvalidEntry => "invalid_response",
            // The DB column has a closed vocabulary; the `partial` scan status
            // already carries the meaning, so no error token is needed.
            Self::SourcePartial => "unknown",
            Self::Cancelled => "cancelled",
            Self::Missing
            | Self::Io
            | Self::Permission
            | Self::Database
            | Self::Schema
            | Self::UnsupportedVersion
            | Self::AccountNotFound
            | Self::InvalidAccount
            | Self::NotOptedIn
            | Self::Limit
            | Self::ScanRunning
            | Self::ClearFailed => "unknown",
        }
    }

    /// Actionable, user-facing summary without any sensitive detail.
    pub fn message(self) -> &'static str {
        match self {
            Self::Missing => {
                "the local index has not been created yet; enable indexing in Olyvo to create it"
            }
            Self::Io => "the local index could not be read or written",
            Self::Permission => {
                "the local index directory is not accessible; check its permissions and try again"
            }
            Self::Database => {
                "the local index database returned an error; retry, or clear the index to rebuild it"
            }
            Self::Schema => {
                "the local index has an unexpected schema; clear the index to rebuild it"
            }
            Self::UnsupportedVersion => {
                "the local index was created by a newer Olyvo version; update Olyvo instead of downgrading the index"
            }
            Self::AccountNotFound => "the account is not registered in the local index",
            Self::InvalidAccount => "the account name is not valid for the local index",
            Self::NotOptedIn => {
                "indexing is off; enable it globally and for this account, then confirm the privacy note"
            }
            Self::Cancelled => "the operation was cancelled; no indexed rows were deleted",
            Self::ScanRunning => {
                "an index scan is active; wait for it to finish before maintaining the catalog"
            }
            Self::Auth => "the provider rejected the credentials; re-authorize the account",
            Self::Quota => "the provider quota or rate limit was reached; retry later",
            Self::Network => "the provider could not be reached; check the network and retry",
            Self::NotFound => "the remote object was not found",
            Self::InvalidResponse => "the provider returned an unexpected listing response",
            Self::InvalidEntry => "a listing row was rejected by local validation",
            Self::Limit => "an indexing limit was reached; the index is partial",
            Self::SourcePartial => {
                "part of the remote could not be listed; the rows read so far are kept and the index is partial"
            }
            Self::ClearFailed => {
                "the local index files could not be deleted; close other Olyvo windows and check permissions"
            }
        }
    }
}

/// A catalog failure. The source error is retained for diagnostics but is not
/// printed by `Display`/`Debug`.
pub struct CatalogError {
    kind: CatalogErrorKind,
    source: Option<Box<dyn Error + Send + Sync>>,
    /// Fixed file names that could not be deleted; never user data.
    remaining_files: Vec<&'static str>,
}

impl CatalogError {
    pub fn new(kind: CatalogErrorKind) -> Self {
        Self {
            kind,
            source: None,
            remaining_files: Vec::new(),
        }
    }

    pub fn with_source(kind: CatalogErrorKind, source: impl Error + Send + Sync + 'static) -> Self {
        Self {
            kind,
            source: Some(Box::new(source)),
            remaining_files: Vec::new(),
        }
    }

    pub fn clear_failed(remaining_files: Vec<&'static str>) -> Self {
        Self {
            kind: CatalogErrorKind::ClearFailed,
            source: None,
            remaining_files,
        }
    }

    pub fn kind(&self) -> CatalogErrorKind {
        self.kind
    }

    /// File names that could not be deleted, for an actionable clear failure.
    pub fn remaining_files(&self) -> &[&'static str] {
        &self.remaining_files
    }

    /// Stable redacted token; safe to log.
    pub fn log_token(&self) -> &'static str {
        self.kind.as_token()
    }
}

impl fmt::Display for CatalogError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.kind.message())?;
        if !self.remaining_files.is_empty() {
            write!(
                formatter,
                " (remaining: {})",
                self.remaining_files.join(", ")
            )?;
        }
        Ok(())
    }
}

impl fmt::Debug for CatalogError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CatalogError")
            .field("kind", &self.kind)
            .field("remaining_files", &self.remaining_files)
            .finish_non_exhaustive()
    }
}

impl Error for CatalogError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.source
            .as_deref()
            .map(|source| source as &(dyn Error + 'static))
    }
}

impl From<rusqlite::Error> for CatalogError {
    fn from(error: rusqlite::Error) -> Self {
        let kind = match &error {
            rusqlite::Error::SqliteFailure(code, _)
                if code.code == rusqlite::ErrorCode::OperationInterrupted =>
            {
                CatalogErrorKind::Cancelled
            }
            _ => CatalogErrorKind::Database,
        };
        Self::with_source(kind, error)
    }
}

impl From<io::Error> for CatalogError {
    fn from(error: io::Error) -> Self {
        let kind = match error.kind() {
            io::ErrorKind::PermissionDenied => CatalogErrorKind::Permission,
            _ => CatalogErrorKind::Io,
        };
        Self::with_source(kind, error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_and_debug_never_contain_sensitive_details() {
        let error = CatalogError::with_source(
            CatalogErrorKind::Io,
            io::Error::other("/Users/someone/Secret Project/会议纪要.pdf"),
        );
        let display = error.to_string();
        let debug = format!("{error:?}");
        for text in [display, debug] {
            assert!(!text.contains("Secret Project"));
            assert!(!text.contains("会议纪要"));
        }
        assert!(error.source().is_some());
        assert_eq!(error.log_token(), "unknown");
    }

    #[test]
    fn provider_kinds_map_to_stored_tokens() {
        assert_eq!(CatalogErrorKind::Auth.as_token(), "auth");
        assert_eq!(CatalogErrorKind::Quota.as_token(), "quota");
        assert_eq!(CatalogErrorKind::Network.as_token(), "network");
        assert_eq!(CatalogErrorKind::NotFound.as_token(), "not_found");
        assert_eq!(
            CatalogErrorKind::InvalidResponse.as_token(),
            "invalid_response"
        );
        assert_eq!(
            CatalogErrorKind::InvalidEntry.as_token(),
            "invalid_response"
        );
        assert_eq!(CatalogErrorKind::Cancelled.as_token(), "cancelled");
        assert_eq!(CatalogErrorKind::Missing.as_token(), "unknown");
        assert!(
            CatalogErrorKind::Missing
                .message()
                .contains("not been created")
        );
    }

    #[test]
    fn clear_failure_lists_only_fixed_file_names() {
        let error = CatalogError::clear_failed(vec!["catalog.sqlite3-wal"]);
        assert_eq!(error.kind(), CatalogErrorKind::ClearFailed);
        assert_eq!(error.remaining_files(), &["catalog.sqlite3-wal"]);
        assert!(error.to_string().contains("catalog.sqlite3-wal"));
    }
}
