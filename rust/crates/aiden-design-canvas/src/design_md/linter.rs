//! Pure-Rust port of `@google/design.md` 0.4.0 linter and exporters
//! (`node_modules/@google/design.md/dist/linter/index.js` + `lint-worker.ts`).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_json::js_number_to_string;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Map as JsonMap, Value as JsonValue};

use crate::design_md::lint_client::LintFailureStatus;
use crate::design_md::sections::{CANONICAL_SECTION_ORDER, canonical_section};
use crate::design_md::support::cut_chars;
use crate::design_md::yaml::{YamlValue, parse_yaml};

const MAX_TOKEN_NESTING_DEPTH: usize = 20;
const MAX_REFERENCE_DEPTH: usize = 10;
const MAX_COLOR_MIX_DEPTH: usize = 32;
const MAX_DIMENSION_LENGTH: usize = 64;
const MAX_TOKEN_VALUE_LENGTH: usize = 64;
const WCAG_AA_MINIMUM: f64 = 4.5;
const DTCG_SCHEMA_URL: &str = "https://www.designtokens.org/schemas/2025.10/format.json";

const SCHEMA_KEYS: [&str; 10] = [
    "version",
    "name",
    "description",
    "omitted",
    "colors",
    "typography",
    "rounded",
    "spacing",
    "components",
    "sections",
];

const VALID_TYPOGRAPHY_PROPS: [&str; 7] =
    ["fontFamily", "fontSize", "fontWeight", "lineHeight", "letterSpacing", "fontFeature", "fontVariation"];

const VALID_COMPONENT_SUB_TOKENS: [&str; 8] =
    ["backgroundColor", "textColor", "typography", "rounded", "padding", "size", "height", "width"];

const CSS_UNITS: [&str; 38] = [
    "px", "cm", "mm", "in", "pt", "pc", "em", "rem", "ex", "ch", "cap", "ic", "lh", "rlh", "vh", "vw", "vmin", "vmax",
    "dvh", "dvw", "dvmin", "dvmax", "svh", "svw", "svmin", "svmax", "lvh", "lvw", "lvmin", "lvmax", "cqw", "cqh",
    "cqi", "cqb", "cqmin", "cqmax", "%", "ms",
];

const STANDARD_CSS_UNITS: [&str; 37] = [
    "px", "cm", "mm", "in", "pt", "pc", "em", "rem", "ex", "ch", "cap", "ic", "lh", "rlh", "vh", "vw", "vmin", "vmax",
    "dvh", "dvw", "dvmin", "dvmax", "svh", "svw", "svmin", "svmax", "lvh", "lvw", "lvmin", "lvmax", "cqw", "cqh",
    "cqi", "cqb", "cqmin", "cqmax", "%",
];

/// Component caps enforced in the worker and reader (`DESIGN_MD_COMPONENT_LIMITS`).
pub const DESIGN_MD_COMPONENT_LIMIT_COMPONENTS: usize = 40;
/// Maximum properties per component.
pub const DESIGN_MD_COMPONENT_LIMIT_PROPERTIES: usize = 20;
/// Maximum characters per component name/property/value.
pub const DESIGN_MD_COMPONENT_LIMIT_CHARS: usize = 200;

/// Supported `design_system export` formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DesignMdExportFormat {
    /// Tailwind v4 `@theme { ... }` CSS.
    #[serde(rename = "css-tailwind")]
    CssTailwind,
    /// Tailwind v3 JSON config.
    #[serde(rename = "json-tailwind")]
    JsonTailwind,
    /// W3C Design Tokens Community Group JSON.
    #[serde(rename = "dtcg")]
    Dtcg,
    /// `:root { --... }` CSS custom properties.
    #[serde(rename = "css-vars")]
    CssVars,
}

impl DesignMdExportFormat {
    /// Wire format name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CssTailwind => "css-tailwind",
            Self::JsonTailwind => "json-tailwind",
            Self::Dtcg => "dtcg",
            Self::CssVars => "css-vars",
        }
    }

    /// Parse a wire format string.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "css-tailwind" => Some(Self::CssTailwind),
            "json-tailwind" => Some(Self::JsonTailwind),
            "dtcg" => Some(Self::Dtcg),
            "css-vars" => Some(Self::CssVars),
            _ => None,
        }
    }
}

/// Finding severity (`error`, `warning`, `info`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesignMdSeverity {
    /// Hard error.
    Error,
    /// Warning.
    Warning,
    /// Informational diagnostic.
    Info,
}

/// One lint diagnostic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesignMdFinding {
    /// Severity level.
    pub severity: DesignMdSeverity,
    /// Human-readable message.
    pub message: String,
    /// Optional rule identifier.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule: Option<String>,
    /// Optional token/section path.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// Typography level parts as display strings (`DesignMdTypographyParts`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignMdTypographyParts {
    /// Font family.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,
    /// Font size.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_size: Option<String>,
    /// Font weight.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_weight: Option<String>,
    /// Line height.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line_height: Option<String>,
    /// Letter spacing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub letter_spacing: Option<String>,
}

/// Resolved or unresolved symbol value (`DesignMdSymbolValue`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum DesignMdSymbolValue {
    /// Resolved token value.
    Resolved {
        /// `"color"`, `"dimension"`, `"typography"`, or `"value"`.
        kind: String,
        /// Formatted display text.
        text: String,
        /// Optional typography parts (only for `kind == "typography"`).
        #[serde(skip_serializing_if = "Option::is_none")]
        parts: Option<DesignMdTypographyParts>,
    },
    /// Unresolved `{ref}` string.
    Unresolved {
        /// Raw `{...}` reference.
        unresolved: String,
    },
}

/// One component property formatted as text (`DesignMdComponentProperty`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesignMdComponentProperty {
    /// Property name.
    pub name: String,
    /// `"color"`, `"dimension"`, `"typography"`, `"value"`, or `"unresolved"`.
    pub kind: String,
    /// Property value text (or raw `{ref}` when unresolved).
    pub value: String,
}

/// One component entry from `state.components` (`DesignMdComponent`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesignMdComponent {
    /// Component name.
    pub name: String,
    /// Component properties in file order.
    pub properties: Vec<DesignMdComponentProperty>,
}

/// Summary diagnostic counts (`DesignMdSummary`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesignMdSummary {
    /// Number of errors.
    pub errors: usize,
    /// Number of warnings.
    pub warnings: usize,
    /// Number of infos.
    pub infos: usize,
}

/// An intentionally omitted token group (`{ section, reason? }`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesignMdOmitted {
    /// Token group name (e.g. `spacing`, `typography`).
    pub section: String,
    /// Optional reason prose.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Output of linting a `DESIGN.md` document (`DesignMdLintResult`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignMdLintResult {
    /// Error, warning, and info counts.
    pub summary: DesignMdSummary,
    /// Lint findings.
    pub findings: Vec<DesignMdFinding>,
    /// H2 section headings in file order.
    pub sections: Vec<String>,
    /// Omitted token groups.
    pub omitted: Vec<DesignMdOmitted>,
    /// Symbol table entries `[path, value]`.
    pub symbols: Vec<(String, DesignMdSymbolValue)>,
    /// Component definitions, capped.
    pub components: Vec<DesignMdComponent>,
    /// Tailwind v3 config outcome JSON.
    pub tailwind_config: JsonValue,
}

/// Output of exporting a `DESIGN.md` document (`DesignMdExportResult`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesignMdExportResult {
    /// True when emission succeeded.
    pub success: bool,
    /// Emitted text on success.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Error messages on failure.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub errors: Option<Vec<String>>,
}

// ---------------------------------------------------------------------------
// Internal model types matching `@google/design.md` 0.4.0
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
struct ParsedColor {
    hex: String,
    r: u8,
    g: u8,
    b: u8,
    a: Option<f64>,
    luminance: f64,
}

#[derive(Debug, Clone, PartialEq)]
struct ParsedDimension {
    value: f64,
    unit: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
struct ParsedTypography {
    font_family: Option<String>,
    font_weight: Option<f64>,
    font_size: Option<ParsedDimension>,
    line_height: Option<ParsedDimension>,
    letter_spacing: Option<ParsedDimension>,
    font_feature: Option<String>,
    font_variation: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
enum ResolvedVal {
    Color(ParsedColor),
    Dimension(ParsedDimension),
    Typography(ParsedTypography),
    String(String),
    Number(f64),
    Bool(bool),
    Null,
    Other,
}

#[derive(Debug, Clone)]
struct ComponentDef {
    properties: IndexMap<String, ResolvedVal>,
    unresolved_refs: Vec<String>,
}

#[derive(Debug, Clone, Default)]
struct DesignSystemState {
    name: Option<String>,
    description: Option<String>,
    omitted: Option<Vec<DesignMdOmitted>>,
    colors: IndexMap<String, ParsedColor>,
    typography: IndexMap<String, ParsedTypography>,
    rounded: IndexMap<String, ParsedDimension>,
    spacing: IndexMap<String, ParsedDimension>,
    components: IndexMap<String, ComponentDef>,
    symbol_table: IndexMap<String, ResolvedVal>,
    sections: Vec<String>,
    unknown_keys: Vec<String>,
    unknown_key_values: IndexMap<String, YamlValue>,
}

struct LintReport {
    design_system: DesignSystemState,
    findings: Vec<DesignMdFinding>,
    summary: DesignMdSummary,
    tailwind_config: JsonValue,
    sections: Vec<String>,
}

// ---------------------------------------------------------------------------
// Color parser (`src/linter/model/color-parser.ts`)
// ---------------------------------------------------------------------------

fn linearize_channel(c: u8) -> f64 {
    let s = f64::from(c) / 255.0;
    if s <= 0.03928 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
}

fn compute_luminance(r: u8, g: u8, b: u8) -> f64 {
    0.2126 * linearize_channel(r) + 0.7152 * linearize_channel(g) + 0.0722 * linearize_channel(b)
}

fn clamp_u8(v: f64) -> u8 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        v.round().clamp(0.0, 255.0) as u8
    }
}

fn make_color(r: u8, g: u8, b: u8, a: Option<f64>) -> ParsedColor {
    let mut hex = format!("#{r:02x}{g:02x}{b:02x}");
    if let Some(alpha) = a
        && alpha < 1.0
    {
        let hex_a = clamp_u8(alpha * 255.0);
        hex.push_str(&format!("{hex_a:02x}"));
    }
    ParsedColor { hex, r, g, b, a, luminance: compute_luminance(r, g, b) }
}

fn parse_hex_color(s: &str) -> Option<ParsedColor> {
    let hex = s.strip_prefix('#')?;
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let b = hex.as_bytes();
    let hex_byte = |hi: u8, lo: u8| -> Option<u8> {
        let pair = [hi, lo];
        let text = std::str::from_utf8(&pair).ok()?;
        u8::from_str_radix(text, 16).ok()
    };
    match b.len() {
        3 => {
            let r = hex_byte(b[0], b[0])?;
            let g = hex_byte(b[1], b[1])?;
            let bl = hex_byte(b[2], b[2])?;
            Some(make_color(r, g, bl, None))
        }
        4 => {
            let r = hex_byte(b[0], b[0])?;
            let g = hex_byte(b[1], b[1])?;
            let bl = hex_byte(b[2], b[2])?;
            let a = f64::from(hex_byte(b[3], b[3])?) / 255.0;
            Some(make_color(r, g, bl, Some(a)))
        }
        6 => {
            let r = hex_byte(b[0], b[1])?;
            let g = hex_byte(b[2], b[3])?;
            let bl = hex_byte(b[4], b[5])?;
            Some(make_color(r, g, bl, None))
        }
        8 => {
            let r = hex_byte(b[0], b[1])?;
            let g = hex_byte(b[2], b[3])?;
            let bl = hex_byte(b[4], b[5])?;
            let a = f64::from(hex_byte(b[6], b[7])?) / 255.0;
            Some(make_color(r, g, bl, Some(a)))
        }
        _ => None,
    }
}

