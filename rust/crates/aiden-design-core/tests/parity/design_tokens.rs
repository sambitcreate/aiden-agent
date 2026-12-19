//! port-of: renderer/shared/design-canvas/design-tokens.test.ts

use std::collections::HashMap;

use aiden_design_core::design_tokens::{
    AppCssVar, BuildTokenSetInput, DesignMdTokenWire, DesignMdTypographyPartsWire, DesignToken, InspectRow, Judgement,
    Lab, ScanGroup, ScanProperty, SpacingBase, TokenClass, TokenKind, TokenScale, TokenSource, build_token_set,
    classify_css_vars, delta_e_2000, delta_e_2000_lab, design_md_tokens, frequency_scale, hex_to_lab, judge_color,
    judge_inspect_values, judge_length, token_color_to_hex, token_sources_line,
};
use aiden_design_core::inspect_values::{
    DesignInspectBox, DesignInspectFont, DesignInspectGap, DesignInspectSize, DesignInspectValues, InspectPxOrNormal,
};

const SHARMA_PAIRS: &[(f64, f64, f64, f64, f64, f64, f64)] = &[
    (50.0, 2.6772, -79.7751, 50.0, 0.0, -82.7485, 2.0425),
    (50.0, -1.3802, -84.2814, 50.0, 0.0, -82.7485, 1.0),
    (50.0, 0.0, 0.0, 50.0, -1.0, 2.0, 2.3669),
    (50.0, 2.49, -0.001, 50.0, -2.49, 0.0009, 7.1792),
    (50.0, 2.49, -0.001, 50.0, -2.49, 0.001, 7.1792),
    (50.0, 2.49, -0.001, 50.0, -2.49, 0.0011, 7.2195),
    (50.0, 2.49, -0.001, 50.0, -2.49, 0.0012, 7.2195),
    (50.0, -0.001, 2.49, 50.0, 0.0009, -2.49, 4.8045),
    (50.0, -0.001, 2.49, 50.0, 0.001, -2.49, 4.8045),
    (50.0, -0.001, 2.49, 50.0, 0.0011, -2.49, 4.7461),
    (50.0, 2.5, 0.0, 73.0, 25.0, -18.0, 27.1492),
    (50.0, 2.5, 0.0, 56.0, -27.0, -3.0, 31.903),
    (60.2574, -34.0099, 36.2677, 60.4626, -34.1751, 39.4387, 1.2644),
    (22.7233, 20.0904, -46.694, 23.0331, 14.973, -42.5619, 2.0373),
    (90.8027, -2.0831, 1.441, 91.1528, -1.6435, 0.0447, 1.4441),
    (6.7747, -0.2908, -2.4247, 5.8714, -0.0985, -2.2286, 0.6377),
    (2.0776, 0.0795, -1.135, 0.9033, -0.0636, -0.5514, 0.9082),
];

fn wire(path: &str, kind: &str, value: &str, parts: Option<DesignMdTypographyPartsWire>) -> DesignMdTokenWire {
    DesignMdTokenWire { path: path.to_owned(), kind: kind.to_owned(), value: value.to_owned(), parts }
}

fn css_var(name: &str, value: &str) -> AppCssVar {
    AppCssVar { name: name.to_owned(), value: value.to_owned() }
}

fn group(property: ScanProperty, value: &str, count: u64) -> ScanGroup {
    ScanGroup { property, value: value.to_owned(), count, examples: Vec::new() }
}

fn length_scale(pxs: &[f64], cls: TokenClass) -> TokenScale {
    TokenScale {
        class: cls,
        source: TokenSource::DesignMd,
        tokens: pxs
            .iter()
            .enumerate()
            .map(|(i, px)| DesignToken {
                name: format!("t{i}"),
                class: cls.into(),
                px: Some(*px),
                hex: None,
                text: format!("{px}px"),
            })
            .collect(),
        spacing_base: None,
    }
}

fn colour_scale(hexes: &[&str]) -> TokenScale {
    TokenScale {
        class: TokenClass::Color,
        source: TokenSource::DesignMd,
        tokens: hexes
            .iter()
            .enumerate()
            .map(|(i, hex)| DesignToken {
                name: format!("c{i}"),
                class: TokenKind::Color,
                px: None,
                hex: Some((*hex).to_owned()),
                text: (*hex).to_owned(),
            })
            .collect(),
        spacing_base: None,
    }
}

fn grey_hex(level: u8) -> String {
    format!("#{level:02x}{level:02x}{level:02x}")
}

