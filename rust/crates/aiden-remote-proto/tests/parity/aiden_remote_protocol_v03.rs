//! port-of: main/services/aiden-remote-protocol.test.ts
//!
//! The v0.3 halves of the shared fixture and wire contract: context pressure's counts-only
//! projection, the host's own meter reduced to it, and the sections that arrive with desktop
//! Remote parity. Every case asserts against the same canonical fixture and OpenAPI document the
//! TS test reads; sections this module does not cover yet stay excluded in the ledger.

use aiden_json::{Object, Value, json};
use aiden_remote_proto::dto::{
    CONTEXT_PRESSURE_FIELDS, ChatContextPressure, parse_chat_context_pressure, parse_context_pressure,
    project_context_pressure,
};

fn json_file(relative: &str) -> Value {
    let text = aiden_testkit::repo_file(&format!("protocol/aiden-remote/v1/{relative}"));
    aiden_json::parse(&text).unwrap()
}

fn contract() -> Value {
    json_file("fixtures/contract.json")
}

fn openapi() -> Value {
    json_file("openapi.json")
}

fn record<'a>(value: &'a Value, label: &str) -> &'a Object {
    value.as_object().unwrap_or_else(|| panic!("{label} must be an object"))
}

fn serde(value: &Value) -> serde_json::Value {
    serde_json::from_str(&aiden_json::to_string(value)).unwrap()
}

fn named_validator(spec: &serde_json::Value, name: &str) -> jsonschema::Validator {
    let root = serde_json::json!({
        "$ref": format!("#/components/schemas/{name}"),
        "components": spec["components"].clone(),
    });
    jsonschema::validator_for(&root).unwrap()
}

fn validates(validator: &jsonschema::Validator, value: &Value) -> bool {
    validator.is_valid(&serde(value))
}

fn accepted(value: &Value) -> bool {
    parse_chat_context_pressure(Some(value), "Chat context pressure").is_ok()
}

/// ts: context pressure crosses the wire as counts only, and schema and parser refuse the same shapes
#[test]
fn context_pressure_crosses_the_wire_as_counts_only_and_schema_and_parser_refuse_the_same_shapes() {
    let spec = serde(&openapi());
    let validator = named_validator(&spec, "ChatContextPressure");
    let fixture = contract();
    let chat_context_pressure = fixture.get("chatContextPressure").unwrap().clone();

    assert!(validator.is_valid(&serde(&chat_context_pressure)));
    assert_eq!(
        parse_chat_context_pressure(Some(&chat_context_pressure), "Chat context pressure").unwrap(),
        ChatContextPressure {
            chat_id: "chat_fixture_01".to_owned(),
            pressure: Some(
                parse_context_pressure(chat_context_pressure.get("pressure"), "Chat context pressure pressure")
                    .unwrap()
            ),
        }
    );

    let unknown = json!({"chatId": "chat_fixture_01", "pressure": null});
    assert!(validates(&validator, &unknown));
    assert_eq!(parse_chat_context_pressure(Some(&unknown), "Chat context pressure").unwrap().pressure, None);

    let pressure = record(chat_context_pressure.get("pressure").unwrap(), "pressure").clone();
    let with = |mutate: &dyn Fn(&mut Object)| {
        let mut copy = pressure.clone();
        mutate(&mut copy);
        json!({"chatId": "chat_fixture_01", "pressure": Value::Object(copy)})
    };
    let without = |key: &str| {
        with(&|copy: &mut Object| {
            copy.remove(key);
        })
    };
    let refused: Vec<(&str, Value)> = vec![
        (
            "a breakdown",
            with(&|copy: &mut Object| {
                copy.insert(
                    "breakdown",
                    json!({"categories": [{"id": "mcp-tools", "tokens": 18_000}], "deferred": []}),
                );
            }),
        ),
        (
            "a prompt cache",
            with(&|copy: &mut Object| {
                copy.insert("promptCache", json!({"ttlMs": 300_000, "lastRequestAt": 1}));
            }),
        ),
        (
            "history detail",
            with(&|copy: &mut Object| {
                copy.insert("compressibleHistoryMessages", 4.into());
            }),
        ),
        (
            "a negative count",
            with(&|copy: &mut Object| {
                copy.insert("messageTokens", (-1.0).into());
            }),
        ),
        (
            "an empty window",
            with(&|copy: &mut Object| {
                copy.insert("contextWindow", 0.into());
            }),
        ),
        (
            "an unknown source",
            with(&|copy: &mut Object| {
                copy.insert("source", "guessed".into());
            }),
        ),
        (
            "a string count",
            with(&|copy: &mut Object| {
                copy.insert("contextTokens", "48250".into());
            }),
        ),
        ("no source", without("source")),
        ("no computedAt", without("computedAt")),
    ];
    for (label, candidate) in &refused {
        assert!(!validates(&validator, candidate), "{label}");
        assert!(!accepted(candidate), "{label}");
    }
    for (label, envelope) in [
        ("no pressure key", json!({"chatId": "chat_fixture_01"})),
        ("a path-shaped chat id", json!({"chatId": "../chat", "pressure": null})),
        ("an extra key", json!({"chatId": "chat_fixture_01", "pressure": null, "draftText": "hello"})),
    ] {
        assert!(!validates(&validator, &envelope), "{label}");
        assert!(!accepted(&envelope), "{label}");
    }
    // JSON cannot carry a non-finite number, so only the parser sees one.
    let mut nan = pressure.clone();
    nan.insert("percentOfWindow", f64::NAN.into());
    assert!(!accepted(&json!({"chatId": "chat-1", "pressure": Value::Object(nan)})));
}

