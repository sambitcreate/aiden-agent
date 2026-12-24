//! Port of `main/services/usage-store-core.ts`: privacy-safe daily usage buckets in
//! `usage.json`, and the summaries Settings and Remote `GET /usage` show.
//!
//! A record can never carry prompts, chat ids, workspace paths or content: the record type has
//! no field for them.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use aiden_core::Clock;
use aiden_json::{Object, Value};
use aiden_shared::js::locale_compare;
use regex::Regex;

use crate::zone::{LocalZone, civil_from_days, days_from_civil, local_parts};

/// `UsageRequestSource`.
pub const USAGE_REQUEST_SOURCES: [&str; 17] = [
    "chat",
    "chat-title",
    "bot-avatar",
    "vision",
    "voice-transcription",
    "text-to-speech",
    "scheduled",
    "subagent",
    // Recorded by earlier versions; kept so their usage still counts.
    "telegram",
    "btw",
    "advisor",
    "compaction",
    "cache-warm",
    "design",
    "create-images",
    "approval-judge",
    "goal-review",
];

/// `UsageRequestStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageRequestStatus {
    /// Completed.
    Completed,
    /// Failed.
    Failed,
    /// Cancelled.
    Cancelled,
}

/// `UsageCostStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageCostStatus {
    /// The provider reported a price.
    Reported,
    /// Unknown.
    Unavailable,
    /// Local: no cost.
    NotApplicable,
}

/// `UsageTokenBreakdown`. `cache_write_1h` is optional on a reported usage and always present in
/// a bucket.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct UsageTokens {
    /// Input.
    pub input: f64,
    /// Output.
    pub output: f64,
    /// Cache read.
    pub cache_read: f64,
    /// Cache write.
    pub cache_write: f64,
    /// One-hour cache write.
    pub cache_write_1h: Option<f64>,
    /// Reasoning.
    pub reasoning: f64,
    /// Total.
    pub total: f64,
}

/// `emptyUsageTokens()`.
pub fn empty_usage_tokens() -> UsageTokens {
    UsageTokens { cache_write_1h: Some(0.0), ..UsageTokens::default() }
}

impl UsageTokens {
    /// JSON in TS key order.
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        o.insert("input", Value::Number(self.input));
        o.insert("output", Value::Number(self.output));
        o.insert("cacheRead", Value::Number(self.cache_read));
        o.insert("cacheWrite", Value::Number(self.cache_write));
        if let Some(v) = self.cache_write_1h {
            o.insert("cacheWrite1h", Value::Number(v));
        }
        o.insert("reasoning", Value::Number(self.reasoning));
        o.insert("total", Value::Number(self.total));
        Value::Object(o)
    }

    fn add(&mut self, value: &UsageTokens) {
        self.input += value.input;
        self.output += value.output;
        self.cache_read += value.cache_read;
        self.cache_write += value.cache_write;
        self.cache_write_1h = Some(self.cache_write_1h.unwrap_or(0.0) + value.cache_write_1h.unwrap_or(0.0));
        self.reasoning += value.reasoning;
        self.total += value.total;
    }
}

/// `UsageRequestRecord`: one model-call accounting event.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageRequestRecord {
    /// Epoch ms; `None` uses the store's clock.
    pub timestamp: Option<f64>,
    /// One of [`USAGE_REQUEST_SOURCES`].
    pub source: String,
    /// Provider id.
    pub provider_id: String,
    /// Provider label.
    pub provider_label: String,
    /// Model id.
    pub model_id: String,
    /// Model label.
    pub model_label: String,
    /// Local deployment.
    pub local: bool,
    /// Outcome.
    pub status: UsageRequestStatus,
    /// Reported tokens, or `None` when unmetered.
    pub tokens: Option<UsageTokens>,
    /// Cost status.
    pub cost_status: UsageCostStatus,
    /// Cost.
    pub cost_usd: Option<f64>,
}

