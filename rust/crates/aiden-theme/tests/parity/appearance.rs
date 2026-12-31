//! port-of: renderer/shared/appearance.test.ts

use aiden_json::{Value, js_round, json};
use aiden_testkit::repo_file;
use aiden_theme::{
    AppearanceConfig, ChatWidth, PRESETS, PresetId, ResolvedTokens, Scheme, ThemeSelection, ThemeVariant,
    contrast_ratio, normalize, parse_strict, parse_theme_variant_json, preset_variant, resolve_theme_tokens,
    serialize_theme_variant, statics::static_block, theme_variant_safety_issues,
};

const NORMAL_TEXT_TOKENS: [&str; 21] = [
    "--text-secondary",
    "--text-tertiary",
    "--text-quaternary",
    "--syntax-comment",
    "--syntax-keyword",
    "--syntax-string",
    "--syntax-number",
    "--syntax-title",
    "--syntax-variable",
    "--support-red",
    "--support-green",
    "--support-warning",
    "--terminal-foreground",
    "--terminal-black",
    "--terminal-red",
    "--terminal-green",
    "--terminal-yellow",
    "--terminal-blue",
    "--terminal-magenta",
    "--terminal-cyan",
    "--terminal-white",
];

const SCHEMES: [Scheme; 2] = [Scheme::Light, Scheme::Dark];

fn channel(hex: &str, offset: usize) -> f64 {
    f64::from(u8::from_str_radix(&hex[offset..offset + 2], 16).unwrap())
}

fn mix_hex_for_contrast_test(from: &str, to: &str, amount: f64) -> String {
    let mixed: Vec<String> = [1, 3, 5]
        .iter()
        .map(|&o| {
            let v = js_round(channel(from, o) + (channel(to, o) - channel(from, o)) * amount);
            format!("{:02x}", v as i64)
        })
        .collect();
    format!("#{}", mixed.join(""))
}

fn composite_token(base: &str, overlay: &str) -> String {
    let inner = overlay
        .strip_prefix("rgb(")
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or_else(|| panic!("Expected an emitted alpha color, got {overlay}"));
    let (rgb, alpha) =
        inner.split_once(" / ").unwrap_or_else(|| panic!("Expected an emitted alpha color, got {overlay}"));
    let channels: Vec<u8> = rgb.split(' ').map(|c| c.parse().unwrap()).collect();
    assert_eq!(channels.len(), 3, "Expected an emitted alpha color, got {overlay}");
    let color = format!("#{:02x}{:02x}{:02x}", channels[0], channels[1], channels[2]);
    mix_hex_for_contrast_test(base, &color, alpha.parse().unwrap())
}

fn t<'a>(tokens: &'a ResolvedTokens, name: &str) -> &'a str {
    tokens.get(name).unwrap_or_else(|| panic!("resolver emits {name}"))
}

fn actual_surfaces(tokens: &ResolvedTokens) -> Vec<String> {
    vec![
        t(tokens, "--theme-canvas").to_owned(),
        t(tokens, "--theme-sidebar").to_owned(),
        t(tokens, "--surface-popover").to_owned(),
        composite_token(t(tokens, "--theme-canvas"), t(tokens, "--surface-control")),
        composite_token(t(tokens, "--theme-canvas"), t(tokens, "--surface-list-selection")),
        composite_token(t(tokens, "--surface-popover"), t(tokens, "--surface-well")),
    ]
}

fn with_contrast(id: PresetId, scheme: Scheme, contrast: f64) -> ThemeVariant {
    ThemeVariant { contrast, ..preset_variant(id, scheme) }
}

fn custom(base: ThemeVariant, accent: &str, background: &str, foreground: &str) -> ThemeVariant {
    ThemeVariant {
        preset: ThemeSelection::Custom,
        accent: accent.to_owned(),
        background: background.to_owned(),
        foreground: foreground.to_owned(),
        ..base
    }
}

fn each_theme_setting(mut run: impl FnMut(&ResolvedTokens, &str, Scheme)) {
    for preset in &PRESETS {
        for scheme in SCHEMES {
            let default_contrast = preset_variant(preset.id, scheme).contrast;
            for contrast in [0.0, default_contrast, 100.0] {
                for high_contrast in [false, true] {
                    let tokens =
                        resolve_theme_tokens(&with_contrast(preset.id, scheme, contrast), scheme, high_contrast);
                    let label = format!("{}/{}/{contrast}/{high_contrast}", preset.id.as_str(), scheme.as_str());
                    run(&tokens, &label, scheme);
                }
            }
        }
    }
}

/// ts: colored status labels remain readable on their actual fills across presets and contrast settings
#[test]
fn colored_status_labels_remain_readable_on_their_actual_fills() {
    each_theme_setting(|tokens, label, _| {
        for surface in actual_surfaces(tokens) {
            for tone in ["accent", "red", "green", "warning"] {
                let fill = composite_token(&surface, t(tokens, &format!("--status-{tone}-surface")));
                assert!(
                    contrast_ratio(t(tokens, &format!("--status-{tone}")), &fill) >= 4.75,
                    "{label}: {tone} on {fill}"
                );
            }
            assert!(contrast_ratio(t(tokens, "--text-quaternary"), &surface) >= 4.75);
        }
        assert_eq!(t(tokens, "--focus-ring"), t(tokens, "--text-primary"), "keyboard focus is neutral");
        assert_ne!(t(tokens, "--status-green"), t(tokens, "--status-red"), "statuses keep distinct colors");
    });
}

