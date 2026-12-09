//! port-of: renderer/shared/aiden-ui/compile.test.ts

use std::path::PathBuf;

use aiden_genui_core::aiden_ui::catalog::AIDEN_UI_CATALOG_NAMES;
use aiden_genui_core::aiden_ui::{
    AIDEN_UI_ICONS, AIDEN_UI_LIMITS, AidenUiDiagnostic, AidenUiDiagnosticCode, AidenUiNodeV1, AidenUiPropValueV1,
    AidenUiScope, ChatUiVisualV1, CompileAumOptions, CompiledAum, FallbackTextOptions, catalog_entry, compile_aum,
    fallback_text_for, is_wire_safe_key, parse_aum, parse_chat_ui_visual_v1,
};
use indexmap::IndexMap;
use regex::Regex;
use serde_json::{Value, json};

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../renderer/shared/aiden-ui/fixtures/markup")
}

fn fixture(name: &str) -> String {
    std::fs::read_to_string(fixtures_dir().join(format!("{name}.aum"))).unwrap()
}

fn fixture_names() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(fixtures_dir())
        .unwrap()
        .filter_map(|entry| entry.unwrap().file_name().to_str().and_then(|n| n.strip_suffix(".aum")).map(str::to_owned))
        .collect();
    names.sort();
    names
}

fn compile(markup: &str) -> CompiledAum {
    compile_aum(markup, CompileAumOptions::default())
}

fn chart_tables() -> FallbackTextOptions {
    FallbackTextOptions { chart_tables: true, plain_tables: false }
}

fn names(node: Option<&AidenUiNodeV1>) -> Vec<String> {
    let Some(node) = node else { return Vec::new() };
    std::iter::once(node.t.clone()).chain(node.c.iter().flatten().flat_map(|child| names(Some(child)))).collect()
}

fn as_visual(compiled: &CompiledAum) -> Option<ChatUiVisualV1> {
    let tree = compiled.tree.as_ref().expect("compiled tree");
    let mut visual = json!({
        "version": 1,
        "kind": "ui",
        "id": "ui-1",
        "title": compiled.title.clone().unwrap_or_else(|| "Visual".to_owned()),
        "catalogVersion": 1,
        "tree": serde_json::to_value(tree).unwrap(),
        "fallbackText": compiled.fallback_text,
    });
    if let Some(data_json) = &compiled.data_json {
        visual["dataJson"] = json!(data_json);
    }
    if let Some(state) = &compiled.state {
        visual["state"] = serde_json::to_value(state).unwrap();
    }
    let value = aiden_json::parse(&serde_json::to_string(&visual).unwrap()).unwrap();
    parse_chat_ui_visual_v1(&value)
}

fn has(diagnostics: &[AidenUiDiagnostic], f: impl Fn(&AidenUiDiagnostic) -> bool) -> bool {
    diagnostics.iter().any(f)
}

fn prop<'a>(node: &'a AidenUiNodeV1, name: &str) -> Option<&'a AidenUiPropValueV1> {
    node.p.as_ref().and_then(|p| p.get(name))
}

fn prop_json(node: &AidenUiNodeV1, name: &str) -> Option<Value> {
    prop(node, name).map(|value| serde_json::to_value(value).unwrap())
}

fn children(node: &AidenUiNodeV1) -> &[AidenUiNodeV1] {
    node.c.as_deref().unwrap_or_default()
}

fn scope(vars: Value) -> AidenUiScope {
    let Value::Object(map) = vars else { panic!("vars must be an object") };
    AidenUiScope { vars: map.into_iter().collect::<IndexMap<_, _>>(), locale: None, max_steps: None }
}

/// The character class the TS tests use to find control and direction characters.
fn control_characters() -> Regex {
    Regex::new(
        r"[\x{0000}-\x{0008}\x{000b}-\x{001f}\x{007f}-\x{009f}\x{061c}\x{200e}\x{200f}\x{202a}-\x{202e}\x{2066}-\x{2069}]",
    )
    .unwrap()
}

/// ts: every well-formed fixture compiles cleanly into a storable visual
#[test]
fn every_well_formed_fixture_compiles_cleanly_into_a_storable_visual() {
    let names = fixture_names();
    assert!(names.len() >= 8);
    for name in names.iter().filter(|entry| *entry != "broken") {
        let compiled = compile(&fixture(name));
        assert_eq!(compiled.diagnostics, vec![], "{name}");
        assert!(as_visual(&compiled).is_some(), "{name}");
        assert!(!compiled.fallback_text.is_empty(), "{name}");
    }
}

