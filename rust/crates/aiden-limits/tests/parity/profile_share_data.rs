//! port-of: renderer/lib/profile-share-data.test.ts

use aiden_limits::profile_share_data::build_profile_share_data;
use aiden_limits::usage_store::{UsageDay, UsageModelSummary, UsageSummary, UsageTokens, UsageTotals};
use pretty_assertions::assert_eq;

const NAME: &str = "Ada Lovelace";

fn total(total: f64) -> UsageTokens {
    UsageTokens { total, ..UsageTokens::default() }
}

fn day(date: &str, requests: f64, tokens: f64) -> UsageDay {
    UsageDay {
        date: date.to_owned(),
        requests,
        reported_token_requests: if tokens > 0.0 { requests } else { 0.0 },
        unmetered_requests: if tokens > 0.0 { 0.0 } else { requests },
        tokens: total(tokens),
        hosted_cost_usd: 0.0,
    }
}

fn model(id: &str, local: bool, requests: f64, tokens: f64) -> UsageModelSummary {
    UsageModelSummary {
        provider_id: "provider".to_owned(),
        provider_label: "Provider".to_owned(),
        model_id: id.to_owned(),
        model_label: id.to_owned(),
        local,
        requests,
        reported_token_requests: if tokens > 0.0 { requests } else { 0.0 },
        unmetered_requests: if tokens > 0.0 { 0.0 } else { requests },
        tokens: total(tokens),
        hosted_cost_usd: 0.0,
    }
}

fn all_time_summary() -> UsageSummary {
    UsageSummary {
        range: "all".to_owned(),
        start_date: "2024-01-01".to_owned(),
        end_date: "2026-07-21".to_owned(),
        totals: UsageTotals {
            requests: 13.0,
            completed_requests: 13.0,
            reported_token_requests: 4.0,
            unmetered_requests: 9.0,
            local_requests: 9.0,
            costed_requests: 4.0,
            hosted_cost_usd: 0.02,
            active_days: 2.0,
            current_streak: 1.0,
            longest_streak: 1.0,
            tokens: UsageTokens { input: 70.0, output: 20.0, cache_read: 10.0, reasoning: 5.0, ..total(100.0) },
            ..UsageTotals::default()
        },
        days: vec![day("2024-01-01", 4.0, 100.0), day("2026-07-21", 9.0, 0.0)],
        models: vec![model("hosted", false, 4.0, 100.0), model("local", true, 9.0, 0.0)],
    }
}

fn since(start: &str) -> UsageSummary {
    let mut summary = all_time_summary();
    summary.start_date = start.to_owned();
    summary.days.retain(|day| day.date.as_str() >= start);
    summary
}

/// ts: builds a curated all-time share summary with a latest-year heatmap
#[test]
fn builds_a_curated_all_time_share_summary_with_a_latest_year_heatmap() {
    let data = build_profile_share_data(NAME, &all_time_summary());
    assert_eq!(data.range_label, "All time");
    assert_eq!(data.activity_range_label, "Latest year activity");
    assert_eq!(data.activity_active_days, "1");
    assert!(data.calendar.week_count <= 53);
    assert!(!data.calendar.cells.iter().any(|cell| cell.date == "2024-01-01"));
    assert_eq!(data.top_models[0].model_id, "local");
    assert_eq!(data.token_mix.iter().map(|item| item.value).sum::<f64>(), 100.0);
    assert_eq!(data.token_coverage, "31%");
}

/// ts: keeps shorter selected ranges intact and compacts long streak values
#[test]
fn keeps_shorter_selected_ranges_intact_and_compacts_long_streak_values() {
    let mut summary = since("2026-04-23");
    summary.range = "90d".to_owned();
    summary.totals.current_streak = 12_345.0;
    summary.totals.longest_streak = 98_765.0;
    let data = build_profile_share_data(NAME, &summary);
    assert_eq!(data.range_label, "90 days");
    assert_eq!(data.activity_range_label, "90 days activity");
    assert!(data.calendar.week_count <= 14);
    assert_eq!(data.current_streak, "12.3K days");
    assert_eq!(data.longest_streak, "98.8K days");
}

/// ts: labels a new all-time profile as all-time activity when it does not need clipping
#[test]
fn labels_a_new_all_time_profile_as_all_time_activity_when_it_does_not_need_clipping() {
    let data = build_profile_share_data(NAME, &since("2026-07-01"));
    assert_eq!(data.activity_range_label, "All time activity");
}