fn hex_hue(hex: &str) -> f64 {
    let [red, green, blue] = [1, 3, 5].map(|o| channel(hex, o) / 255.0);
    let max = red.max(green).max(blue);
    let delta = max - red.min(green).min(blue);
    if delta == 0.0 {
        return 0.0;
    }
    let sector = if max == red {
        ((green - blue) / delta) % 6.0
    } else if max == green {
        (blue - red) / delta + 2.0
    } else {
        (red - green) / delta + 4.0
    };
    (sector * 60.0 + 360.0) % 360.0
}

/// ts: solid accent and danger fills carry WCAG AA content in every state
#[test]
fn solid_accent_and_danger_fills_carry_wcag_aa_content_in_every_state() {
    each_theme_setting(|tokens, label, _| {
        for role in ["accent", "danger"] {
            for state in ["", "-hover", "-active"] {
                assert!(
                    contrast_ratio(
                        t(tokens, &format!("--fill-{role}{state}")),
                        t(tokens, &format!("--fill-{role}-foreground"))
                    ) >= 4.5,
                    "{label}: --fill-{role}{state}"
                );
            }
            assert_ne!(
                t(tokens, &format!("--fill-{role}-hover")),
                t(tokens, &format!("--fill-{role}")),
                "{label}: {role} hover"
            );
            assert_ne!(
                t(tokens, &format!("--fill-{role}-active")),
                t(tokens, &format!("--fill-{role}-hover")),
                "{label}: {role} active"
            );
        }
    });
}

/// ts: dark themes put white content on a deepened fill that keeps the theme hue
#[test]
fn dark_themes_put_white_content_on_a_deepened_fill_that_keeps_the_theme_hue() {
    for preset in &PRESETS {
        let tokens = resolve_theme_tokens(&preset_variant(preset.id, Scheme::Dark), Scheme::Dark, false);
        let id = preset.id.as_str();
        assert_eq!(t(&tokens, "--fill-danger-foreground"), "#FFFFFF", "{id} danger");
        assert!((hex_hue(t(&tokens, "--fill-danger")) - hex_hue(preset.dark.danger)).abs() < 3.0, "{id} danger hue");
        if preset.id == PresetId::Monochrome {
            continue;
        }
        assert_eq!(t(&tokens, "--fill-accent-foreground"), "#FFFFFF", "{id} accent");
        assert!((hex_hue(t(&tokens, "--fill-accent")) - hex_hue(preset.dark.accent)).abs() < 3.0, "{id} accent hue");
    }
    let monochrome = resolve_theme_tokens(&preset_variant(PresetId::Monochrome, Scheme::Dark), Scheme::Dark, false);
    assert_eq!(t(&monochrome, "--fill-accent"), "#FFFFFF");
    assert_eq!(t(&monochrome, "--fill-accent-foreground"), "#000000");
    let base = preset_variant(PresetId::Aiden, Scheme::Dark);
    let yellow_variant = ThemeVariant { preset: ThemeSelection::Custom, accent: "#FFE14D".into(), ..base };
    let yellow = resolve_theme_tokens(&yellow_variant, Scheme::Dark, false);
    assert!(contrast_ratio(t(&yellow, "--fill-accent"), t(&yellow, "--fill-accent-foreground")) >= 4.5);
}

/// ts: light themes keep their existing accent fill and white control text
#[test]
fn light_themes_keep_their_existing_accent_fill_and_white_control_text() {
    for preset in &PRESETS {
        let tokens = resolve_theme_tokens(&preset_variant(preset.id, Scheme::Light), Scheme::Light, false);
        let id = preset.id.as_str();
        assert_eq!(t(&tokens, "--fill-accent"), t(&tokens, "--accent"), "{id}");
        assert_eq!(t(&tokens, "--fill-accent-foreground"), t(&tokens, "--accent-foreground"), "{id}");
        assert_eq!(t(&tokens, "--fill-danger"), t(&tokens, "--support-red"), "{id}");
        assert_eq!(t(&tokens, "--fill-danger-foreground"), "#FFFFFF", "{id}");
    }
}

/// ts: text stays readable on hovered and selected rows in the sidebar and menus
#[test]
fn text_stays_readable_on_hovered_and_selected_rows_in_the_sidebar_and_menus() {
    each_theme_setting(|tokens, label, _| {
        let mut rows = Vec::new();
        for surface in [t(tokens, "--theme-sidebar"), t(tokens, "--surface-popover")] {
            rows.push(composite_token(surface, t(tokens, "--surface-list-hover")));
            rows.push(composite_token(surface, t(tokens, "--surface-list-selection")));
        }
        for row in &rows {
            for role in [
                "--text-secondary",
                "--text-tertiary",
                "--text-quaternary",
                "--accent-text",
                "--support-red",
                "--support-green",
                "--support-warning",
            ] {
                assert!(contrast_ratio(t(tokens, role), row) >= 4.5, "{label}: {role} on {row}");
            }
            assert!(contrast_ratio(t(tokens, "--toolbar-icon"), row) >= 3.0, "{label}: toolbar icon on {row}");
        }
    });
}

