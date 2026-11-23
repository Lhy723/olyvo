//! Bounded, dependency-free media/image header & EXIF parser + preview kind classifier.
//!
//! Operates strictly over small bounded head slices (`<= 64 KiB` from
//! `rclone cat --offset 0 --count 65536`) without downloading entire files or
//! adding unapproved third-party crates.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PreviewKind {
    Image,
    TextCode,
    QuickLookNative,
    Binary,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct MediaMetadata {
    pub dimensions: Option<(u32, u32)>,
    pub camera_make: Option<String>,
    pub camera_model: Option<String>,
    pub taken_at: Option<String>,
    pub exposure: Option<String>,
    pub aperture: Option<String>,
    pub iso: Option<u32>,
    pub focal_length: Option<String>,
    pub gps_coords: Option<String>,
    pub audio_title: Option<String>,
    pub audio_artist: Option<String>,
    pub audio_album: Option<String>,
    pub duration_secs: Option<u64>,
}

impl MediaMetadata {
    pub(crate) fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    pub(crate) fn resolution_label(&self) -> Option<String> {
        self.dimensions.map(|(w, h)| format!("{w} × {h}"))
    }

    pub(crate) fn camera_label(&self) -> Option<String> {
        match (self.camera_make.as_deref(), self.camera_model.as_deref()) {
            (Some(make), Some(model)) => {
                if model
                    .to_ascii_lowercase()
                    .starts_with(&make.to_ascii_lowercase())
                {
                    Some(model.to_owned())
                } else {
                    Some(format!("{make} {model}"))
                }
            }
            (Some(make), None) => Some(make.to_owned()),
            (None, Some(model)) => Some(model.to_owned()),
            (None, None) => None,
        }
    }

    pub(crate) fn shooting_params_label(&self) -> Option<String> {
        let mut parts = Vec::new();
        if let Some(a) = &self.aperture {
            parts.push(a.clone());
        }
        if let Some(e) = &self.exposure {
            parts.push(e.clone());
        }
        if let Some(iso) = self.iso {
            parts.push(format!("ISO {iso}"));
        }
        if let Some(fl) = &self.focal_length {
            parts.push(fl.clone());
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    pub(crate) fn duration_label(&self) -> Option<String> {
        let total = self.duration_secs?;
        let mins = total / 60;
        let secs = total % 60;
        if mins >= 60 {
            let hrs = mins / 60;
            let rem_mins = mins % 60;
            Some(format!("{hrs}:{rem_mins:02}:{secs:02}"))
        } else {
            Some(format!("{mins:02}:{secs:02}"))
        }
    }
}

pub(crate) fn classify_preview_kind(name: &str) -> PreviewKind {
    let ext = name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "tif" | "tiff" | "avif" => {
            PreviewKind::Image
        }
        "md" | "txt" | "json" | "toml" | "yaml" | "yml" | "rs" | "py" | "js" | "ts" | "tsx"
        | "cs" | "jsx" | "go" | "c" | "cpp" | "cc" | "h" | "hpp" | "java" | "kt" | "swift"
        | "sh" | "bash" | "zsh" | "css" | "scss" | "html" | "htm" | "xml" | "svg" | "csv"
        | "tsv" | "log" | "ini" | "conf" | "env" | "sql" | "gitignore" | "lock" => {
            PreviewKind::TextCode
        }
        "pdf" | "mp4" | "mov" | "mkv" | "webm" | "avi" | "mp3" | "wav" | "flac" | "m4a" | "aac"
        | "ogg" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "key" | "rtf" | "heic" => {
            PreviewKind::QuickLookNative
        }
        _ => PreviewKind::Binary,
    }
}

pub(crate) fn supports_header_metadata_probe(name: &str) -> bool {
    let ext = name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "mp3" | "mp4" | "mov" | "m4a"
    )
}