/// `DailyUsageBucket`.
#[derive(Debug, Clone, PartialEq)]
pub struct DailyUsageBucket {
    /// "YYYY-MM-DD" (local).
    pub date: String,
    /// Source.
    pub source: String,
    /// Provider id.
    pub provider_id: String,
    /// Provider label.
    pub provider_label: String,
    /// Model id.
    pub model_id: String,
    /// Model label.
    pub model_label: String,
    /// Local.
    pub local: bool,
    /// Requests.
    pub requests: f64,
    /// Completed.
    pub completed_requests: f64,
    /// Failed.
    pub failed_requests: f64,
    /// Cancelled.
    pub cancelled_requests: f64,
    /// With reported tokens.
    pub reported_token_requests: f64,
    /// Without.
    pub unmetered_requests: f64,
    /// Priced.
    pub costed_requests: f64,
    /// Hosted, unpriced.
    pub unpriced_hosted_requests: f64,
    /// Tokens.
    pub tokens: UsageTokens,
    /// Cost.
    pub hosted_cost_usd: f64,
}

impl DailyUsageBucket {
    /// JSON in TS key order.
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        o.insert("date", Value::from(self.date.as_str()));
        o.insert("source", Value::from(self.source.as_str()));
        o.insert("providerId", Value::from(self.provider_id.as_str()));
        o.insert("providerLabel", Value::from(self.provider_label.as_str()));
        o.insert("modelId", Value::from(self.model_id.as_str()));
        o.insert("modelLabel", Value::from(self.model_label.as_str()));
        o.insert("local", Value::Bool(self.local));
        for (k, v) in [
            ("requests", self.requests),
            ("completedRequests", self.completed_requests),
            ("failedRequests", self.failed_requests),
            ("cancelledRequests", self.cancelled_requests),
            ("reportedTokenRequests", self.reported_token_requests),
            ("unmeteredRequests", self.unmetered_requests),
            ("costedRequests", self.costed_requests),
            ("unpricedHostedRequests", self.unpriced_hosted_requests),
        ] {
            o.insert(k, Value::Number(v));
        }
        o.insert("tokens", self.tokens.to_value());
        o.insert("hostedCostUsd", Value::Number(self.hosted_cost_usd));
        Value::Object(o)
    }

    fn key(&self) -> String {
        bucket_key(&self.date, &self.source, &self.provider_id, &self.model_id, self.local)
    }
}

/// `UsageDatabase` (`usage.json`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct UsageDatabase {
    /// Buckets in insertion order.
    pub buckets: Vec<DailyUsageBucket>,
}

impl UsageDatabase {
    /// `{ version: 1, buckets }`.
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        o.insert("version", Value::Number(1.0));
        o.insert("buckets", Value::Array(self.buckets.iter().map(DailyUsageBucket::to_value).collect()));
        Value::Object(o)
    }

    /// Compact JSON text, as `DataStore` writes it.
    pub fn to_json(&self) -> String {
        aiden_json::to_string(&self.to_value())
    }
}

fn non_negative(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(n)) if n.is_finite() && *n > 0.0 => *n,
        _ => 0.0,
    }
}

fn non_negative_integer(value: Option<&Value>) -> f64 {
    non_negative(value).floor()
}

fn normalize_tokens(value: Option<&Value>) -> UsageTokens {
    let get = |k: &str| non_negative_integer(value.and_then(|v| v.get(k)));
    UsageTokens {
        input: get("input"),
        output: get("output"),
        cache_read: get("cacheRead"),
        cache_write: get("cacheWrite"),
        cache_write_1h: Some(get("cacheWrite1h")),
        reasoning: get("reasoning"),
        total: get("total"),
    }
}

fn record_tokens(tokens: &UsageTokens) -> UsageTokens {
    let n = |v: f64| if v.is_finite() && v > 0.0 { v.floor() } else { 0.0 };
    UsageTokens {
        input: n(tokens.input),
        output: n(tokens.output),
        cache_read: n(tokens.cache_read),
        cache_write: n(tokens.cache_write),
        cache_write_1h: Some(n(tokens.cache_write_1h.unwrap_or(0.0))),
        reasoning: n(tokens.reasoning),
        total: n(tokens.total),
    }
}

static DATE_KEY: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^\d{4}-\d{2}-\d{2}$").ok());

fn date_parts(value: &str) -> (i64, i64, i64) {
    let mut parts = value.split('-').map(|p| p.parse::<i64>().unwrap_or(0));
    (parts.next().unwrap_or(1970), parts.next().unwrap_or(1), parts.next().unwrap_or(1))
}

/// `isDateKey`: a real calendar date.
pub fn is_date_key(value: &str) -> bool {
    if !value.is_ascii() || !DATE_KEY.as_ref().is_some_and(|r| r.is_match(value)) {
        return false;
    }
    let (y, m, d) = date_parts(value);
    (1..=12).contains(&m) && (1..=31).contains(&d) && civil_from_days(days_from_civil(y, m, d)) == (y, m, d)
}

