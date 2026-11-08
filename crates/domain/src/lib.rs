//! Transport-neutral domain models and invariants.
//! This crate must not import GPUI, rclone, HTTP clients, or SQLite.

use serde::{Deserialize, Serialize};
use std::{error::Error, fmt};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DomainError {
    InvalidRemote,
    InvalidPath,
    SameSourceAndDestination,
    RecursiveCopy,
    InvalidTransition,
}

impl fmt::Display for DomainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}",
            match self {
                Self::InvalidRemote => "invalid rclone remote name",
                Self::InvalidPath => "invalid cloud path",
                Self::SameSourceAndDestination => "source and destination are identical",
                Self::RecursiveCopy => "destination is inside source directory",
                Self::InvalidTransition => "invalid transfer state transition",
            }
        )
    }
}
impl Error for DomainError {}

/// A virtual path: `remote:dir/file.ext`. Never a local file path.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CloudPath {
    remote: String,
    path: String,
}

impl CloudPath {
    pub fn root(remote: &str) -> Result<Self, DomainError> {
        Self::parse(&format!("{remote}:"))
    }

    pub fn parse(input: &str) -> Result<Self, DomainError> {
        let (remote, path) = input.split_once(':').ok_or(DomainError::InvalidRemote)?;
        if remote.is_empty()
            || !remote
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric())
            || !remote
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        {
            return Err(DomainError::InvalidRemote);
        }
        // Local-like absolute paths and traversal never cross the adapter boundary.
        if path.starts_with('/')
            || path.starts_with('\\')
            || path.contains('\\')
            || path.contains('\0')
        {
            return Err(DomainError::InvalidPath);
        }
        if path.split('/').any(|segment| matches!(segment, "." | ".."))
            || path.chars().any(char::is_control)
        {
            return Err(DomainError::InvalidPath);
        }
        Ok(Self {
            remote: remote.to_owned(),
            path: path.trim_end_matches('/').to_owned(),
        })
    }

    pub fn remote(&self) -> &str {
        &self.remote
    }
    pub fn relative_path(&self) -> &str {
        &self.path
    }
    pub fn is_root(&self) -> bool {
        self.path.is_empty()
    }
    pub fn as_rclone_arg(&self) -> String {
        format!("{}:{}", self.remote, self.path)
    }

    pub fn join(&self, entry_name: &str) -> Result<Self, DomainError> {
        if entry_name.is_empty()
            || entry_name.contains('/')
            || entry_name.contains('\\')
            || matches!(entry_name, "." | "..")
            || entry_name.chars().any(char::is_control)
        {
            return Err(DomainError::InvalidPath);
        }
        let path = if self.path.is_empty() {
            entry_name.to_owned()
        } else {
            format!("{}/{}", self.path, entry_name)
        };
        Self::parse(&format!("{}:{path}", self.remote))
    }

    pub fn parent(&self) -> Self {
        let path = self.path.rsplit_once('/').map_or("", |(parent, _)| parent);
        Self {
            remote: self.remote.clone(),
            path: path.to_owned(),
        }
    }

    /// Ancestor chain from the remote root down to and including this path.
    ///
    /// Empty components are skipped, so every returned path reparses to itself
    /// and yields a non-empty relative label.
    pub fn segments(&self) -> Vec<Self> {
        let mut segments = vec![Self {
            remote: self.remote.clone(),
            path: String::new(),
        }];
        let mut path = String::new();
        for component in self.path.split('/').filter(|part| !part.is_empty()) {
            if !path.is_empty() {
                path.push('/');
            }
            path.push_str(component);
            segments.push(Self {
                remote: self.remote.clone(),
                path: path.clone(),
            });
        }
        segments
    }
}

impl fmt::Display for CloudPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_rclone_arg())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudEntry {
    pub name: String,
    pub is_dir: bool,
    pub bytes: Option<u64>,
    pub mime_type: Option<String>,
    pub modified_at: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransferState {
    Draft,
    AwaitingApproval,
    Queued,
    Running,
    Verifying,
    Completed,
    Failed,
    Cancelled,
}

impl TransferState {
    pub fn can_transition(self, next: Self) -> bool {
        use TransferState::*;
        matches!(
            (self, next),
            (Draft, AwaitingApproval | Cancelled)
                | (AwaitingApproval, Queued | Cancelled)
                | (Queued, Running | Cancelled)
                | (Running, Verifying | Failed | Cancelled)
                | (Verifying, Completed | Failed)
                | (Failed, Queued | Cancelled)
        )
    }
    pub fn transition(self, next: Self) -> Result<Self, DomainError> {
        if self.can_transition(next) {
            Ok(next)
        } else {
            Err(DomainError::InvalidTransition)
        }
    }
}

/// Immutable preview ONLY: no method in this crate performs a file mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyPlan {
    pub source: CloudPath,
    pub destination: CloudPath,
    pub overwrite: bool,
}