/// ts: deltaE2000Lab matches Sharma, Wu and Dalal's published pairs
#[test]
fn delta_e_2000_lab_matches_sharma_wu_and_dalals_published_pairs() {
    for &(l1, a1, b1, l2, a2, b2, expected) in SHARMA_PAIRS {
        let actual = delta_e_2000_lab(Lab { l: l1, a: a1, b: b1 }, Lab { l: l2, a: a2, b: b2 });
        assert!((actual - expected).abs() < 0.0001, "pair {l1},{a1},{b1},{l2},{a2},{b2}: {actual} != {expected}");
    }
}

/// ts: hexToLab gives the D65 Lab of white, black, mid grey and the sRGB primaries within 0.01
#[test]
fn hex_to_lab_gives_the_d65_lab_of_white_black_mid_grey_and_the_srgb_primaries_within_0_01() {
    let anchors = [
        ("#ffffff", 100.0, 0.0, 0.0),
        ("#000000", 0.0, 0.0, 0.0),
        ("#808080", 53.585, 0.0, 0.0),
        ("#ff0000", 53.2408, 80.0925, 67.2032),
        ("#00ff00", 87.7347, -86.1827, 83.1793),
        ("#0000ff", 32.297, 79.1875, -107.8602),
    ];
    for (hex, l, a, b) in anchors {
        let lab = hex_to_lab(hex).unwrap();
        assert!((lab.l - l).abs() < 0.01 && (lab.a - a).abs() < 0.01 && (lab.b - b).abs() < 0.01, "{hex}: {lab:?}");
    }
    assert_eq!(hex_to_lab("red"), None);
    assert_eq!(hex_to_lab("#12345"), None);
}

/// ts: deltaE2000 of a colour with itself is 0, and it is symmetric
#[test]
fn delta_e_2000_of_a_colour_with_itself_is_0_and_it_is_symmetric() {
    assert_eq!(delta_e_2000("#3366cc", "#3366cc"), 0.0);
    let ab = delta_e_2000("#3366cc", "#cc6633");
    let ba = delta_e_2000("#cc6633", "#3366cc");
    assert!(ab > 10.0);
    assert!((ab - ba).abs() < 1e-9);
}

/// ts: colors, rounded, spacing and typography parts become classes; families and weights are named only
#[test]
fn colors_rounded_spacing_and_typography_parts_become_classes_families_and_weights_are_named_only() {
    let tokens = design_md_tokens(
        &[
            wire("colors.primary", "color", "#1A1C1E", None),
            wire("colors.dark.primary", "color", "#f5f5f5", None),
            wire("rounded.md", "dimension", "8px", None),
            wire("spacing.md", "dimension", "16px", None),
            wire(
                "typography.body",
                "typography",
                "fontFamily: Inter; fontSize: 16px; fontWeight: 400; lineHeight: 24px",
                Some(DesignMdTypographyPartsWire {
                    font_family: Some("Inter".to_owned()),
                    font_size: Some("16px".to_owned()),
                    font_weight: Some("400".to_owned()),
                    line_height: Some("24px".to_owned()),
                    letter_spacing: None,
                }),
            ),
            wire("name", "value", "Acme", None),
        ],
        16.0,
    );
    let by = |name: &str| tokens.iter().find(|t| t.name == name);
    assert_eq!(
        by("colors.primary"),
        Some(&DesignToken {
            name: "colors.primary".to_owned(),
            class: TokenKind::Color,
            px: None,
            hex: Some("#1a1c1e".to_owned()),
            text: "#1a1c1e".to_owned(),
        })
    );
    assert_eq!(by("colors.dark.primary").map(|t| t.class), Some(TokenKind::Color));
    assert_eq!(
        by("rounded.md"),
        Some(&DesignToken {
            name: "rounded.md".to_owned(),
            class: TokenKind::Radius,
            px: Some(8.0),
            hex: None,
            text: "8px".to_owned(),
        })
    );
    assert_eq!(
        by("spacing.md"),
        Some(&DesignToken {
            name: "spacing.md".to_owned(),
            class: TokenKind::Spacing,
            px: Some(16.0),
            hex: None,
            text: "16px".to_owned(),
        })
    );
    assert_eq!(by("typography.body.fontSize").map(|t| (t.class, t.px)), Some((TokenKind::FontSize, Some(16.0))));
    assert_eq!(by("typography.body.lineHeight").and_then(|t| t.px), Some(24.0));
    assert_eq!(by("typography.body.fontFamily").map(|t| t.class), Some(TokenKind::FontFamily));
    assert_eq!(by("typography.body.fontWeight").map(|t| t.class), Some(TokenKind::FontWeight));
    assert_eq!(by("name"), None);
}