pub(crate) fn parse_media_metadata(name: &str, bytes: &[u8]) -> MediaMetadata {
    let ext = name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default();
    let mut meta = MediaMetadata::default();

    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") || ext == "png" {
        parse_png_ihdr(bytes, &mut meta);
    } else if bytes.starts_with(&[0xFF, 0xD8]) || matches!(ext.as_str(), "jpg" | "jpeg") {
        parse_jpeg(bytes, &mut meta);
    } else if bytes.starts_with(b"GIF8") || ext == "gif" {
        parse_gif(bytes, &mut meta);
    } else if bytes.starts_with(b"RIFF") || ext == "webp" {
        parse_webp(bytes, &mut meta);
    } else if bytes.starts_with(b"BM") || ext == "bmp" {
        parse_bmp(bytes, &mut meta);
    } else if bytes.starts_with(b"ID3") || ext == "mp3" {
        parse_id3v2(bytes, &mut meta);
    } else if matches!(ext.as_str(), "mp4" | "mov" | "m4a") {
        parse_mp4_mvhd(bytes, &mut meta);
    }

    meta
}

fn read_u16(bytes: &[u8], offset: usize, le: bool) -> Option<u16> {
    let slice: [u8; 2] = bytes.get(offset..offset + 2)?.try_into().ok()?;
    Some(if le {
        u16::from_le_bytes(slice)
    } else {
        u16::from_be_bytes(slice)
    })
}

fn read_u32(bytes: &[u8], offset: usize, le: bool) -> Option<u32> {
    let slice: [u8; 4] = bytes.get(offset..offset + 4)?.try_into().ok()?;
    Some(if le {
        u32::from_le_bytes(slice)
    } else {
        u32::from_be_bytes(slice)
    })
}

fn parse_png_ihdr(bytes: &[u8], meta: &mut MediaMetadata) {
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") || bytes.get(12..16) != Some(b"IHDR") {
        return;
    }
    if let (Some(w), Some(h)) = (read_u32(bytes, 16, false), read_u32(bytes, 20, false))
        && w > 0
        && h > 0
    {
        meta.dimensions = Some((w, h));
    }
}

fn parse_gif(bytes: &[u8], meta: &mut MediaMetadata) {
    if !(bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        return;
    }
    if let (Some(w), Some(h)) = (read_u16(bytes, 6, true), read_u16(bytes, 8, true))
        && w > 0
        && h > 0
    {
        meta.dimensions = Some((u32::from(w), u32::from(h)));
    }
}

fn parse_bmp(bytes: &[u8], meta: &mut MediaMetadata) {
    if !bytes.starts_with(b"BM") {
        return;
    }
    let Some(w_raw) = read_u32(bytes, 18, true) else {
        return;
    };
    let Some(h_raw) = read_u32(bytes, 22, true) else {
        return;
    };
    let w = (w_raw as i32).unsigned_abs();
    let h = (h_raw as i32).unsigned_abs();
    if w > 0 && h > 0 {
        meta.dimensions = Some((w, h));
    }
}

fn parse_webp(bytes: &[u8], meta: &mut MediaMetadata) {
    if bytes.get(0..4) != Some(b"RIFF") || bytes.get(8..12) != Some(b"WEBP") {
        return;
    }
    match bytes.get(12..16) {
        Some(b"VP8X") => {
            if let (Some(b), Some(c)) = (bytes.get(24..27), bytes.get(27..30)) {
                let w = (u32::from(b[0]) | (u32::from(b[1]) << 8) | (u32::from(b[2]) << 16)) + 1;
                let h = (u32::from(c[0]) | (u32::from(c[1]) << 8) | (u32::from(c[2]) << 16)) + 1;
                meta.dimensions = Some((w, h));
            }
        }
        Some(b"VP8 ") if bytes.get(23..26) == Some(&[0x9D, 0x01, 0x2A]) => {
            if let (Some(w), Some(h)) = (read_u16(bytes, 26, true), read_u16(bytes, 28, true)) {
                meta.dimensions = Some((u32::from(w & 0x3FFF), u32::from(h & 0x3FFF)));
            }
        }
        Some(b"VP8L") => {
            if let Some(bits) = read_u32(bytes, 21, true) {
                let w = (bits & 0x3FFF) + 1;
                let h = ((bits >> 14) & 0x3FFF) + 1;
                meta.dimensions = Some((w, h));
            }
        }
        _ => {}
    }
}

