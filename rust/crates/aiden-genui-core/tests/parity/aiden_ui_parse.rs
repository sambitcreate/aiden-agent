//! port-of: renderer/shared/aiden-ui/parse.test.ts

use aiden_genui_core::aiden_ui::{
    AidenUiDiagnosticCode, AumAttr, AumAttrValue, AumElement, AumNode, expression::ParsedExpression, parse_aum,
    parse_expression,
};
use serde_json::{Value, json};

const SPEC_EXAMPLE: &str = r#"<Visual title="Q3 revenue by region" state={{metric: "revenue"}}>
  <Row gap={3}>
    <Stat label="Total" value={$data.totals[$metric]} format="currency" trend={+0.12} />
    <Stat label="Regions" value={4} />
  </Row>
  <Segmented bind="metric" options={[{value:"revenue",label:"Revenue"},{value:"margin",label:"Margin"}]} />
  <Chart kind="bar" data={$data.byRegion} x="region" y={$metric} />
  <Button variant="accent" action={sendPrompt("Break down EMEA " + $metric + " by month")}>Drill into EMEA</Button>
  <Data name="data">{ "totals": {"revenue": 6930, "margin": 0.31}, "byRegion": [] }</Data>
</Visual>"#;

fn elements(nodes: &[AumNode]) -> Vec<&AumElement> {
    nodes
        .iter()
        .filter_map(|node| match node {
            AumNode::Element(el) => Some(el),
            _ => None,
        })
        .collect()
}

fn names(nodes: &[AumNode]) -> Vec<String> {
    elements(nodes)
        .into_iter()
        .flat_map(|node| std::iter::once(node.name.clone()).chain(names(&node.children)))
        .collect()
}

fn attr_names(element: &AumElement) -> Vec<&str> {
    element.attrs.iter().map(|attr| attr.name.as_str()).collect()
}

fn expr(source: &str) -> Value {
    match parse_expression(source) {
        ParsedExpression::Expr(expr) => serde_json::to_value(expr).unwrap(),
        other => panic!("{source}: expected an expression, got {other:?}"),
    }
}

fn action(source: &str) -> Value {
    match parse_expression(source) {
        ParsedExpression::Action(action) => serde_json::to_value(action).unwrap(),
        other => panic!("{source}: expected an action, got {other:?}"),
    }
}

