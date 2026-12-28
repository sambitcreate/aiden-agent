//! Ports renderer/shared/appearance.ts (`normalizeAppearanceConfig`, `parseAppearanceConfig`,
//! `parseThemeVariantJson`, `serializeThemeVariant`).
//!
//! `normalize` is lenient (stored settings: clamp, fall back, refresh named presets); `parse_strict`
//! validates IPC and Remote payloads with the TS error copy; theme files import and export one
//! scheme's variant.

use aiden_json::{Object, Value, js_number_to_string, js_round, to_string_pretty};
use thiserror::Error;

use crate::color::is_hex_color;
use crate::config::{
    APPEARANCE_VERSION, AppearanceConfig, AppearanceMode, BusySend, ChatViewStyle, ChatWidth, CodeFont, CollapseTiming,
    DiffMarkers, DockIcon, InlineVisuals, LinuxTitleBar, PresetId, ReduceMotionPref, Scheme, ThemeSelection,
    ThemeVariant, UiFont, WorkDetails, WorkspacePathFormat, preset_variant,
};
use crate::safety::theme_variant_safety_issues;

/// Why a strict parse or a theme-file import failed. `Display` is the TS error message.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum AppearanceError {
    #[error("Appearance settings must be an object.")]
    NotObject,
    #[error("Appearance settings use an unsupported version.")]
    UnsupportedVersion,
    #[error("Appearance settings are incomplete.")]
    Incomplete,
    #[error("Work details mode is unsupported.")]
    WorkDetails,
    #[error("Work details collapse timing is unsupported.")]
    CollapseTiming,
    #[error("Busy send behavior is unsupported.")]
    BusySend,
    #[error("Show tool activity must be a boolean value.")]
    ShowToolActivity,
    #[error("Workspace path visibility must be a boolean value.")]
    WorkspacePathVisibility,
    #[error("Workspace path format is unsupported.")]
    WorkspacePathFormat,
    #[error("Composer context preference must be a boolean value.")]
    ComposerContext,
    #[error("Composer context usage visibility must be a boolean value.")]
    ComposerContextUsage,
    #[error("Chat width is unsupported.")]
    ChatWidth,
    #[error("Chat layout style is unsupported.")]
    ChatViewStyle,
    #[error("Inline visuals mode is unsupported.")]
    InlineVisuals,
    #[error("Linux title bar preference is unsupported.")]
    LinuxTitleBar,
    #[error("{0} theme must be an object.")]
    VariantNotObject(&'static str),
    #[error("{0} theme has an invalid {1} color.")]
    VariantColor(&'static str, &'static str),
    #[error("{0} theme has an unsupported preset.")]
    VariantPreset(&'static str),
    #[error("{0} theme has an unsupported font selection.")]
    VariantFont(&'static str),
    #[error("{0} theme has an invalid sidebar preference.")]
    VariantSidebar(&'static str),
    #[error("{0} theme contrast must be between 0 and 100.")]
    VariantContrast(&'static str),
    /// Safety issues, joined with spaces.
    #[error("{0}")]
    Unsafe(String),
    #[error("Appearance toggle preferences must be boolean values.")]
    Toggles,
    #[error("Appearance settings contain an unsupported option.")]
    UnsupportedOption,
    #[error("Appearance font sizes are outside the supported range.")]
    FontSizes,
    #[error("The selected file is not valid JSON.")]
    InvalidJson,
    #[error("The theme file must contain an object.")]
    ThemeNotObject,
    #[error("The theme file uses an unsupported version.")]
    ThemeVersion,
    /// `This is a <claimed> theme, not a <scheme> theme.`
    #[error("This is a {0} theme, not a {1} theme.")]
    WrongScheme(String, &'static str),
    #[error("The theme has an invalid {0} color.")]
    ThemeColor(&'static str),
    #[error("The theme has an unsupported font selection.")]
    ThemeFont,
    #[error("The theme has an invalid sidebar preference.")]
    ThemeSidebar,
    #[error("Theme contrast must be between 0 and 100.")]
    ThemeContrast,
    #[error("The theme has an unsupported preset.")]
    ThemePreset,
}

fn record(value: &Value) -> Option<&Object> {
    value.as_object()
}

fn field<'a>(o: &'a Object, key: &str) -> Option<&'a Value> {
    o.get(key)
}

fn bool_field(o: &Object, key: &str) -> Option<bool> {
    o.get(key).and_then(Value::as_bool)
}

fn finite_number(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|n| n.is_finite())
}

fn hex_field(o: &Object, key: &str) -> Option<String> {
    o.get(key).and_then(Value::as_str).filter(|s| is_hex_color(s)).map(str::to_uppercase)
}

/// `String(value)` for a JSON value.
pub fn js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => js_number_to_string(*n),
        Value::String(s) => s.as_str().to_owned(),
        Value::Array(items) => items
            .iter()
            .map(|item| if item.is_null() { String::new() } else { js_string(item) })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}

/// `clamp(Math.round(n), lo, hi)`.
fn round_clamp(n: f64, lo: f64, hi: f64) -> f64 {
    hi.min(lo.max(js_round(n)))
}

fn normalize_variant(value: Option<&Value>, fallback: &ThemeVariant) -> ThemeVariant {
    let Some(o) = value.and_then(record) else { return fallback.clone() };
    let preset = o.get("preset").and_then(Value::as_str).and_then(ThemeSelection::parse).unwrap_or(fallback.preset);
    ThemeVariant {
        preset,
        accent: hex_field(o, "accent").unwrap_or_else(|| fallback.accent.clone()),
        background: hex_field(o, "background").unwrap_or_else(|| fallback.background.clone()),
        foreground: hex_field(o, "foreground").unwrap_or_else(|| fallback.foreground.clone()),
        ui_font: UiFont::from_value(o.get("uiFont")).unwrap_or(fallback.ui_font),
        code_font: CodeFont::from_value(o.get("codeFont")).unwrap_or(fallback.code_font),
        translucent_sidebar: bool_field(o, "translucentSidebar").unwrap_or(fallback.translucent_sidebar),
        contrast: finite_number(o.get("contrast")).map_or(fallback.contrast, |n| round_clamp(n, 0.0, 100.0)),
    }
}

fn normalize_stored_variant(value: Option<&Value>, fallback: &ThemeVariant, scheme: Scheme) -> ThemeVariant {
    if let Some(o) = value.and_then(record)
        && let Some(id) = PresetId::from_value(o.get("preset"))
    {
        // The colors are the preset's. Main resets the rest too, so a font, contrast or sidebar
        // chosen from chat is lost at once there (ELECTRON-DEFECTS).
        let preset = preset_variant(id, scheme);
        let chosen = normalize_variant(value, &preset);
        return ThemeVariant {
            accent: preset.accent,
            background: preset.background,
            foreground: preset.foreground,
            ..chosen
        };
    }
    normalize_variant(value, fallback)
}

/// `normalizeAppearanceConfig(value)`: never fails.
pub fn normalize(value: &Value) -> AppearanceConfig {
    let fallback = AppearanceConfig::default();
    let Some(o) = record(value) else { return fallback };
    AppearanceConfig {
        mode: AppearanceMode::from_value(o.get("mode")).unwrap_or(fallback.mode),
        light: normalize_stored_variant(o.get("light"), &fallback.light, Scheme::Light),
        dark: normalize_stored_variant(o.get("dark"), &fallback.dark, Scheme::Dark),
        pointer_cursors: bool_field(o, "pointerCursors").unwrap_or(fallback.pointer_cursors),
        auto_hide_composer_context: bool_field(o, "autoHideComposerContext")
            .unwrap_or(fallback.auto_hide_composer_context),
        show_composer_context_usage: bool_field(o, "showComposerContextUsage").unwrap_or(true),
        show_workspace_paths: bool_field(o, "showWorkspacePaths").unwrap_or(fallback.show_workspace_paths),
        workspace_path_format: WorkspacePathFormat::from_value(o.get("workspacePathFormat"))
            .unwrap_or(fallback.workspace_path_format),
        dock_icon: DockIcon::from_value(o.get("dockIcon")).unwrap_or(fallback.dock_icon),
        reduce_motion: ReduceMotionPref::from_value(o.get("reduceMotion")).unwrap_or(fallback.reduce_motion),
        ui_font_size: finite_number(o.get("uiFontSize")).map_or(fallback.ui_font_size, |n| round_clamp(n, 12.0, 18.0)),
        code_font_size: finite_number(o.get("codeFontSize"))
            .map_or(fallback.code_font_size, |n| round_clamp(n, 10.0, 18.0)),
        diff_markers: DiffMarkers::from_value(o.get("diffMarkers")).unwrap_or(fallback.diff_markers),
        font_smoothing: bool_field(o, "fontSmoothing").unwrap_or(fallback.font_smoothing),
        chat_width: ChatWidth::from_value(o.get("chatWidth")).unwrap_or(fallback.chat_width),
        chat_view_style: ChatViewStyle::from_value(o.get("chatViewStyle")).unwrap_or(fallback.chat_view_style),
        inline_visuals: InlineVisuals::from_value(o.get("inlineVisuals")).unwrap_or(fallback.inline_visuals),
        work_details: WorkDetails::from_value(o.get("workDetails")).unwrap_or(fallback.work_details),
        work_details_collapse_timing: CollapseTiming::from_value(o.get("workDetailsCollapseTiming"))
            .unwrap_or(fallback.work_details_collapse_timing),
        show_tool_activity: bool_field(o, "showToolActivity").or(fallback.show_tool_activity),
        busy_send_behavior: BusySend::from_value(o.get("busySendBehavior")).unwrap_or(fallback.busy_send_behavior),
        linux_title_bar: LinuxTitleBar::from_value(o.get("linuxTitleBar")).unwrap_or(fallback.linux_title_bar),
    }
}

/// [`normalize`] of an already typed config (a round trip through its JSON).
pub fn normalize_config(config: &AppearanceConfig) -> AppearanceConfig {
    normalize(&config.to_value())
}

fn present(o: &Object, key: &str) -> bool {
    o.contains_key(key)
}

fn is_version_one(value: Option<&Value>) -> bool {
    value.and_then(Value::as_f64) == Some(APPEARANCE_VERSION)
}

const REQUIRED: [&str; 10] = [
    "mode",
    "light",
    "dark",
    "pointerCursors",
    "dockIcon",
    "reduceMotion",
    "uiFontSize",
    "codeFontSize",
    "diffMarkers",
    "fontSmoothing",
];

fn verify_variant(variant: Option<&Value>, label: &'static str) -> Result<(), AppearanceError> {
    let Some(o) = variant.and_then(record) else { return Err(AppearanceError::VariantNotObject(label)) };
    for key in ["accent", "background", "foreground"] {
        if !o.get(key).and_then(Value::as_str).is_some_and(is_hex_color) {
            return Err(AppearanceError::VariantColor(label, key));
        }
    }
    if o.get("preset").and_then(Value::as_str).and_then(ThemeSelection::parse).is_none() {
        return Err(AppearanceError::VariantPreset(label));
    }
    if UiFont::from_value(o.get("uiFont")).is_none() || CodeFont::from_value(o.get("codeFont")).is_none() {
        return Err(AppearanceError::VariantFont(label));
    }
    if bool_field(o, "translucentSidebar").is_none() {
        return Err(AppearanceError::VariantSidebar(label));
    }
    match finite_number(o.get("contrast")) {
        Some(c) if (0.0..=100.0).contains(&c) => Ok(()),
        _ => Err(AppearanceError::VariantContrast(label)),
    }
}

/// `parseAppearanceConfig(value)`: strict validation with the TS error copy.
pub fn parse_strict(value: &Value) -> Result<AppearanceConfig, AppearanceError> {
    let Some(o) = record(value) else { return Err(AppearanceError::NotObject) };
    if present(o, "version") && !is_version_one(o.get("version")) {
        return Err(AppearanceError::UnsupportedVersion);
    }
    if REQUIRED.iter().any(|key| !present(o, key)) {
        return Err(AppearanceError::Incomplete);
    }
    let normalized = normalize(value);
    let defined = |key: &str| present(o, key);
    if defined("workDetails") && WorkDetails::from_value(field(o, "workDetails")).is_none() {
        return Err(AppearanceError::WorkDetails);
    }
    if defined("workDetailsCollapseTiming")
        && CollapseTiming::from_value(field(o, "workDetailsCollapseTiming")).is_none()
    {
        return Err(AppearanceError::CollapseTiming);
    }
    if defined("busySendBehavior") && BusySend::from_value(field(o, "busySendBehavior")).is_none() {
        return Err(AppearanceError::BusySend);
    }
    if defined("showToolActivity") && bool_field(o, "showToolActivity").is_none() {
        return Err(AppearanceError::ShowToolActivity);
    }
    if defined("showWorkspacePaths") && bool_field(o, "showWorkspacePaths").is_none() {
        return Err(AppearanceError::WorkspacePathVisibility);
    }
    if defined("workspacePathFormat")
        && field(o, "workspacePathFormat").and_then(Value::as_str) != Some(normalized.workspace_path_format.as_str())
    {
        return Err(AppearanceError::WorkspacePathFormat);
    }
    if defined("autoHideComposerContext") && bool_field(o, "autoHideComposerContext").is_none() {
        return Err(AppearanceError::ComposerContext);
    }
    if defined("showComposerContextUsage") && bool_field(o, "showComposerContextUsage").is_none() {
        return Err(AppearanceError::ComposerContextUsage);
    }
    if defined("chatWidth") && ChatWidth::from_value(field(o, "chatWidth")).is_none() {
        return Err(AppearanceError::ChatWidth);
    }
    if defined("chatViewStyle") && ChatViewStyle::from_value(field(o, "chatViewStyle")).is_none() {
        return Err(AppearanceError::ChatViewStyle);
    }
    if defined("inlineVisuals") && InlineVisuals::from_value(field(o, "inlineVisuals")).is_none() {
        return Err(AppearanceError::InlineVisuals);
    }
    if defined("linuxTitleBar") && LinuxTitleBar::from_value(field(o, "linuxTitleBar")).is_none() {
        return Err(AppearanceError::LinuxTitleBar);
    }
    verify_variant(field(o, "light"), "Light")?;
    verify_variant(field(o, "dark"), "Dark")?;
    let mut issues = theme_variant_safety_issues(&normalized.light, Scheme::Light);
    issues.extend(theme_variant_safety_issues(&normalized.dark, Scheme::Dark));
    if !issues.is_empty() {
        return Err(AppearanceError::Unsafe(issues.join(" ")));
    }
    if bool_field(o, "pointerCursors").is_none() || bool_field(o, "fontSmoothing").is_none() {
        return Err(AppearanceError::Toggles);
    }
    let same = |key: &str, wire: &str| field(o, key).and_then(Value::as_str) == Some(wire);
    if !same("mode", normalized.mode.as_str())
        || !same("dockIcon", normalized.dock_icon.as_str())
        || !same("reduceMotion", normalized.reduce_motion.as_str())
        || !same("diffMarkers", normalized.diff_markers.as_str())
    {
        return Err(AppearanceError::UnsupportedOption);
    }
    let same_number = |key: &str, n: f64| field(o, key).and_then(Value::as_f64) == Some(n);
    if !same_number("uiFontSize", normalized.ui_font_size) || !same_number("codeFontSize", normalized.code_font_size) {
        return Err(AppearanceError::FontSizes);
    }
    Ok(normalized)
}

/// `parseThemeVariantJson(text, scheme)`.
pub fn parse_theme_variant_json(text: &str, scheme: Scheme) -> Result<ThemeVariant, AppearanceError> {
    let value = aiden_json::parse(text).map_err(|_| AppearanceError::InvalidJson)?;
    let Some(o) = record(&value) else { return Err(AppearanceError::ThemeNotObject) };
    if present(o, "version") && !is_version_one(o.get("version")) {
        return Err(AppearanceError::ThemeVersion);
    }
    if let Some(claimed) = o.get("scheme")
        && claimed.as_str() != Some(scheme.as_str())
    {
        return Err(AppearanceError::WrongScheme(js_string(claimed), scheme.as_str()));
    }
    let candidate_value = match o.get("theme") {
        Some(theme) if theme.is_object() => theme,
        _ => &value,
    };
    let Some(candidate) = record(candidate_value) else { return Err(AppearanceError::ThemeNotObject) };
    for key in ["accent", "background", "foreground"] {
        if !candidate.get(key).and_then(Value::as_str).is_some_and(is_hex_color) {
            return Err(AppearanceError::ThemeColor(key));
        }
    }
    if UiFont::from_value(candidate.get("uiFont")).is_none()
        || CodeFont::from_value(candidate.get("codeFont")).is_none()
    {
        return Err(AppearanceError::ThemeFont);
    }
    if bool_field(candidate, "translucentSidebar").is_none() {
        return Err(AppearanceError::ThemeSidebar);
    }
    match finite_number(candidate.get("contrast")) {
        Some(c) if (0.0..=100.0).contains(&c) => {}
        _ => return Err(AppearanceError::ThemeContrast),
    }
    if present(candidate, "preset")
        && candidate.get("preset").and_then(Value::as_str).and_then(ThemeSelection::parse).is_none()
    {
        return Err(AppearanceError::ThemePreset);
    }
    let normalized = normalize_variant(Some(candidate_value), &preset_variant(PresetId::Aiden, scheme));
    let claimed = PresetId::from_value(candidate.get("preset"));
    let matches_claimed = claimed.is_some_and(|id| {
        let values = preset_variant(id, scheme);
        normalized.accent == values.accent
            && normalized.background == values.background
            && normalized.foreground == values.foreground
            && normalized.ui_font == values.ui_font
            && normalized.code_font == values.code_font
            && normalized.translucent_sidebar == values.translucent_sidebar
            && normalized.contrast == values.contrast
    });
    let result = ThemeVariant {
        preset: match claimed {
            Some(id) if matches_claimed => ThemeSelection::Preset(id),
            _ => ThemeSelection::Custom,
        },
        ..normalized
    };
    let issues = theme_variant_safety_issues(&result, scheme);
    if !issues.is_empty() {
        return Err(AppearanceError::Unsafe(issues.join(" ")));
    }
    Ok(result)
}

/// `serializeThemeVariant(variant, scheme)`: `{version, scheme, theme}` with 2-space indent.
pub fn serialize_theme_variant(variant: &ThemeVariant, scheme: Scheme) -> String {
    let mut o = Object::new();
    o.insert("version", Value::Number(APPEARANCE_VERSION));
    o.insert("scheme", Value::from(scheme.as_str()));
    o.insert("theme", variant.to_value());
    to_string_pretty(&Value::Object(o))
}
