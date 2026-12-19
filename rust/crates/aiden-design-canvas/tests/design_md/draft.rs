//! port-of: main/services/design-canvas/design-md/draft.test.ts

use std::os::unix::fs::symlink;
use std::sync::Arc;

use aiden_design_canvas::design_md::draft::{
    DesignMdLiveSource, DesignTokenSnapshot, LiveVarsPayload, SnapshotColor, SnapshotFont, SnapshotNamedValue,
    design_md_draft_for, design_md_draft_result_for, draft_design_md,
};
use aiden_design_canvas::design_md::lint_client::{
    DesignMdWorkerRequest, DesignMdWorkerResponse, LintOutcome, RunDesignMdWorkerOptions, run_design_md_worker,
};
use aiden_design_canvas::design_md::linter::DesignMdLintResult;
use aiden_design_canvas::design_md::yaml::{YamlValue, parse_yaml};
use aiden_design_core::design_tokens::AppCssVar;
use indexmap::IndexMap;
use tempfile::tempdir;

const LIBRARY_ORDER: [&str; 8] =
    ["Overview", "Colors", "Typography", "Layout", "Elevation & Depth", "Shapes", "Components", "Do's and Don'ts"];

fn split_draft(draft: &str) -> (IndexMap<String, YamlValue>, Vec<String>) {
    let lines: Vec<&str> = draft.split('\n').collect();
    assert_eq!(lines[0], "---");
    let end = lines[1..].iter().position(|&l| l == "---").expect("front matter closes") + 1;
    let parsed = parse_yaml(&lines[1..end].join("\n")).expect("parse front matter yaml");
    let front = parsed.as_map().expect("front matter map").clone();
    let headings: Vec<String> =
        lines[end + 1..].iter().filter_map(|l| l.strip_prefix("## ").map(str::to_owned)).collect();
    (front, headings)
}

async fn lint_summary(content: &str) -> DesignMdLintResult {
    let outcome = run_design_md_worker(
        DesignMdWorkerRequest::Lint { content: content.to_owned() },
        RunDesignMdWorkerOptions::default(),
    )
    .await
    .expect("lint worker");
    let LintOutcome::Ok(DesignMdWorkerResponse::Lint(res)) = outcome else {
        panic!("expected ok lint: {outcome:?}");
    };
    res
}

fn base_snapshot() -> DesignTokenSnapshot {
    DesignTokenSnapshot {
        name: Some("Acme".to_owned()),
        colors: vec![
            SnapshotColor {
                name: Some("--primary".to_owned()),
                value: "#1a1c1e".to_owned(),
                dark: Some("#fafafa".to_owned()),
            },
            SnapshotColor { name: Some("--surface".to_owned()), value: "#ffffff".to_owned(), dark: None },
        ],
        fonts: vec![SnapshotFont { name: Some("--font-sans".to_owned()), family: "Inter".to_owned() }],
        rounded: None,
        spacing: None,
    }
}

/// ts: a draft from colours and fonts lints with no errors
#[tokio::test]
async fn a_draft_from_colours_and_fonts_lints_with_no_errors() {
    let result = lint_summary(&draft_design_md(&base_snapshot())).await;
    assert_eq!(result.summary.errors, 0, "{:?}", result.findings);
    assert_eq!(result.summary.warnings, 0, "{:?}", result.findings);
}

