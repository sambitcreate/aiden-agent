//! Semantic tokens a sandboxed guest may read (`renderer/shared/generative-ui-theme.ts`).

use std::sync::LazyLock;

use aiden_json::Value;
use indexmap::IndexMap;
use regex::Regex;

/// `GENERATIVE_UI_THEME_VARIABLES`.
pub const GENERATIVE_UI_THEME_VARIABLES: [&str; 54] = [
    "--text-primary",
    "--text-secondary",
    "--text-tertiary",
    "--text-quaternary",
    "--surface-background",
    "--surface-popover",
    "--surface-control",
    "--surface-control-hover",
    "--surface-well",
    "--surface-input",
    "--surface-list-hover",
    "--surface-list-selection",
    "--border-separator",
    "--border-field",
    "--accent",
    "--accent-foreground",
    "--accent-hover",
    "--focus-ring",
    "--fill-accent",
    "--fill-accent-foreground",
    "--fill-accent-hover",
    "--fill-accent-active",
    "--fill-danger",
    "--fill-danger-foreground",
    "--fill-danger-hover",
    "--fill-danger-active",
    "--status-accent",
    "--status-red",
    "--status-green",
    "--status-warning",
    "--status-accent-surface",
    "--status-red-surface",
    "--status-green-surface",
    "--status-warning-surface",
    "--chart-1",
    "--chart-2",
    "--chart-3",
    "--chart-4",
    "--chart-5",
    "--chart-6",
    "--chart-7",
    "--chart-8",
    "--radius-control",
    "--radius-button",
    "--radius-card",
    "--radius-pill",
    "--ui-font-size",
    "--font-ui-family",
    "--font-code-family",
    "--motion-duration",
    "--motion-fast-duration",
    "--motion-exit-duration",
    "--motion-easing",
    "--motion-decelerate-easing",
];

/// `GENERATIVE_UI_DEFAULT_THEME_VARS`.
pub const GENERATIVE_UI_DEFAULT_THEME_VARS: [(&str, &str); 52] = [
    ("--text-primary", "#3d3f41"),
    ("--text-secondary", "#535862"),
    ("--text-tertiary", "#585d69"),
    ("--text-quaternary", "#5c626f"),
    ("--surface-background", "rgb(246 247 249 / 0.94)"),
    ("--surface-popover", "#ffffff"),
    ("--surface-control", "rgb(61 63 65 / 0.084)"),
    ("--surface-control-hover", "rgb(61 63 65 / 0.129)"),
    ("--surface-well", "rgb(61 63 65 / 0.029)"),
    ("--surface-input", "rgb(61 63 65 / 0.051)"),
    ("--surface-list-hover", "rgb(61 63 65 / 0.053)"),
    ("--surface-list-selection", "rgb(0 106 214 / 0.12)"),
    ("--border-separator", "rgb(61 63 65 / 0.087)"),
    ("--border-field", "rgb(61 63 65 / 0.144)"),
    ("--accent", "#006ad6"),
    ("--accent-foreground", "#ffffff"),
    ("--accent-hover", "#0063c7"),
    ("--fill-accent", "#006ad6"),
    ("--fill-accent-foreground", "#ffffff"),
    ("--fill-accent-hover", "#0063c7"),
    ("--fill-accent-active", "#005bb8"),
    ("--fill-danger", "#b63129"),
    ("--fill-danger-foreground", "#ffffff"),
    ("--fill-danger-hover", "#a92e26"),
    ("--fill-danger-active", "#9d2a23"),
    ("--focus-ring", "#3d3f41"),
    ("--status-accent", "#155ba2"),
    ("--status-red", "#8c3631"),
    ("--status-green", "#266036"),
    ("--status-warning", "#704f1a"),
    ("--status-accent-surface", "rgb(0 106 214 / 0.080)"),
    ("--status-red-surface", "rgb(182 49 41 / 0.080)"),
    ("--status-green-surface", "rgb(26 113 48 / 0.080)"),
    ("--status-warning-surface", "rgb(139 87 5 / 0.080)"),
    ("--chart-1", "#1e88c7"),
    ("--chart-2", "#1f9d63"),
    ("--chart-3", "#b98200"),
    ("--chart-4", "#e0544e"),
    ("--chart-5", "#8a5cf0"),
    ("--chart-6", "#138f88"),
    ("--chart-7", "#d64d86"),
    ("--chart-8", "#6f9a17"),
    ("--radius-control", "12px"),
    ("--radius-button", "16px"),
    ("--radius-card", "12px"),
    ("--radius-pill", "9999px"),
    ("--ui-font-size", "14px"),
    ("--motion-duration", "200ms"),
    ("--motion-fast-duration", "120ms"),
    ("--motion-exit-duration", "120ms"),
    ("--motion-easing", "cubic-bezier(0.16, 1, 0.3, 1)"),
    ("--motion-decelerate-easing", "cubic-bezier(0, 0, 0.2, 1)"),
];

