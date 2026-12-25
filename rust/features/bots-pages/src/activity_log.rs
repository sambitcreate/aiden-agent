//! Bot Activity Log (`renderer/main/bots/bot-activity-log.ts`).
//!
//! The side panel's Activity tab: every step of every reply, newest reply first,
//! grouped under the message or routine that started it.

use crate::activity_steps::{BotRecapStep, BotToolPhase, bot_settle_steps};
use crate::turns::{BotTranscriptEntry, BotTurn, BotTurnStart, BotTurnVisitor, bot_message_row_label, walk_bot_turns};

/// Maximum characters for a shortened activity reply title (`BOT_ACTIVITY_TITLE_CHARS`).
pub const BOT_ACTIVITY_TITLE_CHARS: usize = 60;

/// Enough of a message to fill a title after spaces collapse; a huge message is never copied whole.
const TITLE_SCAN_UNITS: usize = BOT_ACTIVITY_TITLE_CHARS * 4;

/// One reply group in the Bot activity log (`BotActivityReply`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotActivityReply {
    pub id: String,
    pub title: String,
    pub routine: bool,
    pub at: Option<i64>,
    pub steps: Vec<BotRecapStep>,
}

fn short_title(text: &str, fallback: &str) -> String {
    let start = text.trim_start();
    // Bounded prefix scan: never copy a multi-megabyte string.
    let mut scan_end = 0;
    let mut units = 0;
    for (idx, ch) in start.char_indices() {
        let u = ch.len_utf16();
        if units + u > TITLE_SCAN_UNITS {
            break;
        }
        units += u;
        scan_end = idx + ch.len_utf8();
    }
    let clipped = scan_end < start.len();
    let slice = &start[..scan_end];
    let mut collapsed = String::new();
    let mut in_ws = false;
    for ch in slice.chars() {
        if ch.is_whitespace() {
            if !collapsed.is_empty() {
                in_ws = true;
            }
        } else {
            if in_ws {
                collapsed.push(' ');
                in_ws = false;
            }
            collapsed.push(ch);
        }
    }
    if collapsed.is_empty() {
        return fallback.to_owned();
    }
    let count = collapsed.chars().count();
    if count <= BOT_ACTIVITY_TITLE_CHARS && !clipped {
        return collapsed;
    }
    let prefix: String = collapsed.chars().take(BOT_ACTIVITY_TITLE_CHARS - 1).collect();
    format!("{}…", prefix.trim_end())
}

fn reply_title(start: &BotTurnStart) -> (String, bool) {
    match start {
        BotTurnStart::User { text, image_count, .. } => {
            let fallback = if *image_count == 1 {
                "Photo".to_owned()
            } else if *image_count > 1 {
                format!("{image_count} photos")
            } else {
                "Message".to_owned()
            };
            (short_title(text, &fallback), false)
        }
        BotTurnStart::QuestionAnswer { text, .. } => (short_title(text, "Answer"), false),
        BotTurnStart::HandoffResult { .. } => ("Hand-off".to_owned(), false),
        BotTurnStart::BotMessage { kind, bot_name, .. } => {
            (short_title(&bot_message_row_label(*kind, bot_name), "Bot message"), false)
        }
        BotTurnStart::Routine { label, .. } => (short_title(label, "Routine"), true),
        BotTurnStart::Assistant { .. } => ("Reply".to_owned(), false),
    }
}

/// Newest reply first; steps in the order they ran; a reply with no steps is left out (`botActivityLog`).
pub fn bot_activity_log(entries: &[BotTranscriptEntry], running: bool) -> Vec<BotActivityReply> {
    struct LogVisitor {
        log: Vec<BotActivityReply>,
    }
    impl BotTurnVisitor for LogVisitor {
        fn on_end(&mut self, turn: BotTurn, live: bool) {
            let steps: Vec<BotRecapStep> =
                turn.steps.into_iter().filter(|step| step.kind != BotToolPhase::Waiting).collect();
            if steps.is_empty() {
                return;
            }
            let (title, routine) = reply_title(&turn.start);
            let settled = if live { steps } else { bot_settle_steps(&steps, turn.stopped || turn.interrupted) };
            self.log.push(BotActivityReply {
                id: turn.start.id().to_owned(),
                title,
                routine,
                at: turn.start_at,
                steps: settled,
            });
        }
    }
    let mut visitor = LogVisitor { log: Vec::new() };
    walk_bot_turns(entries, running, &mut visitor);
    visitor.log.reverse();
    visitor.log
}

/// Civil date components (year, month 1..=12, day 1..=31, hour 0..=23, minute 0..=59) from UTC ms.
fn utc_components(ms: i64) -> (i64, u32, u32, u32, u32) {
    let total_secs = ms.div_euclid(1_000);
    let days = total_secs.div_euclid(86_400);
    let secs_of_day = total_secs.rem_euclid(86_400) as u32;
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    // Howard Hinnant's civil-from-days algorithm.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let year = y + i64::from(m <= 2);
    (year, m, d, hour, minute)
}

fn month_short(m: u32) -> &'static str {
    match m {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        _ => "Dec",
    }
}

fn format_clock_12h(hour: u32, minute: u32) -> String {
    let suffix = if hour < 12 { "AM" } else { "PM" };
    let h12 = match hour % 12 {
        0 => 12,
        h => h,
    };
    format!("{h12}:{minute:02} {suffix}")
}

/// "Today, 6:41 PM", "Yesterday, 9:05 AM", "Oct 6, 7:00 PM"; "Earlier" when the time is unknown (`formatBotActivityWhen`).
pub fn format_bot_activity_when(at: Option<i64>, now: i64) -> String {
    let Some(at) = at else {
        return "Earlier".to_owned();
    };
    let at_day = at.div_euclid(86_400_000);
    let now_day = now.div_euclid(86_400_000);
    let days = now_day - at_day;
    let (_y, m, d, hour, minute) = utc_components(at);
    let time = format_clock_12h(hour, minute);
    if days <= 0 {
        format!("Today, {time}")
    } else if days == 1 {
        format!("Yesterday, {time}")
    } else {
        format!("{} {d}, {time}", month_short(m))
    }
}

/// "10/6/2026, 7:00:00 PM", as `Date.toLocaleString()` writes it, from local milliseconds.
pub fn format_bot_local_date_time(local_ms: i64) -> String {
    let (year, month, day, hour, minute) = utc_components(local_ms);
    let second = local_ms.div_euclid(1_000).rem_euclid(60);
    let clock = format_clock_12h(hour, minute);
    let (time, half) = clock.split_once(' ').unwrap_or((&clock, ""));
    format!("{month}/{day}/{year}, {time}:{second:02} {half}")
}
