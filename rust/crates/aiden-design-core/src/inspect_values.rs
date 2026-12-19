//! The inspector's contract (`renderer/shared/design-canvas/inspect-values.ts`): what the in-page
//! inspect core reports, and the one parser that turns it into numbers, keywords, and hex colours.

use aiden_core::utf16_len;
use aiden_json::{Object, Value, js_number_to_string};
use aiden_shared::js::{is_js_whitespace, is_safe_integer};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::app_frame::is_app_source_path;
use crate::page_text::{page_text, page_text_str};
use crate::schema::DesignRect;
use crate::unicode_prefix::{js_round, js_round_i64, slice_utf16_floor};

/// Coordinate bound in `INSPECT_LIMITS.coord`.
pub const INSPECT_MAX_COORD: f64 = 10_000_000.0;

/// Bounds for every inspector field.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InspectLimits {
    /// Maximum length of a CSS property value string.
    pub value: usize,
    /// Maximum length of the parsed font family name.
    pub family: usize,
    /// Maximum length of an element's text preview.
    pub text: usize,
    /// Maximum number of breadcrumb entries kept.
    pub crumbs: usize,
    /// Maximum length of a single breadcrumb entry.
    pub crumb: usize,
    /// Maximum length of a CSS selector.
    pub selector: usize,
    /// Maximum number of inspected elements attached at once.
    pub elements: usize,
    /// Maximum length of a component or owner name.
    pub component: usize,
    /// Maximum number of owner names kept.
    pub owners: usize,
    /// Maximum length of an HTML tag name.
    pub tag: usize,
    /// Maximum valid source line number.
    pub line: i64,
    /// Maximum absolute coordinate or length in CSS px.
    pub coord: f64,
    /// Maximum UTF-16 length of a bridge request id.
    pub request_id: usize,
}

/// Bounds for every inspector field (`INSPECT_LIMITS`).
pub const INSPECT_LIMITS: InspectLimits = InspectLimits {
    value: 64,
    family: 80,
    text: 80,
    crumbs: 6,
    crumb: 60,
    selector: 300,
    elements: 5,
    component: 120,
    owners: 8,
    tag: 64,
    line: 10_000_000,
    coord: INSPECT_MAX_COORD,
    request_id: 128,
};

/// A parsed CSS px length (`InspectPx = number | null`).
pub type InspectPx = Option<f64>;

/// A parsed CSS px length or the `"normal"` keyword (`InspectPx | "normal"`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum InspectPxOrNormal {
    /// Numeric pixel length rounded to 2 decimals.
    Px(f64),
    /// The `"normal"` keyword.
    Normal,
}

impl Serialize for InspectPxOrNormal {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match *self {
            Self::Px(n) => serializer.serialize_f64(n),
            Self::Normal => serializer.serialize_str("normal"),
        }
    }
}

impl<'de> Deserialize<'de> for InspectPxOrNormal {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        if let Some(n) = value.as_f64() {
            return Ok(Self::Px(n));
        }
        if value.as_str() == Some("normal") {
            return Ok(Self::Normal);
        }
        Err(serde::de::Error::custom("expected number or \"normal\""))
    }
}

/// Element box dimensions rounded to 2 decimals.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DesignInspectSize {
    /// Width in CSS px.
    pub width: f64,
    /// Height in CSS px.
    pub height: f64,
}

/// Font properties of an inspected element.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignInspectFont {
    /// First declared font family, unquoted and sanitized.
    pub family: Option<String>,
    /// Font size in px.
    pub size: InspectPx,
    /// Numeric font weight (`100..=1000`).
    pub weight: Option<u32>,
    /// Line height in px or `"normal"`.
    pub line_height: Option<InspectPxOrNormal>,
    /// Letter spacing in px or `"normal"`.
    pub tracking: Option<InspectPxOrNormal>,
}

/// Row and column gaps of a layout box.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DesignInspectGap {
    /// Row gap in px or `"normal"`.
    pub row: Option<InspectPxOrNormal>,
    /// Column gap in px or `"normal"`.
    pub column: Option<InspectPxOrNormal>,
}

