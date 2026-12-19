//! port-of: renderer/design/design-consistency-panel.test.tsx

use std::collections::HashSet;

use aiden_design_core::consistency::{
    ConsistencyDrift, ConsistencyResults, OffScaleExample, OffScaleGroup, SkippedFrame, SkippedReason,
};
use aiden_design_core::design_tokens::{OffScaleNearest, ScanProperty, TokenSource};
use aiden_design_core::schema::DesignRect;
use aiden_feature_design_mode::panels::consistency_panel::{
    CONSISTENCY_CHECK_BUTTON_KEY, CONSISTENCY_DRIFTS_KEY, CONSISTENCY_OFF_SCALE_KEY, CONSISTENCY_PANEL_KEY,
    DesignConsistencyPanelHooks, DesignConsistencyPanelState, DriftDirection, design_consistency_panel_view,
};
use aiden_rune_test::Harness;
use pretty_assertions::assert_eq;
use rune::{Cx, El, Tx, col};

use super::{a11y_contains_key, key_states, pal, subtree_by_role, subtree_texts, typo};

fn sample_example() -> OffScaleExample {
    OffScaleExample {
        selector: ".odd".to_owned(),
        tag: "div".to_owned(),
        text: "Odd".to_owned(),
        rect: DesignRect { x: 0.0, y: 0.0, w: 10.0, h: 10.0 },
        frame_id: "app-1".to_owned(),
        route: "/tokens".to_owned(),
    }
}

fn sample_group() -> OffScaleGroup {
    OffScaleGroup {
        app_root: "web".to_owned(),
        property: ScanProperty::Padding,
        value: "13px".to_owned(),
        count: 3,
        source: TokenSource::DesignMd,
        nearest: Some(OffScaleNearest { name: "spacing.md".to_owned(), text: "16px".to_owned() }),
        examples: vec![sample_example()],
    }
}

fn sample_drift() -> ConsistencyDrift {
    ConsistencyDrift {
        token: "colors.primary".to_owned(),
        design_value: "#1a1c1e".to_owned(),
        css_var: "--color-primary".to_owned(),
        live_value: "#1b1c1e".to_owned(),
        frames: vec!["app-1".to_owned()],
        app_root: "web".to_owned(),
        design_md_path: "web/DESIGN.md".to_owned(),
    }
}

fn sample_results() -> ConsistencyResults {
    let mut font = sample_group();
    font.property = ScanProperty::FontSize;
    font.value = "17px".to_owned();
    font.count = 1;
    font.nearest = Some(OffScaleNearest { name: "typography.body.fontSize".to_owned(), text: "16px".to_owned() });

    let mut color = sample_group();
    color.property = ScanProperty::Color;
    color.value = "#c81e1e".to_owned();
    color.count = 2;
    color.nearest = Some(OffScaleNearest { name: "colors.primary".to_owned(), text: "#1a1c1e".to_owned() });

    ConsistencyResults {
        checked_at: 1,
        checked: 2,
        skipped: vec![],
        groups: vec![sample_group(), font, color],
        drifts: vec![sample_drift()],
        not_as_variables: 0,
        truncated: false,
        sources: "Tokens: DESIGN.md (colours, type, spacing)".to_owned(),
        frame_routes: None,
    }
}

#[derive(Debug, Clone, PartialEq)]
enum PanelCall {
    Check,
    Show(OffScaleExample, OffScaleGroup),
    Drift(ConsistencyDrift, DriftDirection),
    FixAll,
    Add(OffScaleGroup),
}

struct ConsistencyHost {
    panel: DesignConsistencyPanelState,
    calls: Vec<PanelCall>,
    pricing_on_home: bool,
}

impl ConsistencyHost {
    fn new(results: Option<ConsistencyResults>, running: bool) -> Self {
        Self { panel: DesignConsistencyPanelState { results, running }, calls: Vec::new(), pricing_on_home: false }
    }
}

