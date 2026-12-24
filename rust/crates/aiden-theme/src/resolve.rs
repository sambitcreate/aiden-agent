//! Ports renderer/shared/appearance.ts (`resolveThemeTokens`, `selectedPalette`,
//! `uiFontStack`, `codeFontStack`).
//!
//! The runtime token engine: the same 69 custom properties, in the same order and spelling, the
//! TS resolver emits.

use aiden_json::js_to_fixed;

use crate::color::{SolidFill, alpha_hex, contrast_correct, contrast_ratio, foreground_for_fill, mix_hex, solid_fill};
use crate::config::{CodeFont, PresetId, Scheme, ThemeSelection, ThemeVariant, UiFont};
use crate::generated::{CODE_FONT_STACKS, UI_FONT_STACKS};
use crate::mixes::parse_css_color;
use crate::tokens::{Palette, Rgba};

/// The number of tokens `resolve_theme_tokens` emits.
pub const RESOLVED_TOKEN_COUNT: usize = 69;

/// What `resolveThemeTokens` returns: ordered `(name, value)` pairs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedTokens {
    css: Vec<(&'static str, String)>,
}

impl ResolvedTokens {
    /// `tokens[name]`.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.css.iter().find(|(n, _)| *n == name).map(|(_, v)| v.as_str())
    }

    /// `tokens[name]`, or the empty string when the resolver does not emit it.
    pub fn css(&self, name: &str) -> &str {
        self.get(name).unwrap_or("")
    }

    /// A token as an sRGB colour (`#RRGGBB` or `rgb(R G B / A)`); transparent black when absent.
    pub fn rgba(&self, name: &str) -> Rgba {
        self.get(name).and_then(parse_css_color).unwrap_or(Rgba::new(0, 0, 0, 0.0))
    }

    /// Every pair, in `Object.entries` order.
    pub fn iter(&self) -> impl Iterator<Item = (&'static str, &str)> {
        self.css.iter().map(|(n, v)| (*n, v.as_str()))
    }

    /// The number of tokens.
    pub fn len(&self) -> usize {
        self.css.len()
    }

    /// Never true for resolver output.
    pub fn is_empty(&self) -> bool {
        self.css.is_empty()
    }
}

/// `selectedPalette`: custom variants read the Aiden preset's semantic hues.
pub fn selected_palette(variant: &ThemeVariant, scheme: Scheme) -> &'static Palette {
    match variant.preset {
        ThemeSelection::Custom => PresetId::Aiden.preset().palette(scheme),
        ThemeSelection::Preset(id) => id.preset().palette(scheme),
    }
}

/// `uiFontStack`.
pub fn ui_font_stack(font: UiFont) -> &'static str {
    UI_FONT_STACKS[font as usize]
}

/// `codeFontStack`.
pub fn code_font_stack(font: CodeFont) -> &'static str {
    CODE_FONT_STACKS[font as usize]
}

/// `Number((x).toFixed(3))`.
fn fixed3(x: f64) -> f64 {
    js_to_fixed(x, 3).parse::<f64>().unwrap_or(x)
}