/// ts: 1.5rem on a 10px root is 15px; a unitless lineHeight of 1.5 on 16px is 24px; % and calc() give no scale entry
#[test]
fn rem_unitless_line_height_pct_and_calc() {
    let tokens = design_md_tokens(
        &[
            wire("spacing.lg", "dimension", "1.5rem", None),
            wire("spacing.pct", "dimension", "50%", None),
            wire("spacing.calc", "value", "calc(1rem + 2px)", None),
            wire(
                "typography.body",
                "typography",
                "",
                Some(DesignMdTypographyPartsWire {
                    font_size: Some("16px".to_owned()),
                    line_height: Some("1.5".to_owned()),
                    ..Default::default()
                }),
            ),
            wire(
                "typography.caption",
                "typography",
                "",
                Some(DesignMdTypographyPartsWire {
                    font_size: Some("0.75em".to_owned()),
                    line_height: Some("1.5".to_owned()),
                    ..Default::default()
                }),
            ),
        ],
        10.0,
    );
    let px = |name: &str| tokens.iter().find(|t| t.name == name).and_then(|t| t.px);
    assert_eq!(px("spacing.lg"), Some(15.0));
    assert_eq!(px("typography.body.lineHeight"), Some(24.0));
    assert_eq!(px("typography.caption.fontSize"), Some(7.5));
    assert_eq!(px("typography.caption.lineHeight"), Some(11.25));
    assert_eq!(px("spacing.pct"), None);
    assert_eq!(px("spacing.calc"), None);
}

/// ts: an alpha-0 colour never joins a scale, from DESIGN.md or CSS variables
#[test]
fn an_alpha_0_colour_never_joins_a_scale_from_design_md_or_css_variables() {
    assert_eq!(design_md_tokens(&[wire("colors.none", "color", "#00000000", None)], 16.0).len(), 0);
    let classified =
        classify_css_vars(&[css_var("--transparent", "transparent"), css_var("--bg-none", "rgba(0, 0, 0, 0)")], 16.0);
    assert_eq!(classified.tokens.len(), 0);
}

/// ts: tokenColorToHex: oklch, shadcn HSL channels, hsl() in both syntaxes and every hex length become colours; long and out-of-range values don't
#[test]
fn token_color_to_hex_all_syntaxes_and_rejections() {
    assert_eq!(token_color_to_hex("#ABC").as_deref(), Some("#aabbcc"));
    assert_eq!(token_color_to_hex("#abcd").as_deref(), Some("#aabbccdd"));
    assert_eq!(token_color_to_hex("#1A1C1E").as_deref(), Some("#1a1c1e"));
    assert_eq!(token_color_to_hex("#1a1c1eff").as_deref(), Some("#1a1c1e"));
    assert_eq!(token_color_to_hex("#1a1c1e80").as_deref(), Some("#1a1c1e80"));
    assert_eq!(token_color_to_hex("hsl(0, 100%, 50%)").as_deref(), Some("#ff0000"));
    assert_eq!(token_color_to_hex("hsla(0, 100%, 50%, 0.5)").as_deref(), Some("#ff000080"));
    assert_eq!(token_color_to_hex("hsl(120 100% 25%)").as_deref(), Some("#008000"));
    assert_eq!(token_color_to_hex("hsl(240deg 100% 50% / 1)").as_deref(), Some("#0000ff"));
    assert_eq!(token_color_to_hex("0 0% 100%").as_deref(), Some("#ffffff"));
    assert_eq!(token_color_to_hex("0 0% 0% / 0.5").as_deref(), Some("#00000080"));
    assert_eq!(token_color_to_hex("oklch(1 0 0)").as_deref(), Some("#ffffff"));
    assert_eq!(token_color_to_hex("rgb(26, 28, 30)").as_deref(), Some("#1a1c1e"));
    assert_eq!(token_color_to_hex(&format!("#{}", "a".repeat(300))), None);
    assert_eq!(token_color_to_hex(&format!("rgb({}1, 2, 3)", " ".repeat(300))), None);
    assert_eq!(token_color_to_hex("hsl(0, 140%, 50%)"), None);
    assert_eq!(token_color_to_hex("0 0% 120%"), None);
    assert_eq!(token_color_to_hex("hsl(0, 100%, 50%, 2)"), None);
    assert_eq!(token_color_to_hex("wobble(1 2 3)"), None);
    assert_eq!(token_color_to_hex("#ggg"), None);
}

