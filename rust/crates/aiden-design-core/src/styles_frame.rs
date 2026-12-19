//! The Styles frame's view model (`renderer/shared/design-canvas/styles-frame.ts`): what the frame
//! draws from a `designCanvas:designSystem` reply, and from a live app's root CSS variables when
//! there is no `DESIGN.md`.

use std::collections::HashSet;

use aiden_core::utf16_len;
use aiden_json::Value;
use aiden_shared::js::is_js_whitespace;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::component_card_id::{is_component_canvas_file, is_component_export_name};
use crate::design_tokens::{
    AppCssVar, TokenClass, TokenKind, classify_css_vars, token_color_to_hex, token_length_px, token_unitless,
    token_weight,
};
use crate::unicode_prefix::{js_round, slice_utf16_floor};

/// Prose block kind (`"p"` or `"li"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StylesProseBlockType {
    /// Paragraph.
    P,
    /// List item.
    Li,
}

/// One bounded prose block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StylesProseBlock {
    /// Block type.
    #[serde(rename = "type")]
    pub block_type: StylesProseBlockType,
    /// Plain text content.
    pub text: String,
}

/// Component ref status (`"ok" | "missing" | "unreadable"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StylesComponentRefStatus {
    /// File and export exist.
    Ok,
    /// File or export missing.
    Missing,
    /// File could not be read.
    Unreadable,
}

/// One colour swatch in the Styles frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StylesColor {
    /// Token path or CSS variable name.
    pub token: String,
    /// Normalized `#rrggbb` or `#rrggbbaa` hex.
    pub hex: String,
    /// True when the hex includes an alpha byte (`#rrggbbaa`, length 9).
    pub alpha: bool,
}

/// Light/dark scheme colour pair row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StylesColorSchemeRow {
    /// Shared colour name after `colors.light.` / `colors.dark.`.
    pub name: String,
    /// Light mode swatch, if present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub light: Option<StylesColor>,
    /// Dark mode swatch, if present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dark: Option<StylesColor>,
}

/// Colours section of [`StylesModel`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct StylesColors {
    /// Base (non-scheme) colour swatches in file order.
    pub base: Vec<StylesColor>,
    /// Paired light/dark colour rows in first-seen order.
    pub schemes: Vec<StylesColorSchemeRow>,
}

/// Validated font-family state for a typography level.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum StylesFontFamily {
    /// Safe to set as CSS `font-family`.
    Ok {
        /// Double-quoted / bare-generic CSS string.
        css: String,
        /// Unquoted first family name.
        first: String,
    },
    /// Rejected because it contained disallowed characters or exceeded limits.
    Refused,
    /// Absent or blank.
    None,
}

/// Clamped drawing lengths for a typography level.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StylesTypePx {
    /// Clamped font size (6..=96 px).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<f64>,
    /// Clamped line height (0..=192 px).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line_height: Option<f64>,
    /// Clamped letter spacing (-48..=48 px).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub letter_spacing: Option<f64>,
}

/// One typography level in [`StylesModel`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StylesTypeLevel {
    /// Token path.
    pub token: String,
    /// Font family validation result.
    pub family: StylesFontFamily,
    /// Clamped drawing lengths.
    pub px: StylesTypePx,
    /// Parsed numeric weight string (`"1"`..=`"1000"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weight: Option<String>,
    /// Raw file text value.
    pub text: String,
}

/// One rounded or spacing length row in [`StylesModel`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StylesLengthRow {
    /// Token path.
    pub token: String,
    /// Clamped drawing px, or `None` when non-numeric (`auto`, `calc(...)`).
    pub px: Option<f64>,
    /// Raw value text.
    pub text: String,
}

/// One property of a `DESIGN.md` component entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StylesComponentProperty {
    /// Property name.
    pub name: String,
    /// Kind (`color`, `dimension`, `unresolved`, ...).
    pub kind: String,
    /// Raw value string.
    pub value: String,
    /// Parsed hex colour when `kind == "color"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hex: Option<String>,
}

/// One component entry in [`StylesModel`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StylesComponent {
    /// Component name.
    pub name: String,
    /// Component properties.
    pub properties: Vec<StylesComponentProperty>,
}

/// One validated component canvas reference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StylesComponentRef {
    /// App-relative `*.canvas.{tsx,jsx}` path.
    pub file: String,
    /// Optional exported component identifier.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub export_name: Option<String>,
    /// Optional component display name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub component_name: Option<String>,
    /// Availability status.
    pub status: StylesComponentRefStatus,
}

