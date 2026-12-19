//! The token core (`renderer/shared/design-canvas/design-tokens.ts`): which values an app's design
//! system names, where they come from, and whether a value the page reports is on a scale.

use std::collections::HashMap;

use aiden_core::utf16_len;
use aiden_json::js_number_to_string;
use aiden_shared::js::is_js_whitespace;
use serde::{Deserialize, Serialize};

use crate::inspect_values::{DesignInspectValues, InspectPxOrNormal, css_color_to_hex};
use crate::page_text::page_text_str;
use crate::schema::DesignRect;
use crate::unicode_prefix::js_round;

/// The five token scale classes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TokenClass {
    /// Colour scale.
    Color,
    /// Border radius scale.
    Radius,
    /// Padding / gap spacing scale.
    Spacing,
    /// Font size scale.
    FontSize,
    /// Line height scale.
    LineHeight,
}

impl TokenClass {
    /// Wire string representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Color => "color",
            Self::Radius => "radius",
            Self::Spacing => "spacing",
            Self::FontSize => "fontSize",
            Self::LineHeight => "lineHeight",
        }
    }

    /// Frequency-scale cap for this class (`TOKEN_LIMITS.frequencyCaps`).
    pub fn frequency_cap(self) -> usize {
        match self {
            Self::Color => 12,
            Self::Spacing => 10,
            Self::FontSize => 8,
            Self::Radius => 6,
            Self::LineHeight => 8,
        }
    }

    /// The words for a class in `"Not on the ... scale"` (`TOKEN_CLASS_WORDS`).
    pub fn words(self) -> &'static str {
        match self {
            Self::Color => "colour",
            Self::Radius => "radius",
            Self::Spacing => "spacing",
            Self::FontSize => "font size",
            Self::LineHeight => "line height",
        }
    }
}

/// Token classification including named-only typography properties (`TokenClass | "fontFamily" | "fontWeight"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TokenKind {
    /// Colour.
    Color,
    /// Radius.
    Radius,
    /// Spacing.
    Spacing,
    /// Font size.
    FontSize,
    /// Line height.
    LineHeight,
    /// Font family (named only).
    FontFamily,
    /// Font weight (named only).
    FontWeight,
}

impl From<TokenClass> for TokenKind {
    fn from(value: TokenClass) -> Self {
        match value {
            TokenClass::Color => Self::Color,
            TokenClass::Radius => Self::Radius,
            TokenClass::Spacing => Self::Spacing,
            TokenClass::FontSize => Self::FontSize,
            TokenClass::LineHeight => Self::LineHeight,
        }
    }
}

/// Where a token scale came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TokenSource {
    /// From `DESIGN.md`.
    DesignMd,
    /// From root CSS custom properties.
    CssVars,
    /// Inferred from the most-used values in a page scan.
    Frequency,
    /// No scale available.
    None,
}

impl TokenSource {
    fn label(self) -> Option<&'static str> {
        match self {
            Self::DesignMd => Some("DESIGN.md"),
            Self::CssVars => Some("CSS variables"),
            Self::Frequency => Some("most-used values"),
            Self::None => None,
        }
    }
}

/// One named token entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignToken {
    /// Token name (`colors.primary`, `--spacing-md`, `used 10×`, etc.).
    pub name: String,
    /// Token class/kind.
    pub class: TokenKind,
    /// Length in px for length tokens.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub px: Option<f64>,
    /// `#rrggbb` or `#rrggbbaa` for colour tokens.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hex: Option<String>,
    /// Display text (`16px`, `#1a1c1e`, `Inter`, `400`).
    pub text: String,
}

/// A Tailwind-style base spacing unit (e.g. `--spacing: 0.25rem`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpacingBase {
    /// CSS variable name.
    pub name: String,
    /// Base unit in px.
    pub px: f64,
}

/// One token scale for a single [`TokenClass`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenScale {
    /// Class of this scale.
    pub class: TokenClass,
    /// Source of this scale.
    pub source: TokenSource,
    /// Tokens on this scale.
    pub tokens: Vec<DesignToken>,
    /// Optional base spacing unit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spacing_base: Option<SpacingBase>,
}

/// The five scales keyed by [`TokenClass`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenScales {
    /// Colour scale.
    pub color: TokenScale,
    /// Radius scale.
    pub radius: TokenScale,
    /// Spacing scale.
    pub spacing: TokenScale,
    /// Font size scale.
    pub font_size: TokenScale,
    /// Line height scale.
    pub line_height: TokenScale,
}

impl TokenScales {
    /// Look up the scale for `cls`.
    pub fn get(&self, cls: TokenClass) -> &TokenScale {
        match cls {
            TokenClass::Color => &self.color,
            TokenClass::Radius => &self.radius,
            TokenClass::Spacing => &self.spacing,
            TokenClass::FontSize => &self.font_size,
            TokenClass::LineHeight => &self.line_height,
        }
    }
}

/// Complete set of token scales and named typography tokens for an app/page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenSet {
    /// Per-class scales.
    pub scales: TokenScales,
    /// Font families and weights: named when they match, never off scale.
    pub named: Vec<DesignToken>,
    /// Root `font-size` in px used for `rem` conversion.
    pub root_font_size: f64,
}

/// One CSS custom property sampled from `:root`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppCssVar {
    /// Variable name (`--...`).
    pub name: String,
    /// Raw CSS value string.
    pub value: String,
}

/// Properties collected by a page style scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScanProperty {
    /// Padding.
    Padding,
    /// Flex/grid gap.
    Gap,
    /// Border radius.
    Radius,
    /// Font size.
    FontSize,
    /// Line height.
    LineHeight,
    /// Text colour.
    Color,
    /// Background colour.
    BackgroundColor,
}

impl ScanProperty {
    /// Parse from wire string.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "padding" => Some(Self::Padding),
            "gap" => Some(Self::Gap),
            "radius" => Some(Self::Radius),
            "fontSize" => Some(Self::FontSize),
            "lineHeight" => Some(Self::LineHeight),
            "color" => Some(Self::Color),
            "backgroundColor" => Some(Self::BackgroundColor),
            _ => None,
        }
    }

    /// Wire string representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Padding => "padding",
            Self::Gap => "gap",
            Self::Radius => "radius",
            Self::FontSize => "fontSize",
            Self::LineHeight => "lineHeight",
            Self::Color => "color",
            Self::BackgroundColor => "backgroundColor",
        }
    }

    /// Which [`TokenClass`] this scan property is judged against (`SCAN_PROPERTY_CLASS`).
    pub fn token_class(self) -> TokenClass {
        match self {
            Self::Padding | Self::Gap => TokenClass::Spacing,
            Self::Radius => TokenClass::Radius,
            Self::FontSize => TokenClass::FontSize,
            Self::LineHeight => TokenClass::LineHeight,
            Self::Color | Self::BackgroundColor => TokenClass::Color,
        }
    }
}

