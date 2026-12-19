//! port-of: main/services/design-canvas/app-frames/react-source-walk.test.ts

use aiden_design_canvas::app_frames::react_source_walk::REACT_SOURCE_WALK_SOURCE;
use aiden_design_canvas::app_frames::support::validate_js_expression;
use base64::Engine as _;
use serde_json::json;

use crate::js_dom::JsPage;

const ORIGIN: &str = "http://127.0.0.1:5173";

fn page_with_walk() -> JsPage {
    let page = JsPage::new("<!doctype html><html><body><div id=\"root\"></div></body></html>", ORIGIN);
    page.eval_void(&format!("globalThis.reactWalk = {REACT_SOURCE_WALK_SOURCE};"));
    page
}

fn inline_map_module(sources: &[&str], mappings: &str) -> String {
    let json = serde_json::json!({
        "version": 3,
        "sources": sources,
        "mappings": mappings,
    })
    .to_string();
    let b64 = base64::engine::general_purpose::STANDARD.encode(json.as_bytes());
    format!("export function C() {{}}\n//# sourceMappingURL=data:application/json;base64,{b64}\n")
}

/// ts: decodeSourceMapLine maps a generated position of a real Oxc JSX map to the original line
#[test]
fn decode_source_map_line_maps_generated_position() {
    assert!(validate_js_expression(REACT_SOURCE_WALK_SOURCE).is_ok());
    let page = page_with_walk();
    page.eval_void(r#"globalThis.testMap = { sources: ["src/Pricing.tsx"], mappings: "AAAA;AAGA;IAMA" };"#);
    assert_eq!(
        page.eval_json("reactWalk.decodeSourceMapLine(testMap, 1, 1)"),
        json!({ "source": "src/Pricing.tsx", "line": 1 })
    );
    assert_eq!(
        page.eval_json("reactWalk.decodeSourceMapLine(testMap, 2, 1)"),
        json!({ "source": "src/Pricing.tsx", "line": 4 })
    );
    assert_eq!(
        page.eval_json("reactWalk.decodeSourceMapLine(testMap, 3, 5)"),
        json!({ "source": "src/Pricing.tsx", "line": 10 })
    );
}

/// ts: decodeSourceMapLine refuses positions and maps it can't read
#[test]
fn decode_source_map_line_refuses_invalid() {
    let page = page_with_walk();
    page.eval_void(r#"globalThis.m = { sources: ["a.tsx"], mappings: "AAAA" };"#);
    assert_eq!(page.eval_json("reactWalk.decodeSourceMapLine(m, 0, 1)"), json!(null));
    assert_eq!(page.eval_json("reactWalk.decodeSourceMapLine(m, 1, 0)"), json!(null));
    assert_eq!(page.eval_json("reactWalk.decodeSourceMapLine(m, 5, 1)"), json!(null));
    assert_eq!(page.eval_json(r#"reactWalk.decodeSourceMapLine({ sources: [], mappings: "!!!" }, 1, 1)"#), json!(null));
}

/// ts: a React 18 fiber gives the component, its owners and _debugSource's path and line
#[test]
fn react_18_fiber_component_owners_and_debug_source() {
    let page = page_with_walk();
    let res = page.eval_async_json(&format!(
        r#"(() => {{
          function App() {{}}
          function Pricing() {{}}
          const app = {{ type: App }};
          const pricing = {{ type: Pricing, return: app, _debugOwner: app, _debugSource: {{ fileName: "src/Pricing.tsx", lineNumber: 13 }} }};
          const host = {{ type: "h1", return: pricing }};
          const el = document.createElement("h1");
          el.__reactFiber$test = host;
          return reactWalk.walk(el, "{ORIGIN}", () => Promise.reject(new Error("offline")));
        }})()"#
    ));
    assert_eq!(
        res,
        json!({
            "component": "Pricing",
            "owners": ["App"],
            "path": "src/Pricing.tsx",
            "line": 13,
        })
    );
}

/// ts: a React 18 absolute file system path gives no path
#[test]
fn react_18_absolute_fs_path_gives_no_path() {
    let page = page_with_walk();
    let res = page.eval_async_json(&format!(
        r#"(() => {{
          function Pricing() {{}}
          const comp = {{ type: Pricing, _debugSource: {{ fileName: "/Users/me/project/src/Pricing.tsx", lineNumber: 9 }} }};
          const el = document.createElement("div");
          el.__reactFiber$test = comp;
          return reactWalk.walk(el, "{ORIGIN}", () => Promise.reject(new Error("offline")));
        }})()"#
    ));
    assert_eq!(res["component"].as_str(), Some("Pricing"));
    assert!(res.get("path").is_none());
    assert!(res.get("line").is_none());
}

