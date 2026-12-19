//! port-of: main/services/design-canvas/design-md/reader.test.ts

use std::os::unix::fs::symlink;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_core::FakeClock;
use aiden_design_canvas::design_md::component_refs::{DesignMdComponentRef, DesignMdComponentRefStatus};
use aiden_design_canvas::design_md::lint_client::{
    DesignMdWorkerRequest, DesignMdWorkerResponse, LintFailureCause, LintFailureStatus, LintOutcome,
    run_design_md_worker,
};
use aiden_design_canvas::design_md::linter::{
    DesignMdComponent, DesignMdComponentProperty, DesignMdExportFormat, DesignMdExportResult, DesignMdFinding,
    DesignMdLintResult, DesignMdOmitted, DesignMdSeverity, DesignMdSummary, DesignMdSymbolValue,
    DesignMdTypographyParts,
};
use aiden_design_canvas::design_md::locate::{DesignMdInvalidReason, DesignMdSource, LocatedDesignMd};
use aiden_design_canvas::design_md::prose::{DesignMdProse, ProseBlock, ProseBlockType};
use aiden_design_canvas::design_md::reader::{
    DESIGN_MD_MAX_BYTES, DesignMdContentExportState, DesignMdExportState, DesignMdLintedEvent, DesignMdOkState,
    DesignMdReadOptions, DesignMdReader, DesignMdReaderDeps, DesignMdState, DesignMdToken, with_aiden_findings,
};
use aiden_design_canvas::design_md::support::CancellationToken;
use tempfile::tempdir;

use super::common::fixture;

fn at(rel: &str) -> LocatedDesignMd {
    LocatedDesignMd::Found {
        path: rel.to_owned(),
        source: DesignMdSource::Workspace,
        searched: Vec::new(),
        target_file: None,
    }
}

fn empty_lint_result() -> DesignMdLintResult {
    DesignMdLintResult {
        summary: DesignMdSummary::default(),
        findings: Vec::new(),
        sections: Vec::new(),
        omitted: Vec::new(),
        symbols: Vec::new(),
        components: Vec::new(),
        tailwind_config: serde_json::Value::Null,
    }
}

fn counting_reader(
    report: Option<aiden_design_canvas::design_md::reader::ReaderReportFn>,
) -> (DesignMdReader, Arc<AtomicUsize>) {
    let runs = Arc::new(AtomicUsize::new(0));
    let runs_c = Arc::clone(&runs);
    let reader = DesignMdReader::new(DesignMdReaderDeps {
        run: Some(Arc::new(move |req, opts| {
            let runs_c = Arc::clone(&runs_c);
            Box::pin(async move {
                runs_c.fetch_add(1, Ordering::SeqCst);
                run_design_md_worker(req, opts).await
            })
        })),
        report,
        ..DesignMdReaderDeps::default()
    });
    (reader, runs)
}

fn expect_ok(state: DesignMdState) -> DesignMdOkState {
    match state {
        DesignMdState::Ok(ok) => ok,
        other => panic!("expected ok state, got {other:?}"),
    }
}

/// ts: a valid file reads as ok with counts, sections, omitted and tokens
#[tokio::test]
async fn a_valid_file_reads_as_ok_with_counts_sections_omitted_and_tokens() {
    let ws = tempdir().expect("ws");
    let content = fixture("valid.md").replace("spacing:\n  sm: 8px\n  md: 16px\n", "").replace(
        "---\n\n## Overview",
        "omitted:\n  - section: spacing\n    reason: Not designed yet.\n---\n\n## Overview",
    );
    std::fs::write(ws.path().join("DESIGN.md"), content).expect("write");
    let (reader, _) = counting_reader(None);
    let state = expect_ok(
        reader.read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting()).await.expect("read"),
    );
    assert_eq!(state.path, "DESIGN.md");
    assert_eq!(state.summary.errors, 0);
    assert_eq!(state.summary.warnings, 0);
    assert!(state.summary.infos >= 1);
    assert_eq!(state.sections[0], "Overview");
    assert_eq!(
        state.omitted,
        vec![DesignMdOmitted { section: "spacing".to_owned(), reason: Some("Not designed yet.".to_owned()) }]
    );
    assert_eq!(
        state.tokens.iter().find(|t| t.path == "colors.primary"),
        Some(&DesignMdToken {
            path: "colors.primary".to_owned(),
            kind: "color".to_owned(),
            value: "#1a1c1e".to_owned(),
            parts: None,
        })
    );
    assert!(
        state.tokens.iter().find(|t| t.path == "typography.body").expect("body").value.contains("fontFamily: Inter")
    );
    assert!(!state.truncated);
    assert_eq!(state.hash.len(), 64);
    assert!(state.hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
}

/// ts: a duplicate section adds one aiden/duplicate-section warning, folding aliases
#[tokio::test]
async fn a_duplicate_section_adds_one_aiden_duplicate_section_warning_folding_aliases() {
    let ws = tempdir().expect("ws");
    std::fs::write(ws.path().join("DESIGN.md"), fixture("duplicate-section.md")).expect("write");
    let (reader, _) = counting_reader(None);
    let state = expect_ok(
        reader.read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting()).await.expect("read"),
    );
    let dups: Vec<_> =
        state.findings.iter().filter(|f| f.rule.as_deref() == Some("aiden/duplicate-section")).cloned().collect();
    assert_eq!(
        dups,
        vec![DesignMdFinding {
            severity: DesignMdSeverity::Warning,
            rule: Some("aiden/duplicate-section".to_owned()),
            path: Some("sections".to_owned()),
            message: "Section \"Overview\" appears 2 times.".to_owned(),
        }]
    );
    assert_eq!(
        state.summary.warnings,
        state.findings.iter().filter(|f| f.severity == DesignMdSeverity::Warning).count()
    );
}

/// ts: an unresolved token reference adds aiden/unresolved-ref, and the token isn't listed
#[tokio::test]
async fn an_unresolved_token_reference_adds_aiden_unresolved_ref_and_the_token_isnt_listed() {
    let ws = tempdir().expect("ws");
    std::fs::write(ws.path().join("DESIGN.md"), fixture("broken-ref.md")).expect("write");
    let (reader, _) = counting_reader(None);
    let state = expect_ok(
        reader.read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting()).await.expect("read"),
    );
    let unresolved: Vec<_> =
        state.findings.iter().filter(|f| f.rule.as_deref() == Some("aiden/unresolved-ref")).cloned().collect();
    assert_eq!(
        unresolved,
        vec![DesignMdFinding {
            severity: DesignMdSeverity::Warning,
            rule: Some("aiden/unresolved-ref".to_owned()),
            path: Some("colors.ghost".to_owned()),
            message: "colors.ghost refers to {colors.nope}, which doesn't resolve, so the token is left out."
                .to_owned(),
        }]
    );
    assert_eq!(state.summary.errors, 1);
    assert_eq!(state.summary.warnings, 1);
    assert!(!state.tokens.iter().any(|t| t.path == "colors.ghost"));
}

