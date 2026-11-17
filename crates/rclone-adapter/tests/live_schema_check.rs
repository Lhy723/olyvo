use olyvo_rclone::RcloneClient;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

#[test]
fn installed_rclone_schema_is_accepted_when_available() {
    let Ok(catalog) =
        RcloneClient::new().backend_catalog(Duration::from_secs(30), &AtomicBool::new(false))
    else {
        eprintln!("skipped: rclone is not available on PATH");
        return;
    };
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