/// ts: sections without evidence are under omitted, and the rest come in the library's order
#[test]
fn sections_without_evidence_are_under_omitted_and_the_rest_come_in_the_librarys_order() {
    let (front, headings) = split_draft(&draft_design_md(&DesignTokenSnapshot {
        name: None,
        colors: vec![SnapshotColor { name: Some("brand".to_owned()), value: "#ff0000".to_owned(), dark: None }],
        fonts: Vec::new(),
        rounded: None,
        spacing: None,
    }));
    let omitted_seq = front.get("omitted").and_then(YamlValue::as_seq).expect("omitted seq");
    let omitted_names: Vec<&str> = omitted_seq
        .iter()
        .filter_map(|e| e.as_map().and_then(|m| m.get("section")).and_then(YamlValue::as_str))
        .collect();
    assert!(omitted_names.contains(&"typography"));
    assert!(!omitted_names.contains(&"colors"));
    for entry in omitted_seq {
        assert_eq!(
            entry.as_map().and_then(|m| m.get("reason")).and_then(YamlValue::as_str),
            Some("No evidence in the app's styles yet.")
        );
    }
    assert!(headings.iter().any(|h| h == "Colors"));
    assert!(!headings.iter().any(|h| h == "Typography"));
    let expected_order: Vec<&str> =
        LIBRARY_ORDER.iter().copied().filter(|name| headings.iter().any(|h| h == name)).collect();
    assert_eq!(headings, expected_order);

    let mut full_snap = base_snapshot();
    full_snap.rounded = Some(vec![SnapshotNamedValue { name: "md".to_owned(), value: "8px".to_owned() }]);
    full_snap.spacing = Some(vec![SnapshotNamedValue { name: "md".to_owned(), value: "16px".to_owned() }]);
    let (full_front, full_headings) = split_draft(&draft_design_md(&full_snap));
    let expected_full: Vec<&str> =
        LIBRARY_ORDER.iter().copied().filter(|name| full_headings.iter().any(|h| h == name)).collect();
    assert_eq!(full_headings, expected_full);
    assert!(full_headings.iter().any(|h| h == "Layout"));
    assert!(full_headings.iter().any(|h| h == "Shapes"));
    assert!(full_headings.iter().any(|h| h == "Typography"));
    assert_eq!(
        full_front.get("rounded").and_then(YamlValue::as_map).and_then(|m| m.get("md")).and_then(YamlValue::as_str),
        Some("8px")
    );
    assert_eq!(
        full_front.get("spacing").and_then(YamlValue::as_map).and_then(|m| m.get("md")).and_then(YamlValue::as_str),
        Some("16px")
    );
}

/// ts: dark values go to a dark group
#[tokio::test]
async fn dark_values_go_to_a_dark_group() {
    let draft = draft_design_md(&base_snapshot());
    let (front, _) = split_draft(&draft);
    let colors = front.get("colors").and_then(YamlValue::as_map).expect("colors");
    assert_eq!(colors.get("primary").and_then(YamlValue::as_str), Some("#1a1c1e"));
    assert_eq!(colors.get("surface").and_then(YamlValue::as_str), Some("#ffffff"));
    assert_eq!(
        colors.get("dark").and_then(YamlValue::as_map).and_then(|d| d.get("primary")).and_then(YamlValue::as_str),
        Some("#fafafa")
    );
    assert_eq!(
        front
            .get("typography")
            .and_then(YamlValue::as_map)
            .and_then(|t| t.get("sans"))
            .and_then(YamlValue::as_map)
            .and_then(|s| s.get("fontFamily"))
            .and_then(YamlValue::as_str),
        Some("Inter")
    );
    let result = lint_summary(&draft).await;
    assert!(result.symbols.iter().any(|(k, _)| k == "colors.dark.primary"));
}

/// ts: token names are made safe and unique
#[test]
fn token_names_are_made_safe_and_unique() {
    let (front, _) = split_draft(&draft_design_md(&DesignTokenSnapshot {
        name: None,
        colors: vec![
            SnapshotColor { name: Some("--Primary".to_owned()), value: "#000001".to_owned(), dark: None },
            SnapshotColor { name: Some("$primary".to_owned()), value: "#000002".to_owned(), dark: None },
            SnapshotColor { name: Some("primary".to_owned()), value: "#000003".to_owned(), dark: None },
            SnapshotColor { name: None, value: "#000004".to_owned(), dark: None },
            SnapshotColor { name: Some("Brand Blue!".to_owned()), value: "#000005".to_owned(), dark: None },
        ],
        fonts: vec![
            SnapshotFont { name: None, family: "Inter".to_owned() },
            SnapshotFont { name: Some("display".to_owned()), family: "Fraunces".to_owned() },
        ],
        rounded: None,
        spacing: None,
    }));
    let color_keys: Vec<&str> =
        front.get("colors").and_then(YamlValue::as_map).expect("colors").keys().map(String::as_str).collect();
    assert_eq!(color_keys, vec!["primary", "primary-2", "primary-3", "color-1", "brand-blue"]);
    let typo_keys: Vec<&str> =
        front.get("typography").and_then(YamlValue::as_map).expect("typography").keys().map(String::as_str).collect();
    assert_eq!(typo_keys, vec!["font-1", "display"]);
}