/// ts: withAidenFindings adds to the counts without touching the library's findings
#[test]
fn with_aiden_findings_adds_to_the_counts_without_touching_the_librarys_findings() {
    let result = with_aiden_findings(DesignMdLintResult {
        summary: DesignMdSummary { errors: 0, warnings: 0, infos: 0 },
        findings: Vec::new(),
        sections: vec![
            "Colors".to_owned(),
            "Layout & Spacing".to_owned(),
            "Layout".to_owned(),
            "Colors".to_owned(),
            "Colors".to_owned(),
        ],
        omitted: Vec::new(),
        symbols: vec![
            ("colors.a".to_owned(), DesignMdSymbolValue::Unresolved { unresolved: "{colors.b}".to_owned() }),
            (
                "colors.c".to_owned(),
                DesignMdSymbolValue::Resolved { kind: "color".to_owned(), text: "#000000".to_owned(), parts: None },
            ),
        ],
        components: Vec::new(),
        tailwind_config: serde_json::Value::Null,
    });
    assert_eq!(result.summary, DesignMdSummary { errors: 0, warnings: 3, infos: 0 });
    assert_eq!(
        result.findings.iter().map(|f| f.message.as_str()).collect::<Vec<_>>(),
        vec![
            "Section \"Colors\" appears 3 times.",
            "Section \"Layout\" appears 2 times.",
            "colors.a refers to {colors.b}, which doesn't resolve, so the token is left out.",
        ]
    );
}

/// ts: a file over 64 KiB is too-large and no worker runs; exactly 64 KiB is linted
#[tokio::test]
async fn a_file_over_64_kib_is_too_large_and_no_worker_runs_exactly_64_kib_is_linted() {
    let ws = tempdir().expect("ws");
    let (reader, runs) = counting_reader(None);
    let valid = fixture("valid.md");
    let exact = format!("{valid}\n{}", "x".repeat(DESIGN_MD_MAX_BYTES - valid.len() - 1));
    assert_eq!(exact.len(), DESIGN_MD_MAX_BYTES);
    std::fs::write(ws.path().join("DESIGN.md"), format!("{exact}x")).expect("write");
    assert_eq!(
        reader.read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting()).await.expect("read"),
        DesignMdState::TooLarge {
            path: "DESIGN.md".to_owned(),
            source: DesignMdSource::Workspace,
            size: (DESIGN_MD_MAX_BYTES + 1) as u64,
        }
    );
    assert_eq!(runs.load(Ordering::SeqCst), 0);
    std::fs::write(ws.path().join("DESIGN.md"), exact).expect("write exact");
    let _ = expect_ok(
        reader.read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting()).await.expect("read"),
    );
    assert_eq!(runs.load(Ordering::SeqCst), 1);
}

/// ts: a vanished file, a FIFO or a folder reads as unreadable without hanging
#[tokio::test]
async fn a_vanished_file_a_fifo_or_a_folder_reads_as_unreadable_without_hanging() {
    let ws = tempdir().expect("ws");
    let (reader, runs) = counting_reader(None);
    assert_eq!(
        reader
            .read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting())
            .await
            .expect("r1")
            .status_str(),
        "unreadable"
    );
    let status = Command::new("mkfifo").arg(ws.path().join("DESIGN.md")).status().expect("mkfifo");
    assert!(status.success());
    assert_eq!(
        reader
            .read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting())
            .await
            .expect("r2")
            .status_str(),
        "unreadable"
    );
    std::fs::remove_file(ws.path().join("DESIGN.md")).expect("rm fifo");
    std::fs::create_dir(ws.path().join("DESIGN.md")).expect("mkdir DESIGN.md");
    assert_eq!(
        reader
            .read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting())
            .await
            .expect("r3")
            .status_str(),
        "unreadable"
    );
    assert_eq!(runs.load(Ordering::SeqCst), 0);
}

/// ts: a DESIGN.md that resolves to a credential file is unreadable and never linted
#[tokio::test]
async fn a_design_md_that_resolves_to_a_credential_file_is_unreadable_and_never_linted() {
    let ws = tempdir().expect("ws");
    let (reader, runs) = counting_reader(None);
    std::fs::write(ws.path().join(".env"), "---\nname: SECRET_TOKEN=abc\n---\n\n## Overview\n").expect("write .env");
    symlink(".env", ws.path().join("DESIGN.md")).expect("symlink env");
    std::fs::create_dir(ws.path().join("keys")).expect("mkdir keys");
    std::fs::write(ws.path().join("keys/id_rsa"), "SECRET_KEY\n").expect("write id_rsa");
    symlink("keys/id_rsa", ws.path().join("keys.md")).expect("symlink id_rsa");

    for relative in ["DESIGN.md", "keys.md"] {
        assert_eq!(
            reader.read(ws.path(), &at(relative), DesignMdReadOptions::default_reporting()).await.expect("read"),
            DesignMdState::Unreadable { path: relative.to_owned(), source: DesignMdSource::Workspace }
        );
        assert!(matches!(
            reader.export(ws.path(), &at(relative), DesignMdExportFormat::CssVars, None).await.expect("export"),
            DesignMdExportState::Unreadable { .. }
        ));
    }
    assert_eq!(runs.load(Ordering::SeqCst), 0);
}

/// ts: a folder swapped for a link out of the workspace mid-read fails closed as unreadable
#[tokio::test]
async fn a_folder_swapped_for_a_link_out_of_the_workspace_mid_read_fails_closed_as_unreadable() {
    let base = tempdir().expect("base");
    let ws = base.path().join("ws");
    std::fs::create_dir_all(ws.join("a")).expect("mkdir ws/a");
    std::fs::create_dir_all(base.path().join("out/a")).expect("mkdir out/a");
    std::fs::write(ws.join("a/DESIGN.md"), fixture("valid.md")).expect("write valid");
    std::fs::write(base.path().join("out/a/DESIGN.md"), "---\nname: SECRET\n---\n\n## Overview\n").expect("write out");

    let runs = Arc::new(AtomicUsize::new(0));
    let runs_c = Arc::clone(&runs);
    let ws_c = ws.clone();
    let out_a = base.path().join("out/a");
    let reader = DesignMdReader::new(DesignMdReaderDeps {
        run: Some(Arc::new(move |req, opts| {
            let runs_c = Arc::clone(&runs_c);
            Box::pin(async move {
                runs_c.fetch_add(1, Ordering::SeqCst);
                run_design_md_worker(req, opts).await
            })
        })),
        before_read: Some(Arc::new(move || {
            let ws_c = ws_c.clone();
            let out_a = out_a.clone();
            Box::pin(async move {
                std::fs::rename(ws_c.join("a"), ws_c.join("a-old")).expect("rename");
                symlink(out_a, ws_c.join("a")).expect("symlink");
            })
        })),
        ..DesignMdReaderDeps::default()
    });

    let state = reader.read(&ws, &at("a/DESIGN.md"), DesignMdReadOptions::default_reporting()).await.expect("read");
    assert_eq!(state, DesignMdState::Unreadable { path: "a/DESIGN.md".to_owned(), source: DesignMdSource::Workspace });
    assert_eq!(runs.load(Ordering::SeqCst), 0);
}

