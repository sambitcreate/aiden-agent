//! The resolver and the generated statics against `rust/parity/fixtures/design/tokens.json`,
//! which `rust/tools/ts-fixtures/design/tokens.mjs` emits from the TS sources (plan 5.1): every
//! preset × scheme × contrast × Increase Contrast × translucent sidebar combination and nine
//! custom variants resolve to the exact TS strings, and `src/generated.rs` matches the fixture.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]

use aiden_json::Value;
use aiden_testkit::repo_file;
use aiden_theme::generated::*;
use aiden_theme::tokens::ShadowSpec;
use aiden_theme::{
    CodeFont, PRESETS, PresetId, RESOLVED_TOKEN_COUNT, Scheme, ThemeSelection, ThemeVariant, UiFont, preset_variant,
    resolve_theme_tokens,
};

fn fixture() -> Value {
    aiden_json::parse(&repo_file("rust/parity/fixtures/design/tokens.json")).unwrap()
}

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or_else(|| panic!("{key} is a string"))
}

fn n(v: &Value, key: &str) -> f64 {
    v.get(key).and_then(Value::as_f64).unwrap_or_else(|| panic!("{key} is a number"))
}

fn b(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or_else(|| panic!("{key} is a boolean"))
}

fn scheme(v: &Value) -> Scheme {
    Scheme::parse(s(v, "scheme")).unwrap()
}

fn assert_tokens(variant: &ThemeVariant, scheme: Scheme, high_contrast: bool, expected: &Value, label: &str) {
    let resolved = resolve_theme_tokens(variant, scheme, high_contrast);
    let expected = expected.as_array().unwrap();
    assert_eq!(resolved.len(), RESOLVED_TOKEN_COUNT, "{label}");
    assert_eq!(expected.len(), RESOLVED_TOKEN_COUNT, "{label}");
    for ((name, value), pair) in resolved.iter().zip(expected) {
        let pair = pair.as_array().unwrap();
        assert_eq!(Some(name), pair[0].as_str(), "{label}: token order");
        // `#1093` (UI-29): `tokens.json` was generated from pre-merge v0.72 TS where canvas and
        // non-translucent window gradients used translucent alphas; `#1093` makes them opaque
        // (`1.000`) to eliminate macOS WindowServer idle compositing overhead.
        let expected_str = pair[1].as_str().unwrap();
        let expected_value = match name {
            "--surface-background" => expected_str.replacen("/ 0.940)", "/ 1.000)", 1),
            "--window-gradient-start" if !variant.translucent_sidebar => {
                expected_str.replacen("/ 0.980)", "/ 1.000)", 1)
            }
            "--window-gradient-end" if !variant.translucent_sidebar => expected_str.replacen("/ 0.940)", "/ 1.000)", 1),
            _ => expected_str.to_owned(),
        };
        assert_eq!(value, expected_value.as_str(), "{label}: {name}");
    }
}

#[test]
fn resolved_tokens_equal_the_ts_resolver_for_every_preset_combination() {
    let doc = fixture();
    let cases = doc.get("resolved").and_then(Value::as_array).unwrap();
    assert_eq!(cases.len(), 120);
    for case in cases {
        let id = PresetId::parse(s(case, "preset")).unwrap();
        let scheme = scheme(case);
        let variant = ThemeVariant {
            contrast: n(case, "contrast"),
            translucent_sidebar: b(case, "translucentSidebar"),
            ..preset_variant(id, scheme)
        };
        let label = format!(
            "{}/{}/{}/{}/{}",
            id.as_str(),
            scheme.as_str(),
            variant.contrast,
            b(case, "highContrast"),
            variant.translucent_sidebar
        );
        assert_tokens(&variant, scheme, b(case, "highContrast"), case.get("tokens").unwrap(), &label);
    }
}

#[test]
fn resolved_tokens_equal_the_ts_resolver_for_custom_variants() {
    let doc = fixture();
    let cases = doc.get("custom").and_then(Value::as_array).unwrap();
    assert_eq!(cases.len(), 9);
    for (index, case) in cases.iter().enumerate() {
        let v = case.get("variant").unwrap();
        let variant = ThemeVariant {
            preset: ThemeSelection::parse(s(v, "preset")).unwrap(),
            accent: s(v, "accent").to_owned(),
            background: s(v, "background").to_owned(),
            foreground: s(v, "foreground").to_owned(),
            ui_font: UiFont::parse(s(v, "uiFont")).unwrap(),
            code_font: CodeFont::parse(s(v, "codeFont")).unwrap(),
            translucent_sidebar: b(v, "translucentSidebar"),
            contrast: n(v, "contrast"),
        };
        let label = format!("custom #{index}");
        assert_tokens(&variant, scheme(case), b(case, "highContrast"), case.get("tokens").unwrap(), &label);
    }
}

