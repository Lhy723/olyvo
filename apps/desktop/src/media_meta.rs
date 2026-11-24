//! Bounded, dependency-free media/image header & EXIF parser + preview kind classifier.
//!
//! Operates strictly over small bounded head slices (`<= 64 KiB` from
//! `rclone cat --offset 0 --count 65536`) without downloading entire files or
//! adding unapproved third-party crates.
//!
//! Every field is evidence from those bytes and nothing else: a container or
//! codec is only ever filled in from a magic number, an ISO-BMFF brand or an
//! index/`stsd` fourcc that was actually read. The preview card prints `未知`
//! for `None`; nothing here guesses from a file extension alone.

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
    /// Container proven by the magic bytes / ISO-BMFF `ftyp` brand
    /// (`PNG`, `JPEG`, `WebP`, `WAV`, `MP4`, `QuickTime`, …).
    pub container: Option<String>,
    /// Video codec proven by an `stsd` sample-description fourcc.
    pub video_codec: Option<String>,
    /// Audio codec proven by an `stsd` fourcc or a RIFF `fmt ` tag.
    pub audio_codec: Option<String>,
}

impl MediaMetadata {
    /// Whether the card would show anything beyond the container/codec hints.
    ///
    /// A container or codec on its own is not "metadata worth a card": the
    /// preview already names the media kind, and the info card is rendered for
    /// images/audio/video regardless, so treating hints as emptiness would only
    /// flip unrelated call sites.
    pub(crate) fn is_empty(&self) -> bool {
        self.dimensions.is_none()
            && self.camera_make.is_none()
            && self.camera_model.is_none()
            && self.taken_at.is_none()
            && self.exposure.is_none()
            && self.aperture.is_none()
            && self.iso.is_none()
            && self.focal_length.is_none()
            && self.gps_coords.is_none()
            && self.audio_title.is_none()
            && self.audio_artist.is_none()
            && self.audio_album.is_none()
            && self.duration_secs.is_none()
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

/// What the preview card prints for a field the header could not prove.
pub(crate) const UNKNOWN_MEDIA_VALUE: &str = "未知";

/// Which media card (if any) applies to a file, decided by extension so a
/// video and its poster frame never share the same row set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MediaInfoKind {
    Image,
    Video,
    Audio,
    Other,
}

pub(crate) fn media_info_kind(name: &str) -> MediaInfoKind {
    let ext = file_extension(name);
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "tif" | "tiff" | "avif" | "heic"
        | "heif" => MediaInfoKind::Image,
        "mp4" | "mov" | "m4v" | "mkv" | "webm" | "avi" | "wmv" | "flv" | "mpg" | "mpeg" => {
            MediaInfoKind::Video
        }
        "mp3" | "wav" | "flac" | "m4a" | "aac" | "ogg" | "oga" | "opus" | "aiff" | "aif"
        | "wma" => MediaInfoKind::Audio,
        _ => MediaInfoKind::Other,
    }
}

/// The preview sheet's media card as display rows.
///
/// Only rows that mean something for the kind are listed, and *every* row is
/// rendered: an unproven value becomes [`UNKNOWN_MEDIA_VALUE`] rather than a
/// silently dropped row or a plausible-looking guess.
pub(crate) fn media_info_rows(name: &str, meta: &MediaMetadata) -> Vec<(&'static str, String)> {
    fn known(value: Option<String>) -> String {
        value.unwrap_or_else(|| UNKNOWN_MEDIA_VALUE.to_owned())
    }
    let mut rows = Vec::new();
    match media_info_kind(name) {
        MediaInfoKind::Image => {
            rows.push(("分辨率", known(meta.resolution_label())));
            rows.push(("编码", known(meta.container.clone())));
        }
        MediaInfoKind::Video => {
            rows.push(("分辨率", known(meta.resolution_label())));
            rows.push(("时长", known(meta.duration_label())));
            rows.push(("容器", known(meta.container.clone())));
            rows.push(("视频编码", known(meta.video_codec.clone())));
            rows.push(("音频编码", known(meta.audio_codec.clone())));
        }
        MediaInfoKind::Audio => {
            rows.push(("时长", known(meta.duration_label())));
            rows.push(("容器", known(meta.container.clone())));
            rows.push(("音频编码", known(meta.audio_codec.clone())));
        }
        MediaInfoKind::Other => {}
    }
    rows
}

