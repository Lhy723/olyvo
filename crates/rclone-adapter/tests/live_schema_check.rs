use olyvo_rclone::{RcloneClient, RcloneError};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

#[test]
fn installed_rclone_schema_is_accepted_when_available() {
    let client = RcloneClient::new();
    if let Err(failure) = client.version() {
        if matches!(failure, RcloneError::NotFound) {
            eprintln!("skipped: rclone is not available on PATH");
            return;
        }
        panic!("rclone is installed but version() failed: {failure}");
    }

    let catalog = client
        .backend_catalog(Duration::from_secs(30), &AtomicBool::new(false))
        .expect("rclone is installed, so backend_catalog must succeed");
    assert!(!catalog.backends().is_empty());
    assert!(catalog.get("webdav").is_some());
    let webdav = catalog.get("webdav").unwrap();
    assert!(webdav.options.iter().any(|o| o.key == "url" && o.required));
    assert!(
        webdav
            .options
            .iter()
            .any(|o| o.key == "pass" && o.is_password)
    );
    let s3 = catalog.get("s3").unwrap();
    assert!(
        s3.options
            .iter()
            .any(|o| o.key == "secret_access_key" && o.sensitive)
    );
}