/// Box layout properties of an inspected element.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignInspectBox {
    /// Padding in `[top, right, bottom, left]` order.
    pub padding: [InspectPx; 4],
    /// CSS `display` keyword.
    pub display: Option<String>,
    /// Row and column gap.
    pub gap: DesignInspectGap,
    /// CSS `align-items` keyword.
    pub align: Option<String>,
    /// CSS `justify-content` keyword.
    pub justify: Option<String>,
}

/// Flags for colours in a CSS colour space the parser recognizes but does not convert.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DesignInspectOtherSpace {
    /// Foreground colour was in an unconverted colour space.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<bool>,
    /// Background colour was in an unconverted colour space.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<bool>,
}

/// Parsed computed values of an inspected element.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignInspectValues {
    /// Element width and height.
    pub size: DesignInspectSize,
    /// Font properties.
    pub font: DesignInspectFont,
    /// Box and layout properties.
    #[serde(rename = "box")]
    pub box_model: DesignInspectBox,
    /// Border radii in `[top-left, top-right, bottom-right, bottom-left]` order.
    pub radius: [InspectPx; 4],
    /// `#rrggbb` or `#rrggbbaa` foreground colour.
    pub color: Option<String>,
    /// `#rrggbb` or `#rrggbbaa` background colour.
    pub background: Option<String>,
    /// Unconverted colour space markers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub other_space: Option<DesignInspectOtherSpace>,
}

/// Source base marker for an inspected element.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesignInspectSourceBase {
    /// Path is relative to the workspace root rather than the app root.
    Workspace,
}

/// Page-reported source mapping for an inspected element.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DesignInspectSource {
    /// Component display name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub component: Option<String>,
    /// Owner component stack.
    pub owners: Vec<String>,
    /// Validated relative POSIX source path.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// 1-based source line number (only present with `path`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<i64>,
    /// Path base (only present with `path`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<DesignInspectSourceBase>,
}

/// Navigation steps from an inspected element.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InspectStep {
    /// Parent element.
    Parent,
    /// First child element.
    Child,
    /// Previous sibling element.
    Previous,
    /// Next sibling element.
    Next,
}

impl InspectStep {
    /// Parse from wire string.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "parent" => Some(Self::Parent),
            "child" => Some(Self::Child),
            "previous" => Some(Self::Previous),
            "next" => Some(Self::Next),
            _ => None,
        }
    }

    /// Wire string representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Parent => "parent",
            Self::Child => "child",
            Self::Previous => "previous",
            Self::Next => "next",
        }
    }
}

/// Which navigation steps can go anywhere from an inspected element.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct InspectSteps {
    /// Can step to parent.
    pub parent: bool,
    /// Can step to child.
    pub child: bool,
    /// Can step to previous sibling.
    pub previous: bool,
    /// Can step to next sibling.
    pub next: bool,
}

/// An element's name as a page reported it: enough to find it again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesignElementBrief {
    /// CSS selector.
    pub selector: String,
    /// Lowercase tag name.
    pub tag: String,
    /// Sanitized single-line text preview.
    pub text: String,
}

/// One inspected element, parsed field by field.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignInspectedElement {
    /// CSS selector.
    pub selector: String,
    /// Lowercase tag name.
    pub tag: String,
    /// Sanitized single-line text preview.
    pub text: String,
    /// Document CSS px rect, scroll included.
    pub rect: DesignRect,
    /// Parent element rect, if present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_rect: Option<DesignRect>,
    /// Parent element brief, present only alongside `parent_rect`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<DesignElementBrief>,
    /// Breadcrumbs nearest the element (at most 6).
    pub crumbs: Vec<String>,
    /// Parsed computed values.
    pub values: DesignInspectValues,
    /// Optional component / file source info.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<DesignInspectSource>,
    /// Available DOM navigation steps.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steps: Option<InspectSteps>,
    /// Only set to `Some(true)` when the app bridge marks the element editable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub editable: Option<bool>,
    /// Whether one of the element's direct child nodes is non-blank text.
    pub own_text: bool,
}

