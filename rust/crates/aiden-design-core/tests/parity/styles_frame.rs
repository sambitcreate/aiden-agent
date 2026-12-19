//! port-of: renderer/shared/design-canvas/styles-frame.test.ts

use aiden_design_core::design_tokens::{AppCssVar, TokenClass};
use aiden_design_core::styles_frame::{
    CssVarFont, CssVarLength, DrawnPxKind, SafeFontFamily, StylesColor, StylesColorSchemeRow, StylesComponent,
    StylesComponentProperty, StylesComponentRef, StylesComponentRefStatus, StylesFinding, StylesFindingSeverity,
    StylesFontFamily, StylesLengthRow, StylesModel, StylesProse, StylesProseBlock, StylesProseBlockType, StylesTypePx,
    css_var_snapshot, drawn_px, safe_styles_font_family, styles_model,
};
use aiden_json::{Object, Value, json};

fn reply(over: &[(&str, Value)]) -> Value {
    let mut obj = Object::new();
    obj.insert("status", json!("ok"));
    obj.insert("appRoot", json!("web"));
    obj.insert("path", json!("web/DESIGN.md"));
    obj.insert("hash", json!("h1"));
    for (k, v) in over {
        obj.insert(*k, v.clone());
    }
    Value::Object(obj)
}

fn css_var(name: &str, value: &str) -> AppCssVar {
    AppCssVar { name: name.to_owned(), value: value.to_owned() }
}

/// ts: colors.light.primary and colors.dark.primary pair in one row; colors.dark.accent alone leaves its light cell empty; colors.brand stays in the base grid in file order
#[test]
fn colors_light_and_dark_pair_and_base_stays_in_file_order() {
    let model = styles_model(&reply(&[(
        "tokens",
        json!([
            { "path": "colors.surface", "kind": "color", "value": "#F5F5F5" },
            { "path": "colors.dark.accent", "kind": "color", "value": "#ff0000" },
            { "path": "colors.dark.primary", "kind": "color", "value": "#ffffff" },
            { "path": "colors.light.primary", "kind": "color", "value": "#000000" },
            { "path": "colors.brand", "kind": "color", "value": "#1A1C1E" },
        ]),
    )]));
    assert_eq!(
        model.colors.base,
        vec![
            StylesColor { token: "colors.surface".to_owned(), hex: "#f5f5f5".to_owned(), alpha: false },
            StylesColor { token: "colors.brand".to_owned(), hex: "#1a1c1e".to_owned(), alpha: false },
        ]
    );
    assert_eq!(
        model.colors.schemes,
        vec![
            StylesColorSchemeRow {
                name: "accent".to_owned(),
                light: None,
                dark: Some(StylesColor {
                    token: "colors.dark.accent".to_owned(),
                    hex: "#ff0000".to_owned(),
                    alpha: false
                }),
            },
            StylesColorSchemeRow {
                name: "primary".to_owned(),
                light: Some(StylesColor {
                    token: "colors.light.primary".to_owned(),
                    hex: "#000000".to_owned(),
                    alpha: false
                }),
                dark: Some(StylesColor {
                    token: "colors.dark.primary".to_owned(),
                    hex: "#ffffff".to_owned(),
                    alpha: false
                }),
            },
        ]
    );
}

/// ts: a colour with alpha is marked; #zzzzzz isn't a swatch
#[test]
fn a_colour_with_alpha_is_marked_and_invalid_hex_dropped() {
    let model = styles_model(&reply(&[(
        "tokens",
        json!([
            { "path": "colors.overlay", "kind": "color", "value": "#11223380" },
            { "path": "colors.broken", "kind": "value", "value": "#zzzzzz" },
            { "path": "colors.ink", "kind": "color", "value": "#112233" },
        ]),
    )]));
    assert_eq!(
        model.colors.base,
        vec![
            StylesColor { token: "colors.overlay".to_owned(), hex: "#11223380".to_owned(), alpha: true },
            StylesColor { token: "colors.ink".to_owned(), hex: "#112233".to_owned(), alpha: false },
        ]
    );
    assert!(model.colors.schemes.is_empty());
}

