//! Tweaks: a page's own controls, and the Dark switch (`renderer/shared/design-canvas/tweaks.ts`).

use std::collections::HashSet;
use std::sync::LazyLock;

use aiden_core::utf16_len;
use aiden_json::{Object, Value};
use aiden_shared::js::is_js_whitespace;
use indexmap::IndexMap;
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::text_edit::{DesignTextChange, DesignTextEditPlan, escape_design_text, plan_design_text_edit};
use crate::unicode_prefix::{encode_uri_component, js_round, slice_utf16_floor};

/// Target of a tweak control: a CSS custom property (`--name`) or a `data-*` attribute.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum DesignTweakTarget {
    /// CSS variable target (`--x`).
    Var {
        /// Variable name starting with `--`.
        var: String,
    },
    /// HTML data attribute target (`data-x`).
    Attr {
        /// Attribute name starting with `data-`.
        attr: String,
    },
}

impl DesignTweakTarget {
    /// Target name (`--x` or `data-x`).
    pub fn name(&self) -> &str {
        match self {
            Self::Var { var } => var,
            Self::Attr { attr } => attr,
        }
    }

    /// True if this target is a CSS variable (`--x`).
    pub fn is_var(&self) -> bool {
        matches!(self, Self::Var { .. })
    }
}

/// One axis of a pad control.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignTweakAxis {
    /// Human-readable label for the axis.
    pub label: String,
    /// Target variable or attribute.
    pub target: DesignTweakTarget,
    /// Minimum numeric value.
    pub min: f64,
    /// Maximum numeric value.
    pub max: f64,
    /// Numeric step.
    pub step: f64,
    /// Unit suffix (`px`, `rem`, etc.).
    pub unit: String,
    /// Default numeric value.
    pub default: f64,
}

/// A pad's value: one number per axis.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DesignTweakPoint {
    /// X axis numeric value.
    pub x: f64,
    /// Y axis numeric value.
    pub y: f64,
}

/// Control variant kind and configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum DesignTweakControlKind {
    /// Boolean toggle.
    Switch {
        /// Target variable or attribute.
        target: DesignTweakTarget,
        /// Default boolean state.
        default: bool,
    },
    /// Discrete options selector.
    Choice {
        /// Target variable or attribute.
        target: DesignTweakTarget,
        /// Allowed options.
        options: Vec<String>,
        /// Default option.
        default: String,
    },
    /// Bounded numeric slider.
    Number {
        /// Target variable or attribute.
        target: DesignTweakTarget,
        /// Minimum numeric value.
        min: f64,
        /// Maximum numeric value.
        max: f64,
        /// Step increment.
        step: f64,
        /// CSS unit suffix.
        unit: String,
        /// Default numeric value.
        default: f64,
    },
    /// Hex color picker.
    Color {
        /// Target variable or attribute.
        target: DesignTweakTarget,
        /// Default `#rrggbb` lowercase hex string.
        default: String,
    },
    /// Text string bound to a `data-*` attribute.
    Text {
        /// Data attribute target.
        target: DesignTweakTarget,
        /// Default sanitized text.
        default: String,
    },
    /// Two-axis 2D pad.
    Pad {
        /// Horizontal axis.
        x: DesignTweakAxis,
        /// Vertical axis.
        y: DesignTweakAxis,
    },
    /// Action button (sets no target).
    Action,
}

/// One declared tweak control.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignTweakControl {
    /// Control identifier.
    pub id: String,
    /// Display label.
    pub label: String,
    /// Optional folder/group name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Control type and type-specific configuration.
    #[serde(flatten)]
    pub kind: DesignTweakControlKind,
}

/// Value held or passed for a tweak control.
#[derive(Debug, Clone, PartialEq)]
pub enum DesignTweakValue {
    /// Boolean value (for switches / action no-op).
    Bool(bool),
    /// String value (for choices, colors, text).
    String(String),
    /// Numeric value (for number controls).
    Number(f64),
    /// 2D point value (for pad controls).
    Point(DesignTweakPoint),
}

/// A frame's changed values: target name (`--x` or `data-x`) to the text the page gets.
/// Uses `IndexMap` to preserve insertion order matching JS objects.
pub type DesignTweakValues = IndexMap<String, String>;

/// Limits for tweak declarations and values.
pub struct DesignTweakLimits;

impl DesignTweakLimits {
    /// Targets a page may declare, counting both axes of a pad. Actions are not counted.
    pub const CONTROLS: usize = 24;
    /// Maximum action controls.
    pub const ACTIONS: usize = 8;
    /// Maximum distinct folder groups.
    pub const GROUPS: usize = 8;
    /// Maximum label UTF-16 length.
    pub const LABEL_CHARS: usize = 60;
    /// Maximum group name UTF-16 length.
    pub const GROUP_CHARS: usize = 40;
    /// Maximum options per choice control.
    pub const OPTIONS: usize = 12;
    /// Maximum option UTF-16 length.
    pub const OPTION_CHARS: usize = 40;
    /// Maximum value UTF-16 length.
    pub const VALUE_CHARS: usize = 100;
    /// How far into a page's HTML the declaration is looked for (UTF-16 code units).
    pub const SCAN_CHARS: usize = 512 * 1024;
}

/// Limits for saved tweak versions.
pub struct DesignTweakVersionLimits;

impl DesignTweakVersionLimits {
    /// Maximum saved versions per frame.
    pub const VERSIONS: usize = 12;
    /// Maximum version name UTF-16 length.
    pub const NAME_CHARS: usize = 40;
}

/// Query parameter name for serialized tweak state.
pub const DESIGN_TWEAKS_PARAM: &str = "aiden-tweaks";
/// Query parameter name for dark mode flag.
pub const DESIGN_DARK_PARAM: &str = "aiden-dark";

static ID_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]{1,40}$").ok());
static VAR_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^--[A-Za-z0-9_-]{1,60}$").ok());
static ATTR_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^data-[a-z0-9-]{1,60}$").ok());
static HEX_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)^#[0-9a-f]{6}$").ok());
static UNSAFE_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#"(?i)[;{}<>\\"']|/\*|\*/|url\(|expression\("#).ok());
static UNIT_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^(px|rem|em|%|ms|s|deg|vw|vh|)$").ok());
static URL_EXPR_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)(url|expression)\(").ok());
static COMMENT_TOKEN_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"/\*|\*/").ok());
static DOCTYPE_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)^\s*<!doctype[^>]*>").ok());
static CLOSE_HEAD_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)</head\s*>").ok());
static STYLE_VAR_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(--[A-Za-z0-9_-]{1,60})\s*:\s*([^;}]*)").ok());

/// True if `name` is a valid tweak target (`--var` or `data-attr`).
pub fn is_design_tweak_target(name: &str) -> bool {
    VAR_RE.as_ref().is_some_and(|r| r.is_match(name)) || ATTR_RE.as_ref().is_some_and(|r| r.is_match(name))
}

/// True if `value` is a bounded, CSS/HTML-safe tweak value.
pub fn is_design_tweak_value(value: &str) -> bool {
    utf16_len(value) <= DesignTweakLimits::VALUE_CHARS && !UNSAFE_RE.as_ref().is_some_and(|r| r.is_match(value))
}

