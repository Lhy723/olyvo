//! App-wide brand marks for cloud providers.
//!
//! gpui-kit's bundled Lucide set has no brand glyphs, so every managed
//! OAuth account used to show the same generic cloud icon. These marks are
//! embedded SVG bytes (from the Iconify `logos` set) so no extra asset
//! source registration is needed.

use crate::models::accounts_model::AccountProvider;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::{Hsla, Styled, rgb};

const GOOGLE_DRIVE: &[u8] = include_bytes!("../../assets/provider-icons/google-drive.svg");
const ONEDRIVE: &[u8] = include_bytes!("../../assets/provider-icons/onedrive.svg");
const DROPBOX: &[u8] = include_bytes!("../../assets/provider-icons/dropbox.svg");

/// Brand mark for a managed OAuth provider.
///
/// GPUI paints an SVG as a mask tinted by the inherited text color, so a
/// multi-color source would come out all white. Tint each brand glyph with
/// its own primary color instead.
pub(crate) fn provider_icon(provider: AccountProvider) -> Icon {
    let (data, color): (&[u8], Hsla) = match provider {
        AccountProvider::Google => (GOOGLE_DRIVE, rgb(0x4285F4).into()),
        AccountProvider::OneDrive => (ONEDRIVE, rgb(0x0078D4).into()),
        AccountProvider::Dropbox => (DROPBOX, rgb(0x0061FF).into()),
    };
    Icon::default().data(data).text_color(color)
}

/// Maps an rclone backend name to its managed OAuth provider, if any.
pub(crate) fn provider_for_backend(backend: &str) -> Option<AccountProvider> {
    match backend.trim().to_ascii_lowercase().as_str() {
        "drive" | "googledrive" | "google_drive" | "google-drive" => Some(AccountProvider::Google),
        "onedrive" => Some(AccountProvider::OneDrive),
        "dropbox" => Some(AccountProvider::Dropbox),
        _ => None,
    }
}

/// Brand or type icon for a rclone backend name. None means the caller
/// should fall back to the remote-source icon.
pub(crate) fn backend_icon(backend: &str) -> Option<Icon> {
    if let Some(provider) = provider_for_backend(backend) {
        return Some(provider_icon(provider));
    }
    match backend.trim().to_ascii_lowercase().as_str() {
        "webdav" => Some(Icon::new(IconName::Globe)),
        "s3" => Some(Icon::new(IconName::Database)),
        "ftp" | "sftp" => Some(Icon::new(IconName::Server)),
        "local" => Some(Icon::new(IconName::Folder)),
        "crypt" => Some(Icon::new(IconName::Lock)),
        "alias" => Some(Icon::new(IconName::SquareArrowOutUpRight)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_backends_are_recognised_case_insensitively() {
        assert_eq!(provider_for_backend("drive"), Some(AccountProvider::Google));
        assert_eq!(
            provider_for_backend("OneDrive"),
            Some(AccountProvider::OneDrive)
        );
        assert_eq!(
            provider_for_backend("DROPBOX"),
            Some(AccountProvider::Dropbox)
        );
        assert_eq!(provider_for_backend("webdav"), None);
    }

    #[test]
    fn all_three_brand_assets_are_embedded() {
        for bytes in [GOOGLE_DRIVE, ONEDRIVE, DROPBOX] {
            assert!(std::str::from_utf8(bytes).unwrap().contains("<svg"));
        }
        assert_ne!(GOOGLE_DRIVE, ONEDRIVE);
        assert!(!backend_icon("webdav").is_none());
    }
}