fn assert_pairs(expected: &Value, actual: &[(&str, &str)], label: &str) {
    let expected = expected.as_object().unwrap();
    let keys: Vec<&str> = expected.keys().map(String::as_str).collect();
    let actual_keys: Vec<&str> = actual.iter().map(|(k, _)| *k).collect();
    assert_eq!(actual_keys, keys, "{label}: names and order");
    for (k, v) in actual {
        assert_eq!(expected.get(k).and_then(Value::as_str), Some(*v), "{label}: {k}");
    }
}

fn assert_shadows(expected: &Value, actual: &[ShadowSpec], label: &str) {
    let expected = expected.as_array().unwrap();
    assert_eq!(expected.len(), actual.len(), "{label}");
    for (e, a) in expected.iter().zip(actual) {
        let color = e.get("color").and_then(Value::as_array).unwrap();
        let c: Vec<f64> = color.iter().map(|v| v.as_f64().unwrap()).collect();
        assert_eq!(b(e, "inset"), a.inset, "{label}");
        assert_eq!(
            [n(e, "x"), n(e, "y"), n(e, "blur"), n(e, "spread")],
            [f64::from(a.x), f64::from(a.y), f64::from(a.blur), f64::from(a.spread)],
            "{label}"
        );
        assert_eq!([c[0], c[1], c[2]], [f64::from(a.color.r), f64::from(a.color.g), f64::from(a.color.b)], "{label}");
        assert!((c[3] - f64::from(a.color.a)).abs() < 1e-6, "{label}");
    }
}

fn close(a: f32, b: f64) -> bool {
    (f64::from(a) - b).abs() < 1e-6
}