fn string_or(value: Option<&Value>, fallback: &str) -> String {
    match value.and_then(Value::as_str).map(aiden_shared::js::trim) {
        Some(s) if !s.is_empty() => s.to_owned(),
        _ => fallback.to_owned(),
    }
}

fn text_or(value: &str, fallback: &str) -> String {
    let trimmed = aiden_shared::js::trim(value);
    if trimmed.is_empty() { fallback.to_owned() } else { trimmed.to_owned() }
}

fn normalize_bucket(value: &Value) -> Option<DailyUsageBucket> {
    if !matches!(value, Value::Object(_) | Value::Array(_)) {
        return None;
    }
    let date = value.get("date").and_then(Value::as_str).filter(|d| is_date_key(d))?;
    let source = value.get("source").and_then(Value::as_str).filter(|s| USAGE_REQUEST_SOURCES.contains(s))?;
    let local = value.get("local").and_then(Value::as_bool) == Some(true);
    let int = |k: &str| non_negative_integer(value.get(k));
    Some(DailyUsageBucket {
        date: date.into(),
        source: source.into(),
        provider_id: string_or(value.get("providerId"), "unknown"),
        provider_label: string_or(value.get("providerLabel"), &string_or(value.get("providerId"), "Unknown")),
        model_id: string_or(value.get("modelId"), "unknown"),
        model_label: string_or(value.get("modelLabel"), &string_or(value.get("modelId"), "Unknown model")),
        local,
        requests: int("requests"),
        completed_requests: int("completedRequests"),
        failed_requests: int("failedRequests"),
        cancelled_requests: int("cancelledRequests"),
        reported_token_requests: int("reportedTokenRequests"),
        unmetered_requests: int("unmeteredRequests"),
        costed_requests: if local { 0.0 } else { int("costedRequests") },
        unpriced_hosted_requests: if local { 0.0 } else { int("unpricedHostedRequests") },
        tokens: normalize_tokens(value.get("tokens")),
        hosted_cost_usd: if local { 0.0 } else { non_negative(value.get("hostedCostUsd")) },
    })
}

/// `normalizeDatabase`.
pub fn normalize_usage_database(value: Option<&Value>) -> UsageDatabase {
    let buckets = match value.and_then(|v| v.get("buckets")) {
        Some(Value::Array(items)) => items.iter().filter_map(normalize_bucket).collect(),
        _ => Vec::new(),
    };
    UsageDatabase { buckets }
}

/// `localDateKey(timestamp)`.
pub fn local_date_key(zone: &dyn LocalZone, timestamp: f64) -> String {
    let p = local_parts(zone, timestamp as i64);
    format!("{}-{:02}-{:02}", p.year, p.month0 + 1, p.day)
}

/// `shiftDateKey(value, days)`.
pub fn shift_date_key(value: &str, days: i64) -> String {
    let (y, m, d) = date_parts(value);
    let (y, m, d) = civil_from_days(days_from_civil(y, m, 1) + d - 1 + days);
    format!("{y}-{m:02}-{d:02}")
}

fn date_ordinal(value: &str) -> i64 {
    let (y, m, d) = date_parts(value);
    days_from_civil(y, m, 1) + d - 1
}

fn bucket_key(date: &str, source: &str, provider_id: &str, model_id: &str, local: bool) -> String {
    let parts = [date, source, provider_id, model_id, if local { "local" } else { "hosted" }];
    aiden_json::to_string(&Value::Array(parts.iter().map(|p| Value::from(*p)).collect()))
}

/// `{ current, longest }` calendar streaks.
pub fn streaks(active_dates: &[String], end_date: &str) -> (i64, i64) {
    let ordered: Vec<&String> = active_dates.iter().collect::<BTreeSet<_>>().into_iter().collect();
    if ordered.is_empty() {
        return (0, 0);
    }
    let mut longest = 1;
    let mut run = 1;
    for pair in ordered.windows(2) {
        run = if date_ordinal(pair[1]) - date_ordinal(pair[0]) == 1 { run + 1 } else { 1 };
        longest = longest.max(run);
    }
    let active: BTreeSet<&str> = ordered.iter().map(|s| s.as_str()).collect();
    let yesterday = shift_date_key(end_date, -1);
    let mut cursor = if active.contains(end_date) {
        Some(end_date.to_owned())
    } else if active.contains(yesterday.as_str()) {
        Some(yesterday)
    } else {
        None
    };
    let mut current = 0;
    while let Some(day) = cursor.filter(|c| active.contains(c.as_str())) {
        current += 1;
        cursor = Some(shift_date_key(&day, -1));
    }
    (current, longest)
}

