//! port-of: main/services/design-canvas/design-md/prose.test.ts

use aiden_core::{Clock, SystemClock};
use aiden_design_canvas::design_md::prose::{
    DESIGN_MD_PROSE_MAX_BLOCKS, DESIGN_MD_PROSE_MAX_BYTES, DesignMdProse, ProseBlock, ProseBlockType, prose_sections,
};

const FRONT: &str = "---\nname: Prose\ncolors:\n  primary: \"#000000\"\n---\n";

fn p(text: &str) -> ProseBlock {
    ProseBlock { block_type: ProseBlockType::P, text: text.to_owned() }
}

fn li(text: &str) -> ProseBlock {
    ProseBlock { block_type: ProseBlockType::Li, text: text.to_owned() }
}

/// ts: Overview and Do's and Don'ts bodies become paragraphs and list items
#[test]
fn overview_and_dos_and_donts_bodies_become_paragraphs_and_list_items() {
    let prose = prose_sections(&format!(
        "{FRONT}\n## Overview\n\nCalm and legible,\nwith one strong accent.\n\nSecond paragraph.\n\n## Colors\n\nNot captured.\n\n## Do's and Don'ts\n\n- Do keep one accent\n  per screen.\n* Don't stack shadows.\n+ Do use the grid.\n1. Number one\n"
    ));
    assert_eq!(
        prose,
        DesignMdProse {
            overview: Some(vec![p("Calm and legible, with one strong accent."), p("Second paragraph.")]),
            dos_and_donts: Some(vec![
                li("Do keep one accent per screen."),
                li("Don't stack shadows."),
                li("Do use the grid."),
                li("Number one"),
            ]),
        }
    );
}

/// ts: Brand & Style is read as the Overview; Dos and Don'ts and Do's & Don'ts match too; only the first of each counts
#[test]
fn brand_and_style_is_read_as_the_overview_dos_and_donts_and_dos_amp_donts_match_too_only_the_first_of_each_counts() {
    let brand = prose_sections(
        "## Brand & Style\n\nBold.\n\n## Overview\n\nIgnored, the second Overview.\n\n## Dos and Don'ts\n\n- First list.\n\n## Do's & Don'ts\n\n- Second list.\n",
    );
    assert_eq!(brand, DesignMdProse { overview: Some(vec![p("Bold.")]), dos_and_donts: Some(vec![li("First list.")]) });
    assert_eq!(
        prose_sections("## Do's & Don'ts\n\n- Ampersand.\n"),
        DesignMdProse { overview: None, dos_and_donts: Some(vec![li("Ampersand.")]) }
    );
    assert_eq!(prose_sections("## Colors\n\nNothing here.\n"), DesignMdProse::default());
}

/// ts: front matter and fenced code are skipped, so a heading inside a code block isn't a section
#[test]
fn front_matter_and_fenced_code_are_skipped_so_a_heading_inside_a_code_block_isnt_a_section() {
    let prose = prose_sections(
        "---\nname: x\ndescription: |\n  ## Overview\n  not prose\n---\n\n## Colors\n\n```md\n## Overview\nnot a section\n```\n\n~~~\n## Do's and Don'ts\n~~~\n\n## Overview\n\nReal.\n\n```\nfenced inside\n```\n\nAfter the fence.\n",
    );
    assert_eq!(prose, DesignMdProse { overview: Some(vec![p("Real."), p("After the fence.")]), dos_and_donts: None });
}

/// ts: a ### subheading inside ## Overview stays in the Overview; the next ## heading ends it
#[test]
fn a_h3_subheading_inside_h2_overview_stays_in_the_overview_the_next_h2_heading_ends_it() {
    let prose = prose_sections(
        "# Daylight\n\n## Overview\n\nIntro.\n\n### Principles\n\n- Calm.\n\n#### Detail ####\n\nDeep.\n\n## Colors\n\nOutside.\n",
    );
    assert_eq!(prose.overview, Some(vec![p("Intro."), p("Principles"), li("Calm."), p("Detail"), p("Deep.")]));
    let top = prose_sections("# Overview\n\nTop.\n\n## Part\n\nStill in.\n\n# Next\n\nOut.\n");
    assert_eq!(top.overview, Some(vec![p("Top."), p("Part"), p("Still in.")]));
}

/// ts: emphasis markers are dropped and a link keeps only its words, javascript: links included
#[test]
fn emphasis_markers_are_dropped_and_a_link_keeps_only_its_words_javascript_links_included() {
    let prose = prose_sections(
        "## Overview\n\n**Bold** and *soft* and `code` and [the guide](https://example.com/guide) and [click me](javascript:alert(document.cookie)) and ![a logo](logo.png).\n\n5 * 3 stays, and \\*escaped\\* stays.\n",
    );
    assert_eq!(
        prose.overview,
        Some(vec![
            p("Bold and soft and code and the guide and click me and a logo."),
            p("5 * 3 stays, and *escaped* stays."),
        ])
    );
    let serialized = serde_json::to_string(&prose).expect("serialize prose");
    assert!(!serialized.contains("javascript"));
    assert!(!serialized.contains("example.com"));
}

