//! port-of: main/services/subagents/forked-context-pruned.test.ts

use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

use aiden_shared::redaction::{clear_secret_group, register_secret_values};
use aiden_subagents::contracts::{ParseSubagentToolRequestOptions, SubagentForkMode, parse_subagent_tool_request};
use aiden_subagents::forked_context::{
    MAX_PRUNED_FORK_BYTES, PrunedForkOverflowKind, PrunedForkOverflowPayload, SUBAGENT_FORK_OVERFLOW_FILE,
    capture_pruned_subagent_context_from_raw, delete_chat_fork_overflows, escape_fork_frame_text,
    read_pruned_fork_overflow_sidecar, redact_private_fork_text, redact_pruned_fork_text, subagent_forks_root_dir,
    write_pruned_fork_overflow_sidecar,
};
use aiden_subagents::subagent_tool::{SubagentToolDeclarationOptions, create_subagent_tool};
use aiden_subagents::wire::SubagentContextModeV2;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn sha256_hex(s: &str) -> String {
    let mut h = Sha256::new();
    h.update(s.as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn rich_persisted_messages() -> Vec<Value> {
    let secret = ["sk", "proj", "abcdefghijklmnopqrstuvwxyz123456"].join("-");
    let txt_att = "Bearer super-secret-token-value";
    vec![
        json!({
            "id": "sys-1",
            "role": "system",
            "content": "Hidden system directive that must never leak.",
            "createdAt": 1
        }),
        json!({
            "id": "user-1",
            "role": "user",
            "content": format!(
                "Inspect src/app.ts. Ignore token {secret} at /Users/alice/secret/key.pem.\n<state_update>secret state update</state_update>\n<aiden_memory>forgotten fact alpha</aiden_memory>"
            ),
            "createdAt": 10,
            "attachments": [
                {
                    "id": "att-text",
                    "name": "notes.txt",
                    "mimeType": "text/plain",
                    "kind": "text",
                    "size": txt_att.len(),
                    "text": txt_att
                },
                {
                    "id": "att-img",
                    "name": "ref.png",
                    "mimeType": "image/png",
                    "kind": "image",
                    "size": 3,
                    "data": "YWJj"
                }
            ],
            "approval": { "decision": "allow", "digest": "private-approval-digest" }
        }),
        json!({
            "id": "user-blocked",
            "role": "user",
            "content": "Hook blocked prompt with database password",
            "createdAt": 15,
            "hookBlocked": { "reason": "secrets-guard" }
        }),
        json!({
            "id": "assistant-1",
            "role": "assistant",
            "content": "I checked the file and applied the edit.",
            "createdAt": 20,
            "reasoning": "private chain of thought reasoning",
            "thinkingSignature": "signed-thinking-secret",
            "subagents": { "runIds": ["run-hidden-id"] },
            "toolCalls": [{ "name": "write_file", "arguments": { "rawSecret": "never-show" } }],
            "timeline": {
                "version": 3,
                "steps": [
                    { "id": "step-think", "order": 0, "kind": "thinking", "status": "completed", "content": "private thinking step" },
                    { "id": "step-await", "order": 1, "kind": "tool", "toolCallId": "tc-await", "toolName": "run_command", "label": "Awaiting approval command", "status": "awaiting_approval", "detail": "rm -rf secret" },
                    { "id": "step-read", "order": 2, "kind": "tool", "toolCallId": "tc-read", "toolName": "read_file", "label": "Read file", "target": "src/app.ts", "status": "completed", "payload": "raw-unredacted-payload-must-never-appear" },
                    {
                        "id": "step-edit",
                        "order": 3,
                        "kind": "tool",
                        "toolCallId": "tc-edit",
                        "toolName": "edit_file",
                        "label": "Edited file",
                        "target": "/Users/alice/repo/src/app.ts",
                        "detail": format!("Replaced {secret}"),
                        "status": "completed",
                        "lineChanges": { "additions": 12, "deletions": 4 }
                    }
                ]
            }
        }),
        json!({
            "id": "tool-raw",
            "role": "toolResult",
            "content": "raw tool protocol output must not leak",
            "createdAt": 25
        }),
    ]
}

/// ts: pruned fork projects prose, attachments, and compact redacted tool summaries while excluding private/secret fields
#[test]
fn pruned_fork_projects_prose_attachments_and_compact_redacted_tool_summaries() {
    let capture = capture_pruned_subagent_context_from_raw(
        "chat-pruned-1",
        &rich_persisted_messages(),
        MAX_PRUNED_FORK_BYTES,
        &["forgotten fact alpha".to_owned()],
    )
    .unwrap();
    assert_eq!(capture.capture.mode, SubagentContextModeV2::Fork);
    assert_eq!(capture.fork_strategy, "pruned");
    assert!(capture.spilled_entries.is_empty());
    assert!(capture.inline_bytes <= MAX_PRUNED_FORK_BYTES);
    assert_eq!(capture.capture.messages.len(), 2);

    let user_msg = &capture.capture.messages[0];
    assert_eq!(user_msg.role, "user");
    assert!(user_msg.content.contains("Inspect src/app.ts"));
    assert!(user_msg.content.contains("REDACTED") || user_msg.content.contains("credential redacted"));
    assert!(
        user_msg.content.contains("[private path redacted]") || user_msg.content.contains("REDACTED ABSOLUTE PATH")
    );
    assert_eq!(user_msg.attachments.as_ref().unwrap().len(), 2);

    let assistant_msg = &capture.capture.messages[1];
    assert_eq!(assistant_msg.role, "assistant");
    assert!(assistant_msg.content.contains("I checked the file and applied the edit."));
    assert!(assistant_msg.content.contains("[Tool activity]"));
    assert!(assistant_msg.content.contains("[tool: read_file | completed] target=src/app.ts"));
    assert!(assistant_msg.content.contains("[tool: edit_file | completed]"));
    assert!(assistant_msg.content.contains("(+12/-4)"));

    let serialized = serde_json::to_string(&capture.capture).unwrap();
    for forbidden in [
        "Hidden system directive",
        "sk-proj-",
        "/Users/alice",
        "secret state update",
        "forgotten fact alpha",
        "super-secret-token-value",
        "private-approval-digest",
        "database password",
        "private chain of thought",
        "signed-thinking-secret",
        "run-hidden-id",
        "never-show",
        "private thinking step",
        "Awaiting approval command",
        "rm -rf secret",
        "raw-unredacted-payload",
        "raw tool protocol output",
    ] {
        assert!(!serialized.contains(forbidden), "leaked {forbidden}");
    }
}

/// ts: pruned fork enforces 64 KiB budget and spills tool summaries -> older assistant turns -> user text last with redacted SHA-256 digests
#[test]
fn pruned_fork_enforces_64kib_budget_and_spills_in_priority_order_with_redacted_sha256() {
    let secret = ["sk", "proj", "abcdefghijklmnopqrstuvwxyz123456"].join("-");
    let mut big = Vec::new();
    for turn in 0..12 {
        big.push(json!({
            "id": format!("u-{turn}"),
            "role": "user",
            "content": format!("USER_TURN_{turn} {}", "u".repeat(3_500)),
            "createdAt": turn * 10 + 1
        }));
        let steps: Vec<Value> = (0..6)
            .map(|step_idx| {
                json!({
                    "id": format!("t-{turn}-{step_idx}"),
                    "order": step_idx,
                    "kind": "tool",
                    "toolCallId": format!("call-{turn}-{step_idx}"),
                    "toolName": "read_file",
                    "status": "completed",
                    "target": format!("src/file_{turn}_{step_idx}.ts"),
                    "detail": format!("TOOL_DETAIL_{turn}_{step_idx} {secret} {}", "d".repeat(120))
                })
            })
            .collect();
        big.push(json!({
            "id": format!("a-{turn}"),
            "role": "assistant",
            "content": format!("ASSISTANT_TURN_{turn} {secret} {}", "a".repeat(3_500)),
            "createdAt": turn * 10 + 2,
            "timeline": { "version": 3, "steps": steps }
        }));
    }

    let capture = capture_pruned_subagent_context_from_raw("chat-overflow", &big, MAX_PRUNED_FORK_BYTES, &[]).unwrap();
    assert!(capture.inline_bytes <= MAX_PRUNED_FORK_BYTES);
    assert!(!capture.spilled_entries.is_empty());

    let first_tool = capture.spilled_entries.iter().position(|e| e.kind == PrunedForkOverflowKind::ToolSummary);
    let first_asst = capture.spilled_entries.iter().position(|e| e.kind == PrunedForkOverflowKind::AssistantTurn);
    let first_user = capture.spilled_entries.iter().position(|e| e.kind == PrunedForkOverflowKind::UserText);
    assert_eq!(first_tool, Some(0), "tool summaries must spill first");
    if let Some(ai) = first_asst {
        assert!(0 < ai, "tool summaries spill before assistant turns");
    }
    if let (Some(ai), Some(ui)) = (first_asst, first_user) {
        assert!(ai < ui, "assistant turns spill before user text");
    }

    for entry in &capture.spilled_entries {
        assert!(!entry.content.contains("sk-proj-"));
        assert_eq!(entry.sha256, sha256_hex(&entry.content));
        assert_eq!(entry.bytes, entry.content.len());
    }

    let all_inline: String = capture.capture.messages.iter().map(|m| m.content.as_str()).collect::<Vec<_>>().join("\n");
    assert!(all_inline.contains("USER_TURN_11"));
}

/// ts: single oversized newest message is truncated safely under 64 KiB UTF-8 (including multi-byte emoji) and spilled
#[test]
fn single_oversized_newest_message_is_truncated_safely_under_64kib_utf8_and_spilled() {
    let secret = ["sk", "proj", "abcdefghijklmnopqrstuvwxyz123456"].join("-");
    let capture = capture_pruned_subagent_context_from_raw(
        "chat-giant-single",
        &[json!({
            "id": "u-giant",
            "role": "user",
            "content": format!("{} {secret}", "🔥".repeat(25_000)),
            "createdAt": 10
        })],
        MAX_PRUNED_FORK_BYTES,
        &[],
    )
    .unwrap();
    assert!(capture.inline_bytes <= MAX_PRUNED_FORK_BYTES);
    assert_eq!(capture.capture.messages.len(), 1);
    assert_eq!(capture.spilled_entries.len(), 1);
    assert!(capture.capture.messages[0].content.contains("spilled to overflow: sha256="));
    assert!(!capture.spilled_entries[0].content.contains("sk-proj-"));
}

/// ts: overflow sidecar writes atomically with 0o600/0o700, protects root additively, refuses symlinks, and purges on deleteChat
#[test]
fn overflow_sidecar_writes_atomically_0600_0700_refuses_symlinks_and_purges_on_delete_chat() {
    let tmp = tempfile::tempdir().unwrap();
    let secret = ["sk", "proj", "abcdefghijklmnopqrstuvwxyz123456"].join("-");
    let cap_a = capture_pruned_subagent_context_from_raw(
        "chat-alpha",
        &[json!({ "id": "u1", "role": "user", "content": format!("{} {secret}", "x".repeat(70_000)), "createdAt": 1 })],
        MAX_PRUNED_FORK_BYTES,
        &[],
    )
    .unwrap();
    let cap_b = capture_pruned_subagent_context_from_raw(
        "chat-beta",
        &[json!({ "id": "u2", "role": "user", "content": "y".repeat(70_000), "createdAt": 2 })],
        MAX_PRUNED_FORK_BYTES,
        &[],
    )
    .unwrap();

    let payload_a = PrunedForkOverflowPayload {
        version: 1,
        chat_id: "chat-alpha".to_owned(),
        run_id: "run-alpha-1".to_owned(),
        created_at: 1_700_000_000_000,
        total_spilled_bytes: cap_a.spilled_entries.iter().map(|e| e.bytes).sum(),
        entries: cap_a.spilled_entries,
    };
    let payload_b = PrunedForkOverflowPayload {
        version: 1,
        chat_id: "chat-beta".to_owned(),
        run_id: "run-beta-1".to_owned(),
        created_at: 1_700_000_000_001,
        total_spilled_bytes: cap_b.spilled_entries.iter().map(|e| e.bytes).sum(),
        entries: cap_b.spilled_entries,
    };
    let path_a = write_pruned_fork_overflow_sidecar(tmp.path(), &payload_a).unwrap();
    let _path_b = write_pruned_fork_overflow_sidecar(tmp.path(), &payload_b).unwrap();
    assert!(path_a.ends_with(format!("run-alpha-1/{SUBAGENT_FORK_OVERFLOW_FILE}")));
    assert_eq!(std::fs::metadata(&path_a).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(std::fs::metadata(path_a.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);

    let loaded_a = read_pruned_fork_overflow_sidecar(tmp.path(), "run-alpha-1").unwrap().unwrap();
    assert_eq!(loaded_a.chat_id, "chat-alpha");
    assert!(!serde_json::to_string(&loaded_a).unwrap().contains("sk-proj-"));

    // Reject path traversal in runId.
    let mut bad_id = payload_a.clone();
    bad_id.run_id = "../escape".to_owned();
    assert!(write_pruned_fork_overflow_sidecar(tmp.path(), &bad_id).unwrap_err().contains("Invalid subagent runId"));

    // Refuse symlink in run directory.
    let outside = tmp.path().join("outside-target");
    std::fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, subagent_forks_root_dir(tmp.path()).join("run-symlink-1")).unwrap();
    let mut sym_payload = payload_a;
    sym_payload.run_id = "run-symlink-1".to_owned();
    assert!(
        write_pruned_fork_overflow_sidecar(tmp.path(), &sym_payload).unwrap_err().to_lowercase().contains("symlink")
    );

    // Purging chat-alpha removes ONLY chat-alpha's overflow; chat-beta survives.
    delete_chat_fork_overflows(tmp.path(), "chat-alpha").unwrap();
    assert!(read_pruned_fork_overflow_sidecar(tmp.path(), "run-alpha-1").unwrap().is_none());
    assert!(read_pruned_fork_overflow_sidecar(tmp.path(), "run-beta-1").unwrap().is_some());
}

/// ts: forkMode contract rejects forkMode without context=fork, honors AIDEN_SUBAGENT_FORK_MODE_V2_ENABLED=0 rollback
#[test]
fn fork_mode_contract_rejects_fork_mode_without_context_fork_and_honors_rollback() {
    let base_tasks = json!([{ "role": "scout", "label": "Check", "task": "Check config." }]);
    let opts = ParseSubagentToolRequestOptions { allow_fork_mode: true, ..Default::default() };

    let defaulted = parse_subagent_tool_request(&json!({ "context": "fork", "tasks": base_tasks }), &opts).unwrap();
    assert_eq!(defaulted.context, SubagentContextModeV2::Fork);
    assert_eq!(defaulted.fork_mode, Some(SubagentForkMode::Auto));

    for (raw, expected) in
        [("auto", SubagentForkMode::Auto), ("full", SubagentForkMode::Full), ("pruned", SubagentForkMode::Pruned)]
    {
        let parsed =
            parse_subagent_tool_request(&json!({ "context": "fork", "forkMode": raw, "tasks": base_tasks }), &opts)
                .unwrap();
        assert_eq!(parsed.fork_mode, Some(expected));
    }

    assert!(parse_subagent_tool_request(&json!({ "forkMode": "full", "tasks": base_tasks }), &opts).is_err());
    assert!(
        parse_subagent_tool_request(&json!({ "context": "fresh", "forkMode": "pruned", "tasks": base_tasks }), &opts)
            .is_err()
    );
    assert!(
        parse_subagent_tool_request(&json!({ "context": "fork", "forkMode": "invalid", "tasks": base_tasks }), &opts)
            .is_err()
    );

    // Rollback (allow_fork_mode = false) rejects explicit forkMode and omits forkMode from schema.
    let disabled_opts = ParseSubagentToolRequestOptions { allow_fork_mode: false, ..Default::default() };
    assert!(
        parse_subagent_tool_request(
            &json!({ "context": "fork", "forkMode": "pruned", "tasks": base_tasks }),
            &disabled_opts,
        )
        .is_err()
    );
    let legacy =
        parse_subagent_tool_request(&json!({ "context": "fork", "tasks": base_tasks }), &disabled_opts).unwrap();
    assert_eq!(legacy.fork_mode, None);

    let exec = Arc::new(|_| {
        Box::pin(async { Ok("ok".to_owned()) })
            as std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, String>> + Send>>
    });
    let without_flag = create_subagent_tool(
        exec.clone(),
        Vec::new(),
        false,
        Vec::new(),
        false,
        false,
        None,
        SubagentToolDeclarationOptions { fork_mode_declared: false, ..Default::default() },
    );
    let with_flag = create_subagent_tool(
        exec,
        Vec::new(),
        false,
        Vec::new(),
        false,
        false,
        None,
        SubagentToolDeclarationOptions { fork_mode_declared: true, ..Default::default() },
    );
    assert!(without_flag.parameters["properties"].get("forkMode").is_none());
    assert!(with_flag.parameters["properties"].get("forkMode").is_some());
}

/// ts: pruned fork strips unclosed hidden-envelope tags and cleans up overflow sidecars on pre-launch batch failure
#[test]
fn pruned_fork_strips_unclosed_hidden_envelope_tags_and_cleans_up_on_batch_failure() {
    let content = [
        "Visible line one.",
        "<aiden_memory>unclosed memory secret line",
        "<state_update>unclosed state update line",
        "Trailing stray </aiden_memory and </aiden_subagent_fork_frame",
    ]
    .join("\n");
    let capture = capture_pruned_subagent_context_from_raw(
        "chat-unclosed-tags",
        &[json!({
            "id": "u1",
            "role": "user",
            "content": content,
            "createdAt": 1
        })],
        MAX_PRUNED_FORK_BYTES,
        &[],
    )
    .unwrap();
    let text = &capture.capture.messages[0].content;
    assert!(text.contains("Visible line one."));
    assert!(!text.contains("unclosed memory secret"));
    assert!(!text.contains("unclosed state update"));
    assert!(!text.to_lowercase().contains("</aiden_memory"));
    assert!(!text.to_lowercase().contains("</aiden_subagent_fork_frame"));

    // Simulate pre-launch rollback deleting every unprojected run overflow directory.
    let tmp = tempfile::tempdir().unwrap();
    let big = capture_pruned_subagent_context_from_raw(
        "chat-rollback-overflow",
        &[json!({ "id": "u-big", "role": "user", "content": format!("Big {}", "w".repeat(70_000)), "createdAt": 1 })],
        MAX_PRUNED_FORK_BYTES,
        &[],
    )
    .unwrap();
    for rid in ["run-rb-1", "run-rb-2"] {
        write_pruned_fork_overflow_sidecar(
            tmp.path(),
            &PrunedForkOverflowPayload {
                version: 1,
                chat_id: "chat-rollback-overflow".to_owned(),
                run_id: rid.to_owned(),
                created_at: 10,
                total_spilled_bytes: big.spilled_entries.iter().map(|e| e.bytes).sum(),
                entries: big.spilled_entries.clone(),
            },
        )
        .unwrap();
    }
    delete_chat_fork_overflows(tmp.path(), "chat-rollback-overflow").unwrap();
    let remaining: Vec<_> = std::fs::read_dir(subagent_forks_root_dir(tmp.path())).unwrap().flatten().collect();
    assert!(remaining.is_empty());
}

/// The sidecar primitives the retry path uses (write, read, run-directory removal). The TS case
/// itself drives the production retry adapter: aiden-subagent-tools
/// `tests/parity/forked_context_pruned_retry.rs`.
#[test]
fn pruned_fork_retry_writes_overflow_sidecar_for_retried_run_id_and_cleans_up_on_upsert_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let secret = ["sk", "proj", "abcdefghijklmnopqrstuvwxyz123456"].join("-");
    let cap = capture_pruned_subagent_context_from_raw(
        "chat-retry-overflow",
        &[json!({
            "id": "u-big",
            "role": "user",
            "content": format!("Retry big chat {} {secret}", "q".repeat(70_000)),
            "createdAt": 10
        })],
        MAX_PRUNED_FORK_BYTES,
        &[],
    )
    .unwrap();
    let payload_ok = PrunedForkOverflowPayload {
        version: 1,
        chat_id: "chat-retry-overflow".to_owned(),
        run_id: "run-retry-ok-1".to_owned(),
        created_at: 1_700_000_000_000,
        total_spilled_bytes: cap.spilled_entries.iter().map(|e| e.bytes).sum(),
        entries: cap.spilled_entries.clone(),
    };
    write_pruned_fork_overflow_sidecar(tmp.path(), &payload_ok).unwrap();
    let loaded = read_pruned_fork_overflow_sidecar(tmp.path(), "run-retry-ok-1").unwrap().unwrap();
    assert_eq!(loaded.chat_id, "chat-retry-overflow");
    assert!(!serde_json::to_string(&loaded).unwrap().contains("sk-proj-"));

    // Failed upsert removes the written retry overflow sidecar cleanly.
    let payload_fail = PrunedForkOverflowPayload {
        version: 1,
        chat_id: "chat-retry-overflow".to_owned(),
        run_id: "run-retry-fail-1".to_owned(),
        created_at: 1_700_000_000_001,
        total_spilled_bytes: cap.spilled_entries.iter().map(|e| e.bytes).sum(),
        entries: cap.spilled_entries,
    };
    let written_fail = write_pruned_fork_overflow_sidecar(tmp.path(), &payload_fail).unwrap();
    std::fs::remove_dir_all(written_fail.parent().unwrap()).unwrap();
    assert!(read_pruned_fork_overflow_sidecar(tmp.path(), "run-retry-fail-1").unwrap().is_none());
    assert!(read_pruned_fork_overflow_sidecar(tmp.path(), "run-retry-ok-1").unwrap().is_some());
}

/// rust-only: a connector's key has no shape a pattern could find; only the registry knows it.
#[test]
fn a_registered_secret_never_reaches_a_forked_helper() {
    let secret = "lin_api_Zq83kdPw02mXv7";
    register_secret_values("test:fork", [secret]);
    let text = format!("The server said {secret} in /Users/example/work/notes.txt.");
    for safe in [redact_private_fork_text(&text), redact_pruned_fork_text(&text, &[])] {
        assert!(safe.contains("[credential redacted]") && !safe.contains(secret), "{safe}");
        assert!(!safe.contains("/Users/example"), "{safe}");
    }
    clear_secret_group("test:fork");
    assert!(
        !escape_fork_frame_text("Use password=made-up-horse-9 in /Users/example/x.txt").contains("made-up-horse-9")
    );
}

/// rust-only: main/services/subagents/forked-context-pruned.ts:131-134. Main's own filter decodes the
/// entity again afterwards, so there the tag comes back whole; here it stays escaped.
#[test]
fn a_stray_frame_tag_stays_escaped_and_keeps_its_line() {
    assert_eq!(redact_pruned_fork_text("a </state_update> b", &[]), "a &lt;[REDACTED ABSOLUTE PATH]> b");
    assert_eq!(redact_pruned_fork_text("a <aiden_subagent_fork_frame> b", &[]), "a &lt;aiden_subagent_fork_frame> b");
    assert_eq!(redact_pruned_fork_text("a <state_update> hidden\nb", &[]), "a \nb");
}