/// ts: a value can't break the YAML
#[test]
fn a_value_cant_break_the_yaml() {
    let family = "Inter\"\n---\ncolors:";
    let (front, _) = split_draft(&draft_design_md(&DesignTokenSnapshot {
        name: Some("x\n---\nname: y".to_owned()),
        colors: Vec::new(),
        fonts: vec![SnapshotFont { name: Some("sans".to_owned()), family: family.to_owned() }],
        rounded: None,
        spacing: None,
    }));
    assert_eq!(
        front
            .get("typography")
            .and_then(YamlValue::as_map)
            .and_then(|t| t.get("sans"))
            .and_then(YamlValue::as_map)
            .and_then(|s| s.get("fontFamily"))
            .and_then(YamlValue::as_str),
        Some(family)
    );
    assert_eq!(front.get("name").and_then(YamlValue::as_str), Some("x\n---\nname: y"));
    let mut keys: Vec<&str> = front.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, vec!["name", "omitted", "typography"]);
}

/// ts: a draft over 32 KiB drops colours until it fits, and still lints
#[tokio::test]
async fn a_draft_over_32_kib_drops_colours_until_it_fits_and_still_lints() {
    let many = DesignTokenSnapshot {
        name: None,
        colors: (0..500)
            .map(|i| SnapshotColor {
                name: Some(format!("shade-{i}-{}", "x".repeat(60))),
                value: format!("#{i:06x}"),
                dark: None,
            })
            .collect(),
        fonts: vec![SnapshotFont { name: Some("sans".to_owned()), family: "Inter".to_owned() }],
        rounded: None,
        spacing: None,
    };
    let draft = draft_design_md(&many);
    assert!(draft.len() <= 32 * 1024, "{}", draft.len());
    let (front, _) = split_draft(&draft);
    let colors: Vec<&str> =
        front.get("colors").and_then(YamlValue::as_map).expect("colors").keys().map(String::as_str).collect();
    assert!(!colors.is_empty() && colors.len() < 500);
    assert_eq!(colors[0], format!("shade-0-{}", "x".repeat(60)));
    let result = lint_summary(&draft).await;
    assert_eq!(result.summary.errors, 0);
}

/// ts: designMdDraftFor reads only the app root's own style files
#[tokio::test]
async fn design_md_draft_for_reads_only_the_app_roots_own_style_files() {
    let ws = tempdir().expect("ws");
    std::fs::create_dir_all(ws.path().join("web/src")).expect("mkdir web/src");
    std::fs::create_dir_all(ws.path().join("other")).expect("mkdir other");
    std::fs::write(
        ws.path().join("web/src/index.css"),
        ":root { --primary: #1a1c1e; --font-sans: Inter, sans-serif; }\n.dark { --primary: #fafafa; }\n",
    )
    .expect("write web css");
    std::fs::write(ws.path().join("other/theme.css"), ":root { --outside: #ff00ff; }\n").expect("write other css");

    let draft = design_md_draft_for(ws.path(), "web", None, None).await.expect("draft web");
    let (front, _) = split_draft(&draft);
    let colors = front.get("colors").and_then(YamlValue::as_map).expect("colors");
    assert_eq!(colors.get("primary").and_then(YamlValue::as_str), Some("#1a1c1e"));
    assert_eq!(
        colors.get("dark").and_then(YamlValue::as_map).and_then(|d| d.get("primary")).and_then(YamlValue::as_str),
        Some("#fafafa")
    );
    assert!(!draft.contains("ff00ff"));
    assert!(!colors.contains_key("outside"));
    assert!(design_md_draft_for(ws.path(), "../elsewhere", None, None).await.is_err());
}