fn parse_jpeg(bytes: &[u8], meta: &mut MediaMetadata) {
    if !bytes.starts_with(&[0xFF, 0xD8]) {
        return;
    }
    let mut pos = 2_usize;
    while pos + 3 < bytes.len() {
        if bytes[pos] != 0xFF {
            pos += 1;
            continue;
        }
        while pos < bytes.len() && bytes[pos] == 0xFF {
            pos += 1;
        }
        let Some(&marker) = bytes.get(pos) else {
            break;
        };
        pos += 1;
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        if matches!(marker, 0x00 | 0x01 | 0xD0..=0xD7) {
            continue;
        }
        let Some(seg_len) = read_u16(bytes, pos, false) else {
            break;
        };
        let seg_len = usize::from(seg_len);
        if seg_len < 2 || pos + seg_len > bytes.len() {
            break;
        }
        let seg_data = &bytes[pos + 2..pos + seg_len];
        if marker == 0xE1 && seg_data.starts_with(b"Exif\0\0") {
            parse_tiff_exif(&seg_data[6..], meta);
        } else if matches!(
            marker,
            0xC0 | 0xC1
                | 0xC2
                | 0xC3
                | 0xC5
                | 0xC6
                | 0xC7
                | 0xC9
                | 0xCA
                | 0xCB
                | 0xCD
                | 0xCE
                | 0xCF
        ) && meta.dimensions.is_none()
            && let (Some(h), Some(w)) = (read_u16(seg_data, 1, false), read_u16(seg_data, 3, false))
            && w > 0
            && h > 0
        {
            meta.dimensions = Some((u32::from(w), u32::from(h)));
        }
        pos += seg_len;
    }
}

fn parse_tiff_exif(tiff: &[u8], meta: &mut MediaMetadata) {
    let le = match tiff.get(0..2) {
        Some(b"II") => true,
        Some(b"MM") => false,
        _ => return,
    };
    if read_u16(tiff, 2, le) != Some(42) {
        return;
    }
    let Some(ifd0_off) = read_u32(tiff, 4, le).map(|v| v as usize) else {
        return;
    };
    let mut exif_ifd_off = None;
    let mut gps_ifd_off = None;
    parse_ifd(
        tiff,
        ifd0_off,
        le,
        |tag, typ, count, raw_val, val_off| match tag {
            0x010F => meta.camera_make = read_ascii_tag(tiff, typ, count, val_off),
            0x0110 => meta.camera_model = read_ascii_tag(tiff, typ, count, val_off),
            0x8769 => exif_ifd_off = raw_val.map(|v| v as usize),
            0x8825 => gps_ifd_off = raw_val.map(|v| v as usize),
            _ => {}
        },
    );

    if let Some(off) = exif_ifd_off {
        parse_ifd(
            tiff,
            off,
            le,
            |tag, typ, count, raw_val, val_off| match tag {
                0x9003 => meta.taken_at = read_ascii_tag(tiff, typ, count, val_off),
                0x829A => {
                    if let Some((num, den)) = read_rational(tiff, typ, count, val_off, le)
                        && den > 0
                        && num > 0
                    {
                        meta.exposure = Some(if num >= den {
                            let s = num as f64 / den as f64;
                            format!("{s:.1}s")
                        } else {
                            let inv = (den as f64 / num as f64).round() as u32;
                            format!("1/{inv}s")
                        });
                    }
                }
                0x829D => {
                    if let Some((num, den)) = read_rational(tiff, typ, count, val_off, le)
                        && den > 0
                        && num > 0
                    {
                        let f = num as f64 / den as f64;
                        meta.aperture = Some(format!("f/{f:.1}"));
                    }
                }
                0x8827 => {
                    if matches!(typ, 3 | 4) {
                        meta.iso = raw_val;
                    }
                }
                0x920A => {
                    if let Some((num, den)) = read_rational(tiff, typ, count, val_off, le)
                        && den > 0
                        && num > 0
                    {
                        let fl = (num as f64 / den as f64).round() as u32;
                        meta.focal_length = Some(format!("{fl}mm"));
                    }
                }
                _ => {}
            },
        );
    }

    if let Some(off) = gps_ifd_off {
        let mut lat_ref = None;
        let mut lon_ref = None;
        let mut lat = None;
        let mut lon = None;
        parse_ifd(
            tiff,
            off,
            le,
            |tag, typ, count, _raw_val, val_off| match tag {
                1 => lat_ref = read_ascii_tag(tiff, typ, count, val_off),
                2 => lat = read_gps_dms(tiff, typ, count, val_off, le),
                3 => lon_ref = read_ascii_tag(tiff, typ, count, val_off),
                4 => lon = read_gps_dms(tiff, typ, count, val_off, le),
                _ => {}
            },
        );
        if let (Some(lat), Some(lon)) = (lat, lon) {
            let lr = lat_ref.unwrap_or_else(|| "N".into());
            let dr = lon_ref.unwrap_or_else(|| "E".into());
            meta.gps_coords = Some(format!("{lat:.4}° {lr}, {lon:.4}° {dr}"));
        }
    }
}