/// ts: CSS variables in every colour syntax are colours
#[test]
fn css_variables_in_every_colour_syntax_are_colours() {
    let classified = classify_css_vars(
        &[
            css_var("--color-primary", "oklch(1 0 0)"),
            css_var("--primary", "222.2 47.4% 11.2%"),
            css_var("--accent", "hsl(0, 100%, 50%)"),
            css_var("--muted", "hsl(0 100% 50%)"),
            css_var("--a", "#abc"),
            css_var("--b", "#abcd"),
            css_var("--c", "#aabbcc"),
            css_var("--d", "#aabbccdd"),
            css_var("--e", &format!("#{}", "a".repeat(300))),
            css_var("--f", "hsl(0, 200%, 50%)"),
        ],
        16.0,
    );
    let actual: Vec<(&str, TokenKind)> = classified.tokens.iter().map(|t| (t.name.as_str(), t.class)).collect();
    let expected: Vec<(&str, TokenKind)> =
        ["--color-primary", "--primary", "--accent", "--muted", "--a", "--b", "--c", "--d"]
            .into_iter()
            .map(|n| (n, TokenKind::Color))
            .collect();
    assert_eq!(actual, expected);
}

/// ts: --text-sm--line-height is a line height, --font-size-sm a font size, --radius-lg a radius, --gap-x a spacing
#[test]
fn css_variable_length_classification() {
    let classified = classify_css_vars(
        &[
            css_var("--text-sm--line-height", "20px"),
            css_var("--font-size-sm", "14px"),
            css_var("--radius-lg", "0.5rem"),
            css_var("--gap-x", "12px"),
            css_var("--text-sm", "0.875rem"),
            css_var("--leading-tight", "18px"),
            css_var("--rounded-md", "6px"),
            css_var("--space-4", "16px"),
            css_var("--gutter", "24px"),
            css_var("--fs-lg", "18px"),
        ],
        16.0,
    );
    let cls: HashMap<&str, (TokenKind, Option<f64>)> =
        classified.tokens.iter().map(|t| (t.name.as_str(), (t.class, t.px))).collect();
    let expected = HashMap::from([
        ("--text-sm--line-height", (TokenKind::LineHeight, Some(20.0))),
        ("--font-size-sm", (TokenKind::FontSize, Some(14.0))),
        ("--radius-lg", (TokenKind::Radius, Some(8.0))),
        ("--gap-x", (TokenKind::Spacing, Some(12.0))),
        ("--text-sm", (TokenKind::FontSize, Some(14.0))),
        ("--leading-tight", (TokenKind::LineHeight, Some(18.0))),
        ("--rounded-md", (TokenKind::Radius, Some(6.0))),
        ("--space-4", (TokenKind::Spacing, Some(16.0))),
        ("--gutter", (TokenKind::Spacing, Some(24.0))),
        ("--fs-lg", (TokenKind::FontSize, Some(18.0))),
    ]);
    assert_eq!(cls, expected);
}

/// ts: letter spacing variables are unclassified, and --size-4 or a calc() is listed on no scale
#[test]
fn letter_spacing_variables_are_unclassified_and_size_4_or_calc_listed_on_no_scale() {
    let classified = classify_css_vars(
        &[
            css_var("--text-sm--letter-spacing", "0.02em"),
            css_var("--letter-spacing-wide", "1px"),
            css_var("--tracking-wide", "0.5px"),
            css_var("--size-4", "16px"),
            css_var("--spacing-lg", "calc(1rem + 4px)"),
            css_var("--spacing-list", "4px 8px"),
            css_var("--textual", "16px"),
        ],
        16.0,
    );
    assert!(classified.tokens.is_empty());
    assert_eq!(classified.spacing_base, None);
}

/// ts: --spacing: 0.25rem is a base unit: 16px is on as × 4, 14px (3.5×) is off, 0 is on
#[test]
fn spacing_0_25rem_is_a_base_unit() {
    let vars = [css_var("--spacing", "0.25rem")];
    let set = build_token_set(BuildTokenSetInput { css_vars: &vars, root_font_size: Some(16.0), ..Default::default() });
    let scale = &set.scales.spacing;
    assert_eq!(scale.source, TokenSource::CssVars);
    assert_eq!(scale.spacing_base, Some(SpacingBase { name: "--spacing".to_owned(), px: 4.0 }));
    assert_eq!(
        judge_length(16.0, scale),
        Judgement::On {
            token: Some(DesignToken {
                name: "--spacing × 4".to_owned(),
                class: TokenKind::Spacing,
                px: Some(16.0),
                hex: None,
                text: "16px".to_owned(),
            }),
        }
    );
    assert_eq!(
        judge_length(14.0, scale),
        Judgement::Off {
            nearest: Some(DesignToken {
                name: "--spacing × 3".to_owned(),
                class: TokenKind::Spacing,
                px: Some(12.0),
                hex: None,
                text: "12px".to_owned(),
            }),
            transparent: false,
        }
    );
    assert!(judge_length(16.4, scale).is_on());
    assert_eq!(
        judge_length(17.0, scale),
        Judgement::Off {
            nearest: Some(DesignToken {
                name: "--spacing × 4".to_owned(),
                class: TokenKind::Spacing,
                px: Some(16.0),
                hex: None,
                text: "16px".to_owned(),
            }),
            transparent: false,
        }
    );
    assert_eq!(judge_length(0.0, scale), Judgement::On { token: None });
    assert_eq!(
        judge_length(500.0, scale),
        Judgement::Off {
            nearest: Some(DesignToken {
                name: "--spacing × 96".to_owned(),
                class: TokenKind::Spacing,
                px: Some(384.0),
                hex: None,
                text: "384px".to_owned(),
            }),
            transparent: false,
        }
    );
}

