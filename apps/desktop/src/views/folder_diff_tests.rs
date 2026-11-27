// Explicit imports only: GPUI's `test` macro must never shadow `#[test]`.
use super::{
    DiffResults, HashBadgeTone, HashProbeState, RowKind, hash_badge_id, hash_badge_tone,
    hash_probe_message,
};
use olyvo_domain::{
    CloudEntry, CloudPath, HashComparison, compare_directories, compare_relative_files,
};
use std::{collections::HashSet, sync::Arc, sync::atomic::AtomicBool};

/// One state per [`HashBadgeKind`], in the order the sheet can reach them,
/// including the cancelling `Loading` the atomic flag switches to.
fn every_badge_state() -> Vec<(&'static str, HashProbeState)> {
    let loading = |cancelling: bool| HashProbeState::Loading {
        cancel: Arc::new(AtomicBool::new(cancelling)),
    };
    vec![
        ("loading", loading(false)),
        ("cancelling", loading(true)),
        (
            "matches",
            HashProbeState::Ready(HashComparison::ContentMatches("SHA-256".to_owned())),
        ),
        (
            "differs",
            HashProbeState::Ready(HashComparison::ContentDiffers("MD5".to_owned())),
        ),
        (
            "unavailable",
            HashProbeState::Ready(HashComparison::NoCommonAlgorithm),
        ),
        ("failed", HashProbeState::Failed("读取失败")),
        ("cancelled", HashProbeState::Cancelled),
    ]
}

#[test]
fn mismatch_rows_carry_exact_paths_for_on_demand_hash_probes() {
    let left = CloudPath::parse("drive:dir").unwrap();
    let right = CloudPath::parse("backup:copy").unwrap();
    let file = |name: &str, bytes| CloudEntry {
        name: name.into(),
        is_dir: false,
        bytes,
        mime_type: None,
        modified_at: None,
    };
    let direct = DiffResults::direct(
        compare_directories(
            &[file("same.txt", Some(1)), file("left.txt", Some(1))],
            &[file("same.txt", Some(2)), file("right.txt", Some(2))],
        ),
        &left,
        &right,
    );
    let mismatch = direct
        .rows
        .iter()
        .find(|row| row.kind == RowKind::Mismatch)
        .unwrap();
    assert_eq!(
        mismatch.left_path.as_ref().map(CloudPath::to_string),
        Some("drive:dir/same.txt".to_owned())
    );
    assert_eq!(
        mismatch.right_path.as_ref().map(CloudPath::to_string),
        Some("backup:copy/same.txt".to_owned())
    );
    assert!(
        direct
            .rows
            .iter()
            .filter(|row| row.kind != RowKind::Mismatch)
            .all(|row| row.left_path.is_none() && row.right_path.is_none())
    );

    let relative = |bytes| olyvo_domain::RelativeDiffFile {
        relative_path: "sub/same.txt".to_owned(),
        bytes,
        modified_at: None,
    };
    let recursive = DiffResults::recursive(
        compare_relative_files(&[relative(Some(1))], &[relative(Some(2))], false),
        &left,
        &right,
    );
    let mismatch = recursive
        .rows
        .iter()
        .find(|row| row.kind == RowKind::Mismatch)
        .unwrap();
    assert_eq!(
        mismatch.left_path.as_ref().map(CloudPath::to_string),
        Some("drive:dir/sub/same.txt".to_owned())
    );
    assert_eq!(
        mismatch.right_path.as_ref().map(CloudPath::to_string),
        Some("backup:copy/sub/same.txt".to_owned())
    );
}

#[test]
fn hash_probe_messages_report_only_observed_evidence() {
    assert_eq!(
        hash_probe_message(&HashProbeState::Ready(HashComparison::ContentMatches(
            "SHA-256".to_owned()
        )))
        .as_deref(),
        Some("内容一致（仅元数据不同 · SHA-256）")
    );
    assert_eq!(
        hash_probe_message(&HashProbeState::Ready(HashComparison::ContentDiffers(
            "MD5".to_owned()
        )))
        .as_deref(),
        Some("内容已变化（MD5 不一致）")
    );
    assert_eq!(
        hash_probe_message(&HashProbeState::Ready(HashComparison::NoCommonAlgorithm)).as_deref(),
        Some("无法通过哈希比对")
    );
    assert_eq!(
        hash_probe_message(&HashProbeState::Failed("核对超时；请稍后重试")).as_deref(),
        Some("无法通过哈希比对（核对超时；请稍后重试）")
    );
}

#[test]
fn hash_badge_replays_its_transition_only_on_a_real_switch() {
    let states = every_badge_state();
    let matches = HashProbeState::Ready(HashComparison::ContentMatches("SHA-256".to_owned()));

    // Re-rendering the same row in the same state must reuse the id: a new
    // one would restart the 135ms arc on every keystroke in the filter.
    assert_eq!(
        hash_badge_id("a.txt", 0, &matches),
        hash_badge_id("a.txt", 0, &matches)
    );

    // Every state the row can show gets its own id, so each switch — the
    // 检测中 → 内容一致/已变化 pair included — fades the new badge in.
    let ids: HashSet<String> = states
        .iter()
        .map(|(_, state)| hash_badge_id("a.txt", 0, state))
        .collect();
    assert_eq!(
        ids.len(),
        states.len(),
        "two badge states share an element id, so the switch would not animate"
    );

    // Checking the same file again is a new attempt even though the verdict
    // repeats; rows never share a badge.
    assert_ne!(
        hash_badge_id("a.txt", 1, &matches),
        hash_badge_id("a.txt", 0, &matches)
    );
    assert_ne!(
        hash_badge_id("b.txt", 0, &matches),
        hash_badge_id("a.txt", 0, &matches)
    );
}

#[test]
fn hash_badge_tones_never_claim_evidence_the_probe_lacks() {
    let states = every_badge_state();
    let tone = |tag: &str| {
        hash_badge_tone(
            &states
                .iter()
                .find(|(name, _)| *name == tag)
                .expect("badge state must exist")
                .1,
        )
    };

    assert_eq!(tone("matches"), HashBadgeTone::Match);
    assert_eq!(tone("differs"), HashBadgeTone::Differ);
    // An unreadable file is not "content matches", so it keeps the warning
    // tint; waiting, unsupported and cancelled states stay neutral.
    assert_eq!(tone("failed"), HashBadgeTone::Differ);
    for waiting in ["loading", "cancelling", "unavailable", "cancelled"] {
        assert_eq!(
            tone(waiting),
            HashBadgeTone::Neutral,
            "{waiting} must not paint a verdict tone"
        );
    }
}

#[test]
fn desktop_copy_plan_excludes_mismatches_and_directories() {
    let left = CloudPath::parse("drive:a").unwrap();
    let right = CloudPath::parse("backup:b").unwrap();
    let file = |name: &str, bytes| CloudEntry {
        name: name.into(),
        is_dir: false,
        bytes,
        mime_type: None,
        modified_at: None,
    };
    let mut folder = file("folder", None);
    folder.is_dir = true;
    let summary = compare_directories(
        &[file("left.txt", Some(1)), file("same.txt", Some(1)), folder],
        &[file("right.txt", Some(2)), file("same.txt", Some(9))],
    );
    let plan = summary.copy_request(&left, &right, true).unwrap();
    assert_eq!(plan.items.len(), 1);
    assert_eq!(plan.items[0].name, "left.txt");
    assert_eq!(plan.destination, right);
}