/// Default theme vars as an ordered map.
pub fn default_theme_vars() -> IndexMap<String, String> {
    GENERATIVE_UI_DEFAULT_THEME_VARS.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
}

static COLOR_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)^(#[0-9a-f]{3,8}|(rgb|rgba|hsl|hsla|oklch|oklab|color-mix)\([#0-9a-z.,%/\s-]+\)|transparent)$")
        .ok()
});
static LENGTH_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)^-?\d+(\.\d+)?(px|rem|em|ms|s|%)?$").ok());
static EASING_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)^(ease|ease-in|ease-out|ease-in-out|linear|cubic-bezier\(\s*-?[\d.]+\s*,\s*-?[\d.]+\s*,\s*-?[\d.]+\s*,\s*-?[\d.]+\s*\))$")
        .ok()
});
static FONT_STACK_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r#"^(?i)[a-z0-9 ,"'_-]+$"#).ok());

fn safe_value(name: &str, raw: &str) -> Option<String> {
    let mut collapsed = String::with_capacity(raw.len());
    let mut in_space = false;
    for ch in raw.chars() {
        if aiden_shared::js::is_js_whitespace(ch) {
            if !in_space {
                collapsed.push(' ');
            }
            in_space = true;
        } else {
            collapsed.push(ch);
            in_space = false;
        }
    }
    let value = collapsed.trim();
    if value.is_empty() || value.encode_utf16().count() > 200 {
        return None;
    }
    if name.starts_with("--font-") {
        return FONT_STACK_RE.as_ref().is_some_and(|re| re.is_match(value)).then(|| value.to_owned());
    }
    if name == "--motion-easing" || name == "--motion-decelerate-easing" {
        return EASING_RE.as_ref().is_some_and(|re| re.is_match(value)).then(|| value.to_owned());
    }
    if name.starts_with("--radius-")
        || name == "--ui-font-size"
        || name == "--motion-duration"
        || name == "--motion-fast-duration"
        || name == "--motion-exit-duration"
    {
        return LENGTH_RE.as_ref().is_some_and(|re| re.is_match(value)).then(|| value.to_owned());
    }
    if !COLOR_RE.as_ref().is_some_and(|re| re.is_match(value)) {
        return None;
    }
    Some(if value.starts_with('#') { value.to_ascii_lowercase() } else { value.to_owned() })
}

/// `sanitizeGenerativeUiThemeVars` from a JSON value.
pub fn sanitize_generative_ui_theme_vars(input: &Value) -> IndexMap<String, String> {
    let Some(obj) = input.as_object() else { return IndexMap::new() };
    let mut out = IndexMap::new();
    for (name, raw) in obj.iter() {
        if !GENERATIVE_UI_THEME_VARIABLES.contains(&name.as_str()) {
            continue;
        }
        let Some(raw_str) = raw.as_str() else { continue };
        if let Some(value) = safe_value(name, raw_str) {
            out.insert(name.clone(), value);
        }
    }
    out
}

/// `sanitizeGenerativeUiThemeVars` from a string map.
pub fn sanitize_generative_ui_theme_vars_map<'a, I>(entries: I) -> IndexMap<String, String>
where
    I: IntoIterator<Item = (&'a str, &'a str)>,
{
    let mut out = IndexMap::new();
    for (name, raw) in entries {
        if !GENERATIVE_UI_THEME_VARIABLES.contains(&name) {
            continue;
        }
        if let Some(value) = safe_value(name, raw) {
            out.insert(name.to_owned(), value);
        }
    }
    out
}