/// `resolveThemeTokens(variant, scheme, systemHighContrast)`.
pub fn resolve_theme_tokens(variant: &ThemeVariant, scheme: Scheme, system_high_contrast: bool) -> ResolvedTokens {
    let palette = selected_palette(variant, scheme);
    let contrast = ((variant.contrast + if system_high_contrast { 20.0 } else { 0.0 }) / 100.0).clamp(0.0, 1.0);
    let contrast = if contrast.is_nan() { f64::NAN } else { contrast };
    let foreground = variant.foreground.as_str();
    let background = variant.background.as_str();
    let accent = variant.accent.as_str();
    let light = scheme == Scheme::Light;
    let custom = variant.preset == ThemeSelection::Custom;
    let raised = if custom {
        mix_hex(
            background,
            if light { "#FFFFFF" } else { foreground },
            if light { 0.72 } else { 0.08 + contrast * 0.04 },
        )
    } else {
        palette.raised.to_owned()
    };
    let sidebar = if custom {
        mix_hex(background, foreground, 0.025 + contrast * if light { 0.025 } else { 0.045 })
    } else {
        palette.sidebar.to_owned()
    };
    let control_alpha = fixed3(0.055 + contrast * 0.065);
    let input_alpha = fixed3(0.035 + contrast * 0.035);
    let well_alpha = fixed3(0.018 + contrast * 0.024);
    let list_hover_alpha = fixed3(0.035 + contrast * 0.04);
    let selection_alpha = if light { 0.12 } else { 0.18 };
    let control_tint = mix_hex(background, foreground, control_alpha);
    let selection_tint = mix_hex(background, accent, selection_alpha);
    let well_tint = mix_hex(&raised, foreground, well_alpha);
    let text_surfaces: Vec<String> =
        vec![background.to_owned(), sidebar.clone(), raised.clone(), control_tint, selection_tint, well_tint];
    let row_tints: Vec<String> = vec![
        mix_hex(&sidebar, accent, selection_alpha),
        mix_hex(&raised, accent, selection_alpha),
        mix_hex(&sidebar, foreground, list_hover_alpha),
        mix_hex(&raised, foreground, list_hover_alpha),
    ];
    let readable = |preferred: &str, minimum: f64, fallbacks: &[&str]| {
        contrast_correct(
            &contrast_correct(preferred, &text_surfaces, minimum, fallbacks),
            &row_tints,
            minimum.min(4.5),
            fallbacks,
        )
    };
    let fg_accent = [foreground, accent];
    let toolbar_icon = readable(&mix_hex(foreground, "#FFFFFF", if light { 0.3 } else { 0.08 }), 3.0, &fg_accent);
    let secondary_base = readable(
        &if custom {
            mix_hex(background, foreground, if light { 0.64 } else { 0.7 })
        } else {
            palette.secondary.to_owned()
        },
        4.75,
        &fg_accent,
    );
    let text_secondary = readable(&mix_hex(&secondary_base, foreground, 0.28), 4.75, &fg_accent);
    let text_tertiary = readable(&mix_hex(&secondary_base, foreground, 0.14), 4.75, &fg_accent);
    let text_quaternary = readable(&secondary_base, 4.75, &fg_accent);
    let border_alpha = 0.09 + contrast * 0.12;
    let accent_foreground =
        if contrast_ratio(accent, "#FFFFFF") >= contrast_ratio(accent, "#000000") { "#FFFFFF" } else { "#000000" };
    let accent_contrast_target = if accent_foreground == "#FFFFFF" { "#000000" } else { "#FFFFFF" };
    let accent_hover = mix_hex(accent, accent_contrast_target, if light { 0.07 } else { 0.14 });
    let accent_active = mix_hex(accent, accent_contrast_target, if light { 0.14 } else { 0.22 });
    let support_red = readable(palette.danger, 4.75, &fg_accent);
    let accent_text = readable(accent, 4.5, &[foreground]);
    let accent_fill: SolidFill = solid_fill(accent, light);
    let danger_fill: SolidFill = solid_fill(if light { &support_red } else { palette.danger }, light);
    let support_green = readable(palette.success, 4.75, &fg_accent);
    let support_warning = readable(palette.warning, 4.75, &fg_accent);
    let corrected = |preferred: &str| contrast_correct(preferred, &text_surfaces, 4.75, &fg_accent);
    let syntax_keyword = corrected(if light { "#C83349" } else { "#FF7F8D" });
    let syntax_string =
        corrected(&if light { mix_hex("#176B58", accent, 0.12) } else { mix_hex("#8CE0C6", accent, 0.12) });
    let syntax_number =
        corrected(&if light { mix_hex("#2D5BA7", accent, 0.22) } else { mix_hex("#92BFFF", accent, 0.24) });
    let syntax_title =
        corrected(&if light { mix_hex("#7546A8", accent, 0.12) } else { mix_hex("#D4A8FF", accent, 0.12) });
    let syntax_variable = corrected(if light { "#C45C19" } else { "#FFB06B" });

    let mut css: Vec<(&'static str, String)> = Vec::with_capacity(RESOLVED_TOKEN_COUNT);
    let tones: [(&'static str, &'static str, &str); 4] = [
        ("--status-accent-surface", "--status-accent", accent),
        ("--status-red-surface", "--status-red", support_red.as_str()),
        ("--status-green-surface", "--status-green", support_green.as_str()),
        ("--status-warning-surface", "--status-warning", support_warning.as_str()),
    ];
    for (surface_name, text_name, color) in tones {
        css.push((surface_name, alpha_hex(color, 0.08)));
        let fills: Vec<String> = text_surfaces.iter().map(|surface| mix_hex(surface, color, 0.08)).collect();
        css.push((text_name, contrast_correct(&mix_hex(color, foreground, 0.35), &fills, 4.75, &[foreground])));
    }
    let focus_ring = contrast_correct(foreground, &text_surfaces, 3.0, &[foreground]);
    let terminal_black = corrected(&mix_hex(background, foreground, if light { 0.18 } else { 0.1 }));
    let terminal_blue = corrected(&mix_hex(accent, if light { "#233C75" } else { "#D8E7FF" }, 0.22));
    let terminal_magenta = corrected(if light { "#895A9D" } else { "#DCBAFF" });
    let terminal_cyan = corrected(if light { "#367D8C" } else { "#91E9EE" });
    let terminal_white = corrected(if light { "#DDE2E8" } else { foreground });
    let rest: [(&'static str, String); 61] = [
        ("--text-primary", foreground.to_owned()),
        ("--toolbar-icon", toolbar_icon),
        ("--text-secondary", text_secondary),
        ("--text-tertiary", text_tertiary.clone()),
        ("--text-quaternary", text_quaternary),
        ("--surface-background", alpha_hex(background, 1.0)),
        ("--surface-sidebar", alpha_hex(&sidebar, if variant.translucent_sidebar { 0.78 } else { 1.0 })),
        ("--surface-popover", raised.clone()),
        ("--surface-context-bar", alpha_hex(&sidebar, 0.8)),
        ("--surface-control", alpha_hex(foreground, control_alpha)),
        ("--surface-control-hover", alpha_hex(foreground, control_alpha + 0.045)),
        ("--surface-control-active", alpha_hex(foreground, control_alpha + 0.1)),
        ("--surface-input", alpha_hex(foreground, input_alpha)),
        ("--surface-well", alpha_hex(foreground, well_alpha)),
        ("--surface-list-hover", alpha_hex(foreground, list_hover_alpha)),
        ("--surface-list-selection", alpha_hex(accent, selection_alpha)),
        ("--border-field", alpha_hex(foreground, border_alpha)),
        ("--border-separator", alpha_hex(foreground, 0.055 + contrast * 0.07)),
        ("--accent", accent.to_owned()),
        ("--accent-text", accent_text),
        ("--accent-foreground", accent_foreground.to_owned()),
        ("--accent-hover", accent_hover),
        ("--accent-active", accent_active),
        ("--focus-ring", focus_ring),
        ("--fill-accent", accent_fill.fill),
        ("--fill-accent-foreground", accent_fill.foreground),
        ("--fill-accent-hover", accent_fill.hover),
        ("--fill-accent-active", accent_fill.active),
        ("--fill-danger", danger_fill.fill),
        ("--fill-danger-foreground", danger_fill.foreground),
        ("--fill-danger-hover", danger_fill.hover),
        ("--fill-danger-active", danger_fill.active),
        ("--support-red", support_red.clone()),
        ("--support-red-foreground", foreground_for_fill(&support_red, light).to_owned()),
        ("--support-green", support_green.clone()),
        ("--support-green-foreground", foreground_for_fill(&support_green, light).to_owned()),
        ("--support-warning", support_warning.clone()),
        ("--support-warning-foreground", foreground_for_fill(&support_warning, light).to_owned()),
        ("--window-gradient-start", alpha_hex(background, if variant.translucent_sidebar { 0.98 } else { 1.0 })),
        (
            "--window-gradient-end",
            alpha_hex(&mix_hex(background, &sidebar, 0.55), if variant.translucent_sidebar { 0.94 } else { 1.0 }),
        ),
        ("--glass-fill", alpha_hex(&sidebar, if variant.translucent_sidebar { 0.68 } else { 0.96 })),
        ("--syntax-comment", text_tertiary),
        ("--syntax-keyword", syntax_keyword),
        ("--syntax-string", syntax_string),
        ("--syntax-number", syntax_number),
        ("--syntax-title", syntax_title),
        ("--syntax-variable", syntax_variable),
        ("--terminal-background", raised),
        ("--terminal-foreground", foreground.to_owned()),
        ("--terminal-cursor", accent.to_owned()),
        ("--terminal-selection", alpha_hex(accent, if light { 0.2 } else { 0.3 })),
        ("--terminal-black", terminal_black),
        ("--terminal-red", support_red),
        ("--terminal-green", support_green),
        ("--terminal-yellow", support_warning),
        ("--terminal-blue", terminal_blue),
        ("--terminal-magenta", terminal_magenta),
        ("--terminal-cyan", terminal_cyan),
        ("--terminal-white", terminal_white),
        ("--theme-canvas", background.to_owned()),
        ("--theme-sidebar", sidebar),
    ];
    css.extend(rest);
    ResolvedTokens { css }
}
