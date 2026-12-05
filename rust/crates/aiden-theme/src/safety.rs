//! Ports renderer/shared/appearance.ts (`themeVariantSafetyIssues`).
//!
//! WCAG gates for a theme variant. The copy reaches Settings and the Remote API, so it matches
//! the TS strings exactly. The custom `raised`/`sidebar` mixes here use the slightly different
//! amounts the TS function uses (`0.12`, `0.05`/`0.07`).

use aiden_json::js_to_fixed;

use crate::color::{contrast_ratio, mix_hex};
use crate::config::{Scheme, ThemeSelection, ThemeVariant};
use crate::resolve::selected_palette;

/// `themeVariantSafetyIssues(variant, scheme)`.
pub fn theme_variant_safety_issues(variant: &ThemeVariant, scheme: Scheme) -> Vec<String> {
    let label = match scheme {
        Scheme::Light => "Light theme",
        Scheme::Dark => "Dark theme",
    };
    let light = scheme == Scheme::Light;
    let palette = selected_palette(variant, scheme);
    let custom = variant.preset == ThemeSelection::Custom;
    let raised = if custom {
        mix_hex(
            &variant.background,
            if light { "#FFFFFF" } else { &variant.foreground },
            if light { 0.72 } else { 0.12 },
        )
    } else {
        palette.raised.to_owned()
    };
    let sidebar = if custom {
        mix_hex(&variant.background, &variant.foreground, if light { 0.05 } else { 0.07 })
    } else {
        palette.sidebar.to_owned()
    };
    let mut issues = Vec::new();
    let text_ratio = contrast_ratio(&variant.foreground, &variant.background)
        .min(contrast_ratio(&variant.foreground, &sidebar))
        .min(contrast_ratio(&variant.foreground, &raised));
    if text_ratio < 4.5 {
        issues.push(format!(
            "{label} foreground needs at least 4.5:1 contrast against its surfaces (currently {}:1).",
            js_to_fixed(text_ratio, 2)
        ));
    }
    let weakest = contrast_ratio(&variant.accent, &variant.background)
        .min(contrast_ratio(&variant.accent, &sidebar))
        .min(contrast_ratio(&variant.accent, &raised));
    if weakest < 4.5 {
        issues.push(format!(
            "{label} accent needs at least 4.5:1 contrast against its surfaces (currently {}:1).",
            js_to_fixed(weakest, 2)
        ));
    }
    let on_accent = contrast_ratio(&variant.accent, "#FFFFFF").max(contrast_ratio(&variant.accent, "#000000"));
    if on_accent < 4.5 {
        issues.push(format!("{label} accent cannot provide readable control text."));
    }
    issues
}
