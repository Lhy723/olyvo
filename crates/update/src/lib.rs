//! Olyvo in-app update primitives: versions, signed feed verification,
//! staged bundle validation and the transactional install helper.

pub mod bundle;
pub mod feed;
pub mod install;
pub mod version;

pub use bundle::{
    AppBundleInfo, BUNDLE_ID, BundleError, extract_verified_bundle, inspect_app_bundle,
    validate_archive_entries,
};
pub use feed::{
    FeedError, TRUSTED_UPDATE_PUBLIC_KEY, UpdateDecision, UpdateManifest, UpdateTarget,
    load_signed_feed, load_trusted_feed, parse_manifest, sha256_file, sha256_hex, verify_archive,
    verify_signed_feed,
};
pub use install::{
    ApplyOptions, InstallError, InstallRequest, NoticeOutcome, RESULT_NOTICE_FILE,
    UPDATE_APPLY_ARG, UPDATE_CONFIRM_ARG, UpdateResultNotice, apply_update, take_notice,
    write_install_request,
};
pub use version::Version;

use std::path::{Path, PathBuf};

/// The feed target key for this executable, or None on an unsupported OS/arch.
pub const fn update_target() -> Option<&'static str> {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some("macos-aarch64")
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        Some("macos-x86_64")
    } else {
        None
    }
}

/// Find the .app bundle that contains an executable path.
pub fn app_bundle_from_executable(exe: &Path) -> Option<PathBuf> {
    exe.ancestors()
        .find(|ancestor| ancestor.extension().is_some_and(|ext| ext == "app"))
        .map(Path::to_path_buf)
}

/// The version compiled into this binary.
pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