/// One example element in a [`ScanGroup`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScanExample {
    /// CSS selector.
    pub selector: String,
    /// Lowercase tag name.
    pub tag: String,
    /// Sanitized text preview.
    pub text: String,
    /// Bounding rect in document px.
    pub rect: DesignRect,
}

/// One distinct `(property, value)` group reported by a page scan.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScanGroup {
    /// Scanned CSS property.
    pub property: ScanProperty,
    /// Computed value string.
    pub value: String,
    /// Element count using this value.
    pub count: u64,
    /// Sample elements (up to 3).
    pub examples: Vec<ScanExample>,
}

/// Typography sub-parts on a `DESIGN.md` wire token.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignMdTypographyPartsWire {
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

/// Structural copy of main's `DesignMdToken`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesignMdTokenWire {
    /// Dot-separated token path (`colors.primary`, `spacing.md`, `typography.body`, ...).
    pub path: String,
    /// Token kind (`color`, `dimension`, `typography`, `value`, ...).
    pub kind: String,
    /// Raw value string.
    pub value: String,
    /// Optional structured typography parts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parts: Option<DesignMdTypographyPartsWire>,
}

/// All five token classes in canonical order.
pub const TOKEN_CLASSES: [TokenClass; 5] =
    [TokenClass::Color, TokenClass::Radius, TokenClass::Spacing, TokenClass::FontSize, TokenClass::LineHeight];

/// All seven scan properties in canonical order.
pub const SCAN_PROPERTIES: [ScanProperty; 7] = [
    ScanProperty::Padding,
    ScanProperty::Gap,
    ScanProperty::Radius,
    ScanProperty::FontSize,
    ScanProperty::LineHeight,
    ScanProperty::Color,
    ScanProperty::BackgroundColor,
];

/// Bounds and thresholds for token parsing and judging (`TOKEN_LIMITS`).
pub struct TokenLimits;

impl TokenLimits {
    /// Max CSS custom properties read from `:root`.
    pub const VARS: usize = 400;
    /// Max UTF-16 length of a CSS variable name.
    pub const VAR_NAME: usize = 100;
    /// Max UTF-16 length of a CSS variable value.
    pub const VAR_VALUE: usize = 200;
    /// Max scan groups kept.
    pub const GROUPS: usize = 300;
    /// Max example elements per scan group.
    pub const EXAMPLES: usize = 3;
    /// Max scanned elements per pass.
    pub const ELEMENTS: usize = 1500;
    /// Cumulative usage share for frequency scales.
    pub const FREQUENCY_COVER: f64 = 0.8;
    /// Length match tolerance in CSS px.
    pub const LENGTH_TOLERANCE_PX: f64 = 0.5;
    /// CIEDE2000 colour match threshold.
    pub const DELTA_E: f64 = 2.0;
    /// Max multiplier for `--spacing` base multiples.
    pub const SPACING_BASE_MAX: u32 = 96;
    /// Radius at or above which an element is treated as a pill (always on scale).
    pub const PILL_RADIUS_PX: f64 = 999.0;
}

/// Which class a length CSS variable name maps to (`LengthClass`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LengthClass {
    /// Radius.
    Radius,
    /// Spacing.
    Spacing,
    /// Font size.
    FontSize,
    /// Line height.
    LineHeight,
    /// Letter spacing (explicitly recognized and excluded from scales).
    LetterSpacing,
}

/// Output of [`classify_css_vars`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ClassifiedCssVars {
    /// Scale tokens (color, radius, spacing, fontSize, lineHeight).
    pub tokens: Vec<DesignToken>,
    /// Named-only typography tokens (fontFamily, fontWeight).
    pub named: Vec<DesignToken>,
    /// Optional `--spacing` base unit.
    pub spacing_base: Option<SpacingBase>,
}

/// Input to [`build_token_set`].
#[derive(Debug, Clone, Copy, Default)]
pub struct BuildTokenSetInput<'a> {
    /// Optional `DESIGN.md` tokens.
    pub design_md: &'a [DesignMdTokenWire],
    /// Optional root CSS variables.
    pub css_vars: &'a [AppCssVar],
    /// Optional page scan groups.
    pub groups: &'a [ScanGroup],
    /// Optional root font size in px (defaults to 16).
    pub root_font_size: Option<f64>,
}

/// Result of judging a single length or colour against a [`TokenScale`].
#[derive(Debug, Clone, PartialEq)]
pub enum Judgement {
    /// On scale (with the matched token, if any; `None` for always-on values or empty scale).
    On {
        /// Matched token, if matched against an entry.
        token: Option<DesignToken>,
    },
    /// Off scale.
    Off {
        /// Nearest token on the scale.
        nearest: Option<DesignToken>,
        /// True when a translucent colour was compared on RGB alone.
        transparent: bool,
    },
}

impl Judgement {
    /// Whether the value is on scale.
    pub fn is_on(&self) -> bool {
        matches!(self, Self::On { .. })
    }
}

/// Nearest token summary attached to an off-scale row judgement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OffScaleNearest {
    /// Nearest token name.
    pub name: String,
    /// Nearest token display text.
    pub text: String,
}

/// Details for an off-scale inspector row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OffScaleInfo {
    /// Which scale class was violated.
    pub scale: TokenClass,
    /// Source of that scale.
    pub source: TokenSource,
    /// Nearest token on the scale, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nearest: Option<OffScaleNearest>,
    /// Set to `Some(true)` for a translucent colour compared without alpha.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transparent: Option<bool>,
}

/// Inspector row identifier (`InspectRow`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum InspectRow {
    /// `fontFamily`
    #[serde(rename = "fontFamily")]
    FontFamily,
    /// `fontWeight`
    #[serde(rename = "fontWeight")]
    FontWeight,
    /// `fontSize`
    #[serde(rename = "fontSize")]
    FontSize,
    /// `lineHeight`
    #[serde(rename = "lineHeight")]
    LineHeight,
    /// `padding.0`
    #[serde(rename = "padding.0")]
    Padding0,
    /// `padding.1`
    #[serde(rename = "padding.1")]
    Padding1,
    /// `padding.2`
    #[serde(rename = "padding.2")]
    Padding2,
    /// `padding.3`
    #[serde(rename = "padding.3")]
    Padding3,
    /// `gap.row`
    #[serde(rename = "gap.row")]
    GapRow,
    /// `gap.column`
    #[serde(rename = "gap.column")]
    GapColumn,
    /// `radius.0`
    #[serde(rename = "radius.0")]
    Radius0,
    /// `radius.1`
    #[serde(rename = "radius.1")]
    Radius1,
    /// `radius.2`
    #[serde(rename = "radius.2")]
    Radius2,
    /// `radius.3`
    #[serde(rename = "radius.3")]
    Radius3,
    /// `color`
    #[serde(rename = "color")]
    Color,
    /// `background`
    #[serde(rename = "background")]
    Background,
}