impl CopyPlan {
    pub fn new(source: CloudPath, destination: CloudPath) -> Result<Self, DomainError> {
        if source == destination {
            return Err(DomainError::SameSourceAndDestination);
        }
        if source.remote == destination.remote
            && !source.path.is_empty()
            && destination.path.starts_with(&format!("{}/", source.path))
        {
            return Err(DomainError::RecursiveCopy);
        }
        Ok(Self {
            source,
            destination,
            overwrite: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_cloud_path() {
        let path = CloudPath::parse("drive:Projects/2026").unwrap();
        assert_eq!(path.remote(), "drive");
        assert_eq!(path.relative_path(), "Projects/2026");
        assert_eq!(path.parent().to_string(), "drive:Projects");
        assert_eq!(path.parent().parent().to_string(), "drive:");
    }
    #[test]
    fn rejects_traversal_and_local_path() {
        for input in [
            "bad remote:x",
            "x:/etc",
            "x:../secret",
            "x:a/../b",
            "x:a\\b",
            "x:a\0b",
            "no-remote",
        ] {
            assert!(CloudPath::parse(input).is_err(), "{input:?}");
        }
    }
    #[test]
    fn segments_chain_includes_root_and_self() {
        let path = CloudPath::parse("drive:Projects/2026/q4").unwrap();
        let expected = vec![
            CloudPath::parse("drive:").unwrap(),
            CloudPath::parse("drive:Projects").unwrap(),
            CloudPath::parse("drive:Projects/2026").unwrap(),
            CloudPath::parse("drive:Projects/2026/q4").unwrap(),
        ];
        assert_eq!(path.segments(), expected);
    }
    #[test]
    fn segments_of_root_is_itself() {
        let root = CloudPath::root("drive").unwrap();
        assert_eq!(root.segments(), vec![root.clone()]);
    }
    #[test]
    fn segments_of_single_level_include_root() {
        let path = CloudPath::parse("drive:a").unwrap();
        assert_eq!(
            path.segments(),
            vec![CloudPath::root("drive").unwrap(), path.clone()]
        );
    }
    #[test]
    fn segments_skip_empty_components() {
        let path = CloudPath::parse("drive:a//b").unwrap();
        assert_eq!(
            path.segments(),
            vec![
                CloudPath::root("drive").unwrap(),
                CloudPath::parse("drive:a").unwrap(),
                CloudPath::parse("drive:a/b").unwrap(),
            ]
        );
    }
    #[test]
    fn segments_have_no_empty_labels() {
        let path = CloudPath::parse("s3:照片//2026//q4").unwrap();
        let segments = path.segments();
        assert_eq!(
            segments,
            vec![
                CloudPath::root("s3").unwrap(),
                CloudPath::parse("s3:照片").unwrap(),
                CloudPath::parse("s3:照片/2026").unwrap(),
                CloudPath::parse("s3:照片/2026/q4").unwrap(),
            ]
        );
        for segment in segments {
            let round_tripped = CloudPath::parse(&segment.to_string()).unwrap();
            assert_eq!(round_tripped, segment);
            if segment.is_root() {
                continue;
            }
            // Every component is a breadcrumb label; none may be blank.
            for component in segment.relative_path().split('/') {
                assert!(!component.is_empty(), "{segment}");
            }
            let label = segment
                .relative_path()
                .rsplit('/')
                .next()
                .unwrap_or_default();
            assert!(!label.is_empty(), "{segment}");
        }
    }
    #[test]
    fn segments_round_trip_and_stay_virtual() {
        for input in [
            "drive:Projects/2026/plans/q4.md",
            "s3:照片/2026",
            "remote:a",
            "remote:",
        ] {
            let path = CloudPath::parse(input).unwrap();
            for segment in path.segments() {
                let round_tripped = CloudPath::parse(&segment.to_string()).unwrap();
                assert_eq!(round_tripped, segment);
                let relative = segment.relative_path();
                assert!(!relative.starts_with('/'));
                assert!(!relative.starts_with('\\'));
                assert!(!relative.contains('\\'));
                assert!(!relative.chars().any(char::is_control));
                assert!(!relative.split('/').any(|part| matches!(part, "." | "..")));
            }
        }
    }
    #[test]
    fn join_single_entry_only() {
        let root = CloudPath::root("s3").unwrap();
        assert_eq!(
            root.join("a file.txt").unwrap().to_string(),
            "s3:a file.txt"
        );
        assert!(root.join("../../etc").is_err());
    }
    #[test]
    fn copy_plan_requires_distinct_non_recursive_paths() {
        let a = CloudPath::parse("a:docs").unwrap();
        assert!(CopyPlan::new(a.clone(), a.clone()).is_err());
        assert!(CopyPlan::new(a.clone(), CloudPath::parse("a:docs/nested").unwrap()).is_err());
        assert!(
            !CopyPlan::new(a, CloudPath::parse("b:docs").unwrap())
                .unwrap()
                .overwrite
        );
    }
    #[test]
    fn transfer_states_require_approval() {
        assert!(
            TransferState::Draft
                .transition(TransferState::Running)
                .is_err()
        );
        assert!(
            TransferState::Draft
                .transition(TransferState::AwaitingApproval)
                .is_ok()
        );
        assert!(
            TransferState::AwaitingApproval
                .transition(TransferState::Queued)
                .is_ok()
        );
        assert!(
            TransferState::Completed
                .transition(TransferState::Running)
                .is_err()
        );
    }
}
