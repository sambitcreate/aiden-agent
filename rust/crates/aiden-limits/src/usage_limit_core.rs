//! Port of `main/services/usage-limit-core.ts`: waiting out provider usage limits. What a
//! rejection means (status, headers, text), how long to wait, and the gate that lets one waiting
//! request per limit test it while the others queue behind it. Nothing here changes the model a
//! request uses.

use std::sync::LazyLock;

use aiden_json::{Object, Value};
use aiden_shared::js::is_safe_integer;
use regex::Regex;

use crate::usage_limits::{DEFAULT_USAGE_LIMIT_WAIT_HOURS, USAGE_LIMIT_WAIT_HOURS, format_usage_limit_time};
use crate::zone::{LocalZone, days_from_civil};

/// A rejection with no time is tried again at growing intervals, for at most this long.
pub const USAGE_LIMIT_BACKOFF_MAX_MS: f64 = 30.0 * 60_000.0;
const BACKOFF_STEPS_MS: [f64; 5] = [15_000.0, 30_000.0, 60_000.0, 120_000.0, 300_000.0];
const BACKOFF_FLOOR_MS: f64 = 600_000.0;
/// A plan's usage limit with no time is tried about this often.
pub const USAGE_LIMIT_PLAN_RETRY_MS: f64 = 15.0 * 60_000.0;
/// No wait is shorter.
pub const USAGE_LIMIT_MIN_WAIT_MS: f64 = 5_000.0;
const LONG_WINDOW_MINUTES: f64 = 300.0;
/// Retry now sends at most one test per limit this often.
pub const USAGE_LIMIT_RETRY_NOW_INTERVAL_MS: f64 = 30_000.0;
/// After a give-up, new requests on that limit fail at once for this long.
pub const USAGE_LIMIT_REFUSE_MS: f64 = 5.0 * 60_000.0;
const USAGE_LIMIT_ENTRY_TTL_MS: f64 = 25.0 * 60.0 * 60_000.0;
const USAGE_LIMIT_STALE_MS: f64 = 15.0 * 60_000.0;

/// What a request's last HTTP response said.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProviderResponseObservation {
    /// HTTP status.
    pub status: Option<u16>,
    /// Headers in arrival order.
    pub headers: Vec<(String, String)>,
}

/// `UsageLimitScope`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageLimitScope {
    /// The whole sign-in or key.
    Account,
    /// One model.
    Model,
}

/// Why a limit is not waited for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// A window of days.
    LongWindow,
    /// Billing.
    Billing,
}

/// `UsageLimitVerdict`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum UsageLimitVerdict {
    /// Not a usage limit.
    None,
    /// Waitable.
    Wait {
        /// Scope.
        scope: UsageLimitScope,
        /// The provider's reset time.
        reset_at: Option<f64>,
        /// A plan's limit with no time.
        plan: bool,
    },
    /// Not worth waiting for.
    Stop {
        /// Why.
        reason: StopReason,
        /// The reset time, when known.
        reset_at: Option<f64>,
    },
}

/// `usageLimitMaxWaitMs(hours)`.
pub fn usage_limit_max_wait_ms(hours: Option<f64>) -> f64 {
    let h = hours
        .filter(|h| USAGE_LIMIT_WAIT_HOURS.iter().any(|w| *w as f64 == *h))
        .unwrap_or(DEFAULT_USAGE_LIMIT_WAIT_HOURS as f64);
    h * 60.0 * 60_000.0
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers.iter().find_map(|(k, v)| {
        let v = aiden_shared::js::trim(v);
        (k.eq_ignore_ascii_case(name) && !v.is_empty()).then_some(v)
    })
}

fn re(pattern: &str) -> Option<Regex> {
    Regex::new(pattern).ok()
}

fn matches(re: &LazyLock<Option<Regex>>, text: &str) -> bool {
    re.as_ref().is_some_and(|r| r.is_match(text))
}