/// Prose section of [`StylesModel`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StylesProse {
    /// Overview paragraphs / list items.
    pub overview: Vec<StylesProseBlock>,
    /// Do's and Don'ts paragraphs / list items.
    pub dos_and_donts: Vec<StylesProseBlock>,
}

/// Severity of a `DESIGN.md` lint finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StylesFindingSeverity {
    /// Error.
    Error,
    /// Warning.
    Warning,
    /// Info (also fallback for unknown severities).
    Info,
}

/// One lint finding in [`StylesModel`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StylesFinding {
    /// Finding severity.
    pub severity: StylesFindingSeverity,
    /// Optional rule name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule: Option<String>,
    /// Optional token path.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Finding message.
    pub message: String,
}

/// Full view model drawn by the Styles frame.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StylesModel {
    /// Base and scheme colours.
    pub colors: StylesColors,
    /// Typography levels.
    #[serde(rename = "type")]
    pub type_levels: Vec<StylesTypeLevel>,
    /// Rounded (radius) tokens.
    pub rounded: Vec<StylesLengthRow>,
    /// Spacing tokens.
    pub spacing: Vec<StylesLengthRow>,
    /// Component specs.
    pub components: Vec<StylesComponent>,
    /// Validated component canvas file references.
    pub component_refs: Vec<StylesComponentRef>,
    /// Overview and Do's & Don'ts prose.
    pub prose: StylesProse,
    /// Lint findings.
    pub findings: Vec<StylesFinding>,
}

/// Length entry in [`CssVarSnapshot`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CssVarLength {
    /// CSS variable name (or `"unit"` for `--spacing`).
    pub name: String,
    /// Token class (`radius`, `spacing`, `fontSize`, `lineHeight`).
    pub class: TokenClass,
    /// Resolved pixel value.
    pub px: f64,
}

/// Font family entry in [`CssVarSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CssVarFont {
    /// CSS variable name.
    pub name: String,
    /// First family name as plain text.
    pub text: String,
}

/// Snapshot of a live app's `:root` CSS variables for a Styles frame without `DESIGN.md`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CssVarSnapshot {
    /// Colour variables.
    pub colors: Vec<StylesColor>,
    /// Length variables plus `--spacing` as `"unit"`.
    pub lengths: Vec<CssVarLength>,
    /// `--font-*` families.
    pub fonts: Vec<CssVarFont>,
    /// Count of weights and unclassified variables.
    pub other: usize,
}

/// Result of [`safe_styles_font_family`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafeFontFamily {
    /// CSS `font-family` string with generics bare and custom families double-quoted.
    pub css: String,
    /// Unquoted family names.
    pub families: Vec<String>,
}

/// Drawing length kind for [`drawn_px`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawnPxKind {
    /// Font size (6..=96 px).
    Size,
    /// Border radius (0..=48 px).
    Radius,
    /// Spacing (0..=480 px).
    Spacing,
}

/// Re-bounding caps (`STYLES_MODEL_LIMITS`).
pub struct StylesModelLimits;

impl StylesModelLimits {
    /// Max tokens.
    pub const TOKENS: usize = 300;
    /// Max generic text field UTF-16 length.
    pub const TEXT: usize = 200;
    /// Max finding message UTF-16 length.
    pub const MESSAGE: usize = 300;
    /// Max findings.
    pub const FINDINGS: usize = 50;
    /// Max components / component refs.
    pub const COMPONENTS: usize = 40;
    /// Max properties per component.
    pub const PROPERTIES: usize = 20;
    /// Max prose blocks per section.
    pub const PROSE_BLOCKS: usize = 60;
    /// Max prose block text UTF-16 length.
    pub const PROSE_TEXT: usize = 4096;
    /// Max CSS variables inspected for snapshot.
    pub const VARS: usize = 400;
}

const FRAME_ROOT_PX: f64 = 16.0;
const FONT_FAMILY_MAX_FAMILIES: usize = 8;
const FONT_FAMILY_MAX_CHARS: usize = 200;

/// CSS generic family keywords: written bare, always available.
pub const STYLES_GENERIC_FAMILIES: [&str; 13] = [
    "serif",
    "sans-serif",
    "monospace",
    "cursive",
    "fantasy",
    "system-ui",
    "ui-serif",
    "ui-sans-serif",
    "ui-monospace",
    "ui-rounded",
    "math",
    "emoji",
    "fangsong",
];

/// Returns true if `family` is a CSS generic family keyword (case-insensitive).
pub fn is_generic_font_family(family: &str) -> bool {
    let lower = family.to_lowercase();
    STYLES_GENERIC_FAMILIES.contains(&lower.as_str())
}

