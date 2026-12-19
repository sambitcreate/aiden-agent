//! `renderer/lib/profile-share-data.ts`: the numbers on the profile snapshot. Drawing the card and
//! turning it into a PNG belong to the Profile page.

use crate::usage_profile_data::{
    ActivityCalendar, TokenMixItem, UsageScoreMetric, build_activity_calendar, build_token_mix, compact_number,
    date_key, date_key_days, group_thousands, rank_usage_models,
};
use crate::usage_store::{UsageModelSummary, UsageSummary};

/// The snapshot's size in pixels.
pub const PROFILE_SHARE_WIDTH: u32 = 1200;
/// See [`PROFILE_SHARE_WIDTH`].
pub const PROFILE_SHARE_HEIGHT: u32 = 1600;

/// `USAGE_RANGE_LABELS`, in menu order.
pub const USAGE_RANGE_LABELS: [(&str, &str); 5] =
    [("7d", "7 days"), ("30d", "30 days"), ("90d", "90 days"), ("1y", "Past year"), ("all", "All time")];

/// `USAGE_RANGE_LABELS[range]`.
#[must_use]
pub fn usage_range_label(range: &str) -> &'static str {
    USAGE_RANGE_LABELS.iter().find(|(id, _)| *id == range).map_or("", |(_, label)| label)
}

/// `ProfileShareData`: every figure already as text.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileShareData {
    /// Profile name.
    pub name: String,
    /// `90 days`.
    pub range_label: String,
    /// `90 days activity`, or `Latest year activity` when the heatmap shows only the last year.
    pub activity_range_label: String,
    /// Active days inside the heatmap.
    pub activity_active_days: String,
    /// Reported tokens.
    pub reported_tokens: String,
    /// Requests.
    pub requests: String,
    /// Active days in the range.
    pub active_days: String,
    /// `12 days`.
    pub current_streak: String,
    /// `98 days`.
    pub longest_streak: String,
    /// Share of requests with token counts.
    pub token_coverage: String,
    /// Heatmap, at most a year.
    pub calendar: ActivityCalendar,
    /// Token mix.
    pub token_mix: Vec<TokenMixItem>,
    /// The five most used models.
    pub top_models: Vec<UsageModelSummary>,
}

fn streak_label(value: f64) -> String {
    format!("{} {}", compact_number(value), if value == 1.0 { "day" } else { "days" })
}

/// The heatmap of the last 365 days, and whether the range reaches further back.
fn latest_year_calendar(summary: &UsageSummary) -> (ActivityCalendar, bool) {
    let year_start = date_key(date_key_days(&summary.end_date) - 364);
    if year_start <= summary.start_date {
        return (build_activity_calendar(summary), false);
    }
    let mut latest = summary.clone();
    latest.days.retain(|day| day.date >= year_start);
    latest.start_date = year_start;
    (build_activity_calendar(&latest), true)
}

/// `buildProfileShareData`.
#[must_use]
pub fn build_profile_share_data(name: &str, summary: &UsageSummary) -> ProfileShareData {
    let (calendar, clipped) = latest_year_calendar(summary);
    let totals = &summary.totals;
    let coverage =
        if totals.requests > 0.0 { (totals.reported_token_requests / totals.requests * 100.0).round() } else { 0.0 };
    let range_label = usage_range_label(&summary.range).to_owned();
    let active_days = calendar.cells.iter().filter(|cell| cell.in_range && cell.requests > 0.0).count();
    let mut top_models = rank_usage_models(&summary.models, UsageScoreMetric::Requests);
    top_models.truncate(5);
    ProfileShareData {
        name: name.to_owned(),
        activity_range_label: if clipped {
            "Latest year activity".to_owned()
        } else {
            format!("{range_label} activity")
        },
        range_label,
        activity_active_days: group_thousands(&active_days.to_string()),
        reported_tokens: compact_number(totals.tokens.total),
        requests: compact_number(totals.requests),
        active_days: compact_number(totals.active_days),
        current_streak: streak_label(totals.current_streak),
        longest_streak: streak_label(totals.longest_streak),
        token_coverage: format!("{coverage}%"),
        calendar,
        token_mix: build_token_mix(&totals.tokens),
        top_models,
    }
}
