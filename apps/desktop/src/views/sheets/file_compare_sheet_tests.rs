//! Pure-logic coverage for the side-by-side file compare card.
//!
//! Explicit imports only: GPUI's re-exported `test` macro must never shadow
//! `#[test]`.

use crate::session::{
    ClickModifiers, Command, Effect, Event, FileComparePair, FileCompareTarget, PaneId, PaneLayout,
    Route, SessionState, compare_pair_gate,
};
use crate::views::sheets::file_compare_state::{
    ByteDiff, HashCompare, HashState, MediaCancel, ProbeOutcome, byte_diff, bytes_label,
    format_size_cell, hash_message, read_media_head, should_read_media_head,
};
use olyvo_domain::{CloudEntry, CloudPath, HashComparison};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

fn file(name: &str, bytes: Option<u64>) -> CloudEntry {
    CloudEntry {
        name: name.to_owned(),
        is_dir: false,
        bytes,
        mime_type: None,
        modified_at: None,
    }
}

fn folder(name: &str) -> CloudEntry {
    CloudEntry {
        name: name.to_owned(),
        is_dir: true,
        bytes: None,
        mime_type: None,
        modified_at: None,
    }
}

fn target(parent: &str, entry: CloudEntry) -> FileCompareTarget {
    FileCompareTarget {
        parent: CloudPath::parse(parent).unwrap(),
        entry,
    }
}

fn hashes(algorithm: &str, digest: &str) -> ProbeOutcome {
    let mut map = BTreeMap::new();
    map.insert(algorithm.to_owned(), digest.to_owned());
    ProbeOutcome::Hashes(map)
}

/// A session with both panes on a folder and the two-pane layout on, ready for
/// row clicks. Both listings arrive live, so selections are never prefilled.
fn two_pane_session(primary: Vec<CloudEntry>, secondary: Vec<CloudEntry>) -> SessionState {
    let mut session = SessionState::new(Route::Browse);
    session.apply(Command::SetPaneLayout(PaneLayout::TwoPane));
    for (pane, path, entries) in [
        (PaneId::Primary, "drive:v1", primary),
        (PaneId::Secondary, "drive:v2", secondary),
    ] {
        let effects = session.apply(Command::Navigate {
            pane,
            path: CloudPath::parse(path).unwrap(),
        });
        let Effect::List { request, .. } = effects[0].clone() else {
            panic!("navigate must request a listing");
        };
        session.apply_event(Event::ListingFinished {
            request,
            result: Ok(entries),
        });
    }
    session
}

fn click(session: &mut SessionState, pane: PaneId, row: usize) {
    session.apply(Command::ClickRow {
        pane,
        row,
        modifiers: ClickModifiers {
            command: false,
            shift: false,
        },
    });
}

#[test]
fn unknown_sizes_never_become_zero_and_never_compare_equal() {
    assert_eq!(byte_diff(Some(4_096), Some(4_096)), ByteDiff::Equal(4_096));
    assert_eq!(
        byte_diff(Some(4_096), Some(1_024)),
        ByteDiff::LeftLarger(3_072)
    );
    assert_eq!(
        byte_diff(Some(1_024), Some(4_096)),
        ByteDiff::RightLarger(3_072)
    );
    // A backend that reported nothing is not a 0 B file.
    assert_eq!(byte_diff(None, Some(0)), ByteDiff::Unknown);
    assert_eq!(byte_diff(Some(0), None), ByteDiff::Unknown);
    assert_eq!(byte_diff(None, None), ByteDiff::Unknown);
    // Zero bytes reported by both sides is real, known evidence.
    assert_eq!(byte_diff(Some(0), Some(0)), ByteDiff::Equal(0));
    assert_eq!(
        ByteDiff::Unknown.label(),
        "大小无法比较（至少一侧未报告字节数）"
    );
    assert_eq!(ByteDiff::Equal(0).label(), "大小一致（0 B）");
    assert_eq!(ByteDiff::LeftLarger(3_072).label(), "左侧大 3.0 KB");
    assert_eq!(ByteDiff::RightLarger(3_072).label(), "右侧大 3.0 KB");
}

#[test]
fn size_cells_print_unknown_as_unknown_not_zero() {
    assert_eq!(bytes_label(None), "大小未知");
    assert_eq!(bytes_label(Some(0)), "0 B");
    assert_eq!(format_size_cell(None), "大小未知");
    assert_eq!(format_size_cell(Some(0)), "0 B（0 字节）");
    assert_eq!(format_size_cell(Some(1_536)), "1.5 KB（1536 字节）");
}