/// ts: a React 19 fiber's _debugStack is mapped through the module's inline source map
#[test]
fn react_19_debug_stack_mapped_through_inline_source_map() {
    let page = page_with_walk();
    let module_text = serde_json::to_string(&inline_map_module(&["src/Hero.tsx"], "AAAA;AAIA")).unwrap();
    let res = page.eval_async_json(&format!(
        r#"(() => {{
          function Hero() {{}}
          const comp = {{ type: Hero }};
          const host = {{
            type: "h1",
            return: comp,
            _debugStack: {{ stack: "Error\n    at jsxDEV ({ORIGIN}/node_modules/react/jsx-dev-runtime.js:1:1)\n    at Hero ({ORIGIN}/src/Hero.tsx:2:1)" }}
          }};
          const el = document.createElement("h1");
          el.__reactFiber$test = host;
          return reactWalk.walk(el, "{ORIGIN}", () => Promise.resolve({module_text}));
        }})()"#
    ));
    assert_eq!(res["component"].as_str(), Some("Hero"));
    assert_eq!(res["path"].as_str(), Some("src/Hero.tsx"));
    assert_eq!(res["line"].as_u64(), Some(5));
}

/// ts: a stack frame under /@fs/, /node_modules/ or another origin gives no path and fetches nothing
#[test]
fn stack_frame_fs_node_modules_or_other_origin_fetches_nothing() {
    let page = page_with_walk();
    page.eval_void("globalThis.fetches = 0;");
    for url in [
        format!("{ORIGIN}/@fs/Users/me/x.tsx:1:1"),
        format!("{ORIGIN}/node_modules/pkg/index.js:1:1"),
        "https://cdn.example/lib.js:1:1".to_owned(),
    ] {
        let url_json = serde_json::to_string(&url).unwrap();
        let res = page.eval_async_json(&format!(
            r#"(() => {{
              const host = {{ type: "div", _debugStack: {{ stack: "Error\n    at fn (" + {url_json} + ")" }} }};
              const el = document.createElement("div");
              el.__reactFiber$test = host;
              return reactWalk.walk(el, "{ORIGIN}", () => {{ fetches += 1; return Promise.resolve(""); }});
            }})()"#
        ));
        assert!(res.get("path").is_none(), "{url}");
    }
    assert_eq!(page.eval_json("fetches"), json!(0));
}

/// ts: a module without an inline map still gives its path, without a line
#[test]
fn module_without_inline_map_gives_path_only() {
    let page = page_with_walk();
    let res = page.eval_async_json(&format!(
        r#"(() => {{
          const host = {{ type: "div", _debugStack: {{ stack: "Error\n    at C ({ORIGIN}/src/Card.tsx:10:2)" }} }};
          const el = document.createElement("div");
          el.__reactFiber$test = host;
          return reactWalk.walk(el, "{ORIGIN}", () => Promise.resolve("export {{}}"));
        }})()"#
    ));
    assert_eq!(res["path"].as_str(), Some("src/Card.tsx"));
    assert!(res.get("line").is_none());
}

/// ts: with no fiber the data-aiden-src stamp on the element or an ancestor is used, else nothing
#[test]
fn data_aiden_src_stamp_fallback() {
    let page = page_with_walk();
    let res = page.eval_async_json(&format!(
        r#"(() => {{
          const parent = document.createElement("section");
          parent.setAttribute("data-aiden-src", "src/Section.tsx:22");
          const child = document.createElement("span");
          parent.appendChild(child);
          return reactWalk.walk(child, "{ORIGIN}", () => Promise.reject(new Error("offline")));
        }})()"#
    ));
    assert_eq!(res["path"].as_str(), Some("src/Section.tsx"));
    assert_eq!(res["line"].as_u64(), Some(22));
    assert!(res.get("base").is_none());

    let none = page.eval_async_json(&format!(
        r#"reactWalk.walk(document.createElement("div"), "{ORIGIN}", () => Promise.reject(new Error("offline")))"#
    ));
    assert!(none.get("path").is_none());
}

/// ts: 3d: a ws: stamp is read as workspace-relative, and the walk's result carries base; an unprefixed one is as before
#[test]
fn ws_stamp_carries_workspace_base() {
    let page = page_with_walk();
    let res = page.eval_async_json(&format!(
        r#"(() => {{
          const el = document.createElement("div");
          el.setAttribute("data-aiden-src", "ws:components/Hero.tsx:14");
          return reactWalk.walk(el, "{ORIGIN}", () => Promise.reject(new Error("offline")));
        }})()"#
    ));
    assert_eq!(res["path"].as_str(), Some("components/Hero.tsx"));
    assert_eq!(res["line"].as_u64(), Some(14));
    assert_eq!(res["base"].as_str(), Some("workspace"));
}

