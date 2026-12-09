//! port-of: renderer/shared/aiden-ui/evaluate.test.ts

use std::path::Path;

use aiden_genui_core::aiden_ui::evaluate::MAX_CONCAT_CHARS;
use aiden_genui_core::aiden_ui::{AidenUiExprV1, AidenUiScope, evaluate, truthy};
use indexmap::IndexMap;
use serde_json::{Value, json};

struct Fixture {
    locale: String,
    vars: IndexMap<String, Value>,
    cases: Vec<Value>,
}

fn fixture() -> Fixture {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../renderer/shared/aiden-ui/fixtures/expressions.json");
    let raw: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    Fixture {
        locale: raw["locale"].as_str().unwrap().to_owned(),
        vars: serde_json::from_value(raw["vars"].clone()).unwrap(),
        cases: raw["cases"].as_array().unwrap().clone(),
    }
}

fn scope(vars: IndexMap<String, Value>) -> AidenUiScope {
    AidenUiScope { vars, locale: None, max_steps: None }
}

/// `assert.deepEqual` over JSON values: JavaScript has one number type, so `6930` and
/// `6930.0` are the same value.
fn js_deep_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(l, r)| js_deep_equal(l, r)),
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| js_deep_equal(v, w)))
        }
        _ => a == b,
    }
}

fn var(name: &str) -> AidenUiExprV1 {
    AidenUiExprV1::Var { name: name.to_owned() }
}

fn lit(v: Value) -> AidenUiExprV1 {
    AidenUiExprV1::Lit { v }
}

fn plus(l: AidenUiExprV1, r: AidenUiExprV1) -> AidenUiExprV1 {
    AidenUiExprV1::Bin { o: "+".to_owned(), l: Box::new(l), r: Box::new(r) }
}

/// ts: the shared expression vectors evaluate identically
#[test]
fn the_shared_expression_vectors_evaluate_identically() {
    let fixture = fixture();
    assert!(fixture.cases.len() >= 30);
    let scope = AidenUiScope { vars: fixture.vars.clone(), locale: Some(fixture.locale.clone()), max_steps: None };
    for vector in &fixture.cases {
        let name = vector["name"].as_str().unwrap();
        // The typed AST cannot hold an op outside the grammar (TS `default: return undefined`),
        // so such an expression never reaches the evaluator: it evaluates to nothing.
        let value = match serde_json::from_value::<AidenUiExprV1>(vector["expr"].clone()) {
            Ok(expr) => evaluate(&expr, &scope),
            Err(error) => {
                let op = vector["expr"]["op"].as_str().unwrap_or_default();
                assert!(
                    !["lit", "var", "get", "bin", "not", "if", "call", "json"].contains(&op),
                    "{name}: a grammar expression failed to load: {error}"
                );
                None
            }
        };
        if vector.get("expectUndefined").and_then(Value::as_bool) == Some(true) {
            assert_eq!(value, None, "{name}");
        } else {
            let expected = vector.get("expect").unwrap();
            let actual = value.unwrap_or_else(|| panic!("{name}: evaluated to undefined, expected {expected}"));
            assert!(js_deep_equal(&actual, expected), "{name}: {actual} != {expected}");
        }
    }
}

/// ts: evaluating never pollutes prototypes or mutates bound data
#[test]
fn evaluating_never_pollutes_prototypes_or_mutates_bound_data() {
    // Rust values have no shared prototype to pollute; what remains observable is that the
    // bound data is left exactly as it was.
    let vars = fixture().vars;
    let before = serde_json::to_string(&vars).unwrap();
    let scope = scope(vars);
    evaluate(
        &AidenUiExprV1::Call { func: "sort".to_owned(), a: vec![var("list"), lit(json!("x")), lit(json!("desc"))] },
        &scope,
    );
    assert_eq!(serde_json::to_string(&scope.vars).unwrap(), before);
}

/// ts: a step budget stops runaway evaluation and returns nothing
#[test]
fn a_step_budget_stops_runaway_evaluation_and_returns_nothing() {
    let mut expr = lit(json!(1));
    for _ in 0..400 {
        expr = plus(expr, lit(json!(1)));
    }
    let budgeted = AidenUiScope { vars: IndexMap::new(), locale: None, max_steps: Some(100) };
    assert_eq!(evaluate(&expr, &budgeted), None);
    let value = evaluate(&expr, &scope(IndexMap::new())).unwrap();
    assert!(js_deep_equal(&value, &json!(401)), "{value}");
}

/// ts: filter and sort cap their input at 10,000 items
#[test]
fn filter_and_sort_cap_their_input_at_10_000_items() {
    let rows: Vec<Value> = (0..12_000).map(|index| json!({ "tag": "a", "index": index })).collect();
    let mut vars = IndexMap::new();
    vars.insert("rows".to_owned(), Value::Array(rows));
    let scope = AidenUiScope { vars, locale: None, max_steps: Some(1_000_000) };
    let filtered = evaluate(
        &AidenUiExprV1::Call { func: "filter".to_owned(), a: vec![var("rows"), lit(json!("tag")), lit(json!("a"))] },
        &scope,
    );
    assert_eq!(filtered.as_ref().and_then(Value::as_array).map(Vec::len), Some(10_000));
}

/// ts: string concatenation is capped so repeated joins cannot balloon memory
#[test]
fn string_concatenation_is_capped_so_repeated_joins_cannot_balloon_memory() {
    let mut expr = var("s");
    for _ in 0..40 {
        expr = plus(expr, var("s"));
    }
    let mut vars = IndexMap::new();
    vars.insert("s".to_owned(), Value::String("x".repeat(60_000)));
    let value = evaluate(&expr, &scope(vars));
    assert_eq!(value.as_ref().and_then(Value::as_str).map(|s| s.encode_utf16().count()), Some(MAX_CONCAT_CHARS));
}

/// ts: truthiness follows the documented rules
#[test]
fn truthiness_follows_the_documented_rules() {
    // `Number.NaN` has no JSON value, so the evaluator can never produce one; the other
    // falsy values all carry over.
    assert!(!truthy(None));
    for value in [Value::Null, json!(false), json!(0), json!(0.0), json!("")] {
        assert!(!truthy(Some(&value)), "{value}");
    }
    for value in [json!(true), json!(1), json!("a"), json!([]), json!({})] {
        assert!(truthy(Some(&value)), "{value}");
    }
}
