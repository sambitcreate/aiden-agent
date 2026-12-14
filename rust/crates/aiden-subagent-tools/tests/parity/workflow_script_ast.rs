//! port-of: main/services/subagents/workflow-script-ast.test.ts

use aiden_json::Value;
use aiden_subagent_tools::workflow::script_ast::{
    ERR_ARGS_INVALID, ERR_SCRIPT_AST_REJECTED, ERR_SCRIPT_SYNTAX_ERROR, ERR_SCRIPT_TOO_LARGE, MAX_WORKFLOW_ARGS_BYTES,
    MAX_WORKFLOW_ARGS_DEPTH, MAX_WORKFLOW_ARGS_FIELDS, MAX_WORKFLOW_ARGS_ITEMS, MAX_WORKFLOW_SCRIPT_BYTES,
    validate_and_freeze_workflow_args, validate_workflow_script_ast,
};
use serde_json::json;

fn aj(v: serde_json::Value) -> Value {
    aiden_json::parse(&v.to_string()).expect("valid json")
}

/// ts: validateWorkflowScriptAst accepts clean top-level async workflow script and tracks runs calls
#[test]
fn validate_workflow_script_ast_accepts_clean_async_script_and_tracks_runs() {
    let summary = validate_workflow_script_ast(
        r#"
        const res = await runs.run("a", { role: "scout", task: "Inspect " + args.topic });
        const all = await runs.all([{ key: "b", role: "reviewer", task: "Review" }]);
        const host = await runs.host("check", { command: "npm test" });
        return { res, all, host };
        "#,
    )
    .expect("valid script");
    assert!(summary.uses_child_call);
    assert!(summary.uses_host_call);
    assert!(summary.byte_length > 0);
}

