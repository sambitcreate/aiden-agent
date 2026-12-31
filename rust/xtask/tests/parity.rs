//! Rust-only: the parity checker (tests.md 3.6, 4.4) on fixture trees.

#![allow(clippy::expect_used, reason = "test helpers fail the test loudly")]

mod common;

use aiden_xtask::parity::{self, CheckOptions, Context, Problem, Severity};
use aiden_xtask::ts_titles::{TsTitle, ts_titles};
use common::Fixture;

fn check(fixture: &Fixture, options: &CheckOptions) -> Vec<Problem> {
    let ctx = Context::load(&fixture.repo()).expect("load ledger");
    parity::check(&ctx, options)
}

fn errors(problems: &[Problem]) -> Vec<(String, &'static str)> {
    problems.iter().filter(|p| p.severity == Severity::Error).map(|p| (p.path.clone(), p.rule)).collect()
}

fn has(problems: &[Problem], path: &str, rule: &str) -> bool {
    problems.iter().any(|p| p.severity == Severity::Error && p.path == path && p.rule == rule)
}

fn literal(s: &str) -> TsTitle {
    TsTitle::Literal(s.to_owned())
}

#[test]
fn tokenizer_skips_comments_strings_regexes_and_method_calls() {
    let source = r#"
// test("commented")
/* it("block") */
const re = /test\("x"\)/;
const s = "test('in a string')";
re.test("not a call");
function test(name) {}
test("first", () => {});
it(
  'second\'s title',
  () => {},
);
test.only(`third ${1 + 2} {braces}`, () => {});
test.describe("a describe title", () => {});
test.skip(cond, "a conditional skip");
test.fixme("a fixme test", () => {});
test(name, () => {});
const t = `${x.replace(/[`"]/g, "")}`; test("after a regex in a template", () => {});
const ratio = a / b; test("after a division", () => {});
"#;
    assert_eq!(
        ts_titles(source),
        vec![
            literal("first"),
            literal("second's title"),
            literal("third ${1 + 2} {braces}"),
            literal("a fixme test"),
            TsTitle::Dynamic,
            literal("after a regex in a template"),
            literal("after a division"),
        ]
    );
}