/// A command sent to either bridge (`InspectCommand`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum InspectCommand {
    /// Inspect the element at `(x, y)`.
    #[serde(rename_all = "camelCase")]
    InspectAt {
        /// Request id.
        request_id: String,
        /// X coordinate.
        x: f64,
        /// Y coordinate.
        y: f64,
    },
    /// Inspect the root element.
    #[serde(rename_all = "camelCase")]
    InspectRoot {
        /// Request id.
        request_id: String,
    },
    /// Step from the currently inspected element.
    #[serde(rename_all = "camelCase")]
    InspectStep {
        /// Request id.
        request_id: String,
        /// Step direction.
        step: InspectStep,
    },
    /// Measure distance to the element at `(x, y)`.
    #[serde(rename_all = "camelCase")]
    MeasureAt {
        /// Request id.
        request_id: String,
        /// X coordinate.
        x: f64,
        /// Y coordinate.
        y: f64,
    },
    /// Clear inspection state.
    InspectClear,
}

/// A reply from either bridge after the prefix is removed (`InspectReply`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum InspectReply {
    /// Result of an inspect command.
    #[serde(rename_all = "camelCase")]
    Inspected {
        /// Request id.
        request_id: String,
        /// Inspected element, or `None` when nothing matched.
        element: Option<Box<DesignInspectedElement>>,
    },
    /// Result of a measure command.
    #[serde(rename_all = "camelCase")]
    Measured {
        /// Request id.
        request_id: String,
        /// Target rect, or `None` when nothing was hit.
        target: Option<DesignRect>,
        /// Whether target contains the selected element.
        contains: bool,
        /// Optional brief identifying the measured element.
        #[serde(skip_serializing_if = "Option::is_none")]
        element: Option<DesignElementBrief>,
    },
}

/// Distances between an inspected element and a target element, in whole CSS pixels.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum DesignGaps {
    /// Target contains the inspected element: four distances to the target's inner edges.
    Inside {
        /// Distance to target top inner edge.
        top: i64,
        /// Distance to target right inner edge.
        right: i64,
        /// Distance to target bottom inner edge.
        bottom: i64,
        /// Distance to target left inner edge.
        left: i64,
    },
    /// Separate boxes: horizontal and vertical gaps (`None` when overlapping on that axis).
    Apart {
        /// Horizontal gap between boxes, if non-overlapping on X.
        horizontal: Option<i64>,
        /// Vertical gap between boxes, if non-overlapping on Y.
        vertical: Option<i64>,
    },
}

/// Input for [`element_reference`].
#[derive(Debug, Clone, Copy, Default)]
pub struct ElementReferenceInput<'a> {
    /// Optional component name.
    pub component: Option<&'a str>,
    /// Optional `path:line` source string.
    pub source: Option<&'a str>,
    /// CSS selector.
    pub selector: &'a str,
    /// Route or relative file path.
    pub place: &'a str,
    /// Optional viewport `(width, height)`.
    pub viewport: Option<(f64, f64)>,
}

fn coord(value: Option<&Value>) -> Option<f64> {
    let n = value?.as_f64()?;
    (n.is_finite() && n.abs() <= INSPECT_LIMITS.coord).then_some(n)
}

/// A page rect: finite, bounded, with no negative side.
pub fn parse_inspect_rect(value: Option<&Value>) -> Option<DesignRect> {
    let box_obj = value?.as_object()?;
    let x = coord(box_obj.get("x"))?;
    let y = coord(box_obj.get("y"))?;
    let w = coord(box_obj.get("w"))?;
    let h = coord(box_obj.get("h"))?;
    if w < 0.0 || h < 0.0 {
        return None;
    }
    Some(DesignRect { x, y, w, h })
}

fn raw_value(value: Option<&Value>, cap: usize) -> Option<String> {
    let text = page_text(value, cap)?;
    if text.is_empty() { None } else { Some(text.to_lowercase()) }
}

fn round2(value: f64) -> f64 {
    let r = js_round(value * 100.0) / 100.0;
    if r == 0.0 { 0.0 } else { r }
}

/// Parse `-?(?:[0-9]+(?:\.[0-9]+)?|\.[0-9]+)` (ASCII only, no exponent).
fn is_plain_decimal(s: &str) -> bool {
    let s = s.strip_prefix('-').unwrap_or(s);
    if s.is_empty() {
        return false;
    }
    if let Some(frac) = s.strip_prefix('.') {
        !frac.is_empty() && frac.bytes().all(|b| b.is_ascii_digit())
    } else if let Some((int, frac)) = s.split_once('.') {
        !int.is_empty()
            && int.bytes().all(|b| b.is_ascii_digit())
            && !frac.is_empty()
            && frac.bytes().all(|b| b.is_ascii_digit())
    } else {
        s.bytes().all(|b| b.is_ascii_digit())
    }
}

