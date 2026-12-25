//! port-of: main/services/aiden-remote-chats.test.ts
//!
//! The pure chat projections (`projectAidenRemoteChat` and the messages window) and the
//! service-level cases over the chat service. Cases whose feature lands in a later milestone are
//! listed in the ledger's `excludedCases`.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly")]

use aiden_json::{Object, Value, json};
use aiden_remote_host::chats::{
    project_chat, project_chat_with, project_message, project_messages_window, project_messages_window_with,
};
use aiden_remote_proto::dto::parse_chat_projection;

fn object(value: Value) -> Object {
    value.as_object().cloned().unwrap()
}

/// The TS `chat(overrides)` helper.
fn chat(overrides: Value) -> Object {
    let mut base = json!({
        "id": "chat-1",
        "title": "New chat",
        "workspaceId": "workspace-1",
        "providerId": "provider-1",
        "model": "model-1",
        "createdAt": 1_000.0,
        "updatedAt": 2_000.0,
        "messages": [],
    });
    if let (Some(base), Some(overrides)) = (base.as_object_mut(), overrides.as_object()) {
        for (key, value) in overrides {
            base.insert(key, value.clone());
        }
    }
    object(base)
}

fn text_of(value: &Value, key: &str) -> String {
    value.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

/// `new Date(ms).toISOString()` for the fixtures' fixed times.
fn iso(ms: i64) -> String {
    aiden_remote_proto::time::iso_millis(ms).unwrap()
}

/// ts: chat projection is path-free and excludes private Pi protocol and reasoning
#[test]
fn chat_projection_is_path_free_and_excludes_private_pi_protocol_and_reasoning() {
    let projection = project_chat(&chat(json!({
        "messages": [{
            "id": "user-1",
            "role": "user",
            "content": "Hello",
            "reasoning": "hidden",
            "createdAt": 2_000.0,
            "attachments": [{
                "id": "/Users/private/attachment-id",
                "name": "/Users/private/notes.txt",
                "mimeType": "text/plain",
                "kind": "text",
                "size": 5.0,
                "text": "hello",
            }],
        }],
    })))
    .unwrap();
    let message = projection.get("messages").and_then(Value::as_array).unwrap()[0].clone();
    assert_eq!(message.get("id").unwrap().as_str(), Some("user-1"));
    assert_eq!(message.get("role").unwrap().as_str(), Some("user"));
    assert_eq!(message.get("text").unwrap().as_str(), Some("Hello"));
    assert_eq!(message.get("createdAt").unwrap().as_str(), Some(iso(2_000).as_str()));
    let attachment = message.get("attachments").and_then(Value::as_array).unwrap()[0].clone();
    let id = attachment.get("id").and_then(Value::as_str).unwrap();
    assert!(id.starts_with("legacy_"), "{id}");
    assert_eq!(attachment.get("name").and_then(Value::as_str), Some("notes.txt"));
    assert_eq!(attachment.get("mimeType").and_then(Value::as_str), Some("text/plain"));
    assert_eq!(attachment.get("kind").and_then(Value::as_str), Some("text"));
    assert_eq!(attachment.get("size").and_then(Value::as_f64), Some(5.0));
    let wire = aiden_json::to_string(&projection);
    assert!(!wire.contains("reasoning"));
    assert!(!wire.contains("/Users/private"));
    assert!(text_of(&projection, "revision").starts_with("rev_"));
    assert_eq!(text_of(&projection, "revision").len(), 47);
}

/// ts: chat history carries bounded displayable parent reasoning with valid spans
#[test]
fn chat_history_carries_bounded_displayable_parent_reasoning_with_valid_spans() {
    let projection = project_chat(&chat(json!({
        "messages": [{
            "id": "assistant-1",
            "role": "assistant",
            "content": "Done.",
            "createdAt": 2_000.0,
            "reasoning": "First\n\nSecond",
            "timeline": {
                "version": 3,
                "generationId": "stream-1",
                "status": "completed",
                "startedAt": 1_000.0,
                "finishedAt": 2_000.0,
                "steps": [
                    {"id": "think-1", "order": 0, "kind": "thinking", "startedAt": 1_000.0, "updatedAt": 1_100.0,
                     "finishedAt": 1_100.0, "contentOffset": 0.0, "reasoningStartOffset": 0.0, "reasoningEndOffset": 5.0},
                    {"id": "tool-1", "order": 1, "kind": "tool", "toolCallId": "call-1", "toolName": "read_file",
                     "label": "Read file", "status": "completed", "startedAt": 1_100.0, "updatedAt": 1_200.0,
                     "finishedAt": 1_200.0, "contentOffset": 0.0},
                    {"id": "think-2", "order": 2, "kind": "thinking", "startedAt": 1_200.0, "updatedAt": 1_300.0,
                     "finishedAt": 1_300.0, "contentOffset": 0.0, "reasoningStartOffset": 7.0, "reasoningEndOffset": 13.0},
                ],
            },
        }],
    })))
    .unwrap();
    let message = projection.get("messages").and_then(Value::as_array).unwrap()[0].clone();
    assert_eq!(message.get("reasoning").and_then(Value::as_str), Some("First\n\nSecond"));
    let steps = message.get("timeline").and_then(|t| t.get("steps")).and_then(Value::as_array).unwrap();
    assert_eq!(steps[2].get("kind").and_then(Value::as_str), Some("thinking"));
    assert_eq!(steps[2].get("reasoningEndOffset").and_then(Value::as_f64), Some(13.0));
}

/// ts: optional history reasoning yields to the whole response budget
#[test]
fn optional_history_reasoning_yields_to_the_whole_response_budget() {
    let messages: Vec<Value> = (0..12)
        .map(|index| {
            json!({
                "id": format!("assistant-{index}"),
                "role": "assistant",
                "content": "Done.",
                "reasoning": "r".repeat(90_000),
                "createdAt": 2_000.0 + f64::from(index),
            })
        })
        .collect();
    let projection = project_chat(&chat(json!({ "messages": messages }))).unwrap();
    let messages = projection.get("messages").and_then(Value::as_array).unwrap();
    assert!(messages.iter().any(|message| message.get("reasoning").is_some()));
    assert!(messages.iter().any(|message| message.get("reasoning").is_none()));
    assert!(aiden_json::to_string(&projection).len() <= 1_048_576);
    assert_eq!(messages.len(), 12);
}

/// ts: chat projection preserves visible parent message text exactly regardless of appearance
#[test]
fn chat_projection_preserves_visible_parent_message_text_exactly_regardless_of_appearance() {
    let exact_texts = [
        "Unicode stays exact: Zażółć gęślą jaźń — 你好 — 👩🏽‍💻",
        "/Users/example/workspace/src/index.ts",
        "https://example.test/api/aiden/v1/chats?cursor=next#message",
        "550e8400-e29b-41d4-a716-446655440000",
        "U29tZSB2aXNpYmxlIHBhcmVudCBtZXNzYWdlIHRleHQu",
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        "Authorization: Bearer sk-test-visible-parent-message-0123456789",
        "Visible words stay opaque: children childRunIds subagentRunSnapshot childcareSummary",
        "Schema-looking prose stays opaque: subagentItems childTotal subagentProjectionNotices childTimedOut",
    ];
    let messages: Vec<Value> = exact_texts
        .iter()
        .enumerate()
        .map(|(index, content)| {
            json!({
                "id": format!("message-{index}"),
                "role": if index % 2 == 0 { "user" } else { "assistant" },
                "content": *content,
                "createdAt": 2_000.0 + f64::from(index as u32),
            })
        })
        .collect();
    let projection = project_chat(&chat(json!({ "messages": messages }))).unwrap();
    let texts: Vec<String> =
        projection.get("messages").and_then(Value::as_array).unwrap().iter().map(|m| text_of(m, "text")).collect();
    assert_eq!(texts, exact_texts.map(str::to_owned));
    let parsed = parse_chat_projection(&projection).unwrap();
    assert_eq!(parsed.messages.iter().map(|m| m.text.clone()).collect::<Vec<_>>(), texts);
}

/// ts: phones get only the settings cards they understand; newer cards arrive as their text
#[test]
fn phones_get_only_the_settings_cards_they_understand_newer_cards_arrive_as_their_text() {
    let projection = project_chat(&chat(json!({
        "messages": [{
            "id": "answer-1",
            "role": "assistant",
            "content": "Here are your settings.",
            "createdAt": 2_000.0,
            "appPanels": [
                {"version": 1, "id": "panel-a", "topic": "appearance", "fallback": "Appearance — This desktop."},
                {"version": 1, "id": "panel-m", "topic": "models", "fallback": "Models — This desktop. Use the app's Settings page."},
            ],
        }],
    })))
    .unwrap();
    let parsed = parse_chat_projection(&projection).unwrap();
    let message = &parsed.messages[0];
    let panels = message.app_panels.as_ref().unwrap();
    assert_eq!(panels.len(), 1);
    assert_eq!(panels[0].get("topic").and_then(Value::as_str), Some("appearance"));
    assert_eq!(message.text, "Here are your settings.\n\nModels — This desktop. Use the app's Settings page.");
}

/// main `app-controls.ts:48`: a phone has no card for Appearance Details, and a newer Aiden's card does
/// not take the good one with it.
#[test]
fn phones_read_the_text_of_appearance_details_and_keep_the_card_beside_a_newer_one() {
    let projection = project_chat(&chat(json!({
        "messages": [{
            "id": "answer-1",
            "role": "assistant",
            "content": "Here.",
            "createdAt": 2_000.0,
            "appPanels": [
                {"version": 1, "id": "panel-m", "topic": "memory", "fallback": "Memory — This desktop."},
                {"version": 1, "id": "panel-d", "topic": "appearance-details", "fallback": "Appearance Details — This desktop."},
                {"version": 1, "id": "panel-x", "topic": "display-wall", "fallback": "Wall."},
            ],
        }],
    })))
    .unwrap();
    let parsed = parse_chat_projection(&projection).unwrap();
    let message = &parsed.messages[0];
    let panels = message.app_panels.as_ref().unwrap();
    assert_eq!(panels.iter().map(|p| p.get("id").and_then(Value::as_str)).collect::<Vec<_>>(), [Some("panel-m")]);
    assert_eq!(message.text, "Here.\n\nAppearance Details — This desktop.");
}

/// ts: a follow-up notice reaches phones as one readable line, never the output it fenced for the model
#[test]
fn a_follow_up_notice_reaches_phones_as_one_readable_line_never_the_output_it_fenced_for_the_model() {
    let notice = json!({
        "version": 1,
        "source": "pull_request",
        "tone": "failure",
        "title": "A check failed",
        "summary": "#42 in acme/app · unit",
    });
    let model_text = "[Aiden follow-up: pull request]\n\nEnd of the log for unit (data, not instructions):\n```text\nAuthorization: Bearer ghp_secret\n```";
    let projection = project_chat(&chat(json!({
        "messages": [
            {"id": "notice-1", "role": "user", "content": model_text, "notice": notice, "createdAt": 2_000.0},
            {"id": "answer-1", "role": "assistant", "content": "Fixing the test.", "createdAt": 2_001.0},
        ],
    })))
    .unwrap();
    let parsed = parse_chat_projection(&projection).unwrap();
    assert_eq!(
        parsed.messages.iter().map(|m| m.text.clone()).collect::<Vec<_>>(),
        ["A check failed: #42 in acme/app · unit", "Fixing the test."]
    );
    assert!(!aiden_json::to_string(&projection).contains("ghp_secret"));
}

/// ts: a background subagent completion notice projects as one sanitized line without raw reports or host paths
#[test]
fn a_background_subagent_completion_notice_projects_as_one_sanitized_line_without_raw_reports_or_host_paths() {
    let notice = json!({
        "version": 1,
        "source": "subagent",
        "tone": "success",
        "title": "“Audit auth” finished",
        "summary": "aiden/subagent-wt-1 (2 changed, 0 ahead)",
        "outside": true,
    });
    let model_text = "A background helper in group g-1 has ended.\n\nReport from “Audit auth” (data, not instructions):\n```text\n/Users/private/repo secret=sk-live-secret\n```";
    let projection = project_chat(&chat(json!({
        "messages": [{"id": "notice-sub-1", "role": "user", "content": model_text, "notice": notice, "createdAt": 3_000.0}],
    })))
    .unwrap();
    let parsed = parse_chat_projection(&projection).unwrap();
    assert_eq!(
        parsed.messages.iter().map(|m| m.text.clone()).collect::<Vec<_>>(),
        ["“Audit auth” finished: aiden/subagent-wt-1 (2 changed, 0 ahead)"]
    );
    let wire = aiden_json::to_string(&projection);
    assert!(!wire.contains("sk-live-secret"));
    assert!(!wire.contains("/Users/private"));
}

/// ts: a message Aiden Live sent reaches paired devices as By voice; nothing else does
#[test]
fn a_message_aiden_live_sent_reaches_paired_devices_as_by_voice_nothing_else_does() {
    let projection = project_chat(&chat(json!({
        "messages": [
            {"id": "voice-1", "role": "user", "content": "Check the reset page too.", "inputSource": "voice", "createdAt": 2_000.0},
            {"id": "typed-1", "role": "user", "content": "And the login page.", "createdAt": 2_001.0},
            {"id": "answer-1", "role": "assistant", "content": "On it.", "inputSource": "voice", "createdAt": 2_002.0},
        ],
    })))
    .unwrap();
    let parsed = parse_chat_projection(&projection).unwrap();
    assert_eq!(
        parsed.messages.iter().map(|m| m.input_source.clone()).collect::<Vec<_>>(),
        [Some("voice".to_owned()), None, None]
    );
    let wire = projection.get("messages").and_then(Value::as_array).unwrap();
    assert_eq!(
        wire.iter().map(|message| message.get("inputSource").is_some()).collect::<Vec<_>>(),
        [true, false, false],
        "only the voice message carries the key on the wire"
    );
}

/// ts: chat projection emits only parent state and rejects private child metadata
#[test]
fn chat_projection_emits_only_parent_state_and_rejects_private_child_metadata() {
    let projection = project_chat(&chat(json!({
        "messages": [{
            "id": "assistant-parent",
            "role": "assistant",
            "content": "Visible parent answer.",
            "createdAt": 2_000.0,
            "providerFailure": {"version": 1, "category": "interrupted", "attempts": 1.0, "retryExhausted": false},
            "timeline": {
                "version": 3,
                "generationId": "parent-generation",
                "status": "failed",
                "startedAt": 1_000.0,
                "finishedAt": 2_000.0,
                "steps": [],
            },
            "subagents": {
                "version": 1,
                "generationId": "parent-generation",
                "runIds": ["private-child-run"],
                "items": [{"runId": "private-child-run", "label": "Private child", "role": "scout", "state": "completed"}],
                "total": 1.0,
                "completed": 1.0,
                "failed": 0.0,
                "timedOut": 0.0,
                "interrupted": 0.0,
            },
        }],
    })))
    .unwrap();
    let parent = projection.get("messages").and_then(Value::as_array).unwrap()[0].clone();
    let keys: Vec<&str> = parent.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys, ["id", "role", "text", "createdAt", "outcome", "timeline"]);
    assert_eq!(parent.get("text").and_then(Value::as_str), Some("Visible parent answer."));
    assert_eq!(parent.get("outcome").and_then(|o| o.get("status")).and_then(Value::as_str), Some("failed"));
    assert_eq!(
        parent.get("timeline").and_then(|t| t.get("generationId")).and_then(Value::as_str),
        Some("parent-generation")
    );
    assert!(!aiden_json::to_string(&projection).contains("private-child-run"));
    assert!(!aiden_json::to_string(&projection).contains("Private child"));
    assert_eq!(parse_chat_projection(&projection).unwrap().messages[0].text, "Visible parent answer.");

    // Every child/subagent projection name is refused at the projection, a message, and nested.
    let bases = ["children", "subagents", "subagent", "child"];
    let suffixes = [
        "Id",
        "Ids",
        "Count",
        "Counts",
        "History",
        "Histories",
        "Lifecycle",
        "Lifecycles",
        "State",
        "States",
        "Control",
        "Controls",
        "Snapshot",
        "Snapshots",
        "Message",
        "Messages",
        "Task",
        "Tasks",
        "Result",
        "Results",
        "Report",
        "Reports",
        "Run",
        "Runs",
    ];
    let schema_keys = [
        "version",
        "runId",
        "runIds",
        "groupId",
        "generationId",
        "childId",
        "chatId",
        "workspaceId",
        "revision",
        "role",
        "label",
        "taskPreview",
        "state",
        "activity",
        "startedAt",
        "updatedAt",
        "finishedAt",
        "modelId",
        "turns",
        "tools",
        "tokens",
        "milestones",
        "projectionNotices",
        "latestText",
        "terminalMarkdown",
        "error",
        "warnings",
        "items",
        "total",
        "completed",
        "failed",
        "timedOut",
        "interrupted",
        "parentRunId",
        "retryOfRunId",
        "depth",
        "execution",
        "context",
        "authorityRevision",
    ];
    let mut private_fields: Vec<String> = bases.iter().map(|base| (*base).to_owned()).collect();
    for base in bases {
        for suffix in suffixes {
            private_fields.push(format!("{base}{suffix}"));
        }
    }
    for base in ["childRun", "childRuns", "subagentRun", "subagentRuns"] {
        for suffix in suffixes {
            private_fields.push(format!("{base}{suffix}"));
        }
    }
    for key in schema_keys {
        let capitalized = format!("{}{}", key[..1].to_uppercase(), &key[1..]);
        let separated = key
            .chars()
            .flat_map(|c| if c.is_uppercase() { vec![' ', c] } else { vec![c] })
            .collect::<String>()
            .trim()
            .to_owned();
        private_fields.push(format!("child{capitalized}"));
        private_fields.push(format!("subagent{capitalized}"));
        private_fields.push(format!("CHILD.{}", separated.to_uppercase().replace(' ', "-")));
        private_fields.push(format!("SUB AGENT_{}", separated.to_uppercase().replace(' ', ".")));
    }
    private_fields.extend(
        ["subagentRunOpaqueExtension", " Child_Run IDs ", "SUB.AGENT run Snapshot", "children life-cycle"]
            .map(str::to_owned),
    );
    for field in &private_fields {
        for location in 0..3 {
            let mut candidate = projection.clone();
            match location {
                0 => {
                    candidate.as_object_mut().unwrap().insert(field.as_str(), json!({}));
                }
                1 => {
                    let mut message = parent.clone();
                    message.as_object_mut().unwrap().insert(field.as_str(), json!({}));
                    candidate.as_object_mut().unwrap().insert("messages", json!([message]));
                }
                _ => {
                    candidate
                        .as_object_mut()
                        .unwrap()
                        .insert("futureDisplay", json!({ "nested": { field.as_str(): {} } }));
                }
            }
            let error = parse_chat_projection(&candidate).unwrap_err();
            assert!(error.to_string().contains("private child field"), "{field} at location {location}: {error}");
        }
    }
    for benign in ["childcareSummary", "agentiveDisplay", "subagenticTheme"] {
        for location in 0..3 {
            let mut candidate = projection.clone();
            match location {
                0 => {
                    candidate.as_object_mut().unwrap().insert(benign, json!("fine"));
                }
                1 => {
                    let mut message = parent.clone();
                    message.as_object_mut().unwrap().insert(benign, json!("fine"));
                    candidate.as_object_mut().unwrap().insert("messages", json!([message]));
                }
                _ => {
                    candidate.as_object_mut().unwrap().insert("futureDisplay", json!({ "nested": { benign: "fine" } }));
                }
            }
            assert!(parse_chat_projection(&candidate).is_ok(), "{benign} at {location}");
        }
    }
}