/// ts: 3d: designMdDraftResultFor counts the tokens, names the sources, and refuses a source that links out
#[tokio::test]
async fn design_md_draft_result_for_counts_tokens_names_sources_and_refuses_links_out() {
    let base_tmp = tempdir().expect("base");
    let base = std::fs::canonicalize(base_tmp.path()).expect("canonicalize base");
    let ws = base.join("ws");
    std::fs::create_dir_all(ws.join("desk/src")).expect("mkdir desk/src");
    std::fs::create_dir_all(base.join("outside/src")).expect("mkdir outside/src");
    std::fs::write(ws.join("desk/src/index.css"), ":root { --primary: #1a1c1e; --font-sans: Inter, sans-serif; }\n")
        .expect("write desk css");
    std::fs::write(base.join("outside/src/index.css"), ":root { --leak: #ff00ff; }\n").expect("write outside css");

    let result = design_md_draft_result_for(&ws, "desk", None).await.expect("draft result");
    assert_eq!((result.colors, result.fonts, result.sources), (1, 1, vec!["desk/src/index.css".to_owned()]));
    let (front, _) = split_draft(&result.content);
    assert_eq!(
        front.get("colors").and_then(YamlValue::as_map).and_then(|c| c.get("primary")).and_then(YamlValue::as_str),
        Some("#1a1c1e")
    );
    assert_eq!(lint_summary(&result.content).await.summary.errors, 0);

    symlink(base.join("outside"), ws.join("linked")).expect("symlink linked");
    assert!(design_md_draft_result_for(&ws, "linked", None).await.is_err());
    std::fs::create_dir_all(ws.join("nested")).expect("mkdir nested");
    symlink(base.join("outside/src"), ws.join("nested/src")).expect("symlink nested/src");
    assert!(design_md_draft_result_for(&ws, "nested/src", None).await.is_err(), "a link on the way");
    assert!(design_md_draft_result_for(&ws, "../outside", None).await.is_err());
    let empty = design_md_draft_result_for(&ws, "nested", None).await.expect("nested empty");
    assert_eq!((empty.colors, empty.fonts), (0, 0), "a link inside the source isn't followed");
}

/// ts: a draft with live tokens writes rounded and spacing groups and still lints clean
#[tokio::test]
async fn a_draft_with_live_tokens_writes_rounded_and_spacing_groups_and_still_lints_clean() {
    let ws = tempdir().expect("ws");
    std::fs::create_dir_all(ws.path().join("web/src")).expect("mkdir web/src");
    std::fs::write(ws.path().join("web/src/index.css"), ":root { --primary: #1a1c1e; --surface: #ffffff; }\n")
        .expect("write css");

    let live: DesignMdLiveSource = Arc::new(|| {
        Box::pin(async {
            Ok(Some(LiveVarsPayload {
                root_font_size: 16.0,
                vars: vec![
                    AppCssVar { name: "--primary".to_owned(), value: "222.2 47.4% 11.2%".to_owned() },
                    AppCssVar { name: "--color-accent".to_owned(), value: "oklch(0.627 0.265 303.9)".to_owned() },
                    AppCssVar { name: "--font-sans".to_owned(), value: "Inter, sans-serif".to_owned() },
                    AppCssVar { name: "--radius".to_owned(), value: "0.5rem".to_owned() },
                    AppCssVar { name: "--spacing".to_owned(), value: "0.25rem".to_owned() },
                    AppCssVar { name: "--spacing-lg".to_owned(), value: "24px".to_owned() },
                    AppCssVar { name: "--glow".to_owned(), value: "calc(1px + 2px)".to_owned() },
                ],
            }))
        })
    });

    let draft = design_md_draft_for(ws.path(), "web", None, Some(live)).await.expect("draft with live");
    let (front, headings) = split_draft(&draft);
    let colors = front.get("colors").and_then(YamlValue::as_map).expect("colors");
    assert_eq!(colors.get("primary").and_then(YamlValue::as_str), Some("#0f172a"));
    assert_eq!(colors.get("surface").and_then(YamlValue::as_str), Some("#ffffff"));
    assert_eq!(colors.get("accent").and_then(YamlValue::as_str), Some("#ad46ff"));
    assert_eq!(
        front
            .get("typography")
            .and_then(YamlValue::as_map)
            .and_then(|t| t.get("sans"))
            .and_then(YamlValue::as_map)
            .and_then(|s| s.get("fontFamily"))
            .and_then(YamlValue::as_str),
        Some("Inter")
    );
    assert_eq!(
        front.get("rounded").and_then(YamlValue::as_map).and_then(|r| r.get("base")).and_then(YamlValue::as_str),
        Some("8px")
    );
    let spacing = front.get("spacing").and_then(YamlValue::as_map).expect("spacing");
    assert_eq!(spacing.get("unit").and_then(YamlValue::as_str), Some("4px"));
    assert_eq!(spacing.get("lg").and_then(YamlValue::as_str), Some("24px"));
    assert!(headings.iter().any(|h| h == "Layout") && headings.iter().any(|h| h == "Shapes"));
    assert!(!draft.contains("calc("));
    let result = lint_summary(&draft).await;
    assert_eq!(result.summary.errors, 0, "{:?}", result.findings);

    let files = design_md_draft_for(ws.path(), "web", None, None).await.expect("files only");
    let null_live: DesignMdLiveSource = Arc::new(|| Box::pin(async { Ok(None) }));
    assert_eq!(design_md_draft_for(ws.path(), "web", None, Some(null_live)).await.expect("null live"), files);
    let err_live: DesignMdLiveSource = Arc::new(|| Box::pin(async { Err("the probe failed".to_owned()) }));
    assert_eq!(design_md_draft_for(ws.path(), "web", None, Some(err_live)).await.expect("err live"), files);
}

