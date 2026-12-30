//! port-of: main/services/pi-legacy-session.test.ts
//!
//! The fixtures are the TS spec's frozen journals, read in place (never rewritten); the golden
//! image case asserts the runtime's request-time projection, which is the port's
//! `projectMessagesForModel`.

use std::path::{Path, PathBuf};

use aiden_compaction::{
    build_legacy_pi_context_state, build_projected_pi_v4_context, decode_legacy_pi_session,
    project_legacy_pi_migration, verify_legacy_pi_migration,
};
use aiden_json::{Value, json};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../main/services/fixtures/pi-legacy").join(name)
}

fn contents(name: &str) -> String {
    std::fs::read_to_string(fixture(name)).unwrap()
}

fn message_json(context: &aiden_compaction::LegacyPiContext) -> Value {
    aiden_json::to_value(&context.messages).unwrap()
}

/// ts: frozen legacy decoder reconstructs uncompacted and repeated checkpoints
#[test]
fn frozen_legacy_decoder_reconstructs_uncompacted_and_repeated_checkpoints() {
    for name in ["uncompacted.jsonl", "repeated-split-turn.jsonl"] {
        let text = contents(name);
        let decoded = decode_legacy_pi_session(&text).unwrap();
        let context = build_legacy_pi_context_state(&decoded).unwrap();
        assert_eq!(message_json(&context), message_json(&build_legacy_pi_context_state(&decoded).unwrap()), "{name}");
        assert_eq!(
            build_legacy_pi_context_state(&decode_legacy_pi_session(&text).unwrap()).unwrap(),
            context,
            "{name}"
        );
    }
}

/// ts: legacy projection materializes retained tails and preserves complete target context
#[test]
fn legacy_projection_materializes_retained_tails_and_preserves_complete_target_context() {
    let decoded = decode_legacy_pi_session(&contents("repeated-split-turn.jsonl")).unwrap();
    let projection = project_legacy_pi_migration(&decoded).unwrap();
    assert_eq!(projection.target_context, projection.source_context);
    let checkpoints: Vec<&Value> = projection
        .entries
        .iter()
        .filter(|entry| entry.get("type").and_then(Value::as_str) == Some("compaction"))
        .collect();
    assert_eq!(checkpoints.len(), 2);
    let roles: Vec<Vec<String>> = checkpoints
        .iter()
        .map(|entry| {
            entry
                .get("retainedTail")
                .and_then(Value::as_array)
                .map(|tail| {
                    tail.iter()
                        .map(|message| message.get("role").and_then(Value::as_str).unwrap_or_default().to_owned())
                        .collect()
                })
                .unwrap_or_default()
        })
        .collect();
    assert_eq!(roles, vec![vec!["assistant", "toolResult", "user"], vec!["assistant", "toolResult"]]);
    assert!(
        !aiden_json::to_string(&Value::Array(checkpoints.into_iter().cloned().collect()))
            .contains("aiden.pi-transaction")
    );
    assert!(projection.entries.iter().any(|entry| entry.get("id").and_then(Value::as_str) == Some("abandoned")));

    let mut corrupted = projection.entries.clone();
    let latest = corrupted
        .iter_mut()
        .rev()
        .find(|entry| entry.get("type").and_then(Value::as_str) == Some("compaction"))
        .expect("the fixture has a latest checkpoint");
    latest.as_object_mut().unwrap().get_mut("retainedTail").and_then(Value::as_array_mut).unwrap().pop();
    assert_ne!(
        build_projected_pi_v4_context(&corrupted, decoded.leaf_id.as_deref()).unwrap(),
        projection.source_context
    );
}

/// ts: surface binding fixture freezes canonical Bot sharing and isolated ordinary/child contexts
#[test]
fn surface_binding_fixture_freezes_canonical_bot_sharing_and_isolated_ordinary_child_contexts() {
    let bindings = aiden_json::parse(&contents("surface-bindings.json")).unwrap();
    let bindings = bindings.as_array().unwrap();
    let by_surface = |surface: &str| -> &Value {
        bindings
            .iter()
            .find(|binding| binding.get("surface").and_then(Value::as_str) == Some(surface))
            .unwrap_or_else(|| panic!("missing surface {surface}"))
    };
    let mut expected = by_surface("bot-mac").clone();
    expected.as_object_mut().unwrap().insert("surface", "telegram-bot".into());
    assert_eq!(*by_surface("telegram-bot"), expected);
    assert_ne!(
        by_surface("telegram-ordinary").get("chatId").and_then(Value::as_str),
        by_surface("telegram-bot").get("chatId").and_then(Value::as_str)
    );
    assert_ne!(
        by_surface("child").get("scope").and_then(Value::as_str),
        by_surface("workspace").get("scope").and_then(Value::as_str)
    );
    assert_eq!(by_surface("telegram-bot").get("model").and_then(Value::as_str), Some("claude-bot"));
}