/// ts: the dashboard keeps its structure, data, state, and a readable fallback
#[test]
fn the_dashboard_keeps_its_structure_data_state_and_a_readable_fallback() {
    let compiled = compile(&fixture("dashboard"));
    assert_eq!(compiled.title.as_deref(), Some("Q3 revenue by region"));
    let state = compiled.state.as_ref().unwrap();
    assert_eq!(serde_json::to_value(state).unwrap(), json!({ "metric": "revenue" }));
    assert_eq!(
        names(compiled.tree.as_ref()),
        ["Visual", "Row", "Stat", "Stat", "Segmented", "Chart", "Table", "Button", "#text"]
    );
    let data: Value = serde_json::from_str(compiled.data_json.as_ref().unwrap()).unwrap();
    assert_eq!(data["data"]["totals"]["revenue"].as_f64(), Some(6930.0));
    assert!(compiled.fallback_text.contains("Total: $6,930.00"), "{}", compiled.fallback_text);
    assert!(compiled.fallback_text.contains("| Region | Revenue | Margin |"), "{}", compiled.fallback_text);
    assert!(compiled.fallback_text.contains("| AMER | $3,100.00 | 35% |"), "{}", compiled.fallback_text);
    assert!(compiled.fallback_text.contains("[Drill into EMEA]"), "{}", compiled.fallback_text);
    // Keys are stable index paths.
    let tree = compiled.tree.as_ref().unwrap();
    assert_eq!(children(tree)[0].k, "0.0");
    assert_eq!(children(&children(tree)[0])[1].k, "0.0.1");
}

/// ts: HTML-ish and React-ish markup is reported and its content kept
#[test]
fn html_ish_and_react_ish_markup_is_reported_and_its_content_kept() {
    let compiled = compile(&fixture("broken"));
    let codes = |code: AidenUiDiagnosticCode| -> Vec<&AidenUiDiagnostic> {
        compiled.diagnostics.iter().filter(|diagnostic| diagnostic.code == code).collect()
    };
    assert!(codes(AidenUiDiagnosticCode::UnknownElement).iter().any(|d| d.at.as_deref() == Some("div")));
    assert!(codes(AidenUiDiagnosticCode::UnknownElement).iter().any(|d| d.at.as_deref() == Some("p")));
    assert!(codes(AidenUiDiagnosticCode::UnknownProp).iter().any(|d| d.message.contains("onClick")));
    assert!(codes(AidenUiDiagnosticCode::InvalidLiteral).iter().any(|d| d.message.contains("action")));
    assert!(codes(AidenUiDiagnosticCode::InvalidLiteral).iter().any(|d| d.message.contains("radar")));
    assert!(!codes(AidenUiDiagnosticCode::InvalidExpression).is_empty());
    assert_eq!(codes(AidenUiDiagnosticCode::DataInvalid).len(), 1);
    // The heading inside the dropped <div> and the <p> text survive.
    assert!(names(compiled.tree.as_ref()).iter().any(|name| name == "Heading"));
    assert!(compiled.fallback_text.contains("Velocity"));
    assert!(compiled.fallback_text.contains("Points per sprint"));
    assert!(as_visual(&compiled).is_some());
}

