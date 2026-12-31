//! `formatRelativeTime` (`renderer/lib/relative-time.ts`) in en-US with `numeric: "auto"`.

use aiden_json::js_round;

/// `1234567` as `1,234,567`.
pub fn group_thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// How long before or after `now` a time is, both in ms.
pub fn format_relative_time(timestamp: i64, now: i64) -> String {
    let delta = (timestamp - now) as f64;
    let absolute = delta.abs();
    let (value, unit) = if absolute < 90_000.0 {
        (js_round(delta / 1_000.0), "second")
    } else if absolute < 90.0 * 60_000.0 {
        (js_round(delta / 60_000.0), "minute")
    } else if absolute < 36.0 * 3_600_000.0 {
        (js_round(delta / 3_600_000.0), "hour")
    } else {
        (js_round(delta / 86_400_000.0), "day")
    };
    let n = value as i64;
    match (unit, n) {
        ("second", 0) => return "now".to_owned(),
        ("minute", 0) => return "this minute".to_owned(),
        ("hour", 0) => return "this hour".to_owned(),
        ("day", 0) => return "today".to_owned(),
        ("day", -1) => return "yesterday".to_owned(),
        ("day", 1) => return "tomorrow".to_owned(),
        _ => {}
    }
    let count = group_thousands(n.unsigned_abs());
    let unit = if n.abs() == 1 { unit.to_owned() } else { format!("{unit}s") };
    if n < 0 { format!("{count} {unit} ago") } else { format!("in {count} {unit}") }
}