/// JavaScript `Number(text)` for decimal text (`NaN` otherwise).
fn js_number(text: &str) -> f64 {
    static NUM: LazyLock<Option<Regex>> = LazyLock::new(|| re(r"^[+-]?(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?$"));
    let t = aiden_shared::js::trim(text);
    if t.is_empty() {
        return 0.0;
    }
    if matches(&NUM, t) {
        return t.parse().unwrap_or(f64::NAN);
    }
    match t {
        "Infinity" | "+Infinity" => f64::INFINITY,
        "-Infinity" => f64::NEG_INFINITY,
        _ => f64::NAN,
    }
}

fn unit_ms(unit: &str) -> Option<f64> {
    Some(match unit {
        "ms" | "millisecond" | "milliseconds" => 1.0,
        "s" | "sec" | "secs" | "second" | "seconds" => 1_000.0,
        "m" | "min" | "mins" | "minute" | "minutes" => 60_000.0,
        "h" | "hr" | "hrs" | "hour" | "hours" => 3_600_000.0,
        _ => return None,
    })
}

static PLAIN_NUMBER: LazyLock<Option<Regex>> = LazyLock::new(|| re(r"^\d+(?:\.\d+)?$"));

/// `parseUsageLimitDuration`: `20s`, `6m0s`, `1h2m3.5s`, `250ms`, `90` (seconds), `3 hours 12
/// minutes`.
pub fn parse_usage_limit_duration(text: &str) -> Option<f64> {
    static PART: LazyLock<Option<Regex>> = LazyLock::new(|| re(r"(\d+(?:\.\d+)?)\s*([a-z]+)"));
    let trimmed = aiden_shared::js::trim(text).to_lowercase();
    if matches(&PLAIN_NUMBER, &trimmed) {
        return Some(js_number(&trimmed) * 1_000.0);
    }
    let part = PART.as_ref()?;
    let mut total = 0.0;
    let mut found = false;
    for caps in part.captures_iter(&trimmed) {
        let (Some(amount), Some(unit)) = (caps.get(1), caps.get(2)) else { continue };
        let Some(ms) = unit_ms(unit.as_str()) else { continue };
        found = true;
        total += js_number(amount.as_str()) * ms;
    }
    (found && total.is_finite()).then_some(total)
}

/// `Date.parse` for the forms providers send: RFC 3339 and IMF-fixdate (HTTP dates).
pub fn parse_date(text: &str) -> Option<f64> {
    static ISO: LazyLock<Option<Regex>> = LazyLock::new(|| {
        re(r"^(\d{4})-(\d{2})-(\d{2})(?:[T ](\d{2}):(\d{2})(?::(\d{2})(?:\.(\d{1,9}))?)?)?(Z|[+-]\d{2}:?\d{2})?$")
    });
    static HTTP: LazyLock<Option<Regex>> = LazyLock::new(|| {
        re(r"^(?:[A-Za-z]{3},\s*)?(\d{1,2})\s+([A-Za-z]{3})\s+(\d{4})\s+(\d{2}):(\d{2}):(\d{2})\s*(?:GMT|UTC|Z)?$")
    });
    let t = aiden_shared::js::trim(text);
    let num = |s: Option<regex::Match<'_>>| s.map_or(0, |m| m.as_str().parse::<i64>().unwrap_or(0));
    if let Some(c) = ISO.as_ref().and_then(|r| r.captures(t)) {
        let (y, mo, d) = (num(c.get(1)), num(c.get(2)), num(c.get(3)));
        let frac = c.get(7).map_or(0.0, |m| format!("0.{}", m.as_str()).parse::<f64>().unwrap_or(0.0));
        let offset = match c.get(8).map(|m| m.as_str()) {
            None | Some("Z") => 0,
            Some(o) => {
                let digits: String = o.chars().filter(char::is_ascii_digit).collect();
                let (h, m) = digits.split_at(2.min(digits.len()));
                let minutes = h.parse::<i64>().unwrap_or(0) * 60 + m.parse::<i64>().unwrap_or(0);
                if o.starts_with('-') { -minutes } else { minutes }
            }
        };
        if !(1..=12).contains(&mo) || !(1..=31).contains(&d) {
            return None;
        }
        let ms = (days_from_civil(y, mo, d) * 86_400 + num(c.get(4)) * 3_600 + num(c.get(5)) * 60 + num(c.get(6))
            - offset * 60) as f64
            * 1_000.0
            + (frac * 1_000.0).floor();
        return Some(ms);
    }
    let c = HTTP.as_ref().and_then(|r| r.captures(t))?;
    const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let month = c.get(2).map(|m| m.as_str().to_lowercase())?;
    let mo = MONTHS.iter().position(|m| *m == month)? as i64 + 1;
    Some(
        (days_from_civil(num(c.get(3)), mo, num(c.get(1))) * 86_400
            + num(c.get(4)) * 3_600
            + num(c.get(5)) * 60
            + num(c.get(6))) as f64
            * 1_000.0,
    )
}

