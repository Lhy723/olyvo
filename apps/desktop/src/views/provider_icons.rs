//! App-wide brand marks for cloud providers.
//!
//! gpui-kit's bundled Lucide set has no brand glyphs, so managed
//! OAuth accounts and common rclone backends used to show the same generic
//! cloud icon. These marks are embedded SVG bytes so no extra asset source
//! registration is needed.
//!
//! Sources: Iconify collection `logos` (Google Drive, OneDrive, Dropbox,
//! Microsoft Azure, Google Cloud) and collection `simple-icons` (Box,
//! Nextcloud, MEGA, iCloud Drive, Proton Drive, Seafile, Zoho, Backblaze B2,
//! Google Photos), both published under CC0 1.0. Each asset is stored
//! verbatim and has no scripts, foreignObject or external references. Tints
//! keep at least 3:1 contrast on both light and dark surface colors.

use crate::models::accounts_model::AccountProvider;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::{Hsla, Styled, rgb};

const GOOGLE_DRIVE: &[u8] = include_bytes!("../../assets/provider-icons/google-drive.svg");
const ONEDRIVE: &[u8] = include_bytes!("../../assets/provider-icons/onedrive.svg");
const DROPBOX: &[u8] = include_bytes!("../../assets/provider-icons/dropbox.svg");
const BOX: &[u8] = include_bytes!("../../assets/provider-icons/box.svg");
const NEXTCLOUD: &[u8] = include_bytes!("../../assets/provider-icons/nextcloud.svg");
const MEGA: &[u8] = include_bytes!("../../assets/provider-icons/mega.svg");
const ICLOUD_DRIVE: &[u8] = include_bytes!("../../assets/provider-icons/iclouddrive.svg");
const PROTON_DRIVE: &[u8] = include_bytes!("../../assets/provider-icons/protondrive.svg");
const SEAFILE: &[u8] = include_bytes!("../../assets/provider-icons/seafile.svg");
const ZOHO: &[u8] = include_bytes!("../../assets/provider-icons/zoho.svg");
const BACKBLAZE: &[u8] = include_bytes!("../../assets/provider-icons/backblaze.svg");
const GOOGLE_PHOTOS: &[u8] = include_bytes!("../../assets/provider-icons/google-photos.svg");
const MICROSOFT_AZURE: &[u8] = include_bytes!("../../assets/provider-icons/microsoft-azure.svg");
const GOOGLE_CLOUD: &[u8] = include_bytes!("../../assets/provider-icons/google-cloud.svg");

const BOX_COLOR: u32 = 0x1C78D8;
const NEXTCLOUD_COLOR: u32 = 0x0082C9;
const MEGA_COLOR: u32 = 0xD9272E;
const ICLOUD_DRIVE_COLOR: u32 = 0x2F8CEC;
const PROTON_DRIVE_COLOR: u32 = 0xEB508D;
const SEAFILE_COLOR: u32 = 0xD96A00;
const ZOHO_COLOR: u32 = 0xE42527;
const BACKBLAZE_COLOR: u32 = 0xE21E29;
const GOOGLE_PHOTOS_COLOR: u32 = 0x4285F4;
const MICROSOFT_AZURE_COLOR: u32 = 0x0078D4;
const GOOGLE_CLOUD_COLOR: u32 = 0x4285F4;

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
        "drive" | "googledrive" | "google_drive" | "google-drive" | "google" => {
            Some(AccountProvider::Google)
        }
        "onedrive" => Some(AccountProvider::OneDrive),
        "dropbox" => Some(AccountProvider::Dropbox),
        _ => None,
    }
}

/// Brand asset and tint color for a non-OAuth rclone backend. Names are
/// matched after trimming and lowercasing so sidebar labels and config
/// identifiers share the same mark.
fn brand_spec(backend: &str) -> Option<(&'static [u8], Hsla)> {
    let (data, color): (&'static [u8], Hsla) = match backend.trim().to_ascii_lowercase().as_str() {
        "box" => (BOX, rgb(BOX_COLOR).into()),
        "nextcloud" => (NEXTCLOUD, rgb(NEXTCLOUD_COLOR).into()),
        "mega" => (MEGA, rgb(MEGA_COLOR).into()),
        "iclouddrive" => (ICLOUD_DRIVE, rgb(ICLOUD_DRIVE_COLOR).into()),
        "protondrive" => (PROTON_DRIVE, rgb(PROTON_DRIVE_COLOR).into()),
        "seafile" => (SEAFILE, rgb(SEAFILE_COLOR).into()),
        "zoho" => (ZOHO, rgb(ZOHO_COLOR).into()),
        "b2" => (BACKBLAZE, rgb(BACKBLAZE_COLOR).into()),
        "google photos" | "gphotos" | "googlephotos" => {
            (GOOGLE_PHOTOS, rgb(GOOGLE_PHOTOS_COLOR).into())
        }
        "azureblob" | "azurefiles" => (MICROSOFT_AZURE, rgb(MICROSOFT_AZURE_COLOR).into()),
        "google cloud storage" | "google-cloud-storage" | "gcs" => {
            (GOOGLE_CLOUD, rgb(GOOGLE_CLOUD_COLOR).into())
        }
        _ => return None,
    };
    Some((data, color))
}

