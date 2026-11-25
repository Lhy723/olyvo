//! Deterministic, transport-neutral formatting shared by the desktop, CLI and
//! provider adapters. This module uses only `std`; it performs no I/O other
//! than reading the wall clock in [`now_unix_secs`].

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Howard Hinnant's `civil_from_days`: days since 1970-01-01 to a Gregorian
/// `(year, month, day)` without a timezone or leap-second table.
pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_prime + 2) / 5 + 1) as u32;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// Formats Unix seconds as `YYYY-MM-DDTHH:MM:SSZ`.
pub fn format_unix_utc(seconds: u64) -> String {
    format_utc_parts((seconds / 86_400) as i64, seconds % 86_400)
}

/// Formats signed Unix seconds as `YYYY-MM-DDTHH:MM:SSZ`.
///
/// Unlike truncating division, Euclidean division keeps pre-epoch values in
/// their correct UTC day (for example `-1` is `1969-12-31T23:59:59Z`).
pub fn format_unix_utc_signed(seconds: i64) -> String {
    format_utc_parts(
        seconds.div_euclid(86_400),
        seconds.rem_euclid(86_400) as u64,
    )
}

/// Formats signed Unix seconds as `YYYY-MM-DD HH:MM UTC`, with minute
/// precision, for search results and other compact UTC labels.
pub fn format_unix_utc_minute(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    let remainder = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        remainder / 3_600,
        (remainder % 3_600) / 60
    )
}

fn format_utc_parts(days: i64, seconds_of_day: u64) -> String {
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        seconds_of_day / 3_600,
        (seconds_of_day % 3_600) / 60,
        seconds_of_day % 60
    )
}

/// Formats bytes with binary scaling and the desktop's existing labels:
/// bytes below 1024 are `N B`; larger values use `KB`, `MB`, `GB` or `TB`
/// with one decimal place.
pub fn format_bytes_human(bytes: u64) -> String {
    format_scaled_bytes(bytes, &["KB", "MB", "GB", "TB"])
}

/// Formats bytes with the CLI's existing `B`/`KB`/`MB`/`GB` contract. Values
/// at or above 1 TiB remain in GB rather than introducing a new unit.
pub fn format_bytes_human_up_to_gb(bytes: u64) -> String {
    format_scaled_bytes(bytes, &["KB", "MB", "GB"])
}

fn format_scaled_bytes(bytes: u64, units: &[&str]) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.;
    let mut unit = 0;
    while value >= 1024. && unit + 1 < units.len() {
        value /= 1024.;
        unit += 1;
    }
    format!("{value:.1} {}", units[unit])
}

/// Formats bytes for diagnostics with IEC labels: `N B`, one decimal for KiB
/// and MiB, and two decimals for GiB. Values above 1 GiB stay in GiB.
pub fn format_bytes_iec(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    let value = bytes as f64;
    if value < KIB {
        format!("{bytes} B")
    } else if value < KIB * KIB {
        format!("{:.1} KiB", value / KIB)
    } else if value < KIB * KIB * KIB {
        format!("{:.1} MiB", value / (KIB * KIB))
    } else {
        format!("{:.2} GiB", value / (KIB * KIB * KIB))
    }
}

/// Formats elapsed whole seconds using the diagnostics export's compact
/// contract: `Ns`, `Nm Ns`, `Nh Nm`, or `Nd Nh Nm`. Sub-second precision is
/// discarded, and seconds are omitted once hours or days are present.
pub fn format_duration_compact(duration: Duration) -> String {
    let total = duration.as_secs();
    let (days, hours, minutes, seconds) = (
        total / 86_400,
        (total % 86_400) / 3_600,
        (total % 3_600) / 60,
        total % 60,
    );
    if days > 0 {
        format!("{days}d {hours}h {minutes}m")
    } else if hours > 0 {
        format!("{hours}h {minutes}m")
    } else if minutes > 0 {
        format!("{minutes}m {seconds}s")
    } else {
        format!("{seconds}s")
    }
}

/// Current Unix time in whole seconds, or zero if the clock predates the Unix
/// epoch. This is the existing production-clock fallback used by every caller.
pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

/// Signed form of [`now_unix_secs`] for catalog and desktop timestamps.
pub fn now_unix_secs_signed() -> i64 {
    now_unix_secs() as i64
}

#[cfg(test)]
mod tests {
    use super::{
        civil_from_days, format_bytes_human, format_bytes_human_up_to_gb, format_bytes_iec,
        format_duration_compact, format_unix_utc_minute, format_unix_utc_signed,
    };
    use std::time::Duration;

    #[test]
    fn civil_dates_cover_negative_days_and_leap_day() {
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
        assert_eq!(civil_from_days(19_782), (2024, 2, 29));
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
        assert_eq!(civil_from_days(-25_508), (1900, 3, 1));
        assert_eq!(format_unix_utc_signed(-1), "1969-12-31T23:59:59Z");
        assert_eq!(format_unix_utc_minute(-1), "1969-12-31 23:59 UTC");
    }

    #[test]
    fn byte_units_preserve_thresholds_caps_and_precision() {
        for (bytes, expected) in [
            (1023, "1023 B"),
            (1024, "1.0 KB"),
            (1024 * 1024 - 1, "1024.0 KB"),
            (1024 * 1024, "1.0 MB"),
            (1024 * 1024 * 1024, "1.0 GB"),
            (1024 * 1024 * 1024 * 1024, "1.0 TB"),
        ] {
            assert_eq!(format_bytes_human(bytes), expected, "{bytes}");
        }
        assert_eq!(
            format_bytes_human_up_to_gb(1024 * 1024 * 1024 * 1024),
            "1024.0 GB"
        );
        assert_eq!(format_bytes_iec(1024 * 1024 - 1), "1024.0 KiB");
        assert_eq!(format_bytes_iec(1024 * 1024), "1.0 MiB");
        assert_eq!(format_bytes_iec(1024 * 1024 * 1024), "1.00 GiB");
        assert_eq!(format_bytes_iec(1024 * 1024 * 1024 * 1024), "1024.00 GiB");
    }

    #[test]
    fn compact_duration_preserves_unit_boundaries_and_discards_subseconds() {
        for (seconds, expected) in [
            (0, "0s"),
            (59, "59s"),
            (60, "1m 0s"),
            (3_599, "59m 59s"),
            (3_600, "1h 0m"),
            (86_399, "23h 59m"),
            (86_400, "1d 0h 0m"),
            (90_061, "1d 1h 1m"),
        ] {
            assert_eq!(
                format_duration_compact(Duration::from_secs(seconds)),
                expected,
                "{seconds}"
            );
        }
        assert_eq!(
            format_duration_compact(Duration::from_millis(59_999)),
            "59s"
        );
    }
}