/// ts: the shared mobile appearance fixture exactly matches Electron presets
#[test]
fn the_shared_mobile_appearance_fixture_exactly_matches_electron_presets() {
    let fixture = aiden_json::parse(&repo_file("protocol/aiden-appearance-v1.json")).unwrap();
    assert_eq!(fixture.get("version").and_then(Value::as_f64), Some(1.0));
    let presets = fixture.get("presets").and_then(Value::as_array).unwrap();
    assert_eq!(presets.len(), PRESETS.len());
    for (json_preset, preset) in presets.iter().zip(PRESETS.iter()) {
        let keys: Vec<&str> = json_preset.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(keys, ["id", "label", "light", "dark"]);
        assert_eq!(json_preset.get("id").and_then(Value::as_str), Some(preset.id.as_str()));
        assert_eq!(json_preset.get("label").and_then(Value::as_str), Some(preset.label));
        for scheme in SCHEMES {
            let palette = json_preset.get(scheme.as_str()).and_then(Value::as_object).unwrap();
            let slots = preset.palette(scheme).slots();
            assert_eq!(palette.len(), slots.len(), "{} {}", preset.id.as_str(), scheme.as_str());
            for (name, value) in slots {
                assert_eq!(
                    palette.get(name).and_then(Value::as_str),
                    Some(value),
                    "{} {} {name}",
                    preset.id.as_str(),
                    scheme.as_str()
                );
            }
        }
    }
}

fn assert_semantic_contrast(
    variant: &ThemeVariant,
    scheme: Scheme,
    label: &str,
    minimum_text_ratio: f64,
    include_composite_surfaces: bool,
) {
    let tokens = resolve_theme_tokens(variant, scheme, false);
    let surfaces = [t(&tokens, "--theme-canvas"), t(&tokens, "--theme-sidebar"), t(&tokens, "--surface-popover")];
    let all = actual_surfaces(&tokens);
    for role in NORMAL_TEXT_TOKENS {
        let terminal = role == "--terminal-foreground";
        let required = if terminal { 4.5 } else { minimum_text_ratio };
        let mut evaluated: Vec<&str> = surfaces.to_vec();
        if !terminal && include_composite_surfaces {
            evaluated.extend(all[3..].iter().map(String::as_str));
        }
        for surface in evaluated {
            assert!(
                contrast_ratio(t(&tokens, role), surface) >= required,
                "{label} {role} remains readable at {required}:1 on {surface}"
            );
        }
    }
    for support in ["red", "green", "warning"] {
        assert!(
            contrast_ratio(
                t(&tokens, &format!("--support-{support}")),
                t(&tokens, &format!("--support-{support}-foreground"))
            ) >= 4.5,
            "{label} {support} fill has readable content"
        );
    }
    for state in ["--accent", "--accent-hover", "--accent-active"] {
        assert!(
            contrast_ratio(t(&tokens, state), t(&tokens, "--accent-foreground")) >= 4.5,
            "{label} {state} has readable control content"
        );
    }
    for surface in surfaces {
        assert!(contrast_ratio(t(&tokens, "--toolbar-icon"), surface) >= 3.0, "{label} toolbar icon on {surface}");
        assert!(contrast_ratio(t(&tokens, "--focus-ring"), surface) >= 3.0, "{label} focus ring on {surface}");
    }
}

/// ts: the built-in theme pairs remain readable and avoid black dark canvases
#[test]
fn the_built_in_theme_pairs_remain_readable_and_avoid_black_dark_canvases() {
    for preset in &PRESETS {
        let label = preset.label;
        assert!(contrast_ratio(preset.light.canvas, preset.light.foreground) >= 7.0, "{label} light contrast");
        assert!(contrast_ratio(preset.dark.canvas, preset.dark.foreground) >= 7.0, "{label} dark contrast");
        assert_ne!(preset.dark.canvas, "#000000");
        assert_ne!(preset.dark.raised, "#000000");
        for (light_surface, dark_surface, name) in [
            (preset.light.canvas, preset.dark.canvas, "canvas"),
            (preset.light.sidebar, preset.dark.sidebar, "sidebar"),
            (preset.light.raised, preset.dark.raised, "raised"),
        ] {
            assert!(contrast_ratio(preset.light.accent, light_surface) >= 4.5, "{label} light accent on {name}");
            assert!(contrast_ratio(preset.dark.accent, dark_surface) >= 4.5, "{label} dark accent on {name}");
        }
        assert!(theme_variant_safety_issues(&preset_variant(preset.id, Scheme::Light), Scheme::Light).is_empty());
        assert!(theme_variant_safety_issues(&preset_variant(preset.id, Scheme::Dark), Scheme::Dark).is_empty());
    }
    assert_eq!(PRESETS[0].dark.canvas, "#181B21");
}