/// Words typed into a text control, made safe for the page.
pub fn clean_design_tweak_text(value: &str) -> String {
    // 1. Replace runs of [\r\n\t]+ with a single space.
    let mut step1 = String::with_capacity(value.len());
    let mut in_ctl = false;
    for ch in value.chars() {
        if matches!(ch, '\r' | '\n' | '\t') {
            if !in_ctl {
                step1.push(' ');
                in_ctl = true;
            }
        } else {
            in_ctl = false;
            step1.push(ch);
        }
    }
    // 2. Replace straight quotes with curly quotes and drop ;{}<>\
    let mut step2 = String::with_capacity(step1.len());
    let mut open = true;
    for ch in step1.chars() {
        match ch {
            '\'' => step2.push('\u{2019}'),
            '"' => {
                step2.push(if open { '\u{201c}' } else { '\u{201d}' });
                open = !open;
            }
            ';' | '{' | '}' | '<' | '>' | '\\' => {}
            _ => step2.push(ch),
        }
    }
    // 3. Break up url( / expression( and /* / */
    let step3 = if let Some(re) = URL_EXPR_RE.as_ref() { re.replace_all(&step2, "$1 (").into_owned() } else { step2 };
    let step4 = if let Some(re) = COMMENT_TOKEN_RE.as_ref() {
        re.replace_all(&step3, |caps: &regex::Captures<'_>| {
            let m = caps.get(0).map_or("", |m| m.as_str());
            let mut chars = m.chars();
            match (chars.next(), chars.next()) {
                (Some(a), Some(b)) => format!("{a} {b}"),
                _ => m.to_owned(),
            }
        })
        .into_owned()
    } else {
        step3
    };
    slice_utf16_floor(&step4, DesignTweakLimits::VALUE_CHARS).to_owned()
}

/// Reads a stored `tweaks` record: bounded, safe names and values only, or `None` when none are left.
pub fn parse_design_tweak_values(value: Option<&Value>) -> Option<DesignTweakValues> {
    let obj = value?.as_object()?;
    let mut values = DesignTweakValues::new();
    for (name, entry) in obj.iter() {
        if values.len() >= DesignTweakLimits::CONTROLS {
            break;
        }
        let Some(s) = entry.as_str() else {
            continue;
        };
        if !is_design_tweak_target(name) || !is_design_tweak_value(s) {
            continue;
        }
        values.insert(name.to_owned(), s.to_owned());
    }
    (!values.is_empty()).then_some(values)
}

/// Target name (`--x` or `data-x`).
pub fn tweak_target_name(target: &DesignTweakTarget) -> &str {
    target.name()
}

/// Every target a control sets: one, two for a pad, none for an action.
pub fn design_tweak_targets(control: &DesignTweakControl) -> Vec<DesignTweakTarget> {
    match &control.kind {
        DesignTweakControlKind::Pad { x, y } => vec![x.target.clone(), y.target.clone()],
        DesignTweakControlKind::Action => Vec::new(),
        DesignTweakControlKind::Switch { target, .. }
        | DesignTweakControlKind::Choice { target, .. }
        | DesignTweakControlKind::Number { target, .. }
        | DesignTweakControlKind::Color { target, .. }
        | DesignTweakControlKind::Text { target, .. } => vec![target.clone()],
    }
}

fn clean_bounded_text(value: Option<&Value>, max: usize) -> Option<String> {
    let s = value?.as_str()?;
    let trimmed = aiden_shared::js::trim(s);
    if trimmed.is_empty() {
        return None;
    }
    Some(slice_utf16_floor(trimmed, max).to_owned())
}

fn bounded_number(value: Option<&Value>) -> Option<f64> {
    let n = value?.as_f64()?;
    (n.is_finite() && n.abs() <= 1_000_000.0).then_some(n)
}

fn target_of(entry: &Object) -> Option<DesignTweakTarget> {
    if let Some(v) = entry.get("var").and_then(Value::as_str)
        && VAR_RE.as_ref().is_some_and(|r| r.is_match(v))
    {
        return Some(DesignTweakTarget::Var { var: v.to_owned() });
    }
    if let Some(a) = entry.get("attr").and_then(Value::as_str)
        && ATTR_RE.as_ref().is_some_and(|r| r.is_match(a))
    {
        return Some(DesignTweakTarget::Attr { attr: a.to_owned() });
    }
    None
}

struct RangeSpec {
    min: f64,
    max: f64,
    step: f64,
    unit: String,
    default: f64,
}

fn parse_range(entry: &Object) -> Option<RangeSpec> {
    let min = bounded_number(entry.get("min")).unwrap_or(0.0);
    let max = bounded_number(entry.get("max")).unwrap_or(100.0);
    if max <= min {
        return None;
    }
    let step = bounded_number(entry.get("step")).filter(|s| *s > 0.0).unwrap_or(1.0);
    let unit = entry
        .get("unit")
        .and_then(Value::as_str)
        .filter(|u| UNIT_RE.as_ref().is_some_and(|r| r.is_match(u)))
        .unwrap_or("")
        .to_owned();
    let default = match bounded_number(entry.get("default")) {
        Some(fb) => fb.clamp(min, max),
        None => min,
    };
    Some(RangeSpec { min, max, step, unit, default })
}

fn parse_axis(raw: Option<&Value>, fallback_label: &str) -> Option<DesignTweakAxis> {
    let entry = raw?.as_object()?;
    let target = target_of(entry)?;
    let r = parse_range(entry)?;
    let label = clean_bounded_text(entry.get("label"), DesignTweakLimits::LABEL_CHARS)
        .unwrap_or_else(|| fallback_label.to_owned());
    Some(DesignTweakAxis { label, target, min: r.min, max: r.max, step: r.step, unit: r.unit, default: r.default })
}

fn parse_control(raw: &Value) -> Option<DesignTweakControl> {
    let entry = raw.as_object()?;
    let id = entry.get("id").and_then(Value::as_str).filter(|s| ID_RE.as_ref().is_some_and(|r| r.is_match(s)))?;
    let label = clean_bounded_text(entry.get("label"), DesignTweakLimits::LABEL_CHARS).unwrap_or_else(|| id.to_owned());
    let group = clean_bounded_text(entry.get("group"), DesignTweakLimits::GROUP_CHARS);
    let control_type = entry.get("type").and_then(Value::as_str)?;

    let kind = match control_type {
        "action" => DesignTweakControlKind::Action,
        "pad" => {
            let x = parse_axis(entry.get("x"), "X")?;
            let y = parse_axis(entry.get("y"), "Y")?;
            if x.target.name() == y.target.name() {
                return None;
            }
            DesignTweakControlKind::Pad { x, y }
        }
        "switch" => {
            let target = target_of(entry)?;
            let default = entry.get("default").and_then(Value::as_bool).unwrap_or(false);
            DesignTweakControlKind::Switch { target, default }
        }
        "choice" => {
            let target = target_of(entry)?;
            let raw_opts = entry.get("options")?.as_array()?;
            let mut seen = HashSet::new();
            let mut options = Vec::new();
            for opt in raw_opts {
                if options.len() >= DesignTweakLimits::OPTIONS {
                    break;
                }
                if let Some(clean) = clean_bounded_text(Some(opt), DesignTweakLimits::OPTION_CHARS)
                    && is_design_tweak_value(&clean)
                    && seen.insert(clean.clone())
                {
                    options.push(clean);
                }
            }
            if options.len() < 2 {
                return None;
            }
            let default = entry
                .get("default")
                .and_then(Value::as_str)
                .filter(|d| options.iter().any(|o| o == d))
                .map_or_else(|| options[0].clone(), str::to_owned);
            DesignTweakControlKind::Choice { target, options, default }
        }
        "number" => {
            let target = target_of(entry)?;
            let r = parse_range(entry)?;
            DesignTweakControlKind::Number {
                target,
                min: r.min,
                max: r.max,
                step: r.step,
                unit: r.unit,
                default: r.default,
            }
        }
        "color" => {
            let target = target_of(entry)?;
            let default = entry
                .get("default")
                .and_then(Value::as_str)
                .filter(|s| HEX_RE.as_ref().is_some_and(|r| r.is_match(s)))
                .map_or_else(|| "#000000".to_owned(), str::to_ascii_lowercase);
            DesignTweakControlKind::Color { target, default }
        }
        "text" => {
            let target = target_of(entry)?;
            if !matches!(target, DesignTweakTarget::Attr { .. }) {
                return None;
            }
            let default = entry.get("default").and_then(Value::as_str).map(clean_design_tweak_text).unwrap_or_default();
            DesignTweakControlKind::Text { target, default }
        }
        _ => return None,
    };

    Some(DesignTweakControl { id: id.to_owned(), label, group, kind })
}

