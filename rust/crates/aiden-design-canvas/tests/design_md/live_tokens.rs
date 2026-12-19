//! port-of: main/services/design-canvas/design-md/live-tokens.test.ts

use aiden_design_canvas::design_md::draft::{DesignTokenSnapshot, SnapshotColor, SnapshotFont, SnapshotNamedValue};
use aiden_design_canvas::design_md::live_tokens::{LiveDraftTokens, live_token_snapshot, merge_draft_snapshots};
use aiden_design_core::design_tokens::AppCssVar;

fn vars(entries: &[(&str, &str)]) -> Vec<AppCssVar> {
    entries.iter().map(|(n, v)| AppCssVar { name: (*n).to_owned(), value: (*v).to_owned() }).collect()
}

/// ts: --color-primary in oklch and shadcn --primary in HSL channels become hex colours named primary
#[test]
fn color_primary_in_oklch_and_shadcn_primary_in_hsl_channels_become_hex_colours_named_primary() {
    assert_eq!(
        live_token_snapshot(&vars(&[("--color-primary", "oklch(0.627 0.265 303.9)")]), 16.0).colors,
        vec![SnapshotColor { name: Some("primary".to_owned()), value: "#ad46ff".to_owned(), dark: None }]
    );
    assert_eq!(
        live_token_snapshot(&vars(&[("--primary", "222.2 47.4% 11.2%")]), 16.0).colors,
        vec![SnapshotColor { name: Some("primary".to_owned()), value: "#0f172a".to_owned(), dark: None }]
    );
    let both = live_token_snapshot(
        &vars(&[("--color-primary", "#112233"), ("--primary", "#445566"), ("--color-accent", "#abcdef")]),
        16.0,
    );
    assert_eq!(
        both.colors,
        vec![
            SnapshotColor { name: Some("primary".to_owned()), value: "#112233".to_owned(), dark: None },
            SnapshotColor { name: Some("accent".to_owned()), value: "#abcdef".to_owned(), dark: None },
        ]
    );
}

/// ts: --radius-md 0.5rem on a 16px root is rounded md 8px; a bare --radius is rounded base
#[test]
fn radius_md_0_5rem_on_a_16px_root_is_rounded_md_8px_a_bare_radius_is_rounded_base() {
    let snapshot = live_token_snapshot(
        &vars(&[("--radius", "0.25rem"), ("--radius-md", "0.5rem"), ("--rounded-lg", "12px")]),
        16.0,
    );
    assert_eq!(
        snapshot.rounded,
        vec![
            SnapshotNamedValue { name: "base".to_owned(), value: "4px".to_owned() },
            SnapshotNamedValue { name: "md".to_owned(), value: "8px".to_owned() },
            SnapshotNamedValue { name: "lg".to_owned(), value: "12px".to_owned() },
        ]
    );
    assert_eq!(
        live_token_snapshot(&vars(&[("--radius-md", "0.5rem")]), 20.0).rounded,
        vec![SnapshotNamedValue { name: "md".to_owned(), value: "10px".to_owned() }]
    );
    let many_entries: Vec<AppCssVar> =
        (0..12).map(|i| AppCssVar { name: format!("--radius-r{i}"), value: format!("{i}px") }).collect();
    assert_eq!(live_token_snapshot(&many_entries, 16.0).rounded.len(), 8);
}

/// ts: --spacing 0.25rem is spacing unit 4px; --spacing-lg 24px is spacing lg
#[test]
fn spacing_0_25rem_is_spacing_unit_4px_spacing_lg_24px_is_spacing_lg() {
    let snapshot = live_token_snapshot(&vars(&[("--spacing", "0.25rem"), ("--spacing-lg", "24px")]), 16.0);
    assert_eq!(
        snapshot.spacing,
        vec![
            SnapshotNamedValue { name: "unit".to_owned(), value: "4px".to_owned() },
            SnapshotNamedValue { name: "lg".to_owned(), value: "24px".to_owned() },
        ]
    );
    let many_entries: Vec<AppCssVar> =
        (0..12).map(|i| AppCssVar { name: format!("--spacing-s{i}"), value: format!("{}px", i + 1) }).collect();
    assert_eq!(live_token_snapshot(&many_entries, 16.0).spacing.len(), 8);
}