/// `UsageDateRange`.
pub const USAGE_DATE_RANGES: [&str; 6] = ["7d", "30d", "90d", "1y", "all", "month"];

/// `UsageSummary["totals"]`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct UsageTotals {
    /// Requests.
    pub requests: f64,
    /// Completed.
    pub completed_requests: f64,
    /// Failed.
    pub failed_requests: f64,
    /// Cancelled.
    pub cancelled_requests: f64,
    /// With tokens.
    pub reported_token_requests: f64,
    /// Without.
    pub unmetered_requests: f64,
    /// Local.
    pub local_requests: f64,
    /// Priced.
    pub costed_requests: f64,
    /// Hosted, unpriced.
    pub unpriced_hosted_requests: f64,
    /// Cost.
    pub hosted_cost_usd: f64,
    /// Days with requests.
    pub active_days: f64,
    /// Current streak.
    pub current_streak: f64,
    /// Longest streak.
    pub longest_streak: f64,
    /// Tokens.
    pub tokens: UsageTokens,
}

/// One day of a summary.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageDay {
    /// Date.
    pub date: String,
    /// Requests.
    pub requests: f64,
    /// With tokens.
    pub reported_token_requests: f64,
    /// Without.
    pub unmetered_requests: f64,
    /// Tokens.
    pub tokens: UsageTokens,
    /// Cost.
    pub hosted_cost_usd: f64,
}

/// `UsageModelSummary`.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageModelSummary {
    /// Provider id.
    pub provider_id: String,
    /// Provider label.
    pub provider_label: String,
    /// Model id.
    pub model_id: String,
    /// Model label.
    pub model_label: String,
    /// Local.
    pub local: bool,
    /// Requests.
    pub requests: f64,
    /// With tokens.
    pub reported_token_requests: f64,
    /// Without.
    pub unmetered_requests: f64,
    /// Tokens.
    pub tokens: UsageTokens,
    /// Cost.
    pub hosted_cost_usd: f64,
}

/// `UsageSummary`.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageSummary {
    /// Range.
    pub range: String,
    /// First day.
    pub start_date: String,
    /// Last day.
    pub end_date: String,
    /// Totals.
    pub totals: UsageTotals,
    /// Days, ascending.
    pub days: Vec<UsageDay>,
    /// Models, most used first.
    pub models: Vec<UsageModelSummary>,
}

impl UsageSummary {
    /// JSON in TS key order (`UsageSummary`).
    pub fn to_value(&self) -> Value {
        let t = &self.totals;
        let mut totals = Object::new();
        for (k, v) in [
            ("requests", t.requests),
            ("completedRequests", t.completed_requests),
            ("failedRequests", t.failed_requests),
            ("cancelledRequests", t.cancelled_requests),
            ("reportedTokenRequests", t.reported_token_requests),
            ("unmeteredRequests", t.unmetered_requests),
            ("localRequests", t.local_requests),
            ("costedRequests", t.costed_requests),
            ("unpricedHostedRequests", t.unpriced_hosted_requests),
            ("hostedCostUsd", t.hosted_cost_usd),
            ("activeDays", t.active_days),
            ("currentStreak", t.current_streak),
            ("longestStreak", t.longest_streak),
        ] {
            totals.insert(k, Value::Number(v));
        }
        totals.insert("tokens", t.tokens.to_value());
        let days = self
            .days
            .iter()
            .map(|d| {
                let mut o = Object::new();
                o.insert("date", Value::from(d.date.as_str()));
                o.insert("requests", Value::Number(d.requests));
                o.insert("reportedTokenRequests", Value::Number(d.reported_token_requests));
                o.insert("unmeteredRequests", Value::Number(d.unmetered_requests));
                o.insert("tokens", d.tokens.to_value());
                o.insert("hostedCostUsd", Value::Number(d.hosted_cost_usd));
                Value::Object(o)
            })
            .collect();
        let models = self
            .models
            .iter()
            .map(|m| {
                let mut o = Object::new();
                o.insert("providerId", Value::from(m.provider_id.as_str()));
                o.insert("providerLabel", Value::from(m.provider_label.as_str()));
                o.insert("modelId", Value::from(m.model_id.as_str()));
                o.insert("modelLabel", Value::from(m.model_label.as_str()));
                o.insert("local", Value::Bool(m.local));
                o.insert("requests", Value::Number(m.requests));
                o.insert("reportedTokenRequests", Value::Number(m.reported_token_requests));
                o.insert("unmeteredRequests", Value::Number(m.unmetered_requests));
                o.insert("tokens", m.tokens.to_value());
                o.insert("hostedCostUsd", Value::Number(m.hosted_cost_usd));
                Value::Object(o)
            })
            .collect();
        let mut o = Object::new();
        o.insert("range", Value::from(self.range.as_str()));
        o.insert("startDate", Value::from(self.start_date.as_str()));
        o.insert("endDate", Value::from(self.end_date.as_str()));
        o.insert("totals", Value::Object(totals));
        o.insert("days", Value::Array(days));
        o.insert("models", Value::Array(models));
        Value::Object(o)
    }
}

