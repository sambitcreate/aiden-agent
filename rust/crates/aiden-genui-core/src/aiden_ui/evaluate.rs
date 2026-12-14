//! Pure interpreter for the Aiden UI expression AST (`renderer/shared/aiden-ui/evaluate.ts`).

use indexmap::IndexMap;
use serde_json::Value;

use crate::aiden_ui::types::AidenUiExprV1;

const DEFAULT_STEPS: i32 = 20_000;
/// `MAX_CONCAT_CHARS`.
pub const MAX_CONCAT_CHARS: usize = 65_536;
const MAX_LIST_ITEMS: usize = 10_000;
const BLOCKED_KEYS: [&str; 3] = ["__proto__", "constructor", "prototype"];

/// Scope for evaluating an `AidenUiExprV1`.
#[derive(Debug, Clone, Default)]
pub struct AidenUiScope {
    /// Named variables (`<Data>`, state, `<Each>` locals).
    pub vars: IndexMap<String, Value>,
    /// Optional BCP 47 locale (defaults to `en-US`).
    pub locale: Option<String>,
    /// Optional step budget.
    pub max_steps: Option<i32>,
}

/// `truthy` (JavaScript truthiness for `Option<Value>`).
pub fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        _ => true,
    }
}

fn read_member(base: Option<&Value>, key: Option<&Value>) -> Option<Value> {
    let base = base?;
    let key = key?;
    if let Value::Array(arr) = base {
        let idx = key.as_f64()?;
        if idx.fract() == 0.0 && idx >= 0.0 {
            return arr.get(idx as usize).cloned();
        }
        return None;
    }
    if let Value::Object(map) = base {
        let owned;
        let name = match key {
            Value::String(s) => s.as_str(),
            Value::Number(n) => {
                owned = n.to_string();
                owned.as_str()
            }
            _ => return None,
        };
        if BLOCKED_KEYS.contains(&name) {
            return None;
        }
        return map.get(name).cloned();
    }
    None
}

/// Convert evaluated value to display string.
pub fn display_string(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => {
            if let Some(f) = n.as_f64() {
                if !f.is_finite() {
                    return String::new();
                }
                if f == 0.0 {
                    return "0".to_owned();
                }
            }
            n.to_string()
        }
        Some(Value::Bool(b)) => if *b { "true" } else { "false" }.to_owned(),
        _ => String::new(),
    }
}

fn to_number(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            trimmed.parse::<f64>().ok().filter(|f| f.is_finite())
        }
        _ => None,
    }
}

fn compare(left: Option<&Value>, right: Option<&Value>) -> Option<std::cmp::Ordering> {
    match (left?, right?) {
        (Value::Number(l), Value::Number(r)) => {
            let lf = l.as_f64()?;
            let rf = r.as_f64()?;
            lf.partial_cmp(&rf)
        }
        (Value::String(l), Value::String(r)) => Some(l.cmp(r)),
        _ => None,
    }
}

/// Format a number with `en-US` grouping and fixed or max fraction digits.
fn format_grouped(value: f64, min_frac: usize, max_frac: usize) -> String {
    let neg = value < 0.0;
    let abs = value.abs();
    let factor = 10f64.powi(max_frac as i32);
    let rounded = (abs * factor).round() / factor;
    let formatted = format!("{rounded:.max_frac$}");
    let (int_part, frac_part) = formatted.split_once('.').unwrap_or((formatted.as_str(), ""));
    let mut grouped = String::with_capacity(int_part.len() + int_part.len() / 3 + 1);
    for (i, ch) in int_part.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    let int_grouped: String = grouped.chars().rev().collect();
    let trimmed_frac = if max_frac > min_frac {
        let mut end = frac_part.len();
        while end > min_frac && frac_part.as_bytes()[end - 1] == b'0' {
            end -= 1;
        }
        &frac_part[..end]
    } else {
        frac_part
    };
    let sign = if neg && rounded != 0.0 { "-" } else { "" };
    if trimmed_frac.is_empty() { format!("{sign}{int_grouped}") } else { format!("{sign}{int_grouped}.{trimmed_frac}") }
}