/// ts: a page with only --spacing has a css-vars spacing scale; 13px names --spacing × 3 as nearest
#[test]
fn a_page_with_only_spacing_has_a_css_vars_spacing_scale() {
    let vars = [css_var("--spacing", "4px")];
    let groups = [group(ScanProperty::Padding, "13px", 9)];
    let set = build_token_set(BuildTokenSetInput { css_vars: &vars, groups: &groups, ..Default::default() });
    assert_eq!(set.scales.spacing.source, TokenSource::CssVars);
    assert_eq!(
        judge_length(13.0, &set.scales.spacing),
        Judgement::Off {
            nearest: Some(DesignToken {
                name: "--spacing × 3".to_owned(),
                class: TokenKind::Spacing,
                px: Some(12.0),
                hex: None,
                text: "12px".to_owned(),
            }),
            transparent: false,
        }
    );
}

/// ts: the frequency scale takes values covering 80% of uses, most used first, ties to the smaller
#[test]
fn the_frequency_scale_takes_values_covering_80_pct_of_uses_most_used_first_ties_to_the_smaller() {
    let scale = frequency_scale(&[
        group(ScanProperty::Padding, "16px", 10),
        group(ScanProperty::Gap, "24px", 6),
        group(ScanProperty::Padding, "12px", 3),
        group(ScanProperty::Padding, "13px", 1),
    ]);
    let spacing: Vec<(Option<f64>, &str)> = scale.spacing.iter().map(|t| (t.px, t.name.as_str())).collect();
    assert_eq!(spacing, vec![(Some(16.0), "used 10×"), (Some(24.0), "used 6×")]);

    let tied = frequency_scale(&[
        group(ScanProperty::Radius, "8px", 5),
        group(ScanProperty::Radius, "4px", 5),
        group(ScanProperty::Radius, "2px", 2),
    ]);
    let radii: Vec<Option<f64>> = tied.radius.iter().map(|t| t.px).collect();
    assert_eq!(radii, vec![Some(4.0), Some(8.0)]);
}

/// ts: the frequency scale merges colour and background, and a value used once is never on it unless the class has fewer than 5 uses
#[test]
fn the_frequency_scale_merges_colour_and_background_and_single_uses_excluded_unless_few() {
    let scale = frequency_scale(&[
        group(ScanProperty::Color, "rgb(17, 17, 17)", 3),
        group(ScanProperty::BackgroundColor, "rgb(17, 17, 17)", 3),
        group(ScanProperty::Color, "rgb(34, 34, 34)", 2),
        group(ScanProperty::Color, "rgb(51, 51, 51)", 1),
    ]);
    let colors: Vec<Option<&str>> = scale.color.iter().map(|t| t.hex.as_deref()).collect();
    assert_eq!(colors, vec![Some("#111111"), Some("#222222")]);

    let singles = frequency_scale(&[
        group(ScanProperty::FontSize, "16px", 3),
        group(ScanProperty::FontSize, "12px", 1),
        group(ScanProperty::FontSize, "13px", 1),
        group(ScanProperty::FontSize, "14px", 1),
        group(ScanProperty::FontSize, "15px", 1),
    ]);
    assert_eq!(singles.font_size.iter().map(|t| t.px).collect::<Vec<_>>(), vec![Some(16.0)]);

    let few = frequency_scale(&[
        group(ScanProperty::LineHeight, "20px", 2),
        group(ScanProperty::LineHeight, "24px", 1),
        group(ScanProperty::LineHeight, "28px", 1),
    ]);
    assert_eq!(few.line_height.iter().map(|t| t.px).collect::<Vec<_>>(), vec![Some(20.0), Some(24.0), Some(28.0)]);
}

