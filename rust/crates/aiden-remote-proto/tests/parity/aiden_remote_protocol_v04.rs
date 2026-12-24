//! port-of: main/services/aiden-remote-protocol.test.ts
//!
//! The v0.4 delegated-agent roster, interrupt, historical turn selectors, and revision 73
//! `agents:*` opt-in capability sections of the shared contract fixture and OpenAPI spec.

use aiden_json::{Object, Value, json};
use aiden_remote_proto::ProtoError;
use aiden_remote_proto::agent_roster::{
    CHAT_AGENT_INTERRUPT_FEATURE, CHAT_MAX_PREVIOUS_TURNS, ChatAgentUsage, parse_agent_discard_worktree_request,
    parse_agent_question_answer_request, parse_agent_steer_request, parse_chat_agent_roster, parse_chat_agent_worktree,
};
use aiden_remote_proto::contract::parse_contract_core;
use aiden_remote_proto::fixture::parse_fixture_sections;
use aiden_remote_proto::fork::parse_device_capabilities_update_request;
use aiden_remote_proto::limits::{
    AGENT_ACCEPTANCE_CONTRACT_REVISION, AGENT_BACKGROUND_CONTRACT_REVISION, AGENT_CONTROL_CONTRACT_REVISION,
    AGENT_CUSTOM_CONTRACT_REVISION, AGENT_QUESTIONS_CONTRACT_REVISION, AGENT_USAGE_CONTRACT_REVISION,
    AGENT_WATCHDOG_CONTRACT_REVISION, AGENT_WORKFLOW_RESUME_CONTRACT_REVISION, AGENT_WORKFLOWS_CONTRACT_REVISION,
    AGENT_WORKTREES_CONTRACT_REVISION, CONTRACT_REVISION, SEAMLESS_SYNC_CONTRACT_REVISION,
};
use aiden_remote_proto::seamless_sync::{InboxHintEvent, parse_current_run_prompt_projection, parse_inbox_hint_event};
use aiden_remote_proto::tokens::{
    Capability, FORBIDDEN_WIRE_KEYS, HOST_CAPABILITIES, NEGOTIABLE_CAPABILITIES, OPT_IN_CAPABILITIES,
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

fn strip_rev73_sections(raw: &mut Value, keep: &str) {
    let obj = raw.as_object_mut().unwrap();
    for key in crate::SECTIONS_SINCE_73 {
        if key != keep {
            obj.remove(key);
        }
    }
    obj.insert("contractRevision", 72.into());
    if let Some(host_health) = obj.get_mut("hostHealth").and_then(Value::as_object_mut) {
        host_health.insert("contractRevision", 72.into());
    }
}

/// ts: agent interrupt fixture stops one current-turn agent and rejects rosters that do not
#[test]
fn agent_interrupt_fixture_stops_one_current_turn_agent_and_rejects_rosters_that_do_not() {
    let raw = contract();
    let core = parse_contract_core(&raw).unwrap();
    let sections = parse_fixture_sections(&raw).unwrap();
    assert!(core.server.features.iter().any(|f| f.as_str() == CHAT_AGENT_INTERRUPT_FEATURE));

    let roster = sections.agent_roster.as_ref().unwrap();
    let interrupt = sections.agent_interrupt.as_ref().unwrap();
    let stopped = interrupt.response.agents.iter().find(|a| a.agent_id == interrupt.agent_id).unwrap();
    assert_eq!(stopped.state, "stopped");
    assert!(stopped.finished_at.is_some());
    assert_eq!(interrupt.response.turn_id, roster.turn_id);

    let mut still_running = raw.clone();
    let agents = still_running
        .as_object_mut()
        .unwrap()
        .get_mut("agentInterrupt")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .get_mut("response")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .get_mut("agents")
        .unwrap()
        .as_array_mut()
        .unwrap();
    let first = agents[0].as_object_mut().unwrap();
    first.insert("state", "running".into());
    first.remove("finishedAt");
    let err = parse_fixture_sections(&still_running).unwrap_err().to_string();
    assert!(err.contains("must stop an agent"), "unexpected error: {err}");

    let mut unknown_agent = raw.clone();
    unknown_agent
        .as_object_mut()
        .unwrap()
        .get_mut("agentInterrupt")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert("agentId", "agent_fixture_missing".into());
    let err = parse_fixture_sections(&unknown_agent).unwrap_err().to_string();
    assert!(err.contains("must stop an agent"), "unexpected error: {err}");

    let mut unadvertised = raw.clone();
    let features = unadvertised
        .as_object_mut()
        .unwrap()
        .get_mut("server")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .get_mut("features")
        .unwrap()
        .as_array_mut()
        .unwrap();
    features.retain(|f| f.as_str() != Some(CHAT_AGENT_INTERRUPT_FEATURE));
    let err = parse_fixture_sections(&unadvertised).unwrap_err().to_string();
    assert!(err.contains("chat agent interrupt"), "unexpected error: {err}");
}

/// ts: agent roster historical turn selectors are bounded, newest-first, and current-turn-free
#[test]
fn agent_roster_historical_turn_selectors_are_bounded_newest_first_and_current_turn_free() {
    let raw = contract();
    let sections = parse_fixture_sections(&raw).unwrap();
    let roster = sections.agent_roster.unwrap();
    let prev_ids: Vec<&str> = roster.previous_turns.as_ref().unwrap().iter().map(|t| t.turn_id.as_str()).collect();
    assert_eq!(prev_ids, vec!["turn_fixture_previous_02", "turn_fixture_previous_01"]);

    let roster_val = raw.get("agentRoster").unwrap();

    let mut current_turn = roster_val.clone();
    current_turn.as_object_mut().unwrap().get_mut("previousTurns").unwrap().as_array_mut().unwrap()[0]
        .as_object_mut()
        .unwrap()
        .insert("turnId", roster.turn_id.as_deref().unwrap().into());
    let err = parse_chat_agent_roster(Some(&current_turn), "Chat agent roster").unwrap_err().to_string();
    assert!(err.contains("exclude the current turn"), "unexpected error: {err}");

    let mut unordered = roster_val.clone();
    unordered.as_object_mut().unwrap().get_mut("previousTurns").unwrap().as_array_mut().unwrap().swap(0, 1);
    let err = parse_chat_agent_roster(Some(&unordered), "Chat agent roster").unwrap_err().to_string();
    assert!(err.contains("newest-first"), "unexpected error: {err}");

    let mut too_many = roster_val.clone();
    let entries: Vec<Value> = (0..=CHAT_MAX_PREVIOUS_TURNS)
        .map(|i| json!({"turnId": format!("turn_previous_{i}"), "startedAt": "2026-08-18T18:00:00.000Z"}))
        .collect();
    too_many.as_object_mut().unwrap().insert("previousTurns", Value::Array(entries));
    let err = parse_chat_agent_roster(Some(&too_many), "Chat agent roster").unwrap_err().to_string();
    assert!(err.contains("bounded array"), "unexpected error: {err}");
}

/// ts: revision 73 agents:worktrees decodes shared fixture, validates OpenAPI, and rejects unsafe fields
#[test]
fn revision_73_agents_worktrees_decodes_shared_fixture_validates_openapi_and_rejects_unsafe_fields() {
    assert_eq!(AGENT_WORKTREES_CONTRACT_REVISION, 73);
    assert_eq!(CONTRACT_REVISION, 76);
    assert!(OPT_IN_CAPABILITIES.contains(&Capability::AgentsWorktrees));
    assert!(NEGOTIABLE_CAPABILITIES.contains(&Capability::AgentsWorktrees));

    let raw = contract();
    let sections = parse_fixture_sections(&raw).unwrap();
    let worktrees = sections.agent_worktrees.as_ref().unwrap();
    assert_eq!(worktrees.capability, "agents:worktrees");
    assert_eq!(worktrees.agent_roster.availability, "ready");
    let wt = worktrees.agent_roster.agents[0].worktree.as_ref().unwrap();
    assert_eq!(wt.branch, "aiden/subagent-wt-01");
    assert_eq!(wt.disposition, "retained_dirty");
    assert_eq!(wt.changed_files, vec!["src/alpha.ts", "src/beta.ts"]);

    let base_wt =
        raw.get("agentWorktrees").unwrap().get("agentRoster").unwrap().get("agents").unwrap().as_array().unwrap()[0]
            .get("worktree")
            .unwrap();

    let with = |mutate: &dyn Fn(&mut Object)| -> Value {
        let mut copy = base_wt.as_object().unwrap().clone();
        mutate(&mut copy);
        Value::Object(copy)
    };

    assert!(
        parse_chat_agent_worktree(
            Some(&with(&|o| {
                o.insert("branch", "-bad".into());
            })),
            "Chat agent worktree"
        )
        .unwrap_err()
        .to_string()
        .contains("branch")
    );
    assert!(
        parse_chat_agent_worktree(
            Some(&with(&|o| {
                o.insert("branch", "a..b".into());
            })),
            "Chat agent worktree"
        )
        .unwrap_err()
        .to_string()
        .contains("branch")
    );
    assert!(
        parse_chat_agent_worktree(
            Some(&with(&|o| {
                o.insert("changedFiles", json!(["/etc/passwd"]));
            })),
            "Chat agent worktree"
        )
        .unwrap_err()
        .to_string()
        .contains("relative")
    );
    assert!(
        parse_chat_agent_worktree(
            Some(&with(&|o| {
                o.insert("changedFiles", json!(["../secret.txt"]));
            })),
            "Chat agent worktree"
        )
        .unwrap_err()
        .to_string()
        .contains("relative")
    );
    assert!(
        parse_chat_agent_worktree(
            Some(&with(&|o| {
                o.insert("changedFiles", json!(["C:\\temp\\a.ts"]));
            })),
            "Chat agent worktree"
        )
        .unwrap_err()
        .to_string()
        .contains("relative")
    );
    assert!(
        parse_chat_agent_worktree(
            Some(&with(&|o| {
                o.insert("worktreePath", "/tmp/wt".into());
            })),
            "Chat agent worktree"
        )
        .unwrap_err()
        .to_string()
        .to_lowercase()
        .contains("unsupported field")
    );
    assert!(
        parse_chat_agent_worktree(
            Some(&with(&|o| {
                o.insert("changedFileCount", 5.into());
                o.insert("truncated", Value::Bool(false));
            })),
            "Chat agent worktree"
        )
        .unwrap_err()
        .to_string()
        .contains("truncated")
    );

    let spec = serde(&openapi());
    let roster_schema = named_validator(&spec, "ChatAgentRoster");
    assert!(roster_schema.is_valid(&serde(raw.get("agentWorktrees").unwrap().get("agentRoster").unwrap())));
    assert!(roster_schema.is_valid(&serde(raw.get("agentRoster").unwrap())));
    let update = named_validator(&spec, "DeviceCapabilitiesUpdateRequest");
    assert!(update.is_valid(&serde_json::json!({"accepts": ["agents:worktrees"]})));
}

/// ts: revision 73 agents:background-v1 decodes shared fixture, validates OpenAPI, and rejects invalid execution
#[test]
fn revision_73_agents_background_v1_decodes_shared_fixture_validates_openapi_and_rejects_invalid_execution() {
    assert_eq!(AGENT_BACKGROUND_CONTRACT_REVISION, 73);
    assert_eq!(CONTRACT_REVISION, 76);
    assert!(OPT_IN_CAPABILITIES.contains(&Capability::AgentsBackgroundV1));
    assert!(NEGOTIABLE_CAPABILITIES.contains(&Capability::AgentsBackgroundV1));

    let raw = contract();
    let sections = parse_fixture_sections(&raw).unwrap();
    let bg = sections.agent_background.as_ref().unwrap();
    assert_eq!(bg.capability, "agents:background-v1");
    assert_eq!(bg.agent_roster.availability, "ready");
    assert_eq!(bg.agent_roster.agents[0].execution.as_deref(), Some("background"));
    assert_eq!(bg.agent_roster.agents[0].state, "running");

    let mut mutated = raw.get("agentBackground").unwrap().get("agentRoster").unwrap().clone();
    mutated.as_object_mut().unwrap().get_mut("agents").unwrap().as_array_mut().unwrap()[0]
        .as_object_mut()
        .unwrap()
        .insert("execution", "detached".into());
    let err = parse_chat_agent_roster(Some(&mutated), "Chat agent roster").unwrap_err().to_string();
    assert!(err.contains("execution"), "unexpected error: {err}");

    let spec = serde(&openapi());
    let roster_schema = named_validator(&spec, "ChatAgentRoster");
    assert!(roster_schema.is_valid(&serde(raw.get("agentBackground").unwrap().get("agentRoster").unwrap())));
    let update = named_validator(&spec, "DeviceCapabilitiesUpdateRequest");
    assert!(update.is_valid(&serde_json::json!({"accepts": ["agents:background-v1"]})));
}

/// ts: revision 73 agents:control-v1 decodes shared fixture, validates OpenAPI, and enforces strict request guards
#[test]
fn revision_73_agents_control_v1_decodes_shared_fixture_validates_openapi_and_enforces_strict_request_guards() {
    assert_eq!(AGENT_CONTROL_CONTRACT_REVISION, 73);
    const { assert!(CONTRACT_REVISION >= 73) };
    assert!(OPT_IN_CAPABILITIES.contains(&Capability::AgentsControlV1));
    assert!(NEGOTIABLE_CAPABILITIES.contains(&Capability::AgentsControlV1));

    let raw = contract();
    let sections = parse_fixture_sections(&raw).unwrap();
    let ctrl = sections.agent_control.as_ref().unwrap();
    assert_eq!(ctrl.capability, "agents:control-v1");
    assert_eq!(ctrl.steer_request.instruction, "Focus on the migration tests first.");
    assert!(ctrl.discard_worktree_request.confirmed);

    assert!(
        parse_agent_steer_request(Some(&json!({"instruction": ""})), "Agent steer request")
            .unwrap_err()
            .to_string()
            .contains("instruction")
    );
    assert!(
        parse_agent_steer_request(Some(&json!({"instruction": "ok", "extra": 1})), "Agent steer request")
            .unwrap_err()
            .to_string()
            .to_lowercase()
            .contains("unsupported field")
    );
    let run_id_err =
        parse_agent_steer_request(Some(&json!({"instruction": "ok", "runId": "priv"})), "Agent steer request")
            .unwrap_err()
            .to_string()
            .to_lowercase();
    assert!(run_id_err.contains("forbidden") || run_id_err.contains("unsupported"));
    assert!(
        parse_agent_discard_worktree_request(Some(&json!({"confirmed": false})), "Agent discard worktree request")
            .unwrap_err()
            .to_string()
            .contains("confirmed: true")
    );
    assert!(
        parse_agent_discard_worktree_request(
            Some(&json!({"confirmed": true, "extra": 1})),
            "Agent discard worktree request"
        )
        .unwrap_err()
        .to_string()
        .to_lowercase()
        .contains("unsupported field")
    );

    let spec = serde(&openapi());
    let update = named_validator(&spec, "DeviceCapabilitiesUpdateRequest");
    assert!(update.is_valid(&serde_json::json!({"accepts": ["agents:control-v1"]})));
    let paths = spec["paths"].as_object().unwrap();
    assert!(paths.contains_key("/chats/{chatId}/agents/{agentId}/steer"));
    assert!(paths.contains_key("/chats/{chatId}/agents/{agentId}/retry"));
    assert!(paths.contains_key("/chats/{chatId}/agents/{agentId}/detach"));
    assert!(paths.contains_key("/chats/{chatId}/agents/{agentId}/discard-worktree"));
}

/// ts: revision 73 agents:questions-v1 decodes shared fixture, validates OpenAPI, and enforces strict request & pendingQuestion guards
#[test]
fn revision_73_agents_questions_v1_decodes_shared_fixture_validates_openapi_and_enforces_strict_request_and_pending_question_guards()
 {
    assert_eq!(AGENT_QUESTIONS_CONTRACT_REVISION, 73);
    assert_eq!(CONTRACT_REVISION, 76);
    assert!(OPT_IN_CAPABILITIES.contains(&Capability::AgentsQuestionsV1));
    assert!(NEGOTIABLE_CAPABILITIES.contains(&Capability::AgentsQuestionsV1));

    let raw = contract();
    let sections = parse_fixture_sections(&raw).unwrap();
    let q = sections.agent_questions.as_ref().unwrap();
    assert_eq!(q.capability, "agents:questions-v1");
    assert_eq!(q.answer_request.reply, "Use the staging migration path.");
    assert_eq!(q.agent_roster.agents[0].pending_question.as_ref().unwrap().question_id, "question_fixture_01");

    assert!(
        parse_agent_question_answer_request(Some(&json!({"reply": ""})), "Agent question answer request")
            .unwrap_err()
            .to_string()
            .contains("reply")
    );
    assert!(
        parse_agent_question_answer_request(
            Some(&json!({"reply": "\u{202e}\u{200b}"})),
            "Agent question answer request"
        )
        .unwrap_err()
        .to_string()
        .contains("reply")
    );
    assert!(
        parse_agent_question_answer_request(Some(&json!({"reply": "ok", "extra": 1})), "Agent question answer request")
            .unwrap_err()
            .to_string()
            .to_lowercase()
            .contains("unsupported field")
    );
    let run_id_err = parse_agent_question_answer_request(
        Some(&json!({"reply": "ok", "runId": "priv"})),
        "Agent question answer request",
    )
    .unwrap_err()
    .to_string()
    .to_lowercase();
    assert!(run_id_err.contains("forbidden") || run_id_err.contains("unsupported"));

    let mut bad_roster = raw.get("agentQuestions").unwrap().get("agentRoster").unwrap().clone();
    let a0 = bad_roster.as_object_mut().unwrap().get_mut("agents").unwrap().as_array_mut().unwrap()[0]
        .as_object_mut()
        .unwrap();
    a0.insert("state", "completed".into());
    a0.insert("finishedAt", "2026-11-30T12:04:00.000Z".into());
    let err = parse_chat_agent_roster(Some(&bad_roster), "Chat agent roster").unwrap_err().to_string();
    assert!(err.contains("pendingQuestion"), "unexpected error: {err}");

    let mut rev72 = raw.clone();
    strip_rev73_sections(&mut rev72, "agentQuestions");
    let err = parse_fixture_sections(&rev72).unwrap_err().to_string();
    assert!(err.contains("Agent questions fixtures require contract revision 73"), "unexpected error: {err}");

    let spec = serde(&openapi());
    let roster_schema = named_validator(&spec, "ChatAgentRoster");
    assert!(roster_schema.is_valid(&serde(raw.get("agentQuestions").unwrap().get("agentRoster").unwrap())));
    let update = named_validator(&spec, "DeviceCapabilitiesUpdateRequest");
    assert!(update.is_valid(&serde_json::json!({"accepts": ["agents:questions-v1"]})));
    assert!(
        spec["paths"]
            .as_object()
            .unwrap()
            .contains_key("/chats/{chatId}/agents/{agentId}/questions/{questionId}/answer")
    );
}

/// ts: revision 73 agents:acceptance-v1 decodes shared fixture, validates OpenAPI, and enforces closed-enum acceptanceStatus and verifying milestone
#[test]
fn revision_73_agents_acceptance_v1_decodes_shared_fixture_validates_openapi_and_enforces_closed_enum_acceptance_status_and_verifying_milestone()
 {
    assert_eq!(AGENT_ACCEPTANCE_CONTRACT_REVISION, 73);
    assert_eq!(CONTRACT_REVISION, 76);
    assert!(OPT_IN_CAPABILITIES.contains(&Capability::AgentsAcceptanceV1));
    assert!(NEGOTIABLE_CAPABILITIES.contains(&Capability::AgentsAcceptanceV1));

    let raw = contract();
    let sections = parse_fixture_sections(&raw).unwrap();
    let acc = sections.agent_acceptance.as_ref().unwrap();
    assert_eq!(acc.capability, "agents:acceptance-v1");
    assert_eq!(acc.agent_roster.agents[0].acceptance_status.as_deref(), Some("accepted"));
    assert_eq!(
        acc.agent_roster.agents[0].milestones.as_deref(),
        Some(&["reading".to_owned(), "verifying".to_owned()][..])
    );

    let mut bad_roster = raw.get("agentAcceptance").unwrap().get("agentRoster").unwrap().clone();
    bad_roster.as_object_mut().unwrap().get_mut("agents").unwrap().as_array_mut().unwrap()[0]
        .as_object_mut()
        .unwrap()
        .insert("acceptanceStatus", "custom_status".into());
    let err = parse_chat_agent_roster(Some(&bad_roster), "Chat agent roster").unwrap_err().to_string();
    assert!(err.contains("acceptanceStatus"), "unexpected error: {err}");

    let mut rev72 = raw.clone();
    strip_rev73_sections(&mut rev72, "agentAcceptance");
    let err = parse_fixture_sections(&rev72).unwrap_err().to_string();
    assert!(err.contains("Agent acceptance fixtures require contract revision 73"), "unexpected error: {err}");

    let spec = serde(&openapi());
    let roster_schema = named_validator(&spec, "ChatAgentRoster");
    assert!(roster_schema.is_valid(&serde(raw.get("agentAcceptance").unwrap().get("agentRoster").unwrap())));
    let update = named_validator(&spec, "DeviceCapabilitiesUpdateRequest");
    assert!(update.is_valid(&serde_json::json!({"accepts": ["agents:acceptance-v1"]})));
}

/// ts: revision 73 agents:custom-v1 decodes shared fixture, validates OpenAPI, and enforces safe agentName slug
#[test]
fn revision_73_agents_custom_v1_decodes_shared_fixture_validates_openapi_and_enforces_safe_agent_name_slug() {
    assert_eq!(AGENT_CUSTOM_CONTRACT_REVISION, 73);
    assert!(OPT_IN_CAPABILITIES.contains(&Capability::AgentsCustomV1));
    assert!(NEGOTIABLE_CAPABILITIES.contains(&Capability::AgentsCustomV1));

    let raw = contract();
    let sections = parse_fixture_sections(&raw).unwrap();
    let custom = sections.agent_custom.as_ref().unwrap();
    assert_eq!(custom.capability, "agents:custom-v1");
    assert_eq!(custom.agent_roster.agents[0].agent_name.as_deref(), Some("security-auditor"));

    let mut bad_roster = raw.get("agentCustom").unwrap().get("agentRoster").unwrap().clone();
    bad_roster.as_object_mut().unwrap().get_mut("agents").unwrap().as_array_mut().unwrap()[0]
        .as_object_mut()
        .unwrap()
        .insert("agentName", "/Users/alice/.aiden/agents/evil.md".into());
    let err = parse_chat_agent_roster(Some(&bad_roster), "Chat agent roster").unwrap_err().to_string();
    assert!(err.contains("agentName"), "unexpected error: {err}");

    let mut rev72 = raw.clone();
    strip_rev73_sections(&mut rev72, "agentCustom");
    let err = parse_fixture_sections(&rev72).unwrap_err().to_string();
    assert!(err.contains("Agent custom fixtures require contract revision 73"), "unexpected error: {err}");

    let spec = serde(&openapi());
    let roster_schema = named_validator(&spec, "ChatAgentRoster");
    assert!(roster_schema.is_valid(&serde(raw.get("agentCustom").unwrap().get("agentRoster").unwrap())));
    let update = named_validator(&spec, "DeviceCapabilitiesUpdateRequest");
    assert!(update.is_valid(&serde_json::json!({"accepts": ["agents:custom-v1"]})));
}

/// ts: revision 73 agents:usage-v1 decodes shared fixture, validates OpenAPI, and enforces strict numeric usage & forbidden wire keys
#[test]
fn revision_73_agents_usage_v1_decodes_shared_fixture_validates_openapi_and_enforces_strict_numeric_usage_and_forbidden_wire_keys()
 {
    assert_eq!(AGENT_USAGE_CONTRACT_REVISION, 73);
    assert_eq!(CONTRACT_REVISION, 76);
    assert!(OPT_IN_CAPABILITIES.contains(&Capability::AgentsUsageV1));
    assert!(NEGOTIABLE_CAPABILITIES.contains(&Capability::AgentsUsageV1));
    assert!(FORBIDDEN_WIRE_KEYS.contains(&"modelResponseAliases"));
    assert!(FORBIDDEN_WIRE_KEYS.contains(&"modelScope"));

    let raw = contract();
    let sections = parse_fixture_sections(&raw).unwrap();
    let usage = sections.agent_usage.as_ref().unwrap();
    assert_eq!(usage.capability, "agents:usage-v1");
    let agent = &usage.agent_roster.agents[0];
    assert_eq!(agent.model_label.as_deref(), Some("Claude Sonnet 4.6"));
    assert_eq!(agent.effort.as_deref(), Some("high"));
    assert_eq!(
        agent.usage,
        Some(ChatAgentUsage {
            input_tokens: 4200,
            output_tokens: 1200,
            cache_read_tokens: 8400,
            cache_write_tokens: 400,
            turns: 3,
            estimated_cost_usd: Some(0.0215),
        })
    );

    let mut bad_cost = raw.get("agentUsage").unwrap().get("agentRoster").unwrap().clone();
    bad_cost.as_object_mut().unwrap().get_mut("agents").unwrap().as_array_mut().unwrap()[0]
        .as_object_mut()
        .unwrap()
        .get_mut("usage")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert("estimatedCostUsd", (-0.5).into());
    assert!(parse_chat_agent_roster(Some(&bad_cost), "Chat agent roster").unwrap_err().to_string().contains("usage"));

    let mut extra_key = raw.get("agentUsage").unwrap().get("agentRoster").unwrap().clone();
    extra_key.as_object_mut().unwrap().get_mut("agents").unwrap().as_array_mut().unwrap()[0]
        .as_object_mut()
        .unwrap()
        .get_mut("usage")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert("extra", 1.into());
    assert!(parse_chat_agent_roster(Some(&extra_key), "Chat agent roster").unwrap_err().to_string().contains("usage"));

    let mut bad_label = raw.get("agentUsage").unwrap().get("agentRoster").unwrap().clone();
    bad_label.as_object_mut().unwrap().get_mut("agents").unwrap().as_array_mut().unwrap()[0]
        .as_object_mut()
        .unwrap()
        .insert("modelLabel", "Claude\nInjected".into());
    assert!(
        parse_chat_agent_roster(Some(&bad_label), "Chat agent roster").unwrap_err().to_string().contains("modelLabel")
    );

    let mut rev72 = raw.clone();
    strip_rev73_sections(&mut rev72, "agentUsage");
    let err = parse_fixture_sections(&rev72).unwrap_err().to_string();
    assert!(err.contains("Agent usage fixtures require contract revision 73"), "unexpected error: {err}");

    let spec = serde(&openapi());
    let roster_schema = named_validator(&spec, "ChatAgentRoster");
    assert!(roster_schema.is_valid(&serde(raw.get("agentUsage").unwrap().get("agentRoster").unwrap())));
    let update = named_validator(&spec, "DeviceCapabilitiesUpdateRequest");
    assert!(update.is_valid(&serde_json::json!({"accepts": ["agents:usage-v1"]})));
}

/// ts: revision 73 agents:watchdog-v1 decodes shared fixture, validates OpenAPI, and enforces closed watchdogStatus & forbidden wire keys
#[test]
fn revision_73_agents_watchdog_v1_decodes_shared_fixture_validates_openapi_and_enforces_closed_watchdog_status_and_forbidden_wire_keys()
 {
    assert_eq!(AGENT_WATCHDOG_CONTRACT_REVISION, 73);
    assert_eq!(CONTRACT_REVISION, 76);
    assert!(OPT_IN_CAPABILITIES.contains(&Capability::AgentsWatchdogV1));
    assert!(NEGOTIABLE_CAPABILITIES.contains(&Capability::AgentsWatchdogV1));
    for key in ["watchdogGuidance", "watchdogFindings", "watchdogDigest", "watchdogPrompt", "watchdogReason"] {
        assert!(FORBIDDEN_WIRE_KEYS.contains(&key), "missing forbidden key {key}");
    }

    let raw = contract();
    let sections = parse_fixture_sections(&raw).unwrap();
    let wd = sections.agent_watchdog.as_ref().unwrap();
    assert_eq!(wd.capability, "agents:watchdog-v1");
    assert_eq!(wd.agent_roster.agents[0].watchdog_status.as_deref(), Some("passed"));

    let mut bad_status = raw.get("agentWatchdog").unwrap().get("agentRoster").unwrap().clone();
    bad_status.as_object_mut().unwrap().get_mut("agents").unwrap().as_array_mut().unwrap()[0]
        .as_object_mut()
        .unwrap()
        .insert("watchdogStatus", "approved".into());
    assert!(parse_chat_agent_roster(Some(&bad_status), "Chat agent roster").is_err());

    let mut leak = raw.get("agentWatchdog").unwrap().get("agentRoster").unwrap().clone();
    leak.as_object_mut().unwrap().get_mut("agents").unwrap().as_array_mut().unwrap()[0]
        .as_object_mut()
        .unwrap()
        .insert("watchdogGuidance", "# secret rules".into());
    assert!(parse_chat_agent_roster(Some(&leak), "Chat agent roster").is_err());

    let mut rev72 = raw.clone();
    strip_rev73_sections(&mut rev72, "agentWatchdog");
    let err = parse_fixture_sections(&rev72).unwrap_err().to_string();
    assert!(err.contains("Agent watchdog fixtures require contract revision 73"), "unexpected error: {err}");

    let spec = serde(&openapi());
    let roster_schema = named_validator(&spec, "ChatAgentRoster");
    assert!(roster_schema.is_valid(&serde(raw.get("agentWatchdog").unwrap().get("agentRoster").unwrap())));
    let update = named_validator(&spec, "DeviceCapabilitiesUpdateRequest");
    assert!(update.is_valid(&serde_json::json!({"accepts": ["agents:watchdog-v1"]})));
}

/// ts: revision 73 agents:workflows-v1 decodes shared fixture, validates OpenAPI, and enforces closed workflow & forbidden wire keys
#[test]
fn revision_73_agents_workflows_v1_decodes_shared_fixture_validates_openapi_and_enforces_closed_workflow_and_forbidden_wire_keys()
 {
    let raw = contract();
    assert_eq!(raw.get("contractRevision").and_then(Value::as_f64), Some(76.0));
    assert_eq!(AGENT_WORKFLOWS_CONTRACT_REVISION, 73);
    assert_eq!(CONTRACT_REVISION, 76);
    assert!(Capability::ALL.contains(&Capability::AgentsWorkflowsV1));
    assert!(OPT_IN_CAPABILITIES.contains(&Capability::AgentsWorkflowsV1));
    assert!(NEGOTIABLE_CAPABILITIES.contains(&Capability::AgentsWorkflowsV1));
    for key in ["skipReason", "stageHandoff", "handoffText", "workflowHandoff"] {
        assert!(FORBIDDEN_WIRE_KEYS.contains(&key), "missing forbidden key {key}");
    }

    let sections = parse_fixture_sections(&raw).unwrap();
    let wf = sections.agent_workflows.as_ref().unwrap();
    assert_eq!(wf.capability, "agents:workflows-v1");
    let agents = &wf.agent_roster.agents;
    assert_eq!(agents.len(), 2);
    assert_eq!(agents[0].workflow.as_ref().unwrap().lane_id, "lane-api");
    assert_eq!(agents[0].workflow.as_ref().unwrap().isolation.as_deref(), Some("lane-worktree"));
    assert_eq!(
        agents[0].milestones.as_deref(),
        Some(&["workflow_started".to_owned(), "reading".to_owned(), "stage_completed".to_owned()][..])
    );
    assert_eq!(agents[1].workflow.as_ref().unwrap().lane_status, "skipped");
    assert_eq!(agents[1].workflow.as_ref().unwrap().blocked_by_stage_key.as_deref(), Some("implement"));
    assert_eq!(agents[1].milestones.as_deref(), Some(&["stage_skipped".to_owned()][..]));

    let mut bad_status = raw.get("agentWorkflows").unwrap().get("agentRoster").unwrap().clone();
    bad_status.as_object_mut().unwrap().get_mut("agents").unwrap().as_array_mut().unwrap()[0]
        .as_object_mut()
        .unwrap()
        .get_mut("workflow")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert("laneStatus", "paused".into());
    assert!(parse_chat_agent_roster(Some(&bad_status), "Chat agent roster").is_err());

    let mut leak = raw.get("agentWorkflows").unwrap().get("agentRoster").unwrap().clone();
    leak.as_object_mut().unwrap().get_mut("agents").unwrap().as_array_mut().unwrap()[1]
        .as_object_mut()
        .unwrap()
        .get_mut("workflow")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert("skipReason", "leaked free text".into());
    assert!(parse_chat_agent_roster(Some(&leak), "Chat agent roster").is_err());

    let mut rev72 = raw.clone();
    strip_rev73_sections(&mut rev72, "agentWorkflows");
    let err = parse_fixture_sections(&rev72).unwrap_err().to_string();
    assert!(err.contains("Agent workflows fixtures require contract revision 73"), "unexpected error: {err}");

    let spec = serde(&openapi());
    let roster_schema = named_validator(&spec, "ChatAgentRoster");
    assert!(roster_schema.is_valid(&serde(raw.get("agentWorkflows").unwrap().get("agentRoster").unwrap())));
    let update = named_validator(&spec, "DeviceCapabilitiesUpdateRequest");
    assert!(update.is_valid(&serde_json::json!({"accepts": ["agents:workflows-v1"]})));
}

/// ts: revision 73 agents:workflow-resume-v1 decodes shared fixture, enforces forbidden wire keys, and validates OpenAPI
#[test]
fn revision_73_agents_workflow_resume_v1_decodes_shared_fixture_enforces_forbidden_wire_keys_and_validates_openapi() {
    let raw = contract();
    assert_eq!(raw.get("contractRevision").and_then(Value::as_f64), Some(76.0));
    assert_eq!(AGENT_WORKFLOW_RESUME_CONTRACT_REVISION, 73);
    assert_eq!(CONTRACT_REVISION, 76);
    assert!(OPT_IN_CAPABILITIES.contains(&Capability::AgentsWorkflowResumeV1));
    assert!(NEGOTIABLE_CAPABILITIES.contains(&Capability::AgentsWorkflowResumeV1));
    for key in [
        "replaySummary",
        "replayStructuredOutputJson",
        "definitionDigest",
        "worktreeHeadSha",
        "activeClaim",
        "sanitizedPayloadJson",
        "reusableAuthority",
    ] {
        assert!(FORBIDDEN_WIRE_KEYS.contains(&key), "missing forbidden key {key}");
    }

    let sections = parse_fixture_sections(&raw).unwrap();
    let wfr = sections.agent_workflow_resume.as_ref().unwrap();
    assert_eq!(wfr.capability, "agents:workflow-resume-v1");
    let agents = &wfr.agent_roster.agents;
    assert_eq!(agents.len(), 1);
    assert_eq!(agents[0].can_resume_workflow, Some(true));
    assert_eq!(agents[0].milestones.as_deref(), Some(&["stage_reused".to_owned()][..]));

    let mut rev72 = raw.clone();
    strip_rev73_sections(&mut rev72, "agentWorkflowResume");
    let err = parse_fixture_sections(&rev72).unwrap_err().to_string();
    assert!(err.contains("Agent workflow resume fixtures require contract revision 73"), "unexpected error: {err}");

    let spec = serde(&openapi());
    assert!(spec["paths"].as_object().unwrap().contains_key("/chats/{chatId}/workflows/{workflowId}/resume"));
    let roster_schema = named_validator(&spec, "ChatAgentRoster");
    assert!(roster_schema.is_valid(&serde(raw.get("agentWorkflowResume").unwrap().get("agentRoster").unwrap())));
    let update = named_validator(&spec, "DeviceCapabilitiesUpdateRequest");
    assert!(update.is_valid(&serde_json::json!({"accepts": ["agents:workflow-resume-v1"]})));
}

fn with_entry(value: &Value, key: &str, entry: Value) -> Value {
    let mut copy = value.clone();
    copy.as_object_mut().unwrap().insert(key, entry);
    copy
}

fn throws<T>(result: Result<T, ProtoError>, needle: &str) {
    let message = result.err().map(|error| error.to_string()).unwrap_or_default();
    assert!(message.contains(needle), "expected {needle:?}, got {message:?}");
}

/// ts: revision 74 adds inbox:events and runs:prompt-snapshot opt-ins, strict parsers, fixture, and OpenAPI schemas
#[test]
fn revision_74_adds_inbox_events_and_runs_prompt_snapshot_opt_ins_strict_parsers_fixture_and_openapi_schemas() {
    let raw = contract();
    assert_eq!(SEAMLESS_SYNC_CONTRACT_REVISION, 74);
    assert_eq!(CONTRACT_REVISION, 76);
    for capability in [Capability::InboxEvents, Capability::RunsPromptSnapshot] {
        assert!(OPT_IN_CAPABILITIES.contains(&capability), "{capability:?}");
        assert!(NEGOTIABLE_CAPABILITIES.contains(&capability), "{capability:?}");
        assert!(Capability::ALL.contains(&capability), "{capability:?}");
        assert!(!HOST_CAPABILITIES.contains(&capability), "{capability:?} must not be in HOST_CAPABILITIES");
    }
    assert_eq!(
        parse_device_capabilities_update_request(&json!({"accepts": ["inbox:events", "runs:prompt-snapshot"]}))
            .unwrap(),
        vec!["inbox:events", "runs:prompt-snapshot"]
    );

    let sections = parse_fixture_sections(&raw).unwrap();
    let sync = sections.seamless_sync.as_ref().unwrap();
    assert_eq!(sync.to_value(), *raw.get("seamlessSync").unwrap());
    assert_eq!(sync.inbox_events[0], InboxHintEvent::Ready);
    assert_eq!(sync.waiting.run.as_ref().unwrap().1, "needs_approval");
    assert_eq!(sync.idle.run, None);

    // Strict inbox hint event parser rejections.
    let hint = |value: Value| parse_inbox_hint_event(&value);
    throws(hint(json!({"protocolVersion": 2, "type": "ready"})), "protocolVersion");
    throws(hint(json!({"protocolVersion": 1, "type": "ready", "extra": true})), "extra");
    throws(hint(json!({"protocolVersion": 1, "type": "hint", "domains": []})), "non-empty");
    throws(hint(json!({"protocolVersion": 1, "type": "hint", "domains": ["chats", "chats"]})), "duplicated");
    throws(hint(json!({"protocolVersion": 1, "type": "hint", "domains": ["unknown"]})), "domain");

    // Strict current run prompt projection rejections.
    let prompt = raw.get("seamlessSync").unwrap().get("currentRunPrompt").unwrap();
    let (waiting, idle) = (prompt.get("waiting").unwrap(), prompt.get("idle").unwrap());
    let projection =
        |base: &Value, key: &str, entry: Value| parse_current_run_prompt_projection(&with_entry(base, key, entry));
    throws(projection(idle, "runId", "run-1".into()), "both be null or both be present");
    throws(projection(idle, "state", "working".into()), "both be null or both be present");
    throws(projection(idle, "approvals", json!([{"id": "a"}])), "no prompts");
    throws(projection(waiting, "extra", 1.into()), "extra");

    // Version gate: a revision 73 fixture cannot carry seamlessSync.
    let mut older = raw.clone();
    let object = older.as_object_mut().unwrap();
    object.insert("contractRevision", 73.into());
    object.get_mut("hostHealth").unwrap().as_object_mut().unwrap().insert("contractRevision", 73.into());
    throws(parse_fixture_sections(&older), "revision 74");
    older.as_object_mut().unwrap().remove("seamlessSync");
    older.as_object_mut().unwrap().remove("appProposals");
    assert_eq!(parse_fixture_sections(&older).unwrap().seamless_sync, None);

    // OpenAPI schema validation.
    let spec = serde(&openapi());
    let hint_event = named_validator(&spec, "InboxHintEvent");
    for frame in raw.get("seamlessSync").unwrap().get("inboxEvents").unwrap().as_array().unwrap() {
        assert!(hint_event.is_valid(&serde(frame)));
    }
    assert!(!hint_event.is_valid(&serde_json::json!({"protocolVersion": 1, "type": "hint", "domains": []})));
    assert!(
        !hint_event.is_valid(&serde_json::json!({"protocolVersion": 1, "type": "hint", "domains": ["chats", "chats"]}))
    );
    let prompt_response = named_validator(&spec, "CurrentRunPromptResponse");
    assert!(prompt_response.is_valid(&serde(waiting)));
    assert!(prompt_response.is_valid(&serde(idle)));
    assert!(!prompt_response.is_valid(&serde(&with_entry(idle, "extra", true.into()))));
    let update = named_validator(&spec, "DeviceCapabilitiesUpdateRequest");
    assert!(update.is_valid(&serde_json::json!({"accepts": ["inbox:events", "runs:prompt-snapshot"]})));
    assert_eq!(spec["paths"]["/inbox/events"]["get"]["x-aiden-capability"], "inbox:events");
    assert_eq!(
        spec["paths"]["/chats/{chatId}/runs/current/prompt"]["get"]["x-aiden-capability"],
        "runs:prompt-snapshot"
    );
}