fn parse_instant(value: &str) -> Option<f64> {
    let t = aiden_shared::js::trim(value);
    if matches(&PLAIN_NUMBER, t) {
        let n = js_number(t);
        if n >= 1e12 {
            return Some(aiden_json::js_round(n));
        }
        if n >= 1e9 {
            return Some(aiden_json::js_round(n * 1_000.0));
        }
        return None;
    }
    parse_date(t)
}

fn retry_after_at(value: &str, now: f64) -> Option<f64> {
    let t = aiden_shared::js::trim(value);
    if matches(&PLAIN_NUMBER, t) {
        return Some(now + js_number(t) * 1_000.0);
    }
    parse_date(t)
}

fn reset_header_at(value: &str, now: f64) -> Option<f64> {
    parse_instant(value).or_else(|| parse_usage_limit_duration(value).map(|d| now + d))
}

fn future(at: Option<f64>, now: f64) -> Option<f64> {
    at.filter(|a| a.is_finite() && *a > now)
}

fn anthropic_unified_verdict(headers: &[(String, String)], now: f64) -> Option<UsageLimitVerdict> {
    static WEEK: LazyLock<Option<Regex>> = LazyLock::new(|| re(r"(?i)seven_day|7d|week"));
    let rejected = |name: &str| header(headers, name).is_some_and(|v| v.eq_ignore_ascii_case("rejected"));
    let status = rejected("anthropic-ratelimit-unified-status");
    let weekly = rejected("anthropic-ratelimit-unified-7d-status");
    let session = rejected("anthropic-ratelimit-unified-5h-status");
    let claim = header(headers, "anthropic-ratelimit-unified-representative-claim").unwrap_or("");
    if !status && !weekly && !session {
        return None;
    }
    let at = |name: &str| future(header(headers, name).and_then(parse_instant), now);
    if weekly || (!session && matches(&WEEK, claim)) {
        return Some(UsageLimitVerdict::Stop {
            reason: StopReason::LongWindow,
            reset_at: at("anthropic-ratelimit-unified-7d-reset").or_else(|| at("anthropic-ratelimit-unified-reset")),
        });
    }
    Some(UsageLimitVerdict::Wait {
        scope: UsageLimitScope::Account,
        reset_at: at("anthropic-ratelimit-unified-5h-reset").or_else(|| at("anthropic-ratelimit-unified-reset")),
        plan: false,
    })
}

fn codex_window_verdict(headers: &[(String, String)], now: f64) -> Option<UsageLimitVerdict> {
    let mut wait: Option<f64> = None;
    let mut waiting = false;
    let number = |name: String| header(headers, &name).map_or(f64::NAN, js_number);
    for window in ["primary", "secondary"] {
        let used = number(format!("x-codex-{window}-used-percent"));
        if !used.is_finite() || used < 100.0 {
            continue;
        }
        let after = number(format!("x-codex-{window}-reset-after-seconds"));
        let reset_at_header = header(headers, &format!("x-codex-{window}-reset-at"));
        let candidate =
            if after.is_finite() { Some(now + after * 1_000.0) } else { reset_at_header.and_then(parse_instant) };
        let reset_at = future(candidate, now);
        let minutes = number(format!("x-codex-{window}-window-minutes"));
        if minutes.is_finite() && minutes > LONG_WINDOW_MINUTES {
            return Some(UsageLimitVerdict::Stop { reason: StopReason::LongWindow, reset_at });
        }
        waiting = true;
        wait = match (wait, reset_at) {
            (None, r) => r,
            (w, None) => w,
            (Some(w), Some(r)) => Some(w.max(r)),
        };
    }
    waiting.then_some(UsageLimitVerdict::Wait { scope: UsageLimitScope::Account, reset_at: wait, plan: false })
}