fn declaration_list(value: &Value) -> &[Value] {
    if let Some(arr) = value.as_array() {
        return arr;
    }
    if let Some(arr) = value.as_object().and_then(|o| o.get("controls")).and_then(Value::as_array) {
        return arr;
    }
    &[]
}

fn read_design_tweak_list(value: &Value) -> Vec<(DesignTweakControl, usize)> {
    let list = declaration_list(value);
    let mut ids = HashSet::new();
    let mut targets = HashSet::new();
    let mut groups = HashSet::new();
    let mut controls = Vec::new();
    let mut actions = 0usize;

    for (index, raw) in list.iter().enumerate() {
        let Some(mut found) = parse_control(raw) else {
            continue;
        };
        if ids.contains(&found.id) {
            continue;
        }
        let names: Vec<String> = design_tweak_targets(&found).into_iter().map(|t| t.name().to_owned()).collect();
        if names.iter().any(|n| targets.contains(n)) {
            continue;
        }
        if matches!(found.kind, DesignTweakControlKind::Action) {
            if actions >= DesignTweakLimits::ACTIONS {
                continue;
            }
            actions += 1;
        } else if targets.len() + names.len() > DesignTweakLimits::CONTROLS {
            continue;
        }
        if let Some(ref g) = found.group
            && !groups.contains(g)
        {
            if groups.len() >= DesignTweakLimits::GROUPS {
                found.group = None;
            } else {
                groups.insert(g.clone());
            }
        }
        ids.insert(found.id.clone());
        for name in names {
            targets.insert(name);
        }
        controls.push((found, index));
    }
    controls
}

/// Reads a declaration's JSON: `{ "controls": [...] }` or a bare array.
pub fn parse_design_tweak_controls(value: &Value) -> Vec<DesignTweakControl> {
    read_design_tweak_list(value).into_iter().map(|(c, _)| c).collect()
}

struct FoundElement {
    start: usize,
    tag_end: usize,
    tag: String,
    body_end: usize,
    end: usize,
}

struct OpeningTag {
    name: String,
    start: usize,
    tag_end: usize,
    tag: String,
}

const RAW_TEXT: [&str; 4] = ["script", "style", "textarea", "title"];

fn opening_tag_end(html: &str, from: usize) -> Option<usize> {
    let mut quote: Option<char> = None;
    let mut after_equals = false;
    for (rel, ch) in html[from..].char_indices() {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
        } else if (ch == '"' || ch == '\'') && after_equals {
            quote = Some(ch);
        } else if ch == '>' {
            return Some(from + rel + 1);
        }
        if quote.is_none() && !is_js_whitespace(ch) {
            after_equals = ch == '=';
        }
    }
    None
}

fn find_raw_end(html: &str, from: usize, name: &str) -> Option<(usize, usize)> {
    let bytes = html.as_bytes();
    let name_bytes = name.as_bytes();
    let mut pos = from;
    while pos + 2 + name_bytes.len() < bytes.len() {
        let rel = html[pos..].find("</")?;
        let start = pos + rel;
        let ns = start + 2;
        let ne = ns + name_bytes.len();
        if ne <= bytes.len() && bytes[ns..ne].eq_ignore_ascii_case(name_bytes) {
            let mut rest = ne;
            while rest < bytes.len() {
                if let Some(ch) = html[rest..].chars().next()
                    && is_js_whitespace(ch)
                {
                    rest += ch.len_utf8();
                } else {
                    break;
                }
            }
            if rest < bytes.len() && bytes[rest] == b'>' {
                return Some((start, rest + 1));
            }
        }
        pos = start + 2;
    }
    None
}

fn each_opening_tag(html: &str, mut visit: impl FnMut(OpeningTag) -> bool) {
    let bytes = html.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let Some(rel) = html[i..].find('<') else {
            return;
        };
        let start = i + rel;
        if html[start..].starts_with("<!--") {
            let Some(close) = html[start + 4..].find("-->") else {
                return;
            };
            i = start + 4 + close + 3;
            continue;
        }
        if html[start..].starts_with("<![CDATA[") {
            let Some(close) = html[start + 9..].find("]]>") else {
                return;
            };
            i = start + 9 + close + 3;
            continue;
        }
        // Check <([a-z][a-z0-9-]*)(?=[\s/>])
        let after = start + 1;
        if after < bytes.len() && bytes[after].is_ascii_alphabetic() {
            let mut name_end = after + 1;
            while name_end < bytes.len() && (bytes[name_end].is_ascii_alphanumeric() || bytes[name_end] == b'-') {
                name_end += 1;
            }
            let next_ok = if name_end < bytes.len() {
                html[name_end..].chars().next().is_some_and(|c| c == '/' || c == '>' || is_js_whitespace(c))
            } else {
                false
            };
            if next_ok {
                let Some(tag_end) = opening_tag_end(html, name_end) else {
                    return;
                };
                let name = html[after..name_end].to_ascii_lowercase();
                let tag = html[start..tag_end].to_owned();
                if visit(OpeningTag { name: name.clone(), start, tag_end, tag }) {
                    return;
                }
                i = tag_end;
                if RAW_TEXT.contains(&name.as_str()) {
                    let Some((_, end)) = find_raw_end(html, tag_end, &name) else {
                        return;
                    };
                    i = end;
                }
                continue;
            }
        }
        i = start + 1;
    }
}

fn find_element(html: &str, name: &str, accept: impl Fn(&str) -> bool, closed: bool) -> Option<FoundElement> {
    let mut found = None;
    each_opening_tag(html, |opening| {
        if opening.name != name || !accept(&opening.tag) {
            return false;
        }
        if !closed {
            found = Some(FoundElement {
                start: opening.start,
                tag_end: opening.tag_end,
                tag: opening.tag,
                body_end: opening.tag_end,
                end: opening.tag_end,
            });
            return true;
        }
        if let Some((body_end, end)) = find_raw_end(html, opening.tag_end, name) {
            found =
                Some(FoundElement { start: opening.start, tag_end: opening.tag_end, tag: opening.tag, body_end, end });
        }
        true
    });
    found
}

fn has_declaration_type(tag: &str) -> bool {
    // /\stype\s*=\s*["']?application\/aiden-tweaks(?=["'\s/>])/iu
    let lower = tag.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let Some(ch) = lower[i..].chars().next() else {
            break;
        };
        if is_js_whitespace(ch) {
            let after_ws = i + ch.len_utf8();
            if lower[after_ws..].starts_with("type") {
                let mut pos = after_ws + 4;
                while let Some(c) = lower[pos..].chars().next() {
                    if is_js_whitespace(c) {
                        pos += c.len_utf8();
                    } else {
                        break;
                    }
                }
                if lower[pos..].starts_with('=') {
                    pos += 1;
                    while let Some(c) = lower[pos..].chars().next() {
                        if is_js_whitespace(c) {
                            pos += c.len_utf8();
                        } else {
                            break;
                        }
                    }
                    if lower[pos..].starts_with('"') || lower[pos..].starts_with('\'') {
                        pos += 1;
                    }
                    const TARGET: &str = "application/aiden-tweaks";
                    if lower[pos..].starts_with(TARGET) {
                        let end = pos + TARGET.len();
                        if let Some(next_ch) = lower[end..].chars().next()
                            && (matches!(next_ch, '"' | '\'' | '/' | '>') || is_js_whitespace(next_ch))
                        {
                            return true;
                        }
                    }
                }
            }
        }
        i += ch.len_utf8();
    }
    false
}