/// ts: the host's full context projection is reduced to the documented counts
#[test]
fn the_hosts_full_context_projection_is_reduced_to_the_documented_counts() {
    let desktop = json!({
        "contextTokens": 9_000,
        "contextWindow": 128_000,
        "inputBudgetTokens": 100_000,
        "reservedTokens": 28_000,
        "percentOfWindow": 7.03,
        "percentOfUsableInput": 9,
        "shouldCompact": false,
        // v0.75.0 (context-pressure.ts): the wire contract does not know it, and a phone refuses unknown fields.
        "compacted": true,
        "messageTokens": 3_000,
        "staticTokens": 6_000,
        "providerUsageTokens": 8_500,
        "addedAfterUsageAnchorTokens": 500,
        "compressibleHistoryMessages": 2,
        "source": "provider-anchored",
        "computedAt": 1_787_166_120_000i64,
        "breakdown": {
            "categories": [{"id": "mcp-tools", "tokens": 6_000}],
            "deferred": [{"id": "mcp-tools", "tokens": 400, "count": 1, "servers": [{"name": "Acme internal tracker", "count": 1, "tokens": 400}]}],
        },
        "promptCache": {"ttlMs": 300_000, "lastRequestAt": 1_787_166_000_000i64},
    });
    let wire = project_context_pressure(record(&desktop, "desktop")).unwrap();
    let mut keys: Vec<&str> = CONTEXT_PRESSURE_FIELDS.to_vec();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "computedAt",
            "contextTokens",
            "contextWindow",
            "inputBudgetTokens",
            "messageTokens",
            "percentOfUsableInput",
            "percentOfWindow",
            "reservedTokens",
            "shouldCompact",
            "source",
            "staticTokens",
        ]
    );
    assert!(!aiden_json::to_string(&wire.to_value()).contains("Acme"));
    assert_eq!(wire.context_tokens, 9_000.0);
    assert_eq!(wire.source, "provider-anchored");
    // A projection missing a counted field is refused rather than sent half-filled.
    let mut partial = record(&desktop, "desktop").clone();
    partial.remove("staticTokens");
    assert!(project_context_pressure(&partial).is_err());
}

/// ts: task progress projections reject multiple active tasks and dependency cycles
#[test]
fn task_progress_projections_reject_multiple_active_tasks_and_dependency_cycles() {
    use aiden_remote_proto::progress::parse_task_progress;

    let fixture = contract();
    let task_progress = fixture.get("taskProgress").unwrap().clone();
    let parsed = parse_task_progress(Some(&task_progress), "Chat task progress").unwrap();
    assert_eq!(parsed.tasks.len(), 3);
    assert_eq!(parsed.to_value(), task_progress);

    let mut multiple_active = task_progress.clone();
    let tasks = multiple_active.as_object_mut().unwrap().get_mut("tasks").unwrap().as_array_mut().unwrap();
    tasks[2].as_object_mut().unwrap().insert("status", "in_progress".into());
    let error = parse_task_progress(Some(&multiple_active), "Chat task progress").unwrap_err();
    assert!(error.message().contains("at most one in_progress task"), "{}", error.message());

    let mut cycle = task_progress.clone();
    let tasks = cycle.as_object_mut().unwrap().get_mut("tasks").unwrap().as_array_mut().unwrap();
    tasks[0].as_object_mut().unwrap().insert("blockedBy", json!([3]));
    let error = parse_task_progress(Some(&cycle), "Chat task progress").unwrap_err();
    assert!(error.message().contains("blockedBy relationships must be acyclic"), "{}", error.message());
}

// ---------------------------------------------------------------------------------------------
// chat-fork-v1 and Continue in a new chat (revision 64).
// ---------------------------------------------------------------------------------------------

use aiden_remote_proto::contract::parse_chat_summary_projection;
use aiden_remote_proto::fixture::parse_fixture_sections;
use aiden_remote_proto::fork::{
    CONTINUE_IN_NEW_CHAT_CAPABILITY, parse_device_capabilities_update_request, parse_fork_result,
    parse_new_worktree_fixture, parse_new_worktree_request, parse_new_worktree_response,
};

fn section<'a>(fixture: &'a Value, key: &str) -> &'a Value {
    fixture.get(key).unwrap_or_else(|| panic!("fixture has {key}"))
}

fn at_mut<'a>(value: &'a mut Value, path: &[&str]) -> &'a mut Value {
    let mut current = value;
    for key in path {
        current = current.as_object_mut().unwrap().get_mut(key).unwrap();
    }
    current
}

/// ts: fork lineage parses on chats and rows, and a prefill only follows a fork before a prompt
#[test]
fn fork_lineage_parses_on_chats_and_rows_and_a_prefill_only_follows_a_fork_before_a_prompt() {
    let fixture = contract();
    let chat_fork = section(&fixture, "chatFork");
    let fork = chat_fork.get("fork").unwrap().get("response").unwrap().clone();
    let edit_fork = chat_fork.get("editFork").unwrap().get("response").unwrap().clone();
    let fork_chat = |response: &Value| response.get("chat").unwrap().as_object().unwrap().clone();

    let parsed = parse_fork_result(&fork, "Chat fork response").unwrap();
    let lineage = parsed.chat.forked_from.clone().unwrap();
    assert_eq!(lineage.get("chatId").and_then(Value::as_str), Some("chat_fixture_source_01"));
    assert_eq!(
        lineage.get("summary").and_then(|summary| summary.get("state")).and_then(Value::as_str),
        Some("pending")
    );
    assert_eq!(parsed.prefill, None);
    let edit = parse_fork_result(&edit_fork, "Chat fork response").unwrap();
    let prefill = edit.prefill.clone().unwrap();
    assert_eq!(prefill.text, "Now check the error codes.");
    assert_eq!(prefill.attachments[0].get("name").and_then(Value::as_str), Some("codes.txt"));

    // A prompt to edit exists only when the fork cut before it.
    let mut with_prefill = fork.clone();
    with_prefill.as_object_mut().unwrap().insert("prefill", json!({"text": "x"}));
    let error = parse_fork_result(&with_prefill, "Chat fork response").unwrap_err();
    assert!(error.message().contains("prefill belongs to a fork before a prompt"), "{}", error.message());
    // A fork response always names its source.
    let mut plain_chat = fork_chat(&fork);
    plain_chat.remove("forkedFrom");
    let error = parse_fork_result(&json!({"chat": plain_chat}), "Chat fork response").unwrap_err();
    assert!(error.message().contains("must carry forkedFrom"), "{}", error.message());
    // A prefill is one turn, which holds at most ten attachments.
    let prefill_value = edit_fork.get("prefill").unwrap().clone();
    let attachment = prefill_value.get("attachments").unwrap().as_array().unwrap()[0].clone();
    let mut eleven = edit_fork.clone();
    eleven
        .as_object_mut()
        .unwrap()
        .insert("prefill", json!({"text": prefill_value.get("text"), "attachments": vec![attachment.clone(); 11]}));
    let error = parse_fork_result(&eleven, "Chat fork response").unwrap_err();
    assert!(error.message().contains("at most 10"), "{}", error.message());
    // The next turn redeems restaged attachments by their upload ID.
    let mut wrong_id = edit_fork.clone();
    let mut restaged = attachment.as_object().unwrap().clone();
    restaged.insert("id", "attachment_1".into());
    wrong_id
        .as_object_mut()
        .unwrap()
        .insert("prefill", json!({"text": prefill_value.get("text"), "attachments": [Value::Object(restaged)]}));
    let error = parse_fork_result(&wrong_id, "Chat fork response").unwrap_err();
    assert!(error.message().contains("uploaded attachment ID"), "{}", error.message());
    for change in [
        json!({"position": "middle"}),
        json!({"chatId": "../other"}),
        json!({"at": "yesterday"}),
        json!({"summary": {"state": "pending"}}),
        json!({"extra": true}),
        json!({"summary": {"state": "pending", "afterMessageId": "m1", "files": {"read": [], "modified": []}}}),
        json!({"summary": {"state": "pending", "afterMessageId": "m1", "instructions": "the parser"}}),
        json!({"summary": {"state": "ready", "afterMessageId": "m1"}}),
        json!({"summary": {"state": "pending", "afterMessageId": "m1", "error": "Summary cancelled."}}),
    ] {
        let mut chat = fork_chat(&fork);
        let mut changed = lineage.as_object().unwrap().clone();
        for (key, value) in change.as_object().unwrap() {
            changed.insert(key, value.clone());
        }
        chat.insert("forkedFrom", Value::Object(changed));
        assert!(
            parse_fork_result(&json!({"chat": chat}), "Chat fork response").is_err(),
            "{}",
            aiden_json::to_string(&change)
        );
    }

    // A Chat read carries every settled summary state.
    for summary in chat_fork.get("summaryStates").unwrap().as_array().unwrap() {
        let mut chat = fork_chat(&fork);
        let mut changed = lineage.as_object().unwrap().clone();
        changed.insert("summary", summary.clone());
        chat.insert("forkedFrom", Value::Object(changed));
        let parsed = parse_fork_result(&json!({"chat": chat}), "Chat fork response").unwrap();
        assert_eq!(parsed.chat.forked_from.unwrap().get("summary"), Some(summary));
    }

    // Rows show lineage for the sidebar glyph but never carry the summary.
    let row = fixture.get("chatSummaries").unwrap().get("summaries").unwrap().as_array().unwrap()[0].clone();
    let mut row_lineage = lineage.as_object().unwrap().clone();
    row_lineage.remove("summary");
    let mut with_lineage = row.clone();
    with_lineage.as_object_mut().unwrap().insert("forkedFrom", Value::Object(row_lineage.clone()));
    assert_eq!(
        parse_chat_summary_projection(&with_lineage, "Chat summary").unwrap().get("forkedFrom"),
        Some(&Value::Object(row_lineage))
    );
    assert!(parse_chat_summary_projection(&row, "Chat summary").unwrap().get("forkedFrom").is_none());
    let mut with_summary = row.clone();
    with_summary.as_object_mut().unwrap().insert("forkedFrom", lineage.clone());
    assert!(parse_chat_summary_projection(&with_summary, "Chat summary").is_err());
}

