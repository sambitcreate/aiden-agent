//! Parsers for the live app bridge's `tokens` and `scanned` replies
//! (`renderer/shared/design-canvas/app-scan-messages.ts`).

use std::collections::HashSet;

use aiden_core::utf16_len;
use aiden_json::{Object, Value, js_number_to_string};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::design_tokens::{
    AppCssVar, ScanExample, ScanGroup, ScanProperty, TokenClass, always_on_scan_value, clamp_root_font_size, scan_px,
    token_color_to_hex,
};
use crate::inspect_values::parse_inspect_rect;
use crate::page_text::page_text;

/// Bounds for `tokens` and `scanned` replies (`APP_SCAN_LIMITS`).
pub struct AppScanLimits;

impl AppScanLimits {
    /// Maximum CSS custom properties kept.
    pub const VARS: usize = 400;
    /// Maximum UTF-16 length of a CSS variable value.
    pub const VAR_VALUE: usize = 200;
    /// Maximum scan groups kept.
    pub const GROUPS: usize = 300;
    /// Maximum examples kept per group.
    pub const EXAMPLES: usize = 3;
    /// Maximum reported scanned elements.
    pub const ELEMENTS: u64 = 1500;
    /// Maximum per-group count.
    pub const COUNT: u64 = 1500;
    /// Maximum UTF-16 length of a group's raw value string.
    pub const VALUE: usize = 64;
    /// Maximum UTF-16 length of an example selector.
    pub const SELECTOR: usize = 300;
    /// Maximum UTF-16 length of an example tag.
    pub const TAG: usize = 64;
    /// Maximum UTF-16 length of an example text preview.
    pub const TEXT: usize = 80;
    /// Maximum UTF-16 length of a request id.
    pub const REQUEST_ID: usize = 128;
    /// Raw array entries inspected before truncating.
    pub const RAW_ENTRIES: usize = 2000;
}

/// Parsed `tokens` reply (`AppTokensReply`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppTokensReply {
    /// Request id echoed from `tokens-read`.
    pub request_id: String,
    /// Clamped root `font-size` in px (`1..=200`, default `16`).
    pub root_font_size: f64,
    /// Sanitized `:root` CSS variables.
    pub vars: Vec<AppCssVar>,
    /// True if any cap was hit or the page marked the reply truncated.
    pub truncated: bool,
}

/// Parsed `scanned` reply (`AppScanReply`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppScanReply {
    /// Request id echoed from `scan`.
    pub request_id: String,
    /// Merged, validated scan groups.
    pub groups: Vec<ScanGroup>,
    /// Clamped count of elements visited (`0..=1500`).
    pub elements: u64,
    /// True if any cap was hit or the page marked the reply truncated.
    pub truncated: bool,
}

fn is_var_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("--") else {
        return false;
    };
    let bytes = rest.as_bytes();
    if bytes.is_empty() || bytes.len() > 98 {
        return false;
    }
    bytes.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
}