/// `summaryFromDatabase(database, range, now)`.
pub fn summary_from_database(database: &UsageDatabase, range: &str, now: f64, zone: &dyn LocalZone) -> UsageSummary {
    let end_date = local_date_key(zone, now);
    let earliest = database.buckets.iter().map(|b| b.date.as_str()).min();
    let start_date = match range {
        "all" => earliest.unwrap_or(&end_date).to_owned(),
        "month" => format!("{}01", &end_date[..8.min(end_date.len())]),
        "7d" => shift_date_key(&end_date, -6),
        "30d" => shift_date_key(&end_date, -29),
        "90d" => shift_date_key(&end_date, -89),
        _ => shift_date_key(&end_date, -364),
    };
    let mut totals = UsageTotals { tokens: empty_usage_tokens(), ..UsageTotals::default() };
    let mut days: Vec<UsageDay> = Vec::new();
    let mut day_index: HashMap<String, usize> = HashMap::new();
    let mut models: Vec<UsageModelSummary> = Vec::new();
    let mut model_index: HashMap<String, usize> = HashMap::new();
    for bucket in database.buckets.iter().filter(|b| b.date >= start_date && b.date <= end_date) {
        totals.requests += bucket.requests;
        totals.completed_requests += bucket.completed_requests;
        totals.failed_requests += bucket.failed_requests;
        totals.cancelled_requests += bucket.cancelled_requests;
        totals.reported_token_requests += bucket.reported_token_requests;
        totals.unmetered_requests += bucket.unmetered_requests;
        totals.local_requests += if bucket.local { bucket.requests } else { 0.0 };
        totals.costed_requests += bucket.costed_requests;
        totals.unpriced_hosted_requests += bucket.unpriced_hosted_requests;
        totals.hosted_cost_usd += bucket.hosted_cost_usd;
        totals.tokens.add(&bucket.tokens);

        let index = *day_index.entry(bucket.date.clone()).or_insert_with(|| {
            days.push(UsageDay {
                date: bucket.date.clone(),
                requests: 0.0,
                reported_token_requests: 0.0,
                unmetered_requests: 0.0,
                tokens: empty_usage_tokens(),
                hosted_cost_usd: 0.0,
            });
            days.len() - 1
        });
        let day = &mut days[index];
        day.requests += bucket.requests;
        day.reported_token_requests += bucket.reported_token_requests;
        day.unmetered_requests += bucket.unmetered_requests;
        day.hosted_cost_usd += bucket.hosted_cost_usd;
        day.tokens.add(&bucket.tokens);

        let key = aiden_json::to_string(&Value::Array(vec![
            Value::from(bucket.provider_id.as_str()),
            Value::from(bucket.model_id.as_str()),
            Value::from(if bucket.local { "local" } else { "hosted" }),
        ]));
        let index = *model_index.entry(key).or_insert_with(|| {
            models.push(UsageModelSummary {
                provider_id: bucket.provider_id.clone(),
                provider_label: bucket.provider_label.clone(),
                model_id: bucket.model_id.clone(),
                model_label: bucket.model_label.clone(),
                local: bucket.local,
                requests: 0.0,
                reported_token_requests: 0.0,
                unmetered_requests: 0.0,
                tokens: empty_usage_tokens(),
                hosted_cost_usd: 0.0,
            });
            models.len() - 1
        });
        let model = &mut models[index];
        model.provider_label.clone_from(&bucket.provider_label);
        model.model_label.clone_from(&bucket.model_label);
        model.requests += bucket.requests;
        model.reported_token_requests += bucket.reported_token_requests;
        model.unmetered_requests += bucket.unmetered_requests;
        model.hosted_cost_usd += bucket.hosted_cost_usd;
        model.tokens.add(&bucket.tokens);
    }
    days.sort_by(|a, b| locale_compare(&a.date, &b.date));
    let active: Vec<String> = days.iter().filter(|d| d.requests > 0.0).map(|d| d.date.clone()).collect();
    let (current, longest) = streaks(&active, &end_date);
    totals.active_days = active.len() as f64;
    totals.current_streak = current as f64;
    totals.longest_streak = longest as f64;
    models.sort_by(|a, b| {
        (b.requests - a.requests)
            .partial_cmp(&0.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| (b.tokens.total - a.tokens.total).partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal))
            .then_with(|| locale_compare(&a.model_label, &b.model_label))
    });
    UsageSummary { range: range.to_owned(), start_date, end_date, totals, days, models }
}