/// ts: revision 64 tells a capable phone why a chat's folder is gone and lets it continue the whole chat elsewhere
#[test]
fn revision_64_tells_a_capable_phone_why_a_chats_folder_is_gone_and_lets_it_continue_the_whole_chat_elsewhere() {
    let raw = contract();
    let section_value = section(&raw, "continueInNewChat").clone();
    let sections = parse_fixture_sections(&raw).unwrap();
    let section = sections.continue_in_new_chat.clone().unwrap();
    assert_eq!(section.to_value(), section_value);
    assert_eq!(
        section
            .refused
            .error
            .details
            .as_ref()
            .map(|details| (details.reason.as_deref(), details.can_continue_in_new_chat)),
        Some((Some("folder_missing"), Some(true)))
    );
    assert_eq!(section.plain_refusal.error.details, None, "an older phone hears only the sentence");
    assert_eq!(
        parse_device_capabilities_update_request(&json!({"accepts": [CONTINUE_IN_NEW_CHAT_CAPABILITY]})).unwrap(),
        vec![CONTINUE_IN_NEW_CHAT_CAPABILITY.to_owned()],
        "a phone can negotiate it"
    );

    let refused = |change: &dyn Fn(&mut Value), pattern: &str| {
        let mut copy = raw.clone();
        change(at_mut(&mut copy, &["continueInNewChat"]));
        let error = parse_fixture_sections(&copy).unwrap_err();
        assert!(error.message().contains(pattern), "{pattern}: {}", error.message());
    };
    refused(&|c| set_message(c, "The folder /Users/me/project is missing."), "must not name a path");
    refused(
        &|c| {
            at_mut(c, &["plainRefusal", "error"])
                .as_object_mut()
                .unwrap()
                .insert("details", json!({"reason": "folder_missing"}));
        },
        "plainRefusal must carry no details",
    );
    refused(
        &|c| {
            at_mut(c, &["refused", "error", "details"])
                .as_object_mut()
                .unwrap()
                .insert("reason", "folder_renamed".into());
        },
        "reason",
    );
    refused(
        &|c| {
            at_mut(c, &["refused", "error", "details"])
                .as_object_mut()
                .unwrap()
                .insert("canContinueInNewChat", "yes".into());
        },
        "canContinueInNewChat",
    );
    refused(
        &|c| {
            at_mut(c, &["refused", "error"]).as_object_mut().unwrap().insert("code", "operation_in_progress".into());
        },
        "workspace_unavailable",
    );
    refused(
        &|c| {
            at_mut(c, &["refused", "error", "details"]).as_object_mut().unwrap().remove("canContinueInNewChat");
        },
        "must carry reason and canContinueInNewChat",
    );
    refused(
        &|c| {
            at_mut(c, &["response", "chat"])
                .as_object_mut()
                .unwrap()
                .insert("workspaceId", "workspace_fixture_03".into());
        },
        "chosen workspace",
    );
    refused(
        &|c| {
            at_mut(c, &["response", "chat", "forkedFrom"]).as_object_mut().unwrap().insert("position", "before".into());
        },
        "newest reply",
    );
    refused(
        &|c| {
            at_mut(c, &["request", "continueIn"]).as_object_mut().unwrap().insert("workspaceId", "../workspace".into());
        },
        "workspaceId is invalid",
    );
    refused(
        &|c| {
            at_mut(c, &["request", "continueIn"]).as_object_mut().unwrap().insert("path", "/Users/me".into());
        },
        "continueIn",
    );
    // The new detail keys mean nothing on another error.
    let mut other_code = raw.clone();
    at_mut(&mut other_code, &["continueInNewChat", "refused", "error"])
        .as_object_mut()
        .unwrap()
        .insert("code", "invalid_request".into());
    assert!(parse_fixture_sections(&other_code).is_err());

    let mut older = raw.clone();
    // Sections from later revisions leave with the downgrade.
    for key in ["streamRecovery", "agentSlider"] {
        older.as_object_mut().unwrap().remove(key);
    }
    older.as_object_mut().unwrap().insert("contractRevision", 63.into());
    at_mut(&mut older, &["hostHealth"]).as_object_mut().unwrap().insert("contractRevision", 63.into());
    let error = parse_fixture_sections(&older).unwrap_err();
    assert!(error.message().contains("revision 64"), "{}", error.message());
}

