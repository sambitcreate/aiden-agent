//! port-of: renderer/shared/assistant-turn-stats.test.ts

use aiden_json::{Value, json};
use aiden_protocol::{GenerationTimeline, GenerationTimelineStatus};
use aiden_shared::assistant_turn_stats::{
    AssistantTurnStatsV1, AssistantTurnUsageV1, TurnFooterKind, TurnUsageSample, add_turn_usage, format_token_count,
    format_turn_duration, parse_assistant_turn_stats_v1, turn_footer_items,
};
use aiden_testkit::assert_json_eq;

fn sample(input: f64, output: f64, cache_read: f64, cache_write: f64) -> TurnUsageSample {
    TurnUsageSample { input, output, cache_read, cache_write, total: input + output + cache_read + cache_write }
}

fn usage(
    input: f64,
    output: f64,
    cache_read: f64,
    cache_write: f64,
    total: f64,
    requests: f64,
) -> AssistantTurnUsageV1 {
    AssistantTurnUsageV1 { input, output, cache_read, cache_write, total, requests }
}

/// ts: a tool loop's usage is summed across every request in the turn
#[test]
fn a_tool_loops_usage_is_summed_across_every_request_in_the_turn() {
    let mut total = add_turn_usage(None, Some(&sample(1_000.0, 50.0, 4_000.0, 0.0)));
    total = add_turn_usage(total, None); // A request with no reported usage.
    total = add_turn_usage(total, Some(&sample(200.0, 400.0, 5_000.0, 300.0)));
    assert_eq!(total, Some(usage(1_200.0, 450.0, 9_000.0, 300.0, 10_950.0, 2.0)));
    // Nothing reported at all stays unknown rather than becoming zero.
    assert_eq!(add_turn_usage(None, None), None);
}

/// ts: provider noise never produces negative or fractional counts
#[test]
fn provider_noise_never_produces_negative_or_fractional_counts() {
    let total = add_turn_usage(
        None,
        Some(&TurnUsageSample {
            input: -5.0,
            output: 12.7,
            cache_read: f64::NAN,
            cache_write: f64::INFINITY,
            total: 12.7,
        }),
    );
    assert_eq!(total, Some(usage(0.0, 12.0, 0.0, 0.0, 12.0, 1.0)));
}

/// ts: stored stats replay only when every field is plausible
#[test]
fn stored_stats_replay_only_when_every_field_is_plausible() {
    let valid = json!({
        "version": 1,
        "startedAt": 1_000,
        "finishedAt": 4_000,
        "usage": {"input": 10, "output": 5, "cacheRead": 0, "cacheWrite": 0, "total": 15, "requests": 1},
    });
    assert_json_eq(&parse_assistant_turn_stats_v1(&valid).unwrap().to_value(), &valid);
    assert_json_eq(
        &parse_assistant_turn_stats_v1(&json!({"version": 1, "startedAt": 1_000, "finishedAt": 1_000}))
            .unwrap()
            .to_value(),
        &json!({"version": 1, "startedAt": 1_000, "finishedAt": 1_000}),
    );
    // Extra keys (for example a smuggled prompt) are not carried forward.
    let mut with_extra = valid.clone();
    with_extra.as_object_mut().unwrap().insert("prompt", Value::from("secret"));
    let parsed = parse_assistant_turn_stats_v1(&with_extra).unwrap().to_value();
    assert!(parsed.get("prompt").is_none());

    let with = |key: &str, value: Value| {
        let mut v = valid.clone();
        v.as_object_mut().unwrap().insert(key, value);
        v
    };
    let with_usage = |key: &str, value: Value| {
        let mut u = valid.get("usage").unwrap().clone();
        u.as_object_mut().unwrap().insert(key, value);
        with("usage", u)
    };
    for malformed in [
        Value::Null,
        json!([]),
        Value::from("stats"),
        with("version", json!(2)),
        with("finishedAt", json!(500)),
        with("startedAt", Value::Number(f64::NAN)),
        with("finishedAt", json!(1_000 + 8 * 24 * 60 * 60 * 1_000_i64)),
        with_usage("output", json!(-1)),
        with_usage("input", json!(1.5)),
        with_usage("requests", json!(0)),
        with("usage", Value::from("lots")),
    ] {
        assert_eq!(parse_assistant_turn_stats_v1(&malformed), None, "{}", aiden_json::to_string(&malformed));
    }
}