/// ts: markup without a Visual root is wrapped; empty markup has no tree
#[test]
fn markup_without_a_visual_root_is_wrapped_empty_markup_has_no_tree() {
    let wrapped = compile(r#"<Stat label="A" value={1} /><Text>Hi</Text>"#);
    assert_eq!(wrapped.tree.as_ref().map(|tree| tree.t.as_str()), Some("Visual"));
    assert_eq!(names(wrapped.tree.as_ref()), ["Visual", "Stat", "Text", "#text"]);
    assert!(has(&wrapped.diagnostics, |d| d.code == AidenUiDiagnosticCode::Recovered));
    let loose = compile("Just a sentence.");
    assert_eq!(names(loose.tree.as_ref()), ["Visual", "Text", "#text"]);
    assert_eq!(compile("").tree, None);
    assert_eq!(compile("   \n ").tree, None);
}

/// ts: binding to an undeclared state key is reported and the binding dropped
#[test]
fn binding_to_an_undeclared_state_key_is_reported_and_the_binding_dropped() {
    let compiled = compile(
        r#"<Visual state={{tab: "a"}}><Switch bind="ghost" label="Ghost" /><Switch bind="tab" label="Tab" /></Visual>"#,
    );
    assert!(has(&compiled.diagnostics, |d| d.message.contains("ghost")));
    let tree = compiled.tree.as_ref().unwrap();
    let (ghost, tab) = (&children(tree)[0], &children(tree)[1]);
    assert_eq!(prop(ghost, "bind"), None);
    assert_eq!(prop_json(tab, "bind"), Some(json!({ "op": "lit", "v": "tab" })));
}

/// ts: props are coerced by kind, and enums and icons are checked
#[test]
fn props_are_coerced_by_kind_and_enums_and_icons_are_checked() {
    let compiled = compile(
        r#"<Visual><Chart kind="bar" data={[]} height="200" stacked /><Badge color="purple" icon="brain">x</Badge><Icon name="rocket" /></Visual>"#,
    );
    let tree = compiled.tree.as_ref().unwrap();
    let (chart, badge, icon) = (&children(tree)[0], &children(tree)[1], &children(tree)[2]);
    assert_eq!(prop_json(chart, "height"), Some(json!({ "op": "lit", "v": 200 })));
    assert_eq!(prop_json(chart, "stacked"), Some(json!({ "op": "lit", "v": true })));
    assert_eq!(prop(badge, "color"), None);
    assert_eq!(prop(badge, "icon"), None);
    assert_eq!(prop_json(icon, "name"), Some(json!({ "op": "lit", "v": "rocket" })));
    assert_eq!(
        compiled.diagnostics.iter().filter(|d| d.code == AidenUiDiagnosticCode::InvalidLiteral).count(),
        2,
        "{:?}",
        compiled.diagnostics
    );
}

/// ts: literal props carrying wire-unsafe keys are dropped
#[test]
fn literal_props_carrying_wire_unsafe_keys_are_dropped() {
    let compiled = compile(r#"<Visual><KeyValue items={[{label: "a", prompt: "x"}]} /></Visual>"#);
    assert_eq!(prop(&children(compiled.tree.as_ref().unwrap())[0], "items"), None);
    assert!(has(&compiled.diagnostics, |d| d.code == AidenUiDiagnosticCode::InvalidLiteral));
}

/// ts: inherited Object.prototype names are never catalog components or props
#[test]
fn inherited_object_prototype_names_are_never_catalog_components_or_props() {
    for name in ["constructor", "toString", "hasOwnProperty", "valueOf"] {
        let compiled = compile(&format!("<Visual><Text>Kept</Text><{name} /></Visual>"));
        assert!(
            has(&compiled.diagnostics, |d| d.code == AidenUiDiagnosticCode::UnknownElement
                && d.at.as_deref() == Some(name)),
            "{name} is reported as an unknown element"
        );
        let tree_names = names(compiled.tree.as_ref());
        assert!(!tree_names.iter().any(|n| n == name), "{name} is not a node");
        assert!(tree_names.iter().any(|n| n == "Text"), "{name} keeps the sibling content");
    }
    // A tag the parser reads as text never becomes a node, whatever its name.
    let underscored = compile("<Visual><__proto__ /><Text>Kept</Text></Visual>");
    assert!(!names(underscored.tree.as_ref()).iter().any(|n| n == "__proto__"));
    let prop_compiled = compile(r#"<Visual><Text toString="x">Kept</Text></Visual>"#);
    assert!(has(&prop_compiled.diagnostics, |d| d.code == AidenUiDiagnosticCode::UnknownProp
        && d.message.contains("toString")));
    let text = &children(prop_compiled.tree.as_ref().unwrap())[0];
    assert!(!text.p.as_ref().is_some_and(|p| p.contains_key("toString")));
}

/// ts: node and depth caps truncate with a limit diagnostic
#[test]
fn node_and_depth_caps_truncate_with_a_limit_diagnostic() {
    let many = format!("<Visual>{}</Visual>", "<Separator />".repeat(AIDEN_UI_LIMITS.nodes + 500));
    let wide = compile(&many);
    assert!(names(wide.tree.as_ref()).len() <= AIDEN_UI_LIMITS.nodes);
    assert!(has(&wide.diagnostics, |d| d.code == AidenUiDiagnosticCode::Limit));
    let deep = compile(&format!("<Visual>{}<Text>deep</Text>{}</Visual>", "<Stack>".repeat(40), "</Stack>".repeat(40)));
    assert!(has(&deep.diagnostics, |d| d.code == AidenUiDiagnosticCode::Limit));
    assert!(as_visual(&deep).is_some());
}

/// ts: oversized data is dropped instead of stored
#[test]
fn oversized_data_is_dropped_instead_of_stored() {
    let rows: Vec<Value> = (0..4000).map(|index| json!({ "name": format!("row {index}"), "value": index })).collect();
    let big = serde_json::to_string(&json!({ "rows": rows })).unwrap();
    let compiled = compile(&format!(r#"<Visual><Table rows={{$data.rows}} /><Data name="data">{big}</Data></Visual>"#));
    assert_eq!(compiled.data_json, None);
    assert!(has(&compiled.diagnostics, |d| d.code == AidenUiDiagnosticCode::Limit));
}

/// ts: a streaming prefix compiles to a partial tree without throwing
#[test]
fn a_streaming_prefix_compiles_to_a_partial_tree_without_throwing() {
    let source: Vec<u16> = fixture("filter").encode_utf16().collect();
    let mut end = 0;
    while end <= source.len() {
        // JS slices UTF-16 units; a split surrogate pair reads as U+FFFD here.
        let prefix = String::from_utf16_lossy(&source[..end]);
        let compiled = compile_aum(&prefix, CompileAumOptions { draft: true, ..CompileAumOptions::default() });
        if compiled.tree.is_some() {
            assert!(as_visual(&compiled).is_some(), "prefix {end}");
        }
        end += 11;
    }
}

/// ts: the catalog speaks only wire-safe prop names and offers no brain icons
#[test]
fn the_catalog_speaks_only_wire_safe_prop_names_and_offers_no_brain_icons() {
    for component in AIDEN_UI_CATALOG_NAMES {
        let entry = catalog_entry(component).unwrap();
        for (prop, _) in entry.props {
            assert!(is_wire_safe_key(prop), "{component}.{prop}");
        }
    }
    assert!(!AIDEN_UI_ICONS.iter().any(|icon| icon.starts_with("brain")));
}

/// ts: hostile nesting never throws: deep unknown tags, deep catalog tags in text, deep data
#[test]
fn hostile_nesting_never_throws_deep_unknown_tags_deep_catalog_tags_in_text_deep_data() {
    let cases = [
        format!("<Visual>{}hi</Visual>", "<div>".repeat(5000)),
        format!("<Visual><Text>{}x</Text></Visual>", "<Stack>".repeat(5000)),
        format!(
            r#"<Visual><Data name="d">{}{}</Data><Text>{{$d}}</Text></Visual>"#,
            "[".repeat(100_000),
            "]".repeat(100_000)
        ),
        format!("<Visual>{}</Visual>", "<Stack>".repeat(20_000)),
    ];
    for markup in &cases {
        for draft in [false, true] {
            let compiled = compile_aum(markup, CompileAumOptions { draft, ..CompileAumOptions::default() });
            if compiled.tree.is_some() {
                assert!(as_visual(&compiled).is_some(), "{}", &markup[..40]);
            }
        }
    }
    let deep = compile(&cases[0]);
    assert!(has(&deep.diagnostics, |d| d.code == AidenUiDiagnosticCode::Limit));
}

/// ts: reserved data names are refused with a diagnostic
#[test]
fn reserved_data_names_are_refused_with_a_diagnostic() {
    let compiled = compile(r#"<Visual><Data name="__proto__">{"a":1}</Data><Text>x</Text></Visual>"#);
    assert!(has(&compiled.diagnostics, |d| d.code == AidenUiDiagnosticCode::DataInvalid));
    assert_eq!(compiled.data_json, None);
}

/// ts: parser recovery diagnostics are bounded
#[test]
fn parser_recovery_diagnostics_are_bounded() {
    let (_, diagnostics) = parse_aum(&format!("<Visual {}></Visual>", "!".repeat(50_000)));
    assert!(diagnostics.len() <= 200);
}

/// Legal fan-out: 100 iterations × 20 checklists of 1,000 items each (still inside every limit).
fn fan_out_markup() -> String {
    let items: Vec<Value> = (0..1000).map(|_| json!({ "label": "task", "done": false })).collect();
    let repeat: Vec<Value> = (0..100).map(|_| json!(0)).collect();
    format!(
        r#"<Visual><Data name="items">{}</Data><Data name="repeat">{}</Data><Each in={{$repeat}}>{}</Each></Visual>"#,
        serde_json::to_string(&items).unwrap(),
        serde_json::to_string(&repeat).unwrap(),
        "<Checklist items={$items} />".repeat(20)
    )
}

/// ts: a fan-out visual compiles to a capped fallback
#[test]
fn a_fan_out_visual_compiles_to_a_capped_fallback() {
    let compiled = compile(&fan_out_markup());
    assert_eq!(compiled.diagnostics, vec![]);
    assert!(compiled.fallback_text.encode_utf16().count() <= AIDEN_UI_LIMITS.fallback_chars);
    assert!(compiled.fallback_text.ends_with('…'));
    assert!(compiled.fallback_text.starts_with("- [ ] task\n- [ ] task"));
}

/// ts: run() and compose() compile only for workspace artifacts
#[test]
fn run_and_compose_compile_only_for_workspace_artifacts() {
    let markup = r#"<Visual title="PRs"><Each in={$pulls} as="pr"><Button action={run("merge", $pr.number, "squash")}>Merge</Button></Each><Button action={compose("Summarize these")}>Ask</Button></Visual>"#;
    fn buttons(tree: Option<&AidenUiNodeV1>) -> Vec<&AidenUiNodeV1> {
        let Some(tree) = tree else { return Vec::new() };
        let own = if tree.t == "Button" { vec![tree] } else { Vec::new() };
        own.into_iter().chain(tree.c.iter().flatten().flat_map(|child| buttons(Some(child)))).collect()
    }
    let inline = compile(markup);
    assert!(buttons(inline.tree.as_ref()).iter().all(|button| prop(button, "action").is_none()));
    assert!(has(&inline.diagnostics, |d| d.message.contains("works only in workspace artifacts")));

    let artifact_options = CompileAumOptions { artifact_actions: true, ..CompileAumOptions::default() };
    let artifact = compile_aum(markup, artifact_options);
    assert_eq!(artifact.diagnostics, vec![]);
    let artifact_buttons = buttons(artifact.tree.as_ref());
    let (merge, ask) = (artifact_buttons[0], artifact_buttons[1]);
    assert_eq!(
        prop_json(merge, "action"),
        Some(json!({
            "act": "run",
            "name": "merge",
            "a": [
                { "op": "get", "of": { "op": "var", "name": "pr" }, "key": { "op": "lit", "v": "number" } },
                { "op": "lit", "v": "squash" },
            ],
        }))
    );
    assert_eq!(
        prop_json(ask, "action"),
        Some(json!({ "act": "compose", "text": { "op": "lit", "v": "Summarize these" } }))
    );
    assert!(as_visual(&artifact).is_some(), "run and compose trees stay storable and wire-safe");

    let unnamed =
        compile_aum(r#"<Visual title="X"><Button action={run($name)}>Go</Button></Visual>"#, artifact_options);
    assert!(has(&unnamed.diagnostics, |d| d.message.contains("action name first")));
}

/// ts: a text-only reader gets each chart's data as a table, in the chart's own columns and format
#[test]
fn a_text_only_reader_gets_each_chart_s_data_as_a_table_in_the_chart_s_own_columns_and_format() {
    let markup = r#"<Visual title="Revenue"><Data name="months">[{"month":"Jan","revenue":1200,"cost":800},{"month":"Feb","revenue":1500,"cost":900}]</Data><Chart kind="line" data={$months} x="month" series={[{"key":"revenue","label":"Revenue"},"cost"]} format="currency" label="By month" /><Checklist items={[{"label":"Ship","done":true},{"label":"Review"}]} /></Visual>"#;
    let text = compile_aum(markup, CompileAumOptions { fallback: chart_tables(), ..CompileAumOptions::default() })
        .fallback_text;
    assert!(text.contains("By month (line chart, 2 points)"), "{text}");
    assert!(text.contains("| month | Revenue | cost |"), "{text}");
    assert!(text.contains("| Jan | $1,200.00 | $800.00 |"), "{text}");
    assert!(text.contains("| Feb | $1,500.00 | $900.00 |"), "{text}");
    assert!(text.contains("- [x] Ship\n- [ ] Review"), "{text}");
    // Without the option, the chart stays one summary line (memory and desktop text).
    assert!(!compile(markup).fallback_text.contains("| Jan |"));

    let implicit = compile(r#"<Visual><Chart kind="bar" data={[{"region":"EMEA","sales":3,"note":7}]} /></Visual>"#);
    let tree = implicit.tree.as_ref().unwrap();
    let implicit_text = fallback_text_for(tree, &scope(json!({})), chart_tables());
    assert!(implicit_text.contains("| region | sales |\n| --- | --- |\n| EMEA | 3 |"), "{implicit_text}");
}

/// ts: a text-only reader also gets sparkline values, heatmap cells and every numeric column of an unlabelled scatter
#[test]
fn a_text_only_reader_also_gets_sparkline_values_heatmap_cells_and_every_numeric_column_of_an_unlabelled_scatter() {
    let markup = r#"<Visual title="T"><Data name="hm">[{"r":"Mon","c":"9am","n":4},{"r":"Tue","c":"10am","n":7}]</Data><Sparkline values={[3, 5, 1200]} label="Signups" /><Heatmap rows={$hm} x="c" y="r" value="n" label="Load" /><Chart kind="scatter" data={[{"height":170,"weight":65,"age":30},{"height":182,"weight":80,"age":41}]} label="People" /></Visual>"#;
    let text = compile_aum(markup, CompileAumOptions { fallback: chart_tables(), ..CompileAumOptions::default() })
        .fallback_text;
    assert!(text.contains("Signups (sparkline): 3, 5, 1,200"), "{text}");
    // Heatmap cells read as the drawn heatmap names them, by row and column, never by field name.
    assert!(text.contains("Load (heatmap, 2 cells)\nMon · 9am: 4\nTue · 10am: 7"), "{text}");
    assert!(!Regex::new(r"\br\b|\bn\b").unwrap().is_match(&text), "{text}");
    assert!(text.contains("| height | weight | age |\n| --- | --- | --- |\n| 170 | 65 | 30 |"), "{text}");
    // Without the option they stay one summary line each.
    let plain = compile(markup).fallback_text;
    assert!(!Regex::new("1,200|Mon|170").unwrap().is_match(&plain), "{plain}");
}

fn sparkline_line(values: &[i64]) -> String {
    let text = compile_aum(
        &format!(
            r#"<Visual title="T"><Sparkline values={{{}}} label="Load" /></Visual>"#,
            serde_json::to_string(values).unwrap()
        ),
        CompileAumOptions { fallback: chart_tables(), ..CompileAumOptions::default() },
    )
    .fallback_text;
    text.split('\n').find(|entry| entry.starts_with("Load")).unwrap_or_else(|| panic!("{text}")).to_owned()
}

fn listed(line: &str) -> Vec<String> {
    let start = line.find(": ").unwrap() + 2;
    line[start..].split(", ").map(str::to_owned).collect()
}

/// ts: a long sparkline keeps where it started and its latest values, with the count
#[test]
fn a_long_sparkline_keeps_where_it_started_and_its_latest_values_with_the_count() {
    let values: Vec<i64> = (1..=100).collect();
    let line = sparkline_line(&values);
    let listed = listed(&line);
    assert_eq!(listed[0], "1");
    assert_eq!(listed[1], "…");
    // JS `Number("70 (100 values)")` is NaN, so the last entry must be a bare number too.
    let tail: Vec<f64> = listed[2..].iter().map(|entry| entry.parse::<f64>().unwrap_or(f64::NAN)).collect();
    let expected: Vec<f64> = values[values.len() - 30..].iter().map(|v| *v as f64).collect();
    assert_eq!(tail.len(), expected.len(), "{line}");
    assert!(tail.iter().zip(&expected).all(|(a, b)| a == b), "{line}");
    assert!(line.contains("100 values"), "{line}");
}

/// ts: a sparkline's "…" always stands for two or more values left out
#[test]
fn a_sparkline_s_always_stands_for_two_or_more_values_left_out() {
    // Leaving out one value would save nothing, so 31 and 32 values are all listed.
    for count in [31_i64, 32] {
        let values: Vec<i64> = (1..=count).collect();
        let listed: Vec<f64> =
            listed(&sparkline_line(&values)).iter().map(|entry| entry.parse::<f64>().unwrap_or(f64::NAN)).collect();
        let expected: Vec<f64> = values.iter().map(|v| *v as f64).collect();
        assert_eq!(listed.len(), expected.len());
        assert!(listed.iter().zip(&expected).all(|(a, b)| a == b), "{count}: {listed:?}");
    }
    let values: Vec<i64> = (1..=33).collect();
    let line = sparkline_line(&values);
    let listed = listed(&line);
    assert_eq!(listed[1], "…");
    assert_eq!(33 - (listed.len() - 1), 2, "the … stands for the two values not listed");
    assert!(line.contains("33 values"), "{line}");
}

/// ts: chart, sparkline and heatmap labels reach a text reader on one line, without control or direction characters
#[test]
fn chart_sparkline_and_heatmap_labels_reach_a_text_reader_on_one_line_without_control_or_direction_characters() {
    let compiled = compile(
        r#"<Visual title="T"><Chart kind="bar" data={$rows} label={$label} /><Sparkline values={[1, 2]} label={$label} /><Heatmap rows={[{"x":"a","y":"b","value":1}]} label={$label} /></Visual>"#,
    );
    let tree = compiled.tree.as_ref().unwrap();
    let label = "Sales\u{202e}gnp.exe\nnext\u{0007}line\u{2066}";
    let text = fallback_text_for(
        tree,
        &scope(json!({ "rows": [{ "name": "A", "n": 1 }], "label": label })),
        FallbackTextOptions { chart_tables: true, plain_tables: true },
    );
    assert!(!control_characters().is_match(&text), "{text:?}");
    let lines: Vec<&str> = text.split('\n').collect();
    assert!(lines.contains(&"Salesgnp.exe next line (bar chart, 1 points)"), "{text}");
    assert!(lines.contains(&"Salesgnp.exe next line (sparkline): 1, 2"), "{text}");
    assert!(lines.contains(&"Salesgnp.exe next line (heatmap, 1 cells)"), "{text}");
}

/// ts: a plain table row of many columns is clipped so it stays readable
#[test]
fn a_plain_table_row_of_many_columns_is_clipped_so_it_stays_readable() {
    let compiled = compile(r#"<Visual title="T"><Data name="rows">[]</Data><Table rows={$rows} /></Visual>"#);
    let tree = compiled.tree.as_ref().unwrap();
    let row: serde_json::Map<String, Value> =
        (0..30).map(|index| (format!("column{index}"), json!("v".repeat(40)))).collect();
    let text = fallback_text_for(
        tree,
        &scope(json!({ "rows": [row, { "column0": "short" }] })),
        FallbackTextOptions { chart_tables: false, plain_tables: true },
    );
    let mut lines = text.split('\n');
    let (wide, narrow) = (lines.next().unwrap(), lines.next().unwrap());
    assert_eq!(wide.chars().count(), 400);
    assert!(wide.starts_with(&format!("column0: {} · column1:", "v".repeat(40))), "{wide}");
    assert!(wide.ends_with('…'));
    assert!(narrow.starts_with("column0: short · column1: —"), "{narrow}");
}

/// ts: a reader that shows text as-is in a proportional font gets each table row as labelled pairs, not pipes or padded columns
#[test]
fn a_reader_that_shows_text_as_is_in_a_proportional_font_gets_each_table_row_as_labelled_pairs_not_pipes_or_padded_columns()
 {
    let markup = r#"<Visual title="T"><Chart kind="pie" data={[{"name":"Alpha","share":0.4},{"name":"B","share":0.6}]} format="percent" label="Split" /><Table columns={[{"key":"plan","label":"Plan"},{"key":"seats","label":"Seats"},{"key":"note","label":"Note"}]} rows={[{"plan":"Team | annual","seats":12},{"plan":"Solo","seats":1,"note":"Ends\nsoon"}]} /></Visual>"#;
    let text = compile_aum(
        markup,
        CompileAumOptions {
            fallback: FallbackTextOptions { chart_tables: true, plain_tables: true },
            ..CompileAumOptions::default()
        },
    )
    .fallback_text;
    assert!(!text.contains("---"), "{text}");
    // Every row stands on its own, so nothing depends on the reader's font lining columns up.
    assert!(text.contains(&["name: Alpha · share: 40%", "name: B · share: 60%"].join("\n")), "{text}");
    // Column labels name the values, a cell's own pipe is kept as written, and an empty cell says so.
    assert!(
        text.contains(
            &["Plan: Team | annual · Seats: 12 · Note: —", "Plan: Solo · Seats: 1 · Note: Ends soon"].join("\n")
        ),
        "{text}"
    );
    assert!(!text.contains("  "), "no padding runs");
}

/// ts: table cells never carry control or direction characters that could reorder or break a line
#[test]
fn table_cells_never_carry_control_or_direction_characters_that_could_reorder_or_break_a_line() {
    let cell = "safe\u{202E}gnp.exe\u{2066}x\u{0007}y\u{0000}z";
    let compiled = compile(r#"<Visual title="T"><Data name="rows">[]</Data><Table rows={$rows} /></Visual>"#);
    let tree = compiled.tree.as_ref().unwrap();
    for plain_tables in [true, false] {
        let text = fallback_text_for(
            tree,
            &scope(json!({ "rows": [{ "name": cell, "n": 1 }] })),
            FallbackTextOptions { chart_tables: false, plain_tables },
        );
        assert!(!control_characters().is_match(&text), "{text:?}");
        assert!(text.contains("safegnp.exex y z"), "{text:?}");
    }
}

/// ts: table cells drop characters drawn as nothing before they are clipped, keep emoji joiners, and never end inside a character
#[test]
fn table_cells_drop_characters_drawn_as_nothing_before_they_are_clipped_keep_emoji_joiners_and_never_end_inside_a_character()
 {
    // Rust strings cannot hold a lone UTF-16 surrogate, so the TS inputs that carry one
    // (`"a\ud800b"` and the `\ud800` before the emoji) are not representable; the emoji that
    // follows the 1,023 invisible characters is kept so it still straddles the slice boundary.
    let compiled = compile(r#"<Visual title="T"><Data name="rows">[]</Data><Table rows={$rows} /></Visual>"#);
    let tree = compiled.tree.as_ref().unwrap();
    let options = |plain_tables| FallbackTextOptions { chart_tables: false, plain_tables };
    let rows = json!([
        // A zero-width space, word joiner, invisible separator, BOM and interlinear annotation marks vanish; a line separator reads as a space.
        { "name": "pay\u{200b}roll\u{2060}\u{2063}\u{feff}\u{fff9}note\u{fffb}\u{2028}end", "n": 1 },
        // A run of invisible characters does not use up the cell's length.
        { "name": format!("{}visible", "\u{200b}".repeat(4_000)), "n": 2 },
        // A person at a laptop keeps the joiner that draws it as one emoji.
        { "name": "\u{1f469}\u{200d}\u{1f4bb} team", "n": 3 },
    ]);
    let invisible = Regex::new(r"[\x{200b}\x{2060}-\x{2064}\x{feff}\x{fff9}-\x{fffb}\x{2028}\x{2029}]").unwrap();
    for plain_tables in [true, false] {
        let text = fallback_text_for(tree, &scope(json!({ "rows": rows })), options(plain_tables));
        assert!(!invisible.is_match(&text), "{text:?}");
        assert!(text.contains("payrollnote end"), "{text:?}");
        assert!(text.contains("visible"), "{text:?}");
        assert!(text.contains("\u{1f469}\u{200d}\u{1f4bb} team"), "{text:?}");
    }
    // However the text's cap falls among emoji, no half of one is left at the end.
    for lead in ["", "a"] {
        let name = format!("{lead}{}", "\u{1f600}".repeat(2_100));
        let text = fallback_text_for(tree, &scope(json!({ "rows": [{ "name": name, "n": 1 }] })), options(false));
        assert!(text.ends_with('…'), "lead {lead:?}");
        assert!(!text.contains('\u{fffd}'), "lead {lead:?}");
    }
    // An emoji that falls where the text is read in slices is kept whole.
    for plain_tables in [true, false] {
        let name = format!("{}\u{1f600} Revenue", "\u{200b}".repeat(1_023));
        let text =
            fallback_text_for(tree, &scope(json!({ "rows": [{ "name": name, "n": 1 }] })), options(plain_tables));
        assert!(text.contains("\u{1f600} Revenue"), "{text:?}");
        assert!(!text.contains('\u{fffd}'), "{text:?}");
    }
}

/// ts: a cell reads the same however long its invisible runs are and however many columns show it
#[test]
fn a_cell_reads_the_same_however_long_its_invisible_runs_are_and_however_many_columns_show_it() {
    let compiled = compile(
        r#"<Visual title="T"><Data name="rows">[]</Data><Data name="cols">[]</Data><Table rows={$rows} columns={$cols} /></Visual>"#,
    );
    let tree = compiled.tree.as_ref().unwrap();
    let one = json!([{ "key": "name", "label": "name" }]);
    let cell = |name: &str, plain_tables: bool| -> String {
        let text = fallback_text_for(
            tree,
            &scope(json!({ "rows": [{ "name": name }], "cols": one })),
            FallbackTextOptions { chart_tables: false, plain_tables },
        );
        if plain_tables {
            text.strip_prefix("name: ").unwrap_or(&text).to_owned()
        } else {
            let line = text.split('\n').nth(2).unwrap();
            let line = line.strip_prefix("| ").unwrap_or(line);
            line.strip_suffix(" |").unwrap_or(line).to_owned()
        }
    };
    // Ten thousand invisible characters before the words leave just the words.
    assert_eq!(cell(&format!("{}visible text", "\u{200b}".repeat(10_000)), true), "visible text");
    assert_eq!(cell(&format!("{}visible text", "\u{feff}".repeat(10_000)), false), "visible text");
    // A space run broken by invisible characters, however long, is one space.
    assert_eq!(cell(&format!("a{}b", " \u{200b}\t".repeat(3_000)), true), "a b");
    assert_eq!(cell(&format!("a{}b", " \u{200b}\t".repeat(3_000)), false), "a b");
    // Fifty letters, each after a thousand invisible characters: the plain cell keeps 39 and an ellipsis, the Markdown cell all fifty.
    let sparse = format!("x{}", "\u{200b}".repeat(999)).repeat(50);
    assert_eq!(cell(&sparse, true), format!("{}…", "x".repeat(39)));
    assert_eq!(cell(&sparse, false), "x".repeat(50));
    // However an invisible run lines up with the emoji after it, every emoji stays whole.
    for lead in 1_015..=1_030 {
        let emoji = format!("{}{}", "\u{200b}".repeat(lead), "\u{1f600}".repeat(60));
        assert_eq!(cell(&emoji, true), format!("{}…", "\u{1f600}".repeat(39)), "lead {lead}");
        assert_eq!(cell(&emoji, false), "\u{1f600}".repeat(60), "lead {lead}");
    }
    // Many columns showing one long cell each show it clipped the same way.
    let long = format!("{}{}", "\u{200b}".repeat(20_000), "y".repeat(20_000));
    let cols: Vec<Value> = (0..5).map(|index| json!({ "key": "name", "label": format!("c{index}") })).collect();
    let plain = fallback_text_for(
        tree,
        &scope(json!({ "rows": [{ "name": long }], "cols": cols })),
        FallbackTextOptions { chart_tables: false, plain_tables: true },
    );
    let expected: Vec<String> = (0..5).map(|index| format!("c{index}: {}…", "y".repeat(39))).collect();
    assert_eq!(plain, expected.join(" · "));
}

/// ts: the same text is a chart's label as written and a Markdown cell with its pipes escaped
#[test]
fn the_same_text_is_a_chart_s_label_as_written_and_a_markdown_cell_with_its_pipes_escaped() {
    let compiled = compile(
        r#"<Visual title="T"><Data name="rows">[]</Data><Chart kind="bar" data={$rows} x="q" y="n" label={$label} /></Visual>"#,
    );
    let tree = compiled.tree.as_ref().unwrap();
    let text =
        fallback_text_for(tree, &scope(json!({ "rows": [{ "q": "Q|A", "n": 1 }], "label": "Q|A" })), chart_tables());
    let lines: Vec<&str> = text.split('\n').collect();
    assert!(lines.contains(&"Q|A (bar chart, 1 points)"), "{text}");
    assert!(lines.contains(&r"| Q\|A | 1 |"), "{text}");
}
