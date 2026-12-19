//! port-of: renderer/shared/design-canvas/code-drift.test.ts

use aiden_design_core::code_drift::{
    CodeDrift, CodeDriftsInput, CodeDriftsResult, ColorScheme, TypographyPart, code_drifts, css_names_for, merge_drifts,
};
use aiden_design_core::design_tokens::{AppCssVar, DesignMdTokenWire, DesignMdTypographyPartsWire};

fn color(path: &str, value: &str) -> DesignMdTokenWire {
    DesignMdTokenWire { path: path.to_owned(), kind: "color".to_owned(), value: value.to_owned(), parts: None }
}

fn dimension(path: &str, value: &str) -> DesignMdTokenWire {
    DesignMdTokenWire { path: path.to_owned(), kind: "dimension".to_owned(), value: value.to_owned(), parts: None }
}

fn typography(path: &str, parts: DesignMdTypographyPartsWire) -> DesignMdTokenWire {
    DesignMdTokenWire { path: path.to_owned(), kind: "typography".to_owned(), value: String::new(), parts: Some(parts) }
}

fn v(name: &str, value: &str) -> AppCssVar {
    AppCssVar { name: name.to_owned(), value: value.to_owned() }
}

fn run(tokens: &[DesignMdTokenWire], vars: &[AppCssVar], scheme: ColorScheme, root_font_size: f64) -> CodeDriftsResult {
    code_drifts(CodeDriftsInput { tokens, vars, scheme, root_font_size, frame_id: "f1" })
}

/// ts: cssNamesFor mirrors 0.4.0's css-vars and Tailwind v4 names
#[test]
fn css_names_for_mirrors_0_4_0s_css_vars_and_tailwind_v4_names() {
    assert_eq!(css_names_for("colors.primary", None), vec!["--color-primary", "--primary"]);
    assert_eq!(css_names_for("colors.dark.primary", None), vec!["--color-dark-primary"]);
    assert_eq!(css_names_for("rounded.md", None), vec!["--rounded-md", "--radius-md"]);
    assert_eq!(css_names_for("spacing.md", None), vec!["--spacing-md"]);
    assert_eq!(css_names_for("typography.body", Some(TypographyPart::FontSize)), vec!["--text-body"]);
    assert_eq!(css_names_for("typography.body", Some(TypographyPart::LineHeight)), vec!["--leading-body"]);
    assert_eq!(css_names_for("typography.body", Some(TypographyPart::LetterSpacing)), vec!["--tracking-body"]);
    assert_eq!(css_names_for("typography.body", Some(TypographyPart::FontWeight)), vec!["--font-weight-body"]);
    assert_eq!(css_names_for("typography.body", Some(TypographyPart::FontFamily)), vec!["--font-body"]);
    assert!(css_names_for("typography.body", None).is_empty());
    assert!(css_names_for("components.button", None).is_empty());
}

/// ts: colors.primary #1a1c1e against --color-primary #1b1c1e is a drift; the same in oklch is not
#[test]
fn colors_primary_drift_and_oklch_no_drift() {
    let drift =
        run(&[color("colors.primary", "#1a1c1e")], &[v("--color-primary", "#1B1C1E")], ColorScheme::Light, 16.0);
    assert_eq!(
        drift,
        CodeDriftsResult {
            drifts: vec![CodeDrift {
                token: "colors.primary".to_owned(),
                design_value: "#1a1c1e".to_owned(),
                css_var: "--color-primary".to_owned(),
                live_value: "#1B1C1E".to_owned(),
                frames: vec!["f1".to_owned()],
            }],
            unused: vec![],
        }
    );
    assert_eq!(
        run(&[color("colors.surface", "#ffffff")], &[v("--color-surface", "oklch(1 0 0)")], ColorScheme::Light, 16.0),
        CodeDriftsResult::default()
    );
}

/// ts: shadcn --primary in HSL channels matches colors.primary
#[test]
fn shadcn_primary_in_hsl_channels_matches_colors_primary() {
    assert!(
        run(&[color("colors.primary", "#ffffff")], &[v("--primary", "0 0% 100%")], ColorScheme::Light, 16.0)
            .drifts
            .is_empty()
    );
    let r = run(&[color("colors.primary", "#ffffff")], &[v("--primary", "0 100% 50%")], ColorScheme::Light, 16.0);
    assert_eq!(r.drifts.first().map(|d| d.css_var.as_str()), Some("--primary"));
}