fn is_valid_tag(tag: &str) -> bool {
    let bytes = tag.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_lowercase() {
        return false;
    }
    bytes[1..].iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

fn request_id_of(value: Option<&Value>) -> Option<String> {
    let s = value?.as_str()?;
    let len = utf16_len(s);
    (len > 0 && len <= AppScanLimits::REQUEST_ID).then(|| s.to_owned())
}

/// Parse a `tokens` reply `{requestId, rootFontSize, vars, truncated}`.
pub fn parse_app_tokens_reply(raw: &Object) -> Option<AppTokensReply> {
    let request_id = request_id_of(raw.get("requestId"))?;
    let raw_vars = raw.get("vars")?.as_array()?;
    let mut vars = Vec::new();
    let mut seen = HashSet::new();
    let mut truncated = raw.get("truncated").and_then(Value::as_bool) == Some(true);
    let length = raw_vars.len().min(AppScanLimits::RAW_ENTRIES);
    if raw_vars.len() > length {
        truncated = true;
    }
    for item in &raw_vars[..length] {
        let Some(entry) = item.as_object() else {
            continue;
        };
        let Some(name) = entry.get("name").and_then(Value::as_str) else {
            continue;
        };
        if !is_var_name(name) || seen.contains(name) {
            continue;
        }
        let Some(value) = page_text(entry.get("value"), AppScanLimits::VAR_VALUE) else {
            continue;
        };
        if value.is_empty() {
            continue;
        }
        if vars.len() >= AppScanLimits::VARS {
            truncated = true;
            break;
        }
        seen.insert(name.to_owned());
        vars.push(AppCssVar { name: name.to_owned(), value });
    }
    let root_font_size = clamp_root_font_size(raw.get("rootFontSize").and_then(Value::as_f64));
    Some(AppTokensReply { request_id, root_font_size, vars, truncated })
}

fn parse_scan_value(property: ScanProperty, value: Option<&Value>) -> Option<String> {
    let s = value?.as_str()?;
    if utf16_len(s) > AppScanLimits::VALUE {
        return None;
    }
    if always_on_scan_value(property, s) {
        return None;
    }
    if property.token_class() == TokenClass::Color {
        return token_color_to_hex(s);
    }
    let px = scan_px(s)?;
    if px <= 0.0 {
        return None;
    }
    Some(format!("{}px", js_number_to_string(px)))
}

fn parse_example(value: &Value) -> Option<ScanExample> {
    let raw = value.as_object()?;
    let selector = page_text(raw.get("selector"), AppScanLimits::SELECTOR)?;
    if selector.is_empty() {
        return None;
    }
    let tag = page_text(raw.get("tag"), AppScanLimits::TAG)?;
    if tag.is_empty() || !is_valid_tag(&tag) {
        return None;
    }
    let rect = parse_inspect_rect(raw.get("rect"))?;
    let text = page_text(raw.get("text"), AppScanLimits::TEXT).unwrap_or_default();
    Some(ScanExample { selector, tag, text, rect })
}

/// Parse a `scanned` reply `{requestId, groups, elements, truncated}`.
pub fn parse_scan_reply(raw: &Object) -> Option<AppScanReply> {
    let request_id = request_id_of(raw.get("requestId"))?;
    let raw_groups = raw.get("groups")?.as_array()?;
    let mut truncated = raw.get("truncated").and_then(Value::as_bool) == Some(true);
    let mut merged: IndexMap<String, ScanGroup> = IndexMap::new();
    let length = raw_groups.len().min(AppScanLimits::RAW_ENTRIES);
    if raw_groups.len() > length {
        truncated = true;
    }
    for item in &raw_groups[..length] {
        let Some(entry) = item.as_object() else {
            continue;
        };
        let Some(prop_str) = entry.get("property").and_then(Value::as_str) else {
            continue;
        };
        let Some(property) = ScanProperty::parse(prop_str) else {
            continue;
        };
        let Some(value) = parse_scan_value(property, entry.get("value")) else {
            continue;
        };
        let Some(count_f) = entry.get("count").and_then(Value::as_f64) else {
            continue;
        };
        if !count_f.is_finite() || count_f < 1.0 {
            continue;
        }
        let add_count = count_f.floor().min(AppScanLimits::COUNT as f64) as u64;
        let key = format!("{}\0{value}", property.as_str());
        if !merged.contains_key(&key) {
            if merged.len() >= AppScanLimits::GROUPS {
                truncated = true;
                continue;
            }
            merged.insert(key.clone(), ScanGroup { property, value, count: 0, examples: Vec::new() });
        }
        if let Some(group) = merged.get_mut(&key) {
            group.count = group.count.saturating_add(add_count).min(AppScanLimits::COUNT);
            if let Some(examples) = entry.get("examples").and_then(Value::as_array) {
                for ex_item in examples.iter().take(16) {
                    if group.examples.len() >= AppScanLimits::EXAMPLES {
                        break;
                    }
                    if let Some(example) = parse_example(ex_item) {
                        group.examples.push(example);
                    }
                }
            }
        }
    }
    let elements = match raw.get("elements").and_then(Value::as_f64) {
        Some(n) if n.is_finite() => n.floor().clamp(0.0, AppScanLimits::ELEMENTS as f64) as u64,
        _ => 0,
    };
    Some(AppScanReply { request_id, groups: merged.into_values().collect(), elements, truncated })
}
