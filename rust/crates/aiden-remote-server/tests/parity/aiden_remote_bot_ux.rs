//! port-of: main/services/aiden-remote-bot-ux.test.ts
//!
//! Contract revision 61: approval cards, Bot UX transcript entries, Bot templates,
//! and approval settings service fail-closed behavior.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aiden_approvals::approval_rules::{ApprovalRuleAddInput, ApprovalRuleChangeInput, ApprovalRuleRowRef};
use aiden_approvals::card_model::{ApprovalCardInput, build_approval_card};
use aiden_json::{Object, Value, json};
use aiden_remote_host::approval_card::{parse_phone_run_approval, parse_phone_stream_approval};
use aiden_remote_host::error::{HostError, HostResult};
use aiden_remote_host::host_runs::{HostRunEvent, RunProjection, card_value, host_run_wire_event};
use aiden_remote_host::streams::{ApprovalProjection, PendingApproval};
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::approval_card::parse_approval_card;
use aiden_remote_proto::bot::session::parse_bot_session_entry;
use aiden_remote_proto::bot::ux::{
    BOT_SKILL_PREVIEW_MAX, parse_approval_mode_request, parse_approval_mode_view, parse_bot_template_create_request,
    parse_bot_template_list, parse_bot_ux_entry,
};
use aiden_remote_proto::bot::{
    BOT_STARTER_INSTRUCTIONS, BOT_TEMPLATE_STALE_MESSAGE, BOT_UX_CONTRACT_REVISION, parse_bot_create_request,
};
use aiden_remote_proto::dto::ApprovalScope;
use aiden_remote_proto::{Capability, ErrorCode};
use aiden_remote_server::approval_settings::{
    AidenRemoteApprovalSettingsService, ApprovalSettingsPorts, parse_approval_rule_picker, parse_approval_rules_view,
};
use aiden_remote_server::bots::ux::{bot_approval_card_for_audience, bot_template_fields, project_bot_ux_entry};

const AT: &str = "2026-11-13T09:00:00.000Z";

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn read_fixture() -> Value {
    let text = std::fs::read_to_string(repo_root().join("protocol/aiden-remote/v1/fixtures/bot-ux-revision-61.json"))
        .expect("read bot-ux-revision-61.json");
    aiden_json::parse(&text).expect("parse bot-ux-revision-61.json")
}

fn hook_val(command: &str) -> Value {
    json!({
        "event": "PreToolUse",
        "matcher": "run_command",
        "command": command,
        "timeoutSeconds": 30,
        "async": false,
        "failClosed": true,
        "envAllow": [],
    })
}

fn rules_view() -> Value {
    json!({
        "rows": [
            { "ref": { "source": "rule", "id": "rule_fixture_01" }, "group": "allow", "title": "github.com", "kind": "Site", "scope": { "kind": "mac" }, "decisions": ["allow", "ask", "block"], "createdAt": AT },
            { "ref": { "source": "rule", "id": "rule_fixture_02" }, "group": "block", "title": "Send email", "kind": "Tool", "scope": { "kind": "workspace", "label": "Docs" }, "decisions": ["allow", "ask", "block"] },
            { "ref": { "source": "rule", "id": "rule_fixture_03" }, "group": "ask", "title": "When a Bot wants to post in public channels", "kind": "When a Bot wants to", "scope": { "kind": "mac" }, "decisions": ["ask", "block"], "handOff": { "on": true } },
            { "ref": { "source": "bot-allow", "botId": "bot_fixture_01", "entryId": "entry_fixture_01" }, "group": "allow", "title": "Google Calendar · Create event", "kind": "Connector", "scope": { "kind": "bot", "label": "Chief" }, "legacy": true, "decisions": [] },
            { "ref": { "source": "workspace-mac", "workspaceId": "workspace_fixture_01", "grant": "shell" }, "group": "mac", "title": "Run commands", "kind": "Mac", "scope": { "kind": "workspace", "label": "Site" }, "decisions": [] },
        ],
    })
}

