//! Code drift (`renderer/shared/design-canvas/code-drift.ts`): where a `DESIGN.md` token and the
//! CSS variable the running app gives the same name disagree.

use aiden_shared::js::is_js_whitespace;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

pub use crate::chip_keys::drift_key;
use crate::design_tokens::{
    AppCssVar, DesignMdTokenWire, clamp_root_font_size, clean_design_md_tokens, token_color_to_hex, token_family_key,
    token_first_family, token_length_px, token_unitless, token_weight,
};
use crate::unicode_prefix::js_round;

/// Typography sub-part names emitted to CSS variables.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TypographyPart {
    /// Font size (`--text-*`).
    FontSize,
    /// Line height (`--leading-*`).
    LineHeight,
    /// Letter spacing (`--tracking-*`).
    LetterSpacing,
    /// Font weight (`--font-weight-*`).
    FontWeight,
    /// Font family (`--font-*`).
    FontFamily,
}

impl TypographyPart {
    /// Wire name of this typography part.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FontSize => "fontSize",
            Self::LineHeight => "lineHeight",
            Self::LetterSpacing => "letterSpacing",
            Self::FontWeight => "fontWeight",
            Self::FontFamily => "fontFamily",
        }
    }

    fn css_prefix(self) -> &'static str {
        match self {
            Self::FontSize => "--text-",
            Self::LineHeight => "--leading-",
            Self::LetterSpacing => "--tracking-",
            Self::FontWeight => "--font-weight-",
            Self::FontFamily => "--font-",
        }
    }

    fn extract(self, token: &DesignMdTokenWire) -> Option<&str> {
        let parts = token.parts.as_ref()?;
        match self {
            Self::FontSize => parts.font_size.as_deref(),
            Self::LineHeight => parts.line_height.as_deref(),
            Self::LetterSpacing => parts.letter_spacing.as_deref(),
            Self::FontWeight => parts.font_weight.as_deref(),
            Self::FontFamily => parts.font_family.as_deref(),
        }
    }
}

const PARTS: [TypographyPart; 5] = [
    TypographyPart::FontFamily,
    TypographyPart::FontSize,
    TypographyPart::FontWeight,
    TypographyPart::LineHeight,
    TypographyPart::LetterSpacing,
];

/// Light or dark frame colour scheme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ColorScheme {
    /// Light scheme.
    Light,
    /// Dark scheme.
    Dark,
}

impl ColorScheme {
    /// Wire string representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

/// One detected drift between a `DESIGN.md` token and a live CSS custom property.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeDrift {
    /// Token path (or `typography.<name>.<part>`).
    pub token: String,
    /// Raw value from `DESIGN.md`.
    pub design_value: String,
    /// Live CSS variable name.
    pub css_var: String,
    /// Live value reported by the page.
    pub live_value: String,
    /// Frame IDs where this drift was seen.
    pub frames: Vec<String>,
}

/// Limits for code drift reporting (`DRIFT_LIMITS`).
pub struct DriftLimits;

impl DriftLimits {
    /// Maximum drifts returned.
    pub const DRIFTS: usize = 40;
}

/// Input to [`code_drifts`].
#[derive(Debug, Clone, Copy)]
pub struct CodeDriftsInput<'a> {
    /// `DESIGN.md` tokens.
    pub tokens: &'a [DesignMdTokenWire],
    /// Live `:root` CSS variables from the frame.
    pub vars: &'a [AppCssVar],
    /// Frame colour scheme.
    pub scheme: ColorScheme,
    /// Frame root font size in px.
    pub root_font_size: f64,
    /// Frame ID.
    pub frame_id: &'a str,
}

/// Output of [`code_drifts`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CodeDriftsResult {
    /// Detected drifts, capped at [`DriftLimits::DRIFTS`].
    pub drifts: Vec<CodeDrift>,
    /// Token paths none of whose CSS variables were defined on the page.
    pub unused: Vec<String>,
}

