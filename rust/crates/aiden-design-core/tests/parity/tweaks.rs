//! port-of: renderer/shared/design-canvas/tweaks.test.ts

use std::collections::HashSet;

use aiden_core::{Clock as _, SystemClock};

use aiden_design_core::tweaks::{
    DesignTweakBake, DesignTweakBakeFailure, DesignTweakControl, DesignTweakControlKind, DesignTweakPoint,
    DesignTweakState, DesignTweakSummaryOptions, DesignTweakTarget, DesignTweakValue, DesignTweakValues,
    DesignTweakVersion, bake_design_tweak_defaults, clean_design_tweak_text, design_tweak_state, design_tweak_summary,
    extract_design_tweak_controls, is_design_tweak_value, next_design_tweak_version_name, parse_design_tweak_values,
    parse_design_tweak_versions, read_design_tweak, shows_design_tweak_version, shuffle_design_tweaks,
    tweaks_after_bake, tweaks_after_bake_undo, tweaks_after_taken_back_bake, tweaks_taken_back_during_bake,
    with_design_tweak, with_design_tweak_query,
};
use aiden_json::{Value, json};
use indexmap::IndexMap;
use pretty_assertions::assert_eq;
use regex::Regex;

const PAGE: &str = r##"<!doctype html><html><head>
<script type="application/aiden-tweaks">
{ "controls": [
  { "id": "accent", "label": "Accent", "type": "color", "default": "#2F6FED", "var": "--accent" },
  { "id": "density", "label": "Density", "type": "choice", "options": ["compact", "cozy", "cozy"], "default": "cozy", "attr": "data-density" },
  { "id": "radius", "label": "Corners", "type": "number", "min": 0, "max": 24, "step": 2, "unit": "px", "default": 40, "var": "--radius" },
  { "id": "promo", "label": "Promo banner", "type": "switch", "default": true, "attr": "data-promo" }
] }
</script></head><body></body></html>"##;

const RICH: &str = r##"<!doctype html><html lang="en"><head><style>:root { --accent: #2f6fed; }</style>
<script type="application/aiden-tweaks">
{ "controls": [
  { "id": "accent", "label": "Accent", "type": "color", "default": "#2f6fed", "var": "--accent", "group": "Colour" },
  { "id": "radius", "label": "Corners", "type": "number", "min": 0, "max": 24, "step": 4, "unit": "px", "default": 8, "var": "--radius", "group": "Shape" },
  { "id": "density", "label": "Density", "type": "choice", "options": ["compact", "cozy"], "default": "cozy", "attr": "data-density", "group": "Shape" },
  { "id": "headline", "label": "Headline", "type": "text", "default": "Make room", "attr": "data-headline" },
  { "id": "shadow", "label": "Shadow", "type": "pad",
    "x": { "label": "Distance", "var": "--shadow-y", "min": 0, "max": 32, "step": 2, "unit": "px", "default": 8 },
    "y": { "label": "Blur", "var": "--shadow-blur", "min": 0, "max": 64, "step": 4, "unit": "px", "default": 24 } },
  { "id": "replay", "label": "Replay", "type": "action" }
] }
</script></head><body><h1 data-aiden-text="headline">Make room</h1></body></html>"##;

fn by_id<'a>(controls: &'a [DesignTweakControl], id: &str) -> &'a DesignTweakControl {
    controls.iter().find(|c| c.id == id).unwrap()
}

fn kind_name(kind: &DesignTweakControlKind) -> &'static str {
    match kind {
        DesignTweakControlKind::Switch { .. } => "switch",
        DesignTweakControlKind::Choice { .. } => "choice",
        DesignTweakControlKind::Number { .. } => "number",
        DesignTweakControlKind::Color { .. } => "color",
        DesignTweakControlKind::Text { .. } => "text",
        DesignTweakControlKind::Pad { .. } => "pad",
        DesignTweakControlKind::Action => "action",
    }
}

fn map(pairs: &[(&str, &str)]) -> DesignTweakValues {
    pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
}

/// ts: a page's declaration is read into controls, with defaults kept in range
#[test]
fn declaration_read_with_defaults_in_range() {
    let controls = extract_design_tweak_controls(PAGE);
    let summary: Vec<(&str, &str)> = controls.iter().map(|c| (c.id.as_str(), kind_name(&c.kind))).collect();
    assert_eq!(summary, vec![("accent", "color"), ("density", "choice"), ("radius", "number"), ("promo", "switch")]);
    match &by_id(&controls, "accent").kind {
        DesignTweakControlKind::Color { default, .. } => assert_eq!(default, "#2f6fed"),
        _ => panic!("expected color"),
    }
    match &by_id(&controls, "density").kind {
        DesignTweakControlKind::Choice { options, .. } => assert_eq!(options, &vec!["compact", "cozy"]),
        _ => panic!("expected choice"),
    }
    match &by_id(&controls, "radius").kind {
        DesignTweakControlKind::Number { default, .. } => assert_eq!(*default, 24.0),
        _ => panic!("expected number"),
    }
}