fn build_fixture_value() -> Value {
    let raw_entries = [
        json!({
            "id": "e1",
            "type": "settings_change",
            "change": {
                "changeId": "change_fixture_held",
                "mode": "held",
                "fields": ["instructions"],
                "lines": ["Instructions: 2 lines changed"],
                "instructions": "Plan my meals.\nKeep it vegetarian.\nShop on Saturdays.",
                "previousInstructions": "Plan my meals.\nKeep it vegetarian.",
                "heldReason": "outside_content",
            },
            "status": "pending",
        }),
        json!({
            "id": "e2",
            "type": "settings_change",
            "change": {
                "changeId": "change_fixture_applied",
                "mode": "applied",
                "fields": ["name"],
                "lines": ["Name: Chief → Planner"],
            },
            "status": "pending",
        }),
        json!({
            "id": "e3",
            "type": "skill_proposal",
            "proposal": {
                "proposalId": "8d0c5c8e-2f0b-4c4e-9a59-3b6f1f0e9a61",
                "name": "Weekly shop",
                "description": "Build the Saturday shopping list.",
                "reason": "You asked for this three weeks running.",
                "origin": "bot",
                "preview": "# Weekly shop\n\nList what the week's meals need.",
                "update": false,
            },
            "status": "pending",
        }),
        json!({
            "id": "e4",
            "type": "lesson_proposal",
            "lesson": {
                "lessonId": "lesson_fixture_01",
                "lesson": "Skip recipes with mushrooms.",
                "routineName": "Weekly meal plan",
                "runs": 3,
            },
            "status": "pending",
        }),
        json!({
            "id": "e5",
            "type": "lesson_learned",
            "lesson": {
                "lessonId": "lesson_fixture_02",
                "lesson": "Prices in euros.",
            },
            "status": "active",
        }),
        json!({
            "id": "e6",
            "type": "memory_tidy",
            "changeId": "learning_fixture_01",
        }),
        json!({
            "id": "e7",
            "type": "skill_proposal",
            "proposal": {
                "proposalId": "6a1f3e2d-9c4b-4e8a-b1d2-7f0e5c3a9b61",
                "name": "House rules",
                "description": "Everything the house agreed on.",
                "origin": "folder",
                "preview": format!("# House rules\n\n{}", "Take turns with the dishes.\n".repeat(700)),
                "update": false,
            },
            "status": "pending",
        }),
    ];
    let entries: Vec<Value> = raw_entries
        .iter()
        .enumerate()
        .map(|(i, e)| project_bot_ux_entry(e, &format!("entry_fixture_6{i}"), Some(AT)).expect("project ux entry"))
        .collect();

    let mut bot_input = ApprovalCardInput::new("web_fetch", "Fetch https://example.com/menu", true);
    bot_input.scopes = vec!["always".to_owned()];
    bot_input.always_label = Some("Always allow this tool".to_owned());
    bot_input.notes = vec!["You’ve allowed this 4 times in the last 2 weeks.".to_owned()];
    let bot_approval = card_value(&build_approval_card(&bot_input));

    let mut mac_input = ApprovalCardInput::new("run_command", "Run command: npm test -- --watch=false", true);
    mac_input.scopes = vec!["chat".to_owned(), "always".to_owned()];
    let mac_command = card_value(&build_approval_card(&mac_input));

    let mut hook_input = ApprovalCardInput::new("hooks", "Update hook", true);
    hook_input.details = Some(json!({
        "kind": "hook-proposal",
        "action": "update",
        "name": "Lint before commit",
        "scopeLabel": "This workspace (site)",
        "warnings": [],
        "previous": hook_val("npm run lint"),
        "digestPrefix": "abc123",
        "event": "PreToolUse",
        "matcher": "run_command",
        "command": "npm run lint -- --fix",
        "timeoutSeconds": 30,
        "async": false,
        "failClosed": true,
        "envAllow": [],
    }));
    let hook_proposal = card_value(&build_approval_card(&hook_input));

    let mut form_input = ApprovalCardInput::new("form_fill", "Fill the checkout form", true);
    form_input.details = Some(json!({
        "kind": "form-fill-batch",
        "planId": "plan_fixture",
        "sourceDocument": "address.txt",
        "sourceHashPrefix": "abcd",
        "targetApp": "Safari",
        "targetTitle": "Checkout",
        "rows": [{ "order": 0, "elementIndex": 3, "label": "Name", "value": "Ada Lovelace", "sourceLabel": "Name", "sourceLine": 1 }],
        "skippedRows": [],
        "fillCount": 1,
        "reviewCount": 0,
    }));
    let form_fill = card_value(&build_approval_card(&form_input));

    let allow_on_mac =
        card_value(&build_approval_card(&ApprovalCardInput::new("computer_use", "Click Send in Mail", true)));

    let stream_approval = |id: &str, tool: &str, summary: &str, scopes: Option<Vec<ApprovalScope>>| {
        let pending = PendingApproval {
            approval_id: id.to_owned(),
            stream_id: "stream_fixture_61".to_owned(),
            chat_id: "chat_fixture_61".to_owned(),
            summary: summary.to_owned(),
            tool_call_id: format!("call_{id}"),
            tool_name: tool.to_owned(),
            expires_at: AT.to_owned(),
            can_allow: true,
            scopes,
            schedule: None,
            card: None,
            details: None,
            reading: None,
        };
        pending.project(ApprovalProjection { card: true, ..ApprovalProjection::default() }).to_value()
    };

    let run_approval = |id: &str, seq: f64, tool: &str, summary: &str, scopes: Option<&[&str]>| {
        let mut payload = Object::new();
        payload.insert("approvalId", id.into());
        payload.insert("summary", summary.into());
        payload.insert("toolCallId", format!("call_{id}").into());
        payload.insert("toolName", tool.into());
        payload.insert("canAllow", true.into());
        if let Some(s) = scopes {
            payload.insert("scopes", Value::Array(s.iter().copied().map(Value::from).collect()));
        }
        host_run_wire_event(
            &HostRunEvent {
                run_id: "run_fixture_61".to_owned(),
                sequence: seq,
                timestamp: AT.to_owned(),
                r#type: "approval_required".to_owned(),
                terminal: false,
                payload,
            },
            "chat_fixture_61",
            RunProjection::PhoneCards,
        )
    };

    let mut preset_obj = Object::new();
    preset_obj.insert("id", "meal-planner".into());
    preset_obj.insert("name", "Meal planner".into());
    preset_obj.insert("subtitle", "Plans the week's meals".into());
    preset_obj.insert("avatar", json!({ "version": 1, "shape": "hex", "color": "periwinkle" }));
    preset_obj.insert("suggestedConnections", Value::Array(Vec::new()));
    preset_obj.insert("suggestedRoutine", json!({ "name": "Weekly meal plan", "label": "Every Sunday at 9:00 AM" }));
    for (k, v) in bot_template_fields(
        2,
        "Plan the week's meals around what I like.",
        &["What should we eat this week?".to_owned(), "Here's a plan for seven dinners.".to_owned()],
        Some("bot:00000000-0000-4000-8000-000000000061"),
    ) {
        preset_obj.insert(k, v);
    }
    let templates = json!({ "presets": [Value::Object(preset_obj)] });
    let templates = parse_bot_template_list(&templates).expect("templates valid");
    let approval_mode = json!({ "mode": "ask", "autoAvailable": true });
    let approval_mode = parse_approval_mode_view(&approval_mode).expect("mode valid");
    let approval_rules = parse_approval_rules_view(&rules_view()).expect("rules valid");
    let approval_picker = parse_approval_rule_picker(&json!({
        "options": [
            { "target": { "kind": "tool", "tool": "send_email" }, "label": "Send email", "group": "Aiden" },
            { "target": { "kind": "connector", "serverId": "calendar" }, "label": "Calendar", "group": "Connected apps", "description": "Every tool of this app" },
        ],
    }))
    .expect("picker valid");

    json!({
        "contractRevision": BOT_UX_CONTRACT_REVISION,
        "capabilities": [
            Capability::ApprovalCards.as_str(),
            Capability::ApprovalsSettings.as_str(),
            Capability::BotSettingsChanges.as_str(),
            Capability::BotSuggestions.as_str(),
            Capability::BotTemplates.as_str(),
        ],
        "approvalCards": {
            "macCommand": mac_command,
            "hookProposal": hook_proposal,
            "formFill": form_fill,
            "allowOnMac": allow_on_mac,
            "botAlways": bot_approval,
            "botWithoutAllowed": bot_approval_card_for_audience(&bot_approval, false),
        },
        "streamApprovals": {
            "complete": stream_approval("approval_fixture_61a", "run_command", "Run command: npm test", Some(vec![ApprovalScope::Once, ApprovalScope::Chat])),
            "denyOnly": stream_approval("approval_fixture_61b", "computer_use", "Click Send in Mail", None),
        },
        "phoneRunApprovalEvents": {
            "complete": run_approval("approval_fixture_61c", 2.0, "run_command", "Run command: git status", Some(&["once", "chat"])),
            "denyOnly": run_approval("approval_fixture_61d", 3.0, "computer_use", "Click Send in Mail", None),
        },
        "botSessionEntries": entries,
        "templates": templates,
        "approvalMode": approval_mode,
        "approvalRules": approval_rules,
        "approvalRulePicker": approval_picker,
        "requests": {
            "settingsChangeRespond": { "decision": "apply" },
            "skillProposalRespond": { "decision": "add" },
            "lessonRespond": { "decision": "keep" },
            "lessonRemove": {},
            "learningUndo": {},
            "templateCreate": { "presetId": "meal-planner", "version": 2 },
            "oneFieldCreate": { "name": "Scout", "avatar": { "version": 1, "shape": "hex", "color": "periwinkle" } },
            "approvalMode": { "mode": "never" },
            "ruleAdd": { "target": { "kind": "site", "host": "github.com" }, "decision": "allow" },
            "ruleChange": { "ref": { "source": "rule", "id": "rule_fixture_02" }, "decision": "ask" },
            "ruleRemove": { "ref": { "source": "rule", "id": "rule_fixture_01" } },
        },
        "errors": {
            "templateStale": { "error": { "code": "revision_conflict", "message": BOT_TEMPLATE_STALE_MESSAGE, "retryable": false } },
        },
    })
}