/// ts: missing and invalid lookups pass through as states
#[tokio::test]
async fn missing_and_invalid_lookups_pass_through_as_states() {
    let ws = tempdir().expect("ws");
    let (reader, _) = counting_reader(None);
    assert_eq!(
        reader
            .read(
                ws.path(),
                &LocatedDesignMd::Missing { searched: vec!["web".to_owned(), ".".to_owned()], override_wait: None },
                DesignMdReadOptions::default_reporting()
            )
            .await
            .expect("missing"),
        DesignMdState::Missing { searched: vec!["web".to_owned(), ".".to_owned()] }
    );
    assert_eq!(
        reader
            .read(
                ws.path(),
                &LocatedDesignMd::Invalid { reason: DesignMdInvalidReason::OutsideWorkspace },
                DesignMdReadOptions::default_reporting()
            )
            .await
            .expect("invalid"),
        DesignMdState::Invalid { reason: DesignMdInvalidReason::OutsideWorkspace }
    );
}

/// ts: a pathological file is timed-out, and the second read doesn't start a worker
#[tokio::test]
async fn a_pathological_file_is_timed_out_and_the_second_read_doesnt_start_a_worker() {
    let ws = tempdir().expect("ws");
    let runs = Arc::new(AtomicUsize::new(0));
    let runs_c = Arc::clone(&runs);
    let reader = DesignMdReader::new(DesignMdReaderDeps {
        run: Some(Arc::new(move |_req, _opts| {
            let runs_c = Arc::clone(&runs_c);
            Box::pin(async move {
                runs_c.fetch_add(1, Ordering::SeqCst);
                Ok(LintOutcome::Err { status: LintFailureStatus::TimedOut, cause: None })
            })
        })),
        ..DesignMdReaderDeps::default()
    });
    std::fs::write(ws.path().join("DESIGN.md"), "*a_".repeat(DESIGN_MD_MAX_BYTES / 3)).expect("write");
    let first = reader.read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting()).await.expect("r1");
    assert_eq!(first.status_str(), "timed-out");
    let second = reader.read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting()).await.expect("r2");
    assert_eq!(second, first);
    assert_eq!(runs.load(Ordering::SeqCst), 1);
}

/// ts: a lint that throws gives lint-failed with fixed words, and no thrown text reaches the state or the log
#[tokio::test]
async fn a_lint_that_throws_gives_lint_failed_with_fixed_words_and_no_thrown_text_reaches_state_or_log() {
    let ws = tempdir().expect("ws");
    std::fs::write(ws.path().join("DESIGN.md"), fixture("valid.md")).expect("write");
    let logs = Arc::new(Mutex::new(Vec::new()));
    let logs_c = Arc::clone(&logs);
    let reader = DesignMdReader::new(DesignMdReaderDeps {
        run: Some(Arc::new(|_req, _opts| {
            Box::pin(async { Ok(LintOutcome::Err { status: LintFailureStatus::LintFailed, cause: None }) })
        })),
        log: Some(Arc::new(move |msg| logs_c.lock().expect("lock").push(msg.to_owned()))),
        ..DesignMdReaderDeps::default()
    });
    let state = reader.read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting()).await.expect("read");
    assert_eq!(state.status_str(), "lint-failed");
    assert!(!format!("{state:?}").contains("SECRET"));
    let recorded = logs.lock().expect("lock");
    assert!(!recorded.is_empty());
    assert!(!recorded.join("\n").contains("SECRET"));
}

/// ts: an unchanged file is linted once; an edit is linted again
#[tokio::test]
async fn an_unchanged_file_is_linted_once_an_edit_is_linted_again() {
    let ws = tempdir().expect("ws");
    let (reader, runs) = counting_reader(None);
    let valid = fixture("valid.md");
    std::fs::write(ws.path().join("DESIGN.md"), &valid).expect("write");
    let _ = reader.read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting()).await.expect("r1");
    let _ = reader.read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting()).await.expect("r2");
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    std::fs::write(ws.path().join("DESIGN.md"), format!("{valid}\nMore prose.\n")).expect("write edited");
    let _ = reader.read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting()).await.expect("r3");
    assert_eq!(runs.load(Ordering::SeqCst), 2);
}

/// ts: the cache keeps 16 files
#[tokio::test]
async fn the_cache_keeps_16_files() {
    let ws = tempdir().expect("ws");
    let runs = Arc::new(AtomicUsize::new(0));
    let runs_c = Arc::clone(&runs);
    let reader = DesignMdReader::new(DesignMdReaderDeps {
        run: Some(Arc::new(move |_req, _opts| {
            let runs_c = Arc::clone(&runs_c);
            Box::pin(async move {
                runs_c.fetch_add(1, Ordering::SeqCst);
                Ok(LintOutcome::Ok(DesignMdWorkerResponse::Lint(empty_lint_result())))
            })
        })),
        ..DesignMdReaderDeps::default()
    });
    for i in 0..17 {
        std::fs::create_dir(ws.path().join(format!("app{i}"))).expect("mkdir");
        std::fs::write(ws.path().join(format!("app{i}/DESIGN.md")), format!("# {i}\n")).expect("write");
        let _ = reader
            .read(ws.path(), &at(&format!("app{i}/DESIGN.md")), DesignMdReadOptions::default_reporting())
            .await
            .expect("read");
    }
    assert_eq!(runs.load(Ordering::SeqCst), 17);
    let _ =
        reader.read(ws.path(), &at("app16/DESIGN.md"), DesignMdReadOptions::default_reporting()).await.expect("r16");
    let _ = reader.read(ws.path(), &at("app1/DESIGN.md"), DesignMdReadOptions::default_reporting()).await.expect("r1");
    assert_eq!(runs.load(Ordering::SeqCst), 17);
    let _ = reader.read(ws.path(), &at("app0/DESIGN.md"), DesignMdReadOptions::default_reporting()).await.expect("r0");
    assert_eq!(runs.load(Ordering::SeqCst), 18);
}

