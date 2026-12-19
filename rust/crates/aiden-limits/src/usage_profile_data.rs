//! `renderer/lib/usage-profile-data.ts`: what the Profile page shows of the usage store. The
//! activity calendar, the model ranking, the token mix, and how its numbers read.

use std::cmp::Ordering;
use std::collections::HashMap;

use aiden_shared::js::locale_compare;

use crate::usage_store::{UsageDay, UsageModelSummary, UsageSummary, UsageTokens};
use crate::zone::{civil_from_days, days_from_civil};

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// `UsageScoreMetric`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageScoreMetric {
    /// Requests.
    Requests,
    /// Reported tokens.
    Tokens,
    /// Hosted cost; local and unpriced models do not take part.
    Cost,
}

/// One square of the heatmap (`ActivityCell`).
#[derive(Debug, Clone, PartialEq)]
pub struct ActivityCell {
    /// `YYYY-MM-DD`.
    pub date: String,
    /// Whether the day belongs to the chosen range, not to the padding of a full week.
    pub in_range: bool,
    /// Requests.
    pub requests: f64,
    /// Tokens.
    pub reported_tokens: f64,
    /// Requests without token counts.
    pub unmetered_requests: f64,
    /// 0 (nothing) to 4 (the busiest).
    pub level: u8,
}

/// A month name over the week it starts in (`ActivityMonthLabel`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityMonthLabel {
    /// `Jan`.
    pub label: String,
    /// Column.
    pub week_index: usize,
}

/// `ActivityCalendar`: whole weeks, Sunday first.
#[derive(Debug, Clone, PartialEq)]
pub struct ActivityCalendar {
    /// Cells, seven a week.
    pub cells: Vec<ActivityCell>,
    /// Month labels, by column.
    pub months: Vec<ActivityMonthLabel>,
    /// Columns.
    pub week_count: usize,
}

/// One slice of the token mix (`TokenMixItem`).
#[derive(Debug, Clone, PartialEq)]
pub struct TokenMixItem {
    /// `input`, `output`, `cacheRead` or `cacheWrite`.
    pub key: &'static str,
    /// Label.
    pub label: &'static str,
    /// Tokens.
    pub value: f64,
}

/// Days since 1970-01-01 of a `YYYY-MM-DD` key; missing parts read as the start.
pub(crate) fn date_key_days(date: &str) -> i64 {
    let mut parts = date.split('-').map(|part| part.parse::<i64>().unwrap_or(1));
    let mut next = || parts.next().unwrap_or(1);
    let (year, month, day) = (next(), next(), next());
    days_from_civil(year, month.clamp(1, 12), 1) + day - 1
}

pub(crate) fn date_key(days: i64) -> String {
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}")
}

/// 0 for Sunday; 1970-01-01 was a Thursday.
const fn weekday(days: i64) -> i64 {
    (days + 4).rem_euclid(7)
}

fn activity_level(day: Option<&UsageDay>, max_requests: f64) -> u8 {
    let Some(day) = day.filter(|day| day.requests != 0.0) else { return 0 };
    if max_requests == 0.0 {
        return 1;
    }
    ((day.requests / max_requests).sqrt() * 4.0).ceil().clamp(1.0, 4.0) as u8
}

/// `buildActivityCalendar`.
#[must_use]
pub fn build_activity_calendar(summary: &UsageSummary) -> ActivityCalendar {
    let start = date_key_days(&summary.start_date);
    let end = date_key_days(&summary.end_date);
    let by_date: HashMap<&str, &UsageDay> = summary.days.iter().map(|day| (day.date.as_str(), day)).collect();
    let max_requests = summary.days.iter().map(|day| day.requests).fold(0.0, f64::max);
    let mut cells = Vec::new();
    let mut months: Vec<ActivityMonthLabel> = Vec::new();
    for cursor in (start - weekday(start))..=(end + 6 - weekday(end)) {
        let date = date_key(cursor);
        let in_range = (start..=end).contains(&cursor);
        let day = if in_range { by_date.get(date.as_str()).copied() } else { None };
        let (_, month, day_of_month) = civil_from_days(cursor);
        if in_range && (cursor == start || day_of_month == 1) {
            let week_index = cells.len() / 7;
            let label = MONTHS.get(usize::try_from(month - 1).unwrap_or_default()).copied().unwrap_or_default();
            // A new month in the week the range starts in replaces the first label.
            match months.last_mut().filter(|last| last.week_index == week_index) {
                Some(last) => last.label = label.to_owned(),
                None => months.push(ActivityMonthLabel { label: label.to_owned(), week_index }),
            }
        }
        cells.push(ActivityCell {
            in_range,
            requests: day.map_or(0.0, |day| day.requests),
            reported_tokens: day.map_or(0.0, |day| day.tokens.total),
            unmetered_requests: day.map_or(0.0, |day| day.unmetered_requests),
            level: activity_level(day, max_requests),
            date,
        });
    }
    ActivityCalendar { week_count: cells.len().div_ceil(7), cells, months }
}