#[test]
fn tokenizer_decodes_escapes_and_unicode() {
    assert_eq!(
        ts_titles(r#"test("a “quote” and \"escape\"", f)"#),
        vec![literal("a \u{201c}quote\u{201d} and \"escape\"")]
    );
    assert_eq!(ts_titles("test('caf\\u{e9} \\x41', f)"), vec![literal("caf\u{e9} A")]);
}

#[test]
fn tokenizer_reads_test_extend_aliases() {
    let source = r#"
const live = test.extend<{ external: HttpObserver }>({
  appArgs: async ({ workspaceSeed: _seed }, use) => { await use([]); },
});
live.use({ workspaceSeed: true });
live.describe("a describe title", () => {
  live("aliased title", async ({ aiden }) => {});
});
live.slow();
live("second aliased title", async ({ aiden }) => {});
const mock = test.extend({ x: 1 });
mock(
  "multi-line alias",
  async () => {},
);
"#;
    assert_eq!(
        ts_titles(source),
        vec![literal("aliased title"), literal("second aliased title"), literal("multi-line alias")]
    );
}

#[test]
fn a_consistent_ledger_passes() {
    let fixture = Fixture::new("ledger");
    let problems = check(&fixture, &CheckOptions::default());
    assert_eq!(errors(&problems), vec![]);
    assert!(problems.is_empty(), "{problems:?}");
    // The feature crate's port is discovered (master plan 7.3: features/ is scanned).
    let ctx = Context::load(&fixture.repo()).unwrap();
    assert!(ctx.rust.contains_key("rust/features/feat/tests/parity/view.rs"));
}

#[test]
fn unregistered_ts_files_warn_and_fail_under_strict() {
    let fixture = Fixture::new("ledger");
    fixture.write("main/new.test.ts", "test(\"x\", () => {});\n");
    fixture.git(&["add", "-A"]);
    let lenient = check(&fixture, &CheckOptions::default());
    assert!(lenient.iter().any(|p| p.severity == Severity::Warning && p.rule == "unregistered"));
    assert!(errors(&lenient).is_empty());
    let strict = check(&fixture, &CheckOptions { strict: true, ..CheckOptions::default() });
    assert!(has(&strict, "main/new.test.ts", "unregistered"));
}

#[test]
fn an_entry_must_name_a_tracked_file_unless_ts_removed() {
    let fixture = Fixture::new("ledger");
    fixture.git(&["rm", "-q", "--cached", "main/todo.test.ts"]);
    assert!(has(&check(&fixture, &CheckOptions::default()), "main/todo.test.ts", "untracked"));
    fixture.edit("rust/parity/entries/later-unassigned.json", "\"pending\"", "\"ts-removed\"");
    assert!(errors(&check(&fixture, &CheckOptions::default())).is_empty());
}

#[test]
fn a_port_of_a_test_from_a_newer_main_is_checked_until_the_checkout_has_the_file() {
    let fixture = Fixture::new("ledger");
    let shard = "rust/parity/entries/later-unassigned.json";
    let port = "rust/crates/demo/tests/parity/newer.rs";
    fixture.write(port, "//! port-of: main/newer.test.ts\n\n/// ts: x\n#[test]\nfn x() {}\n");
    let entry = |extra: &str| {
        format!(
            r#"[{{"ts":"main/newer.test.ts","area":"unassigned","spec":"docs/spec.md","kind":"unit","milestone":"later","status":"ts-ahead","rust":["{port}"]{extra}}}]"#
        )
    };
    let todo = fixture.read(shard);
    let with = |extra: &str| format!("{},{}", todo.trim_end().trim_end_matches(']'), &entry(extra)[1..]);
    fixture.write(shard, &with(""));
    let bare = check(&fixture, &CheckOptions::default());
    assert!(has(&bare, "main/newer.test.ts", "reason"));
    assert!(has(&bare, "main/newer.test.ts", "ported-against"));

    let said = r#","reason":"New in v2.","portedAgainst":{"commit":"abc","sha256":"0"}"#;
    fixture.write(shard, &with(said));
    assert_eq!(errors(&check(&fixture, &CheckOptions::default())), vec![]);
    let gate = CheckOptions { strict: true, milestone: Some("later".to_owned()) };
    assert!(!has(&check(&fixture, &gate), "main/newer.test.ts", "milestone"), "its milestone counts it as ported");
    assert_eq!(parity::sync(&fixture.repo()).unwrap().1, 0, "sync leaves it alone");

    fixture.write("main/newer.test.ts", "test(\"x\", () => {});\n");
    fixture.git(&["add", "-A"]);
    assert!(has(&check(&fixture, &CheckOptions::default()), "main/newer.test.ts", "ahead-tracked"));
}

#[test]
fn duplicate_entries_and_unlisted_shards_fail() {
    let fixture = Fixture::new("ledger");
    let todo = fixture.read("rust/parity/entries/later-unassigned.json");
    fixture.write("rust/parity/entries/extra.json", &todo);
    let problems = check(&fixture, &CheckOptions::default());
    assert!(has(&problems, "rust/parity/entries/extra.json", "unlisted-shard"));
    fixture.edit("rust/parity/tests.json", "\"later-unassigned\"", "\"later-unassigned\", \"extra\"");
    assert!(has(&check(&fixture, &CheckOptions::default()), "main/todo.test.ts", "duplicate-entry"));
}

#[test]
fn unknown_enum_values_and_missing_reasons_fail() {
    let fixture = Fixture::new("ledger");
    fixture.edit("rust/parity/entries/later-unassigned.json", "\"later\"", "\"v9\"");
    assert!(has(&check(&fixture, &CheckOptions::default()), "main/todo.test.ts", "schema"));
    fixture.edit("rust/parity/entries/later-unassigned.json", "\"v9\"", "\"n/a\"");
    fixture.edit("rust/parity/entries/later-unassigned.json", "\"pending\"", "\"not-applicable\"");
    let problems = check(&fixture, &CheckOptions::default());
    assert!(has(&problems, "main/todo.test.ts", "na-category"));
    assert!(has(&problems, "main/todo.test.ts", "reason"));
    fixture.edit(
        "rust/parity/entries/later-unassigned.json",
        "\"status\": \"not-applicable\"",
        "\"status\": \"not-applicable\", \"naCategory\": \"replaced\", \"reason\": \"moved\"",
    );
    assert!(has(&check(&fixture, &CheckOptions::default()), "main/todo.test.ts", "covered-by"));
}

#[test]
fn covered_by_ids_resolve_to_existing_test_functions() {
    let fixture = Fixture::new("ledger");
    fixture.edit(
        "rust/parity/entries/later-unassigned.json",
        "\"status\": \"pending\"",
        "\"status\": \"not-applicable\", \"naCategory\": \"replaced\", \"reason\": \"moved\", \"coveredBy\": [\"demo::math::rust_only_helper_test\"]",
    );
    fixture.edit("rust/parity/entries/later-unassigned.json", "\"later\"", "\"n/a\"");
    assert!(errors(&check(&fixture, &CheckOptions::default())).is_empty());
    fixture.edit("rust/parity/entries/later-unassigned.json", "rust_only_helper_test", "no_such_test");
    assert!(has(&check(&fixture, &CheckOptions::default()), "main/todo.test.ts", "covered-by"));
}

#[test]
fn a_ported_entry_covers_every_title_or_excludes_it() {
    let fixture = Fixture::new("ledger");
    let file = "rust/crates/demo/tests/parity/math.rs";
    fixture.edit(file, "/// ts: adds numbers\n", "");
    let problems = check(&fixture, &CheckOptions::default());
    assert!(has(&problems, "main/math.test.ts", "missing-title"));
    fixture.edit(
        "rust/parity/entries/foundation.json",
        "\"status\": \"ported\",\n    \"rust\": [\n      \"rust/crates/demo",
        "\"status\": \"ported\",\n    \"excludedCases\": [{\"title\": \"adds numbers\", \"reason\": \"later\", \"milestone\": \"v0.2\"}],\n    \"rust\": [\n      \"rust/crates/demo",
    );
    assert!(errors(&check(&fixture, &CheckOptions::default())).is_empty());
    // An exclusion of a title the TS file no longer has is stale.
    fixture.edit("rust/parity/entries/foundation.json", "\"title\": \"adds numbers\"", "\"title\": \"gone\"");
    assert!(has(&check(&fixture, &CheckOptions::default()), "main/math.test.ts", "stale-exclusion"));
}

#[test]
fn a_case_level_not_applicable_exclusion_needs_a_known_category_and_passes_its_milestone_gate() {
    let v01 = CheckOptions { milestone: Some("v0.1".to_owned()), ..CheckOptions::default() };
    for category in ["electron-source-grep", "js-runtime-only", "build-tooling", "removed-feature"] {
        let fixture = Fixture::new("ledger");
        fixture.edit("rust/crates/demo/tests/parity/math.rs", "/// ts: adds numbers\n", "");
        fixture.edit(
            "rust/parity/entries/foundation.json",
            "\"status\": \"ported\",\n    \"rust\": [\n      \"rust/crates/demo",
            &format!(
                "\"status\": \"ported\",\n    \"excludedCases\": [{{\"title\": \"adds numbers\", \"reason\": \"TS-only\", \"milestone\": \"n/a\", \"naCategory\": \"{category}\"}}],\n    \"rust\": [\n      \"rust/crates/demo"
            ),
        );
        assert!(errors(&check(&fixture, &v01)).is_empty(), "{category}");
        // The category is what makes the exclusion acceptable: n/a without one fails the gate.
        fixture.edit("rust/parity/entries/foundation.json", &format!(", \"naCategory\": \"{category}\""), "");
        assert!(has(&check(&fixture, &v01), "main/math.test.ts", "exclusion"), "{category}");
    }
    // An unknown case category (for example "too-big") is a schema error, not an escape hatch.
    let fixture = Fixture::new("ledger");
    fixture.edit("rust/crates/demo/tests/parity/math.rs", "/// ts: adds numbers\n", "");
    fixture.edit(
        "rust/parity/entries/foundation.json",
        "\"status\": \"ported\",\n    \"rust\": [\n      \"rust/crates/demo",
        "\"status\": \"ported\",\n    \"excludedCases\": [{\"title\": \"adds numbers\", \"reason\": \"big\", \"milestone\": \"n/a\", \"naCategory\": \"too-big\"}],\n    \"rust\": [\n      \"rust/crates/demo",
    );
    assert!(has(&check(&fixture, &v01), "main/math.test.ts", "schema"));
}

#[test]
fn a_replaced_case_must_name_an_existing_rust_test() {
    let v01 = CheckOptions { milestone: Some("v0.1".to_owned()), ..CheckOptions::default() };
    let fixture = Fixture::new("ledger");
    fixture.edit("rust/crates/demo/tests/parity/math.rs", "/// ts: adds numbers\n", "");
    fixture.edit(
        "rust/parity/entries/foundation.json",
        "\"status\": \"ported\",\n    \"rust\": [\n      \"rust/crates/demo",
        "\"status\": \"ported\",\n    \"excludedCases\": [{\"title\": \"adds numbers\", \"reason\": \"another case's port proves it\", \"milestone\": \"n/a\", \"naCategory\": \"replaced\"}],\n    \"rust\": [\n      \"rust/crates/demo",
    );
    assert!(has(&check(&fixture, &v01), "main/math.test.ts", "covered-by"));
    fixture.edit(
        "rust/parity/entries/foundation.json",
        "\"naCategory\": \"replaced\"",
        "\"naCategory\": \"replaced\", \"coveredBy\": [\"demo::math::rust_only_helper_test\"]",
    );
    assert!(errors(&check(&fixture, &v01)).is_empty());
    fixture.edit("rust/parity/entries/foundation.json", "rust_only_helper_test", "no_such_test");
    assert!(has(&check(&fixture, &v01), "main/math.test.ts", "covered-by"));
}

#[test]
fn a_renamed_ts_title_fails_with_both_names() {
    let fixture = Fixture::new("ledger");
    fixture.edit("main/math.test.ts", "test(\"adds numbers\"", "test(\"adds two numbers\"");
    let problems = check(&fixture, &CheckOptions::default());
    let renamed: Vec<&Problem> = problems.iter().filter(|p| p.rule == "renamed-title").collect();
    assert_eq!(renamed.len(), 1);
    assert!(renamed[0].detail.contains("adds numbers"));
    assert!(has(&problems, "main/math.test.ts", "missing-title"));
}

#[test]
fn port_headers_and_ledger_rust_lists_agree() {
    let fixture = Fixture::new("ledger");
    fixture.edit(
        "rust/crates/demo/tests/parity/math.rs",
        "//! port-of: main/math.test.ts",
        "//! port-of: main/todo.test.ts",
    );
    let problems = check(&fixture, &CheckOptions::default());
    assert!(has(&problems, "main/math.test.ts", "port-of-header"));
    assert!(has(&problems, "main/todo.test.ts", "pending-with-port"));

    let fixture = Fixture::new("ledger");
    fixture.write("rust/crates/demo/tests/parity/orphan.rs", "//! port-of: main/unknown.test.ts\n");
    assert!(has(&check(&fixture, &CheckOptions::default()), "rust/crates/demo/tests/parity/orphan.rs", "orphan-port"));

    let fixture = Fixture::new("ledger");
    fixture.write("rust/crates/demo/tests/parity/extra.rs", "//! port-of: main/math.test.ts\n");
    assert!(has(
        &check(&fixture, &CheckOptions::default()),
        "rust/crates/demo/tests/parity/extra.rs",
        "port-not-listed"
    ));
}

#[test]
fn a_ts_title_must_label_a_test_function() {
    let fixture = Fixture::new("ledger");
    fixture.edit("rust/features/feat/tests/parity/view.rs", "#[test]\n", "");
    assert!(has(
        &check(&fixture, &CheckOptions::default()),
        "rust/features/feat/tests/parity/view.rs",
        "ts-title-not-on-test"
    ));
}

#[test]
fn duplicate_ts_titles_fail_for_ported_files() {
    let fixture = Fixture::new("ledger");
    fixture.edit("renderer/view.test.tsx", "});\n});", "});\n  test(\"shows the view\", async () => {});\n});");
    assert!(has(&check(&fixture, &CheckOptions::default()), "renderer/view.test.tsx", "duplicate-ts-title"));
}

#[test]
fn template_titles_in_separate_loops_are_not_duplicates() {
    let fixture = Fixture::new("ledger");
    let loops = "for (const code of [\"a\"]) {\n  test(`${code} retries`, async () => {});\n}\n\
                 for (const code of [\"b\"]) {\n  test(`${code} retries`, async () => {});\n}\n});";
    fixture.edit("renderer/view.test.tsx", "});\n});", &format!("}});\n{loops}"));
    assert!(!has(&check(&fixture, &CheckOptions::default()), "renderer/view.test.tsx", "duplicate-ts-title"));
}

#[test]
fn strict_mode_reports_ports_whose_ts_file_changed() {
    let fixture = Fixture::new("ledger");
    fixture.edit("main/math.test.ts", "assert.equal(1 + 1, 2);", "assert.equal(2 + 2, 4);");
    assert!(errors(&check(&fixture, &CheckOptions::default())).is_empty());
    let strict = check(&fixture, &CheckOptions { strict: true, ..CheckOptions::default() });
    assert!(has(&strict, "main/math.test.ts", "stale-port"));
    let report = parity::report(&Context::load(&fixture.repo()).unwrap());
    assert_eq!(report.stale, vec!["main/math.test.ts".to_owned()]);
}

#[test]
fn milestone_mode_needs_every_entry_ported_and_no_self_exclusions() {
    let fixture = Fixture::new("ledger");
    let v01 = CheckOptions { milestone: Some("v0.1".to_owned()), ..CheckOptions::default() };
    assert!(errors(&check(&fixture, &v01)).is_empty());
    fixture.edit(
        "rust/parity/entries/foundation.json",
        "\"status\": \"ported\",\n    \"rust\": [\n      \"rust/features",
        "\"status\": \"ported\",\n    \"excludedCases\": [{\"title\": \"shows the view\", \"reason\": \"soon\", \"milestone\": \"v0.1\"}],\n    \"rust\": [\n      \"rust/features",
    );
    assert!(has(&check(&fixture, &v01), "renderer/view.test.tsx", "milestone"));
    fixture.edit("rust/parity/entries/later-unassigned.json", "\"later\"", "\"v0.1\"");
    assert!(has(&check(&fixture, &v01), "main/todo.test.ts", "milestone"));
}

#[test]
fn the_ci_gate_passes_when_every_milestone_entry_is_ported() {
    let fixture = Fixture::new("ledger");
    let ctx = Context::load(&fixture.repo()).unwrap();
    assert_eq!(parity::milestone_gate(&ctx, "v0.1"), Ok(()));
}

#[test]
fn the_ci_gate_fails_on_a_pending_milestone_entry() {
    let fixture = Fixture::new("ledger");
    fixture.edit("rust/parity/entries/later-unassigned.json", "\"later\"", "\"v0.1\"");
    let ctx = Context::load(&fixture.repo()).unwrap();
    let errors = parity::milestone_gate(&ctx, "v0.1").expect_err("a pending v0.1 entry fails the gate");
    assert_eq!(
        errors.iter().map(|p| (p.path.as_str(), p.rule)).collect::<Vec<_>>(),
        [("main/todo.test.ts", "milestone")]
    );
    assert!(errors.iter().all(|p| p.severity == Severity::Error));
    // Another milestone's gate is unaffected.
    assert_eq!(parity::milestone_gate(&ctx, "v0.2"), Ok(()));
}

#[test]
fn the_ci_gate_fails_on_a_case_excluded_to_the_milestone_itself() {
    let fixture = Fixture::new("ledger");
    fixture.edit(
        "rust/parity/entries/foundation.json",
        "\"status\": \"ported\",\n    \"rust\": [\n      \"rust/features",
        "\"status\": \"ported\",\n    \"excludedCases\": [{\"title\": \"shows the view\", \"reason\": \"soon\", \"milestone\": \"v0.1\"}],\n    \"rust\": [\n      \"rust/features",
    );
    let ctx = Context::load(&fixture.repo()).unwrap();
    let errors = parity::milestone_gate(&ctx, "v0.1").expect_err("a self-exclusion fails the gate");
    assert!(errors.iter().any(|p| p.path == "renderer/view.test.tsx" && p.rule == "milestone"), "{errors:?}");
}

#[test]
fn the_ci_gate_fails_on_an_earlier_entry_case_deferred_to_the_milestone() {
    let fixture = Fixture::new("ledger");
    fixture.edit(
        "rust/parity/entries/foundation.json",
        "\"status\": \"ported\",\n    \"rust\": [\n      \"rust/features",
        "\"status\": \"ported\",\n    \"excludedCases\": [{\"title\": \"shows the view\", \"reason\": \"soon\", \"milestone\": \"v0.2\"}],\n    \"rust\": [\n      \"rust/features",
    );
    let ctx = Context::load(&fixture.repo()).unwrap();
    assert_eq!(parity::milestone_gate(&ctx, "v0.1"), Ok(()), "a v0.2 deferral does not block v0.1");
    let errors = parity::milestone_gate(&ctx, "v0.2").expect_err("the v0.2 gate owns the deferred case");
    assert!(
        errors.iter().any(|p| p.path == "renderer/view.test.tsx" && p.detail.contains("due by v0.2")),
        "{errors:?}"
    );
    assert_eq!(parity::milestone_gate(&ctx, "v0.3").map_err(|e| !e.is_empty()), Err(true), "later gates still owe it");
}

#[test]
fn the_ci_gate_rejects_an_unknown_milestone() {
    let fixture = Fixture::new("ledger");
    let ctx = Context::load(&fixture.repo()).unwrap();
    let errors = parity::milestone_gate(&ctx, "v9").expect_err("unknown milestone");
    assert_eq!(errors.len(), 1);
    assert!(errors[0].detail.contains("unknown milestone `v9`"));
}

#[test]
fn the_ci_gate_summary_prints_the_count_and_the_first_errors() {
    let errors: Vec<Problem> = (0..60)
        .map(|i| Problem {
            severity: Severity::Error,
            path: format!("main/f{i:02}.test.ts"),
            rule: "milestone",
            detail: "v0.1 entry is `pending`".to_owned(),
        })
        .collect();
    let summary = parity::gate_summary("v0.1", &errors, 50);
    let lines: Vec<&str> = summary.lines().collect();
    assert_eq!(lines[0], "milestone gate v0.1: NOT MET, 60 errors");
    assert_eq!(lines[1], "error: main/f00.test.ts: milestone: v0.1 entry is `pending`");
    assert_eq!(lines[50], "error: main/f49.test.ts: milestone: v0.1 entry is `pending`");
    assert_eq!(lines[51], "... and 10 more");
    assert_eq!(lines[52], "run `cargo xtask parity check --milestone v0.1` for the full list");
    assert_eq!(lines.len(), 53);
    let short = parity::gate_summary("v0.1", &errors[..2], 50);
    assert_eq!(short.lines().count(), 4, "no `more` line when everything is printed: {short}");
}

#[test]
fn verify_requires_every_ported_test_to_run_and_pass() {
    let fixture = Fixture::new("ledger");
    let ctx = Context::load(&fixture.repo()).unwrap();
    let passing = r#"<testsuites><testsuite name="demo::parity">
<testcase name="math::adds_numbers" classname="demo::parity"/>
<testcase name="math::a_title_on_its_own_line" classname="demo::parity"/>
<testcase name="math::runs_in_mode_mode" classname="demo::parity"/>
</testsuite><testsuite name="aiden-feature-feat::parity">
<testcase name="view::shows_the_view" classname="aiden-feature-feat::parity"/>
</testsuite></testsuites>"#;
    assert_eq!(parity::verify(&ctx, passing), vec![]);
    let skipped = passing.replace(
        r#"<testcase name="math::a_title_on_its_own_line" classname="demo::parity"/>"#,
        r#"<testcase name="math::a_title_on_its_own_line" classname="demo::parity"><skipped/></testcase>"#,
    );
    let problems = parity::verify(&ctx, &skipped);
    assert_eq!(problems.iter().map(|p| p.rule).collect::<Vec<_>>(), ["verify-skipped"]);
    let missing =
        passing.replace(r#"<testcase name="view::shows_the_view" classname="aiden-feature-feat::parity"/>"#, "");
    let problems = parity::verify(&ctx, &missing);
    assert_eq!(problems.iter().map(|p| p.rule).collect::<Vec<_>>(), ["verify-missing"]);
    let failed = passing.replace(
        r#"<testcase name="math::adds_numbers" classname="demo::parity"/>"#,
        r#"<testcase name="math::adds_numbers" classname="demo::parity"><failure message="x"/></testcase>"#,
    );
    assert_eq!(parity::verify(&ctx, &failed).iter().map(|p| p.rule).collect::<Vec<_>>(), ["verify-failed"]);
}

#[test]
fn sync_adds_new_files_and_marks_deleted_ones() {
    let fixture = Fixture::new("ledger");
    fixture.write("renderer/components/sidebar-new.test.tsx", "test(\"x\", () => {});\n");
    fixture.write("docs/plans/rust-rune-port/shell.md", "# Shell\n");
    fixture.git(&["add", "-A"]);
    fixture.git(&["rm", "-q", "-f", "main/todo.test.ts"]);
    let (added, removed) = parity::sync(&fixture.repo()).unwrap();
    assert_eq!((added, removed), (1, 1));
    let ctx = Context::load(&fixture.repo()).unwrap();
    let new = ctx.ledger.entries().find(|(_, e)| e.ts == "renderer/components/sidebar-new.test.tsx").unwrap();
    assert_eq!((new.0, new.1.status.as_str(), new.1.area.as_str()), ("later-shell", "pending", "shell"));
    let gone = ctx.ledger.entries().find(|(_, e)| e.ts == "main/todo.test.ts").unwrap();
    assert_eq!(gone.1.status, "ts-removed");
    assert!(errors(&parity::check(&ctx, &CheckOptions::default())).is_empty());
}

#[test]
fn report_counts_files_and_cases_per_area_and_milestone() {
    let fixture = Fixture::new("ledger");
    let report = parity::report(&Context::load(&fixture.repo()).unwrap());
    assert_eq!(report.entries, 3);
    assert_eq!(report.by_milestone.get("v0.1"), Some(&2));
    let v01 = report.rows.iter().find(|r| r.milestone == "v0.1").unwrap();
    assert_eq!((v01.files, v01.cases, v01.ported_cases), (2, 4, 4));
    assert!(parity::render_report(&report, true).contains("| unassigned | v0.1 | 2 |"));
}