fn set_message(section: &mut Value, message: &str) {
    at_mut(section, &["refused", "error"]).as_object_mut().unwrap().insert("message", message.into());
}

/// ts: new worktree fixtures need their own revision, and a moved chat has no messages yet
#[test]
fn new_worktree_fixtures_need_their_own_revision_and_a_moved_chat_has_no_messages_yet() {
    let raw = contract();
    let fixture = parse_new_worktree_fixture(section(&raw, "chatNewWorktree")).unwrap();
    assert_eq!(fixture.response.1, "aiden/fix-the-login-bug");
    assert_ne!(
        fixture.response.0.workspace_id,
        section(&raw, "chat").get("workspaceId").unwrap().as_str().unwrap(),
        "the chat is in the worktree's workspace"
    );

    let mut older = raw.clone();
    for key in [
        "rawUploads",
        "browserRecordings",
        "stoppedSteps",
        "streamRecovery",
        "agentSlider",
        "continueInNewChat",
        "backgroundJobsChatSettled",
        "voiceInput",
        "phoneDirection",
        "liveVoice",
        "agentWorktrees",
        "agentBackground",
        "agentControl",
        "agentQuestions",
        "agentAcceptance",
        "agentCustom",
        "agentUsage",
        "agentWatchdog",
        "agentWorkflows",
        "agentWorkflowResume",
        "seamlessSync",
        "appProposals",
    ] {
        older.as_object_mut().unwrap().remove(key);
    }
    older.as_object_mut().unwrap().insert("contractRevision", 52.into());
    at_mut(&mut older, &["hostHealth"]).as_object_mut().unwrap().insert("contractRevision", 52.into());
    let error = parse_fixture_sections(&older).unwrap_err();
    assert!(error.message().contains("require contract revision 53"), "{}", error.message());
    older.as_object_mut().unwrap().remove("chatNewWorktree");
    assert!(parse_fixture_sections(&older).unwrap().chat_new_worktree.is_none());

    assert_eq!(parse_new_worktree_request(&json!({"text": "Fix it"})).unwrap(), "Fix it");
    for request in [
        json!({}),
        json!({"text": "   "}),
        json!({"text": "x".repeat(4_001)}),
        json!({"text": "Fix it", "branch": "mine"}),
    ] {
        assert!(parse_new_worktree_request(&request).is_err(), "{}", aiden_json::to_string(&request));
    }
    let response = section(&raw, "chatNewWorktree").get("response").unwrap();
    let mut with_messages = response.clone();
    at_mut(&mut with_messages, &["chat"])
        .as_object_mut()
        .unwrap()
        .insert("messages", section(&raw, "chat").get("messages").unwrap().clone());
    let error = parse_new_worktree_response(&with_messages).unwrap_err();
    assert!(error.message().contains("no messages yet"), "{}", error.message());
    let mut with_path = response.clone();
    with_path.as_object_mut().unwrap().insert("path", "/Users/sam/x".into());
    let error = parse_new_worktree_response(&with_path).unwrap_err();
    assert!(error.message().contains("unsupported field"), "{}", error.message());
    let mut wrong_code = raw.clone();
    at_mut(&mut wrong_code, &["chatNewWorktree", "notEmpty", "error"])
        .as_object_mut()
        .unwrap()
        .insert("code", "invalid_request".into());
    let error = parse_new_worktree_fixture(section(&wrong_code, "chatNewWorktree")).unwrap_err();
    assert!(error.message().contains("operation_stale"), "{}", error.message());
}

// ---------------------------------------------------------------------------------------------
// Background jobs (revision 49) and the chat-settled stop reason (revision 63).
// ---------------------------------------------------------------------------------------------

use aiden_remote_proto::background_jobs::parse_background_jobs;

/// ts: background job fixtures need their own revision, and the parser and schema refuse what a phone cannot show
#[test]
fn background_job_fixtures_need_their_own_revision_and_the_parser_and_schema_refuse_what_a_phone_cannot_show() {
    let raw = contract();
    let sections = parse_fixture_sections(&raw).unwrap();
    let fixture = sections.background_jobs.clone().unwrap();
    assert_eq!(fixture.list.jobs.iter().filter(|job| job.state == "running").count(), 2);
    assert_eq!(
        fixture.stop_response.jobs.iter().find(|job| job.id == fixture.stop_job_id).map(|job| job.state.as_str()),
        Some("stopped")
    );
    assert_eq!(fixture.not_found.error.code, aiden_remote_proto::ErrorCode::NotFound);

    let mut older = raw.clone();
    for key in [
        "backgroundJobsChatSettled",
        "rawUploads",
        "browserRecordings",
        "stoppedSteps",
        "streamRecovery",
        "agentSlider",
        "chatNewWorktree",
        "continueInNewChat",
        "mobileSimulators",
        "voiceInput",
        "phoneDirection",
        "liveVoice",
        "agentWorktrees",
        "agentBackground",
        "agentControl",
        "agentQuestions",
        "agentAcceptance",
        "agentCustom",
        "agentUsage",
        "agentWatchdog",
        "agentWorkflows",
        "agentWorkflowResume",
        "seamlessSync",
        "appProposals",
    ] {
        older.as_object_mut().unwrap().remove(key);
    }
    older.as_object_mut().unwrap().insert("contractRevision", 48.into());
    at_mut(&mut older, &["hostHealth"]).as_object_mut().unwrap().insert("contractRevision", 48.into());
    let error = parse_fixture_sections(&older).unwrap_err();
    assert!(error.message().contains("require contract revision 49"), "{}", error.message());
    older.as_object_mut().unwrap().remove("backgroundJobs");
    older.as_object_mut().unwrap().remove("rawUploads");
    assert!(parse_fixture_sections(&older).unwrap().background_jobs.is_none());

    let spec = serde(&openapi());
    let schema = named_validator(&spec, "BackgroundJobs");
    let list = section(&raw, "backgroundJobs").get("list").unwrap().clone();
    let stop_response = section(&raw, "backgroundJobs").get("stop").unwrap().get("response").unwrap().clone();
    for body in [&list, &stop_response] {
        assert!(validates(&schema, body));
        assert_eq!(parse_background_jobs(body).unwrap().to_value(), *body);
    }
    let running = list.get("jobs").unwrap().as_array().unwrap()[0].clone();
    let failed = list.get("jobs").unwrap().as_array().unwrap()[2].clone();
    let with = |job: &Value, change: &dyn Fn(&mut Object)| {
        let mut copy = job.as_object().unwrap().clone();
        change(&mut copy);
        json!({"jobs": [Value::Object(copy)]})
    };
    let without = |job: &Value, key: &str| {
        with(job, &|copy: &mut Object| {
            copy.remove(key);
        })
    };
    let ended = failed.get("endedAt").unwrap().clone();
    let cases: Vec<(&str, Value, bool)> = vec![
        (
            "a running job has no end time",
            with(&running, &|copy: &mut Object| {
                copy.insert("endedAt", ended.clone());
            }),
            false,
        ),
        ("an ended job has an end time", without(&failed, "endedAt"), false),
        (
            "an ended job serves no ports",
            with(&failed, &|copy: &mut Object| {
                copy.insert("ports", json!([5173]));
            }),
            false,
        ),
        (
            "a running job has no exit code",
            with(&running, &|copy: &mut Object| {
                copy.insert("exitCode", 0.into());
            }),
            false,
        ),
        (
            "a stopped job says why",
            with(&failed, &|copy: &mut Object| {
                copy.insert("state", "stopped".into());
                copy.remove("exitCode");
            }),
            false,
        ),
        (
            "only a stopped job says why",
            with(&failed, &|copy: &mut Object| {
                copy.insert("endReason", "person".into());
            }),
            false,
        ),
        (
            "a command's leftover cannot fail",
            with(&failed, &|copy: &mut Object| {
                copy.insert("fromCommand", true.into());
            }),
            false,
        ),
        (
            "ports are TCP ports",
            with(&running, &|copy: &mut Object| {
                copy.insert("ports", json!([70_000]));
            }),
            true,
        ),
        (
            "a few ports at most",
            with(&running, &|copy: &mut Object| {
                copy.insert("ports", json!([1, 2, 3, 4, 5, 6]));
            }),
            true,
        ),
        (
            "ids are job ids",
            with(&running, &|copy: &mut Object| {
                copy.insert("id", "job_1".into());
            }),
            true,
        ),
        (
            "no unknown fields",
            with(&running, &|copy: &mut Object| {
                copy.insert("command", "npm run dev".into());
            }),
            true,
        ),
    ];
    for (why, body, schema_refuses) in cases {
        assert!(parse_background_jobs(&body).is_err(), "{why}");
        if schema_refuses {
            assert!(!validates(&schema, &body), "{why}");
        }
    }
    let twice = json!({"jobs": [running, running]});
    let error = parse_background_jobs(&twice).unwrap_err();
    assert!(error.message().contains("repeated"), "{}", error.message());
}