fn brand_mark(backend: &str) -> Option<Icon> {
    brand_spec(backend).map(|(data, color)| Icon::default().data(data).text_color(color))
}

/// Brand or type icon for a rclone backend name. None means the caller
/// should fall back to the remote-source icon.
pub(crate) fn backend_icon(backend: &str) -> Option<Icon> {
    if let Some(provider) = provider_for_backend(backend) {
        return Some(provider_icon(provider));
    }
    if let Some(icon) = brand_mark(backend) {
        return Some(icon);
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

    const BRAND_ASSETS: [(&str, &[u8]); 14] = [
        ("google-drive", GOOGLE_DRIVE),
        ("onedrive", ONEDRIVE),
        ("dropbox", DROPBOX),
        ("box", BOX),
        ("nextcloud", NEXTCLOUD),
        ("mega", MEGA),
        ("iclouddrive", ICLOUD_DRIVE),
        ("protondrive", PROTON_DRIVE),
        ("seafile", SEAFILE),
        ("zoho", ZOHO),
        ("backblaze", BACKBLAZE),
        ("google-photos", GOOGLE_PHOTOS),
        ("microsoft-azure", MICROSOFT_AZURE),
        ("google-cloud", GOOGLE_CLOUD),
    ];

    const NEW_BRAND_TINTS: [(&str, u32); 11] = [
        ("box", BOX_COLOR),
        ("nextcloud", NEXTCLOUD_COLOR),
        ("mega", MEGA_COLOR),
        ("iclouddrive", ICLOUD_DRIVE_COLOR),
        ("protondrive", PROTON_DRIVE_COLOR),
        ("seafile", SEAFILE_COLOR),
        ("zoho", ZOHO_COLOR),
        ("b2", BACKBLAZE_COLOR),
        ("google photos", GOOGLE_PHOTOS_COLOR),
        ("microsoft azure", MICROSOFT_AZURE_COLOR),
        ("google cloud storage", GOOGLE_CLOUD_COLOR),
    ];

    /// Linearizes one 8-bit sRGB channel per WCAG 2.x.
    fn linear_channel(channel: u8) -> f64 {
        let c = f64::from(channel) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }

    /// WCAG relative luminance: 0.2126 R + 0.7152 G + 0.0722 B of linear sRGB.
    fn relative_luminance(hex: u32) -> f64 {
        0.2126 * linear_channel((hex >> 16) as u8)
            + 0.7152 * linear_channel((hex >> 8) as u8)
            + 0.0722 * linear_channel(hex as u8)
    }

    /// WCAG contrast ratio: (L_lighter + 0.05) / (L_darker + 0.05).
    fn contrast_ratio(a: u32, b: u32) -> f64 {
        let (la, lb) = (relative_luminance(a), relative_luminance(b));
        let (lighter, darker) = if la >= lb { (la, lb) } else { (lb, la) };
        (lighter + 0.05) / (darker + 0.05)
    }

    #[test]
    fn new_brand_tints_meet_3_to_1_contrast_on_light_and_dark_surfaces() {
        const LIGHT_SURFACES: [u32; 2] = [0xFFFFFF, 0xF6F7F9];
        const DARK_SURFACES: [u32; 2] = [0x1B1C20, 0x23252B];
        for (name, color) in NEW_BRAND_TINTS {
            for surface in LIGHT_SURFACES {
                let ratio = contrast_ratio(color, surface);
                assert!(
                    ratio >= 3.0,
                    "{name} #{color:06X} on light #{surface:06X}: {ratio:.2}"
                );
            }
            for surface in DARK_SURFACES {
                let ratio = contrast_ratio(color, surface);
                assert!(
                    ratio >= 3.0,
                    "{name} #{color:06X} on dark #{surface:06X}: {ratio:.2}"
                );
            }
        }
    }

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
    fn managed_google_provider_name_maps_to_google_drive_mark() {
        // `SidebarRemote.backend` for managed accounts is `AccountProvider::as_str()`.
        assert_eq!(
            provider_for_backend(AccountProvider::Google.as_str()),
            Some(AccountProvider::Google)
        );
        assert_eq!(
            provider_for_backend(" Google "),
            Some(AccountProvider::Google)
        );
        assert!(backend_icon("google").is_some());
        assert_eq!(
            provider_for_backend("onedrive"),
            Some(AccountProvider::OneDrive)
        );
        assert_eq!(
            provider_for_backend("dropbox"),
            Some(AccountProvider::Dropbox)
        );
        assert!(backend_icon("onedrive").is_some());
        assert!(backend_icon("dropbox").is_some());
    }

    #[test]
    fn provider_for_backend_stays_limited_to_oauth_providers() {
        for backend in [
            "box",
            "nextcloud",
            "mega",
            "iclouddrive",
            "protondrive",
            "seafile",
            "zoho",
            "b2",
            "google photos",
            "azureblob",
            "google cloud storage",
        ] {
            assert_eq!(provider_for_backend(backend), None, "{backend}");
        }
    }

    #[test]
    fn all_brand_assets_are_embedded_and_unique() {
        for (name, bytes) in BRAND_ASSETS {
            let svg = std::str::from_utf8(bytes).unwrap();
            assert!(svg.trim_start().starts_with("<svg"), "{name}");
            assert!(svg.trim_end().ends_with("</svg>"), "{name}");
            let lower = svg.to_ascii_lowercase();
            for forbidden in [
                "<script",
                "foreignobject",
                "xlink:href",
                "<image",
                "https://",
            ] {
                assert!(!lower.contains(forbidden), "{name} contains {forbidden}");
            }
        }
        for (i, (name_a, a)) in BRAND_ASSETS.iter().enumerate() {
            for (name_b, b) in BRAND_ASSETS.iter().skip(i + 1) {
                assert_ne!(a, b, "{name_a} duplicates {name_b}");
            }
        }
        assert!(!backend_icon("webdav").is_none());
    }

    #[test]
    fn branded_backends_map_case_insensitively_with_trimming() {
        let cases: [(&str, &str, u32); 16] = [
            ("box", "box", 0x1C78D8),
            ("  Box  ", "box", 0x1C78D8),
            ("nextcloud", "nextcloud", 0x0082C9),
            ("NextCloud", "nextcloud", 0x0082C9),
            ("mega", "mega", 0xD9272E),
            ("MEGA", "mega", 0xD9272E),
            ("iclouddrive", "iclouddrive", 0x2F8CEC),
            ("ICloudDrive ", "iclouddrive", 0x2F8CEC),
            ("protondrive", "protondrive", 0xEB508D),
            ("ProtonDrive", "protondrive", 0xEB508D),
            ("seafile", "seafile", 0xD96A00),
            ("SeaFile", "seafile", 0xD96A00),
            ("zoho", "zoho", 0xE42527),
            (" ZOHO ", "zoho", 0xE42527),
            ("b2", "backblaze", 0xE21E29),
            ("B2", "backblaze", 0xE21E29),
        ];
        for (input, expected_name, color) in cases {
            let (data, hsla) = brand_spec(input).unwrap_or_else(|| panic!("{input} unmapped"));
            let expected = BRAND_ASSETS
                .iter()
                .find(|(name, _)| *name == expected_name)
                .unwrap()
                .1;
            assert_eq!(data, expected, "{input}");
            assert_eq!(hsla, rgb(color).into(), "{input}");
            assert!(backend_icon(input).is_some(), "{input}");
        }
    }

    #[test]
    fn aliases_cover_google_photos_azure_and_cloud_storage() {
        let aliases: [(&[&str], &str, u32); 3] = [
            (
                &[
                    "google photos",
                    "Google Photos",
                    "googlephotos",
                    "gphotos",
                    "GPhotos",
                ],
                "google-photos",
                0x4285F4,
            ),
            (
                &["azureblob", "AzureBlob", "azurefiles", "AzureFiles"],
                "microsoft-azure",
                0x0078D4,
            ),
            (
                &[
                    "google cloud storage",
                    "Google Cloud Storage",
                    "google-cloud-storage",
                    "gcs",
                    "GCS",
                ],
                "google-cloud",
                0x4285F4,
            ),
        ];
        for (names, expected_name, color) in aliases {
            let expected = BRAND_ASSETS
                .iter()
                .find(|(name, _)| *name == expected_name)
                .unwrap()
                .1;
            for name in names {
                let (data, hsla) = brand_spec(name).unwrap_or_else(|| panic!("{name} unmapped"));
                assert_eq!(data, expected, "{name}");
                assert_eq!(hsla, rgb(color).into(), "{name}");
                assert!(backend_icon(name).is_some(), "{name}");
            }
        }
    }

    #[test]
    fn generic_and_unknown_backends_keep_their_fallbacks() {
        for backend in ["webdav", "s3", "ftp", "sftp", "local", "crypt", "alias"] {
            assert!(backend_icon(backend).is_some(), "{backend}");
            assert!(brand_spec(backend).is_none(), "{backend}");
        }
        for backend in ["", "unknown", "not-a-backend"] {
            assert!(backend_icon(backend).is_none(), "{backend}");
        }
        assert_eq!(provider_for_backend("drive"), Some(AccountProvider::Google));
        assert!(brand_spec("drive").is_none());
        assert!(brand_spec("onedrive").is_none());
        assert!(brand_spec("dropbox").is_none());
    }
}