/// Parse `-?(?:[0-9]+(?:\.[0-9]+)?|\.[0-9]+)(?:e[+-]?[0-9]+)?` (already lowercased).
fn is_css_decimal_exp(s: &str) -> bool {
    if let Some((mantissa, exp)) = s.split_once('e') {
        if !is_plain_decimal(mantissa) {
            return false;
        }
        let exp = exp.strip_prefix(['+', '-']).unwrap_or(exp);
        !exp.is_empty() && exp.bytes().all(|b| b.is_ascii_digit())
    } else {
        is_plain_decimal(s)
    }
}

fn parse_px(value: Option<&Value>, negative: bool) -> InspectPx {
    let text = raw_value(value, INSPECT_LIMITS.value)?;
    let num_str = text.strip_suffix("px")?;
    if !is_plain_decimal(num_str) {
        return None;
    }
    let number: f64 = num_str.parse().ok()?;
    if !number.is_finite() || number.abs() > INSPECT_LIMITS.coord {
        return None;
    }
    if !negative && number < 0.0 {
        return None;
    }
    Some(round2(number))
}

fn parse_px_or_normal(value: Option<&Value>, negative: bool) -> Option<InspectPxOrNormal> {
    if raw_value(value, INSPECT_LIMITS.value).as_deref() == Some("normal") {
        return Some(InspectPxOrNormal::Normal);
    }
    parse_px(value, negative).map(InspectPxOrNormal::Px)
}

fn parse_keyword(value: Option<&Value>) -> Option<String> {
    let text = raw_value(value, INSPECT_LIMITS.value)?;
    let bytes = text.as_bytes();
    if bytes.is_empty() || bytes.len() > 24 {
        return None;
    }
    if bytes.iter().all(|b| b.is_ascii_lowercase() || *b == b'-') { Some(text) } else { None }
}

fn parse_weight(value: Option<&Value>) -> Option<u32> {
    let text = match value {
        Some(Value::Number(n)) => js_number_to_string(*n),
        other => raw_value(other, INSPECT_LIMITS.value)?,
    };
    if text == "normal" {
        return Some(400);
    }
    if text == "bold" {
        return Some(700);
    }
    let bytes = text.as_bytes();
    if bytes.is_empty() || bytes.len() > 4 || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let number: u32 = text.parse().ok()?;
    (100..=1000).contains(&number).then_some(number)
}

fn first_family(value: Option<&Value>) -> Option<String> {
    let s = value?.as_str()?;
    let prefix = slice_utf16_floor(s, 4096);
    let first = prefix.split(',').next().unwrap_or("");
    let trimmed = first.trim_matches(is_js_whitespace);
    let unquoted = if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    };
    let cleaned = page_text_str(unquoted, INSPECT_LIMITS.family);
    if cleaned.is_empty() { None } else { Some(cleaned) }
}

// --- Colours -------------------------------------------------------------

fn hex2(value: f64) -> String {
    let clamped = js_round(value).clamp(0.0, 255.0) as u8;
    format!("{clamped:02x}")
}

fn to_hex(r: f64, g: f64, b: f64, alpha: f64) -> String {
    let base = format!("#{}{}{}", hex2(r), hex2(g), hex2(b));
    if alpha >= 1.0 { base } else { format!("{base}{}", hex2(alpha * 255.0)) }
}

/// A CSS number, a percentage scaled by `percent_of`, or `none` (0).
fn css_number(token: &str, percent_of: f64) -> Option<f64> {
    if token == "none" {
        return Some(0.0);
    }
    let (num_str, is_percent) = match token.strip_suffix('%') {
        Some(rest) => (rest, true),
        None => (token, false),
    };
    if !is_css_decimal_exp(num_str) {
        return None;
    }
    let number: f64 = num_str.parse().ok()?;
    if !number.is_finite() {
        return None;
    }
    Some(if is_percent { (number / 100.0) * percent_of } else { number })
}

fn alpha_of(token: Option<&str>) -> Option<f64> {
    let Some(token) = token else {
        return Some(1.0);
    };
    let alpha = css_number(token, 1.0)?;
    (0.0..=1.0).contains(&alpha).then_some(alpha)
}