/// `UsagePersistence`. `load` returns `None` for no document.
pub trait UsagePersistence: Send + Sync {
    /// Load.
    fn load(&self) -> Result<Option<Value>, String>;
    /// Save.
    fn save(&self, database: &UsageDatabase) -> Result<(), String>;
}

/// Runs a delayed save (`setTimeout`, unref'd).
pub trait SaveScheduler: Send + Sync {
    /// Run `task` after `delay_ms`.
    fn schedule(&self, delay_ms: u64, task: Box<dyn FnOnce() + Send>);
}

/// Reports a failed coalesced save.
pub type SaveErrorHandler = Arc<dyn Fn(&str) + Send + Sync>;

/// `UsageStoreOptions`.
#[derive(Clone, Default)]
pub struct UsageStoreOptions {
    /// Coalesce saves for this many ms; 0 writes every record through.
    pub save_delay_ms: u64,
    /// Where delayed saves run; required when `save_delay_ms > 0`.
    pub scheduler: Option<Arc<dyn SaveScheduler>>,
    /// Reports a failed coalesced save.
    pub on_save_error: Option<SaveErrorHandler>,
}

struct State {
    database: Option<(UsageDatabase, HashMap<String, usize>)>,
    dirty: bool,
    write_through: bool,
    timer: Option<u64>,
    next_timer: u64,
}

struct Shared {
    persistence: Arc<dyn UsagePersistence>,
    clock: Arc<dyn Clock>,
    zone: Arc<dyn LocalZone>,
    options: UsageStoreOptions,
    state: Mutex<State>,
}

/// `createUsageStore(persistence, now, options)`.
#[derive(Clone)]
pub struct UsageStore {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for UsageStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UsageStore").finish_non_exhaustive()
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn load(&self, state: &mut State) -> Result<(), String> {
        if state.database.is_none() {
            let database = normalize_usage_database(self.persistence.load()?.as_ref());
            let mut index = HashMap::new();
            for (i, bucket) in database.buckets.iter().enumerate() {
                index.entry(bucket.key()).or_insert(i);
            }
            state.database = Some((database, index));
        }
        Ok(())
    }

    fn save_if_dirty(&self, state: &mut State) -> Result<(), String> {
        let Some((database, _)) = state.database.as_ref().filter(|_| state.dirty) else { return Ok(()) };
        let database = database.clone();
        state.dirty = false;
        self.persistence.save(&database).inspect_err(|_| state.dirty = true)
    }

    fn enqueue_flush(&self) -> Result<(), String> {
        let mut state = self.lock();
        state.timer = None;
        self.save_if_dirty(&mut state)
    }
}

fn schedule_save(shared: &Arc<Shared>, state: &mut State) {
    if state.timer.is_some() {
        return;
    }
    let Some(scheduler) = shared.options.scheduler.clone() else { return };
    state.next_timer += 1;
    let id = state.next_timer;
    state.timer = Some(id);
    let weak = Arc::downgrade(shared);
    scheduler.schedule(
        shared.options.save_delay_ms,
        Box::new(move || {
            let Some(shared) = weak.upgrade() else { return };
            if shared.lock().timer != Some(id) {
                return;
            }
            if let Err(message) = shared.enqueue_flush() {
                if let Some(report) = &shared.options.on_save_error {
                    report(&message);
                }
                let mut state = shared.lock();
                if state.dirty && !state.write_through {
                    schedule_save(&shared, &mut state);
                }
            }
        }),
    );
}