/// ts: built-in themes keep light neutrals softer and dark neutrals calmer
#[test]
fn built_in_themes_keep_light_neutrals_softer_and_dark_neutrals_calmer() {
    let expected: [(PresetId, &str, &str, &str); 10] = [
        (PresetId::Aiden, "#3D3F41", "#D1D4DA", "#3E97F6"),
        (PresetId::Slate, "#3A434E", "#D1D6DE", "#21A9BE"),
        (PresetId::Berry, "#443F4A", "#D5CFD6", "#E8629F"),
        (PresetId::Moss, "#3F4943", "#D1D6D3", "#42B596"),
        (PresetId::Paper, "#373329", "#F5F4F1", "#C9A97C"),
        (PresetId::Calm, "#373329", "#F5F4F1", "#D9A86C"),
        (PresetId::Graphite, "#38383B", "#D4D4D8", "#A1A1AA"),
        (PresetId::Dusk, "#37423F", "#CFE0DD", "#2DD4BF"),
        (PresetId::Midnight, "#38405A", "#D2D8E6", "#7FA0F0"),
        (PresetId::Monochrome, "#000000", "#FFFFFF", "#FFFFFF"),
    ];
    for (id, light, dark, dark_accent) in expected {
        let preset = id.preset();
        assert_eq!(preset.light.foreground, light, "{} light foreground", preset.label);
        assert_eq!(preset.dark.foreground, dark, "{} dark foreground", preset.label);
        assert_eq!(preset.dark.accent, dark_accent, "{} dark accent", preset.label);
    }
    let light = resolve_theme_tokens(&preset_variant(PresetId::Aiden, Scheme::Light), Scheme::Light, false);
    let dark = resolve_theme_tokens(&preset_variant(PresetId::Aiden, Scheme::Dark), Scheme::Dark, false);
    assert_eq!(t(&light, "--text-primary"), "#3D3F41");
    assert_eq!(t(&light, "--text-secondary"), "#535862");
    assert_eq!(t(&light, "--text-quaternary"), "#5C626F");
    assert_eq!(t(&light, "--surface-control"), "rgb(61 63 65 / 0.084)");
    assert_eq!(t(&dark, "--text-primary"), "#D1D4DA");
    assert_eq!(t(&dark, "--text-secondary"), "#B0B7C0");
    assert_eq!(t(&dark, "--text-quaternary"), "#A3ACB6");
    assert_eq!(t(&dark, "--surface-control"), "rgb(209 212 218 / 0.094)");
    assert_eq!(t(&dark, "--accent"), "#3E97F6");
}

/// ts: monochrome inverts accent control text and keeps status hues distinct from its neutral accent
#[test]
fn monochrome_inverts_accent_control_text_and_keeps_status_hues_distinct() {
    let light = resolve_theme_tokens(&preset_variant(PresetId::Monochrome, Scheme::Light), Scheme::Light, false);
    let dark = resolve_theme_tokens(&preset_variant(PresetId::Monochrome, Scheme::Dark), Scheme::Dark, false);
    assert_eq!(t(&light, "--accent"), "#000000");
    assert_eq!(t(&light, "--accent-foreground"), "#FFFFFF");
    assert_eq!(t(&dark, "--accent"), "#FFFFFF");
    assert_eq!(t(&dark, "--accent-foreground"), "#000000");
    for tokens in [&light, &dark] {
        for tone in ["--support-red", "--support-green", "--support-warning"] {
            assert_ne!(t(tokens, tone), t(tokens, "--accent"), "{tone} stays chromatic");
            assert_ne!(t(tokens, tone), t(tokens, "--text-primary"), "{tone} is not collapsed to text");
        }
    }
}

/// ts: paper and calm share warm neutrals but remain visually distinct
#[test]
fn paper_and_calm_share_warm_neutrals_but_remain_visually_distinct() {
    let paper = PresetId::Paper.preset();
    let calm = PresetId::Calm.preset();
    for scheme in SCHEMES {
        let (p, c) = (paper.palette(scheme), calm.palette(scheme));
        assert_ne!(p.canvas, c.canvas, "canvases differ");
        assert_ne!(p.sidebar, c.sidebar, "sidebars differ");
        assert_ne!(p.accent, c.accent, "accents differ");
    }
    assert!(
        contrast_ratio(paper.light.canvas, "#000000") > contrast_ratio(calm.light.canvas, "#000000"),
        "paper light canvas is lighter than calm"
    );
}

/// ts: every built-in theme keeps semantic foregrounds above 4.75 on base and composite surfaces
#[test]
fn every_built_in_theme_keeps_semantic_foregrounds_above_4_75() {
    for preset in &PRESETS {
        for scheme in SCHEMES {
            let label = format!("{} {}", preset.label, scheme.as_str());
            assert_semantic_contrast(&preset_variant(preset.id, scheme), scheme, &label, 4.75, true);
        }
    }
}