fn unquote(family: &str) -> &str {
    if family.len() >= 2
        && ((family.starts_with('"') && family.ends_with('"')) || (family.starts_with('\'') && family.ends_with('\'')))
    {
        return family[1..family.len() - 1].trim_matches(is_js_whitespace);
    }
    family
}

fn is_valid_family_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 100 {
        return false;
    }
    bytes.iter().all(|b| b.is_ascii_alphanumeric() || matches!(*b, b' ' | b'_' | b'.' | b'-'))
}

/// Validate and normalize a CSS `font-family` list for the Styles frame.
pub fn safe_styles_font_family(input: &str) -> Option<SafeFontFamily> {
    if utf16_len(input) > FONT_FAMILY_MAX_CHARS {
        return None;
    }
    let parts: Vec<&str> = input.split(',').collect();
    if parts.len() > FONT_FAMILY_MAX_FAMILIES {
        return None;
    }
    let mut families = Vec::with_capacity(parts.len());
    for part in parts {
        let family = unquote(part.trim_matches(is_js_whitespace));
        if !is_valid_family_name(family) {
            return None;
        }
        families.push(family.to_owned());
    }
    let css = families
        .iter()
        .map(|f| if is_generic_font_family(f) { f.clone() } else { format!("\"{f}\"") })
        .collect::<Vec<_>>()
        .join(", ");
    Some(SafeFontFamily { css, families })
}

/// A length as drawn in the Styles frame (`px`, `rem`, `em` at 16 px, or `0`), clamped to the
/// kind's range.
pub fn drawn_px(text: &str, kind: DrawnPxKind) -> Option<f64> {
    let px = token_length_px(Some(text), FRAME_ROOT_PX, None, true)?;
    let (min, max) = match kind {
        DrawnPxKind::Size => (6.0, 96.0),
        DrawnPxKind::Radius => (0.0, 48.0),
        DrawnPxKind::Spacing => (0.0, 480.0),
    };
    Some(px.clamp(min, max))
}

fn bounded_text(value: Option<&Value>, max: usize) -> Option<String> {
    let s = value?.as_str()?;
    Some(slice_utf16_floor(s, max).to_owned())
}

fn color_of(token: &str, value: &str) -> Option<StylesColor> {
    let hex = token_color_to_hex(value)?;
    let alpha = hex.len() == 9;
    Some(StylesColor { token: token.to_owned(), hex, alpha })
}

fn family_of(value: Option<&Value>) -> StylesFontFamily {
    let Some(s) = value.and_then(Value::as_str) else {
        return StylesFontFamily::None;
    };
    if s.trim_matches(is_js_whitespace).is_empty() {
        return StylesFontFamily::None;
    }
    match safe_styles_font_family(s) {
        Some(safe) => {
            let first = safe.families.into_iter().next().unwrap_or_default();
            StylesFontFamily::Ok { css: safe.css, first }
        }
        None => StylesFontFamily::Refused,
    }
}

fn type_level(token: String, value: String, parts: Option<&Value>) -> StylesTypeLevel {
    let fields = parts.and_then(Value::as_object);
    let part = |key: &str| bounded_text(fields.and_then(|o| o.get(key)), StylesModelLimits::TEXT);

    let mut px = StylesTypePx::default();
    let size = part("fontSize").as_deref().and_then(|s| drawn_px(s, DrawnPxKind::Size));
    px.size = size;

    let em = size.unwrap_or(FRAME_ROOT_PX);
    let lh_raw = part("lineHeight");
    let line_height = if let Some(factor) = token_unitless(lh_raw.as_deref()) {
        Some(factor * em)
    } else {
        token_length_px(lh_raw.as_deref(), FRAME_ROOT_PX, Some(em), false)
    };
    if let Some(lh) = line_height {
        let rounded = js_round(lh * 100.0) / 100.0;
        let normalized = if rounded == 0.0 { 0.0 } else { rounded };
        px.line_height = Some(normalized.clamp(0.0, 192.0));
    }

    let ls_raw = part("letterSpacing");
    if let Some(ls) = token_length_px(ls_raw.as_deref(), FRAME_ROOT_PX, Some(em), true) {
        px.letter_spacing = Some(ls.clamp(-48.0, 48.0));
    }

    let weight = token_weight(part("fontWeight").as_deref()).map(|w| w.to_string());
    StylesTypeLevel { token, family: family_of(fields.and_then(|o| o.get("fontFamily"))), px, weight, text: value }
}

enum SchemeSide {
    Light,
    Dark,
}

fn scheme_of(rest: &str) -> Option<(SchemeSide, &str)> {
    if let Some(name) = rest.strip_prefix("light.")
        && !name.is_empty()
    {
        return Some((SchemeSide::Light, name));
    }
    if let Some(name) = rest.strip_prefix("dark.")
        && !name.is_empty()
    {
        return Some((SchemeSide::Dark, name));
    }
    None
}