/// ts: typography parts give px for size, line height and letter spacing, with 1.5rem as 24px and a unitless line height of 1.5 on 16px as 24px
#[test]
fn typography_parts_give_px_for_size_line_height_and_letter_spacing() {
    let model = styles_model(&reply(&[(
        "tokens",
        json!([
            {
                "path": "typography.heading",
                "kind": "typography",
                "value": "fontSize: 1.5rem; fontWeight: bold; lineHeight: 32px",
                "parts": { "fontSize": "1.5rem", "fontWeight": "bold", "lineHeight": "32px", "letterSpacing": "-0.02em" }
            },
            {
                "path": "typography.body",
                "kind": "typography",
                "value": "fontSize: 16px; lineHeight: 1.5",
                "parts": { "fontSize": "16px", "lineHeight": "1.5" }
            }
        ]),
    )]));
    assert_eq!(model.type_levels.len(), 2);
    let heading = &model.type_levels[0];
    let body = &model.type_levels[1];
    assert_eq!(heading.token, "typography.heading");
    assert_eq!(heading.px, StylesTypePx { size: Some(24.0), line_height: Some(32.0), letter_spacing: Some(-0.48) });
    assert_eq!(heading.weight.as_deref(), Some("700"));
    assert_eq!(heading.text, "fontSize: 1.5rem; fontWeight: bold; lineHeight: 32px");
    assert_eq!(body.token, "typography.body");
    assert_eq!(body.px, StylesTypePx { size: Some(16.0), line_height: Some(24.0), letter_spacing: None });
    assert_eq!(body.weight, None);
}

/// ts: drawnPx clamps a 9999px size to 96, a -4px radius to 0 and a 900px spacing to 480, and keeps the text
#[test]
fn drawn_px_clamps_ranges_and_keeps_text() {
    assert_eq!(drawn_px("9999px", DrawnPxKind::Size), Some(96.0));
    assert_eq!(drawn_px("2px", DrawnPxKind::Size), Some(6.0));
    assert_eq!(drawn_px("-4px", DrawnPxKind::Radius), Some(0.0));
    assert_eq!(drawn_px("100px", DrawnPxKind::Radius), Some(48.0));
    assert_eq!(drawn_px("900px", DrawnPxKind::Spacing), Some(480.0));
    assert_eq!(drawn_px("1.5rem", DrawnPxKind::Spacing), Some(24.0));
    assert_eq!(drawn_px("2em", DrawnPxKind::Radius), Some(32.0));
    assert_eq!(drawn_px("calc(4px + 1rem)", DrawnPxKind::Spacing), None);
    assert_eq!(drawn_px("wide", DrawnPxKind::Size), None);

    let model = styles_model(&reply(&[(
        "tokens",
        json!([
            { "path": "rounded.sm", "kind": "dimension", "value": "-4px" },
            { "path": "rounded.lg", "kind": "dimension", "value": "0.75rem" },
            { "path": "spacing.huge", "kind": "dimension", "value": "900px" },
            { "path": "spacing.auto", "kind": "value", "value": "auto" },
            { "path": "typography.display", "kind": "typography", "value": "fontSize: 9999px", "parts": { "fontSize": "9999px" } }
        ]),
    )]));
    assert_eq!(
        model.rounded,
        vec![
            StylesLengthRow { token: "rounded.sm".to_owned(), px: Some(0.0), text: "-4px".to_owned() },
            StylesLengthRow { token: "rounded.lg".to_owned(), px: Some(12.0), text: "0.75rem".to_owned() },
        ]
    );
    assert_eq!(
        model.spacing,
        vec![
            StylesLengthRow { token: "spacing.huge".to_owned(), px: Some(480.0), text: "900px".to_owned() },
            StylesLengthRow { token: "spacing.auto".to_owned(), px: None, text: "auto".to_owned() },
        ]
    );
    assert_eq!(model.type_levels[0].px.size, Some(96.0));
    assert_eq!(model.type_levels[0].text, "fontSize: 9999px");
}

/// ts: findings keep their severity, rule, path and message; an unknown severity is info
#[test]
fn findings_keep_severity_rule_path_and_message_unknown_is_info() {
    let model = styles_model(&reply(&[(
        "findings",
        json!([
            { "severity": "error", "rule": "broken-ref", "path": "components.button.textColor", "message": "Reference {colors.missing} not found." },
            { "severity": "warning", "message": "No Overview section." },
            { "severity": "fatal", "rule": "odd", "message": "Something odd." }
        ]),
    )]));
    assert_eq!(
        model.findings,
        vec![
            StylesFinding {
                severity: StylesFindingSeverity::Error,
                rule: Some("broken-ref".to_owned()),
                path: Some("components.button.textColor".to_owned()),
                message: "Reference {colors.missing} not found.".to_owned(),
            },
            StylesFinding {
                severity: StylesFindingSeverity::Warning,
                rule: None,
                path: None,
                message: "No Overview section.".to_owned(),
            },
            StylesFinding {
                severity: StylesFindingSeverity::Info,
                rule: Some("odd".to_owned()),
                path: None,
                message: "Something odd.".to_owned(),
            },
        ]
    );
}