fn header_reset_at(headers: &[(String, String)], now: f64) -> Option<f64> {
    if let Some(ms) = header(headers, "retry-after-ms").map(js_number).filter(|n| n.is_finite()) {
        return Some(now + ms);
    }
    if let Some(at) = header(headers, "retry-after").and_then(|v| retry_after_at(v, now)) {
        return Some(at);
    }
    [
        "x-ratelimit-reset-requests",
        "x-ratelimit-reset-tokens",
        "anthropic-ratelimit-requests-reset",
        "anthropic-ratelimit-tokens-reset",
        "anthropic-ratelimit-input-tokens-reset",
        "anthropic-ratelimit-output-tokens-reset",
        "ratelimit-reset",
        "x-ratelimit-reset",
    ]
    .iter()
    .filter_map(|name| future(header(headers, name).and_then(|v| reset_header_at(v, now)), now))
    .reduce(f64::min)
}

static BILLING: LazyLock<Option<Regex>> = LazyLock::new(|| {
    re(
        r"(?i)insufficient[_ -]?quota|credit balance|credits? (?:exhausted|depleted)|out of (?:budget|credits)|payment required|Monthly usage limit reached|GoUsageLimitError|FreeUsageLimitError|available balance|subscription_sharing_workplace_individual_usage_limit_exceeded",
    )
});
static BILLING_HINT: LazyLock<Option<Regex>> = LazyLock::new(|| re(r"(?i)billing|exceeded your current quota"));
static LONG_WINDOW_TEXT: LazyLock<Option<Regex>> = LazyLock::new(|| {
    re(
        r"(?i)(?-u:\b)(?:weekly|monthly|daily|7[- ]day|seven[_ -]day)(?-u:\b)[^\n.]{0,40}(?-u:\b)(?:usage|rate)?\s*(?:limit|cap|quota)|requests? per day|PerDay",
    )
});
static PLAN_LIMIT: LazyLock<Option<Regex>> = LazyLock::new(|| {
    re(
        r"(?i)subscription_sharing_usage_limit_exceeded|usage[_ ]limit[_ ]reached|usage limit has been reached|hit your [A-Za-z]+ usage limit",
    )
});
static RATE_LIMITED: LazyLock<Option<Regex>> = LazyLock::new(|| {
    re(
        r"(?i)(?-u:\b)429(?-u:\b)|(?-u:\b)529(?-u:\b)|Server requested \d+(?:\.\d+)?s retry delay|rate[_ -]?limit|too many requests|resource[_ ]?exhausted|overloaded|server[_ ]?busy|servers are currently busy|currently experiencing high demand|model is at capacity|usage[_ ]limit",
    )
});
static CONTEXT_OVERFLOW: LazyLock<Option<Regex>> = LazyLock::new(|| {
    re(
        r"(?i)context (?:window|length)|maximum context|prompt is too long|too many (?:input )?tokens|request (?:is )?too large",
    )
});

fn capture<'t>(pattern: &LazyLock<Option<Regex>>, text: &'t str) -> Option<&'t str> {
    pattern.as_ref()?.captures(text)?.get(1).map(|m| m.as_str())
}

