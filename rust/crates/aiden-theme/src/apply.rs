//! Ports renderer/lib/appearance-runtime.ts (`applyAppearanceConfig`, `effectiveAppearanceScheme`,
//! `prefersReducedMotion`).
//!
//! What the DOM attributes and CSS variables hold in Electron becomes one typed value here: the
//! effective scheme and variant (falling back to Aiden's preset when the chosen variant fails the
//! safety gates), the folded Reduce Motion, font stacks and the 69 resolved tokens.

use crate::config::{
    AppearanceConfig, AppearanceMode, PresetId, ReduceMotionPref, Scheme, ThemeVariant, preset_variant,
};
use crate::normalize::normalize_config;
use crate::resolve::{ResolvedTokens, code_font_stack, resolve_theme_tokens, ui_font_stack};
use crate::safety::theme_variant_safety_issues;

/// The system signals the platform reports (Rune `Cx` / `Runtime` system queries).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SystemAppearance {
    /// `prefers-color-scheme: dark` / `nativeTheme.shouldUseDarkColors`.
    pub dark: bool,
    /// Increase Contrast.
    pub high_contrast: bool,
    /// `prefers-reduced-motion: reduce`.
    pub reduced_motion: bool,
}

/// `AppliedAppearance` plus everything `applyAppearanceConfig` writes on `<html>`.
#[derive(Clone, Debug, PartialEq)]
pub struct AppliedAppearance {
    pub config: AppearanceConfig,
    pub scheme: Scheme,
    pub system_high_contrast: bool,
    /// `data-reduce-motion`: the setting folded with the system preference.
    pub reduce_motion: bool,
    /// The variant drawn (`data-theme` is its preset).
    pub variant: ThemeVariant,
    pub tokens: ResolvedTokens,
    /// `--font-ui-family`.
    pub ui_font_family: &'static str,
    /// `--font-code-family`.
    pub code_font_family: &'static str,
}

impl AppliedAppearance {
    /// `data-theme`.
    pub fn theme(&self) -> &'static str {
        self.variant.preset.as_str()
    }

    /// `--ui-font-size` in px.
    pub fn ui_font_size(&self) -> f32 {
        self.config.ui_font_size as f32
    }

    /// `--code-font-size` in px.
    pub fn code_font_size(&self) -> f32 {
        self.config.code_font_size as f32
    }

    /// Whether the window is dark.
    pub fn dark(&self) -> bool {
        self.scheme == Scheme::Dark
    }
}

/// `effectiveAppearanceScheme(config, nativeUsesDarkColors)`.
pub fn effective_scheme(mode: AppearanceMode, native_uses_dark_colors: bool) -> Scheme {
    match mode {
        AppearanceMode::Light => Scheme::Light,
        AppearanceMode::Dark => Scheme::Dark,
        AppearanceMode::System => {
            if native_uses_dark_colors {
                Scheme::Dark
            } else {
                Scheme::Light
            }
        }
    }
}

/// The folded Reduce Motion: On, or System while the OS asks for less motion.
pub fn reduce_motion(pref: ReduceMotionPref, system_reduced_motion: bool) -> bool {
    pref == ReduceMotionPref::On || (pref == ReduceMotionPref::System && system_reduced_motion)
}

/// `prefersReducedMotion()`: the applied value decides; before anything is applied the system
/// preference stands in.
pub fn prefers_reduced_motion(applied: Option<bool>, system_reduced_motion: bool) -> bool {
    applied.unwrap_or(system_reduced_motion)
}

/// `applyAppearanceConfig(value, nativeUsesDarkColors, systemHighContrast)`.
pub fn apply(config: &AppearanceConfig, system: SystemAppearance) -> AppliedAppearance {
    let config = normalize_config(config);
    let scheme = effective_scheme(config.mode, system.dark);
    let requested = config.variant(scheme);
    let variant = if theme_variant_safety_issues(requested, scheme).is_empty() {
        requested.clone()
    } else {
        preset_variant(PresetId::Aiden, scheme)
    };
    let tokens = resolve_theme_tokens(&variant, scheme, system.high_contrast);
    AppliedAppearance {
        reduce_motion: reduce_motion(config.reduce_motion, system.reduced_motion),
        ui_font_family: ui_font_stack(variant.ui_font),
        code_font_family: code_font_stack(variant.code_font),
        system_high_contrast: system.high_contrast,
        scheme,
        variant,
        tokens,
        config,
    }
}
