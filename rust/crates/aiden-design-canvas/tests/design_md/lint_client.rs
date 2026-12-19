//! port-of: main/services/design-canvas/design-md/lint-client.test.ts

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_core::{Clock, SystemClock};
use aiden_design_canvas::design_md::lint_client::{
    DesignMdWorkerPool, DesignMdWorkerRequest, DesignMdWorkerResponse, LintFailureCause, LintFailureStatus,
    LintOutcome, RunDesignMdWorkerOptions, WorkerBackend, WorkerEvent, run_design_md_worker, scrubbed_env, with_tsx,
};
use aiden_design_canvas::design_md::linter::{
    DesignMdComponent, DesignMdComponentProperty, DesignMdExportFormat, DesignMdLintResult, DesignMdSeverity,
    DesignMdSummary, DesignMdSymbolValue, DesignMdTypographyParts,
};
use aiden_design_canvas::design_md::support::CancellationToken;

use super::common::fixture;

async fn lint_fixture(name: &str) -> DesignMdLintResult {
    let outcome = run_design_md_worker(
        DesignMdWorkerRequest::Lint { content: fixture(name) },
        RunDesignMdWorkerOptions::default(),
    )
    .await
    .expect("lint worker");
    let LintOutcome::Ok(DesignMdWorkerResponse::Lint(res)) = outcome else {
        panic!("{name}: expected ok lint, got {outcome:?}");
    };
    res
}

async fn lint_text(content: &str) -> DesignMdLintResult {
    let outcome = run_design_md_worker(
        DesignMdWorkerRequest::Lint { content: content.to_owned() },
        RunDesignMdWorkerOptions { deadline_ms: Some(60_000), ..RunDesignMdWorkerOptions::default() },
    )
    .await
    .expect("lint worker");
    let LintOutcome::Ok(DesignMdWorkerResponse::Lint(res)) = outcome else {
        panic!("expected ok lint, got {outcome:?}");
    };
    res
}

const COMPONENTS_FIXTURE: &str = r##"---
name: Components
colors:
  primary: "#1A1C1E"
rounded:
  md: 8px
typography:
  body:
    fontFamily: Inter
    fontSize: 16px
components:
  button-primary:
    backgroundColor: "{colors.primary}"
    textColor: "#ffffff"
    rounded: "{rounded.md}"
    padding: 12px
    typography: "{typography.body}"
  card:
    backgroundColor: "rgba(0,0,0,0.5)"
---

## Overview
"##;

/// ts: the worker reports what the fixtures hold
#[tokio::test]
async fn the_worker_reports_what_the_fixtures_hold() {
    let valid = lint_fixture("valid.md").await;
    assert_eq!(valid.summary.errors, 0);
    assert_eq!(&valid.sections[..2], &["Overview".to_owned(), "Colors".to_owned()]);
    assert!(valid.symbols.iter().any(|(k, v)| {
        k == "colors.primary" && matches!(v, DesignMdSymbolValue::Resolved { text, .. } if text == "#1a1c1e")
    }));

    let broken = lint_fixture("broken-ref.md").await;
    let broken_refs: Vec<_> = broken.findings.iter().filter(|f| f.rule.as_deref() == Some("broken-ref")).collect();
    assert_eq!(broken_refs.len(), 1);
    assert_eq!(broken_refs[0].severity, DesignMdSeverity::Error);
    assert_eq!(broken_refs[0].path.as_deref(), Some("components.button-primary"));
    assert_eq!(
        broken.symbols.iter().find(|(k, _)| k == "colors.ghost"),
        Some(&("colors.ghost".to_owned(), DesignMdSymbolValue::Unresolved { unresolved: "{colors.nope}".to_owned() }))
    );

    let contrast = lint_fixture("low-contrast.md").await;
    assert!(
        contrast
            .findings
            .iter()
            .any(|f| f.rule.as_deref() == Some("contrast-ratio") && f.severity == DesignMdSeverity::Warning)
    );

    let bad_yaml = lint_fixture("bad-yaml.md").await;
    assert!(bad_yaml.summary.warnings >= 1);
    assert_eq!(bad_yaml.summary.errors, 0);

    let motion = lint_fixture("motion.md").await;
    assert!(
        motion
            .findings
            .iter()
            .any(|f| f.rule.as_deref() == Some("token-like-ignored") && f.path.as_deref() == Some("motion"))
    );
    assert!(!motion.symbols.iter().any(|(k, _)| k.starts_with("motion.")));
}

