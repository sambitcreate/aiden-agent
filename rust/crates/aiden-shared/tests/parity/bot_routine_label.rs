//! port-of: renderer/shared/bot-routine-label.test.ts

use aiden_json::{Value, json};
use aiden_shared::bots::routine_label::format_bot_routine_label;
use aiden_shared::bots::routine_schedule::{
    BotRoutineSchedule, bot_routine_cron, format_utc_iso_ms, next_bot_routine_fire, parse_bot_routine_schedule,
    parse_utc_iso_ms,
};
use aiden_shared::bots::util::has_exact_keys;

fn next_fire(schedule: &BotRoutineSchedule, from: &str, timezone: &str) -> String {
    // The cron expression the routine stores is still derived and must parse.
    let cron = bot_routine_cron(schedule).expect("cron");
    assert!(!cron.is_empty());
    let from_ms = parse_utc_iso_ms(from).expect("from timestamp");
    let fire = next_bot_routine_fire(schedule, from_ms, timezone).expect("next fire");
    format_utc_iso_ms(fire)
}

/// ts: friendly labels read like plain sentences
#[test]
fn friendly_labels_read_like_plain_sentences() {
    assert_eq!(
        format_bot_routine_label(&BotRoutineSchedule::Daily { time: "09:00".into() }, None),
        "Every day at 9:00 AM"
    );
    assert_eq!(
        format_bot_routine_label(&BotRoutineSchedule::Weekdays { time: "07:30".into() }, None),
        "Weekdays at 7:30 AM"
    );
    assert_eq!(
        format_bot_routine_label(&BotRoutineSchedule::Weekly { days: vec![0], time: "08:41".into() }, None),
        "Every Sunday at 8:41 AM"
    );
    assert_eq!(
        format_bot_routine_label(&BotRoutineSchedule::Once { date: "2026-10-09".into(), time: "17:00".into() }, None),
        "Once on Oct 9 at 5:00 PM"
    );
}

/// ts: labels cover midnight, noon, several days, and monthly ordinals
#[test]
fn labels_cover_midnight_noon_several_days_and_monthly_ordinals() {
    assert_eq!(
        format_bot_routine_label(&BotRoutineSchedule::Daily { time: "00:05".into() }, None),
        "Every day at 12:05 AM"
    );
    assert_eq!(
        format_bot_routine_label(&BotRoutineSchedule::Daily { time: "12:00".into() }, None),
        "Every day at 12:00 PM"
    );
    assert_eq!(
        format_bot_routine_label(&BotRoutineSchedule::Weekly { days: vec![5, 1, 3], time: "18:15".into() }, None),
        "Every Mon, Wed and Fri at 6:15 PM"
    );
    assert_eq!(
        format_bot_routine_label(&BotRoutineSchedule::Weekly { days: vec![6, 0], time: "10:00".into() }, None),
        "Every Sun and Sat at 10:00 AM"
    );
    assert_eq!(
        format_bot_routine_label(&BotRoutineSchedule::Weekly { days: vec![1, 2, 3, 4, 5], time: "07:30".into() }, None),
        "Weekdays at 7:30 AM"
    );
    assert_eq!(
        format_bot_routine_label(
            &BotRoutineSchedule::Weekly { days: vec![0, 1, 2, 3, 4, 5, 6], time: "09:00".into() },
            None
        ),
        "Every day at 9:00 AM"
    );
    assert_eq!(
        format_bot_routine_label(&BotRoutineSchedule::Monthly { day: 1, time: "09:00".into() }, None),
        "Monthly on the 1st at 9:00 AM"
    );
    assert_eq!(
        format_bot_routine_label(&BotRoutineSchedule::Monthly { day: 22, time: "09:00".into() }, None),
        "Monthly on the 22nd at 9:00 AM"
    );
    assert_eq!(
        format_bot_routine_label(&BotRoutineSchedule::Monthly { day: 13, time: "09:00".into() }, None),
        "Monthly on the 13th at 9:00 AM"
    );
}