/// ts: a page with no declaration, broken JSON or unusable controls has none
#[test]
fn missing_broken_or_unusable_controls() {
    assert_eq!(extract_design_tweak_controls("<html><body>Plain</body></html>"), vec![]);
    assert_eq!(extract_design_tweak_controls(r#"<script type="application/aiden-tweaks">{ nope</script>"#), vec![]);
    let controls = extract_design_tweak_controls(
        r#"<script type='application/aiden-tweaks'>[
    { "id": "a", "type": "switch", "var": "accent" },
    { "id": "b c", "type": "switch", "var": "--b" },
    { "id": "d", "type": "choice", "options": ["only"], "attr": "data-d" },
    { "id": "e", "type": "choice", "options": ["x", "y; color: red"], "attr": "data-e" },
    { "id": "f", "type": "number", "min": 5, "max": 5, "var": "--f" },
    { "id": "g", "type": "slider", "var": "--g" },
    { "id": "h", "type": "switch", "attr": "onclick" },
    { "id": "i", "type": "switch", "var": "--i" },
    { "id": "i", "type": "switch", "var": "--j" },
    { "id": "k", "type": "switch", "var": "--i" }
  ]</script>"#,
    );
    let ids: Vec<&str> = controls.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, vec!["i"]);
}

/// ts: a frame keeps only what differs from the page, in the form the page reads
#[test]
fn frame_keeps_only_diffs_from_default() {
    let controls = extract_design_tweak_controls(PAGE);
    let accent = by_id(&controls, "accent");
    let radius = by_id(&controls, "radius");
    let promo = by_id(&controls, "promo");
    let values = with_design_tweak(None, accent, &DesignTweakValue::String("#FF0055".into()));
    assert_eq!(with_design_tweak(None, radius, &DesignTweakValue::Number(30.0)), None);
    let values = with_design_tweak(values.as_ref(), radius, &DesignTweakValue::Number(12.0));
    let values = with_design_tweak(values.as_ref(), promo, &DesignTweakValue::Bool(false));
    assert_eq!(values, Some(map(&[("--accent", "#ff0055"), ("--radius", "12px"), ("data-promo", "false")])));
    assert_eq!(read_design_tweak(accent, values.as_ref()), DesignTweakValue::String("#ff0055".into()));
    assert_eq!(read_design_tweak(radius, values.as_ref()), DesignTweakValue::Number(12.0));
    assert_eq!(read_design_tweak(promo, values.as_ref()), DesignTweakValue::Bool(false));
    assert_eq!(
        read_design_tweak(by_id(&controls, "density"), values.as_ref()),
        DesignTweakValue::String("cozy".into())
    );

    let values = with_design_tweak(values.as_ref(), accent, &DesignTweakValue::String("#2f6fed".into()));
    let values = with_design_tweak(values.as_ref(), radius, &DesignTweakValue::Number(24.0));
    assert_eq!(values, Some(map(&[("data-promo", "false")])));
    assert_eq!(with_design_tweak(values.as_ref(), promo, &DesignTweakValue::Bool(true)), None);

    let flag = DesignTweakControl {
        id: "flag".into(),
        label: "Flag".into(),
        group: None,
        kind: DesignTweakControlKind::Switch {
            target: DesignTweakTarget::Var { var: "--flag".into() },
            default: false,
        },
    };
    assert_eq!(with_design_tweak(None, &flag, &DesignTweakValue::Bool(true)), Some(map(&[("--flag", "1")])));
}

/// ts: stored values are read back safely and split for the bridge
#[test]
fn stored_values_parsed_and_split() {
    assert_eq!(parse_design_tweak_values(Some(&json!(["--a"]))), None);
    assert_eq!(
        parse_design_tweak_values(Some(&json!({
            "--a": "1",
            "color": "red",
            "--b": "x;y",
            "data-c": "url(evil)",
            "data-d": "on",
            "--e": 4,
        }))),
        Some(map(&[("--a", "1"), ("data-d", "on")]))
    );
    assert_eq!(
        design_tweak_state(true, Some(&map(&[("--a", "1"), ("data-d", "on")]))),
        DesignTweakState { dark: true, vars: map(&[("--a", "1")]), attrs: map(&[("data-d", "on")]) }
    );
    assert_eq!(
        design_tweak_state(false, None),
        DesignTweakState { dark: false, vars: IndexMap::new(), attrs: IndexMap::new() }
    );
}

