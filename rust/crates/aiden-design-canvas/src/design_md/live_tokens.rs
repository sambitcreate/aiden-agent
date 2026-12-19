//! Running app root CSS variables as a draft's second source (5b, S240)
//! (`main/services/design-canvas/design-md/live-tokens.ts`).

use std::collections::{HashMap, HashSet};

use aiden_design_core::design_tokens::{AppCssVar, TokenKind, classify_css_vars};
use aiden_json::js_number_to_string;

use crate::design_md::draft::{DesignTokenSnapshot, SnapshotColor, SnapshotFont, SnapshotNamedValue, draft_token_name};
use crate::design_md::style_scan::{DESIGN_SYSTEM_MAX_COLORS, DESIGN_SYSTEM_MAX_FONTS};

/// Maximum characters allowed in a live font family name.
pub const LIVE_DRAFT_FAMILY_CHARS: usize = 120;
/// Maximum rounded tokens taken from live CSS variables.
pub const LIVE_DRAFT_MAX_ROUNDED: usize = 8;
/// Maximum spacing tokens taken from live CSS variables.
pub const LIVE_DRAFT_MAX_SPACING: usize = 8;

/// Live draft token groups extracted from root CSS variables (`Omit<DesignTokenSnapshot, "name">`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveDraftTokens {
    /// Hex colours.
    pub colors: Vec<SnapshotColor>,
    /// Font families.
    pub fonts: Vec<SnapshotFont>,
    /// Corner radii.
    pub rounded: Vec<SnapshotNamedValue>,
    /// Spacing values.
    pub spacing: Vec<SnapshotNamedValue>,
}

const GENERIC_FAMILIES: [&str; 18] = [
    "serif",
    "sans-serif",
    "monospace",
    "cursive",
    "fantasy",
    "math",
    "emoji",
    "fangsong",
    "system-ui",
    "ui-serif",
    "ui-sans-serif",
    "ui-monospace",
    "ui-rounded",
    "inherit",
    "initial",
    "unset",
    "revert",
    "none",
];

fn is_plain_family(family: &str) -> bool {
    !family.is_empty()
        && family.chars().all(|c| c.is_alphabetic() || c.is_numeric() || matches!(c, ' ' | '_' | '.' | '-'))
}