fn view(host: &ConsistencyHost, _cx: &mut Cx<ConsistencyHost>) -> El {
    let p = pal();
    let t = typo();
    col().w_full().h_full().fill(p.background).child(design_consistency_panel_view(
        host,
        DesignConsistencyPanelHooks {
            state: |h: &ConsistencyHost| &h.panel,
            title_of: |h: &ConsistencyHost, fid: &str| {
                if fid == "app-1" {
                    "Pricing".to_owned()
                } else if h.pricing_on_home {
                    "Pricing on Home".to_owned()
                } else {
                    fid.to_owned()
                }
            },
            on_check: |h: &mut ConsistencyHost, _tx: &mut Tx| h.calls.push(PanelCall::Check),
            on_show: |h: &mut ConsistencyHost, ex, grp, _tx: &mut Tx| h.calls.push(PanelCall::Show(ex, grp)),
            on_drift: |h: &mut ConsistencyHost, d, dir, _tx: &mut Tx| h.calls.push(PanelCall::Drift(d, dir)),
            on_fix_all: |h: &mut ConsistencyHost, _tx: &mut Tx| h.calls.push(PanelCall::FixAll),
            on_add_group: |h: &mut ConsistencyHost, grp, _tx: &mut Tx| h.calls.push(PanelCall::Add(grp)),
        },
        &p,
        &t,
    ))
}

fn mount_panel(results: Option<ConsistencyResults>, running: bool) -> Harness<ConsistencyHost> {
    Harness::mount(ConsistencyHost::new(results, running), view, (420.0, 1200.0), false)
}

/// ts: drifts list both values, the variable, Update code and Update DESIGN.md
#[test]
fn drifts_list_both_values_variable_and_update_buttons() {
    let mut h = mount_panel(Some(sample_results()), false);
    assert!(h.by_role("region", "Consistency checks").is_some());
    assert!(h.by_role("region", "Code drift").is_some());
    let rows = subtree_by_role(&h, CONSISTENCY_DRIFTS_KEY, "listitem");
    assert_eq!(rows.len(), 1);
    let row_texts = subtree_texts(&h, CONSISTENCY_DRIFTS_KEY);
    for expected in ["colors.primary", "#1a1c1e", "#1b1c1e", "--color-primary"] {
        assert!(row_texts.iter().any(|t| t == expected), "missing {expected} in {row_texts:?}");
    }
    let code_btn = h.by_role("button", "Update code: colors.primary").expect("Update code");
    h.click_node(&code_btn);
    let md_btn = h.by_role("button", "Update DESIGN.md: colors.primary").expect("Update DESIGN.md");
    h.click_node(&md_btn);
    assert_eq!(
        h.state().calls,
        vec![
            PanelCall::Drift(sample_drift(), DriftDirection::Code),
            PanelCall::Drift(sample_drift(), DriftDirection::DesignMd),
        ]
    );
}

/// ts: 5a (S280, S281): split rows of one token or one value each name what sets them apart and act on their own entry
#[test]
fn split_rows_name_what_sets_them_apart_and_act_on_their_own_entry() {
    let mut pricing = sample_drift();
    pricing.live_value = "#222222".to_owned();
    pricing.frames = vec!["app-2".to_owned()];

    let mut odd_ex = sample_example();
    odd_ex.frame_id = "app-2".to_owned();
    odd_ex.route = "/odd".to_owned();
    let mut odd = sample_group();
    odd.source = TokenSource::CssVars;
    odd.nearest = Some(OffScaleNearest { name: "--spacing-sm".to_owned(), text: "12px".to_owned() });
    odd.examples = vec![odd_ex];

    let mut res = sample_results();
    res.drifts = vec![sample_drift(), pricing.clone()];
    res.groups = vec![sample_group(), odd.clone()];

    let mut h = mount_panel(Some(res), false);
    let b1 = h.by_role("button", "Update code: colors.primary (app #222222)").expect("b1");
    h.click_node(&b1);
    let b2 = h.by_role("button", "Update DESIGN.md: colors.primary (app #1b1c1e)").expect("b2");
    h.click_node(&b2);
    let b3 =
        h.by_role("button", "Add to chat: 13px padding (nearest --spacing-sm 12px, CSS variable scale)").expect("b3");
    h.click_node(&b3);
    let b4 =
        h.by_role("button", "Show 13px padding (nearest spacing.md 16px, DESIGN.md scale) on Pricing").expect("b4");
    h.click_node(&b4);
    assert_eq!(
        h.state().calls,
        vec![
            PanelCall::Drift(pricing, DriftDirection::Code),
            PanelCall::Drift(sample_drift(), DriftDirection::DesignMd),
            PanelCall::Add(odd),
            PanelCall::Show(sample_example(), sample_group()),
        ]
    );
}