/// ts: a one-off routine in another year names the year
#[test]
fn a_one_off_routine_in_another_year_names_the_year() {
    assert_eq!(
        format_bot_routine_label(
            &BotRoutineSchedule::Once { date: "2027-01-02".into(), time: "08:00".into() },
            Some(2026)
        ),
        "Once on Jan 2, 2027 at 8:00 AM"
    );
    assert_eq!(
        format_bot_routine_label(
            &BotRoutineSchedule::Once { date: "2026-01-02".into(), time: "08:00".into() },
            Some(2026)
        ),
        "Once on Jan 2 at 8:00 AM"
    );
}

/// ts: each frequency fires at the moment the person picked
#[test]
fn each_frequency_fires_at_the_moment_the_person_picked() {
    // Thursday 2026-10-08 12:00 UTC.
    let from = "2026-10-08T12:00:00.000Z";
    assert_eq!(next_fire(&BotRoutineSchedule::Daily { time: "09:00".into() }, from, "UTC"), "2026-10-09T09:00:00.000Z");
    assert_eq!(
        next_fire(&BotRoutineSchedule::Weekdays { time: "07:30".into() }, "2026-10-09T08:00:00.000Z", "UTC"),
        "2026-10-12T07:30:00.000Z"
    );
    assert_eq!(
        next_fire(&BotRoutineSchedule::Weekly { days: vec![0], time: "08:41".into() }, from, "UTC"),
        "2026-10-11T08:41:00.000Z"
    );
    assert_eq!(
        next_fire(&BotRoutineSchedule::Monthly { day: 1, time: "09:00".into() }, from, "UTC"),
        "2026-11-01T09:00:00.000Z"
    );
    assert_eq!(
        next_fire(&BotRoutineSchedule::Once { date: "2026-10-09".into(), time: "17:00".into() }, from, "UTC"),
        "2026-10-09T17:00:00.000Z"
    );
    assert_eq!(
        next_fire(&BotRoutineSchedule::Daily { time: "09:00".into() }, from, "America/New_York"),
        "2026-10-08T13:00:00.000Z"
    );
}

/// ts: schedule parsing accepts the picker shapes and rejects anything else
#[test]
fn schedule_parsing_accepts_the_picker_shapes_and_rejects_anything_else() {
    assert_eq!(
        parse_bot_routine_schedule(&json!({"kind": "weekly", "days": [3, 1, 3], "time": "08:00"})).unwrap(),
        BotRoutineSchedule::Weekly { days: vec![1, 3], time: "08:00".into() }
    );
    assert_eq!(
        parse_bot_routine_schedule(&json!({"kind": "once", "date": "2026-02-28", "time": "23:59"})).unwrap(),
        BotRoutineSchedule::Once { date: "2026-02-28".into(), time: "23:59".into() }
    );
    assert_eq!(
        parse_bot_routine_schedule(&json!({"kind": "monthly", "day": 28, "time": "07:30"})).unwrap(),
        BotRoutineSchedule::Monthly { day: 28, time: "07:30".into() }
    );
    let invalid: [Value; 16] = [
        Value::Null,
        json!("0 9 * * *"),
        json!({"kind": "hourly", "time": "09:00"}),
        json!({"kind": "daily", "time": "9:00"}),
        json!({"kind": "daily", "time": "24:00"}),
        json!({"kind": "daily", "time": "09:60"}),
        json!({"kind": "daily", "time": "09:00", "cron": "* * * * *"}),
        json!({"kind": "weekly", "days": [], "time": "09:00"}),
        json!({"kind": "weekly", "days": [7], "time": "09:00"}),
        json!({"kind": "monthly", "day": 0, "time": "09:00"}),
        json!({"kind": "monthly", "day": 29, "time": "09:00"}),
        json!({"kind": "monthly", "day": 30, "time": "09:00"}),
        json!({"kind": "monthly", "day": 31, "time": "09:00"}),
        json!({"kind": "monthly", "day": 32, "time": "09:00"}),
        json!({"kind": "once", "date": "2026-02-30", "time": "09:00"}),
        json!({"kind": "once", "date": "2026-13-01", "time": "09:00"}),
    ];
    for value in invalid {
        let error = parse_bot_routine_schedule(&value).expect_err("invalid schedule must be rejected");
        assert!(error.to_string().to_lowercase().contains("schedule"), "{value:?}: {error}");
    }
    let _ = has_exact_keys;
}