/// ts: a BOM is stripped before linting
#[tokio::test]
async fn a_bom_is_stripped_before_linting() {
    let ws = tempdir().expect("ws");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_c = Arc::clone(&seen);
    let reader = DesignMdReader::new(DesignMdReaderDeps {
        run: Some(Arc::new(move |req, opts| {
            let seen_c = Arc::clone(&seen_c);
            Box::pin(async move {
                if let DesignMdWorkerRequest::Lint { ref content } = req {
                    seen_c.lock().expect("lock").push(content.clone());
                }
                run_design_md_worker(req, opts).await
            })
        })),
        ..DesignMdReaderDeps::default()
    });
    let valid = fixture("valid.md");
    std::fs::write(ws.path().join("DESIGN.md"), format!("\u{feff}{valid}")).expect("write bom");
    let state = expect_ok(
        reader.read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting()).await.expect("read"),
    );
    assert_eq!(seen.lock().expect("lock")[0], valid);
    assert!(state.tokens.iter().any(|t| t.path == "colors.primary"));
}

/// ts: tokens are flat, sorted and capped at 300 with truncated; long values are cut at 200
#[tokio::test]
async fn tokens_are_flat_sorted_and_capped_at_300_with_truncated_long_values_are_cut_at_200() {
    let ws = tempdir().expect("ws");
    let colors = (0..320).map(|i| format!("  c{i:03}: \"#{i:06x}\"")).collect::<Vec<_>>().join("\n");
    let family = "F".repeat(300);
    std::fs::write(
        ws.path().join("DESIGN.md"),
        format!(
            "---\nname: Many\ncolors:\n{colors}\ntypography:\n  aaa:\n    fontFamily: {family}\n---\n\n## Overview\n"
        ),
    )
    .expect("write");
    let (reader, _) = counting_reader(None);
    let state = expect_ok(
        reader.read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting()).await.expect("read"),
    );
    assert_eq!(state.tokens.len(), 300);
    assert!(state.truncated);
    let paths: Vec<&str> = state.tokens.iter().map(|t| t.path.as_str()).collect();
    let mut sorted = paths.clone();
    sorted.sort_unstable();
    assert_eq!(paths, sorted);
    assert_eq!(paths[0], "colors.c000");

    std::fs::write(
        ws.path().join("DESIGN.md"),
        format!("---\nname: Long\ntypography:\n  aaa:\n    fontFamily: {family}\n---\n\n## Overview\n"),
    )
    .expect("write long");
    let long = expect_ok(
        reader.read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting()).await.expect("read"),
    );
    let value = &long.tokens.iter().find(|t| t.path == "typography.aaa").expect("aaa").value;
    assert!(value.chars().count() <= 200, "{}", value.chars().count());
    assert!(value.starts_with("fontFamily: FFF"));
}

/// ts: token parts are cut to 200 characters, and tokens without parts have none
#[tokio::test]
async fn token_parts_are_cut_to_200_characters_and_tokens_without_parts_have_none() {
    let ws = tempdir().expect("ws");
    let family = "F".repeat(300);
    std::fs::write(
        ws.path().join("DESIGN.md"),
        format!(
            "---\nname: Parts\ncolors:\n  primary: \"#1A1C1E\"\ntypography:\n  aaa:\n    fontFamily: {family}\n    fontSize: 16px\n    letterSpacing: -0.01em\n---\n\n## Overview\n"
        ),
    )
    .expect("write");
    let (reader, _) = counting_reader(None);
    let state = expect_ok(
        reader.read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting()).await.expect("read"),
    );
    let typo = state.tokens.iter().find(|t| t.path == "typography.aaa").expect("aaa");
    let parts = typo.parts.as_ref().expect("parts");
    assert_eq!(parts.font_family.as_deref().map(|s| s.chars().count()), Some(200));
    assert!(parts.font_family.as_deref().unwrap_or("").starts_with("FFF"));
    assert_eq!(parts.font_size.as_deref(), Some("16px"));
    assert_eq!(parts.letter_spacing.as_deref(), Some("-0.01em"));
    assert_eq!(
        state.tokens.iter().find(|t| t.path == "colors.primary"),
        Some(&DesignMdToken {
            path: "colors.primary".to_owned(),
            kind: "color".to_owned(),
            value: "#1a1c1e".to_owned(),
            parts: None,
        })
    );
}

/// ts: 300 tokens stay the bound when they're typography levels with parts
#[tokio::test]
async fn three_hundred_tokens_stay_the_bound_when_theyre_typography_levels_with_parts() {
    let ws = tempdir().expect("ws");
    let levels = (0..320).map(|i| format!("  t{i:03}:\n    fontSize: {}px", i + 1)).collect::<Vec<_>>().join("\n");
    std::fs::write(
        ws.path().join("DESIGN.md"),
        format!("---\nname: Many\ntypography:\n{levels}\n---\n\n## Overview\n"),
    )
    .expect("write");
    let (reader, _) = counting_reader(None);
    let state = expect_ok(
        reader.read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting()).await.expect("read"),
    );
    assert_eq!(state.tokens.len(), 300);
    assert!(state.truncated);
    assert_eq!(
        state.tokens[0].parts,
        Some(DesignMdTypographyParts { font_size: Some("1px".to_owned()), ..DesignMdTypographyParts::default() })
    );
}

/// ts: a file read reports design_md_linted once per new content, bucketed
#[tokio::test]
async fn a_file_read_reports_design_md_linted_once_per_new_content_bucketed() {
    let ws = tempdir().expect("ws");
    let events = Arc::new(Mutex::new(Vec::new()));
    let ev_c = Arc::clone(&events);
    let (reader, _) = counting_reader(Some(Arc::new(move |event, props| {
        ev_c.lock().expect("lock").push((event.to_owned(), props));
    })));
    std::fs::write(ws.path().join("DESIGN.md"), fixture("duplicate-section.md")).expect("write");
    let state = expect_ok(
        reader.read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting()).await.expect("read"),
    );
    assert_eq!(state.summary.errors, 0);
    assert_eq!(state.summary.warnings, 2);
    assert_eq!(
        *events.lock().expect("lock"),
        vec![("design_md_linted".to_owned(), DesignMdLintedEvent { errors_bucket: "0", warnings_bucket: "2-3" })]
    );

    let _ = reader.read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting()).await.expect("r2");
    let _ = reader.lint_content(&fixture("broken-ref.md"), None).await.expect("lint content");
    assert_eq!(events.lock().expect("lock").len(), 1);

    std::fs::write(ws.path().join("DESIGN.md"), fixture("broken-ref.md")).expect("write broken");
    let _ = reader
        .read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions { report: false, ..DesignMdReadOptions::default() })
        .await
        .expect("r3");
    assert_eq!(events.lock().expect("lock").len(), 1);
    let _ = reader.read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting()).await.expect("r4");
    assert_eq!(
        events.lock().expect("lock")[1],
        ("design_md_linted".to_owned(), DesignMdLintedEvent { errors_bucket: "1", warnings_bucket: "1" })
    );
    let _ = reader.read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting()).await.expect("r5");
    assert_eq!(events.lock().expect("lock").len(), 2);
}