/// ts: --font-body "Inter", sans-serif matches fontFamily Inter; --font-weight-body bold against 600 is a drift; --tracking-body 0.32px against 0.02em on 16px is none
#[test]
fn typography_family_weight_and_tracking_drifts() {
    let body = typography(
        "typography.body",
        DesignMdTypographyPartsWire {
            font_family: Some("Inter".to_owned()),
            font_size: Some("16px".to_owned()),
            font_weight: Some("600".to_owned()),
            letter_spacing: Some("0.02em".to_owned()),
            line_height: None,
        },
    );
    let res = run(
        &[body],
        &[
            v("--font-body", "\"Inter\", sans-serif"),
            v("--font-weight-body", "bold"),
            v("--tracking-body", "0.32px"),
            v("--text-body", "1rem"),
        ],
        ColorScheme::Light,
        16.0,
    );
    assert_eq!(
        res.drifts,
        vec![CodeDrift {
            token: "typography.body.fontWeight".to_owned(),
            design_value: "600".to_owned(),
            css_var: "--font-weight-body".to_owned(),
            live_value: "bold".to_owned(),
            frames: vec!["f1".to_owned()],
        }]
    );
    let other = run(
        &[typography(
            "typography.body",
            DesignMdTypographyPartsWire {
                font_weight: Some("400".to_owned()),
                letter_spacing: Some("0px".to_owned()),
                ..Default::default()
            },
        )],
        &[v("--font-weight-body", "bolder"), v("--tracking-body", "normal")],
        ColorScheme::Light,
        16.0,
    );
    assert!(other.drifts.is_empty());
}

/// ts: a unitless line height on either side is multiplied by the level's font size
#[test]
fn a_unitless_line_height_on_either_side_is_multiplied_by_the_levels_font_size() {
    let level = typography(
        "typography.body",
        DesignMdTypographyPartsWire {
            font_size: Some("16px".to_owned()),
            line_height: Some("1.5".to_owned()),
            ..Default::default()
        },
    );
    assert!(
        run(std::slice::from_ref(&level), &[v("--leading-body", "24px")], ColorScheme::Light, 16.0).drifts.is_empty()
    );
    assert_eq!(
        run(&[level], &[v("--leading-body", "1.25")], ColorScheme::Light, 16.0)
            .drifts
            .first()
            .map(|d| d.token.as_str()),
        Some("typography.body.lineHeight")
    );
    let px_level = typography(
        "typography.body",
        DesignMdTypographyPartsWire {
            font_size: Some("16px".to_owned()),
            line_height: Some("24px".to_owned()),
            ..Default::default()
        },
    );
    assert!(run(&[px_level], &[v("--leading-body", "1.5")], ColorScheme::Light, 16.0).drifts.is_empty());
}

/// ts: a dark frame matches colors.dark.primary to --color-primary ahead of colors.primary; a light frame doesn't
#[test]
fn dark_frame_matches_colors_dark_primary_ahead_of_colors_primary() {
    let tokens = [color("colors.primary", "#1a1c1e"), color("colors.dark.primary", "#f5f5f5")];
    let vars = [v("--color-primary", "#f5f5f5")];
    assert!(run(&tokens, &vars, ColorScheme::Dark, 16.0).drifts.is_empty());

    let light = run(&tokens, &vars, ColorScheme::Light, 16.0);
    let pairs: Vec<(&str, &str)> = light.drifts.iter().map(|d| (d.token.as_str(), d.css_var.as_str())).collect();
    assert_eq!(pairs, vec![("colors.primary", "--color-primary")]);
    assert_eq!(light.unused, vec!["colors.dark.primary"]);

    let direct = run(&tokens, &[v("--color-dark-primary", "#000000")], ColorScheme::Light, 16.0);
    assert_eq!(direct.drifts.iter().map(|d| d.css_var.as_str()).collect::<Vec<_>>(), vec!["--color-dark-primary"]);
}

/// ts: rounded.md 8px against --radius-md 0.5rem on a 16px root is no drift; on a 10px root it is
#[test]
fn rounded_md_rem_depends_on_root_font_size() {
    let tokens = [dimension("rounded.md", "8px")];
    assert!(run(&tokens, &[v("--radius-md", "0.5rem")], ColorScheme::Light, 16.0).drifts.is_empty());
    assert_eq!(run(&tokens, &[v("--radius-md", "0.5rem")], ColorScheme::Light, 10.0).drifts.len(), 1);
    assert!(
        run(&[dimension("spacing.md", "1rem")], &[v("--spacing-md", "10px")], ColorScheme::Light, 10.0)
            .drifts
            .is_empty()
    );
}