fn find_declaration(html: &str) -> Option<FoundElement> {
    find_element(html, "script", has_declaration_type, true)
}

/// Finds a page's declaration and reads it; a page without one, or with broken JSON, has no controls.
pub fn extract_design_tweak_controls(html: &str) -> Vec<DesignTweakControl> {
    let scanned = slice_utf16_floor(html, DesignTweakLimits::SCAN_CHARS);
    let Some(found) = find_declaration(scanned) else {
        return Vec::new();
    };
    let Ok(parsed) = aiden_json::parse(&scanned[found.tag_end..found.body_end]) else {
        return Vec::new();
    };
    parse_design_tweak_controls(&parsed)
}

fn format_fixed4(n: f64) -> String {
    let fixed = aiden_json::js_to_fixed(n, 4);
    match fixed.parse::<f64>() {
        Ok(parsed) => aiden_json::js_number_to_string(parsed),
        Err(_) => fixed,
    }
}

fn format_number(min: f64, max: f64, default: f64, unit: &str, value: &DesignTweakValue) -> String {
    let raw = match value {
        DesignTweakValue::Number(n) => *n,
        DesignTweakValue::String(s) => aiden_shared::js::trim(s).parse::<f64>().unwrap_or(f64::NAN),
        DesignTweakValue::Bool(b) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        DesignTweakValue::Point(_) => f64::NAN,
    };
    let clamped = (if raw.is_finite() { raw } else { default }).clamp(min, max);
    format!("{}{}", format_fixed4(clamped), unit)
}

fn parse_js_float(s: &str) -> Option<f64> {
    let trimmed = aiden_shared::js::trim(s);
    if trimmed.is_empty() {
        return None;
    }
    // Parse leading numeric prefix like JS `Number.parseFloat`.
    let bytes = trimmed.as_bytes();
    let mut i = 0;
    if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
        i += 1;
    }
    let start_digits = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    let mut has_digits = i > start_digits;
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        let frac_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i > frac_start {
            has_digits = true;
        }
    }
    if !has_digits {
        return None;
    }
    if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
        let exp_pos = i;
        i += 1;
        if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
            i += 1;
        }
        let exp_digits = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == exp_digits {
            i = exp_pos;
        }
    }
    trimmed[..i].parse::<f64>().ok().filter(|n| n.is_finite())
}

fn read_number(min: f64, max: f64, default: f64, stored: Option<&str>) -> f64 {
    let Some(stored) = stored else {
        return default;
    };
    match parse_js_float(stored) {
        Some(n) => n.clamp(min, max),
        None => default,
    }
}

/// The text each of a control's targets puts on the page, keyed by target. An action has none.
pub fn format_design_tweak_targets(control: &DesignTweakControl, value: &DesignTweakValue) -> IndexMap<String, String> {
    let mut out = IndexMap::new();
    match &control.kind {
        DesignTweakControlKind::Pad { x, y } => {
            let at = match value {
                DesignTweakValue::Point(pt) => *pt,
                _ => DesignTweakPoint { x: x.default, y: y.default },
            };
            let x_unit = if x.target.is_var() { x.unit.as_str() } else { "" };
            let y_unit = if y.target.is_var() { y.unit.as_str() } else { "" };
            out.insert(
                x.target.name().to_owned(),
                format_number(x.min, x.max, x.default, x_unit, &DesignTweakValue::Number(at.x)),
            );
            out.insert(
                y.target.name().to_owned(),
                format_number(y.min, y.max, y.default, y_unit, &DesignTweakValue::Number(at.y)),
            );
        }
        DesignTweakControlKind::Action => {}
        _ => {
            if let Some(target) = design_tweak_targets(control).into_iter().next() {
                out.insert(target.name().to_owned(), format_design_tweak(control, value));
            }
        }
    }
    out
}

/// The text a single-target control's value puts on the page.
pub fn format_design_tweak(control: &DesignTweakControl, value: &DesignTweakValue) -> String {
    match &control.kind {
        DesignTweakControlKind::Switch { target, .. } => {
            let truthy = match value {
                DesignTweakValue::Bool(b) => *b,
                DesignTweakValue::Number(n) => *n != 0.0 && !n.is_nan(),
                DesignTweakValue::String(s) => !s.is_empty(),
                DesignTweakValue::Point(_) => true,
            };
            if target.is_var() {
                if truthy { "1".to_owned() } else { "0".to_owned() }
            } else if truthy {
                "true".to_owned()
            } else {
                "false".to_owned()
            }
        }
        DesignTweakControlKind::Number { target, min, max, unit, default, .. } => {
            format_number(*min, *max, *default, if target.is_var() { unit } else { "" }, value)
        }
        DesignTweakControlKind::Choice { options, default, .. } => match value {
            DesignTweakValue::String(s) if options.iter().any(|o| o == s) => s.clone(),
            _ => default.clone(),
        },
        DesignTweakControlKind::Color { default, .. } => match value {
            DesignTweakValue::String(s) if HEX_RE.as_ref().is_some_and(|r| r.is_match(s)) => s.to_ascii_lowercase(),
            _ => default.clone(),
        },
        DesignTweakControlKind::Text { default, .. } => match value {
            DesignTweakValue::String(s) => clean_design_tweak_text(s),
            _ => default.clone(),
        },
        DesignTweakControlKind::Pad { .. } | DesignTweakControlKind::Action => String::new(),
    }
}

/// A control's default value: what the panel shows before anything changes.
pub fn design_tweak_default(control: &DesignTweakControl) -> DesignTweakValue {
    match &control.kind {
        DesignTweakControlKind::Action => DesignTweakValue::Bool(false),
        DesignTweakControlKind::Switch { default, .. } => DesignTweakValue::Bool(*default),
        DesignTweakControlKind::Choice { default, .. }
        | DesignTweakControlKind::Color { default, .. }
        | DesignTweakControlKind::Text { default, .. } => DesignTweakValue::String(default.clone()),
        DesignTweakControlKind::Number { default, .. } => DesignTweakValue::Number(*default),
        DesignTweakControlKind::Pad { x, y } => {
            DesignTweakValue::Point(DesignTweakPoint { x: x.default, y: y.default })
        }
    }
}

/// What the panel shows for a control: the frame's value read back, or the page's default.
pub fn read_design_tweak(control: &DesignTweakControl, values: Option<&DesignTweakValues>) -> DesignTweakValue {
    match &control.kind {
        DesignTweakControlKind::Action => DesignTweakValue::Bool(false),
        DesignTweakControlKind::Pad { x, y } => DesignTweakValue::Point(DesignTweakPoint {
            x: read_number(x.min, x.max, x.default, values.and_then(|v| v.get(x.target.name())).map(String::as_str)),
            y: read_number(y.min, y.max, y.default, values.and_then(|v| v.get(y.target.name())).map(String::as_str)),
        }),
        DesignTweakControlKind::Switch { target, default } => {
            match values.and_then(|v| v.get(target.name())).map(String::as_str) {
                None => DesignTweakValue::Bool(*default),
                Some(stored) => DesignTweakValue::Bool(stored == "1" || stored == "true"),
            }
        }
        DesignTweakControlKind::Number { target, min, max, default, .. } => DesignTweakValue::Number(read_number(
            *min,
            *max,
            *default,
            values.and_then(|v| v.get(target.name())).map(String::as_str),
        )),
        DesignTweakControlKind::Choice { target, options, default } => {
            match values.and_then(|v| v.get(target.name())) {
                Some(stored) if options.iter().any(|o| o == stored) => DesignTweakValue::String(stored.clone()),
                _ => DesignTweakValue::String(default.clone()),
            }
        }
        DesignTweakControlKind::Color { target, default } => match values.and_then(|v| v.get(target.name())) {
            Some(stored) if HEX_RE.as_ref().is_some_and(|r| r.is_match(stored)) => {
                DesignTweakValue::String(stored.to_ascii_lowercase())
            }
            _ => DesignTweakValue::String(default.clone()),
        },
        DesignTweakControlKind::Text { target, default } => match values.and_then(|v| v.get(target.name())) {
            Some(stored) if is_design_tweak_value(stored) => DesignTweakValue::String(stored.clone()),
            _ => DesignTweakValue::String(default.clone()),
        },
    }
}