/// `textResetAt`: reset times written into error text by providers and SDKs.
pub fn text_reset_at(text: &str, now: f64) -> Option<f64> {
    static DELAY: LazyLock<Option<Regex>> = LazyLock::new(|| re(r"(?i)Server requested (\d+(?:\.\d+)?)s retry delay"));
    static RESETS_AT: LazyLock<Option<Regex>> =
        LazyLock::new(|| re(r#"(?i)"resets?_at"\s*:\s*"?(\d{9,13}(?:\.\d+)?)"?"#));
    static RESETS_IN: LazyLock<Option<Regex>> =
        LazyLock::new(|| re(r#"(?i)"resets?_in_seconds"\s*:\s*(\d+(?:\.\d+)?)"#));
    static RETRY_DELAY: LazyLock<Option<Regex>> = LazyLock::new(|| re(r#"(?i)"retryDelay"\s*:\s*"(\d+(?:\.\d+)?)s""#));
    static RESET_DATE: LazyLock<Option<Regex>> = LazyLock::new(|| {
        re(r"(?i)(?-u:\b)reset(?:s)?\s+(?:at|on)\s+(\d{4}-\d{2}-\d{2}[T ][\d:.]+(?:Z|[+-]\d{2}:?\d{2})?)")
    });
    static TRY_IN: LazyLock<Option<Regex>> = LazyLock::new(|| {
        re(
            r"(?i)(?-u:\b)(?:try again|retry|resets?)\s+in\s+~?\s*((?:\d+(?:\.\d+)?\s*(?:milliseconds?|ms|seconds?|secs?|sec|s|minutes?|mins?|min|m|hours?|hrs?|hr|h)(?-u:\b)[\s,and]*)+)",
        )
    });
    if let Some(d) = capture(&DELAY, text) {
        return Some(now + js_number(d) * 1_000.0);
    }
    if let Some(at) = capture(&RESETS_AT, text).and_then(parse_instant) {
        return Some(at);
    }
    if let Some(s) = capture(&RESETS_IN, text) {
        return Some(now + js_number(s) * 1_000.0);
    }
    if let Some(s) = capture(&RETRY_DELAY, text) {
        return Some(now + js_number(s) * 1_000.0);
    }
    if let Some(at) = capture(&RESET_DATE, text).and_then(parse_date) {
        return Some(at);
    }
    capture(&TRY_IN, text).and_then(parse_usage_limit_duration).map(|d| now + d)
}

fn leading_status(text: &str) -> Option<u16> {
    static LEADING: LazyLock<Option<Regex>> = LazyLock::new(|| re(r"^\s*(?:[A-Za-z][\w .-]{0,40}\()?(\d{3})(?-u:\b)"));
    capture(&LEADING, text).and_then(|s| s.parse().ok())
}

/// `classifyUsageLimit`: a known status decides first; without one, the text decides.
pub fn classify_usage_limit(
    error_message: Option<&str>,
    observation: Option<&ProviderResponseObservation>,
    now: f64,
) -> UsageLimitVerdict {
    let text = error_message.unwrap_or("");
    let empty = Vec::new();
    let headers = observation.map_or(&empty, |o| &o.headers);
    let status = observation.and_then(|o| o.status).or_else(|| leading_status(text));
    if status == Some(402) || matches(&BILLING, text) {
        return UsageLimitVerdict::Stop { reason: StopReason::Billing, reset_at: None };
    }
    if matches(&CONTEXT_OVERFLOW, text) {
        return UsageLimitVerdict::None;
    }
    if let Some(window) = anthropic_unified_verdict(headers, now).or_else(|| codex_window_verdict(headers, now)) {
        return window;
    }
    let from_headers = header_reset_at(headers, now);
    let from_text = text_reset_at(text, now);
    let reset_at = future(from_headers, now).or_else(|| future(from_text, now));
    if matches(&BILLING_HINT, text) && from_text.is_none() {
        return UsageLimitVerdict::Stop { reason: StopReason::Billing, reset_at: None };
    }
    if let Some(status) = status {
        let overload = from_headers.is_some() || matches(&RATE_LIMITED, text);
        let waitable = status == 429
            || status == 529
            || ((status == 503 || status == 408) && overload)
            || (status == 409 && from_headers.is_some());
        if !waitable {
            return UsageLimitVerdict::None;
        }
    } else if !matches(&RATE_LIMITED, text) {
        return UsageLimitVerdict::None;
    }
    if matches(&LONG_WINDOW_TEXT, text) {
        return UsageLimitVerdict::Stop { reason: StopReason::LongWindow, reset_at };
    }
    let plan = matches(&PLAN_LIMIT, text);
    UsageLimitVerdict::Wait {
        scope: if plan { UsageLimitScope::Account } else { UsageLimitScope::Model },
        reset_at,
        plan: plan && reset_at.is_none(),
    }
}

/// `usageLimitSafeErrorText`: provider-free text that reads back as the same verdict.
pub fn usage_limit_safe_error_text(verdict: &UsageLimitVerdict, now: f64) -> Option<String> {
    let after = |reset: Option<f64>| match reset.filter(|r| *r > now) {
        Some(r) => format!(" Try again in {}s.", ((r - now) / 1_000.0).ceil()),
        None => String::new(),
    };
    match verdict {
        UsageLimitVerdict::None => None,
        UsageLimitVerdict::Stop { reason: StopReason::Billing, .. } => {
            Some("The provider turned the request away: insufficient_quota.".into())
        }
        UsageLimitVerdict::Stop { reset_at, .. } => {
            Some(format!("The provider turned the request away: weekly usage limit reached.{}", after(*reset_at)))
        }
        UsageLimitVerdict::Wait { scope: UsageLimitScope::Account, reset_at, .. } => {
            Some(format!("The provider turned the request away: usage_limit_reached.{}", after(*reset_at)))
        }
        UsageLimitVerdict::Wait { reset_at, .. } => {
            Some(format!("The provider turned the request away: rate limit (429).{}", after(*reset_at)))
        }
    }
}

/// `usageLimitBackoffMs(attempt)`.
pub fn usage_limit_backoff_ms(attempt: f64) -> f64 {
    let index = (attempt - 1.0).max(0.0) as usize;
    BACKOFF_STEPS_MS.get(index).copied().unwrap_or(BACKOFF_FLOOR_MS)
}

/// `UsageLimitEntry`: one limit the gate holds.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageLimitEntry {
    /// Gate key.
    pub key: String,
    /// Provider.
    pub provider_id: String,
    /// Model, for a model key.
    pub model_id: Option<String>,
    /// First hit.
    pub since: f64,
    /// Next test.
    pub next_try_at: f64,
    /// Provider's reset.
    pub reset_at: Option<f64>,
    /// Tries with no reset time.
    pub attempts: f64,
    /// A plan's limit.
    pub plan: bool,
    /// After a give-up.
    pub refuse_until: Option<f64>,
}

impl UsageLimitEntry {
    /// The entry as `JSON.stringify` writes it.
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        o.insert("key", Value::from(self.key.as_str()));
        o.insert("providerId", Value::from(self.provider_id.as_str()));
        if let Some(m) = &self.model_id {
            o.insert("modelId", Value::from(m.as_str()));
        }
        o.insert("since", Value::Number(self.since));
        o.insert("nextTryAt", Value::Number(self.next_try_at));
        o.insert("attempts", Value::Number(self.attempts));
        if let Some(r) = self.reset_at {
            o.insert("resetAt", Value::Number(r));
        }
        if self.plan {
            o.insert("plan", Value::Bool(true));
        }
        if let Some(r) = self.refuse_until {
            o.insert("refuseUntil", Value::Number(r));
        }
        Value::Object(o)
    }
}

fn safe(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(n)) if is_safe_integer(*n) && *n >= 0.0 => Some(*n),
        _ => None,
    }
}

/// `parseUsageLimitEntries`: strict, closed; bad or old entries are dropped.
pub fn parse_usage_limit_entries(value: &Value, now: f64) -> Vec<UsageLimitEntry> {
    let Value::Object(document) = value else { return Vec::new() };
    let (Some(1.0), Some(Value::Array(entries))) =
        (document.get("version").and_then(Value::as_f64), document.get("entries"))
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for raw in entries.iter().take(500) {
        let Value::Object(e) = raw else { continue };
        let key = e.get("key").and_then(Value::as_str).filter(|k| !k.is_empty() && k.encode_utf16().count() <= 600);
        let provider = e.get("providerId").and_then(Value::as_str).filter(|p| !p.is_empty());
        let model_ok = e.get("modelId").is_none_or(|m| m.as_str().is_some());
        let optional_ok = |k: &str| e.get(k).is_none() || safe(e.get(k)).is_some();
        let plan_ok = e.get("plan").is_none_or(|p| p.as_bool().is_some());
        let (Some(key), Some(provider), Some(since), Some(next_try_at), Some(attempts), true, true, true, true) = (
            key,
            provider,
            safe(e.get("since")),
            safe(e.get("nextTryAt")),
            safe(e.get("attempts")),
            model_ok,
            optional_ok("resetAt"),
            optional_ok("refuseUntil"),
            plan_ok,
        ) else {
            continue;
        };
        if now - since > USAGE_LIMIT_ENTRY_TTL_MS {
            continue;
        }
        out.push(UsageLimitEntry {
            key: key.into(),
            provider_id: provider.into(),
            model_id: e.get("modelId").and_then(Value::as_str).map(str::to_owned),
            since,
            next_try_at,
            reset_at: safe(e.get("resetAt")),
            attempts,
            plan: e.get("plan").and_then(Value::as_bool) == Some(true),
            refuse_until: safe(e.get("refuseUntil")),
        });
    }
    out
}

/// `usageLimitKeys`: the account key, then the model key.
pub fn usage_limit_keys(provider_id: &str, model_id: &str) -> (String, String) {
    (provider_id.to_owned(), format!("{provider_id}\u{0}{model_id}"))
}

/// Why a wait was given up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GiveUpReason {
    /// Days.
    LongWindow,
    /// Billing.
    Billing,
    /// The reset is past the longest wait.
    BeyondMaxWait,
    /// Backoff ran out.
    BackoffExhausted,
    /// Waiting is off.
    Off,
}

/// `UsageLimitDecision`.
#[derive(Debug, Clone, PartialEq)]
pub enum UsageLimitDecision {
    /// Hold this entry.
    Wait(UsageLimitEntry),
    /// Stop waiting.
    GiveUp {
        /// Why.
        reason: GiveUpReason,
        /// Reset, when known.
        reset_at: Option<f64>,
    },
}

/// `decideUsageLimitWait` inputs.
#[derive(Debug, Clone)]
pub struct DecideInput<'a> {
    /// A waitable verdict.
    pub verdict: UsageLimitVerdict,
    /// The held limit, if any.
    pub existing: Option<&'a UsageLimitEntry>,
    /// Gate key.
    pub key: &'a str,
    /// Provider.
    pub provider_id: &'a str,
    /// Model.
    pub model_id: Option<&'a str>,
    /// Longest wait.
    pub max_wait_ms: f64,
    /// Now.
    pub now: f64,
    /// `Math.random()`.
    pub random: f64,
}

