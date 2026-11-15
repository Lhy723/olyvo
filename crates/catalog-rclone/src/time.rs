//! RFC 3339 timestamp parsing without a date/time dependency.
//!
//! rclone reports `ModTime` as RFC 3339 with an optional fractional part and a
//! `Z` or `±HH:MM` offset, for example
//! `2026-11-16T00:16:40.473368134+08:00`. The catalog stores Unix seconds, so
//! this module converts the timestamp and drops sub-second precision. A value
//! that cannot be parsed becomes `None`; it is never guessed and never fails a
//! listing.

/// Parses an RFC 3339 timestamp into Unix seconds (UTC).
///
/// Fractions of a second are ignored (truncated, not rounded). Leap seconds
/// (`:60`) are clamped to `:59`. Returns `None` for malformed dates, times,
/// offsets or out-of-range components.
pub(crate) fn parse_rfc3339_seconds(value: &str) -> Option<i64> {
    let bytes = value.as_bytes();
    if bytes.len() < 20
        || bytes.get(4) != Some(&b'-')
        || bytes.get(7) != Some(&b'-')
        || !matches!(bytes.get(10), Some(b'T' | b't'))
        || bytes.get(13) != Some(&b':')
        || bytes.get(16) != Some(&b':')
    {
        return None;
    }

    let year = parse_digits(bytes.get(0..4)?, 4)? as i64;
    let month = parse_digits(bytes.get(5..7)?, 2)?;
    let day = parse_digits(bytes.get(8..10)?, 2)?;
    let hour = parse_digits(bytes.get(11..13)?, 2)?;
    let minute = parse_digits(bytes.get(14..16)?, 2)?;
    let second = parse_digits(bytes.get(17..19)?, 2)?;

    let mut index = 19;
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        let start = index;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
        if index == start {
            return None;
        }
    }

    let offset_seconds = match bytes.get(index)? {
        b'Z' | b'z' => {
            index += 1;
            0
        }
        sign @ (b'+' | b'-') => {
            let sign = if *sign == b'-' { -1 } else { 1 };
            let offset_hour = parse_digits(bytes.get(index + 1..index + 3)?, 2)?;
            if bytes.get(index + 3) != Some(&b':') {
                return None;
            }
            let offset_minute = parse_digits(bytes.get(index + 4..index + 6)?, 2)?;
            index += 6;
            if offset_hour > 23 || offset_minute > 59 {
                return None;
            }
            sign * (offset_hour as i64 * 3_600 + offset_minute as i64 * 60)
        }
        _ => return None,
    };
    if index != bytes.len() {
        return None;
    }

    if !(1..=12).contains(&month)
        || day == 0
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let second = second.min(59);
    let days = days_from_civil(year, month, day);
    days.checked_mul(86_400)?
        .checked_add(i64::from(hour) * 3_600 + i64::from(minute) * 60 + i64::from(second))?
        .checked_sub(offset_seconds)
}

fn parse_digits(bytes: &[u8], width: usize) -> Option<u32> {
    if bytes.len() != width || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let mut value = 0_u32;
    for byte in bytes {
        value = value.checked_mul(10)?.checked_add(u32::from(byte - b'0'))?;
    }
    Some(value)
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Days since 1970-01-01 for a proleptic Gregorian date.
///
/// Howard Hinnant's `days_from_civil` algorithm, valid for the whole range of
/// years this parser accepts.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_prime = i64::from((month + 9) % 12);
    let day_of_year = (153 * month_prime + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_utc_and_offsets_to_the_same_instant() {
        assert_eq!(
            parse_rfc3339_seconds("2024-01-02T03:04:05Z"),
            Some(1_704_164_645)
        );
        assert_eq!(
            parse_rfc3339_seconds("2024-01-02T11:04:05+08:00"),
            Some(1_704_164_645)
        );
        assert_eq!(
            parse_rfc3339_seconds("2024-01-02T03:04:05.123456789Z"),
            Some(1_704_164_645)
        );
        assert_eq!(
            parse_rfc3339_seconds("2023-12-31T23:59:59-05:00"),
            Some(1_704_085_199)
        );
        assert_eq!(parse_rfc3339_seconds("1970-01-01T00:00:00+00:00"), Some(0));
        assert_eq!(
            parse_rfc3339_seconds("2000-02-29T12:34:56Z"),
            Some(951_827_696)
        );
    }

    #[test]
    fn rejects_malformed_timestamps() {
        for value in [
            "",
            "2024-01-02",
            "2024-01-02T03:04:05",
            "2024-13-02T03:04:05Z",
            "2024-02-30T03:04:05Z",
            "2024-01-02T24:00:00Z",
            "2024-01-02T03:60:00Z",
            "2024-01-02T03:04:05+24:00",
            "2024-01-02T03:04:05.Z",
            "2024-01-02T03:04:05Zjunk",
            "not-a-timestamp-value",
        ] {
            assert_eq!(parse_rfc3339_seconds(value), None, "{value:?}");
        }
    }

    #[test]
    fn accepts_leap_seconds_and_lowercase_separators() {
        assert_eq!(
            parse_rfc3339_seconds("2024-01-02t03:04:60z"),
            parse_rfc3339_seconds("2024-01-02T03:04:59Z")
        );
    }
}
