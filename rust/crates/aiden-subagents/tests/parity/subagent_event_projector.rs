//! port-of: main/services/subagents/subagent-event-projector.test.ts

use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_subagents::event_projector::{
    FinishSubagentRunInput, LiveSubagentContextUsage, MAX_SUBAGENT_TELEMETRY_WRITES_PER_RUN, RegisterSubagentRunInput,
    SubagentEventProjector, SubagentEventProjectorOptions,
};
use aiden_subagents::safe_text::{
    contains_high_confidence_secret, contains_high_confidence_secret_including_encodings,
    sanitize_subagent_snapshot_text, sanitize_subagent_snapshot_text_with_facts,
};
use aiden_subagents::wire::{
    MAX_SUBAGENT_MILESTONES, SubagentContextModeV2, SubagentExecutionModeV2, SubagentMilestoneKind,
    SubagentProjectionNoticeKind, SubagentRole, SubagentRunSnapshotV1, SubagentRunSnapshotV2, SubagentRunState,
    SubagentRunStateV2, parse_subagent_message_reference_v1, parse_subagent_run_snapshot_v1,
    subagent_message_reference,
};
use base64::Engine as _;
use serde_json::json;

fn base32_encode(value: &str, alphabet: &str, padded: bool) -> String {
    let alpha = alphabet.as_bytes();
    let mut bits: u32 = 0;
    let mut bit_count: u32 = 0;
    let mut encoded = String::new();
    for &byte in value.as_bytes() {
        bits = (bits << 8) | u32::from(byte);
        bit_count += 8;
        while bit_count >= 5 {
            bit_count -= 5;
            encoded.push(alpha[((bits >> bit_count) & 31) as usize] as char);
            bits &= (1u32 << bit_count) - 1;
        }
    }
    if bit_count > 0 {
        encoded.push(alpha[((bits << (5 - bit_count)) & 31) as usize] as char);
    }
    if padded {
        while !encoded.len().is_multiple_of(8) {
            encoded.push('=');
        }
    }
    encoded
}

fn hex_encode(value: &str) -> String {
    value.as_bytes().iter().map(|b| format!("{b:02x}")).collect()
}