/// ts: 3d: a ws: stamp that is empty, absolute or climbs out gives no path
#[test]
fn invalid_ws_stamp_gives_no_path() {
    let page = page_with_walk();
    for raw in ["ws:", "ws:/etc/passwd:1", "ws:../outside.tsx:1", "ws:a\\b.tsx:1"] {
        let raw_json = serde_json::to_string(raw).unwrap();
        let res = page.eval_async_json(&format!(
            r#"(() => {{
              const el = document.createElement("div");
              el.setAttribute("data-aiden-src", {raw_json});
              return reactWalk.walk(el, "{ORIGIN}", () => Promise.reject(new Error("offline")));
            }})()"#
        ));
        assert!(res.get("path").is_none(), "{raw}");
    }
}

/// ts: owners stop at 8 and names are bounded
#[test]
fn owners_capped_at_8_and_names_bounded() {
    let page = page_with_walk();
    let res = page.eval_async_json(&format!(
        r#"(() => {{
          let owner = null;
          for (let i = 11; i >= 0; i--) {{
            const fn = function () {{}};
            fn.displayName = "Owner" + i + "_" + "x".repeat(200);
            owner = {{ type: fn, _debugOwner: owner }};
          }}
          const compFn = function () {{}};
          compFn.displayName = "C".repeat(200);
          const el = document.createElement("div");
          el.__reactFiber$test = {{ type: compFn, _debugOwner: owner }};
          return reactWalk.walk(el, "{ORIGIN}", () => Promise.reject(new Error("offline")));
        }})()"#
    ));
    assert_eq!(res["component"].as_str().map(str::len), Some(120));
    let owners = res["owners"].as_array().expect("owners");
    assert_eq!(owners.len(), 8);
    assert!(owners.iter().all(|n| n.as_str().map(str::len) == Some(120)));
}

/// ts: a module fetch that never answers is aborted after 1 s: the walk answers with the path and no line, the fetch saw an aborted signal, and no timer is left
#[test]
fn hanging_module_fetch_aborted_after_timeout() {
    let page = page_with_walk();
    page.eval_void(&format!(
        r#"
        globalThis.sawSignal = null;
        globalThis.walkResult = null;
        const host = {{ type: "div", _debugStack: {{ stack: "Error\n    at C ({ORIGIN}/src/Slow.tsx:4:1)" }} }};
        const el = document.createElement("div");
        el.__reactFiber$test = host;
        reactWalk.walk(el, "{ORIGIN}", (_url, sig) => {{
          globalThis.sawSignal = sig;
          return new Promise(() => {{}});
        }}).then((r) => {{ globalThis.walkResult = r; }});
        "#
    ));
    assert_eq!(page.eval_json("walkResult"), json!(null));
    page.advance_timers(1000);
    let res = page.eval_json("walkResult");
    assert_eq!(res["path"].as_str(), Some("src/Slow.tsx"));
    assert!(res.get("line").is_none());
    assert_eq!(page.eval_json("sawSignal && sawSignal.aborted"), json!(true));
    assert_eq!(page.eval_json("globalThis.__activeTimerCount()"), json!(0));
}

/// ts: a module fetch that answers in time clears its 1 s timer
#[test]
fn fast_module_fetch_answers_without_aborting_signal() {
    let page = page_with_walk();
    let res = page.eval_async_json(&format!(
        r#"(() => {{
          globalThis.sawSignal = null;
          const host = {{ type: "div", _debugStack: {{ stack: "Error\n    at C ({ORIGIN}/src/Fast.tsx:1:1)" }} }};
          const el = document.createElement("div");
          el.__reactFiber$test = host;
          return reactWalk.walk(el, "{ORIGIN}", (_url, sig) => {{
            globalThis.sawSignal = sig;
            return Promise.resolve("export {{}}");
          }});
        }})()"#
    ));
    assert_eq!(res["path"].as_str(), Some("src/Fast.tsx"));
    assert_eq!(page.eval_json("sawSignal && sawSignal.aborted"), json!(false));
    assert_eq!(page.eval_json("globalThis.__activeTimerCount()"), json!(0));
}

