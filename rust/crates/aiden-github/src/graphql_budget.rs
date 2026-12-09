//! GraphQL point budget per `(host, credential)`.
//!
//! Port of `main/services/github/github-graphql-budget.ts`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use aiden_core::{Clock, SystemClock};
use regex::Regex;
use serde_json::Value;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

const BACKGROUND_RESERVE_FRACTION: f64 = 0.1;
const RATE_LIMIT_SELECTION: &str = "rateLimit { cost limit remaining resetAt }";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphQlRateLimitReading {
    pub cost: i64,
    pub limit: i64,
    pub remaining: i64,
    /// Epoch ms.
    pub reset_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetTicket {
    pub scope: String,
    pub operation: String,
    pub reserved: i64,
}

#[derive(Debug, Clone, Default)]
struct ScopeBudget {
    reading: Option<GraphQlRateLimitReading>,
    reserved: i64,
    last_cost: HashMap<String, i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BudgetCheck {
    Ok(BudgetTicket),
    Exhausted { retry_at: i64 },
}

pub fn is_graphql_mutation(query: &str) -> bool {
    let mut rest = query;
    loop {
        rest = rest.trim_start();
        if let Some(after_hash) = rest.strip_prefix('#') {
            match after_hash.find('\n') {
                Some(idx) => rest = &after_hash[idx + 1..],
                None => return false,
            }
        } else {
            break;
        }
    }
    let Some(after) = rest.strip_prefix("mutation") else {
        return false;
    };
    after.is_empty() || !after.chars().next().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Append the `rateLimit` selection to the operation's root selection set.
/// Mutations, and queries that already ask for it, are returned unchanged.
pub fn with_rate_limit_selection(query: &str) -> String {
    if is_graphql_mutation(query) {
        return query.to_owned();
    }
    if let Ok(re) = Regex::new(r"\brateLimit\s*[{(]")
        && re.is_match(query)
    {
        return query.to_owned();
    }
    let mut depth: i32 = 0;
    let mut definition_start: usize = 0;
    let mut operation_open: Option<usize> = None;
    for (idx, ch) in query.char_indices() {
        if ch == '{' {
            if depth == 0 {
                let header = query[definition_start..idx].trim();
                if !header.starts_with("fragment") {
                    operation_open = Some(idx);
                }
            }
            depth += 1;
        } else if ch == '}' {
            depth -= 1;
            if depth == 0 {
                if operation_open.is_some() {
                    return format!("{} {RATE_LIMIT_SELECTION} {}", &query[..idx], &query[idx..]);
                }
                definition_start = idx + 1;
            }
        }
    }
    query.to_owned()
}

pub fn read_graphql_rate_limit(body: &Value) -> Option<GraphQlRateLimitReading> {
    let raw = body.get("data")?.get("rateLimit")?.as_object()?;
    let cost = raw.get("cost")?.as_i64()?;
    let limit = raw.get("limit")?.as_i64()?;
    let remaining = raw.get("remaining")?.as_i64()?;
    let reset_str = raw.get("resetAt")?.as_str()?;
    let dt = OffsetDateTime::parse(reset_str, &Rfc3339).ok()?;
    let reset_at = (dt.unix_timestamp_nanos() / 1_000_000) as i64;
    Some(GraphQlRateLimitReading { cost, limit, remaining, reset_at })
}

pub struct GitHubGraphQlBudget {
    clock: Arc<dyn Clock>,
    scopes: Mutex<HashMap<String, ScopeBudget>>,
}

fn lock(m: &Mutex<HashMap<String, ScopeBudget>>) -> MutexGuard<'_, HashMap<String, ScopeBudget>> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl GitHubGraphQlBudget {
    pub fn new(clock: Option<Arc<dyn Clock>>) -> Self {
        Self { clock: clock.unwrap_or_else(|| Arc::new(SystemClock::new())), scopes: Mutex::new(HashMap::new()) }
    }

    pub fn reserve(&self, scope: &str, operation: &str, interactive: bool) -> BudgetCheck {
        let mut guard = lock(&self.scopes);
        let budget = guard.entry(scope.to_owned()).or_default();
        let cost = budget.last_cost.get(operation).copied().unwrap_or(1).max(1);
        if let Some(reading) = &budget.reading
            && reading.reset_at > self.clock.now_ms()
        {
            let floor =
                if interactive { 0 } else { ((reading.limit as f64) * BACKGROUND_RESERVE_FRACTION).ceil() as i64 };
            if reading.remaining - budget.reserved - cost < floor {
                return BudgetCheck::Exhausted { retry_at: reading.reset_at };
            }
        }
        budget.reserved += cost;
        BudgetCheck::Ok(BudgetTicket { scope: scope.to_owned(), operation: operation.to_owned(), reserved: cost })
    }

    pub fn record(&self, ticket: &BudgetTicket, reading: Option<GraphQlRateLimitReading>) {
        let mut guard = lock(&self.scopes);
        let budget = guard.entry(ticket.scope.clone()).or_default();
        budget.reserved = (budget.reserved - ticket.reserved).max(0);
        let Some(reading) = reading else {
            return;
        };
        budget.last_cost.insert(ticket.operation.clone(), reading.cost.max(1));
        match &budget.reading {
            None => budget.reading = Some(reading),
            Some(current) if reading.reset_at > current.reset_at => budget.reading = Some(reading),
            Some(current) if reading.reset_at == current.reset_at && reading.remaining < current.remaining => {
                budget.reading = Some(reading);
            }
            _ => {}
        }
    }

    pub fn exhaust(&self, scope: &str, reset_at: Option<i64>) {
        let Some(reset_at) = reset_at else {
            return;
        };
        let mut guard = lock(&self.scopes);
        let budget = guard.entry(scope.to_owned()).or_default();
        let limit = budget.reading.as_ref().map_or(5_000, |r| r.limit);
        let cost = budget.reading.as_ref().map_or(1, |r| r.cost);
        budget.reading = Some(GraphQlRateLimitReading { cost, limit, remaining: 0, reset_at });
    }

    pub fn snapshot(&self, scope: &str) -> Option<GraphQlRateLimitReading> {
        let guard = lock(&self.scopes);
        let reading = guard.get(scope)?.reading.as_ref()?;
        (reading.reset_at > self.clock.now_ms()).then(|| reading.clone())
    }
}