fn px_value(px: f64) -> String {
    format!("{}px", js_number_to_string(px))
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Convert the page's root CSS variables into capped draft tokens (`liveTokenSnapshot`). Pure.
pub fn live_token_snapshot(vars: &[AppCssVar], root_font_size: f64) -> LiveDraftTokens {
    let classified = classify_css_vars(vars, root_font_size);
    let mut colors = Vec::new();
    let mut color_names = HashSet::new();
    let mut rounded = Vec::new();
    let mut spacing = Vec::new();

    if let Some(ref base) = classified.spacing_base {
        spacing.push(SnapshotNamedValue { name: "unit".to_owned(), value: px_value(base.px) });
    }

    for token in &classified.tokens {
        if token.class == TokenKind::Color {
            if let Some(ref hex) = token.hex {
                if token.name.starts_with("--tw-") {
                    continue;
                }
                let name = token
                    .name
                    .strip_prefix("--color-")
                    .or_else(|| token.name.strip_prefix("--"))
                    .unwrap_or(&token.name);
                let key = draft_token_name(Some(name));
                if key.is_empty() || color_names.contains(&key) || colors.len() >= DESIGN_SYSTEM_MAX_COLORS {
                    continue;
                }
                color_names.insert(key);
                colors.push(SnapshotColor { name: Some(name.to_owned()), value: hex.clone(), dark: None });
            }
            continue;
        }
        let Some(px) = token.px else { continue };
        if token.class == TokenKind::Radius {
            let suffix = if token.name == "--radius" || token.name == "--rounded" {
                Some("base")
            } else {
                token
                    .name
                    .strip_prefix("--radius-")
                    .or_else(|| token.name.strip_prefix("--rounded-"))
                    .filter(|s| !s.is_empty())
            };
            if let Some(name) = suffix
                && rounded.len() < LIVE_DRAFT_MAX_ROUNDED
            {
                rounded.push(SnapshotNamedValue { name: name.to_owned(), value: px_value(px) });
            }
        } else if token.class == TokenKind::Spacing
            && let Some(name) = token.name.strip_prefix("--spacing-").filter(|s| !s.is_empty())
            && spacing.len() < LIVE_DRAFT_MAX_SPACING
        {
            spacing.push(SnapshotNamedValue { name: name.to_owned(), value: px_value(px) });
        }
    }

    let mut fonts = Vec::new();
    for token in &classified.named {
        if token.class != TokenKind::FontFamily
            || !token.name.starts_with("--font-")
            || fonts.len() >= DESIGN_SYSTEM_MAX_FONTS
        {
            continue;
        }
        let family = collapse_ws(&token.text);
        if family.chars().count() > LIVE_DRAFT_FAMILY_CHARS
            || !is_plain_family(&family)
            || GENERIC_FAMILIES.contains(&family.to_ascii_lowercase().as_str())
        {
            continue;
        }
        let name = token.name.strip_prefix("--").unwrap_or(&token.name).to_owned();
        fonts.push(SnapshotFont { name: Some(name), family });
    }

    LiveDraftTokens { colors, fonts, rounded, spacing }
}

fn merge_by_name<T: Clone>(
    files: &[T],
    live: &[T],
    max: usize,
    name_of: impl Fn(&T) -> Option<&str>,
    replace: impl Fn(&T, &T) -> T,
) -> Vec<T> {
    let mut live_by_name: HashMap<String, &T> = HashMap::new();
    for entry in live {
        let key = draft_token_name(name_of(entry));
        if !key.is_empty() {
            live_by_name.entry(key).or_insert(entry);
        }
    }
    let mut used = HashSet::new();
    let mut merged: Vec<T> = files
        .iter()
        .map(|entry| {
            let key = draft_token_name(name_of(entry));
            if let Some(matched) = (!key.is_empty()).then(|| live_by_name.get(&key).copied()).flatten() {
                used.insert(key);
                replace(entry, matched)
            } else {
                entry.clone()
            }
        })
        .collect();
    for entry in live {
        let key = draft_token_name(name_of(entry));
        if !key.is_empty() && used.contains(&key) {
            continue;
        }
        if !key.is_empty() {
            used.insert(key);
        }
        merged.push(entry.clone());
    }
    merged.truncate(max);
    merged
}

/// Merge style-file tokens with live root CSS variables (`mergeDraftSnapshots`). Pure.
pub fn merge_draft_snapshots(files: &DesignTokenSnapshot, live: Option<&LiveDraftTokens>) -> DesignTokenSnapshot {
    let Some(live) = live else {
        return files.clone();
    };
    let colors = merge_by_name(
        &files.colors,
        &live.colors,
        DESIGN_SYSTEM_MAX_COLORS,
        |c| c.name.as_deref(),
        |file, from| SnapshotColor { name: file.name.clone(), value: from.value.clone(), dark: file.dark.clone() },
    );
    let fonts = merge_by_name(
        &files.fonts,
        &live.fonts,
        DESIGN_SYSTEM_MAX_FONTS,
        |f| f.name.as_deref(),
        |file, from| SnapshotFont { name: file.name.clone(), family: from.family.clone() },
    );
    let rounded = merge_by_name(
        files.rounded.as_deref().unwrap_or(&[]),
        &live.rounded,
        LIVE_DRAFT_MAX_ROUNDED,
        |r| Some(r.name.as_str()),
        |file, from| SnapshotNamedValue { name: file.name.clone(), value: from.value.clone() },
    );
    let spacing = merge_by_name(
        files.spacing.as_deref().unwrap_or(&[]),
        &live.spacing,
        LIVE_DRAFT_MAX_SPACING,
        |s| Some(s.name.as_str()),
        |file, from| SnapshotNamedValue { name: file.name.clone(), value: from.value.clone() },
    );
    DesignTokenSnapshot {
        name: files.name.clone(),
        colors,
        fonts,
        rounded: (!rounded.is_empty()).then_some(rounded),
        spacing: (!spacing.is_empty()).then_some(spacing),
    }
}