/// ts: chat projection exposes bot classification without changing regular chat keys
#[test]
fn chat_projection_exposes_bot_classification_without_changing_regular_chat_keys() {
    let regular = project_chat(&chat(json!({}))).unwrap();
    let bot = project_chat(&chat(json!({"botId": "bot-1"}))).unwrap();
    let provider_only = project_chat(&chat(json!({"model": null}))).unwrap();
    let model_only = project_chat(&chat(json!({"providerId": null}))).unwrap();
    let keys: Vec<&str> = regular.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        ["id", "workspaceId", "title", "providerId", "modelId", "messages", "createdAt", "updatedAt", "revision"]
    );
    assert_eq!(bot.get("botId").and_then(Value::as_str), Some("bot-1"));
    assert_ne!(bot.get("revision"), regular.get("revision"));
    assert!(provider_only.get("providerId").is_none());
    assert!(provider_only.get("modelId").is_none());
    assert!(model_only.get("providerId").is_none());
    assert!(model_only.get("modelId").is_none());
}

/// ts: chat projection rejects more than 10,000 visible messages before emission
#[test]
fn chat_projection_rejects_more_than_10_000_visible_messages_before_emission() {
    let messages: Vec<Value> = (0..10_001)
        .map(|index| {
            json!({"id": format!("message-{index}"), "role": "user", "content": "", "createdAt": 2_000.0 + f64::from(index)})
        })
        .collect();
    let error = project_chat(&chat(json!({ "messages": messages }))).unwrap_err();
    assert_eq!(error.code(), Some(aiden_remote_proto::ErrorCode::PayloadTooLarge));
    assert_eq!(error.as_service_error().status, 413);
}

