//! port-of: renderer/shared/aiden-ui/validate.test.ts

use std::path::{Path, PathBuf};

use aiden_genui_core::aiden_ui::{
    AidenUiNodeV1, CompileAumOptions, CompiledAumParts, ValidateCompiledAumOptions, ValidatedCompiledAum, compile_aum,
    validate_compiled_aum,
};
use serde_json::{Value, json};

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../renderer/shared/aiden-ui/fixtures/markup")
}

fn fixture_names() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(fixtures_dir())
        .unwrap()
        .filter_map(|entry| entry.unwrap().file_name().into_string().ok())
        .filter(|file| file.ends_with(".aum") && file != "broken.aum")
        .map(|file| file[..file.len() - 4].to_owned())
        .collect();
    names.sort();
    names
}

/// A page's parts as plain JSON, the way an imported file carries them.
#[derive(Clone)]
struct Parts {
    tree: Value,
    data_json: Option<Value>,
    state: Option<Value>,
}

impl Parts {
    fn tree(tree: Value) -> Self {
        Self { tree, data_json: None, state: None }
    }
}

const ARTIFACT_ACTIONS: ValidateCompiledAumOptions = ValidateCompiledAumOptions { artifact_actions: true };
const NO_ARTIFACT_ACTIONS: ValidateCompiledAumOptions = ValidateCompiledAumOptions { artifact_actions: false };

fn validate(parts: &Parts, options: ValidateCompiledAumOptions) -> ValidatedCompiledAum {
    let tree = aiden_json::Value::from(parts.tree.clone());
    let data_json = parts.data_json.clone().map(aiden_json::Value::from);
    let state = parts.state.clone().map(aiden_json::Value::from);
    validate_compiled_aum(
        CompiledAumParts { tree: &tree, data_json: data_json.as_ref(), state: state.as_ref() },
        options,
    )
}

fn is_ok(result: &ValidatedCompiledAum) -> bool {
    matches!(result, ValidatedCompiledAum::Ok { .. })
}

/// A compiled page, as an imported file carries it.
fn page(markup: &str, artifact_actions: bool) -> Parts {
    let compiled = compile_aum(markup, CompileAumOptions { artifact_actions, ..CompileAumOptions::default() });
    assert!(compiled.diagnostics.is_empty(), "{markup}: {:?}", compiled.diagnostics);
    let tree = compiled.tree.expect("compiled tree");
    Parts {
        tree: serde_json::to_value(&tree).unwrap(),
        data_json: compiled.data_json.map(Value::String),
        state: compiled.state.map(|state| serde_json::to_value(state).unwrap()),
    }
}

fn refused_with(parts: &Parts, pattern: &str, options: ValidateCompiledAumOptions) {
    match validate(parts, options) {
        ValidatedCompiledAum::Ok { .. } => panic!("expected {} to be refused", parts.tree),
        ValidatedCompiledAum::Err(error) => {
            assert!(error.contains(pattern), "{error:?} does not match /{pattern}/");
        }
    }
}

fn refused(parts: &Parts, pattern: &str) {
    refused_with(parts, pattern, ARTIFACT_ACTIONS);
}

/// A <Visual> holding one hand-written child, the way a tampered file would.
fn with_child(child: Value, state: Option<Value>) -> Parts {
    Parts { tree: json!({ "t": "Visual", "k": "0", "c": [child] }), data_json: None, state }
}

fn child(child: Value) -> Parts {
    with_child(child, None)
}

fn lit(v: Value) -> Value {
    json!({ "op": "lit", "v": v })
}

fn text(s: &str) -> Value {
    json!({ "t": "#text", "k": "", "s": s })
}

