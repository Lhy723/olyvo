//! Desktop-side composition for the adapter's on-demand hash probe. Views
//! never construct rclone commands themselves.

use olyvo_domain::CloudPath;
use olyvo_rclone::{FileFingerprint, RcloneClient, RcloneFailure};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

pub(crate) const FINGERPRINT_TIMEOUT: Duration = Duration::from_secs(15);

pub(crate) fn probe_file_fingerprint(
    path: &CloudPath,
    cancel: &AtomicBool,
) -> Result<FileFingerprint, RcloneFailure> {
    if cancel.load(Ordering::Relaxed) {
        return Err(RcloneFailure::Cancelled);
    }
    let client = if path.is_app_owned() {
        let data_dir = olyvo_journal::default_data_dir().ok_or(RcloneFailure::Io(
            std::io::Error::other("missing data directory"),
        ))?;
        let owned = olyvo_rclone::AppOwnedConfigPath::new(data_dir)
            .map_err(|_| RcloneFailure::InvalidResponse)?;
        RcloneClient::new().with_app_config(owned)
    } else {
        RcloneClient::new()
    };
    client.probe_file_hashes_cancellable(path, FINGERPRINT_TIMEOUT, cancel)
}