/// The frame's values after one control changes. A value equal to the page's default is dropped.
pub fn with_design_tweak(
    values: Option<&DesignTweakValues>,
    control: &DesignTweakControl,
    value: &DesignTweakValue,
) -> Option<DesignTweakValues> {
    if matches!(control.kind, DesignTweakControlKind::Action) {
        return values.cloned();
    }
    let mut next = values.cloned().unwrap_or_default();
    let formatted = format_design_tweak_targets(control, value);
    let defaults = format_design_tweak_targets(control, &design_tweak_default(control));
    for (name, text) in formatted {
        if defaults.get(&name).map(String::as_str) == Some(text.as_str()) {
            next.shift_remove(&name);
        } else {
            next.insert(name, text);
        }
    }
    (!next.is_empty()).then_some(next)
}

/// What the bridge applies: the Dark switch and the frame's values, split by kind of target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesignTweakState {
    /// Whether dark mode is active.
    pub dark: bool,
    /// CSS custom property overrides.
    pub vars: IndexMap<String, String>,
    /// `data-*` attribute overrides.
    pub attrs: IndexMap<String, String>,
}

/// Build the bridge tweak state from a frame's `dark` flag and `tweaks` map.
pub fn design_tweak_state(dark: bool, tweaks: Option<&DesignTweakValues>) -> DesignTweakState {
    let mut state = DesignTweakState { dark, vars: IndexMap::new(), attrs: IndexMap::new() };
    if let Some(tweaks) = tweaks {
        let mut kept = 0usize;
        for (name, value) in tweaks {
            if kept >= DesignTweakLimits::CONTROLS {
                break;
            }
            if !is_design_tweak_target(name) || !is_design_tweak_value(value) {
                continue;
            }
            if VAR_RE.as_ref().is_some_and(|r| r.is_match(name)) {
                state.vars.insert(name.clone(), value.clone());
            } else {
                state.attrs.insert(name.clone(), value.clone());
            }
            kept += 1;
        }
    }
    state
}

/// A page's address with its tweaks, for an export and a page's first load.
pub fn with_design_tweak_query(url: &str, state: &DesignTweakState) -> String {
    let mut params = Vec::new();
    if state.dark {
        params.push(format!("{DESIGN_DARK_PARAM}=1"));
    }
    if !state.vars.is_empty() || !state.attrs.is_empty() {
        let mut vars_obj = Object::new();
        for (k, v) in &state.vars {
            vars_obj.insert(k.as_str(), Value::String(v.as_str().into()));
        }
        let mut attrs_obj = Object::new();
        for (k, v) in &state.attrs {
            attrs_obj.insert(k.as_str(), Value::String(v.as_str().into()));
        }
        let mut root = Object::new();
        root.insert("vars", Value::Object(vars_obj));
        root.insert("attrs", Value::Object(attrs_obj));
        let json = aiden_json::to_string(&Value::Object(root));
        params.push(format!("{DESIGN_TWEAKS_PARAM}={}", encode_uri_component(&json)));
    }
    if params.is_empty() {
        return url.to_owned();
    }
    let (base, fragment) = match url.find('#') {
        Some(hash) => (&url[..hash], &url[hash..]),
        None => (url, ""),
    };
    let sep = if base.contains('?') { '&' } else { '?' };
    format!("{base}{sep}{}{fragment}", params.join("&"))
}

// ---- Make default ----------------------------------------------------------

/// Failure reason for `bake_design_tweak_defaults`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DesignTweakBakeFailure {
    /// No tweak declaration was found or its JSON was invalid.
    NotFound,
    /// No declared target differed from its default.
    Unchanged,
    /// Only text targets changed and none could be placed in the HTML.
    Words,
}

/// Result of `bake_design_tweak_defaults`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesignTweakBake {
    /// Successfully baked defaults into the HTML source.
    Ok {
        /// Updated HTML source.
        source: String,
        /// Targets written as new file defaults.
        written: DesignTweakValues,
        /// Previous file defaults for those targets.
        previous: DesignTweakValues,
        /// Text targets whose words couldn't be placed in the page.
        kept: Vec<String>,
    },
    /// Baking could not proceed.
    Err {
        /// Reason for failure.
        reason: DesignTweakBakeFailure,
    },
}

fn has_tweak_style_attr(tag: &str) -> bool {
    // /\sdata-aiden-tweaks(?=[\s=/>])/iu
    let lower = tag.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let Some(ch) = lower[i..].chars().next() else {
            break;
        };
        if is_js_whitespace(ch) {
            let after = i + ch.len_utf8();
            const TARGET: &str = "data-aiden-tweaks";
            if lower[after..].starts_with(TARGET) {
                let end = after + TARGET.len();
                if let Some(next_ch) = lower[end..].chars().next()
                    && (matches!(next_ch, '=' | '/' | '>') || is_js_whitespace(next_ch))
                {
                    return true;
                }
            }
        }
        i += ch.len_utf8();
    }
    false
}

fn with_attribute(tag: &str, name: &str, value: &str) -> String {
    let Some(mut pos) = tag.find(|c: char| is_js_whitespace(c) || c == '/' || c == '>') else {
        return tag.to_owned();
    };
    while pos < tag.len() {
        let ws_start = pos;
        while let Some(ch) = tag[pos..].chars().next() {
            if is_js_whitespace(ch) {
                pos += ch.len_utf8();
            } else {
                break;
            }
        }
        if pos == ws_start || pos >= tag.len() {
            break;
        }
        let attr_start = pos;
        while let Some(ch) = tag[pos..].chars().next() {
            if !is_js_whitespace(ch) && !matches!(ch, '"' | '\'' | '>' | '/' | '=') {
                pos += ch.len_utf8();
            } else {
                break;
            }
        }
        if pos == attr_start {
            break;
        }
        let attr_name = &tag[attr_start..pos];
        let after_name = pos;
        while let Some(ch) = tag[pos..].chars().next() {
            if is_js_whitespace(ch) {
                pos += ch.len_utf8();
            } else {
                break;
            }
        }
        let mut attr_end = after_name;
        if tag[pos..].starts_with('=') {
            pos += 1;
            while let Some(ch) = tag[pos..].chars().next() {
                if is_js_whitespace(ch) {
                    pos += ch.len_utf8();
                } else {
                    break;
                }
            }
            if tag[pos..].starts_with('"') {
                pos += 1;
                if let Some(end_q) = tag[pos..].find('"') {
                    pos += end_q + 1;
                    attr_end = pos;
                } else {
                    break;
                }
            } else if tag[pos..].starts_with('\'') {
                pos += 1;
                if let Some(end_q) = tag[pos..].find('\'') {
                    pos += end_q + 1;
                    attr_end = pos;
                } else {
                    break;
                }
            } else {
                let val_start = pos;
                while let Some(ch) = tag[pos..].chars().next() {
                    if !is_js_whitespace(ch) && !matches!(ch, '"' | '\'' | '=' | '<' | '>' | '`') {
                        pos += ch.len_utf8();
                    } else {
                        break;
                    }
                }
                if pos == val_start {
                    break;
                }
                attr_end = pos;
            }
        }
        if attr_name.eq_ignore_ascii_case(name) {
            return format!("{}{name}=\"{value}\"{}", &tag[..attr_start], &tag[attr_end..]);
        }
        pos = attr_end;
    }
    // Append before closing `>` or `/>`.
    let trimmed_end = tag.trim_end_matches(|c: char| is_js_whitespace(c) || c == '/' || c == '>');
    let suffix = aiden_shared::js::trim(&tag[trimmed_end.len()..]);
    format!("{trimmed_end} {name}=\"{value}\"{suffix}")
}

