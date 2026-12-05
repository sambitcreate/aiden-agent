//! The two pieces of JavaScript's `Date` the rules file needs: `Date.parse` over the ISO 8601
//! forms ECMAScript specifies, and `toISOString`.
//!
//! Deviation: `Date.parse` also accepts implementation-defined legacy forms ("Nov 4 2026"); those
//! read as invalid here, so a hand-edited row in such a form is dropped (fails closed). A
//! date-time without an offset is read as UTC rather than local time.

/// The largest time value a `Date` holds (±8.64e15 ms).
const MAX_TIME_MS: i64 = 8_640_000_000_000_000;

/// `Date.parse(text)` for the ECMAScript date-time string format, or `None` for `NaN`.
pub fn parse_js_date(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    let mut at = 0;
    let digits = |from: usize, count: usize| -> Option<i64> {
        let slice = bytes.get(from..from + count)?;
        if !slice.iter().all(u8::is_ascii_digit) {
            return None;
        }
        std::str::from_utf8(slice).ok()?.parse().ok()
    };
    let year = match bytes.first()? {
        b'+' | b'-' => {
            let value = digits(1, 6)?;
            if bytes[0] == b'-' && value == 0 {
                return None;
            }
            at = 7;
            if bytes[0] == b'-' { -value } else { value }
        }
        _ => {
            let value = digits(0, 4)?;
            at += 4;
            value
        }
    };
    let (mut month, mut day) = (1, 1);
    if bytes.get(at) == Some(&b'-') {
        month = digits(at + 1, 2)?;
        at += 3;
        if bytes.get(at) == Some(&b'-') {
            day = digits(at + 1, 2)?;
            at += 3;
        }
    }
    let (mut hour, mut minute, mut second, mut millis) = (0, 0, 0, 0);
    let mut offset_minutes = 0;
    if bytes.get(at) == Some(&b'T') {
        hour = digits(at + 1, 2)?;
        if bytes.get(at + 3) != Some(&b':') {
            return None;
        }
        minute = digits(at + 4, 2)?;
        at += 6;
        if bytes.get(at) == Some(&b':') {
            second = digits(at + 1, 2)?;
            at += 3;
            if bytes.get(at) == Some(&b'.') {
                let start = at + 1;
                let mut end = start;
                while bytes.get(end).is_some_and(u8::is_ascii_digit) {
                    end += 1;
                }
                if end == start {
                    return None;
                }
                let fraction = &text[start..end];
                let padded: String = fraction.chars().chain("000".chars()).take(3).collect();
                millis = padded.parse().ok()?;
                at = end;
            }
        }
        match bytes.get(at) {
            Some(b'Z') => at += 1,
            Some(sign @ (b'+' | b'-')) => {
                let hours = digits(at + 1, 2)?;
                if bytes.get(at + 3) != Some(&b':') {
                    return None;
                }
                let minutes = digits(at + 4, 2)?;
                if hours > 23 || minutes > 59 {
                    return None;
                }
                offset_minutes = (hours * 60 + minutes) * if *sign == b'+' { 1 } else { -1 };
                at += 6;
            }
            _ => {}
        }
        if hour > 24 || minute > 59 || second > 59 || (hour == 24 && (minute, second, millis) != (0, 0, 0)) {
            return None;
        }
    }
    if at != bytes.len() || !(1..=12).contains(&month) || day < 1 || day > days_in_month(year, month) {
        return None;
    }
    let days = days_from_civil(year, month, day);
    let ms = days * 86_400_000 + hour * 3_600_000 + minute * 60_000 + second * 1_000 + millis - offset_minutes * 60_000;
    (-MAX_TIME_MS..=MAX_TIME_MS).contains(&ms).then_some(ms)
}

/// `new Date(ms).toISOString()`.
pub fn to_iso_string(ms: i64) -> String {
    aiden_fs::time::iso_string(ms)
}

/// `new Date(text).toISOString()` for a parseable `text`.
pub fn canonical_iso(text: &str) -> Option<String> {
    parse_js_date(text).map(to_iso_string)
}

fn is_leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Howard Hinnant's `days_from_civil`.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::{parse_js_date, to_iso_string};

    #[test]
    fn iso_forms_round_trip() {
        assert_eq!(parse_js_date("1970-01-01T00:00:00.000Z"), Some(0));
        assert_eq!(
            parse_js_date("2026-11-04T12:00:00.000Z").map(to_iso_string).as_deref(),
            Some("2026-11-04T12:00:00.000Z")
        );
        assert_eq!(parse_js_date("2026-11-04").map(to_iso_string).as_deref(), Some("2026-11-04T00:00:00.000Z"));
        assert_eq!(
            parse_js_date("2026-11-04T13:00:00+01:00").map(to_iso_string).as_deref(),
            Some("2026-11-04T12:00:00.000Z")
        );
        assert_eq!(parse_js_date("+275760-09-13T00:00:00.000Z"), Some(8_640_000_000_000_000));
        assert_eq!(parse_js_date("soon"), None);
        assert_eq!(parse_js_date("2026-02-30"), None);
    }
}
