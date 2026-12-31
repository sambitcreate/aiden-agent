//! port-of: scripts/check-aiden-rules.test.mjs

#![allow(clippy::expect_used, reason = "test helpers fail the test loudly")]
//!
//! The Aiden source rules (`cargo xtask aiden-rules`) on the same fixtures as the TS checker.

use aiden_xtask::aiden_rules::{AllowlistEntry, CheckResult, Problem, check_aiden_rules, react_rules};

const ALLOWLIST: &str = "scripts/aiden-rules-allowlist.json";

fn run_check(files: &[(&str, &str)], allowlist: &[AllowlistEntry]) -> CheckResult {
    let entries: Vec<(String, String)> =
        files.iter().map(|(path, text)| ((*path).to_owned(), (*text).to_owned())).collect();
    check_aiden_rules(&entries, allowlist, ALLOWLIST, &[])
}

fn check(files: &[(&str, &str)], allowlist: &[AllowlistEntry]) -> Vec<Problem> {
    run_check(files, allowlist).problems
}

fn summary(problems: &[Problem]) -> Vec<String> {
    problems.iter().map(|problem| format!("{}:{} {}", problem.file, problem.line, problem.rule)).collect()
}

fn entry(rule: &str, file: &str, reason: &str, max: Option<i64>) -> AllowlistEntry {
    AllowlistEntry {
        rule: rule.to_owned(),
        file: file.to_owned(),
        reason: reason.to_owned(),
        max,
        max_present: max.is_some(),
    }
}

fn join(lines: &[&str]) -> String {
    lines.join("\n")
}

fn motion(count: usize) -> String {
    (0..count).map(|_| ".a { transition: all 1s cubic-bezier(0, 0, 1, 1); }").collect::<Vec<_>>().join("\n")
}