/// ts: the shared revision-61 fixture is exactly what the host's serializers produce
#[test]
fn the_shared_revision_61_fixture_is_exactly_what_the_hosts_serializers_produce() {
    let fixture = read_fixture();
    let built = build_fixture_value();
    if fixture != built {
        for (k, fv) in fixture.as_object().unwrap() {
            let bv = built.get(k);
            assert_eq!(Some(fv), bv, "mismatch on key {k}");
        }
    }
    assert_eq!(fixture, built);
}

/// ts: every fixture shape round-trips through the strict parsers clients mirror
#[test]
fn every_fixture_shape_round_trips_through_the_strict_parsers_clients_mirror() {
    let fixture = read_fixture();
    for card in fixture.get("approvalCards").and_then(Value::as_object).unwrap().values() {
        parse_approval_card(card).expect("approval card");
    }
    for approval in fixture.get("streamApprovals").and_then(Value::as_object).unwrap().values() {
        parse_phone_stream_approval(approval).expect("stream approval");
    }
    for ev in fixture.get("phoneRunApprovalEvents").and_then(Value::as_object).unwrap().values() {
        assert_eq!(ev.get("type").and_then(Value::as_str), Some("approval_required"));
        parse_phone_run_approval(ev.get("payload").unwrap()).expect("run approval");
    }
    for (complete, deny_only) in [
        (
            fixture.get("streamApprovals").unwrap().get("complete").unwrap(),
            fixture.get("streamApprovals").unwrap().get("denyOnly").unwrap(),
        ),
        (
            fixture.get("phoneRunApprovalEvents").unwrap().get("complete").unwrap().get("payload").unwrap(),
            fixture.get("phoneRunApprovalEvents").unwrap().get("denyOnly").unwrap().get("payload").unwrap(),
        ),
    ] {
        assert_eq!(complete.get("canAllow").and_then(Value::as_bool), Some(true));
        assert_eq!(complete.get("scopes"), Some(&json!(["once", "chat"])));
        assert_eq!(deny_only.get("canAllow").and_then(Value::as_bool), Some(false));
        assert!(deny_only.get("scopes").is_none());
        assert_eq!(
            deny_only.get("card").and_then(|c| c.get("allowOnMac")).and_then(Value::as_str),
            Some("Allow it on your Mac.")
        );
    }
    for entry in fixture.get("botSessionEntries").and_then(Value::as_array).unwrap() {
        assert_eq!(&parse_bot_ux_entry(entry).expect("ux entry"), entry);
        assert_eq!(&parse_bot_session_entry(entry).expect("session entry"), entry);
    }
    let templates = fixture.get("templates").unwrap();
    assert_eq!(&parse_bot_template_list(templates).expect("templates"), templates);
    let rules = fixture.get("approvalRules").unwrap();
    assert_eq!(&parse_approval_rules_view(rules).expect("rules view"), rules);
    assert_eq!(
        parse_bot_template_create_request(fixture.get("requests").unwrap().get("templateCreate").unwrap())
            .expect("tpl create"),
        ("meal-planner".to_owned(), 2)
    );
    assert_eq!(
        parse_approval_mode_request(fixture.get("requests").unwrap().get("approvalMode").unwrap()).expect("mode"),
        "never"
    );
    let one_field =
        parse_bot_create_request(fixture.get("requests").unwrap().get("oneFieldCreate").unwrap()).expect("one field");
    assert_eq!(one_field.get("name").and_then(Value::as_str), Some("Scout"));
    assert_eq!(one_field.get("purpose").and_then(Value::as_str), Some(""));
    assert_eq!(one_field.get("instructions").and_then(Value::as_str), Some(BOT_STARTER_INSTRUCTIONS));
    assert_eq!(one_field.get("avatar"), fixture.get("requests").unwrap().get("oneFieldCreate").unwrap().get("avatar"));

    let entries = fixture.get("botSessionEntries").and_then(Value::as_array).unwrap();
    let held = &entries[0];
    assert_eq!(held.get("mode").and_then(Value::as_str), Some("held"));
    assert!(held.get("instructions").and_then(Value::as_str).unwrap().ends_with("Shop on Saturdays."));
    assert_eq!(held.get("previousInstructions").and_then(Value::as_str), Some("Plan my meals.\nKeep it vegetarian."));
    assert!(
        held.get("instructionsDiff")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .any(|l| l.get("kind").and_then(Value::as_str) != Some("same"))
    );
    let skills: Vec<&Value> =
        entries.iter().filter(|e| e.get("type").and_then(Value::as_str) == Some("skill_proposal")).collect();
    let trunc: Vec<bool> =
        skills.iter().map(|e| e.get("previewTruncated").and_then(Value::as_bool) == Some(true)).collect();
    assert_eq!(trunc, vec![false, true]);
    assert_eq!(skills[1].get("preview").and_then(Value::as_str).unwrap().chars().count(), BOT_SKILL_PREVIEW_MAX);
    let labels: Vec<&str> = fixture
        .get("approvalCards")
        .unwrap()
        .get("botWithoutAllowed")
        .unwrap()
        .get("buttons")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(|b| b.get("label").and_then(Value::as_str))
        .collect();
    assert_eq!(labels, vec!["Deny", "Allow once"]);
}

