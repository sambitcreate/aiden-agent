//! port-of: renderer/shared/design-canvas/consistency.test.ts

use aiden_design_core::code_drift::CodeDrift;
use aiden_design_core::consistency::{
    AppRootDrifts, CheckedFrame, ConsistencyDrift, ConsistencyInput, ConsistencyLimits, ConsistencyResults,
    OffScaleGroup, consistency_announcement, consistency_results, drift_count,
};
use aiden_design_core::design_tokens::{
    AppCssVar, BuildTokenSetInput, DesignMdTokenWire, OffScaleNearest, ScanExample, ScanGroup, ScanProperty, TokenSet,
    TokenSource, build_token_set,
};
use aiden_design_core::schema::DesignRect;
use indexmap::IndexMap;

fn example(selector: &str) -> ScanExample {
    ScanExample {
        selector: selector.to_owned(),
        tag: "div".to_owned(),
        text: String::new(),
        rect: DesignRect { x: 0.0, y: 0.0, w: 10.0, h: 10.0 },
    }
}

fn group(property: ScanProperty, value: &str, count: u64, selectors: &[&str]) -> ScanGroup {
    ScanGroup { property, value: value.to_owned(), count, examples: selectors.iter().map(|s| example(s)).collect() }
}

fn frame(frame_id: &str, app_root: &str, groups: Vec<ScanGroup>) -> CheckedFrame {
    CheckedFrame {
        frame_id: frame_id.to_owned(),
        app_root: app_root.to_owned(),
        route: format!("/{frame_id}"),
        title: frame_id.to_owned(),
        groups,
        truncated: false,
        token_set: None,
    }
}

fn spacing_md() -> TokenSet {
    let md = [DesignMdTokenWire {
        path: "spacing.md".to_owned(),
        kind: "dimension".to_owned(),
        value: "16px".to_owned(),
        parts: None,
    }];
    build_token_set(BuildTokenSetInput { design_md: &md, ..Default::default() })
}

fn run_results(
    frames: &[CheckedFrame],
    token_sets: &IndexMap<String, TokenSet>,
    drifts: &IndexMap<String, AppRootDrifts>,
) -> ConsistencyResults {
    consistency_results(ConsistencyInput { frames, skipped: &[], token_sets, drifts, now: 1000 })
}

/// ts: equal groups from two frames of one app root merge counts and keep 3 examples in all
#[test]
fn equal_groups_from_two_frames_of_one_app_root_merge_counts_and_keep_3_examples_in_all() {
    let frames = [
        frame("a", ".", vec![group(ScanProperty::Padding, "13px", 2, &[".a1", ".a2"])]),
        frame("b", ".", vec![group(ScanProperty::Padding, "13px", 3, &[".b1", ".b2", ".b3"])]),
    ];
    let sets = IndexMap::from([(".".to_owned(), spacing_md())]);
    let out = run_results(&frames, &sets, &IndexMap::new());
    assert_eq!(out.groups.len(), 1);
    let merged = &out.groups[0];
    assert_eq!(merged.count, 5);
    let ex: Vec<(&str, &str, &str)> =
        merged.examples.iter().map(|e| (e.frame_id.as_str(), e.route.as_str(), e.selector.as_str())).collect();
    assert_eq!(ex, vec![("a", "/a", ".a1"), ("a", "/a", ".a2"), ("b", "/b", ".b1")]);
    assert_eq!(merged.nearest, Some(OffScaleNearest { name: "spacing.md".to_owned(), text: "16px".to_owned() }));
    assert_eq!(merged.source, TokenSource::DesignMd);
    assert_eq!(out.checked, 2);
    assert_eq!(out.checked_at, 1000);
}