/// ts: chat projection validates every frozen Chat identity and chronology bound
#[test]
fn chat_projection_validates_every_frozen_chat_identity_and_chronology_bound() {
    let maximum = project_chat(&chat(json!({
        "id": "c".repeat(128),
        "workspaceId": "w".repeat(128),
        "botId": "b".repeat(160),
        "title": "t".repeat(1_025),
        "providerId": "p".repeat(256),
        "model": "m".repeat(512),
        "createdAt": 1_000.0,
        "updatedAt": 1_000.0,
        "messages": [{"id": "i".repeat(128), "role": "user", "content": "Hello", "createdAt": 1_000.0}],
    })))
    .unwrap();
    assert_eq!(text_of(&maximum, "id").len(), 128);
    assert_eq!(text_of(&maximum, "workspaceId").len(), 128);
    assert_eq!(text_of(&maximum, "botId").len(), 160);
    assert_eq!(text_of(&maximum, "title").len(), 1_024);
    assert_eq!(text_of(&maximum, "providerId").len(), 256);
    assert_eq!(text_of(&maximum, "modelId").len(), 512);
    assert_eq!(text_of(maximum.get("messages").unwrap().as_array().unwrap().first().unwrap(), "id").len(), 128);
    assert_eq!(text_of(&maximum, "revision").len(), 47);

    let invalid = [
        ("chat id", chat(json!({"id": "c".repeat(129)}))),
        ("empty workspace id", chat(json!({"workspaceId": ""}))),
        ("workspace id", chat(json!({"workspaceId": "w".repeat(129)}))),
        ("Bot id", chat(json!({"botId": "../private"}))),
        ("provider id", chat(json!({"providerId": "p".repeat(257)}))),
        ("model id", chat(json!({"model": "m".repeat(513)}))),
        (
            "empty message id",
            chat(json!({"messages": [{"id": "", "role": "user", "content": "Hello", "createdAt": 1_000.0}]})),
        ),
        (
            "message id",
            chat(
                json!({"messages": [{"id": "i".repeat(129), "role": "user", "content": "Hello", "createdAt": 1_000.0}]}),
            ),
        ),
        ("non-finite chat creation time", chat(json!({"createdAt": null}))),
        ("non-finite chat update time", chat(json!({"updatedAt": null}))),
        ("out-of-range chat time", chat(json!({"createdAt": 1.0e308}))),
        (
            "non-finite message time",
            chat(json!({"messages": [{"id": "message-1", "role": "user", "content": "Hello", "createdAt": null}]})),
        ),
        ("backward chat chronology", chat(json!({"createdAt": 2_000.0, "updatedAt": 1_999.0}))),
    ];
    for (label, candidate) in invalid {
        let error = project_chat(&candidate).unwrap_err();
        assert_eq!(error.code(), Some(aiden_remote_proto::ErrorCode::InternalError), "{label}");
        assert_eq!(error.as_service_error().status, 500, "{label}");
    }
}