/// ts: the export address keeps the page's own query and fragment and adds nothing for an untweaked page
#[test]
fn export_address_query_and_fragment() {
    let plain = design_tweak_state(false, None);
    assert_eq!(with_design_tweak_query("aiden-design://g/a.html?v=3", &plain), "aiden-design://g/a.html?v=3");
    let tweaked = with_design_tweak_query(
        "aiden-design://g/a.html?v=3#top",
        &design_tweak_state(true, Some(&map(&[("--a", "#ff0055")]))),
    );
    let parsed_url = url::Url::parse(&tweaked.replacen("aiden-design:", "https:", 1)).unwrap();
    let params: IndexMap<String, String> = parsed_url.query_pairs().into_owned().collect();
    assert_eq!(params.get("v").map(String::as_str), Some("3"));
    assert_eq!(params.get("aiden-dark").map(String::as_str), Some("1"));
    let decoded: Value = aiden_json::parse(params.get("aiden-tweaks").unwrap()).unwrap();
    assert_eq!(decoded, json!({ "vars": { "--a": "#ff0055" }, "attrs": {} }));
    assert_eq!(parsed_url.fragment(), Some("top"));
}

/// ts: folders, words, pads and actions are read from a declaration
#[test]
fn folders_words_pads_and_actions_read() {
    let controls = extract_design_tweak_controls(RICH);
    let summary: Vec<(&str, &str, Option<&str>)> =
        controls.iter().map(|c| (c.id.as_str(), kind_name(&c.kind), c.group.as_deref())).collect();
    assert_eq!(
        summary,
        vec![
            ("accent", "color", Some("Colour")),
            ("radius", "number", Some("Shape")),
            ("density", "choice", Some("Shape")),
            ("headline", "text", None),
            ("shadow", "pad", None),
            ("replay", "action", None),
        ]
    );
    let refused = extract_design_tweak_controls(
        r#"<script type="application/aiden-tweaks">[
    { "id": "t", "type": "text", "var": "--t" },
    { "id": "p", "type": "pad", "x": { "var": "--a" }, "y": { "var": "--a" } },
    { "id": "q", "type": "pad", "x": { "var": "--b", "min": 4, "max": 1 }, "y": { "var": "--c" } }
  ]</script>"#,
    );
    assert_eq!(refused, vec![]);
}

/// ts: a page keeps at most 24 targets with a pad counting twice, 8 actions and 8 folders
#[test]
fn caps_targets_actions_and_folders() {
    let pads: Vec<Value> = (0..13)
        .map(|i| json!({ "id": format!("p{i}"), "type": "pad", "x": { "var": format!("--x{i}") }, "y": { "var": format!("--y{i}") } }))
        .collect();
    let actions: Vec<Value> = (0..10).map(|i| json!({ "id": format!("a{i}"), "type": "action" })).collect();
    let folders: Vec<Value> = (0..10)
        .map(|i| json!({ "id": format!("s{i}"), "type": "switch", "attr": format!("data-s{i}"), "group": format!("G{i}") }))
        .collect();
    let mut combined = pads;
    combined.extend(actions);
    let controls = extract_design_tweak_controls(&format!(
        r#"<script type="application/aiden-tweaks">{}</script>"#,
        aiden_json::to_string(&Value::Array(combined))
    ));
    assert_eq!(controls.iter().filter(|c| matches!(c.kind, DesignTweakControlKind::Pad { .. })).count(), 12);
    assert_eq!(controls.iter().filter(|c| matches!(c.kind, DesignTweakControlKind::Action)).count(), 8);

    let grouped = extract_design_tweak_controls(&format!(
        r#"<script type="application/aiden-tweaks">{}</script>"#,
        aiden_json::to_string(&Value::Array(folders))
    ));
    let distinct_groups: HashSet<&str> = grouped.iter().filter_map(|c| c.group.as_deref()).collect();
    assert_eq!(distinct_groups.len(), 8);
    assert_eq!(grouped.len(), 10);
}

/// ts: a pad keeps both axes, each in its own range, and drops an axis back at its default
#[test]
fn pad_keeps_both_axes_and_drops_default() {
    let controls = extract_design_tweak_controls(RICH);
    let pad = by_id(&controls, "shadow");
    assert!(matches!(pad.kind, DesignTweakControlKind::Pad { .. }));
    let values = with_design_tweak(None, pad, &DesignTweakValue::Point(DesignTweakPoint { x: 40.0, y: 12.0 }));
    assert_eq!(values, Some(map(&[("--shadow-y", "32px"), ("--shadow-blur", "12px")])));
    assert_eq!(read_design_tweak(pad, values.as_ref()), DesignTweakValue::Point(DesignTweakPoint { x: 32.0, y: 12.0 }));
    let values =
        with_design_tweak(values.as_ref(), pad, &DesignTweakValue::Point(DesignTweakPoint { x: 8.0, y: 12.0 }));
    assert_eq!(values, Some(map(&[("--shadow-blur", "12px")])));
    let action = by_id(&controls, "replay");
    assert_eq!(with_design_tweak(values.as_ref(), action, &DesignTweakValue::Bool(true)), values);
}