/// ts: calc() values, alpha-0 colours, unclassified lengths and a 121-character font family are skipped
#[test]
fn calc_values_alpha_0_colours_unclassified_lengths_and_a_121_character_font_family_are_skipped() {
    let long_121 = "A".repeat(121);
    let snapshot = live_token_snapshot(
        &vars(&[
            ("--radius-sm", "calc(var(--radius) - 4px)"),
            ("--spacing-x", "1px 2px"),
            ("--color-clear", "rgb(0 0 0 / 0)"),
            ("--content-width", "960px"),
            ("--font-long", &long_121),
            ("--font-hostile", "x; color: red"),
            ("--font-system", "ui-sans-serif, system-ui, sans-serif"),
            ("--font-sans", "\"Inter Variable\", Inter, sans-serif"),
            ("--font-weight-bold", "700"),
        ]),
        16.0,
    );
    assert_eq!(
        snapshot,
        LiveDraftTokens {
            colors: Vec::new(),
            fonts: vec![SnapshotFont { name: Some("font-sans".to_owned()), family: "Inter Variable".to_owned() }],
            rounded: Vec::new(),
            spacing: Vec::new(),
        }
    );
    let long_120 = "A".repeat(120);
    assert_eq!(
        live_token_snapshot(&vars(&[("--font-display", &long_120)]), 16.0).fonts,
        vec![SnapshotFont { name: Some("font-display".to_owned()), family: long_120 }]
    );
}

/// ts: mergeDraftSnapshots: a live colour replaces the file's of the same name, others follow, capped at 16 colours and 4 fonts
#[test]
fn merge_draft_snapshots_a_live_colour_replaces_the_files_of_the_same_name_others_follow_capped_at_16_colours_and_4_fonts()
 {
    let files = DesignTokenSnapshot {
        name: None,
        colors: vec![
            SnapshotColor {
                name: Some("--primary".to_owned()),
                value: "#000000".to_owned(),
                dark: Some("#ffffff".to_owned()),
            },
            SnapshotColor { name: Some("--surface".to_owned()), value: "#fafafa".to_owned(), dark: None },
        ],
        fonts: vec![SnapshotFont { name: Some("--font-sans".to_owned()), family: "Helvetica".to_owned() }],
        rounded: None,
        spacing: None,
    };
    let live = LiveDraftTokens {
        colors: vec![
            SnapshotColor { name: Some("primary".to_owned()), value: "#112233".to_owned(), dark: None },
            SnapshotColor { name: Some("accent".to_owned()), value: "#abcdef".to_owned(), dark: None },
        ],
        fonts: vec![
            SnapshotFont { name: Some("font-sans".to_owned()), family: "Inter".to_owned() },
            SnapshotFont { name: Some("font-mono".to_owned()), family: "JetBrains Mono".to_owned() },
        ],
        rounded: vec![SnapshotNamedValue { name: "md".to_owned(), value: "8px".to_owned() }],
        spacing: vec![SnapshotNamedValue { name: "unit".to_owned(), value: "4px".to_owned() }],
    };
    let merged = merge_draft_snapshots(&files, Some(&live));
    assert_eq!(
        merged,
        DesignTokenSnapshot {
            name: None,
            colors: vec![
                SnapshotColor {
                    name: Some("--primary".to_owned()),
                    value: "#112233".to_owned(),
                    dark: Some("#ffffff".to_owned()),
                },
                SnapshotColor { name: Some("--surface".to_owned()), value: "#fafafa".to_owned(), dark: None },
                SnapshotColor { name: Some("accent".to_owned()), value: "#abcdef".to_owned(), dark: None },
            ],
            fonts: vec![
                SnapshotFont { name: Some("--font-sans".to_owned()), family: "Inter".to_owned() },
                SnapshotFont { name: Some("font-mono".to_owned()), family: "JetBrains Mono".to_owned() },
            ],
            rounded: Some(vec![SnapshotNamedValue { name: "md".to_owned(), value: "8px".to_owned() }]),
            spacing: Some(vec![SnapshotNamedValue { name: "unit".to_owned(), value: "4px".to_owned() }]),
        }
    );

    let capped = merge_draft_snapshots(
        &DesignTokenSnapshot {
            name: None,
            colors: (0..14)
                .map(|i| SnapshotColor { name: Some(format!("f{i}")), value: "#000000".to_owned(), dark: None })
                .collect(),
            fonts: vec![
                SnapshotFont { name: Some("a".to_owned()), family: "A".to_owned() },
                SnapshotFont { name: Some("b".to_owned()), family: "B".to_owned() },
                SnapshotFont { name: Some("c".to_owned()), family: "C".to_owned() },
            ],
            rounded: None,
            spacing: None,
        },
        Some(&LiveDraftTokens {
            colors: (0..6)
                .map(|i| SnapshotColor { name: Some(format!("l{i}")), value: "#ffffff".to_owned(), dark: None })
                .collect(),
            fonts: vec![
                SnapshotFont { name: Some("d".to_owned()), family: "D".to_owned() },
                SnapshotFont { name: Some("e".to_owned()), family: "E".to_owned() },
            ],
            rounded: Vec::new(),
            spacing: Vec::new(),
        }),
    );
    assert_eq!(capped.colors.len(), 16);
    assert_eq!(
        capped.colors[14..].iter().map(|c| c.name.as_deref().unwrap_or("")).collect::<Vec<_>>(),
        vec!["l0", "l1"]
    );
    assert_eq!(capped.fonts.iter().map(|f| f.family.as_str()).collect::<Vec<_>>(), vec!["A", "B", "C", "D"]);
    assert_eq!(merge_draft_snapshots(&files, None), files);
}