#[test]
fn generated_statics_match_the_fixture() {
    let doc = fixture();
    let presets = doc.get("presets").and_then(Value::as_array).unwrap();
    assert_eq!(presets.len(), PRESETS.len());
    for (json, preset) in presets.iter().zip(PRESETS.iter()) {
        assert_eq!(s(json, "id"), preset.id.as_str());
        assert_eq!(s(json, "label"), preset.label);
        for scheme in [Scheme::Light, Scheme::Dark] {
            let palette = json.get(scheme.as_str()).unwrap();
            for (slot, value) in preset.palette(scheme).slots() {
                assert_eq!(s(palette, slot), value, "{} {} {slot}", preset.id.as_str(), scheme.as_str());
            }
        }
    }
    assert_eq!(s(&doc, "appearanceStorageKey"), APPEARANCE_STORAGE_KEY);

    let stacks = doc.get("fontStacks").unwrap();
    for (i, font) in UiFont::ALL.iter().enumerate() {
        assert_eq!(s(stacks.get("ui").unwrap(), font.as_str()), UI_FONT_STACKS[i]);
    }
    for (i, font) in CodeFont::ALL.iter().enumerate() {
        assert_eq!(s(stacks.get("code").unwrap(), font.as_str()), CODE_FONT_STACKS[i]);
    }
    let widths = doc.get("chatWidths").and_then(Value::as_array).unwrap();
    for (json, (id, label, max)) in widths.iter().zip(CHAT_WIDTHS.iter()) {
        assert_eq!((s(json, "id"), s(json, "label"), s(json, "maxWidth")), (*id, *label, *max));
    }

    let statics = doc.get("static").unwrap();
    assert_pairs(statics.get("theme").unwrap(), THEME_INLINE, "@theme inline");
    assert_pairs(statics.get("light").unwrap(), STATIC_LIGHT, ":root");
    assert_pairs(statics.get("dark").unwrap(), STATIC_DARK, ":root.dark");

    let radii = doc.get("radii").unwrap();
    for (name, value) in [
        ("xs", RADII.xs),
        ("sm", RADII.sm),
        ("control", RADII.control),
        ("button", RADII.button),
        ("menu", RADII.menu),
        ("card", RADII.card),
        ("dialog", RADII.dialog),
        ("popover", RADII.popover),
        ("sheet", RADII.sheet),
        ("composer", RADII.composer),
        ("pill", RADII.pill),
    ] {
        assert!(close(value, n(radii, name)), "radius {name}");
    }

    let typography = doc.get("typography").unwrap();
    for (name, step) in [
        ("heading1", TYPE_STEPS.heading1),
        ("heading2", TYPE_STEPS.heading2),
        ("large-strong", TYPE_STEPS.large_strong),
        ("regular", TYPE_STEPS.regular),
        ("strong", TYPE_STEPS.strong),
        ("small", TYPE_STEPS.small),
        ("small-strong", TYPE_STEPS.small_strong),
        ("mini", TYPE_STEPS.mini),
    ] {
        let e = typography.get(name).unwrap();
        assert!(close(step.size, n(e, "size")) && close(step.line_height, n(e, "lineHeight")), "text-{name}");
    }

    let elevations = doc.get("elevations").unwrap();
    for (scheme, table) in [("light", &ELEVATION_LIGHT), ("dark", &ELEVATION_DARK)] {
        for (name, layers) in table.all() {
            assert_shadows(elevations.get(scheme).unwrap().get(name).unwrap(), layers, &format!("{scheme} {name}"));
        }
    }

    let motion = doc.get("motion").unwrap();
    let durations = motion.get("durationsMs").unwrap();
    assert!(close(MOTION.small_ms, n(durations, "small")));
    assert!(close(MOTION.fast_ms, n(durations, "fast")));
    assert!(close(MOTION.exit_ms, n(durations, "exit")));
    assert!(close(MOTION.large_ms, n(durations, "large")));
    assert!(close(MOTION.reduced_ms, n(motion.get("reducedDurationsMs").unwrap(), "small")));
    let easings = motion.get("easings").unwrap();
    for (name, curve) in
        [("standard", MOTION.standard), ("emphasized", MOTION.emphasized), ("decelerate", MOTION.decelerate)]
    {
        let e: Vec<f64> =
            easings.get(name).and_then(Value::as_array).unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
        assert!(curve.iter().zip(&e).all(|(a, b)| close(*a, *b)) && e.len() == 4, "easing {name}");
    }
    assert!(close(MOTION.popup_scale, n(motion, "popupScale")));
    assert!(close(MOTION.press_distance, n(motion, "pressDistance")));

    let z = doc.get("z").unwrap();
    for (name, value) in [
        ("sticky", Z.sticky),
        ("dropdown", Z.dropdown),
        ("overlay", Z.overlay),
        ("modal", Z.modal),
        ("popover", Z.popover),
        ("toast", Z.toast),
    ] {
        assert_eq!(f64::from(value), n(z, name), "z-{name}");
    }

    let sonner = doc.get("sonner").unwrap();
    assert!(close(SONNER.offset, n(sonner, "offset")));
    assert!(close(SONNER.lifetime_ms, n(sonner, "lifetimeMs")));
    assert_eq!(SONNER.visible as f64, n(sonner, "visible"));
    assert!(close(SONNER.width, n(sonner, "width")));
    assert!(close(SONNER.gap, n(sonner, "gap")));
    assert!(close(SONNER.time_before_unmount_ms, n(sonner, "timeBeforeUnmountMs")));
    assert!(close(SONNER.swipe_threshold, n(sonner, "swipeThreshold")));

    let layout = doc.get("layout").unwrap();
    let sidebar = layout.get("sidebar").unwrap();
    assert!(close(SIDEBAR.default, n(sidebar, "default")));
    assert!(close(SIDEBAR.min, n(sidebar, "min")));
    assert!(close(SIDEBAR.max, n(sidebar, "max")));
    let tooltip = layout.get("tooltip").unwrap();
    assert!(close(TOOLTIP.delay_ms, n(tooltip, "delayMs")));
    assert!(close(TOOLTIP.skip_delay_ms, n(tooltip, "skipDelayMs")));

    let base = doc.get("windowBase").unwrap();
    assert_eq!(s(base, "light"), WINDOW_BASE_LIGHT);
    assert_eq!(s(base, "dark"), WINDOW_BASE_DARK);

    let settings = doc.get("settings").unwrap();
    assert_eq!(s(settings, "--settings-card-radius"), format!("{}px", SETTINGS.card_radius));
    assert_eq!(
        s(settings, "--settings-card-fill"),
        format!("color-mix(in srgb, var(--surface-popover) {}%, transparent)", SETTINGS.card_fill_popover_percent)
    );
    assert_eq!(s(settings, "--settings-row-inset"), format!("{}px", SETTINGS.row_inset));
    assert_eq!(s(settings, "--settings-row-gap"), format!("{}px", SETTINGS.row_gap));
}