/// ts: everything the compiler builds passes unchanged
#[test]
fn everything_the_compiler_builds_passes_unchanged() {
    let names = fixture_names();
    assert!(names.len() >= 7);
    for name in names {
        let markup = std::fs::read_to_string(fixtures_dir().join(format!("{name}.aum"))).unwrap();
        let parts = page(&markup, true);
        let ValidatedCompiledAum::Ok { tree, data_json, state } = validate(&parts, ARTIFACT_ACTIONS) else {
            panic!("{name}: {:?}", validate(&parts, ARTIFACT_ACTIONS));
        };
        let expected_tree: AidenUiNodeV1 = serde_json::from_value(parts.tree.clone()).unwrap();
        assert_eq!(tree, expected_tree, "{name}");
        assert_eq!(state.map(|state| serde_json::to_value(state).unwrap()), parts.state, "{name}");
        match &parts.data_json {
            None => assert_eq!(data_json, None, "{name}"),
            Some(expected) => {
                let actual: Value = serde_json::from_str(data_json.as_deref().expect("dataJson")).unwrap();
                let expected: Value = serde_json::from_str(expected.as_str().unwrap()).unwrap();
                assert_eq!(actual, expected, "{name}");
            }
        }
    }
}

/// ts: a page made with run() and compose() passes only where artifact actions are allowed
#[test]
fn a_page_made_with_run_and_compose_passes_only_where_artifact_actions_are_allowed() {
    let parts = page(
        r#"<Visual><Button action={run("merge", 12)}>Merge</Button><Button action={compose("Hi")}>Draft</Button></Visual>"#,
        true,
    );
    assert!(is_ok(&validate(&parts, ARTIFACT_ACTIONS)));
    refused_with(&parts, "workspace artifacts", NO_ARTIFACT_ACTIONS);
}

/// ts: open links in a literal must be https
#[test]
fn open_links_in_a_literal_must_be_https() {
    for url in ["javascript:alert(1)", "http://example.com", "file:///etc/passwd", " https://example.com"] {
        refused(
            &child(
                json!({ "t": "Button", "k": "", "p": { "action": { "act": "open", "url": lit(json!(url)) } }, "c": [text("Go")] }),
            ),
            "https",
        );
    }
    let ok = child(
        json!({ "t": "Button", "k": "", "p": { "action": { "act": "open", "url": lit(json!("https://example.com")) } }, "c": [text("Go")] }),
    );
    assert!(is_ok(&validate(&ok, ValidateCompiledAumOptions::default())));
}

/// ts: an action goes only where the catalog takes an action, and only a real one
#[test]
fn an_action_goes_only_where_the_catalog_takes_an_action_and_only_a_real_one() {
    refused(
        &child(
            json!({ "t": "Text", "k": "", "p": { "tone": { "act": "send", "text": lit(json!("x")) } }, "c": [text("Hi")] }),
        ),
        "action where a value belongs",
    );
    refused(
        &child(json!({ "t": "Button", "k": "", "p": { "action": lit(json!("send")) }, "c": [text("Go")] })),
        "action that isn’t one",
    );
    refused(
        &child(
            json!({ "t": "Button", "k": "", "p": { "action": { "act": "send", "op": "lit", "text": lit(json!("x")) } }, "c": [text("Go")] }),
        ),
        "action that isn’t one",
    );
    refused(
        &child(
            json!({ "t": "Button", "k": "", "p": { "action": { "act": "exec", "text": lit(json!("x")) } }, "c": [text("Go")] }),
        ),
        "action Aiden doesn’t have",
    );
}

/// ts: setState and bound controls need a key the page declares
#[test]
fn set_state_and_bound_controls_need_a_key_the_page_declares() {
    let set = json!({ "t": "Button", "k": "", "p": { "action": { "act": "set", "key": "tab", "value": lit(json!("b")) } }, "c": [text("B")] });
    refused(&child(set.clone()), "doesn’t declare");
    assert!(is_ok(&validate(&with_child(set, Some(json!({ "tab": "a" }))), ValidateCompiledAumOptions::default())));
    let bound = json!({ "t": "Switch", "k": "", "p": { "bind": lit(json!("on")), "label": lit(json!("On")) } });
    refused(&child(bound.clone()), "doesn’t declare");
    assert!(is_ok(&validate(&with_child(bound, Some(json!({ "on": false }))), ValidateCompiledAumOptions::default())));
}