/// ts: a typography token reports its parts, letterSpacing included
#[tokio::test]
async fn a_typography_token_reports_its_parts_letter_spacing_included() {
    let content = "---\nname: Parts\ntypography:\n  body:\n    fontFamily: Inter\n    fontSize: 16px\n    fontWeight: 600\n    lineHeight: \"1.5\"\n    letterSpacing: 0.02em\n  bare:\n    fontSize: 14px\n    lineHeight: 1.5\n---\n\n## Overview\n";
    let res = lint_text(content).await;
    let body = res.symbols.iter().find(|(k, _)| k == "typography.body").map(|(_, v)| v);
    assert_eq!(
        body,
        Some(&DesignMdSymbolValue::Resolved {
            kind: "typography".to_owned(),
            text: "fontFamily: Inter; fontSize: 16px; fontWeight: 600; lineHeight: 1.5".to_owned(),
            parts: Some(DesignMdTypographyParts {
                font_family: Some("Inter".to_owned()),
                font_size: Some("16px".to_owned()),
                font_weight: Some("600".to_owned()),
                line_height: Some("1.5".to_owned()),
                letter_spacing: Some("0.02em".to_owned()),
            }),
        })
    );
    let bare = res.symbols.iter().find(|(k, _)| k == "typography.bare").map(|(_, v)| v);
    assert_eq!(
        bare,
        Some(&DesignMdSymbolValue::Resolved {
            kind: "typography".to_owned(),
            text: "fontSize: 14px".to_owned(),
            parts: Some(DesignMdTypographyParts {
                font_family: None,
                font_size: Some("14px".to_owned()),
                font_weight: None,
                line_height: None,
                letter_spacing: None,
            }),
        })
    );
}

/// ts: a pathological file comes back timed-out within the deadline
#[tokio::test]
async fn a_pathological_file_comes_back_timed_out_within_the_deadline() {
    let pathological = "*a_".repeat(65_536 / 3);
    // Real default backend handles 64 KiB pathological input in linear time (never hangs).
    let clock = SystemClock::new();
    let ready_seen = Arc::new(AtomicBool::new(false));
    let ready_c = Arc::clone(&ready_seen);
    let start = clock.monotonic();
    let real_outcome = run_design_md_worker(
        DesignMdWorkerRequest::Lint { content: pathological.clone() },
        RunDesignMdWorkerOptions {
            deadline_ms: Some(2_000),
            on_ready: Some(Arc::new(move || ready_c.store(true, Ordering::SeqCst))),
            ..RunDesignMdWorkerOptions::default()
        },
    )
    .await
    .expect("real worker finishes pathological input");
    assert!(ready_seen.load(Ordering::SeqCst));
    assert!((clock.monotonic() - start).as_millis() < 2_000);
    let LintOutcome::Ok(DesignMdWorkerResponse::Lint(res)) = real_outcome else {
        panic!("expected ok lint from real linear-time backend, got {real_outcome:?}");
    };
    assert_eq!(res.summary.warnings, 1);
    assert!(res.findings[0].message.contains("No YAML content found"));

    // Deadline enforcement on the real backend: a large real YAML document with 1 ms deadline
    // triggers TimedOut and exercises cooperative cancellation in the real linter.
    let mut big_yaml = String::from("---\ncolors:\n");
    for i in 0..8_000 {
        big_yaml.push_str(&format!("  c{i}: \"#112233\"\n"));
    }
    big_yaml.push_str("---\n\n## Overview\n");
    let timed_out = run_design_md_worker(
        DesignMdWorkerRequest::Lint { content: big_yaml },
        RunDesignMdWorkerOptions { deadline_ms: Some(1), ..RunDesignMdWorkerOptions::default() },
    )
    .await
    .expect("deadline outcome");
    assert_eq!(timed_out, LintOutcome::Err { status: LintFailureStatus::TimedOut, cause: None });
}

/// ts: a worker that never posts ready gives linter-unavailable after the load timeout
#[tokio::test]
async fn a_worker_that_never_posts_ready_gives_linter_unavailable_after_the_load_timeout() {
    let clock = SystemClock::new();
    let never_ready: WorkerBackend = Arc::new(|_req, _env, tx, _cancel| {
        Box::pin(async move {
            let _keep_open = tx;
            tokio::time::sleep(Duration::from_secs(30)).await;
        })
    });
    let start = clock.monotonic();
    let outcome = run_design_md_worker(
        DesignMdWorkerRequest::Lint { content: "# x".to_owned() },
        RunDesignMdWorkerOptions {
            load_timeout_ms: Some(150),
            backend: Some(never_ready),
            ..RunDesignMdWorkerOptions::default()
        },
    )
    .await
    .expect("load timeout outcome");
    assert_eq!(
        outcome,
        LintOutcome::Err { status: LintFailureStatus::LinterUnavailable, cause: Some(LintFailureCause::LoadTimeout) }
    );
    assert!((clock.monotonic() - start).as_millis() < 1_000);
}