impl InspectRow {
    /// Wire string representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FontFamily => "fontFamily",
            Self::FontWeight => "fontWeight",
            Self::FontSize => "fontSize",
            Self::LineHeight => "lineHeight",
            Self::Padding0 => "padding.0",
            Self::Padding1 => "padding.1",
            Self::Padding2 => "padding.2",
            Self::Padding3 => "padding.3",
            Self::GapRow => "gap.row",
            Self::GapColumn => "gap.column",
            Self::Radius0 => "radius.0",
            Self::Radius1 => "radius.1",
            Self::Radius2 => "radius.2",
            Self::Radius3 => "radius.3",
            Self::Color => "color",
            Self::Background => "background",
        }
    }
}

/// Judgement attached to one inspector row (`InspectRowJudgement`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectRowJudgement {
    /// Row identifier.
    pub row: InspectRow,
    /// Matched token name when on scale.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// Off-scale explanation when off scale.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub off_scale: Option<OffScaleInfo>,
}

/// CIE Lab (D65) colour triple.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lab {
    /// Lightness `L*`.
    pub l: f64,
    /// Green-red axis `a*`.
    pub a: f64,
    /// Blue-yellow axis `b*`.
    pub b: f64,
}

fn round2(value: f64) -> f64 {
    let r = js_round(value * 100.0) / 100.0;
    if r == 0.0 { 0.0 } else { r }
}

fn px_text(px: f64) -> String {
    format!("{}px", js_number_to_string(round2(px)))
}

// --- Colour ----------------------------------------------------------------

fn hex2(value: f64) -> String {
    let clamped = js_round(value).clamp(0.0, 255.0) as u8;
    format!("{clamped:02x}")
}

fn hex_of(r: f64, g: f64, b: f64, alpha: f64) -> String {
    let base = format!("#{}{}{}", hex2(r), hex2(g), hex2(b));
    if alpha >= 1.0 { base } else { format!("{base}{}", hex2(alpha * 255.0)) }
}