/// ts: with 16 colours of 2 KiB names the draft drops colours from the end until it is at most 32 KiB, and keeps every font, radius and spacing
#[tokio::test]
async fn with_16_colours_of_2_kib_names_the_draft_drops_colours_until_at_most_32_kib_and_keeps_rest() {
    let wide = DesignTokenSnapshot {
        name: None,
        colors: (0..16)
            .map(|i| SnapshotColor {
                name: Some(format!("c{i}-{}", "n".repeat(2048))),
                value: format!("#{i:06x}"),
                dark: None,
            })
            .collect(),
        fonts: (0..4)
            .map(|i| SnapshotFont { name: Some(format!("font-f{i}")), family: format!("Family {i}") })
            .collect(),
        rounded: Some((0..8).map(|i| SnapshotNamedValue { name: format!("r{i}"), value: format!("{i}px") }).collect()),
        spacing: Some(
            (0..8).map(|i| SnapshotNamedValue { name: format!("s{i}"), value: format!("{}px", i + 1) }).collect(),
        ),
    };
    let draft = draft_design_md(&wide);
    assert!(draft.len() <= 32 * 1024, "{}", draft.len());
    let (front, _) = split_draft(&draft);
    let colors: Vec<&str> =
        front.get("colors").and_then(YamlValue::as_map).expect("colors").keys().map(String::as_str).collect();
    assert!(!colors.is_empty() && colors.len() < 16, "{}", colors.len());
    assert!(colors[0].starts_with("c0-"));
    assert_eq!(front.get("typography").and_then(YamlValue::as_map).expect("typography").len(), 4);
    assert_eq!(front.get("rounded").and_then(YamlValue::as_map).expect("rounded").len(), 8);
    assert_eq!(front.get("spacing").and_then(YamlValue::as_map).expect("spacing").len(), 8);
    assert_eq!(lint_summary(&draft).await.summary.errors, 0);
}