/// ts: 0px, normal, 9999px and transparent are left out of the counts, so a page of mostly 0px padding still gets a 16px scale
#[test]
fn always_on_values_left_out_of_frequency_counts() {
    let scale = frequency_scale(&[
        group(ScanProperty::Padding, "0px", 500),
        group(ScanProperty::Padding, "16px", 8),
        group(ScanProperty::Padding, "13px", 1),
        group(ScanProperty::Gap, "normal", 40),
        group(ScanProperty::Radius, "9999px", 30),
        group(ScanProperty::Radius, "6px", 3),
        group(ScanProperty::LineHeight, "normal", 20),
        group(ScanProperty::BackgroundColor, "rgba(0, 0, 0, 0)", 300),
        group(ScanProperty::BackgroundColor, "rgb(255, 255, 255)", 4),
    ]);
    assert_eq!(scale.spacing.iter().map(|t| t.px).collect::<Vec<_>>(), vec![Some(16.0)]);
    assert_eq!(scale.radius.iter().map(|t| t.px).collect::<Vec<_>>(), vec![Some(6.0)]);
    assert!(scale.line_height.is_empty());
    assert_eq!(scale.color.iter().map(|t| t.hex.as_deref()).collect::<Vec<_>>(), vec![Some("#ffffff")]);
}

/// ts: the frequency scale keeps to each class's cap
#[test]
fn the_frequency_scale_keeps_to_each_classs_cap() {
    let spacing: Vec<ScanGroup> = (0..20).map(|i| group(ScanProperty::Padding, &format!("{}px", i + 1), 3)).collect();
    assert_eq!(frequency_scale(&spacing).spacing.len(), 10);
    let radii: Vec<ScanGroup> = (0..20).map(|i| group(ScanProperty::Radius, &format!("{}px", i + 1), 3)).collect();
    assert_eq!(frequency_scale(&radii).radius.len(), 6);
    let colours: Vec<ScanGroup> = (0..20).map(|i| group(ScanProperty::Color, &format!("rgb({i}, 0, 0)"), 3)).collect();
    assert_eq!(frequency_scale(&colours).color.len(), 12);
    let sizes: Vec<ScanGroup> = (0..20).map(|i| group(ScanProperty::FontSize, &format!("{}px", i + 10), 3)).collect();
    assert_eq!(frequency_scale(&sizes).font_size.len(), 8);
}

/// ts: each class takes its first source with tokens: DESIGN.md colours with CSS-variable spacing and frequency radii
#[test]
fn each_class_takes_its_first_source_with_tokens() {
    let design_md = [wire("colors.primary", "color", "#1a1c1e", None)];
    let css_vars = [css_var("--color-primary", "#ff0000"), css_var("--spacing-md", "16px")];
    let groups = [group(ScanProperty::Radius, "8px", 4), group(ScanProperty::Padding, "13px", 9)];
    let set = build_token_set(BuildTokenSetInput {
        design_md: &design_md,
        css_vars: &css_vars,
        groups: &groups,
        root_font_size: None,
    });
    assert_eq!(set.scales.color.source, TokenSource::DesignMd);
    assert_eq!(set.scales.color.tokens.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), vec!["colors.primary"]);
    assert_eq!(set.scales.spacing.source, TokenSource::CssVars);
    assert_eq!(set.scales.spacing.tokens.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), vec!["--spacing-md"]);
    assert_eq!(set.scales.radius.source, TokenSource::Frequency);
    assert_eq!(set.scales.font_size.source, TokenSource::None);
    assert_eq!(set.root_font_size, 16.0);
    assert_eq!(
        build_token_set(BuildTokenSetInput { root_font_size: Some(1e9), ..Default::default() }).root_font_size,
        16.0
    );
}

/// ts: lengths within 0.5px match; 0, normal and ≥ 999px radii are always on
#[test]
fn lengths_within_0_5px_match_and_always_on_cases() {
    let scale = length_scale(&[8.0, 16.0], TokenClass::Spacing);
    assert_eq!(judge_length(16.5, &scale), Judgement::On { token: Some(scale.tokens[1].clone()) });
    assert_eq!(judge_length(15.5, &scale), Judgement::On { token: Some(scale.tokens[1].clone()) });
    assert_eq!(
        judge_length(16.6, &scale),
        Judgement::Off { nearest: Some(scale.tokens[1].clone()), transparent: false }
    );
    assert_eq!(
        judge_length(12.0, &scale),
        Judgement::Off { nearest: Some(scale.tokens[0].clone()), transparent: false }
    );
    assert_eq!(judge_length(0.0, &scale), Judgement::On { token: None });

    let radii = length_scale(&[4.0], TokenClass::Radius);
    assert_eq!(judge_length(9999.0, &radii), Judgement::On { token: None });
    assert_eq!(judge_length(999.0, &radii), Judgement::On { token: None });
    assert!(!judge_length(998.0, &radii).is_on());

    let empty =
        TokenScale { class: TokenClass::Spacing, source: TokenSource::None, tokens: vec![], spacing_base: None };
    assert_eq!(judge_length(13.0, &empty), Judgement::On { token: None });
}

