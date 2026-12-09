//! port-of: renderer/lib/github-pause.test.ts

use aiden_github::pause::{
    PauseStatusSnapshot, format_github_paused_until_with_offset, github_paused_until, keep_pull_request_while_paused,
    paused_poll_interval,
};
use time::{Date, Month, PrimitiveDateTime, Time, UtcOffset};

const MINUTE: i64 = 60_000;

fn wed_oct_7_2026_15_00_ms() -> i64 {
    let dt = PrimitiveDateTime::new(
        Date::from_calendar_date(2026, Month::October, 7).expect("date"),
        Time::from_hms(15, 0, 0).expect("time"),
    )
    .assume_utc();
    dt.unix_timestamp() * 1_000
}

/// ts: a pause lasts until GitHub's retry time and no longer
#[test]
fn a_pause_lasts_until_github_retry_time_and_no_longer() {
    let now = wed_oct_7_2026_15_00_ms();
    assert_eq!(
        github_paused_until(
            Some(&PauseStatusSnapshot { availability: Some("rate-limited".into()), retry_at: Some(now + MINUTE) }),
            now
        ),
        Some(now + MINUTE)
    );
    assert_eq!(
        github_paused_until(
            Some(&PauseStatusSnapshot { availability: Some("rate-limited".into()), retry_at: Some(now - 1) }),
            now
        ),
        None
    );
    assert_eq!(
        github_paused_until(
            Some(&PauseStatusSnapshot { availability: Some("rate-limited".into()), retry_at: None }),
            now
        ),
        None
    );
    assert_eq!(
        github_paused_until(
            Some(&PauseStatusSnapshot { availability: Some("error".into()), retry_at: Some(now + MINUTE) }),
            now
        ),
        None
    );
    assert_eq!(github_paused_until::<PauseStatusSnapshot>(None, now), None);
}

/// ts: polling waits out a pause longer than its interval
#[test]
fn polling_waits_out_a_pause_longer_than_its_interval() {
    let now = wed_oct_7_2026_15_00_ms();
    let five_minutes = 5 * MINUTE;
    let paused = PauseStatusSnapshot { availability: Some("rate-limited".into()), retry_at: Some(now + 15 * MINUTE) };
    let next = now + paused_poll_interval(Some(&paused), now, five_minutes);
    assert!(next > paused.retry_at.expect("retry_at"), "the next poll lands after the pause");
    assert!(next <= paused.retry_at.expect("retry_at") + 5_000);
    assert_eq!(
        paused_poll_interval(
            Some(&PauseStatusSnapshot { availability: Some("rate-limited".into()), retry_at: Some(now + MINUTE) }),
            now,
            five_minutes
        ),
        five_minutes
    );
    assert_eq!(
        paused_poll_interval(
            Some(&PauseStatusSnapshot { availability: Some("ready".into()), retry_at: None }),
            now,
            five_minutes
        ),
        five_minutes
    );
}

/// ts: a paused answer keeps the last pull request; other answers replace it
#[test]
fn a_paused_answer_keeps_the_last_pull_request_other_answers_replace_it() {
    let pr = 7u64;
    assert_eq!(keep_pull_request_while_paused(Some(&pr), Some("rate-limited"), None), Some(7));
    assert_eq!(keep_pull_request_while_paused(Some(&pr), Some("no-pull-request"), None), None);
    assert_eq!(keep_pull_request_while_paused::<u64>(None, Some("rate-limited"), None), None);
}

/// ts: the pause is worded with the local time, and the day when it is not today
#[test]
fn the_pause_is_worded_with_the_local_time_and_the_day_when_it_is_not_today() {
    let now = wed_oct_7_2026_15_00_ms();
    let today = format_github_paused_until_with_offset(now + 45 * MINUTE, now, UtcOffset::UTC);
    assert_eq!(today, "GitHub paused until 3:45 PM");
    let tomorrow = format_github_paused_until_with_offset(now + 10 * 60 * MINUTE, now, UtcOffset::UTC);
    assert_eq!(tomorrow, "GitHub paused until Thu 1:00 AM");
}
