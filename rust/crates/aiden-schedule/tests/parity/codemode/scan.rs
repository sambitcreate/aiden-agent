//! The static scan of scheduled checks, case by case from
//! `main/services/scheduled-codemode.test.ts`.

use aiden_schedule::codemode::{
    CodemodeAstScanResult, FORBIDDEN_SCHEDULED_CODEMODE_TOOLS, decode_scheduled_codemode_result,
    scan_scheduled_codemode_ast,
};
use pretty_assertions::assert_eq;
use serde_json::json;

fn tools(code: &str) -> Vec<String> {
    match scan_scheduled_codemode_ast(code) {
        CodemodeAstScanResult::Ok { tools, .. } => tools,
        CodemodeAstScanResult::Err { error, .. } => panic!("expected valid script: {code} -> {error}"),
    }
}

fn refusal(code: &str) -> (String, Option<(usize, usize)>) {
    match scan_scheduled_codemode_ast(code) {
        CodemodeAstScanResult::Ok { .. } => panic!("expected rejection for: {code}"),
        CodemodeAstScanResult::Err { error, location } => (error, location.map(|at| (at.line, at.column))),
    }
}

#[test]
fn tools_are_collected_once_in_first_seen_order() {
    let code = r#"
    const a = await tools.read_file({ path: "a.txt" });
    const b = await tools["my-tool"]({ x: 1 });
    const c = await tools.github.list_issues({ repo: "a/b" });
    const d = await tools.read_file({ path: "b.txt" });
    const e = await tools.a.b.c(await tools.github["get-pr"]({ id: 1 }));
    return { state: { ok: true } };
  "#;
    assert_eq!(tools(code), ["read_file", "my-tool", "github.list_issues", "a.b.c", "github.get-pr"]);
}

#[test]
fn modern_javascript_that_runs_is_accepted() {
    for code in [
        "const { a = 1, ...rest } = args ?? {}; return { state: { a, rest } };",
        "const re = /tools\\/[)}\\]]/giu; return { state: re.test(`x${args?.y ?? ''}`) };",
        "for await (const x of (async function* () { yield 1; })()) { console.log(x); } return null;",
        "class A { #n = 1; static { this.z = 2; } get n() { return this.#n; } } return { state: new A().n };",
        "const n = 1_000; label: { if (n) break label; } return n ** 2 > 3n ? null : undefined;",
        "return { state: a() }\nfunction a() { return 1 }",
    ] {
        assert_eq!(tools(code), Vec::<String>::new());
    }
}

#[test]
fn invalid_scripts_name_the_problem_and_the_place() {
    assert_eq!(refusal("  \n\t "), ("Codemode check code must not be empty.".to_owned(), None));
    assert_eq!(refusal("return null;\0").0, "Codemode check code cannot contain null bytes.");
    assert_eq!(refusal(&"a".repeat(32_001)).0, "Codemode check code exceeds the 32000-character limit.");
    // 32,000 UTF-16 units are allowed however many bytes they take.
    tools(&format!("return \"{}\";", "é".repeat(31_990)));
    assert_eq!(
        refusal(&format!("return \"{}\";", "🔥".repeat(15_996))).0,
        "Codemode check code exceeds the 32000-character limit."
    );

    let (error, at) = refusal("const x = ;\nreturn null;");
    assert!(error.starts_with("Codemode check syntax error: "), "{error}");
    assert_eq!(at, Some((1, 10)));
    let (_, at) = refusal("const ok = '🔥';\r\n  const x = ;");
    assert_eq!(at.map(|at| at.0), Some(2));
    for broken in [
        "return {;",
        "}); evil(); (async () => {",
        "if (true) { return null;",
        "const a = 1; const b = 'unterminated;",
        "return tools.read_file({}));",
        "let 1x = 2;",
        "function () {}",
        "a b c",
    ] {
        assert!(refusal(broken).0.starts_with("Codemode check syntax error: "), "{broken}");
    }
}