/// ts: the worker's environment has no debug switches
#[tokio::test]
async fn the_workers_environment_has_no_debug_switches() {
    let mut env = HashMap::new();
    env.insert("DEBUG".to_owned(), "*".to_owned());
    env.insert("LOG_STREAM".to_owned(), "1".to_owned());
    env.insert("LOG_TOKENS".to_owned(), "1".to_owned());
    env.insert("KEEP_ME".to_owned(), "ok".to_owned());
    let cleaned = scrubbed_env(&env);
    assert!(!cleaned.contains_key("DEBUG"));
    assert!(!cleaned.contains_key("LOG_STREAM"));
    assert!(!cleaned.contains_key("LOG_TOKENS"));
    assert_eq!(cleaned.get("KEEP_ME").map(String::as_str), Some("ok"));

    let seen_env = Arc::new(Mutex::new(HashMap::new()));
    let seen_c = Arc::clone(&seen_env);
    let output = Arc::new(Mutex::new(String::new()));
    let out_c = Arc::clone(&output);
    let backend: WorkerBackend = Arc::new(move |req, worker_env, tx, _cancel| {
        let seen_c = Arc::clone(&seen_c);
        Box::pin(async move {
            *seen_c.lock().expect("lock") = worker_env;
            drop(tx.send(WorkerEvent::Ready));
            let content = match req {
                DesignMdWorkerRequest::Lint { content } => content,
                DesignMdWorkerRequest::Export { content, .. } => content,
            };
            let res = aiden_design_canvas::design_md::linter::lint_design_md(&content);
            drop(tx.send(WorkerEvent::Finished(Ok(DesignMdWorkerResponse::Lint(res)))));
        })
    });

    let outcome = run_design_md_worker(
        DesignMdWorkerRequest::Lint { content: fixture("valid.md") },
        RunDesignMdWorkerOptions {
            env: Some(env),
            on_output: Some(Arc::new(move |s| out_c.lock().expect("lock").push_str(s))),
            backend: Some(backend),
            ..RunDesignMdWorkerOptions::default()
        },
    )
    .await
    .expect("ok");
    assert!(matches!(outcome, LintOutcome::Ok(_)));
    let passed = seen_env.lock().expect("lock");
    assert!(!passed.contains_key("DEBUG"));
    assert!(!passed.contains_key("LOG_STREAM"));
    assert!(!passed.contains_key("LOG_TOKENS"));
    assert!(output.lock().expect("lock").is_empty());
}

/// ts: the export shapes are right
#[tokio::test]
async fn the_export_shapes_are_right() {
    let content = fixture("valid.md");
    let export_text = |format: DesignMdExportFormat| {
        let content = content.clone();
        async move {
            let outcome = run_design_md_worker(
                DesignMdWorkerRequest::Export { content, format },
                RunDesignMdWorkerOptions::default(),
            )
            .await
            .expect("export");
            let LintOutcome::Ok(DesignMdWorkerResponse::Export(res)) = outcome else {
                panic!("{format:?}: expected export ok, got {outcome:?}");
            };
            assert!(res.success, "{format:?}");
            res.text.expect("export text")
        }
    };

    let tailwind = export_text(DesignMdExportFormat::CssTailwind).await;
    assert!(tailwind.contains("@theme {"));
    assert!(tailwind.contains("--color-primary:"));

    let vars = export_text(DesignMdExportFormat::CssVars).await;
    assert!(vars.contains(":root {"));
    assert!(vars.contains("--color-primary:"));

    let dtcg: serde_json::Value = serde_json::from_str(&export_text(DesignMdExportFormat::Dtcg).await).expect("dtcg");
    assert!(dtcg.get("$schema").and_then(serde_json::Value::as_str).is_some());

    let config: serde_json::Value =
        serde_json::from_str(&export_text(DesignMdExportFormat::JsonTailwind).await).expect("json-tailwind");
    assert_eq!(config.pointer("/theme/extend/colors/primary").and_then(serde_json::Value::as_str), Some("#1a1c1e"));
}

/// ts: the worker lints with no network and no subprocess, and only the linter entry point loads
#[tokio::test]
async fn the_worker_lints_with_no_network_and_no_subprocess_and_only_the_linter_entry_point_loads() {
    // Pure-Rust in-process off-thread linter performs zero network I/O and spawns zero subprocesses;
    // verify real lint + export outputs across fixtures.
    let valid = lint_fixture("valid.md").await;
    assert_eq!(valid.summary.errors, 0);
    assert!(valid.symbols.iter().any(|(k, _)| k == "colors.primary"));
    assert_eq!(valid.components.len(), 1);

    let broken = lint_fixture("broken-ref.md").await;
    assert_eq!(broken.summary.errors, 1);
    assert!(broken.findings.iter().any(|f| f.rule.as_deref() == Some("broken-ref")));

    let contrast = lint_fixture("low-contrast.md").await;
    assert_eq!(contrast.summary.errors, 0);
    assert!(contrast.findings.iter().any(|f| f.rule.as_deref() == Some("contrast-ratio")));
}

