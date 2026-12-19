//! port-of: renderer/lib/usage-profile-data.test.ts

use aiden_limits::usage_profile_data::{
    UsageScoreMetric, build_activity_calendar, build_token_mix, format_tracked_usd, profile_initials, rank_usage_models,
};
use aiden_limits::usage_store::{UsageDay, UsageModelSummary, UsageSummary, UsageTokens, UsageTotals};
use pretty_assertions::assert_eq;

fn day(date: &str, requests: f64, tokens: UsageTokens) -> UsageDay {
    let reported = if tokens.total > 0.0 { requests } else { 0.0 };
    UsageDay {
        date: date.to_owned(),
        requests,
        reported_token_requests: reported,
        unmetered_requests: requests - reported,
        tokens,
        hosted_cost_usd: 0.0,
    }
}

const TOKENS: UsageTokens = UsageTokens {
    input: 70.0,
    output: 20.0,
    cache_read: 10.0,
    cache_write: 0.0,
    cache_write_1h: None,
    reasoning: 5.0,
    total: 100.0,
};

fn summary() -> UsageSummary {
    UsageSummary {
        range: "7d".to_owned(),
        start_date: "2026-07-15".to_owned(),
        end_date: "2026-07-21".to_owned(),
        totals: UsageTotals { requests: 3.0, reported_token_requests: 1.0, tokens: TOKENS, ..UsageTotals::default() },
        days: vec![day("2026-07-15", 1.0, TOKENS), day("2026-07-21", 2.0, UsageTokens::default())],
        models: Vec::new(),
    }
}

fn hosted() -> UsageModelSummary {
    UsageModelSummary {
        provider_id: "openai".to_owned(),
        provider_label: "OpenAI".to_owned(),
        model_id: "hosted".to_owned(),
        model_label: "Hosted".to_owned(),
        local: false,
        requests: 2.0,
        reported_token_requests: 2.0,
        unmetered_requests: 0.0,
        tokens: UsageTokens { total: 100.0, ..UsageTokens::default() },
        hosted_cost_usd: 0.01,
    }
}

fn local() -> UsageModelSummary {
    UsageModelSummary {
        model_id: "local".to_owned(),
        model_label: "Local".to_owned(),
        local: true,
        requests: 5.0,
        reported_token_requests: 0.0,
        unmetered_requests: 5.0,
        tokens: UsageTokens::default(),
        hosted_cost_usd: 0.0,
        ..hosted()
    }
}

/// ts: aligns activity to complete Sunday-through-Saturday weeks
#[test]
fn aligns_activity_to_complete_sunday_through_saturday_weeks() {
    let calendar = build_activity_calendar(&summary());
    let level = |date: &str| calendar.cells.iter().find(|cell| cell.date == date).map(|cell| cell.level);
    assert_eq!(calendar.cells.first().map(|cell| cell.date.as_str()), Some("2026-07-12"));
    assert_eq!(calendar.cells.last().map(|cell| cell.date.as_str()), Some("2026-07-25"));
    assert_eq!(calendar.cells.len(), 14);
    assert_eq!(calendar.week_count, 2);
    assert_eq!(level("2026-07-15"), Some(3));
    assert_eq!(level("2026-07-21"), Some(4));
    assert!(!calendar.cells[0].in_range);
}

/// ts: keeps leap days in UTC calendar ranges
#[test]
fn keeps_leap_days_in_utc_calendar_ranges() {
    let leap = UsageSummary {
        start_date: "2024-02-25".to_owned(),
        end_date: "2024-03-02".to_owned(),
        days: Vec::new(),
        ..summary()
    };
    let calendar = build_activity_calendar(&leap);
    assert_eq!(calendar.cells.len(), 7);
    assert_eq!(calendar.cells[0].date, "2024-02-25");
    assert_eq!(calendar.cells[4].date, "2024-02-29");
    assert_eq!(calendar.cells[6].date, "2024-03-02");
}

/// ts: keeps local unmetered models in request rankings
#[test]
fn keeps_local_unmetered_models_in_request_rankings() {
    let ids = |models: &[UsageModelSummary], metric| {
        rank_usage_models(models, metric).into_iter().map(|model| model.model_id).collect::<Vec<_>>()
    };
    assert_eq!(ids(&[hosted(), local()], UsageScoreMetric::Requests), ["local", "hosted"]);
    let unpriced = UsageModelSummary { model_id: "unpriced".to_owned(), hosted_cost_usd: 0.0, ..hosted() };
    assert_eq!(ids(&[hosted(), local(), unpriced], UsageScoreMetric::Cost), ["hosted"]);
}

/// ts: builds a mutually exclusive token mix and compact profile initials
#[test]
fn builds_a_mutually_exclusive_token_mix_and_compact_profile_initials() {
    assert_eq!(build_token_mix(&TOKENS).iter().map(|item| item.value).sum::<f64>(), TOKENS.total);
    assert_eq!(profile_initials("Ada Lovelace"), "AL");
    assert_eq!(profile_initials("Aiden"), "A");
    assert_eq!(format_tracked_usd(0.005), "$0.0050");
    assert_eq!(format_tracked_usd(0.00001), "<$0.0001");
}