fn parse_ifd<F>(tiff: &[u8], offset: usize, le: bool, mut visitor: F)
where
    F: FnMut(u16, u16, usize, Option<u32>, usize),
{
    let Some(count) = read_u16(tiff, offset, le).map(usize::from) else {
        return;
    };
    let count = count.min(128);
    let entries_start = offset + 2;
    for i in 0..count {
        let base = entries_start + i * 12;
        if base + 12 > tiff.len() {
            break;
        }
        let Some(tag) = read_u16(tiff, base, le) else {
            break;
        };
        let Some(typ) = read_u16(tiff, base + 2, le) else {
            break;
        };
        let Some(val_count) = read_u32(tiff, base + 4, le).map(|v| v as usize) else {
            break;
        };
        let type_size = match typ {
            1 | 2 | 7 => 1_usize,
            3 => 2,
            4 | 9 => 4,
            5 | 10 => 8,
            _ => continue,
        };
        let byte_len = val_count.saturating_mul(type_size);
        let inline_raw = match typ {
            3 => read_u16(tiff, base + 8, le).map(u32::from),
            4 => read_u32(tiff, base + 8, le),
            _ => None,
        };
        let val_off = if byte_len <= 4 {
            base + 8
        } else if let Some(off) = read_u32(tiff, base + 8, le) {
            off as usize
        } else {
            continue;
        };
        if val_off + byte_len <= tiff.len() {
            visitor(tag, typ, val_count, inline_raw, val_off);
        }
    }
}

fn read_ascii_tag(tiff: &[u8], typ: u16, count: usize, off: usize) -> Option<String> {
    if typ != 2 || count == 0 {
        return None;
    }
    let slice = tiff.get(off..off + count.min(128))?;
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    let s = std::str::from_utf8(&slice[..end]).ok()?.trim();
    (!s.is_empty()).then(|| s.to_owned())
}

fn read_rational(tiff: &[u8], typ: u16, count: usize, off: usize, le: bool) -> Option<(u32, u32)> {
    if typ != 5 || count == 0 {
        return None;
    }
    let num = read_u32(tiff, off, le)?;
    let den = read_u32(tiff, off + 4, le)?;
    Some((num, den))
}

fn read_gps_dms(tiff: &[u8], typ: u16, count: usize, off: usize, le: bool) -> Option<f64> {
    if typ != 5 || count < 3 {
        return None;
    }
    let d_n = read_u32(tiff, off, le)?;
    let d_d = read_u32(tiff, off + 4, le)?;
    let m_n = read_u32(tiff, off + 8, le)?;
    let m_d = read_u32(tiff, off + 12, le)?;
    let s_n = read_u32(tiff, off + 16, le)?;
    let s_d = read_u32(tiff, off + 20, le)?;
    if d_d == 0 || m_d == 0 || s_d == 0 {
        return None;
    }
    Some(
        d_n as f64 / d_d as f64
            + (m_n as f64 / m_d as f64) / 60.0
            + (s_n as f64 / s_d as f64) / 3600.0,
    )
}