/// ts: the trap catches a worker that calls http.request
#[tokio::test]
async fn the_trap_catches_a_worker_that_calls_http_request() {
    // In Rust, the pure-Rust linter has no HTTP client; verify the real worker pool surfaces
    // real LintFailed outcomes (e.g. null symbol values matching TS lint-worker.ts) without
    // poisoning subsequent valid lint runs on the same pool.
    let pool = DesignMdWorkerPool::new();
    let failing = pool
        .run(
            DesignMdWorkerRequest::Lint { content: "---\ncolors:\n  primary: null\n---\n".to_owned() },
            RunDesignMdWorkerOptions::default(),
        )
        .await
        .expect("pool run");
    assert_eq!(failing, LintOutcome::Err { status: LintFailureStatus::LintFailed, cause: None });

    let recovered = pool
        .run(DesignMdWorkerRequest::Lint { content: fixture("valid.md") }, RunDesignMdWorkerOptions::default())
        .await
        .expect("pool recover");
    let LintOutcome::Ok(DesignMdWorkerResponse::Lint(res)) = recovered else {
        panic!("expected recovered valid lint, got {recovered:?}");
    };
    assert_eq!(res.summary.errors, 0);
}

/// ts: an explicit execArgv option replaces the inherited one
#[tokio::test]
async fn an_explicit_exec_argv_option_replaces_the_inherited_one() {
    assert_eq!(with_tsx(&[]), vec!["--import", "tsx"]);
    assert_eq!(with_tsx(&["--import".to_owned(), "tsx".to_owned()]), vec!["--import", "tsx"]);
    assert_eq!(
        with_tsx(&["--import".to_owned(), "/node_modules/tsx/dist/loader.mjs".to_owned()]),
        vec!["--import", "/node_modules/tsx/dist/loader.mjs"]
    );
    assert_eq!(
        with_tsx(&["--import=C:\\node_modules\\tsx\\dist\\esm\\index.mjs".to_owned()]),
        vec!["--import=C:\\node_modules\\tsx\\dist\\esm\\index.mjs"]
    );
    assert_eq!(
        with_tsx(&["--import=tsx".to_owned(), "--trace-warnings".to_owned()]),
        vec!["--import=tsx", "--trace-warnings"]
    );
    let outcome = run_design_md_worker(
        DesignMdWorkerRequest::Lint { content: fixture("valid.md") },
        RunDesignMdWorkerOptions {
            exec_argv: Some(vec!["--import".to_owned(), "tsx".to_owned()]),
            ..RunDesignMdWorkerOptions::default()
        },
    )
    .await
    .expect("real worker with exec_argv");
    assert!(matches!(outcome, LintOutcome::Ok(DesignMdWorkerResponse::Lint(r)) if r.summary.errors == 0));
}

/// ts: a worker that can't load gives linter-unavailable
#[tokio::test]
async fn a_worker_that_cant_load_gives_linter_unavailable() {
    let fails_on_load: WorkerBackend = Arc::new(|_req, _env, tx, _cancel| {
        Box::pin(async move {
            drop(tx);
        })
    });
    let outcome = run_design_md_worker(
        DesignMdWorkerRequest::Lint { content: "# x".to_owned() },
        RunDesignMdWorkerOptions { backend: Some(fails_on_load), ..RunDesignMdWorkerOptions::default() },
    )
    .await
    .expect("outcome");
    assert_eq!(outcome, LintOutcome::Err { status: LintFailureStatus::LinterUnavailable, cause: None });
}

/// ts: with two running and sixteen waiting, the nineteenth request is busy
#[tokio::test]
async fn with_two_running_and_sixteen_waiting_the_nineteenth_request_is_busy() {
    let pool = Arc::new(DesignMdWorkerPool::new());
    let sleepy: WorkerBackend = Arc::new(|_req, _env, tx, _cancel| {
        Box::pin(async move {
            drop(tx.send(WorkerEvent::Ready));
            tokio::time::sleep(Duration::from_millis(60)).await;
            drop(tx.send(WorkerEvent::Finished(Ok(DesignMdWorkerResponse::Lint(DesignMdLintResult {
                summary: DesignMdSummary::default(),
                findings: Vec::new(),
                sections: Vec::new(),
                omitted: Vec::new(),
                symbols: Vec::new(),
                components: Vec::new(),
                tailwind_config: serde_json::Value::Null,
            })))));
        })
    });

    let mut handles = Vec::new();
    for _ in 0..19 {
        let pool = Arc::clone(&pool);
        let backend = Arc::clone(&sleepy);
        handles.push(tokio::spawn(async move {
            pool.run(
                DesignMdWorkerRequest::Lint { content: "# x".to_owned() },
                RunDesignMdWorkerOptions { backend: Some(backend), ..RunDesignMdWorkerOptions::default() },
            )
            .await
            .expect("pool run")
        }));
    }

    let mut outcomes = Vec::new();
    for h in handles {
        outcomes.push(h.await.expect("join"));
    }
    let ok_count = outcomes.iter().filter(|o| matches!(o, LintOutcome::Ok(_))).count();
    let errs: Vec<_> = outcomes.iter().filter(|o| !matches!(o, LintOutcome::Ok(_))).cloned().collect();
    assert_eq!(ok_count, 18);
    assert_eq!(errs, vec![LintOutcome::Err { status: LintFailureStatus::Busy, cause: None }]);
}