fn dashed(name: &str) -> String {
    name.replace('.', "-")
}

/// The CSS custom properties 0.4.0's exports write for a token (and optional typography part).
pub fn css_names_for(token_path: &str, part: Option<TypographyPart>) -> Vec<String> {
    let Some((group, name)) = token_path.split_once('.') else {
        return Vec::new();
    };
    if name.is_empty() {
        return Vec::new();
    }
    match group {
        "colors" => {
            if name.contains('.') {
                vec![format!("--color-{}", dashed(name))]
            } else {
                vec![format!("--color-{name}"), format!("--{name}")]
            }
        }
        "rounded" => {
            let d = dashed(name);
            vec![format!("--rounded-{d}"), format!("--radius-{d}")]
        }
        "spacing" => vec![format!("--spacing-{}", dashed(name))],
        "typography" => match part {
            Some(p) => vec![format!("{}{}", p.css_prefix(), dashed(name))],
            None => Vec::new(),
        },
        _ => Vec::new(),
    }
}

#[derive(Clone)]
struct Claim {
    token_idx: usize,
    part: Option<TypographyPart>,
    name: String,
}

#[derive(Debug, Clone, PartialEq)]
enum Comparable {
    Hex(String),
    Px(f64),
    Family(String),
    Weight(u32),
}

fn comparable(token: &DesignMdTokenWire, part: Option<TypographyPart>, value: &str, root: f64) -> Option<Comparable> {
    if token.path.starts_with("colors.") {
        return token_color_to_hex(value).map(Comparable::Hex);
    }
    let Some(part) = part else {
        return token_length_px(Some(value), root, None, false).map(Comparable::Px);
    };
    let level_size = token
        .parts
        .as_ref()
        .and_then(|p| p.font_size.as_deref())
        .and_then(|fs| token_length_px(Some(fs), root, None, false));
    match part {
        TypographyPart::FontSize => token_length_px(Some(value), root, None, false).map(Comparable::Px),
        TypographyPart::LineHeight => {
            if let Some(factor) = token_unitless(Some(value)) {
                return level_size.map(|sz| Comparable::Px(js_round(factor * sz * 100.0) / 100.0));
            }
            token_length_px(Some(value), root, level_size, false).map(Comparable::Px)
        }
        TypographyPart::LetterSpacing => {
            if value.trim_matches(is_js_whitespace).eq_ignore_ascii_case("normal") {
                return Some(Comparable::Px(0.0));
            }
            token_length_px(Some(value), root, level_size, true).map(Comparable::Px)
        }
        TypographyPart::FontWeight => token_weight(Some(value)).map(Comparable::Weight),
        TypographyPart::FontFamily => token_first_family(value).map(|f| Comparable::Family(token_family_key(&f))),
    }
}

fn same(a: &Comparable, b: &Comparable) -> bool {
    match (a, b) {
        (Comparable::Hex(x), Comparable::Hex(y)) => x == y,
        (Comparable::Px(x), Comparable::Px(y)) => (x - y).abs() <= 0.01,
        (Comparable::Family(x), Comparable::Family(y)) => x == y,
        (Comparable::Weight(x), Comparable::Weight(y)) => x == y,
        _ => true,
    }
}

fn is_drift_token_path(path: &str) -> bool {
    path.starts_with("colors.")
        || path.starts_with("rounded.")
        || path.starts_with("spacing.")
        || path.starts_with("typography.")
}