/// `decideUsageLimitWait`: the updated entry or a give-up.
pub fn decide_usage_limit_wait(input: &DecideInput<'_>) -> UsageLimitDecision {
    let now = input.now;
    let (reset_at, plan) = match input.verdict {
        UsageLimitVerdict::Stop { reason, reset_at } => {
            let reason = if reason == StopReason::Billing { GiveUpReason::Billing } else { GiveUpReason::LongWindow };
            return UsageLimitDecision::GiveUp { reason, reset_at };
        }
        UsageLimitVerdict::Wait { reset_at, plan, .. } => (reset_at, plan),
        UsageLimitVerdict::None => (None, false),
    };
    if input.max_wait_ms <= 0.0 {
        return UsageLimitDecision::GiveUp { reason: GiveUpReason::Off, reset_at };
    }
    let existing = input.existing.filter(|e| e.refuse_until.is_none() && now - e.next_try_at <= USAGE_LIMIT_STALE_MS);
    let since = existing.map_or(now, |e| e.since);
    let deadline = since + input.max_wait_ms;
    let attempts = existing.map_or(0.0, |e| e.attempts) + 1.0;
    let trust_reset = reset_at.is_some_and(|r| !(attempts > 8.0 && r - now < 120_000.0));
    let next_try_at = match reset_at {
        Some(r) if trust_reset => {
            if r > deadline {
                return UsageLimitDecision::GiveUp { reason: GiveUpReason::BeyondMaxWait, reset_at: Some(r) };
            }
            (now + USAGE_LIMIT_MIN_WAIT_MS).max(r + 5_000.0 + (input.random * 25_000.0).floor())
        }
        _ if plan => {
            let next = now + USAGE_LIMIT_PLAN_RETRY_MS;
            if next > deadline {
                return UsageLimitDecision::GiveUp { reason: GiveUpReason::BeyondMaxWait, reset_at: None };
            }
            next
        }
        _ => {
            let next = now + USAGE_LIMIT_MIN_WAIT_MS.max(usage_limit_backoff_ms(attempts));
            if next > deadline.min(since + USAGE_LIMIT_BACKOFF_MAX_MS) {
                return UsageLimitDecision::GiveUp { reason: GiveUpReason::BackoffExhausted, reset_at: None };
            }
            next
        }
    };
    UsageLimitDecision::Wait(UsageLimitEntry {
        key: input.key.into(),
        provider_id: input.provider_id.into(),
        model_id: input.model_id.filter(|m| !m.is_empty()).map(str::to_owned),
        since,
        next_try_at,
        reset_at,
        attempts,
        plan,
        refuse_until: None,
    })
}