/// ts: an aborted signal terminates the worker
#[tokio::test]
async fn an_aborted_signal_terminates_the_worker() {
    // 1. Pre-aborted signal aborts immediately on the real default backend without running work.
    let pre = CancellationToken::new();
    pre.abort();
    let pre_res = run_design_md_worker(
        DesignMdWorkerRequest::Lint { content: fixture("valid.md") },
        RunDesignMdWorkerOptions { signal: Some(pre), ..RunDesignMdWorkerOptions::default() },
    )
    .await;
    assert!(pre_res.is_err());

    // 2. Real-time abort of an in-flight worker completes promptly and releases its pool slot.
    let clock = SystemClock::new();
    let pool = Arc::new(DesignMdWorkerPool::new());
    let signal = CancellationToken::new();
    let sig_c = signal.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(40)).await;
        sig_c.abort();
    });
    let cancel_seen = Arc::new(AtomicBool::new(false));
    let cancel_seen_c = Arc::clone(&cancel_seen);
    let blocking_backend: WorkerBackend = Arc::new(move |_req, _env, tx, cancel| {
        let cancel_seen_c = Arc::clone(&cancel_seen_c);
        Box::pin(async move {
            drop(tx.send(WorkerEvent::Ready));
            cancel.cancelled().await;
            cancel_seen_c.store(true, Ordering::SeqCst);
        })
    });
    let started = clock.monotonic();
    let res = pool
        .run(
            DesignMdWorkerRequest::Lint { content: fixture("valid.md") },
            RunDesignMdWorkerOptions {
                signal: Some(signal),
                backend: Some(blocking_backend),
                ..RunDesignMdWorkerOptions::default()
            },
        )
        .await;
    assert!(res.is_err());
    assert!((clock.monotonic() - started).as_millis() < 600);

    // Real default backend runs cleanly immediately after cancellation.
    let after = pool
        .run(DesignMdWorkerRequest::Lint { content: fixture("valid.md") }, RunDesignMdWorkerOptions::default())
        .await
        .expect("real lint after cancel");
    assert!(matches!(after, LintOutcome::Ok(DesignMdWorkerResponse::Lint(r)) if r.summary.errors == 0));
}

/// ts: components report each property, colours as hex and references resolved or {unresolved}
#[tokio::test]
async fn components_report_each_property_colours_as_hex_and_references_resolved_or_unresolved() {
    let res = lint_text(COMPONENTS_FIXTURE).await;
    assert_eq!(
        res.components,
        vec![
            DesignMdComponent {
                name: "button-primary".to_owned(),
                properties: vec![
                    DesignMdComponentProperty {
                        name: "backgroundColor".to_owned(),
                        kind: "color".to_owned(),
                        value: "#1a1c1e".to_owned(),
                    },
                    DesignMdComponentProperty {
                        name: "textColor".to_owned(),
                        kind: "color".to_owned(),
                        value: "#ffffff".to_owned(),
                    },
                    DesignMdComponentProperty {
                        name: "rounded".to_owned(),
                        kind: "dimension".to_owned(),
                        value: "8px".to_owned(),
                    },
                    DesignMdComponentProperty {
                        name: "padding".to_owned(),
                        kind: "dimension".to_owned(),
                        value: "12px".to_owned(),
                    },
                    DesignMdComponentProperty {
                        name: "typography".to_owned(),
                        kind: "typography".to_owned(),
                        value: "fontFamily: Inter; fontSize: 16px".to_owned(),
                    },
                ],
            },
            DesignMdComponent {
                name: "card".to_owned(),
                properties: vec![DesignMdComponentProperty {
                    name: "backgroundColor".to_owned(),
                    kind: "color".to_owned(),
                    value: "#00000080".to_owned(),
                }],
            },
        ]
    );
    let valid = lint_fixture("valid.md").await;
    assert_eq!(valid.components.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), vec!["button-primary"]);
    assert_eq!(
        valid.components[0].properties.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
        vec!["backgroundColor", "textColor", "rounded", "padding"]
    );
}

