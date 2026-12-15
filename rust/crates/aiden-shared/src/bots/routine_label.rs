//! Plain-language routine row labels: `renderer/shared/bot-routine-label.ts`.

use super::routine_schedule::{BotRoutineSchedule, parse_bot_routine_date, parse_bot_routine_time};

const DAY_NAMES: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const SHORT_DAY_NAMES: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const SHORT_MONTH_NAMES: [&str; 12] =
    ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

fn clock_time(value: &str) -> String {
    let (hour, minute) = parse_bot_routine_time(value).unwrap_or((0, 0));
    let period = if hour < 12 { "AM" } else { "PM" };
    let display_hour = if hour % 12 == 0 { 12 } else { hour % 12 };
    format!("{display_hour}:{minute:02} {period}")
}

fn ordinal(value: u8) -> String {
    let last_two = value % 100;
    if (11..=13).contains(&last_two) {
        return format!("{value}th");
    }
    match value % 10 {
        1 => format!("{value}st"),
        2 => format!("{value}nd"),
        3 => format!("{value}rd"),
        _ => format!("{value}th"),
    }
}

fn join_names(names: &[&str]) -> String {
    if names.len() <= 1 {
        return names.join("");
    }
    let (last, rest) = names.split_last().unwrap_or((&"", &[]));
    format!("{} and {last}", rest.join(", "))
}

fn weekly_phrase(days: &[u8]) -> String {
    let mut unique: Vec<usize> = days.iter().map(|day| usize::from(*day)).filter(|day| *day < 7).collect();
    unique.sort_unstable();
    unique.dedup();
    if unique.len() == 7 {
        return "Every day".to_owned();
    }
    if unique.len() == 5 && unique.iter().enumerate().all(|(index, day)| *day == index + 1) {
        return "Weekdays".to_owned();
    }
    if let [day] = unique.as_slice() {
        return format!("Every {}", DAY_NAMES[*day]);
    }
    let names: Vec<&str> = unique.iter().map(|day| SHORT_DAY_NAMES[*day]).collect();
    format!("Every {}", join_names(&names))
}

/// `formatBotRoutineLabel`: plain-language row label, for example "Every Sunday at 8:41 AM".
/// With `current_year`, a one-off routine outside this year also names its year.
pub fn format_bot_routine_label(schedule: &BotRoutineSchedule, current_year: Option<i32>) -> String {
    let at = format!("at {}", clock_time(schedule.time()));
    match schedule {
        BotRoutineSchedule::Daily { .. } => format!("Every day {at}"),
        BotRoutineSchedule::Weekdays { .. } => format!("Weekdays {at}"),
        BotRoutineSchedule::Weekly { days, .. } => format!("{} {at}", weekly_phrase(days)),
        BotRoutineSchedule::Monthly { day, .. } => format!("Monthly on the {} {at}", ordinal(*day)),
        BotRoutineSchedule::Once { date, .. } => {
            let (year, month, day) = parse_bot_routine_date(date).unwrap_or((0, 1, 1));
            let year_suffix = match current_year {
                Some(current) if current != year => format!(", {year}"),
                _ => String::new(),
            };
            format!(
                "Once on {} {day}{year_suffix} {at}",
                SHORT_MONTH_NAMES.get(usize::from(month).saturating_sub(1)).copied().unwrap_or("")
            )
        }
    }
}