fn after_doctype(source: &str) -> usize {
    let head = slice_utf16_floor(source, 1024);
    DOCTYPE_RE.as_ref().and_then(|re| re.find(head)).map_or(0, |m| m.end())
}

fn with_tweak_style(source: &str, vars: &IndexMap<String, String>) -> String {
    let found = find_element(source, "style", has_tweak_style_attr, true);
    let mut merged: IndexMap<String, String> = IndexMap::new();
    if let Some(ref el) = found {
        let body = &source[el.tag_end..el.body_end];
        if let Some(re) = STYLE_VAR_RE.as_ref() {
            for caps in re.captures_iter(body) {
                if let (Some(k), Some(v)) = (caps.get(1), caps.get(2)) {
                    merged.insert(k.as_str().to_owned(), aiden_shared::js::trim(v.as_str()).to_owned());
                }
            }
        }
    }
    for (name, value) in vars {
        merged.insert(name.clone(), value.clone());
    }
    let decls: Vec<String> = merged.iter().map(|(k, v)| format!("{k}: {v};")).collect();
    let body = format!(":root:root:root {{ {} }}", decls.join(" "));
    let block = format!("<style data-aiden-tweaks>\n{body}\n</style>");
    if let Some(el) = found {
        return format!("{}{block}{}", &source[..el.start], &source[el.end..]);
    }
    if let Some(head) = CLOSE_HEAD_RE.as_ref().and_then(|re| re.find(source)) {
        return format!("{}{block}\n{}", &source[..head.start()], &source[head.start()..]);
    }
    let at = find_element(source, "html", |_| true, false).map_or_else(|| after_doctype(source), |el| el.tag_end);
    format!("{}\n{block}\n{}", &source[..at], &source[at..])
}

fn script_safe_json(value: &Value) -> String {
    let raw = aiden_json::to_string_pretty(value);
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            _ => out.push(ch),
        }
    }
    out
}

fn has_data_aiden_text(tag: &str, name: &str) -> bool {
    // /\sdata-aiden-text\s*=\s*(["']?)${name}\1(?=[\s/>])/iu
    let lower = tag.to_ascii_lowercase();
    let name_lower = name.to_ascii_lowercase();
    let mut i = 0;
    while i < lower.len() {
        let Some(ch) = lower[i..].chars().next() else {
            break;
        };
        if is_js_whitespace(ch) {
            let after = i + ch.len_utf8();
            if lower[after..].starts_with("data-aiden-text") {
                let mut pos = after + "data-aiden-text".len();
                while let Some(c) = lower[pos..].chars().next() {
                    if is_js_whitespace(c) {
                        pos += c.len_utf8();
                    } else {
                        break;
                    }
                }
                if lower[pos..].starts_with('=') {
                    pos += 1;
                    while let Some(c) = lower[pos..].chars().next() {
                        if is_js_whitespace(c) {
                            pos += c.len_utf8();
                        } else {
                            break;
                        }
                    }
                    let quote = if lower[pos..].starts_with('"') {
                        pos += 1;
                        Some('"')
                    } else if lower[pos..].starts_with('\'') {
                        pos += 1;
                        Some('\'')
                    } else {
                        None
                    };
                    if lower[pos..].starts_with(&name_lower) {
                        pos += name_lower.len();
                        let quote_ok = match quote {
                            Some(q) => {
                                if lower[pos..].starts_with(q) {
                                    pos += 1;
                                    true
                                } else {
                                    false
                                }
                            }
                            None => true,
                        };
                        if quote_ok
                            && let Some(next_ch) = lower[pos..].chars().next()
                            && (matches!(next_ch, '/' | '>') || is_js_whitespace(next_ch))
                        {
                            return true;
                        }
                    }
                }
            }
        }
        i += ch.len_utf8();
    }
    false
}

fn fill_marked_text(source: &str, attr: &str, after: &str) -> Option<String> {
    let name = attr.strip_prefix("data-").unwrap_or(attr);
    let mut next = String::new();
    let mut from = 0usize;
    let mut filled = 0usize;
    let mut markup = false;
    each_opening_tag(source, |opening| {
        if !has_data_aiden_text(&opening.tag, name) {
            return false;
        }
        let Some(rel_end) = source[opening.tag_end..].find('<') else {
            markup = true;
            return true;
        };
        let body_end = opening.tag_end + rel_end;
        let expected_close = format!("</{}", opening.name);
        let tail_end = (body_end + expected_close.len()).min(source.len());
        if !source.is_char_boundary(tail_end) || !source[body_end..tail_end].eq_ignore_ascii_case(&expected_close) {
            markup = true;
            return true;
        }
        let words = &source[opening.tag_end..body_end];
        let trimmed_start = words.trim_start_matches(is_js_whitespace);
        let lead = &words[..words.len() - trimmed_start.len()];
        let trail = if words.len() > lead.len() {
            let trimmed_end = words.trim_end_matches(is_js_whitespace);
            &words[trimmed_end.len()..]
        } else {
            ""
        };
        next.push_str(&source[from..opening.tag_end]);
        next.push_str(lead);
        next.push_str(&escape_design_text(after));
        next.push_str(trail);
        from = body_end;
        filled += 1;
        false
    });
    if !markup && filled > 0 {
        next.push_str(&source[from..]);
        Some(next)
    } else {
        None
    }
}

fn declaration_list_mut(value: &mut Value) -> Option<&mut [Value]> {
    match value {
        Value::Array(arr) => Some(arr.as_mut_slice()),
        Value::Object(obj) => obj.get_mut("controls").and_then(Value::as_array_mut).map(Vec::as_mut_slice),
        _ => None,
    }
}

struct PendingTextBake {
    index: usize,
    before: String,
    after: String,
    attr: String,
}