/// ts: revision 63 lets a stopped job say it stopped after the chat went quiet, and earlier fixtures may not
#[test]
fn revision_63_lets_a_stopped_job_say_it_stopped_after_the_chat_went_quiet_and_earlier_fixtures_may_not() {
    let raw = contract();
    let sections = parse_fixture_sections(&raw).unwrap();
    let fixture = sections.background_jobs_chat_settled.clone().unwrap();
    let reasons: std::collections::HashMap<&str, Option<&str>> =
        fixture.jobs.iter().map(|job| (job.id.as_str(), job.end_reason.as_deref())).collect();
    assert_eq!(reasons.get("job_2c3d4e5f"), Some(&Some("chat-settled")));
    assert_eq!(reasons.get("job_6a7b8c9d"), Some(&Some("person")));

    let mut older = raw.clone();
    for key in [
        "continueInNewChat",
        "streamRecovery",
        "agentSlider",
        "phoneDirection",
        "liveVoice",
        "agentWorktrees",
        "agentBackground",
        "agentControl",
        "agentQuestions",
        "agentAcceptance",
        "agentCustom",
        "agentUsage",
        "agentWatchdog",
        "agentWorkflows",
        "agentWorkflowResume",
        "seamlessSync",
        "appProposals",
    ] {
        older.as_object_mut().unwrap().remove(key);
    }
    older.as_object_mut().unwrap().insert("contractRevision", 62.into());
    at_mut(&mut older, &["hostHealth"]).as_object_mut().unwrap().insert("contractRevision", 62.into());
    let error = parse_fixture_sections(&older).unwrap_err();
    assert!(error.message().contains("require contract revision 63"), "{}", error.message());
    older.as_object_mut().unwrap().remove("backgroundJobsChatSettled");
    assert!(parse_fixture_sections(&older).unwrap().background_jobs_chat_settled.is_none());

    let mut without_settled = raw.clone();
    let jobs = at_mut(&mut without_settled, &["backgroundJobsChatSettled", "list", "jobs"]).as_array_mut().unwrap();
    jobs.retain(|job| job.get("endReason").and_then(Value::as_str) != Some("chat-settled"));
    let error = parse_fixture_sections(&without_settled).unwrap_err();
    assert!(error.message().contains("stopped after the chat went quiet"), "{}", error.message());

    let spec = serde(&openapi());
    let schema = named_validator(&spec, "BackgroundJobs");
    let list = section(&raw, "backgroundJobsChatSettled").get("list").unwrap().clone();
    assert!(validates(&schema, &list));
    assert_eq!(parse_background_jobs(&list).unwrap().to_value(), list);
    let settled = list.get("jobs").unwrap().as_array().unwrap()[0].clone();
    let mut exited = settled.as_object().unwrap().clone();
    exited.insert("state", "exited".into());
    let error = parse_background_jobs(&json!({"jobs": [Value::Object(exited)]})).unwrap_err();
    assert!(!error.message().is_empty(), "only a stopped job says why");
    let unlisted = json!({"jobs": [{
        "id": settled.get("id").unwrap(),
        "label": settled.get("label").unwrap(),
        "state": settled.get("state").unwrap(),
        "startedAt": settled.get("startedAt").unwrap(),
        "endedAt": settled.get("endedAt").unwrap(),
        "endReason": "chat-idle",
        "ports": [],
    }]});
    assert!(parse_background_jobs(&unlisted).is_err(), "reasons come from the list");
    assert!(!validates(&schema, &unlisted), "reasons come from the list");
}

// ---------------------------------------------------------------------------------------------
// OpenAPI schemas: provider creation (revision 31) and schedule cards (revision 39).
// ---------------------------------------------------------------------------------------------