/// ts: the spec example parses into one Visual with its components in order
#[test]
fn the_spec_example_parses_into_one_visual_with_its_components_in_order() {
    let (nodes, diagnostics) = parse_aum(SPEC_EXAMPLE);
    assert_eq!(diagnostics, vec![]);
    assert_eq!(names(&nodes), ["Visual", "Row", "Stat", "Stat", "Segmented", "Chart", "Button", "Data"]);
    let visual = elements(&nodes)[0];
    assert_eq!(attr_names(visual), ["title", "state"]);
    let data = elements(&visual.children).into_iter().find(|node| node.name == "Data").unwrap();
    assert_eq!(
        data.children,
        vec![AumNode::Text(r#"{ "totals": {"revenue": 6930, "margin": 0.31}, "byRegion": [] }"#.to_owned())]
    );
    let button = elements(&visual.children).into_iter().find(|node| node.name == "Button").unwrap();
    assert_eq!(button.children, vec![AumNode::Text("Drill into EMEA".to_owned())]);
}

/// ts: every streaming prefix parses without throwing and only ever grows
#[test]
fn every_streaming_prefix_parses_without_throwing_and_only_ever_grows() {
    let mut previous: Vec<String> = Vec::new();
    let mut end = 0;
    while end <= SPEC_EXAMPLE.len() {
        let prefix = &SPEC_EXAMPLE[..end];
        let (nodes, _) = parse_aum(prefix);
        let current = names(&nodes);
        assert_eq!(current[..previous.len().min(current.len())], previous[..], "prefix {end}");
        previous = current;
        end += 7;
    }
}

/// ts: a cut inside an attribute expression drops only that attribute
#[test]
fn a_cut_inside_an_attribute_expression_drops_only_that_attribute() {
    let (nodes, diagnostics) = parse_aum(r#"<Visual title="T"><Stat label="Total" value={$data.totals["#);
    let stat = elements(&elements(&nodes)[0].children)[0];
    assert_eq!(stat.name, "Stat");
    assert_eq!(attr_names(stat), ["label"]);
    assert!(diagnostics.iter().any(|diagnostic| diagnostic.code == AidenUiDiagnosticCode::Recovered));
}

/// ts: open elements are auto-closed at the end and stray closers are reported
#[test]
fn open_elements_are_auto_closed_at_the_end_and_stray_closers_are_reported() {
    let (cut, _) = parse_aum("<Visual><Row><Text>Hello");
    assert_eq!(names(&cut), ["Visual", "Row", "Text"]);
    assert!(!elements(&cut)[0].closed);
    let (stray, stray_diagnostics) = parse_aum("<Visual><Text>Hi</Text></Row></Visual>");
    assert_eq!(names(&stray), ["Visual", "Text"]);
    assert!(stray_diagnostics.iter().any(|diagnostic| {
        diagnostic.code == AidenUiDiagnosticCode::Recovered && diagnostic.at.as_deref() == Some("Row")
    }));
}

/// ts: a mismatched closer closes back to its matching element
#[test]
fn a_mismatched_closer_closes_back_to_its_matching_element() {
    let (nodes, _) = parse_aum("<Visual><Row><Text>a</Row><Text>b</Text></Visual>");
    let visual = elements(&nodes)[0];
    let child_names: Vec<&str> = elements(&visual.children).iter().map(|node| node.name.as_str()).collect();
    assert_eq!(child_names, ["Row", "Text"]);
}

/// ts: comments are skipped, a lone '<' stays text, and braces in strings do not end an expression
#[test]
fn comments_are_skipped_a_lone_stays_text_and_braces_in_strings_do_not_end_an_expression() {
    let (nodes, _) = parse_aum(r#"<Visual><!-- note --><Text>a < b</Text><Text>{"}" + $x}</Text></Visual>"#);
    let children = elements(&elements(&nodes)[0].children);
    assert_eq!(children[0].children, vec![AumNode::Text("a < b".to_owned())]);
    assert_eq!(children[1].children, vec![AumNode::Expr(r#""}" + $x"#.to_owned())]);
}

/// ts: attribute forms: quoted, single-quoted, expression, and bare
#[test]
fn attribute_forms_quoted_single_quoted_expression_and_bare() {
    let (nodes, _) = parse_aum(r#"<Chart kind='bar' height={200} stacked x="region" />"#);
    let chart = elements(&nodes)[0];
    assert_eq!(
        chart.attrs,
        vec![
            AumAttr { name: "kind".to_owned(), value: AumAttrValue::String("bar".to_owned()) },
            AumAttr { name: "height".to_owned(), value: AumAttrValue::Expr("200".to_owned()) },
            AumAttr { name: "stacked".to_owned(), value: AumAttrValue::Bare },
            AumAttr { name: "x".to_owned(), value: AumAttrValue::String("region".to_owned()) },
        ]
    );
    assert!(chart.closed);
}

/// ts: expressions compile to a data AST
#[test]
fn expressions_compile_to_a_data_ast() {
    assert_eq!(
        expr("$data.totals[$metric]"),
        json!({
            "op": "get",
            "of": { "op": "get", "of": { "op": "var", "name": "data" }, "key": { "op": "lit", "v": "totals" } },
            "key": { "op": "var", "name": "metric" },
        })
    );
    assert_eq!(
        expr(r#""A" + $x"#),
        json!({ "op": "bin", "o": "+", "l": { "op": "lit", "v": "A" }, "r": { "op": "var", "name": "x" } })
    );
    assert_eq!(
        expr(r#"$m == "revenue" ? 1 : 2"#),
        json!({
            "op": "if",
            "test": { "op": "bin", "o": "==", "l": { "op": "var", "name": "m" }, "r": { "op": "lit", "v": "revenue" } },
            "then": { "op": "lit", "v": 1 },
            "else": { "op": "lit", "v": 2 },
        })
    );
    assert_eq!(
        expr(r#"fmt($v, "currency")"#),
        json!({ "op": "call", "fn": "fmt", "a": [{ "op": "var", "name": "v" }, { "op": "lit", "v": "currency" }] })
    );
    assert_eq!(expr(r#"{value:"a",label:"A"}"#), json!({ "op": "json", "v": { "value": "a", "label": "A" } }));
    assert_eq!(expr("[1, -2, +0.5]"), json!({ "op": "json", "v": [1, -2, 0.5] }));
    assert_eq!(
        expr("!$a && ($b || $c)"),
        json!({
            "op": "bin",
            "o": "&&",
            "l": { "op": "not", "e": { "op": "var", "name": "a" } },
            "r": { "op": "bin", "o": "||", "l": { "op": "var", "name": "b" }, "r": { "op": "var", "name": "c" } },
        })
    );
    assert_eq!(
        expr("$rows[0].name"),
        json!({
            "op": "get",
            "of": { "op": "get", "of": { "op": "var", "name": "rows" }, "key": { "op": "lit", "v": 0 } },
            "key": { "op": "lit", "v": "name" },
        })
    );
}

/// ts: actions are recognised at the top level only
#[test]
fn actions_are_recognised_at_the_top_level_only() {
    assert_eq!(
        action(r#"sendPrompt("Break down " + $m)"#),
        json!({
            "act": "send",
            "text": { "op": "bin", "o": "+", "l": { "op": "lit", "v": "Break down " }, "r": { "op": "var", "name": "m" } },
        })
    );
    assert_eq!(
        action(r#"setState("tab", "b")"#),
        json!({ "act": "set", "key": "tab", "value": { "op": "lit", "v": "b" } })
    );
    assert_eq!(
        action(r#"openUrl("https://example.com")"#),
        json!({ "act": "open", "url": { "op": "lit", "v": "https://example.com" } })
    );
    assert_eq!(action("copy($total)"), json!({ "act": "copy", "text": { "op": "var", "name": "total" } }));
    assert!(matches!(parse_expression("setState($k, 1)"), ParsedExpression::Error(_)));
    assert!(matches!(parse_expression(r#"fmt(sendPrompt("x"))"#), ParsedExpression::Error(_)));
}

/// ts: unsupported syntax is an error, never a throw
#[test]
fn unsupported_syntax_is_an_error_never_a_throw() {
    for source in ["eval(1)", "$a - 1", "$a = 1", "{value: $x}", "items.map(x => x)", "(", "$a ? 1", "`tpl`", ""] {
        let parsed = parse_expression(source);
        // An error carries no expression: the Rust result is one or the other.
        assert!(matches!(parsed, ParsedExpression::Error(_)), "{source}: {parsed:?}");
    }
    // Prototype-ish names parse; the evaluator refuses to read them.
    assert!(matches!(parse_expression("$a.constructor"), ParsedExpression::Expr(_)));
}
