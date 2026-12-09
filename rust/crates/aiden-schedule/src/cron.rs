//! `croner`-compatible 5-or-6-part cron expression parser and next-run evaluator.
//!
//! Ports `nextScheduledRun`, `nextScheduledRuns`, and `assertChatTaskCadence` from
//! `main/services/schedule-store-core.ts`.

use time::Date;

use crate::tz::{from_local_datetime, make_local, to_local_datetime, validate_timezone};

/// A task that posts into a chat runs at most this often (15 minutes).
pub const MIN_CHAT_TASK_INTERVAL_MS: i64 = 15 * 60 * 1_000;
const CHAT_TASK_CADENCE_RUNS: usize = 5;

#[derive(Debug, Clone)]
struct CronField {
    allowed: Vec<bool>,
    wildcard: bool,
    last_day: bool,
}

impl CronField {
    fn matches(&self, value: usize) -> bool {
        self.allowed.get(value).copied().unwrap_or(false)
    }
}

/// Parsed 5-or-6-part cron expression.
#[derive(Debug, Clone)]
pub struct CronExpression {
    seconds: CronField,
    minutes: CronField,
    hours: CronField,
    days_of_month: CronField,
    months: CronField,
    days_of_week: CronField,
}

impl CronExpression {
    /// Parse a 5-or-6-part cron expression (or standard `@` alias).
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("A cron schedule is required.".to_owned());
        }
        let expanded = match trimmed.to_ascii_lowercase().as_str() {
            "@yearly" | "@annually" => "0 0 1 1 *",
            "@monthly" => "0 0 1 * *",
            "@weekly" => "0 0 * * 0",
            "@daily" | "@midnight" => "0 0 * * *",
            "@hourly" => "0 * * * *",
            _ => trimmed,
        };
        let parts: Vec<&str> = expanded.split_whitespace().collect();
        let (sec_str, min_str, hour_str, dom_str, mon_str, dow_str) = match parts.len() {
            5 => ("0", parts[0], parts[1], parts[2], parts[3], parts[4]),
            6 => (parts[0], parts[1], parts[2], parts[3], parts[4], parts[5]),
            _ => return Err(format!("Invalid cron schedule \"{trimmed}\": expected 5 or 6 parts.")),
        };
        Ok(Self {
            seconds: parse_field(sec_str, 0, 59, false, false)?,
            minutes: parse_field(min_str, 0, 59, false, false)?,
            hours: parse_field(hour_str, 0, 23, false, false)?,
            days_of_month: parse_field(dom_str, 1, 31, false, true)?,
            months: parse_field(mon_str, 1, 12, true, false)?,
            days_of_week: parse_dow_field(dow_str)?,
        })
    }

    fn matches_day(&self, year: i32, month: u8, day: u8, weekday_sun0: usize) -> bool {
        let dom_match = if self.days_of_month.last_day {
            day == days_in_month(year, month) || self.days_of_month.matches(day as usize)
        } else {
            self.days_of_month.matches(day as usize)
        };
        let dow_match = self.days_of_week.matches(weekday_sun0);
        if self.days_of_month.wildcard && self.days_of_week.wildcard {
            true
        } else if self.days_of_month.wildcard {
            dow_match
        } else if self.days_of_week.wildcard {
            dom_match
        } else {
            // Standard Vixie/croner semantics: OR when both DOM and DOW are restricted.
            dom_match || dow_match
        }
    }

    /// Compute the next run timestamp (epoch ms) strictly after `from_ms` in `timezone`.
    pub fn next_run(&self, timezone: &str, from_ms: i64) -> Result<i64, String> {
        let tz = validate_timezone(timezone)?;
        // Strictly after `from_ms`: start at floor(from_ms / 1000) + 1.
        let start_secs = from_ms.div_euclid(1_000) + 1;
        let start_local = to_local_datetime(&tz, start_secs).ok_or_else(|| "Invalid starting timestamp.".to_owned())?;

        let mut year = start_local.year();
        let max_year = year + 8;
        let mut month = start_local.month() as u8;
        let mut day = start_local.day();
        let mut hour = start_local.hour();
        let mut minute = start_local.minute();
        let mut second = start_local.second();

        while year <= max_year {
            if !self.months.matches(month as usize) {
                month += 1;
                if month > 12 {
                    month = 1;
                    year += 1;
                }
                day = 1;
                hour = 0;
                minute = 0;
                second = 0;
                continue;
            }
            let dim = days_in_month(year, month);
            if day > dim {
                day = 1;
                month += 1;
                if month > 12 {
                    month = 1;
                    year += 1;
                }
                hour = 0;
                minute = 0;
                second = 0;
                continue;
            }
            let Ok(date) = Date::from_calendar_date(
                year,
                time::Month::try_from(month).map_err(|_| "Invalid month.".to_owned())?,
                day,
            ) else {
                return Err("Invalid calendar date.".to_owned());
            };
            let weekday_sun0 = date.weekday().number_days_from_sunday() as usize;
            if !self.matches_day(year, month, day, weekday_sun0) {
                day += 1;
                hour = 0;
                minute = 0;
                second = 0;
                continue;
            }
            if !self.hours.matches(hour as usize) {
                hour += 1;
                if hour > 23 {
                    hour = 0;
                    day += 1;
                }
                minute = 0;
                second = 0;
                continue;
            }
            if !self.minutes.matches(minute as usize) {
                minute += 1;
                if minute > 59 {
                    minute = 0;
                    hour += 1;
                    if hour > 23 {
                        hour = 0;
                        day += 1;
                    }
                }
                second = 0;
                continue;
            }
            if !self.seconds.matches(second as usize) {
                second += 1;
                if second > 59 {
                    second = 0;
                    minute += 1;
                    if minute > 59 {
                        minute = 0;
                        hour += 1;
                        if hour > 23 {
                            hour = 0;
                            day += 1;
                        }
                    }
                }
                continue;
            }
            if let Some(local) = make_local(year, month, day, hour, minute, second)
                && let Some(unix_secs) = from_local_datetime(&tz, local)
            {
                let candidate_ms = unix_secs * 1_000;
                if candidate_ms > from_ms {
                    return Ok(candidate_ms);
                }
            }
            second += 1;
            if second > 59 {
                second = 0;
                minute += 1;
                if minute > 59 {
                    minute = 0;
                    hour += 1;
                    if hour > 23 {
                        hour = 0;
                        day += 1;
                    }
                }
            }
        }
        Err("This schedule has no future run.".to_owned())
    }
}

fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}

fn parse_month_name(s: &str) -> Option<usize> {
    match s.to_ascii_uppercase().as_str() {
        "JAN" => Some(1),
        "FEB" => Some(2),
        "MAR" => Some(3),
        "APR" => Some(4),
        "MAY" => Some(5),
        "JUN" => Some(6),
        "JUL" => Some(7),
        "AUG" => Some(8),
        "SEP" => Some(9),
        "OCT" => Some(10),
        "NOV" => Some(11),
        "DEC" => Some(12),
        _ => None,
    }
}

fn parse_dow_name(s: &str) -> Option<usize> {
    match s.to_ascii_uppercase().as_str() {
        "SUN" => Some(0),
        "MON" => Some(1),
        "TUE" => Some(2),
        "WED" => Some(3),
        "THU" => Some(4),
        "FRI" => Some(5),
        "SAT" => Some(6),
        _ => None,
    }
}

fn parse_atom(s: &str, min: usize, max: usize, is_month: bool) -> Result<usize, String> {
    if is_month && let Some(v) = parse_month_name(s) {
        return Ok(v);
    }
    let v: usize = s.parse().map_err(|_| format!("Invalid cron token \"{s}\"."))?;
    if v < min || v > max {
        return Err(format!("Cron value {v} out of range [{min}, {max}]."));
    }
    Ok(v)
}