/// ts: validateWorkflowScriptAst detects indirect, computed, destructured, and aliased runs.host access (#253-4)
#[test]
fn validate_workflow_script_ast_detects_indirect_computed_destructured_and_aliased_host() {
    let indirect_cases = [
        ("computed string concat", r#"const h = "ho" + "st"; return await runs[h]("k", { command: "id" });"#),
        ("computed identifier", r#"const k = "host"; return await runs[k]("k", { command: "id" });"#),
        ("destructured host", r#"const { host } = runs; return await host("k", { command: "id" });"#),
        ("rest destructuring of runs", r#"const { ...allRuns } = runs; return allRuns;"#),
        ("aliased runs variable", r#"const r = runs; return await r.host("k", { command: "id" });"#),
        ("aliased runs assignment", r#"let r; r = runs; return await r["host"]("k", { command: "id" });"#),
    ];
    for (label, src) in indirect_cases {
        let summary = validate_workflow_script_ast(src).unwrap_or_else(|e| panic!("{label}: {e}"));
        assert!(summary.uses_host_call, "Expected uses_host_call=true for {label}");
    }

    let safe = validate_workflow_script_ast(
        r#"const { run } = runs; return await run("a", { role: "scout", task: "Inspect" });"#,
    )
    .expect("safe");
    assert!(safe.uses_child_call);
    assert!(!safe.uses_host_call);
}

/// ts: validateWorkflowScriptAst rejects script over 64 KiB, empty script, and wrapper breakout
#[test]
fn validate_workflow_script_ast_rejects_oversized_empty_and_wrapper_breakout() {
    let e_empty = validate_workflow_script_ast("   \n  ").unwrap_err();
    assert_eq!(e_empty.code, ERR_SCRIPT_AST_REJECTED);

    let huge = format!("return \"{}\";", "a".repeat(MAX_WORKFLOW_SCRIPT_BYTES));
    let e_huge = validate_workflow_script_ast(&huge).unwrap_err();
    assert_eq!(e_huge.code, ERR_SCRIPT_TOO_LARGE);

    let e_breakout = validate_workflow_script_ast("})(); process.exit(1); (async () => {").unwrap_err();
    assert!(e_breakout.code == ERR_SCRIPT_AST_REJECTED || e_breakout.code == ERR_SCRIPT_SYNTAX_ERROR);
}

/// ts: validateWorkflowScriptAst rejects all banned syntax, identifiers, dynamic codegen, and nested async/generators
#[test]
fn validate_workflow_script_ast_rejects_all_banned_syntax_identifiers_and_nested_async() {
    let forbidden = [
        ("import declaration", r#"import fs from "node:fs"; return 1;"#),
        ("export declaration", "export const x = 1;"),
        ("dynamic import()", r#"return await import("node:fs");"#),
        ("import.meta", "return import.meta.url;"),
        ("with statement", "with ({ a: 1 }) { return a; }"),
        ("debugger statement", "debugger; return 1;"),
        ("eval call", r#"return eval("1+1");"#),
        ("Function constructor", r#"return Function("return 1")();"#),
        ("WebAssembly", "return WebAssembly;"),
        ("process identifier", "return process.env;"),
        ("require identifier", r#"return require("node:fs");"#),
        ("globalThis identifier", "return globalThis;"),
        ("global identifier", "return global;"),
        ("Buffer identifier", r#"return Buffer.from("hi");"#),
        ("SharedArrayBuffer", "return new SharedArrayBuffer(8);"),
        ("Atomics", "return Atomics;"),
        ("fetch", r#"return fetch("https://example.com");"#),
        ("setTimeout", "setTimeout(() => {}, 10);"),
        ("nested async arrow", "const f = async () => 1; return await f();"),
        ("nested async function", "async function f() { return 1; } return await f();"),
        ("generator function", "function* g() { yield 1; } return g();"),
        ("constructor property", "return ({}).constructor;"),
        ("__proto__ property", "return ({}).__proto__;"),
        ("computed __proto__", r#"const o = {}; return o["__proto__"];"#),
        ("prepareStackTrace", "Error.prepareStackTrace = () => 1; return 1;"),
        ("Proxy", "return new Proxy({}, {});"),
        ("Reflect", "return Reflect.ownKeys({});"),
    ];
    for (label, src) in forbidden {
        let err = validate_workflow_script_ast(src).expect_err(&format!("Expected AST rejection for {label}"));
        assert!(
            err.code == ERR_SCRIPT_AST_REJECTED || err.code == ERR_SCRIPT_SYNTAX_ERROR,
            "{label}: unexpected code {}",
            err.code
        );
    }
}

/// ts: validateAndFreezeWorkflowArgs enforces plain JSON object, depth, field, array, and 16 KiB bounds
#[test]
fn validate_and_freeze_workflow_args_enforces_bounds() {
    let ok = validate_and_freeze_workflow_args(Some(&aj(json!({
        "topic": "security",
        "retries": 2,
        "flags": [true, false, null],
        "nested": { "a": { "b": "ok" } }
    }))))
    .expect("valid args");
    assert_eq!(ok.as_object().unwrap().get("topic").and_then(Value::as_str), Some("security"));

    let empty = validate_and_freeze_workflow_args(None).expect("default empty");
    assert_eq!(empty.as_object().unwrap().len(), 0);

    assert_eq!(validate_and_freeze_workflow_args(Some(&aj(json!(["a"])))).unwrap_err().code, ERR_ARGS_INVALID);
    assert_eq!(validate_and_freeze_workflow_args(Some(&aj(json!("str")))).unwrap_err().code, ERR_ARGS_INVALID);

    let mut nan_obj = aiden_json::Object::new();
    nan_obj.insert("bad".to_owned(), Value::Number(f64::NAN));
    assert_eq!(validate_and_freeze_workflow_args(Some(&Value::Object(nan_obj))).unwrap_err().code, ERR_ARGS_INVALID);

    assert_eq!(
        validate_and_freeze_workflow_args(Some(&aiden_json::parse(r#"{"__proto__":{"polluted":true}}"#).unwrap()))
            .unwrap_err()
            .code,
        ERR_ARGS_INVALID
    );
    assert_eq!(
        validate_and_freeze_workflow_args(Some(&aj(json!({ "constructor": "nope" })))).unwrap_err().code,
        ERR_ARGS_INVALID
    );

    let mut too_many = serde_json::Map::new();
    for i in 0..=MAX_WORKFLOW_ARGS_FIELDS {
        too_many.insert(format!("k{i}"), json!(i));
    }
    assert_eq!(
        validate_and_freeze_workflow_args(Some(&aj(serde_json::Value::Object(too_many)))).unwrap_err().code,
        ERR_ARGS_INVALID
    );

    let items: Vec<usize> = (0..=MAX_WORKFLOW_ARGS_ITEMS).collect();
    assert_eq!(
        validate_and_freeze_workflow_args(Some(&aj(json!({ "items": items })))).unwrap_err().code,
        ERR_ARGS_INVALID
    );

    let mut deep = json!({ "leaf": 1 });
    for _ in 0..=MAX_WORKFLOW_ARGS_DEPTH {
        deep = json!({ "child": deep });
    }
    assert_eq!(validate_and_freeze_workflow_args(Some(&aj(deep))).unwrap_err().code, ERR_ARGS_INVALID);

    assert_eq!(
        validate_and_freeze_workflow_args(Some(&aj(json!({ "text": "x".repeat(MAX_WORKFLOW_ARGS_BYTES) }))))
            .unwrap_err()
            .code,
        ERR_ARGS_INVALID
    );
}