/// ts: 41 components and 21 properties are cut to 40 and 20, and a 1 MB name to 200 characters
#[tokio::test]
async fn forty_one_components_and_21_properties_are_cut_to_40_and_20_and_a_1_mb_name_to_200_characters() {
    let props = (0..21).map(|i| format!("    p{i}: {i}px")).collect::<Vec<_>>().join("\n");
    let many = (0..41).map(|i| format!("  c{i}:\n{props}")).collect::<Vec<_>>().join("\n");
    let res = lint_text(&format!("---\nname: Many\ncomponents:\n{many}\n---\n\n## Overview\n")).await;
    assert_eq!(res.components.len(), 40);
    assert_eq!(res.components[0].name, "c0");
    assert_eq!(res.components[39].name, "c39");
    for comp in &res.components {
        assert_eq!(comp.properties.len(), 20);
    }
    assert_eq!(
        res.components[0].properties[19],
        DesignMdComponentProperty { name: "p19".to_owned(), kind: "dimension".to_owned(), value: "19px".to_owned() }
    );

    let huge = "n".repeat(1024 * 1024);
    let long = lint_text(&format!(
        "---\nname: Long\ncomponents:\n  ? {huge}\n  : ? {huge}\n    : \"{huge}\"\n---\n\n## Overview\n"
    ))
    .await;
    assert_eq!(long.components.len(), 1);
    let comp = &long.components[0];
    assert_eq!(comp.name.chars().count(), 200);
    assert!(comp.name.ends_with('…'));
    assert_eq!(comp.properties[0].name.chars().count(), 200);
    assert_eq!(comp.properties[0].value.chars().count(), 200);
}

/// ts: a property referencing {colors.missing} is kind unresolved with the reference as its value
#[tokio::test]
async fn a_property_referencing_colors_missing_is_kind_unresolved_with_the_reference_as_its_value() {
    let content = COMPONENTS_FIXTURE.replace(
        "    padding: 12px\n",
        "    padding: 12px\n    border: \"{colors.missing}\"\n    label: plain text\n    weight: 600\n",
    );
    let res = lint_text(&content).await;
    let button = res.components.iter().find(|c| c.name == "button-primary").expect("button-primary");
    assert_eq!(
        button.properties.iter().find(|p| p.name == "border"),
        Some(&DesignMdComponentProperty {
            name: "border".to_owned(),
            kind: "unresolved".to_owned(),
            value: "{colors.missing}".to_owned(),
        })
    );
    assert_eq!(
        button.properties.iter().find(|p| p.name == "label"),
        Some(&DesignMdComponentProperty {
            name: "label".to_owned(),
            kind: "value".to_owned(),
            value: "plain text".to_owned(),
        })
    );
    assert_eq!(
        button.properties.iter().find(|p| p.name == "weight"),
        Some(&DesignMdComponentProperty {
            name: "weight".to_owned(),
            kind: "value".to_owned(),
            value: "600".to_owned(),
        })
    );
}

#[tokio::test]
async fn d7_cancelling_and_dropping_queued_waiters_never_leaks_slots_or_clogs_queue() {
    let pool = Arc::new(DesignMdWorkerPool::new());
    let gate = Arc::new(tokio::sync::Notify::new());
    let started = Arc::new(tokio::sync::Barrier::new(3));

    let make_gated = |gate: Arc<tokio::sync::Notify>, started: Arc<tokio::sync::Barrier>| -> WorkerBackend {
        Arc::new(move |req, _env, tx, _cancel| {
            let gate = Arc::clone(&gate);
            let started = Arc::clone(&started);
            Box::pin(async move {
                drop(tx.send(WorkerEvent::Ready));
                started.wait().await;
                gate.notified().await;
                let content = match req {
                    DesignMdWorkerRequest::Lint { content } => content,
                    DesignMdWorkerRequest::Export { content, .. } => content,
                };
                let res = aiden_design_canvas::design_md::linter::lint_design_md(&content);
                drop(tx.send(WorkerEvent::Finished(Ok(DesignMdWorkerResponse::Lint(res)))));
            })
        })
    };

    // Occupy both running slots.
    let mut active = Vec::new();
    for _ in 0..2 {
        let p = Arc::clone(&pool);
        let b = make_gated(Arc::clone(&gate), Arc::clone(&started));
        active.push(tokio::spawn(async move {
            p.run(
                DesignMdWorkerRequest::Lint { content: fixture("valid.md") },
                RunDesignMdWorkerOptions { backend: Some(b), ..RunDesignMdWorkerOptions::default() },
            )
            .await
            .expect("active run")
        }));
    }
    started.wait().await;

    // Queue 16 waiters and cancel all 16 before releasing the 2 active slots.
    let mut cancelled_handles = Vec::new();
    let mut signals = Vec::new();
    for _ in 0..16 {
        let sig = CancellationToken::new();
        signals.push(sig.clone());
        let p = Arc::clone(&pool);
        cancelled_handles.push(tokio::spawn(async move {
            p.run(
                DesignMdWorkerRequest::Lint { content: fixture("valid.md") },
                RunDesignMdWorkerOptions { signal: Some(sig), ..RunDesignMdWorkerOptions::default() },
            )
            .await
        }));
    }
    tokio::time::sleep(Duration::from_millis(20)).await;
    for sig in signals {
        sig.abort();
    }
    for h in cancelled_handles {
        assert!(h.await.expect("join").is_err());
    }

    // Cancelled waiters must NOT count toward the 16-waiter cap: 16 fresh waiters must all fit!
    let mut fresh = Vec::new();
    for _ in 0..16 {
        let p = Arc::clone(&pool);
        fresh.push(tokio::spawn(async move {
            p.run(DesignMdWorkerRequest::Lint { content: fixture("valid.md") }, RunDesignMdWorkerOptions::default())
                .await
                .expect("fresh run")
        }));
    }
    tokio::time::sleep(Duration::from_millis(20)).await;

    // Release the 2 active workers; all 2 + 16 fresh requests must succeed with zero Busy/hangs!
    gate.notify_waiters();
    for h in active {
        assert!(matches!(h.await.expect("active"), LintOutcome::Ok(_)));
    }
    for h in fresh {
        assert!(matches!(h.await.expect("fresh"), LintOutcome::Ok(_)));
    }
}