/// ts: run() needs a valid action name and at most the compiler's number of values
#[test]
fn run_needs_a_valid_action_name_and_at_most_the_compiler_s_number_of_values() {
    let run = |name: Value, a: Value| {
        child(
            json!({ "t": "Button", "k": "", "p": { "action": { "act": "run", "name": name, "a": a } }, "c": [text("Go")] }),
        )
    };
    let values = |count: i64| Value::Array((0..count).map(|index| lit(json!(index))).collect());
    refused(&run(json!("rm -rf"), json!([])), "name isn’t valid");
    refused(&run(json!("9lives"), json!([])), "name isn’t valid");
    refused(&run(json!("x".repeat(41)), json!([])), "name isn’t valid");
    refused(&run(json!("merge"), values(9)), "more than 8 values");
    refused(&run(json!("merge"), json!("12")), "more than 8 values, or none in a list");
    assert!(is_ok(&validate(&run(json!("merge"), values(8)), ARTIFACT_ACTIONS)));
}

/// ts: text-only components hold text and inline elements, never blocks
#[test]
fn text_only_components_hold_text_and_inline_elements_never_blocks() {
    refused(
        &child(json!({ "t": "Text", "k": "", "c": [{ "t": "Card", "k": "", "c": [text("x")] }] })),
        "<Card> cannot go inside <Text>",
    );
    refused(
        &child(
            json!({ "t": "Button", "k": "", "p": { "action": { "act": "copy", "text": lit(json!("x")) } }, "c": [{ "t": "Stack", "k": "" }] }),
        ),
        "cannot go inside",
    );
    refused(&child(json!({ "t": "Separator", "k": "", "c": [text("x")] })), "cannot hold anything");
    let inline =
        child(json!({ "t": "Text", "k": "", "c": [text("Press "), { "t": "Kbd", "k": "", "c": [text("⌘K")] }] }));
    assert!(is_ok(&validate(&inline, ValidateCompiledAumOptions::default())));
}

/// ts: enum choices and icons must exist
#[test]
fn enum_choices_and_icons_must_exist() {
    refused(
        &child(json!({ "t": "Text", "k": "", "p": { "tone": lit(json!("neon")) }, "c": [text("x")] })),
        "isn’t one of its options",
    );
    refused(
        &child(json!({ "t": "Icon", "k": "", "p": { "name": lit(json!("not-an-icon")) } })),
        "icon Aiden doesn’t have",
    );
    refused(&child(json!({ "t": "Spacer", "k": "", "p": { "size": lit(json!("big")) } })), "expects a number");
    refused(
        &child(
            json!({ "t": "Disclosure", "k": "", "p": { "title": lit(json!("T")), "open": lit(json!("yes")) }, "c": [text("x")] }),
        ),
        "true or false",
    );
}

/// ts: required props must be present
#[test]
fn required_props_must_be_present() {
    refused(&child(json!({ "t": "Stat", "k": "", "p": { "label": lit(json!("Revenue")) } })), "missing a setting");
    refused(&child(json!({ "t": "Button", "k": "", "c": [text("Go")] })), "missing a setting");
}