/// ts: provider creation schemas accept the shared keyless fixture and reject unsafe credential shapes
#[test]
fn provider_creation_schemas_accept_the_shared_keyless_fixture_and_reject_unsafe_credential_shapes() {
    let raw = contract();
    let spec = serde(&openapi());
    let request = named_validator(&spec, "ProviderCreation");
    let receipt = named_validator(&spec, "ProviderCreationReceipt");
    let creation = raw.get("providerCreation").unwrap().clone();
    let created = raw.get("providerCreationReceipt").unwrap().clone();
    assert!(validates(&request, &creation), "{:?}", request.iter_errors(&serde(&creation)).collect::<Vec<_>>());
    assert!(validates(&receipt, &created), "{:?}", receipt.iter_errors(&serde(&created)).collect::<Vec<_>>());
    for change in [
        json!({"apiKey": "unneeded-key"}),
        json!({"needsKey": true}),
        json!({"confirmedForeground": false}),
        json!({"extra": true}),
    ] {
        let mut body = creation.clone();
        for (key, value) in change.as_object().unwrap() {
            body.as_object_mut().unwrap().insert(key, value.clone());
        }
        assert!(!validates(&request, &body), "{}", aiden_json::to_string(&change));
    }
    let mut leaked = created.clone();
    leaked.as_object_mut().unwrap().insert("apiKey", "leaked-key".into());
    assert!(!validates(&receipt, &leaked));
}

/// ts: schedule card schemas accept the shared fixture and turn away every structurally malformed card
#[test]
fn schedule_card_schemas_accept_the_shared_fixture_and_turn_away_every_structurally_malformed_card() {
    let raw = contract();
    let spec = serde(&openapi());
    let pending = named_validator(&spec, "PendingApproval");
    let run_event = named_validator(&spec, "RunEvent");
    let card = named_validator(&spec, "ApprovalSchedule");
    let cards = raw.get("scheduleCards").unwrap().clone();
    let approval = cards.get("streamApproval").unwrap().get("approval").unwrap().clone();
    assert!(validates(&pending, &approval));
    let events = cards.get("phoneRunEvents").unwrap().as_array().unwrap();
    for event in events {
        assert!(validates(&run_event, event), "{}", event.get("type").and_then(Value::as_str).unwrap_or_default());
    }
    let carded: Vec<&Value> = events
        .iter()
        .filter(|event| event.get("payload").and_then(|payload| payload.get("schedule")).is_some())
        .collect();
    assert!(!carded.is_empty());
    for event in &carded {
        assert!(validates(&card, event.get("payload").unwrap().get("schedule").unwrap()));
    }
    for entry in cards.get("cards").unwrap().as_array().unwrap() {
        let label = entry.get("label").and_then(Value::as_str).unwrap_or_default();
        assert!(validates(&card, entry.get("schedule").unwrap()), "{label}");
    }
    // Control and bidirectional characters are a text rule every reader enforces, not a schema shape.
    let text_rule_only = ["bidi-name", "control-in-cadence"];
    for entry in cards.get("rejected").unwrap().as_array().unwrap() {
        let label = entry.get("label").and_then(Value::as_str).unwrap_or_default();
        if text_rule_only.contains(&label) {
            continue;
        }
        let schedule = entry.get("schedule").unwrap();
        assert!(!validates(&card, schedule), "{label}");
        let mut with_schedule = approval.as_object().unwrap().clone();
        with_schedule.insert("schedule", schedule.clone());
        assert!(!validates(&pending, &Value::Object(with_schedule)), "{label}");
    }
}

// ---------------------------------------------------------------------------------------------
// Pairing requests (revision 20).
// ---------------------------------------------------------------------------------------------

use aiden_remote_proto::pairing_requests_fixture::parse_pairing_requests_fixture;

fn later_section_keys() -> [&'static str; 25] {
    [
        "rawUploads",
        "browserRecordings",
        "stoppedSteps",
        "streamRecovery",
        "agentSlider",
        "backgroundJobs",
        "backgroundJobsChatSettled",
        "chatNewWorktree",
        "continueInNewChat",
        "mobileSimulators",
        "voiceInput",
        "phoneDirection",
        "liveVoice",
        "agentWorktrees",
        "agentBackground",
        "agentControl",
        "agentQuestions",
        "agentAcceptance",
        "agentCustom",
        "agentUsage",
        "agentWatchdog",
        "agentWorkflows",
        "agentWorkflowResume",
        "seamlessSync",
        "appProposals",
    ]
}

/// ts: pairing request fixtures only carry a sealed envelope for an approved request and fail closed
#[test]
fn pairing_request_fixtures_only_carry_a_sealed_envelope_for_an_approved_request_and_fail_closed() {
    let raw = contract();
    let sections = parse_fixture_sections(&raw).unwrap();
    let fixture = sections.pairing_requests.clone().unwrap();
    let section = fixture.value.get("feature").and_then(Value::as_str);
    assert_eq!(section, Some("pairing-requests-v1"));
    let statuses = fixture.value.get("status").unwrap().as_array().unwrap();
    let states: Vec<(&str, bool)> = statuses
        .iter()
        .map(|status| {
            (status.get("state").and_then(Value::as_str).unwrap_or_default(), status.get("envelope").is_some())
        })
        .collect();
    assert_eq!(states, vec![("pending", false), ("approved", true), ("denied", false)]);
    for vector in fixture.value.get("matchCodeVectors").unwrap().as_array().unwrap() {
        let code = vector.get("matchCode").and_then(Value::as_str).unwrap();
        assert_eq!(code.len(), 6);
        assert!(code.bytes().all(|b| b.is_ascii_digit()));
    }

    let mutate = |change: &dyn Fn(&mut Value), pattern: &str| {
        let mut copy = section_of(&raw).clone();
        change(&mut copy);
        let error = parse_pairing_requests_fixture(&copy).unwrap_err();
        assert!(error.message().contains(pattern), "{pattern}: {}", error.message());
    };
    fn section_of(raw: &Value) -> &Value {
        raw.get("pairingRequests").unwrap()
    }
    mutate(
        &|copy| {
            let approved = copy.get("status").unwrap().as_array().unwrap()[1].get("envelope").unwrap().clone();
            at_mut(copy, &["status"]).as_array_mut().unwrap()[2].as_object_mut().unwrap().insert("envelope", approved);
        },
        "Only an approved pairing request carries an envelope",
    );
    mutate(
        &|copy| {
            at_mut(copy, &["status"]).as_array_mut().unwrap()[1].as_object_mut().unwrap().remove("envelope");
        },
        "Only an approved pairing request carries an envelope",
    );
    mutate(
        &|copy| {
            at_mut(copy, &["status"]).as_array_mut().unwrap()[1]
                .as_object_mut()
                .unwrap()
                .get_mut("envelope")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert("requestId", "pairreq_BgsQFRofJCkuMzg9QkdMUVZbYGVqb3R5".into());
        },
        "bound to its request",
    );
    mutate(
        &|copy| {
            at_mut(copy, &["create", "request"]).as_object_mut().unwrap().insert("deviceType", "iphone".into());
        },
        "only from mac or linux",
    );
    mutate(
        &|copy| {
            at_mut(copy, &["create", "response"]).as_object_mut().unwrap().insert("credential", "secret".into());
        },
        "unsupported field credential",
    );
    mutate(
        &|copy| {
            at_mut(copy, &["matchCodeVectors"]).as_array_mut().unwrap()[0]
                .as_object_mut()
                .unwrap()
                .insert("matchCode", "48334".into());
        },
        "six digits",
    );
    mutate(
        &|copy| {
            at_mut(copy, &["reveal", "response"]).as_object_mut().unwrap().insert("hostNonce", "short".into());
        },
        "32 bytes of unpadded base64url",
    );

    // Pairing requests arrived in revision 20: a revision-19 fixture still parses without the
    // section and is refused with it.
    let mut revision19 = raw.clone();
    revision19.as_object_mut().unwrap().remove("phoneRunEvents");
    // The messages window's metadata is revision 23, so the older fixture omits it.
    let window = raw.get("messagesWindow").unwrap().as_object().unwrap();
    let mut stripped = Object::new();
    for key in ["chatId", "revision", "messages", "hasOlder"] {
        stripped.insert(key, window.get(key).cloned().unwrap_or(Value::Null));
    }
    revision19.as_object_mut().unwrap().insert("messagesWindow", Value::Object(stripped));
    for key in later_section_keys() {
        revision19.as_object_mut().unwrap().remove(key);
    }
    revision19.as_object_mut().unwrap().insert("contractRevision", 19.into());
    at_mut(&mut revision19, &["hostHealth"]).as_object_mut().unwrap().insert("contractRevision", 19.into());
    let error = parse_fixture_sections(&revision19).unwrap_err();
    assert!(error.message().contains("require contract revision 20"), "{}", error.message());
    revision19.as_object_mut().unwrap().remove("pairingRequests");
    assert!(parse_fixture_sections(&revision19).unwrap().pairing_requests.is_none());
}

