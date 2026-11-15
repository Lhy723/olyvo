mod support;

use olyvo_domain::{CloudPath, CopyItemStatus, CopyPreviewItem, DomainError};
use olyvo_transfer::{CancelToken, IssueReason, PlanError, PlanOptions, TransferIssue, plan};
use support::FakeBackend;

fn cloud(input: &str) -> CloudPath {
    CloudPath::parse(input).unwrap()
}

fn folder_root(name: &str) -> CopyPreviewItem {
    CopyPreviewItem {
        name: name.to_owned(),
        is_dir: true,
        bytes: None,
    }
}

fn file_root(name: &str, bytes: Option<u64>) -> CopyPreviewItem {
    CopyPreviewItem {
        name: name.to_owned(),
        is_dir: false,
        bytes,
    }
}

#[test]
fn plan_expands_folders_and_classifies_conflicts_per_file() {
    let backend = FakeBackend::new();
    backend.add_file("drive:docs/a.txt", 5, "a");
    backend.add_file("drive:docs/b.txt", 7, "b");
    backend.add_file("drive:docs/sub/c.txt", 3, "c");
    backend.add_dir("drive:docs/empty");
    backend.add_file("drive:notes.md", 10, "n");

    backend.add_file("backup:docs/a.txt", 5, "a-old");
    backend.add_file("backup:docs/sub/c.txt", 4, "c-old");
    backend.add_dir("backup:docs/empty");

    let plan = plan(
        &backend,
        cloud("drive:"),
        cloud("backup:"),
        vec![folder_root("docs"), file_root("notes.md", Some(10))],
        &CancelToken::new(),
        PlanOptions::default(),
    )
    .unwrap();

    let manifest = plan.manifest();
    assert_eq!(manifest.file_count(), 4);
    assert_eq!(manifest.directory_count(), 1);
    assert_eq!(manifest.total_bytes(), Some(25));
    assert_eq!(
        plan.conflicts(),
        vec!["docs/a.txt", "docs/empty", "docs/sub/c.txt"]
    );
    assert!(backend.copy_calls().is_empty(), "planning must not write");

    let status = |path: &str| {
        manifest
            .files
            .iter()
            .find(|file| file.relative_path == path)
            .unwrap()
            .status
    };
    assert_eq!(status("docs/a.txt"), CopyItemStatus::Skipped);
    assert_eq!(status("docs/b.txt"), CopyItemStatus::Pending);
    assert_eq!(status("docs/sub/c.txt"), CopyItemStatus::Skipped);
    assert_eq!(status("notes.md"), CopyItemStatus::Pending);

    assert_eq!(plan.issues().len(), 1, "{:?}", plan.issues());
    match &plan.issues()[0] {
        TransferIssue {
            path,
            reason:
                IssueReason::SizeMismatch {
                    expected: Some(3),
                    actual: Some(4),
                },
        } => assert_eq!(path, "docs/sub/c.txt"),
        other => panic!("unexpected issue: {other:?}"),
    }

    // A folder with a pending file must not look completed at the root.
    let roots = manifest.root_statuses();
    assert_eq!(roots[0].name, "docs");
    assert_eq!(roots[0].status, CopyItemStatus::Pending);
    assert_eq!(roots[1].status, CopyItemStatus::Pending);
}

#[test]
fn plan_rejects_a_destination_with_a_conflicting_kind() {
    let backend = FakeBackend::new();
    backend.add_file("drive:docs/a.txt", 5, "a");
    backend.add_file("backup:docs", 5, "not-a-folder");

    let error = plan(
        &backend,
        cloud("drive:"),
        cloud("backup:"),
        vec![folder_root("docs")],
        &CancelToken::new(),
        PlanOptions::default(),
    )
    .unwrap_err();

    assert!(
        matches!(error, PlanError::DestinationKindMismatch { ref name } if name == "docs"),
        "{error:?}"
    );
    assert!(backend.copy_calls().is_empty());
}

#[test]
fn plan_rejects_empty_duplicate_recursive_and_cancelled_inputs() {
    let backend = FakeBackend::new();
    let cancel = CancelToken::new();

    assert!(matches!(
        plan(
            &backend,
            cloud("drive:"),
            cloud("backup:"),
            Vec::new(),
            &cancel,
            PlanOptions::default(),
        )
        .unwrap_err(),
        PlanError::EmptySelection
    ));

    assert!(matches!(
        plan(
            &backend,
            cloud("drive:"),
            cloud("backup:"),
            vec![file_root("a.txt", Some(1)), file_root("a.txt", Some(1))],
            &cancel,
            PlanOptions::default(),
        )
        .unwrap_err(),
        PlanError::DuplicateSelection
    ));

    assert!(matches!(
        plan(
            &backend,
            cloud("drive:"),
            cloud("drive:docs/sub"),
            vec![folder_root("docs")],
            &cancel,
            PlanOptions::default(),
        )
        .unwrap_err(),
        PlanError::Domain(DomainError::RecursiveCopy)
    ));

    let cancelled = CancelToken::new();
    cancelled.cancel();
    assert!(matches!(
        plan(
            &backend,
            cloud("drive:"),
            cloud("backup:"),
            vec![folder_root("docs")],
            &cancelled,
            PlanOptions::default(),
        )
        .unwrap_err(),
        PlanError::Cancelled
    ));
}

#[test]
fn plan_rejects_a_missing_source_folder_instead_of_treating_it_as_empty() {
    let backend = FakeBackend::new();
    let error = plan(
        &backend,
        cloud("drive:"),
        cloud("backup:"),
        vec![folder_root("ghost")],
        &CancelToken::new(),
        PlanOptions::default(),
    )
    .unwrap_err();
    assert!(
        matches!(error, PlanError::SourceMissing { ref name } if name == "ghost"),
        "{error:?}"
    );
    assert!(backend.copy_calls().is_empty());
}

#[test]
fn plan_bounds_recursive_scans() {
    let backend = FakeBackend::new();
    backend.add_file("drive:docs/a.txt", 1, "a");
    backend.add_file("drive:docs/b.txt", 1, "b");

    let error = plan(
        &backend,
        cloud("drive:"),
        cloud("backup:"),
        vec![folder_root("docs")],
        &CancelToken::new(),
        PlanOptions {
            max_entries: 1,
            max_depth: 64,
        },
    )
    .unwrap_err();
    assert!(matches!(error, PlanError::ScanLimit { max_entries: 1 }));

    backend.add_file("drive:deep/sub/c.txt", 1, "c");
    let error = plan(
        &backend,
        cloud("drive:"),
        cloud("backup:"),
        vec![folder_root("deep")],
        &CancelToken::new(),
        PlanOptions {
            max_entries: 100,
            max_depth: 0,
        },
    )
    .unwrap_err();
    assert!(matches!(error, PlanError::DepthLimit { max_depth: 0 }));
}