fn percent_encode_component(value: &str) -> String {
    let mut out = String::new();
    for &b in value.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn irregular_wrap(value: &str) -> String {
    let widths = [4usize, 7, 5, 9];
    let mut chunks = Vec::new();
    let mut offset = 0usize;
    let mut w_idx = 0usize;
    while offset < value.len() {
        let end = (offset + widths[w_idx % widths.len()]).min(value.len());
        chunks.push(&value[offset..end]);
        offset = end;
        w_idx += 1;
    }
    chunks.join("  ")
}

fn frame_wrapped_encoding(value: &str) -> String {
    format!("ALPHA BRAVO CIVIC DELTA HOTEL {value} INDIA JULIET KILO MANGO NOVEL")
}

fn js_unicode_escapes(value: &str, braced: bool) -> String {
    value
        .chars()
        .map(|c| {
            let cp = c as u32;
            if braced { format!("\\u{{{cp:x}}}") } else { format!("\\u{cp:04x}") }
        })
        .collect()
}

fn js_hex_escapes(value: &str) -> String {
    value.as_bytes().iter().map(|b| format!("\\x{b:02x}")).collect()
}

fn js_octal_escapes(value: &str) -> String {
    value.as_bytes().iter().map(|b| format!("\\{b:03o}")).collect()
}

fn make_projector(
    gen_id: &str,
    chat_id: &str,
    ws_id: &str,
    clock: Arc<AtomicI64>,
    emitted: Option<Arc<Mutex<Vec<SubagentRunSnapshotV1>>>>,
    ctx_cb: Option<Arc<dyn Fn(LiveSubagentContextUsage) + Send + Sync>>,
) -> SubagentEventProjector {
    SubagentEventProjector::new(SubagentEventProjectorOptions {
        generation_id: gen_id.to_owned(),
        chat_id: chat_id.to_owned(),
        workspace_id: ws_id.to_owned(),
        persist: emitted.map(|e| {
            Arc::new(move |snap: SubagentRunSnapshotV1| {
                let e = e.clone();
                Box::pin(async move {
                    e.lock().unwrap().push(snap);
                    Ok(())
                }) as std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send>>
            }) as aiden_subagents::event_projector::PersistSnapshotFn
        }),
        publish: None,
        publish_context_usage: ctx_cb,
        now: Some(Arc::new(move || clock.load(Ordering::SeqCst))),
    })
}

fn reg(
    run_id: &str,
    gen_id: &str,
    chat_id: &str,
    ws_id: &str,
    role: SubagentRole,
    label: &str,
    task: &str,
    model_id: &str,
    ctx_window: Option<u64>,
) -> RegisterSubagentRunInput {
    RegisterSubagentRunInput {
        run_id: run_id.to_owned(),
        group_id: format!("{gen_id}:group-1"),
        generation_id: gen_id.to_owned(),
        child_id: format!("child-{run_id}"),
        chat_id: chat_id.to_owned(),
        workspace_id: ws_id.to_owned(),
        role,
        label: label.to_owned(),
        task: task.to_owned(),
        model_id: model_id.to_owned(),
        model_selection_source: None,
        context_window: ctx_window,
    }
}

// 1
/// ts: projector emits only bounded safe lifecycle snapshots with monotonic revisions
#[tokio::test]
async fn projector_emits_only_bounded_safe_lifecycle_snapshots_with_monotonic_revisions() {
    let clock = Arc::new(AtomicI64::new(1_000));
    let emitted = Arc::new(Mutex::new(Vec::new()));
    let projector = make_projector("generation-1", "chat-1", "workspace-1", clock.clone(), Some(emitted.clone()), None);
    projector
        .register(reg(
            "run-1",
            "generation-1",
            "chat-1",
            "workspace-1",
            SubagentRole::Reviewer,
            "Review credentials",
            "Do not expose OPENAI_API_KEY=super-secret-value.\nInspect /Users/example/private.",
            "model-1",
            None,
        ))
        .unwrap();
    clock.fetch_add(1, Ordering::SeqCst);
    projector.mark_starting("run-1");
    clock.fetch_add(1, Ordering::SeqCst);
    projector.mark_running("run-1");
    clock.fetch_add(1, Ordering::SeqCst);
    projector.record_turn_usage("run-1", 1, 0);
    clock.fetch_add(1, Ordering::SeqCst);
    projector.record_tool_start("run-1", "read_file");
    clock.fetch_add(200, Ordering::SeqCst);
    projector.record_text_delta("run-1", "Found\t/Users/example/private and Bearer abcdefghijklmnop.");
    clock.fetch_add(1, Ordering::SeqCst);
    projector.record_turn_usage("run-1", 0, 42);
    clock.fetch_add(1, Ordering::SeqCst);
    projector.finish(FinishSubagentRunInput {
        run_id: "run-1".to_owned(),
        state: SubagentRunState::Completed,
        report: Some("Clean. Source was /Users/example/private.".to_owned()),
        error: None,
        warnings: Vec::new(),
        turns: None,
        tools: None,
        tokens: None,
        report_truncated: false,
    });
    projector.flush().await;

    let snapshots = projector.snapshots();
    assert_eq!(snapshots.len(), 1);
    let final_snap = &snapshots[0];
    assert_eq!(final_snap.state, SubagentRunState::Completed);
    assert_eq!(final_snap.turns, 1);
    assert_eq!(final_snap.tools, 1);
    assert_eq!(final_snap.tokens, 42);
    assert_eq!(final_snap.milestones, Some(vec![SubagentMilestoneKind::Reading, SubagentMilestoneKind::Composing]));
    assert!(final_snap.task_preview.contains("[REDACTED"));
    assert!(final_snap.latest_text.as_deref().unwrap_or("").contains("[REDACTED ABSOLUTE PATH]"));
    assert!(!final_snap.latest_text.as_deref().unwrap_or("").contains('\t'));
    assert!(final_snap.terminal_markdown.as_deref().unwrap_or("").contains("[REDACTED ABSOLUTE PATH]"));
    assert_eq!(final_snap.projection_notices, Some(vec![SubagentProjectionNoticeKind::DisplayFiltered]));

    let em = emitted.lock().unwrap();
    assert!(em.len() >= 6);
    for pair in em.windows(2) {
        assert!(pair[1].revision > pair[0].revision);
    }
    for s in em.iter() {
        assert!(parse_subagent_run_snapshot_v1(&serde_json::to_value(s).unwrap()).is_some());
    }
}

// 2
/// ts: long task previews remain renderer-safe after privacy-sensitive truncation
#[test]
fn long_task_previews_remain_renderer_safe_after_privacy_sensitive_truncation() {
    let clock = Arc::new(AtomicI64::new(1));
    let projector =
        make_projector("generation-long-preview", "chat-long-preview", "workspace-long-preview", clock, None, None);
    let task =
        "Review the workspace implementation for correctness architecture performance and maintainability. ".repeat(3);
    projector
        .register(reg(
            "run-long-preview",
            "generation-long-preview",
            "chat-long-preview",
            "workspace-long-preview",
            SubagentRole::Reviewer,
            "Review implementation",
            &task,
            "model-long-preview",
            None,
        ))
        .unwrap();
    let snap = &projector.snapshots()[0];
    assert!(parse_subagent_run_snapshot_v1(&serde_json::to_value(snap).unwrap()).is_some());
    assert!(snap.task_preview.chars().count() <= 240);
    assert_eq!(sanitize_subagent_snapshot_text(&snap.task_preview), snap.task_preview);
    assert!(snap.task_preview.ends_with("... [task preview truncated]"));
    assert_eq!(snap.projection_notices, Some(vec![SubagentProjectionNoticeKind::TaskTruncated]));
}

// 3
/// ts: literal projection-marker prose does not claim producer transformations
#[test]
fn literal_projection_marker_prose_does_not_claim_producer_transformations() {
    let clock = Arc::new(AtomicI64::new(1));
    let projector = make_projector(
        "generation-literal-markers",
        "chat-literal-markers",
        "workspace-literal-markers",
        clock,
        None,
        None,
    );
    projector
        .register(reg(
            "run-literal-markers",
            "generation-literal-markers",
            "chat-literal-markers",
            "workspace-literal-markers",
            SubagentRole::Reviewer,
            "Review marker docs",
            "Document ... [task preview truncated] and [REDACTED ENCODED TEXT] literally.",
            "model-literal-markers",
            None,
        ))
        .unwrap();
    projector.finish(FinishSubagentRunInput {
        run_id: "run-literal-markers".to_owned(),
        state: SubagentRunState::Completed,
        report: Some("Literal examples: ... [report truncated] and [REDACTED CREDENTIAL].".to_owned()),
        error: None,
        warnings: Vec::new(),
        turns: None,
        tools: None,
        tokens: None,
        report_truncated: false,
    });
    let snap = &projector.snapshots()[0];
    assert_eq!(snap.projection_notices, None);
    assert!(snap.task_preview.contains("[task preview truncated]"));
    assert!(snap.terminal_markdown.as_deref().unwrap_or("").contains("[REDACTED CREDENTIAL]"));
}

// 4
/// ts: producer summary truncation is explicit and literal report markers remain inert
#[test]
fn producer_summary_truncation_is_explicit_and_literal_report_markers_remain_inert() {
    let clock = Arc::new(AtomicI64::new(1));
    let projector = make_projector("gen-trunc", "chat-trunc", "ws-trunc", clock, None, None);
    projector
        .register(reg(
            "run-trunc",
            "gen-trunc",
            "chat-trunc",
            "ws-trunc",
            SubagentRole::Reviewer,
            "Review summary",
            "Review safe documentation",
            "model-1",
            None,
        ))
        .unwrap();
    let summary = "Literal ... [middle of child summary truncated] ... marker.";
    projector.finish(FinishSubagentRunInput {
        run_id: "run-trunc".to_owned(),
        state: SubagentRunState::Completed,
        report: Some(summary.to_owned()),
        error: None,
        warnings: Vec::new(),
        turns: None,
        tools: None,
        tokens: None,
        report_truncated: true,
    });
    let snap = &projector.snapshots()[0];
    assert_eq!(snap.terminal_markdown.as_deref(), Some(summary));
    assert_eq!(snap.projection_notices, Some(vec![SubagentProjectionNoticeKind::ReportTruncated]));
}

// 5
/// ts: failed turn-limit notes retain truncation provenance and failed status
#[test]
fn failed_turn_limit_notes_retain_truncation_provenance_and_failed_status() {
    let clock = Arc::new(AtomicI64::new(1));
    let projector = make_projector("gen-limit", "chat-limit", "ws-limit", clock, None, None);
    projector
        .register(reg(
            "run-limit",
            "gen-limit",
            "chat-limit",
            "ws-limit",
            SubagentRole::Scout,
            "Inspect",
            "Investigate a bounded question",
            "model-1",
            None,
        ))
        .unwrap();
    projector.finish(FinishSubagentRunInput {
        run_id: "run-limit".to_owned(),
        state: SubagentRunState::Failed,
        report: Some("Incomplete observation.".to_owned()),
        error: None,
        warnings: vec![
            "The child reached its turn limit. These are incomplete, unverified partial findings.".to_owned(),
        ],
        turns: None,
        tools: None,
        tokens: None,
        report_truncated: true,
    });
    let snap = &projector.snapshots()[0];
    assert_eq!(snap.state, SubagentRunState::Failed);
    assert_eq!(snap.terminal_markdown.as_deref(), Some("Incomplete observation."));
    assert_eq!(snap.projection_notices, Some(vec![SubagentProjectionNoticeKind::ReportTruncated]));
}

// 6
/// ts: label and model privacy projection contributes explicit display provenance
#[test]
fn label_and_model_privacy_projection_contributes_explicit_display_provenance() {
    for (idx, (label, model_id, exp_label, exp_model)) in [
        ("token=actual-secret-value", "safe-model", "token=[REDACTED]", "safe-model"),
        ("Safe label", "token=actual-secret-value", "Safe label", "token=[REDACTED]"),
    ]
    .into_iter()
    .enumerate()
    {
        let clock = Arc::new(AtomicI64::new(1));
        let g = format!("gen-lm-{idx}");
        let projector = make_projector(&g, "chat-lm", "ws-lm", clock, None, None);
        projector
            .register(reg(
                &format!("run-lm-{idx}"),
                &g,
                "chat-lm",
                "ws-lm",
                SubagentRole::Reviewer,
                label,
                "Review safe documentation",
                model_id,
                None,
            ))
            .unwrap();
        let snap = &projector.snapshots()[0];
        assert_eq!(snap.label, exp_label);
        assert_eq!(snap.model_id, exp_model);
        assert_eq!(snap.projection_notices, Some(vec![SubagentProjectionNoticeKind::DisplayFiltered]));
    }
    let clock = Arc::new(AtomicI64::new(1));
    let literal = make_projector("gen-lit", "chat-lit", "ws-lit", clock, None, None);
    literal
        .register(reg(
            "run-lit",
            "gen-lit",
            "chat-lit",
            "ws-lit",
            SubagentRole::Reviewer,
            "Label [REDACTED] literal",
            "Review safe documentation",
            "model [REDACTED ENCODED TEXT] literal",
            None,
        ))
        .unwrap();
    assert_eq!(literal.snapshots()[0].projection_notices, None);
}

// 7
/// ts: privacy provenance survives literal markers beside generated replacements
#[test]
fn privacy_provenance_survives_literal_markers_beside_generated_replacements() {
    let encoded_secret = base64::engine::general_purpose::STANDARD.encode("OPENAI_API_KEY=actual-secret-value");
    let cases = [
        ("Literal [REDACTED] token=actual-secret-value".to_owned(), "Literal [REDACTED] token=[REDACTED]"),
        (format!("Literal [REDACTED ENCODED TEXT] {encoded_secret}"), "[REDACTED ENCODED TEXT]"),
    ];
    for (idx, (task, expected)) in cases.iter().enumerate() {
        let sanitized = sanitize_subagent_snapshot_text_with_facts(task);
        assert_eq!(sanitized.text, *expected);
        assert!(sanitized.redacted);
        let clock = Arc::new(AtomicI64::new(1));
        let g = format!("gen-mix-{idx}");
        let proj = make_projector(&g, "chat-mix", "ws-mix", clock, None, None);
        proj.register(reg(
            &format!("run-mix-{idx}"),
            &g,
            "chat-mix",
            "ws-mix",
            SubagentRole::Reviewer,
            "Review marker docs",
            task,
            "model-mix",
            None,
        ))
        .unwrap();
        let snap = &proj.snapshots()[0];
        assert_eq!(snap.task_preview, *expected);
        assert_eq!(snap.projection_notices, Some(vec![SubagentProjectionNoticeKind::DisplayFiltered]));
    }

    let clock = Arc::new(AtomicI64::new(1));
    let res_proj = make_projector("gen-mix-res", "chat-mix", "ws-mix", clock, None, None);
    res_proj
        .register(reg(
            "run-mix-res",
            "gen-mix-res",
            "chat-mix",
            "ws-mix",
            SubagentRole::Reviewer,
            "Review marker docs",
            "Review safe documentation",
            "model-mix",
            None,
        ))
        .unwrap();
    res_proj.finish(FinishSubagentRunInput {
        run_id: "run-mix-res".to_owned(),
        state: SubagentRunState::Completed,
        report: Some("Literal [REDACTED] token=actual-secret-value".to_owned()),
        error: None,
        warnings: Vec::new(),
        turns: None,
        tools: None,
        tokens: None,
        report_truncated: false,
    });
    let terminal = &res_proj.snapshots()[0];
    assert_eq!(terminal.terminal_markdown.as_deref(), Some("Literal [REDACTED] token=[REDACTED]"));
    assert_eq!(terminal.projection_notices, Some(vec![SubagentProjectionNoticeKind::DisplayFiltered]));
}

// 8
/// ts: multiline provider failures produce valid single-line warnings and errors
#[test]
fn multiline_provider_failures_produce_valid_single_line_warnings_and_errors() {
    let clock = Arc::new(AtomicI64::new(10));
    let proj = make_projector("gen-pe", "chat-pe", "ws-pe", clock.clone(), None, None);
    proj.register(reg(
        "run-pe",
        "gen-pe",
        "chat-pe",
        "ws-pe",
        SubagentRole::Reviewer,
        "Review implementation",
        "Review the workspace.",
        "model-pe",
        None,
    ))
    .unwrap();
    clock.fetch_add(1, Ordering::SeqCst);
    proj.finish(FinishSubagentRunInput {
        run_id: "run-pe".to_owned(),
        state: SubagentRunState::Failed,
        report: Some(String::new()),
        error: None,
        warnings: vec![
            "Provider request failed.\nRetry after checking /Users/example/private and token=secret-value-here."
                .to_owned(),
        ],
        turns: None,
        tools: None,
        tokens: None,
        report_truncated: false,
    });
    let snap = &proj.snapshots()[0];
    assert!(parse_subagent_run_snapshot_v1(&serde_json::to_value(snap).unwrap()).is_some());
    assert_eq!(snap.state, SubagentRunState::Failed);
    let err = snap.error.as_deref().unwrap_or("");
    let w = snap.warnings.first().map(String::as_str).unwrap_or("");
    assert!(!err.contains(['\r', '\n']));
    assert!(!w.contains(['\r', '\n']));
    assert!(err.contains("[REDACTED"));
    assert!(w.contains("[REDACTED"));
    assert_eq!(snap.terminal_markdown, None);
    assert_eq!(snap.latest_text, None);
}

// 9
/// ts: a stopped helper keeps its partial report as the Result and its warning separate
#[test]
fn stopped_helper_keeps_partial_report_as_result_and_warning_separate() {
    let clock = Arc::new(AtomicI64::new(10));
    let proj = make_projector("gen-part", "chat-part", "ws-part", clock.clone(), None, None);
    proj.register(reg(
        "run-part",
        "gen-part",
        "chat-part",
        "ws-part",
        SubagentRole::Reviewer,
        "Cookbook",
        "Write the cookbook.",
        "model-part",
        None,
    ))
    .unwrap();
    clock.fetch_add(1, Ordering::SeqCst);
    proj.finish(FinishSubagentRunInput {
        run_id: "run-part".to_owned(),
        state: SubagentRunState::Interrupted,
        report: Some("Added the soup section.\n\nFiles it changed:\n- cookbook.html".to_owned()),
        error: None,
        warnings: vec![
            "The child was interrupted before completion. These are incomplete, unverified partial findings."
                .to_owned(),
        ],
        turns: None,
        tools: None,
        tokens: None,
        report_truncated: false,
    });
    let snap = &proj.snapshots()[0];
    assert!(parse_subagent_run_snapshot_v1(&serde_json::to_value(snap).unwrap()).is_some());
    assert_eq!(snap.state, SubagentRunState::Interrupted);
    let md = snap.terminal_markdown.as_deref().unwrap_or("");
    assert!(md.contains("Added the soup section."));
    assert!(md.contains("Files it changed:\n- cookbook.html"));
    assert!(!md.contains("interrupted before completion"));
    assert!(snap.warnings[0].contains("incomplete, unverified"));
}

// 10
/// ts: long terminal summaries remain renderer-safe after both display cuts
#[test]
fn long_terminal_summaries_remain_renderer_safe_after_both_display_cuts() {
    let clock = Arc::new(AtomicI64::new(20));
    let proj = make_projector("gen-ls", "chat-ls", "ws-ls", clock.clone(), None, None);
    proj.register(reg(
        "run-ls",
        "gen-ls",
        "chat-ls",
        "ws-ls",
        SubagentRole::Reviewer,
        "Review implementation",
        "Review the workspace.",
        "model-ls",
        None,
    ))
    .unwrap();
    clock.fetch_add(1, Ordering::SeqCst);
    proj.finish(FinishSubagentRunInput {
        run_id: "run-ls".to_owned(),
        state: SubagentRunState::Completed,
        report: Some("Evidence-backed review. ".repeat(600)),
        error: None,
        warnings: Vec::new(),
        turns: None,
        tools: None,
        tokens: None,
        report_truncated: false,
    });
    let snap = &proj.snapshots()[0];
    assert!(parse_subagent_run_snapshot_v1(&serde_json::to_value(snap).unwrap()).is_some());
    assert_eq!(snap.state, SubagentRunState::Completed);
    let lt = snap.latest_text.as_deref().unwrap();
    let md = snap.terminal_markdown.as_deref().unwrap();
    assert!(lt.chars().count() <= 2_000);
    assert!(md.chars().count() <= 12_000);
    assert_eq!(sanitize_subagent_snapshot_text(lt), lt);
    assert_eq!(sanitize_subagent_snapshot_text(md), md);
    assert!(md.ends_with("... [report truncated]"));
    assert_eq!(snap.projection_notices, Some(vec![SubagentProjectionNoticeKind::ReportTruncated]));
}

// 11
/// ts: snapshot parser rejects raw secrets, absolute paths, unknown fields, and invalid terminal state
#[test]
fn snapshot_parser_rejects_raw_secrets_absolute_paths_unknown_fields_and_invalid_terminal_state() {
    let clock = Arc::new(AtomicI64::new(5));
    let proj = make_projector("gen-2", "chat-2", "ws-2", clock, None, None);
    proj.register(reg(
        "run-2",
        "gen-2",
        "chat-2",
        "ws-2",
        SubagentRole::Scout,
        "Scout",
        "Inspect the workspace.",
        "model-2",
        None,
    ))
    .unwrap();
    let valid_val = serde_json::to_value(&proj.snapshots()[0]).unwrap();
    assert!(parse_subagent_run_snapshot_v1(&valid_val).is_some());

    let mut with_notices = valid_val.clone();
    with_notices["projectionNotices"] = json!(["task_truncated", "display_filtered"]);
    assert_eq!(
        parse_subagent_run_snapshot_v1(&with_notices).unwrap().projection_notices,
        Some(vec![SubagentProjectionNoticeKind::TaskTruncated, SubagentProjectionNoticeKind::DisplayFiltered])
    );

    for bad_patch in [
        json!({ "projectionNotices": ["unknown"] }),
        json!({ "projectionNotices": ["task_truncated", "task_truncated"] }),
        json!({ "projectionNotices": ["report_truncated"] }),
        json!({ "latestText": "token=secret-value-here" }),
        json!({ "activity": "/Users/example/private" }),
        json!({ "rawToolArgs": {} }),
        json!({ "milestones": ["read_file"] }),
        json!({ "milestones": vec!["reading"; MAX_SUBAGENT_MILESTONES + 1] }),
        json!({ "terminalMarkdown": "[file](</Users/alice/private file.txt>)" }),
        json!({ "terminalMarkdown": "Cookie: session=abcdefghijklmnop" }),
        json!({ "terminalMarkdown": "-----BEGIN PRIVATE KEY-----\nabcdefghijklmnop\n-----END PRIVATE KEY-----" }),
        json!({ "terminalMarkdown": "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABAQCexample" }),
        json!({ "latestText": "NODE_ENV=production" }),
        json!({ "taskPreview": "Path is /" }),
        json!({ "taskPreview": "Path is C:\\" }),
        json!({ "latestText": "partial child text" }),
        json!({ "terminalMarkdown": "partial child report" }),
        json!({ "error": "partial child error" }),
        json!({ "warnings": ["partial child warning"] }),
        json!({ "runId": "run-\u{212a}" }),
        json!({ "childId": "child-\u{017f}" }),
        json!({ "state": "completed", "updatedAt": 6 }),
    ] {
        let mut candidate = valid_val.clone();
        for (k, v) in bad_patch.as_object().unwrap() {
            candidate[k] = v.clone();
        }
        assert!(parse_subagent_run_snapshot_v1(&candidate).is_none(), "should reject {bad_patch}");
    }
}

// 12
/// ts: projector redacts snapshot-only environment and key material
#[test]
fn projector_redacts_snapshot_only_environment_and_key_material() {
    let clock = Arc::new(AtomicI64::new(50));
    let proj = make_projector("gen-red", "chat-red", "ws-red", clock.clone(), None, None);
    proj.register(reg(
        "run-red",
        "gen-red",
        "chat-red",
        "ws-red",
        SubagentRole::Reviewer,
        "Check NODE_ENV\u{200b}＝production",
        "Inspect [file](<／Users/alice/private file.txt>)",
        "model-red",
        None,
    ))
    .unwrap();
    clock.fetch_add(200, Ordering::SeqCst);
    proj.record_text_delta(
        "run-red",
        "Cookie: session=abcdefghijklmnop\nssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABAQCexample",
    );
    clock.fetch_add(1, Ordering::SeqCst);
    proj.finish(FinishSubagentRunInput {
        run_id: "run-red".to_owned(),
        state: SubagentRunState::Completed,
        report: Some(
            "NODE_ENV=production\n-----BEGIN PRIVATE KEY-----\nabcdefghijklmnop\n-----END PRIVATE KEY-----".to_owned(),
        ),
        error: None,
        warnings: Vec::new(),
        turns: None,
        tools: None,
        tokens: None,
        report_truncated: false,
    });
    let snap = &proj.snapshots()[0];
    let serialized = serde_json::to_string(snap).unwrap();
    for secret in ["production", "Users", "alice", "abcdefghijklmnop", "AAAAB3Nza", "BEGIN PRIVATE KEY"] {
        assert!(!serialized.contains(secret), "leaked {secret} in {serialized}");
    }
    assert!(serialized.contains("REDACTED"));
    assert_eq!(parse_subagent_run_snapshot_v1(&serde_json::to_value(snap).unwrap()), Some(snap.clone()));
    let sanitized = sanitize_subagent_snapshot_text("OPENAI_API_KEY\u{200b}＝super-secret-value");
    assert!(!sanitized.contains("super-secret-value") && !sanitized.contains('\u{200b}') && !sanitized.contains('＝'));
    assert_eq!(sanitize_subagent_snapshot_text(&sanitized), sanitized);
}

// 13
/// ts: snapshot sanitizer covers short and mark-obfuscated credentials without erasing multilingual labels
#[test]
fn snapshot_sanitizer_covers_short_and_mark_obfuscated_credentials_without_erasing_multilingual_labels() {
    for credential in [
        "api_key=abc",
        "token=abc",
        "password=x",
        "secret=\"z\"",
        "password=\"x",
        "api_key='a",
        "token=`z",
        "password: |\n  x",
        "Bearer a",
        "Basic eDo=",
        "s\u{0332}ecret=correct-horse-battery-staple",
        "passworԁ=x",
        "p😀assword=correct-horse-battery-staple",
        "api$key=correct-horse-battery-staple",
        "p$assword=correct-horse-battery-staple",
        "auth/token=correct-horse-battery-staple",
        "API key: correct-horse-battery-staple",
        "AWS\u{00a0}secret\u{00a0}access\u{00a0}key: correct-horse-battery-staple",
        "signing.key = correct-horse-battery-staple",
        "encryption·key: correct-horse-battery-staple",
    ] {
        let sanitized = sanitize_subagent_snapshot_text(credential);
        assert!(sanitized.contains("REDACTED"), "did not redact {credential}: {sanitized}");
        assert_ne!(sanitized, credential);
    }

    let malformed_quoted = "password=\"x";
    for encoded in [
        base64::engine::general_purpose::STANDARD.encode(malformed_quoted),
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(malformed_quoted),
        hex_encode(malformed_quoted),
    ] {
        assert_eq!(sanitize_subagent_snapshot_text(&encoded), "[REDACTED ENCODED TEXT]");
    }
    let cred_b64 = base64::engine::general_purpose::STANDARD.encode("OPENAI_API_KEY=x");
    for width in [1usize, 2, 4, 12] {
        let wrapped: String =
            cred_b64.as_bytes().chunks(width).map(|c| std::str::from_utf8(c).unwrap()).collect::<Vec<_>>().join("\n");
        let sanitized = sanitize_subagent_snapshot_text(&wrapped);
        assert!(sanitized.contains("REDACTED"), "width {width} failed: {sanitized}");
        assert_ne!(sanitized, wrapped);
    }
    let cred_hex = hex_encode("OPENAI_API_KEY=x");
    let wrapped_hex: String =
        cred_hex.as_bytes().chunks(4).map(|c| std::str::from_utf8(c).unwrap()).collect::<Vec<_>>().join("\n");
    let sanitized_hex = sanitize_subagent_snapshot_text(&wrapped_hex);
    assert!(sanitized_hex.contains("REDACTED"));
    assert_ne!(sanitized_hex, wrapped_hex);
    let cred_pct: String =
        "OPENAI_API_KEY=x".as_bytes().iter().map(|b| format!("%{b:02x}")).collect::<Vec<_>>().join("\n");
    let sanitized_pct = sanitize_subagent_snapshot_text(&cred_pct);
    assert!(sanitized_pct.contains("REDACTED"));
    assert_ne!(sanitized_pct, cred_pct);

    for safe in ["版本v2: clean", "日本語title: clean"] {
        assert_eq!(sanitize_subagent_snapshot_text(safe), safe);
    }
}

// 14
/// ts: snapshot sanitizer consumes complete sensitive values while preserving benign references
#[test]
fn snapshot_sanitizer_consumes_complete_sensitive_values_while_preserving_benign_references() {
    for credential in [
        "password: correct,horse;battery",
        "password: correct]horse",
        r#"secret: "correct,\"horse;battery""#,
        "token='correct;horse,battery']",
    ] {
        let sanitized = sanitize_subagent_snapshot_text(credential);
        assert!(sanitized.contains("REDACTED"));
        assert!(!sanitized.contains("correct") && !sanitized.contains("horse") && !sanitized.contains("battery"));
        assert!(!contains_high_confidence_secret(&sanitized));
    }
    for safe in
        ["authorization: role based", "const password = process.env.PASSWORD", "const secret = import.meta.env.SECRET"]
    {
        assert_eq!(sanitize_subagent_snapshot_text(safe), safe);
        assert!(!contains_high_confidence_secret(safe));
    }
}

// 15
/// ts: snapshot sanitizer redacts complete POSIX environment values without rewriting source controls
#[test]
fn snapshot_sanitizer_redacts_complete_posix_env_values_without_rewriting_source_controls() {
    let unsafe_cases = [
        "X=single-character-environment-value,semicolon;brace}",
        "NODE_ENV=conventional-environment-value,semicolon;brace}",
        "export foo=export-lowercase-environment-value,semicolon;brace}",
        "env foo=env-lowercase-environment-value,semicolon;brace} command",
        "mixedName=bare-mixed-case-environment-value,semicolon;brace} command",
        "declare -x foo=declare-lowercase-environment-value,semicolon;brace}",
        "$ foo=prompt-lowercase-environment-value,semicolon;brace} command",
        "sh -c 'foo=shell-c-lowercase-environment-value,semicolon;brace} command'",
        r#"sh -c 'printf "<"; foo=supersecretvalue env'"#,
        "command env mixedName=command-env-mixed-case-environment-value,semicolon;brace} command",
        "sudo foo=sudo-lowercase-environment-value,semicolon;brace} command",
        "```sh\nfoo=fenced-lowercase-environment-value,semicolon;brace} command\n```",
        "> foo=quoted-lowercase-environment-value,semicolon;brace} command",
        "**X**=visible-environment-value,semicolon;brace}",
        "X=\"first-environment-line\nsecond-environment-line,semicolon;brace}\"",
        "NODE_ENV={\"nested\":\"structured-environment-value,semicolon;brace}\"}",
    ];
    for value in unsafe_cases {
        let sanitized = sanitize_subagent_snapshot_text(value);
        assert!(sanitized.contains("REDACTED"), "failed to redact: {value}");
        assert!(
            !sanitized.contains("environment-value") && !sanitized.contains("supersecretvalue"),
            "leaked in {value} -> {sanitized}"
        );
        assert_eq!(sanitize_subagent_snapshot_text(&sanitized), sanitized, "not idempotent: {value}");
    }
    for safe in [
        "const X=1;",
        "const NODE_ENV = \"test\";",
        "const lowercase=value;",
        "const mixedName = \"test\";",
        "function score(X=1) { return X; }",
        "const score = (value=defaultScore) => value;",
        "callbacks.map((callback=defaultCallback) => callback);",
        "const { foo=defaultValue, nested: { bar=defaultBar } } = defaults;",
        "const pick = ({foo=defaultValue}) => foo;",
        "X = 1",
        "x = 1",
        "lowercase = value",
        "X: coordinate",
        "lowercase: coordinate",
        "mixedName: coordinate",
        "<div data-state=ready data-mode=compact></div>",
        "<a href=\"https://example.com/docs?mode=compact\">Docs</a>",
        "https://example.com/docs?mode=compact&view=grid",
        "QUJDREVGR0g=",
    ] {
        assert_eq!(sanitize_subagent_snapshot_text(safe), safe, "unexpectedly redacted: {safe}");
    }
}

// 16
/// ts: snapshot path sanitizer preserves unambiguous non-filesystem slash syntax
#[test]
fn snapshot_path_sanitizer_preserves_unambiguous_non_filesystem_slash_syntax() {
    for safe in [
        "The regex /foo/ matches.",
        "The pattern /foo.bar/giu matches.",
        "10 / 2",
        "route /api/users",
        "<a href=\"/api/users\">Users</a>",
    ] {
        assert_eq!(sanitize_subagent_snapshot_text(safe), safe, "corrupted: {safe}");
    }
    for private_path in [
        "Inspect /Users/alice/private.txt",
        "route /Users/alice/private.txt",
        "<a href=\"/Users/alice/private.txt\">file</a>",
    ] {
        let sanitized = sanitize_subagent_snapshot_text(private_path);
        assert!(sanitized.contains("REDACTED ABSOLUTE PATH"));
        assert!(!sanitized.contains("Users") && !sanitized.contains("alice") && !sanitized.contains("private.txt"));
    }
}

// 17
/// ts: live text activity publishes only on an actual state transition
#[tokio::test]
async fn live_text_activity_publishes_only_on_actual_state_transition() {
    let clock = Arc::new(AtomicI64::new(1_000));
    let emitted = Arc::new(Mutex::new(Vec::new()));
    let proj = make_projector("gen-db", "chat-db", "ws-db", clock.clone(), Some(emitted.clone()), None);
    proj.register(reg(
        "run-db",
        "gen-db",
        "chat-db",
        "ws-db",
        SubagentRole::Reviewer,
        "Delta bound",
        "Bound live projection writes.",
        "model-db",
        None,
    ))
    .unwrap();
    proj.mark_running("run-db");
    for i in 0..500 {
        clock.fetch_add(200, Ordering::SeqCst);
        proj.record_text_delta("run-db", &format!("fragment-{i}"));
    }
    proj.flush().await;
    assert_eq!(emitted.lock().unwrap().len(), 3);
    assert_eq!(proj.snapshots()[0].milestones, Some(vec![SubagentMilestoneKind::Composing]));
}

// 18
/// ts: milestones are bounded enum-only projections that cannot carry private tool data
#[test]
fn milestones_are_bounded_enum_only_projections_cannot_carry_private_tool_data() {
    let clock = Arc::new(AtomicI64::new(100));
    let proj = make_projector("gen-ms", "chat-ms", "ws-ms", clock, None, None);
    proj.register(reg(
        "run-ms",
        "gen-ms",
        "chat-ms",
        "ws-ms",
        SubagentRole::Reviewer,
        "Safe milestone review",
        "Review bounded activity.",
        "model-ms",
        None,
    ))
    .unwrap();
    for tool in
        ["read_file", "list_dir", "glob", "grep", "shell /Users/alice/private --token=correct-horse-battery-staple"]
    {
        proj.record_tool_start("run-ms", tool);
    }
    proj.record_text_delta("run-ms", "command=/Users/alice/private token=correct-horse-battery-staple");
    for i in 0..100 {
        proj.record_tool_start("run-ms", if i % 2 == 0 { "read_file" } else { "grep" });
    }
    let snap = &proj.snapshots()[0];
    let ms = snap.milestones.as_ref().unwrap();
    assert!(ms.len() <= MAX_SUBAGENT_MILESTONES);
    assert_eq!(
        &ms[..6],
        &[
            SubagentMilestoneKind::Reading,
            SubagentMilestoneKind::Listing,
            SubagentMilestoneKind::Matching,
            SubagentMilestoneKind::Searching,
            SubagentMilestoneKind::Inspecting,
            SubagentMilestoneKind::Composing,
        ]
    );
    let ms_json = serde_json::to_string(ms).unwrap();
    assert!(
        !ms_json.contains("shell")
            && !ms_json.contains("Users")
            && !ms_json.contains("token")
            && !ms_json.contains("read_file")
    );
    assert!(parse_subagent_run_snapshot_v1(&serde_json::to_value(snap).unwrap()).is_some());
}

// 19
/// ts: privileged child tools use truthful closed activity classes
#[test]
fn privileged_child_tools_use_truthful_closed_activity_classes() {
    for (tool_name, expected_activity, expected_ms) in [
        ("write_file", "Preparing a workspace update", SubagentMilestoneKind::Inspecting),
        ("edit_file", "Preparing a workspace update", SubagentMilestoneKind::Inspecting),
        ("run_command", "Preparing a command", SubagentMilestoneKind::Inspecting),
        ("web_search", "Using public-web access", SubagentMilestoneKind::Inspecting),
        ("subagent", "Preparing a delegation", SubagentMilestoneKind::Inspecting),
        ("docs__publish", "Preparing connector access", SubagentMilestoneKind::Inspecting),
        ("future_private_tool", "Preparing a tool", SubagentMilestoneKind::Inspecting),
    ] {
        let clock = Arc::new(AtomicI64::new(10));
        let proj = make_projector("gen-act", "chat-act", "ws-act", clock, None, None);
        let run_id = format!("run-act-{}", tool_name.len());
        proj.register(reg(
            &run_id,
            "gen-act",
            "chat-act",
            "ws-act",
            SubagentRole::Reviewer,
            "Safe activity",
            "Exercise one approved capability.",
            "model-act",
            None,
        ))
        .unwrap();
        proj.record_tool_start(&run_id, tool_name);
        let snap = &proj.snapshots()[0];
        let act = snap.activity.as_deref().unwrap();
        assert_eq!(act, expected_activity);
        assert_eq!(snap.milestones, Some(vec![expected_ms]));
        assert!(
            !act.contains("read-only") && !act.contains("publish") && !act.contains("private") && !act.contains("docs")
        );
    }
}

// 20
/// ts: turn, usage, and tool telemetry has a hard durable-write bound
#[tokio::test]
async fn turn_usage_and_tool_telemetry_has_hard_durable_write_bound() {
    let clock = Arc::new(AtomicI64::new(10));
    let emitted = Arc::new(Mutex::new(Vec::new()));
    let proj = make_projector("gen-tb", "chat-tb", "ws-tb", clock, Some(emitted.clone()), None);
    proj.register(reg(
        "run-tb",
        "gen-tb",
        "chat-tb",
        "ws-tb",
        SubagentRole::Reviewer,
        "Telemetry bound",
        "Bound durable telemetry.",
        "model-tb",
        None,
    ))
    .unwrap();
    proj.mark_running("run-tb");
    let tools = ["read_file", "list_dir", "glob", "grep"];
    for idx in 0..512 {
        proj.record_turn_usage("run-tb", 1, 0);
        proj.record_tool_start("run-tb", tools[idx % tools.len()]);
        proj.record_turn_usage("run-tb", 0, 1);
    }
    proj.finish(FinishSubagentRunInput {
        run_id: "run-tb".to_owned(),
        state: SubagentRunState::Completed,
        report: Some("Bounded.".to_owned()),
        error: None,
        warnings: Vec::new(),
        turns: None,
        tools: None,
        tokens: None,
        report_truncated: false,
    });
    proj.flush().await;
    let final_snap = &proj.snapshots()[0];
    assert_eq!(final_snap.turns, 512);
    assert_eq!(final_snap.tools, 512);
    assert_eq!(final_snap.tokens, 512);
    assert_eq!(final_snap.milestones.as_ref().unwrap().len(), MAX_SUBAGENT_MILESTONES);
    let em = emitted.lock().unwrap();
    assert!(em.len() <= MAX_SUBAGENT_TELEMETRY_WRITES_PER_RUN + 4);
    assert_eq!(em.last().unwrap().state, SubagentRunState::Completed);
}

// 21
/// ts: live context usage follows the latest response without durable writes or revisions
#[tokio::test]
async fn live_context_usage_follows_latest_response_without_durable_writes_or_revisions() {
    let clock = Arc::new(AtomicI64::new(10));
    let emitted = Arc::new(Mutex::new(Vec::new()));
    let readings = Arc::new(Mutex::new(Vec::<LiveSubagentContextUsage>::new()));
    let r2 = readings.clone();
    let proj = make_projector(
        "gen-ctx",
        "chat-ctx",
        "ws-ctx",
        clock,
        Some(emitted.clone()),
        Some(Arc::new(move |u| r2.lock().unwrap().push(u))),
    );
    proj.register(reg(
        "run-ctx",
        "gen-ctx",
        "chat-ctx",
        "ws-ctx",
        SubagentRole::Scout,
        "Context",
        "Measure context.",
        "model-ctx",
        Some(200_000),
    ))
    .unwrap();
    proj.mark_running("run-ctx");
    proj.flush().await;
    let durable_before = emitted.lock().unwrap().len();
    let rev_before = proj.snapshots()[0].revision;

    proj.usage("run-ctx", 12_000);
    proj.usage("run-ctx", 84_000);
    // A child compaction shrinks context; the reading is the latest, not a sum.
    proj.usage("run-ctx", 30_000);
    proj.usage("run-ctx", 0);
    proj.flush().await;

    let got_readings: Vec<(String, u64, u64)> =
        readings.lock().unwrap().iter().map(|r| (r.run_id.clone(), r.context_tokens, r.context_window)).collect();
    assert_eq!(
        got_readings,
        vec![
            ("run-ctx".to_owned(), 12_000, 200_000),
            ("run-ctx".to_owned(), 84_000, 200_000),
            ("run-ctx".to_owned(), 30_000, 200_000),
        ]
    );
    // Cumulative spend still accrues on the snapshot, which never carries context.
    let live = proj.snapshots()[0].clone();
    assert_eq!(live.tokens, 126_000);
    assert!(serde_json::to_value(&live).unwrap().get("contextUsage").is_none());
    assert_eq!(emitted.lock().unwrap().len(), durable_before);
    assert_eq!(live.revision, rev_before + 4);

    proj.finish(FinishSubagentRunInput {
        run_id: "run-ctx".to_owned(),
        state: SubagentRunState::Completed,
        report: Some("Done.".to_owned()),
        error: None,
        warnings: Vec::new(),
        turns: None,
        tools: None,
        tokens: None,
        report_truncated: false,
    });
    proj.usage("run-ctx", 99_000);
    assert_eq!(readings.lock().unwrap().len(), 3, "a finished run publishes no further readings");
}

// 22
/// ts: live context usage is skipped without a known window and never breaks the run
#[test]
fn live_context_usage_skipped_without_known_window_and_never_breaks_run() {
    let calls = Arc::new(AtomicUsize::new(0));
    let c2 = calls.clone();
    let no_window = make_projector(
        "gen-nw",
        "chat-nw",
        "ws-nw",
        Arc::new(AtomicI64::new(10)),
        None,
        Some(Arc::new(move |_| {
            c2.fetch_add(1, Ordering::AcqRel);
        })),
    );
    no_window
        .register(reg(
            "run-nw",
            "gen-nw",
            "chat-nw",
            "ws-nw",
            SubagentRole::Scout,
            "No window",
            "Measure context.",
            "model-nw",
            None,
        ))
        .unwrap();
    no_window.record_live_context_usage("run-nw", 500);
    assert_eq!(calls.load(Ordering::Acquire), 0);

    let throwing = make_projector(
        "gen-th",
        "chat-th",
        "ws-th",
        Arc::new(AtomicI64::new(10)),
        None,
        Some(Arc::new(|_| panic!("renderer gone"))),
    );
    throwing
        .register(reg(
            "run-th",
            "gen-th",
            "chat-th",
            "ws-th",
            SubagentRole::Scout,
            "Throwing",
            "Measure context.",
            "model-th",
            Some(1_000),
        ))
        .unwrap();
    throwing.record_live_context_usage("run-th", 500);
    throwing.record_turn_usage("run-th", 0, 500);
    assert_eq!(throwing.snapshots()[0].tokens, 500);
}

// 23
/// ts: projector withholds text across stream boundaries until terminal sanitization
#[tokio::test]
async fn projector_withholds_text_across_stream_boundaries_until_terminal_sanitization() {
    let long_a = format!("ｐ＿{}", "a".repeat(24));
    let cases: Vec<(&str, Vec<&str>, Vec<&str>)> = vec![
        ("NFKC token", vec!["ｇｈ", &long_a], vec!["ghp_", "ｇｈ", "ｐ＿"]),
        (
            "post-redaction token tail",
            vec!["ghp_ABCDEFGHIJKLMNOPQRS", "T", "UVWX"],
            vec!["ghp_", "ABCDEFGHIJKLMNOPQRS", "UVWX"],
        ),
        ("split bearer token", vec!["Bearer abc", "defghijklmnop"], vec!["Bearer abc", "defghijklmnop"]),
        (
            "format-split assignment",
            vec!["OPENAI_API_", "KEY\u{200b}=super-secret-value"],
            vec!["super-secret-value", "\u{200b}"],
        ),
        (
            "split Windows path",
            vec!["Inspect C", ":\\Users\\alice\\private.txt"],
            vec!["Users", "alice", "private.txt"],
        ),
    ];
    for (idx, (name, deltas, leaked)) in cases.into_iter().enumerate() {
        let clock = Arc::new(AtomicI64::new(1_000));
        let emitted = Arc::new(Mutex::new(Vec::new()));
        let g = format!("gen-split-{idx}");
        let r = format!("run-split-{idx}");
        let proj = make_projector(&g, "chat-split", "ws-split", clock.clone(), Some(emitted.clone()), None);
        proj.register(reg(
            &r,
            &g,
            "chat-split",
            "ws-split",
            SubagentRole::Reviewer,
            "Review split stream",
            "Inspect streamed output.",
            "model-split",
            None,
        ))
        .unwrap();
        for d in &deltas {
            clock.fetch_add(200, Ordering::SeqCst);
            proj.record_text_delta(&r, d);
        }
        proj.flush().await;
        assert!(emitted.lock().unwrap().iter().all(|s| s.latest_text.is_none()), "{name} exposed partial stream");
        clock.fetch_add(1, Ordering::SeqCst);
        proj.finish(FinishSubagentRunInput {
            run_id: r,
            state: SubagentRunState::Completed,
            report: Some(deltas.join("")),
            error: None,
            warnings: Vec::new(),
            turns: None,
            tools: None,
            tokens: None,
            report_truncated: false,
        });
        let snap = &proj.snapshots()[0];
        assert_eq!(snap.state, SubagentRunState::Completed);
        let lt = snap.latest_text.as_deref().unwrap_or("");
        assert!(lt.contains("REDACTED"), "{name}: {lt}");
        for tok in leaked {
            assert!(!lt.contains(tok), "{name} leaked {tok} in {lt}");
        }
        assert!(parse_subagent_run_snapshot_v1(&serde_json::to_value(snap).unwrap()).is_some());
    }
}

// 24
/// ts: projector redacts paths after Markdown and Unicode punctuation
#[test]
fn projector_redacts_paths_after_markdown_and_unicode_punctuation() {
    let clock = Arc::new(AtomicI64::new(10));
    let proj = make_projector("gen-punct", "chat-punct", "ws-punct", clock.clone(), None, None);
    proj.register(reg(
        "run-punct",
        "gen-punct",
        "chat-punct",
        "ws-punct",
        SubagentRole::Reviewer,
        "Review punctuation paths",
        "Inspect the report.",
        "model-punct",
        None,
    ))
    .unwrap();
    clock.fetch_add(200, Ordering::SeqCst);
    proj.record_text_delta("run-punct", "**/Users/alice/private.txt** and Found—/Users/alice/other.txt");
    assert_eq!(proj.snapshots()[0].latest_text, None);
    clock.fetch_add(1, Ordering::SeqCst);
    proj.finish(FinishSubagentRunInput {
        run_id: "run-punct".to_owned(),
        state: SubagentRunState::Completed,
        report: Some("**/Users/alice/private.txt** and Found—/Users/alice/other.txt".to_owned()),
        error: None,
        warnings: Vec::new(),
        turns: None,
        tools: None,
        tokens: None,
        report_truncated: false,
    });
    let snap = &proj.snapshots()[0];
    let json_s = serde_json::to_string(snap).unwrap();
    assert!(
        !json_s.contains("Users")
            && !json_s.contains("alice")
            && !json_s.contains("private.txt")
            && !json_s.contains("other.txt")
    );
    assert!(snap.latest_text.as_deref().unwrap_or("").contains("REDACTED ABSOLUTE PATH"));
    assert!(snap.terminal_markdown.as_deref().unwrap_or("").contains("REDACTED ABSOLUTE PATH"));
    assert!(parse_subagent_run_snapshot_v1(&serde_json::to_value(snap).unwrap()).is_some());
    assert_eq!(sanitize_subagent_snapshot_text("See https://example.com/path"), "See https://example.com/path");
}

// 25
/// ts: snapshot sanitizer handles Markdown underscores without corrupting HTTP URLs
#[test]
fn snapshot_sanitizer_handles_markdown_underscores_without_corrupting_http_urls() {
    assert!(!contains_high_confidence_secret("PUBLIC_TOKEN=show-this"));
    let github_token = format!("github_pat_{}", "a".repeat(40));
    for unsafe_val in [
        "_Bearer abcdefghijklmnop_".to_owned(),
        format!("_{github_token}_"),
        "_OPENAI_API_KEY=super-secret-value_".to_owned(),
        "_/Users/alice/private.txt_".to_owned(),
    ] {
        let sanitized = sanitize_subagent_snapshot_text(&unsafe_val);
        assert_ne!(sanitized, unsafe_val);
        assert!(
            !sanitized.contains("abcdefghijklmnop")
                && !sanitized.contains("github_pat_")
                && !sanitized.contains("super-secret-value")
                && !sanitized.contains("private.txt")
        );
        assert!(sanitized.contains("REDACTED"));
    }
    for url in ["https://example.com/foo-/bar", "https://[::1]/private/path"] {
        assert_eq!(sanitize_subagent_snapshot_text(url), url);
    }
    assert_eq!(
        sanitize_subagent_snapshot_text("https://user:supersecret@example.com/private/path"),
        "https://[REDACTED]@example.com/private/path"
    );
    assert_eq!(
        sanitize_subagent_snapshot_text("https://example.com/path?token=super-secret-value"),
        "https://example.com/path?token=[REDACTED]"
    );
    assert!(sanitize_subagent_snapshot_text("**OPENAI_API_KEY**=super-secret-value").contains("[REDACTED"));
    assert!(!sanitize_subagent_snapshot_text("**OPENAI_API_KEY**=super-secret-value").contains("super-secret-value"));
    assert_eq!(sanitize_subagent_snapshot_text("Bearer **abcdefghijklmnop**"), "Bearer [REDACTED]");
    assert_eq!(
        sanitize_subagent_snapshot_text("https://supersecret@example.com/private/path"),
        "https://[REDACTED]@example.com/private/path"
    );
    assert!(sanitize_subagent_snapshot_text("https://example.com/?api%5Fkey=super-secret-value").contains("REDACTED"));
    assert!(
        !sanitize_subagent_snapshot_text("https://example.com/?api%5Fkey=super-secret-value")
            .contains("super-secret-value")
    );
    assert_eq!(sanitize_subagent_snapshot_text("api_**key**=super-secret-value"), "api_key=[REDACTED]");
    assert_eq!(sanitize_subagent_snapshot_text("Bearer abc**defghijklmnop**"), "Bearer [REDACTED]");
    assert_eq!(sanitize_subagent_snapshot_text("api_`key`=super-secret-value"), "api_key=[REDACTED]");
}

// 26
/// ts: credential scanning remains bounded at the read-file ceiling
#[test]
fn credential_scanning_remains_bounded_at_read_file_ceiling() {
    for benign in [
        "a.".repeat(100_000),
        format!("{}=", "a.".repeat(99_999)),
        format!("ordinary token documentation\n{}=", "a.".repeat(99_980)),
        "a=".repeat(100_000),
    ] {
        let start = tokio::time::Instant::now();
        assert!(!contains_high_confidence_secret(&benign));
        assert!(start.elapsed().as_millis() < 2_000);
    }
}

// 27
/// ts: unsafe text cannot survive projector, parser, or the production Markdown pipeline
#[test]
fn unsafe_text_cannot_survive_projector_parser_or_markdown_pipeline() {
    let raw_secret = "OPENAI_API_KEY=correct-horse-battery-staple";
    let raw_path = "/Users/alice/private.txt";
    let encoded_secret = base64::engine::general_purpose::STANDARD.encode(raw_secret);
    let hex_secret = hex_encode(raw_secret);
    let split_links: String = encoded_secret
        .as_bytes()
        .chunks(12)
        .enumerate()
        .map(|(i, c)| format!("[{}](https://example.com/{i})", std::str::from_utf8(c).unwrap()))
        .collect();
    let split_refs = format!(
        "{}\n\n{}",
        hex_secret
            .as_bytes()
            .chunks(12)
            .enumerate()
            .map(|(i, c)| format!("[{}][hex-{i}]", std::str::from_utf8(c).unwrap()))
            .collect::<String>(),
        hex_secret
            .as_bytes()
            .chunks(12)
            .enumerate()
            .map(|(i, _)| format!("[hex-{i}]: https://example.com/{i}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    let split_code_links: String = encoded_secret
        .as_bytes()
        .chunks(12)
        .enumerate()
        .map(|(i, c)| {
            let p = std::str::from_utf8(c).unwrap();
            if i % 2 == 0 { format!("`{p}`") } else { format!("[{p}](https://example.com/{i})") }
        })
        .collect();
    let variation_secret = format!(
        "{}=correct-horse-battery-staple",
        "OPENAI_API_KEY".chars().map(|c| c.to_string()).collect::<Vec<_>>().join("\u{fe0f}")
    );
    let mut five_b64 = raw_secret.to_owned();
    for _ in 0..5 {
        five_b64 = base64::engine::general_purpose::STANDARD.encode(&five_b64);
    }
    let mut nine_pct = raw_path.to_owned();
    for _ in 0..9 {
        nine_pct = percent_encode_component(&nine_pct);
    }

    let cases: Vec<String> = vec![
        "api&#95;key=fake-super-secret-value".to_owned(),
        "&#47;Users/alice/private.txt".to_owned(),
        "https://user:pass&#64;example.com/private".to_owned(),
        "api&#x09;_key=fake-control-secret".to_owned(),
        "NODE&#10;_ENV=production".to_owned(),
        r"api\_key=fake-markdown-secret".to_owned(),
        "api&#92;_key=fake-entity-backslash-secret".to_owned(),
        "api&bsol;_key=fake-named-backslash-secret".to_owned(),
        "https://example.com/open?path=/Users/alice/private.txt".to_owned(),
        "[open](https://example.com/open?path=/Users/alice/private.txt)".to_owned(),
        "db_url=postgres://alice:pass@secret-internal-db/private".to_owned(),
        "OPENAI_API_[KEY](https://example.com)=correct-horse-battery-staple".to_owned(),
        "OPENAI_API_[KEY][ref]=correct-horse-battery-staple\n\n[ref]: https://example.com".to_owned(),
        "OPENAI_API_$KEY$=correct-horse-battery-staple".to_owned(),
        "![tracking pixel](https://example.com/pixel.png)".to_owned(),
        "[open](%2FUsers%2Falice%2Fprivate.txt)".to_owned(),
        "[open][ref]\n\n[ref]: %2FUsers%2Falice%2Fprivate.txt".to_owned(),
        "[login](https%3A%2F%2Fuser%3Acorrect-horse%40example.com)".to_owned(),
        "OPENAI%255FAPI%255FKEY%253Dsuper%252Dsecret%252Dvalue".to_owned(),
        "`OPENAI%255FAPI%255FKEY%253Dsuper%252Dsecret%252Dvalue`".to_owned(),
        "[encoded](OPENAI%255FAPI%255FKEY%253Dsuper%252Dsecret%252Dvalue)".to_owned(),
        "[encoded][double]\n\n[double]: OPENAI%255FAPI%255FKEY%253Dsuper%252Dsecret%252Dvalue".to_owned(),
        "%252FUsers%252Falice%252Fprivate.txt".to_owned(),
        "junk%ZZ OPENAI%255FAPI%255FKEY%253Dsuper%252Dsecret%252Dvalue".to_owned(),
        "sеcret=correct-horse-battery-staple".to_owned(),
        "аpi_key=correct-horse-battery-staple".to_owned(),
        "T1BFTkFJX0FQSV9LRVk9Y29ycmVjdC1ob3JzZS1iYXR0ZXJ5LXN0YXBsZQ==".to_owned(),
        "T1BFTkFJX0FQSV9LRVk9Y29ycmVjdC1ob3JzZS1iYXR0ZXJ5LXN0YXBsZQ".to_owned(),
        "L1VzZXJzL2FsaWNlL3ByaXZhdGUudHh0".to_owned(),
        "4f50454e41495f4150495f4b45593d636f72726563742d686f7273652d626174746572792d737461706c65".to_owned(),
        "2f55736572732f616c6963652f707269766174652e747874".to_owned(),
        split_links,
        split_refs,
        split_code_links,
        variation_secret,
        five_b64,
        nine_pct,
        js_unicode_escapes(raw_secret, false),
        js_unicode_escapes(raw_secret, true),
        js_hex_escapes(raw_secret),
        js_octal_escapes(raw_secret),
        js_unicode_escapes(&js_hex_escapes(raw_secret), false),
        format!("\\\\{}", js_unicode_escapes(raw_secret, false)),
        js_unicode_escapes(raw_path, false),
        js_unicode_escapes(raw_path, true),
        js_hex_escapes(raw_path),
        js_octal_escapes(raw_path),
    ];

    for (idx, unsafe_val) in cases.iter().enumerate() {
        let clock = Arc::new(AtomicI64::new(700 + idx as i64));
        let g = format!("gen-ent-{idx}");
        let r = format!("run-ent-{idx}");
        let proj = make_projector(&g, "chat-ent", "ws-ent", clock.clone(), None, None);
        proj.register(reg(
            &r,
            &g,
            "chat-ent",
            "ws-ent",
            SubagentRole::Reviewer,
            "Entity review",
            "Review encoded output.",
            "model-ent",
            None,
        ))
        .unwrap();
        clock.fetch_add(1, Ordering::SeqCst);
        proj.finish(FinishSubagentRunInput {
            run_id: r,
            state: SubagentRunState::Completed,
            report: Some(unsafe_val.clone()),
            error: None,
            warnings: Vec::new(),
            turns: None,
            tools: None,
            tokens: None,
            report_truncated: false,
        });
        let snap = &proj.snapshots()[0];
        assert!(
            parse_subagent_run_snapshot_v1(&serde_json::to_value(snap).unwrap()).is_some(),
            "case {idx} invalid snap"
        );
        let mut raw_bad = serde_json::to_value(snap).unwrap();
        raw_bad["latestText"] = json!(unsafe_val);
        raw_bad["terminalMarkdown"] = json!(unsafe_val);
        assert!(
            parse_subagent_run_snapshot_v1(&raw_bad).is_none(),
            "case {idx} parser accepted raw unsafe: {unsafe_val}"
        );
        let md = snap.terminal_markdown.as_deref().unwrap_or("");
        assert!(md.contains("REDACTED"), "case {idx} not redacted: {unsafe_val} -> {md}");
        for forbidden in [
            "fake-super-secret-value",
            "fake-control-secret",
            "fake-markdown-secret",
            "correct-horse-battery-staple",
            "Users",
            "alice",
            "user:pass",
            "secret-internal-db",
            "postgres",
        ] {
            assert!(!md.contains(forbidden), "case {idx} leaked {forbidden} in {md}");
        }
    }
}

// 28
/// ts: numeric escape decoding ignores malformed and benign JavaScript source text
#[test]
fn numeric_escape_decoding_ignores_malformed_and_benign_js_source() {
    for benign in [
        r#"const marker = "\u0041";"#,
        r#"const literal = "\\u0041";"#,
        r#"const hex = "\x41";"#,
        r#"const octal = "\101";"#,
        r#"const invalid = "\u{110000}";"#,
        r#"const windowsPath = "C:\\Users\\alice\\project";"#,
    ] {
        assert!(!contains_high_confidence_secret_including_encodings(benign), "false positive on {benign}");
    }
}

// 29
/// ts: JSON named control escapes cannot hide snapshot credentials
#[test]
fn json_named_control_escapes_cannot_hide_snapshot_credentials() {
    let mut unsafe_cases: Vec<String> =
        ["t", "n", "r", "b", "f"].into_iter().map(|c| format!("api\\{c}key=correct-horse-battery-staple")).collect();
    unsafe_cases.push(r"api\u005f\tkey\x3dcorrect-horse-battery-staple".to_owned());
    unsafe_cases.push(r"api\\nkey=correct-horse-battery-staple".to_owned());
    unsafe_cases.push(base64::engine::general_purpose::STANDARD.encode(r"api\rkey=correct-horse-battery-staple"));

    for (idx, unsafe_val) in unsafe_cases.iter().enumerate() {
        assert!(contains_high_confidence_secret_including_encodings(unsafe_val), "missed {unsafe_val}");
        assert_eq!(
            sanitize_subagent_snapshot_text(unsafe_val),
            "[REDACTED ENCODED TEXT]",
            "wrong redaction for {unsafe_val}"
        );
        let clock = Arc::new(AtomicI64::new(900 + idx as i64));
        let g = format!("gen-nc-{idx}");
        let r = format!("run-nc-{idx}");
        let proj = make_projector(&g, "chat-nc", "ws-nc", clock.clone(), None, None);
        proj.register(reg(
            &r,
            &g,
            "chat-nc",
            "ws-nc",
            SubagentRole::Reviewer,
            "Control review",
            "Inspect encoded output.",
            "model-nc",
            None,
        ))
        .unwrap();
        clock.fetch_add(1, Ordering::SeqCst);
        proj.finish(FinishSubagentRunInput {
            run_id: r,
            state: SubagentRunState::Completed,
            report: Some(unsafe_val.clone()),
            error: None,
            warnings: Vec::new(),
            turns: None,
            tools: None,
            tokens: None,
            report_truncated: false,
        });
        let snap = &proj.snapshots()[0];
        assert!(parse_subagent_run_snapshot_v1(&serde_json::to_value(snap).unwrap()).is_some());
        let md = snap.terminal_markdown.as_deref().unwrap_or("");
        assert!(md.contains("REDACTED") && !md.contains("correct-horse") && !md.contains(r"api\"));
        let mut raw_bad = serde_json::to_value(snap).unwrap();
        raw_bad["latestText"] = json!(unsafe_val);
        raw_bad["terminalMarkdown"] = json!(unsafe_val);
        assert!(parse_subagent_run_snapshot_v1(&raw_bad).is_none());
    }
}

// 30
/// ts: JSON named control decoding leaves benign escaped source available
#[test]
fn json_named_control_decoding_leaves_benign_escaped_source_available() {
    for benign in [
        r#"const controls = ["\t", "\n", "\r", "\b", "\f"];"#,
        r#"const arbitraryJavaScriptEscapes = ["\a", "\e", "\v"];"#,
        r#"const relativePath = "fixtures\\temp\\new-folder";"#,
        r#"const message = "first\nsecond";"#,
    ] {
        assert!(!contains_high_confidence_secret_including_encodings(benign), "false positive on {benign}");
        assert_eq!(sanitize_subagent_snapshot_text(benign), benign, "altered {benign}");
    }
    assert!(!contains_high_confidence_secret_including_encodings(
        r#"const doubled = ["\\t", "\\n", "\\r", "\\b", "\\f"];"#
    ));
}

// 31
/// ts: URL path parameters and complete connection strings are redacted without corrupting web paths
#[test]
fn url_path_parameters_and_connection_strings_redacted_without_corrupting_web_paths() {
    assert_eq!(sanitize_subagent_snapshot_text("[Docs](https://example.com/docs)"), "[Docs](https://example.com/docs)");
    assert_eq!(
        sanitize_subagent_snapshot_text("OPENAI_API_[KEY](https://example.com)=correct-horse-battery-staple"),
        "[REDACTED MARKDOWN CONTENT]"
    );
    assert_eq!(
        sanitize_subagent_snapshot_text("![tracking](https://example.com/pixel.png)"),
        "[REDACTED MARKDOWN CONTENT]"
    );
    assert_eq!(
        sanitize_subagent_snapshot_text("[open](%252FUsers%252Falice%252Fprivate.txt)"),
        "[REDACTED ENCODED TEXT]"
    );
    assert_eq!(
        sanitize_subagent_snapshot_text("OPENAI%255FAPI%255FKEY%253Dsuper%252Dsecret%252Dvalue"),
        "[REDACTED ENCODED TEXT]"
    );
    assert_eq!(sanitize_subagent_snapshot_text("%252FUsers%252Falice%252Fprivate.txt"), "[REDACTED ENCODED TEXT]");
    assert_eq!(
        sanitize_subagent_snapshot_text("[login](https%3A%2F%2Fuser%3Acorrect-horse%40example.com)"),
        "[REDACTED ENCODED TEXT]"
    );
    assert_eq!(
        sanitize_subagent_snapshot_text("junk%ZZ OPENAI%255FAPI%255FKEY%253Dsuper%252Dsecret%252Dvalue"),
        "[REDACTED ENCODED TEXT]"
    );
    assert_eq!(sanitize_subagent_snapshot_text("sеcret=correct-horse-battery-staple"), "[REDACTED ENCODED TEXT]");
    assert_eq!(sanitize_subagent_snapshot_text("аpi_key=correct-horse-battery-staple"), "[REDACTED ENCODED TEXT]");
    assert_eq!(
        sanitize_subagent_snapshot_text("T1BFTkFJX0FQSV9LRVk9Y29ycmVjdC1ob3JzZS1iYXR0ZXJ5LXN0YXBsZQ=="),
        "[REDACTED ENCODED TEXT]"
    );
    assert_eq!(sanitize_subagent_snapshot_text("L1VzZXJzL2FsaWNlL3ByaXZhdGUudHh0"), "[REDACTED ENCODED TEXT]");
    assert_eq!(
        sanitize_subagent_snapshot_text(
            "4f50454e41495f4150495f4b45593d636f72726563742d686f7273652d626174746572792d737461706c65"
        ),
        "[REDACTED ENCODED TEXT]"
    );
    assert_eq!(sanitize_subagent_snapshot_text("SGVsbG8gd29ybGQ="), "SGVsbG8gd29ybGQ=");
    assert_eq!(sanitize_subagent_snapshot_text("причина: чисто"), "причина: чисто");
    assert_eq!(
        sanitize_subagent_snapshot_text("https://example.com/open?path=/Users/alice/private.txt"),
        "https://example.com/open?REDACTED_ABSOLUTE_PATH"
    );
    assert_eq!(
        sanitize_subagent_snapshot_text("https://example.com/open?path=C%3A%5CUsers%5Calice%5Cprivate.txt"),
        "https://example.com/open?REDACTED_ABSOLUTE_PATH"
    );
    assert_eq!(
        sanitize_subagent_snapshot_text("db_url=postgres://alice:pass@secret-internal-db/private"),
        "db_url=[REDACTED]"
    );
    assert_eq!(
        sanitize_subagent_snapshot_text("https://example.com/Users/alice/public-profile"),
        "https://example.com/REDACTED_ABSOLUTE_PATH"
    );
    assert_eq!(
        sanitize_subagent_snapshot_text("https://example.com/users/alice/public-profile"),
        "https://example.com/users/alice/public-profile"
    );
}

// 32
/// ts: HTTP pathnames cannot carry local absolute paths through renderer-safe Markdown
#[test]
fn http_pathnames_cannot_carry_local_absolute_paths_through_renderer_safe_markdown() {
    let unsafe_urls = [
        "https://example.invalid/Users/sambitbiswas/private/aiden.txt",
        "https://example.invalid/%55sers%2Fsambitbiswas%2Fprivate%2Faiden.txt",
        r"https://example.invalid/C:\Users\sambitbiswas\private\aiden.txt",
        "https://example.invalid/C%3A%5CUsers%5Csambitbiswas%5Cprivate%5Caiden.txt",
    ];
    for (idx, url) in unsafe_urls.iter().enumerate() {
        let md = format!("[report]({url})");
        let sanitized = sanitize_subagent_snapshot_text(&md);
        // TS /Users|sambitbiswas|private|aiden\.txt|%55sers|%5CUsers/iu
        let lower = sanitized.to_lowercase();
        for leak in ["users", "sambitbiswas", "private", "aiden.txt", "%55sers", "%5cusers"] {
            assert!(!lower.contains(leak), "{url}: leaked {leak} in {sanitized}");
        }
        assert!(sanitized.contains("REDACTED_ABSOLUTE_PATH"));
        let clock = Arc::new(AtomicI64::new(1_500 + idx as i64));
        let g = format!("gen-hp-{idx}");
        let r = format!("run-hp-{idx}");
        let proj = make_projector(&g, "chat-hp", "ws-hp", clock.clone(), None, None);
        proj.register(reg(
            &r,
            &g,
            "chat-hp",
            "ws-hp",
            SubagentRole::Reviewer,
            "Path review",
            "Inspect the report.",
            "model-hp",
            None,
        ))
        .unwrap();
        clock.fetch_add(1, Ordering::SeqCst);
        proj.finish(FinishSubagentRunInput {
            run_id: r,
            state: SubagentRunState::Completed,
            report: Some(md.clone()),
            error: None,
            warnings: Vec::new(),
            turns: None,
            tools: None,
            tokens: None,
            report_truncated: false,
        });
        let snap = &proj.snapshots()[0];
        assert!(parse_subagent_run_snapshot_v1(&serde_json::to_value(snap).unwrap()).is_some());
        let mut bad = serde_json::to_value(snap).unwrap();
        bad["latestText"] = json!(md);
        bad["terminalMarkdown"] = json!(md);
        assert!(parse_subagent_run_snapshot_v1(&bad).is_none());
        // TS renders `projected.terminalMarkdown` through ReactMarkdown and checks the markup.
        // The rendered text and every link href come only from this Markdown source, so the
        // same assertions hold on the source (and on its percent-decoded form, which is what a
        // renderer could surface from an href).
        let terminal = snap.terminal_markdown.clone().expect("terminal markdown");
        let decoded = percent_decode(&terminal);
        for rendered in [&terminal, &decoded] {
            assert!(rendered.contains("REDACTED_ABSOLUTE_PATH"), "{url}: {rendered}");
            let lower = rendered.to_lowercase();
            for leak in ["users", "sambitbiswas", "private", "aiden.txt"] {
                assert!(!lower.contains(leak), "{url}: rendered leak {leak} in {rendered}");
            }
        }
    }
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(b) = u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("zz"), 16)
        {
            out.push(b);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

// 33
/// ts: reversible-encoding budgets finish safely or fail closed
#[test]
fn reversible_encoding_budgets_finish_safely_or_fail_closed() {
    let mut b64_16 = "Hello world, safely".to_owned();
    for _ in 0..16 {
        b64_16 = base64::engine::general_purpose::STANDARD.encode(&b64_16);
    }
    let b64_17 = base64::engine::general_purpose::STANDARD.encode(&b64_16);
    assert_eq!(sanitize_subagent_snapshot_text(&b64_16), b64_16);
    assert_eq!(sanitize_subagent_snapshot_text(&b64_17), "[REDACTED ENCODED TEXT]");

    let mut pct_16 = "Hello world".to_owned();
    for _ in 0..16 {
        pct_16 = percent_encode_component(&pct_16);
    }
    let pct_17 = percent_encode_component(&pct_16);
    assert_eq!(sanitize_subagent_snapshot_text(&pct_16), pct_16);
    assert_eq!(sanitize_subagent_snapshot_text(&pct_17), "[REDACTED ENCODED TEXT]");
}

// 34
/// ts: Base32 credentials and paths fail closed across variants and nesting
#[test]
fn base32_credentials_and_paths_fail_closed_across_variants_and_nesting() {
    let credential = "OPENAI_API_KEY=correct-horse-battery-staple";
    let private_path = "/Users/alice/private.txt";
    let std_alpha = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let hex_alpha = "0123456789ABCDEFGHIJKLMNOPQRSTUV";
    let std_padded = base32_encode(credential, std_alpha, true);
    let std_unpadded = base32_encode(credential, std_alpha, false);
    let hex_b32 = base32_encode(credential, hex_alpha, true);
    let wrapped: String =
        std_padded.as_bytes().chunks(4).map(|c| std::str::from_utf8(c).unwrap()).collect::<Vec<_>>().join("\n");
    let nested = base32_encode(&base64::engine::general_purpose::STANDARD.encode(credential), std_alpha, true);

    for enc in [std_padded, std_unpadded, hex_b32, wrapped, nested] {
        assert!(contains_high_confidence_secret_including_encodings(&enc), "missed {enc}");
        assert_eq!(sanitize_subagent_snapshot_text(&enc), "[REDACTED ENCODED TEXT]");
    }
    assert_eq!(
        sanitize_subagent_snapshot_text(&base32_encode(private_path, std_alpha, true)),
        "[REDACTED ENCODED TEXT]"
    );
    let safe = base32_encode("Hello world", std_alpha, false);
    assert_eq!(sanitize_subagent_snapshot_text(&safe), safe);
}

// 35
/// ts: framed irregular encodings stay private through projection, parsing, and Markdown
#[test]
fn framed_irregular_encodings_stay_private_through_projection_parsing_and_markdown() {
    let std_alpha = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let hex_alpha = "0123456789ABCDEFGHIJKLMNOPQRSTUV";
    let raw_cases = [
        base64::engine::general_purpose::STANDARD.encode("OPENAI_API_KEY=correct-horse-framed-base64"),
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode("AUTH_TOKEN=correct-horse-framed-url-base64"),
        base32_encode("CLIENT_SECRET=correct-horse-framed-base32", std_alpha, true),
        base32_encode("DATABASE_URL=postgres://alice:correct-horse@example.test/private", hex_alpha, true),
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(base32_encode(
            "REFRESH_TOKEN=correct-horse-framed-nested",
            std_alpha,
            true,
        )),
    ];
    for (idx, raw) in raw_cases.iter().enumerate() {
        let framed = frame_wrapped_encoding(&irregular_wrap(raw));
        assert!(contains_high_confidence_secret_including_encodings(&framed), "missed framed {idx}");
        assert_eq!(sanitize_subagent_snapshot_text(&framed), "[REDACTED ENCODED TEXT]");
        let clock = Arc::new(AtomicI64::new(1_100 + idx as i64));
        let g = format!("gen-fr-{idx}");
        let r = format!("run-fr-{idx}");
        let proj = make_projector(&g, "chat-fr", "ws-fr", clock.clone(), None, None);
        proj.register(reg(
            &r,
            &g,
            "chat-fr",
            "ws-fr",
            SubagentRole::Reviewer,
            "Framed review",
            "Inspect framed output.",
            "model-fr",
            None,
        ))
        .unwrap();
        clock.fetch_add(1, Ordering::SeqCst);
        proj.finish(FinishSubagentRunInput {
            run_id: r,
            state: SubagentRunState::Completed,
            report: Some(framed.clone()),
            error: None,
            warnings: Vec::new(),
            turns: None,
            tools: None,
            tokens: None,
            report_truncated: false,
        });
        let snap = &proj.snapshots()[0];
        assert!(parse_subagent_run_snapshot_v1(&serde_json::to_value(snap).unwrap()).is_some());
        let mut bad = serde_json::to_value(snap).unwrap();
        bad["latestText"] = json!(framed);
        bad["terminalMarkdown"] = json!(framed);
        assert!(parse_subagent_run_snapshot_v1(&bad).is_none());
        // TS renders `projected.terminalMarkdown` with ReactMarkdown: the rendered text comes
        // only from this source, so the same match / doesNotMatch hold on it.
        let rendered = snap.terminal_markdown.clone().expect("terminal markdown");
        assert!(rendered.contains("REDACTED"), "{rendered}");
        for leak in ["correct-horse", "postgres", "alice"] {
            assert!(!rendered.contains(leak), "rendered leak {leak} in {rendered}");
        }
    }
    let benign = frame_wrapped_encoding(&irregular_wrap(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD.encode("Hello reversible encoding"),
    ));
    assert!(!contains_high_confidence_secret_including_encodings(&benign));
    assert_eq!(sanitize_subagent_snapshot_text(&benign), benign);
}

// 36
/// ts: projector falls back safely when child text normalizes to empty
#[test]
fn projector_falls_back_safely_when_child_text_normalizes_to_empty() {
    let clock = Arc::new(AtomicI64::new(500));
    let proj = make_projector("gen-empty", "chat-empty", "ws-empty", clock.clone(), None, None);
    proj.register(reg(
        "run-empty",
        "gen-empty",
        "chat-empty",
        "ws-empty",
        SubagentRole::Reviewer,
        "Empty review",
        "Review empty output.",
        "model-empty",
        None,
    ))
    .unwrap();
    clock.fetch_add(200, Ordering::SeqCst);
    proj.record_text_delta("run-empty", " \t\n\r\u{0000}\u{200b}");
    clock.fetch_add(1, Ordering::SeqCst);
    proj.finish(FinishSubagentRunInput {
        run_id: "run-empty".to_owned(),
        state: SubagentRunState::Completed,
        report: Some("\t\u{0000}\u{200b}".to_owned()),
        error: None,
        warnings: Vec::new(),
        turns: None,
        tools: None,
        tokens: None,
        report_truncated: false,
    });
    let snap = &proj.snapshots()[0];
    assert_eq!(snap.state, SubagentRunState::Completed);
    assert_eq!(snap.latest_text, None);
    assert_eq!(snap.terminal_markdown.as_deref(), Some("[No textual result.]"));
    assert!(parse_subagent_run_snapshot_v1(&serde_json::to_value(snap).unwrap()).is_some());
}

// 37
/// ts: projector preserves timestamp and revision monotonicity across a backward wall clock
#[test]
fn projector_preserves_timestamp_and_revision_monotonicity_across_backward_wall_clock() {
    let clock = Arc::new(AtomicI64::new(100));
    let proj = make_projector("gen-clk", "chat-clk", "ws-clk", clock.clone(), None, None);
    proj.register(reg(
        "run-clk",
        "gen-clk",
        "chat-clk",
        "ws-clk",
        SubagentRole::Reviewer,
        "Clock review",
        "Review monotonic state.",
        "model-clk",
        None,
    ))
    .unwrap();
    clock.store(99, Ordering::SeqCst);
    proj.mark_starting("run-clk");
    clock.store(98, Ordering::SeqCst);
    proj.mark_running("run-clk");
    clock.store(97, Ordering::SeqCst);
    proj.finish(FinishSubagentRunInput {
        run_id: "run-clk".to_owned(),
        state: SubagentRunState::Completed,
        report: Some("Clean.".to_owned()),
        error: None,
        warnings: Vec::new(),
        turns: None,
        tools: None,
        tokens: None,
        report_truncated: false,
    });
    let snap = &proj.snapshots()[0];
    assert_eq!(snap.revision, 4);
    assert_eq!(snap.state, SubagentRunState::Completed);
    assert_eq!(snap.started_at, 100);
    assert_eq!(snap.updated_at, 100);
    assert_eq!(snap.finished_at, Some(100));
    assert!(parse_subagent_run_snapshot_v1(&serde_json::to_value(snap).unwrap()).is_some());
}

fn control_v2(
    base: &SubagentRunSnapshotV1,
    rev: u64,
    state: SubagentRunStateV2,
    child_id: &str,
) -> SubagentRunSnapshotV2 {
    SubagentRunSnapshotV2 {
        version: 2,
        run_id: base.run_id.clone(),
        group_id: base.group_id.clone(),
        generation_id: base.generation_id.clone(),
        child_id: child_id.to_owned(),
        chat_id: base.chat_id.clone(),
        workspace_id: base.workspace_id.clone(),
        revision: rev,
        role: base.role,
        label: base.label.clone(),
        task_preview: base.task_preview.clone(),
        state,
        started_at: base.started_at,
        updated_at: base.updated_at + 1,
        finished_at: state.is_terminal().then_some(base.updated_at + 1),
        model_id: base.model_id.clone(),
        provider_id: None,
        thinking_level: None,
        model_selection: None,
        turns: base.turns,
        tools: base.tools,
        tokens: base.tokens,
        activity: None,
        latest_text: None,
        milestones: None,
        terminal_markdown: None,
        error: None,
        warnings: Vec::new(),
        projection_notices: None,
        depth: 1,
        parent_run_id: None,
        retry_of_run_id: None,
        execution: SubagentExecutionModeV2::Foreground,
        context: SubagentContextModeV2::Fresh,
        authority_revision: 1,
        worktree_summary: None,
        usage: None,
        acceptance_status: None,
        watchdog_status: None,
        agent_name: None,
        workflow: None,
        can_resume_workflow: None,
    }
}

// 38
/// ts: a newer stopped control snapshot fences every late telemetry and finish callback
#[tokio::test]
async fn newer_stopped_control_snapshot_fences_every_late_telemetry_and_finish_callback() {
    let clock = Arc::new(AtomicI64::new(1_000));
    let proj = make_projector("gen-ctrl", "chat-ctrl", "ws-ctrl", clock.clone(), None, None);
    proj.register(reg(
        "run-ctrl",
        "gen-ctrl",
        "chat-ctrl",
        "ws-ctrl",
        SubagentRole::Reviewer,
        "Review control",
        "Review stop fencing.",
        "model-ctrl",
        None,
    ))
    .unwrap();
    clock.fetch_add(1, Ordering::SeqCst);
    proj.mark_starting("run-ctrl");
    let current = proj.snapshots()[0].clone();
    let stopped = control_v2(&current, current.revision + 1, SubagentRunStateV2::Stopped, &current.child_id);
    assert!(proj.apply_control_snapshot(&stopped));

    assert!(proj.mark_starting("run-ctrl").is_none());
    assert!(proj.mark_running("run-ctrl").is_none());
    assert!(proj.record_turn_usage("run-ctrl", 1, 10).is_none());
    assert!(proj.record_tool_start("run-ctrl", "read_file").is_none());
    assert!(
        proj.finish(FinishSubagentRunInput {
            run_id: "run-ctrl".to_owned(),
            state: SubagentRunState::Completed,
            report: Some("Late completion must not win.".to_owned()),
            error: None,
            warnings: Vec::new(),
            turns: None,
            tools: None,
            tokens: None,
            report_truncated: false,
        })
        .is_none()
    );
    proj.flush().await;
    assert_eq!(proj.snapshots()[0].revision, stopped.revision);
    assert_eq!(proj.snapshots()[0].state, SubagentRunState::Interrupted);
}

// 39
/// ts: control projection rejects stale, non-stop, foreign, and post-terminal transitions
#[test]
fn control_projection_rejects_stale_non_stop_foreign_and_post_terminal_transitions() {
    let clock = Arc::new(AtomicI64::new(2_000));
    let proj = make_projector("gen-cr", "chat-cr", "ws-cr", clock, None, None);
    proj.register(reg(
        "run-cr",
        "gen-cr",
        "chat-cr",
        "ws-cr",
        SubagentRole::Reviewer,
        "Review",
        "Reject invalid controls.",
        "model-cr",
        None,
    ))
    .unwrap();
    let current = proj.snapshots()[0].clone();
    let stopped = control_v2(&current, current.revision + 1, SubagentRunStateV2::Stopped, &current.child_id);

    assert!(!proj.apply_control_snapshot(&control_v2(
        &current,
        current.revision,
        SubagentRunStateV2::Stopped,
        &current.child_id
    )));
    assert!(!proj.apply_control_snapshot(&control_v2(
        &current,
        current.revision + 1,
        SubagentRunStateV2::Completed,
        &current.child_id
    )));
    assert!(!proj.apply_control_snapshot(&control_v2(
        &current,
        current.revision + 1,
        SubagentRunStateV2::Stopped,
        "child-foreign"
    )));
    assert!(proj.apply_control_snapshot(&stopped));
    assert!(!proj.apply_control_snapshot(&control_v2(
        &current,
        stopped.revision + 1,
        SubagentRunStateV2::Stopped,
        &current.child_id
    )));
}

// 40
/// ts: assistant message reference is bounded, terminal-only, and strictly parsed
#[test]
fn assistant_message_reference_is_bounded_terminal_only_and_strictly_parsed() {
    let clock = Arc::new(AtomicI64::new(10));
    let proj = make_projector("generation-3", "chat-3", "workspace-3", clock.clone(), None, None);
    proj.register(reg(
        "run-3",
        "generation-3",
        "chat-3",
        "workspace-3",
        SubagentRole::Planner,
        "Plan",
        "Plan the change.",
        "model-3",
        None,
    ))
    .unwrap();
    clock.fetch_add(1, Ordering::SeqCst);
    proj.finish(FinishSubagentRunInput {
        run_id: "run-3".to_owned(),
        state: SubagentRunState::TimedOut,
        report: Some(String::new()),
        error: None,
        warnings: vec!["Stopped at the 24-hour safety limit for helpers.".to_owned()],
        turns: None,
        tools: None,
        tokens: None,
        report_truncated: false,
    });
    let reference = subagent_message_reference("generation-3", &proj.snapshots()).unwrap();
    assert_eq!(reference.version, 1);
    assert_eq!(reference.generation_id, "generation-3");
    assert_eq!(reference.run_ids, vec!["run-3".to_owned()]);
    assert_eq!(reference.total, 1);
    assert_eq!(reference.completed, 0);
    assert_eq!(reference.failed, 0);
    assert_eq!(reference.timed_out, 1);
    assert_eq!(reference.interrupted, 0);
    let val = serde_json::to_value(&reference).unwrap();
    assert_eq!(parse_subagent_message_reference_v1(&val), Some(reference));
    let mut bad = val;
    bad["failed"] = json!(1);
    assert_eq!(parse_subagent_message_reference_v1(&bad), None);
}
