//! Tests for `infra::temp_hygiene`. Explicit imports only: a glob would shadow
//! `#[test]` with GPUI's re-exported macro.

use super::{TempHygieneOutcome, encoded_pid, sweep_with};
#[cfg(unix)]
use super::{is_owned_by_current_user, pid_is_dead};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Clean, unique base directory under the system temp dir. Its own name is not
/// an Olyvo prefix, so nothing here can collide with the sweep's matcher.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "olyvo-hygiene-fixture-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("fixture dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn dead_for(victim_pid: u32) -> impl Fn(u32) -> bool {
    move |pid| pid == victim_pid
}

fn scratch(base: &Path, name: &str) -> PathBuf {
    let path = base.join(name);
    fs::create_dir_all(&path).expect("scratch dir");
    path
}

#[test]
fn a_dead_pid_directory_is_removed_and_measured() {
    let dir = TempDir::new("dead");
    let victim = scratch(dir.path(), "olyvo-thumb-unit-424242-1700000000000000000");
    fs::write(victim.join("thumb.jpg"), [7_u8; 9]).expect("payload");

    let outcome = sweep_with(dir.path(), 1, dead_for(424242), |_| true);

    assert_eq!(outcome.removed_dirs, 1);
    assert_eq!(outcome.freed_bytes, 9);
    assert!(!victim.exists(), "the dead-PID leftover must be gone");
}

#[test]
fn a_live_pid_directory_is_never_removed() {
    let dir = TempDir::new("live");
    let victim = scratch(dir.path(), "olyvo-download-1700000000000-424242-run-1");
    fs::write(victim.join("partial.bin"), b"partial").expect("payload");

    let outcome = sweep_with(dir.path(), 1, |_| false, |_| true);

    assert_eq!(outcome, TempHygieneOutcome::default());
    assert!(victim.exists(), "a live owner's directory must survive");
}

#[test]
fn the_current_process_directory_is_never_removed() {
    let dir = TempDir::new("current");
    let pid = std::process::id();
    let victim = scratch(
        dir.path(),
        &format!("olyvo-preview-{pid}-1700000000000000000"),
    );

    // Even a probe that wrongly claims "dead" must lose to the PID guard.
    let outcome = sweep_with(dir.path(), pid, |_| true, |_| true);

    assert_eq!(outcome, TempHygieneOutcome::default());
    assert!(victim.exists());
}

#[test]
fn a_non_olyvo_prefix_is_never_touched() {
    let dir = TempDir::new("prefix");
    let kept = [
        "olyvo-thumbnail-424242-1",
        "olyvo-thumbs-424242",
        "olyvo-preview",
        "olyvo-unrelated-424242-1",
        "notes-424242-1700000000000000000",
    ];
    for name in kept {
        scratch(dir.path(), name);
    }

    let outcome = sweep_with(dir.path(), 1, |_| true, |_| true);

    assert_eq!(outcome, TempHygieneOutcome::default());
    for name in kept {
        assert!(dir.path().join(name).exists(), "{name} must survive");
    }
}

#[test]
fn a_prefixed_regular_file_is_left_alone() {
    let dir = TempDir::new("regular-file");
    let file = dir.path().join("olyvo-preview-424242-1700000000000000000");
    fs::write(&file, b"not a directory").expect("file");

    let outcome = sweep_with(dir.path(), 1, |_| true, |_| true);

    assert_eq!(outcome, TempHygieneOutcome::default());
    assert!(file.exists());
}

#[test]
fn only_direct_children_of_the_temp_root_are_scanned() {
    let dir = TempDir::new("nested");
    let nested = scratch(dir.path(), "holder/olyvo-thumb-424242-1");

    let outcome = sweep_with(dir.path(), 1, |_| true, |_| true);

    assert_eq!(outcome, TempHygieneOutcome::default());
    assert!(nested.exists());
}

