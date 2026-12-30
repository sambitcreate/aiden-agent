//! What a routine's row and card say about when it runs: `renderer/shared/bot-routine-label.ts`
//! and the time-zone names of `renderer/shared/bot-routine-proposals.ts`.

use std::collections::HashMap;
use std::sync::OnceLock;

use aiden_schedule::bot_routine::parse_bot_routine_date;
use aiden_schedule::types::BotRoutineSchedule;
use aiden_shared::bots::computer_noun::local_computer_noun_str;

const DAY_NAMES: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const SHORT_DAY_NAMES: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const SHORT_MONTH_NAMES: [&str; 12] =
    ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// `Intl.DateTimeFormat("en-US", { timeZoneName: "longGeneric" })` for every IANA name the pinned
/// runtime knows: `<name>\t<zone> <zone> …`.
const TIMEZONE_NAMES: &str = include_str!("timezone_names.tsv");

/// What a link routine says while remote access is off (`ROUTINE_LINK_OFF_DESCRIPTION`).
pub const ROUTINE_LINK_OFF_DESCRIPTION: &str =
    "Turn on remote access in Settings → Connections → Control this device to use this routine's link.";

/// What a link routine's link is, naming this computer by its platform (`routineLinkDescription`).
pub fn routine_link_description(platform: Option<&str>) -> String {
    let computer = local_computer_noun_str(platform);
    format!(
        "Works on your network or Tailscale while this {computer} is awake. It is shown only now; New link makes another and stops this one. The {computer}'s certificate is self-signed, so callers may need to allow that (curl -k)."
    )
}

/// "9:05 AM".
pub(crate) fn clock_12h(hour: u8, minute: u8) -> String {
    let period = if hour < 12 { "AM" } else { "PM" };
    let hour = if hour.is_multiple_of(12) { 12 } else { hour % 12 };
    format!("{hour}:{minute:02} {period}")
}

fn clock_time(value: &str) -> String {
    let (hour, minute) = value.split_once(':').unwrap_or_default();
    clock_12h(hour.parse().unwrap_or(0), minute.parse().unwrap_or(0))
}

fn ordinal(value: u8) -> String {
    let suffix = match (value % 100, value % 10) {
        (11..=13, _) => "th",
        (_, 1) => "st",
        (_, 2) => "nd",
        (_, 3) => "rd",
        _ => "th",
    };
    format!("{value}{suffix}")
}

fn weekly_phrase(days: &[u8]) -> String {
    let mut unique: Vec<usize> = days.iter().map(|day| usize::from(*day)).filter(|day| *day < 7).collect();
    unique.sort_unstable();
    unique.dedup();
    if unique.len() == 7 {
        return "Every day".to_owned();
    }
    if unique == [1, 2, 3, 4, 5] {
        return "Weekdays".to_owned();
    }
    if let [day] = unique.as_slice() {
        return format!("Every {}", DAY_NAMES[*day]);
    }
    let names: Vec<&str> = unique.iter().map(|day| SHORT_DAY_NAMES[*day]).collect();
    match names.split_last() {
        Some((last, rest)) => format!("Every {} and {last}", rest.join(", ")),
        None => "Every ".to_owned(),
    }
}

/// Plain-language row label, for example "Every Sunday at 8:41 AM" (`formatBotRoutineLabel`). With
/// `current_year`, a one-off routine outside this year also names its year.
pub fn format_bot_routine_label(schedule: &BotRoutineSchedule, current_year: Option<i32>) -> String {
    match schedule {
        BotRoutineSchedule::Daily { time } => format!("Every day at {}", clock_time(time)),
        BotRoutineSchedule::Weekdays { time } => format!("Weekdays at {}", clock_time(time)),
        BotRoutineSchedule::Weekly { days, time } => format!("{} at {}", weekly_phrase(days), clock_time(time)),
        BotRoutineSchedule::Monthly { day, time } => {
            format!("Monthly on the {} at {}", ordinal(*day), clock_time(time))
        }
        BotRoutineSchedule::Once { date, time } => {
            let Ok((year, month, day)) = parse_bot_routine_date(date) else {
                return format!("Once on {date} at {}", clock_time(time));
            };
            let suffix = match current_year {
                Some(current) if current != year => format!(", {year}"),
                _ => String::new(),
            };
            format!("Once on {} {day}{suffix} at {}", SHORT_MONTH_NAMES[usize::from(month) - 1], clock_time(time))
        }
    }
}

/// The person-readable name of a timezone, e.g. "Pacific Time"; the IANA id when there is none
/// (`botRoutineTimezoneName`).
pub fn bot_routine_timezone_name(timezone: &str) -> String {
    static NAMES: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    let bare =
        timezone.get(..4).filter(|prefix| prefix.eq_ignore_ascii_case("etc/")).map_or(timezone, |_| &timezone[4..]);
    if ["UTC", "UCT", "GMT", "Zulu", "Universal"].iter().any(|name| name.eq_ignore_ascii_case(bare)) {
        return "UTC".to_owned();
    }
    let names = NAMES.get_or_init(|| {
        TIMEZONE_NAMES
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .flat_map(|(name, zones)| zones.split(' ').map(move |zone| (zone, name)))
            .collect()
    });
    names.get(timezone).map_or_else(|| timezone.to_owned(), |name| (*name).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rust-only: every schedule kind reads as the TS label does.
    #[test]
    fn labels_read_like_the_ts_ones() {
        let time = || "09:05".to_owned();
        let weekly = |days: &[u8]| BotRoutineSchedule::Weekly { days: days.to_vec(), time: "17:00".into() };
        for (schedule, label) in [
            (BotRoutineSchedule::Daily { time: "00:00".into() }, "Every day at 12:00 AM"),
            (BotRoutineSchedule::Weekdays { time: "12:30".into() }, "Weekdays at 12:30 PM"),
            (weekly(&[0]), "Every Sunday at 5:00 PM"),
            (weekly(&[6, 0]), "Every Sun and Sat at 5:00 PM"),
            (weekly(&[1, 3, 5]), "Every Mon, Wed and Fri at 5:00 PM"),
            (weekly(&[5, 4, 3, 2, 1]), "Weekdays at 5:00 PM"),
            (weekly(&[0, 1, 2, 3, 4, 5, 6]), "Every day at 5:00 PM"),
            (BotRoutineSchedule::Monthly { day: 1, time: time() }, "Monthly on the 1st at 9:05 AM"),
            (BotRoutineSchedule::Monthly { day: 12, time: time() }, "Monthly on the 12th at 9:05 AM"),
            (BotRoutineSchedule::Monthly { day: 23, time: time() }, "Monthly on the 23rd at 9:05 AM"),
            (BotRoutineSchedule::Once { date: "2026-10-09".into(), time: time() }, "Once on Oct 9 at 9:05 AM"),
            (BotRoutineSchedule::Once { date: "2027-03-14".into(), time: time() }, "Once on Mar 14, 2027 at 9:05 AM"),
        ] {
            assert_eq!(format_bot_routine_label(&schedule, Some(2026)), label);
        }
    }

    /// Rust-only: zones read as people say them, and an unknown one keeps its id.
    #[test]
    fn zones_have_readable_names() {
        for (zone, name) in [
            ("America/Los_Angeles", "Pacific Time"),
            ("Asia/Kolkata", "India Standard Time"),
            ("Europe/Berlin", "Central European Time"),
            ("Etc/UTC", "UTC"),
            ("zulu", "UTC"),
            ("Mars/Base", "Mars/Base"),
        ] {
            assert_eq!(bot_routine_timezone_name(zone), name);
        }
    }
}
