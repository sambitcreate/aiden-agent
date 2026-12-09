//! Human-readable cadence formatting for scheduled tasks.
//!
//! 1:1 port of `renderer/shared/scheduled-task-presentation.ts`.

use std::collections::HashSet;

use crate::tz::system_timezone;

fn number_field(value: &str, min: u32, max: u32) -> Option<u32> {
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: u32 = value.parse().ok()?;
    (min..=max).contains(&n).then_some(n)
}

fn clock_label(hour: u32, minute: u32) -> String {
    let suffix = if hour < 12 { "AM" } else { "PM" };
    let h12 = match hour % 12 {
        0 => 12,
        h => h,
    };
    format!("{h12}:{minute:02} {suffix}")
}

fn weekday_label(day: u32) -> &'static str {
    match day % 7 {
        0 => "Sunday",
        1 => "Monday",
        2 => "Tuesday",
        3 => "Wednesday",
        4 => "Thursday",
        5 => "Friday",
        6 => "Saturday",
        _ => "Monday",
    }
}

fn conjunction_label(labels: &[&str]) -> String {
    match labels.len() {
        0 => String::new(),
        1 => labels[0].to_owned(),
        2 => format!("{} and {}", labels[0], labels[1]),
        _ => {
            let head = labels[..labels.len() - 1].join(", ");
            format!("{head}, and {}", labels[labels.len() - 1])
        }
    }
}

fn ordinal(value: u32) -> String {
    let rem100 = value % 100;
    if (11..=13).contains(&rem100) {
        return format!("{value}th");
    }
    match value % 10 {
        1 => format!("{value}st"),
        2 => format!("{value}nd"),
        3 => format!("{value}rd"),
        _ => format!("{value}th"),
    }
}

fn timezone_suffix(timezone: &str) -> String {
    let tz = timezone.trim();
    if tz.is_empty() || tz == system_timezone() {
        return String::new();
    }
    format!(" ({tz})")
}

fn weekday_schedule_label(day_of_week: &str, at: &str) -> Option<String> {
    if day_of_week == "1-5" {
        return Some(format!("Weekdays at {at}"));
    }
    let mut seen = HashSet::new();
    let mut labels = Vec::new();
    for raw in day_of_week.split(',') {
        let day = number_field(raw, 0, 7)?;
        let normalized = if day == 7 { 0 } else { day };
        if seen.insert(normalized) {
            labels.push(weekday_label(normalized));
        }
    }
    match labels.len() {
        0 => None,
        1 => Some(format!("Every {} at {at}", labels[0])),
        _ => Some(format!("Every {} at {at}", conjunction_label(&labels))),
    }
}

/// Turn common cron schedules into safe, human-readable copy without exposing cron syntax.
pub fn format_scheduled_task_cadence(cron: &str, timezone: &str) -> String {
    let fields: Vec<&str> = cron.split_whitespace().collect();
    let normalized: &[&str] = match fields.len() {
        5 => &fields,
        6 if fields[0] == "0" => &fields[1..],
        _ => return "Custom schedule".to_owned(),
    };
    let [minute_field, hour_field, day_of_month, month, day_of_week] = normalized else {
        return "Custom schedule".to_owned();
    };
    let suffix = timezone_suffix(timezone);

    if *day_of_month == "*" && *month == "*" && *day_of_week == "*" {
        if *minute_field == "*" && *hour_field == "*" {
            return format!("Every minute{suffix}");
        }
        if let Some(step) = minute_field.strip_prefix("*/")
            && *hour_field == "*"
            && let Some(interval) = number_field(step, 2, 59)
        {
            return format!("Every {interval} minutes{suffix}");
        }
        if *hour_field == "*"
            && let Some(minute_past) = number_field(minute_field, 0, 59)
        {
            if minute_past == 0 {
                return format!("Every hour{suffix}");
            }
            let unit = if minute_past == 1 { "minute" } else { "minutes" };
            return format!("Every hour at {minute_past} {unit} past{suffix}");
        }
    }

    let Some(minute) = number_field(minute_field, 0, 59) else {
        return "Custom schedule".to_owned();
    };
    let Some(hour) = number_field(hour_field, 0, 23) else {
        return "Custom schedule".to_owned();
    };
    if *month != "*" {
        return "Custom schedule".to_owned();
    }
    let at = clock_label(hour, minute);
    if *day_of_month == "*" && *day_of_week == "*" {
        return format!("Every day at {at}{suffix}");
    }
    if *day_of_month == "*" {
        return weekday_schedule_label(day_of_week, &at)
            .map_or_else(|| "Custom schedule".to_owned(), |s| format!("{s}{suffix}"));
    }
    if let Some(month_day) = number_field(day_of_month, 1, 31)
        && *day_of_week == "*"
    {
        return format!("Monthly on the {} at {at}{suffix}", ordinal(month_day));
    }
    "Custom schedule".to_owned()
}

/// Whether a task is enabled once its approval goes through.
pub fn scheduled_task_enabled_after_approval(action: &str, enabled: Option<bool>) -> bool {
    match action {
        "resume" => true,
        "pause" => false,
        _ => enabled != Some(false),
    }
}
