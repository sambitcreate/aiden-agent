//! port-of: main/services/subagents/watchdog/lsp-prepass-core.test.ts

use std::collections::HashMap;

use aiden_json::Value;
use aiden_subagent_tools::watchdog::lsp_prepass_core::{
    MAX_LSP_DIAGNOSTIC_MESSAGE_CHARS, MAX_LSP_DIAGNOSTICS_PER_FILE, MAX_LSP_DIAGNOSTICS_TOTAL, RawLspDiagnostic,
    RawLspPosition, RawLspRange, SubagentDiagnosticLedger, SubagentLspSeverity, canonical_lsp_relative_path,
    format_subagent_lsp_finding_line, lsp_language_id_for_path, map_lsp_diagnostic_severity, normalize_lsp_diagnostic,
    sanitize_lsp_diagnostic_text,
};
use aiden_subagents::feature_flag::{
    SUBAGENT_LSP_PREPASS_FEATURE_FLAG, SUBAGENT_V2_FEATURE_FLAG, SUBAGENTS_FEATURE_FLAG, subagent_lsp_prepass_enabled,
};

fn env_one(k: &str, v: &str) -> HashMap<String, String> {
    let mut m = HashMap::new();
    m.insert(k.to_owned(), v.to_owned());
    m
}

fn diag(line: f64, ch: f64, sev: u32, code: Option<Value>, source: Option<&str>, msg: &str) -> RawLspDiagnostic {
    RawLspDiagnostic {
        range: Some(RawLspRange { start: Some(RawLspPosition { line: Some(line), character: Some(ch) }) }),
        severity: Some(sev),
        code,
        source: source.map(str::to_owned),
        message: Some(msg.to_owned()),
    }
}

/// ts: subagentLspPrepassEnabled defaults on under V2 and honors rollback switches
#[test]
fn subagent_lsp_prepass_enabled_defaults_on_under_v2_and_honors_rollback_switches() {
    assert!(subagent_lsp_prepass_enabled(&HashMap::new()));
    assert!(subagent_lsp_prepass_enabled(&env_one(SUBAGENT_LSP_PREPASS_FEATURE_FLAG, "1")));
    assert!(!subagent_lsp_prepass_enabled(&env_one(SUBAGENT_LSP_PREPASS_FEATURE_FLAG, "0")));
    assert!(!subagent_lsp_prepass_enabled(&env_one(SUBAGENT_V2_FEATURE_FLAG, "0")));
    assert!(!subagent_lsp_prepass_enabled(&env_one(SUBAGENTS_FEATURE_FLAG, "0")));
}

/// ts: canonicalLspRelativePath allows supported extensions and blocks escapes/forbidden dirs
#[test]
fn canonical_lsp_relative_path_allows_supported_extensions_and_blocks_escapes_forbidden_dirs() {
    assert_eq!(canonical_lsp_relative_path("src/app.ts").as_deref(), Some("src/app.ts"));
    assert_eq!(canonical_lsp_relative_path("./src\\ui\\App.tsx").as_deref(), Some("src/ui/App.tsx"));
    assert_eq!(canonical_lsp_relative_path("lib/util.js").as_deref(), Some("lib/util.js"));
    assert_eq!(canonical_lsp_relative_path("lib/view.jsx").as_deref(), Some("lib/view.jsx"));
    assert_eq!(canonical_lsp_relative_path("esm/mod.mts").as_deref(), Some("esm/mod.mts"));
    assert_eq!(canonical_lsp_relative_path("cjs/mod.cts").as_deref(), Some("cjs/mod.cts"));

    assert_eq!(lsp_language_id_for_path("src/app.ts"), "typescript");
    assert_eq!(lsp_language_id_for_path("src/app.tsx"), "typescriptreact");
    assert_eq!(lsp_language_id_for_path("src/app.js"), "javascript");
    assert_eq!(lsp_language_id_for_path("src/app.jsx"), "javascriptreact");

    assert_eq!(canonical_lsp_relative_path(""), None);
    assert_eq!(canonical_lsp_relative_path("/abs/path.ts"), None);
    assert_eq!(canonical_lsp_relative_path("C:\\repo\\file.ts"), None);
    assert_eq!(canonical_lsp_relative_path("../escape.ts"), None);
    assert_eq!(canonical_lsp_relative_path("src/../../escape.ts"), None);
    assert_eq!(canonical_lsp_relative_path("src/bad\0.ts"), None);
    assert_eq!(canonical_lsp_relative_path("src/bidi\u{202e}.ts"), None);
    assert_eq!(canonical_lsp_relative_path(".git/hooks/check.ts"), None);
    assert_eq!(canonical_lsp_relative_path(".aiden/state.ts"), None);
    assert_eq!(canonical_lsp_relative_path("node_modules/pkg/index.ts"), None);
    assert_eq!(canonical_lsp_relative_path("packages/a/node_modules/pkg/index.ts"), None);
    assert_eq!(canonical_lsp_relative_path("README.md"), None);
    assert_eq!(canonical_lsp_relative_path("notes.txt"), None);
    assert_eq!(canonical_lsp_relative_path("package.json"), None);
}

