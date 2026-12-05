//! Port of `renderer/shared/usage-limits.ts`: waiting out provider usage limits, as the app shows
//! it. Device-local; nothing here leaves the Mac.

use aiden_generation_core::contracts::{UsageLimitWaitView, UsageOwner};
use aiden_json::{Object, Value};
use aiden_shared::js::is_safe_integer;

use crate::spending::{owner_of, owner_parts};
use crate::zone::{LocalZone, local_parts};

/// The longest waits the owner can choose, in hours. 0 turns waiting off.
pub const USAGE_LIMIT_WAIT_HOURS: [i64; 5] = [0, 1, 6, 12, 24];
/// The default.
pub const DEFAULT_USAGE_LIMIT_WAIT_HOURS: i64 = 6;
/// The change broadcast channel.
pub const USAGE_LIMITS_CHANGED_CHANNEL: &str = "usageLimits:changed";

/// `isUsageLimitWaitHours`.
pub fn is_usage_limit_wait_hours(value: &Value) -> bool {
    matches!(value, Value::Number(n) if USAGE_LIMIT_WAIT_HOURS.iter().any(|h| *h as f64 == *n))
}

const WEEKDAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// `Intl.DateTimeFormat("en-US", { hour: "numeric", minute: "2-digit" })`.
pub fn format_clock_time(zone: &dyn LocalZone, at: i64) -> String {
    let parts = local_parts(zone, at);
    let hour12 = match parts.hour % 12 {
        0 => 12,
        h => h,
    };
    let meridiem = if parts.hour < 12 { "AM" } else { "PM" };
    format!("{hour12}:{:02} {meridiem}", parts.minute)
}

/// `formatUsageLimitTime` in `en-US`: "at 3:40 PM" today, "Thursday at 9:00 AM" this week, else
/// "Nov 3 at 9:00 AM".
pub fn format_usage_limit_time(at: i64, now: i64, zone: &dyn LocalZone) -> String {
    let time = format_clock_time(zone, at);
    let a = local_parts(zone, at);
    let n = local_parts(zone, now);
    if (a.year, a.month0, a.day) == (n.year, n.month0, n.day) {
        return format!("at {time}");
    }
    if at > now && at - now < 6 * 24 * 60 * 60_000 {
        return format!("{} at {time}", WEEKDAYS[a.weekday.clamp(0, 6) as usize]);
    }
    format!("{} {} at {time}", MONTHS[a.month0.clamp(0, 11) as usize], a.day)
}

fn finite_time(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(n)) if is_safe_integer(*n) && *n >= 0.0 => Some(*n),
        _ => None,
    }
}

fn js_slice(text: &str, max: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= max { text.to_owned() } else { String::from_utf16_lossy(&units[..max]) }
}

/// `parseUsageLimitWaitView`: strict; anything malformed is dropped.
pub fn parse_usage_limit_wait_view(value: &Value) -> Option<UsageLimitWaitView> {
    let Value::Object(wait) = value else { return None };
    let kind = wait.get("ownerKind").and_then(Value::as_str).filter(|k| *k == "chat" || *k == "bot")?;
    let id = wait.get("ownerId").and_then(Value::as_str).filter(|id| !id.is_empty())?;
    let provider_label = wait.get("providerLabel").and_then(Value::as_str)?;
    let model_id = wait.get("modelId").and_then(Value::as_str)?;
    let next_try_at = finite_time(wait.get("nextTryAt"))?;
    let reset_at = match wait.get("resetAt") {
        None => None,
        some => Some(finite_time(some)?),
    };
    let trying = wait.get("trying").and_then(Value::as_bool)?;
    Some(UsageLimitWaitView {
        owner: owner_of(kind, id),
        provider_label: js_slice(provider_label, 120),
        model_id: js_slice(model_id, 200),
        next_try_at,
        reset_at,
        trying,
    })
}

/// The wait as main sends it.
pub fn usage_limit_wait_to_value(wait: &UsageLimitWaitView) -> Value {
    let (kind, id) = owner_parts(&wait.owner);
    let mut o = Object::new();
    o.insert("ownerKind", Value::from(kind));
    o.insert("ownerId", Value::from(id));
    o.insert("providerLabel", Value::from(wait.provider_label.as_str()));
    o.insert("modelId", Value::from(wait.model_id.as_str()));
    o.insert("nextTryAt", Value::Number(wait.next_try_at));
    if let Some(reset) = wait.reset_at {
        o.insert("resetAt", Value::Number(reset));
    }
    o.insert("trying", Value::Bool(wait.trying));
    Value::Object(o)
}

/// `parseUsageLimitWaits`: at most 500; bad ones are dropped.
pub fn parse_usage_limit_waits(value: &Value) -> Vec<UsageLimitWaitView> {
    let Value::Array(items) = value else { return Vec::new() };
    items.iter().take(500).filter_map(parse_usage_limit_wait_view).collect()
}

/// `usageLimitWaitFor`: the soonest try among one owner's waits, a test request first.
pub fn usage_limit_wait_for<'a>(waits: &'a [UsageLimitWaitView], owner: &UsageOwner) -> Option<&'a UsageLimitWaitView> {
    let mut found: Option<&UsageLimitWaitView> = None;
    for wait in waits.iter().filter(|w| &w.owner == owner) {
        let better = match found {
            None => true,
            Some(f) => (wait.trying && !f.trying) || (!f.trying && wait.next_try_at < f.next_try_at),
        };
        if better {
            found = Some(wait);
        }
    }
    found
}

/// `usageLimitWaitLabel`: "Waiting for Claude’s usage limit · next try at 3:40 PM".
pub fn usage_limit_wait_label(
    provider_label: &str,
    next_try_at: f64,
    trying: bool,
    now: i64,
    zone: &dyn LocalZone,
) -> String {
    let trimmed = aiden_shared::js::trim(provider_label);
    let provider = if trimmed.is_empty() { "the provider" } else { trimmed };
    if trying || next_try_at <= now as f64 {
        return format!("Trying {provider} again…");
    }
    format!(
        "Waiting for {provider}’s usage limit · next try {}",
        format_usage_limit_time(next_try_at as i64, now, zone)
    )
}