/// ts: brain icon imports, tags, icon names and brain-named files are reported in the renderer
#[test]
fn brain_icon_imports_tags_icon_names_and_brain_named_files_are_reported_in_the_renderer() {
    let memory = join(&[
        r#"import { BrainCircuit, Cpu } from "lucide-react";"#,
        "export const A = () => <BrainCircuit />;",
        r#"const icon = "brain-cog";"#,
        r#"const font = "JetBrainsMono Nerd Font";"#,
    ]);
    let aliases = join(&[
        r#"import { LucideBrainCog, Brain2 as Thinking, Cpu as LucideBrainless } from "lucide-react";"#,
        "export const B = () => <LucideBrainCircuit />;",
    ]);
    let problems = check(
        &[
            ("renderer/components/memory.tsx", &memory),
            ("renderer/assets/brain.svg", ""),
            ("main/services/brain.ts", r#"import { BrainCircuit } from "lucide-react";"#),
            ("renderer/components/aliases.tsx", &aliases),
        ],
        &[],
    );
    assert_eq!(
        summary(&problems),
        vec![
            "renderer/assets/brain.svg:1 no-brain-icon".to_owned(),
            "renderer/components/aliases.tsx:1 no-brain-icon".to_owned(),
            "renderer/components/aliases.tsx:1 no-brain-icon".to_owned(),
            "renderer/components/aliases.tsx:2 no-brain-icon".to_owned(),
            "renderer/components/memory.tsx:1 no-brain-icon".to_owned(),
            "renderer/components/memory.tsx:2 no-brain-icon".to_owned(),
            "renderer/components/memory.tsx:3 no-brain-icon".to_owned(),
        ]
    );
}

/// ts: text inputs may not add a focus ring, outline or accent border; non-text inputs may
#[test]
fn text_inputs_may_not_add_a_focus_ring_outline_or_accent_border_non_text_inputs_may() {
    let form = join(&[
        "export const F = ({ on }) => (<>",
        r#"  <input className="h-9 focus:ring-2" />"#,
        r#"  <textarea className={cn("p-2", on && "focus-visible:outline-2")} />"#,
        r#"  <Input className="focus:border-accent" />"#,
        r#"  <Input className="focus:shadow-[0_0_0_2px_var(--accent)] focus:shadow-none" />"#,
        r#"  <Input className="border-0 focus:border-0 focus:bg-input focus-visible:outline-none" />"#,
        r#"  <input type="checkbox" className="focus-visible:outline-2" />"#,
        r#"  <button className="focus-visible:outline-2" />"#,
        "</>);",
    ]);
    let problems = check(&[("renderer/components/form.tsx", &form)], &[]);
    assert_eq!(
        summary(&problems),
        vec![
            "renderer/components/form.tsx:2 text-input-focus-ring".to_owned(),
            "renderer/components/form.tsx:3 text-input-focus-ring".to_owned(),
            "renderer/components/form.tsx:4 text-input-focus-ring".to_owned(),
            "renderer/components/form.tsx:5 text-input-focus-ring".to_owned(),
        ]
    );
    assert!(problems[2].message.contains("focus:border-accent"));
}

/// ts: overlay DOM sniffs are reported, JSX slot attributes and non-overlay selectors are not
#[test]
fn overlay_dom_sniffs_are_reported_jsx_slot_attributes_and_non_overlay_selectors_are_not() {
    let keys = join(&[
        r#"if (document.querySelector('[data-slot="dialog-content"][data-state="open"]')) {}"#,
        r#"root.querySelector('[role="menu"][data-state="open"]');"#,
        r#"root.querySelector('[data-environment-surface][data-state="open"]');"#,
    ]);
    let problems = check(
        &[
            ("renderer/lib/keys.ts", &keys),
            ("renderer/components/sheet.tsx", r#"export const S = () => <div data-slot="dialog-content" />;"#),
            ("renderer/lib/keys.test.ts", r#"document.querySelector('[data-slot="dialog-content"]');"#),
        ],
        &[],
    );
    assert_eq!(
        summary(&problems),
        vec![
            "renderer/lib/keys.ts:1 no-dialog-dom-sniff".to_owned(),
            "renderer/lib/keys.ts:2 no-dialog-dom-sniff".to_owned(),
        ]
    );
}

/// ts: governed endpoints are reported outside tests; plain mentions are not
#[test]
fn governed_endpoints_are_reported_outside_tests_plain_mentions_are_not() {
    let problems = check(
        &[
            (
                "main/services/eu.ts",
                "const host = \"https://eu.i.posthog.com\";\nconst mcp = \"https://mcp.posthog.com/mcp\";",
            ),
            (
                "main/services/router-catalog.ts",
                "const BASE = \"https://openrouter.ai/api/v1\";\nfetch(`${BASE}` + \"/models\");",
            ),
            (
                "main/services/router-template.ts",
                "const base = \"https://openrouter.ai/api/v1\";\nfetch(`${base}/benchmarks`);",
            ),
            (
                "main/services/router-chat.ts",
                "const BASE = \"https://openrouter.ai/api/v1\";\nfetch(`${BASE}/chat/completions`);",
            ),
            ("main/services/new-fetcher.ts", "const url = \"https://models.dev/api.json\";\n// data from models.dev"),
            ("renderer/lib/thing.ts", r#"fetch("https://openrouter.ai/api/v1/models?x=1");"#),
            ("main/services/new-fetcher.test.ts", r#"assert.equal(url, "https://models.dev/api.json");"#),
        ],
        &[],
    );
    assert_eq!(
        summary(&problems),
        vec![
            "main/services/eu.ts:1 network-allowlist".to_owned(),
            "main/services/new-fetcher.ts:1 network-allowlist".to_owned(),
            "main/services/router-catalog.ts:1 network-allowlist".to_owned(),
            "main/services/router-template.ts:1 network-allowlist".to_owned(),
            "renderer/lib/thing.ts:1 network-allowlist".to_owned(),
        ]
    );
}

/// ts: tests that read production source and grep it are reported, including through a read helper
#[test]
fn tests_that_read_production_source_and_grep_it_are_reported_including_through_a_read_helper() {
    let direct = join(&[
        r#"import { readFileSync } from "node:fs";"#,
        r#"const source = readFileSync(new URL("./direct.ts", import.meta.url), "utf8");"#,
        "assert.match(source, /x/u);",
    ]);
    let helper = join(&[
        r#"const read = (file) => readFileSync(file, "utf8");"#,
        r#"for (const file of ["renderer/a.tsx", "renderer/styles.css"]) assert.doesNotMatch(read(file), /y/u);"#,
    ]);
    let behavior =
        join(&[r#"const out = readFileSync(join(dir, "output.json"), "utf8");"#, "assert.match(out, /ok/u);"]);
    let fixture = "const t = readFileSync(\"tests/fixtures/sample.ts\", \"utf8\");\nassert.ok(t.includes(\"a\"));";
    let problems = check(
        &[
            ("renderer/lib/direct.test.ts", &direct),
            ("main/helper.test.ts", &helper),
            ("main/behavior.test.ts", &behavior),
            ("main/fixture.test.ts", fixture),
        ],
        &[],
    );
    assert_eq!(
        summary(&problems),
        vec![
            "main/helper.test.ts:1 no-source-grep-test".to_owned(),
            "renderer/lib/direct.test.ts:2 no-source-grep-test".to_owned(),
        ]
    );
}

/// ts: literal curves are reported outside token definitions and comments
#[test]
fn literal_curves_are_reported_outside_token_definitions_and_comments() {
    let css = join(&[
        ":root {",
        "  --motion-easing: cubic-bezier(0.16, 1, 0.3, 1);",
        "}",
        "/* was cubic-bezier(0, 0, 1, 1) */",
        ".a { transition: opacity 150ms cubic-bezier(0, 0, 0.2, 1), transform 150ms cubic-bezier(0, 0, 0.2, 1); }",
        "/*",
        "  old: cubic-bezier(0, 0, 1, 1)",
        "*/",
        ".b { --shadow-curve: cubic-bezier(0, 0, 1, 1); }",
    ]);
    let problems = check(
        &[
            ("renderer/styles.css", &css),
            ("renderer/components/x.tsx", r#"const c = "ease-[cubic-bezier(0.2,0,0,1)]";"#),
        ],
        &[],
    );
    assert_eq!(
        summary(&problems),
        vec![
            "renderer/components/x.tsx:1 literal-motion".to_owned(),
            "renderer/styles.css:5 literal-motion".to_owned(),
            "renderer/styles.css:5 literal-motion".to_owned(),
            "renderer/styles.css:9 literal-motion".to_owned(),
        ]
    );
}

/// ts: a /* inside strings, regexes or line comments does not hide later curves
#[test]
fn a_slash_star_inside_strings_regexes_or_line_comments_does_not_hide_later_curves() {
    let tsx = join(&[
        r#"const glob = "assets/x/*";"#,
        "// matches a/* prefix",
        r"const re = /^\/*x/u;",
        "/* a real comment: cubic-bezier(0, 0, 1, 1) */",
        r#"const c = "ease-[cubic-bezier(0.2,0,0,1)]";"#,
        r#"const vars = { "--motion-easing": "cubic-bezier(0.16, 1, 0.3, 1)" };"#,
    ]);
    let css = join(&[r#".a { background: url("x/*"); }"#, ".b { transition: opacity 1s cubic-bezier(0, 0, 1, 1); }"]);
    let problems = check(&[("renderer/components/y.tsx", &tsx), ("renderer/y.css", &css)], &[]);
    assert_eq!(
        summary(&problems),
        vec!["renderer/components/y.tsx:5 literal-motion".to_owned(), "renderer/y.css:2 literal-motion".to_owned(),]
    );
}

/// ts: inline allowances need a reason
#[test]
fn inline_allowances_need_a_reason() {
    let css = join(&[
        "/* check-aiden-rules: allow literal-motion matches the macOS sheet curve */",
        ".a { transition: opacity 1s cubic-bezier(0, 0, 1, 1); }",
        ".b { transition: opacity 1s cubic-bezier(0, 0, 1, 1); } /* check-aiden-rules: allow literal-motion */",
    ]);
    let problems = check(&[("renderer/a.css", &css)], &[]);
    assert_eq!(summary(&problems), vec!["renderer/a.css:3 literal-motion".to_owned()]);
    assert!(problems[0].message.contains("needs a reason"));
}

/// ts: inline allowances work as JSX comments, above the className line, and with * in the reason
#[test]
fn inline_allowances_work_as_jsx_comments_above_the_classname_line_and_with_star_in_the_reason() {
    let tsx = join(&[
        "export const F = () => (<>",
        "  {/* check-aiden-rules: allow text-input-focus-ring the *only* field with a ring by spec */}",
        r#"  <input className="focus:ring-2" />"#,
        "  <textarea",
        "    rows={2}",
        "    // check-aiden-rules: allow text-input-focus-ring matches the system sheet",
        r#"    className="focus:ring-2""#,
        "  />",
        r#"  <input className="focus:ring-2" />"#,
        "</>);",
    ]);
    let problems = check(&[("renderer/components/f.tsx", &tsx)], &[]);
    assert_eq!(summary(&problems), vec!["renderer/components/f.tsx:9 text-input-focus-ring".to_owned()]);
}

/// ts: an allowlist budget covers hits up to max and reports every hit once it is exceeded
#[test]
fn an_allowlist_budget_covers_hits_up_to_max_and_reports_every_hit_once_it_is_exceeded() {
    let budget = entry("literal-motion", "renderer/m.css", "legacy", Some(2));
    assert!(check(&[("renderer/m.css", &motion(2))], std::slice::from_ref(&budget)).is_empty());
    let over = check(&[("renderer/m.css", &motion(3))], &[budget]);
    assert_eq!(over.len(), 3);
    assert!(over[0].message.contains("3 in file, allowlist budget is 2"));
}

/// ts: per-file max budgets act as upper bounds with non-blocking tightening notices; unused whole-file entries still fail
#[test]
fn a_budget_is_an_upper_bound_with_a_notice_and_an_unused_file_entry_fails() {
    let budget = |max| entry("literal-motion", "renderer/m.css", "legacy", Some(max));
    let loose = run_check(&[("renderer/m.css", &motion(1))], &[budget(3)]);
    assert!(loose.problems.is_empty());
    assert_eq!(summary(&loose.notices), vec![format!("{ALLOWLIST}:2 allowlist")]);
    assert!(loose.notices[0].message.contains("lower max to 1"));

    let cleared = run_check(&[("renderer/m.css", &motion(0))], &[budget(1)]);
    assert!(cleared.problems.is_empty());
    assert_eq!(summary(&cleared.notices), vec![format!("{ALLOWLIST}:2 allowlist")]);
    assert!(cleared.notices[0].message.contains("remove entry"));

    let unused =
        check(&[("renderer/m.css", &motion(0))], &[entry("no-source-grep-test", "gone.test.ts", "legacy", None)]);
    assert_eq!(summary(&unused), vec![format!("{ALLOWLIST}:2 allowlist")]);
    assert!(unused[0].message.contains("stale allowlist entry — remove it"));
}

/// ts: inline allowances work cleanly inside files with a JSON max budget without failing CI
#[test]
fn an_inline_allowance_in_a_file_with_a_budget_leaves_a_notice() {
    let source = join(&[
        "export function read(body: ReadableStream) {",
        "  // check-aiden-rules: allow no-local-bounded-body streams the archive to disk",
        "  const archive = body.getReader();",
        "  const log = body.getReader();",
        "  return [archive, log];",
        "}",
    ]);
    let result = run_check(
        &[("main/services/archive.ts", &source)],
        &[entry("no-local-bounded-body", "main/services/archive.ts", "legacy", Some(2))],
    );
    assert!(result.problems.is_empty());
    assert_eq!(result.allowances, 1);
    assert_eq!(result.notices.len(), 1);
    assert!(result.notices[0].message.contains("lower max to 1"));
}

/// ts: no-local-bounded-body flags direct getReader calls in main/ outside main/shared/bounded-body.ts and respects upper-bound max budgets
#[test]
fn a_direct_get_reader_call_in_main_is_reported_outside_its_owner() {
    let example = join(&[
        "export async function read(res: Response) {",
        "  const a = res.body.getReader();",
        "  const b = res.body?.getReader();",
        r#"  const c = res.body["getReader"]();"#,
        "  return [a, b, c];",
        "}",
    ]);
    let one = "export const r = (b: ReadableStream) => b.getReader();";
    let problems = check(
        &[
            ("main/services/example.ts", &example),
            ("main/shared/bounded-body.ts", one),
            ("main/services/example.test.ts", one),
            ("renderer/lib/stream.ts", one),
        ],
        &[],
    );
    assert_eq!(
        summary(&problems),
        [2, 3, 4].map(|line| format!("main/services/example.ts:{line} no-local-bounded-body"))
    );

    let budget = |max| {
        entry(
            "no-local-bounded-body",
            "main/services/download.ts",
            "Streams download chunks directly to disk.",
            Some(max),
        )
    };
    let streaming = [("main/services/download.ts", one)];
    assert!(check(&streaming, &[budget(1)]).is_empty());
    let loose = run_check(&streaming, &[budget(2)]);
    assert!(loose.problems.is_empty());
    assert_eq!(summary(&loose.notices), vec![format!("{ALLOWLIST}:2 allowlist")]);
    assert!(loose.notices[0].message.contains("lower max to 1"));
}

/// ts: remote-protocol-barrel-only allows re-exports and blocks new declarations in aiden-remote-protocol.ts
#[test]
fn the_remote_protocol_barrel_only_re_exports() {
    let valid = join(&[
        r#"export * from "./remote-protocol/core.js";"#,
        r#"export { foo } from "./remote-protocol/chats.js";"#,
        r#"export type { Bar } from "./remote-protocol/streams.js";"#,
    ]);
    assert!(check(&[("main/services/aiden-remote-protocol.ts", &valid)], &[]).is_empty());

    let invalid = join(&[
        r#"export * from "./remote-protocol/core.js";"#,
        "export const EXTRA = 1;",
        "export type ExtraType = string;",
        "function helper() { return 1; }",
    ]);
    let problems = check(
        &[
            ("main/services/aiden-remote-protocol.ts", &invalid),
            ("main/services/remote-protocol/core.ts", "export const ALLOWED = 1;\n"),
        ],
        &[],
    );
    assert_eq!(
        summary(&problems),
        [2, 3, 4].map(|line| format!("main/services/aiden-remote-protocol.ts:{line} remote-protocol-barrel-only"))
    );
}

/// ts: stale-settings-path reports hardcoded Settings → strings in main and renderer, ignoring System Settings →, comments, tests, fixtures, and settings-section.ts
#[test]
fn a_hardcoded_settings_path_is_reported_and_the_macos_one_is_not() {
    let copy = join(&[
        r#"export const A = "Open Settings → Providers to connect.";"#,
        "export const B = `Enable it in Settings → Connectors.`;",
        r#"export const MAC = "Open System Settings → Privacy & Security → Microphone.";"#,
        "// Old note: Settings → Providers",
    ]);
    let notice = join(&[
        "export const N = () => (",
        "  <div>",
        "    <p>Change this in Settings → Providers.</p>",
        "    <p>Allow access in System Settings → Privacy &amp; Security.</p>",
        "  </div>",
        ");",
    ]);
    let prompt = join(&[
        r#"export const MSG = "Configure it in Settings → Connectors.";"#,
        r#"export const SYS = "Enable Login Items in System Settings → General.";"#,
        "/* Comment: Settings → Hooks */",
    ]);
    let problems = check(
        &[
            ("renderer/lib/provider-copy.ts", &copy),
            ("renderer/components/notice.tsx", &notice),
            ("main/services/prompt.ts", &prompt),
            ("renderer/shared/settings-section.ts", r#"export const LABEL = "Settings → Providers";"#),
            ("renderer/lib/provider-copy.test.ts", r#"const expected = "Settings → Providers";"#),
            ("main/services/fixtures/sample.ts", r#"export const sample = "Settings → Connectors";"#),
        ],
        &[],
    );
    assert_eq!(
        summary(&problems),
        vec![
            "main/services/prompt.ts:1 stale-settings-path",
            "renderer/components/notice.tsx:3 stale-settings-path",
            "renderer/lib/provider-copy.ts:1 stale-settings-path",
            "renderer/lib/provider-copy.ts:2 stale-settings-path",
        ]
    );
}

/// rust-only: JSX text on lines of its own, before an expression, is reported at the text's first line
#[test]
fn a_settings_path_in_wrapped_jsx_text_is_reported_once_at_its_first_line() {
    let source = join(&[
        "export const N = () => (",
        "  <p>",
        "    Turn it on",
        "    in Settings → Hooks or Settings → Tools {later}",
        "  </p>",
        ");",
    ]);
    let problems = check(&[("renderer/components/wrapped.tsx", &source)], &[]);
    assert_eq!(summary(&problems), vec!["renderer/components/wrapped.tsx:3 stale-settings-path"]);
}

/// ts: settings-description-length flags static descriptions over 120 chars and honors allowlist budgets
#[test]
fn a_static_settings_description_over_120_characters_is_reported() {
    const FILE: &str = "renderer/components/settings/example-settings.tsx";
    let long = "A".repeat(121);
    let lines = [
        "export const Example = ({ dynamic }) => (<>".to_owned(),
        format!(r#"  <Field label="Too long" description="{long}" />"#),
        format!(r#"  <Field label="Concat" description={{"{}" + "{}"}} />"#, "C".repeat(70), "D".repeat(55)),
        format!(r#"  <Field label="Exactly 120" description="{}" />"#, "B".repeat(120)),
        r#"  <Field label="Dynamic" description={`Prefix ${dynamic} ${"E".repeat(130)}`} />"#.to_owned(),
        "</>);".to_owned(),
    ];
    let source = lines.join("\n");
    let test_file = format!(r#"export const T = () => <Field description="{long}" />;"#);
    let files = [
        (FILE, source.as_str()),
        ("renderer/components/settings/example-settings.test.tsx", test_file.as_str()),
        ("renderer/components/other.tsx", test_file.as_str()),
    ];
    let hits = [2, 3].map(|line| format!("{FILE}:{line} settings-description-length"));
    let plain = check(&files, &[]);
    assert_eq!(summary(&plain), hits);
    assert!(plain[0].message.contains("121 characters (budget: 120)"));

    let budget = |max| entry("settings-description-length", FILE, "Approved exception for test", Some(max));
    assert!(check(&files, &[budget(2)]).is_empty());
    let over = check(&files, &[budget(1)]);
    assert_eq!(summary(&over), hits);
    assert!(over[0].message.contains("allowlist budget is 1"));
}

/// rust-only: the React hook rules are the TypeScript checker's: their entries are neither unknown nor stale here
#[test]
fn entries_of_the_react_hook_rules_are_left_to_the_typescript_checker() {
    let entries: Vec<AllowlistEntry> =
        react_rules().iter().map(|rule| entry(rule, "renderer/components/sync.tsx", "legacy", Some(2))).collect();
    assert_eq!(entries.len(), 3);
    let result = run_check(&[("renderer/m.css", &motion(0))], &entries);
    assert!(result.problems.is_empty() && result.notices.is_empty());
}

/// rust-only: a type that names a module with `import("…")` has no runtime import; a call has
#[test]
fn an_import_type_in_a_shared_contract_is_not_a_dynamic_import() {
    let file = "renderer/shared/ipc-chat-contracts.ts";
    let types =
        join(&[r#"export type A = import("./types.js").A[];"#, r#"export type M = typeof import("./types.js");"#]);
    assert!(check(&[(file, &types)], &[]).is_empty());
    let call = r#"export const load = () => import("./types.js").then((m) => m.A);"#;
    assert_eq!(summary(&check(&[(file, call)], &[])), vec![format!("{file}:1 shared-ipc-contracts")]);
}

/// ts: allowlist entries need a known rule and a reason, and a file-level entry covers every hit
#[test]
fn allowlist_entries_need_a_known_rule_and_a_reason_and_a_file_level_entry_covers_every_hit() {
    let problems = check(
        &[("renderer/m.css", &motion(4))],
        &[entry("literal-motion", "renderer/m.css", "  ", None), entry("made-up", "x", "why", None)],
    );
    assert!(problems.iter().any(|problem| problem.message.contains("has no reason")));
    assert!(problems.iter().any(|problem| problem.message.contains("unknown rule \"made-up\"")));
    assert!(
        check(&[("renderer/m.css", &motion(4))], &[entry("literal-motion", "renderer/m.css", "legacy", None)])
            .is_empty()
    );
}

/// ts: default-session-owner: the default session's webRequest, permission setters and session events belong to their dispatchers
#[test]
fn default_session_owner_the_default_sessions_web_request_permission_setters_and_session_events_belong_to_their_dispatchers()
 {
    let a = join(&[
        r#"import { session } from "electron";"#,
        "session.defaultSession.webRequest.onBeforeRequest(() => undefined);",
        "session.defaultSession.setPermissionCheckHandler(null);",
        r#"session.fromPartition("").setPermissionRequestHandler(null);"#,
        "win.webContents.session.setDisplayMediaRequestHandler(null);",
        "mainWindow.webContents.session.setDevicePermissionHandler(null);",
        r#"session.defaultSession.on("will-download", () => undefined);"#,
        r#"session.defaultSession.on("select-hid-device", () => undefined);"#,
        "const ses = session.defaultSession;",
        r#"ses.on("select-usb-device", () => undefined);"#,
        "ses.webRequest.onHeadersReceived(() => undefined);",
    ]);
    let b = join(&[
        r#"import { session } from "electron";"#,
        r#"session.fromPartition("persist:browser").setPermissionRequestHandler(null);"#,
        r#"session.fromPartition("persist:browser").webRequest.onBeforeRequest(() => undefined);"#,
        r#"session.defaultSession.on("will-quit", () => undefined);"#,
        "session.defaultSession.clearCache();",
    ]);
    let problems = check(
        &[
            ("main/services/a.ts", &a),
            ("main/services/b.ts", &b),
            (
                "main/services/default-session-permissions.ts",
                "target.setPermissionCheckHandler(null); session.defaultSession.setPermissionCheckHandler(null);",
            ),
            ("main/services/a.test.ts", "session.defaultSession.setPermissionCheckHandler(null);"),
        ],
        &[],
    );
    assert_eq!(
        summary(&problems),
        vec![
            "main/services/a.ts:2 default-session-owner".to_owned(),
            "main/services/a.ts:3 default-session-owner".to_owned(),
            "main/services/a.ts:4 default-session-owner".to_owned(),
            "main/services/a.ts:5 default-session-owner".to_owned(),
            "main/services/a.ts:6 default-session-owner".to_owned(),
            "main/services/a.ts:7 default-session-owner".to_owned(),
            "main/services/a.ts:8 default-session-owner".to_owned(),
            "main/services/a.ts:10 default-session-owner".to_owned(),
            "main/services/a.ts:11 default-session-owner".to_owned(),
        ]
    );
}

/// ts: default-session-owner: an allowlisted file passes
#[test]
fn default_session_owner_an_allowlisted_file_passes() {
    let problems = check(
        &[(
            "main/services/gemini-live/display-capture-acceptance.ts",
            "session.defaultSession.setPermissionCheckHandler(null);",
        )],
        &[entry(
            "default-session-owner",
            "main/services/gemini-live/display-capture-acceptance.ts",
            "Its own launch mode.",
            None,
        )],
    );
    assert!(problems.is_empty());
}

/// ts: loopback-listen-registered: a listen in main needs its port registered as Aiden's own
#[test]
fn loopback_listen_registered_a_listen_in_main_needs_its_port_registered_as_aidens_own() {
    let a = join(&[
        r#"import { createServer } from "node:http";"#,
        "const server = createServer();",
        r#"server.listen(0, "127.0.0.1");"#,
    ]);
    let b = join(&[
        r#"import { registerListeningPort } from "./loopback-ports.js";"#,
        r#"server.listen(0, "127.0.0.1", () => registerListeningPort(server));"#,
    ]);
    let c = join(&[
        r#"import { aidenLoopbackPorts } from "./loopback-ports.js";"#,
        "server.listen(port);",
        "aidenLoopbackPorts.add(port);",
    ]);
    let problems = check(
        &[
            ("main/services/a.ts", &a),
            ("main/services/b.ts", &b),
            ("main/services/c.ts", &c),
            ("main/services/d.ts", "const script = \"server.listen(0)\"; // a script string for a remote device"),
            ("main/services/a.test.ts", r#"server.listen(0, "127.0.0.1");"#),
            ("main/services/fixtures/serve.ts", r#"server.listen(0, "127.0.0.1");"#),
            ("renderer/lib/e.ts", "server.listen(0);"),
        ],
        &[],
    );
    assert_eq!(summary(&problems), vec!["main/services/a.ts:3 loopback-listen-registered".to_owned()]);
}

/// ts: loopback-listen-registered: an allowlisted file passes
#[test]
fn loopback_listen_registered_an_allowlisted_file_passes() {
    let problems = check(
        &[("main/services/peer-pairing-test-host.ts", r#"server.listen(0, "127.0.0.1");"#)],
        &[entry("loopback-listen-registered", "main/services/peer-pairing-test-host.ts", "Test-only host.", None)],
    );
    assert!(problems.is_empty());
}

/// ts: local structural guards in main and renderer are reported outside shared guard owners, web-search adapters, and tests
#[test]
fn local_structural_guards_in_main_and_renderer_are_reported_outside_shared_guard_owners_web_search_adapters_and_tests()
{
    let parser = join(&[
        "function isRecord(value: unknown): value is Record<string, unknown> { return Boolean(value); }",
        "const hasExactKeys = (record: Record<string, unknown>) => Boolean(record);",
    ]);
    let feature =
        join(&["const plainObject = function (value: unknown) { return Boolean(value); };", "const exactKeys = 42;"]);
    let problems = check(
        &[
            ("main/services/parser.ts", &parser),
            ("renderer/shared/feature.ts", &feature),
            (
                "main/shared/guards.ts",
                "export function isRecord(value: unknown): value is Record<string, unknown> { return Boolean(value); }",
            ),
            ("main/shared/plain-record.ts", "export function snapshotPlainRecord(value: unknown) { return value; }"),
            ("main/services/web-search-custom.ts", "function isRecord(value: unknown) { return Boolean(value); }"),
            ("main/services/parser.test.ts", "function isRecord(value: unknown) { return Boolean(value); }"),
        ],
        &[],
    );
    assert_eq!(
        summary(&problems),
        vec![
            "main/services/parser.ts:1 no-local-structural-guard".to_owned(),
            "main/services/parser.ts:2 no-local-structural-guard".to_owned(),
            "renderer/shared/feature.ts:1 no-local-structural-guard".to_owned(),
        ]
    );
}

/// ts: shared IPC contract modules must keep type-only relative .js imports with no runtime dependencies
#[test]
fn shared_ipc_contract_modules_must_keep_type_only_relative_js_imports_with_no_runtime_dependencies() {
    let good = join(&[
        r#"import type { Alpha } from "./alpha.js";"#,
        r#"import type { Beta } from "../../main/services/beta.js";"#,
        "export type { Alpha, Beta };",
        r#"export type { Gamma } from "./gamma.js";"#,
        r#"export const CODEX_ID = "openai-codex";"#,
    ]);
    let bad = join(&[
        r#"import { helper } from "./helper.js";"#,
        r#"import type { BrowserWindow } from "electron";"#,
        r#"import type { Dirent } from "node:fs";"#,
        r#"import type { AuthPrompt } from "@earendil-works/pi-ai";"#,
        r#"import type { MissingExt } from "./missing-ext";"#,
        r#"export { helper } from "./helper.js";"#,
        r#"export const load = () => import("./lazy.js");"#,
        r#"export const req = () => require("node:fs");"#,
    ]);
    let problems = check(
        &[
            ("renderer/shared/ipc-good-contracts.ts", &good),
            ("renderer/shared/ipc-bad-contracts.ts", &bad),
            ("renderer/shared/ipc-bad-contracts.test.ts", r#"import { readFileSync } from "node:fs";"#),
        ],
        &[],
    );
    assert_eq!(
        summary(&problems),
        vec![
            "renderer/shared/ipc-bad-contracts.ts:1 shared-ipc-contracts".to_owned(),
            "renderer/shared/ipc-bad-contracts.ts:2 shared-ipc-contracts".to_owned(),
            "renderer/shared/ipc-bad-contracts.ts:3 shared-ipc-contracts".to_owned(),
            "renderer/shared/ipc-bad-contracts.ts:4 shared-ipc-contracts".to_owned(),
            "renderer/shared/ipc-bad-contracts.ts:5 shared-ipc-contracts".to_owned(),
            "renderer/shared/ipc-bad-contracts.ts:6 shared-ipc-contracts".to_owned(),
            "renderer/shared/ipc-bad-contracts.ts:7 shared-ipc-contracts".to_owned(),
            "renderer/shared/ipc-bad-contracts.ts:8 shared-ipc-contracts".to_owned(),
        ]
    );
}

/// ts: renderer/lib/types.ts must not redeclare unified main/services symbols or export StoredProvider
#[test]
fn renderer_lib_types_ts_must_not_redeclare_unified_main_services_symbols_or_export_stored_provider() {
    let valid_main = join(&[
        r#"import type { Provider, StoredProvider } from "../../renderer/shared/ipc-provider-contracts.js";"#,
        "export type { Provider, StoredProvider };",
        "export interface MainOnlySecret { secret: string; }",
    ]);
    let valid_types = join(&[
        r#"import type { Provider } from "../shared/ipc-provider-contracts.js";"#,
        "export type { Provider };",
        "export interface ChatReadResponse { ok: boolean; }",
    ]);
    let valid = check(
        &[
            ("main/services/types.ts", &valid_main),
            ("main/services/git.ts", "export interface GitInternalOnly { raw: string; }"),
            ("renderer/lib/types.ts", &valid_types),
        ],
        &[],
    );
    assert!(valid.is_empty());

    let invalid_main = join(&[
        r#"import type { Provider, StoredProvider } from "../../renderer/shared/ipc-provider-contracts.js";"#,
        "export type { Provider, StoredProvider };",
        "export interface MainOnlyType { id: string; }",
        "export const MAIN_CONST = 1;",
    ]);
    let invalid_auth = join(&[
        r#"import type { ProviderAuthPrompt as ProviderAuthPromptDto } from "../../renderer/shared/ipc-provider-contracts.js";"#,
        "export type { ProviderAuthPromptDto };",
    ]);
    let invalid_types = join(&[
        r#"export type { StoredProvider } from "../shared/ipc-provider-contracts.js";"#,
        r#"export type { StoredProvider as ProviderConfig } from "../shared/ipc-provider-contracts.js";"#,
        r#"export * from "../shared/ipc-provider-contracts.js";"#,
        r#"export * as ProviderContracts from "../shared/ipc-provider-contracts.js";"#,
        "export interface Provider { id: string; }",
        "export interface CodexModelSummary { id: string; }",
        "export interface ProviderAuthPrompt { promptId: string; }",
        "export interface MainOnlyType { id: string; }",
        "export type GitLocalType = string;",
        "export const MAIN_CONST = 1;",
        "export interface StoredProvider { id: string; }",
    ]);
    let invalid = check(
        &[
            ("main/services/types.ts", &invalid_main),
            (
                "main/services/codex-provider.ts",
                r#"export type { CodexModelSummary } from "../../renderer/shared/ipc-provider-contracts.js";"#,
            ),
            ("main/services/provider-auth-flow-core.ts", &invalid_auth),
            ("main/services/git.ts", "export type GitLocalType = string;"),
            ("renderer/lib/types.ts", &invalid_types),
        ],
        &[],
    );
    assert_eq!(
        summary(&invalid),
        (1..=11).map(|line| format!("renderer/lib/types.ts:{line} shared-ipc-contracts")).collect::<Vec<_>>()
    );
}

/// ts: decorative status border utilities are reported in renderer; semantic neutral borders are allowed
#[test]
fn decorative_status_border_utilities_are_reported_in_renderer_semantic_neutral_borders_are_allowed() {
    let cards = join(&[
        "export const C = () => (<>",
        r#"  <div className="rounded-card border border-status-red bg-status-red-surface" />"#,
        r#"  <div className="rounded-card border border-support-warning" />"#,
        r#"  <div className="rounded-card border-l-2 border-red-500" />"#,
        r#"  <div className="rounded-card border hover:border-amber-400/50" />"#,
        r#"  <div className="rounded-card border border-emerald-500" />"#,
        r#"  <div className="rounded-card border-s-2 border-s-status-red" />"#,
        r#"  <div className="rounded-card border-e-2 border-e-amber-500" />"#,
        r#"  <div className="rounded-card border border-field bg-input" />"#,
        r#"  <div className="border-b border-s border-separator" />"#,
        "</>);",
    ]);
    let problems = check(
        &[
            ("renderer/components/cards.tsx", &cards),
            ("renderer/components/cards.test.tsx", r#"const x = "border-status-red";"#),
            ("main/services/report.ts", r#"const x = "border-status-red";"#),
        ],
        &[],
    );
    assert_eq!(
        summary(&problems),
        vec![
            "renderer/components/cards.tsx:2 no-decorative-status-border".to_owned(),
            "renderer/components/cards.tsx:3 no-decorative-status-border".to_owned(),
            "renderer/components/cards.tsx:4 no-decorative-status-border".to_owned(),
            "renderer/components/cards.tsx:4 no-raw-color-literal".to_owned(),
            "renderer/components/cards.tsx:5 no-decorative-status-border".to_owned(),
            "renderer/components/cards.tsx:5 no-raw-color-literal".to_owned(),
            "renderer/components/cards.tsx:6 no-decorative-status-border".to_owned(),
            "renderer/components/cards.tsx:6 no-raw-color-literal".to_owned(),
            "renderer/components/cards.tsx:7 no-decorative-status-border".to_owned(),
            "renderer/components/cards.tsx:8 no-decorative-status-border".to_owned(),
            "renderer/components/cards.tsx:8 no-raw-color-literal".to_owned(),
        ]
    );
}

/// ts: stacked focus-visible:ring-* utilities are reported in renderer; neutral outlines and ring resets are allowed
#[test]
fn stacked_focus_visible_ring_utilities_are_reported_in_renderer_neutral_outlines_and_ring_resets_are_allowed() {
    let focus = join(&[
        r#"const SHARED = "focus-visible:ring-[3px] focus-visible:ring-focus-ring";"#,
        "export const F = () => (<>",
        r#"  <button className="rounded-button focus-visible:ring-2 focus-visible:ring-focus-ring" />"#,
        r#"  <button className="dark:focus-visible:ring" />"#,
        r#"  <label className="rounded-card has-[:focus-visible]:ring-2 has-[:focus-visible]:ring-accent" />"#,
        r#"  <div className="group-focus-visible:ring-1" />"#,
        r#"  <button className="focus-visible:ring-0 focus-visible:ring-transparent focus-visible:ring-none" />"#,
        r#"  <label className="has-[:focus-visible]:ring-0" />"#,
        r#"  <button className="focus-visible:outline-2 focus-visible:outline-focus-ring" />"#,
        "</>);",
    ]);
    let problems = check(
        &[
            ("renderer/components/focus.tsx", &focus),
            ("renderer/components/focus.test.tsx", r#"const x = "focus-visible:ring-2";"#),
        ],
        &[],
    );
    assert_eq!(
        summary(&problems),
        vec![
            "renderer/components/focus.tsx:1 no-stacked-focus-ring".to_owned(),
            "renderer/components/focus.tsx:3 no-stacked-focus-ring".to_owned(),
            "renderer/components/focus.tsx:4 no-stacked-focus-ring".to_owned(),
            "renderer/components/focus.tsx:5 no-stacked-focus-ring".to_owned(),
            "renderer/components/focus.tsx:6 no-stacked-focus-ring".to_owned(),
        ]
    );
}

/// ts: raw Tailwind color utilities are reported in renderer; Aiden semantic and CSS var utilities are allowed
#[test]
fn raw_tailwind_color_utilities_are_reported_in_renderer_aiden_semantic_and_css_var_utilities_are_allowed() {
    let palette = join(&[
        "export const P = () => (<>",
        r#"  <div className="bg-white text-primary" />"#,
        r#"  <div className="bg-black/10" />"#,
        r#"  <div className="bg-zinc-900 text-gray-400" />"#,
        r#"  <div className="hover:bg-slate-100 text-neutral-600" />"#,
        r#"  <div className="bg-[#fff] p-2" />"#,
        r#"  <div className="text-[rgba(0,0,0,0.5)]" />"#,
        r#"  <div className="bg-popover text-primary bg-scrim text-status-red text-red bg-green" />"#,
        r#"  <div className="bg-[var(--surface-popover)] text-[color-mix(in_srgb,var(--text-primary)_80%,transparent)]" />"#,
        "</>);",
    ]);
    let problems = check(
        &[
            ("renderer/components/palette.tsx", &palette),
            ("renderer/components/palette.test.tsx", r#"const x = "bg-white bg-zinc-800";"#),
        ],
        &[],
    );
    assert_eq!(
        summary(&problems),
        vec![
            "renderer/components/palette.tsx:2 no-raw-color-literal".to_owned(),
            "renderer/components/palette.tsx:3 no-raw-color-literal".to_owned(),
            "renderer/components/palette.tsx:4 no-raw-color-literal".to_owned(),
            "renderer/components/palette.tsx:5 no-raw-color-literal".to_owned(),
            "renderer/components/palette.tsx:6 no-raw-color-literal".to_owned(),
            "renderer/components/palette.tsx:7 no-raw-color-literal".to_owned(),
        ]
    );
}

/// ts: design mode sources skip only the unification rules; older rules and other renderer files still apply
#[test]
fn design_mode_sources_skip_only_the_unification_rules_older_rules_and_other_renderer_files_still_apply() {
    let source = join(&[
        "export const D = () => (<>",
        r#"  <button className="border border-status-red focus-visible:ring-2 bg-white" />"#,
        r#"  <div style={{ transition: "opacity 1s cubic-bezier(0.2, 0, 0, 1)" }} />"#,
        "</>);",
    ]);
    let problems =
        check(&[("renderer/design/design-panel.tsx", &source), ("renderer/designer/panel.tsx", &source)], &[]);
    assert_eq!(
        summary(&problems),
        vec![
            "renderer/design/design-panel.tsx:3 literal-motion".to_owned(),
            "renderer/designer/panel.tsx:2 no-decorative-status-border".to_owned(),
            "renderer/designer/panel.tsx:2 no-raw-color-literal".to_owned(),
            "renderer/designer/panel.tsx:2 no-stacked-focus-ring".to_owned(),
            "renderer/designer/panel.tsx:3 literal-motion".to_owned(),
        ]
    );
}
