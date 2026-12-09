//! GitHub reads pause after a rate limit until the time GitHub gave.
//!
//! Port of `renderer/lib/github-pause.ts`.

use time::{OffsetDateTime, UtcOffset, Weekday};

/// Any status that may represent a rate-limited GitHub response.
pub trait GitHubPauseStatus {
    fn availability(&self) -> Option<&str>;
    fn retry_at(&self) -> Option<i64>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PauseStatusSnapshot {
    pub availability: Option<String>,
    pub retry_at: Option<i64>,
}

impl GitHubPauseStatus for PauseStatusSnapshot {
    fn availability(&self) -> Option<&str> {
        self.availability.as_deref()
    }
    fn retry_at(&self) -> Option<i64> {
        self.retry_at
    }
}

/// When a `rate-limited` answer may be retried, if that is still ahead.
pub fn github_paused_until<S: GitHubPauseStatus>(status: Option<&S>, now_ms: i64) -> Option<i64> {
    let status = status?;
    if status.availability() == Some("rate-limited")
        && let Some(retry_at) = status.retry_at()
        && retry_at > now_ms
    {
        return Some(retry_at);
    }
    None
}

/// The poll interval, stretched so the next poll lands after a pause ends.
pub fn paused_poll_interval<S: GitHubPauseStatus>(status: Option<&S>, now_ms: i64, interval_ms: i64) -> i64 {
    match github_paused_until(status, now_ms) {
        None => interval_ms,
        Some(until) => interval_ms.max(until - now_ms + 1_000),
    }
}

/// While paused, keep showing the pull request from the last good answer.
pub fn keep_pull_request_while_paused<P: Clone>(
    previous_pr: Option<&P>,
    next_availability: Option<&str>,
    next_pr: Option<P>,
) -> Option<P> {
    if next_availability == Some("rate-limited") && next_pr.is_none() {
        return previous_pr.cloned();
    }
    next_pr
}

fn weekday_short(w: Weekday) -> &'static str {
    match w {
        Weekday::Monday => "Mon",
        Weekday::Tuesday => "Tue",
        Weekday::Wednesday => "Wed",
        Weekday::Thursday => "Thu",
        Weekday::Friday => "Fri",
        Weekday::Saturday => "Sat",
        Weekday::Sunday => "Sun",
    }
}

/// `"GitHub paused until 3:45 PM"` in the given offset; adds the day when it is not today.
pub fn format_github_paused_until_with_offset(retry_at_ms: i64, now_ms: i64, offset: UtcOffset) -> String {
    let until = OffsetDateTime::from_unix_timestamp_nanos(i128::from(retry_at_ms) * 1_000_000)
        .unwrap_or(OffsetDateTime::UNIX_EPOCH)
        .to_offset(offset);
    let now = OffsetDateTime::from_unix_timestamp_nanos(i128::from(now_ms) * 1_000_000)
        .unwrap_or(OffsetDateTime::UNIX_EPOCH)
        .to_offset(offset);
    let same_day = until.date() == now.date();
    let hour24 = until.hour();
    let (hour12, meridiem) = match hour24 {
        0 => (12, "AM"),
        1..=11 => (hour24, "AM"),
        12 => (12, "PM"),
        _ => (hour24 - 12, "PM"),
    };
    let time_str = format!("{hour12}:{:02} {meridiem}", until.minute());
    if same_day {
        format!("GitHub paused until {time_str}")
    } else {
        format!("GitHub paused until {} {time_str}", weekday_short(until.weekday()))
    }
}

/// `"GitHub paused until 3:45 PM"` in UTC; use [`format_github_paused_until_with_offset`] for a
/// specific local offset.
pub fn format_github_paused_until(retry_at_ms: i64, now_ms: i64) -> String {
    format_github_paused_until_with_offset(retry_at_ms, now_ms, UtcOffset::UTC)
}