fn named_css_color(lower: &str) -> Option<(u8, u8, u8, Option<f64>)> {
    match lower {
        "transparent" => Some((0, 0, 0, Some(0.0))),
        "black" => Some((0, 0, 0, None)),
        "white" => Some((255, 255, 255, None)),
        "red" => Some((255, 0, 0, None)),
        "green" => Some((0, 128, 0, None)),
        "blue" => Some((0, 0, 255, None)),
        "yellow" => Some((255, 255, 0, None)),
        "cyan" | "aqua" => Some((0, 255, 255, None)),
        "magenta" | "fuchsia" => Some((255, 0, 255, None)),
        "gray" | "grey" => Some((128, 128, 128, None)),
        "silver" => Some((192, 192, 192, None)),
        "maroon" => Some((128, 0, 0, None)),
        "olive" => Some((128, 128, 0, None)),
        "lime" => Some((0, 255, 0, None)),
        "teal" => Some((0, 128, 128, None)),
        "navy" => Some((0, 0, 128, None)),
        "purple" => Some((128, 0, 128, None)),
        "orange" => Some((255, 165, 0, None)),
        "pink" => Some((255, 192, 203, None)),
        "brown" => Some((165, 42, 42, None)),
        "cornflowerblue" => Some((100, 149, 237, None)),
        "rebeccapurple" => Some((102, 51, 153, None)),
        "coral" => Some((255, 127, 80, None)),
        "crimson" => Some((220, 20, 60, None)),
        "gold" => Some((255, 215, 0, None)),
        "indigo" => Some((75, 0, 130, None)),
        "ivory" => Some((255, 255, 240, None)),
        "lavender" => Some((230, 230, 250, None)),
        "salmon" => Some((250, 128, 114, None)),
        "slategray" | "slategrey" => Some((112, 128, 144, None)),
        "steelblue" => Some((70, 130, 180, None)),
        "tomato" => Some((255, 99, 71, None)),
        "turquoise" => Some((64, 224, 208, None)),
        "violet" => Some((238, 130, 238, None)),
        _ => None,
    }
}

fn parse_hue(s: &str) -> Option<f64> {
    let lower = s.trim().to_ascii_lowercase();
    let val = if let Some(v) = lower.strip_suffix("deg") {
        v.parse::<f64>().ok()?
    } else if let Some(v) = lower.strip_suffix("grad") {
        v.parse::<f64>().ok()? * 360.0 / 400.0
    } else if let Some(v) = lower.strip_suffix("rad") {
        v.parse::<f64>().ok()? * 180.0 / std::f64::consts::PI
    } else if let Some(v) = lower.strip_suffix("turn") {
        v.parse::<f64>().ok()? * 360.0
    } else {
        lower.parse::<f64>().ok()?
    };
    if !val.is_finite() {
        return None;
    }
    let mut rem = val % 360.0;
    if rem < 0.0 {
        rem += 360.0;
    }
    Some(rem)
}

fn parse_percent_or_number(s: &str, ref_max: f64) -> Option<f64> {
    let t = s.trim();
    let v = if let Some(pct) = t.strip_suffix('%') {
        pct.parse::<f64>().ok()? / 100.0 * ref_max
    } else {
        t.parse::<f64>().ok()?
    };
    v.is_finite().then_some(v)
}

fn parse_alpha(s: &str) -> Option<f64> {
    let t = s.trim();
    let v =
        if let Some(pct) = t.strip_suffix('%') { pct.parse::<f64>().ok()? / 100.0 } else { t.parse::<f64>().ok()? };
    v.is_finite().then(|| v.clamp(0.0, 1.0))
}

fn split_func_list(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0usize;
    for ch in s.chars() {
        match ch {
            '(' => {
                depth += 1;
                cur.push(ch);
            }
            ')' => {
                depth = depth.saturating_sub(1);
                cur.push(ch);
            }
            ',' | ' ' | '\t' | '\n' | '\r' if depth == 0 => {
                let trimmed = cur.trim();
                if !trimmed.is_empty() {
                    out.push(trimmed.to_owned());
                    cur.clear();
                }
            }
            _ => cur.push(ch),
        }
    }
    let trimmed = cur.trim();
    if !trimmed.is_empty() {
        out.push(trimmed.to_owned());
    }
    out
}

fn tokenize_func(s: &str) -> Option<(String, Vec<String>)> {
    let trimmed = s.trim();
    let open = trimmed.find('(')?;
    if !trimmed.ends_with(')') {
        return None;
    }
    let name = &trimmed[..open];
    if name.len() < 3 || name.len() > 15 || !name.bytes().all(|b| b.is_ascii_alphabetic() || b == b'-') {
        return None;
    }
    let inner = trimmed[open + 1..trimmed.len() - 1].trim();
    let mut depth = 0usize;
    let mut slash_idx = None;
    for (idx, ch) in inner.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            '/' if depth == 0 => {
                slash_idx = Some(idx);
                break;
            }
            _ => {}
        }
    }
    let (coord_str, alpha_str) = match slash_idx {
        Some(idx) => (inner[..idx].trim(), Some(inner[idx + 1..].trim())),
        None => (inner, None),
    };
    let mut args = split_func_list(coord_str);
    if let Some(a) = alpha_str {
        args.push(a.to_owned());
    }
    Some((name.to_ascii_lowercase(), args))
}

fn hsl_to_rgb(h: f64, s: f64, l: f64) -> (u8, u8, u8) {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r_, g_, b_) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    (clamp_u8((r_ + m) * 255.0), clamp_u8((g_ + m) * 255.0), clamp_u8((b_ + m) * 255.0))
}

fn hwb_to_rgb(h: f64, w: f64, b: f64) -> (u8, u8, u8) {
    if w + b >= 1.0 {
        let val = clamp_u8(w / (w + b) * 255.0);
        return (val, val, val);
    }
    let (pr, pg, pb) = hsl_to_rgb(h, 1.0, 0.5);
    let r = clamp_u8(f64::from(pr) / 255.0 * (1.0 - w - b) * 255.0 + w * 255.0);
    let g = clamp_u8(f64::from(pg) / 255.0 * (1.0 - w - b) * 255.0 + w * 255.0);
    let bv = clamp_u8(f64::from(pb) / 255.0 * (1.0 - w - b) * 255.0 + w * 255.0);
    (r, g, bv)
}

fn gamma_srgb(val: f64) -> f64 {
    if val <= 0.0031308 { 12.92 * val } else { 1.055 * val.powf(1.0 / 2.4) - 0.055 }
}

fn oklab_to_rgb(l: f64, a: f64, b: f64) -> (u8, u8, u8) {
    let l_ = l + 0.3963377774 * a + 0.2158037573 * b;
    let m_ = l - 0.1055613458 * a - 0.0638541728 * b;
    let s_ = l - 0.0894841775 * a - 1.291485548 * b;
    let l3 = l_ * l_ * l_;
    let m3 = m_ * m_ * m_;
    let s3 = s_ * s_ * s_;
    let r_lin = 4.0767416621 * l3 - 3.3077115913 * m3 + 0.2309699292 * s3;
    let g_lin = -1.2684380046 * l3 + 2.6097574011 * m3 - 0.3413193965 * s3;
    let b_lin = -0.0041960863 * l3 - 0.7034186147 * m3 + 1.707614701 * s3;
    (clamp_u8(gamma_srgb(r_lin) * 255.0), clamp_u8(gamma_srgb(g_lin) * 255.0), clamp_u8(gamma_srgb(b_lin) * 255.0))
}

fn oklch_to_rgb(l: f64, c: f64, h: f64) -> (u8, u8, u8) {
    let rad = h * std::f64::consts::PI / 180.0;
    oklab_to_rgb(l, c * rad.cos(), c * rad.sin())
}

fn lab_to_rgb(l: f64, a: f64, b: f64) -> (u8, u8, u8) {
    let fy = (l + 16.0) / 116.0;
    let fx = a / 500.0 + fy;
    let fz = fy - b / 200.0;
    let e = 216.0 / 24389.0;
    let k = 24389.0 / 27.0;
    let fx3 = fx * fx * fx;
    let fz3 = fz * fz * fz;
    let xr = if fx3 > e { fx3 } else { (116.0 * fx - 16.0) / k };
    let yr = if l > k * e { fy * fy * fy } else { l / k };
    let zr = if fz3 > e { fz3 } else { (116.0 * fz - 16.0) / k };
    let x = xr * 0.96422;
    let y = yr;
    let z = zr * 0.82521;
    let x65 = 0.9555726312052288 * x - 0.02303316850884054 * y + 0.06316100215997245 * z;
    let y65 = -0.02828971739420664 * x + 1.0099416310812543 * y + 0.021007716449297165 * z;
    let z65 = 0.012298224741016325 * x - 0.02048298287477757 * y + 1.3299098463422234 * z;
    let r_lin = 3.2404542 * x65 - 1.5371385 * y65 - 0.4985314 * z65;
    let g_lin = -0.969266 * x65 + 1.8760108 * y65 + 0.041556 * z65;
    let b_lin = 0.0556434 * x65 - 0.2040259 * y65 + 1.0572252 * z65;
    (clamp_u8(gamma_srgb(r_lin) * 255.0), clamp_u8(gamma_srgb(g_lin) * 255.0), clamp_u8(gamma_srgb(b_lin) * 255.0))
}

fn split_by_comma(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0usize;
    for ch in s.chars() {
        match ch {
            '(' => {
                depth += 1;
                cur.push(ch);
            }
            ')' => {
                depth = depth.saturating_sub(1);
                cur.push(ch);
            }
            ',' if depth == 0 => {
                out.push(cur.trim().to_owned());
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }
    let trimmed = cur.trim();
    if !trimmed.is_empty() {
        out.push(trimmed.to_owned());
    }
    out
}

fn parse_js_float_prefix(s: &str) -> Option<f64> {
    let t = s.trim_start();
    if t.is_empty() {
        return None;
    }
    let bytes = t.as_bytes();
    let mut i = 0;
    if matches!(bytes[i], b'+' | b'-') {
        i += 1;
    }
    let mut has_digit = false;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        has_digit = true;
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            has_digit = true;
            i += 1;
        }
    }
    if !has_digit {
        return None;
    }
    if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
        let save = i;
        i += 1;
        if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
            i += 1;
        }
        let exp_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == exp_start {
            i = save;
        }
    }
    t[..i].parse::<f64>().ok().filter(|v| v.is_finite())
}

fn parse_color_with_weight(sub_arg: &str) -> Option<(String, Option<f64>)> {
    let parts = split_func_list(sub_arg.trim());
    if parts.is_empty() || parts.len() > 2 {
        return None;
    }
    if parts.len() == 1 {
        return Some((parts[0].clone(), None));
    }
    let p0 = &parts[0];
    let p1 = &parts[1];
    let is_p0_weight = p0.ends_with('%');
    let is_p1_weight = p1.ends_with('%');
    if is_p0_weight && !is_p1_weight {
        let w = parse_js_float_prefix(p0.strip_suffix('%')?)?;
        return Some((p1.clone(), Some(w)));
    }
    if is_p1_weight && !is_p0_weight {
        let w = parse_js_float_prefix(p1.strip_suffix('%')?)?;
        return Some((p0.clone(), Some(w)));
    }
    None
}

fn parse_css_color(raw: &str) -> Option<ParsedColor> {
    parse_css_color_depth(raw, 0)
}