struct ColorArgs<'a> {
    parts: Vec<&'a str>,
    alpha: Option<&'a str>,
}

/// The arguments of `name(...)`, split on commas or spaces, with the `/ alpha` part apart.
fn parse_args<'a>(value: &'a str, name: &str) -> Option<ColorArgs<'a>> {
    let rest = value.strip_prefix(name)?.strip_prefix('(')?.strip_suffix(')')?;
    let inner = rest.trim_matches(is_js_whitespace);
    if inner.is_empty() {
        return None;
    }
    if inner.contains(',') {
        let parts: Vec<&str> = inner.split(',').map(|part| part.trim_matches(is_js_whitespace)).collect();
        if parts.iter().any(|part| part.is_empty() || part.chars().any(is_js_whitespace)) {
            return None;
        }
        if parts.len() == 4 {
            return Some(ColorArgs { parts: parts[..3].to_vec(), alpha: Some(parts[3]) });
        }
        return Some(ColorArgs { parts, alpha: None });
    }
    let mut slash_iter = inner.split('/').map(|part| part.trim_matches(is_js_whitespace));
    let main = slash_iter.next()?;
    let alpha = slash_iter.next();
    if slash_iter.next().is_some() {
        return None;
    }
    let parts: Vec<&str> = main.split(is_js_whitespace).filter(|s| !s.is_empty()).collect();
    match alpha {
        None => Some(ColorArgs { parts, alpha: None }),
        Some("") => None,
        Some(a) => Some(ColorArgs { parts, alpha: Some(a) }),
    }
}

fn gamma_encode(linear: f64) -> f64 {
    let sign = if linear < 0.0 { -1.0 } else { 1.0 };
    let abs = linear.abs();
    sign * if abs <= 0.003_130_8 { 12.92 * abs } else { 1.055 * abs.powf(1.0 / 2.4) - 0.055 }
}

fn oklab_to_hex(l: f64, a: f64, b: f64, alpha: f64) -> String {
    let l_ = l + 0.396_337_777_4 * a + 0.215_803_757_3 * b;
    let m_ = l - 0.105_561_345_8 * a - 0.063_854_172_8 * b;
    let s_ = l - 0.089_484_177_5 * a - 1.291_485_548 * b;
    let lc = l_ * l_ * l_;
    let mc = m_ * m_ * m_;
    let sc = s_ * s_ * s_;
    let r = 4.076_741_662_1 * lc - 3.307_711_591_3 * mc + 0.230_969_929_2 * sc;
    let g = -1.268_438_004_6 * lc + 2.609_757_401_1 * mc - 0.341_319_396_5 * sc;
    let bl = -0.004_196_086_3 * lc - 0.703_418_614_7 * mc + 1.707_614_701 * sc;
    to_hex(gamma_encode(r) * 255.0, gamma_encode(g) * 255.0, gamma_encode(bl) * 255.0, alpha)
}

fn parse_hue(token: &str) -> Option<f64> {
    if token == "none" {
        return Some(0.0);
    }
    let num_str = token.strip_suffix("deg").unwrap_or(token);
    if !is_plain_decimal(num_str) {
        return None;
    }
    let number: f64 = num_str.parse().ok()?;
    number.is_finite().then_some(number)
}