fn components_of(value: Option<&Value>) -> Vec<StylesComponent> {
    let Some(list) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in list.iter().take(StylesModelLimits::COMPONENTS) {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(name) = bounded_text(obj.get("name"), StylesModelLimits::TEXT) else {
            continue;
        };
        let mut properties = Vec::new();
        if let Some(props) = obj.get("properties").and_then(Value::as_array) {
            for prop in props.iter().take(StylesModelLimits::PROPERTIES) {
                let Some(pobj) = prop.as_object() else {
                    continue;
                };
                let Some(prop_name) = bounded_text(pobj.get("name"), StylesModelLimits::TEXT) else {
                    continue;
                };
                let Some(kind) = bounded_text(pobj.get("kind"), StylesModelLimits::TEXT) else {
                    continue;
                };
                let Some(prop_val) = bounded_text(pobj.get("value"), StylesModelLimits::TEXT) else {
                    continue;
                };
                let hex = if kind == "color" { token_color_to_hex(&prop_val) } else { None };
                properties.push(StylesComponentProperty { name: prop_name, kind, value: prop_val, hex });
            }
        }
        out.push(StylesComponent { name, properties });
    }
    out
}

fn prose_of(value: Option<&Value>) -> Vec<StylesProseBlock> {
    let Some(list) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for block in list.iter().take(StylesModelLimits::PROSE_BLOCKS) {
        let Some(obj) = block.as_object() else {
            continue;
        };
        let block_type = match obj.get("type").and_then(Value::as_str) {
            Some("p") => StylesProseBlockType::P,
            Some("li") => StylesProseBlockType::Li,
            _ => continue,
        };
        let Some(body) = bounded_text(obj.get("text"), StylesModelLimits::PROSE_TEXT) else {
            continue;
        };
        out.push(StylesProseBlock { block_type, text: body });
    }
    out
}

fn findings_of(value: Option<&Value>) -> Vec<StylesFinding> {
    let Some(list) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for finding in list.iter().take(StylesModelLimits::FINDINGS) {
        let Some(obj) = finding.as_object() else {
            continue;
        };
        let Some(message) = bounded_text(obj.get("message"), StylesModelLimits::MESSAGE) else {
            continue;
        };
        let severity = match obj.get("severity").and_then(Value::as_str) {
            Some("error") => StylesFindingSeverity::Error,
            Some("warning") => StylesFindingSeverity::Warning,
            _ => StylesFindingSeverity::Info,
        };
        let rule = bounded_text(obj.get("rule"), StylesModelLimits::TEXT);
        let path = bounded_text(obj.get("path"), StylesModelLimits::TEXT);
        out.push(StylesFinding { severity, rule, path, message });
    }
    out
}

/// Re-bound `componentRefs` from a `DESIGN.md` reply.
pub fn styles_component_refs(value: Option<&Value>) -> Vec<StylesComponentRef> {
    let Some(list) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for entry in list {
        if out.len() >= StylesModelLimits::COMPONENTS {
            break;
        }
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(raw_file) = obj.get("file").and_then(Value::as_str) else {
            continue;
        };
        if !is_component_canvas_file(raw_file) {
            continue;
        }
        let export_name = match obj.get("exportName") {
            None => None,
            Some(v) => match v.as_str() {
                Some(name) if is_component_export_name(name) => Some(name.to_owned()),
                _ => continue,
            },
        };
        let status = match obj.get("status").and_then(Value::as_str) {
            Some("ok") => StylesComponentRefStatus::Ok,
            Some("missing") => StylesComponentRefStatus::Missing,
            Some("unreadable") => StylesComponentRefStatus::Unreadable,
            _ => continue,
        };
        let component_name = bounded_text(obj.get("componentName"), StylesModelLimits::TEXT).and_then(|s| {
            let trimmed = s.trim_matches(is_js_whitespace);
            if trimmed.is_empty() { None } else { Some(trimmed.to_owned()) }
        });
        let key = format!("{raw_file}\0{}", export_name.as_deref().unwrap_or(""));
        if !seen.insert(key) {
            continue;
        }
        out.push(StylesComponentRef { file: raw_file.to_owned(), export_name, component_name, status });
    }
    out
}