fn parse_field(raw: &str, min: usize, max: usize, is_month: bool, allow_last: bool) -> Result<CronField, String> {
    let mut allowed = vec![false; max + 1];
    let wildcard = raw == "*" || raw == "?";
    let mut last_day = false;
    for part in raw.split(',') {
        if part.is_empty() {
            return Err("Empty cron field segment.".to_owned());
        }
        if allow_last && part.eq_ignore_ascii_case("L") {
            last_day = true;
            continue;
        }
        let (base, step) = if let Some((l, r)) = part.split_once('/') {
            let st: usize = r.parse().map_err(|_| format!("Invalid cron step \"{r}\"."))?;
            if st == 0 {
                return Err("Cron step must be positive.".to_owned());
            }
            (l, st)
        } else {
            (part, 1)
        };
        if base == "*" || base == "?" {
            let mut v = min;
            while v <= max {
                allowed[v] = true;
                v += step;
            }
        } else if let Some((a, b)) = base.split_once('-') {
            let start = parse_atom(a, min, max, is_month)?;
            let end = parse_atom(b, min, max, is_month)?;
            if start > end {
                return Err(format!("Invalid cron range \"{base}\"."));
            }
            let mut v = start;
            while v <= end {
                allowed[v] = true;
                v += step;
            }
        } else {
            let start = parse_atom(base, min, max, is_month)?;
            if part.contains('/') {
                let mut v = start;
                while v <= max {
                    allowed[v] = true;
                    v += step;
                }
            } else {
                allowed[start] = true;
            }
        }
    }
    Ok(CronField { allowed, wildcard, last_day })
}

fn parse_dow_atom(s: &str) -> Result<usize, String> {
    if let Some(v) = parse_dow_name(s) {
        return Ok(v);
    }
    let v: usize = s.parse().map_err(|_| format!("Invalid cron weekday \"{s}\"."))?;
    if v > 7 {
        return Err(format!("Cron weekday {v} out of range [0, 7]."));
    }
    Ok(v)
}

fn parse_dow_field(raw: &str) -> Result<CronField, String> {
    let mut allowed = vec![false; 7];
    let wildcard = raw == "*" || raw == "?";
    for part in raw.split(',') {
        if part.is_empty() {
            return Err("Empty cron weekday segment.".to_owned());
        }
        let (base, step) = if let Some((l, r)) = part.split_once('/') {
            let st: usize = r.parse().map_err(|_| format!("Invalid cron step \"{r}\"."))?;
            if st == 0 {
                return Err("Cron step must be positive.".to_owned());
            }
            (l, st)
        } else {
            (part, 1)
        };
        if base == "*" || base == "?" {
            let mut v = 0;
            while v <= 6 {
                allowed[v] = true;
                v += step;
            }
        } else if let Some((a, b)) = base.split_once('-') {
            let start = parse_dow_atom(a)?;
            let end = parse_dow_atom(b)?;
            if start > end {
                return Err(format!("Invalid cron weekday range \"{base}\"."));
            }
            let mut v = start;
            while v <= end {
                allowed[v % 7] = true;
                v += step;
            }
        } else {
            let start = parse_dow_atom(base)?;
            if part.contains('/') {
                let mut v = start;
                while v <= 6 {
                    allowed[v % 7] = true;
                    v += step;
                }
            } else {
                allowed[start % 7] = true;
            }
        }
    }
    Ok(CronField { allowed, wildcard, last_day: false })
}

/// Next scheduled run timestamp (epoch ms) strictly after `from_ms`.
pub fn next_scheduled_run(cron: &str, timezone: &str, from_ms: i64) -> Result<i64, String> {
    let expr = CronExpression::parse(cron)?;
    expr.next_run(timezone, from_ms)
}

/// Up to `count.clamp(0, 10)` upcoming scheduled runs after `from_ms`.
pub fn next_scheduled_runs(cron: &str, timezone: &str, count: usize, from_ms: i64) -> Result<Vec<i64>, String> {
    let requested = count.min(10);
    let expr = CronExpression::parse(cron)?;
    let tz = validate_timezone(timezone)?;
    let mut out = Vec::with_capacity(requested);
    let mut cursor = from_ms;
    for _ in 0..requested {
        match expr.next_run(&tz, cursor) {
            Ok(ts) => {
                out.push(ts);
                cursor = ts;
            }
            Err(_) => break,
        }
    }
    Ok(out)
}

/// Refuse a schedule that would post into a chat more often than every 15 minutes.
pub fn assert_chat_task_cadence(cron: &str, timezone: &str, from_ms: i64) -> Result<(), String> {
    let runs = next_scheduled_runs(cron, timezone, CHAT_TASK_CADENCE_RUNS + 1, from_ms)?;
    for window in runs.windows(2) {
        if window[1] - window[0] < MIN_CHAT_TASK_INTERVAL_MS {
            return Err(
                "A task that posts into a chat can run at most every 15 minutes. Choose a slower schedule, or let it run in its own chat."
                    .to_owned(),
            );
        }
    }
    Ok(())
}