pub(crate) fn classify_preview_kind(name: &str) -> PreviewKind {
    let ext = file_extension(name);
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
    let ext = file_extension(name);
    matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "mp3" | "mp4" | "mov" | "m4a" | "wav"
    )
}

fn file_extension(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default()
}

/// Parses a bounded head slice into evidence-only metadata.
///
/// Branches are magic-number driven; the extension only decides which parser
/// may *look* at the bytes, and every parser re-checks the magic itself. A file
/// whose header is missing therefore yields `None` (rendered `未知`) instead of
/// an extension-derived claim.
pub(crate) fn parse_media_metadata(name: &str, bytes: &[u8]) -> MediaMetadata {
    let ext = file_extension(name);
    let mut meta = MediaMetadata::default();

    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") || ext == "png" {
        meta.container = magic_container(bytes);
        parse_png_ihdr(bytes, &mut meta);
    } else if bytes.starts_with(&[0xFF, 0xD8]) || matches!(ext.as_str(), "jpg" | "jpeg") {
        meta.container = magic_container(bytes);
        parse_jpeg(bytes, &mut meta);
    } else if bytes.starts_with(b"GIF8") || ext == "gif" {
        meta.container = magic_container(bytes);
        parse_gif(bytes, &mut meta);
    } else if bytes.starts_with(b"RIFF") || ext == "webp" {
        meta.container = magic_container(bytes);
        if bytes.get(8..12) == Some(b"WEBP") {
            parse_webp(bytes, &mut meta);
        } else {
            parse_wav(bytes, &mut meta);
        }
    } else if bytes.starts_with(b"BM") || ext == "bmp" {
        meta.container = magic_container(bytes);
        parse_bmp(bytes, &mut meta);
    } else if bytes.starts_with(b"ID3") || ext == "mp3" {
        parse_id3v2(bytes, &mut meta);
    } else if bytes.get(4..8) == Some(b"ftyp") || matches!(ext.as_str(), "mp4" | "mov" | "m4a") {
        parse_iso_bmff(bytes, &mut meta);
    } else {
        meta.container = magic_container(bytes);
    }

    meta
}

/// Container named by the magic bytes alone, or `None` when they are not
/// recognised. Extensions never contribute here.
fn magic_container(bytes: &[u8]) -> Option<String> {
    let label = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "PNG"
    } else if bytes.starts_with(&[0xFF, 0xD8]) {
        "JPEG"
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        "GIF"
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        "WebP"
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WAVE") {
        "WAV"
    } else if bytes.starts_with(b"BM") {
        "BMP"
    } else if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
        "TIFF"
    } else if bytes.get(4..8) == Some(b"ftyp") {
        return bytes
            .get(8..12)
            .and_then(iso_bmff_brand_label)
            .map(str::to_owned);
    } else {
        return None;
    };
    Some(label.to_owned())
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

/// Largest number of `stsd` boxes one head slice is allowed to contribute.
const ISO_BMFF_MAX_STSD: usize = 8;

/// ISO base media files (`mp4`/`mov`/`m4a`/`heic`): container from `ftyp`,
/// duration from `mvhd`, and codec hints from the first sample descriptions.
fn parse_iso_bmff(bytes: &[u8], meta: &mut MediaMetadata) {
    // The container needs the `ftyp` magic; the extension alone never names it.
    if bytes.get(4..8) == Some(b"ftyp") {
        meta.container = Some(
            bytes
                .get(8..12)
                .and_then(iso_bmff_brand_label)
                .unwrap_or("ISO-BMFF")
                .to_owned(),
        );
    }
    parse_mp4_mvhd(bytes, meta);
    parse_iso_bmff_codecs(bytes, meta);
}