/// ts: pairing request OpenAPI schemas accept the shared fixture and keep phones and stray envelopes out
#[test]
fn pairing_request_openapi_schemas_accept_the_shared_fixture_and_keep_phones_and_stray_envelopes_out() {
    let raw = contract();
    let sections = parse_fixture_sections(&raw).unwrap();
    let section = sections.pairing_requests.unwrap().value;
    let spec = serde(&openapi());
    let schema = |name: &str| named_validator(&spec, name);
    let create = schema("PairingRequestCreate");
    let created = schema("PairingRequestCreated");
    let status = schema("PairingRequestStatus");
    let create_request = section.get("create").unwrap().get("request").unwrap().clone();
    let create_response = section.get("create").unwrap().get("response").unwrap().clone();
    let reveal = section.get("reveal").unwrap().clone();
    assert!(validates(&create, &create_request));
    assert!(validates(&created, &create_response));
    assert!(validates(&schema("PairingRequestReveal"), reveal.get("request").unwrap()));
    assert!(validates(&schema("PairingRequestRevealed"), reveal.get("response").unwrap()));
    for entry in section.get("status").unwrap().as_array().unwrap() {
        assert!(validates(&status, entry), "{}", entry.get("state").and_then(Value::as_str).unwrap_or_default());
    }
    assert!(validates(&schema("ErrorEnvelope"), section.get("error").unwrap()));
    let mut phone = create_request.as_object().unwrap().clone();
    phone.insert("deviceType", "iphone".into());
    assert!(!validates(&create, &Value::Object(phone)));
    let mut credential = create_request.as_object().unwrap().clone();
    credential.insert("credential", "x".into());
    assert!(!validates(&create, &Value::Object(credential)));
    let approved = section
        .get("status")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry.get("state").and_then(Value::as_str) == Some("approved"))
        .unwrap()
        .clone();
    let mut without_envelope = approved.as_object().unwrap().clone();
    without_envelope.remove("envelope");
    assert!(!validates(&status, &Value::Object(without_envelope.clone())), "approved always carries its envelope");
    let mut denied = without_envelope;
    denied.insert("state", "denied".into());
    denied.insert("envelope", approved.get("envelope").unwrap().clone());
    assert!(!validates(&status, &Value::Object(denied)), "a denial never carries a credential");
}

// ---------------------------------------------------------------------------------------------
// Phone run events (revision 24).
// ---------------------------------------------------------------------------------------------

use aiden_remote_proto::run_events::{RunEventProjection, parse_run_event_sequence};

/// ts: phone run fixtures carry the phone approval projection and arrive in revision 24
#[test]
fn phone_run_fixtures_carry_the_phone_approval_projection_and_arrive_in_revision_24() {
    let raw = contract();
    let sections = parse_fixture_sections(&raw).unwrap();
    let events = sections.phone_run_events.clone().unwrap();
    let approvals: Vec<&Value> = events
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event.get("type").and_then(Value::as_str) == Some("approval_required"))
        .map(|event| event.get("payload").unwrap())
        .collect();
    assert_eq!(
        approvals.iter().map(|approval| approval.get("canAllow").and_then(Value::as_bool)).collect::<Vec<_>>(),
        vec![Some(true), Some(false)]
    );
    for approval in &approvals {
        assert!(!approval.as_object().unwrap().contains_key("details"));
        assert!(!approval.as_object().unwrap().contains_key("detailsOmitted"));
    }

    // Adding tool details to a phone approval fails closed.
    let mut detailed = events.clone();
    let first = detailed
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|event| event.get("type").and_then(Value::as_str) == Some("approval_required"))
        .unwrap();
    first
        .as_object_mut()
        .unwrap()
        .get_mut("payload")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert("details", json!({"kind": "scheduled-task"}));
    let error = parse_run_event_sequence(&detailed, "Fixture phone run events", RunEventProjection::Phone).unwrap_err();
    assert!(error.message().contains("unsupported field details"), "{}", error.message());
    // A deny-only phone approval offers no scopes.
    let mut scoped = events.clone();
    let deny_only = scoped
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .filter(|event| event.get("type").and_then(Value::as_str) == Some("approval_required"))
        .nth(1)
        .unwrap();
    deny_only
        .as_object_mut()
        .unwrap()
        .get_mut("payload")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert("scopes", json!(["once", "always"]));
    let error = parse_run_event_sequence(&scoped, "Fixture phone run events", RunEventProjection::Phone).unwrap_err();
    assert!(error.message().contains("deny-only phone run approval offers no scopes"), "{}", error.message());

    // Phone runs arrived in revision 24.
    let mut older = raw.clone();
    for key in later_section_keys() {
        older.as_object_mut().unwrap().remove(key);
    }
    older.as_object_mut().unwrap().insert("contractRevision", 23.into());
    at_mut(&mut older, &["hostHealth"]).as_object_mut().unwrap().insert("contractRevision", 23.into());
    let error = parse_fixture_sections(&older).unwrap_err();
    assert!(error.message().contains("require contract revision 24"), "{}", error.message());
}