/// ts: reads of one file that overlap share one lint and one event
#[tokio::test]
async fn reads_of_one_file_that_overlap_share_one_lint_and_one_event() {
    let ws = tempdir().expect("ws");
    let events = Arc::new(Mutex::new(Vec::new()));
    let ev_c = Arc::clone(&events);
    let runs = Arc::new(AtomicUsize::new(0));
    let runs_c = Arc::clone(&runs);
    let reader = DesignMdReader::new(DesignMdReaderDeps {
        run: Some(Arc::new(move |req, opts| {
            let runs_c = Arc::clone(&runs_c);
            Box::pin(async move {
                runs_c.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(30)).await;
                run_design_md_worker(req, opts).await
            })
        })),
        report: Some(Arc::new(move |ev, props| ev_c.lock().expect("lock").push((ev.to_owned(), props)))),
        ..DesignMdReaderDeps::default()
    });
    std::fs::write(ws.path().join("DESIGN.md"), fixture("duplicate-section.md")).expect("write");

    let mut handles = Vec::new();
    for _ in 0..8 {
        let r = reader.clone();
        let ws_path = ws.path().to_path_buf();
        handles.push(tokio::spawn(async move {
            r.read(&ws_path, &at("DESIGN.md"), DesignMdReadOptions::default_reporting()).await.expect("read")
        }));
    }
    for h in handles {
        let st = expect_ok(h.await.expect("join"));
        assert_eq!(st.summary.warnings, 2);
    }
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    assert_eq!(events.lock().expect("lock").len(), 1);
}

/// ts: an export requested twice at once starts one worker
#[tokio::test]
async fn an_export_requested_twice_at_once_starts_one_worker() {
    let ws = tempdir().expect("ws");
    let runs = Arc::new(AtomicUsize::new(0));
    let runs_c = Arc::clone(&runs);
    let reader = DesignMdReader::new(DesignMdReaderDeps {
        run: Some(Arc::new(move |req, opts| {
            let runs_c = Arc::clone(&runs_c);
            Box::pin(async move {
                runs_c.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(30)).await;
                run_design_md_worker(req, opts).await
            })
        })),
        ..DesignMdReaderDeps::default()
    });
    std::fs::write(ws.path().join("DESIGN.md"), fixture("valid.md")).expect("write");
    let loc = at("DESIGN.md");
    let (first, second) = tokio::join!(
        reader.export(ws.path(), &loc, DesignMdExportFormat::CssVars, None),
        reader.export(ws.path(), &loc, DesignMdExportFormat::CssVars, None),
    );
    let first = first.expect("first");
    let second = second.expect("second");
    assert!(matches!(first, DesignMdExportState::Ok { .. }));
    assert_eq!(second, first);
    assert_eq!(runs.load(Ordering::SeqCst), 1);
}

/// ts: a reader whose turn is cancelled stops waiting without cancelling the shared lint
#[tokio::test]
async fn a_reader_whose_turn_is_cancelled_stops_waiting_without_cancelling_the_shared_lint() {
    let ws = tempdir().expect("ws");
    let runs = Arc::new(AtomicUsize::new(0));
    let runs_c = Arc::clone(&runs);
    let reader = DesignMdReader::new(DesignMdReaderDeps {
        run: Some(Arc::new(move |req, opts| {
            let runs_c = Arc::clone(&runs_c);
            Box::pin(async move {
                runs_c.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(80)).await;
                run_design_md_worker(req, opts).await
            })
        })),
        ..DesignMdReaderDeps::default()
    });
    std::fs::write(ws.path().join("DESIGN.md"), fixture("valid.md")).expect("write");

    let controller = CancellationToken::new();
    let r1 = reader.clone();
    let r2 = reader.clone();
    let p1 = ws.path().to_path_buf();
    let p2 = ws.path().to_path_buf();
    let sig = controller.clone();

    let cancelled = tokio::spawn(async move {
        r1.read(
            &p1,
            &at("DESIGN.md"),
            DesignMdReadOptions { report: true, signal: Some(sig), component_refs_app_root: None },
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(10)).await;
    let kept =
        tokio::spawn(async move { r2.read(&p2, &at("DESIGN.md"), DesignMdReadOptions::default_reporting()).await });
    tokio::time::sleep(Duration::from_millis(10)).await;
    controller.abort();

    assert!(cancelled.await.expect("join cancelled").is_err());
    assert_eq!(kept.await.expect("join kept").expect("kept ok").status_str(), "ok");
    assert_eq!(runs.load(Ordering::SeqCst), 1);
}

/// ts: a timed-out file is retried after five minutes, not before
#[tokio::test]
async fn a_timed_out_file_is_retried_after_five_minutes_not_before() {
    let ws = tempdir().expect("ws");
    std::fs::write(ws.path().join("DESIGN.md"), "# x\n").expect("write");
    let clock = Arc::new(FakeClock::new(1_000_000));
    let runs = Arc::new(AtomicUsize::new(0));
    let runs_c = Arc::clone(&runs);
    let reader = DesignMdReader::new(DesignMdReaderDeps {
        clock: Some(Arc::clone(&clock) as Arc<dyn aiden_core::Clock>),
        run: Some(Arc::new(move |_req, _opts| {
            let runs_c = Arc::clone(&runs_c);
            Box::pin(async move {
                let n = runs_c.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    Ok(LintOutcome::Err { status: LintFailureStatus::TimedOut, cause: None })
                } else {
                    Ok(LintOutcome::Ok(DesignMdWorkerResponse::Lint(empty_lint_result())))
                }
            })
        })),
        ..DesignMdReaderDeps::default()
    });
    assert_eq!(
        reader
            .read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting())
            .await
            .expect("r1")
            .status_str(),
        "timed-out"
    );
    clock.advance(5 * 60_000 - 1);
    assert_eq!(
        reader
            .read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting())
            .await
            .expect("r2")
            .status_str(),
        "timed-out"
    );
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    clock.advance(1);
    assert_eq!(
        reader
            .read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting())
            .await
            .expect("r3")
            .status_str(),
        "ok"
    );
    assert_eq!(runs.load(Ordering::SeqCst), 2);
    let _ = reader.read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting()).await.expect("r4");
    assert_eq!(runs.load(Ordering::SeqCst), 2);
}