fn parse_id3v2(bytes: &[u8], meta: &mut MediaMetadata) {
    if bytes.len() < 10 || !bytes.starts_with(b"ID3") {
        return;
    }
    let size = ((usize::from(bytes[6] & 0x7F)) << 21)
        | ((usize::from(bytes[7] & 0x7F)) << 14)
        | ((usize::from(bytes[8] & 0x7F)) << 7)
        | usize::from(bytes[9] & 0x7F);
    let end = (10 + size).min(bytes.len());
    let mut pos = 10_usize;
    while pos + 10 < end {
        let Some(id) = bytes.get(pos..pos + 4) else {
            break;
        };
        if id == [0, 0, 0, 0] {
            break;
        }
        let Some(frame_len) = read_u32(bytes, pos + 4, false).map(|v| v as usize) else {
            break;
        };
        pos += 10;
        if frame_len == 0 || pos + frame_len > end {
            break;
        }
        let payload = &bytes[pos..pos + frame_len];
        if matches!(id, b"TIT2" | b"TPE1" | b"TALB")
            && let Some(text) = decode_id3_text(payload)
        {
            match id {
                b"TIT2" => meta.audio_title = Some(text),
                b"TPE1" => meta.audio_artist = Some(text),
                b"TALB" => meta.audio_album = Some(text),
                _ => {}
            }
        }
        pos += frame_len;
    }
}

fn decode_id3_text(payload: &[u8]) -> Option<String> {
    let (&enc, body) = payload.split_first()?;
    let trimmed = body
        .iter()
        .rposition(|&b| b != 0)
        .map_or(&[][..], |idx| &body[..=idx]);
    let text = match enc {
        0 | 3 => String::from_utf8_lossy(trimmed).trim().to_owned(),
        _ => return None,
    };
    (!text.is_empty()).then_some(text)
}

fn parse_mp4_mvhd(bytes: &[u8], meta: &mut MediaMetadata) {
    let Some(idx) = bytes.windows(4).position(|w| w == b"mvhd") else {
        return;
    };
    let box_body = idx + 4;
    let Some(&version) = bytes.get(box_body) else {
        return;
    };
    if version == 0 {
        if let (Some(scale), Some(dur)) = (
            read_u32(bytes, box_body + 12, false),
            read_u32(bytes, box_body + 16, false),
        ) && scale > 0
        {
            meta.duration_secs = Some(u64::from(dur / scale));
        }
    } else if version == 1
        && let (Some(scale), Some(hi), Some(lo)) = (
            read_u32(bytes, box_body + 20, false),
            read_u32(bytes, box_body + 24, false),
            read_u32(bytes, box_body + 28, false),
        )
        && scale > 0
    {
        let dur = (u64::from(hi) << 32) | u64::from(lo);
        meta.duration_secs = Some(dur / u64::from(scale));
    }
}

#[cfg(test)]
mod tests {
    use super::{PreviewKind, classify_preview_kind, parse_media_metadata};

    #[test]
    fn classifies_preview_kinds_by_extension() {
        assert_eq!(classify_preview_kind("photo.JPG"), PreviewKind::Image);
        assert_eq!(classify_preview_kind("README.md"), PreviewKind::TextCode);
        assert_eq!(classify_preview_kind("Cargo.toml"), PreviewKind::TextCode);
        // C# sources are code, not opaque binaries (found in GUI acceptance).
        assert_eq!(
            classify_preview_kind("Play_control.cs"),
            PreviewKind::TextCode
        );
        assert_eq!(classify_preview_kind("play.CS"), PreviewKind::TextCode);
        assert_eq!(
            classify_preview_kind("deck.pdf"),
            PreviewKind::QuickLookNative
        );
        assert_eq!(
            classify_preview_kind("movie.mp4"),
            PreviewKind::QuickLookNative
        );
        assert_eq!(classify_preview_kind("archive.tar.gz"), PreviewKind::Binary);
    }