/// Brand → human container name. Unknown brands fall back to `ISO-BMFF`.
fn iso_bmff_brand_label(brand: &[u8]) -> Option<&'static str> {
    match brand {
        b"isom" | b"iso2" | b"iso4" | b"iso5" | b"iso6" | b"mp41" | b"mp42" | b"dash" | b"MSNV"
        | b"M4V " | b"avc1" => Some("MP4"),
        b"qt  " => Some("QuickTime"),
        b"M4A " | b"M4B " | b"M4P " => Some("M4A"),
        b"heic" | b"heix" | b"hevc" | b"hevx" | b"mif1" | b"msf1" => Some("HEIF/HEIC"),
        _ => None,
    }
}

/// Codec kind named by one sample-description fourcc.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CodecKind {
    Video,
    Audio,
}

/// `stsd` sample-description fourcc → what that fourcc actually means.
///
/// The fourcc is quoted next to the friendly name so the card stays verifiable:
/// an entry that is not in this table is reported as `未知`, never mapped by
/// guesswork (a `.mp4` is not assumed to be H.264, and `mp4a` stays the generic
/// MPEG-4 audio entry rather than a confident "AAC").
fn codec_label(fourcc: &[u8; 4]) -> Option<(CodecKind, &'static str)> {
    match fourcc {
        b"avc1" | b"avc3" => Some((CodecKind::Video, "H.264 (avc)")),
        b"hvc1" | b"hev1" => Some((CodecKind::Video, "H.265 (hevc)")),
        b"av01" => Some((CodecKind::Video, "AV1 (av01)")),
        b"vp09" => Some((CodecKind::Video, "VP9 (vp09)")),
        b"vp08" => Some((CodecKind::Video, "VP8 (vp08)")),
        b"mp4v" => Some((CodecKind::Video, "MPEG-4 Visual (mp4v)")),
        b"mp4a" => Some((CodecKind::Audio, "MPEG-4 Audio (mp4a)")),
        b"ac-3" => Some((CodecKind::Audio, "AC-3")),
        b"ec-3" => Some((CodecKind::Audio, "E-AC-3")),
        b"alac" => Some((CodecKind::Audio, "ALAC")),
        b"Opus" => Some((CodecKind::Audio, "Opus")),
        b"fLaC" => Some((CodecKind::Audio, "FLAC")),
        b"twos" | b"sowt" => Some((CodecKind::Audio, "PCM")),
        b"samr" => Some((CodecKind::Audio, "AMR (samr)")),
        _ => None,
    }
}

/// Walks the head slice for `stsd` boxes and records the first video/audio
/// sample description of each kind. Bounded by [`ISO_BMFF_MAX_STSD`] and by the
/// 64 KiB slice the caller already trimmed.
fn parse_iso_bmff_codecs(bytes: &[u8], meta: &mut MediaMetadata) {
    let mut search_from = 0_usize;
    let mut seen = 0_usize;
    while seen < ISO_BMFF_MAX_STSD {
        let Some(rel) = bytes
            .get(search_from..)
            .and_then(|slice| slice.windows(4).position(|w| w == b"stsd"))
        else {
            return;
        };
        let idx = search_from + rel;
        // `[size:4][stsd:4][version+flags:4][entry_count:4][entry_size:4][format:4]`
        if let Some(fourcc) = bytes
            .get(idx + 16..idx + 20)
            .and_then(|slice| <[u8; 4]>::try_from(slice).ok())
            && let Some((kind, label)) = codec_label(&fourcc)
        {
            match kind {
                CodecKind::Video if meta.video_codec.is_none() => {
                    meta.video_codec = Some(label.to_owned());
                }
                CodecKind::Audio if meta.audio_codec.is_none() => {
                    meta.audio_codec = Some(label.to_owned());
                }
                _ => {}
            }
        }
        search_from = idx + 4;
        seen += 1;
    }
}