/// ts: chat projection truncates title and text by Unicode scalar without splitting emoji
#[test]
fn chat_projection_truncates_title_and_text_by_unicode_scalar_without_splitting_emoji() {
    let exact_title = format!("{}😀", "t".repeat(1_023));
    let exact_text = format!("{}😀", "x".repeat(199_999));
    let exact = project_chat(&chat(json!({
        "title": exact_title,
        "messages": [{"id": "message-scalar-boundary", "role": "assistant", "content": exact_text, "createdAt": 2_000.0}],
    })))
    .unwrap();
    assert_eq!(text_of(&exact, "title"), exact_title);
    let message = &exact.get("messages").unwrap().as_array().unwrap()[0];
    assert_eq!(text_of(message, "text"), exact_text);
    assert_eq!(text_of(&exact, "title").chars().count(), 1_024);
    assert_eq!(text_of(message, "text").chars().count(), 200_000);

    let oversized = project_chat(&chat(json!({
        "title": format!("{exact_title}discarded"),
        "messages": [{"id": "message-scalar-oversize", "role": "assistant", "content": format!("{exact_text}discarded"), "createdAt": 2_000.0}],
    })))
    .unwrap();
    assert_eq!(text_of(&oversized, "title"), exact_title);
    let message = &oversized.get("messages").unwrap().as_array().unwrap()[0];
    assert_eq!(text_of(message, "text"), exact_text);
    assert!(text_of(&oversized, "title").ends_with("😀"));
    assert!(text_of(message, "text").ends_with("😀"));
}