fn is_unsigned_decimal(s: &str) -> bool {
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

fn is_signed_decimal(s: &str) -> bool {
    let rest = s.strip_prefix('-').unwrap_or(s);
    is_unsigned_decimal(rest)
}

fn hue_of(token: &str) -> Option<f64> {
    let num_str = token.strip_suffix("deg").unwrap_or(token);
    if !is_signed_decimal(num_str) {
        return None;
    }
    let value: f64 = num_str.parse().ok()?;
    value.is_finite().then_some(((value % 360.0) + 360.0) % 360.0)
}

fn percent_of(token: &str) -> Option<f64> {
    let num_str = token.strip_suffix('%')?;
    if !is_unsigned_decimal(num_str) {
        return None;
    }
    let value: f64 = num_str.parse().ok()?;
    (0.0..=100.0).contains(&value).then_some(value / 100.0)
}

fn alpha_of(token: Option<&str>) -> Option<f64> {
    let Some(token) = token else {
        return Some(1.0);
    };
    let value = if let Some(num_str) = token.strip_suffix('%') {
        if !is_unsigned_decimal(num_str) {
            return None;
        }
        num_str.parse::<f64>().ok()? / 100.0
    } else if is_signed_decimal(token) {
        token.parse::<f64>().ok()?
    } else {
        return None;
    };
    (value.is_finite() && (0.0..=1.0).contains(&value)).then_some(value)
}

fn hsl_to_hex(h: f64, s: f64, l: f64, alpha: f64) -> String {
    let f = |n: f64| {
        let k = (n + h / 30.0) % 12.0;
        let a = s * l.min(1.0 - l);
        l - a * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
    };
    hex_of(f(0.0) * 255.0, f(8.0) * 255.0, f(4.0) * 255.0, alpha)
}

fn hsl_parts(parts: &[&str], alpha: Option<&str>) -> Option<String> {
    if parts.len() != 3 {
        return None;
    }
    let h = hue_of(parts[0])?;
    let s = percent_of(parts[1])?;
    let l = percent_of(parts[2])?;
    let a = alpha_of(alpha)?;
    Some(hsl_to_hex(h, s, l, a))
}

fn hsl_function(text: &str) -> Option<String> {
    let rest = text.strip_prefix("hsla(").or_else(|| text.strip_prefix("hsl("))?.strip_suffix(')')?;
    let inner = rest.trim_matches(is_js_whitespace);
    if inner.contains(',') {
        let parts: Vec<&str> = inner.split(',').map(|p| p.trim_matches(is_js_whitespace)).collect();
        if parts.len() != 3 && parts.len() != 4 {
            return None;
        }
        return hsl_parts(&parts[..3], parts.get(3).copied());
    }
    let mut slash = inner.split('/').map(|p| p.trim_matches(is_js_whitespace));
    let main = slash.next()?;
    let alpha = slash.next();
    if slash.next().is_some() || main.is_empty() || alpha == Some("") {
        return None;
    }
    let parts: Vec<&str> = main.split(is_js_whitespace).filter(|p| !p.is_empty()).collect();
    hsl_parts(&parts, alpha)
}

fn hex_color(text: &str) -> Option<String> {
    let raw = text.strip_prefix('#')?;
    if !(3..=8).contains(&raw.len()) || !raw.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    let mut digits = if raw.len() == 3 || raw.len() == 4 {
        let mut expanded = String::with_capacity(raw.len() * 2);
        for ch in raw.chars() {
            expanded.push(ch);
            expanded.push(ch);
        }
        expanded
    } else {
        raw.to_owned()
    };
    if digits.len() != 6 && digits.len() != 8 {
        return None;
    }
    if digits.len() == 8 && digits.ends_with("ff") {
        digits.truncate(6);
    }
    Some(format!("#{digits}"))
}

/// A token's colour as `#rrggbb`, or `#rrggbbaa` below full alpha: hex of every length,
/// `hsl()`/`hsla()` in comma and space syntax, shadcn's bare `H S% L%` channels, and
/// `css_color_to_hex` for the rest. `None` for anything else, out-of-range channels, and inputs
/// over 200 UTF-16 code units.
pub fn token_color_to_hex(value: &str) -> Option<String> {
    if utf16_len(value) > 200 {
        return None;
    }
    let text = value.trim_matches(is_js_whitespace).to_lowercase();
    if text.is_empty() {
        return None;
    }
    if text.starts_with('#') {
        return hex_color(&text);
    }
    if text.starts_with("hsl") {
        return hsl_function(&text);
    }
    if text.as_bytes().first().is_some_and(|b| b.is_ascii_digit() || *b == b'.' || *b == b'-') {
        let mut slash = text.split('/').map(|p| p.trim_matches(is_js_whitespace));
        let main = slash.next()?;
        let alpha = slash.next();
        if slash.next().is_some() || main.is_empty() || alpha == Some("") {
            return None;
        }
        let parts: Vec<&str> = main.split(is_js_whitespace).filter(|p| !p.is_empty()).collect();
        return hsl_parts(&parts, alpha);
    }
    css_color_to_hex(&text)
}

fn rgb_of(hex: &str) -> Option<(u8, u8, u8, f64)> {
    let raw = hex.strip_prefix('#')?;
    if raw.len() != 6 && raw.len() != 8 {
        return None;
    }
    if !raw.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    let r = u8::from_str_radix(&raw[0..2], 16).ok()?;
    let g = u8::from_str_radix(&raw[2..4], 16).ok()?;
    let b = u8::from_str_radix(&raw[4..6], 16).ok()?;
    let a = if raw.len() == 8 { f64::from(u8::from_str_radix(&raw[6..8], 16).ok()?) / 255.0 } else { 1.0 };
    Some((r, g, b, a))
}

fn alpha_zero(hex: &str) -> bool {
    rgb_of(hex).is_some_and(|(_, _, _, a)| a == 0.0)
}

fn linear(channel: u8) -> f64 {
    let c = f64::from(channel) / 255.0;
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

const WHITE_X: f64 = 0.95047;
const WHITE_Y: f64 = 1.0;
const WHITE_Z: f64 = 1.08883;

fn lab_f(t: f64) -> f64 {
    const EPSILON: f64 = 216.0 / 24389.0;
    const KAPPA: f64 = 24389.0 / 27.0;
    if t > EPSILON { t.cbrt() } else { (KAPPA * t + 16.0) / 116.0 }
}

/// CIE Lab (D65) of an sRGB hex colour; any alpha is ignored. `None` for anything but `#rrggbb(aa)`.
pub fn hex_to_lab(hex: &str) -> Option<Lab> {
    let lower = hex.to_lowercase();
    let (r, g, b, _) = rgb_of(&lower)?;
    let r = linear(r);
    let g = linear(g);
    let b = linear(b);
    let x = 0.412_456_4 * r + 0.357_576_1 * g + 0.180_437_5 * b;
    let y = 0.212_672_9 * r + 0.715_152_2 * g + 0.072_175 * b;
    let z = 0.019_333_9 * r + 0.119_192 * g + 0.950_304_1 * b;
    let fx = lab_f(x / WHITE_X);
    let fy = lab_f(y / WHITE_Y);
    let fz = lab_f(z / WHITE_Z);
    Some(Lab { l: 116.0 * fy - 16.0, a: 500.0 * (fx - fy), b: 200.0 * (fy - fz) })
}

const DEG: f64 = std::f64::consts::PI / 180.0;

/// CIEDE2000 (CIE 142-2001), with `kL = kC = kH = 1`.
pub fn delta_e_2000_lab(one: Lab, two: Lab) -> f64 {
    let (l1, a1, b1) = (one.l, one.a, one.b);
    let (l2, a2, b2) = (two.l, two.a, two.b);
    let c1 = a1.hypot(b1);
    let c2 = a2.hypot(b2);
    let c_bar = (c1 + c2) / 2.0;
    let c_bar7 = c_bar.powi(7);
    let p25_7 = 25.0_f64.powi(7);
    let g = 0.5 * (1.0 - (c_bar7 / (c_bar7 + p25_7)).sqrt());
    let a1p = (1.0 + g) * a1;
    let a2p = (1.0 + g) * a2;
    let c1p = a1p.hypot(b1);
    let c2p = a2p.hypot(b2);
    let hp = |b: f64, a: f64| -> f64 {
        if b == 0.0 && a == 0.0 {
            return 0.0;
        }
        let angle = b.atan2(a) / DEG;
        if angle >= 0.0 { angle } else { angle + 360.0 }
    };
    let h1p = hp(b1, a1p);
    let h2p = hp(b2, a2p);
    let dlp = l2 - l1;
    let dcp = c2p - c1p;
    let mut dhp = 0.0;
    if c1p * c2p != 0.0 {
        dhp = h2p - h1p;
        if dhp > 180.0 {
            dhp -= 360.0;
        } else if dhp < -180.0 {
            dhp += 360.0;
        }
    }
    let d_hp = 2.0 * (c1p * c2p).sqrt() * ((dhp / 2.0) * DEG).sin();
    let l_barp = (l1 + l2) / 2.0;
    let c_barp = (c1p + c2p) / 2.0;
    let mut h_barp = h1p + h2p;
    if c1p * c2p != 0.0 {
        if (h1p - h2p).abs() <= 180.0 {
            h_barp = (h1p + h2p) / 2.0;
        } else if h1p + h2p < 360.0 {
            h_barp = (h1p + h2p + 360.0) / 2.0;
        } else {
            h_barp = (h1p + h2p - 360.0) / 2.0;
        }
    }
    let t = 1.0 - 0.17 * ((h_barp - 30.0) * DEG).cos()
        + 0.24 * (2.0 * h_barp * DEG).cos()
        + 0.32 * ((3.0 * h_barp + 6.0) * DEG).cos()
        - 0.20 * ((4.0 * h_barp - 63.0) * DEG).cos();
    let d_theta = 30.0 * (-(((h_barp - 275.0) / 25.0).powi(2))).exp();
    let c_barp7 = c_barp.powi(7);
    let rc = 2.0 * (c_barp7 / (c_barp7 + p25_7)).sqrt();
    let l_diff2 = (l_barp - 50.0).powi(2);
    let sl = 1.0 + (0.015 * l_diff2) / (20.0 + l_diff2).sqrt();
    let sc = 1.0 + 0.045 * c_barp;
    let sh = 1.0 + 0.015 * c_barp * t;
    let rt = -(2.0 * d_theta * DEG).sin() * rc;
    let l = dlp / sl;
    let c = dcp / sc;
    let h = d_hp / sh;
    (l * l + c * c + h * h + rt * c * h).sqrt()
}

/// ΔE₀₀ between two hex colours, alpha ignored; `f64::INFINITY` when either doesn't parse.
pub fn delta_e_2000(a: &str, b: &str) -> f64 {
    match (hex_to_lab(a), hex_to_lab(b)) {
        (Some(one), Some(two)) => delta_e_2000_lab(one, two),
        _ => f64::INFINITY,
    }
}

// --- Lengths ----------------------------------------------------------------

/// A single `px`, `rem`, or `em` length, or `0`; `None` otherwise.
pub fn token_length_px(value: Option<&str>, root: f64, em: Option<f64>, negative: bool) -> Option<f64> {
    let text = value?.trim_matches(is_js_whitespace).to_lowercase();
    if text == "0" {
        return Some(0.0);
    }
    let (num_str, unit) = if let Some(n) = text.strip_suffix("px") {
        (n, 1.0)
    } else if let Some(n) = text.strip_suffix("rem") {
        (n, root)
    } else {
        let n = text.strip_suffix("em")?;
        (n, em.unwrap_or(root))
    };
    if !is_signed_decimal(num_str) {
        return None;
    }
    let amount: f64 = num_str.parse().ok()?;
    if !amount.is_finite() || amount.abs() > 100_000.0 || (amount < 0.0 && !negative) {
        return None;
    }
    Some(round2(amount * unit))
}

/// A non-negative unitless number in `0..=100` (e.g. `line-height: 1.5`).
pub fn token_unitless(value: Option<&str>) -> Option<f64> {
    let text = value?.trim_matches(is_js_whitespace);
    if !is_signed_decimal(text) {
        return None;
    }
    let amount: f64 = text.parse().ok()?;
    (amount.is_finite() && (0.0..=100.0).contains(&amount)).then_some(amount)
}

/// First font family from a CSS font stack, unquoted and trimmed.
pub fn token_first_family(value: &str) -> Option<String> {
    let first = value.split(',').next().unwrap_or("").trim_matches(is_js_whitespace);
    let unquoted = if first.len() >= 2
        && ((first.starts_with('"') && first.ends_with('"')) || (first.starts_with('\'') && first.ends_with('\'')))
    {
        &first[1..first.len() - 1]
    } else {
        first
    };
    let trimmed = unquoted.trim_matches(is_js_whitespace);
    if trimmed.is_empty() { None } else { Some(trimmed.to_owned()) }
}

/// Case- and whitespace-normalized key for comparing font family names.
pub fn token_family_key(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut in_ws = false;
    for ch in value.trim_matches(is_js_whitespace).chars() {
        if is_js_whitespace(ch) {
            if !in_ws {
                out.push(' ');
                in_ws = true;
            }
        } else {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            in_ws = false;
        }
    }
    out
}

/// Font weight (`normal` -> 400, `bold` -> 700, or integer `1..=1000`).
pub fn token_weight(value: Option<&str>) -> Option<u32> {
    let text = value?.trim_matches(is_js_whitespace).to_lowercase();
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
    let weight: u32 = text.parse().ok()?;
    (1..=1000).contains(&weight).then_some(weight)
}

/// Clamp `rootFontSize` to `1..=200`, defaulting to `16`.
pub fn clamp_root_font_size(value: Option<f64>) -> f64 {
    match value {
        Some(n) if n.is_finite() && (1.0..=200.0).contains(&n) => n,
        _ => 16.0,
    }
}

// --- DESIGN.md tokens --------------------------------------------------------

/// Sanitize untrusted `DESIGN.md` tokens into single-line strings; drop entries with empty paths.
pub fn clean_design_md_tokens(tokens: &[DesignMdTokenWire]) -> Vec<DesignMdTokenWire> {
    let mut out = Vec::with_capacity(tokens.len());
    for token in tokens {
        let path = page_text_str(&token.path, TokenLimits::VAR_VALUE);
        if path.is_empty() {
            continue;
        }
        let parts = token.parts.as_ref().map(|p| {
            let clean_part = |opt: &Option<String>| {
                opt.as_deref().map(|s| page_text_str(s, TokenLimits::VAR_VALUE)).filter(|s| !s.is_empty())
            };
            DesignMdTypographyPartsWire {
                font_family: clean_part(&p.font_family),
                font_size: clean_part(&p.font_size),
                font_weight: clean_part(&p.font_weight),
                line_height: clean_part(&p.line_height),
                letter_spacing: clean_part(&p.letter_spacing),
            }
        });
        out.push(DesignMdTokenWire {
            path,
            kind: page_text_str(&token.kind, 40),
            value: page_text_str(&token.value, TokenLimits::VAR_VALUE),
            parts,
        });
    }
    out
}

/// `DESIGN.md`'s tokens by path into classes.
pub fn design_md_tokens(tokens: &[DesignMdTokenWire], root_font_size: f64) -> Vec<DesignToken> {
    let base = clamp_root_font_size(Some(root_font_size));
    let mut out = Vec::new();
    for token in clean_design_md_tokens(tokens) {
        let path = &token.path;
        if path.starts_with("colors.") && token.kind == "color" {
            if let Some(hex) = token_color_to_hex(&token.value)
                && !alpha_zero(&hex)
            {
                out.push(DesignToken {
                    name: path.clone(),
                    class: TokenKind::Color,
                    px: None,
                    hex: Some(hex.clone()),
                    text: hex,
                });
            }
        } else if path.starts_with("rounded.") || path.starts_with("spacing.") {
            if let Some(px) = token_length_px(Some(&token.value), base, None, false) {
                let cls = if path.starts_with("rounded.") { TokenKind::Radius } else { TokenKind::Spacing };
                out.push(DesignToken { name: path.clone(), class: cls, px: Some(px), hex: None, text: px_text(px) });
            }
        } else if path.starts_with("typography.")
            && token.kind == "typography"
            && let Some(parts) = &token.parts
        {
            let size = token_length_px(parts.font_size.as_deref(), base, None, false);
            if let Some(sz) = size {
                out.push(DesignToken {
                    name: format!("{path}.fontSize"),
                    class: TokenKind::FontSize,
                    px: Some(sz),
                    hex: None,
                    text: px_text(sz),
                });
            }
            let line_height = if let Some(factor) = token_unitless(parts.line_height.as_deref()) {
                size.map(|sz| round2(factor * sz))
            } else {
                token_length_px(parts.line_height.as_deref(), base, size, false)
            };
            if let Some(lh) = line_height {
                out.push(DesignToken {
                    name: format!("{path}.lineHeight"),
                    class: TokenKind::LineHeight,
                    px: Some(lh),
                    hex: None,
                    text: px_text(lh),
                });
            }
            if let Some(family) = parts.font_family.as_deref().and_then(token_first_family) {
                out.push(DesignToken {
                    name: format!("{path}.fontFamily"),
                    class: TokenKind::FontFamily,
                    px: None,
                    hex: None,
                    text: family,
                });
            }
            if let Some(weight) = token_weight(parts.font_weight.as_deref()) {
                out.push(DesignToken {
                    name: format!("{path}.fontWeight"),
                    class: TokenKind::FontWeight,
                    px: None,
                    hex: None,
                    text: weight.to_string(),
                });
            }
        }
    }
    out
}

// --- CSS variables -----------------------------------------------------------

fn words(name: &str) -> Vec<String> {
    let stripped = name.strip_prefix("--").unwrap_or(name).to_lowercase();
    stripped.split('-').filter(|w| !w.is_empty()).map(str::to_owned).collect()
}

fn has_phrase(name_words: &[String], phrase: &str) -> bool {
    let target: Vec<&str> = phrase.split('-').collect();
    if target.len() > name_words.len() {
        return false;
    }
    for start in 0..=(name_words.len() - target.len()) {
        if target.iter().enumerate().all(|(i, word)| name_words[start + i] == *word) {
            return true;
        }
    }
    false
}

/// Classify a CSS custom property name as a length class, with letter spacing checked first.
pub fn length_class_of(name: &str) -> Option<LengthClass> {
    let name_words = words(name);
    let any = |phrases: &[&str]| phrases.iter().any(|p| has_phrase(&name_words, p));
    if any(&["letter-spacing", "tracking"]) {
        return Some(LengthClass::LetterSpacing);
    }
    if any(&["line-height", "leading"]) {
        return Some(LengthClass::LineHeight);
    }
    if any(&["font-size", "text", "fs"]) {
        return Some(LengthClass::FontSize);
    }
    if any(&["radius", "rounded"]) {
        return Some(LengthClass::Radius);
    }
    if any(&["spacing", "space", "gap", "gutter"]) {
        return Some(LengthClass::Spacing);
    }
    None
}

/// Classify root CSS variables into colour/length tokens, named typography tokens, and `--spacing` base.
pub fn classify_css_vars(vars: &[AppCssVar], root_font_size: f64) -> ClassifiedCssVars {
    let base = clamp_root_font_size(Some(root_font_size));
    let mut tokens = Vec::new();
    let mut named = Vec::new();
    let mut spacing_base = None;

    for var in vars {
        if let Some(hex) = token_color_to_hex(&var.value) {
            if !alpha_zero(&hex) {
                tokens.push(DesignToken {
                    name: var.name.clone(),
                    class: TokenKind::Color,
                    px: None,
                    hex: Some(hex.clone()),
                    text: hex,
                });
            }
            continue;
        }
        let name_words = words(&var.name);
        if let Some(px) = token_length_px(Some(&var.value), base, None, false) {
            if var.name == "--spacing" {
                if px > 0.0 {
                    spacing_base = Some(SpacingBase { name: var.name.clone(), px });
                }
                continue;
            }
            if let Some(cls) = length_class_of(&var.name) {
                let kind = match cls {
                    LengthClass::Radius => Some(TokenKind::Radius),
                    LengthClass::Spacing => Some(TokenKind::Spacing),
                    LengthClass::FontSize => Some(TokenKind::FontSize),
                    LengthClass::LineHeight => Some(TokenKind::LineHeight),
                    LengthClass::LetterSpacing => None,
                };
                if let Some(kind) = kind {
                    tokens.push(DesignToken {
                        name: var.name.clone(),
                        class: kind,
                        px: Some(px),
                        hex: None,
                        text: px_text(px),
                    });
                }
            }
            continue;
        }
        if name_words.first().map(String::as_str) == Some("font") && has_phrase(&name_words, "font-weight") {
            if let Some(weight) = token_weight(Some(&var.value)) {
                named.push(DesignToken {
                    name: var.name.clone(),
                    class: TokenKind::FontWeight,
                    px: None,
                    hex: None,
                    text: weight.to_string(),
                });
            }
            continue;
        }
        if name_words.first().map(String::as_str) == Some("font")
            && length_class_of(&var.name).is_none()
            && let Some(family) = token_first_family(&var.value)
            && !family.as_bytes().first().is_some_and(|b| b.is_ascii_digit() || *b == b'.')
        {
            named.push(DesignToken {
                name: var.name.clone(),
                class: TokenKind::FontFamily,
                px: None,
                hex: None,
                text: family,
            });
        }
    }

    ClassifiedCssVars { tokens, named, spacing_base }
}

// --- The frequency scale -----------------------------------------------------

/// A computed `<n>px` value, or `None`.
pub fn scan_px(value: &str) -> Option<f64> {
    let text = value.trim_matches(is_js_whitespace).to_lowercase();
    if text.ends_with("px") { token_length_px(Some(&text), 16.0, None, false) } else { None }
}

/// True for a value that is always on scale (`0`, `normal`, `>= 999px` radius, alpha-0 colour).
pub fn always_on_scan_value(property: ScanProperty, value: &str) -> bool {
    let cls = property.token_class();
    let text = value.trim_matches(is_js_whitespace).to_lowercase();
    if cls == TokenClass::Color {
        return token_color_to_hex(&text).is_some_and(|hex| alpha_zero(&hex));
    }
    if text == "normal" {
        return true;
    }
    let px = token_length_px(Some(&text), 16.0, None, false);
    px == Some(0.0) || (cls == TokenClass::Radius && px.is_some_and(|v| v >= TokenLimits::PILL_RADIUS_PX))
}

#[derive(Clone)]
struct UseEntry {
    px: Option<f64>,
    hex: Option<String>,
    count: u64,
}

fn scan_value(property: ScanProperty, value: &str) -> Option<(Option<f64>, Option<String>)> {
    let cls = property.token_class();
    if cls == TokenClass::Color {
        let hex = token_color_to_hex(value)?;
        if alpha_zero(&hex) {
            return None;
        }
        return Some((None, Some(hex[..7].to_owned())));
    }
    let px = scan_px(value)?;
    if px == 0.0 {
        return None;
    }
    if cls == TokenClass::Radius && px >= TokenLimits::PILL_RADIUS_PX {
        return None;
    }
    Some((Some(px), None))
}

/// Per-class frequency scales returned by [`frequency_scale`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FrequencyScales {
    /// Colour scale tokens.
    pub color: Vec<DesignToken>,
    /// Radius scale tokens.
    pub radius: Vec<DesignToken>,
    /// Spacing scale tokens.
    pub spacing: Vec<DesignToken>,
    /// Font size scale tokens.
    pub font_size: Vec<DesignToken>,
    /// Line height scale tokens.
    pub line_height: Vec<DesignToken>,
}

impl FrequencyScales {
    /// Get tokens for a class.
    pub fn get(&self, cls: TokenClass) -> &[DesignToken] {
        match cls {
            TokenClass::Color => &self.color,
            TokenClass::Radius => &self.radius,
            TokenClass::Spacing => &self.spacing,
            TokenClass::FontSize => &self.font_size,
            TokenClass::LineHeight => &self.line_height,
        }
    }
}

/// The most-used values per class: 80% of uses or the class's cap, never a single use unless the
/// class has under 5 uses.
pub fn frequency_scale(groups: &[ScanGroup]) -> FrequencyScales {
    let mut uses: HashMap<TokenClass, HashMap<String, UseEntry>> =
        TOKEN_CLASSES.into_iter().map(|c| (c, HashMap::new())).collect();

    for group in groups {
        if group.count < 1 {
            continue;
        }
        let Some((px, hex)) = scan_value(group.property, &group.value) else {
            continue;
        };
        let cls = group.property.token_class();
        let key = match (&hex, px) {
            (Some(h), _) => h.clone(),
            (None, Some(p)) => js_number_to_string(p),
            (None, None) => continue,
        };
        if let Some(bucket) = uses.get_mut(&cls) {
            let entry = bucket.entry(key).or_insert(UseEntry { px, hex, count: 0 });
            entry.count = entry.count.saturating_add(group.count);
        }
    }

    let build_for = |cls: TokenClass| -> Vec<DesignToken> {
        let mut list: Vec<UseEntry> = uses.get(&cls).map(|m| m.values().cloned().collect()).unwrap_or_default();
        list.sort_by(|a, b| {
            b.count.cmp(&a.count).then_with(|| match (a.px, b.px) {
                (Some(ap), Some(bp)) => ap.total_cmp(&bp),
                _ => a.hex.as_deref().unwrap_or("").cmp(b.hex.as_deref().unwrap_or("")),
            })
        });
        let total: u64 = list.iter().map(|u| u.count).sum();
        let few = total < 5;
        let cap = cls.frequency_cap();
        let mut tokens = Vec::new();
        let mut covered: u64 = 0;
        for entry in list {
            if tokens.len() >= cap {
                break;
            }
            if !few && (covered as f64) >= TokenLimits::FREQUENCY_COVER * (total as f64) {
                break;
            }
            if !few && entry.count < 2 {
                break;
            }
            if let Some(hex) = entry.hex {
                tokens.push(DesignToken {
                    name: format!("used {}×", entry.count),
                    class: cls.into(),
                    px: None,
                    hex: Some(hex.clone()),
                    text: hex,
                });
            } else if let Some(px) = entry.px {
                tokens.push(DesignToken {
                    name: format!("used {}×", entry.count),
                    class: cls.into(),
                    px: Some(px),
                    hex: None,
                    text: px_text(px),
                });
            }
            covered = covered.saturating_add(entry.count);
        }
        tokens
    };

    FrequencyScales {
        color: build_for(TokenClass::Color),
        radius: build_for(TokenClass::Radius),
        spacing: build_for(TokenClass::Spacing),
        font_size: build_for(TokenClass::FontSize),
        line_height: build_for(TokenClass::LineHeight),
    }
}

// --- The set -----------------------------------------------------------------

/// Build a [`TokenSet`]: each class takes its first source with tokens (`DESIGN.md`, then CSS
/// variables, then most-used scan values).
pub fn build_token_set(input: BuildTokenSetInput<'_>) -> TokenSet {
    let root_font_size = clamp_root_font_size(input.root_font_size);
    let from_design = design_md_tokens(input.design_md, root_font_size);
    let from_vars = classify_css_vars(input.css_vars, root_font_size);
    let frequency = (!input.groups.is_empty()).then(|| frequency_scale(input.groups));

    let build_scale = |cls: TokenClass| -> TokenScale {
        let kind: TokenKind = cls.into();
        let design: Vec<DesignToken> = from_design.iter().filter(|t| t.class == kind).cloned().collect();
        let vars: Vec<DesignToken> = from_vars.tokens.iter().filter(|t| t.class == kind).cloned().collect();
        let base = if cls == TokenClass::Spacing { from_vars.spacing_base.clone() } else { None };
        if !design.is_empty() {
            TokenScale { class: cls, source: TokenSource::DesignMd, tokens: design, spacing_base: None }
        } else if !vars.is_empty() || base.is_some() {
            TokenScale { class: cls, source: TokenSource::CssVars, tokens: vars, spacing_base: base }
        } else if let Some(freq) = frequency.as_ref().map(|f| f.get(cls)).filter(|t| !t.is_empty()) {
            TokenScale { class: cls, source: TokenSource::Frequency, tokens: freq.to_vec(), spacing_base: None }
        } else {
            TokenScale { class: cls, source: TokenSource::None, tokens: Vec::new(), spacing_base: None }
        }
    };

    let scales = TokenScales {
        color: build_scale(TokenClass::Color),
        radius: build_scale(TokenClass::Radius),
        spacing: build_scale(TokenClass::Spacing),
        font_size: build_scale(TokenClass::FontSize),
        line_height: build_scale(TokenClass::LineHeight),
    };

    let mut named: Vec<DesignToken> =
        from_design.into_iter().filter(|t| matches!(t.class, TokenKind::FontFamily | TokenKind::FontWeight)).collect();
    named.extend(from_vars.named);

    TokenSet { scales, named, root_font_size }
}

// --- Judging -----------------------------------------------------------------

fn base_token(scale: &TokenScale, base: &SpacingBase, n: u32) -> DesignToken {
    let px = round2(f64::from(n) * base.px);
    DesignToken {
        name: format!("{} × {n}", base.name),
        class: scale.class.into(),
        px: Some(px),
        hex: None,
        text: px_text(px),
    }
}

/// Judge a length against a scale: within `0.5 px` of a token (or a `--spacing` multiple) is on;
/// `0` and pills (`>= 999 px` radius) are always on.
pub fn judge_length(value: f64, scale: &TokenScale) -> Judgement {
    if !value.is_finite() || value == 0.0 {
        return Judgement::On { token: None };
    }
    if scale.class == TokenClass::Radius && value >= TokenLimits::PILL_RADIUS_PX {
        return Judgement::On { token: None };
    }
    let mut candidates: Vec<DesignToken> = scale.tokens.iter().filter(|t| t.px.is_some()).cloned().collect();
    if let Some(base) = &scale.spacing_base
        && base.px > 0.0
    {
        let ratio = value / base.px;
        let n = (ratio - 0.5).ceil().clamp(1.0, f64::from(TokenLimits::SPACING_BASE_MAX)) as u32;
        candidates.push(base_token(scale, base, n));
    }
    let mut iter = candidates.into_iter();
    let Some(mut nearest) = iter.next() else {
        return Judgement::On { token: None };
    };
    let mut distance = (value - nearest.px.unwrap_or(0.0)).abs();
    for token in iter {
        let next = (value - token.px.unwrap_or(0.0)).abs();
        if next < distance {
            nearest = token;
            distance = next;
        }
    }
    if distance <= TokenLimits::LENGTH_TOLERANCE_PX {
        Judgement::On { token: Some(nearest) }
    } else {
        Judgement::Off { nearest: Some(nearest), transparent: false }
    }
}

/// Judge a colour against a scale by ΔE₀₀ (`<= 2` is on); a translucent colour is compared on RGB
/// alone, and a transparent one is always on.
pub fn judge_color(hex: &str, scale: &TokenScale) -> Judgement {
    let lower = hex.to_lowercase();
    let Some((_, _, _, alpha)) = rgb_of(&lower) else {
        return Judgement::On { token: None };
    };
    if alpha == 0.0 {
        return Judgement::On { token: None };
    }
    let mut iter = scale.tokens.iter().filter(|t| t.hex.is_some());
    let Some(mut nearest) = iter.next() else {
        return Judgement::On { token: None };
    };
    let opaque = &lower[..7];
    fn token_opaque(t: &DesignToken) -> &str {
        t.hex.as_deref().map(|h| if h.len() >= 7 { &h[..7] } else { h }).unwrap_or("")
    }
    let mut distance = delta_e_2000(opaque, token_opaque(nearest));
    for token in iter {
        let next = delta_e_2000(opaque, token_opaque(token));
        if next < distance {
            nearest = token;
            distance = next;
        }
    }
    if distance <= TokenLimits::DELTA_E {
        Judgement::On { token: Some(nearest.clone()) }
    } else {
        Judgement::Off { nearest: Some(nearest.clone()), transparent: alpha < 1.0 }
    }
}

fn row_judgement(row: InspectRow, judgement: Judgement, scale: &TokenScale) -> Option<InspectRowJudgement> {
    match judgement {
        Judgement::On { token } => token.map(|t| InspectRowJudgement { row, token: Some(t.name), off_scale: None }),
        Judgement::Off { nearest, transparent } => Some(InspectRowJudgement {
            row,
            token: None,
            off_scale: Some(OffScaleInfo {
                scale: scale.class,
                source: scale.source,
                nearest: nearest.map(|n| OffScaleNearest { name: n.name, text: n.text }),
                transparent: transparent.then_some(true),
            }),
        }),
    }
}

fn is_flex_or_grid(display: Option<&str>) -> bool {
    let Some(display) = display else {
        return false;
    };
    display == "flex" || display == "grid" || display.ends_with("-flex") || display.ends_with("-grid")
}

/// The inspector's row labels for one element: colour and type only with `own_text`, gaps only for
/// flex and grid.
pub fn judge_inspect_values(
    values: &DesignInspectValues,
    set: &TokenSet,
    own_text: bool,
    display: Option<&str>,
) -> Vec<InspectRowJudgement> {
    let mut out = Vec::new();
    let px_of = |v: Option<InspectPxOrNormal>| match v {
        Some(InspectPxOrNormal::Px(n)) => Some(n),
        _ => None,
    };

    if let Some(family) = values.font.family.as_deref().map(token_family_key)
        && let Some(token) =
            set.named.iter().find(|t| t.class == TokenKind::FontFamily && token_family_key(&t.text) == family)
    {
        out.push(InspectRowJudgement { row: InspectRow::FontFamily, token: Some(token.name.clone()), off_scale: None });
    }
    if let Some(weight) = values.font.weight
        && let Some(token) =
            set.named.iter().find(|t| t.class == TokenKind::FontWeight && t.text.parse::<u32>().ok() == Some(weight))
    {
        out.push(InspectRowJudgement { row: InspectRow::FontWeight, token: Some(token.name.clone()), off_scale: None });
    }
    let mut push_len = |row: InspectRow, value: Option<f64>, cls: TokenClass| {
        if let Some(v) = value {
            let scale = set.scales.get(cls);
            if let Some(j) = row_judgement(row, judge_length(v, scale), scale) {
                out.push(j);
            }
        }
    };
    if own_text {
        push_len(InspectRow::FontSize, values.font.size, TokenClass::FontSize);
        push_len(InspectRow::LineHeight, px_of(values.font.line_height), TokenClass::LineHeight);
    }
    let padding_rows = [InspectRow::Padding0, InspectRow::Padding1, InspectRow::Padding2, InspectRow::Padding3];
    for (row, value) in padding_rows.into_iter().zip(values.box_model.padding) {
        push_len(row, value, TokenClass::Spacing);
    }
    if is_flex_or_grid(display.or(values.box_model.display.as_deref())) {
        push_len(InspectRow::GapRow, px_of(values.box_model.gap.row), TokenClass::Spacing);
        push_len(InspectRow::GapColumn, px_of(values.box_model.gap.column), TokenClass::Spacing);
    }
    let radius_rows = [InspectRow::Radius0, InspectRow::Radius1, InspectRow::Radius2, InspectRow::Radius3];
    for (row, value) in radius_rows.into_iter().zip(values.radius) {
        push_len(row, value, TokenClass::Radius);
    }
    drop(push_len);
    if own_text
        && let Some(color) = values.color.as_deref()
        && let Some(j) = row_judgement(InspectRow::Color, judge_color(color, &set.scales.color), &set.scales.color)
    {
        out.push(j);
    }
    if let Some(bg) = values.background.as_deref()
        && let Some(j) = row_judgement(InspectRow::Background, judge_color(bg, &set.scales.color), &set.scales.color)
    {
        out.push(j);
    }
    out
}

/// One line naming each source once with its classes:
/// `"Tokens: DESIGN.md (colours, type), CSS variables (spacing)"`.
pub fn token_sources_line(set: &TokenSet) -> String {
    let mut groups: HashMap<TokenSource, Vec<&'static str>> = HashMap::new();
    let mut add = |source: TokenSource, label: &'static str| {
        if source != TokenSource::None {
            groups.entry(source).or_default().push(label);
        }
    };
    add(set.scales.color.source, "colours");
    if set.scales.font_size.source == set.scales.line_height.source {
        add(set.scales.font_size.source, "type");
    } else {
        add(set.scales.font_size.source, "font sizes");
        add(set.scales.line_height.source, "line heights");
    }
    add(set.scales.spacing.source, "spacing");
    add(set.scales.radius.source, "radii");
    if groups.is_empty() {
        return "Tokens: none found".to_owned();
    }
    let order = [TokenSource::DesignMd, TokenSource::CssVars, TokenSource::Frequency];
    let parts: Vec<String> = order
        .into_iter()
        .filter_map(|source| {
            let list = groups.get(&source)?;
            let label = source.label()?;
            Some(format!("{label} ({})", list.join(", ")))
        })
        .collect();
    format!("Tokens: {}", parts.join(", "))
}

/// `"Not on the spacing scale from DESIGN.md. Nearest: spacing.md (16px)."`
pub fn off_scale_description(off_scale: &OffScaleInfo) -> String {
    let source = match off_scale.source.label() {
        Some(label) => format!(" from {label}"),
        None => String::new(),
    };
    let nearest = match &off_scale.nearest {
        Some(n) => format!(" Nearest: {} ({}).", n.name, n.text),
        None => String::new(),
    };
    let transparent = if off_scale.transparent == Some(true) { " Compared without its transparency." } else { "" };
    format!("Not on the {} scale{source}.{nearest}{transparent}", off_scale.scale.words())
}