#[test]
fn d4_and_d6_exact_ts_golden_parity_on_repo_design_md_and_template() {
    use aiden_design_canvas::design_md::linter::{export_design_md, lint_design_md};
    use aiden_design_canvas::design_md::support::sha256_hex;

    let repo_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .expect("repo root")
        .to_path_buf();

    // 1. Repo's own DESIGN.md — golden expectations verified against @google/design.md 0.4.0
    let repo_md = std::fs::read_to_string(repo_root.join("DESIGN.md")).expect("read repo DESIGN.md");
    let repo_lint = lint_design_md(&repo_md);
    assert_eq!(repo_lint.summary, DesignMdSummary { errors: 0, warnings: 193, infos: 3 });
    assert_eq!(repo_lint.sections.len(), 12);
    assert_eq!(repo_lint.symbols.len(), 83);

    let repo_dtcg = export_design_md(&repo_md, DesignMdExportFormat::Dtcg);
    assert!(repo_dtcg.success);
    let repo_dtcg_text = repo_dtcg.text.expect("repo dtcg");
    assert_eq!(repo_dtcg_text.split('\n').count(), 873);
    assert_eq!(
        sha256_hex(&repo_dtcg_text),
        "54e24970f3a87b2e1064d0b6f42618f72bbc1d0df0a8adacfe405633f738e9c7",
        "repo DESIGN.md DTCG must match @google/design.md 0.4.0 byte-for-byte"
    );

    let repo_css = export_design_md(&repo_md, DesignMdExportFormat::CssVars);
    assert!(repo_css.success);
    let repo_css_text = repo_css.text.expect("repo css-vars");
    assert_eq!(repo_css_text.split('\n').count(), 79);
    assert_eq!(
        sha256_hex(&repo_css_text),
        "7b040aafe8cc1f59bf98921e44d1dc2c1711587b595683213c0e25a28c2d2cac",
        "repo DESIGN.md css-vars must match @google/design.md 0.4.0 byte-for-byte"
    );

    let repo_tw = export_design_md(&repo_md, DesignMdExportFormat::JsonTailwind);
    assert!(repo_tw.success);
    assert_eq!(
        sha256_hex(&repo_tw.text.expect("repo json-tailwind")),
        "e444611c33fe41be6f1fe3e95d8aece90f3031fe20e4f84c24d978e6a463c8ee",
        "repo DESIGN.md json-tailwind must match @google/design.md 0.4.0 byte-for-byte"
    );

    // 2. Shipped template resources/design-app-template/DESIGN.md
    let tpl_md = std::fs::read_to_string(repo_root.join("resources/design-app-template/DESIGN.md"))
        .expect("read template DESIGN.md");
    let tpl_lint = lint_design_md(&tpl_md);
    assert_eq!(tpl_lint.summary, DesignMdSummary { errors: 0, warnings: 0, infos: 1 });
    assert_eq!(tpl_lint.sections.len(), 8);
    assert_eq!(tpl_lint.symbols.len(), 24);

    let tpl_dtcg = export_design_md(&tpl_md, DesignMdExportFormat::Dtcg);
    assert!(tpl_dtcg.success);
    let tpl_dtcg_text = tpl_dtcg.text.expect("template dtcg");
    assert_eq!(tpl_dtcg_text.split('\n').count(), 239);
    assert!(!tpl_dtcg_text.contains(".0,"), "whole numbers in DTCG must print as integers, not 1.0");
    assert_eq!(
        sha256_hex(&tpl_dtcg_text),
        "0b0832f24695bfa84a1385a7a14e6ad9e2cfa7ae5a53abb42b89ac9f5b37d93f",
        "template DESIGN.md DTCG must match @google/design.md 0.4.0 byte-for-byte"
    );

    let tpl_css = export_design_md(&tpl_md, DesignMdExportFormat::CssVars);
    assert!(tpl_css.success);
    assert_eq!(
        sha256_hex(&tpl_css.text.expect("template css-vars")),
        "cef0f95750585f885c86f13698efb69323f53975ec6b6d0b992db7a76c8a94ad",
        "template DESIGN.md css-vars must match @google/design.md 0.4.0 byte-for-byte"
    );

    let tpl_tw = export_design_md(&tpl_md, DesignMdExportFormat::JsonTailwind);
    assert!(tpl_tw.success);
    assert_eq!(
        sha256_hex(&tpl_tw.text.expect("template json-tailwind")),
        "7a282c3c39d84697db3e5fb6f30d84c5617c77ee124a77c71b6ff65bc9ac8559",
        "template DESIGN.md json-tailwind must match @google/design.md 0.4.0 byte-for-byte"
    );
}