/// ts: the parsers refuse what a client must not trust
#[test]
fn the_parsers_refuse_what_a_client_must_not_trust() {
    let fixture = read_fixture();
    let mut deny_only = fixture.get("streamApprovals").unwrap().get("denyOnly").unwrap().clone();
    deny_only.as_object_mut().unwrap().insert("canAllow", true.into());
    assert!(parse_phone_stream_approval(&deny_only).is_err());

    let mut bad_scopes = fixture.get("streamApprovals").unwrap().get("complete").unwrap().clone();
    bad_scopes.as_object_mut().unwrap().insert("scopes", json!(["once", "always"]));
    assert!(parse_phone_stream_approval(&bad_scopes).is_err());

    let mut bad_run =
        fixture.get("phoneRunApprovalEvents").unwrap().get("complete").unwrap().get("payload").unwrap().clone();
    let mut extra_card = fixture.get("streamApprovals").unwrap().get("denyOnly").unwrap().get("card").unwrap().clone();
    extra_card.as_object_mut().unwrap().insert("extra", true.into());
    bad_run.as_object_mut().unwrap().insert("card", extra_card);
    assert!(parse_phone_run_approval(&bad_run).is_err());

    let card = fixture.get("approvalCards").unwrap().get("macCommand").unwrap();
    let mut extra = card.clone();
    extra.as_object_mut().unwrap().insert("extra", true.into());
    assert!(parse_approval_card(&extra).is_err());

    let mut reversed = card.clone();
    reversed.as_object_mut().unwrap().get_mut("buttons").unwrap().as_array_mut().unwrap().reverse();
    assert!(parse_approval_card(&reversed).is_err());

    let mut allow_on_mac_extra = card.clone();
    allow_on_mac_extra.as_object_mut().unwrap().insert("allowOnMac", "Allow it on your Mac.".into());
    assert!(parse_approval_card(&allow_on_mac_extra).is_err());

    let mut missing_allow_on_mac = fixture.get("approvalCards").unwrap().get("allowOnMac").unwrap().clone();
    missing_allow_on_mac.as_object_mut().unwrap().remove("allowOnMac");
    assert!(parse_approval_card(&missing_allow_on_mac).is_err());

    let mut bad_ux = fixture.get("botSessionEntries").and_then(Value::as_array).unwrap()[0].clone();
    bad_ux.as_object_mut().unwrap().insert("status", "approved".into());
    assert!(parse_bot_ux_entry(&bad_ux).is_err());

    assert!(parse_bot_template_create_request(&json!({ "presetId": "meal-planner", "version": 0 })).is_err());

    let mut bad_row = rules_view().get("rows").and_then(Value::as_array).unwrap()[0].clone();
    bad_row.as_object_mut().unwrap().insert("group", "maybe".into());
    assert!(parse_approval_rules_view(&json!({ "rows": [bad_row] })).is_err());

    assert!(parse_approval_mode_request(&json!({ "mode": "always" })).is_err());
}