#[test]
fn d5_yaml12_parser_supports_aliases_flow_maps_tags_numbers_folded_and_rejects_errors() {
    // Anchors & aliases
    let aliased = parse_yaml("a: &x\n  k: 1\nb: *x\n").expect("alias");
    let map = aliased.as_map().expect("map");
    assert_eq!(map.get("a"), map.get("b"));

    // Multi-line flow map & multi-line plain scalar
    let flow = parse_yaml("a: {\n  x: 1,\n  y: 2\n}\nb: hello\n  world\n").expect("flow");
    let fm = flow.as_map().expect("map");
    assert_eq!(fm.get("a").and_then(YamlValue::as_map).and_then(|m| m.get("y")), Some(&YamlValue::Number(2.0)));
    assert_eq!(fm.get("b"), Some(&YamlValue::String("hello world".to_owned())));

    // Explicit ? key & core tags
    let tagged = parse_yaml("? a\n: !!str 123\nb: !!int \"42\"\nc: !!float \"3.5\"\n").expect("tags");
    let tm = tagged.as_map().expect("map");
    assert_eq!(tm.get("a"), Some(&YamlValue::String("123".to_owned())));
    assert_eq!(tm.get("b"), Some(&YamlValue::Number(42.0)));
    assert_eq!(tm.get("c"), Some(&YamlValue::Number(3.5)));

    // Merge key `<<: *anchor` matches TS yaml v2 (preserved as key `<<` with resolved alias)
    let merged = parse_yaml("a: &x\n  k: 1\nb:\n  <<: *x\n  m: 2\n").expect("merge");
    assert!(merged.as_map().and_then(|m| m.get("b")).and_then(YamlValue::as_map).is_some_and(|b| b.contains_key("<<")));

    // YAML 1.2 Core Schema numbers & booleans
    let nums = parse_yaml("hex: 0x10\noct: 0o17\nsci: 1e3\ny: yes\nn: No\non_v: on\n").expect("nums");
    let nm = nums.as_map().expect("map");
    assert_eq!(nm.get("hex"), Some(&YamlValue::Number(16.0)));
    assert_eq!(nm.get("oct"), Some(&YamlValue::Number(15.0)));
    assert_eq!(nm.get("sci"), Some(&YamlValue::Number(1000.0)));
    assert_eq!(nm.get("y"), Some(&YamlValue::String("yes".to_owned())));
    assert_eq!(nm.get("n"), Some(&YamlValue::String("No".to_owned())));
    assert_eq!(nm.get("on_v"), Some(&YamlValue::String("on".to_owned())));

    // Folded `>-` preserves paragraph newlines
    let folded = parse_yaml("a: >-\n  line1\n  line2\n\n  para2\n").expect("folded");
    assert_eq!(folded.as_map().and_then(|m| m.get("a")), Some(&YamlValue::String("line1 line2\npara2".to_owned())));

    // Duplicate keys, tab indents, and invalid `a: b: c` all error with line/column info
    let dup = parse_yaml("a: 1\na: 2\n").expect_err("duplicate key must fail");
    assert!(dup.message.contains("line 2"), "{dup}");
    let tab = parse_yaml("a:\n\tb: 1\n").expect_err("tab indent must fail");
    assert!(tab.message.contains("line 2"), "{tab}");
    let bad = parse_yaml("a: b: c\n").expect_err("compact nested map must fail");
    assert!(bad.message.contains("line 1"), "{bad}");
}

#[test]
fn d13_yaml_serializer_matches_yaml12_core_schema_quoting() {
    use aiden_design_canvas::design_md::yaml::stringify_yaml;

    let mut map = indexmap::IndexMap::new();
    for (k, v) in [
        ("hex", "0x1F"),
        ("sci1", "1e5"),
        ("sci2", "1e3"),
        ("yes_v", "yes"),
        ("no_v", "No"),
        ("on_v", "on"),
        ("off_v", "off"),
    ] {
        map.insert(k.to_owned(), YamlValue::String(v.to_owned()));
    }
    let out = stringify_yaml(&YamlValue::Map(map));
    assert!(out.contains("hex: \"0x1F\""), "{out}");
    assert!(out.contains("sci1: \"1e5\""), "{out}");
    assert!(out.contains("sci2: \"1e3\""), "{out}");
    assert!(out.contains("yes_v: yes\n"), "{out}");
    assert!(out.contains("no_v: No\n"), "{out}");
    assert!(out.contains("on_v: on\n"), "{out}");
    assert!(out.contains("off_v: off\n"), "{out}");

    // Round-trip via parse_yaml keeps every value a String
    let reparsed = parse_yaml(&out).expect("reparse");
    let rm = reparsed.as_map().expect("map");
    assert_eq!(rm.get("hex"), Some(&YamlValue::String("0x1F".to_owned())));
    assert_eq!(rm.get("sci1"), Some(&YamlValue::String("1e5".to_owned())));
    assert_eq!(rm.get("yes_v"), Some(&YamlValue::String("yes".to_owned())));
    assert_eq!(rm.get("no_v"), Some(&YamlValue::String("No".to_owned())));
    assert_eq!(rm.get("on_v"), Some(&YamlValue::String("on".to_owned())));
}
