//! Local time without a zone database: the caller supplies the zone.
//!
//! TS reads local time from the process (`new Date(y, m, d)`, `getDate()`, `Intl` with a
//! `timeZone`). Rust takes a [`LocalZone`] so tests pin it and the app passes the host's.

use std::sync::Arc;

/// A time zone: the offset from UTC at a UTC instant.
pub trait LocalZone: Send + Sync {
    /// Local time minus UTC, in milliseconds, at `utc_ms`.
    fn offset_ms(&self, utc_ms: i64) -> i64;
}

impl<F: Fn(i64) -> i64 + Send + Sync> LocalZone for F {
    fn offset_ms(&self, utc_ms: i64) -> i64 {
        self(utc_ms)
    }
}

impl<Z: LocalZone + ?Sized> LocalZone for Arc<Z> {
    fn offset_ms(&self, utc_ms: i64) -> i64 {
        (**self).offset_ms(utc_ms)
    }
}

/// A fixed offset (UTC is `FixedOffset(0)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FixedOffset(pub i64);

/// UTC.
pub const UTC: FixedOffset = FixedOffset(0);

impl LocalZone for FixedOffset {
    fn offset_ms(&self, _utc_ms: i64) -> i64 {
        self.0
    }
}

/// `America/New_York` with the United States rules in force since 2007: daylight time from
/// 02:00 on the second Sunday of March to 02:00 on the first Sunday of November.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct UsEastern;

const HOUR: i64 = 3_600_000;
const DAY: i64 = 86_400_000;

impl LocalZone for UsEastern {
    fn offset_ms(&self, utc_ms: i64) -> i64 {
        let year = civil_from_days(utc_ms.div_euclid(DAY)).0;
        // 02:00 EST = 07:00 UTC; 02:00 EDT = 06:00 UTC.
        let start = days_from_civil(year, 3, nth_sunday(year, 3, 2)) * DAY + 7 * HOUR;
        let end = days_from_civil(year, 11, nth_sunday(year, 11, 1)) * DAY + 6 * HOUR;
        if utc_ms >= start && utc_ms < end { -4 * HOUR } else { -5 * HOUR }
    }
}

fn nth_sunday(year: i64, month: i64, n: i64) -> i64 {
    let first = days_from_civil(year, month, 1);
    let weekday = (first + 4).rem_euclid(7); // 0 = Sunday
    1 + (7 - weekday) % 7 + (n - 1) * 7
}

/// Days since 1970-01-01 of a proleptic Gregorian date (`month` 1-12).
pub const fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `(year, month 1-12, day)` of days since 1970-01-01.
pub fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (if month <= 2 { yoe + era * 400 + 1 } else { yoe + era * 400 }, month, day)
}

/// Local calendar fields of an instant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalParts {
    /// Full year.
    pub year: i64,
    /// Month, 0-11 (`getMonth()`).
    pub month0: i64,
    /// Day of the month, 1-31.
    pub day: i64,
    /// Hour, 0-23.
    pub hour: i64,
    /// Minute.
    pub minute: i64,
    /// Day of the week, 0 = Sunday.
    pub weekday: i64,
}

/// The local fields of `utc_ms` in `zone`.
pub fn local_parts(zone: &dyn LocalZone, utc_ms: i64) -> LocalParts {
    let local = utc_ms + zone.offset_ms(utc_ms);
    let days = local.div_euclid(DAY);
    let ms = local.rem_euclid(DAY);
    let (year, month, day) = civil_from_days(days);
    LocalParts {
        year,
        month0: month - 1,
        day,
        hour: ms / HOUR,
        minute: (ms % HOUR) / 60_000,
        weekday: (days + 4).rem_euclid(7),
    }
}

/// `new Date(year, month0, day).getTime()` in `zone` (months overflow into years as in JS).
pub fn local_midnight(zone: &dyn LocalZone, year: i64, month0: i64, day: i64) -> i64 {
    let y = year + month0.div_euclid(12);
    let m = month0.rem_euclid(12) + 1;
    let local = days_from_civil(y, m, 1) * DAY + (day - 1) * DAY;
    // ECMA-262 `UTC(t)`: the offset in force just before the local time.
    let guess = local - zone.offset_ms(local);
    local - zone.offset_ms(guess)
}
