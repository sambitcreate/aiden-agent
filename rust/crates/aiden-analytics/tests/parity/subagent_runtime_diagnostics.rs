//! port-of: main/services/subagents/subagent-runtime-diagnostics.test.ts

use std::sync::Arc;

use aiden_analytics::subagent_diagnostics::{
    BoundedSubagentDiagnosticCapture, MAX_SUBAGENT_RUNTIME_LOG_AGE_MS, MAX_SUBAGENT_RUNTIME_LOG_BYTES,
    SubagentProcessDiagnostic, SubagentRuntimeFailureRecord, SubagentRuntimeJournal, create_subagent_diagnostic_id,
    sanitize_subagent_diagnostic_text,
};
use aiden_core::FakeClock;
use aiden_json::Value;
use aiden_testkit::TempRoot;

fn pct_encode_uri_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// ts: bounded startup capture retains only the pre-ready tail
#[test]
fn bounded_startup_capture_retains_only_the_pre_ready_tail() {
    let mut capture = BoundedSubagentDiagnosticCapture::new(8).unwrap();
    capture.append(b"0123456789");
    assert_eq!(capture.text().as_deref(), Some("23456789"));
    capture.stop();
    capture.append(b"secret-after-ready");
    assert_eq!(capture.text().as_deref(), Some("23456789"));
}

/// ts: runtime diagnostics rotate during a long-running process and preserve owner-only modes
#[test]
fn runtime_diagnostics_rotate_during_a_long_running_process_and_preserve_owner_only_modes() {
    let root = TempRoot::new();
    let target = root.path().join("subagent-runtime.log");
    let previous = root.path().join("subagent-runtime.prev.log");
    let journal = SubagentRuntimeJournal::open_default(&target);
    let detail = "x".repeat(1_024);
    for index in 0..2_200 {
        journal.write_failure(&SubagentRuntimeFailureRecord {
            diagnostic_id: format!("SA-rotation-{index}"),
            run_id: None,
            generation_id: None,
            child_id: None,
            provider_id: "custom:test".to_owned(),
            model_id: "test-model".to_owned(),
            failure: "inference-startup".to_owned(),
            attempts: 1,
            diagnostics: vec![SubagentProcessDiagnostic {
                stage: "bootstrap".to_owned(),
                code: "pre_ready_exit".to_owned(),
                duration_ms: None,
                exit_code: None,
                provider_category: None,
                detail: Some(detail.clone()),
            }],
        });
    }
    assert!(journal.flush(None));
    let current_stat = std::fs::metadata(&target).unwrap();
    let previous_stat = std::fs::metadata(&previous).unwrap();
    assert!(current_stat.len() > 0);
    assert!(current_stat.len() <= MAX_SUBAGENT_RUNTIME_LOG_BYTES);
    assert!(previous_stat.len() > 0);
    assert!(previous_stat.len() <= MAX_SUBAGENT_RUNTIME_LOG_BYTES);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(current_stat.permissions().mode() & 0o777, 0o600);
        assert_eq!(previous_stat.permissions().mode() & 0o777, 0o600);
    }
}

/// ts: subagent diagnostic text redacts secrets, URLs, paths, and controls
#[test]
fn subagent_diagnostic_text_redacts_secrets_urls_paths_and_controls() {
    let input = [
        "Bearer hidden-token",
        "Authorization: Basic YWxpY2U6cGFzc3dvcmQ=",
        "password=hunter2",
        "AWS_SECRET_ACCESS_KEY=aws-secret-value",
        "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJhbGljZSJ9.signaturevalue",
        "ghp_1234567890abcdefghijklmnopqrst",
        "https://private.example/v1",
        "/Users/alice/private.ts",
        "api_key=secret\0",
        "module boom",
    ]
    .join("\n");
    let sanitized = sanitize_subagent_diagnostic_text(&input);
    for forbidden in [
        "hidden-token",
        "YWxpY2U6cGFzc3dvcmQ",
        "hunter2",
        "aws-secret-value",
        "eyJhbGci",
        "signaturevalue",
        "ghp_1234567890",
        "private.example",
        "alice",
        "private.ts",
        "=secret",
    ] {
        assert!(!sanitized.contains(forbidden), "leaked {forbidden} in {sanitized}");
    }
    assert!(sanitized.contains("REDACTED"), "{sanitized}");
    assert!(sanitized.contains("boom"), "{sanitized}");
}

