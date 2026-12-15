//! port-of: main/handlers/bot-params.test.ts

use aiden_bot_handlers::bot_params::{
    BotApprovalDecisionInput, BotApprovalDecisionKind, BotApprovalScope, BotChatCreateInput, BotHandoffAnswerInput,
    BotHandoffOpenInput, BotModelThinkingLevelsInput, BotSendImageAttachment, BotSendInput, BotSendWhenBusy,
    BotSessionActionInput, BotSessionActionKind, BotWithdrawInput, parse_bot_access_update_input,
    parse_bot_approval_decision, parse_bot_chat_create, parse_bot_create, parse_bot_create_with_access,
    parse_bot_handoff_answer, parse_bot_handoff_open, parse_bot_model_thinking_levels_input, parse_bot_send,
    parse_bot_session_action, parse_bot_update, parse_bot_withdraw,
};
use aiden_bots::capability::shared::{BotAccessUpdate, BotCustomSelection};
use aiden_bots::types::{
    BotAvatarAppearance, BotAvatarColor, BotAvatarShape, BotChatActivity, BotChatActivityLevel, BotChatActivityWording,
    BotCreateInput, BotRoutineThinkingLevel, BotUpdateInput,
};
use aiden_json::json;
use aiden_shared::bots::handoffs::BotHandoffOutcome;
use pretty_assertions::assert_eq;