/// ts: a reply with no spacing tokens gives an empty spacing list, not a missing one
#[test]
fn a_reply_with_no_spacing_tokens_gives_an_empty_spacing_list() {
    let with_colours =
        styles_model(&reply(&[("tokens", json!([{ "path": "colors.ink", "kind": "color", "value": "#000" }]))]));
    assert!(with_colours.spacing.is_empty());
    assert!(with_colours.rounded.is_empty());

    let too_large = styles_model(&json!({ "status": "too-large", "appRoot": "web", "path": "web/DESIGN.md" }));
    assert_eq!(too_large, StylesModel::default());
}

/// ts: cssVarSnapshot classes colours and lengths, shows --spacing as spacing unit 4px, lists --font-sans as text, and counts weights and the rest as other
#[test]
fn css_var_snapshot_classes_colours_lengths_fonts_and_other() {
    let snapshot = css_var_snapshot(
        &[
            css_var("--color-primary", "#1A1C1E"),
            css_var("--background", "0 0% 100%"),
            css_var("--overlay", "#00000080"),
            css_var("--radius", "0.5rem"),
            css_var("--spacing", "0.25rem"),
            css_var("--text-lg", "1.125rem"),
            css_var("--font-sans", "Inter, sans-serif"),
            css_var("--font-weight-bold", "700"),
            css_var("--shadow-sm", "0 1px 2px rgb(0 0 0 / 5%)"),
            css_var("--ease-out", "cubic-bezier(0.4, 0, 0.2, 1)"),
        ],
        16.0,
    );
    assert_eq!(
        snapshot.colors,
        vec![
            StylesColor { token: "--color-primary".to_owned(), hex: "#1a1c1e".to_owned(), alpha: false },
            StylesColor { token: "--background".to_owned(), hex: "#ffffff".to_owned(), alpha: false },
            StylesColor { token: "--overlay".to_owned(), hex: "#00000080".to_owned(), alpha: true },
        ]
    );
    assert_eq!(
        snapshot.lengths,
        vec![
            CssVarLength { name: "--radius".to_owned(), class: TokenClass::Radius, px: 8.0 },
            CssVarLength { name: "--text-lg".to_owned(), class: TokenClass::FontSize, px: 18.0 },
            CssVarLength { name: "unit".to_owned(), class: TokenClass::Spacing, px: 4.0 },
        ]
    );
    assert_eq!(snapshot.fonts, vec![CssVarFont { name: "--font-sans".to_owned(), text: "Inter".to_owned() }]);
    assert_eq!(snapshot.other, 3);
}

/// ts: cssVarSnapshot takes rem at the page's root font size
#[test]
fn css_var_snapshot_takes_rem_at_the_pages_root_font_size() {
    let snapshot = css_var_snapshot(&[css_var("--spacing", "0.25rem"), css_var("--radius-md", "1rem")], 20.0);
    assert_eq!(
        snapshot.lengths,
        vec![
            CssVarLength { name: "--radius-md".to_owned(), class: TokenClass::Radius, px: 20.0 },
            CssVarLength { name: "unit".to_owned(), class: TokenClass::Spacing, px: 5.0 },
        ]
    );
    assert_eq!(snapshot.other, 0);
}

/// ts: safeStylesFontFamily: Inter, sans-serif gives "Inter", sans-serif
#[test]
fn safe_styles_font_family_inter_sans_serif() {
    assert_eq!(
        safe_styles_font_family("Inter, sans-serif"),
        Some(SafeFontFamily {
            css: "\"Inter\", sans-serif".to_owned(),
            families: vec!["Inter".to_owned(), "sans-serif".to_owned()],
        })
    );
    assert_eq!(
        safe_styles_font_family("  ui-monospace ,Menlo,monospace "),
        Some(SafeFontFamily {
            css: "ui-monospace, \"Menlo\", monospace".to_owned(),
            families: vec!["ui-monospace".to_owned(), "Menlo".to_owned(), "monospace".to_owned()],
        })
    );
    assert_eq!(
        safe_styles_font_family("Noto Sans JP, system-ui"),
        Some(SafeFontFamily {
            css: "\"Noto Sans JP\", system-ui".to_owned(),
            families: vec!["Noto Sans JP".to_owned(), "system-ui".to_owned()],
        })
    );
}