/// ts: a colour within ΔE00 2 of a token matches it, one just over 2 away is off scale and names the nearest
#[test]
fn a_colour_within_delta_e_2_matches_and_over_2_is_off_scale() {
    let scale = colour_scale(&["#808080", "#ff0000"]);
    let mut level: u8 = 0x80;
    while delta_e_2000("#808080", &grey_hex(level + 1)) <= 2.0 {
        level += 1;
    }
    let near = grey_hex(level);
    let far = grey_hex(level + 1);
    let near_delta = delta_e_2000("#808080", &near);
    let far_delta = delta_e_2000("#808080", &far);
    assert!(near_delta > 1.0 && near_delta <= 2.0, "near {near_delta}");
    assert!(far_delta > 2.0 && far_delta < 3.0, "far {far_delta}");
    assert_eq!(judge_color(&near, &scale), Judgement::On { token: Some(scale.tokens[0].clone()) });
    assert_eq!(
        judge_color(&far, &scale),
        Judgement::Off { nearest: Some(scale.tokens[0].clone()), transparent: false }
    );
}

/// ts: a translucent colour is judged on RGB and marked transparent; a transparent background is on
#[test]
fn a_translucent_colour_is_judged_on_rgb_and_marked_transparent() {
    let scale = colour_scale(&["#1a1c1e"]);
    assert_eq!(judge_color("#1a1c1e80", &scale), Judgement::On { token: Some(scale.tokens[0].clone()) });
    assert_eq!(
        judge_color("#ff000080", &scale),
        Judgement::Off { nearest: Some(scale.tokens[0].clone()), transparent: true }
    );
    assert_eq!(judge_color("#00000000", &scale), Judgement::On { token: None });
}

/// ts: judgeInspectValues judges colour and type only with ownText, gaps only for flex and grid
#[test]
fn judge_inspect_values_judges_colour_and_type_only_with_own_text_gaps_only_for_flex_and_grid() {
    let design_md = [
        wire("colors.primary", "color", "#1a1c1e", None),
        wire("spacing.md", "dimension", "16px", None),
        wire("rounded.md", "dimension", "8px", None),
        wire(
            "typography.body",
            "typography",
            "",
            Some(DesignMdTypographyPartsWire {
                font_family: Some("Inter".to_owned()),
                font_size: Some("16px".to_owned()),
                font_weight: Some("400".to_owned()),
                line_height: Some("24px".to_owned()),
                letter_spacing: None,
            }),
        ),
    ];
    let set = build_token_set(BuildTokenSetInput { design_md: &design_md, ..Default::default() });
    let values = DesignInspectValues {
        size: DesignInspectSize { width: 100.0, height: 40.0 },
        font: DesignInspectFont {
            family: Some("Inter".to_owned()),
            size: Some(17.0),
            weight: Some(400),
            line_height: Some(InspectPxOrNormal::Px(24.0)),
            tracking: Some(InspectPxOrNormal::Normal),
        },
        box_model: DesignInspectBox {
            padding: [Some(16.0), Some(13.0), Some(16.0), Some(13.0)],
            display: Some("block".to_owned()),
            gap: DesignInspectGap { row: Some(InspectPxOrNormal::Px(13.0)), column: Some(InspectPxOrNormal::Normal) },
            align: None,
            justify: None,
        },
        radius: [Some(8.0), Some(8.0), Some(0.0), Some(9999.0)],
        color: Some("#1a1c1e".to_owned()),
        background: Some("#00000000".to_owned()),
        other_space: None,
    };

    let no_text = judge_inspect_values(&values, &set, false, Some("block"));
    let summary: Vec<(&str, Option<&str>, Option<&str>)> = no_text
        .iter()
        .map(|r| {
            (
                r.row.as_str(),
                r.token.as_deref(),
                r.off_scale.as_ref().and_then(|o| o.nearest.as_ref()).map(|n| n.name.as_str()),
            )
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            ("fontFamily", Some("typography.body.fontFamily"), None),
            ("fontWeight", Some("typography.body.fontWeight"), None),
            ("padding.0", Some("spacing.md"), None),
            ("padding.1", None, Some("spacing.md")),
            ("padding.2", Some("spacing.md"), None),
            ("padding.3", None, Some("spacing.md")),
            ("radius.0", Some("rounded.md"), None),
            ("radius.1", Some("rounded.md"), None),
        ]
    );

    let with_text = judge_inspect_values(&values, &set, true, Some("flex"));
    let rows: HashMap<InspectRow, _> = with_text.into_iter().map(|r| (r.row, r)).collect();
    let fs = rows.get(&InspectRow::FontSize).unwrap().off_scale.as_ref().unwrap();
    assert_eq!(fs.nearest.as_ref().map(|n| n.name.as_str()), Some("typography.body.fontSize"));
    assert_eq!(fs.source, TokenSource::DesignMd);
    assert_eq!(fs.scale, TokenClass::FontSize);
    assert_eq!(rows.get(&InspectRow::LineHeight).and_then(|r| r.token.as_deref()), Some("typography.body.lineHeight"));
    assert_eq!(rows.get(&InspectRow::Color).and_then(|r| r.token.as_deref()), Some("colors.primary"));
    assert_eq!(
        rows.get(&InspectRow::GapRow)
            .and_then(|r| r.off_scale.as_ref())
            .and_then(|o| o.nearest.as_ref())
            .map(|n| n.name.as_str()),
        Some("spacing.md")
    );
    assert!(!rows.contains_key(&InspectRow::GapColumn));
    assert!(!rows.contains_key(&InspectRow::Background));
}

