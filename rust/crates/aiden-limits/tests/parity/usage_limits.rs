//! port-of: renderer/shared/usage-limits.test.ts

use aiden_generation_core::contracts::{UsageLimitWaitView, UsageOwner};
use aiden_limits::usage_limits::*;
use aiden_limits::zone::UTC;

use crate::support::utc;

fn now() -> i64 {
    utc(2026, 9, 26, 15, 0) as i64
}

fn wait() -> UsageLimitWaitView {
    UsageLimitWaitView {
        owner: UsageOwner::Chat("chat-1".into()),
        provider_label: "Claude".into(),
        model_id: "opus".into(),
        next_try_at: utc(2026, 9, 26, 15, 40),
        reset_at: None,
        trying: false,
    }
}

fn label(w: &UsageLimitWaitView) -> String {
    usage_limit_wait_label(&w.provider_label, w.next_try_at, w.trying, now(), &UTC)
}

/// ts: a reset reads as a time today, a weekday this week, else a date
#[test]
fn a_reset_reads_as_a_time_today_a_weekday_this_week_else_a_date() {
    assert_eq!(format_usage_limit_time(utc(2026, 9, 26, 15, 40) as i64, now(), &UTC), "at 3:40 PM");
    assert_eq!(format_usage_limit_time(utc(2026, 9, 29, 9, 0) as i64, now(), &UTC), "Thursday at 9:00 AM");
    assert_eq!(format_usage_limit_time(utc(2026, 10, 9, 9, 0) as i64, now(), &UTC), "Nov 9 at 9:00 AM");
}

/// ts: a waiting reply says whose limit and when it tries next, then that it is trying
#[test]
fn a_waiting_reply_says_whose_limit_and_when() {
    assert_eq!(label(&wait()), "Waiting for Claude’s usage limit · next try at 3:40 PM");
    assert_eq!(label(&UsageLimitWaitView { trying: true, ..wait() }), "Trying Claude again…");
    assert_eq!(label(&UsageLimitWaitView { next_try_at: (now() - 1) as f64, ..wait() }), "Trying Claude again…");
    assert_eq!(
        label(&UsageLimitWaitView { provider_label: " ".into(), ..wait() }),
        "Waiting for the provider’s usage limit · next try at 3:40 PM"
    );
}

/// ts: each chat shows its own soonest wait, a test request first
#[test]
fn each_chat_shows_its_own_soonest_wait() {
    let n = now() as f64;
    let mut waits = vec![
        UsageLimitWaitView { owner: UsageOwner::Chat("chat-2".into()), next_try_at: n + 1.0, ..wait() },
        UsageLimitWaitView { next_try_at: n + 60_000.0, ..wait() },
        UsageLimitWaitView { next_try_at: n + 30_000.0, ..wait() },
    ];
    let chat1 = UsageOwner::Chat("chat-1".into());
    assert_eq!(usage_limit_wait_for(&waits, &chat1).unwrap().next_try_at, n + 30_000.0);
    waits.push(UsageLimitWaitView { next_try_at: n + 90_000.0, trying: true, ..wait() });
    assert!(usage_limit_wait_for(&waits, &chat1).unwrap().trying);
    waits.pop();
    assert_eq!(usage_limit_wait_for(&waits, &UsageOwner::Bot("chat-1".into())), None);
}

/// ts: waits from main are read strictly and a bad one is dropped
#[test]
fn waits_from_main_are_read_strictly() {
    let good = UsageLimitWaitView { reset_at: Some(now() as f64 + 1.0), ..wait() };
    let value = usage_limit_wait_to_value(&good);
    let with = |key: &str, v: aiden_json::Value| {
        let mut o = value.as_object().unwrap().clone();
        o.insert(key, v);
        aiden_json::Value::Object(o)
    };
    let list = aiden_json::Value::Array(vec![
        value.clone(),
        with("ownerKind", "team".into()),
        with("nextTryAt", (-1.0).into()),
        "x".into(),
    ]);
    assert_eq!(parse_usage_limit_waits(&list), vec![good]);
    assert_eq!(parse_usage_limit_waits(&aiden_json::Value::Object(aiden_json::Object::new())), vec![]);
}