/// ts: typed words are made safe for the page
#[test]
fn typed_words_sanitized() {
    assert_eq!(
        clean_design_tweak_text("Don't \"panic\"; <b>now</b>\nplease"),
        "Don\u{2019}t \u{201c}panic\u{201d} bnow/b please"
    );
    assert_eq!(clean_design_tweak_text(&"x".repeat(150)).len(), 100);
    let controls = extract_design_tweak_controls(RICH);
    let headline = by_id(&controls, "headline");
    assert_eq!(
        with_design_tweak(None, headline, &DesignTweakValue::String("It's {live}".into())),
        Some(map(&[("data-headline", "It\u{2019}s live")]))
    );
}

/// ts: shuffle picks values inside every range and on every step, and leaves words alone
#[test]
fn shuffle_stays_in_range_and_leaves_words_alone() {
    let controls = extract_design_tweak_controls(RICH);
    let mut seed: u64 = 7;
    let mut random = || -> f64 {
        seed = (seed * 16807) % 2_147_483_647;
        (seed - 1) as f64 / 2_147_483_646.0
    };
    let start = with_design_tweak(None, by_id(&controls, "headline"), &DesignTweakValue::String("Kept".into()));
    let hex_re = Regex::new(r"^#[0-9a-f]{6}$").unwrap();
    for _ in 0..50 {
        let values = shuffle_design_tweaks(&controls, start.as_ref(), &mut random);
        assert_eq!(values.as_ref().and_then(|v| v.get("data-headline")).map(String::as_str), Some("Kept"));
        let DesignTweakValue::Number(radius) = read_design_tweak(by_id(&controls, "radius"), values.as_ref()) else {
            panic!("expected number");
        };
        assert!((0.0..=24.0).contains(&radius) && radius % 4.0 == 0.0, "radius {radius}");
        let DesignTweakValue::Point(shadow) = read_design_tweak(by_id(&controls, "shadow"), values.as_ref()) else {
            panic!("expected point");
        };
        assert!(shadow.x % 2.0 == 0.0 && shadow.x <= 32.0 && shadow.y % 4.0 == 0.0 && shadow.y <= 64.0);
        let accent = values.as_ref().and_then(|v| v.get("--accent")).map_or("#2f6fed", String::as_str);
        assert!(hex_re.is_match(accent));
    }
}

/// ts: the hand-off lists every value and marks the changed ones
#[test]
fn handoff_lists_values_and_marks_changed() {
    let controls = extract_design_tweak_controls(RICH);
    let values = with_design_tweak(None, by_id(&controls, "radius"), &DesignTweakValue::Number(16.0));
    let values = with_design_tweak(
        values.as_ref(),
        by_id(&controls, "shadow"),
        &DesignTweakValue::Point(DesignTweakPoint { x: 8.0, y: 40.0 }),
    );
    assert_eq!(
        design_tweak_summary(
            &controls,
            values.as_ref(),
            DesignTweakSummaryOptions { dark: true, version: Some("V2"), max_chars: None },
        ),
        [
            "Tweaks values (V2):",
            "- Colour / Accent: #2f6fed",
            "- Shape / Corners: 16px (changed)",
            "- Shape / Density: cozy",
            "- Headline: Make room",
            "- Shadow: Distance 8px, Blur 40px (changed)",
            "- Dark: on",
        ]
        .join("\n")
    );
}

/// ts: a hand-off too long for one note keeps the changed values and says how many are left out
#[test]
fn long_handoff_keeps_changed_and_counts_rest() {
    let many: Vec<DesignTweakControl> = (0..20)
        .map(|i| DesignTweakControl {
            id: format!("n{i}"),
            label: format!("A rather long control label number {i}"),
            group: None,
            kind: DesignTweakControlKind::Number {
                target: DesignTweakTarget::Var { var: format!("--n{i}") },
                min: 0.0,
                max: 99.0,
                step: 1.0,
                unit: "px".into(),
                default: 1.0,
            },
        })
        .collect();
    let values = with_design_tweak(None, &many[17], &DesignTweakValue::Number(40.0));
    let note = design_tweak_summary(
        &many,
        values.as_ref(),
        DesignTweakSummaryOptions { dark: false, version: None, max_chars: Some(400) },
    );
    assert!(note.encode_utf16().count() <= 400);
    let lines: Vec<&str> = note.split('\n').collect();
    assert_eq!(lines[1], "- A rather long control label number 17: 40px (changed)");
    let re = Regex::new(r"^- …and (\d+) more$").unwrap();
    let caps = re.captures(lines.last().unwrap()).unwrap();
    let omitted: usize = caps[1].parse().unwrap();
    assert_eq!(lines.len() - 2 + omitted, 20);
}