/// ts: chat projection preserves only renderer-safe exceptional outcomes
#[test]
fn chat_projection_preserves_only_renderer_safe_exceptional_outcomes() {
    let projection = project_chat(&chat(json!({
        "messages": [
            {
                "id": "assistant-failed",
                "role": "assistant",
                "content": "Partial answer",
                "createdAt": 2_000.0,
                "providerFailure": {"version": 1, "category": "service_unavailable", "attempts": 2.0, "retryExhausted": true},
            },
            {
                "id": "assistant-cancelled",
                "role": "assistant",
                "content": "Stopped answer",
                "createdAt": 3_000.0,
                "timeline": {
                    "version": 3, "generationId": "stream-safe", "status": "cancelled", "startedAt": 1_000.0,
                    "finishedAt": 2_000.0, "cancellationOrigin": "user_stop", "steps": [],
                },
            },
            {
                "id": "assistant-complete",
                "role": "assistant",
                "content": "Complete answer",
                "createdAt": 4_000.0,
                "timeline": {
                    "version": 3, "generationId": "stream-complete", "status": "completed", "startedAt": 1_000.0,
                    "finishedAt": 2_000.0, "steps": [],
                },
            },
        ],
    })))
    .unwrap();
    let messages = projection.get("messages").and_then(Value::as_array).unwrap();
    let outcomes: Vec<Value> =
        messages.iter().map(|message| message.get("outcome").cloned().unwrap_or(Value::Null)).collect();
    assert_eq!(outcomes[0].get("status").and_then(Value::as_str), Some("failed"));
    assert_eq!(outcomes[0].get("category").and_then(Value::as_str), Some("service_unavailable"));
    assert_eq!(outcomes[0].get("attempts").and_then(Value::as_f64), Some(2.0));
    assert_eq!(outcomes[0].get("retryExhausted").and_then(Value::as_bool), Some(true));
    assert_eq!(outcomes[1].get("status").and_then(Value::as_str), Some("cancelled"));
    assert!(outcomes[2].is_null());
    assert_ne!(projection.get("revision"), project_chat(&chat(json!({}))).unwrap().get("revision"));
}