/// ts: runtime diagnostics are owner-only structured records without raw evidence
#[test]
fn runtime_diagnostics_are_owner_only_structured_records_without_raw_evidence() {
    let root = TempRoot::new();
    let target = root.path().join("subagent-runtime.log");
    let journal = SubagentRuntimeJournal::open_default(&target);
    let diagnostic_id = create_subagent_diagnostic_id();
    journal.write_failure(&SubagentRuntimeFailureRecord {
        diagnostic_id: diagnostic_id.clone(),
        run_id: Some("run-safe".to_owned()),
        generation_id: Some("generation-safe".to_owned()),
        child_id: Some("child-safe".to_owned()),
        provider_id: "custom:test".to_owned(),
        model_id: "test-model".to_owned(),
        failure: "inference-startup".to_owned(),
        attempts: 4,
        diagnostics: vec![SubagentProcessDiagnostic {
            stage: "bootstrap".to_owned(),
            code: "pre_ready_exit".to_owned(),
            duration_ms: Some(12.6),
            exit_code: Some(Some(1)),
            provider_category: None,
            detail: Some(
                "Error at /Users/alice/project/worker.js https://provider.invalid Bearer hidden-token".to_owned(),
            ),
        }],
    });
    assert!(journal.flush(None));
    let raw = std::fs::read_to_string(&target).unwrap();
    let record = aiden_json::parse(raw.trim()).unwrap();
    assert_eq!(record.get("diagnosticId").and_then(Value::as_str), Some(diagnostic_id.as_str()));
    assert_eq!(record.get("attempts").and_then(Value::as_f64), Some(4.0));
    for forbidden in ["alice", "provider.invalid", "hidden-token"] {
        assert!(!raw.contains(forbidden), "leaked {forbidden} in {raw}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o600);
    }
}

/// ts: subagent diagnostics rotate by age and reject a symlinked root
#[test]
fn subagent_diagnostics_rotate_by_age_and_reject_a_symlinked_root() {
    let root = TempRoot::new();
    let start_ms = aiden_analytics::diagnostic_contract::ms_from_iso("2026-08-01T00:00:00.000Z").unwrap();
    let clock = Arc::new(FakeClock::new(start_ms));
    let target = root.path().join("subagent-runtime.log");
    let journal = SubagentRuntimeJournal::open(&target, clock.clone());
    let make_record = |id: &str| SubagentRuntimeFailureRecord {
        diagnostic_id: id.to_owned(),
        run_id: None,
        generation_id: None,
        child_id: None,
        provider_id: "custom:test".to_owned(),
        model_id: "test-model".to_owned(),
        failure: "provider".to_owned(),
        attempts: 1,
        diagnostics: vec![SubagentProcessDiagnostic {
            stage: "provider".to_owned(),
            code: "provider_failure".to_owned(),
            duration_ms: None,
            exit_code: None,
            provider_category: None,
            detail: None,
        }],
    };
    journal.write_failure(&make_record("SA-old"));
    assert!(journal.flush(None));
    clock.advance((MAX_SUBAGENT_RUNTIME_LOG_AGE_MS + 1_000) as u64);
    journal.write_failure(&make_record("SA-new"));
    assert!(journal.flush(None));
    let raw = std::fs::read_to_string(&target).unwrap();
    assert!(!raw.contains("SA-old"), "{raw}");
    assert!(!root.path().join("subagent-runtime.prev.log").exists());

    let outside = root.path().join("outside");
    let linked = root.path().join("linked");
    std::fs::create_dir(&outside).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, &linked).unwrap();
    let linked_journal = SubagentRuntimeJournal::open(linked.join("subagent-runtime.log"), clock);
    linked_journal.write_failure(&make_record("SA-escape"));
    assert!(linked_journal.flush(None));
    assert!(!outside.join("subagent-runtime.log").exists());
}

/// ts: oversized retained subagent rotation is removed at startup
#[test]
fn oversized_retained_subagent_rotation_is_removed_at_startup() {
    let root = TempRoot::new();
    let target = root.path().join("subagent-runtime.log");
    let previous = root.path().join("subagent-runtime.prev.log");
    std::fs::write(&previous, "x".repeat(MAX_SUBAGENT_RUNTIME_LOG_BYTES as usize + 1)).unwrap();
    let _journal = SubagentRuntimeJournal::open_default(&target);
    assert!(!previous.exists());
}

