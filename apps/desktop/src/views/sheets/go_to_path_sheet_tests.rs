// Explicit imports only: the parent module glob-imports `gpui_kit::*`, which
// brings in GPUI's `test` macro and would shadow the standard `#[test]`.
use super::{
    GoToPathError, MAX_CANDIDATES, PathCandidate, candidate_step, completion_value,
    connected_remote_names, go_to_path_candidates, highlight_wash, resolve_go_to_path,
};
use crate::session::{ProbeStatus, RemoteSource, SidebarRemote};
use crate::theme::palette::Palette;
use olyvo_domain::{CloudEntry, CloudPath};
use std::collections::HashMap;

fn remotes(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

fn dir(name: &str) -> CloudEntry {
    CloudEntry {
        name: name.to_owned(),
        is_dir: true,
        bytes: None,
        mime_type: None,
        modified_at: None,
    }
}

fn file(name: &str) -> CloudEntry {
    CloudEntry {
        is_dir: false,
        bytes: Some(12),
        ..dir(name)
    }
}

/// Stands in for `DirListingCache::peek`, so the completion rules are testable
/// without a store or a single `rclone` call.
fn cache(pairs: &[(&str, Vec<CloudEntry>)]) -> HashMap<CloudPath, Vec<CloudEntry>> {
    pairs
        .iter()
        .map(|(path, entries)| (CloudPath::parse(path).expect("test path"), entries.clone()))
        .collect()
}

#[test]
fn absolute_paths_are_taken_verbatim_from_the_grammar() {
    let active = CloudPath::parse("drive:album").expect("active");
    let known = remotes(&["drive", "app/nas"]);

    assert_eq!(
        resolve_go_to_path("drive:docs/2024/", Some(&active), &known),
        Ok(CloudPath::parse("drive:docs/2024").expect("valid"))
    );
    // The app-owned prefix stays part of the remote key.
    assert_eq!(
        resolve_go_to_path("app/nas:photos", Some(&active), &known),
        Ok(CloudPath::parse("app/nas:photos").expect("valid"))
    );
    assert_eq!(
        resolve_go_to_path("  drive:  ", Some(&active), &known),
        Ok(CloudPath::parse("drive:").expect("root"))
    );
}

#[test]
fn relative_paths_resolve_against_the_current_remote_root() {
    let active = CloudPath::parse("drive:album/2024").expect("active");
    let known = remotes(&["drive"]);

    assert_eq!(
        resolve_go_to_path("docs/2024", Some(&active), &known),
        Ok(CloudPath::parse("drive:docs/2024").expect("valid"))
    );
    // A leading slash only names the remote root; it is not an absolute path.
    assert_eq!(
        resolve_go_to_path("/docs", Some(&active), &known),
        Ok(CloudPath::parse("drive:docs").expect("valid"))
    );
    assert_eq!(
        resolve_go_to_path("/", Some(&active), &known),
        Ok(CloudPath::parse("drive:").expect("root"))
    );
    // The app-owned key resolves to the same `app/…` remote it was opened from.
    let app_owned = CloudPath::parse("app/nas:share").expect("active");
    assert_eq!(
        resolve_go_to_path("media", Some(&app_owned), &remotes(&["app/nas"])),
        Ok(CloudPath::parse("app/nas:media").expect("valid"))
    );
}

#[test]
fn illegal_input_is_refused_before_any_navigation() {
    let active = CloudPath::parse("drive:album").expect("active");
    let known = remotes(&["drive"]);

    assert_eq!(
        resolve_go_to_path("   ", Some(&active), &known),
        Err(GoToPathError::Empty)
    );
    // `CloudPath::parse` rejects local-like absolute paths…
    assert_eq!(
        resolve_go_to_path("drive:/etc/passwd", Some(&active), &known),
        Err(GoToPathError::InvalidPath)
    );
    // …traversal…
    assert_eq!(
        resolve_go_to_path("drive:docs/../secret", Some(&active), &known),
        Err(GoToPathError::InvalidPath)
    );
    assert_eq!(
        resolve_go_to_path("docs/../../secret", Some(&active), &known),
        Err(GoToPathError::InvalidPath)
    );
    // …backslashes…
    assert_eq!(
        resolve_go_to_path("drive:docs\\x", Some(&active), &known),
        Err(GoToPathError::InvalidPath)
    );
    // …and the remote-name grammar.
    assert_eq!(
        resolve_go_to_path("bad remote:docs", Some(&active), &known),
        Err(GoToPathError::UnknownRemote)
    );
    assert_eq!(
        resolve_go_to_path("-flag:docs", Some(&active), &known),
        Err(GoToPathError::InvalidRemote)
    );
    // A typo'd remote is refused here instead of by a failing listing.
    assert_eq!(
        resolve_go_to_path("driv:docs", Some(&active), &known),
        Err(GoToPathError::UnknownRemote)
    );
    // The relative form needs a remote to resolve against.
    assert_eq!(
        resolve_go_to_path("docs", None, &known),
        Err(GoToPathError::NoActiveRemote)
    );
}

#[test]
fn cache_candidates_complete_subdirectories_and_keep_the_input_form() {
    let cached = cache(&[
        ("drive:", vec![dir("docs"), dir("media"), file("notes.txt")]),
        (
            "drive:docs",
            vec![dir("2024"), dir("drafts"), file("readme.md")],
        ),
    ]);
    let lookup = |path: &CloudPath| cached.get(path).cloned();
    let active = CloudPath::parse("drive:album").expect("active");
    let known = remotes(&["drive", "backup"]);

    // Absolute form: values stay absolute, files never appear.
    assert_eq!(
        go_to_path_candidates("drive:doc", Some(&active), &known, lookup),
        vec![PathCandidate {
            value: "drive:docs".to_owned(),
            is_remote: false,
        }]
    );
    // Deeper directories complete from the cached listing of their parent.
    assert_eq!(
        go_to_path_candidates("drive:docs/2", Some(&active), &known, lookup),
        vec![PathCandidate {
            value: "drive:docs/2024".to_owned(),
            is_remote: false,
        }]
    );
    // Relative form: values stay relative to the remote root.
    assert_eq!(
        go_to_path_candidates("doc", Some(&active), &known, lookup),
        vec![PathCandidate {
            value: "docs".to_owned(),
            is_remote: false,
        }]
    );
    // With nothing cached for that directory the input still offers remotes.
    assert_eq!(
        go_to_path_candidates("bac", Some(&active), &known, lookup),
        vec![PathCandidate {
            value: "backup:".to_owned(),
            is_remote: true,
        }]
    );
    // A cold cache completes nothing rather than starting a listing.
    assert!(
        go_to_path_candidates("drive:unknown/", Some(&active), &known, lookup).is_empty(),
        "an uncached directory must not invent candidates"
    );
}

#[test]
fn candidate_list_is_capped() {
    let entries: Vec<CloudEntry> = (0..MAX_CANDIDATES + 4)
        .map(|index| dir(&format!("dir{index}")))
        .collect();
    let cached = cache(&[("drive:", entries)]);
    let lookup = |path: &CloudPath| cached.get(path).cloned();
    let known = remotes(&["drive", "backup"]);

    let candidates = go_to_path_candidates(
        "drive:d",
        Some(&CloudPath::parse("drive:a").expect("active")),
        &known,
        lookup,
    );
    assert_eq!(candidates.len(), MAX_CANDIDATES);
}

#[test]
fn only_connected_remotes_are_completed() {
    let remote = |name: &str, status: ProbeStatus| SidebarRemote {
        raw_name: name.to_owned(),
        display_name: name.to_owned(),
        backend: None,
        source: RemoteSource::Imported,
        probe_status: status,
        is_app_owned: false,
    };

    assert_eq!(
        connected_remote_names(&[
            remote("drive", ProbeStatus::Connected),
            remote("flaky", ProbeStatus::Failed),
            remote("fresh", ProbeStatus::Unprobed),
        ]),
        remotes(&["drive"])
    );
    // No probe evidence at all keeps the configured list so the sheet is not
    // empty on a session that has not verified anything yet.
    assert_eq!(
        connected_remote_names(&[remote("fresh", ProbeStatus::Unprobed)]),
        remotes(&["fresh"])
    );
}

#[test]
fn keyboard_candidate_steps_wrap_and_empty_lists_stay_unselected() {
    assert_eq!(candidate_step(None, 3, true), Some(0));
    assert_eq!(candidate_step(None, 3, false), Some(2));
    assert_eq!(candidate_step(Some(0), 3, false), Some(2));
    assert_eq!(candidate_step(Some(2), 3, true), Some(0));
    assert_eq!(candidate_step(Some(1), 0, true), None);
}

#[test]
fn tab_completion_appends_a_slash_to_directories_but_not_remote_roots() {
    assert_eq!(
        completion_value(&PathCandidate {
            value: "drive:docs".to_owned(),
            is_remote: false,
        }),
        "drive:docs/"
    );
    assert_eq!(
        completion_value(&PathCandidate {
            value: "drive:".to_owned(),
            is_remote: true,
        }),
        "drive:"
    );
}

#[test]
fn highlight_wash_fades_the_selected_tint_without_travelling_through_black() {
    for is_dark in [true, false] {
        let palette = Palette::for_mode(is_dark);
        let washed = highlight_wash(true, &palette);
        let clear = highlight_wash(false, &palette);

        // The highlighted end is exactly the existing selection tint, so adding
        // the transition cannot change how the arrow-key row reads today.
        assert_eq!(washed, palette.selected_bg);
        // Both ends keep that tint's hue: interpolating toward
        // `transparent_black` would darken the row halfway through the fade.
        assert_eq!((clear.h, clear.s, clear.l), (washed.h, washed.s, washed.l));
        assert_eq!(clear.a, 0.0);
        assert!(washed.a > 0.0);
    }
}

#[test]
fn unsafe_cache_entries_never_become_joined_candidates() {
    let cached = cache(&[(
        "drive:",
        vec![
            dir("safe"),
            dir(".."),
            dir("nested/path"),
            dir("back\\slash"),
        ],
    )]);
    let lookup = |path: &CloudPath| cached.get(path).cloned();
    let candidates = go_to_path_candidates(
        "drive:",
        Some(&CloudPath::parse("drive:a").expect("active")),
        &remotes(&["drive"]),
        lookup,
    );
    assert_eq!(
        candidates,
        vec![PathCandidate {
            value: "drive:safe".to_owned(),
            is_remote: false,
        }]
    );
}
