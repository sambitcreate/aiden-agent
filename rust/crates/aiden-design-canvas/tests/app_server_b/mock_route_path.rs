//! port-of: main/services/design-canvas/app-server/mock-route-path.test.ts

use std::fs;
use std::path::{Path, PathBuf};

use aiden_design_canvas::app_server_b::routes_core::{RouteConvention, route_from_file};
use aiden_design_core::app_routes::is_concrete_route;
use rquickjs::{Context, Function, Runtime};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn transform_route_path_for_quickjs(raw_ts: &str) -> String {
    let mut out = String::with_capacity(raw_ts.len() + 64);
    for line in raw_ts.lines() {
        let rewritten = line
            .replace("function splitTokens(name: string): string[] | null {", "function splitTokens(name) {")
            .replace("const tokens: string[] = [];", "const tokens = [];")
            .replace("export function routePath(file: string): string | null {", "function routePath(file) {")
            .replace("const last = parts.pop()!;", "const last = parts.pop();")
            .replace("const segments: string[] = [];", "const segments = [];")
            .replace("const token = tokens[at]!;", "const token = tokens[at];");
        out.push_str(&rewritten);
        out.push('\n');
    }
    out.push_str("globalThis.__routePath = routePath;\n");
    out
}

struct TemplateRoutePathEval {
    _runtime: Runtime,
    context: Context,
}

impl TemplateRoutePathEval {
    fn new() -> Self {
        let runtime = Runtime::new().expect("rquickjs runtime");
        let context = Context::full(&runtime).expect("rquickjs context");
        let path = repo_root().join("resources/design-app-template/src/aiden/route-path.ts");
        let raw_ts = fs::read_to_string(&path).expect("read resources/design-app-template/src/aiden/route-path.ts");
        let js = transform_route_path_for_quickjs(&raw_ts);
        context.with(|ctx| {
            if let Err(err) = ctx.eval::<(), _>(js.as_str()) {
                let exc = ctx.catch();
                panic!("route-path.ts eval failed: {err:?}; exc={exc:?}");
            }
        });
        Self { _runtime: runtime, context }
    }

    fn call(&self, file: &str) -> Option<String> {
        self.context.with(|ctx| {
            let func: Function = ctx.globals().get("__routePath").expect("__routePath global function");
            func.call::<_, Option<String>>((file,)).expect("routePath(file) call")
        })
    }
}

fn fixture_files(dir: &Path, prefix: &str) -> Vec<String> {
    let mut out = Vec::new();
    let entries = fs::read_dir(dir).unwrap();
    for entry in entries {
        let entry = entry.unwrap();
        let name = entry.file_name().to_string_lossy().into_owned();
        let rel = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
        let ft = entry.file_type().unwrap();
        if ft.is_dir() {
            out.extend(fixture_files(&entry.path(), &rel));
        } else if ft.is_file() {
            out.push(rel);
        }
    }
    out
}

/// ts: the template's routePath agrees with main's rule on every concrete route
#[test]
fn the_templates_route_path_agrees_with_mains_rule_on_every_concrete_route() {
    let template = TemplateRoutePathEval::new();
    let long_file = format!("{}.tsx", "x".repeat(2100));
    let mut files: Vec<String> = vec![
        "index.tsx",
        "settings.tsx",
        "settings-v2.tsx",
        "settings.index.tsx",
        "settings/index.tsx",
        "billing.index.tsx",
        "billing/plans.tsx",
        "billing.plans.jsx",
        "a.b.c.tsx",
        "posts_.edit.tsx",
        "posts.lazy.tsx",
        "about.route.tsx",
        "file[.]json.tsx",
        "v1[.]2.tsx",
        "café.tsx",
        "dashboard.ts",
        "notes.js",
        "$slug.tsx",
        "blog.$slug.tsx",
        "_layout.tsx",
        "_auth.login.tsx",
        "__root.tsx",
        "(marketing).tsx",
        "(marketing)/pricing.tsx",
        "-components/Card.tsx",
        "{-$lang}.tsx",
        "index.css",
        "README.md",
        "settings.test.tsx",
        "a..b.tsx",
        "[unclosed.tsx",
        "with space.tsx",
        "q?.tsx",
        "hash#.tsx",
        "pct%41.tsx",
        "%2e.tsx",
        "%2E%2e.tsx",
        "zero\u{200b}width.tsx",
        "tab\tname.tsx",
        "_auth.login.tsx",
        "_auth/profile.tsx",
        "a/_b/c.tsx",
        "a._b.tsx",
        "_x/index.tsx",
        "__x.y.tsx",
        "(marketing)/pricing.tsx",
        "index.index.tsx",
        "a.index.b.tsx",
        "x_.tsx",
        "_.tsx",
        "route.tsx",
        "lazy.tsx",
        "_.x.tsx",
        "__root.x.tsx",
        "__root/x.tsx",
        "().x.tsx",
        "(a)b.x.tsx",
        "_[x].y.tsx",
        "_a_.b.tsx",
        "{x}.tsx",
        "a.-b.tsx",
        "a.$.tsx",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    files.push(long_file);

    let root = repo_root();
    let mut fixtures = fixture_files(&root.join("tests/fixtures/design-live-routes/src/routes"), "");
    fixtures.extend(fixture_files(&root.join("tests/fixtures/design-mock-routes/src/routes"), ""));
    assert!(fixtures.len() >= 6, "the fixtures are read");
    files.extend(fixtures);

    let mut concrete = 0usize;
    for file in files {
        let main = route_from_file(RouteConvention::Tanstack, &format!("src/routes/{file}"));
        let mine = template.call(&file);
        if let Some(ref m) = main
            && is_concrete_route(m)
        {
            concrete += 1;
            assert_eq!(mine.as_deref(), Some(m.as_str()), "{file}");
        } else {
            assert_eq!(mine, None, "{file}: main gives {main:?}");
        }
    }
    assert!(concrete >= 12, "enough concrete rows ({concrete})");
}

/// ts: routePath's own answers for the pages a design app starts with
#[test]
fn route_paths_own_answers_for_the_pages_a_design_app_starts_with() {
    let template = TemplateRoutePathEval::new();
    assert_eq!(template.call("index.tsx").as_deref(), Some("/"));
    assert_eq!(template.call("settings.tsx").as_deref(), Some("/settings"));
    assert_eq!(template.call("billing.index.tsx").as_deref(), Some("/billing"));
    assert_eq!(template.call("billing/plans.tsx").as_deref(), Some("/billing/plans"));
    assert_eq!(template.call("file[.]json.tsx").as_deref(), Some("/file.json"));
    assert_eq!(template.call("$slug.tsx"), None);
    assert_eq!(template.call("_layout.tsx"), None);
}

/// AB1: template routePath counts UTF-16 code units (not UTF-8 bytes), matching TS.
#[test]
fn ab1_template_route_path_counts_utf16_length_matching_ts() {
    let template = TemplateRoutePathEval::new();
    let e_1100 = "é".repeat(1100);
    let file = format!("{e_1100}.tsx");
    let expected = format!("/{e_1100}");
    assert_eq!(expected.encode_utf16().count(), 1101);
    assert!(expected.len() > 2048, "UTF-8 byte length exceeds 2048");
    assert_eq!(template.call(&file).as_deref(), Some(expected.as_str()));

    let main = route_from_file(RouteConvention::Tanstack, &format!("src/routes/{file}"));
    assert_eq!(main.as_deref(), Some(expected.as_str()));

    // Over 2048 UTF-16 units is refused.
    let e_2049 = format!("{}.tsx", "é".repeat(2049));
    assert_eq!(template.call(&e_2049), None);
}