fn hours_text(ms: f64) -> String {
    let hours = aiden_json::js_round(ms / 3_600_000.0);
    if hours == 1.0 { "1 hour".into() } else { format!("{hours} hours") }
}

/// `usageLimitGiveUpNote`: what the chat adds to the provider error. Empty when nothing.
pub fn usage_limit_give_up_note(
    reason: GiveUpReason,
    reset_at: Option<f64>,
    max_wait_ms: f64,
    now: f64,
    zone: &dyn LocalZone,
) -> String {
    let at = reset_at.filter(|r| *r > now).map(|r| format_usage_limit_time(r as i64, now as i64, zone));
    match (reason, at) {
        (GiveUpReason::Billing, _) => String::new(),
        (GiveUpReason::LongWindow, Some(at)) => format!("This limit lasts days, so Aiden didn't wait. It resets {at}."),
        (GiveUpReason::LongWindow, None) => "This limit lasts days, so Aiden didn't wait.".into(),
        (GiveUpReason::Off, Some(at)) => format!("The limit resets {at}. Waiting for usage limits is off in Settings."),
        (GiveUpReason::Off, None) => String::new(),
        (GiveUpReason::BeyondMaxWait, Some(at)) => format!(
            "Aiden stopped waiting: the limit resets {at}, after the longest wait you set ({}).",
            hours_text(max_wait_ms)
        ),
        (GiveUpReason::BeyondMaxWait, None) => {
            format!("Aiden waited {}, the longest wait you set, and the limit didn't clear.", hours_text(max_wait_ms))
        }
        (GiveUpReason::BackoffExhausted, _) => format!(
            "Aiden tried again for {} minutes and the limit didn't clear.",
            aiden_json::js_round(USAGE_LIMIT_BACKOFF_MAX_MS / 60_000.0)
        ),
    }
}