/// Compute drifts and unused tokens for one frame.
pub fn code_drifts(input: CodeDriftsInput<'_>) -> CodeDriftsResult {
    let root = clamp_root_font_size(Some(input.root_font_size));
    let mut live: IndexMap<&str, &str> = IndexMap::new();
    for var in input.vars {
        live.entry(var.name.as_str()).or_insert(var.value.as_str());
    }

    let tokens: Vec<DesignMdTokenWire> =
        clean_design_md_tokens(input.tokens).into_iter().filter(|t| is_drift_token_path(&t.path)).collect();

    let mut claimed: IndexMap<String, Claim> = IndexMap::new();
    let mut claim = |entry: Claim| {
        claimed.entry(entry.name.clone()).or_insert(entry);
    };

    let group_prefix = format!("colors.{}.", input.scheme.as_str());
    for (idx, token) in tokens.iter().enumerate() {
        if let Some(bare) = token.path.strip_prefix(&group_prefix)
            && token.kind == "color"
            && !bare.contains('.')
        {
            for name in css_names_for(&format!("colors.{bare}"), None) {
                claim(Claim { token_idx: idx, part: None, name });
            }
        }
    }

    let names_of = |idx: usize, token: &DesignMdTokenWire| -> Vec<Claim> {
        if token.path.starts_with("typography.") {
            if token.kind == "typography" && token.parts.is_some() {
                let mut out = Vec::new();
                for part in PARTS {
                    if part.extract(token).is_some() {
                        for name in css_names_for(&token.path, Some(part)) {
                            out.push(Claim { token_idx: idx, part: Some(part), name });
                        }
                    }
                }
                return out;
            }
            return Vec::new();
        }
        if token.path.starts_with("colors.") && token.kind != "color" {
            return Vec::new();
        }
        css_names_for(&token.path, None).into_iter().map(|name| Claim { token_idx: idx, part: None, name }).collect()
    };

    for (idx, token) in tokens.iter().enumerate() {
        for entry in names_of(idx, token) {
            claim(entry);
        }
    }

    let mut drifts = Vec::new();
    let mut unused = Vec::new();

    for (idx, token) in tokens.iter().enumerate() {
        let mine: Vec<&Claim> = claimed.values().filter(|entry| entry.token_idx == idx).collect();
        let own = names_of(idx, token);
        if mine.is_empty() && own.is_empty() {
            continue;
        }
        let any_live = mine.iter().any(|e| live.contains_key(e.name.as_str()))
            || own.iter().any(|e| live.contains_key(e.name.as_str()));
        if !any_live {
            if !unused.contains(&token.path) {
                unused.push(token.path.clone());
            }
            continue;
        }
        for entry in mine {
            let Some(&live_value) = live.get(entry.name.as_str()) else {
                continue;
            };
            let design_value = match entry.part {
                Some(part) => match part.extract(token) {
                    Some(v) => v,
                    None => continue,
                },
                None => token.value.as_str(),
            };
            let Some(design) = comparable(token, entry.part, design_value, root) else {
                continue;
            };
            let Some(actual) = comparable(token, entry.part, live_value, root) else {
                continue;
            };
            if same(&design, &actual) {
                continue;
            }
            drifts.push(CodeDrift {
                token: match entry.part {
                    Some(part) => format!("{}.{}", token.path, part.as_str()),
                    None => token.path.clone(),
                },
                design_value: design_value.to_owned(),
                css_var: entry.name.clone(),
                live_value: live_value.to_owned(),
                frames: vec![input.frame_id.to_owned()],
            });
        }
    }

    drifts.truncate(DriftLimits::DRIFTS);
    CodeDriftsResult { drifts, unused }
}

/// Merge drifts across frames by `(token, cssVar, designValue, liveValue)`, capped at 40.
pub fn merge_drifts(lists: &[Vec<CodeDrift>]) -> Vec<CodeDrift> {
    let mut merged: IndexMap<String, CodeDrift> = IndexMap::new();
    for list in lists {
        for drift in list {
            let key = drift_key(&drift.token, &drift.css_var, &drift.design_value, &drift.live_value);
            if let Some(existing) = merged.get_mut(&key) {
                for frame in &drift.frames {
                    if !existing.frames.contains(frame) {
                        existing.frames.push(frame.clone());
                    }
                }
            } else if merged.len() < DriftLimits::DRIFTS {
                merged.insert(key, drift.clone());
            }
        }
    }
    merged.into_values().collect()
}