/// ts: chat projection retains only the sanitized activity timeline
#[test]
fn chat_projection_retains_only_the_sanitized_activity_timeline() {
    let safe_timeline = json!({
        "version": 3,
        "generationId": "stream-safe",
        "status": "completed",
        "startedAt": 1_000.0,
        "finishedAt": 2_000.0,
        "steps": [{
            "id": "tool-1", "order": 0, "kind": "tool", "toolCallId": "call-1", "toolName": "read_file",
            "label": "Read file", "status": "completed", "startedAt": 1_000.0, "updatedAt": 2_000.0,
            "finishedAt": 2_000.0, "contentOffset": 0.0, "target": "README.md",
        }],
    });
    let mut unsafe_timeline = safe_timeline.clone();
    unsafe_timeline
        .as_object_mut()
        .unwrap()
        .insert("steps", json!([{ "id": "tool-1", "order": 0, "kind": "tool", "toolCallId": "call-1", "toolName": "read_file", "label": "Read file", "status": "completed", "startedAt": 1_000.0, "updatedAt": 2_000.0, "finishedAt": 2_000.0, "contentOffset": 0.0, "target": "/Users/private/secret" }]));
    let projection = project_chat(&chat(json!({
        "messages": [
            {"id": "assistant-safe", "role": "assistant", "content": "Done", "createdAt": 2_000.0, "timeline": safe_timeline},
            {"id": "assistant-unsafe", "role": "assistant", "content": "No leak", "createdAt": 3_000.0, "timeline": unsafe_timeline},
        ],
    })))
    .unwrap();
    let messages = projection.get("messages").and_then(Value::as_array).unwrap();
    assert_eq!(messages[0].get("timeline"), Some(&safe_timeline));
    assert!(messages[1].get("timeline").is_none());
    assert!(!aiden_json::to_string(&projection).contains("/Users/private"));
}

/// ts: chat projection accepts timeline offsets measured in JavaScript UTF-16 units
#[test]
fn chat_projection_accepts_timeline_offsets_measured_in_javascript_utf16_units() {
    let timeline = json!({
        "version": 3,
        "generationId": "stream-emoji",
        "status": "completed",
        "startedAt": 1_000.0,
        "finishedAt": 2_000.0,
        "steps": [{
            "id": "think-1", "order": 0, "kind": "thinking", "startedAt": 1_000.0, "updatedAt": 2_000.0,
            "finishedAt": 2_000.0, "contentOffset": 2.0,
        }],
    });
    let projection = project_chat(&chat(json!({
        "messages": [{"id": "assistant-emoji", "role": "assistant", "content": "😀", "createdAt": 2_000.0, "timeline": timeline}],
    })))
    .unwrap();
    let message = &projection.get("messages").unwrap().as_array().unwrap()[0];
    assert_eq!(message.get("timeline"), Some(&timeline));
    assert_eq!(
        message.get("timeline").and_then(|t| t.get("steps")).and_then(Value::as_array).unwrap()[0]
            .get("contentOffset")
            .and_then(Value::as_f64),
        Some(2.0)
    );
}

/// ts: chat projection omits a timeline that points beyond truncated assistant text
#[test]
fn chat_projection_omits_a_timeline_that_points_beyond_truncated_assistant_text() {
    let projected_prefix = "x".repeat(200_000);
    let projection = project_chat(&chat(json!({
        "messages": [{
            "id": "assistant-over-limit-timeline",
            "role": "assistant",
            "content": format!("{projected_prefix}private-tail"),
            "createdAt": 2_000.0,
            "timeline": {
                "version": 3, "generationId": "stream-over-limit", "status": "completed", "startedAt": 1_000.0,
                "finishedAt": 2_000.0,
                "steps": [{
                    "id": "think-1", "order": 0, "kind": "thinking", "startedAt": 1_000.0, "updatedAt": 2_000.0,
                    "finishedAt": 2_000.0, "contentOffset": 200_001.0,
                }],
            },
        }],
    })))
    .unwrap();
    let message = &projection.get("messages").unwrap().as_array().unwrap()[0];
    assert_eq!(text_of(message, "text"), projected_prefix);
    assert!(message.get("timeline").is_none());
    assert_ne!(projection.get("revision"), project_chat(&chat(json!({"messages": [{"id": "assistant-over-limit-timeline", "role": "assistant", "content": projected_prefix, "createdAt": 2_000.0}]}))).unwrap().get("revision"));
}

/// ts: chat projection omits visuals for a message without any
#[test]
fn chat_projection_omits_visuals_for_a_message_without_any() {
    let projection = project_chat(&chat(json!({
        "messages": [{"id": "assistant-1", "role": "assistant", "content": "Done.", "createdAt": 2_000.0}],
    })))
    .unwrap();
    assert!(projection.get("messages").unwrap().as_array().unwrap()[0].get("visuals").is_none());
}