/// ts: custom themes clash-correct semantic colors without rejecting safe primitives
#[test]
fn custom_themes_clash_correct_semantic_colors_without_rejecting_safe_primitives() {
    let collision = custom(preset_variant(PresetId::Aiden, Scheme::Dark), "#000000", "#FF5E57", "#000000");
    assert!(theme_variant_safety_issues(&collision, Scheme::Dark).is_empty());
    assert_semantic_contrast(&collision, Scheme::Dark, "danger-collision custom dark", 4.5, false);

    let boundary = custom(preset_variant(PresetId::Aiden, Scheme::Light), "#6E6E6E", "#FFFFFF", "#000000");
    assert!(theme_variant_safety_issues(&boundary, Scheme::Light).is_empty());
    assert_semantic_contrast(&boundary, Scheme::Light, "boundary-accent custom light", 4.5, false);

    let toolbar = ThemeVariant {
        contrast: 0.0,
        ..custom(preset_variant(PresetId::Aiden, Scheme::Light), "#000000", "#7B7B7B", "#000000")
    };
    assert!(theme_variant_safety_issues(&toolbar, Scheme::Light).is_empty());
    assert_semantic_contrast(&toolbar, Scheme::Light, "toolbar-collision custom light", 4.5, false);

    let sidebar = ThemeVariant {
        contrast: 100.0,
        ..custom(preset_variant(PresetId::Aiden, Scheme::Light), "#000000", "#FFFFFF", "#767676")
    };
    let issues = theme_variant_safety_issues(&sidebar, Scheme::Light).join(" ").to_lowercase();
    assert!(issues.contains("foreground needs at least 4.5:1 contrast against its surfaces"), "{issues}");
}

/// ts: appearance normalization refreshes named presets without overwriting custom themes
#[test]
fn appearance_normalization_refreshes_named_presets_without_overwriting_custom_themes() {
    let stale = AppearanceConfig {
        light: ThemeVariant { accent: "#087F8C".into(), ..preset_variant(PresetId::Slate, Scheme::Light) },
        dark: ThemeVariant {
            accent: "#0A84FF".into(),
            background: "#0E1116".into(),
            ..preset_variant(PresetId::Aiden, Scheme::Dark)
        },
        ..AppearanceConfig::default()
    };
    let normalized = normalize(&stale.to_value());
    assert_eq!(normalized.light, preset_variant(PresetId::Slate, Scheme::Light));
    assert_eq!(normalized.dark, preset_variant(PresetId::Aiden, Scheme::Dark));

    let custom_dark = ThemeVariant {
        preset: ThemeSelection::Custom,
        accent: "#A18FFF".into(),
        background: "#20242C".into(),
        ..preset_variant(PresetId::Aiden, Scheme::Dark)
    };
    let mut partial = aiden_json::Object::new();
    partial.insert("dark", custom_dark.to_value());
    assert_eq!(normalize(&Value::Object(partial)).dark, custom_dark);
}

/// ts: appearance normalization safely clamps user-controlled values
#[test]
fn appearance_normalization_safely_clamps_user_controlled_values() {
    let normalized = normalize(&json!({
        "mode": "dark",
        "light": { "contrast": -12 },
        "dark": { "contrast": 112, "accent": "not-a-color" },
        "uiFontSize": 99,
        "codeFontSize": 1,
        "reduceMotion": "always",
    }));
    assert_eq!(normalized.mode.as_str(), "dark");
    assert_eq!(normalized.light.contrast, 0.0);
    assert_eq!(normalized.dark.contrast, 100.0);
    assert_eq!(normalized.dark.accent, "#3E97F6");
    assert_eq!(normalized.ui_font_size, 18.0);
    assert_eq!(normalized.code_font_size, 10.0);
    assert_eq!(normalized.reduce_motion.as_str(), "system");
    assert_eq!(AppearanceConfig::default().diff_markers.as_str(), "symbols");
    assert_eq!(normalize(&json!({})).diff_markers.as_str(), "symbols");
}

fn defaults_without(key: &str) -> Value {
    let mut value = AppearanceConfig::default().to_value();
    value.as_object_mut().unwrap().remove(key);
    value
}

fn with(mut value: Value, key: &str, field: Value) -> Value {
    value.as_object_mut().unwrap().insert(key, field);
    value
}

fn rejects(value: &Value, pattern: &str) {
    match parse_strict(value) {
        Ok(_) => panic!("expected parseAppearanceConfig to reject ({pattern})"),
        Err(e) => {
            let message = e.to_string();
            assert!(message.to_lowercase().contains(&pattern.to_lowercase()), "{message} !~ {pattern}");
        }
    }
}

fn round_trip(value: &Value) -> Value {
    aiden_json::parse(&aiden_json::to_string(value)).unwrap()
}

/// ts: composer context auto-hide defaults on and preserves explicit saved preferences
#[test]
fn composer_context_auto_hide_defaults_on_and_preserves_explicit_saved_preferences() {
    assert!(AppearanceConfig::default().auto_hide_composer_context);
    assert!(normalize(&json!({})).auto_hide_composer_context);
    assert!(normalize(&json!({ "autoHideComposerContext": "false" })).auto_hide_composer_context);
    for enabled in [false, true] {
        let stored = with(AppearanceConfig::default().to_value(), "autoHideComposerContext", Value::Bool(enabled));
        assert_eq!(parse_strict(&round_trip(&stored)).unwrap().auto_hide_composer_context, enabled);
    }
    let legacy = defaults_without("autoHideComposerContext");
    assert!(parse_strict(&legacy).unwrap().auto_hide_composer_context);
    rejects(&with(legacy, "autoHideComposerContext", "yes".into()), "boolean");
}