/// ts: safeStylesFontFamily: 'Helvetica Neue' loses its quotes and is double-quoted
#[test]
fn safe_styles_font_family_unquotes_and_double_quotes() {
    assert_eq!(
        safe_styles_font_family("'Helvetica Neue', Arial"),
        Some(SafeFontFamily {
            css: "\"Helvetica Neue\", \"Arial\"".to_owned(),
            families: vec!["Helvetica Neue".to_owned(), "Arial".to_owned()],
        })
    );
    assert_eq!(
        safe_styles_font_family("\"SF Pro Text\""),
        Some(SafeFontFamily { css: "\"SF Pro Text\"".to_owned(), families: vec!["SF Pro Text".to_owned()] })
    );
}

/// ts: safeStylesFontFamily: x; color: red, 'x'; color: red; 'y', a{}, url(x), a backslash and a control character are each refused whole
#[test]
fn safe_styles_font_family_refuses_hostile_values() {
    for hostile in [
        "x; color: red",
        "'x'; color: red; 'y'",
        "Inter, a{}",
        "url(x)",
        "Inter, a\\62 c",
        "Inter\u{0007}",
        "Inter\nserif",
        "a:b",
        "'Inter\"",
        "\"Inter",
        "Inter'",
        "Inter, , serif",
        "Inter,",
        "",
        "'',serif",
        "Métro, sans-serif",
    ] {
        assert_eq!(safe_styles_font_family(hostile), None, "{hostile:?}");
    }
}

/// ts: safeStylesFontFamily: nine families or 201 characters are refused
#[test]
fn safe_styles_font_family_caps_families_and_length() {
    assert!(safe_styles_font_family("a, b, c, d, e, f, g, h").is_some());
    assert_eq!(safe_styles_font_family("a, b, c, d, e, f, g, h, i"), None);
    let two_hundred = format!("{}, {}", "A".repeat(99), "B".repeat(99));
    assert_eq!(two_hundred.len(), 200);
    assert!(safe_styles_font_family(&two_hundred).is_some());
    assert_eq!(safe_styles_font_family(&format!("{two_hundred}C")), None);
    assert_eq!(safe_styles_font_family(&"A".repeat(101)), None);
    assert!(safe_styles_font_family(&"A".repeat(100)).is_some());
}

/// ts: a typography level with no fontFamily is family none, drawn without a font note; a refused one is refused; a safe one is ok with its quoted first family
#[test]
fn typography_level_family_none_refused_and_ok() {
    let model = styles_model(&reply(&[(
        "tokens",
        json!([
            { "path": "typography.caption", "kind": "typography", "value": "fontSize: 12px", "parts": { "fontSize": "12px" } },
            { "path": "typography.evil", "kind": "typography", "value": "fontFamily: x; color: red", "parts": { "fontFamily": "x; color: red" } },
            { "path": "typography.title", "kind": "typography", "value": "fontFamily: 'Helvetica Neue', serif", "parts": { "fontFamily": "'Helvetica Neue', serif" } }
        ]),
    )]));
    let rows: Vec<(&str, &StylesFontFamily)> =
        model.type_levels.iter().map(|l| (l.token.as_str(), &l.family)).collect();
    assert_eq!(
        rows,
        vec![
            ("typography.caption", &StylesFontFamily::None),
            ("typography.evil", &StylesFontFamily::Refused),
            (
                "typography.title",
                &StylesFontFamily::Ok {
                    css: "\"Helvetica Neue\", serif".to_owned(),
                    first: "Helvetica Neue".to_owned(),
                },
            ),
        ]
    );
}

/// ts: a component property kind unresolved shows its reference text and no swatch
#[test]
fn a_component_property_kind_unresolved_shows_its_reference_text_and_no_swatch() {
    let model = styles_model(&reply(&[(
        "components",
        json!([{
            "name": "button-primary",
            "properties": [
                { "name": "backgroundColor", "kind": "color", "value": "#1A1C1E" },
                { "name": "textColor", "kind": "unresolved", "value": "{colors.missing}" },
                { "name": "padding", "kind": "dimension", "value": "12px" }
            ]
        }]),
    )]));
    assert_eq!(
        model.components,
        vec![StylesComponent {
            name: "button-primary".to_owned(),
            properties: vec![
                StylesComponentProperty {
                    name: "backgroundColor".to_owned(),
                    kind: "color".to_owned(),
                    value: "#1A1C1E".to_owned(),
                    hex: Some("#1a1c1e".to_owned()),
                },
                StylesComponentProperty {
                    name: "textColor".to_owned(),
                    kind: "unresolved".to_owned(),
                    value: "{colors.missing}".to_owned(),
                    hex: None,
                },
                StylesComponentProperty {
                    name: "padding".to_owned(),
                    kind: "dimension".to_owned(),
                    value: "12px".to_owned(),
                    hex: None,
                },
            ],
        }]
    );
}