/// ts: a timed-out export is retried after five minutes too
#[tokio::test]
async fn a_timed_out_export_is_retried_after_five_minutes_too() {
    let ws = tempdir().expect("ws");
    std::fs::write(ws.path().join("DESIGN.md"), "# x\n").expect("write");
    let clock = Arc::new(FakeClock::new(0));
    let runs = Arc::new(AtomicUsize::new(0));
    let runs_c = Arc::clone(&runs);
    let reader = DesignMdReader::new(DesignMdReaderDeps {
        clock: Some(Arc::clone(&clock) as Arc<dyn aiden_core::Clock>),
        run: Some(Arc::new(move |_req, _opts| {
            let runs_c = Arc::clone(&runs_c);
            Box::pin(async move {
                let n = runs_c.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    Ok(LintOutcome::Err { status: LintFailureStatus::TimedOut, cause: None })
                } else {
                    Ok(LintOutcome::Ok(DesignMdWorkerResponse::Export(DesignMdExportResult {
                        success: true,
                        text: Some(":root {}".to_owned()),
                        errors: None,
                    })))
                }
            })
        })),
        ..DesignMdReaderDeps::default()
    });
    assert!(matches!(
        reader.export(ws.path(), &at("DESIGN.md"), DesignMdExportFormat::CssVars, None).await.expect("e1"),
        DesignMdExportState::Failed { status: LintFailureStatus::TimedOut, .. }
    ));
    assert!(matches!(
        reader.export(ws.path(), &at("DESIGN.md"), DesignMdExportFormat::CssVars, None).await.expect("e2"),
        DesignMdExportState::Failed { status: LintFailureStatus::TimedOut, .. }
    ));
    clock.advance(5 * 60_000);
    assert!(matches!(
        reader.export(ws.path(), &at("DESIGN.md"), DesignMdExportFormat::CssVars, None).await.expect("e3"),
        DesignMdExportState::Ok { .. }
    ));
    assert_eq!(runs.load(Ordering::SeqCst), 2);
}

/// ts: after the linter fails to load in time, no more workers start this run
#[tokio::test]
async fn after_the_linter_fails_to_load_in_time_no_more_workers_start_this_run() {
    let ws = tempdir().expect("ws");
    std::fs::write(ws.path().join("DESIGN.md"), "# x\n").expect("write");
    let runs = Arc::new(AtomicUsize::new(0));
    let runs_c = Arc::clone(&runs);
    let reader = DesignMdReader::new(DesignMdReaderDeps {
        run: Some(Arc::new(move |_req, _opts| {
            let runs_c = Arc::clone(&runs_c);
            Box::pin(async move {
                runs_c.fetch_add(1, Ordering::SeqCst);
                Ok(LintOutcome::Err {
                    status: LintFailureStatus::LinterUnavailable,
                    cause: Some(LintFailureCause::LoadTimeout),
                })
            })
        })),
        ..DesignMdReaderDeps::default()
    });
    assert_eq!(
        reader
            .read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting())
            .await
            .expect("r1")
            .status_str(),
        "linter-unavailable"
    );
    std::fs::write(ws.path().join("DESIGN.md"), "# y\n").expect("write y");
    assert_eq!(
        reader
            .read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting())
            .await
            .expect("r2")
            .status_str(),
        "linter-unavailable"
    );
    assert!(matches!(
        reader.lint_content("# z\n", None).await.expect("lc"),
        aiden_design_canvas::design_md::reader::DesignMdContentState::Failed {
            status: LintFailureStatus::LinterUnavailable
        }
    ));
    assert!(matches!(
        reader.export(ws.path(), &at("DESIGN.md"), DesignMdExportFormat::CssVars, None).await.expect("exp"),
        DesignMdExportState::Failed { status: LintFailureStatus::LinterUnavailable, .. }
    ));
    assert_eq!(runs.load(Ordering::SeqCst), 1);
}

/// ts: a linter that can't load for another reason is tried again next time
#[tokio::test]
async fn a_linter_that_cant_load_for_another_reason_is_tried_again_next_time() {
    let ws = tempdir().expect("ws");
    std::fs::write(ws.path().join("DESIGN.md"), "# x\n").expect("write");
    let runs = Arc::new(AtomicUsize::new(0));
    let runs_c = Arc::clone(&runs);
    let reader = DesignMdReader::new(DesignMdReaderDeps {
        run: Some(Arc::new(move |_req, _opts| {
            let runs_c = Arc::clone(&runs_c);
            Box::pin(async move {
                runs_c.fetch_add(1, Ordering::SeqCst);
                Ok(LintOutcome::Err { status: LintFailureStatus::LinterUnavailable, cause: None })
            })
        })),
        ..DesignMdReaderDeps::default()
    });
    let _ = reader.read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting()).await.expect("r1");
    let _ = reader.read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting()).await.expect("r2");
    assert_eq!(runs.load(Ordering::SeqCst), 2);
}

/// ts: an export over 64 KiB is kept only as its size
#[tokio::test]
async fn an_export_over_64_kib_is_kept_only_as_its_size() {
    let ws = tempdir().expect("ws");
    std::fs::write(ws.path().join("DESIGN.md"), "# x\n").expect("write");
    let big = "x".repeat(DESIGN_MD_MAX_BYTES + 1);
    let runs = Arc::new(AtomicUsize::new(0));
    let runs_c = Arc::clone(&runs);
    let reader = DesignMdReader::new(DesignMdReaderDeps {
        run: Some(Arc::new(move |_req, _opts| {
            let runs_c = Arc::clone(&runs_c);
            let big = big.clone();
            Box::pin(async move {
                runs_c.fetch_add(1, Ordering::SeqCst);
                Ok(LintOutcome::Ok(DesignMdWorkerResponse::Export(DesignMdExportResult {
                    success: true,
                    text: Some(big),
                    errors: None,
                })))
            })
        })),
        ..DesignMdReaderDeps::default()
    });
    let first = reader.export(ws.path(), &at("DESIGN.md"), DesignMdExportFormat::Dtcg, None).await.expect("e1");
    assert_eq!(
        first,
        DesignMdExportState::Oversized {
            path: "DESIGN.md".to_owned(),
            source: DesignMdSource::Workspace,
            bytes: DESIGN_MD_MAX_BYTES + 1,
        }
    );
    assert_eq!(reader.export(ws.path(), &at("DESIGN.md"), DesignMdExportFormat::Dtcg, None).await.expect("e2"), first);
    assert_eq!(runs.load(Ordering::SeqCst), 1);
}