/// ts: golden image context remains model-neutral and projects only at request time
#[test]
fn golden_image_context_remains_model_neutral_and_projects_only_at_request_time() {
    let decoded = decode_legacy_pi_session(&contents("uncompacted.jsonl")).unwrap();
    let context = build_legacy_pi_context_state(&decoded).unwrap();
    let with_images =
        aiden_agent_runtime::media::projection::project_messages_for_model(&context.messages, true, false);
    assert!(aiden_json::to_string(&aiden_json::to_value(&with_images).unwrap()).contains("\"type\":\"image\""));
    let text_only = aiden_agent_runtime::media::projection::project_messages_for_model(&context.messages, false, false);
    let text = aiden_json::to_string(&aiden_json::to_value(&text_only).unwrap());
    assert!(!text.contains("\"type\":\"image\""), "{text}");
    assert!(text.contains("retained in Aiden's private journal"), "{text}");
}

/// ts: migration verifier reports abandoned branches and never mutates its input
#[test]
fn migration_verifier_reports_abandoned_branches_and_never_mutates_its_input() {
    let path = fixture("repeated-split-turn.jsonl");
    let before = std::fs::metadata(&path).unwrap();
    let first = verify_legacy_pi_migration(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let second = verify_legacy_pi_migration(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let after = std::fs::metadata(&path).unwrap();
    assert_eq!(second, first);
    assert_eq!(first.compaction_count, 2);
    assert_eq!(first.abandoned_entry_count, 2);
    assert_eq!(first.validation, "context_parity");
    assert_eq!(first.changes.materialized_retained_tail_checkpoints, 2);
    assert_eq!(first.changes.preserved_abandoned_entries, 2);
    assert_eq!(after.len(), before.len());
    assert_eq!(after.modified().unwrap(), before.modified().unwrap());
}

/// ts: legacy decoder recognizes a torn final record but rejects structural corruption
#[test]
fn legacy_decoder_recognizes_a_torn_final_record_but_rejects_structural_corruption() {
    let torn = decode_legacy_pi_session(&contents("torn-tail.jsonl")).unwrap();
    assert!(torn.torn_final_line);
    assert_eq!(torn.entries.len(), 1);
    let corrupt = std::fs::read_to_string(fixture("corrupt-parent.jsonl")).unwrap();
    let error = verify_legacy_pi_migration(&corrupt).unwrap_err();
    assert!(error.contains("missing parent"), "{error}");
}

/// ts: legacy decoder rejects malformed payloads for every recognized entry shape
#[test]
fn legacy_decoder_rejects_malformed_payloads_for_every_recognized_entry_shape() {
    let header = json!({
        "type": "session",
        "version": 3,
        "id": "malformed",
        "timestamp": "2026-08-31T00:00:00.000Z",
        "cwd": "/private",
    });
    let malformed = vec![
        json!({ "type": "message" }),
        json!({ "type": "message", "message": { "role": "user", "timestamp": 1 } }),
        json!({
            "type": "message",
            "message": {
                "role": "assistant",
                "timestamp": 1,
                "api": "api",
                "provider": "provider",
                "model": "model",
                "stopReason": "toolUse",
                "content": [{ "type": "toolCall", "id": "call", "name": "tool" }],
                "usage": {
                    "input": 1,
                    "output": 1,
                    "cacheRead": 0,
                    "cacheWrite": 0,
                    "totalTokens": 2,
                    "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 },
                },
            },
        }),
        json!({
            "type": "message",
            "message": {
                "role": "toolResult",
                "timestamp": 1,
                "toolCallId": "call",
                "toolName": "tool",
                "content": [{ "type": "text" }],
                "isError": false,
            },
        }),
        json!({ "type": "thinking_level_change" }),
        json!({ "type": "model_change", "provider": "provider" }),
        json!({ "type": "active_tools_change", "activeToolNames": [1] }),
        json!({ "type": "compaction", "summary": "summary", "firstKeptEntryId": "", "tokensBefore": 1 }),
        json!({ "type": "branch_summary", "fromId": "entry", "summary": 1 }),
        json!({ "type": "custom" }),
        json!({ "type": "custom_message", "customType": "note", "content": {}, "display": true }),
        json!({ "type": "label", "targetId": "entry", "label": 1 }),
        json!({ "type": "session_info", "name": 1 }),
        json!({ "type": "leaf", "targetId": 1 }),
        json!({ "type": "future_unknown" }),
    ];
    for (index, payload) in malformed.iter().enumerate() {
        let mut entry = json!({
            "id": format!("entry-{index}"),
            "parentId": null,
            "timestamp": "2026-08-31T00:00:01.000Z",
        });
        for (key, value) in payload.as_object().unwrap() {
            entry.as_object_mut().unwrap().insert(key, value.clone());
        }
        let text = format!("{}\n{}\n", aiden_json::to_string(&header), aiden_json::to_string(&entry));
        let error = decode_legacy_pi_session(&text).unwrap_err();
        assert!(error.contains("invalid or unsupported"), "{:?}: {error}", payload.get("type").unwrap());
    }
}