/// Longest chunk count a RIFF `WAVE` header may walk before giving up.
const WAV_MAX_CHUNKS: usize = 64;

/// RIFF `WAVE`: audio codec from the `fmt ` tag, duration from
/// `data bytes / byte rate`. Both need real header evidence; a truncated head
/// leaves the field `None` so the card prints `未知`.
fn parse_wav(bytes: &[u8], meta: &mut MediaMetadata) {
    if bytes.get(0..4) != Some(b"RIFF") || bytes.get(8..12) != Some(b"WAVE") {
        return;
    }
    let mut byte_rate = None;
    let mut data_bytes = None;
    let mut pos = 12_usize;
    for _ in 0..WAV_MAX_CHUNKS {
        if pos + 8 > bytes.len() {
            break;
        }
        let id = &bytes[pos..pos + 4];
        let Some(size) = read_u32(bytes, pos + 4, true).map(|v| v as usize) else {
            break;
        };
        let body = pos + 8;
        match id {
            b"fmt " => {
                if let Some(tag) = read_u16(bytes, body, true) {
                    meta.audio_codec = wav_format_label(tag);
                }
                byte_rate = read_u32(bytes, body + 8, true).filter(|rate| *rate > 0);
            }
            b"data" => data_bytes = Some(size as u64),
            _ => {}
        }
        // Chunks are word-aligned; `size` is the payload length, not the header.
        pos = body + size + (size & 1);
    }
    if let (Some(rate), Some(len)) = (byte_rate, data_bytes) {
        meta.duration_secs = Some(len / u64::from(rate));
    }
}

/// RIFF `fmt ` format tag → codec name. Unknown tags stay `None`.
fn wav_format_label(tag: u16) -> Option<String> {
    let label = match tag {
        0x0001 => "PCM",
        0x0003 => "IEEE float PCM",
        0x0006 => "A-law",
        0x0007 => "µ-law",
        0x0011 => "IMA ADPCM",
        0x0055 => "MPEG audio",
        0xFFFE => "WAVE_FORMAT_EXTENSIBLE",
        _ => return None,
    };
    Some(format!("{label} (fmt {tag:#06x})"))
}

#[cfg(test)]
mod tests {
    use super::{
        MediaMetadata, PreviewKind, UNKNOWN_MEDIA_VALUE, classify_preview_kind, media_info_rows,
        parse_media_metadata,
    };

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

    /// `[size][type][version+flags][entry_count][entry_size][format]` — the
    /// fourcc lands 16 bytes after the `stsd` type field.
    fn push_stsd(bytes: &mut Vec<u8>, fourcc: &[u8; 4]) {
        bytes.extend_from_slice(&28u32.to_be_bytes());
        bytes.extend_from_slice(b"stsd");
        bytes.extend_from_slice(&0u32.to_be_bytes());
        bytes.extend_from_slice(&1u32.to_be_bytes());
        bytes.extend_from_slice(&24u32.to_be_bytes());
        bytes.extend_from_slice(fourcc);
    }