/// `new Date(value)` for a number (epoch milliseconds) or a string in the ISO forms
/// `Date.parse` defines with an unambiguous zone: RFC 3339 date-times and date-only
/// `YYYY-MM-DD` (read as UTC midnight). `None` stands for an invalid date.
fn js_date(value: Option<&Value>) -> Option<time::OffsetDateTime> {
    /// ECMAScript's time value range: ±8.64e15 ms around the epoch.
    const MAX_TIME_MS: f64 = 8.64e15;
    match value? {
        Value::Number(n) => {
            let ms = n.as_f64().filter(|ms| ms.is_finite() && ms.abs() <= MAX_TIME_MS)?.trunc();
            time::OffsetDateTime::from_unix_timestamp_nanos(ms as i128 * 1_000_000).ok()
        }
        Value::String(s) => {
            if let Ok(dt) = time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339) {
                return Some(dt);
            }
            let format = time::macros::format_description!("[year]-[month]-[day]");
            time::Date::parse(s, &format).ok().map(|date| date.midnight().assume_utc())
        }
        _ => None,
    }
}

/// `formatValue` (`en-US` reproducible formatting).
pub fn format_value(value: Option<&Value>, format: &str, _locale: Option<&str>, currency: &str) -> String {
    match value {
        None | Some(Value::Null) => return String::new(),
        Some(Value::String(s)) if s.is_empty() => return String::new(),
        _ => {}
    }
    if format == "date" {
        let raw = display_string(value);
        if let Some(dt) = js_date(value).map(|dt| dt.to_offset(time::UtcOffset::UTC)) {
            let month = match dt.month() {
                time::Month::January => "Jan",
                time::Month::February => "Feb",
                time::Month::March => "Mar",
                time::Month::April => "Apr",
                time::Month::May => "May",
                time::Month::June => "Jun",
                time::Month::July => "Jul",
                time::Month::August => "Aug",
                time::Month::September => "Sep",
                time::Month::October => "Oct",
                time::Month::November => "Nov",
                time::Month::December => "Dec",
            };
            return format!("{month} {}, {}", dt.day(), dt.year());
        }
        return raw;
    }
    let Some(number) = to_number(value) else {
        return display_string(value);
    };
    match format {
        "currency" => {
            let symbol = match currency {
                "USD" => "$",
                "EUR" => "€",
                "GBP" => "£",
                "JPY" => "¥",
                other => other,
            };
            if number < 0.0 {
                format!("-{symbol}{}", format_grouped(-number, 2, 2))
            } else {
                format!("{symbol}{}", format_grouped(number, 2, 2))
            }
        }
        "percent" => format!("{}%", format_grouped(number * 100.0, 0, 1)),
        "number" => format_grouped(number, 0, 2),
        _ => display_string(value),
    }
}

fn numbers_from(args: &[Option<Value>]) -> Vec<f64> {
    if let Some(Some(Value::Array(items))) = args.first() {
        let field = args.get(1).and_then(|v| v.as_ref()).and_then(Value::as_str);
        return items
            .iter()
            .take(MAX_LIST_ITEMS)
            .filter_map(|item| {
                let target = if let Some(f) = field {
                    read_member(Some(item), Some(&Value::String(f.to_owned())))
                } else {
                    Some(item.clone())
                };
                target.and_then(|v| v.as_f64()).filter(|n| n.is_finite())
            })
            .collect();
    }
    args.iter().filter_map(|a| a.as_ref().and_then(Value::as_f64).filter(|n| n.is_finite())).collect()
}

fn f64_to_value(n: f64) -> Option<Value> {
    if !n.is_finite() {
        return None;
    }
    if n.fract() == 0.0 && n >= i64::MIN as f64 && n <= i64::MAX as f64 {
        Some(Value::Number(serde_json::Number::from(n as i64)))
    } else {
        serde_json::Number::from_f64(n).map(Value::Number)
    }
}