/// ts: 5a (S284): rows split only by DESIGN.md value, app root or the nearest token's value still have one name per button
#[test]
fn rows_split_by_design_value_app_root_or_nearest_have_unique_button_names() {
    let mut d2 = sample_drift();
    d2.design_value = "#000000".to_owned();
    let mut d3 = sample_drift();
    d3.token = "spacing.md".to_owned();
    d3.design_value = "16px".to_owned();
    d3.css_var = "--spacing-md".to_owned();
    d3.live_value = "18px".to_owned();
    let mut d4 = d3.clone();
    d4.app_root = "docs".to_owned();
    d4.design_md_path = "docs/DESIGN.md".to_owned();

    let mut g2 = sample_group();
    g2.nearest = Some(OffScaleNearest { name: "spacing.md".to_owned(), text: "12px".to_owned() });

    let mut res = sample_results();
    res.drifts = vec![sample_drift(), d2, d3, d4];
    res.groups = vec![sample_group(), g2];

    let h = mount_panel(Some(res), false);
    let names: Vec<String> = subtree_by_role(&h, CONSISTENCY_PANEL_KEY, "button")
        .into_iter()
        .map(|b| b.name().unwrap_or_default().to_owned())
        .collect();
    let unique: HashSet<&str> = names.iter().map(String::as_str).collect();
    assert_eq!(unique.len(), names.len(), "every button has its own name: {names:?}");

    for expected in [
        "Update code: colors.primary (DESIGN.md #1a1c1e)",
        "Update code: colors.primary (DESIGN.md #000000)",
        "Update DESIGN.md: spacing.md (in web)",
        "Update DESIGN.md: spacing.md (in docs)",
        "Add to chat: 13px padding (nearest spacing.md 16px)",
        "Show 13px padding (nearest spacing.md 12px) on Pricing",
    ] {
        assert!(h.by_role("button", expected).is_some(), "missing {expected}");
    }
}

/// ts: 5a (S285): rows whose values share 70 characters name where they differ
#[test]
fn rows_sharing_70_character_prefix_name_where_they_differ() {
    let stack = "\"Inter Display Variable\", ui-sans-serif, system-ui, -apple-system, Bli";
    let mut font = sample_drift();
    font.token = "typography.body.fontFamily".to_owned();
    font.css_var = "--font-body".to_owned();
    font.live_value = "Georgia, serif".to_owned();

    let mut d1 = font.clone();
    d1.design_value = format!("{stack}nkMacSystemFont, Arial");
    let mut d2 = font;
    d2.design_value = format!("{stack}nkMacSystemFont, Helvetica");

    let mut res = sample_results();
    res.drifts = vec![d1, d2];
    res.groups = vec![];

    let h = mount_panel(Some(res), false);
    let names: Vec<String> = subtree_by_role(&h, CONSISTENCY_PANEL_KEY, "button")
        .into_iter()
        .map(|b| b.name().unwrap_or_default().to_owned())
        .filter(|n| n.starts_with("Update code"))
        .collect();
    let unique: HashSet<&str> = names.iter().map(String::as_str).collect();
    assert_eq!(unique.len(), 2, "{names:?}");
    assert!(names[0].ends_with("Arial)"), "got {}", names[0]);
    assert!(names[1].ends_with("Helvetica)"), "got {}", names[1]);
    for name in &names {
        assert!(name.len() < 140, "a short name: {name}");
    }
}

struct AdversarialRng {
    state: u32,
}

impl AdversarialRng {
    fn new(seed: u32) -> Self {
        Self { state: seed }
    }

    fn next(&mut self) -> f64 {
        self.state = self.state.wrapping_add(0x6d2b_79f5);
        let mut t = self.state;
        t = (t ^ (t >> 15)).wrapping_mul(t | 1);
        t ^= t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61));
        f64::from(t ^ (t >> 14)) / 4_294_967_296.0
    }

    fn pick<'a, T>(&mut self, list: &'a [T]) -> &'a T {
        let idx = ((self.next() * list.len() as f64).floor() as usize).min(list.len() - 1);
        &list[idx]
    }

    fn text(&mut self) -> String {
        let long_x = "x".repeat(70);
        let pieces: [&str; 15] = [
            "a",
            "b",
            ", ",
            " · ",
            "(",
            ")",
            "…",
            "DESIGN.md ",
            "app ",
            "in ",
            "nearest ",
            "1 of 2",
            "\u{200b}",
            "\u{0007}",
            &long_x,
        ];
        let count = 1 + (self.next() * 4.0).floor() as usize;
        let mut out = String::new();
        for _ in 0..count {
            out.push_str(self.pick(&pieces));
        }
        out
    }
}