impl UsageStore {
    /// A store; nothing is read until the first call.
    pub fn new(
        persistence: Arc<dyn UsagePersistence>,
        clock: Arc<dyn Clock>,
        zone: Arc<dyn LocalZone>,
        options: UsageStoreOptions,
    ) -> Self {
        let write_through = options.save_delay_ms == 0;
        Self {
            shared: Arc::new(Shared {
                persistence,
                clock,
                zone,
                options,
                state: Mutex::new(State { database: None, dirty: false, write_through, timer: None, next_timer: 0 }),
            }),
        }
    }

    /// `record(record)`.
    pub fn record(&self, record: &UsageRequestRecord) -> Result<(), String> {
        let shared = &self.shared;
        let mut state = shared.lock();
        shared.load(&mut state)?;
        let timestamp = record.timestamp.filter(|t| t.is_finite()).unwrap_or_else(|| shared.clock.now_ms() as f64);
        let provider_id = text_or(&record.provider_id, "unknown");
        let model_id = text_or(&record.model_id, "unknown");
        let provider_label = text_or(&record.provider_label, &text_or(&record.provider_id, "Unknown"));
        let model_label = text_or(&record.model_label, &text_or(&record.model_id, "Unknown model"));
        let date = local_date_key(shared.zone.as_ref(), timestamp);
        let key = bucket_key(&date, &record.source, &provider_id, &model_id, record.local);
        let Some((database, index)) = state.database.as_mut() else { return Ok(()) };
        let position = match index.get(&key) {
            Some(i) => *i,
            None => {
                database.buckets.push(DailyUsageBucket {
                    date,
                    source: record.source.clone(),
                    provider_id,
                    provider_label: provider_label.clone(),
                    model_id,
                    model_label: model_label.clone(),
                    local: record.local,
                    requests: 0.0,
                    completed_requests: 0.0,
                    failed_requests: 0.0,
                    cancelled_requests: 0.0,
                    reported_token_requests: 0.0,
                    unmetered_requests: 0.0,
                    costed_requests: 0.0,
                    unpriced_hosted_requests: 0.0,
                    tokens: empty_usage_tokens(),
                    hosted_cost_usd: 0.0,
                });
                index.insert(key, database.buckets.len() - 1);
                database.buckets.len() - 1
            }
        };
        let bucket = &mut database.buckets[position];
        bucket.provider_label = provider_label;
        bucket.model_label = model_label;
        bucket.requests += 1.0;
        match record.status {
            UsageRequestStatus::Completed => bucket.completed_requests += 1.0,
            UsageRequestStatus::Cancelled => bucket.cancelled_requests += 1.0,
            UsageRequestStatus::Failed => bucket.failed_requests += 1.0,
        }
        match &record.tokens {
            Some(tokens) => {
                bucket.reported_token_requests += 1.0;
                bucket.tokens.add(&record_tokens(tokens));
            }
            None => bucket.unmetered_requests += 1.0,
        }
        if !record.local && record.cost_status == UsageCostStatus::Reported {
            bucket.costed_requests += 1.0;
            bucket.hosted_cost_usd += non_negative(record.cost_usd.map(Value::Number).as_ref());
        } else if !record.local {
            bucket.unpriced_hosted_requests += 1.0;
        }
        if state.write_through {
            state.dirty = false;
            let database = state.database.as_ref().map(|(d, _)| d.clone()).unwrap_or_default();
            if let Err(error) = shared.persistence.save(&database) {
                state.dirty = shared.options.save_delay_ms > 0;
                return Err(error);
            }
        } else {
            state.dirty = true;
            schedule_save(shared, &mut state);
        }
        Ok(())
    }

    /// `summary(range)`.
    pub fn summary(&self, range: &str) -> Result<UsageSummary, String> {
        let mut state = self.shared.lock();
        self.shared.load(&mut state)?;
        let database = state.database.as_ref().map(|(d, _)| d.clone()).unwrap_or_default();
        Ok(summary_from_database(&database, range, self.shared.clock.now_ms() as f64, self.shared.zone.as_ref()))
    }

    /// `flush()`: write any coalesced aggregate now; from then on every record writes through.
    pub fn flush(&self) -> Result<(), String> {
        self.shared.lock().write_through = true;
        self.shared.enqueue_flush()
    }
}