/// ts: inline visuals default to automatic, migrate legacy settings, and reject unknown modes
#[test]
fn inline_visuals_default_to_automatic_migrate_legacy_settings_and_reject_unknown_modes() {
    assert_eq!(AppearanceConfig::default().inline_visuals.as_str(), "automatic");
    let legacy = defaults_without("inlineVisuals");
    assert_eq!(parse_strict(&legacy).unwrap().inline_visuals.as_str(), "automatic");
    for mode in ["automatic", "on_request", "off"] {
        let stored = with(AppearanceConfig::default().to_value(), "inlineVisuals", mode.into());
        assert_eq!(parse_strict(&round_trip(&stored)).unwrap().inline_visuals.as_str(), mode);
    }
    assert_eq!(normalize(&json!({ "inlineVisuals": "sometimes" })).inline_visuals.as_str(), "automatic");
    assert_eq!(normalize(&json!({ "inlineVisuals": "off" })).inline_visuals.as_str(), "off");
    rejects(&with(legacy, "inlineVisuals", "sometimes".into()), "inline visuals");
}

/// ts: the Linux title bar preference defaults to automatic, migrates legacy settings, and rejects unknown values
#[test]
fn the_linux_title_bar_preference_defaults_to_automatic() {
    assert_eq!(AppearanceConfig::default().linux_title_bar.as_str(), "auto");
    let legacy = defaults_without("linuxTitleBar");
    assert_eq!(parse_strict(&legacy).unwrap().linux_title_bar.as_str(), "auto");
    for value in ["auto", "aiden", "system"] {
        let stored = with(AppearanceConfig::default().to_value(), "linuxTitleBar", value.into());
        assert_eq!(parse_strict(&round_trip(&stored)).unwrap().linux_title_bar.as_str(), value);
    }
    assert_eq!(normalize(&json!({ "linuxTitleBar": "native" })).linux_title_bar.as_str(), "auto");
    rejects(&with(legacy, "linuxTitleBar", "native".into()), "title bar");
}

/// ts: chat width defaults to the original column, migrates legacy settings, and rejects unknown widths
#[test]
fn chat_width_defaults_to_the_original_column_migrates_legacy_settings_and_rejects_unknown_widths() {
    assert_eq!(AppearanceConfig::default().chat_width, ChatWidth::Default);
    assert_eq!(AppearanceConfig::default().chat_width.max_width(), "52rem");
    let legacy = defaults_without("chatWidth");
    assert_eq!(parse_strict(&legacy).unwrap().chat_width, ChatWidth::Default);
    for width in ["narrow", "wide", "full"] {
        let stored = with(AppearanceConfig::default().to_value(), "chatWidth", width.into());
        assert_eq!(parse_strict(&round_trip(&stored)).unwrap().chat_width.as_str(), width);
    }
    let rem = |w: ChatWidth| w.max_width().trim_end_matches("rem").parse::<f64>().unwrap();
    assert!(rem(ChatWidth::Narrow) < rem(ChatWidth::Default));
    assert!(rem(ChatWidth::Default) < rem(ChatWidth::Wide));
    assert_eq!(ChatWidth::Full.max_width(), "none");
    assert_eq!(normalize(&json!({ "chatWidth": "huge" })).chat_width, ChatWidth::Default);
    rejects(&with(legacy.clone(), "chatWidth", "huge".into()), "chat width");
    rejects(&with(legacy, "chatWidth", Value::Number(900.0)), "chat width");
}

/// rust-only
#[test]
fn chat_view_style_defaults_to_classic_round_trips_cards_and_rejects_unknown_values() {
    assert_eq!(AppearanceConfig::default().chat_view_style, aiden_theme::ChatViewStyle::Classic);
    assert_eq!(aiden_theme::ChatViewStyle::Cards.label(), "Magnetic cards");
    assert_eq!(aiden_theme::ChatViewStyle::Classic.label(), "Classic scroll");
    let legacy = defaults_without("chatViewStyle");
    assert_eq!(parse_strict(&legacy).unwrap().chat_view_style, aiden_theme::ChatViewStyle::Classic);
    let stored = with(AppearanceConfig::default().to_value(), "chatViewStyle", "cards".into());
    assert_eq!(parse_strict(&round_trip(&stored)).unwrap().chat_view_style, aiden_theme::ChatViewStyle::Cards);
    assert_eq!(normalize(&json!({ "chatViewStyle": "grid" })).chat_view_style, aiden_theme::ChatViewStyle::Classic);
    rejects(&with(legacy, "chatViewStyle", "grid".into()), "chat layout style");
}

/// ts: strict appearance parsing rejects incomplete and unsafe IPC payloads
#[test]
fn strict_appearance_parsing_rejects_incomplete_and_unsafe_ipc_payloads() {
    rejects(&json!({ "mode": "dark" }), "incomplete");
    let mut invalid = AppearanceConfig::default();
    invalid.dark.background = "black".into();
    rejects(&invalid.to_value(), "background color");
    let mut unsupported = AppearanceConfig::default().to_value();
    let dark = unsupported.as_object_mut().unwrap().get_mut("dark").unwrap().as_object_mut().unwrap();
    dark.insert("preset", "solarized".into());
    rejects(&unsupported, "unsupported preset");
    rejects(&with(AppearanceConfig::default().to_value(), "pointerCursors", "yes".into()), "boolean");
    let mut unreadable = AppearanceConfig::default();
    unreadable.light.preset = ThemeSelection::Custom;
    unreadable.light.foreground = unreadable.light.background.clone();
    rejects(&unreadable.to_value(), "4.5:1 contrast");

    let mut popover = AppearanceConfig::default();
    popover.light = custom(popover.light.clone(), "#000000", "#767676", "#FFFFFF");
    rejects(&popover.to_value(), "foreground needs at least 4.5:1 contrast against its surfaces");
}