/// Main v0.74, main/services/scheduled-codemode.ts:331-337: acorn refuses these when a check is
/// saved, so none of them waits for its first run to fail.
#[test]
fn errors_a_script_has_before_it_runs_are_refused_with_their_place() {
    for (broken, line) in [
        ("const a = 1; const a = 2; return null;", Some(1)),
        ("let a = 1;\nvar a = 2; return null;", Some(2)),
        ("break; return null;", Some(1)),
        ("if (runs) {\n  continue;\n} return null;", Some(2)),
        ("for (;;) { break missing; }", Some(1)),
        ("a: { a: { break a; } } return null;", Some(1)),
        ("class A { m() { return this.#gone; } } return null;", None),
        ("class A { constructor() { super(); } } return null;", Some(1)),
    ] {
        let (error, at) = refusal(broken);
        assert!(error.starts_with("Codemode check syntax error: "), "{broken}: {error}");
        assert_eq!(at.map(|(line, _)| line), line, "{broken}: {error}");
    }
    // The body is compiled, never called.
    tools("while (true) {} return null;");
    for fine in [
        "var a = 1; var a = 2; return { state: a };",
        "function f() {} function f() {} return null;",
        "const a = 1; { const a = 2; console.log(a); } return { state: a };",
        "outer: for (const x of [1]) { for (;;) { continue outer; } } return null;",
        "switch (runs) { case 0: break; default: return null; }",
        "try { throw 1; } catch (error) { var error = 2; } return null;",
    ] {
        tools(fine);
    }
}

#[test]
fn deep_nesting_is_refused_without_overflowing_the_stack() {
    for code in [
        format!("return {}1;", "!".repeat(31_000)),
        format!("return {}1{};", "(".repeat(15_000), ")".repeat(15_000)),
        format!("return {}{};", "[".repeat(15_000), "]".repeat(15_000)),
        "[".repeat(31_000),
        format!("return {}1;", "a=>".repeat(10_000)),
    ] {
        // Parentheses alone leave no node behind, so that one may pass.
        drop(scan_scheduled_codemode_ast(&code));
    }
    assert!(!scan_scheduled_codemode_ast(&format!("return {}1;", "!".repeat(31_000))).is_ok());
    assert_eq!(tools(&format!("return {}1;", "1+".repeat(1_500))), Vec::<String>::new());
}

#[test]
fn shadowed_tools_are_local_values() {
    for code in [
        r#"const tools = { a: () => 1 }; const t = tools; return { state: t["a"]() };"#,
        "var tools = { x: 1 }; return { state: tools.x };",
        "function f(tools) { const copy = { ...tools }; return tools[k]; } return null;",
        r#"const f = (tools) => [tools, tools["dyn"]]; return null;"#,
        "try { throw 1; } catch (tools) { console.log(tools); } return null;",
        "const f = function tools() { return tools; }; return null;",
        "for (const tools of [1, 2]) { console.log(tools); } return null;",
        "const obj = { tools: { x: 1 }, process: 2 }; const { tools } = obj; return { state: [tools.x, obj.process] };",
        "const obj = { tools: 1, process: 2 }; const { process: p } = obj; return { state: [obj.tools, p] };",
        "tools: for (let i = 0; i < 1; i++) { break tools; } return null;",
        "class A { tools() { return 1; } } return null;",
        "const f = (a, tools, b = tools.x) => b; return null;",
        "switch (1) { case 1: let tools = 1; console.log(tools); } return null;",
        "const C = class tools { me() { return tools; } }; return null;",
    ] {
        assert_eq!(tools(code), Vec::<String>::new(), "{code}");
    }
    let mixed = "
    await tools.read_file({ path: 'a' });
    { const tools = { x: 1 }; const alias = tools; console.log(alias.x); }
    return null;";
    assert_eq!(tools(mixed), ["read_file"]);
}

#[test]
fn every_other_use_of_tools_is_refused_with_its_place() {
    for code in [
        r#"const name = "read_file"; await tools[name]({});"#,
        r#"await tools["read_" + "file"]({});"#,
        "await tools[`read_file`]({});",
        r#"await tools[""]({});"#,
        "const t = tools; await t.read_file({});",
        "const fn = tools.read_file; await fn({});",
        "const { read_file } = tools; await read_file({});",
        "const copy = { ...tools }; return null;",
        "const arr = [...tools]; return null;",
        "function helper(x) { return x; } helper(tools);",
        "await tools.read_file(tools);",
        "const x = { tools }; return null;",
        "tools = {}; return null;",
        "let a; ({ a: tools } = {});",
        "await tools();",
        "new tools.read_file();",
        "await tools?.read_file({});",
        "await tools.__proto__({});",
        "await tools.ns.constructor({});",
        "const f = (a = tools.x, tools) => a; return null;",
        "if (1) { let tools = 1; } return tools;",
        "const C = class tools {}; return tools;",
        "const s = `${tools}`; return s;",
        "return tools.read_file`x`;",
    ] {
        let (error, at) = refusal(code);
        assert_eq!(
            error,
            "Every reference to \"tools\" must be a direct static call like tools.name(...) or tools[\"name\"](...).",
            "{code}"
        );
        assert!(at.is_some(), "{code}");
    }
    assert_eq!(refusal("return 1;\nawait tools[x]();").1, Some((2, 6)));
}