/// A computed colour as hex: `rgb()`/`rgba()` (comma or space syntax), `color(srgb ...)`,
/// `oklch()`, `oklab()`, and `transparent`. `#rrggbb`, or `#rrggbbaa` below full alpha; `None`
/// for anything else.
pub fn css_color_to_hex(value: &str) -> Option<String> {
    let text = value.trim_matches(is_js_whitespace).to_lowercase();
    if text.is_empty() || utf16_len(&text) > 200 {
        return None;
    }
    if text == "transparent" {
        return Some("#00000000".to_owned());
    }
    if let Some(rgb) = parse_args(&text, "rgb").or_else(|| parse_args(&text, "rgba")) {
        if rgb.parts.len() != 3 {
            return None;
        }
        let r = css_number(rgb.parts[0], 255.0)?;
        let g = css_number(rgb.parts[1], 255.0)?;
        let b = css_number(rgb.parts[2], 255.0)?;
        let alpha = alpha_of(rgb.alpha)?;
        if !(0.0..=255.0).contains(&r) || !(0.0..=255.0).contains(&g) || !(0.0..=255.0).contains(&b) {
            return None;
        }
        return Some(to_hex(r, g, b, alpha));
    }
    if let Some(color) = parse_args(&text, "color") {
        if color.parts.len() != 4 || color.parts[0] != "srgb" {
            return None;
        }
        let r = css_number(color.parts[1], 1.0)?.clamp(0.0, 1.0) * 255.0;
        let g = css_number(color.parts[2], 1.0)?.clamp(0.0, 1.0) * 255.0;
        let b = css_number(color.parts[3], 1.0)?.clamp(0.0, 1.0) * 255.0;
        let alpha = alpha_of(color.alpha)?;
        return Some(to_hex(r, g, b, alpha));
    }
    if let Some(oklch) = parse_args(&text, "oklch") {
        if oklch.parts.len() != 3 {
            return None;
        }
        let l = css_number(oklch.parts[0], 1.0)?;
        let c = css_number(oklch.parts[1], 0.4)?;
        let h = parse_hue(oklch.parts[2])?;
        let alpha = alpha_of(oklch.alpha)?;
        let radians = (h * std::f64::consts::PI) / 180.0;
        return Some(oklab_to_hex(l, c * radians.cos(), c * radians.sin(), alpha));
    }
    if let Some(oklab) = parse_args(&text, "oklab") {
        if oklab.parts.len() != 3 {
            return None;
        }
        let l = css_number(oklab.parts[0], 1.0)?;
        let a = css_number(oklab.parts[1], 0.4)?;
        let b = css_number(oklab.parts[2], 0.4)?;
        let alpha = alpha_of(oklab.alpha)?;
        return Some(oklab_to_hex(l, a, b, alpha));
    }
    None
}

fn is_other_color_space(value: Option<&Value>) -> bool {
    let Some(text) = raw_value(value, INSPECT_LIMITS.value) else {
        return false;
    };
    let matches_fn = ["lab(", "lch(", "hwb(", "hsl(", "hsla(", "color("].iter().any(|p| text.starts_with(p));
    matches_fn && css_color_to_hex(&text).is_none()
}

fn color_value(value: Option<&Value>) -> Option<String> {
    let text = raw_value(value, INSPECT_LIMITS.value)?;
    css_color_to_hex(&text)
}

// --- The element ---------------------------------------------------------

fn parse_values(raw: Option<&Object>, rect: &DesignRect) -> DesignInspectValues {
    let get = |k: &str| raw.and_then(|o| o.get(k));
    let color = color_value(get("color"));
    let background = color_value(get("backgroundColor"));
    let other_color = color.is_none() && is_other_color_space(get("color"));
    let other_background = background.is_none() && is_other_color_space(get("backgroundColor"));
    let other_space = if other_color || other_background {
        Some(DesignInspectOtherSpace {
            color: other_color.then_some(true),
            background: other_background.then_some(true),
        })
    } else {
        None
    };
    DesignInspectValues {
        size: DesignInspectSize { width: round2(rect.w), height: round2(rect.h) },
        font: DesignInspectFont {
            family: first_family(get("fontFamily")),
            size: parse_px(get("fontSize"), false),
            weight: parse_weight(get("fontWeight")),
            line_height: parse_px_or_normal(get("lineHeight"), false),
            tracking: parse_px_or_normal(get("letterSpacing"), true),
        },
        box_model: DesignInspectBox {
            padding: [
                parse_px(get("paddingTop"), false),
                parse_px(get("paddingRight"), false),
                parse_px(get("paddingBottom"), false),
                parse_px(get("paddingLeft"), false),
            ],
            display: parse_keyword(get("display")),
            gap: DesignInspectGap {
                row: parse_px_or_normal(get("rowGap"), false),
                column: parse_px_or_normal(get("columnGap"), false),
            },
            align: parse_keyword(get("alignItems")),
            justify: parse_keyword(get("justifyContent")),
        },
        radius: [
            parse_px(get("radiusTopLeft"), false),
            parse_px(get("radiusTopRight"), false),
            parse_px(get("radiusBottomRight"), false),
            parse_px(get("radiusBottomLeft"), false),
        ],
        color,
        background,
        other_space,
    }
}

fn line_number(value: Option<&Value>) -> Option<i64> {
    let n = value?.as_f64()?;
    if !is_safe_integer(n) {
        return None;
    }
    let i = n as i64;
    (i > 0 && i <= INSPECT_LIMITS.line).then_some(i)
}