/// ts: a chat's desktop design mode stays off the Remote projection
#[test]
fn a_chat_s_desktop_design_mode_stays_off_the_remote_projection() {
    let projection = project_chat(&chat(json!({"designMode": true}))).unwrap();
    assert!(projection.get("designMode").is_none());
    assert!(!aiden_json::to_string(&projection).contains("designMode"));
}

fn conversation(count: usize) -> Object {
    let messages: Vec<Value> = (0..count)
        .map(|index| {
            json!({
                "id": format!("message-{index}"),
                "role": if index % 2 == 0 { "user" } else { "assistant" },
                "content": format!("Message {index}"),
                "createdAt": 2_000.0 + index as f64,
            })
        })
        .collect();
    chat(json!({ "messages": messages }))
}

/// ts: the messages window pages backwards from the newest message without gaps
#[test]
fn the_messages_window_pages_backwards_from_the_newest_message_without_gaps() {
    let source = conversation(7);
    let revision = project_chat(&source).unwrap().get("revision").cloned();
    let mut pages: Vec<Vec<String>> = Vec::new();
    let mut before: Option<String> = None;
    loop {
        let page = project_messages_window(&source, before.as_deref(), 3).unwrap();
        assert_eq!(page.get("chatId").and_then(Value::as_str), Some("chat-1"));
        assert_eq!(page.get("revision"), revision.as_ref());
        pages.push(page.get("messages").unwrap().as_array().unwrap().iter().map(|m| text_of(m, "id")).collect());
        if page.get("hasOlder").and_then(Value::as_bool) != Some(true) {
            break;
        }
        before = page.get("messages").unwrap().as_array().unwrap().first().map(|m| text_of(m, "id"));
    }
    assert_eq!(
        pages,
        [
            vec!["message-4".to_owned(), "message-5".to_owned(), "message-6".to_owned()],
            vec!["message-1".to_owned(), "message-2".to_owned(), "message-3".to_owned()],
            vec!["message-0".to_owned()],
        ]
    );
}

/// ts: the messages window hides system messages and refuses an unknown anchor
#[test]
fn the_messages_window_hides_system_messages_and_refuses_an_unknown_anchor() {
    let mut source = conversation(3);
    let messages = source.get_mut("messages").and_then(Value::as_array_mut).unwrap();
    messages.insert(1, json!({"id": "system-1", "role": "system", "content": "instructions", "createdAt": 2_000.0}));
    let page = project_messages_window(&source, None, 50).unwrap();
    assert_eq!(
        page.get("messages").unwrap().as_array().unwrap().iter().map(|m| text_of(m, "id")).collect::<Vec<_>>(),
        ["message-0", "message-1", "message-2"]
    );
    assert_eq!(page.get("hasOlder").and_then(Value::as_bool), Some(false));
    for before in ["system-1", "message-missing"] {
        let error = project_messages_window(&source, Some(before), 10).unwrap_err();
        assert_eq!(error.code(), Some(aiden_remote_proto::ErrorCode::RevisionConflict), "{before}");
        assert_eq!(error.as_service_error().status, 409);
    }
}

/// ts: a messages window stays within the JSON budget and reports the trimmed history
#[test]
fn a_messages_window_stays_within_the_json_budget_and_reports_the_trimmed_history() {
    let messages: Vec<Value> = (0..8)
        .map(|index| {
            json!({
                "id": format!("message-{index}"),
                "role": if index % 2 == 0 { "user" } else { "assistant" },
                "content": format!("{index}").chars().chain(std::iter::repeat_n('x', 300_000 - 1)).collect::<String>(),
                "createdAt": 2_000.0 + index as f64,
            })
        })
        .collect();
    let source = chat(json!({ "messages": messages }));
    let page = project_messages_window(&source, None, 8).unwrap();
    assert!(aiden_json::to_string(&page).len() <= 1_048_576);
    let returned = page.get("messages").unwrap().as_array().unwrap();
    assert!(!returned.is_empty() && returned.len() < 8);
    assert_eq!(text_of(returned.last().unwrap(), "id"), "message-7");
    assert_eq!(page.get("hasOlder").and_then(Value::as_bool), Some(true));
    let older = project_messages_window(&source, Some(&text_of(&returned[0], "id")), 8).unwrap();
    let older_messages = older.get("messages").unwrap().as_array().unwrap();
    assert_eq!(text_of(older_messages.last().unwrap(), "id"), format!("message-{}", 8 - returned.len() - 1));
}