/// The page's file with the frame's values made its defaults.
pub fn bake_design_tweak_defaults(source: &str, values: Option<&DesignTweakValues>) -> DesignTweakBake {
    let scanned = slice_utf16_floor(source, DesignTweakLimits::SCAN_CHARS);
    let Some(found) = find_declaration(scanned) else {
        return DesignTweakBake::Err { reason: DesignTweakBakeFailure::NotFound };
    };
    let Ok(mut json) = aiden_json::parse(&source[found.tag_end..found.body_end]) else {
        return DesignTweakBake::Err { reason: DesignTweakBakeFailure::NotFound };
    };
    let controls = read_design_tweak_list(&json);
    let mut vars: IndexMap<String, String> = IndexMap::new();
    let mut attrs: IndexMap<String, String> = IndexMap::new();
    let mut written: DesignTweakValues = IndexMap::new();
    let mut previous: DesignTweakValues = IndexMap::new();
    let mut kept: Vec<String> = Vec::new();
    let mut texts: Vec<PendingTextBake> = Vec::new();

    for (control, index) in &controls {
        if matches!(control.kind, DesignTweakControlKind::Action) {
            continue;
        }
        let value = read_design_tweak(control, values);
        let formatted = format_design_tweak_targets(control, &value);
        for (k, v) in &formatted {
            written.insert(k.clone(), v.clone());
        }
        let defaults = format_design_tweak_targets(control, &design_tweak_default(control));
        for (k, v) in &defaults {
            previous.insert(k.clone(), v.clone());
        }
        let differing: Vec<String> =
            formatted.iter().filter(|(k, v)| defaults.get(*k) != Some(*v)).map(|(k, _)| k.clone()).collect();
        if differing.is_empty() {
            continue;
        }
        if let Some(list) = declaration_list_mut(&mut json)
            && let Some(raw_obj) = list.get_mut(*index).and_then(Value::as_object_mut)
        {
            match (&control.kind, &value) {
                (DesignTweakControlKind::Text { target, default }, DesignTweakValue::String(after)) => {
                    let before = raw_obj.get("default").and_then(Value::as_str).unwrap_or(default).to_owned();
                    texts.push(PendingTextBake {
                        index: *index,
                        before,
                        after: after.clone(),
                        attr: target.name().to_owned(),
                    });
                }
                (DesignTweakControlKind::Pad { .. }, DesignTweakValue::Point(at)) => {
                    if let Some(x_obj) = raw_obj.get_mut("x").and_then(Value::as_object_mut) {
                        x_obj.insert("default", Value::Number(at.x));
                    }
                    if let Some(y_obj) = raw_obj.get_mut("y").and_then(Value::as_object_mut) {
                        y_obj.insert("default", Value::Number(at.y));
                    }
                }
                (_, DesignTweakValue::Bool(b)) => {
                    raw_obj.insert("default", Value::Bool(*b));
                }
                (_, DesignTweakValue::Number(n)) => {
                    raw_obj.insert("default", Value::Number(*n));
                }
                (_, DesignTweakValue::String(s)) => {
                    raw_obj.insert("default", Value::String(s.as_str().into()));
                }
                _ => {}
            }
        }
        for name in differing {
            if let Some(val) = formatted.get(&name) {
                if VAR_RE.as_ref().is_some_and(|r| r.is_match(&name)) {
                    vars.insert(name, val.clone());
                } else {
                    attrs.insert(name, val.clone());
                }
            }
        }
    }

    if vars.is_empty() && attrs.is_empty() {
        return DesignTweakBake::Err { reason: DesignTweakBakeFailure::Unchanged };
    }

    let mut next = source.to_owned();
    for t in texts {
        let placed = fill_marked_text(&next, &t.attr, &t.after).or_else(|| {
            match plan_design_text_edit(
                &next,
                &[DesignTextChange { before: t.before.clone(), after: t.after.clone() }],
                None,
            ) {
                DesignTextEditPlan::Ok { source: s } => Some(s),
                DesignTextEditPlan::Err { .. } => None,
            }
        });
        let Some(updated) = placed else {
            kept.push(t.attr.clone());
            attrs.shift_remove(&t.attr);
            written.shift_remove(&t.attr);
            previous.shift_remove(&t.attr);
            continue;
        };
        next = updated;
        if let Some(list) = declaration_list_mut(&mut json)
            && let Some(raw_obj) = list.get_mut(t.index).and_then(Value::as_object_mut)
        {
            raw_obj.insert("default", Value::String(t.after.as_str().into()));
        }
    }

    if vars.is_empty() && attrs.is_empty() {
        return DesignTweakBake::Err { reason: DesignTweakBakeFailure::Words };
    }

    let extra_u16 = utf16_len(&next).saturating_sub(utf16_len(source));
    let scan_slice = slice_utf16_floor(&next, DesignTweakLimits::SCAN_CHARS + extra_u16);
    let Some(declaration) = find_declaration(scan_slice) else {
        return DesignTweakBake::Err { reason: DesignTweakBakeFailure::NotFound };
    };
    next = format!("{}\n{}\n{}", &next[..declaration.tag_end], script_safe_json(&json), &next[declaration.body_end..]);

    if !vars.is_empty() {
        next = with_tweak_style(&next, &vars);
    }
    if !attrs.is_empty() {
        if let Some(html) = find_element(&next, "html", |_| true, false) {
            let mut tag = html.tag;
            for (name, value) in &attrs {
                tag = with_attribute(&tag, name, value);
            }
            next = format!("{}{tag}{}", &next[..html.start], &next[html.tag_end..]);
        } else {
            let at = after_doctype(&next);
            let pairs: Vec<String> = attrs.iter().map(|(k, v)| format!("{k}=\"{v}\"")).collect();
            let tag = format!("<html {}>", pairs.join(" "));
            let lead = if at > 0 { "\n" } else { "" };
            next = format!("{}{lead}{tag}\n{}", &next[..at], &next[at..]);
        }
    }

    DesignTweakBake::Ok { source: next, written, previous, kept }
}

// ---- Shuffle and hand-off --------------------------------------------------

fn random_step(min: f64, max: f64, step: f64, random: &mut impl FnMut() -> f64) -> f64 {
    let steps = ((max - min) / step + 1e-9).floor();
    let v = min + (random() * (steps + 1.0)).floor() * step;
    format_fixed4(v).parse::<f64>().unwrap_or(v)
}

fn random_color(random: &mut impl FnMut() -> f64) -> String {
    let hue = random() * 360.0;
    let saturation = 0.55 + random() * 0.3;
    let lightness = 0.4 + random() * 0.15;
    let channel = |n: f64| -> String {
        let k = (n + hue / 30.0) % 12.0;
        let a = saturation * lightness.min(1.0 - lightness);
        let c = lightness - a * (-1.0_f64).max((k - 3.0).min((9.0 - k).min(1.0)));
        let byte = js_round(c * 255.0).clamp(0.0, 255.0) as u8;
        format!("{byte:02x}")
    };
    format!("#{}{}{}", channel(0.0), channel(8.0), channel(4.0))
}

/// Random values for every switch, choice, number, colour and pad, each inside its own limits
/// and on its own steps. Words and actions are left as they are.
pub fn shuffle_design_tweaks(
    controls: &[DesignTweakControl],
    values: Option<&DesignTweakValues>,
    mut random: impl FnMut() -> f64,
) -> Option<DesignTweakValues> {
    let mut next = values.cloned();
    for control in controls {
        let val = match &control.kind {
            DesignTweakControlKind::Switch { .. } => DesignTweakValue::Bool(random() < 0.5),
            DesignTweakControlKind::Choice { options, .. } => {
                let idx = ((random() * options.len() as f64).floor() as usize).min(options.len().saturating_sub(1));
                DesignTweakValue::String(options[idx].clone())
            }
            DesignTweakControlKind::Number { min, max, step, .. } => {
                DesignTweakValue::Number(random_step(*min, *max, *step, &mut random))
            }
            DesignTweakControlKind::Color { .. } => DesignTweakValue::String(random_color(&mut random)),
            DesignTweakControlKind::Pad { x, y } => DesignTweakValue::Point(DesignTweakPoint {
                x: random_step(x.min, x.max, x.step, &mut random),
                y: random_step(y.min, y.max, y.step, &mut random),
            }),
            DesignTweakControlKind::Text { .. } | DesignTweakControlKind::Action => continue,
        };
        next = with_design_tweak(next.as_ref(), control, &val);
    }
    next
}

/// How a value reads to a person: "16px", "on", "#2f6fed", "Distance 8px, Blur 24px".
pub fn describe_design_tweak(control: &DesignTweakControl, value: &DesignTweakValue) -> String {
    match &control.kind {
        DesignTweakControlKind::Action => String::new(),
        DesignTweakControlKind::Switch { .. } => match value {
            DesignTweakValue::Bool(true) => "on".to_owned(),
            _ => "off".to_owned(),
        },
        DesignTweakControlKind::Number { unit, .. } => match value {
            DesignTweakValue::Number(n) => format!("{}{unit}", format_fixed4(*n)),
            _ => format!("0{unit}"),
        },
        DesignTweakControlKind::Pad { x, y } => match value {
            DesignTweakValue::Point(at) => {
                format!("{} {}{}, {} {}{}", x.label, format_fixed4(at.x), x.unit, y.label, format_fixed4(at.y), y.unit)
            }
            _ => String::new(),
        },
        _ => match value {
            DesignTweakValue::String(s) => s.clone(),
            DesignTweakValue::Bool(b) => b.to_string(),
            DesignTweakValue::Number(n) => aiden_json::js_number_to_string(*n),
            DesignTweakValue::Point(_) => String::new(),
        },
    }
}