struct FakeApprovalPorts {
    auto_available: bool,
    view: Value,
    writes: Arc<Mutex<Vec<String>>>,
    change_result: Result<bool, String>,
    remove_result: Result<bool, String>,
}

impl ApprovalSettingsPorts for FakeApprovalPorts {
    fn read_mode(&self) -> BoxFut<'_, HostResult<Value>> {
        let auto = self.auto_available;
        Box::pin(async move { Ok(json!({ "mode": "ask", "autoAvailable": auto })) })
    }
    fn write_mode(&self, mode: &str) -> BoxFut<'_, HostResult<()>> {
        self.writes.lock().unwrap().push(format!("mode:{mode}"));
        Box::pin(async move { Ok(()) })
    }
    fn list_rules(&self) -> BoxFut<'_, HostResult<Value>> {
        let v = self.view.clone();
        Box::pin(async move { Ok(v) })
    }
    fn picker_options(&self) -> BoxFut<'_, HostResult<Vec<Value>>> {
        Box::pin(async move { Ok(Vec::new()) })
    }
    fn add_rule(&self, input: ApprovalRuleAddInput) -> BoxFut<'_, Result<(), String>> {
        self.writes.lock().unwrap().push(format!("add:{:?}:{:?}", input.target, input.decision));
        Box::pin(async move { Ok(()) })
    }
    fn change_rule(&self, input: ApprovalRuleChangeInput) -> BoxFut<'_, Result<bool, String>> {
        self.writes.lock().unwrap().push(format!("change:{:?}", input.row_ref));
        let res = self.change_result.clone();
        Box::pin(async move { res })
    }
    fn remove_rule(&self, target: ApprovalRuleRowRef) -> BoxFut<'_, Result<bool, String>> {
        self.writes.lock().unwrap().push(format!("remove:{target:?}"));
        let res = self.remove_result.clone();
        Box::pin(async move { res })
    }
}