#[test]
fn compare_needs_two_panes_and_one_file_per_pane() {
    let left = target("drive:v1", file("report_v1.pdf", Some(10)));
    let right = target("drive:v2", file("report_final.pdf", Some(12)));

    // Different names are the point of the card, so they still activate.
    let pair = compare_pair_gate(PaneLayout::TwoPane, Some(left.clone()), Some(right.clone()))
        .expect("two files in two panes activate");
    assert_eq!(pair.left, left);
    assert_eq!(pair.right, right);

    // Folders on either side, an empty side, or the single-pane layout do not.
    assert_eq!(
        compare_pair_gate(
            PaneLayout::TwoPane,
            Some(target("drive:v1", folder("v1"))),
            Some(right.clone()),
        ),
        None
    );
    assert_eq!(
        compare_pair_gate(PaneLayout::TwoPane, Some(left.clone()), None),
        None
    );
    assert_eq!(
        compare_pair_gate(PaneLayout::TwoPane, None, Some(right.clone())),
        None
    );
    assert_eq!(
        compare_pair_gate(PaneLayout::Single, Some(left), Some(right)),
        None
    );
}

#[test]
fn session_gate_reads_both_pane_selections_and_ignores_folders() {
    let mut session = two_pane_session(
        vec![folder("v1"), file("report_v1.pdf", Some(10))],
        vec![file("report_final.pdf", Some(12))],
    );
    assert_eq!(session.file_compare_pair(), None, "nothing selected yet");

    click(&mut session, PaneId::Primary, 1);
    click(&mut session, PaneId::Secondary, 0);
    let pair: FileComparePair = session
        .file_compare_pair()
        .expect("one file selected per pane");
    assert_eq!(pair.left.entry.name, "report_v1.pdf");
    assert_eq!(pair.right.entry.name, "report_final.pdf");
    assert_eq!(
        pair.left.path().unwrap().to_string(),
        "drive:v1/report_v1.pdf"
    );

    // A multi-selection is not "exactly one file".
    session.apply(Command::SelectAll {
        pane: PaneId::Primary,
    });
    assert_eq!(session.file_compare_pair(), None);

    // A single folder selection is still not a file.
    click(&mut session, PaneId::Primary, 0);
    assert_eq!(session.file_compare_pair(), None);

    // Single-pane layout keeps both selections but must not activate.
    click(&mut session, PaneId::Primary, 1);
    session.apply(Command::SetPaneLayout(PaneLayout::Single));
    assert_eq!(session.file_compare_pair(), None);
}

#[test]
fn parallel_hash_probe_resolves_only_the_current_epoch() {
    let mut hash = HashCompare::default();
    assert!(hash.state().is_none(), "no probe before the first click");
    assert!(!hash.is_running());

    let (first, token) = hash.begin();
    assert!(hash.is_running());
    assert!(!hash.cancelling());
    assert_eq!(
        hash_message(hash.state().unwrap()).0,
        "正在并行核对两侧云端哈希（单侧最长 15 秒）…"
    );

    // Asking to cancel flips the shared token both reads hold; the card says so
    // and a late completion from that run must still be applied as cancelled.
    assert!(hash.request_cancel());
    assert!(hash.cancelling());
    assert!(token.load(Ordering::Relaxed));
    assert_eq!(
        hash_message(hash.state().unwrap()).0,
        "正在取消并等待两侧子进程回收…"
    );

    // A second click starts a new epoch; the first run's completion is stale.
    let (second, second_token) = hash.begin();
    assert_ne!(second, first);
    assert!(!hash.finish(first, hashes("SHA-256", "aaa"), hashes("SHA-256", "aaa")));
    assert!(hash.is_running(), "a stale completion changes nothing");

    // The current epoch resolves both sides at once.
    assert!(hash.finish(second, hashes("MD5", "abc"), hashes("md5", "ABC"),));
    assert_eq!(
        hash.state(),
        Some(&HashState::Ready(HashComparison::ContentMatches(
            "MD5".to_owned()
        )))
    );
    assert!(!second_token.load(Ordering::Relaxed));
    assert!(!hash.is_running());
}