/// ts: token counts and durations stay short enough for one footer line
#[test]
fn token_counts_and_durations_stay_short_enough_for_one_footer_line() {
    assert_eq!(format_token_count(830.0), "830");
    assert_eq!(format_token_count(1_000.0), "1k");
    assert_eq!(format_token_count(12_400.0), "12.4k");
    assert_eq!(format_token_count(245_000.0), "245k");
    assert_eq!(format_token_count(999_999.0), "1M");
    assert_eq!(format_token_count(1_250_000.0), "1.3M");

    assert_eq!(format_turn_duration(0.0), "0.1s");
    assert_eq!(format_turn_duration(840.0), "0.8s");
    assert_eq!(format_turn_duration(5_000.0), "5s");
    assert_eq!(format_turn_duration(12_400.0), "12s");
    assert_eq!(format_turn_duration(185_000.0), "3m 5s");
    assert_eq!(format_turn_duration(120_000.0), "2m");
    assert_eq!(format_turn_duration(3_720_000.0), "1h 2m");
}

/// ts: the footer lists only facts that are actually known
#[test]
fn the_footer_lists_only_facts_that_are_actually_known() {
    let stats = AssistantTurnStatsV1 {
        started_at: 0.0,
        finished_at: 3_000.0,
        usage: Some(usage(100.0, 20.0, 900.0, 0.0, 1_020.0, 1.0)),
    };
    let items = turn_footer_items(Some(&stats), None, Some("  gpt-5  "));
    let pairs: Vec<_> = items.iter().map(|i| (i.kind, i.text.as_str())).collect();
    assert_eq!(
        pairs,
        [
            (TurnFooterKind::Duration, "3s"),
            (TurnFooterKind::Model, "gpt-5"),
            (TurnFooterKind::Tokens, "1k in · 20 out")
        ]
    );
    assert_eq!(items[2].description, "1,000 input tokens, 900 from cache, 20 output tokens across 1 request");

    // A local runtime that reports zero usage shows no misleading "0 in".
    let zero = AssistantTurnStatsV1 {
        started_at: 0.0,
        finished_at: 1_000.0,
        usage: Some(usage(0.0, 0.0, 0.0, 0.0, 0.0, 1.0)),
    };
    let kinds: Vec<_> = turn_footer_items(Some(&zero), None, None).iter().map(|i| i.kind).collect();
    assert_eq!(kinds, [TurnFooterKind::Duration]);
    assert!(turn_footer_items(None, None, Some(" ")).is_empty());
}

/// ts: older messages fall back to a settled timeline for duration
#[test]
fn older_messages_fall_back_to_a_settled_timeline_for_duration() {
    let timeline = |status: GenerationTimelineStatus, finished_at: Option<f64>| GenerationTimeline {
        version: 3,
        generation_id: "g".into(),
        status,
        started_at: 1_000.0,
        finished_at,
        steps: Vec::new(),
        cancellation_origin: None,
        claim_check: None,
        extra: Default::default(),
    };
    let texts: Vec<_> =
        turn_footer_items(None, Some(&timeline(GenerationTimelineStatus::Completed, Some(46_000.0))), None)
            .into_iter()
            .map(|i| i.text)
            .collect();
    assert_eq!(texts, ["45s"]);
    assert!(turn_footer_items(None, Some(&timeline(GenerationTimelineStatus::Running, None)), None).is_empty());
}