    fn mp4_head(timescale: u32, duration: u32, fourccs: &[&[u8; 4]]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&16u32.to_be_bytes());
        bytes.extend_from_slice(b"ftyp");
        bytes.extend_from_slice(b"isom");
        bytes.extend_from_slice(b"isom");
        // `mvhd` v0: version+flags, created, modified, timescale, duration.
        bytes.extend_from_slice(&108u32.to_be_bytes());
        bytes.extend_from_slice(b"mvhd");
        bytes.extend_from_slice(&0u32.to_be_bytes());
        bytes.extend_from_slice(&0u32.to_be_bytes());
        bytes.extend_from_slice(&0u32.to_be_bytes());
        bytes.extend_from_slice(&timescale.to_be_bytes());
        bytes.extend_from_slice(&duration.to_be_bytes());
        for fourcc in fourccs {
            push_stsd(&mut bytes, fourcc);
        }
        bytes
    }

    #[test]
    fn reports_container_codec_and_duration_from_real_headers() {
        let video = mp4_head(600, 1200, &[b"avc1", b"mp4a"]);
        let meta = parse_media_metadata("clip.mp4", &video);
        assert_eq!(meta.container.as_deref(), Some("MP4"));
        assert_eq!(meta.duration_label().as_deref(), Some("00:02"));
        assert_eq!(meta.video_codec.as_deref(), Some("H.264 (avc)"));
        assert_eq!(meta.audio_codec.as_deref(), Some("MPEG-4 Audio (mp4a)"));

        let mut wav = Vec::from(*b"RIFF");
        wav.extend_from_slice(&0u32.to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&2u16.to_le_bytes()); // channels
        wav.extend_from_slice(&44_100u32.to_le_bytes()); // sample rate
        wav.extend_from_slice(&176_400u32.to_le_bytes()); // byte rate
        wav.extend_from_slice(&4u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&352_800u32.to_le_bytes());
        let meta = parse_media_metadata("voice.WAV", &wav);
        assert_eq!(meta.container.as_deref(), Some("WAV"));
        assert_eq!(meta.duration_label().as_deref(), Some("00:02"));
        assert_eq!(meta.audio_codec.as_deref(), Some("PCM (fmt 0x0001)"));
        assert_eq!(meta.video_codec, None);
    }

    #[test]
    fn unmapped_or_missing_headers_stay_unknown_never_guessed() {
        // A fourcc the table does not know is reported as nothing at all.
        let mut bytes = mp4_head(600, 1200, &[b"zzzz"]);
        let meta = parse_media_metadata("clip.mp4", &bytes);
        assert_eq!(meta.video_codec, None);
        assert_eq!(meta.audio_codec, None);
        // Truncating the head to the `ftyp` brand keeps the container but drops
        // every value that needed bytes we no longer have.
        bytes.truncate(12);
        let meta = parse_media_metadata("clip.mp4", &bytes);
        assert_eq!(meta.container.as_deref(), Some("MP4"));
        assert_eq!(meta.duration_secs, None);
        // An extension alone never invents a container or codec.
        assert_eq!(parse_media_metadata("clip.mp4", b"").container, None);
        assert_eq!(parse_media_metadata("photo.png", b"").container, None);
    }

    #[test]
    fn media_info_rows_name_every_unknown_value() {
        let empty = MediaMetadata::default();
        let rows = media_info_rows("photo.png", &empty);
        assert_eq!(
            rows,
            vec![
                ("分辨率", UNKNOWN_MEDIA_VALUE.to_owned()),
                ("编码", UNKNOWN_MEDIA_VALUE.to_owned()),
            ]
        );
        let rows = media_info_rows("clip.mp4", &empty);
        assert_eq!(
            rows.iter().map(|(label, _)| *label).collect::<Vec<_>>(),
            vec!["分辨率", "时长", "容器", "视频编码", "音频编码"]
        );
        assert!(rows.iter().all(|(_, value)| value == UNKNOWN_MEDIA_VALUE));

        let meta = MediaMetadata {
            container: Some("MP4".to_owned()),
            ..MediaMetadata::default()
        };
        let rows = media_info_rows("clip.mp4", &meta);
        assert_eq!(rows[2], ("容器", "MP4".to_owned()));
        assert_eq!(rows[1], ("时长", UNKNOWN_MEDIA_VALUE.to_owned()));
        assert!(media_info_rows("archive.tar.gz", &meta).is_empty());
    }
}