/// ts: tokenSourcesLine names each source once with its classes
#[test]
fn token_sources_line_names_each_source_once_with_its_classes() {
    let design_md = [
        wire("colors.primary", "color", "#1a1c1e", None),
        wire(
            "typography.body",
            "typography",
            "",
            Some(DesignMdTypographyPartsWire {
                font_size: Some("16px".to_owned()),
                line_height: Some("24px".to_owned()),
                ..Default::default()
            }),
        ),
    ];
    let css_vars = [css_var("--spacing-md", "16px")];
    let groups = [group(ScanProperty::Radius, "6px", 2)];
    let set = build_token_set(BuildTokenSetInput {
        design_md: &design_md,
        css_vars: &css_vars,
        groups: &groups,
        root_font_size: None,
    });
    assert_eq!(
        token_sources_line(&set),
        "Tokens: DESIGN.md (colours, type), CSS variables (spacing), most-used values (radii)"
    );

    let split_md = [wire(
        "typography.body",
        "typography",
        "",
        Some(DesignMdTypographyPartsWire { font_size: Some("16px".to_owned()), ..Default::default() }),
    )];
    let split_groups = [group(ScanProperty::LineHeight, "20px", 2)];
    let split =
        build_token_set(BuildTokenSetInput { design_md: &split_md, groups: &split_groups, ..Default::default() });
    assert_eq!(token_sources_line(&split), "Tokens: DESIGN.md (font sizes), most-used values (line heights)");
    assert_eq!(token_sources_line(&build_token_set(BuildTokenSetInput::default())), "Tokens: none found");
}

/// ts: DESIGN.md token names and values come out single-line: newlines, line separators and bidi overrides are stripped (S11, S216)
#[test]
fn design_md_token_names_and_values_come_out_single_line() {
    let hostile = [
        wire("spacing.m\nd", "dimension", "16px", None),
        wire("colors.pri\u{202e}mary", "color", "#1a1c1e\u{2028}", None),
        wire(
            "typography.bo\u{2028}dy",
            "typography",
            "",
            Some(DesignMdTypographyPartsWire {
                font_family: Some("Inter\u{202e}, sans-serif".to_owned()),
                font_size: Some("16px".to_owned()),
                ..Default::default()
            }),
        ),
        wire("\u{202e}\n", "color", "#000000", None),
    ];
    let tokens = design_md_tokens(&hostile, 16.0);
    let bad = ['\n', '\r', '\u{2028}', '\u{2029}', '\u{202e}'];
    for token in &tokens {
        assert!(!token.name.chars().any(|c| bad.contains(&c)), "{}", token.name);
        assert!(!token.text.chars().any(|c| bad.contains(&c)), "{}", token.text);
    }
    let pairs: Vec<(&str, &str)> = tokens.iter().map(|t| (t.name.as_str(), t.text.as_str())).collect();
    assert_eq!(
        pairs,
        vec![
            ("spacing.m d", "16px"),
            ("colors.primary", "#1a1c1e"),
            ("typography.bo dy.fontSize", "16px"),
            ("typography.bo dy.fontFamily", "Inter"),
        ]
    );
}