/// `usageModelScore`.
#[must_use]
pub fn usage_model_score(model: &UsageModelSummary, metric: UsageScoreMetric) -> f64 {
    match metric {
        UsageScoreMetric::Requests => model.requests,
        UsageScoreMetric::Tokens => model.tokens.total,
        UsageScoreMetric::Cost => model.hosted_cost_usd,
    }
}

/// `rankUsageModels`: by score, then requests, then name.
#[must_use]
pub fn rank_usage_models(models: &[UsageModelSummary], metric: UsageScoreMetric) -> Vec<UsageModelSummary> {
    let mut ranked: Vec<UsageModelSummary> = models
        .iter()
        .filter(|model| metric != UsageScoreMetric::Cost || (!model.local && model.hosted_cost_usd > 0.0))
        .cloned()
        .collect();
    let descending = |left: f64, right: f64| right.partial_cmp(&left).unwrap_or(Ordering::Equal);
    ranked.sort_by(|left, right| {
        descending(usage_model_score(left, metric), usage_model_score(right, metric))
            .then_with(|| descending(left.requests, right.requests))
            .then_with(|| locale_compare(&left.model_label, &right.model_label))
    });
    ranked
}

/// `buildTokenMix`: four slices that never overlap.
#[must_use]
pub fn build_token_mix(tokens: &UsageTokens) -> Vec<TokenMixItem> {
    vec![
        TokenMixItem { key: "input", label: "Fresh input", value: tokens.input },
        TokenMixItem { key: "output", label: "Output", value: tokens.output },
        TokenMixItem { key: "cacheRead", label: "Cache read", value: tokens.cache_read },
        TokenMixItem { key: "cacheWrite", label: "Cache write", value: tokens.cache_write },
    ]
}

/// `value` with `digits` decimals, halves away from zero, as `Intl.NumberFormat` rounds the
/// shortest decimal form of a number.
fn round_decimal(value: f64, digits: usize) -> String {
    let text = format!("{value}");
    let (whole, fraction) = text.split_once('.').unwrap_or((&text, ""));
    let mut kept: Vec<u8> = whole.bytes().chain(fraction.bytes().chain(std::iter::repeat(b'0')).take(digits)).collect();
    if fraction.as_bytes().get(digits).is_some_and(|next| *next >= b'5') {
        let mut carry = true;
        for digit in kept.iter_mut().rev().filter(|digit| digit.is_ascii_digit()) {
            if *digit == b'9' {
                *digit = b'0';
            } else {
                *digit += 1;
                carry = false;
                break;
            }
        }
        if carry {
            kept.insert(usize::from(value < 0.0), b'1');
        }
    }
    let mut out = String::from_utf8(kept).unwrap_or_default();
    if digits > 0 {
        out.insert(out.len() - digits, '.');
    }
    out
}

/// `toLocaleString()` of a count: `12,345`.
#[must_use]
pub fn group_thousands(number: &str) -> String {
    let (sign, digits) = number.strip_prefix('-').map_or(("", number), |rest| ("-", rest));
    let (whole, fraction) = digits.split_once('.').map_or((digits, None), |(whole, rest)| (whole, Some(rest)));
    let mut out = String::from(sign);
    for (index, digit) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    if let Some(fraction) = fraction {
        out.push('.');
        out.push_str(fraction);
    }
    out
}

/// `compactNumber`: `1.2K`, `98.8M`.
#[must_use]
pub fn compact_number(value: f64) -> String {
    const UNITS: [(f64, &str); 5] = [(1.0, ""), (1e3, "K"), (1e6, "M"), (1e9, "B"), (1e12, "T")];
    let mut unit = UNITS.iter().rposition(|(size, _)| value.abs() >= *size).unwrap_or(0);
    let scaled = |unit: usize| round_decimal(value * 10.0 / UNITS[unit].0, 0).parse::<f64>().unwrap_or(0.0) / 10.0;
    // 999,950 rounds to 1,000K, which reads 1M.
    if scaled(unit).abs() >= 1e3 && unit + 1 < UNITS.len() {
        unit += 1;
    }
    format!("{}{}", group_thousands(&format!("{}", scaled(unit))), UNITS[unit].1)
}

/// `formatTrackedUsd`: four decimals under a cent, and never a rounded-away "free".
#[must_use]
pub fn format_tracked_usd(value: f64) -> String {
    if value > 0.0 && value < 0.0001 {
        return "<$0.0001".to_owned();
    }
    let digits = if value > 0.0 && value < 0.01 { 4 } else { 2 };
    let amount = group_thousands(&round_decimal(value.abs(), digits));
    if value < 0.0 { format!("-${amount}") } else { format!("${amount}") }
}

/// `profileInitials`: the first and last word's first letter.
#[must_use]
pub fn profile_initials(name: &str) -> String {
    let mut words = name.split_whitespace();
    let Some(first) = words.next() else { return "A".to_owned() };
    first
        .chars()
        .take(1)
        .chain(words.next_back().into_iter().flat_map(|last| last.chars().take(1)))
        .collect::<String>()
        .to_uppercase()
}