/// ts: 5a (S281): one value judged differently on two frames of one app root is two groups, each with its own nearest token, count and examples
#[test]
fn five_a_one_value_judged_differently_on_two_frames_is_two_groups() {
    let sm = build_token_set(BuildTokenSetInput {
        css_vars: &[AppCssVar { name: "--spacing-sm".to_owned(), value: "12px".to_owned() }],
        ..Default::default()
    });
    let lg = build_token_set(BuildTokenSetInput {
        css_vars: &[AppCssVar { name: "--spacing-lg".to_owned(), value: "16px".to_owned() }],
        ..Default::default()
    });
    let mut home = frame("home", ".", vec![group(ScanProperty::Padding, "13px", 2, &[".h"])]);
    home.token_set = Some(sm.clone());
    let mut pricing = frame("pricing", ".", vec![group(ScanProperty::Padding, "13px", 3, &[".p"])]);
    pricing.token_set = Some(lg);
    let mut docs = frame("docs", ".", vec![group(ScanProperty::Padding, "13px", 1, &[".d"])]);
    docs.token_set = Some(sm);

    let sets = IndexMap::from([(".".to_owned(), spacing_md())]);
    let out = run_results(&[home, pricing, docs], &sets, &IndexMap::new());
    let summary: Vec<(&str, Option<&str>, u64, Vec<&str>)> = out
        .groups
        .iter()
        .map(|g| {
            (
                g.value.as_str(),
                g.nearest.as_ref().map(|n| n.name.as_str()),
                g.count,
                g.examples.iter().map(|e| e.frame_id.as_str()).collect(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            ("13px", Some("--spacing-sm"), 3, vec!["home", "docs"]),
            ("13px", Some("--spacing-lg"), 3, vec!["pricing"]),
        ]
    );
}

/// ts: groups are judged against their own app root's token set
#[test]
fn groups_are_judged_against_their_own_app_roots_token_set() {
    let frames = [
        frame("web", "apps/web", vec![group(ScanProperty::Padding, "13px", 4, &[])]),
        frame("docs", "apps/docs", vec![group(ScanProperty::Padding, "13px", 4, &[])]),
    ];
    let docs_set = build_token_set(BuildTokenSetInput {
        css_vars: &[AppCssVar { name: "--spacing-odd".to_owned(), value: "13px".to_owned() }],
        ..Default::default()
    });
    let sets = IndexMap::from([("apps/web".to_owned(), spacing_md()), ("apps/docs".to_owned(), docs_set)]);
    let out = run_results(&frames, &sets, &IndexMap::new());
    assert_eq!(out.groups.iter().map(|g| g.app_root.as_str()).collect::<Vec<_>>(), vec!["apps/web"]);
}

/// ts: on-scale groups are left out; off-scale groups are sorted by count and capped at 80
#[test]
fn on_scale_groups_left_out_off_scale_sorted_and_capped_at_80() {
    let set = build_token_set(BuildTokenSetInput {
        design_md: &[
            DesignMdTokenWire {
                path: "spacing.md".to_owned(),
                kind: "dimension".to_owned(),
                value: "16px".to_owned(),
                parts: None,
            },
            DesignMdTokenWire {
                path: "colors.primary".to_owned(),
                kind: "color".to_owned(),
                value: "#1a1c1e".to_owned(),
                parts: None,
            },
            DesignMdTokenWire {
                path: "rounded.md".to_owned(),
                kind: "dimension".to_owned(),
                value: "8px".to_owned(),
                parts: None,
            },
        ],
        ..Default::default()
    });
    let frames = [frame(
        "a",
        ".",
        vec![
            group(ScanProperty::Padding, "16px", 30, &[]),
            group(ScanProperty::Padding, "13px", 2, &[]),
            group(ScanProperty::Gap, "20px", 7, &[]),
            group(ScanProperty::Color, "#1a1c1e", 9, &[]),
            group(ScanProperty::Color, "#ff0000", 4, &[]),
            group(ScanProperty::Radius, "8px", 3, &[]),
            group(ScanProperty::Radius, "5px", 1, &[]),
            group(ScanProperty::FontSize, "17px", 6, &[]),
        ],
    )];
    let sets = IndexMap::from([(".".to_owned(), set)]);
    let out = run_results(&frames, &sets, &IndexMap::new());
    let summary: Vec<(&str, &str, u64)> =
        out.groups.iter().map(|g| (g.property.as_str(), g.value.as_str(), g.count)).collect();
    assert_eq!(
        summary,
        vec![("gap", "20px", 7), ("color", "#ff0000", 4), ("padding", "13px", 2), ("radius", "5px", 1)]
    );
    assert!(!out.truncated);

    let many_groups: Vec<ScanGroup> =
        (0..120u64).map(|i| group(ScanProperty::Padding, &format!("{}px", 100 + i), 1 + i, &[])).collect();
    let many = run_results(
        &[frame("a", ".", many_groups)],
        &IndexMap::from([(".".to_owned(), spacing_md())]),
        &IndexMap::new(),
    );
    assert_eq!(many.groups.len(), ConsistencyLimits::GROUPS);
    assert_eq!(many.groups[0].count, 120);
    assert!(many.truncated);
}

/// ts: a truncated frame scan makes the results truncated
#[test]
fn a_truncated_frame_scan_makes_the_results_truncated() {
    let mut f = frame("a", ".", vec![]);
    f.truncated = true;
    let out = run_results(&[f], &IndexMap::from([(".".to_owned(), spacing_md())]), &IndexMap::new());
    assert!(out.truncated);
}

/// ts: drifts from two app roots are kept with their root and DESIGN.md path, and notAsVariables is summed
#[test]
fn drifts_from_two_app_roots_kept_and_not_as_variables_summed() {
    let mk_drift = |token: &str, frames: &[&str]| CodeDrift {
        token: token.to_owned(),
        design_value: "#1a1c1e".to_owned(),
        css_var: "--color-primary".to_owned(),
        live_value: "#1b1c1e".to_owned(),
        frames: frames.iter().map(|s| (*s).to_owned()).collect(),
    };
    let frames = [frame("a", "apps/web", vec![]), frame("b", "apps/web", vec![]), frame("c", "apps/docs", vec![])];
    let drifts = IndexMap::from([
        (
            "apps/web".to_owned(),
            AppRootDrifts {
                path: "apps/web/DESIGN.md".to_owned(),
                drifts: vec![mk_drift("colors.primary", &["a", "b"])],
                not_as_variables: 2,
            },
        ),
        (
            "apps/docs".to_owned(),
            AppRootDrifts {
                path: "DESIGN.md".to_owned(),
                drifts: vec![mk_drift("colors.primary", &["c"])],
                not_as_variables: 1,
            },
        ),
    ]);
    let out = run_results(&frames, &IndexMap::new(), &drifts);
    let summary: Vec<(&str, &str, Vec<&str>)> = out
        .drifts
        .iter()
        .map(|d| (d.app_root.as_str(), d.design_md_path.as_str(), d.frames.iter().map(String::as_str).collect()))
        .collect();
    assert_eq!(
        summary,
        vec![("apps/web", "apps/web/DESIGN.md", vec!["a", "b"]), ("apps/docs", "DESIGN.md", vec!["c"])]
    );
    assert_eq!(out.not_as_variables, 3);
}

fn shaped(groups: usize, drifts: usize, checked: usize) -> ConsistencyResults {
    ConsistencyResults {
        checked_at: 0,
        sources: String::new(),
        checked,
        skipped: vec![],
        groups: (0..groups)
            .map(|i| OffScaleGroup {
                app_root: ".".to_owned(),
                property: ScanProperty::Padding,
                value: format!("{i}px"),
                count: 1,
                source: TokenSource::DesignMd,
                nearest: None,
                examples: vec![],
            })
            .collect(),
        drifts: (0..drifts)
            .map(|i| ConsistencyDrift {
                token: format!("colors.c{i}"),
                design_value: "#000000".to_owned(),
                css_var: format!("--color-c{i}"),
                live_value: "#111111".to_owned(),
                frames: vec!["a".to_owned()],
                app_root: ".".to_owned(),
                design_md_path: "DESIGN.md".to_owned(),
            })
            .collect(),
        not_as_variables: 0,
        truncated: false,
        frame_routes: None,
    }
}

/// ts: driftCount is off-scale groups plus drifts
#[test]
fn drift_count_is_off_scale_groups_plus_drifts() {
    assert_eq!(drift_count(&shaped(7, 1, 3)), 8);
    assert_eq!(drift_count(&shaped(0, 0, 2)), 0);
}

/// ts: the announcement reads 7 off-scale values and 1 drift on 3 frames, and No problems found on 2 frames
#[test]
fn consistency_announcement_wording() {
    assert_eq!(consistency_announcement(&shaped(7, 1, 3)), "Consistency: 7 off-scale values and 1 drift on 3 frames.");
    assert_eq!(consistency_announcement(&shaped(1, 2, 1)), "Consistency: 1 off-scale value and 2 drifts on 1 frame.");
    assert_eq!(consistency_announcement(&shaped(0, 0, 2)), "Consistency: No problems found on 2 frames.");
    assert_eq!(consistency_announcement(&shaped(0, 0, 0)), "Consistency: No frames could be checked.");
}

/// ts: the sources line names one app root's sources, and each root's by name when there are several
#[test]
fn the_sources_line_names_one_app_roots_sources_and_each_roots_by_name_when_several() {
    let vars = build_token_set(BuildTokenSetInput {
        css_vars: &[AppCssVar { name: "--radius-md".to_owned(), value: "8px".to_owned() }],
        ..Default::default()
    });
    assert_eq!(
        run_results(
            &[frame("a", "web", vec![])],
            &IndexMap::from([("web".to_owned(), spacing_md())]),
            &IndexMap::new()
        )
        .sources,
        "Tokens: DESIGN.md (spacing)"
    );
    assert_eq!(
        run_results(
            &[frame("a", "web", vec![]), frame("b", "docs", vec![])],
            &IndexMap::from([("web".to_owned(), spacing_md()), ("docs".to_owned(), vars)]),
            &IndexMap::new(),
        )
        .sources,
        "web: Tokens: DESIGN.md (spacing); docs: Tokens: CSS variables (radii)"
    );
    assert_eq!(run_results(&[], &IndexMap::new(), &IndexMap::new()).sources, "");
}