#[test]
fn parallel_hash_probe_reports_differing_cancelled_and_timed_out_pairs() {
    let left = |digest: &str| hashes("SHA-256", digest);

    let mut differing = HashCompare::default();
    let (epoch, _) = differing.begin();
    assert!(differing.finish(epoch, left("aaaa"), left("bbbb")));
    assert_eq!(
        differing.state(),
        Some(&HashState::Ready(HashComparison::ContentDiffers(
            "SHA-256".to_owned()
        )))
    );

    // Neither side answered with a checksum: honest "cannot compare", not equal.
    let mut unavailable = HashCompare::default();
    let (epoch, _) = unavailable.begin();
    assert!(unavailable.finish(
        epoch,
        ProbeOutcome::Hashes(BTreeMap::new()),
        ProbeOutcome::Hashes(BTreeMap::new())
    ));
    assert_eq!(
        unavailable.state(),
        Some(&HashState::Ready(HashComparison::NoCommonAlgorithm))
    );

    // One side cancelled while the other answered → cancelled, never "identical".
    let mut cancelled = HashCompare::default();
    let (epoch, token) = cancelled.begin();
    token.store(true, Ordering::Relaxed);
    assert!(cancelled.finish(epoch, left("aaaa"), ProbeOutcome::Cancelled));
    assert_eq!(cancelled.state(), Some(&HashState::Cancelled));

    // 15-second budget exceeded on one side → a retryable failure.
    let mut timed_out = HashCompare::default();
    let (epoch, _) = timed_out.begin();
    assert!(timed_out.finish(epoch, ProbeOutcome::TimedOut, left("aaaa")));
    assert_eq!(
        timed_out.state(),
        Some(&HashState::Failed("核对超时；请稍后重试"))
    );

    // A read error is reported as a failure, not as a mismatch.
    let mut failed = HashCompare::default();
    let (epoch, _) = failed.begin();
    assert!(failed.finish(epoch, ProbeOutcome::Failed, left("aaaa")));
    assert!(matches!(failed.state(), Some(HashState::Failed(_))));
}

#[test]
fn closing_the_card_cancels_both_media_reads_through_one_shared_token() {
    let media = MediaCancel::new();
    // `probe_media(0)` and `probe_media(1)` each spawn with a clone of this
    // token, so one flip has to reach both columns.
    let left_read = media.token();
    let right_read = media.token();
    assert!(
        Arc::ptr_eq(&left_read, &right_read),
        "one shared token per card"
    );
    assert!(!media.is_cancelled());
    assert!(!left_read.load(Ordering::Relaxed));
    assert!(!right_read.load(Ordering::Relaxed));

    // Closing the card drops the sheet, which drops this token owner.
    drop(media);
    assert!(
        left_read.load(Ordering::Relaxed),
        "Drop must cancel the left bounded head read"
    );
    assert!(
        right_read.load(Ordering::Relaxed),
        "Drop must cancel the right bounded head read"
    );

    // The token a closed card left behind skips any further head read outright.
    let path = CloudPath::parse("drive:photos/pic.png").unwrap();
    assert!(read_media_head("pic.png", &path, &left_read).is_none());
}

#[test]
fn an_already_cancelled_token_skips_the_media_head() {
    let live = AtomicBool::new(false);
    assert!(should_read_media_head("pic.png", &live));
    assert!(
        should_read_media_head("clip.MP4", &live),
        "extension is case-insensitive"
    );
    // Two text files are the whole point of the card and issue no request.
    assert!(!should_read_media_head("notes.txt", &live));
    assert!(!should_read_media_head("no-extension", &live));

    // A token flipped before the read starts returns without building a client
    // or spawning a child, so the media state never leaves "loading" behind.
    let cancelled = AtomicBool::new(true);
    assert!(!should_read_media_head("pic.png", &cancelled));
    let path = CloudPath::parse("drive:photos/pic.png").unwrap();
    assert!(read_media_head("pic.png", &path, &cancelled).is_none());
}

#[test]
fn a_path_failure_and_a_retry_both_leave_a_finished_verdict() {
    let mut hash = HashCompare::default();
    // An invalid path is reported without spawning anything.
    hash.fail("文件路径无效；无法发起只读核对");
    let (text, finished) = hash_message(hash.state().unwrap());
    assert!(finished);
    assert!(text.contains("文件路径无效"));
    assert!(!hash.is_running());

    // Retrying is allowed from a finished verdict and resolves again.
    let (epoch, _) = hash.begin();
    assert!(hash.is_running());
    assert!(hash.finish(epoch, ProbeOutcome::Failed, ProbeOutcome::Failed));
    let (text, finished) = hash_message(hash.state().unwrap());
    assert!(finished);
    assert!(text.starts_with("无法通过哈希比对（读取失败"));
    assert!(!hash.is_running());
    assert!(!hash.cancelling());
    // Cancelling an already finished verdict is a no-op.
    assert!(!hash.request_cancel());
}