/// ts: per-scheme theme JSON round-trips without losing editable fields
#[test]
fn per_scheme_theme_json_round_trips_without_losing_editable_fields() {
    let original = ThemeVariant {
        preset: ThemeSelection::Custom,
        accent: "#A18FFF".into(),
        contrast: 73.0,
        translucent_sidebar: false,
        ..preset_variant(PresetId::Berry, Scheme::Dark)
    };
    let text = serialize_theme_variant(&original, Scheme::Dark);
    assert_eq!(parse_theme_variant_json(&text, Scheme::Dark).unwrap(), original);
    let wrong = parse_theme_variant_json(&text, Scheme::Light).unwrap_err().to_string();
    assert!(wrong.to_lowercase().contains("not a light theme"), "{wrong}");
    let v2 = aiden_json::to_string(&json!({ "version": 2, "scheme": "dark", "theme": original.to_value() }));
    let version = parse_theme_variant_json(&v2, Scheme::Dark).unwrap_err().to_string();
    assert!(version.to_lowercase().contains("unsupported version"), "{version}");
    let bare = r##"{"accent":"#7C5CFC","background":"#20242C","foreground":"#FFFFFF"}"##;
    let font = parse_theme_variant_json(bare, Scheme::Dark).unwrap_err().to_string();
    assert!(font.to_lowercase().contains("font selection"), "{font}");

    let mismatched = ThemeVariant { accent: "#A18FFF".into(), ..preset_variant(PresetId::Aiden, Scheme::Dark) };
    let parsed = parse_theme_variant_json(&aiden_json::to_string(&mismatched.to_value()), Scheme::Dark).unwrap();
    assert_eq!(parsed.preset, ThemeSelection::Custom);
}

/// ts: resolved dark tokens use the selected graphite canvas and accent
#[test]
fn resolved_dark_tokens_use_the_selected_graphite_canvas_and_accent() {
    let variant = ThemeVariant {
        background: "#20242C".into(),
        accent: "#7C5CFC".into(),
        preset: ThemeSelection::Custom,
        ..preset_variant(PresetId::Aiden, Scheme::Dark)
    };
    let tokens = resolve_theme_tokens(&variant, Scheme::Dark, false);
    assert_eq!(t(&tokens, "--accent"), "#7C5CFC");
    assert!(contrast_ratio(t(&tokens, "--accent"), t(&tokens, "--accent-foreground")) >= 4.5);
    assert!(t(&tokens, "--surface-background").starts_with("rgb(32 36 44"));
    assert_eq!(t(&tokens, "--surface-context-bar"), "rgb(41 45 53 / 0.800)");
    assert_ne!(t(&tokens, "--surface-popover"), "#000000");
}

/// ts: composer context surfaces keep the darker theme tint at eighty percent opacity
#[test]
fn composer_context_surfaces_keep_the_darker_theme_tint_at_eighty_percent_opacity() {
    let light = resolve_theme_tokens(&preset_variant(PresetId::Slate, Scheme::Light), Scheme::Light, false);
    let dark = resolve_theme_tokens(&preset_variant(PresetId::Aiden, Scheme::Dark), Scheme::Dark, false);
    assert_eq!(t(&light, "--surface-context-bar"), "rgb(230 235 242 / 0.800)");
    assert_eq!(t(&dark, "--surface-context-bar"), "rgb(32 36 44 / 0.800)");
}

/// ts: unsafe custom theme drafts report recovery guidance
#[test]
fn unsafe_custom_theme_drafts_report_recovery_guidance() {
    let variant = custom(preset_variant(PresetId::Aiden, Scheme::Light), "#FDFDFD", "#FFFFFF", "#FFFFFF");
    let issues = theme_variant_safety_issues(&variant, Scheme::Light);
    assert_eq!(issues.len(), 2);
    let joined = issues.join(" ").to_lowercase();
    assert!(joined.contains("foreground needs at least 4.5:1 contrast against its surfaces"));
    assert!(joined.contains("accent"));
}

/// rust-only (narrowed from the TS case "status primitives keep semantic fills and icons without decorative edges"; the case is excluded in the ledger)
///
/// Only the token half (static `:root` fallbacks agree with the resolver for Aiden) is checked
/// here; the Badge, Callout and RadioGroupItem look is not covered by a Rune test yet.
#[test]
fn status_primitives_keep_semantic_fills_and_icons_without_decorative_edges() {
    for scheme in SCHEMES {
        let tokens = resolve_theme_tokens(&preset_variant(PresetId::Aiden, scheme), scheme, false);
        let fallback = static_block(scheme);
        for (token, value) in tokens.iter().filter(|(name, _)| {
            ["--status-", "--text-", "--syntax-", "--support-", "--fill-", "--accent-text"]
                .iter()
                .any(|prefix| name.starts_with(prefix))
        }) {
            let declared = fallback.iter().find(|(k, _)| *k == token).map(|(_, v)| canonical(v));
            assert_eq!(declared, Some(canonical(value)), "{} fallback {token} matches the resolver", scheme.as_str());
        }
    }
}