/// Build the Styles frame's view model from a raw JSON `designCanvas:designSystem` reply.
pub fn styles_model(reply: &Value) -> StylesModel {
    let obj = reply.as_object();
    let prose_obj = obj.and_then(|o| o.get("prose")).and_then(Value::as_object);
    let mut model = StylesModel {
        colors: StylesColors::default(),
        type_levels: Vec::new(),
        rounded: Vec::new(),
        spacing: Vec::new(),
        components: components_of(obj.and_then(|o| o.get("components"))),
        component_refs: styles_component_refs(obj.and_then(|o| o.get("componentRefs"))),
        prose: StylesProse {
            overview: prose_of(prose_obj.and_then(|p| p.get("overview"))),
            dos_and_donts: prose_of(prose_obj.and_then(|p| p.get("dosAndDonts"))),
        },
        findings: findings_of(obj.and_then(|o| o.get("findings"))),
    };

    let mut schemes: IndexMap<String, StylesColorSchemeRow> = IndexMap::new();
    if let Some(tokens) = obj.and_then(|o| o.get("tokens")).and_then(Value::as_array) {
        for token in tokens.iter().take(StylesModelLimits::TOKENS) {
            let Some(tobj) = token.as_object() else {
                continue;
            };
            let Some(path) = bounded_text(tobj.get("path"), StylesModelLimits::TEXT) else {
                continue;
            };
            let Some(value) = bounded_text(tobj.get("value"), StylesModelLimits::TEXT) else {
                continue;
            };
            if let Some(rest) = path.strip_prefix("colors.") {
                let Some(color) = color_of(&path, &value) else {
                    continue;
                };
                let Some((side, name)) = scheme_of(rest) else {
                    model.colors.base.push(color);
                    continue;
                };
                let row = schemes.entry(name.to_owned()).or_insert_with(|| StylesColorSchemeRow {
                    name: name.to_owned(),
                    light: None,
                    dark: None,
                });
                match side {
                    SchemeSide::Light => {
                        if row.light.is_none() {
                            row.light = Some(color);
                        }
                    }
                    SchemeSide::Dark => {
                        if row.dark.is_none() {
                            row.dark = Some(color);
                        }
                    }
                }
            } else if path.starts_with("typography.") {
                if tobj.get("kind").and_then(Value::as_str) == Some("typography") {
                    model.type_levels.push(type_level(path, value, tobj.get("parts")));
                }
            } else if path.starts_with("rounded.") {
                let px = drawn_px(&value, DrawnPxKind::Radius);
                model.rounded.push(StylesLengthRow { token: path, px, text: value });
            } else if path.starts_with("spacing.") {
                let px = drawn_px(&value, DrawnPxKind::Spacing);
                model.spacing.push(StylesLengthRow { token: path, px, text: value });
            }
        }
    }
    model.colors.schemes = schemes.into_values().collect();
    model
}

/// Snapshot a live app's root CSS variables for a Styles frame with no `DESIGN.md`.
pub fn css_var_snapshot(vars: &[AppCssVar], root_font_size: f64) -> CssVarSnapshot {
    let bounded = &vars[..vars.len().min(StylesModelLimits::VARS)];
    let classified = classify_css_vars(bounded, root_font_size);
    let mut colors = Vec::new();
    let mut lengths = Vec::new();
    for token in classified.tokens {
        match token.class {
            TokenKind::Color => {
                if let Some(hex) = token.hex {
                    let alpha = hex.len() == 9;
                    colors.push(StylesColor { token: token.name, hex, alpha });
                }
            }
            TokenKind::Radius => {
                if let Some(px) = token.px {
                    lengths.push(CssVarLength { name: token.name, class: TokenClass::Radius, px });
                }
            }
            TokenKind::Spacing => {
                if let Some(px) = token.px {
                    lengths.push(CssVarLength { name: token.name, class: TokenClass::Spacing, px });
                }
            }
            TokenKind::FontSize => {
                if let Some(px) = token.px {
                    lengths.push(CssVarLength { name: token.name, class: TokenClass::FontSize, px });
                }
            }
            TokenKind::LineHeight => {
                if let Some(px) = token.px {
                    lengths.push(CssVarLength { name: token.name, class: TokenClass::LineHeight, px });
                }
            }
            TokenKind::FontFamily | TokenKind::FontWeight => {}
        }
    }
    if let Some(base) = classified.spacing_base {
        lengths.push(CssVarLength { name: "unit".to_owned(), class: TokenClass::Spacing, px: base.px });
    }
    let fonts: Vec<CssVarFont> = classified
        .named
        .into_iter()
        .filter(|t| t.class == TokenKind::FontFamily)
        .map(|t| CssVarFont { name: t.name, text: t.text })
        .collect();
    let shown = colors.len() + lengths.len() + fonts.len();
    CssVarSnapshot { colors, lengths, fonts, other: bounded.len().saturating_sub(shown) }
}