/// ts: 5a (S286): whatever the values, every action in the Checks tab has its own accessible name
#[test]
fn whatever_the_values_every_action_has_its_own_accessible_name() {
    let mut k1 = sample_drift();
    k1.live_value = "a, DESIGN.md b".to_owned();
    k1.design_value = "c".to_owned();
    let mut k2 = sample_drift();
    k2.live_value = "a".to_owned();
    k2.design_value = "b, DESIGN.md c".to_owned();

    let mut cases = Vec::new();
    let mut first = sample_results();
    first.drifts = vec![k1, k2];
    first.groups = vec![];
    cases.push(first);

    for seed in 1u32..=40 {
        let mut rng = AdversarialRng::new(seed);
        let drift_count = 2 + (rng.next() * 4.0).floor() as usize;
        let mut drifts = Vec::with_capacity(drift_count);
        for _ in 0..drift_count {
            let mut d = sample_drift();
            d.token =
                (*rng.pick(&["colors.primary", "colors.primary (app a)", "typography.body.fontFamily"])).to_owned();
            let t_css = rng.text();
            d.css_var = if rng.next() < 0.5 { "--color-primary".to_owned() } else { t_css };
            d.live_value = rng.text();
            d.design_value = rng.text();
            let t_root = rng.text();
            let root_choice = *rng.pick(&[0, 1, 2]);
            d.app_root = match root_choice {
                0 => "web".to_owned(),
                1 => "docs".to_owned(),
                _ => t_root,
            };
            drifts.push(d);
        }

        let group_count = 2 + (rng.next() * 4.0).floor() as usize;
        let mut groups = Vec::with_capacity(group_count);
        for _ in 0..group_count {
            let mut g = sample_group();
            g.value = (*rng.pick(&["13px", "13px padding (nearest a)"])).to_owned();
            g.source = *rng.pick(&[TokenSource::DesignMd, TokenSource::CssVars, TokenSource::Frequency]);
            let t_root = rng.text();
            g.app_root = if rng.next() < 0.5 { "web".to_owned() } else { t_root };
            g.nearest =
                if rng.next() < 0.8 { Some(OffScaleNearest { name: rng.text(), text: rng.text() }) } else { None };
            let mut ex = sample_example();
            ex.frame_id = (*rng.pick(&["app-1", "app-2"])).to_owned();
            g.examples = vec![ex];
            groups.push(g);
        }

        let mut res = sample_results();
        res.drifts = drifts;
        res.groups = groups;
        cases.push(res);
    }

    for (index, found) in cases.into_iter().enumerate() {
        let mut host = ConsistencyHost::new(Some(found), false);
        host.pricing_on_home = true;
        let h = Harness::mount(host, view, (420.0, 2000.0), false);
        let names: Vec<String> = subtree_by_role(&h, CONSISTENCY_PANEL_KEY, "button")
            .into_iter()
            .map(|b| b.name().unwrap_or_default().to_owned())
            .collect();
        let mut seen = HashSet::new();
        let twice: Vec<String> = names.into_iter().filter(|n| !seen.insert(n.clone())).collect();
        assert_eq!(twice, Vec::<String>::new(), "case {index}: {twice:?}");
    }
}