/// ts: bot mutation and conversation envelopes are exact and bounded
#[test]
fn bot_mutation_and_conversation_envelopes_are_exact_and_bounded() {
    let fields = json!({
        "name": "Reviewer",
        "description": "Checks work",
        "instructions": "Be precise.",
        "avatar": { "version": 1, "shape": "hex", "color": "sun" }
    });
    let expected_create = BotCreateInput {
        name: "Reviewer".to_owned(),
        description: Some("Checks work".to_owned()),
        instructions: "Be precise.".to_owned(),
        avatar: BotAvatarAppearance { version: 1, shape: BotAvatarShape::Hex, color: BotAvatarColor::Sun },
    };
    assert_eq!(parse_bot_create(&fields).unwrap(), expected_create);

    let full_access = json!({
        "accessMode": "full",
        "catalogRevision": "bot_catalog_deadbeef",
        "confirmedForeground": true,
        "providerId": "bc_provider_9zzLPOGDo0Cdjuvu6xdhjutPM",
        "modelId": "bc_model_I_zCzuPPxmjgUmte8tPqPAs1"
    });
    let created_with_access = parse_bot_create_with_access(&json!({ "bot": fields, "access": full_access })).unwrap();
    assert_eq!(created_with_access.bot, expected_create);
    assert_eq!(
        created_with_access.access,
        BotAccessUpdate::Full {
            catalog_revision: "bot_catalog_deadbeef".to_owned(),
            provider_id: Some("bc_provider_9zzLPOGDo0Cdjuvu6xdhjutPM".to_owned()),
            model_id: Some("bc_model_I_zCzuPPxmjgUmte8tPqPAs1".to_owned()),
            web_search_enabled: None,
            vision_model: None,
        }
    );

    let updated = parse_bot_update(&json!({
        "id": "bot-1",
        "expectedRevision": "botrev:one",
        "name": "Reviewer",
        "description": "Checks work",
        "instructions": "Be precise.",
        "avatar": { "version": 1, "shape": "hex", "color": "sun" }
    }))
    .unwrap();
    assert_eq!(
        updated,
        BotUpdateInput {
            id: "bot-1".to_owned(),
            expected_revision: "botrev:one".to_owned(),
            name: "Reviewer".to_owned(),
            description: Some("Checks work".to_owned()),
            instructions: "Be precise.".to_owned(),
            avatar: BotAvatarAppearance { version: 1, shape: BotAvatarShape::Hex, color: BotAvatarColor::Sun },
            chat_activity: None,
            interruptions: None,
            self_wake_ups: None,
            accepts_bot_messages: None,
            messages_other_bots: None,
            thinking_level: None,
        }
    );

    assert_eq!(
        parse_bot_chat_create(&json!({ "botId": "bot-1", "workspaceId": "workspace-1" })).unwrap(),
        BotChatCreateInput { bot_id: "bot-1".to_owned(), provider_id: None, model: None }
    );
    assert_eq!(
        parse_bot_chat_create(&json!({ "botId": "bot-1" })).unwrap(),
        BotChatCreateInput { bot_id: "bot-1".to_owned(), provider_id: None, model: None }
    );

    let err = parse_bot_create(&json!({
        "name": "Reviewer",
        "description": "Checks work",
        "instructions": "Be precise.",
        "avatar": { "version": 1, "shape": "hex", "color": "sun" },
        "systemPrompt": "forged"
    }))
    .unwrap_err();
    assert!(err.contains("Invalid bot creation fields"), "unexpected: {err}");

    let err =
        parse_bot_create_with_access(&json!({ "bot": fields, "access": full_access, "extra": true })).unwrap_err();
    assert!(err.contains("Invalid bot creation fields"), "unexpected: {err}");

    // Lone UTF-16 surrogate is rejected at JSON parse time in Rust; over-limit name also fails with bot name.
    assert!(serde_json::from_str::<aiden_json::Value>(r#"{"name":"bad-\ud800-name"}"#).is_err());
    let err = parse_bot_create(&json!({
        "name": "x".repeat(200),
        "description": "Checks work",
        "instructions": "Be precise.",
        "avatar": { "version": 1, "shape": "hex", "color": "sun" }
    }))
    .unwrap_err();
    assert!(err.contains("bot name"), "unexpected: {err}");

    let err = parse_bot_update(&json!({
        "id": "../bot",
        "expectedRevision": "botrev:one",
        "name": "Reviewer",
        "description": "Checks work",
        "instructions": "Be precise.",
        "avatar": { "version": 1, "shape": "hex", "color": "sun" }
    }))
    .unwrap_err();
    assert!(err.contains("bot id"), "unexpected: {err}");

    let err = parse_bot_chat_create(&json!({
        "botId": "bot-1",
        "workspaceId": "workspace-1",
        "instructions": "forged"
    }))
    .unwrap_err();
    assert!(err.contains("Invalid bot chat creation fields"), "unexpected: {err}");
}

/// ts: bot access update envelope is exact, bounded, and shares the wire parser
#[test]
fn bot_access_update_envelope_is_exact_bounded_and_shares_wire_parser() {
    let full = json!({
        "botId": "bot:61c59133",
        "expectedRevision": "revision:policy:16",
        "access": {
            "accessMode": "full",
            "catalogRevision": "bot_catalog_deadbeef",
            "confirmedForeground": true,
            "providerId": "bc_provider_9zzLPOGDo0Cdjuvu6xdhjutPM",
            "modelId": "bc_model_I_zCzuPPxmjgUmte8tPqPAs1"
        }
    });
    let parsed_full = parse_bot_access_update_input(&full).unwrap();
    assert_eq!(parsed_full.bot_id, "bot:61c59133");
    assert_eq!(parsed_full.expected_revision, "revision:policy:16");
    assert_eq!(
        parsed_full.access,
        BotAccessUpdate::Full {
            catalog_revision: "bot_catalog_deadbeef".to_owned(),
            provider_id: Some("bc_provider_9zzLPOGDo0Cdjuvu6xdhjutPM".to_owned()),
            model_id: Some("bc_model_I_zCzuPPxmjgUmte8tPqPAs1".to_owned()),
            web_search_enabled: None,
            vision_model: None,
        }
    );

    assert!(
        parse_bot_access_update_input(&json!({
            "botId": "bot:61c59133",
            "expectedRevision": "revision:policy:16",
            "access": full.get("access").unwrap(),
            "extra": true
        }))
        .unwrap_err()
        .contains("Invalid bot access update fields")
    );

    assert!(
        parse_bot_access_update_input(&json!({
            "botId": "",
            "expectedRevision": "revision:policy:16",
            "access": full.get("access").unwrap()
        }))
        .unwrap_err()
        .contains("Invalid bot id")
    );

    assert!(
        parse_bot_access_update_input(&json!({
            "botId": "bot:61c59133",
            "expectedRevision": "has spaces",
            "access": full.get("access").unwrap()
        }))
        .unwrap_err()
        .contains("Invalid bot revision")
    );

    assert!(
        parse_bot_access_update_input(&json!({
            "botId": "bot:61c59133",
            "expectedRevision": "revision:policy:16",
            "access": {
                "accessMode": "full",
                "catalogRevision": "bot_catalog_deadbeef",
                "confirmedForeground": false,
                "providerId": "bc_provider_9zzLPOGDo0Cdjuvu6xdhjutPM",
                "modelId": "bc_model_I_zCzuPPxmjgUmte8tPqPAs1"
            }
        }))
        .unwrap_err()
        .contains("Full Access requires foreground confirmation")
    );

    let custom = json!({
        "botId": "bot:61c59133",
        "expectedRevision": "revision:policy:16",
        "access": {
            "accessMode": "custom",
            "catalogRevision": "bot_catalog_deadbeef",
            "custom": {
                "providerId": "bc_provider_9zzLPOGDo0Cdjuvu6xdhjutPM",
                "modelId": "bc_model_I_zCzuPPxmjgUmte8tPqPAs1",
                "fileScopeIds": ["scope:home"],
                "shellEnabled": false,
                "connectionIds": [],
                "skillIds": [],
                "otherCapabilityIds": []
            }
        }
    });
    let parsed_custom = parse_bot_access_update_input(&custom).unwrap();
    assert_eq!(
        parsed_custom.access,
        BotAccessUpdate::Custom {
            catalog_revision: "bot_catalog_deadbeef".to_owned(),
            custom: BotCustomSelection {
                provider_id: "bc_provider_9zzLPOGDo0Cdjuvu6xdhjutPM".to_owned(),
                model_id: "bc_model_I_zCzuPPxmjgUmte8tPqPAs1".to_owned(),
                file_scope_ids: vec!["scope:home".to_owned()],
                shell_enabled: false,
                connection_ids: vec![],
                skill_ids: vec![],
                other_capability_ids: vec![],
            },
            vision_model: None,
        }
    );

    let err = parse_bot_access_update_input(&json!({
        "botId": "bot:61c59133",
        "expectedRevision": "revision:policy:16",
        "access": {
            "accessMode": "custom",
            "catalogRevision": "bot_catalog_deadbeef"
        }
    }))
    .unwrap_err();
    assert!(
        err.contains("Invalid Bot access update") || err.contains("Invalid Bot Custom access selection"),
        "unexpected: {err}"
    );
}

/// ts: Resume and Dismiss take an exact Bot id and a bounded request id
#[test]
fn resume_and_dismiss_take_exact_bot_id_and_bounded_request_id() {
    assert_eq!(
        parse_bot_session_action(&json!({ "botId": "bot:1", "requestId": "desk-7f3a" }), BotSessionActionKind::Resume)
            .unwrap(),
        BotSessionActionInput {
            bot_id: "bot:1".to_owned(),
            request_id: "desk-7f3a".to_owned(),
            acknowledge_unknown_cost: None,
            expected_submission_id: None,
            expected_cost_receipt_id: None,
        }
    );
    assert!(
        parse_bot_session_action(&json!({ "botId": "bot:1" }), BotSessionActionKind::Resume)
            .unwrap_err()
            .contains("request id")
    );
    assert!(
        parse_bot_session_action(&json!({ "botId": "bot:1", "requestId": "" }), BotSessionActionKind::Dismiss)
            .unwrap_err()
            .contains("request id")
    );
    assert!(
        parse_bot_session_action(&json!({ "botId": "bot:1", "requestId": "a b" }), BotSessionActionKind::Dismiss)
            .unwrap_err()
            .contains("request id")
    );
    assert!(
        parse_bot_session_action(
            &json!({ "botId": "bot:1", "requestId": "x".repeat(201) }),
            BotSessionActionKind::Resume
        )
        .unwrap_err()
        .contains("request id")
    );
    assert!(
        parse_bot_session_action(&json!({ "botId": "../x", "requestId": "r" }), BotSessionActionKind::Resume)
            .unwrap_err()
            .contains("bot id")
    );
    assert!(
        parse_bot_session_action(
            &json!({ "botId": "bot:1", "requestId": "r", "extra": true }),
            BotSessionActionKind::Resume
        )
        .unwrap_err()
        .contains("fields")
    );

    let receipt = format!("cost_{}", "a".repeat(64));
    assert_eq!(
        parse_bot_session_action(
            &json!({
                "botId": "bot:1",
                "requestId": "consent",
                "acknowledgeUnknownCost": true,
                "expectedSubmissionId": "9007199254740993",
                "expectedCostReceiptId": receipt
            }),
            BotSessionActionKind::Resume
        )
        .unwrap(),
        BotSessionActionInput {
            bot_id: "bot:1".to_owned(),
            request_id: "consent".to_owned(),
            acknowledge_unknown_cost: Some(true),
            expected_submission_id: Some("9007199254740993".to_owned()),
            expected_cost_receipt_id: Some(receipt),
        }
    );
    assert!(
        parse_bot_session_action(
            &json!({ "botId": "bot:1", "requestId": "r", "acknowledgeUnknownCost": false }),
            BotSessionActionKind::Resume
        )
        .is_err()
    );
    assert!(parse_bot_session_action(
        &json!({ "botId": "bot:1", "requestId": "r", "acknowledgeUnknownCost": true, "expectedSubmissionId": "10" }),
        BotSessionActionKind::Resume
    )
    .is_err());
    assert!(
        parse_bot_session_action(
            &json!({
                "botId": "bot:1",
                "requestId": "r",
                "acknowledgeUnknownCost": true,
                "expectedSubmissionId": "10",
                "expectedCostReceiptId": "another receipt"
            }),
            BotSessionActionKind::Resume
        )
        .is_err()
    );
    assert!(
        parse_bot_session_action(
            &json!({ "botId": "bot:1", "requestId": "r", "acknowledgeUnknownCost": true }),
            BotSessionActionKind::Dismiss
        )
        .is_err()
    );
    assert!(parse_bot_session_action(&json!(null), BotSessionActionKind::Dismiss).unwrap_err().contains("fields"));
}

/// ts: a desktop Bot message carries text or images and its send UUID as request id
#[test]
fn desktop_bot_message_carries_text_or_images_and_send_uuid() {
    for request_id in ["routine:daily:42", "routine:task:42:retry-1", "tg:42", "remote:phone:key", "intro:bot"] {
        assert!(
            parse_bot_send(&json!({ "botId": "bot:1", "text": "send it", "requestId": request_id }))
                .unwrap_err()
                .contains("request id")
        );
    }
    assert_eq!(
        parse_bot_send(&json!({ "botId": "bot:1", "text": "hi", "requestId": "8f1c" })).unwrap(),
        BotSendInput {
            bot_id: "bot:1".to_owned(),
            text: "hi".to_owned(),
            request_id: "8f1c".to_owned(),
            when_busy: None,
            attachments: None,
        }
    );
    assert_eq!(
        parse_bot_send(&json!({
            "botId": "bot:1",
            "text": "",
            "requestId": "r",
            "whenBusy": "steer",
            "attachments": [{ "type": "image", "mimeType": "image/png", "data": "iVBOR" }]
        }))
        .unwrap(),
        BotSendInput {
            bot_id: "bot:1".to_owned(),
            text: String::new(),
            request_id: "r".to_owned(),
            when_busy: Some(BotSendWhenBusy::Steer),
            attachments: Some(vec![BotSendImageAttachment {
                kind: "image".to_owned(),
                mime_type: "image/png".to_owned(),
                data: "iVBOR".to_owned(),
            }]),
        }
    );
    assert!(
        parse_bot_send(&json!({ "botId": "bot:1", "text": "  ", "requestId": "r" }))
            .unwrap_err()
            .contains("text or an image")
    );
    assert!(parse_bot_send(&json!({ "botId": "bot:1", "text": "hi" })).unwrap_err().contains("request id"));
    assert!(
        parse_bot_send(&json!({ "botId": "bot:1", "text": "hi", "requestId": "r", "whenBusy": "now" }))
            .unwrap_err()
            .contains("busy")
    );
    assert!(
        parse_bot_send(&json!({
            "botId": "bot:1",
            "text": "hi",
            "requestId": "r",
            "attachments": [{ "type": "image", "mimeType": "application/pdf", "data": "x" }]
        }))
        .unwrap_err()
        .contains("attachments")
    );
    assert!(
        parse_bot_send(&json!({ "botId": "bot:1", "text": "hi", "requestId": "r", "providerId": "x" }))
            .unwrap_err()
            .contains("fields")
    );
}

/// ts: a Bot approval answer names its waitId and allow or deny, nothing else
#[test]
fn bot_approval_answer_names_wait_id_and_decision_only() {
    let wait_id = "3f1c2b9a-7d4e-4a1b-9c2d-5e6f7a8b9c0d";
    assert_eq!(
        parse_bot_approval_decision(&json!({ "waitId": wait_id, "decision": "allow" })).unwrap(),
        BotApprovalDecisionInput { wait_id: wait_id.to_owned(), decision: BotApprovalDecisionKind::Allow, scope: None }
    );
    assert_eq!(
        parse_bot_approval_decision(&json!({ "waitId": wait_id, "decision": "deny" })).unwrap(),
        BotApprovalDecisionInput { wait_id: wait_id.to_owned(), decision: BotApprovalDecisionKind::Deny, scope: None }
    );
    assert!(
        parse_bot_approval_decision(&json!({ "waitId": wait_id, "decision": "always" }))
            .unwrap_err()
            .contains("decision")
    );
    assert!(
        parse_bot_approval_decision(&json!({ "waitId": "a/b", "decision": "allow" }))
            .unwrap_err()
            .contains("approval id")
    );
    assert!(
        parse_bot_approval_decision(&json!({ "waitId": "x".repeat(65), "decision": "allow" }))
            .unwrap_err()
            .contains("approval id")
    );
    assert_eq!(
        parse_bot_approval_decision(&json!({ "waitId": wait_id, "decision": "allow", "scope": "always" })).unwrap(),
        BotApprovalDecisionInput {
            wait_id: wait_id.to_owned(),
            decision: BotApprovalDecisionKind::Allow,
            scope: Some(BotApprovalScope::Always),
        }
    );
    for invalid in [
        json!({ "waitId": wait_id, "decision": "deny", "scope": "always" }),
        json!({ "waitId": wait_id, "decision": "allow", "scope": "chat" }),
        json!({ "waitId": wait_id, "decision": "allow", "scope": null }),
        json!({ "waitId": wait_id, "decision": "allow", "extra": true }),
    ] {
        assert!(parse_bot_approval_decision(&invalid).unwrap_err().contains("Invalid bot approval fields"));
    }
    assert!(parse_bot_approval_decision(&json!(null)).unwrap_err().contains("fields"));
}

/// ts: a hand-off answer names its Bot, its waitId and Done or Skip, with a bounded note, and says which part is wrong
#[test]
fn handoff_answer_names_bot_wait_id_outcome_and_bounded_note() {
    let wait_id = "3f1c2b9a-7d4e-4a1b-9c2d-5e6f7a8b9c0d";
    assert_eq!(
        parse_bot_handoff_answer(&json!({ "botId": "bot:ada", "waitId": wait_id, "outcome": "skipped" })).unwrap(),
        BotHandoffAnswerInput {
            bot_id: "bot:ada".to_owned(),
            wait_id: wait_id.to_owned(),
            outcome: BotHandoffOutcome::Skipped,
            note: None,
        }
    );
    assert_eq!(
        parse_bot_handoff_answer(&json!({
            "botId": "bot:ada",
            "waitId": wait_id,
            "outcome": "done",
            "note": "x".repeat(4_000)
        }))
        .unwrap()
        .note
        .as_deref()
        .map(str::len),
        Some(4_000)
    );
    assert!(
        parse_bot_handoff_answer(&json!({ "botId": "bot:ada", "waitId": "a/b", "outcome": "done" }))
            .unwrap_err()
            .contains("hand-off id")
    );
    assert!(
        parse_bot_handoff_answer(&json!({ "botId": "bot:ada", "waitId": wait_id, "outcome": "allow" }))
            .unwrap_err()
            .contains("hand-off answer.")
    );
    assert!(
        parse_bot_handoff_answer(&json!({
            "botId": "bot:ada",
            "waitId": wait_id,
            "outcome": "done",
            "note": "x".repeat(4_001)
        }))
        .unwrap_err()
        .contains("hand-off note")
    );
    assert!(
        parse_bot_handoff_answer(&json!({
            "botId": "bot:ada",
            "waitId": wait_id,
            "outcome": "done",
            "url": "https://x"
        }))
        .unwrap_err()
        .contains("fields")
    );
    assert!(
        parse_bot_handoff_answer(&json!({ "botId": "", "waitId": wait_id, "outcome": "done" }))
            .unwrap_err()
            .contains("bot id")
    );
    assert_eq!(
        parse_bot_handoff_open(&json!({ "botId": "bot:ada", "waitId": wait_id })).unwrap(),
        BotHandoffOpenInput { bot_id: "bot:ada".to_owned(), wait_id: wait_id.to_owned() }
    );
    assert!(
        parse_bot_handoff_open(&json!({ "botId": "bot:ada", "waitId": "x".repeat(65) }))
            .unwrap_err()
            .contains("hand-off id")
    );
}

/// ts: a Bot update may carry an exact chat activity choice, and nothing else new
#[test]
fn bot_update_may_carry_exact_chat_activity_choice() {
    let base = json!({
        "id": "bot-1",
        "expectedRevision": "botrev:one",
        "name": "Planner",
        "instructions": "Plan.",
        "avatar": { "version": 1, "shape": "hex", "color": "sun" }
    });
    let with_activity = parse_bot_update(&json!({
        "id": "bot-1",
        "expectedRevision": "botrev:one",
        "name": "Planner",
        "instructions": "Plan.",
        "avatar": { "version": 1, "shape": "hex", "color": "sun" },
        "chatActivity": { "level": "detailed", "wording": "thinking" }
    }))
    .unwrap();
    assert_eq!(
        with_activity.chat_activity,
        Some(BotChatActivity { level: BotChatActivityLevel::Detailed, wording: BotChatActivityWording::Thinking })
    );
    assert_eq!(with_activity.description, None);
    assert_eq!(parse_bot_update(&base).unwrap().chat_activity, None);

    for bad_activity in [
        json!({ "level": "loud", "wording": "follows" }),
        json!({ "level": "quiet", "wording": "follows", "extra": 1 }),
        json!("quiet"),
    ] {
        let mut obj = base.clone();
        obj.as_object_mut().unwrap().insert("chatActivity".to_owned(), bad_activity);
        assert!(parse_bot_update(&obj).unwrap_err().contains("chat activity"));
    }
}

/// ts: Remove names an exact Bot and one numeric submission id
#[test]
fn remove_names_exact_bot_and_numeric_submission_id() {
    assert_eq!(
        parse_bot_withdraw(&json!({ "botId": "bot-1", "submissionId": "42" })).unwrap(),
        BotWithdrawInput { bot_id: "bot-1".to_owned(), submission_id: "42".to_owned() }
    );
    assert!(
        parse_bot_withdraw(&json!({ "botId": "bot-1", "submissionId": "42; drop" }))
            .unwrap_err()
            .contains("submission")
    );
    assert!(
        parse_bot_withdraw(&json!({ "botId": "bot-1", "submissionId": "9007199254740993" }))
            .unwrap_err()
            .contains("submission")
    );
    assert_eq!(
        parse_bot_withdraw(&json!({ "botId": "bot-1", "submissionId": "999999999999999" })).unwrap().submission_id,
        "999999999999999"
    );
    assert!(
        parse_bot_withdraw(&json!({ "botId": "bot-1", "submissionId": "42", "extra": true }))
            .unwrap_err()
            .contains("withdraw fields")
    );
    assert!(parse_bot_withdraw(&json!({ "botId": "../x", "submissionId": "1" })).unwrap_err().contains("bot id"));
}

/// ts: the own-wake-ups switch crosses IPC only as a boolean
#[test]
fn own_wake_ups_switch_crosses_ipc_only_as_boolean() {
    let base = json!({
        "id": "bot-1",
        "expectedRevision": "botrev:one",
        "name": "Planner",
        "instructions": "Plan.",
        "avatar": { "version": 1, "shape": "hex", "color": "sun" }
    });
    let mut off = base.clone();
    off.as_object_mut().unwrap().insert("selfWakeUps".to_owned(), json!(false));
    assert_eq!(parse_bot_update(&off).unwrap().self_wake_ups, Some(false));

    let mut on = base.clone();
    on.as_object_mut().unwrap().insert("selfWakeUps".to_owned(), json!(true));
    assert_eq!(parse_bot_update(&on).unwrap().self_wake_ups, Some(true));

    assert_eq!(parse_bot_update(&base).unwrap().self_wake_ups, None);

    for bad in [json!("off"), json!(0), json!(null)] {
        let mut obj = base.clone();
        obj.as_object_mut().unwrap().insert("selfWakeUps".to_owned(), bad);
        let err = parse_bot_update(&obj).unwrap_err();
        assert!(err.contains("wake-up") || err.contains("Invalid"), "unexpected: {err}");
    }
}

/// ts: the Bot thinking level crosses IPC only as a known level
#[test]
fn bot_thinking_level_crosses_ipc_only_as_known_level() {
    let base = json!({
        "id": "bot-1",
        "expectedRevision": "botrev:one",
        "name": "Planner",
        "instructions": "Plan.",
        "avatar": { "version": 1, "shape": "hex", "color": "sun" }
    });
    let mut high = base.clone();
    high.as_object_mut().unwrap().insert("thinkingLevel".to_owned(), json!("high"));
    assert_eq!(parse_bot_update(&high).unwrap().thinking_level, Some(BotRoutineThinkingLevel::High));

    let mut off = base.clone();
    off.as_object_mut().unwrap().insert("thinkingLevel".to_owned(), json!("off"));
    assert_eq!(parse_bot_update(&off).unwrap().thinking_level, Some(BotRoutineThinkingLevel::Off));

    assert_eq!(parse_bot_update(&base).unwrap().thinking_level, None);

    for bad in [json!("ultra"), json!(""), json!(3), json!(null), json!(["high"])] {
        let mut obj = base.clone();
        obj.as_object_mut().unwrap().insert("thinkingLevel".to_owned(), bad);
        assert!(parse_bot_update(&obj).unwrap_err().contains("thinking level"));
    }
}

/// ts: a model thinking-level lookup takes exactly one picker model
#[test]
fn model_thinking_level_lookup_takes_exact_picker_model() {
    assert_eq!(
        parse_bot_model_thinking_levels_input(&json!({ "botId": "bot-1", "providerId": "prov", "modelId": "model" }))
            .unwrap(),
        BotModelThinkingLevelsInput {
            bot_id: Some("bot-1".to_owned()),
            provider_id: "prov".to_owned(),
            model_id: "model".to_owned(),
        }
    );
    assert_eq!(
        parse_bot_model_thinking_levels_input(&json!({ "providerId": "prov", "modelId": "model" })).unwrap(),
        BotModelThinkingLevelsInput { bot_id: None, provider_id: "prov".to_owned(), model_id: "model".to_owned() }
    );
    for invalid in [
        json!(null),
        json!("model"),
        json!({ "providerId": "prov" }),
        json!({ "providerId": "", "modelId": "m" }),
        json!({ "providerId": "p", "modelId": "m".repeat(257) }),
        json!({ "providerId": "p", "modelId": "m", "sourceId": "x" }),
    ] {
        assert!(parse_bot_model_thinking_levels_input(&invalid).unwrap_err().contains("Invalid"));
    }
}

/// ts: messaging switch IPC rejects non-booleans
#[test]
fn messaging_switch_ipc_rejects_non_booleans() {
    let base = json!({
        "id": "bot-1",
        "expectedRevision": "botrev:one",
        "name": "Ada",
        "instructions": "help",
        "avatar": { "version": 1, "shape": "hex", "color": "sun" }
    });
    let mut bad = base.clone();
    bad.as_object_mut().unwrap().insert("messagesOtherBots".to_owned(), json!("yes"));
    assert!(parse_bot_update(&bad).unwrap_err().contains("messaging"));

    let mut ok = base;
    ok.as_object_mut().unwrap().insert("acceptsBotMessages".to_owned(), json!(false));
    assert_eq!(parse_bot_update(&ok).unwrap().accepts_bot_messages, Some(false));
}

/// rust-only: limits count UTF-16 units as `string.length` does, so non-Latin text is not cut short.
#[test]
fn text_limits_count_utf16_units_not_bytes() {
    let send = |text: String| parse_bot_send(&json!({ "botId": "bot-1", "text": text, "requestId": "r1" }));
    assert!(send("\u{6f22}".repeat(100_000)).is_ok());
    assert!(send("\u{6f22}".repeat(100_001)).is_err());
    assert!(send("\u{1f600}".repeat(50_001)).is_err());
}