/// ts: persisted runtime evidence strips bare vendor credentials and omits provider free text
#[test]
fn persisted_runtime_evidence_strips_bare_vendor_credentials_and_omits_provider_free_text() {
    let root = TempRoot::new();
    let target = root.path().join("runtime.log");
    let secrets = [
        "r8_ReplicateCredentialValue123456789",
        "gsk_GroqCredentialValue123456789",
        "pplx-PerplexityCredentialValue123456789",
        "csk-CerebrasCredentialValue123456789",
        "nvapi-NvidiaCredentialValue123456789",
        "tskey-auth-TailscaleCredentialValue123456789",
        "ASIAABCDEFGHIJKLMNOP",
        "12345678-1234-1234-1234-123456789abc:CompositeCredentialValue123456789",
    ];
    let journal = SubagentRuntimeJournal::open_default(&target);
    journal.write_failure(&SubagentRuntimeFailureRecord {
        diagnostic_id: "SA-safe-corpus".to_owned(),
        run_id: None,
        generation_id: None,
        child_id: None,
        provider_id: "test".to_owned(),
        model_id: "test-model".to_owned(),
        failure: "provider".to_owned(),
        attempts: 1,
        diagnostics: vec![
            SubagentProcessDiagnostic {
                stage: "bootstrap".to_owned(),
                code: "pre_ready_exit".to_owned(),
                duration_ms: None,
                exit_code: None,
                provider_category: None,
                detail: Some(format!("Loader failed. {}", secrets.join(" "))),
            },
            SubagentProcessDiagnostic {
                stage: "bootstrap".to_owned(),
                code: "pre_ready_exit".to_owned(),
                duration_ms: None,
                exit_code: None,
                provider_category: None,
                detail: Some(pct_encode_uri_component(&format!("x-api-key: {}\nloader cause retained", secrets[0]))),
            },
            SubagentProcessDiagnostic {
                stage: "provider".to_owned(),
                code: "provider_failure".to_owned(),
                duration_ms: None,
                exit_code: None,
                provider_category: Some("authentication".to_owned()),
                detail: Some("unlabelled-private-provider-response".to_owned()),
            },
            SubagentProcessDiagnostic {
                stage: "provider_hook".to_owned(),
                code: "provider_hook_failed".to_owned(),
                duration_ms: None,
                exit_code: None,
                provider_category: None,
                detail: Some("opaque-private-request".to_owned()),
            },
        ],
    });
    assert!(journal.flush(None));
    let raw = std::fs::read_to_string(&target).unwrap();
    let record = aiden_json::parse(raw.trim()).unwrap();
    for secret in secrets {
        assert!(!raw.contains(secret), "leaked {secret} in {raw}");
    }
    assert!(!raw.contains("unlabelled-private-provider-response"));
    assert!(!raw.contains("opaque-private-request"));
    let diags = record.get("diagnostics").and_then(Value::as_array).unwrap();
    assert_eq!(diags[2].get("providerCategory").and_then(Value::as_str), Some("authentication"));
    assert!(diags[2].get("detail").is_none());
    assert!(diags[0].get("detail").and_then(Value::as_str).unwrap().contains("Loader failed"));
    assert_eq!(diags[0].get("code").and_then(Value::as_str), Some("pre_ready_exit"));
}

/// ts: journal redaction inspects control-split credentials before normalizing controls
#[test]
fn journal_redaction_inspects_control_split_credentials_before_normalizing_controls() {
    let root = TempRoot::new();
    let target = root.path().join("runtime.log");
    let probes = [
        "Loader failure r8_Replica\u{0000}teCredentialValue123456789",
        "Loader failure gsk_Groq\u{000b}CredentialValue123456789",
        "Loader failure r8_Replica%00teCredentialValue123456789",
        "Loader failure r8_ReplicateCredentialValue123456789\u{0000}SecretSuffix123456789",
        "Loader failure Bearer PrivatePrefix123456789\u{0000}SecretSuffix123456789",
        "api_key: |\u{0000}\n  opaque-private-first-line\n  opaque-private-second-line\nLoader failed",
        "-----BEGIN OPENSSH PRIVATE KEY-----\u{0000}\nopaque-private-key-body\n-----END OPENSSH PRIVATE KEY-----\nLoader failed",
    ];
    let journal = SubagentRuntimeJournal::open_default(&target);
    for (index, detail) in probes.iter().enumerate() {
        journal.write_failure(&SubagentRuntimeFailureRecord {
            diagnostic_id: format!("SA-control-{index}"),
            run_id: None,
            generation_id: None,
            child_id: None,
            provider_id: "test".to_owned(),
            model_id: "test-model".to_owned(),
            failure: "inference-startup".to_owned(),
            attempts: 1,
            diagnostics: vec![SubagentProcessDiagnostic {
                stage: "bootstrap".to_owned(),
                code: "pre_ready_exit".to_owned(),
                duration_ms: None,
                exit_code: None,
                provider_category: None,
                detail: Some((*detail).to_owned()),
            }],
        });
    }
    assert!(journal.flush(None));
    let raw = std::fs::read_to_string(&target).unwrap();
    for forbidden in ["Replica", "Groq", "CredentialValue123456789", "opaque-private", "SecretSuffix", "PrivatePrefix"]
    {
        assert!(!raw.contains(forbidden), "leaked {forbidden} in {raw}");
    }
    let records: Vec<Value> = raw.trim().lines().map(|l| aiden_json::parse(l).unwrap()).collect();
    assert_eq!(records.len(), probes.len());
    for rec in &records {
        assert_eq!(
            rec.get("diagnostics")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(|d| d.get("code"))
                .and_then(Value::as_str),
            Some("pre_ready_exit")
        );
    }
    for rec in &records[records.len() - 2..] {
        let detail = rec
            .get("diagnostics")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(|d| d.get("detail"))
            .and_then(Value::as_str)
            .unwrap();
        assert!(detail.contains("Loader failed"), "the unrelated loader line survives: {detail}");
    }
    assert!(sanitize_subagent_diagnostic_text("Module\u{0000}loader failed").contains("Module loader failed"));
}
