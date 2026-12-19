//! Shared route shapes and bracket-pattern filling (`renderer/shared/design-canvas/app-routes.ts`).

use std::collections::{HashMap, HashSet};

use aiden_core::utf16_len;
use serde::{Deserialize, Serialize};

use crate::app_frame::is_app_route;
use crate::design_app::{FrameworkId, consent_display_text};
use crate::unicode_prefix::encode_uri_component;

/// Where a single route entry came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppRouteEntrySource {
    /// Configured explicitly.
    Config,
    /// Discovered from source files.
    Discovered,
}

/// One route entry in an [`AppRouteList`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppRouteEntry {
    /// Concrete or display route.
    pub route: String,
    /// Optional Next-style bracket pattern.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    /// Origin of this entry.
    pub source: AppRouteEntrySource,
}

/// Source of an [`AppRouteList`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppRouteListSource {
    /// Discovered from source files.
    Discovered,
    /// Read from config.
    Config,
    /// Fallback default.
    Fallback,
}

/// An app's discovered or configured routes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppRouteList {
    /// App root path.
    pub app_root: String,
    /// Detected framework, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub framework: Option<FrameworkId>,
    /// Source of this route list.
    pub source: AppRouteListSource,
    /// Whether the list hit a discovery cap.
    pub truncated: bool,
    /// Route entries.
    pub routes: Vec<AppRouteEntry>,
}

/// One parameter parsed from a route pattern segment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteParam {
    /// Parameter name.
    pub name: String,
    /// True for `[...name]` or `[[...name]]`.
    pub catch_all: bool,
    /// True for `[[...name]]`.
    pub optional: bool,
}

const PARAM_SEGMENT_CHARS: usize = 200;

fn is_param_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    if !(bytes[0].is_ascii_alphabetic() || bytes[0] == b'_') {
        return false;
    }
    bytes[1..].iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
}

enum SegmentKind {
    Literal,
    Param(RouteParam),
    Invalid,
}

fn segment_param(segment: &str) -> SegmentKind {
    if !segment.contains('[') && !segment.contains(']') {
        return SegmentKind::Literal;
    }
    let (optional, mut inner) = if let Some(rest) = segment.strip_prefix("[[").and_then(|s| s.strip_suffix("]]")) {
        (true, rest)
    } else if let Some(rest) = segment.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        (false, rest)
    } else {
        return SegmentKind::Invalid;
    };
    let catch_all = if let Some(rest) = inner.strip_prefix("...") {
        inner = rest;
        true
    } else {
        false
    };
    if optional && !catch_all {
        return SegmentKind::Invalid;
    }
    if is_param_name(inner) {
        SegmentKind::Param(RouteParam { name: inner.to_owned(), catch_all, optional })
    } else {
        SegmentKind::Invalid
    }
}

/// Matches `.` or `..`, including `%2e` / `%2E` spellings.
fn is_dot_segment(segment: &str) -> bool {
    fn eat_dot(s: &str) -> Option<&str> {
        if let Some(rest) = s.strip_prefix('.') {
            return Some(rest);
        }
        let bytes = s.as_bytes();
        if bytes.len() >= 3 && bytes[0] == b'%' && bytes[1] == b'2' && matches!(bytes[2], b'e' | b'E') {
            return Some(&s[3..]);
        }
        None
    }
    let Some(after_one) = eat_dot(segment) else {
        return false;
    };
    if after_one.is_empty() {
        return true;
    }
    eat_dot(after_one) == Some("")
}

fn pattern_segments(value: &str) -> Option<Vec<&str>> {
    if !value.starts_with('/') || value.contains('?') || value.contains('#') {
        return None;
    }
    if value == "/" {
        return Some(Vec::new());
    }
    let segments: Vec<&str> = value[1..].split('/').collect();
    for segment in &segments {
        if segment.is_empty() || is_dot_segment(segment) {
            return None;
        }
    }
    Some(segments)
}

/// A route template: `/`-rooted, whole-segment brackets only, no query or fragment.
pub fn is_route_pattern(value: &str) -> bool {
    let Some(segments) = pattern_segments(value) else {
        return false;
    };
    let mut names = HashSet::new();
    let mut probe = Vec::with_capacity(segments.len());
    for segment in segments {
        match segment_param(segment) {
            SegmentKind::Invalid => return false,
            SegmentKind::Param(param) => {
                if !names.insert(param.name) {
                    return false;
                }
                probe.push("x");
            }
            SegmentKind::Literal => probe.push(segment),
        }
    }
    is_app_route(&format!("/{}", probe.join("/")))
}

/// A concrete route an app frame can show: valid app route with no unfilled bracket, no dot
/// segments (`.`, `..`, or `%2e` spellings), and no empty internal segments.
pub fn is_concrete_route(value: &str) -> bool {
    if !is_app_route(value) || value.contains('[') || value.contains(']') {
        return false;
    }
    let path = match value.find(['?', '#']) {
        Some(idx) => &value[..idx],
        None => value,
    };
    let segments: Vec<&str> = path[1..].split('/').collect();
    let last = segments.len().saturating_sub(1);
    segments
        .iter()
        .enumerate()
        .all(|(i, segment)| if segment.is_empty() { i == last } else { !is_dot_segment(segment) })
}

/// The parameters of a route pattern, in order; empty for a concrete route or non-pattern.
pub fn pattern_params(pattern: &str) -> Vec<RouteParam> {
    if !is_route_pattern(pattern) {
        return Vec::new();
    }
    let mut params = Vec::new();
    for segment in pattern_segments(pattern).unwrap_or_default() {
        if let SegmentKind::Param(param) = segment_param(segment) {
            params.push(param);
        }
    }
    params
}

fn is_value_segment(segment: &str) -> bool {
    let len = utf16_len(segment);
    len > 0
        && len <= PARAM_SEGMENT_CHARS
        && segment != "."
        && segment != ".."
        && consent_display_text(segment) == segment
        && !segment.chars().any(|c| {
            let code = c as u32;
            code <= 0x1f || code == 0x7f
        })
}

/// A parameter value: one segment, or (for catch-all) `/`-joined segments, each non-empty, not
/// `.`/`..`, `<= 200` UTF-16 code units, and free of hidden or control characters.
pub fn is_param_value(value: &str, catch_all: bool) -> bool {
    if !catch_all {
        if value.contains('/') {
            return false;
        }
        return is_value_segment(value);
    }
    value.split('/').all(is_value_segment)
}

/// Fill a route pattern using a lookup closure, percent-encoding each segment.
pub fn fill_route_with<'a>(pattern: &str, mut get: impl FnMut(&str) -> Option<&'a str>) -> Option<String> {
    if !is_route_pattern(pattern) {
        return None;
    }
    let mut out = Vec::new();
    for segment in pattern_segments(pattern)? {
        match segment_param(segment) {
            SegmentKind::Literal => out.push(segment.to_owned()),
            SegmentKind::Invalid => return None,
            SegmentKind::Param(param) => {
                let value = get(&param.name);
                if param.optional && matches!(value, None | Some("")) {
                    continue;
                }
                let value = value?;
                if !is_param_value(value, param.catch_all) {
                    return None;
                }
                for part in value.split('/') {
                    out.push(encode_uri_component(part));
                }
            }
        }
    }
    let route = format!("/{}", out.join("/"));
    is_concrete_route(&route).then_some(route)
}

/// Fill a route pattern from a map of parameter names to values.
pub fn fill_route<S: std::hash::BuildHasher>(pattern: &str, values: &HashMap<String, String, S>) -> Option<String> {
    fill_route_with(pattern, |name| values.get(name).map(String::as_str))
}