#[test]
fn escapes_from_the_sandbox_and_scheduling_tools_are_refused() {
    for name in ["eval", "Function", "WebAssembly", "process", "require", "globalThis"] {
        let error = format!("Identifier \"{name}\" is not allowed in scheduled codemode checks.");
        assert_eq!(refusal(&format!("return {name};")).0, error);
        assert_eq!(refusal(&format!("const x = {{ {name} }}; return null;")).0, error);
    }
    // A local binding does not make the name usable.
    refusal("const f = (process) => process.env; return null;");
    let imports = "Import/export declarations are not allowed in scheduled codemode checks.";
    assert_eq!(refusal(r#"import fs from "node:fs";"#).0, imports);
    assert_eq!(refusal("export const x = 1;").0, imports);
    assert_eq!(
        refusal(r#"await import("node:fs");"#).0,
        "Dynamic import() is not allowed in scheduled codemode checks."
    );
    assert_eq!(
        refusal("function f() { return new.target; } return null;").0,
        "Meta-properties are not allowed in scheduled codemode checks."
    );
    refusal("return import.meta.url;");
    refusal("with ({}) { }");

    for forbidden in FORBIDDEN_SCHEDULED_CODEMODE_TOOLS {
        for code in [
            format!("await tools.{forbidden}({{}});"),
            format!("await tools.mcp.{forbidden}({{}});"),
            format!("await tools[\"ns.{forbidden}\"]({{}});"),
            format!("await tools[\"{}\"]({{}});", forbidden.replace('_', "-")),
            format!("await tools.mcp[\"{}\"]({{}});", forbidden.replace('_', "-")),
        ] {
            assert!(refusal(&code).0.ends_with("is not allowed in scheduled codemode checks."), "{code}");
        }
    }
}

#[test]
fn results_are_decoded_strictly() {
    let decode = |value: serde_json::Value| decode_scheduled_codemode_result(Some(&value));
    let sent = decode(json!({ "send": { "prompt": "  Issue opened ", "summary": "  " } })).unwrap().unwrap();
    let wake = sent.wake.unwrap();
    assert_eq!((wake.prompt.as_str(), wake.summary), ("Issue opened", None));
    let reset = decode(json!({ "state": null, "done": true })).unwrap().unwrap();
    assert_eq!((reset.has_state, reset.state, reset.done), (true, Some(json!(null)), Some(true)));
    for (value, error) in [
        (json!("nope"), "Codemode check must return null, undefined, or a plain object."),
        (json!([]), "Codemode check must return null, undefined, or a plain object."),
        (json!({ "extra": 1 }), "Unexpected codemode return key \"extra\". Allowed keys: state, done, wake, send."),
        (
            json!({ "wake": { "prompt": "a" }, "send": { "prompt": "b" } }),
            "Codemode check cannot return both \"wake\" and \"send\" together.",
        ),
        (json!({ "done": null }), "Codemode check \"done\" must be a boolean."),
        (json!({ "send": "bad" }), "Codemode check \"send\" must be a plain object."),
        (json!({ "wake": { "prompt": "   " } }), "Codemode check \"wake.prompt\" must be a non-empty string."),
        (
            json!({ "wake": { "prompt": "ok", "extra": 1 } }),
            "Unexpected \"wake\" key \"extra\". Allowed keys: prompt, summary.",
        ),
        (
            json!({ "wake": { "prompt": "🔥".repeat(12_001) } }),
            "Codemode check \"wake.prompt\" exceeds the 24000-character limit.",
        ),
        (
            json!({ "wake": { "prompt": "ok", "summary": "s".repeat(301) } }),
            "Codemode check \"wake.summary\" exceeds the 300-character limit.",
        ),
        (json!({ "state": "🔥".repeat(9_000) }), "Codemode check state exceeds the 32768-byte limit."),
    ] {
        assert_eq!(decode(value), Err(error.to_owned()));
    }
    decode(json!({ "state": "a".repeat(32_000) })).unwrap();
}