/// ts: make default writes the values into the declaration, the page's look and its words
#[test]
fn make_default_writes_declaration_look_and_words() {
    let controls = extract_design_tweak_controls(RICH);
    let values = with_design_tweak(None, by_id(&controls, "radius"), &DesignTweakValue::Number(16.0));
    let values =
        with_design_tweak(values.as_ref(), by_id(&controls, "density"), &DesignTweakValue::String("compact".into()));
    let values =
        with_design_tweak(values.as_ref(), by_id(&controls, "headline"), &DesignTweakValue::String("Plan less".into()));
    let DesignTweakBake::Ok { source, kept, written, .. } = bake_design_tweak_defaults(RICH, values.as_ref()) else {
        panic!("expected baked");
    };
    let after = extract_design_tweak_controls(&source);
    match &by_id(&after, "radius").kind {
        DesignTweakControlKind::Number { default, .. } => assert_eq!(*default, 16.0),
        _ => panic!("expected number"),
    }
    assert_eq!(read_design_tweak(by_id(&after, "density"), None), DesignTweakValue::String("compact".into()));
    assert_eq!(read_design_tweak(by_id(&after, "headline"), None), DesignTweakValue::String("Plan less".into()));
    assert!(source.contains("<style data-aiden-tweaks>\n:root:root:root { --radius: 16px; }\n</style>\n</head>"));
    assert!(source.contains(r#"<html lang="en" data-density="compact" data-headline="Plan less">"#));
    assert!(source.contains(r#"<h1 data-aiden-text="headline">Plan less</h1>"#));
    assert!(kept.is_empty());
    assert_eq!(written.get("--radius").map(String::as_str), Some("16px"));
    assert_eq!(written.get("--accent").map(String::as_str), Some("#2f6fed"));

    let next_vals = with_design_tweak(None, by_id(&after, "accent"), &DesignTweakValue::String("#ff0055".into()));
    let DesignTweakBake::Ok { source: again_src, .. } = bake_design_tweak_defaults(&source, next_vals.as_ref()) else {
        panic!("expected baked again");
    };
    assert_eq!(again_src.matches("data-aiden-tweaks>").count(), 1);
    assert!(again_src.contains(":root:root:root { --radius: 16px; --accent: #ff0055; }"));
    assert_eq!(
        bake_design_tweak_defaults(RICH, None),
        DesignTweakBake::Err { reason: DesignTweakBakeFailure::Unchanged }
    );
    assert_eq!(
        bake_design_tweak_defaults("<html><body></body></html>", values.as_ref()),
        DesignTweakBake::Err { reason: DesignTweakBakeFailure::NotFound }
    );
}

/// ts: make default writes typed words as they are, even next to look-alike attributes
#[test]
fn make_default_writes_words_verbatim_next_to_lookalike_attrs() {
    let page = RICH.replace(
        r#"<html lang="en">"#,
        r#"<html lang="en" data-headline="Old" data-density-mode="wide" class="data-density">"#,
    );
    let controls = extract_design_tweak_controls(&page);
    let html_tag_re = Regex::new(r"<html[^>]*>").unwrap();
    for words in ["Save $& now", "Only $1 today", "$`$$"] {
        let values = with_design_tweak(None, by_id(&controls, "headline"), &DesignTweakValue::String(words.into()));
        let values = with_design_tweak(
            values.as_ref(),
            by_id(&controls, "density"),
            &DesignTweakValue::String("compact".into()),
        );
        let DesignTweakBake::Ok { source, .. } = bake_design_tweak_defaults(&page, values.as_ref()) else {
            panic!("expected baked for {words}");
        };
        let html_tag = html_tag_re.find(&source).unwrap().as_str();
        assert_eq!(
            html_tag,
            format!(
                r#"<html lang="en" data-headline="{words}" data-density-mode="wide" class="data-density" data-density="compact">"#
            )
        );
        let after = extract_design_tweak_controls(&source);
        assert_eq!(read_design_tweak(by_id(&after, "headline"), None), DesignTweakValue::String(words.into()));
    }
}

/// ts: make default keeps the declaration a script, whatever its labels say
#[test]
fn make_default_escapes_script_closing_in_labels() {
    let page =
        RICH.replace(r#""label": "Accent""#, "\"label\": \"A <\\/script><img src=x onerror=alert(1)> \u{2028}\"");
    let initial = extract_design_tweak_controls(&page);
    assert!(by_id(&initial, "accent").label.starts_with("A </script>"));
    let vals = with_design_tweak(None, by_id(&initial, "radius"), &DesignTweakValue::Number(12.0));
    let DesignTweakBake::Ok { source, .. } = bake_design_tweak_defaults(&page, vals.as_ref()) else {
        panic!("expected baked");
    };
    assert!(!source.contains("<img"));
    let after = extract_design_tweak_controls(&source);
    assert_eq!(after.len(), 6);
    assert!(by_id(&after, "accent").label.starts_with("A </script><img"));
}

/// ts: words that can't be placed leave that control as it was in the file
#[test]
fn unplaceable_words_stay_kept() {
    let page = RICH.replace(r#"<h1 data-aiden-text="headline">Make room</h1>"#, "<h1>Make room</h1><p>Make room</p>");
    let controls = extract_design_tweak_controls(&page);
    let values = with_design_tweak(None, by_id(&controls, "headline"), &DesignTweakValue::String("Plan less".into()));
    let values = with_design_tweak(values.as_ref(), by_id(&controls, "radius"), &DesignTweakValue::Number(12.0));
    let DesignTweakBake::Ok { source, kept, written, .. } = bake_design_tweak_defaults(&page, values.as_ref()) else {
        panic!("expected baked");
    };
    assert_eq!(kept, vec!["data-headline"]);
    assert!(!written.contains_key("data-headline"));
    let after = extract_design_tweak_controls(&source);
    assert_eq!(read_design_tweak(by_id(&after, "headline"), None), DesignTweakValue::String("Make room".into()));
    assert!(!source.contains(r#"data-headline="Plan less""#));

    let only_words =
        with_design_tweak(None, by_id(&controls, "headline"), &DesignTweakValue::String("Plan less".into()));
    assert_eq!(
        bake_design_tweak_defaults(&page, only_words.as_ref()),
        DesignTweakBake::Err { reason: DesignTweakBakeFailure::Words }
    );
}

/// ts: marked words are replaced wherever they stand, and a default with quotes is still found
#[test]
fn marked_words_and_quoted_default_replaced() {
    let marked = RICH.replace(
        r#"<h1 data-aiden-text="headline">Make room</h1>"#,
        "<h1 data-aiden-text=\"headline\">\n    Make room\n  </h1><p data-aiden-text=\"headline\">Make room</p>",
    );
    let controls = extract_design_tweak_controls(&marked);
    let vals = with_design_tweak(None, by_id(&controls, "headline"), &DesignTweakValue::String("Tom & Jerry".into()));
    let DesignTweakBake::Ok { source, .. } = bake_design_tweak_defaults(&marked, vals.as_ref()) else {
        panic!("expected baked");
    };
    assert!(source.contains("<h1 data-aiden-text=\"headline\">\n    Tom &amp; Jerry\n  </h1><p data-aiden-text=\"headline\">Tom &amp; Jerry</p>"));

    let quoted = RICH
        .replace(r#""default": "Make room""#, r#""default": "Don't wait""#)
        .replace(r#"<h1 data-aiden-text="headline">Make room</h1>"#, "<h1>Don't wait</h1>");
    let qcontrols = extract_design_tweak_controls(&quoted);
    let qvals = with_design_tweak(None, by_id(&qcontrols, "headline"), &DesignTweakValue::String("Go now".into()));
    let DesignTweakBake::Ok { source: qsrc, kept, .. } = bake_design_tweak_defaults(&quoted, qvals.as_ref()) else {
        panic!("expected baked");
    };
    assert!(kept.is_empty());
    assert!(qsrc.contains("<h1>Go now</h1>"));
}

/// ts: make default keeps a page without html or head tags in standards mode
#[test]
fn make_default_bare_doctype_stays_standards_mode() {
    let bare = r#"<!doctype html>
<script type="application/aiden-tweaks">[{ "id": "d", "label": "D", "type": "choice", "options": ["x", "y"], "default": "x", "attr": "data-d" },
 { "id": "n", "label": "N", "type": "number", "min": 0, "max": 9, "default": 1, "var": "--n" }]</script>
<p>Hi</p>"#;
    let controls = extract_design_tweak_controls(bare);
    let values = with_design_tweak(None, by_id(&controls, "d"), &DesignTweakValue::String("y".into()));
    let values = with_design_tweak(values.as_ref(), by_id(&controls, "n"), &DesignTweakValue::Number(4.0));
    let DesignTweakBake::Ok { source, .. } = bake_design_tweak_defaults(bare, values.as_ref()) else {
        panic!("expected baked");
    };
    assert!(source.starts_with("<!doctype html>\n"));
    assert!(source.find(r#"<html data-d="y">"#).unwrap() > 0);
    assert!(source.find("<style data-aiden-tweaks>").unwrap() > 0);
}

/// ts: make default edits the control that was read, and only its own managed block
#[test]
fn make_default_edits_read_control_and_own_block() {
    let page = r#"<html><head><style data-aiden-tweaks-theme>body { color: red }</style>
<script type="application/aiden-tweaks">[{ "id": "n", "type": "pad", "label": "Broken" },
 { "id": "n", "label": "N", "type": "number", "min": 0, "max": 9, "default": 2, "var": "--n" }]</script></head></html>"#;
    let controls = extract_design_tweak_controls(page);
    let vals = with_design_tweak(None, by_id(&controls, "n"), &DesignTweakValue::Number(7.0));
    let DesignTweakBake::Ok { source, .. } = bake_design_tweak_defaults(page, vals.as_ref()) else {
        panic!("expected baked");
    };
    let after = extract_design_tweak_controls(&source);
    assert_eq!(read_design_tweak(by_id(&after, "n"), None), DesignTweakValue::Number(7.0));
    assert!(source.contains("<style data-aiden-tweaks-theme>body { color: red }</style>"));
    assert_eq!(source.matches("<style data-aiden-tweaks>").count(), 1);
}

/// ts: make default leaves examples in comments and scripts alone, and reads quoted > in a tag
#[test]
fn make_default_ignores_comments_scripts_and_quoted_gt() {
    let page = RICH
        .replace(r#"<html lang="en">"#, r#"<html lang="en" data-x="old > value">"#)
        .replace(
            r#"<h1 data-aiden-text="headline">Make room</h1>"#,
            r#"<!-- <p data-aiden-text="headline">Make room</p> --><script>const s = "<i data-aiden-text='headline'>Make room</i>";</script><h1>Make room</h1>"#,
        );
    let controls = extract_design_tweak_controls(&page);
    let values = with_design_tweak(None, by_id(&controls, "headline"), &DesignTweakValue::String("Plan less".into()));
    let values =
        with_design_tweak(values.as_ref(), by_id(&controls, "density"), &DesignTweakValue::String("compact".into()));
    let DesignTweakBake::Ok { source, .. } = bake_design_tweak_defaults(&page, values.as_ref()) else {
        panic!("expected baked");
    };
    assert!(source.contains(r#"<!-- <p data-aiden-text="headline">Make room</p> -->"#));
    assert!(source.contains(r#"<i data-aiden-text='headline'>Make room</i>"#));
    assert!(source.contains("<h1>Plan less</h1>"));
    assert!(
        source.contains(r#"<html lang="en" data-x="old > value" data-density="compact" data-headline="Plan less">"#)
    );
}

/// ts: a declaration shown inside an SVG's CDATA isn't the page's own
#[test]
fn declaration_inside_svg_cdata_ignored() {
    let fake = r#"<svg><style><![CDATA[ ]]></style><text><![CDATA[<script type="application/aiden-tweaks">[{ "id": "fake", "label": "Fake", "type": "switch", "default": true, "attr": "data-fake" }]</script>]]></text></svg>"#;
    let page = RICH.replace("<head>", &format!("<head>{fake}"));
    let controls = extract_design_tweak_controls(&page);
    let ids: Vec<&str> = controls.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, vec!["accent", "radius", "density", "headline", "shadow", "replay"]);
    let vals = with_design_tweak(None, by_id(&controls, "radius"), &DesignTweakValue::Number(12.0));
    let DesignTweakBake::Ok { source, .. } = bake_design_tweak_defaults(&page, vals.as_ref()) else {
        panic!("expected baked");
    };
    assert!(source.contains(fake));
    let after = extract_design_tweak_controls(&source);
    assert_eq!(read_design_tweak(by_id(&after, "radius"), None), DesignTweakValue::Number(12.0));
}

/// ts: a page full of unclosed tags is read quickly
#[test]
fn unclosed_tags_read_quickly() {
    let flood = format!("{RICH}{}{}{}", "<script ".repeat(16_000), "<style ".repeat(16_000), "<html ".repeat(16_000));
    let clock = SystemClock::new();
    let started = clock.monotonic();
    assert_eq!(extract_design_tweak_controls(&flood).len(), 6);
    let rich_controls = extract_design_tweak_controls(RICH);
    let vals = with_design_tweak(None, by_id(&rich_controls, "radius"), &DesignTweakValue::Number(12.0));
    assert!(matches!(bake_design_tweak_defaults(&flood, vals.as_ref()), DesignTweakBake::Ok { .. }));
    assert!(clock.monotonic().saturating_sub(started).as_millis() < 1000);
}

/// ts: a value can't open a CSS comment
#[test]
fn value_cannot_open_css_comment() {
    assert!(!is_design_tweak_value("a /* b"));
    assert!(!is_design_tweak_value("b */ c"));
    assert_eq!(clean_design_tweak_text("Save /* now */"), "Save / * now * /");
}

/// ts: versions are read back bounded and matched by their values and Dark switch
#[test]
fn versions_bounded_and_matched() {
    assert_eq!(parse_design_tweak_versions(Some(&json!("nope"))), None);
    let mut raw = vec![
        json!({ "id": "v2", "name": "V2", "tweaks": { "--a": "1", "--b": "x;y" }, "dark": true }),
        json!({ "id": "v2", "name": "Again" }),
        json!({ "id": "bad id", "name": "V3" }),
        json!({ "id": "v4", "name": "  " }),
    ];
    for i in 0..20 {
        raw.push(json!({ "id": format!("n{i}"), "name": format!("N{i}") }));
    }
    let versions = parse_design_tweak_versions(Some(&Value::Array(raw))).unwrap();
    assert_eq!(versions.len(), 12);
    assert_eq!(
        versions[0],
        DesignTweakVersion { id: "v2".into(), name: "V2".into(), tweaks: Some(map(&[("--a", "1")])), dark: Some(true) }
    );
    let m = map(&[("--a", "1")]);
    assert!(shows_design_tweak_version(Some(&m), true, versions[0].tweaks.as_ref(), versions[0].dark.unwrap_or(false)));
    assert!(!shows_design_tweak_version(
        Some(&m),
        false,
        versions[0].tweaks.as_ref(),
        versions[0].dark.unwrap_or(false)
    ));
    let named = vec![
        DesignTweakVersion { id: "a".into(), name: "V2".into(), tweaks: None, dark: None },
        DesignTweakVersion { id: "b".into(), name: "V4".into(), tweaks: None, dark: None },
    ];
    assert_eq!(next_design_tweak_version_name(Some(&named)), "V3");
}

/// ts: after Make default a frame lets go of only what the file now says
#[test]
fn tweaks_after_bake_and_undo() {
    let written = map(&[("--radius", "14px"), ("data-headline", "Pick a slot"), ("--accent", "#2f6fed")]);
    assert_eq!(
        tweaks_after_bake(
            Some(&map(&[("--radius", "14px"), ("data-headline", "Pick a slot"), ("--hero", "red")])),
            &written
        ),
        Some(map(&[("--hero", "red")]))
    );
    assert_eq!(
        tweaks_after_bake(Some(&map(&[("--radius", "14px"), ("data-cta", "Book")])), &written),
        Some(map(&[("data-cta", "Book")]))
    );
    assert_eq!(
        tweaks_after_bake(Some(&map(&[("--radius", "18px"), ("--accent", "#2f6fed")])), &written),
        Some(map(&[("--radius", "18px")]))
    );
    assert_eq!(tweaks_after_bake(Some(&map(&[("--radius", "14px")])), &written), None);

    let submitted = map(&[("--radius", "14px"), ("data-headline", "Pick a slot")]);
    assert_eq!(tweaks_after_bake_undo(None, &submitted), Some(submitted.clone()));
    assert_eq!(
        tweaks_after_bake_undo(Some(&map(&[("--radius", "18px")])), &submitted),
        Some(map(&[("--radius", "18px"), ("data-headline", "Pick a slot")]))
    );
}

/// ts: when a taken-back value can't be undone in the file, the frame pins what the file said before
#[test]
fn tweaks_after_taken_back_bake_pins_previous() {
    let submitted = map(&[("--radius", "14px"), ("data-density", "compact")]);
    let written = map(&[("--radius", "14px"), ("data-density", "compact"), ("--accent", "#2f6fed")]);
    let previous = map(&[("--radius", "8px"), ("data-density", "cozy"), ("--accent", "#2f6fed")]);
    assert_eq!(
        tweaks_after_taken_back_bake(None, &submitted, &written, &previous),
        Some(map(&[("--radius", "8px"), ("data-density", "cozy")]))
    );
    assert_eq!(
        tweaks_after_taken_back_bake(Some(&map(&[("data-density", "airy")])), &submitted, &written, &previous),
        Some(map(&[("data-density", "airy"), ("--radius", "8px")]))
    );
}

/// ts: a value taken back while Make default writes it calls that Make default off
#[test]
fn tweaks_taken_back_during_bake_detection() {
    let submitted = map(&[("--radius", "14px"), ("data-cta", "Book")]);
    let written = map(&[("--radius", "14px"), ("--accent", "#2f6fed")]);
    assert!(!tweaks_taken_back_during_bake(Some(&submitted), &submitted, &written));
    assert!(!tweaks_taken_back_during_bake(
        Some(&map(&[("--radius", "18px"), ("data-cta", "Book")])),
        &submitted,
        &written
    ));
    assert!(tweaks_taken_back_during_bake(None, &submitted, &written));
    assert!(tweaks_taken_back_during_bake(Some(&map(&[("data-cta", "Book")])), &submitted, &written));
    assert!(!tweaks_taken_back_during_bake(Some(&map(&[("--radius", "14px")])), &submitted, &written));
}

// rust-only: number formatting matches JS toFixed(4) half-away-from-zero rounding (0.03125 -> "0.0313")
#[test]
fn number_tweak_formats_half_away_from_zero_like_js_to_fixed() {
    let html = r#"<script type="application/aiden-tweaks">{ "controls": [
        { "id": "scale", "label": "Scale", "type": "number", "min": -1, "max": 1, "step": 0.0001, "unit": "", "default": 0, "var": "--scale" }
    ] }</script>"#;
    let controls = extract_design_tweak_controls(html);
    let updated = with_design_tweak(None, &controls[0], &DesignTweakValue::Number(0.03125)).unwrap();
    assert_eq!(updated.get("--scale").map(String::as_str), Some("0.0313"));
    let neg = with_design_tweak(None, &controls[0], &DesignTweakValue::Number(-0.03125)).unwrap();
    assert_eq!(neg.get("--scale").map(String::as_str), Some("-0.0313"));
}