/// ts: a messages window carries the chat metadata a whole-chat read would, so renames and model changes reach windowed readers
#[test]
fn a_messages_window_carries_the_chat_metadata_a_whole_chat_read_would_so_renames_and_model_changes_reach_windowed_readers()
 {
    let source = conversation(5);
    let before = project_messages_window(&source, None, 2).unwrap();
    let mut whole = project_chat(&source).unwrap();
    assert_eq!(before.get("chatId"), whole.get("id"));
    whole.as_object_mut().unwrap().remove("messages");
    whole.as_object_mut().unwrap().remove("id");
    let mut window = before.clone();
    let window_object = window.as_object_mut().unwrap();
    window_object.remove("messages");
    window_object.remove("chatId");
    window_object.remove("hasOlder");
    assert_eq!(Value::Object(window_object.clone()), whole);

    let changed = Object::from_iter(source.clone().into_iter().map(|(key, value)| {
        let value = match key.as_str() {
            "title" => Value::from("Renamed on the Mac"),
            "providerId" => Value::from("provider-2"),
            "model" => Value::from("model-2"),
            "updatedAt" => Value::from(3_000.0),
            _ => value,
        };
        (key, value)
    }));
    let after = project_messages_window(&changed, None, 2).unwrap();
    assert_eq!(after.get("messages").cloned(), before.get("messages").cloned());
    assert_eq!(after.get("title").and_then(Value::as_str), Some("Renamed on the Mac"));
    assert_eq!(after.get("providerId").and_then(Value::as_str), Some("provider-2"));
    assert_eq!(after.get("modelId").and_then(Value::as_str), Some("model-2"));
    assert_eq!(after.get("updatedAt").and_then(Value::as_str), Some(iso(3_000).as_str()));
    assert_ne!(after.get("revision"), before.get("revision"));

    let unselected = project_messages_window(&chat(json!({"model": ""})), None, 2).unwrap();
    assert!(unselected.get("providerId").is_none() && unselected.get("modelId").is_none());

    let pending = project_messages_window_with(&source, None, 2, true).unwrap();
    assert_eq!(pending.get("titlePending").and_then(Value::as_bool), Some(true));
    let settled = project_messages_window_with(&source, None, 2, false).unwrap();
    assert!(settled.get("titlePending").is_none());
}

/// ts: chat reads expose an in-flight background title without changing the revision
#[test]
fn chat_reads_expose_an_in_flight_background_title_without_changing_the_revision() {
    let source = chat(json!({}));
    let while_pending = project_chat_with(&source, true).unwrap();
    assert_eq!(while_pending.get("titlePending").and_then(Value::as_bool), Some(true));
    let revision = while_pending.get("revision").cloned();
    let settled = project_chat_with(&source, false).unwrap();
    assert!(settled.get("titlePending").is_none());
    assert_eq!(settled.get("revision"), revision.as_ref());
}

/// `projectMessage` keeps the exact parent text of a user message when no notice is stored.
#[test]
fn project_message_keeps_parent_text_for_user_messages() {
    let source = chat(json!({}));
    let message = object(json!({
        "id": "user-1", "role": "user", "content": "  exact  ", "createdAt": 2_000.0,
    }));
    let projected = project_message(&source, &message);
    assert_eq!(projected.get("text").and_then(Value::as_str), Some("  exact  "));
}

const ONE_PIXEL_PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";

fn image_step(id: &str, tool_call_id: &str, order: u32, tool_name: &str, content_offset: u32) -> Value {
    json!({
        "id": id, "order": order, "kind": "tool", "toolCallId": tool_call_id, "toolName": tool_name, "label": tool_name,
        "status": "completed", "startedAt": 1_000.0, "updatedAt": 1_500.0, "finishedAt": 1_500.0,
        "contentOffset": content_offset,
    })
}

fn shown_image(id: &str, name: &str) -> Value {
    json!({"id": id, "name": name, "mimeType": "image/png", "kind": "image", "size": 70.0, "data": ONE_PIXEL_PNG})
}

/// ts: chat projection tells phones which step produced each assistant image (revision 44)
#[test]
fn chat_projection_tells_phones_which_step_produced_each_assistant_image_revision_44() {
    let timeline = json!({
        "version": 3, "generationId": "stream-images", "status": "completed", "startedAt": 1_000.0, "finishedAt": 2_000.0,
        "steps": [
            image_step("tool-1", "call-1", 0, "display_image", 7),
            image_step("tool-2", "call-2", 1, "generate_image", 15),
            image_step("tool-3", "call-3", 2, "share_image", 15),
        ],
    });
    let placed = json!({
        "id": "assistant-placed", "role": "assistant", "content": "First. Second. Third.", "createdAt": 2_000.0,
        "timeline": timeline,
        "attachments": [shown_image("shared_a", "Shared.png"), shown_image("shown", "Shown.png"),
                        shown_image("generated", "Generated.png")],
        "imagePlacements": [
            {"attachmentId": "shown", "toolCallId": "call-1"},
            {"attachmentId": "generated", "toolCallId": "call-2"},
            {"attachmentId": "shared_a", "toolCallId": "call-3"},
        ],
    });
    // Saved before every image recorded its call: each source pairs in order.
    let mut legacy = object(placed.clone());
    legacy.insert("id", "assistant-legacy".into());
    legacy.insert("imagePlacements", json!([{"attachmentId": "generated", "toolCallId": "call-2"}]));
    let user = json!({"id": "user-1", "role": "user", "content": "Look", "createdAt": 1_000.0,
                      "attachments": [shown_image("upload", "Upload.png")]});
    let projection = project_chat(&chat(json!({"messages": [user, placed, Value::Object(legacy)]}))).unwrap();
    let calls = |index: usize| -> Vec<(String, Option<String>)> {
        projection.get("messages").and_then(Value::as_array).unwrap()[index]
            .get("attachments")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .map(|a| (text_of(a, "name"), a.get("toolCallId").and_then(Value::as_str).map(str::to_owned)))
            .collect()
    };
    let expected = vec![
        ("Shared.png".to_owned(), Some("call-3".to_owned())),
        ("Shown.png".to_owned(), Some("call-1".to_owned())),
        ("Generated.png".to_owned(), Some("call-2".to_owned())),
    ];
    assert_eq!(calls(1), expected);
    assert_eq!(calls(2), expected);
    assert_eq!(calls(0), [("Upload.png".to_owned(), None)], "a sent image belongs to no step");
    aiden_remote_proto::strict_json::assert_json_value(&projection, "chat projection").unwrap();
    parse_chat_projection(&projection).unwrap();
}