/// `usageLimitGiveUpNotification`: only a reply that waited and ran out of time notifies.
pub fn usage_limit_give_up_notification(
    provider_label: &str,
    reason: GiveUpReason,
    reset_at: Option<f64>,
    waited: bool,
    max_wait_ms: f64,
    now: f64,
    zone: &dyn LocalZone,
) -> Option<(String, String)> {
    if !waited || !matches!(reason, GiveUpReason::BeyondMaxWait | GiveUpReason::BackoffExhausted) {
        return None;
    }
    let trimmed = aiden_shared::js::trim(provider_label);
    let provider = if trimmed.is_empty() { "the provider" } else { trimmed };
    Some((
        format!("Stopped waiting for {provider}"),
        usage_limit_give_up_note(reason, reset_at, max_wait_ms, now, zone),
    ))
}

/// `usageLimitRefusedMessage`.
pub fn usage_limit_refused_message(
    provider_label: &str,
    reset_at: Option<f64>,
    now: f64,
    zone: &dyn LocalZone,
) -> String {
    let at = reset_at
        .filter(|r| *r > now)
        .map(|r| format!(" It resets {}.", format_usage_limit_time(r as i64, now as i64, zone)))
        .unwrap_or_default();
    format!("{provider_label} is still at its usage limit, and Aiden stopped waiting for it a few minutes ago.{at}")
}

pub use crate::usage_limit_gate::*;