fn parse_css_color_depth(raw: &str, depth: usize) -> Option<ParsedColor> {
    if depth > MAX_COLOR_MIX_DEPTH {
        return None;
    }
    let clean = raw.trim().to_ascii_lowercase();
    if clean.is_empty() {
        return None;
    }
    if clean.starts_with('#') {
        return parse_hex_color(&clean);
    }
    if let Some((r, g, b, a)) = named_css_color(&clean) {
        return Some(make_color(r, g, b, a));
    }
    let (name, args) = tokenize_func(&clean)?;
    match name.as_str() {
        "rgb" | "rgba" => {
            if args.len() != 3 && args.len() != 4 {
                return None;
            }
            let r = clamp_u8(parse_percent_or_number(&args[0], 255.0)?);
            let g = clamp_u8(parse_percent_or_number(&args[1], 255.0)?);
            let b = clamp_u8(parse_percent_or_number(&args[2], 255.0)?);
            let a = match args.get(3) {
                Some(s) => Some(parse_alpha(s)?),
                None => Some(1.0),
            };
            Some(make_color(r, g, b, a))
        }
        "hsl" | "hsla" => {
            if args.len() != 3 && args.len() != 4 {
                return None;
            }
            let h = parse_hue(&args[0])?;
            let s = parse_percent_or_number(&args[1], 1.0)?;
            let l = parse_percent_or_number(&args[2], 1.0)?;
            let a = match args.get(3) {
                Some(v) => Some(parse_alpha(v)?),
                None => Some(1.0),
            };
            let (r, g, b) = hsl_to_rgb(h, s, l);
            Some(make_color(r, g, b, a))
        }
        "hwb" => {
            if args.len() != 3 && args.len() != 4 {
                return None;
            }
            let h = parse_hue(&args[0])?;
            let w = parse_percent_or_number(&args[1], 1.0)?;
            let b = parse_percent_or_number(&args[2], 1.0)?;
            let a = match args.get(3) {
                Some(v) => Some(parse_alpha(v)?),
                None => Some(1.0),
            };
            let (r, g, bv) = hwb_to_rgb(h, w, b);
            Some(make_color(r, g, bv, a))
        }
        "oklch" => {
            if args.len() != 3 && args.len() != 4 {
                return None;
            }
            let l = parse_percent_or_number(&args[0], 1.0)?;
            let c = parse_js_float_prefix(&args[1])?;
            let h = parse_hue(&args[2])?;
            let a = match args.get(3) {
                Some(v) => Some(parse_alpha(v)?),
                None => Some(1.0),
            };
            let (r, g, b) = oklch_to_rgb(l, c, h);
            Some(make_color(r, g, b, a))
        }
        "oklab" => {
            if args.len() != 3 && args.len() != 4 {
                return None;
            }
            let l = parse_percent_or_number(&args[0], 1.0)?;
            let av = parse_js_float_prefix(&args[1])?;
            let bv = parse_js_float_prefix(&args[2])?;
            let a = match args.get(3) {
                Some(v) => Some(parse_alpha(v)?),
                None => Some(1.0),
            };
            let (r, g, b) = oklab_to_rgb(l, av, bv);
            Some(make_color(r, g, b, a))
        }
        "lab" => {
            if args.len() != 3 && args.len() != 4 {
                return None;
            }
            let l = parse_percent_or_number(&args[0], 100.0)?;
            let av = parse_js_float_prefix(&args[1])?;
            let bv = parse_js_float_prefix(&args[2])?;
            let a = match args.get(3) {
                Some(v) => Some(parse_alpha(v)?),
                None => Some(1.0),
            };
            let (r, g, b) = lab_to_rgb(l, av, bv);
            Some(make_color(r, g, b, a))
        }
        "lch" => {
            if args.len() != 3 && args.len() != 4 {
                return None;
            }
            let l = parse_percent_or_number(&args[0], 100.0)?;
            let c = parse_js_float_prefix(&args[1])?;
            let h = parse_hue(&args[2])?;
            let a = match args.get(3) {
                Some(v) => Some(parse_alpha(v)?),
                None => Some(1.0),
            };
            let rad = h * std::f64::consts::PI / 180.0;
            let (r, g, b) = lab_to_rgb(l, c * rad.cos(), c * rad.sin());
            Some(make_color(r, g, b, a))
        }
        "color-mix" => {
            let inner = clean.strip_prefix("color-mix(")?.strip_suffix(')')?;
            let sub_args = split_by_comma(inner);
            if sub_args.len() != 3 {
                return None;
            }
            let space_tokens: Vec<&str> = sub_args[0].split_whitespace().collect();
            if space_tokens.as_slice() != ["in", "srgb"] {
                return None;
            }
            let (color1_str, weight1) = parse_color_with_weight(&sub_args[1])?;
            let (color2_str, weight2) = parse_color_with_weight(&sub_args[2])?;
            let c1 = parse_css_color_depth(&color1_str, depth + 1)?;
            let c2 = parse_css_color_depth(&color2_str, depth + 1)?;
            let (w1, w2) = match (weight1, weight2) {
                (None, None) => (50.0, 50.0),
                (Some(a), None) => (a, 100.0 - a),
                (None, Some(b)) => (100.0 - b, b),
                (Some(a), Some(b)) => {
                    let sum = a + b;
                    if sum == 0.0 {
                        return None;
                    }
                    (a / sum * 100.0, b / sum * 100.0)
                }
            };
            let f1 = w1 / 100.0;
            let f2 = w2 / 100.0;
            let a1 = c1.a.unwrap_or(1.0);
            let a2 = c2.a.unwrap_or(1.0);
            let a_mix = a1 * f1 + a2 * f2;
            let (r, g, b) = if a_mix > 0.0 {
                (
                    clamp_u8((f64::from(c1.r) * a1 * f1 + f64::from(c2.r) * a2 * f2) / a_mix),
                    clamp_u8((f64::from(c1.g) * a1 * f1 + f64::from(c2.g) * a2 * f2) / a_mix),
                    clamp_u8((f64::from(c1.b) * a1 * f1 + f64::from(c2.b) * a2 * f2) / a_mix),
                )
            } else {
                (0, 0, 0)
            };
            Some(make_color(r, g, b, Some(a_mix.clamp(0.0, 1.0))))
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Dimension & reference parsers
// ---------------------------------------------------------------------------

fn parse_dimension_parts(raw: &str) -> Option<ParsedDimension> {
    if raw.is_empty() || raw.len() > MAX_DIMENSION_LENGTH {
        return None;
    }
    let bytes = raw.as_bytes();
    let mut i = 0;
    if bytes.get(i) == Some(&b'-') {
        i += 1;
    }
    let mut seen_digit = false;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        seen_digit = true;
        i += 1;
    }
    if bytes.get(i) == Some(&b'.') {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            seen_digit = true;
            i += 1;
        }
    }
    if !seen_digit || i >= bytes.len() {
        return None;
    }
    let num_str = &raw[..i];
    let unit_str = &raw[i..];
    if !unit_str.bytes().all(|b| b.is_ascii_alphabetic() || b == b'%') {
        return None;
    }
    let value = num_str.parse::<f64>().ok()?;
    if !value.is_finite() {
        return None;
    }
    Some(ParsedDimension { value, unit: unit_str.to_owned() })
}

fn is_parseable_dimension(raw: &str) -> bool {
    parse_dimension_parts(raw).is_some_and(|d| STANDARD_CSS_UNITS.contains(&d.unit.as_str()))
}

fn is_token_reference(raw: &str) -> bool {
    let Some(inner) = raw.strip_prefix('{').and_then(|s| s.strip_suffix('}')) else {
        return false;
    };
    !inner.is_empty() && inner.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn is_unitless_number_string(raw: &str) -> bool {
    if raw.is_empty() {
        return false;
    }
    let mut seen_digit = false;
    let mut seen_dot = false;
    for b in raw.bytes() {
        if b.is_ascii_digit() {
            seen_digit = true;
        } else if b == b'.' && !seen_dot {
            seen_dot = true;
        } else {
            return false;
        }
    }
    seen_digit
}

fn format_dim(dim: &ParsedDimension) -> String {
    format!("{}{}", js_number_to_string(dim.value), dim.unit)
}

// ---------------------------------------------------------------------------
// Markdown parser (`ParserHandler`)
// ---------------------------------------------------------------------------

struct YamlBlock {
    yaml: String,
    label: String,
}

/// Extract text from Markdown heading inline content matching mdast's
/// `children.map((c) => ("value" in c ? c.value : "")).join("").trim()`.
///
/// Keeps plain text, backslash-escaped punctuation, inline code span contents, and raw
/// inline HTML comments/tags; omits `emphasis`/`strong`/`link`/`image` wrapper nodes
/// (which have `.children` instead of `.value` in mdast).
fn extract_mdast_heading_text(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        // Backslash escape of ASCII punctuation
        if b == b'\\' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_punctuation() {
            out.push(bytes[i + 1] as char);
            i += 2;
            continue;
        }
        // Inline code span (`` `...` ``) -> mdast `inlineCode` has `.value`
        if b == b'`' {
            let start = i;
            let mut ticks = 0usize;
            while i < bytes.len() && bytes[i] == b'`' {
                ticks += 1;
                i += 1;
            }
            let content_start = i;
            let mut found_end = None;
            let mut j = i;
            while j < bytes.len() {
                if bytes[j] == b'`' {
                    let close_start = j;
                    let mut close_ticks = 0usize;
                    while j < bytes.len() && bytes[j] == b'`' {
                        close_ticks += 1;
                        j += 1;
                    }
                    if close_ticks == ticks {
                        found_end = Some((close_start, j));
                        break;
                    }
                } else {
                    j += 1;
                }
            }
            if let Some((close_start, after_close)) = found_end {
                let mut inner = &raw[content_start..close_start];
                if inner.len() >= 2
                    && inner.starts_with(' ')
                    && inner.ends_with(' ')
                    && inner.bytes().any(|c| c != b' ')
                {
                    inner = &inner[1..inner.len() - 1];
                }
                out.push_str(inner);
                i = after_close;
            } else {
                out.push_str(&raw[start..content_start]);
            }
            continue;
        }
        // Inline HTML comment `<!-- ... -->` -> mdast `html` has `.value`
        if bytes[i..].starts_with(b"<!--")
            && let Some(rel) = bytes[i + 4..].windows(3).position(|w| w == b"-->")
        {
            let end = i + 4 + rel + 3;
            out.push_str(&raw[i..end]);
            i = end;
            continue;
        }
        // Emphasis / strong: `**...**`, `__...__`, `*...*`, `_..._`
        if b == b'*' || b == b'_' {
            let delim = b;
            let run_start = i;
            let mut run = 0usize;
            while i < bytes.len() && bytes[i] == delim {
                run += 1;
                i += 1;
            }
            // Intraword underscore is not emphasis in CommonMark
            let prev_alnum = run_start > 0 && bytes[run_start - 1].is_ascii_alphanumeric();
            let next_space = i >= bytes.len() || bytes[i].is_ascii_whitespace();
            if !(delim == b'_' && prev_alnum) && !next_space {
                // Find matching closing run of length `run`
                let mut j = i;
                let mut matched_end = None;
                while j < bytes.len() {
                    if bytes[j] == b'\\' && j + 1 < bytes.len() {
                        j += 2;
                        continue;
                    }
                    if bytes[j] == delim {
                        let cstart = j;
                        let mut crun = 0usize;
                        while j < bytes.len() && bytes[j] == delim {
                            crun += 1;
                            j += 1;
                        }
                        let before_space = cstart > i && bytes[cstart - 1].is_ascii_whitespace();
                        let after_alnum = j < bytes.len() && bytes[j].is_ascii_alphanumeric();
                        if crun == run && !before_space && !(delim == b'_' && after_alnum) {
                            matched_end = Some(j);
                            break;
                        }
                    } else {
                        j += 1;
                    }
                }
                if let Some(end) = matched_end {
                    // mdast emphasis/strong node has no `.value`, so omit entirely
                    i = end;
                    continue;
                }
            }
            out.push_str(&raw[run_start..i]);
            continue;
        }
        // Inline link `[text](url)` or image `![alt](url)` -> mdast has no `.value`
        if (b == b'[' || (b == b'!' && bytes.get(i + 1) == Some(&b'[')))
            && let Some(link_end) = match_inline_link_end(bytes, i)
        {
            i = link_end;
            continue;
        }
        // Normal UTF-8 char
        if let Some(ch) = raw[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out.trim().to_owned()
}

fn match_inline_link_end(bytes: &[u8], start: usize) -> Option<usize> {
    let bracket_start = if bytes[start] == b'!' { start + 1 } else { start };
    if bytes.get(bracket_start) != Some(&b'[') {
        return None;
    }
    let mut i = bracket_start + 1;
    let mut depth = 1usize;
    while i < bytes.len() && depth > 0 {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if bytes[i] == b'[' {
            depth += 1;
        } else if bytes[i] == b']' {
            depth -= 1;
        }
        i += 1;
    }
    if depth != 0 || bytes.get(i) != Some(&b'(') {
        return None;
    }
    i += 1;
    let mut pdepth = 1usize;
    while i < bytes.len() && pdepth > 0 {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if bytes[i] == b'(' {
            pdepth += 1;
        } else if bytes[i] == b')' {
            pdepth -= 1;
        }
        i += 1;
    }
    (pdepth == 0).then_some(i)
}

/// Strip leading CommonMark container prefixes (blockquotes `>` and list markers `- `, `* `, `+ `, `1. `).
/// Returns `(stripped_line, container_depth, had_container_prefix)`.
fn strip_container_prefix(raw: &str) -> (&str, usize, bool) {
    let mut s = raw;
    let mut depth = 0usize;
    let mut stripped_any = false;
    loop {
        let trimmed = s.trim_start_matches(' ');
        let spaces = s.len() - trimmed.len();
        if spaces <= 3
            && let Some(after) = trimmed.strip_prefix('>')
        {
            s = after.strip_prefix(' ').unwrap_or(after);
            depth += 1;
            stripped_any = true;
            continue;
        }
        if spaces <= 3 {
            if let Some(first) = trimmed.as_bytes().first().copied()
                && matches!(first, b'-' | b'*' | b'+')
                && trimmed.as_bytes().get(1).is_some_and(|b| matches!(b, b' ' | b'\t'))
            {
                // Avoid misreading thematic break `---` / `***` as list item
                let is_thematic = trimmed.bytes().all(|b| b == first || b == b' ' || b == b'\t')
                    && trimmed.bytes().filter(|&b| b == first).count() >= 3;
                if !is_thematic {
                    s = &trimmed[2..];
                    depth += 1;
                    stripped_any = true;
                    continue;
                }
            }
            let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
            if (1..=9).contains(&digits)
                && matches!(trimmed.as_bytes().get(digits), Some(b'.' | b')'))
                && trimmed.as_bytes().get(digits + 1).is_some_and(|b| matches!(b, b' ' | b'\t'))
            {
                s = &trimmed[digits + 2..];
                depth += 1;
                stripped_any = true;
                continue;
            }
        }
        break;
    }
    (s, depth, stripped_any)
}

fn strip_n_blockquotes(mut s: &str, count: usize) -> &str {
    for _ in 0..count {
        let trimmed = s.trim_start_matches(' ');
        let spaces = s.len() - trimmed.len();
        if spaces <= 3
            && let Some(after) = trimmed.strip_prefix('>')
        {
            s = after.strip_prefix(' ').unwrap_or(after);
        } else {
            break;
        }
    }
    s
}

fn is_thematic_break(trimmed: &str) -> bool {
    let Some(first) = trimmed.bytes().next() else { return false };
    if !matches!(first, b'-' | b'*' | b'_') {
        return false;
    }
    let mut count = 0usize;
    for b in trimmed.bytes() {
        if b == first {
            count += 1;
        } else if b != b' ' && b != b'\t' {
            return false;
        }
    }
    count >= 3
}

fn is_setext_underline(trimmed: &str) -> Option<u8> {
    let trimmed = trimmed.trim_end_matches([' ', '\t']);
    let first = trimmed.bytes().next()?;
    if first != b'-' && first != b'=' {
        return None;
    }
    trimmed.bytes().all(|b| b == first).then_some(first)
}

fn parse_markdown_blocks_and_sections(content: &str) -> (Vec<YamlBlock>, Vec<String>) {
    let cleaned = content.strip_prefix('\u{feff}').unwrap_or(content);
    let lines: Vec<&str> = cleaned.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    let mut blocks = Vec::new();
    let mut sections = Vec::new();
    let mut idx = 0usize;

    // Frontmatter ONLY at start of document, opened and closed by `---` (remark-frontmatter)
    if lines.first().is_some_and(|l| l.trim_end_matches([' ', '\t']) == "---")
        && let Some(rel_end) = lines[1..].iter().position(|l| l.trim_end_matches([' ', '\t']) == "---")
    {
        let end = rel_end + 1;
        blocks.push(YamlBlock { yaml: lines[1..end].join("\n"), label: "frontmatter".to_owned() });
        idx = end + 1;
    }

    // Active fenced code block: (fence_char, fence_len, yaml_block_idx, bq_prefix_depth)
    let mut fence: Option<(char, usize, Option<usize>, usize)> = None;
    let mut yaml_buf: Vec<&str> = Vec::new();
    let mut block_index = 0usize;
    let mut in_html_comment = false;
    let mut paragraph_lines: Vec<(String, usize)> = Vec::new(); // (line_text, container_depth)

    while idx < lines.len() {
        let raw_line = lines[idx];

        if let Some((fch, flen, yaml_block, bq_depth)) = fence {
            let line = if bq_depth > 0 { strip_n_blockquotes(raw_line, bq_depth) } else { raw_line };
            let trimmed_start = line.trim_start_matches(' ');
            let leading_spaces = line.len() - trimmed_start.len();
            if leading_spaces <= 3 {
                let run = trimmed_start.chars().take_while(|&c| c == fch).count();
                let after = &trimmed_start[run * fch.len_utf8()..];
                if run >= flen && after.trim().is_empty() {
                    if let Some(bidx) = yaml_block {
                        blocks.push(YamlBlock { yaml: yaml_buf.join("\n"), label: format!("code block {}", bidx + 1) });
                        yaml_buf.clear();
                    }
                    fence = None;
                    idx += 1;
                    continue;
                }
            }
            if yaml_block.is_some() {
                yaml_buf.push(line);
            }
            idx += 1;
            continue;
        }

        if in_html_comment {
            if raw_line.contains("-->") {
                in_html_comment = false;
            }
            paragraph_lines.clear();
            idx += 1;
            continue;
        }

        let (line, container_depth, _) = strip_container_prefix(raw_line);
        let trimmed_start = line.trim_start_matches(' ');
        let leading_spaces = line.len() - trimmed_start.len();

        // Blank line terminates any pending paragraph
        if trimmed_start.trim().is_empty() {
            paragraph_lines.clear();
            idx += 1;
            continue;
        }

        // Check setext heading underline (`---` = H2, `===` = H1) when a paragraph precedes it
        if leading_spaces <= 3
            && !paragraph_lines.is_empty()
            && paragraph_lines.last().is_some_and(|(_, d)| *d == container_depth)
            && let Some(ul) = is_setext_underline(trimmed_start)
        {
            if ul == b'-' {
                let joined = paragraph_lines.iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>().join("\n");
                let text = extract_mdast_heading_text(&joined);
                if !text.is_empty() {
                    sections.push(text);
                }
            }
            paragraph_lines.clear();
            idx += 1;
            continue;
        }

        // HTML comment block opener (`<!--`)
        if leading_spaces <= 3 && trimmed_start.starts_with("<!--") {
            paragraph_lines.clear();
            if !trimmed_start.contains("-->") {
                in_html_comment = true;
            }
            idx += 1;
            continue;
        }

        // Fenced code block opener
        if leading_spaces <= 3 {
            let first = trimmed_start.chars().next();
            if first == Some('`') || first == Some('~') {
                let fch = first.unwrap_or('`');
                let run = trimmed_start.chars().take_while(|&c| c == fch).count();
                if run >= 3 {
                    let info = trimmed_start[run * fch.len_utf8()..].trim();
                    if !(fch == '`' && info.contains('`')) {
                        let lang = info.split_whitespace().next().unwrap_or("");
                        let is_yaml = lang == "yaml" || lang == "yml";
                        let bidx = if is_yaml {
                            let cur = block_index;
                            block_index += 1;
                            Some(cur)
                        } else {
                            None
                        };
                        yaml_buf.clear();
                        // Count leading `>` prefixes on raw_line for blockquote-wrapped fences
                        let mut bq_count = 0usize;
                        let mut scan = raw_line;
                        loop {
                            let ts = scan.trim_start_matches(' ');
                            if scan.len() - ts.len() <= 3
                                && let Some(after) = ts.strip_prefix('>')
                            {
                                bq_count += 1;
                                scan = after.strip_prefix(' ').unwrap_or(after);
                            } else {
                                break;
                            }
                        }
                        fence = Some((fch, run, bidx, bq_count));
                        paragraph_lines.clear();
                        idx += 1;
                        continue;
                    }
                }
            }
        }

        // ATX heading (`#`..`######`)
        if leading_spaces <= 3 && trimmed_start.starts_with('#') {
            let hashes = trimmed_start.bytes().take_while(|&b| b == b'#').count();
            if (1..=6).contains(&hashes) {
                let rest = &trimmed_start[hashes..];
                if rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t') {
                    paragraph_lines.clear();
                    if hashes == 2 {
                        let mut text = rest.trim();
                        let without_hashes = text.trim_end_matches('#');
                        if without_hashes.len() < text.len()
                            && (without_hashes.is_empty()
                                || without_hashes.ends_with(' ')
                                || without_hashes.ends_with('\t'))
                        {
                            text = without_hashes.trim();
                        }
                        let extracted = extract_mdast_heading_text(text);
                        if !extracted.is_empty() {
                            sections.push(extracted);
                        }
                    }
                    idx += 1;
                    continue;
                }
            }
        }

        // Thematic break (cannot be part of a paragraph)
        if leading_spaces <= 3 && is_thematic_break(trimmed_start) {
            paragraph_lines.clear();
            idx += 1;
            continue;
        }

        // Indented code block (4+ leading spaces with no active paragraph)
        if leading_spaces >= 4 && paragraph_lines.is_empty() {
            idx += 1;
            continue;
        }

        paragraph_lines.push((trimmed_start.trim_end().to_owned(), container_depth));
        idx += 1;
    }

    // Unclosed fenced code block extends to EOF per CommonMark
    if let Some((_, _, Some(bidx), _)) = fence {
        blocks.push(YamlBlock { yaml: yaml_buf.join("\n"), label: format!("code block {}", bidx + 1) });
    }

    (blocks, sections)
}

fn extract_sections_fallback(content: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in content.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if let Some(rest) = line.strip_prefix("## ")
            && !rest.is_empty()
        {
            out.push(rest.to_owned());
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Model builder (`ModelHandler`)
// ---------------------------------------------------------------------------

fn is_js_truthy(val: &YamlValue) -> bool {
    match val {
        YamlValue::Null => false,
        YamlValue::Bool(b) => *b,
        YamlValue::Number(n) => *n != 0.0 && !n.is_nan(),
        YamlValue::String(s) => !s.is_empty(),
        YamlValue::Seq(_) | YamlValue::Map(_) => true,
    }
}

fn yaml_object_entries(val: &YamlValue) -> Result<Vec<(String, YamlValue)>, String> {
    match val {
        YamlValue::Map(m) => Ok(m.iter().map(|(k, v)| (k.clone(), v.clone())).collect()),
        YamlValue::Seq(items) => Ok(items.iter().enumerate().map(|(i, v)| (i.to_string(), v.clone())).collect()),
        YamlValue::String(s) => Ok(s
            .encode_utf16()
            .enumerate()
            .map(|(i, u)| (i.to_string(), YamlValue::String(String::from_utf16_lossy(&[u]))))
            .collect()),
        YamlValue::Number(_) | YamlValue::Bool(_) => Ok(Vec::new()),
        YamlValue::Null => Err("Cannot convert undefined or null to object".to_owned()),
    }
}

fn for_each_leaf_val<F>(
    val: &YamlValue,
    prefix: &str,
    depth: usize,
    findings: &mut Vec<DesignMdFinding>,
    root_path: &str,
    f: &mut F,
) where
    F: FnMut(&str, &YamlValue, &mut Vec<DesignMdFinding>),
{
    if depth > MAX_TOKEN_NESTING_DEPTH {
        if !findings.iter().any(|x| x.path.as_deref() == Some(root_path) && x.message.contains("nesting depth")) {
            findings.push(DesignMdFinding {
                severity: DesignMdSeverity::Error,
                path: Some(root_path.to_owned()),
                rule: None,
                message: format!("Token nesting depth exceeds maximum allowed depth of {MAX_TOKEN_NESTING_DEPTH}."),
            });
        }
        return;
    }
    let Ok(entries) = yaml_object_entries(val) else {
        return;
    };
    for (key, value) in entries {
        let full = if prefix.is_empty() { key } else { format!("{prefix}.{key}") };
        if matches!(value, YamlValue::Map(_)) {
            for_each_leaf_val(&value, &full, depth + 1, findings, root_path, f);
        } else {
            f(&full, &value, findings);
        }
    }
}

struct CollisionGuard {
    category: &'static str,
    seen_keys: HashSet<String>,
    seen_normalized: HashMap<String, String>,
}

impl CollisionGuard {
    fn new(category: &'static str) -> Self {
        Self { category, seen_keys: HashSet::new(), seen_normalized: HashMap::new() }
    }

    fn is_collision(&mut self, name: &str, findings: &mut Vec<DesignMdFinding>) -> bool {
        let normalized = name.replace('.', "-");
        if self.seen_keys.contains(name) {
            findings.push(DesignMdFinding {
                severity: DesignMdSeverity::Error,
                path: Some(format!("{}.{name}", self.category)),
                rule: None,
                message: format!("Duplicate token path '{}.{name}' detected.", self.category),
            });
            return true;
        }
        if self.seen_normalized.contains_key(&normalized) {
            findings.push(DesignMdFinding {
                severity: DesignMdSeverity::Error,
                path: Some(format!("{}.{name}", self.category)),
                rule: None,
                message: format!(
                    "Grouped {} token flattens to '{normalized}', which is already defined.",
                    self.category
                ),
            });
            return true;
        }
        self.seen_keys.insert(name.to_owned());
        self.seen_normalized.insert(normalized, name.to_owned());
        false
    }
}

fn yaml_to_display(val: &YamlValue) -> String {
    match val {
        YamlValue::Null => "null".to_owned(),
        YamlValue::Bool(b) => b.to_string(),
        YamlValue::Number(n) => js_number_to_string(*n),
        YamlValue::String(s) => s.clone(),
        YamlValue::Seq(_) => "[Array]".to_owned(),
        YamlValue::Map(_) => "[Object]".to_owned(),
    }
}

fn yaml_to_resolved_primitive(val: &YamlValue) -> ResolvedVal {
    match val {
        YamlValue::String(s) => ResolvedVal::String(s.clone()),
        YamlValue::Number(n) => ResolvedVal::Number(*n),
        YamlValue::Bool(b) => ResolvedVal::Bool(*b),
        YamlValue::Null => ResolvedVal::Null,
        YamlValue::Seq(_) | YamlValue::Map(_) => ResolvedVal::Other,
    }
}

fn parse_typography_val(
    val: &YamlValue,
    path: &str,
    findings: &mut Vec<DesignMdFinding>,
) -> Result<ParsedTypography, String> {
    if matches!(val, YamlValue::Null) {
        return Err("Cannot read properties of null (reading 'fontFamily')".to_owned());
    }
    let mut result = ParsedTypography::default();
    if let YamlValue::Map(props) = val {
        if let Some(YamlValue::String(ff)) = props.get("fontFamily") {
            if parse_css_color(ff).is_some() {
                findings.push(DesignMdFinding {
                    severity: DesignMdSeverity::Error,
                    path: Some(format!("{path}.fontFamily")),
                    rule: None,
                    message: format!("'{ff}' appears to be a color, not a valid font family."),
                });
            }
            result.font_family = Some(ff.clone());
        }
        if let Some(fw) = props.get("fontWeight") {
            let fw_val = match fw {
                YamlValue::Number(n) => Some(*n),
                YamlValue::String(s) => {
                    let trimmed = s.trim();
                    if trimmed.is_empty() { Some(0.0) } else { trimmed.parse::<f64>().ok().filter(|n| n.is_finite()) }
                }
                _ => None,
            };
            if let Some(v) = fw_val {
                result.font_weight = Some(v);
            } else {
                findings.push(DesignMdFinding {
                    severity: DesignMdSeverity::Error,
                    path: Some(format!("{path}.fontWeight")),
                    rule: None,
                    message: format!("'{}' is not a valid font weight. Expected a number.", yaml_to_display(fw)),
                });
            }
        }
        if let Some(YamlValue::String(s)) = props.get("fontFeature") {
            result.font_feature = Some(s.clone());
        }
        if let Some(YamlValue::String(s)) = props.get("fontVariation") {
            result.font_variation = Some(s.clone());
        }
        for prop in ["fontSize", "lineHeight", "letterSpacing"] {
            if let Some(YamlValue::String(raw)) = props.get(prop) {
                if is_parseable_dimension(raw) {
                    if let Some(parsed) = parse_dimension_parts(raw) {
                        if parsed.unit != "px" && parsed.unit != "rem" && parsed.unit != "em" {
                            findings.push(DesignMdFinding {
                                severity: DesignMdSeverity::Error,
                                path: Some(format!("{path}.{prop}")),
                                rule: None,
                                message: format!(
                                    "'{raw}' has an invalid unit '{}'. Only px, rem, and em are allowed.",
                                    parsed.unit
                                ),
                            });
                        }
                        match prop {
                            "fontSize" => result.font_size = Some(parsed),
                            "lineHeight" => result.line_height = Some(parsed),
                            "letterSpacing" => result.letter_spacing = Some(parsed),
                            _ => {}
                        }
                    }
                } else if prop == "lineHeight" && is_unitless_number_string(raw) {
                    if let Ok(v) = raw.parse::<f64>() {
                        result.line_height = Some(ParsedDimension { value: v, unit: String::new() });
                    }
                } else if !is_token_reference(raw) {
                    findings.push(DesignMdFinding {
                        severity: DesignMdSeverity::Error,
                        path: Some(format!("{path}.{prop}")),
                        rule: None,
                        message: format!("'{raw}' is not a valid dimension."),
                    });
                }
            }
        }
    }
    let entries = yaml_object_entries(val)?;
    for (key, _) in entries {
        if !VALID_TYPOGRAPHY_PROPS.contains(&key.as_str()) {
            findings.push(DesignMdFinding {
                severity: DesignMdSeverity::Warning,
                path: Some(format!("{path}.{key}")),
                rule: None,
                message: format!(
                    "'{key}' is not a recognized typography property. Valid properties: {}.",
                    VALID_TYPOGRAPHY_PROPS.join(", ")
                ),
            });
        }
    }
    Ok(result)
}

fn resolve_reference(
    symbol_table: &IndexMap<String, ResolvedVal>,
    path: &str,
    visited: &mut HashSet<String>,
    depth: usize,
) -> Option<ResolvedVal> {
    if depth > MAX_REFERENCE_DEPTH || visited.contains(path) {
        return None;
    }
    visited.insert(path.to_owned());
    let val = symbol_table.get(path)?;
    if let ResolvedVal::String(s) = val
        && is_token_reference(s)
    {
        let inner = &s[1..s.len() - 1];
        return resolve_reference(symbol_table, inner, visited, depth + 1);
    }
    Some(val.clone())
}

fn build_model(
    merged: &IndexMap<String, YamlValue>,
    sections: Vec<String>,
) -> (DesignSystemState, Vec<DesignMdFinding>) {
    let mut findings = Vec::new();
    let mut state = DesignSystemState {
        name: merged.get("name").and_then(YamlValue::as_str).map(str::to_owned),
        description: merged.get("description").and_then(YamlValue::as_str).map(str::to_owned),
        sections,
        ..DesignSystemState::default()
    };

    if let Some(YamlValue::Seq(items)) = merged.get("omitted") {
        let mut omitted = Vec::new();
        for item in items {
            match item {
                YamlValue::String(s) => omitted.push(DesignMdOmitted { section: s.clone(), reason: None }),
                YamlValue::Map(m) => {
                    if let Some(section) = m.get("section").and_then(YamlValue::as_str) {
                        let reason = m.get("reason").and_then(YamlValue::as_str).map(str::to_owned);
                        omitted.push(DesignMdOmitted { section: section.to_owned(), reason });
                    }
                }
                _ => {}
            }
        }
        state.omitted = Some(omitted);
    }

    if let Some(colors_val) = merged.get("colors")
        && is_js_truthy(colors_val)
    {
        let mut guard = CollisionGuard::new("colors");
        for_each_leaf_val(colors_val, "", 0, &mut findings, "colors", &mut |name, raw, f| {
            if guard.is_collision(name, f) {
                return;
            }
            if let YamlValue::String(s) = raw {
                if is_token_reference(s) {
                    state.symbol_table.insert(format!("colors.{name}"), ResolvedVal::String(s.clone()));
                    return;
                }
                if let Some(parsed) = parse_css_color(s) {
                    state.colors.insert(name.to_owned(), parsed.clone());
                    state.symbol_table.insert(format!("colors.{name}"), ResolvedVal::Color(parsed));
                    return;
                }
            }
            f.push(DesignMdFinding {
                severity: DesignMdSeverity::Error,
                path: Some(format!("colors.{name}")),
                rule: None,
                message: format!(
                    "'{}' is not a valid color. Expected a CSS color value (e.g., #ffffff, rgb(0 0 0), oklch(0.5 0.2 240)).",
                    yaml_to_display(raw)
                ),
            });
            state.symbol_table.insert(format!("colors.{name}"), yaml_to_resolved_primitive(raw));
        });
    }

    if let Some(typo_val) = merged.get("typography")
        && is_js_truthy(typo_val)
    {
        match yaml_object_entries(typo_val) {
            Ok(entries) => {
                for (name, val) in entries {
                    match parse_typography_val(&val, &format!("typography.{name}"), &mut findings) {
                        Ok(resolved) => {
                            state.typography.insert(name.clone(), resolved.clone());
                            state.symbol_table.insert(format!("typography.{name}"), ResolvedVal::Typography(resolved));
                        }
                        Err(err) => {
                            return (
                                DesignSystemState::default(),
                                vec![DesignMdFinding {
                                    severity: DesignMdSeverity::Error,
                                    path: None,
                                    rule: None,
                                    message: format!("Unexpected error during model building: {err}"),
                                }],
                            );
                        }
                    }
                }
            }
            Err(err) => {
                return (
                    DesignSystemState::default(),
                    vec![DesignMdFinding {
                        severity: DesignMdSeverity::Error,
                        path: None,
                        rule: None,
                        message: format!("Unexpected error during model building: {err}"),
                    }],
                );
            }
        }
    }

    if let Some(rounded_val) = merged.get("rounded")
        && is_js_truthy(rounded_val)
    {
        let mut guard = CollisionGuard::new("rounded");
        for_each_leaf_val(rounded_val, "", 0, &mut findings, "rounded", &mut |name, raw, f| {
            if guard.is_collision(name, f) {
                return;
            }
            if let YamlValue::String(s) = raw {
                if is_parseable_dimension(s) {
                    if let Some(resolved) = parse_dimension_parts(s) {
                        if resolved.unit != "px" && resolved.unit != "rem" && resolved.unit != "em" {
                            f.push(DesignMdFinding {
                                severity: DesignMdSeverity::Error,
                                path: Some(format!("rounded.{name}")),
                                rule: None,
                                message: format!(
                                    "'{s}' has an invalid unit '{}'. Only px, rem, and em are allowed.",
                                    resolved.unit
                                ),
                            });
                        }
                        state.rounded.insert(name.to_owned(), resolved.clone());
                        state.symbol_table.insert(format!("rounded.{name}"), ResolvedVal::Dimension(resolved));
                    }
                } else if !is_token_reference(s) {
                    f.push(DesignMdFinding {
                        severity: DesignMdSeverity::Error,
                        path: Some(format!("rounded.{name}")),
                        rule: None,
                        message: format!("'{s}' is not a valid dimension."),
                    });
                    state.symbol_table.insert(format!("rounded.{name}"), ResolvedVal::String(s.clone()));
                } else {
                    state.symbol_table.insert(format!("rounded.{name}"), ResolvedVal::String(s.clone()));
                }
            }
        });
    }

    if let Some(spacing_val) = merged.get("spacing")
        && is_js_truthy(spacing_val)
    {
        let mut guard = CollisionGuard::new("spacing");
        for_each_leaf_val(spacing_val, "", 0, &mut findings, "spacing", &mut |name, raw, f| {
            if guard.is_collision(name, f) {
                return;
            }
            if let YamlValue::String(s) = raw
                && is_parseable_dimension(s)
                && let Some(resolved) = parse_dimension_parts(s)
            {
                state.spacing.insert(name.to_owned(), resolved.clone());
                state.symbol_table.insert(format!("spacing.{name}"), ResolvedVal::Dimension(resolved));
                return;
            }
            state.symbol_table.insert(format!("spacing.{name}"), yaml_to_resolved_primitive(raw));
        });
    }

    // Resolve symbol table references in-place (preserving insertion order).
    let keys: Vec<String> = state.symbol_table.keys().cloned().collect();
    for key in keys {
        let ref_inner = match state.symbol_table.get(&key) {
            Some(ResolvedVal::String(s)) if is_token_reference(s) => s[1..s.len() - 1].to_owned(),
            _ => continue,
        };
        let mut visited = HashSet::new();
        let Some(resolved) = resolve_reference(&state.symbol_table, &ref_inner, &mut visited, 0) else {
            continue;
        };
        if let Some(name) = key.strip_prefix("colors.") {
            if let ResolvedVal::Color(ref c) = resolved {
                state.colors.insert(name.to_owned(), c.clone());
                state.symbol_table.insert(key, resolved);
            }
        } else if let Some(name) = key.strip_prefix("rounded.") {
            if let ResolvedVal::Dimension(ref d) = resolved {
                state.rounded.insert(name.to_owned(), d.clone());
                state.symbol_table.insert(key, resolved);
            }
        } else if let Some(name) = key.strip_prefix("spacing.")
            && let ResolvedVal::Dimension(ref d) = resolved
        {
            state.spacing.insert(name.to_owned(), d.clone());
            state.symbol_table.insert(key, resolved);
        }
    }

    if let Some(comp_val) = merged.get("components")
        && is_js_truthy(comp_val)
    {
        let comp_entries = match yaml_object_entries(comp_val) {
            Ok(e) => e,
            Err(err) => {
                return (
                    DesignSystemState::default(),
                    vec![DesignMdFinding {
                        severity: DesignMdSeverity::Error,
                        path: None,
                        rule: None,
                        message: format!("Unexpected error during model building: {err}"),
                    }],
                );
            }
        };
        for (comp_name, val) in comp_entries {
            let prop_entries = match yaml_object_entries(&val) {
                Ok(e) => e,
                Err(err) => {
                    return (
                        DesignSystemState::default(),
                        vec![DesignMdFinding {
                            severity: DesignMdSeverity::Error,
                            path: None,
                            rule: None,
                            message: format!("Unexpected error during model building: {err}"),
                        }],
                    );
                }
            };
            let mut properties = IndexMap::new();
            let mut unresolved_refs = Vec::new();
            for (prop_name, raw) in prop_entries {
                let resolved = match &raw {
                    YamlValue::Number(n) => ResolvedVal::Number(*n),
                    YamlValue::Bool(b) => ResolvedVal::Bool(*b),
                    YamlValue::Null => ResolvedVal::Null,
                    YamlValue::String(s) => {
                        if is_token_reference(s) {
                            let ref_path = &s[1..s.len() - 1];
                            let mut visited = HashSet::new();
                            if let Some(r) = resolve_reference(&state.symbol_table, ref_path, &mut visited, 0) {
                                r
                            } else {
                                unresolved_refs.push(s.clone());
                                ResolvedVal::String(s.clone())
                            }
                        } else if let Some(c) = parse_css_color(s) {
                            ResolvedVal::Color(c)
                        } else if is_parseable_dimension(s) {
                            match parse_dimension_parts(s) {
                                Some(d) => ResolvedVal::Dimension(d),
                                None => ResolvedVal::String(s.clone()),
                            }
                        } else {
                            ResolvedVal::String(s.clone())
                        }
                    }
                    YamlValue::Seq(_) | YamlValue::Map(_) => ResolvedVal::Other,
                };
                properties.insert(prop_name, resolved);
            }
            state.components.insert(comp_name, ComponentDef { properties, unresolved_refs });
        }
    }

    for (key, val) in merged {
        if !SCHEMA_KEYS.contains(&key.as_str()) {
            state.unknown_keys.push(key.clone());
            state.unknown_key_values.insert(key.clone(), val.clone());
        }
    }

    (state, findings)
}

// ---------------------------------------------------------------------------
// 11 default linter rules (`src/linter/linter/rules/*`)
// ---------------------------------------------------------------------------

fn contrast_ratio(a: &ParsedColor, b: &ParsedColor) -> f64 {
    let l1 = a.luminance.max(b.luminance);
    let l2 = a.luminance.min(b.luminance);
    (l1 + 0.05) / (l2 + 0.05)
}

fn color_family(name: &str) -> String {
    let mut n = name.to_owned();
    if let Some(rest) = n.strip_prefix("on-") {
        n = rest.to_owned();
    }
    if let Some(rest) = n.strip_prefix("inverse-") {
        n = rest.to_owned();
    }
    if let Some(rest) = n.strip_prefix("on-") {
        n = rest.to_owned();
    }
    if let Some(idx) = n.find("-container") {
        n.truncate(idx);
    }
    if let Some(idx) = n.find("-fixed") {
        n.truncate(idx);
    }
    for suffix in ["-dim", "-bright", "-tint", "-variant"] {
        if let Some(rest) = n.strip_suffix(suffix) {
            n = rest.to_owned();
            break;
        }
    }
    n
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let m = a.len();
    let n = b.len();
    let mut prev: Vec<usize> = (0..=n).collect();
    let mut curr = vec![0usize; n + 1];
    for i in 1..=m {
        curr[0] = i;
        for j in 1..=n {
            curr[j] = if a[i - 1] == b[j - 1] { prev[j - 1] } else { 1 + prev[j].min(curr[j - 1]).min(prev[j - 1]) };
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[n]
}

fn is_hex_str(val: &str) -> bool {
    let Some(hex) = val.strip_prefix('#') else { return false };
    matches!(hex.len(), 3 | 4 | 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_css_dim_str(val: &str) -> bool {
    parse_dimension_parts(val).is_some_and(|d| {
        CSS_UNITS.contains(&d.unit.as_str()) || d.unit.bytes().all(|b| b.is_ascii_alphabetic() || b == b'%')
    })
}

fn has_token_like_content(map: &IndexMap<String, YamlValue>) -> bool {
    for (key, val) in map {
        if matches!(key.as_str(), "fontFamily" | "fontSize" | "fontWeight" | "lineHeight" | "letterSpacing") {
            return true;
        }
        match val {
            YamlValue::String(s) if s.len() <= MAX_TOKEN_VALUE_LENGTH => {
                if is_hex_str(s) || is_css_dim_str(s) {
                    return true;
                }
            }
            YamlValue::Map(nested) if has_token_like_content(nested) => {
                return true;
            }
            _ => {}
        }
    }
    false
}

fn run_rules(state: &DesignSystemState) -> Vec<DesignMdFinding> {
    let mut out = Vec::new();

    // 1. broken-ref
    for (comp_name, comp) in &state.components {
        for r in &comp.unresolved_refs {
            out.push(DesignMdFinding {
                severity: DesignMdSeverity::Error,
                path: Some(format!("components.{comp_name}")),
                rule: Some("broken-ref".to_owned()),
                message: format!("Reference {r} does not resolve to any defined token."),
            });
        }
        for prop_name in comp.properties.keys() {
            if !VALID_COMPONENT_SUB_TOKENS.contains(&prop_name.as_str()) {
                out.push(DesignMdFinding {
                    severity: DesignMdSeverity::Warning,
                    path: Some(format!("components.{comp_name}.{prop_name}")),
                    rule: Some("broken-ref".to_owned()),
                    message: format!(
                        "'{prop_name}' is not a recognized component sub-token. Valid sub-tokens: {}.",
                        VALID_COMPONENT_SUB_TOKENS.join(", ")
                    ),
                });
            }
        }
    }

    // 2. missing-primary
    if !state.colors.is_empty() && !state.colors.contains_key("primary") {
        out.push(DesignMdFinding {
            severity: DesignMdSeverity::Warning,
            path: Some("colors".to_owned()),
            rule: Some("missing-primary".to_owned()),
            message: "No 'primary' color defined. The agent will auto-generate key colors, reducing your control over the palette.".to_owned(),
        });
    }

    // 3. contrast-ratio
    for (comp_name, comp) in &state.components {
        let (Some(ResolvedVal::Color(bg)), Some(ResolvedVal::Color(fg))) =
            (comp.properties.get("backgroundColor"), comp.properties.get("textColor"))
        else {
            continue;
        };
        let ratio = contrast_ratio(bg, fg);
        if ratio < WCAG_AA_MINIMUM {
            out.push(DesignMdFinding {
                severity: DesignMdSeverity::Warning,
                path: Some(format!("components.{comp_name}")),
                rule: Some("contrast-ratio".to_owned()),
                message: format!(
                    "textColor ({}) on backgroundColor ({}) has contrast ratio {:.2}:1, below WCAG AA minimum of {}:1.",
                    fg.hex, bg.hex, ratio, WCAG_AA_MINIMUM
                ),
            });
        }
    }

    // 4. orphaned-tokens
    if !state.components.is_empty() {
        let mut referenced_paths: HashSet<String> = HashSet::new();
        for comp in state.components.values() {
            for val in comp.properties.values() {
                if matches!(val, ResolvedVal::Color(_) | ResolvedVal::Dimension(_) | ResolvedVal::Typography(_)) {
                    for (sym_key, sym_val) in &state.symbol_table {
                        if sym_val == val {
                            referenced_paths.insert(sym_key.clone());
                        }
                    }
                }
            }
        }
        let referenced_families: HashSet<String> =
            referenced_paths.iter().filter_map(|p| p.strip_prefix("colors.")).map(color_family).collect();
        const MD3_STANDARD: [&str; 7] =
            ["primary", "secondary", "tertiary", "error", "surface", "background", "outline"];
        for name in state.colors.keys() {
            let path = format!("colors.{name}");
            if referenced_paths.contains(&path) {
                continue;
            }
            let family = color_family(name);
            if referenced_families.contains(&family) || MD3_STANDARD.contains(&family.as_str()) {
                continue;
            }
            out.push(DesignMdFinding {
                severity: DesignMdSeverity::Warning,
                path: Some(path),
                rule: Some("orphaned-tokens".to_owned()),
                message: format!("'{name}' is defined but never referenced by any component."),
            });
        }
    }

    // 5. token-summary
    let mut parts = Vec::new();
    if !state.colors.is_empty() {
        parts.push(format!("{} color{}", state.colors.len(), if state.colors.len() == 1 { "" } else { "s" }));
    }
    if !state.typography.is_empty() {
        parts.push(format!(
            "{} typography scale{}",
            state.typography.len(),
            if state.typography.len() == 1 { "" } else { "s" }
        ));
    }
    if !state.rounded.is_empty() {
        parts.push(format!(
            "{} rounding level{}",
            state.rounded.len(),
            if state.rounded.len() == 1 { "" } else { "s" }
        ));
    }
    if !state.spacing.is_empty() {
        parts.push(format!("{} spacing token{}", state.spacing.len(), if state.spacing.len() == 1 { "" } else { "s" }));
    }
    if !state.components.is_empty() {
        parts.push(format!(
            "{} component{}",
            state.components.len(),
            if state.components.len() == 1 { "" } else { "s" }
        ));
    }
    if !parts.is_empty() {
        out.push(DesignMdFinding {
            severity: DesignMdSeverity::Info,
            path: None,
            rule: Some("token-summary".to_owned()),
            message: format!("Design system defines {}.", parts.join(", ")),
        });
    }

    let omitted_set: HashSet<String> =
        state.omitted.as_deref().unwrap_or(&[]).iter().map(|o| o.section.to_ascii_lowercase()).collect();

    // 6. missing-sections
    for (is_empty, name, fallback) in [
        (state.spacing.is_empty(), "spacing", "Layout spacing will fall back to agent defaults."),
        (state.rounded.is_empty(), "rounded", "Corner rounding will fall back to agent defaults."),
    ] {
        if !omitted_set.contains(name) && is_empty && !state.colors.is_empty() {
            out.push(DesignMdFinding {
                severity: DesignMdSeverity::Info,
                path: Some(name.to_owned()),
                rule: Some("missing-sections".to_owned()),
                message: format!("No '{name}' section defined. {fallback}"),
            });
        }
    }

    // 7. missing-typography
    if !omitted_set.contains("typography") && state.typography.is_empty() && !state.colors.is_empty() {
        out.push(DesignMdFinding {
            severity: DesignMdSeverity::Warning,
            path: Some("typography".to_owned()),
            rule: Some("missing-typography".to_owned()),
            message: "No typography tokens defined. Agents will use default font choices, reducing your control over the design system's typographic identity.".to_owned(),
        });
    }

    // 8. section-order
    let known_sections: Vec<&str> =
        state.sections.iter().map(|s| canonical_section(s)).filter(|s| CANONICAL_SECTION_ORDER.contains(s)).collect();
    for pair in known_sections.windows(2) {
        let current = pair[0];
        let next = pair[1];
        let current_idx = CANONICAL_SECTION_ORDER.iter().position(|&s| s == current);
        let next_idx = CANONICAL_SECTION_ORDER.iter().position(|&s| s == next);
        if let (Some(ci), Some(ni)) = (current_idx, next_idx)
            && ci > ni
        {
            out.push(DesignMdFinding {
                severity: DesignMdSeverity::Warning,
                path: None,
                rule: Some("section-order".to_owned()),
                message: format!(
                    "Section '{current}' appears before '{next}', which is out of order. Expected order: {}",
                    CANONICAL_SECTION_ORDER.join(", ")
                ),
            });
            break;
        }
    }

    // 9. unknown-key
    for key in &state.unknown_keys {
        if SCHEMA_KEYS.contains(&key.as_str()) {
            continue;
        }
        let key_lower = key.to_ascii_lowercase();
        let mut best: Option<(&str, usize)> = None;
        for &known in &SCHEMA_KEYS {
            if key.len().abs_diff(known.len()) > 2 {
                continue;
            }
            let dist = levenshtein(&key_lower, &known.to_ascii_lowercase());
            if best.is_none_or(|(_, d)| dist < d) {
                best = Some((known, dist));
            }
        }
        if let Some((known, dist)) = best
            && dist <= 2
        {
            out.push(DesignMdFinding {
                severity: DesignMdSeverity::Warning,
                path: Some(key.clone()),
                rule: Some("unknown-key".to_owned()),
                message: format!("Unknown key \"{key}\" — did you mean \"{known}\"?"),
            });
        }
    }

    // 10. token-like-ignored
    for key in &state.unknown_keys {
        if let Some(YamlValue::Map(map)) = state.unknown_key_values.get(key)
            && has_token_like_content(map)
        {
            out.push(DesignMdFinding {
                severity: DesignMdSeverity::Warning,
                path: Some(key.clone()),
                rule: Some("token-like-ignored".to_owned()),
                message: format!(
                    "\"{key}\" looks like a design-token map but is not a recognized schema key (colors, typography, spacing, rounded, components). It will be silently ignored by export commands. Rename it to a supported key or move its values under a recognized section."
                ),
            });
        }
    }

    // 11. omitted-rules
    if let Some(ref omitted) = state.omitted {
        for item in omitted {
            let sec = item.section.to_ascii_lowercase();
            let valid = matches!(sec.as_str(), "colors" | "typography" | "spacing" | "rounded" | "components");
            if !valid {
                out.push(DesignMdFinding {
                    severity: DesignMdSeverity::Warning,
                    path: Some("omitted".to_owned()),
                    rule: Some("unknown-omission".to_owned()),
                    message: format!("unknown section name '{}' in omitted key", item.section),
                });
                continue;
            }
            let is_present = match sec.as_str() {
                "colors" => !state.colors.is_empty(),
                "typography" => !state.typography.is_empty(),
                "spacing" => !state.spacing.is_empty(),
                "rounded" => !state.rounded.is_empty(),
                "components" => !state.components.is_empty(),
                _ => false,
            };
            if is_present {
                out.push(DesignMdFinding {
                    severity: DesignMdSeverity::Warning,
                    path: Some("omitted".to_owned()),
                    rule: Some("redundant-omission".to_owned()),
                    message: format!(
                        "{sec} listed in omitted but {sec} tokens are defined — omitted declaration has no effect"
                    ),
                });
            } else {
                out.push(DesignMdFinding {
                    severity: DesignMdSeverity::Info,
                    path: Some(format!("omitted.{sec}")),
                    rule: Some("declared-omission".to_owned()),
                    message: format!("{sec} intentionally omitted — no {sec} tokens will be validated"),
                });
            }
        }
    }

    out
}

// ---------------------------------------------------------------------------
// Emitters (`TailwindEmitterHandler`, `TailwindV4EmitterHandler`, `CssVarsEmitterHandler`, `DtcgEmitterHandler`)
// ---------------------------------------------------------------------------

fn emit_tailwind_v3_json(state: &DesignSystemState) -> JsonValue {
    let mut colors = JsonMap::new();
    for (name, c) in &state.colors {
        colors.insert(name.clone(), JsonValue::String(c.hex.clone()));
    }
    let mut font_family = JsonMap::new();
    let mut font_size = JsonMap::new();
    for (name, typo) in &state.typography {
        if let Some(ref ff) = typo.font_family {
            font_family.insert(name.clone(), JsonValue::Array(vec![JsonValue::String(ff.clone())]));
        }
        if let Some(ref fs) = typo.font_size {
            let mut meta = JsonMap::new();
            if let Some(ref lh) = typo.line_height {
                meta.insert("lineHeight".to_owned(), JsonValue::String(format_dim(lh)));
            }
            if let Some(ref ls) = typo.letter_spacing {
                meta.insert("letterSpacing".to_owned(), JsonValue::String(format_dim(ls)));
            }
            if let Some(fw) = typo.font_weight {
                meta.insert("fontWeight".to_owned(), JsonValue::String(js_number_to_string(fw)));
            }
            font_size.insert(
                name.clone(),
                JsonValue::Array(vec![JsonValue::String(format_dim(fs)), JsonValue::Object(meta)]),
            );
        }
    }
    let mut border_radius = JsonMap::new();
    for (name, dim) in &state.rounded {
        border_radius.insert(name.clone(), JsonValue::String(format_dim(dim)));
    }
    let mut spacing = JsonMap::new();
    for (name, dim) in &state.spacing {
        spacing.insert(name.clone(), JsonValue::String(format_dim(dim)));
    }
    let mut extend = JsonMap::new();
    extend.insert("colors".to_owned(), JsonValue::Object(colors));
    extend.insert("fontFamily".to_owned(), JsonValue::Object(font_family));
    extend.insert("fontSize".to_owned(), JsonValue::Object(font_size));
    extend.insert("borderRadius".to_owned(), JsonValue::Object(border_radius));
    extend.insert("spacing".to_owned(), JsonValue::Object(spacing));
    let mut theme = JsonMap::new();
    theme.insert("extend".to_owned(), JsonValue::Object(extend));
    let mut data = JsonMap::new();
    data.insert("theme".to_owned(), JsonValue::Object(theme));

    let mut wrapper = JsonMap::new();
    wrapper.insert("success".to_owned(), JsonValue::Bool(true));
    wrapper.insert("data".to_owned(), JsonValue::Object(data));
    JsonValue::Object(wrapper)
}

fn is_valid_tailwind_v4_token_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else { return false };
    first.is_ascii_alphanumeric() && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn css_string_literal(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' | '\r' | '\u{000c}' => {
                out.push_str(&format!("\\{:x} ", ch as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn emit_tailwind_v4(state: &DesignSystemState) -> DesignMdExportResult {
    for name in
        state.colors.keys().chain(state.typography.keys()).chain(state.rounded.keys()).chain(state.spacing.keys())
    {
        if !is_valid_tailwind_v4_token_name(name) {
            return DesignMdExportResult {
                success: false,
                text: None,
                errors: Some(vec![format!(
                    "INVALID_TOKEN_NAME: Token name \"{name}\" is not a valid CSS identifier for Tailwind v4 export (must match /^[a-zA-Z0-9][a-zA-Z0-9-]*$/)."
                )]),
            };
        }
    }
    let mut lines = Vec::new();
    for (name, c) in &state.colors {
        lines.push(format!("  --color-{name}: {};", c.hex));
    }
    for (name, typo) in &state.typography {
        if let Some(ref ff) = typo.font_family {
            lines.push(format!("  --font-{name}: {};", css_string_literal(ff)));
        }
    }
    for (name, typo) in &state.typography {
        if let Some(ref fs) = typo.font_size {
            lines.push(format!("  --text-{name}: {};", format_dim(fs)));
        }
    }
    for (name, typo) in &state.typography {
        if let Some(ref lh) = typo.line_height {
            lines.push(format!("  --leading-{name}: {};", format_dim(lh)));
        }
    }
    for (name, typo) in &state.typography {
        if let Some(ref ls) = typo.letter_spacing {
            lines.push(format!("  --tracking-{name}: {};", format_dim(ls)));
        }
    }
    for (name, typo) in &state.typography {
        if let Some(fw) = typo.font_weight {
            lines.push(format!("  --font-weight-{name}: {};", js_number_to_string(fw)));
        }
    }
    for (name, dim) in &state.rounded {
        lines.push(format!("  --radius-{name}: {};", format_dim(dim)));
    }
    for (name, dim) in &state.spacing {
        lines.push(format!("  --spacing-{name}: {};", format_dim(dim)));
    }
    let text =
        if lines.is_empty() { "@theme {\n}\n".to_owned() } else { format!("@theme {{\n{}\n}}\n", lines.join("\n")) };
    DesignMdExportResult { success: true, text: Some(text), errors: None }
}

fn emit_css_vars(state: &DesignSystemState) -> DesignMdExportResult {
    let mut lines = Vec::new();
    for (name, c) in &state.colors {
        lines.push(format!("  --color-{}: {};", name.replace('.', "-"), c.hex.to_ascii_lowercase()));
    }
    for (name, dim) in &state.spacing {
        lines.push(format!("  --spacing-{}: {};", name.replace('.', "-"), format_dim(dim)));
    }
    for (name, dim) in &state.rounded {
        lines.push(format!("  --rounded-{}: {};", name.replace('.', "-"), format_dim(dim)));
    }
    let text =
        if lines.is_empty() { ":root {\n}\n".to_owned() } else { format!(":root {{\n{}\n}}\n", lines.join("\n")) };
    DesignMdExportResult { success: true, text: Some(text), errors: None }
}

fn round_thousandth(n: f64) -> f64 {
    (n * 1000.0).round() / 1000.0
}

fn json_number(n: f64) -> JsonValue {
    if !n.is_finite() {
        return JsonValue::Null;
    }
    if n == 0.0 {
        return JsonValue::from(0i64);
    }
    if n.fract() == 0.0 && n >= i64::MIN as f64 && n <= i64::MAX as f64 {
        #[allow(clippy::cast_possible_truncation)]
        return JsonValue::from(n as i64);
    }
    JsonValue::from(n)
}

fn json_dim(dim: &ParsedDimension) -> JsonValue {
    let mut obj = JsonMap::new();
    obj.insert("value".to_owned(), json_number(dim.value));
    obj.insert("unit".to_owned(), JsonValue::String(dim.unit.clone()));
    JsonValue::Object(obj)
}

fn emit_dtcg(state: &DesignSystemState) -> DesignMdExportResult {
    let mut file = JsonMap::new();
    file.insert("$schema".to_owned(), JsonValue::String(DTCG_SCHEMA_URL.to_owned()));
    if let Some(desc) = state.description.as_ref().or(state.name.as_ref()) {
        file.insert("$description".to_owned(), JsonValue::String(desc.clone()));
    }
    if !state.colors.is_empty() {
        let mut group = JsonMap::new();
        group.insert("$type".to_owned(), JsonValue::String("color".to_owned()));
        for (name, c) in &state.colors {
            let mut val = JsonMap::new();
            val.insert("colorSpace".to_owned(), JsonValue::String("srgb".to_owned()));
            val.insert(
                "components".to_owned(),
                JsonValue::Array(vec![
                    json_number(round_thousandth(f64::from(c.r) / 255.0)),
                    json_number(round_thousandth(f64::from(c.g) / 255.0)),
                    json_number(round_thousandth(f64::from(c.b) / 255.0)),
                ]),
            );
            val.insert("hex".to_owned(), JsonValue::String(c.hex.to_ascii_lowercase()));
            let mut entry = JsonMap::new();
            entry.insert("$value".to_owned(), JsonValue::Object(val));
            group.insert(name.clone(), JsonValue::Object(entry));
        }
        file.insert("color".to_owned(), JsonValue::Object(group));
    }
    for (group_name, dims) in [("spacing", &state.spacing), ("rounded", &state.rounded)] {
        if !dims.is_empty() {
            let mut group = JsonMap::new();
            group.insert("$type".to_owned(), JsonValue::String("dimension".to_owned()));
            for (name, dim) in dims {
                let mut entry = JsonMap::new();
                entry.insert("$value".to_owned(), json_dim(dim));
                group.insert(name.clone(), JsonValue::Object(entry));
            }
            file.insert(group_name.to_owned(), JsonValue::Object(group));
        }
    }
    if !state.typography.is_empty() {
        let mut group = JsonMap::new();
        for (name, typo) in &state.typography {
            let mut val = JsonMap::new();
            if let Some(ref ff) = typo.font_family {
                val.insert("fontFamily".to_owned(), JsonValue::String(ff.clone()));
            }
            if let Some(ref fs) = typo.font_size {
                val.insert("fontSize".to_owned(), json_dim(fs));
            }
            if let Some(fw) = typo.font_weight {
                val.insert("fontWeight".to_owned(), json_number(fw));
            }
            if let Some(ref ls) = typo.letter_spacing {
                val.insert("letterSpacing".to_owned(), json_dim(ls));
            }
            if let Some(ref lh) = typo.line_height {
                val.insert("lineHeight".to_owned(), json_number(lh.value));
            }
            let mut entry = JsonMap::new();
            entry.insert("$type".to_owned(), JsonValue::String("typography".to_owned()));
            entry.insert("$value".to_owned(), JsonValue::Object(val));
            group.insert(name.clone(), JsonValue::Object(entry));
        }
        file.insert("typography".to_owned(), JsonValue::Object(group));
    }
    let text = serde_json::to_string_pretty(&JsonValue::Object(file)).unwrap_or_else(|_| "{}".to_owned());
    DesignMdExportResult { success: true, text: Some(text), errors: None }
}

// ---------------------------------------------------------------------------
// Public entry points (`lint_design_md` & `export_design_md`)
// ---------------------------------------------------------------------------

fn format_symbol_value(value: &ResolvedVal) -> Result<DesignMdSymbolValue, LintFailureStatus> {
    match value {
        ResolvedVal::Null => Err(LintFailureStatus::LintFailed),
        ResolvedVal::Other => Ok(DesignMdSymbolValue::Resolved {
            kind: "typography".to_owned(),
            text: String::new(),
            parts: Some(DesignMdTypographyParts::default()),
        }),
        ResolvedVal::String(s) => {
            if s.starts_with('{') && s.ends_with('}') && s.len() > 2 && !s[1..s.len() - 1].contains('}') {
                Ok(DesignMdSymbolValue::Unresolved { unresolved: s.clone() })
            } else {
                Ok(DesignMdSymbolValue::Resolved { kind: "value".to_owned(), text: s.clone(), parts: None })
            }
        }
        ResolvedVal::Number(n) => {
            Ok(DesignMdSymbolValue::Resolved { kind: "value".to_owned(), text: js_number_to_string(*n), parts: None })
        }
        ResolvedVal::Bool(b) => {
            Ok(DesignMdSymbolValue::Resolved { kind: "value".to_owned(), text: b.to_string(), parts: None })
        }
        ResolvedVal::Color(c) => {
            Ok(DesignMdSymbolValue::Resolved { kind: "color".to_owned(), text: c.hex.clone(), parts: None })
        }
        ResolvedVal::Dimension(d) => {
            Ok(DesignMdSymbolValue::Resolved { kind: "dimension".to_owned(), text: format_dim(d), parts: None })
        }
        ResolvedVal::Typography(t) => {
            let mut parts_text = Vec::new();
            let mut fields = DesignMdTypographyParts::default();
            if let Some(ref ff) = t.font_family {
                parts_text.push(format!("fontFamily: {ff}"));
                fields.font_family = Some(ff.clone());
            }
            if let Some(ref fs) = t.font_size {
                let s = format_dim(fs);
                parts_text.push(format!("fontSize: {s}"));
                fields.font_size = Some(s);
            }
            if let Some(fw) = t.font_weight {
                let s = js_number_to_string(fw);
                parts_text.push(format!("fontWeight: {s}"));
                fields.font_weight = Some(s);
            }
            if let Some(ref lh) = t.line_height {
                let s = format_dim(lh);
                parts_text.push(format!("lineHeight: {s}"));
                fields.line_height = Some(s);
            }
            if let Some(ref ls) = t.letter_spacing {
                fields.letter_spacing = Some(format_dim(ls));
            }
            Ok(DesignMdSymbolValue::Resolved {
                kind: "typography".to_owned(),
                text: parts_text.join("; "),
                parts: Some(fields),
            })
        }
    }
}

fn format_components(state: &DesignSystemState) -> Result<Vec<DesignMdComponent>, LintFailureStatus> {
    let mut components = Vec::new();
    for (name, def) in state.components.iter().take(DESIGN_MD_COMPONENT_LIMIT_COMPONENTS) {
        let mut properties = Vec::new();
        for (prop_name, val) in def.properties.iter().take(DESIGN_MD_COMPONENT_LIMIT_PROPERTIES) {
            let sym = format_symbol_value(val)?;
            match sym {
                DesignMdSymbolValue::Unresolved { unresolved } => {
                    properties.push(DesignMdComponentProperty {
                        name: cut_chars(prop_name, DESIGN_MD_COMPONENT_LIMIT_CHARS),
                        kind: "unresolved".to_owned(),
                        value: cut_chars(&unresolved, DESIGN_MD_COMPONENT_LIMIT_CHARS),
                    });
                }
                DesignMdSymbolValue::Resolved { kind, text, .. } => {
                    properties.push(DesignMdComponentProperty {
                        name: cut_chars(prop_name, DESIGN_MD_COMPONENT_LIMIT_CHARS),
                        kind,
                        value: cut_chars(&text, DESIGN_MD_COMPONENT_LIMIT_CHARS),
                    });
                }
            }
        }
        components.push(DesignMdComponent { name: cut_chars(name, DESIGN_MD_COMPONENT_LIMIT_CHARS), properties });
    }
    Ok(components)
}

fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
}

fn run_lint_report(content: &str, cancel: Option<&AtomicBool>) -> Result<LintReport, LintFailureStatus> {
    if is_cancelled(cancel) {
        return Err(LintFailureStatus::TimedOut);
    }
    let (blocks, sections) = parse_markdown_blocks_and_sections(content);
    if is_cancelled(cancel) {
        return Err(LintFailureStatus::TimedOut);
    }
    if blocks.is_empty() {
        let empty = DesignSystemState::default();
        let tailwind_config = emit_tailwind_v3_json(&empty);
        return Ok(LintReport {
            design_system: empty,
            findings: vec![DesignMdFinding {
                severity: DesignMdSeverity::Warning,
                rule: None,
                path: None,
                message: "No YAML content found. Expected frontmatter (---) or fenced yaml code blocks.".to_owned(),
            }],
            summary: DesignMdSummary { errors: 0, warnings: 1, infos: 0 },
            tailwind_config,
            sections: extract_sections_fallback(content),
        });
    }

    let mut merged: IndexMap<String, YamlValue> = IndexMap::new();
    let mut seen_blocks: HashMap<String, String> = HashMap::new();
    for block in &blocks {
        if is_cancelled(cancel) {
            return Err(LintFailureStatus::TimedOut);
        }
        let parsed = match parse_yaml(&block.yaml) {
            Ok(v) => v,
            Err(err) => {
                let empty = DesignSystemState::default();
                let tailwind_config = emit_tailwind_v3_json(&empty);
                return Ok(LintReport {
                    design_system: empty,
                    findings: vec![DesignMdFinding {
                        severity: DesignMdSeverity::Warning,
                        rule: None,
                        path: None,
                        message: err.message,
                    }],
                    summary: DesignMdSummary { errors: 0, warnings: 1, infos: 0 },
                    tailwind_config,
                    sections: extract_sections_fallback(content),
                });
            }
        };
        let YamlValue::Map(map) = parsed else { continue };
        for (key, val) in map {
            if let Some(prev) = seen_blocks.get(&key) {
                let empty = DesignSystemState::default();
                let tailwind_config = emit_tailwind_v3_json(&empty);
                return Ok(LintReport {
                    design_system: empty,
                    findings: vec![DesignMdFinding {
                        severity: DesignMdSeverity::Warning,
                        rule: None,
                        path: None,
                        message: format!("Section '{key}' is defined in both {prev} and {}.", block.label),
                    }],
                    summary: DesignMdSummary { errors: 0, warnings: 1, infos: 0 },
                    tailwind_config,
                    sections: extract_sections_fallback(content),
                });
            }
            seen_blocks.insert(key.clone(), block.label.clone());
            merged.insert(key, val);
        }
    }

    if is_cancelled(cancel) {
        return Err(LintFailureStatus::TimedOut);
    }
    let (design_system, model_findings) = build_model(&merged, sections.clone());
    if is_cancelled(cancel) {
        return Err(LintFailureStatus::TimedOut);
    }
    let rule_findings = run_rules(&design_system);
    let tailwind_config = emit_tailwind_v3_json(&design_system);
    let mut findings = model_findings;
    findings.extend(rule_findings);
    let summary = DesignMdSummary {
        errors: findings.iter().filter(|f| f.severity == DesignMdSeverity::Error).count(),
        warnings: findings.iter().filter(|f| f.severity == DesignMdSeverity::Warning).count(),
        infos: findings.iter().filter(|f| f.severity == DesignMdSeverity::Info).count(),
    };
    Ok(LintReport { design_system, findings, summary, tailwind_config, sections })
}

/// Lint a `DESIGN.md` document synchronously, returning `Err(LintFailureStatus::LintFailed)` when
/// formatting matches `@google/design.md` 0.4.0 worker failure cases, or `Err(TimedOut)` when `cancel` is set.
pub fn try_lint_design_md(content: &str, cancel: Option<&AtomicBool>) -> Result<DesignMdLintResult, LintFailureStatus> {
    let report = run_lint_report(content, cancel)?;
    let mut symbols = Vec::with_capacity(report.design_system.symbol_table.len());
    for (k, v) in &report.design_system.symbol_table {
        if is_cancelled(cancel) {
            return Err(LintFailureStatus::TimedOut);
        }
        symbols.push((k.clone(), format_symbol_value(v)?));
    }
    let components = format_components(&report.design_system)?;
    let omitted = report.design_system.omitted.unwrap_or_default();
    Ok(DesignMdLintResult {
        summary: report.summary,
        findings: report.findings,
        sections: report.sections,
        omitted,
        symbols,
        components,
        tailwind_config: report.tailwind_config,
    })
}

/// Lint a `DESIGN.md` document synchronously using `@google/design.md` 0.4.0 semantics.
pub fn lint_design_md(content: &str) -> DesignMdLintResult {
    try_lint_design_md(content, None).unwrap_or_else(|_| {
        let empty = DesignSystemState::default();
        DesignMdLintResult {
            summary: DesignMdSummary { errors: 1, warnings: 0, infos: 0 },
            findings: vec![DesignMdFinding {
                severity: DesignMdSeverity::Error,
                rule: None,
                path: None,
                message: "Lint failed.".to_owned(),
            }],
            sections: Vec::new(),
            omitted: Vec::new(),
            symbols: Vec::new(),
            components: Vec::new(),
            tailwind_config: emit_tailwind_v3_json(&empty),
        }
    })
}

/// Export a `DESIGN.md` document synchronously with cooperative cancellation.
pub fn try_export_design_md(
    content: &str,
    format: DesignMdExportFormat,
    cancel: Option<&AtomicBool>,
) -> Result<DesignMdExportResult, LintFailureStatus> {
    let report = run_lint_report(content, cancel)?;
    if is_cancelled(cancel) {
        return Err(LintFailureStatus::TimedOut);
    }
    Ok(match format {
        DesignMdExportFormat::CssTailwind => emit_tailwind_v4(&report.design_system),
        DesignMdExportFormat::CssVars => emit_css_vars(&report.design_system),
        DesignMdExportFormat::Dtcg => emit_dtcg(&report.design_system),
        DesignMdExportFormat::JsonTailwind => {
            if let Some(data) = report.tailwind_config.get("data") {
                DesignMdExportResult {
                    success: true,
                    text: Some(serde_json::to_string_pretty(data).unwrap_or_else(|_| "{}".to_owned())),
                    errors: None,
                }
            } else {
                DesignMdExportResult { success: false, text: None, errors: Some(vec!["The export failed.".to_owned()]) }
            }
        }
    })
}

/// Export a `DESIGN.md` document synchronously to one of the four formats.
pub fn export_design_md(content: &str, format: DesignMdExportFormat) -> DesignMdExportResult {
    try_export_design_md(content, format, None).unwrap_or_else(|_| DesignMdExportResult {
        success: false,
        text: None,
        errors: Some(vec!["The export failed.".to_owned()]),
    })
}