/// ts: mapStack maps the first app frame through the module's inline map
#[test]
fn map_stack_maps_first_app_frame() {
    let page = page_with_walk();
    let module_text = serde_json::to_string(&inline_map_module(&["src/Probe.tsx"], "AAAA;AACA")).unwrap();
    let res = page.eval_async_json(&format!(
        r#"reactWalk.mapStack("Error: boom\n    at a ({ORIGIN}/@vite/client:1:1)\n    at Probe ({ORIGIN}/src/Probe.tsx:2:1)", "{ORIGIN}", () => Promise.resolve({module_text}))"#
    ));
    assert_eq!(res, json!({ "path": "src/Probe.tsx", "line": 2 }));
}

/// ts: a stack URL with a malformed % escape is skipped, not thrown on
#[test]
fn stack_url_with_malformed_percent_skipped() {
    let page = page_with_walk();
    let res = page.eval_async_json(&format!(
        r#"reactWalk.mapStack("Error\n    at bad ({ORIGIN}/src/%ZZ.tsx:1:1)\n    at ok ({ORIGIN}/src/Good.tsx:3:1)", "{ORIGIN}", () => Promise.resolve("export {{}}"))"#
    ));
    assert_eq!(res, json!({ "path": "src/Good.tsx" }));
}

/// ts: a burst of errors from one module fetches it once
#[test]
fn burst_of_errors_from_one_module_fetches_once() {
    let page = page_with_walk();
    let res = page.eval_async_json(&format!(
        r#"(() => {{
          let calls = 0;
          const fetchText = () => {{ calls += 1; return Promise.resolve("export {{}}"); }};
          const stack = "Error\n    at Probe ({ORIGIN}/src/Burst.tsx:1:1)";
          const ps = [];
          for (let i = 0; i < 10; i++) ps.push(reactWalk.mapStack(stack, "{ORIGIN}", fetchText));
          return Promise.all(ps).then((items) => ({{ calls, paths: items.map((x) => x.path) }}));
        }})()"#
    ));
    assert_eq!(res["calls"], json!(1));
    assert_eq!(res["paths"].as_array().unwrap().len(), 10);
    assert!(res["paths"].as_array().unwrap().iter().all(|p| p.as_str() == Some("src/Burst.tsx")));
}

/// ts: a 1 MB forged stack is capped and maps nothing past 64 frames
#[test]
fn forged_1mb_stack_capped_at_64_frames() {
    let page = page_with_walk();
    let res = page.eval_async_json(&format!(
        r#"(() => {{
          let stack = "Error: forged\n";
          for (let i = 0; i < 80; i++) stack += "    at r" + i + " ({ORIGIN}/node_modules/react-dom.js:1:1)\n";
          stack += "    at App ({ORIGIN}/src/App.tsx:1:1)\n" + "x".repeat(1000000);
          return reactWalk.mapStack(stack, "{ORIGIN}", () => Promise.resolve("export {{}}"));
        }})()"#
    ));
    assert_eq!(res, json!(null));
}

/// ts: a render loop of 50 errors starts at most 4 module fetches at once, and the same module is fetched once
#[test]
fn render_loop_50_errors_max_4_concurrent_and_deduped() {
    let page = page_with_walk();
    page.eval_void(&format!(
        r#"
        let inFlight = 0;
        globalThis.peak = 0;
        globalThis.totalFetches = 0;
        const resolvers = [];
        const fetchText = () => {{
          inFlight += 1;
          globalThis.totalFetches += 1;
          if (inFlight > globalThis.peak) globalThis.peak = inFlight;
          return new Promise((resolve) => {{
            resolvers.push(() => {{ inFlight -= 1; resolve("export {{}}"); }});
          }});
        }};
        const ps = [];
        for (let i = 0; i < 50; i++) {{
          const stack = "Error\n    at C ({ORIGIN}/src/Mod" + (i % 10) + ".tsx:1:1)";
          ps.push(reactWalk.mapStack(stack, "{ORIGIN}", fetchText));
        }}
        globalThis.allDone = null;
        Promise.all(ps).then((items) => {{ globalThis.allDone = items; }});
        globalThis.releaseAll = () => {{ while (resolvers.length) resolvers.shift()(); }};
        "#
    ));
    assert!(page.eval_json("peak").as_u64().unwrap() <= 4, "at most 4 concurrent fetches");
    assert_eq!(page.eval_json("totalFetches"), json!(4));
    page.eval_void("releaseAll();");
    let items = page.eval_json("allDone");
    assert_eq!(items.as_array().unwrap().len(), 50);
    assert!(items.as_array().unwrap().iter().all(|v| v["path"].is_string()));
    assert!(page.eval_json("peak").as_u64().unwrap() <= 4);
}