/// ts: long finding paths, rules, section names and omitted entries are bounded
#[tokio::test]
async fn long_finding_paths_rules_section_names_and_omitted_entries_are_bounded() {
    let ws = tempdir().expect("ws");
    std::fs::write(ws.path().join("DESIGN.md"), "# x\n").expect("write");
    let long = "L".repeat(5_000);
    let long_c = long.clone();
    let reader = DesignMdReader::new(DesignMdReaderDeps {
        run: Some(Arc::new(move |_req, _opts| {
            let long = long_c.clone();
            Box::pin(async move {
                let mut res = empty_lint_result();
                res.findings = vec![DesignMdFinding {
                    severity: DesignMdSeverity::Warning,
                    rule: Some(long.clone()),
                    path: Some(long.clone()),
                    message: "m".to_owned(),
                }];
                res.sections = vec![long.clone()];
                res.omitted = (0..100)
                    .map(|i| DesignMdOmitted { section: format!("{i}{long}"), reason: Some(long.clone()) })
                    .collect();
                Ok(LintOutcome::Ok(DesignMdWorkerResponse::Lint(res)))
            })
        })),
        ..DesignMdReaderDeps::default()
    });
    let state = expect_ok(
        reader.read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting()).await.expect("read"),
    );
    assert!(state.findings[0].rule.as_deref().unwrap_or("").chars().count() <= 200);
    assert!(state.findings[0].path.as_deref().unwrap_or("").chars().count() <= 200);
    assert!(state.sections[0].chars().count() <= 200);
    assert_eq!(state.omitted.len(), 40);
    for entry in &state.omitted {
        assert!(entry.section.chars().count() <= 200);
        assert!(entry.reason.as_deref().unwrap_or("").chars().count() <= 200);
    }
    assert!(state.omitted[0].section.starts_with("0L"));
}

/// ts: 3d: exportContent gives the same CSS as export on the same text, from one worker run
#[tokio::test]
async fn export_content_gives_the_same_css_as_export_on_the_same_text_from_one_worker_run() {
    let ws = tempdir().expect("ws");
    let (reader, runs) = counting_reader(None);
    let text = fixture("valid.md");
    std::fs::write(ws.path().join("DESIGN.md"), &text).expect("write");
    let from_text = reader.export_content(&text, DesignMdExportFormat::CssVars, None).await.expect("ec");
    let DesignMdContentExportState::Ok { text: text_css } = from_text else {
        panic!("expected ok: {from_text:?}");
    };
    let from_file = reader.export(ws.path(), &at("DESIGN.md"), DesignMdExportFormat::CssVars, None).await.expect("ef");
    let DesignMdExportState::Ok { text: file_css, .. } = from_file else {
        panic!("expected ok: {from_file:?}");
    };
    assert_eq!(file_css, text_css);
    assert!(text_css.contains("--"));
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    assert_eq!(
        reader
            .export_content(&"x".repeat(DESIGN_MD_MAX_BYTES + 1), DesignMdExportFormat::CssVars, None)
            .await
            .expect("big"),
        DesignMdContentExportState::TooLarge { size: DESIGN_MD_MAX_BYTES + 1 }
    );
    assert_eq!(runs.load(Ordering::SeqCst), 1);
}

/// ts: the ok state carries components and prose from the one pinned read
#[tokio::test]
async fn the_ok_state_carries_components_and_prose_from_the_one_pinned_read() {
    let ws = tempdir().expect("ws");
    let file = ws.path().join("DESIGN.md");
    std::fs::write(&file, fixture("valid.md")).expect("write");
    let reads = Arc::new(AtomicUsize::new(0));
    let reads_c = Arc::clone(&reads);
    let file_c = file.clone();
    let reader = DesignMdReader::new(DesignMdReaderDeps {
        before_read: Some(Arc::new(move || {
            let reads_c = Arc::clone(&reads_c);
            Box::pin(async move {
                reads_c.fetch_add(1, Ordering::SeqCst);
            })
        })),
        run: Some(Arc::new(move |req, opts| {
            let file_c = file_c.clone();
            Box::pin(async move {
                std::fs::write(&file_c, "---\nname: Changed\n---\n\n## Overview\n\nA SECOND READ.\n").expect("rewrite");
                run_design_md_worker(req, opts).await
            })
        })),
        ..DesignMdReaderDeps::default()
    });
    let state = expect_ok(
        reader.read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting()).await.expect("read"),
    );
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    assert_eq!(
        state.prose,
        DesignMdProse {
            overview: Some(vec![ProseBlock {
                block_type: ProseBlockType::P,
                text: "Calm and legible, with one strong accent.".to_owned(),
            }]),
            dos_and_donts: Some(vec![ProseBlock {
                block_type: ProseBlockType::P,
                text: "Do keep one accent per screen.".to_owned(),
            }]),
        }
    );
    assert_eq!(
        state.components,
        vec![DesignMdComponent {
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
            ],
        }]
    );
    assert!(!serde_json::to_string(&state).expect("ser").contains("A SECOND READ"));
}

/// ts: a lint result over the caps is cut to 40 × 20 × 200 by the reader too
#[tokio::test]
async fn a_lint_result_over_the_caps_is_cut_to_40_x_20_x_200_by_the_reader_too() {
    let ws = tempdir().expect("ws");
    std::fs::write(ws.path().join("DESIGN.md"), "---\nname: Caps\n---\n\n## Overview\n").expect("write");
    let long = "z".repeat(5_000);
    let components: Vec<DesignMdComponent> = (0..50)
        .map(|i| DesignMdComponent {
            name: if i == 0 { long.clone() } else { format!("c{i}") },
            properties: (0..30)
                .map(|p| DesignMdComponentProperty {
                    name: if p == 0 { long.clone() } else { format!("p{p}") },
                    kind: "value".to_owned(),
                    value: long.clone(),
                })
                .collect(),
        })
        .collect();
    let reader = DesignMdReader::new(DesignMdReaderDeps {
        run: Some(Arc::new(move |_req, _opts| {
            let comps = components.clone();
            Box::pin(async move {
                let mut res = empty_lint_result();
                res.sections = vec!["Overview".to_owned()];
                res.components = comps;
                Ok(LintOutcome::Ok(DesignMdWorkerResponse::Lint(res)))
            })
        })),
        ..DesignMdReaderDeps::default()
    });
    let state = expect_ok(
        reader.read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting()).await.expect("read"),
    );
    assert_eq!(state.components.len(), 40);
    for comp in &state.components {
        assert!(comp.name.chars().count() <= 200);
        assert_eq!(comp.properties.len(), 20);
        for prop in &comp.properties {
            assert!(prop.name.chars().count() <= 200);
            assert!(prop.value.chars().count() <= 200);
            assert!(prop.kind.chars().count() <= 200);
        }
    }
    assert_eq!(state.components[0].name.chars().count(), 200);
    assert_eq!(state.components[0].properties[0].value.chars().count(), 200);

    let older = DesignMdReader::new(DesignMdReaderDeps {
        run: Some(Arc::new(|_req, _opts| {
            Box::pin(async { Ok(LintOutcome::Ok(DesignMdWorkerResponse::Lint(empty_lint_result()))) })
        })),
        ..DesignMdReaderDeps::default()
    });
    assert!(
        expect_ok(
            older.read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting()).await.expect("older")
        )
        .components
        .is_empty()
    );
}