fn call_function(func: &str, args: &[Option<Value>], scope: &AidenUiScope) -> Option<Value> {
    match func {
        "fmt" => {
            let value = args.first().and_then(Option::as_ref);
            let format = args.get(1).and_then(Option::as_ref).and_then(Value::as_str);
            let Some(format @ ("currency" | "percent" | "number" | "date")) = format else {
                return Some(Value::String(display_string(value)));
            };
            let currency = args
                .get(2)
                .and_then(Option::as_ref)
                .and_then(Value::as_str)
                .filter(|c| c.len() == 3 && c.bytes().all(|b| b.is_ascii_uppercase()))
                .unwrap_or("USD");
            Some(Value::String(format_value(value, format, scope.locale.as_deref(), currency)))
        }
        "len" => {
            let len = match args.first().and_then(Option::as_ref) {
                Some(Value::Array(a)) => a.len(),
                Some(Value::String(s)) => s.encode_utf16().count(),
                Some(Value::Object(o)) => o.len(),
                _ => 0,
            };
            Some(Value::Number(serde_json::Number::from(len as u64)))
        }
        "sum" => f64_to_value(numbers_from(args).into_iter().sum()),
        "max" => {
            let values = numbers_from(args);
            values.into_iter().reduce(f64::max).and_then(f64_to_value)
        }
        "min" => {
            let values = numbers_from(args);
            values.into_iter().reduce(f64::min).and_then(f64_to_value)
        }
        "round" => {
            let number = to_number(args.first().and_then(Option::as_ref))?;
            let places = args
                .get(1)
                .and_then(Option::as_ref)
                .and_then(Value::as_f64)
                .filter(|d| d.fract() == 0.0)
                .map_or(0, |d| (d as i32).clamp(0, 6));
            let factor = 10f64.powi(places);
            f64_to_value((number * factor).round() / factor)
        }
        "filter" => {
            let Some(Value::Array(list)) = args.first().and_then(Option::as_ref) else {
                return Some(Value::Array(Vec::new()));
            };
            let Some(field) = args.get(1).and_then(Option::as_ref).and_then(Value::as_str) else {
                return Some(Value::Array(Vec::new()));
            };
            let wanted = args.get(2).and_then(Option::as_ref);
            let out: Vec<Value> = list
                .iter()
                .take(MAX_LIST_ITEMS)
                .filter(|item| {
                    let actual = read_member(Some(item), Some(&Value::String(field.to_owned())));
                    values_equal(actual.as_ref(), wanted)
                })
                .cloned()
                .collect();
            Some(Value::Array(out))
        }
        "sort" => {
            let Some(Value::Array(list)) = args.first().and_then(Option::as_ref) else {
                return Some(Value::Array(Vec::new()));
            };
            let field = args.get(1).and_then(Option::as_ref).and_then(Value::as_str);
            let desc = args.get(2).and_then(Option::as_ref).and_then(Value::as_str) == Some("desc");
            let mut indexed: Vec<(usize, Value)> = list.iter().take(MAX_LIST_ITEMS).cloned().enumerate().collect();
            indexed.sort_by(|(ia, a), (ib, b)| {
                let va = if let (Some(f), Value::Object(_)) = (field, a) {
                    read_member(Some(a), Some(&Value::String(f.to_owned())))
                } else {
                    Some(a.clone())
                };
                let vb = if let (Some(f), Value::Object(_)) = (field, b) {
                    read_member(Some(b), Some(&Value::String(f.to_owned())))
                } else {
                    Some(b.clone())
                };
                match compare(va.as_ref(), vb.as_ref()) {
                    Some(std::cmp::Ordering::Equal) | None => ia.cmp(ib),
                    Some(ord) => {
                        if desc {
                            ord.reverse()
                        } else {
                            ord
                        }
                    }
                }
            });
            Some(Value::Array(indexed.into_iter().map(|(_, v)| v).collect()))
        }
        _ => None,
    }
}

