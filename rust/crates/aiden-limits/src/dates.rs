//! `Intl.DateTimeFormat` dates in this computer's own time. Aiden ships
//! en-US copy, so these are the `en-US` shapes.

use crate::zone::{FixedOffset, LocalParts, local_parts};

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

fn day(parts: &LocalParts) -> String {
    let month = usize::try_from(parts.month0).ok().and_then(|m| MONTHS.get(m)).copied().unwrap_or_default();
    format!("{month} {}, {}", parts.day, parts.year)
}

/// `dateStyle: "medium"`: “Aug 22, 2025”, `offset_ms` from UTC.
pub fn medium_date(at_ms: i64, offset_ms: i64) -> String {
    day(&local_parts(&FixedOffset(offset_ms), at_ms))
}

/// `dateStyle: "medium", timeStyle: "short"`: “Aug 22, 2025, 5:20 PM”.
pub fn medium_date_time(at_ms: i64, offset_ms: i64) -> String {
    let parts = local_parts(&FixedOffset(offset_ms), at_ms);
    let (hour, half) = twelve_hour(&parts);
    format!("{}, {hour}:{:02} {half}", day(&parts), parts.minute)
}

/// `toLocaleString()`: “8/22/2025, 5:20:05 PM”.
pub fn short_date_time(at_ms: i64, offset_ms: i64) -> String {
    let parts = local_parts(&FixedOffset(offset_ms), at_ms);
    let (month, second) = (parts.month0 + 1, at_ms.div_euclid(1_000).rem_euclid(60));
    let (hour, half) = twelve_hour(&parts);
    format!("{month}/{}/{}, {hour}:{:02}:{second:02} {half}", parts.day, parts.year, parts.minute)
}

fn twelve_hour(parts: &LocalParts) -> (i64, &'static str) {
    let hour = if parts.hour % 12 == 0 { 12 } else { parts.hour % 12 };
    (hour, if parts.hour < 12 { "AM" } else { "PM" })
}

#[cfg(test)]
mod tests {
    use super::{medium_date, medium_date_time, short_date_time};

    /// 2026-11-01T03:05:00Z.
    const AT: i64 = 1_793_502_300_000;
    const EASTERN_DAYLIGHT: i64 = -4 * 3_600_000;

    #[test]
    fn dates_are_in_the_computers_own_time() {
        assert_eq!(medium_date(AT, 0), "Nov 1, 2026");
        assert_eq!(medium_date(AT, EASTERN_DAYLIGHT), "Oct 31, 2026");
        assert_eq!(medium_date_time(AT, 0), "Nov 1, 2026, 3:05 AM");
        assert_eq!(medium_date_time(AT, EASTERN_DAYLIGHT), "Oct 31, 2026, 11:05 PM");
        assert_eq!(medium_date_time(AT - 3 * 3_600_000, 0), "Nov 1, 2026, 12:05 AM");
        assert_eq!(short_date_time(AT + 7_000, 0), "11/1/2026, 3:05:07 AM");
        assert_eq!(short_date_time(AT, EASTERN_DAYLIGHT), "10/31/2026, 11:05:00 PM");
    }
}