// ---------------------------------------------------------------------------------------------
// Revision 19: host health, host feed, run stream and run control.
// ---------------------------------------------------------------------------------------------

/// ts: revision 19 fixtures carry host health, host feed, run stream and run control shapes that fail closed
#[test]
fn revision_19_fixtures_carry_host_health_host_feed_run_stream_and_run_control_shapes_that_fail_closed() {
    let raw = contract();
    let sections = parse_fixture_sections(&raw).unwrap();
    assert!(sections.phone_run_events.is_some());
    let fixture = raw.as_object().unwrap();
    assert_eq!(
        fixture.get("hostHealth").unwrap().get("instanceId").and_then(Value::as_str),
        fixture.get("pairingBootstrap").unwrap().get("instanceId").and_then(Value::as_str)
    );
    assert_eq!(
        fixture.get("hostHealth").unwrap().get("contractRevision").and_then(Value::as_f64),
        fixture.get("contractRevision").and_then(Value::as_f64)
    );
    assert_eq!(
        fixture.get("hostFeedEvents").unwrap().as_array().unwrap()[0].get("type").and_then(Value::as_str),
        Some("snapshot")
    );
    let run_events = fixture.get("runEvents").unwrap().as_array().unwrap();
    let ended = run_events.last().unwrap();
    assert_eq!(ended.get("type").and_then(Value::as_str), Some("run.ended"));
    assert_eq!(ended.get("terminal").and_then(Value::as_bool), Some(true));
    // run.ended reuses the last content sequence so a resumed cursor stays valid.
    assert_eq!(ended.get("sequence"), run_events[run_events.len() - 2].get("sequence"));
    let control = fixture.get("runControlError").unwrap();
    assert_eq!(control.get("error").unwrap().get("code").and_then(Value::as_str), Some("approval_resolved"));
    assert_eq!(
        control.get("error").unwrap().get("details").unwrap().get("decision").and_then(Value::as_str),
        Some("deny")
    );
    // Phones keep their mobile-only grants: the shared fixture never offers host grants.
    let capabilities =
        aiden_remote_proto::contract::parse_capability_list(fixture.get("capabilities").cloned().as_ref(), "fixture")
            .unwrap();
    for capability in aiden_remote_proto::tokens::HOST_CAPABILITIES {
        assert!(!capabilities.contains(capability), "{}", capability.as_str());
    }

    let mutate = |change: &dyn Fn(&mut Value), pattern: &str| {
        let mut copy = raw.clone();
        change(&mut copy);
        let error = parse_fixture_sections(&copy).unwrap_err();
        assert!(error.message().contains(pattern), "{pattern}: {}", error.message());
    };
    mutate(
        &|copy| {
            at_mut(copy, &["hostFeedEvents"]).as_array_mut().unwrap()[0]
                .as_object_mut()
                .unwrap()
                .get_mut("payload")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .get_mut("workspaces")
                .unwrap()
                .as_array_mut()
                .unwrap()[0]
                .as_object_mut()
                .unwrap()
                .insert(
                    "repository",
                    json!({"canonicalKey": "https://user:token@github.com/example/aiden-fixture", "relativePath": ""}),
                );
        },
        "credential-free",
    );
    mutate(
        &|copy| {
            at_mut(copy, &["hostFeedEvents"]).as_array_mut().unwrap()[0]
                .as_object_mut()
                .unwrap()
                .get_mut("payload")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .get_mut("workspaces")
                .unwrap()
                .as_array_mut()
                .unwrap()[0]
                .as_object_mut()
                .unwrap()
                .insert(
                    "repository",
                    json!({"canonicalKey": "github.com/example/aiden-fixture", "relativePath": "../escape"}),
                );
        },
        "inside the repository",
    );
    mutate(
        &|copy| {
            at_mut(copy, &["hostHealth"]).as_object_mut().unwrap().insert("instanceId", "instance_other".into());
        },
        "another instance",
    );
    mutate(
        &|copy| {
            at_mut(copy, &["hostHealth"]).as_object_mut().unwrap().insert("secret", "x".into());
        },
        "unsupported field",
    );
    mutate(
        &|copy| {
            at_mut(copy, &["hostFeedEvents"]).as_array_mut().unwrap().remove(1);
        },
        "one sequence at a time",
    );
    mutate(
        &|copy| {
            let events = at_mut(copy, &["runEvents"]).as_array_mut().unwrap();
            let last = events.last().unwrap().clone();
            events.push(last);
        },
        "after run.ended",
    );
    mutate(
        &|copy| {
            at_mut(copy, &["runControlError", "error", "details"])
                .as_object_mut()
                .unwrap()
                .insert("decision", "maybe".into());
        },
        "decision is invalid",
    );

    // Revision 23: the messages window carries the chat's metadata, held to the chat projection's rules.
    let window = fixture.get("messagesWindow").unwrap();
    assert_eq!(window.get("title").and_then(Value::as_str), Some("Fixture review chat"));
    assert_eq!(window.get("modelId").and_then(Value::as_str), Some("model_fixture"));
    for key in ["title", "modelId"] {
        let mut without = raw.clone();
        at_mut(&mut without, &["messagesWindow"]).as_object_mut().unwrap().remove(key);
        assert!(parse_fixture_sections(&without).is_err(), "{key}");
    }
    let mut bad_time = raw.clone();
    at_mut(&mut bad_time, &["messagesWindow"])
        .as_object_mut()
        .unwrap()
        .insert("updatedAt", "2026-08-18T18:00:00.000Z".into());
    assert!(parse_fixture_sections(&bad_time).is_err());
    // A revision-22 window predates the metadata, so it may not carry it.
    let mut older = raw.clone();
    for key in later_section_keys() {
        older.as_object_mut().unwrap().remove(key);
    }
    older.as_object_mut().unwrap().remove("phoneRunEvents");
    older.as_object_mut().unwrap().insert("contractRevision", 22.into());
    at_mut(&mut older, &["hostHealth"]).as_object_mut().unwrap().insert("contractRevision", 22.into());
    let error = parse_fixture_sections(&older).unwrap_err();
    assert!(error.message().contains("unsupported field"), "{}", error.message());
}