/// ts: --radius alone matches no token; a calc() variable is never a drift
#[test]
fn radius_alone_matches_no_token_and_calc_is_never_a_drift() {
    assert_eq!(
        run(&[dimension("rounded.md", "8px")], &[v("--radius", "0.25rem")], ColorScheme::Light, 16.0),
        CodeDriftsResult { drifts: vec![], unused: vec!["rounded.md".to_owned()] }
    );
    assert_eq!(
        run(&[dimension("spacing.md", "16px")], &[v("--spacing-md", "calc(1rem + 4px)")], ColorScheme::Light, 16.0),
        CodeDriftsResult::default()
    );
    assert_eq!(
        run(&[color("colors.primary", "#1a1c1e")], &[v("--color-primary", "var(--brand)")], ColorScheme::Light, 16.0),
        CodeDriftsResult::default()
    );
}

/// ts: a token with none of its names on the page is listed as unused, by its path
#[test]
fn a_token_with_none_of_its_names_on_the_page_is_listed_as_unused_by_its_path() {
    let result = run(
        &[
            color("colors.primary", "#1a1c1e"),
            color("colors.secondary", "#6c7278"),
            dimension("spacing.md", "16px"),
            typography(
                "typography.body",
                DesignMdTypographyPartsWire {
                    font_size: Some("16px".to_owned()),
                    font_weight: Some("400".to_owned()),
                    ..Default::default()
                },
            ),
        ],
        &[v("--color-primary", "#1a1c1e")],
        ColorScheme::Light,
        16.0,
    );
    assert_eq!(
        result,
        CodeDriftsResult {
            drifts: vec![],
            unused: vec!["colors.secondary".to_owned(), "spacing.md".to_owned(), "typography.body".to_owned()],
        }
    );
}

/// ts: mergeDrifts joins frames by token and variable and keeps at most 40
#[test]
fn merge_drifts_joins_frames_by_token_and_variable_and_keeps_at_most_40() {
    let drift = |token: &str, css_var: &str, frame: &str| CodeDrift {
        token: token.to_owned(),
        design_value: "#000000".to_owned(),
        css_var: css_var.to_owned(),
        live_value: "#111111".to_owned(),
        frames: vec![frame.to_owned()],
    };
    let merged = merge_drifts(&[
        vec![drift("colors.primary", "--color-primary", "a"), drift("colors.primary", "--primary", "a")],
        vec![drift("colors.primary", "--color-primary", "b"), drift("colors.primary", "--color-primary", "a")],
    ]);
    let summary: Vec<(&str, &str, Vec<&str>)> = merged
        .iter()
        .map(|d| (d.token.as_str(), d.css_var.as_str(), d.frames.iter().map(String::as_str).collect()))
        .collect();
    assert_eq!(
        summary,
        vec![("colors.primary", "--color-primary", vec!["a", "b"]), ("colors.primary", "--primary", vec!["a"]),]
    );
    let many =
        merge_drifts(&[(0..60).map(|i| drift(&format!("colors.c{i}"), &format!("--color-c{i}"), "a")).collect()]);
    assert_eq!(many.len(), 40);
}

/// ts: 5a (S280): mergeDrifts keeps one row per live value, so two frames whose variable differs are two drifts with their own frames
#[test]
fn five_a_merge_drifts_keeps_one_row_per_live_value() {
    let drift = |live_value: &str, frame: &str| CodeDrift {
        token: "colors.primary".to_owned(),
        design_value: "#000000".to_owned(),
        css_var: "--color-primary".to_owned(),
        live_value: live_value.to_owned(),
        frames: vec![frame.to_owned()],
    };
    let merged = merge_drifts(&[
        vec![drift("#111111", "home")],
        vec![drift("#222222", "pricing")],
        vec![drift("#111111", "docs")],
    ]);
    let summary: Vec<(&str, Vec<&str>)> =
        merged.iter().map(|d| (d.live_value.as_str(), d.frames.iter().map(String::as_str).collect())).collect();
    assert_eq!(summary, vec![("#111111", vec!["home", "docs"]), ("#222222", vec!["pricing"])]);
}

/// ts: a DESIGN.md token's name and value reach the drift single-line, with bidi overrides and line separators stripped (S11)
#[test]
fn design_md_token_name_and_value_reach_drift_single_line() {
    let found = run(
        &[color("colors.pri\u{202e}mary", "#1a1c1e\u{2028}")],
        &[v("--color-primary", "#1b1c1e")],
        ColorScheme::Light,
        16.0,
    );
    let rows: Vec<(&str, &str, &str)> =
        found.drifts.iter().map(|d| (d.token.as_str(), d.design_value.as_str(), d.css_var.as_str())).collect();
    assert_eq!(rows, vec![("colors.primary", "#1a1c1e", "--color-primary")]);
}