fn values_equal(left: Option<&Value>, right: Option<&Value>) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(Value::Number(l)), Some(Value::Number(r))) => l.as_f64() == r.as_f64(),
        (Some(l), Some(r)) => l == r,
        _ => false,
    }
}

/// A non-short-circuit binary operator over evaluated operands. Kept out of [`run`] so each
/// level of a deeply nested expression costs only a small stack frame.
#[inline(never)]
fn binary(o: &str, left: Option<Value>, right: Option<Value>) -> Option<Value> {
    match o {
        "+" => {
            if let (Some(Value::Number(ln)), Some(Value::Number(rn))) = (&left, &right)
                && let (Some(lf), Some(rf)) = (ln.as_f64(), rn.as_f64())
            {
                return f64_to_value(lf + rf);
            }
            let mut combined = display_string(left.as_ref());
            combined.push_str(&display_string(right.as_ref()));
            Some(Value::String(clip_utf16(combined, MAX_CONCAT_CHARS)))
        }
        "==" => Some(Value::Bool(values_equal(left.as_ref(), right.as_ref()))),
        "!=" => Some(Value::Bool(!values_equal(left.as_ref(), right.as_ref()))),
        "<" | "<=" | ">" | ">=" => {
            let Some(ord) = compare(left.as_ref(), right.as_ref()) else {
                return Some(Value::Bool(false));
            };
            let res = match o {
                "<" => ord.is_lt(),
                "<=" => ord.is_le(),
                ">" => ord.is_gt(),
                _ => ord.is_ge(),
            };
            Some(Value::Bool(res))
        }
        _ => None,
    }
}

/// `text.slice(0, max)`: at most `max` UTF-16 code units, never splitting a character.
fn clip_utf16(mut text: String, max: usize) -> String {
    let mut units = 0;
    for (index, ch) in text.char_indices() {
        units += ch.len_utf16();
        if units > max {
            text.truncate(index);
            break;
        }
    }
    text
}

fn run(expr: &AidenUiExprV1, scope: &AidenUiScope, steps: &mut i32) -> Result<Option<Value>, ()> {
    *steps -= 1;
    if *steps < 0 {
        return Err(());
    }
    match expr {
        AidenUiExprV1::Lit { v } | AidenUiExprV1::Json { v } => Ok(Some(v.clone())),
        AidenUiExprV1::Var { name } => Ok(scope.vars.get(name).cloned()),
        AidenUiExprV1::Get { of, key } => {
            let obj = run(of, scope, steps)?;
            let k = run(key, scope, steps)?;
            Ok(read_member(obj.as_ref(), k.as_ref()))
        }
        AidenUiExprV1::Not { e } => {
            let val = run(e, scope, steps)?;
            Ok(Some(Value::Bool(!truthy(val.as_ref()))))
        }
        AidenUiExprV1::If { test, then, otherwise } => {
            let cond = run(test, scope, steps)?;
            if truthy(cond.as_ref()) { run(then, scope, steps) } else { run(otherwise, scope, steps) }
        }
        AidenUiExprV1::Bin { o, l, r } => {
            if o == "&&" {
                let left = run(l, scope, steps)?;
                return if truthy(left.as_ref()) { run(r, scope, steps) } else { Ok(left) };
            }
            if o == "||" {
                let left = run(l, scope, steps)?;
                return if truthy(left.as_ref()) { Ok(left) } else { run(r, scope, steps) };
            }
            let left = run(l, scope, steps)?;
            let right = run(r, scope, steps)?;
            Ok(binary(o, left, right))
        }
        AidenUiExprV1::Call { func, a } => {
            let mut vals = Vec::with_capacity(a.len());
            for arg in a {
                vals.push(run(arg, scope, steps)?);
            }
            Ok(call_function(func, &vals, scope))
        }
    }
}

