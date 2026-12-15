//! Wire timestamps: `parseStrictRfc3339` and `compareStrictRfc3339` from the TS parsers, and
//! [`iso_millis`], which is `new Date(ms).toISOString()` (the form every host timestamp takes).

use std::cmp::Ordering;

use crate::error::{ProtoError, fail};

/// A parsed strict RFC 3339 date-time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rfc3339 {
    /// Whole seconds since the epoch, offset applied.
    pub epoch_second: i64,
    /// The fraction digits as written (no dot).
    pub fraction_digits: String,
    /// Milliseconds since the epoch (fraction truncated to milliseconds).
    pub milliseconds: i64,
}

fn digits(value: &str) -> Option<i64> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

/// Days from 1970-01-01 to the proleptic Gregorian `year-month-day`.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month_index = (month + 9) % 12;
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// `(year, month, day)` of a day count from 1970-01-01.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era = (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 { month_index + 3 } else { month_index - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// `parseStrictRfc3339Parts`: `YYYY-MM-DDTHH:MM:SS[.fraction](Z|±HH:MM)`, calendar-valid.
pub fn parse_rfc3339_parts(value: &str, label: &str) -> Result<Rfc3339, ProtoError> {
    let malformed = || ProtoError::new(format!("{label} must be a strict RFC 3339 date-time."));
    let bytes = value.as_bytes();
    if bytes.len() < 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return Err(malformed());
    }
    let part = |range: std::ops::Range<usize>| value.get(range).and_then(digits).ok_or_else(malformed);
    let (year, month, day) = (part(0..4)?, part(5..7)?, part(8..10)?);
    let (hour, minute, second) = (part(11..13)?, part(14..16)?, part(17..19)?);
    let rest = value.get(19..).ok_or_else(malformed)?;
    let (fraction_digits, offset) = match rest.strip_prefix('.') {
        Some(after_dot) => {
            let end = after_dot.find(|character: char| !character.is_ascii_digit()).unwrap_or(after_dot.len());
            if end == 0 {
                return Err(malformed());
            }
            (&after_dot[..end], &after_dot[end..])
        }
        None => ("", rest),
    };
    let signed_offset_minutes = if offset == "Z" {
        0
    } else {
        let offset_bytes = offset.as_bytes();
        if offset_bytes.len() != 6 || !matches!(offset_bytes[0], b'+' | b'-') || offset_bytes[3] != b':' {
            return Err(malformed());
        }
        let hours = offset.get(1..3).and_then(digits).ok_or_else(malformed)?;
        let minutes = offset.get(4..6).and_then(digits).ok_or_else(malformed)?;
        if hours > 23 || minutes > 59 {
            return fail(format!("{label} must have a valid RFC 3339 UTC offset."));
        }
        (if offset_bytes[0] == b'+' { 1 } else { -1 }) * (hours * 60 + minutes)
    };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => 0,
    };
    if days_in_month == 0 || day < 1 || day > days_in_month || hour > 23 || minute > 59 || second > 59 {
        return fail(format!("{label} must be a valid strict RFC 3339 date-time."));
    }
    let whole_second_ms = (days_from_civil(year, month, day) * 86_400 + hour * 3_600 + minute * 60 + second) * 1_000
        - signed_offset_minutes * 60_000;
    let mut millis_digits: String = fraction_digits.chars().take(3).collect();
    while millis_digits.len() < 3 {
        millis_digits.push('0');
    }
    let within_second = digits(&millis_digits).unwrap_or(0);
    Ok(Rfc3339 {
        epoch_second: whole_second_ms.div_euclid(1_000),
        fraction_digits: fraction_digits.to_owned(),
        milliseconds: whole_second_ms + within_second,
    })
}

/// `parseStrictRfc3339`: milliseconds since the epoch.
pub fn parse_rfc3339(value: &str, label: &str) -> Result<i64, ProtoError> {
    parse_rfc3339_parts(value, label).map(|parts| parts.milliseconds)
}

/// `compareStrictRfc3339`: exact ordering, fractions compared digit by digit.
pub fn compare_rfc3339(left: &str, left_label: &str, right: &str, right_label: &str) -> Result<Ordering, ProtoError> {
    let left = parse_rfc3339_parts(left, left_label)?;
    let right = parse_rfc3339_parts(right, right_label)?;
    if left.epoch_second != right.epoch_second {
        return Ok(left.epoch_second.cmp(&right.epoch_second));
    }
    let width = left.fraction_digits.len().max(right.fraction_digits.len());
    let pad = |digits: &str| format!("{digits:0<width$}");
    Ok(pad(&left.fraction_digits).cmp(&pad(&right.fraction_digits)))
}

/// Whether `Date.parse(value)` is a number, for the ISO forms a host writes: a strict RFC 3339
/// date-time or a calendar date. Implementation-defined legacy forms read as invalid.
pub fn is_js_date(value: &str) -> bool {
    parse_rfc3339(value, "").is_ok() || (value.len() == 10 && parse_rfc3339(&format!("{value}T00:00:00Z"), "").is_ok())
}

/// `dateTimeValue`: a bounded (80) strict RFC 3339 string.
pub fn date_time_value<'a>(value: &'a str, label: &str) -> Result<&'a str, ProtoError> {
    crate::text::bounded_text(value, label, 80, false)?;
    parse_rfc3339(value, label)?;
    Ok(value)
}

/// `new Date(ms).toISOString()`: `YYYY-MM-DDTHH:MM:SS.mmmZ`, with the six-digit signed year
/// form outside 0000–9999. `None` outside JavaScript's ±8.64e15 ms date range.
pub fn iso_millis(ms: i64) -> Option<String> {
    if ms.unsigned_abs() > 8_640_000_000_000_000 {
        return None;
    }
    let days = ms.div_euclid(86_400_000);
    let within_day = ms.rem_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    let year = if (0..=9_999).contains(&year) {
        format!("{year:04}")
    } else if year < 0 {
        format!("-{:06}", -year)
    } else {
        format!("+{year:06}")
    };
    Some(format!(
        "{year}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        within_day / 3_600_000,
        within_day / 60_000 % 60,
        within_day / 1_000 % 60,
        within_day % 1_000
    ))
}