#[cfg(unix)]
#[test]
fn a_prefixed_symlink_is_neither_followed_nor_removed() {
    let dir = TempDir::new("symlink");
    let target = scratch(dir.path(), "real-target");
    fs::write(target.join("keep.txt"), b"keep").expect("payload");
    let link = dir.path().join("olyvo-preview-424242-1700000000000000000");
    std::os::unix::fs::symlink(&target, &link).expect("symlink");

    let outcome = sweep_with(dir.path(), 1, |_| true, |_| true);

    assert_eq!(outcome, TempHygieneOutcome::default());
    let meta = fs::symlink_metadata(&link).expect("link still there");
    assert!(meta.file_type().is_symlink(), "the link itself was removed");
    assert!(target.join("keep.txt").exists(), "the target was touched");
}

#[cfg(unix)]
#[test]
fn freed_bytes_ignore_symlinked_files_inside_the_directory() {
    let dir = TempDir::new("sizes");
    let outside = dir.path().join("outside.bin");
    fs::write(&outside, [0_u8; 4096]).expect("outside file");
    let victim = scratch(dir.path(), "olyvo-thumb-424242-1700000000000000000");
    fs::write(victim.join("real.bin"), [0_u8; 5]).expect("real file");
    std::os::unix::fs::symlink(&outside, victim.join("link.bin")).expect("symlink");

    let outcome = sweep_with(dir.path(), 1, dead_for(424242), |_| true);

    assert_eq!(outcome.removed_dirs, 1);
    assert_eq!(outcome.freed_bytes, 5, "the link target was counted");
}

#[test]
fn a_directory_not_owned_by_the_current_user_is_kept() {
    let dir = TempDir::new("ownership");
    let victim = scratch(dir.path(), "olyvo-thumb-424242-1700000000000000000");

    let outcome = sweep_with(dir.path(), 1, |_| true, |_| false);

    assert_eq!(outcome, TempHygieneOutcome::default());
    assert!(victim.exists(), "another user's directory must survive");
}

#[test]
fn a_missing_temp_root_is_a_no_op() {
    let dir = TempDir::new("missing");
    let absent = dir.path().join("never-created");

    assert_eq!(
        sweep_with(&absent, 1, |_| true, |_| true),
        TempHygieneOutcome::default()
    );
}

#[test]
fn the_encoded_pid_is_parsed_strictly() {
    for (name, expected) in [
        ("olyvo-download-1700000000000-424242-run-3", Some(424242)),
        ("olyvo-preview-424242-1700000000000000000", Some(424242)),
        (
            "olyvo-preview-rotate-424242-1700000000000000000",
            Some(424242),
        ),
        ("olyvo-thumb-424242-1700000000000000000", Some(424242)),
        ("olyvo-thumb-small-424242-1700000000000000000", Some(424242)),
        ("olyvo-thumb-424242", Some(424242)),
        ("olyvo-download-1700000000000-424242-run-", None),
        ("olyvo-download-1700000000000-run-3", None),
        ("olyvo-download-later-424242-run-3", None),
        ("olyvo-preview-rotate-nonce", None),
        ("olyvo-preview-0-1700000000000000000", None),
        ("olyvo-preview-5000000000-1700000000000000000", None),
        ("olyvo-thumbnail-1-2", None),
        ("unrelated-424242-1700000000000000000", None),
    ] {
        assert_eq!(encoded_pid(name), expected, "{name}");
    }
}

#[cfg(unix)]
#[test]
fn the_real_guards_read_the_live_process_and_filesystem() {
    let dir = TempDir::new("real-guards");
    let meta = fs::symlink_metadata(dir.path()).expect("metadata");
    assert!(is_owned_by_current_user(&meta));
    assert!(!pid_is_dead(std::process::id()));
    // Beyond any kernel's PID ceiling: `kill(pid, 0)` must report `ESRCH`.
    assert!(pid_is_dead(1_000_000_000));
}