/// ts: components and prose over the bounds are cut again, and fields that aren't text are dropped
#[test]
fn components_and_prose_over_bounds_are_cut_and_non_text_dropped() {
    let long_name = "n".repeat(1_000_000);
    let mut components: Vec<Value> = (0..41)
        .map(|i| {
            let props: Vec<Value> =
                (0..21).map(|p| json!({ "name": format!("p{p}"), "kind": "value", "value": "x" })).collect();
            json!({ "name": if i == 0 { long_name.clone() } else { format!("c{i}") }, "properties": props })
        })
        .collect();
    components.push(json!({ "name": "late", "properties": [] }));

    let overview: Vec<Value> = (0..61).map(|i| json!({ "type": "p", "text": format!("para {i}") })).collect();
    let hostile = reply(&[
        ("components", Value::Array(components)),
        (
            "prose",
            json!({
                "overview": overview,
                "dosAndDonts": [
                    { "type": "li", "text": "Do keep <script>alert(1)</script> as text" },
                    { "type": "img", "text": "<img src=x onerror=alert(1)>" },
                    { "type": "p", "text": 42 }
                ]
            }),
        ),
    ]);
    let model = styles_model(&hostile);
    assert_eq!(model.components.len(), 40);
    assert_eq!(model.components[0].name.len(), 200);
    assert_eq!(model.components[1].properties.len(), 20);
    assert_eq!(model.prose.overview.len(), 60);
    assert_eq!(model.prose.overview[59].text, "para 59");
    assert_eq!(
        model.prose.dos_and_donts,
        vec![StylesProseBlock {
            block_type: StylesProseBlockType::Li,
            text: "Do keep <script>alert(1)</script> as text".to_owned(),
        }]
    );
}

/// ts: a reply with no prose gives empty Overview and Do's and Don'ts lists
#[test]
fn a_reply_with_no_prose_gives_empty_overview_and_dos_and_donts_lists() {
    let model =
        styles_model(&reply(&[("prose", json!({ "overview": [{ "type": "p", "text": "Calm and precise." }] }))]));
    assert_eq!(
        model.prose,
        StylesProse {
            overview: vec![StylesProseBlock {
                block_type: StylesProseBlockType::P,
                text: "Calm and precise.".to_owned(),
            }],
            dos_and_donts: vec![],
        }
    );
}

/// ts: 6b componentRefs are re-bounded to 40 valid canvas files, valid exports, 3-state status, and deduped
#[test]
fn six_b_component_refs_rebounded_validated_and_deduped() {
    let mut refs = vec![
        json!({ "file": "src/Button.canvas.tsx", "exportName": "Primary", "componentName": "button", "status": "ok" }),
        json!({ "file": "src/Button.canvas.tsx", "exportName": "Primary", "componentName": "dup", "status": "missing" }),
        json!({ "file": "../escape.canvas.tsx", "status": "ok" }),
        json!({ "file": "src/NotCanvas.tsx", "status": "ok" }),
        json!({ "file": "src/BadExport.canvas.tsx", "exportName": "not valid!", "status": "ok" }),
        json!({ "file": "src/BadStatus.canvas.tsx", "status": "broken" }),
    ];
    for i in 0..45 {
        let status = match i % 3 {
            0 => "ok",
            1 => "missing",
            _ => "unreadable",
        };
        refs.push(json!({
            "file": format!("src/C{i}.canvas.tsx"),
            "componentName": "x".repeat(300),
            "status": status
        }));
    }
    let model = styles_model(&reply(&[("componentRefs", Value::Array(refs))]));
    assert_eq!(model.component_refs.len(), 40);
    assert_eq!(
        model.component_refs[0],
        StylesComponentRef {
            file: "src/Button.canvas.tsx".to_owned(),
            export_name: Some("Primary".to_owned()),
            component_name: Some("button".to_owned()),
            status: StylesComponentRefStatus::Ok,
        }
    );
    assert_eq!(model.component_refs[1].component_name.as_deref().map(str::len), Some(200));
}