fn is_service_error(err: &HostError, code: ErrorCode, status: u16) -> bool {
    matches!(err, HostError::Service(s) if s.code == code && s.status == status)
}

/// ts: approval settings: Auto needs a model, malformed input is refused before any write
#[tokio::test]
async fn approval_settings_auto_needs_a_model_malformed_input_is_refused_before_any_write() {
    let writes = Arc::new(Mutex::new(Vec::new()));
    let no_model = AidenRemoteApprovalSettingsService::new(Arc::new(FakeApprovalPorts {
        auto_available: false,
        view: rules_view(),
        writes: Arc::clone(&writes),
        change_result: Ok(true),
        remove_result: Ok(true),
    }));
    let err = no_model.set_mode(&json!({ "mode": "auto" })).await.unwrap_err();
    assert!(is_service_error(&err, ErrorCode::InvalidRequest, 400));
    let err = no_model.set_mode(&json!({ "mode": "never", "extra": 1 })).await.unwrap_err();
    assert!(is_service_error(&err, ErrorCode::InvalidRequest, 400));
    no_model.set_mode(&json!({ "mode": "never" })).await.unwrap();
    assert_eq!(*writes.lock().unwrap(), vec!["mode:never".to_owned()]);

    let writes2 = Arc::new(Mutex::new(Vec::new()));
    let service = AidenRemoteApprovalSettingsService::new(Arc::new(FakeApprovalPorts {
        auto_available: true,
        view: rules_view(),
        writes: Arc::clone(&writes2),
        change_result: Ok(true),
        remove_result: Ok(true),
    }));
    let err = service
        .add_rule(&json!({ "target": { "kind": "text", "text": "post" }, "decision": "allow" }))
        .await
        .unwrap_err();
    assert!(is_service_error(&err, ErrorCode::InvalidRequest, 400));
    let err = service.change_rule(&json!({ "ref": { "source": "rule", "id": "rule_fixture_01" } })).await.unwrap_err();
    assert!(is_service_error(&err, ErrorCode::InvalidRequest, 400));
    let err = service
        .remove_rule(&json!({ "ref": { "source": "rule", "id": "rule_fixture_01" }, "extra": true }))
        .await
        .unwrap_err();
    assert!(is_service_error(&err, ErrorCode::InvalidRequest, 400));
    assert!(writes2.lock().unwrap().is_empty());

    let added = service
        .add_rule(&json!({ "target": { "kind": "site", "host": "GitHub.com" }, "decision": "allow" }))
        .await
        .unwrap();
    assert_eq!(added, rules_view());
    let writes = writes2.lock().unwrap();
    assert_eq!(writes.len(), 1);
    assert!(
        writes[0].starts_with("add:") && writes[0].contains("\"github.com\"") && writes[0].ends_with(":Allow"),
        "{writes:?}"
    );
}

