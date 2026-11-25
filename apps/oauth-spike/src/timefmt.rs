/// Formats a Unix timestamp as an RFC 3339 UTC instant, e.g.
/// `2026-11-15T12:34:56Z`. rclone needs a real expiry, not a far-future one.
pub fn format_rfc3339(unix_seconds: u64) -> String {
    olyvo_domain::format_unix_utc(unix_seconds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_known_instants() {
        assert_eq!(format_rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_rfc3339(1_735_689_600), "2025-01-01T00:00:00Z");
        assert_eq!(format_rfc3339(1_709_164_800), "2024-02-29T00:00:00Z");
        assert_eq!(
            format_rfc3339(1_735_689_600 + 3_661),
            "2025-01-01T01:01:01Z"
        );
    }
}