/// ts: SubagentDiagnosticLedger maps severities, deduplicates, diffs baseline, and prioritizes blockers
#[test]
fn subagent_diagnostic_ledger_maps_severities_deduplicates_diffs_baseline_and_prioritizes_blockers() {
    assert_eq!(map_lsp_diagnostic_severity(Some(1)), Some(SubagentLspSeverity::Blocker));
    assert_eq!(map_lsp_diagnostic_severity(Some(2)), Some(SubagentLspSeverity::Concern));
    assert_eq!(map_lsp_diagnostic_severity(Some(3)), None);
    assert_eq!(map_lsp_diagnostic_severity(Some(4)), None);
    assert_eq!(map_lsp_diagnostic_severity(None), None);

    let mut ledger = SubagentDiagnosticLedger::default();
    let pre_existing =
        diag(4.0, 2.0, 1, Some(Value::Number(2322.0)), Some("ts"), "Type 'string' is not assignable to type 'number'.");
    ledger.record_baseline("src/a.ts", std::slice::from_ref(&pre_existing));
    assert_eq!(ledger.baseline_size(), 1);

    let new_blocker = diag(9.0, 6.0, 1, Some(Value::Number(2304.0)), Some("ts"), "Cannot find name 'missingSymbol'.");
    let new_concern = diag(
        12.0,
        0.0,
        2,
        Some(Value::Number(6133.0)),
        Some("ts"),
        "'unusedVar' is declared but its value is never read.",
    );
    let ignored_info = diag(1.0, 0.0, 3, None, None, "Informational hint");

    ledger.record_post_edit(
        "src/a.ts",
        &[pre_existing, new_blocker.clone(), new_blocker.clone(), new_concern.clone(), ignored_info],
    );
    ledger.record_post_edit("src/a.ts", &[new_blocker, new_concern]);

    assert_eq!(ledger.findings().len(), 2);
    assert_eq!(ledger.blockers().len(), 1);
    assert_eq!(ledger.concerns().len(), 1);
    assert_eq!(ledger.blockers()[0].line, 10);
    assert_eq!(ledger.blockers()[0].column, 7);
    assert_eq!(ledger.blockers()[0].code.as_deref(), Some("2304"));
    assert_eq!(ledger.blockers()[0].source.as_deref(), Some("ts"));
    assert_eq!(ledger.blocker_lines()[0], "src/a.ts:10:7 [ts 2304] Cannot find name 'missingSymbol'.");
}

/// ts: SubagentDiagnosticLedger enforces per-file (25) and total (100) caps while prioritizing blockers over concerns
#[test]
fn subagent_diagnostic_ledger_enforces_per_file_and_total_caps_while_prioritizing_blockers_over_concerns() {
    let mut ledger = SubagentDiagnosticLedger::default();

    let mut file_diagnostics = Vec::new();
    for i in 0..30 {
        file_diagnostics.push(diag(
            f64::from(i),
            0.0,
            2,
            Some(Value::from(format!("W{i}"))),
            Some("ts"),
            &format!("Warning {i}"),
        ));
    }
    for i in 0..3 {
        file_diagnostics.push(diag(
            f64::from(100 + i),
            0.0,
            1,
            Some(Value::from(format!("E{i}"))),
            Some("ts"),
            &format!("Error {i}"),
        ));
    }

    ledger.record_post_edit("src/heavy.ts", &file_diagnostics);
    assert_eq!(ledger.findings().len(), MAX_LSP_DIAGNOSTICS_PER_FILE);
    assert_eq!(ledger.blockers().len(), 3);
    assert_eq!(ledger.concerns().len(), MAX_LSP_DIAGNOSTICS_PER_FILE - 3);

    for file_index in 0..6 {
        let mut batch = Vec::new();
        for i in 0..25 {
            batch.push(diag(
                f64::from(i),
                0.0,
                1,
                Some(Value::from(format!("E{file_index}_{i}"))),
                Some("ts"),
                &format!("Blocker {file_index}-{i}"),
            ));
        }
        ledger.record_post_edit(&format!("src/file-{file_index}.ts"), &batch);
    }
    assert_eq!(ledger.findings().len(), MAX_LSP_DIAGNOSTICS_TOTAL);
}