/// One read observed during [`evaluate_with_read`].
#[derive(Debug)]
pub enum AidenUiRead<'expr, 'val> {
    /// Variable lookup `$name`.
    Var {
        /// The variable expression.
        expr: &'expr AidenUiExprV1,
        /// Variable name.
        name: &'expr str,
        /// Whether the variable existed in scope.
        found: bool,
    },
    /// Member lookup `of[key]`.
    Get {
        /// The `get` expression (address-stable pointer in the tree).
        expr: &'expr AidenUiExprV1,
        /// Evaluated receiver.
        object: Option<&'val Value>,
        /// Evaluated key.
        key: Option<&'val Value>,
        /// Resolved member value, if any.
        value: Option<&'val Value>,
    },
}

/// Sentinel returned by [`evaluate_with_read`] when the observer aborts evaluation or the step budget expires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AidenUiReadStopped;

fn run_observed<'expr>(
    expr: &'expr AidenUiExprV1,
    scope: &AidenUiScope,
    steps: &mut i32,
    on_read: &mut dyn FnMut(AidenUiRead<'expr, '_>) -> Result<(), AidenUiReadStopped>,
) -> Result<Option<Value>, AidenUiReadStopped> {
    *steps -= 1;
    if *steps < 0 {
        return Err(AidenUiReadStopped);
    }
    match expr {
        AidenUiExprV1::Lit { v } | AidenUiExprV1::Json { v } => Ok(Some(v.clone())),
        AidenUiExprV1::Var { name } => {
            let found = scope.vars.get(name);
            on_read(AidenUiRead::Var { expr, name, found: found.is_some() })?;
            Ok(found.cloned())
        }
        AidenUiExprV1::Get { of, key } => {
            let obj = run_observed(of, scope, steps, on_read)?;
            let k = run_observed(key, scope, steps, on_read)?;
            let val = read_member(obj.as_ref(), k.as_ref());
            on_read(AidenUiRead::Get { expr, object: obj.as_ref(), key: k.as_ref(), value: val.as_ref() })?;
            Ok(val)
        }
        AidenUiExprV1::Not { e } => {
            let val = run_observed(e, scope, steps, on_read)?;
            Ok(Some(Value::Bool(!truthy(val.as_ref()))))
        }
        AidenUiExprV1::If { test, then, otherwise } => {
            let cond = run_observed(test, scope, steps, on_read)?;
            if truthy(cond.as_ref()) {
                run_observed(then, scope, steps, on_read)
            } else {
                run_observed(otherwise, scope, steps, on_read)
            }
        }
        AidenUiExprV1::Bin { o, l, r } => {
            if o == "&&" {
                let left = run_observed(l, scope, steps, on_read)?;
                return if truthy(left.as_ref()) { run_observed(r, scope, steps, on_read) } else { Ok(left) };
            }
            if o == "||" {
                let left = run_observed(l, scope, steps, on_read)?;
                return if truthy(left.as_ref()) { Ok(left) } else { run_observed(r, scope, steps, on_read) };
            }
            let left = run_observed(l, scope, steps, on_read)?;
            let right = run_observed(r, scope, steps, on_read)?;
            Ok(binary(o, left, right))
        }
        AidenUiExprV1::Call { func, a } => {
            let mut vals = Vec::with_capacity(a.len());
            for arg in a {
                vals.push(run_observed(arg, scope, steps, on_read)?);
            }
            Ok(call_function(func, &vals, scope))
        }
    }
}

/// `evaluate` with a read observer; returning `Err(AidenUiReadStopped)` from `on_read` aborts evaluation immediately.
pub fn evaluate_with_read<'expr>(
    expr: &'expr AidenUiExprV1,
    scope: &AidenUiScope,
    on_read: &mut dyn FnMut(AidenUiRead<'expr, '_>) -> Result<(), AidenUiReadStopped>,
) -> Result<Option<Value>, AidenUiReadStopped> {
    let mut steps = scope.max_steps.unwrap_or(DEFAULT_STEPS);
    run_observed(expr, scope, &mut steps, on_read)
}

/// `evaluate`.
pub fn evaluate(expr: &AidenUiExprV1, scope: &AidenUiScope) -> Option<Value> {
    let mut steps = scope.max_steps.unwrap_or(DEFAULT_STEPS);
    run(expr, scope, &mut steps).ok().flatten()
}