fn is_valid_tag(tag: &str) -> bool {
    let bytes = tag.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_lowercase() {
        return false;
    }
    bytes[1..].iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// A page-reported source, cleaned: names single-line, a path only under `is_app_source_path`.
pub fn parse_inspect_source(value: Option<&Value>) -> Option<DesignInspectSource> {
    let raw = value?.as_object()?;
    let mut source = DesignInspectSource::default();
    if let Some(component) = page_text(raw.get("component"), INSPECT_LIMITS.component)
        && !component.is_empty()
    {
        source.component = Some(component);
    }
    if let Some(owners) = raw.get("owners").and_then(Value::as_array) {
        for owner in owners.iter().take(INSPECT_LIMITS.owners) {
            if let Some(name) = page_text(Some(owner), INSPECT_LIMITS.component)
                && !name.is_empty()
            {
                source.owners.push(name);
            }
        }
    }
    if let Some(path) = raw.get("path").and_then(Value::as_str)
        && is_app_source_path(path)
    {
        source.path = Some(path.to_owned());
        if let Some(line) = line_number(raw.get("line")) {
            source.line = Some(line);
        }
        if raw.get("base").and_then(Value::as_str) == Some("workspace") {
            source.base = Some(DesignInspectSourceBase::Workspace);
        }
    }
    Some(source)
}

/// An element's selector, tag, and text, cleaned like the rest of the reply; `None` when it can't
/// be read. A selector far over its cap is refused, not clipped.
pub fn parse_element_brief(raw: Option<&Value>) -> Option<DesignElementBrief> {
    let value = raw?.as_object()?;
    let raw_selector = value.get("selector")?.as_str()?;
    if utf16_len(raw_selector) > INSPECT_LIMITS.selector * 2 {
        return None;
    }
    let selector = page_text_str(raw_selector, INSPECT_LIMITS.selector);
    if selector.is_empty() {
        return None;
    }
    let tag = page_text(value.get("tag"), INSPECT_LIMITS.tag)?.to_lowercase();
    if !is_valid_tag(&tag) {
        return None;
    }
    let text = page_text(value.get("text"), INSPECT_LIMITS.text).unwrap_or_default();
    Some(DesignElementBrief { selector, tag, text })
}

/// One inspected element, parsed field by field; `None` when it can't be read.
pub fn parse_inspected_element(raw: Option<&Value>) -> Option<DesignInspectedElement> {
    let value = raw?.as_object()?;
    let rect = parse_inspect_rect(value.get("rect"))?;
    let selector = page_text(value.get("selector"), INSPECT_LIMITS.selector)?;
    if selector.is_empty() {
        return None;
    }
    let tag = page_text(value.get("tag"), INSPECT_LIMITS.tag)?;
    if !is_valid_tag(&tag) {
        return None;
    }
    let mut crumbs = Vec::new();
    if let Some(raw_crumbs) = value.get("crumbs").and_then(Value::as_array) {
        let start = raw_crumbs.len().saturating_sub(64);
        for crumb in &raw_crumbs[start..] {
            if let Some(text) = page_text(Some(crumb), INSPECT_LIMITS.crumb)
                && !text.is_empty()
            {
                crumbs.push(text);
            }
        }
    }
    if crumbs.len() > INSPECT_LIMITS.crumbs {
        crumbs.drain(..crumbs.len() - INSPECT_LIMITS.crumbs);
    }
    let parent_rect = parse_inspect_rect(value.get("parentRect"));
    let parent =
        if parent_rect.is_some() { value.get("parent").and_then(|v| parse_element_brief(Some(v))) } else { None };
    let steps = value.get("steps").and_then(Value::as_object).map(|s| InspectSteps {
        parent: s.get("parent").and_then(Value::as_bool) == Some(true),
        child: s.get("child").and_then(Value::as_bool) == Some(true),
        previous: s.get("previous").and_then(Value::as_bool) == Some(true),
        next: s.get("next").and_then(Value::as_bool) == Some(true),
    });
    let source = value.get("source").and_then(|v| parse_inspect_source(Some(v)));
    let editable = (value.get("editable").and_then(Value::as_bool) == Some(true)).then_some(true);
    let own_text = value.get("ownText").and_then(Value::as_bool) == Some(true);
    let values = parse_values(value.get("values").and_then(Value::as_object), &rect);
    Some(DesignInspectedElement {
        selector,
        tag,
        text: page_text(value.get("text"), INSPECT_LIMITS.text).unwrap_or_default(),
        rect,
        parent_rect,
        parent,
        crumbs,
        values,
        source,
        steps,
        editable,
        own_text,
    })
}

fn request_id_of(value: Option<&Value>) -> Option<String> {
    let s = value?.as_str()?;
    let len = utf16_len(s);
    (len > 0 && len <= INSPECT_LIMITS.request_id).then(|| s.to_owned())
}

/// `inspected` and `measured`, after either bridge's prefix is removed; `None` for anything else.
pub fn parse_inspect_reply(reply_type: &str, raw: &Object) -> Option<InspectReply> {
    if reply_type == "inspected" {
        let request_id = request_id_of(raw.get("requestId"))?;
        if matches!(raw.get("element"), Some(Value::Null)) {
            return Some(InspectReply::Inspected { request_id, element: None });
        }
        let element = parse_inspected_element(raw.get("element"))?;
        return Some(InspectReply::Inspected { request_id, element: Some(Box::new(element)) });
    }
    if reply_type == "measured" {
        let request_id = request_id_of(raw.get("requestId"))?;
        let contains = raw.get("contains")?.as_bool()?;
        if matches!(raw.get("target"), Some(Value::Null)) {
            return Some(InspectReply::Measured { request_id, target: None, contains: false, element: None });
        }
        let target = parse_inspect_rect(raw.get("target"))?;
        let element = raw.get("element").and_then(|v| parse_element_brief(Some(v)));
        return Some(InspectReply::Measured { request_id, target: Some(target), contains, element });
    }
    None
}

// --- Measure -------------------------------------------------------------

/// Distances between `selected` and `target` in whole CSS px.
pub fn measure_gaps(selected: &DesignRect, target: &DesignRect, contains: bool) -> DesignGaps {
    let right = |b: &DesignRect| b.x + b.w;
    let bottom = |b: &DesignRect| b.y + b.h;
    if contains {
        return DesignGaps::Inside {
            top: js_round_i64(selected.y - target.y),
            right: js_round_i64(right(target) - right(selected)),
            bottom: js_round_i64(bottom(target) - bottom(selected)),
            left: js_round_i64(selected.x - target.x),
        };
    }
    let gap = |start_a: f64, end_a: f64, start_b: f64, end_b: f64| -> Option<i64> {
        if end_a <= start_b {
            return Some(js_round_i64(start_b - end_a));
        }
        if end_b <= start_a {
            return Some(js_round_i64(start_a - end_b));
        }
        None
    };
    DesignGaps::Apart {
        horizontal: gap(selected.x, right(selected), target.x, right(target)),
        vertical: gap(selected.y, bottom(selected), target.y, bottom(target)),
    }
}

/// The distances to the parent's edges, from the `inspected` reply; `None` without a parent rect.
pub fn to_parent_gaps(element: &DesignInspectedElement) -> Option<DesignGaps> {
    element.parent_rect.as_ref().map(|parent_rect| measure_gaps(&element.rect, parent_rect, true))
}

/// Copy reference's one line: `<Component> · <path:line> · <selector> · <place> at <W×H>`,
/// unknown parts left out.
pub fn element_reference(input: ElementReferenceInput<'_>) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(component) = input.component {
        let cleaned = page_text_str(component, INSPECT_LIMITS.component);
        if !cleaned.is_empty() {
            parts.push(cleaned);
        }
    }
    if let Some(source) = input.source {
        let cleaned = page_text_str(source, 600);
        if !cleaned.is_empty() {
            parts.push(cleaned);
        }
    }
    let selector = page_text_str(input.selector, INSPECT_LIMITS.selector);
    if !selector.is_empty() {
        parts.push(selector);
    }
    let place = page_text_str(input.place, 2048);
    let viewport = match input.viewport {
        Some((w, h)) if w.is_finite() && h.is_finite() => format!(" at {}×{}", js_round_i64(w), js_round_i64(h)),
        _ => String::new(),
    };
    if !place.is_empty() {
        parts.push(format!("{place}{viewport}"));
    }
    parts.join(" · ")
}