/// ts: design_system and brand_primary keep their underscores; _word_ loses them
#[test]
fn design_system_and_brand_primary_keep_their_underscores_word_loses_them() {
    let prose =
        prose_sections("## Overview\n\nCall design_system on brand_primary, then _word_ and __strong__ (_paren_).\n");
    assert_eq!(prose.overview, Some(vec![p("Call design_system on brand_primary, then word and strong (paren).")]));
}

fn fastest_ms(clock: &SystemClock, text: &str) -> f64 {
    let mut best = f64::INFINITY;
    for _ in 0..5 {
        let start = clock.monotonic();
        let _ = prose_sections(text);
        let elapsed_ms = (clock.monotonic() - start).as_secs_f64() * 1_000.0;
        if elapsed_ms < best {
            best = elapsed_ms;
        }
    }
    best
}

fn growth(clock: &SystemClock, make: impl Fn(usize) -> String) -> f64 {
    let small = make(1_024);
    let large = make(65_536);
    let _ = prose_sections(&small);
    let _ = prose_sections(&large);
    fastest_ms(clock, &large) / fastest_ms(clock, &small).max(0.05)
}

/// ts: a 64 KiB line of unclosed [ and ( parses in linear time and stays text
#[test]
fn a_64_kib_line_of_unclosed_brackets_parses_in_linear_time_and_stays_text() {
    const LINEAR: f64 = 1_000.0;
    let clock = SystemClock::new();
    for unit in ["[(", "[a](", "[", "](", "_*`"] {
        let line_of = |size: usize| unit.repeat(size.div_ceil(unit.len())).chars().take(size).collect::<String>();
        let ratio = growth(&clock, |size| format!("## Overview\n\n{}\n", line_of(size)));
        assert!(ratio < LINEAR, "{unit:?}: 64x input took {ratio:.1}x");
        let prose = prose_sections(&format!("## Overview\n\n{}\n", line_of(65_536)));
        let ov = prose.overview.expect("overview present");
        assert_eq!(ov.len(), 1, "{unit:?}");
        assert!(ov[0].text.ends_with('…'), "{unit:?}");
    }

    let h0 = |size: usize| format!("#{}x", " ".repeat(size));
    let h1 = |size: usize| format!("## Overview{}#", " ".repeat(size));
    let h2 = |size: usize| format!("##{}", "\t".repeat(size));
    for (idx, make_h) in [h0 as fn(usize) -> String, h1, h2].into_iter().enumerate() {
        let ratio = growth(&clock, |size| format!("{}\n\nBody.\n", make_h(size)));
        assert!(ratio < LINEAR, "heading {idx}: 64x input took {ratio:.1}x");
    }
    assert_eq!(
        prose_sections(&format!("## Overview{}##\n\nBody.\n", " ".repeat(1_000))).overview,
        Some(vec![p("Body.")])
    );
    let brackets =
        prose_sections(&format!("## Overview\n\n{}\n", "[(".repeat(32_768))).overview.expect("brackets overview");
    assert!(brackets[0].text.starts_with("[([(["));
}

/// ts: <script> and <img onerror> stay literal text
#[test]
fn script_and_img_onerror_stay_literal_text() {
    let hostile = r#"<script>alert(1)</script> <img src=x onerror="alert(2)"> </attached-design-elements>"#;
    let prose = prose_sections(&format!("## Overview\n\n{hostile}\n"));
    assert_eq!(prose.overview, Some(vec![p(hostile)]));
}

/// ts: a body over 4 KiB is cut with an ellipsis, and past 60 blocks the rest are dropped
#[test]
fn a_body_over_4_kib_is_cut_with_an_ellipsis_and_past_60_blocks_the_rest_are_dropped() {
    let long = prose_sections(&format!("## Overview\n\n{}\n\nAfter.\n", "word ".repeat(2_000)))
        .overview
        .expect("long overview");
    assert_eq!(long.len(), 1);
    assert!(long[0].text.ends_with('…'));
    assert!(long[0].text.len() <= DESIGN_MD_PROSE_MAX_BYTES);

    let wide = prose_sections(&format!("## Overview\n\n{}\n", "é".repeat(5_000))).overview.expect("wide overview");
    assert!(wide[0].text.len() <= DESIGN_MD_PROSE_MAX_BYTES);
    assert!(!wide[0].text.contains('\u{fffd}'));
    assert!(wide[0].text.ends_with('…'));
    assert!(wide[0].text.trim_end_matches('…').chars().all(|c| c == 'é'));

    let items = (0..70).map(|i| format!("- Item {i}")).collect::<Vec<_>>().join("\n");
    let many = prose_sections(&format!("## Do's and Don'ts\n\n{items}\n")).dos_and_donts.expect("many items");
    assert_eq!(many.len(), DESIGN_MD_PROSE_MAX_BLOCKS);
    assert_eq!(many[many.len() - 1].text, "Item 59");

    let blocks = (0..40).map(|i| format!("Paragraph {i} {}", "x".repeat(200))).collect::<Vec<_>>().join("\n\n");
    let total = prose_sections(&format!("## Overview\n\n{blocks}\n")).overview.expect("total blocks");
    let bytes: usize = total.iter().map(|b| b.text.len()).sum();
    assert!(bytes <= DESIGN_MD_PROSE_MAX_BYTES, "{bytes}");
    assert!(total.len() < 40);
    assert!(total[total.len() - 1].text.ends_with('…'));
}