/// ts: sanitizeLspDiagnosticText redacts credentials, absolute host paths, control/bidi chars, and bounds length to 240
#[test]
fn sanitize_lsp_diagnostic_text_redacts_credentials_paths_control_bidi_and_bounds_length() {
    let raw = format!(
        "Error in /Users/alice/secret-repo/src/auth.ts\nBearer sk-ant-12345678901234567890123456\u{202e}\0 password=super-secret-value {}",
        "x".repeat(400)
    );
    let sanitized = sanitize_lsp_diagnostic_text(&raw, MAX_LSP_DIAGNOSTIC_MESSAGE_CHARS);
    assert!(sanitized.chars().count() <= MAX_LSP_DIAGNOSTIC_MESSAGE_CHARS);
    assert!(!sanitized.contains("/Users/alice"));
    assert!(!sanitized.contains("sk-ant-123456"));
    assert!(!sanitized.contains("super-secret-value"));
    assert!(!sanitized.contains('\0'));
    assert!(!sanitized.contains('\u{202e}'));
    assert!(!sanitized.contains('\r'));
    assert!(!sanitized.contains('\n'));

    let finding = normalize_lsp_diagnostic(
        "src/auth.ts",
        &diag(
            2.0,
            4.0,
            1,
            Some(Value::from("TS2322".to_owned())),
            Some("ts"),
            "Mismatch at file:///Users/alice/repo/src/auth.ts with token=ghp_123456789012345678901234567890123456",
        ),
    )
    .expect("finding");
    assert_eq!(finding.relative_path, "src/auth.ts");
    assert!(!finding.message.contains("/Users/alice"));
    assert!(!finding.message.contains("ghp_123456"));

    let line = format_subagent_lsp_finding_line(&finding);
    assert!(line.starts_with("src/auth.ts:3:5 [ts TS2322] "), "{line}");
    assert!(line.chars().count() <= MAX_LSP_DIAGNOSTIC_MESSAGE_CHARS);
    assert!(!line.contains("/Users/alice"));
    assert!(!line.contains("ghp_123456"));
}

/// ts: canonicalLspRelativePath rejects mixed-case forbidden segments and ledger evicts concerns for later blockers (B3 polish)
#[test]
fn canonical_lsp_relative_path_rejects_mixed_case_and_ledger_evicts_concerns_for_later_blockers() {
    assert_eq!(canonical_lsp_relative_path(".GIT/hooks/pre-commit.ts"), None);
    assert_eq!(canonical_lsp_relative_path("src/.Aiden/agents/helper.ts"), None);
    assert_eq!(canonical_lsp_relative_path("Node_Modules/pkg/index.ts"), None);

    let mut ledger = SubagentDiagnosticLedger::new(Some(5), Some(3));
    ledger.record_post_edit(
        "src/a.ts",
        &[
            diag(0.0, 0.0, 2, None, None, "Warning 1"),
            diag(1.0, 0.0, 2, None, None, "Warning 2"),
            diag(2.0, 0.0, 2, None, None, "Warning 3"),
        ],
    );
    assert_eq!(ledger.findings().len(), 3);
    assert_eq!(ledger.blockers().len(), 0);

    ledger.record_post_edit(
        "src/b.ts",
        &[diag(4.0, 0.0, 1, None, None, "Type error A"), diag(5.0, 0.0, 1, None, None, "Type error B")],
    );
    assert_eq!(ledger.findings().len(), 3);
    assert_eq!(ledger.blockers().len(), 2);
    assert_eq!(ledger.concerns().len(), 1);
    assert!(ledger.blocker_lines().iter().all(|line| line.starts_with("src/b.ts:")));
}