/// ts: composer usage visibility defaults on for legacy settings and strictly validates explicit values
#[test]
fn composer_usage_visibility_defaults_on_for_legacy_settings() {
    let legacy = defaults_without("showComposerContextUsage");
    assert!(normalize(&legacy).show_composer_context_usage);
    assert!(parse_strict(&legacy).unwrap().show_composer_context_usage);
    assert!(
        !parse_strict(&with(legacy.clone(), "showComposerContextUsage", Value::Bool(false)))
            .unwrap()
            .show_composer_context_usage
    );
    rejects(&with(legacy, "showComposerContextUsage", "false".into()), "visibility");
}

/// ts: chat presentation preferences migrate, round-trip, and reject unsupported explicit values
#[test]
fn chat_presentation_preferences_migrate_round_trip_and_reject_unsupported_explicit_values() {
    let mut legacy = AppearanceConfig::default().to_value();
    for key in ["workDetails", "workDetailsCollapseTiming", "busySendBehavior"] {
        legacy.as_object_mut().unwrap().remove(key);
    }
    let migrated = parse_strict(&legacy).unwrap();
    assert_eq!(migrated.work_details.as_str(), "standard");
    assert_eq!(migrated.work_details_collapse_timing.as_str(), "completion");
    assert_eq!(migrated.busy_send_behavior.as_str(), "queue");
    let mut chosen = migrated.to_value();
    let o = chosen.as_object_mut().unwrap();
    o.insert("workDetails", "verbose".into());
    o.insert("workDetailsCollapseTiming", "next-input".into());
    o.insert("busySendBehavior", "steer".into());
    let restored = parse_strict(&round_trip(&chosen)).unwrap();
    assert_eq!(restored.work_details.as_str(), "verbose");
    assert_eq!(restored.work_details_collapse_timing.as_str(), "next-input");
    assert_eq!(restored.busy_send_behavior.as_str(), "steer");
    rejects(&with(migrated.to_value(), "workDetails", "hidden".into()), "work details mode");
    rejects(&with(migrated.to_value(), "workDetailsCollapseTiming", Value::Null), "collapse timing");
    rejects(&with(migrated.to_value(), "busySendBehavior", "interrupt".into()), "busy send behavior");
    assert_eq!(
        normalize(&json!({ "workDetails": "bad", "busySendBehavior": false })).work_details.as_str(),
        "standard"
    );
}

/// ts: Show tool activity stays unset until chosen, round-trips per device, and rejects non-boolean values
#[test]
fn show_tool_activity_stays_unset_until_chosen() {
    let legacy = AppearanceConfig::default();
    assert_eq!(normalize(&legacy.to_value()).show_tool_activity, None);
    assert_eq!(parse_strict(&legacy.to_value()).unwrap().show_tool_activity, None);
    let chosen = parse_strict(&round_trip(&with(legacy.to_value(), "showToolActivity", Value::Bool(false)))).unwrap();
    assert_eq!(chosen.show_tool_activity, Some(false));
    assert_eq!(normalize(&with(chosen.to_value(), "showToolActivity", "yes".into())).show_tool_activity, None);
    rejects(&with(legacy.to_value(), "showToolActivity", "true".into()), "tool activity");
}

/// rust-only
#[test]
fn resolved_canvas_and_window_gradient_are_opaque_unless_translucent_sidebar_is_enabled() {
    for scheme in SCHEMES {
        let opaque = ThemeVariant { translucent_sidebar: false, ..preset_variant(PresetId::Aiden, scheme) };
        let tokens = resolve_theme_tokens(&opaque, scheme, false);
        assert!(
            t(&tokens, "--surface-background").ends_with("/ 1.000)"),
            "{} --surface-background stays opaque",
            scheme.as_str()
        );
        assert!(
            t(&tokens, "--window-gradient-start").ends_with("/ 1.000)"),
            "{} --window-gradient-start stays opaque when translucent sidebar is off",
            scheme.as_str()
        );
        assert!(
            t(&tokens, "--window-gradient-end").ends_with("/ 1.000)"),
            "{} --window-gradient-end stays opaque when translucent sidebar is off",
            scheme.as_str()
        );

        let translucent = ThemeVariant { translucent_sidebar: true, ..preset_variant(PresetId::Aiden, scheme) };
        let t_tokens = resolve_theme_tokens(&translucent, scheme, false);
        assert!(t(&t_tokens, "--surface-background").ends_with("/ 1.000)"));
        assert!(t(&t_tokens, "--window-gradient-start").ends_with("/ 0.980)"));
        assert!(t(&t_tokens, "--window-gradient-end").ends_with("/ 0.940)"));
    }
}

/// A CSS value in lower case with no trailing zeros, as main compares them
/// (`renderer/shared/appearance.test.ts` `canonicalCss`): `0.080` is `0.08`.
fn canonical(css: &str) -> String {
    let lower = css.to_lowercase();
    let mut parts = lower.split('.');
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let digits = part.find(|c: char| !c.is_ascii_digit()).unwrap_or(part.len());
        let (fraction, rest) = part.split_at(digits);
        let kept = fraction.trim_end_matches('0');
        if fraction.is_empty() || !kept.is_empty() {
            out.push('.');
        }
        out.push_str(kept);
        out.push_str(rest);
    }
    out
}