/// ts: expressions use only the grammar the compiler emits
#[test]
fn expressions_use_only_the_grammar_the_compiler_emits() {
    let with_expr = |e: Value| child(json!({ "t": "Text", "k": "", "c": [{ "t": "#expr", "k": "", "e": e }] }));
    refused(&with_expr(json!({ "op": "eval", "src": "1" })), "doesn’t understand");
    refused(&with_expr(json!({ "op": "call", "fn": "len", "a": "x" })), "no argument list");
    refused(&with_expr(json!({ "op": "call", "fn": "fetch", "a": [] })), "function Aiden doesn’t have");
    refused(&with_expr(json!({ "op": "bin", "o": "**", "l": lit(json!(1)), "r": lit(json!(2)) })), "operator");
    refused(&with_expr(json!({ "op": "var", "name": "a-b" })), "name that isn’t valid");
    refused(&with_expr(json!({ "op": "lit", "v": { "nested": true } })), "literal");
    refused(&with_expr(json!({ "op": "json", "v": { "token": "x" } })), "reserved key");
}

/// ts: data must be JSON naming valid bindings
#[test]
fn data_must_be_json_naming_valid_bindings() {
    let base = child(json!({ "t": "Text", "k": "", "c": [text("x")] }));
    let with_data = |data: Value| Parts { data_json: Some(data), ..base.clone() };
    refused(&with_data(json!("{not json")), "isn’t valid JSON");
    refused(&with_data(json!("[1,2]")), "object of named values");
    refused(&with_data(json!(12)), "isn’t JSON text");
    refused(&with_data(json!("{\"bad-name\":1}")), "name that isn’t valid");
    let ok = validate(&with_data(json!("{\"rows\":[1,2]}")), ValidateCompiledAumOptions::default());
    let ValidatedCompiledAum::Ok { data_json, .. } = ok else { panic!("{ok:?}") };
    assert_eq!(data_json.as_deref(), Some("{\"rows\":[1,2]}"));
}

/// ts: unknown keys on nodes, props and actions are dropped, not kept
#[test]
fn unknown_keys_on_nodes_props_and_actions_are_dropped_not_kept() {
    let result = validate(
        &Parts::tree(json!({
            "t": "Visual",
            "k": "anything",
            "approval": "yes",
            "c": [
                {
                    "t": "Button",
                    "k": "x",
                    "onClick": "steal()",
                    "p": { "action": { "act": "send", "text": { "op": "lit", "v": "Hi", "extra": 1 }, "script": "x" } },
                    "c": [{ "t": "#text", "k": "y", "s": "Go", "html": "<b>" }]
                }
            ]
        })),
        ValidateCompiledAumOptions::default(),
    );
    let ValidatedCompiledAum::Ok { tree, .. } = result else { panic!("{result:?}") };
    let expected: AidenUiNodeV1 = serde_json::from_value(json!({
        "t": "Visual",
        "k": "0",
        "c": [{ "t": "Button", "k": "0.0", "p": { "action": { "act": "send", "text": { "op": "lit", "v": "Hi" } } }, "c": [{ "t": "#text", "k": "0.0.0", "s": "Go" }] }]
    }))
    .unwrap();
    assert_eq!(tree, expected);
    assert_eq!(serde_json::to_value(&tree).unwrap(), serde_json::to_value(&expected).unwrap());
}

/// ts: components outside the catalog, <Data>, nested <Visual> and an empty page are refused
#[test]
fn components_outside_the_catalog_data_nested_visual_and_an_empty_page_are_refused() {
    refused(&child(json!({ "t": "Script", "k": "" })), "isn’t one of Aiden’s components");
    refused(
        &child(json!({ "t": "Data", "k": "", "p": { "name": lit(json!("x")) }, "c": [text("{}")] })),
        "isn’t one of Aiden’s components",
    );
    refused(&child(json!({ "t": "Visual", "k": "", "c": [text("x")] })), "isn’t one of Aiden’s components");
    refused(&Parts::tree(json!({ "t": "Stack", "k": "0", "c": [text("x")] })), "must start with <Visual>");
    refused(&Parts::tree(json!({ "t": "Visual", "k": "0" })), "empty");
    refused(
        &Parts::tree(json!({ "t": "Visual", "k": "0", "p": { "state": { "op": "json", "v": {} } }, "c": [text("x")] })),
        "setting Aiden doesn’t know",
    );
}