/// ts: approval settings fail closed: an unreadable rules file refuses every change, refusals stay generic
#[tokio::test]
async fn approval_settings_fail_closed_an_unreadable_rules_file_refuses_every_change_refusals_stay_generic() {
    let writes = Arc::new(Mutex::new(Vec::new()));
    let unreadable = AidenRemoteApprovalSettingsService::new(Arc::new(FakeApprovalPorts {
        auto_available: true,
        view: json!({ "rows": [], "unreadable": true }),
        writes: Arc::clone(&writes),
        change_result: Ok(true),
        remove_result: Ok(true),
    }));
    let err = unreadable
        .add_rule(&json!({ "target": { "kind": "site", "host": "github.com" }, "decision": "block" }))
        .await
        .unwrap_err();
    assert!(is_service_error(&err, ErrorCode::RevisionConflict, 409));
    let err =
        unreadable.remove_rule(&json!({ "ref": { "source": "rule", "id": "rule_fixture_01" } })).await.unwrap_err();
    assert!(is_service_error(&err, ErrorCode::RevisionConflict, 409));
    assert!(writes.lock().unwrap().is_empty());
    assert_eq!(unreadable.rules().await.unwrap(), json!({ "rows": [], "unreadable": true }));

    let gone = AidenRemoteApprovalSettingsService::new(Arc::new(FakeApprovalPorts {
        auto_available: true,
        view: rules_view(),
        writes: Arc::new(Mutex::new(Vec::new())),
        change_result: Ok(false),
        remove_result: Ok(true),
    }));
    let err = gone
        .change_rule(&json!({ "ref": { "source": "rule", "id": "rule_fixture_09" }, "decision": "ask" }))
        .await
        .unwrap_err();
    assert!(is_service_error(&err, ErrorCode::NotFound, 404));

    let refused = AidenRemoteApprovalSettingsService::new(Arc::new(FakeApprovalPorts {
        auto_available: true,
        view: rules_view(),
        writes: Arc::new(Mutex::new(Vec::new())),
        change_result: Ok(true),
        remove_result: Err("/Users/secret/path/rules.json unreadable".to_owned()),
    }));
    let err = refused.remove_rule(&json!({ "ref": { "source": "rule", "id": "rule_fixture_01" } })).await.unwrap_err();
    assert!(is_service_error(&err, ErrorCode::RevisionConflict, 409));
    if let HostError::Service(s) = err {
        assert!(!s.message.contains('/'));
    }
}