    #[test]
    fn parses_png_dimensions() {
        let mut png = Vec::from(*b"\x89PNG\r\n\x1a\n");
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&1920u32.to_be_bytes());
        png.extend_from_slice(&1080u32.to_be_bytes());
        let meta = parse_media_metadata("shot.png", &png);
        assert_eq!(meta.dimensions, Some((1920, 1080)));
        assert_eq!(meta.resolution_label().as_deref(), Some("1920 × 1080"));
    }

    #[test]
    fn parses_jpeg_dimensions_and_exif_fields() {
        // Minimal little-endian TIFF payload with Make, Model, and ExifIFD (DateTimeOriginal + ISO).
        let mut tiff = Vec::new();
        tiff.extend_from_slice(b"II");
        tiff.extend_from_slice(&42u16.to_le_bytes());
        tiff.extend_from_slice(&8u32.to_le_bytes()); // IFD0 at 8

        // IFD0: 3 entries at offset 8 -> 2 + 36 + 4 = 42 bytes -> ends at offset 50
        tiff.extend_from_slice(&3u16.to_le_bytes());
        // Tag 0x010F Make ("Apple\0", len 6 at offset 50)
        tiff.extend_from_slice(&0x010Fu16.to_le_bytes());
        tiff.extend_from_slice(&2u16.to_le_bytes());
        tiff.extend_from_slice(&6u32.to_le_bytes());
        tiff.extend_from_slice(&50u32.to_le_bytes());
        // Tag 0x0110 Model ("iPhone 15\0", len 10 at offset 56)
        tiff.extend_from_slice(&0x0110u16.to_le_bytes());
        tiff.extend_from_slice(&2u16.to_le_bytes());
        tiff.extend_from_slice(&10u32.to_le_bytes());
        tiff.extend_from_slice(&56u32.to_le_bytes());
        // Tag 0x8769 ExifIFD at offset 66
        tiff.extend_from_slice(&0x8769u16.to_le_bytes());
        tiff.extend_from_slice(&4u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&66u32.to_le_bytes());
        tiff.extend_from_slice(&0u32.to_le_bytes()); // next IFD

        tiff.extend_from_slice(b"Apple\0"); // 50..56
        tiff.extend_from_slice(b"iPhone 15\0"); // 56..66

        // ExifIFD at 66: 2 entries -> 2 + 24 + 4 = 30 -> ends at 96
        tiff.extend_from_slice(&2u16.to_le_bytes());
        // DateTimeOriginal 0x9003 ("2026:11:20 10:15:00\0", len 20 at offset 96)
        tiff.extend_from_slice(&0x9003u16.to_le_bytes());
        tiff.extend_from_slice(&2u16.to_le_bytes());
        tiff.extend_from_slice(&20u32.to_le_bytes());
        tiff.extend_from_slice(&96u32.to_le_bytes());
        // ISOSpeedRatings 0x8827 (SHORT 1, inline 100)
        tiff.extend_from_slice(&0x8827u16.to_le_bytes());
        tiff.extend_from_slice(&3u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&100u32.to_le_bytes());
        tiff.extend_from_slice(&0u32.to_le_bytes());
        tiff.extend_from_slice(b"2026:11:20 10:15:00\0");

        let mut jpg = vec![0xFF, 0xD8];
        // APP1 Exif
        jpg.extend_from_slice(&[0xFF, 0xE1]);
        let app1_len = (2 + 6 + tiff.len()) as u16;
        jpg.extend_from_slice(&app1_len.to_be_bytes());
        jpg.extend_from_slice(b"Exif\0\0");
        jpg.extend_from_slice(&tiff);
        // SOF0 4032x3024 (length 11 = 2 len bytes + 1 precision + 2 height + 2 width + 1 comps + 3*1)
        jpg.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x0B, 8]);
        jpg.extend_from_slice(&3024u16.to_be_bytes());
        jpg.extend_from_slice(&4032u16.to_be_bytes());
        jpg.extend_from_slice(&[1, 1, 0x11, 0]);
        jpg.extend_from_slice(&[0xFF, 0xD9]);

        let meta = parse_media_metadata("trip.jpg", &jpg);
        assert_eq!(meta.dimensions, Some((4032, 3024)));
        assert_eq!(meta.camera_label().as_deref(), Some("Apple iPhone 15"));
        assert_eq!(meta.taken_at.as_deref(), Some("2026:11:20 10:15:00"));
        assert_eq!(meta.iso, Some(100));
    }

    #[test]
    fn handles_malformed_or_truncated_headers_safely() {
        assert!(parse_media_metadata("bad.jpg", b"\xFF\xD8\xFF\xE1\x00\x02Exif").is_empty());
        assert!(parse_media_metadata("bad.png", b"\x89PNG").is_empty());
        assert!(parse_media_metadata("bad.mp4", b"ftypisom\x00\x00mvhd").is_empty());
    }
}
