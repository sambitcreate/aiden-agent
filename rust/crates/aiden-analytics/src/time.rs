//! The few date helpers analytics needs: `Date.prototype.toISOString`, a `Date.parse` validity
//! check for the ECMAScript date-time string format, and a `YYYY-MM-DD` calendar day.

/// Days since 1970-01-01 to a civil (year, month, day) (Howard Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// `new Date(ms).toISOString()` for years 0–9999.
pub fn to_iso_string(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let rem = ms.rem_euclid(86_400_000);
    let (y, m, d) = civil_from_days(days);
    let (h, rem) = (rem / 3_600_000, rem % 3_600_000);
    let (min, rem) = (rem / 60_000, rem % 60_000);
    let (s, milli) = (rem / 1_000, rem % 1_000);
    format!("{y:04}-{m:02}-{d:02}T{h:02}:{min:02}:{s:02}.{milli:03}Z")
}

/// `YYYY-MM-DD` of `ms` shifted by `offset_ms` (a local calendar day when the offset is the
/// local zone's).
pub fn calendar_day(ms: i64, offset_ms: i64) -> String {
    let (y, m, d) = civil_from_days((ms + offset_ms).div_euclid(86_400_000));
    format!("{y:04}-{m:02}-{d:02}")
}

fn take_digits(s: &str, n: usize) -> Option<(u32, &str)> {
    if s.len() < n || !s.as_bytes()[..n].iter().all(u8::is_ascii_digit) {
        return None;
    }
    Some((s[..n].parse().ok()?, &s[n..]))
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Whether `Date.parse(value)` is finite for the ECMAScript date-time string format
/// (`YYYY`, `YYYY-MM`, `YYYY-MM-DD`, each optionally followed by `THH:mm`, `:ss`, `.sss` and
/// `Z` or `±HH:mm`). V8's legacy fallback formats are not accepted: such a value in
/// `noticeShownAt` was never written by Aiden, and dropping it only shows the notice again.
pub fn is_parseable_date(value: &str) -> bool {
    parse_date(value).is_some()
}

fn parse_date(value: &str) -> Option<()> {
    let (year, mut rest) = take_digits(value, 4)?;
    let mut month = 1;
    let mut day = 1;
    if let Some(r) = rest.strip_prefix('-') {
        let (m, r) = take_digits(r, 2)?;
        month = m;
        rest = r;
        if let Some(r) = rest.strip_prefix('-') {
            let (d, r) = take_digits(r, 2)?;
            day = d;
            rest = r;
        }
    }
    if !(1..=12).contains(&month) || day < 1 || day > days_in_month(i64::from(year), month) {
        return None;
    }
    if rest.is_empty() {
        return Some(());
    }
    let r = rest.strip_prefix('T')?;
    let (h, r) = take_digits(r, 2)?;
    let (min, mut r) = take_digits(r.strip_prefix(':')?, 2)?;
    let mut sec = 0;
    if let Some(after) = r.strip_prefix(':') {
        let (s, after) = take_digits(after, 2)?;
        sec = s;
        r = after;
        if let Some(after) = r.strip_prefix('.') {
            let n = after.bytes().take_while(u8::is_ascii_digit).count();
            if n == 0 {
                return None;
            }
            r = &after[n..];
        }
    }
    let valid_time = (h < 24 && min < 60 && sec < 60) || (h == 24 && min == 0 && sec == 0);
    if !valid_time {
        return None;
    }
    match r {
        "" | "Z" => Some(()),
        _ => {
            let sign = r.as_bytes().first().copied()?;
            if sign != b'+' && sign != b'-' {
                return None;
            }
            let (oh, r) = take_digits(&r[1..], 2)?;
            let (om, r) = take_digits(r.strip_prefix(':')?, 2)?;
            (r.is_empty() && oh < 24 && om < 60).then_some(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_strings_match_javascript() {
        assert_eq!(to_iso_string(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(to_iso_string(1_793_361_600_000), "2026-10-30T12:00:00.000Z");
        assert_eq!(to_iso_string(951_782_400_123), "2000-02-29T00:00:00.123Z");
        assert_eq!(calendar_day(1_793_361_600_000, 0), "2026-10-30");
        assert_eq!(calendar_day(1_793_361_600_000, 13 * 3_600_000), "2026-10-31");
    }

    #[test]
    fn only_date_time_strings_parse() {
        for ok in ["2026-10-30T12:00:00.000Z", "2026-10-01", "2026", "2026-10-30T12:00+02:00", "2026-10-30T24:00"] {
            assert!(is_parseable_date(ok), "{ok}");
        }
        for bad in ["yesterday-ish", "", "2026-13-01", "2026-02-30", "2026-10-30T25:00", "2026-10-30 12:00"] {
            assert!(!is_parseable_date(bad), "{bad}");
        }
    }
}