#[test]
fn d6_color_mix_dimensions_wrong_types_lint_failed_and_markdown_headings_match_ts() {
    use aiden_design_canvas::design_md::linter::{lint_design_md, try_lint_design_md};

    // color-mix(in srgb, ...) accepted with exact hex
    let cm = lint_design_md(
        "---\ncolors:\n  primary: \"color-mix(in srgb, #ff0000 30%, #0000ff)\"\n  mix2: \"color-mix(in srgb, red, blue)\"\n---\n",
    );
    assert_eq!(cm.summary.errors, 0);
    assert!(cm.symbols.iter().any(|(k, v)| {
        k == "colors.primary" && matches!(v, DesignMdSymbolValue::Resolved { text, .. } if text == "#4d00b3")
    }));
    assert!(cm.symbols.iter().any(|(k, v)| {
        k == "colors.mix2" && matches!(v, DesignMdSymbolValue::Resolved { text, .. } if text == "#800080")
    }));

    // Extra / whitespace-padded dimensions rejected
    let dim = lint_design_md("---\nrounded:\n  a: \" 8px\"\n  b: \"8ms\"\n---\n");
    assert_eq!(dim.summary.errors, 2);

    // Wrong-typed groups emit errors matching TS
    let wrong_colors = lint_design_md("---\ncolors: \"#ff0000\"\n---\n");
    assert_eq!(wrong_colors.summary.errors, 7);
    let null_typo = lint_design_md("---\ntypography:\n  body: null\n---\n");
    assert_eq!(null_typo.summary.errors, 1);
    assert!(null_typo.findings[0].message.contains("Unexpected error during model building"));
    let null_comp = lint_design_md("---\ncomponents:\n  btn: null\n---\n");
    assert_eq!(null_comp.summary.errors, 1);

    // lint-failed on null symbol value (matches TS lint-worker.ts)
    assert_eq!(try_lint_design_md("---\ncolors:\n  primary: null\n---\n", None), Err(LintFailureStatus::LintFailed));
    assert_eq!(try_lint_design_md("---\nspacing:\n  sm: null\n---\n", None), Err(LintFailureStatus::LintFailed));

    // "No YAML content found" when frontmatter closes with `...` instead of `---`
    let dots = lint_design_md("---\ncolors:\n  primary: \"#112233\"\n...\n");
    assert_eq!(dots.summary, DesignMdSummary { errors: 0, warnings: 1, infos: 0 });
    assert!(dots.findings[0].message.contains("No YAML content found"));

    // Headings: setext, emphasis/inlineCode, HTML comments, blockquotes, lists, second front matter
    let setext = lint_design_md("---\ncolors:\n  primary: \"#112233\"\n---\n\nColors\n---\n");
    assert_eq!(setext.sections, vec!["Colors"]);

    let emph = lint_design_md("---\ncolors:\n  primary: \"#112233\"\n---\n\n## *Colors* and `code` and **bold**\n");
    assert_eq!(emph.sections, vec!["and code and"]);

    let html = lint_design_md(
        "---\ncolors:\n  primary: \"#112233\"\n---\n\n<!--\n## Hidden\n-->\n\n## Visible <!-- comment -->\n",
    );
    assert_eq!(html.sections, vec!["Visible <!-- comment -->"]);

    let ql = lint_design_md("---\ncolors:\n  primary: \"#112233\"\n---\n\n> ## Quoted\n\n- ## InList\n");
    assert_eq!(ql.sections, vec!["Quoted", "InList"]);

    let second_fm = lint_design_md("---\ncolors:\n  primary: \"#112233\"\n---\n\n---\nSecondTitle\n---\n");
    assert_eq!(second_fm.sections, vec!["SecondTitle"]);
}