/// Options for `design_tweak_summary`.
#[derive(Debug, Clone, Default)]
pub struct DesignTweakSummaryOptions<'a> {
    /// Whether Dark mode is enabled on the frame.
    pub dark: bool,
    /// Optional saved version name (e.g. `"V2"`).
    pub version: Option<&'a str>,
    /// Optional UTF-16 character budget.
    pub max_chars: Option<usize>,
}

/// The note that hands a frame's values to Aiden, or copies them.
pub fn design_tweak_summary(
    controls: &[DesignTweakControl],
    values: Option<&DesignTweakValues>,
    options: DesignTweakSummaryOptions<'_>,
) -> String {
    let mut lines: Vec<(String, bool)> = Vec::new();
    for control in controls {
        if matches!(control.kind, DesignTweakControlKind::Action) {
            continue;
        }
        let value = read_design_tweak(control, values);
        let changed = with_design_tweak(None, control, &value).is_some();
        let group_prefix = match &control.group {
            Some(g) => format!("{g} / "),
            None => String::new(),
        };
        let suffix = if changed { " (changed)" } else { "" };
        lines.push((
            format!("- {group_prefix}{}: {}{suffix}", control.label, describe_design_tweak(control, &value)),
            changed,
        ));
    }
    if options.dark {
        lines.push(("- Dark: on".to_owned(), true));
    }
    let heading = match options.version {
        Some(v) => format!("Tweaks values ({v}):"),
        None => "Tweaks values:".to_owned(),
    };
    let build_note = |kept: &[(String, bool)], left: usize| -> String {
        let mut parts = Vec::with_capacity(kept.len() + 2);
        parts.push(heading.clone());
        for (text, _) in kept {
            parts.push(text.clone());
        }
        if left > 0 {
            parts.push(format!("- …and {left} more"));
        }
        parts.join("\n")
    };
    let full = build_note(&lines, 0);
    let Some(max) = options.max_chars else {
        return full;
    };
    if utf16_len(&full) <= max {
        return full;
    }
    let mut ordered: Vec<(String, bool)> = Vec::with_capacity(lines.len());
    ordered.extend(lines.iter().filter(|(_, c)| *c).cloned());
    ordered.extend(lines.iter().filter(|(_, c)| !*c).cloned());
    let mut kept_len = ordered.len();
    while kept_len > 0 && utf16_len(&build_note(&ordered[..kept_len], ordered.len() - kept_len)) > max {
        kept_len -= 1;
    }
    let note = build_note(&ordered[..kept_len], ordered.len() - kept_len);
    slice_utf16_floor(&note, max).to_owned()
}

/// A frame's values once Make default has written `written` into its file as the page's defaults.
pub fn tweaks_after_bake(
    current: Option<&DesignTweakValues>,
    written: &DesignTweakValues,
) -> Option<DesignTweakValues> {
    let mut next = DesignTweakValues::new();
    if let Some(current) = current {
        for (name, value) in current {
            if written.get(name) != Some(value) {
                next.insert(name.clone(), value.clone());
            }
        }
    }
    (!next.is_empty()).then_some(next)
}

/// Whether the person took back a value while Make default was writing it.
pub fn tweaks_taken_back_during_bake(
    current: Option<&DesignTweakValues>,
    submitted: &DesignTweakValues,
    written: &DesignTweakValues,
) -> bool {
    written.keys().any(|name| submitted.contains_key(name) && !current.is_some_and(|c| c.contains_key(name)))
}

/// A frame's values after a Make default whose taken-back values couldn't be undone in the file.
pub fn tweaks_after_taken_back_bake(
    current: Option<&DesignTweakValues>,
    submitted: &DesignTweakValues,
    written: &DesignTweakValues,
    previous: &DesignTweakValues,
) -> Option<DesignTweakValues> {
    let mut next = tweaks_after_bake(current, written).unwrap_or_default();
    for name in written.keys() {
        if submitted.contains_key(name)
            && !current.is_some_and(|c| c.contains_key(name))
            && let Some(prev) = previous.get(name)
        {
            next.insert(name.clone(), prev.clone());
        }
    }
    (!next.is_empty()).then_some(next)
}

/// A frame's values once that Make default is undone: what it showed then, under any change made since.
pub fn tweaks_after_bake_undo(
    current: Option<&DesignTweakValues>,
    submitted: &DesignTweakValues,
) -> Option<DesignTweakValues> {
    let mut next = submitted.clone();
    if let Some(current) = current {
        for (k, v) in current {
            next.insert(k.clone(), v.clone());
        }
    }
    (!next.is_empty()).then_some(next)
}

// ---- Versions --------------------------------------------------------------

/// A saved set of a frame's values, with the Dark switch, that the person can come back to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesignTweakVersion {
    /// Version identifier.
    pub id: String,
    /// Display name (e.g. `V2`).
    pub name: String,
    /// Saved tweak values, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tweaks: Option<DesignTweakValues>,
    /// Whether dark mode is active in this version.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dark: Option<bool>,
}

/// Reads a frame's stored versions: bounded, with safe values, ids unique; `None` when none are left.
pub fn parse_design_tweak_versions(value: Option<&Value>) -> Option<Vec<DesignTweakVersion>> {
    let arr = value?.as_array()?;
    let mut versions = Vec::new();
    let mut ids = HashSet::new();
    for raw in arr {
        if versions.len() >= DesignTweakVersionLimits::VERSIONS {
            break;
        }
        let Some(entry) = raw.as_object() else {
            continue;
        };
        let Some(id) =
            entry.get("id").and_then(Value::as_str).filter(|s| ID_RE.as_ref().is_some_and(|r| r.is_match(s)))
        else {
            continue;
        };
        let Some(name) = clean_bounded_text(entry.get("name"), DesignTweakVersionLimits::NAME_CHARS) else {
            continue;
        };
        if !ids.insert(id.to_owned()) {
            continue;
        }
        let tweaks = parse_design_tweak_values(entry.get("tweaks"));
        let dark = (entry.get("dark").and_then(Value::as_bool) == Some(true)).then_some(true);
        versions.push(DesignTweakVersion { id: id.to_owned(), name, tweaks, dark });
    }
    (!versions.is_empty()).then_some(versions)
}

fn same_values(a: Option<&DesignTweakValues>, b: Option<&DesignTweakValues>) -> bool {
    let a_len = a.map_or(0, IndexMap::len);
    let b_len = b.map_or(0, IndexMap::len);
    if a_len != b_len {
        return false;
    }
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.iter().all(|(k, v)| b.get(k) == Some(v)),
        _ => a_len == 0 && b_len == 0,
    }
}

/// Whether a frame now shows a version: the same values and the same Dark switch.
pub fn shows_design_tweak_version(
    frame_tweaks: Option<&DesignTweakValues>,
    frame_dark: bool,
    version_tweaks: Option<&DesignTweakValues>,
    version_dark: bool,
) -> bool {
    same_values(frame_tweaks, version_tweaks) && frame_dark == version_dark
}

/// The next free `"V<n>"` name; V1 is always the page as its file says.
pub fn next_design_tweak_version_name(versions: Option<&[DesignTweakVersion]>) -> String {
    let used: HashSet<&str> = versions.unwrap_or(&[]).iter().map(|v| v.name.as_str()).collect();
    let mut n = 2usize;
    loop {
        let candidate = format!("V{n}");
        if !used.contains(candidate.as_str()) {
            return candidate;
        }
        n += 1;
    }
}