/// ts: 6b componentRefs is opt-in, updates live on canvas file create/delete without editing DESIGN.md, and returns on lint-failed/timed-out (m9)
#[tokio::test]
async fn component_refs_is_opt_in_updates_live_and_returns_on_lint_failed_or_timed_out() {
    let ws = tempdir().expect("ws");
    let md = "---\nname: Demo\n---\n\n## Components\n\n### button\n@src/Button.canvas.tsx#Primary\n";
    std::fs::write(ws.path().join("DESIGN.md"), md).expect("write");

    let reader = DesignMdReader::new(DesignMdReaderDeps {
        run: Some(Arc::new(|_req, _opts| {
            Box::pin(async { Ok(LintOutcome::Ok(DesignMdWorkerResponse::Lint(empty_lint_result()))) })
        })),
        ..DesignMdReaderDeps::default()
    });

    let plain = expect_ok(
        reader.read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default_reporting()).await.expect("plain"),
    );
    assert!(plain.component_refs.is_none());

    let opts = DesignMdReadOptions { report: true, signal: None, component_refs_app_root: Some(".".to_owned()) };
    let r1 = expect_ok(reader.read(ws.path(), &at("DESIGN.md"), opts.clone()).await.expect("r1"));
    assert_eq!(
        r1.component_refs,
        Some(vec![DesignMdComponentRef {
            file: "src/Button.canvas.tsx".to_owned(),
            export_name: Some("Primary".to_owned()),
            component_name: Some("button".to_owned()),
            status: DesignMdComponentRefStatus::Missing,
        }])
    );

    std::fs::create_dir_all(ws.path().join("src")).expect("mkdir src");
    std::fs::write(ws.path().join("src/Button.canvas.tsx"), "export function Primary() { return null; }\n")
        .expect("write button");
    let r2 = expect_ok(reader.read(ws.path(), &at("DESIGN.md"), opts.clone()).await.expect("r2"));
    assert_eq!(
        r2.component_refs,
        Some(vec![DesignMdComponentRef {
            file: "src/Button.canvas.tsx".to_owned(),
            export_name: Some("Primary".to_owned()),
            component_name: Some("button".to_owned()),
            status: DesignMdComponentRefStatus::Ok,
        }])
    );

    std::fs::remove_file(ws.path().join("src/Button.canvas.tsx")).expect("rm button");
    let r3 = expect_ok(reader.read(ws.path(), &at("DESIGN.md"), opts.clone()).await.expect("r3"));
    assert_eq!(
        r3.component_refs,
        Some(vec![DesignMdComponentRef {
            file: "src/Button.canvas.tsx".to_owned(),
            export_name: Some("Primary".to_owned()),
            component_name: Some("button".to_owned()),
            status: DesignMdComponentRefStatus::Missing,
        }])
    );

    let failing_reader = DesignMdReader::new(DesignMdReaderDeps {
        run: Some(Arc::new(|_req, _opts| {
            Box::pin(async { Ok(LintOutcome::Err { status: LintFailureStatus::LintFailed, cause: None }) })
        })),
        ..DesignMdReaderDeps::default()
    });
    let failed = failing_reader.read(ws.path(), &at("DESIGN.md"), opts).await.expect("failed");
    assert_eq!(
        failed,
        DesignMdState::Failed {
            path: "DESIGN.md".to_owned(),
            source: DesignMdSource::Workspace,
            status: LintFailureStatus::LintFailed,
            component_refs: Some(vec![DesignMdComponentRef {
                file: "src/Button.canvas.tsx".to_owned(),
                export_name: Some("Primary".to_owned()),
                component_name: Some("button".to_owned()),
                status: DesignMdComponentRefStatus::Missing,
            }]),
        }
    );
}

#[tokio::test]
async fn d9_panicking_leader_cleans_in_flight_entries_for_reads_and_exports() {
    let ws = tempdir().expect("ws");
    let valid = fixture("valid.md");
    std::fs::write(ws.path().join("DESIGN.md"), &valid).expect("write");

    let calls = Arc::new(AtomicUsize::new(0));
    let calls_c = Arc::clone(&calls);
    let reader = DesignMdReader::new(DesignMdReaderDeps {
        run: Some(Arc::new(move |req, _opts| {
            let n = calls_c.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                if n == 0 || n == 2 {
                    panic!("simulated leader panic on call {n}");
                }
                match req {
                    DesignMdWorkerRequest::Lint { content } => Ok(LintOutcome::Ok(DesignMdWorkerResponse::Lint(
                        aiden_design_canvas::design_md::linter::lint_design_md(&content),
                    ))),
                    DesignMdWorkerRequest::Export { content, format } => {
                        Ok(LintOutcome::Ok(DesignMdWorkerResponse::Export(
                            aiden_design_canvas::design_md::linter::export_design_md(&content, format),
                        )))
                    }
                }
            })
        })),
        ..DesignMdReaderDeps::default()
    });

    // 1. Read: call 0 panics -> returns Failed (not hanging), call 1 recovers cleanly.
    let first_read = tokio::time::timeout(
        Duration::from_secs(2),
        reader.read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default()),
    )
    .await
    .expect("first read must not hang")
    .expect("first read returns state");
    assert!(matches!(first_read, DesignMdState::Failed { status: LintFailureStatus::LintFailed, .. }));

    let second_read = tokio::time::timeout(
        Duration::from_secs(2),
        reader.read(ws.path(), &at("DESIGN.md"), DesignMdReadOptions::default()),
    )
    .await
    .expect("second read must not hang after leader panic")
    .expect("second read succeeds");
    assert!(matches!(second_read, DesignMdState::Ok(_)));

    // 2. Export: call 2 panics -> returns Failed (not hanging), call 3 recovers cleanly.
    let first_exp = tokio::time::timeout(
        Duration::from_secs(2),
        reader.export_content(&valid, DesignMdExportFormat::CssVars, None),
    )
    .await
    .expect("first export must not hang")
    .expect("first export returns state");
    assert!(matches!(first_exp, DesignMdContentExportState::Failed { status: LintFailureStatus::LintFailed }));

    let second_exp = tokio::time::timeout(
        Duration::from_secs(2),
        reader.export_content(&valid, DesignMdExportFormat::CssVars, None),
    )
    .await
    .expect("second export must not hang after leader panic")
    .expect("second export succeeds");
    assert!(matches!(second_exp, DesignMdContentExportState::Ok { .. }));
}

#[test]
fn d15_read_options_default_reports_and_cut_chars_counts_utf16_units() {
    use aiden_design_canvas::design_md::support::cut_chars;

    assert!(DesignMdReadOptions::default().report);
    // "😀" is 2 UTF-16 code units; "a😀b" is 4 UTF-16 units.
    assert_eq!(cut_chars("a😀b", 4), "a😀b");
    assert_eq!(cut_chars("a😀b", 3), "a…");
}