/// ts: off-scale groups are grouped by property with Show and Add to chat
#[test]
fn off_scale_groups_are_grouped_by_property_with_show_and_add_to_chat() {
    let mut h = mount_panel(Some(sample_results()), false);
    assert!(h.by_role("region", "Off scale").is_some());
    let h4s: Vec<String> = subtree_by_role(&h, CONSISTENCY_OFF_SCALE_KEY, "heading")
        .into_iter()
        .filter(|n| n.name() != Some("Off scale"))
        .map(|n| n.name().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(h4s, vec!["Colour", "Font size", "Spacing"]);

    assert!(h.by_role("region", "Spacing").is_some());
    let spacing_texts = subtree_texts(&h, "design-consistency-group-Spacing");
    assert!(spacing_texts.iter().any(|t| t == "used 3×"));
    assert!(spacing_texts.iter().any(|t| t == "Nearest: spacing.md (16px)"));

    let show_btn = h.by_role("button", "Show 13px padding on Pricing").expect("Show button");
    h.click_node(&show_btn);
    assert_eq!(h.state().calls[0], PanelCall::Show(sample_example(), sample_group()));
}

/// ts: Add to chat on a row calls onAddGroup with that group
#[test]
fn add_to_chat_calls_on_add_group_with_that_group() {
    let mut h = mount_panel(Some(sample_results()), false);
    let btn = h.by_role("button", "Add to chat: 17px font size").expect("Add to chat");
    h.click_node(&btn);
    assert_eq!(h.state().calls.len(), 1);
    match &h.state().calls[0] {
        PanelCall::Add(grp) => assert_eq!(grp.value, "17px"),
        other => panic!("unexpected call {other:?}"),
    }
}

/// ts: Fix all with Aiden shows only when something was found
#[test]
fn fix_all_with_aiden_shows_only_when_something_was_found() {
    let mut h = mount_panel(Some(sample_results()), false);
    let fix_all = h.by_role("button", "Fix all with Aiden").expect("Fix all");
    h.click_node(&fix_all);
    assert_eq!(h.state().calls, vec![PanelCall::FixAll]);

    let mut clean_res = sample_results();
    clean_res.groups.clear();
    clean_res.drifts.clear();
    let clean = mount_panel(Some(clean_res), false);
    assert!(clean.by_role("button", "Fix all with Aiden").is_none());
    assert!(clean.by_label("No problems found on 2 frames.").is_some());
}

/// ts: Not checked lists each skipped frame with its reason
#[test]
fn not_checked_lists_each_skipped_frame_with_reason() {
    let mut res = sample_results();
    res.skipped = vec![
        SkippedFrame { frame_id: "f1".to_owned(), title: "Checkout".to_owned(), reason: SkippedReason::ZoomedOut },
        SkippedFrame { frame_id: "f2".to_owned(), title: "Login".to_owned(), reason: SkippedReason::Error },
        SkippedFrame { frame_id: "f3".to_owned(), title: "Docs".to_owned(), reason: SkippedReason::OverLimit },
    ];
    let h = mount_panel(Some(res), false);
    assert!(h.by_role("region", "Not checked").is_some());
    let rows: Vec<String> =
        ["skipped-f1", "skipped-f2", "skipped-f3"].into_iter().map(|k| subtree_texts(&h, k).join("")).collect();
    assert_eq!(rows, vec!["CheckoutZoomed out", "LoginShowing an error", "DocsOver 12 frames"]);
}

/// ts: every button has a full accessible name; the panel is a section labelled Consistency checks; swatches are hidden from assistive tech
#[test]
fn every_button_has_full_accessible_name_and_swatches_hidden() {
    let h = mount_panel(Some(sample_results()), false);
    assert!(h.by_role("region", "Consistency checks").is_some());

    for btn in subtree_by_role(&h, CONSISTENCY_PANEL_KEY, "button") {
        let name = btn.name().unwrap_or_default();
        assert!(
            !matches!(name.trim(), "Show" | "Add to chat" | "Update code" | "Update DESIGN.md"),
            "{name} names its row"
        );
        let visible = subtree_texts(&h, btn.key()).join("");
        assert!(name.starts_with(visible.trim()), "\"{name}\" starts with visible text \"{visible}\"");
    }

    // Swatches exist for the drift's two colours and the colour off-scale row, and are hidden from assistive tech.
    let swatch_keys = ["swatch-drift-design-0", "swatch-drift-live-0", "swatch-group-0"];
    for sk in swatch_keys {
        assert!(h.elements().iter().any(|e| e.key.as_deref().is_some_and(|k| k.ends_with(sk))), "missing {sk}");
        assert!(!a11y_contains_key(&h, sk), "swatch {sk} is hidden from assistive tech");
    }
}

/// ts: before any check: a note and Check this page; while running it says Checking… and doesn't start another
#[test]
fn before_any_check_and_while_running() {
    let mut h = mount_panel(None, false);
    let check_btn = h.by_role("button", "Check this page").expect("Check this page");
    h.click_node(&check_btn);
    assert_eq!(h.state().calls, vec![PanelCall::Check]);

    let mut busy = mount_panel(None, true);
    let checking_btn = busy.by_role("button", "Checking…").expect("Checking…");
    assert!(key_states(&busy, CONSISTENCY_CHECK_BUTTON_KEY).contains(&"disabled".to_owned()));
    busy.click_node(&checking_btn);
    assert!(busy.state().calls.is_empty());
}
